//! Análisis del texto en memoria. Una sola instantánea pendiente por editor, sin colas de
//! pulsaciones. La generación identifica al fichero y la revisión a su contenido y consulta.
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use crate::i18n::{t, tf, S};
use crate::pane::UserEvent;
use crate::syntax::{self, Lang, Tok};
use winit::event_loop::EventLoopProxy;

mod typescript;

pub const LIMIT: usize = 512 * 1024;

#[derive(Debug, serde::Deserialize)]
pub struct Problem {
    pub line: usize,
    pub col: usize,
    pub end: usize,
    pub message: String,
}

#[derive(Default, serde::Deserialize)]
pub struct Report {
    pub problems: Vec<Problem>,
    #[serde(default)]
    pub words: Vec<String>,
    #[serde(default)]
    pub completions: Option<Vec<(String, String)>>,
}

struct Job {
    revision: u64,
    text: String,
    /// Línea y byte del cursor, solo si hay una consulta de autocompletado.
    cursor: Option<(usize, usize)>,
}

pub struct Worker {
    pending: Arc<Mutex<Option<Job>>>,
    wake: mpsc::SyncSender<()>,
}

impl Worker {
    pub fn new(path: PathBuf, gen: u64, proxy: EventLoopProxy<UserEvent>) -> Option<Self> {
        let pending = Arc::new(Mutex::new(None::<Job>));
        let next = pending.clone();
        let (wake, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("code-analysis".into())
            .spawn(move || {
                let ext = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
                let lang = syntax::detect(&path.to_string_lossy());
                let mut parser = parser(&ext);
                let mut service = None;
                let mut try_ts = matches!(ext.as_str(), "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs");
                while rx.recv().is_ok() {
                    // Dar tiempo para terminar la palabra. Si se cierra la vista se suelta el proceso.
                    loop {
                        match rx.recv_timeout(Duration::from_millis(95)) {
                            Ok(()) => continue,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                            Err(mpsc::RecvTimeoutError::Timeout) => break,
                        }
                    }
                    let Some(job) = next.lock().unwrap().take() else { continue };
                    let mut report = Report { words: identifiers(&job.text, lang), ..Report::default() };
                    if try_ts {
                        service = typescript::Service::start(&path);
                        try_ts = false;
                    }
                    if let Some(result) = service.as_mut().and_then(|ts| ts.query(&job)) {
                        report.problems = result.problems;
                        report.completions = result.completions;
                    } else {
                        service = None;
                        report.problems = diagnose(&job.text, &ext, parser.as_mut());
                    }
                    crate::sort::by_key(&mut report.problems, |p| (p.line, p.col));
                    if proxy.send_event(UserEvent::Analysis(gen, job.revision, Box::new(report))).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { pending, wake })
    }

    pub fn update(&self, revision: u64, text: &str, cursor: Option<(usize, usize)>) {
        if text.len() > LIMIT {
            return;
        }
        *self.pending.lock().unwrap() = Some(Job { revision, text: text.to_owned(), cursor });
        let _ = self.wake.try_send(());
    }
}

fn identifiers(text: &str, lang: &Lang) -> Vec<String> {
    let mut words = BTreeSet::new();
    let mut state = syntax::NORMAL;
    let mut tokens = Vec::new();
    for line in text.lines() {
        let mut start = 0;
        state = syntax::highlight(lang, line, state, &mut tokens);
        for &(end, kind) in &tokens {
            let part = &line[start..end as usize];
            start = end as usize;
            if matches!(kind, Tok::Str | Tok::Comment | Tok::Keyword | Tok::Punct | Tok::Number) {
                continue;
            }
            for word in part.split(|c| !lang.ident(c)) {
                if (2..=96).contains(&word.len()) && !word.starts_with(|c: char| c.is_numeric()) {
                    words.insert(word);
                    if words.len() >= 4096 {
                        return words.into_iter().map(str::to_owned).collect();
                    }
                }
            }
        }
    }
    words.into_iter().map(str::to_owned).collect()
}

fn parser(ext: &str) -> Option<tree_sitter::Parser> {
    let language = match ext {
        "ts" | "cts" | "mts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX,
        "js" | "mjs" | "cjs" | "jsx" => tree_sitter_javascript::LANGUAGE,
        "rs" => tree_sitter_rust::LANGUAGE,
        "py" | "pyi" => tree_sitter_python::LANGUAGE,
        "go" => tree_sitter_go::LANGUAGE,
        "html" | "htm" => tree_sitter_html::LANGUAGE,
        "css" => tree_sitter_css::LANGUAGE,
        _ => return None,
    };
    let mut p = tree_sitter::Parser::new();
    p.set_language(&language.into()).ok()?;
    Some(p)
}

fn diagnose(text: &str, ext: &str, parser: Option<&mut tree_sitter::Parser>) -> Vec<Problem> {
    if matches!(ext, "json" | "webmanifest") {
        return serde_json::from_str::<serde_json::Value>(text)
            .err()
            .map(|e| {
                let col = e.column().saturating_sub(1);
                Problem { line: e.line().saturating_sub(1), col, end: col + 1, message: e.to_string() }
            })
            .into_iter()
            .collect();
    }
    if ext == "toml" {
        return toml::from_str::<toml::Table>(text)
            .err()
            .map(|e| {
                let at = e.span().map_or(0, |r| r.start.min(text.len()));
                let line = memchr::memchr_iter(b'\n', &text.as_bytes()[..at]).count();
                let col = at - memchr::memrchr(b'\n', &text.as_bytes()[..at]).map_or(0, |i| i + 1);
                Problem { line, col, end: col + 1, message: e.message().to_string() }
            })
            .into_iter()
            .collect();
    }
    let Some(tree) = parser.and_then(|p| p.parse(text, None)) else { return Vec::new() };
    let mut cursor = tree.walk();
    let mut problems = Vec::new();
    // Solo se baja por ramas con errores. Sin recursión incluso ante entradas muy anidadas.
    loop {
        let node = cursor.node();
        if node.is_error() || node.is_missing() || node.kind() == "erroneous_end_tag" {
            let p = node.start_position();
            let q = node.end_position();
            let message =
                if node.is_missing() { tf(S::CodeExpected, &[&node.kind()]) } else { t(S::CodeSyntax).into() };
            problems.push(Problem {
                line: p.row,
                col: p.column,
                end: if q.row == p.row { q.column } else { p.column + 1 },
                message,
            });
            if problems.len() >= 64 {
                break;
            }
        } else if (node.has_error() || matches!(ext, "htm" | "html")) && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return problems;
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_parsers() {
        for (ext, good, bad) in [
            ("js", "const x = 1", "const x = ;"),
            ("ts", "let x: number = 1", "let x: = 1"),
            ("tsx", "const x = <div />", "const x = <div>"),
            ("py", "print(42)", "print("),
            ("rs", "fn main() {}", "fn main( {"),
            ("go", "package main\nfunc main() {}\n", "func main( {"),
            ("css", "p { color: red }", "p { color: red"),
            ("html", "<div></div>", "<div></p>"),
            ("json", r#"{"a":1}"#, r#"{"a":}"#),
            ("toml", "a=1", "a="),
        ] {
            let mut p = parser(ext);
            assert!(diagnose(good, ext, p.as_mut()).is_empty(), "{ext}");
            assert!(!diagnose(bad, ext, p.as_mut()).is_empty(), "{ext}");
        }
    }
    #[test]
    fn excludes_comments_and_strings() {
        let words = identifiers("const acción = 'secreto' // oculto", syntax::detect("a.ts"));
        assert_eq!(words, ["acción"]);
    }
}
