//! Servicio opcional. Se usa una instalación global, nunca se ejecuta el TypeScript del proyecto.
use super::{Job, Report};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub(super) struct Service {
    child: Child,
    request: mpsc::Sender<Vec<u8>>,
    response: mpsc::Receiver<Report>,
}

impl Service {
    pub(super) fn start(path: &Path) -> Option<Self> {
        if std::env::var_os("MIDTERM_NO_TYPESCRIPT").is_some() {
            return None;
        }
        let root = crate::filetree::project_root(path.parent()?).canonicalize().ok()?;
        let dirs: Vec<_> = crate::home::bin_dirs()
            .into_iter()
            .filter(|p| p.is_absolute())
            .filter_map(|p| p.canonicalize().ok())
            .filter(|p| !p.starts_with(&root) && !p.components().any(|c| c.as_os_str() == "node_modules"))
            .collect();
        let outside = |p: PathBuf| p.canonicalize().ok().filter(|p| !p.starts_with(&root));
        #[cfg(windows)]
        let node = dirs.iter().filter_map(|p| outside(p.join("node.exe"))).find(|p| p.is_file())?;
        #[cfg(unix)]
        let node = dirs.iter().filter_map(|p| outside(p.join("node"))).find(|p| crate::home::is_exec(p))?;
        const TYPESCRIPT: &str = "node_modules/typescript/lib/typescript.js";
        #[cfg(unix)]
        let paths = [
            "/Applications/Visual Studio Code.app/Contents/Resources/app/extensions",
            "/usr/share/code/resources/app/extensions",
            "/usr/lib",
        ];
        #[cfg(not(unix))]
        let paths: [&str; 0] = [];
        let ts = dirs
            .iter()
            .filter_map(|dir| dir.parent().map(|p| p.join("lib")))
            .chain(dirs.iter().filter(|_| cfg!(windows)).cloned())
            .chain(paths.map(PathBuf::from))
            .filter_map(|p| outside(p.join(TYPESCRIPT)))
            .find(|p| p.is_file())?;
        let mut child = crate::os::command(node)
            .current_dir(crate::os::neutral_dir())
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .args(["--max-old-space-size=256", "-e", include_str!("typescript.js"), "--"])
            .arg(ts)
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut input = child.stdin.take()?;
        let mut output = BufReader::new(child.stdout.take()?);
        let (request, rx) = mpsc::channel::<Vec<u8>>();
        let (tx, response) = mpsc::channel();
        let service = Self { child, request, response };
        std::thread::Builder::new()
            .name("typescript-io".into())
            .spawn(move || {
                while let Ok(bytes) = rx.recv() {
                    let mut line = String::new();
                    if input.write_all(&bytes).is_err() || output.read_line(&mut line).is_err() {
                        break;
                    }
                    let Ok(report) = serde_json::from_str(&line) else { break };
                    if tx.send(report).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(service)
    }

    pub(super) fn query(&self, job: &Job) -> Option<Report> {
        let mut bytes = serde_json::to_vec(&(&job.text, job.cursor)).ok()?;
        bytes.push(b'\n');
        self.request.send(bytes).ok()?;
        self.response.recv_timeout(Duration::from_secs(5)).ok()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "necesita Node y TypeScript instalados"]
    fn types_and_members_in_unsaved_text() {
        let path = std::env::temp_dir().join("midterm-utf8.ts");
        let service = Service::start(&path).unwrap();
        let first = "const café = { nombre: '☕' }; const edad: number = 'tres'";
        let second = "/* 🦀 */ café.no";
        let job = Job { revision: 1, text: format!("{first}\n{second}"), cursor: Some((1, second.len())) };
        let report = service.query(&job).unwrap();
        assert_eq!(report.problems[0].col, first.find("edad").unwrap());
        assert_eq!(report.completions.unwrap()[0].0, "nombre");
        let fixed = job.text.replace("'tres'", "3").replace("café.no", "café.nombre");
        let report = service.query(&Job { revision: 2, text: fixed, cursor: None }).unwrap();
        assert!(report.problems.is_empty());
    }
}
