//! Linux desktop trash (freedesktop.org Trash specification): moves the file into `files/` and
//! records its original location in `info/`, so any file manager can restore it. Always uses
//! `rename` on the same filesystem—never copies or permanently deletes.

use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub fn trash(path: &Path) -> io::Result<()> {
    // `data_dir` is `$XDG_DATA_HOME/midterm`.
    let home = platform::data_dir().parent().ok_or(io::ErrorKind::NotFound)?.join("Trash");
    let uid = rustix::process::getuid().as_raw();
    trash_in(path, &home, uid)
}

/// `home`: the user's home trash directory, valid for files on the same filesystem.
fn trash_in(path: &Path, home: &Path, uid: u32) -> io::Result<()> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    // Delete the symlink itself, not its target: canonicalize only the parent directory.
    let path = path.parent().ok_or(io::ErrorKind::InvalidInput)?.canonicalize()?.join(name);
    let dev = path.symlink_metadata()?.dev();
    crate::os::private_dir().create(home)?;
    let (dir, original) = if home.metadata()?.dev() == dev {
        (home.to_path_buf(), path.clone())
    } else {
        // Different filesystem: trash lives at its mount root, with paths stored relative to it.
        let top = path.ancestors().skip(1).take_while(|p| p.metadata().is_ok_and(|m| m.dev() == dev)).last();
        let top = top.ok_or(io::ErrorKind::NotFound)?;
        (shared(top, uid).unwrap_or_else(|| top.join(format!(".Trash-{uid}"))), path.strip_prefix(top).unwrap().into())
    };
    let (files, info) = (dir.join("files"), dir.join("info"));
    for dir in [&dir, &files, &info] {
        crate::os::private_dir().create(dir)?;
    }
    for n in 1..1000 {
        let mut name = name.to_os_string();
        if n > 1 {
            name.push(format!(".{n}"));
        }
        // Creating `.trashinfo` atomically reserves the name.
        let mut info_name = name.clone();
        info_name.push(".trashinfo");
        let info = info.join(info_name);
        let mut file = match crate::os::private_file().create_new(true).open(&info) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let now = crate::restore::local_time(crate::restore::now_secs(), "%Y-%m-%dT%H:%M:%S");
        let text = format!("[Trash Info]\nPath={}\nDeletionDate={now}\n", encode(&original));
        let to = files.join(name);
        let moved = file.write_all(text.as_bytes()).and_then(|()| {
            // `rename` would overwrite an orphan file missing its `.trashinfo`.
            if to.symlink_metadata().is_ok() {
                Err(io::ErrorKind::AlreadyExists.into())
            } else {
                std::fs::rename(&path, &to)
            }
        });
        match moved {
            Ok(()) => return Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&info);
                if e.kind() != io::ErrorKind::AlreadyExists {
                    return Err(e);
                }
            },
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Shared top-level trash directory (`.Trash`) with a subdirectory per user. Created by the
/// administrator; per spec, must not be used without the sticky bit or if it is a symlink.
fn shared(top: &Path, uid: u32) -> Option<PathBuf> {
    let dir = top.join(".Trash");
    let meta = dir.symlink_metadata().ok()?;
    (meta.is_dir() && meta.permissions().mode() & 0o1000 != 0).then(|| dir.join(uid.to_string()))
}

/// URL-encodes the path as required in `.trashinfo`.
fn encode(path: &Path) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trashed_files_can_be_restored() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (home, file) = (root.join("data/Trash"), root.join("mi nota ñ.txt"));
        for text in ["uno", "dos"] {
            std::fs::write(&file, text).unwrap();
            trash_in(&file, &home, 1000).unwrap();
            assert!(!file.exists());
        }
        // Two files with the same name do not overwrite each other.
        assert_eq!(std::fs::read_to_string(home.join("files/mi nota ñ.txt")).unwrap(), "uno");
        assert_eq!(std::fs::read_to_string(home.join("files/mi nota ñ.txt.2")).unwrap(), "dos");
        let info = std::fs::read_to_string(home.join("info/mi nota ñ.txt.trashinfo")).unwrap();
        let path = format!("Path={}/mi%20nota%20%C3%B1.txt\n", encode(&root));
        assert!(info.starts_with("[Trash Info]\n") && info.contains(&path), "{info}");
        assert!(info.contains("\nDeletionDate=20"), "{info}");
    }

    #[test]
    fn another_disk_uses_its_own_trash() {
        let (here, shm) = (tempfile::tempdir().unwrap(), Path::new("/dev/shm"));
        let Ok(there) = tempfile::tempdir_in(shm) else { return };
        if here.path().metadata().unwrap().dev() == shm.metadata().unwrap().dev() {
            return;
        }
        let file = there.path().join("nota");
        std::fs::write(&file, "x").unwrap();
        // Non-existent UID: does not touch any real user's trash.
        let uid = 1_000_000 + std::process::id();
        trash_in(&file, &here.path().join("Trash"), uid).unwrap();
        let bin = shm.join(format!(".Trash-{uid}"));
        let info = std::fs::read_to_string(bin.join("info/nota.trashinfo"));
        let moved = std::fs::read_to_string(bin.join("files/nota"));
        std::fs::remove_dir_all(&bin).unwrap();
        assert_eq!(moved.unwrap(), "x");
        let name = there.path().file_name().unwrap().to_str().unwrap();
        assert!(info.unwrap().contains(&format!("\nPath={name}/nota\n")));
    }

    #[test]
    fn nothing_is_lost_when_it_cannot_be_trashed() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("nota");
        std::fs::write(&file, "x").unwrap();
        std::fs::write(tmp.path().join("Trash"), "no es una carpeta").unwrap();
        assert!(trash_in(&file, &tmp.path().join("Trash"), 1000).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "x");
    }
}
