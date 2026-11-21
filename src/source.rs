//! Texto fuente indexado para los visores de ficheros y de cambios.

use std::io::Read;
use std::ops::Range;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::i18n::{t, tf, S};
use crate::syntax::{self, Lang};

/// El visor admite los lenguajes conocidos y algunos formatos de texto plano.
/// Los medios, documentos y ejecutables siguen el flujo de apertura del sistema.
pub fn supported(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    syntax::detect(&name).name != syntax::PLAIN.name
        || matches!(name.rsplit('.').next().unwrap_or(""), "txt" | "log" | "csv" | "tsv")
        || matches!(name.as_str(), "readme" | "license" | "changelog")
}

/// Lee en el hilo de carga. El límite también se aplica si el fichero crece durante la lectura.
pub fn load(path: &Path, lang: &Lang) -> Result<Source, String> {
    const LIMIT: u64 = 32 << 20;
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

/// Se puede escribir (si no, el visor lo abre de solo lectura).
pub fn writable(path: &Path) -> bool {
    rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok()
}

/// Índices de línea y estado léxico al inicio de cada una.
pub struct Source {
    text: String,
    starts: Vec<u32>,
    states: Vec<u8>,
    private_keys: Vec<Range<u32>>,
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
        let mut src = Source { text, starts, states: Vec::new(), private_keys: Vec::new() };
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

    pub fn lines(&self) -> u32 {
        self.starts.len() as u32
    }

    /// El texto tal cual se leyó (con sus saltos de línea).
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Línea `n` (desde 1), sin el salto final.
    pub fn line(&self, n: u32) -> &str {
        let i = (n as usize).saturating_sub(1);
        let Some(&s) = self.starts.get(i) else { return "" };
        let e = self.starts.get(i + 1).map(|&e| e as usize).unwrap_or(self.text.len());
        let l = &self.text[s as usize..e];
        let l = l.strip_suffix('\n').unwrap_or(l);
        l.strip_suffix('\r').unwrap_or(l)
    }

    /// Se incluyen las asignaciones vecinas para detectar bloques de entorno incluso si
    /// empiezan fuera de pantalla; las claves privadas ya están localizadas en el índice.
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
}
