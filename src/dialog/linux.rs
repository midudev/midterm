//! Linux: whichever native dialog is available, run on a background thread: `zenity` (GNOME and
//! most desktops), `kdialog` (KDE), or nothing if neither is installed (requesting the desktop
//! portal over D-Bus would require an extra dependency). On WSL, install via `apt install zenity`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use winit::window::Window;

/// Pick files (multiple) or a folder, starting in `dir`. `done` is called from another thread.
pub fn pick(_window: Option<&Window>, folder: bool, dir: Option<&Path>, done: impl Fn(Vec<PathBuf>) + Send + 'static) {
    let Some(mut cmd) = command(folder, dir, platform::in_path) else { return };
    let _ = std::thread::Builder::new().name("pick".into()).spawn(move || {
        let Ok(out) = cmd.stdin(Stdio::null()).stderr(Stdio::null()).output() else { return };
        // Cancelling exits with status 1 and no output.
        if !out.status.success() {
            return;
        }
        let paths = parse(&String::from_utf8_lossy(&out.stdout));
        if !paths.is_empty() {
            done(paths);
        }
    });
}

/// Dialog command. Both tools separate selected files with a newline.
fn command(folder: bool, dir: Option<&Path>, has: impl Fn(&str) -> bool) -> Option<Command> {
    let start = dir.map(|d| format!("{}/", d.display()));
    if has("zenity") {
        let mut cmd = Command::new("zenity");
        cmd.args(["--file-selection", "--separator=\n"]);
        if folder {
            cmd.arg("--directory");
        } else {
            cmd.arg("--multiple");
        }
        if let Some(s) = &start {
            cmd.arg(format!("--filename={s}"));
        }
        return Some(cmd);
    }
    if has("kdialog") {
        let mut cmd = Command::new("kdialog");
        if folder {
            cmd.arg("--getexistingdirectory");
        } else {
            cmd.args(["--getopenfilename", "--multiple", "--separate-output"]);
        }
        cmd.arg(start.as_deref().unwrap_or("."));
        return Some(cmd);
    }
    None
}

fn parse(out: &str) -> Vec<PathBuf> {
    out.lines().map(str::trim_end).filter(|l| l.starts_with('/')).map(PathBuf::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_whoever_is_there() {
        let args = |c: &Command| c.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
        let zenity = command(true, Some(Path::new("/home/a")), |p| p == "zenity").unwrap();
        assert_eq!(zenity.get_program(), "zenity");
        assert!(args(&zenity).contains(&"--directory".to_string()));
        assert!(args(&zenity).contains(&"--filename=/home/a/".to_string()));
        let kde = command(false, None, |p| p == "kdialog").unwrap();
        assert_eq!(args(&kde), ["--getopenfilename", "--multiple", "--separate-output", "."]);
        assert!(command(true, None, |_| false).is_none());
    }

    #[test]
    fn reads_the_chosen_paths() {
        assert_eq!(parse("/a/b c\n/d\n"), vec![PathBuf::from("/a/b c"), PathBuf::from("/d")]);
        assert!(parse("\n").is_empty());
    }
}
