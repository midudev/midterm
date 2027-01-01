//! Copias de lo que se podría perder: lo editado a mano que no se ha podido guardar al salir y lo
//! que había en un fichero que se reescribe en su sitio. Van en `recovered/`, dentro de la carpeta
//! de datos, y midterm nunca las borra: al arrancar avisa de las que no has visto.

use std::ffi::OsStr;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Su fecha es la de la última vez que se avisó.
const SEEN: &str = ".seen";

pub fn dir() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("midterm-recovered-{}", std::process::id()));
    }
    crate::config::data_dir().join("recovered")
}

/// Guarda `data` en un fichero nuevo, que solo puedes leer tú: la fecha y el nombre de `path`.
pub fn keep(path: &Path, data: &[u8]) -> io::Result<PathBuf> {
    keep_in(&dir(), path, data)
}

fn keep_in(dir: &Path, path: &Path, data: &[u8]) -> io::Result<PathBuf> {
    crate::os::private_dir().create(dir)?;
    let name = path.file_name().unwrap_or(OsStr::new("midterm.txt"));
    let now = crate::restore::local_time(crate::restore::now_secs(), "%Y%m%d-%H%M%S");
    for n in 1..1000 {
        let mut file_name = std::ffi::OsString::from(if n == 1 { format!("{now}-") } else { format!("{now}-{n}-") });
        file_name.push(name);
        let to = dir.join(file_name);
        let mut file = match crate::os::private_file().create_new(true).open(&to) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        if let Err(e) = file.write_all(data).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&to);
            return Err(e);
        }
        return Ok(to);
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Las copias que han aparecido desde la última vez que se preguntó.
pub fn unseen() -> Vec<PathBuf> {
    unseen_in(&dir())
}

fn unseen_in(dir: &Path) -> Vec<PathBuf> {
    let modified = |p: &Path| p.symlink_metadata().and_then(|m| m.modified()).ok();
    let seen = modified(&dir.join(SEEN));
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let new = entries.flatten().map(|e| e.path());
    let mut new: Vec<PathBuf> =
        new.filter(|p| p.file_name() != Some(OsStr::new(SEEN)) && seen.is_none_or(|s| modified(p) > Some(s))).collect();
    crate::sort::ascending(&mut new);
    if !new.is_empty() {
        let _ = crate::os::write_private_cache(&dir.join(SEEN), b"");
    }
    new
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_never_overwrite_and_are_announced_once() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("recovered");
        assert!(unseen_in(&dir).is_empty());
        let a = keep_in(&dir, Path::new("/x/nota.txt"), b"uno").unwrap();
        let b = keep_in(&dir, Path::new("/y/nota.txt"), b"dos").unwrap();
        assert_ne!(a, b);
        assert_eq!((std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap()), (b"uno".to_vec(), b"dos".to_vec()));
        assert!(a.to_str().unwrap().ends_with("-nota.txt"));
        assert_eq!(unseen_in(&dir).len(), 2);
        assert!(unseen_in(&dir).is_empty());
        std::thread::sleep(std::time::Duration::from_millis(20));
        let c = keep_in(&dir, Path::new("otra.txt"), b"tres").unwrap();
        assert_eq!(unseen_in(&dir), vec![c]);
        // Siguen ahí: solo se dejan de anunciar.
        assert!(a.exists() && b.exists());
    }
}
