//! Indexed source text for the file and diff viewers.

use std::io::Read;
use std::ops::Range;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::i18n::{t, tf, S};
use crate::syntax::{self, Lang};

/// The viewer supports known programming languages and a few plain-text formats.
/// Media, documents, and executables fall back to the system opener.
pub fn supported(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    syntax::detect(&name).name != syntax::PLAIN.name
        || matches!(name.rsplit('.').next().unwrap_or(""), "txt" | "log" | "csv" | "tsv")
        || matches!(name.as_str(), "readme" | "license" | "changelog")
}

/// Reads a file on the loader thread. The size limit also applies if the file grows while reading.
pub fn load(path: &Path, lang: &Lang) -> Result<Source, String> {
    const LIMIT: u64 = 32 << 20;
    #[cfg(windows)]
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    let file =
        std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(t(S::PeekUnreadable).into());
    }
    let large = |bytes: u64| tf(S::LargeFile, &[&format!("{:.1}", bytes as f64 / 1_048_576.0)]);
    if meta.len() > LIMIT {
        return Err(large(meta.len()));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(LIMIT + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err(large(bytes.len() as u64));
    }
    if bytes.contains(&0) {
        return Err(t(S::BinaryFile).into());
    }
    let text = String::from_utf8(bytes).map_err(|_| t(S::BinaryFile).to_owned())?;
    Ok(Source::new(text, lang))
}

/// Returns where edits to `path` should be saved, or `None` if it is read-only. For symlinks,
/// resolves to the target only if it lies within the same repository (or directory, outside a
/// repo), preventing an untrusted project from symlinking to arbitrary user files.
pub fn edit_target(path: &Path) -> Option<PathBuf> {
    if !path.symlink_metadata().ok()?.is_symlink() {
        return writable(path).then(|| path.to_path_buf());
    }
    let target = path.canonicalize().ok()?;
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).canonicalize().ok()?;
    let root = dir.ancestors().find(|d| d.join(".git").symlink_metadata().is_ok()).unwrap_or(&dir);
    (target.starts_with(root) && writable(&target)).then_some(target)
}

fn writable(path: &Path) -> bool {
    #[cfg(windows)]
    return std::fs::OpenOptions::new().write(true).open(path).is_ok();
    #[cfg(unix)]
    rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok()
}

/// Line byte offsets and lexer state at the start of each line.
#[derive(Clone)]
pub struct Source {
    text: String,
    starts: Vec<u32>,
    states: Vec<u8>,
    private_keys: Vec<Range<u32>>,
    normalized: bool,
}

impl Source {
    pub fn new(text: String, lang: &Lang) -> Source {
        let mut starts = vec![0u32];
        starts.extend(memchr::memchr_iter(b'\n', text.as_bytes()).map(|i| i as u32 + 1));
        if text.ends_with('\n') || text.is_empty() {
            starts.pop();
        }
        let has_key = text.contains("PRIVATE KEY");
        let mut key_start = None;
        let normalized = text.ends_with('\n') && !text.as_bytes().contains(&b'\r');
        let mut src = Source { text, starts, states: Vec::new(), private_keys: Vec::new(), normalized };
        let mut states = Vec::with_capacity(src.starts.len());
        let mut st = syntax::NORMAL;
        for n in 1..=src.lines() {
            states.push(st);
            let line = src.line(n);
            st = syntax::advance(lang, line, st);
            if has_key {
                if line.contains("-----END") {
                    if let Some(start) = key_start.take() {
                        src.private_keys.push(start..n);
                    }
                } else if key_start.is_none() && line.contains("-----BEGIN") && line.contains("PRIVATE KEY") {
                    key_start = Some(n + 1);
                }
            }
        }
        if let Some(start) = key_start {
            src.private_keys.push(start..src.lines() + 1);
        }
        src.states = states;
        src
    }

    /// Replaces whole lines (0-based) in the viewer's copy. The first edit normalizes disk line
    /// endings. If private keys are present, returns `false` so their index is rebuilt too.
    pub fn replace_lines(&mut self, lang: &Lang, old: Range<usize>, lines: &[String]) -> bool {
        if !self.normalized
            || !self.private_keys.is_empty()
            || lines.iter().any(|l| l.contains("PRIVATE KEY") || l.contains(['\n', '\r']))
        {
            return false;
        }
        let offset = |i| self.starts.get(i).map_or(self.text.len(), |&s| s as usize);
        let (start, end) = (offset(old.start), offset(old.end));
        let mut state = self.states.get(old.start).copied().unwrap_or_else(|| {
            // Insertion at EOF: the index only stores the state at the start of each line.
            syntax::advance(lang, self.line(self.lines()), self.state(self.lines()))
        });
        if old.len() == 1 && lines.len() == 1 {
            // Single-line edit: preserve the trailing newline and avoid an extra allocation.
            self.text.replace_range(start..end - 1, &lines[0]);
        } else {
            let mut text = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
            for line in lines {
                text.push_str(line);
                text.push('\n');
            }
            self.text.replace_range(start..end, &text);
        }
        let first = old.start;
        let after = first + lines.len();
        if old.len() != lines.len() {
            self.starts.splice(old.clone(), std::iter::repeat_n(0, lines.len()));
            self.states.splice(old, std::iter::repeat_n(syntax::NORMAL, lines.len()));
        }
        let mut at = start;
        for (i, line) in (first..after).zip(lines) {
            self.starts[i] = at as u32;
            at += line.len() + 1;
            self.states[i] = state;
            state = syntax::advance(lang, line, state);
        }
        if at != end {
            for s in &mut self.starts[after..] {
                *s = *s - end as u32 + at as u32;
            }
        }
        // A comment or string literal may change the starting state of following lines.
        // Once states match again, the rest of the file's states remain unchanged.
        for i in after..self.states.len() {
            if self.states[i] == state {
                break;
            }
            self.states[i] = state;
            state = syntax::advance(lang, self.line(i as u32 + 1), state);
        }
        true
    }

