//! Lo que la app pregunta al sistema y no es de ningún módulo en concreto: ajustes de
//! accesibilidad, idioma, nombre de la máquina, cuánto llevas sin tocar el teclado, cómo se
//! escriben los atajos y si es la app instalada. Un fichero por sistema, con las mismas
//! funciones: cada uno compila solo el suyo (ver docs/linux.md).

#[cfg(any(windows, target_os = "linux"))]
mod shortcuts;
#[cfg(any(windows, target_os = "linux"))]
pub use shortcuts::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

/// Herramientas que se ejecutan sin terminal (git, agentes, análisis de código).
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let cmd = std::process::Command::new(program);
    #[cfg(windows)]
    let cmd = {
        let mut cmd = cmd;
        ffi::proc::background(&mut cmd, None);
        cmd
    };
    cmd
}

/// Directorio ajeno al proyecto para las herramientas que no deben cargar su configuración.
pub fn neutral_dir() -> std::path::PathBuf {
    #[cfg(unix)]
    { "/".into() }
    #[cfg(windows)]
    { platform::system32() }
}

pub struct ChildGroup {
    #[cfg(windows)]
    job: Option<ffi::proc::Job>,
}

impl ChildGroup {
    pub fn spawn(cmd: &mut std::process::Command) -> std::io::Result<(std::process::Child, Self)> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd.spawn()?;
        let group = Self {
            #[cfg(windows)]
            job: ffi::proc::Job::for_child(&child),
        };
        Ok((child, group))
    }

    pub fn terminate(self, child: &mut std::process::Child) {
        #[cfg(unix)]
        let _ =
            rustix::process::kill_process_group(rustix::process::Pid::from_child(child), rustix::process::Signal::KILL);
        #[cfg(windows)]
        {
            if let Some(job) = self.job {
                job.terminate();
            }
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

/// En Unix limitamos los permisos desde la creación. En Windows se hereda la ACL
/// del perfil privado de AppData; la clave del control remoto se protege además con DPAPI.
pub fn private_dir() -> std::fs::DirBuilder {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true);
    builder
}

pub fn private_file() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.write(true);
    options
}

pub fn sqlite() -> std::process::Command {
    #[cfg(unix)]
    let mut cmd = command("/usr/bin/sqlite3");
    #[cfg(windows)]
    let mut cmd = command(platform::which("sqlite3.exe").unwrap_or_else(|| platform::system32().join("sqlite3.exe")));
    cmd.args(["-init", if cfg!(windows) { "NUL" } else { "/dev/null" }, "-readonly", "-json"]);
    cmd
}