    pub fn lines(&self) -> u32 {
        self.starts.len() as u32
    }

    /// Raw text as read (including original line endings).
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 1-based line `n`, without its trailing line ending.
    pub fn line(&self, n: u32) -> &str {
        let i = (n as usize).saturating_sub(1);
        let Some(&s) = self.starts.get(i) else { return "" };
        let e = self.starts.get(i + 1).map(|&e| e as usize).unwrap_or(self.text.len());
        let l = &self.text[s as usize..e];
        let l = l.strip_suffix('\n').unwrap_or(l);
        l.strip_suffix('\r').unwrap_or(l)
    }

    /// Includes neighboring assignments so env blocks are detected even if they start off-screen;
    /// private keys are already tracked in the index.
    pub fn redactions(&self, first: u32, end: u32, name: &str) -> Vec<Vec<Range<usize>>> {
        let start = first.saturating_sub(3).max(1);
        let stop = (end + 3).min(self.lines());
        let chars: Vec<Vec<char>> = (start..=stop).map(|n| self.line(n).chars().collect()).collect();
        let refs: Vec<&[char]> = chars.iter().map(Vec::as_slice).collect();
        let masks = crate::redact::find_file(&refs, name);
        masks
            .into_iter()
            .zip(start..=stop)
            .filter(|(_, n)| (first..=end).contains(n))
            .map(|(mut ranges, n)| {
                let i = self.private_keys.partition_point(|r| r.end <= n);
                if self.private_keys.get(i).is_some_and(|key| key.contains(&n)) {
                    ranges.clear();
                    ranges.push(0..chars[(n - start) as usize].len());
                }
                ranges
            })
            .collect()
    }

    pub fn state(&self, n: u32) -> u8 {
        self.states.get((n as usize).saturating_sub(1)).copied().unwrap_or(syntax::NORMAL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_source_and_plain_text() {
        for name in [
            "readme.MD",
            "app.js",
            "main.ts",
            "Page.tsx",
            "style.css",
            "index.html",
            "Cargo.toml",
            ".env",
            "Dockerfile",
            "build.log",
            "LICENSE",
        ] {
            assert!(supported(Path::new(name)), "{name}");
        }
        for name in ["movie.mp4", "image.png", "report.pdf", "download.zip", "binary"] {
            assert!(!supported(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn stream_mask_survives_jumps_into_a_key() {
        let lines = format!(
            "-----BEGIN PRIVATE KEY-----\n{}-----END PRIVATE KEY-----\nconst next = 0;\n",
            "hidden\n".repeat(500)
        );
        let src = Source::new(lines, syntax::detect("app.ts"));
        assert_eq!(src.redactions(300, 301, "app.ts"), vec![vec![0..6], vec![0..6]]);
        assert!(src.redactions(503, 503, "app.ts")[0].is_empty());
    }

    #[test]
    fn edits_match_full_reindex() {
        use crate::diffedit::{Edit, Pos};

        for (name, text) in [
            ("app.ts", "uno\ndos\ntres\n*/\nfin\n"),
            ("notas.md", "---\r\ntitle: Hola\r\n---\r\ntexto"),
            ("main.py", "uno\ndos\n"),
            ("empty.rs", ""),
        ] {
            let lang = syntax::detect(name);
            let mut src = Source::new(text.into(), lang);
            let mut e = Edit::plain(name.into(), &src);
            let mut check = |e: &mut Edit| {
                assert!(e.update_source(&mut src, lang));
                assert!(!e.update_source(&mut src, lang));
                let expected = e.source(lang);
                assert_eq!(src.text, expected.text);
                assert_eq!(src.starts, expected.starts);
                assert_eq!(src.states, expected.states);
                assert_eq!(src.private_keys, expected.private_keys);
            };
            for s in ["/*", "*/\n", "\"\"\"", "🚀\r\nmañana", "\n```ts\n", "\n-----BEGIN PRIVATE KEY-----\n"] {
                e.place(Pos::default(), false);
                e.replace_selection(s);
                check(&mut e);
                e.place(Pos::new(e.lines() - 1, 0), false);
                e.open_line(false);
                check(&mut e);
                e.cut();
                check(&mut e);
                e.undo();
                check(&mut e);
                e.redo();
                check(&mut e);
            }
            e.select_all();
            e.insert("uno\ndos\ntres");
            check(&mut e);
            e.place(Pos::new(1, 0), false);
            e.cut();
            check(&mut e);
            e.insert("abc");
            e.insert("def");
            check(&mut e);
        }
    }
}
