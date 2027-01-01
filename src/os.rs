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
    {
        "/".into()
    }
    #[cfg(windows)]
    {
        platform::system32()
    }
}

pub struct ChildGroup {
    #[cfg(windows)]
    job: Option<ffi::proc::Job>,
}

impl ChildGroup {
    pub fn spawn(cmd: &mut std::process::Command) -> std::io::Result<(std::process::Child, Self)> {
        Self::start(cmd, None)
    }

    /// Con la prioridad de segundo plano (ver `ffi::proc::background`).
    pub fn spawn_background(
        cmd: &mut std::process::Command,
        nice: Option<i32>,
    ) -> std::io::Result<(std::process::Child, Self)> {
        ffi::proc::background(cmd, nice);
        Self::start(cmd, nice)
    }

    #[cfg(unix)]
    fn start(cmd: &mut std::process::Command, _nice: Option<i32>) -> std::io::Result<(std::process::Child, Self)> {
        use std::os::unix::process::CommandExt;
        Ok((cmd.process_group(0).spawn()?, Self {}))
    }

    #[cfg(windows)]
    fn start(cmd: &mut std::process::Command, nice: Option<i32>) -> std::io::Result<(std::process::Child, Self)> {
        let (child, job) = ffi::proc::Job::spawn(cmd, nice)?;
        Ok((child, Self { job }))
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

/// La salida de `cmd`, al que se le pasa `input`. Si no acaba en `limit` se cierra con todo lo que
/// haya lanzado y devuelve `TimedOut`.
pub fn output_within(
    cmd: &mut std::process::Command,
    input: Option<Vec<u8>>,
    limit: std::time::Duration,
) -> std::io::Result<std::process::Output> {
    use std::io::Write;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let until = Instant::now() + limit;
    let left = || until.saturating_duration_since(Instant::now());
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    let (mut child, group) = ChildGroup::spawn(cmd.stdout(Stdio::piped()).stderr(Stdio::piped()))?;
    if let (Some(data), Some(mut stdin)) = (input, child.stdin.take()) {
        // En otro hilo: puede llenar su salida antes de haber leído toda la entrada.
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let (out, err) = (read_aside(child.stdout.take()), read_aside(child.stderr.take()));
    if let (Ok(stdout), Ok(stderr)) = (out.recv_timeout(left()), err.recv_timeout(left())) {
        // Ha cerrado su salida: está acabando.
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(std::process::Output { status, stdout: stdout?, stderr: stderr? });
            }
            if left().is_zero() {
                break;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }
    // Recogerlo también puede tardar: bloqueado en un disco que no responde no muere hasta que vuelve.
    std::thread::spawn(move || group.terminate(&mut child));
    Err(std::io::ErrorKind::TimedOut.into())
}

/// Lee `pipe` entero en otro hilo.
fn read_aside(
    pipe: Option<impl std::io::Read + Send + 'static>,
) -> std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let read = pipe.map_or(Ok(0), |mut p| p.read_to_end(&mut all));
        let _ = tx.send(read.map(|_| all));
    });
    rx
}

#[test]
fn output_has_a_deadline_that_reaches_what_the_child_launches() {
    use std::time::{Duration, Instant};
    #[cfg(unix)]
    let shell = |script: &str| {
        let mut cmd = command("/bin/sh");
        cmd.args(["-c", script]);
        cmd
    };
    #[cfg(windows)]
    let shell = |script: &str| {
        use std::os::windows::process::CommandExt;
        let mut cmd = command(platform::system32().join("cmd.exe"));
        cmd.args(["/d", "/c"]).raw_arg(script);
        cmd
    };
    let long = Duration::from_secs(20);
    // Más de lo que cabe en las tuberías, de ida y de vuelta.
    let data = b"0123456789abcde\n".repeat(20_000);
    let out = output_within(&mut shell(if cfg!(windows) { "findstr 0123" } else { "cat" }), Some(data.clone()), long)
        .unwrap();
    assert!(out.status.success());
    #[cfg(unix)]
    assert_eq!(out.stdout, data);
    let out = output_within(&mut shell("echo fallo 1>&2 & exit 3"), None, long).unwrap();
    #[cfg(windows)]
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("fallo"));

    // El nieto escribe al cabo de un rato, salvo que se haya cerrado con su padre.
    let dir = tempfile::tempdir().unwrap();
    let mark = dir.path().join("mark");
    #[cfg(unix)]
    let script = format!("(sleep 1; echo x > '{}') & sleep 30", mark.display());
    #[cfg(windows)]
    let script =
        format!("start /b cmd /d /c \"ping -n 2 127.0.0.1 >nul & echo x> {}\" & ping -n 30 127.0.0.1", mark.display());
    let start = Instant::now();
    let e = output_within(&mut shell(&script), None, Duration::from_millis(300)).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
    assert!(start.elapsed() < Duration::from_secs(10));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!mark.exists(), "lo que lanzó el hijo sigue vivo");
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

/// Cada ventana o instancia escribe en un temporal propio del mismo volumen.
/// Si falla la escritura se sigue viendo la última copia completa.
pub fn write_private_cache(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    private_dir().create(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    persist_profile_file(tmp, path)
}

pub fn persist_profile_file(tmp: tempfile::NamedTempFile, path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    windows::persist_cache(tmp.into_temp_path(), path)?;
    #[cfg(unix)]
    tmp.persist(path)?;
    Ok(())
}

#[test]
fn profile_caches_replace_whole_files_and_leave_unrelated_files_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("midterm/stats.json");
    write_private_cache(&path, b"old").unwrap();
    let other = path.with_extension("json.tmp");
    std::fs::write(&other, b"other").unwrap();
    std::thread::scope(|s| {
        for value in [b"first".as_slice(), b"second"] {
            let path = &path;
            s.spawn(move || {
                for _ in 0..8 {
                    write_private_cache(path, value).unwrap();
                }
            });
        }
    });
    assert!(matches!(std::fs::read(&path).unwrap().as_slice(), b"first" | b"second"));
    assert_eq!(std::fs::read(&other).unwrap(), b"other");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
    }
}

/// El bloqueo vive mientras el proceso conserva el fichero. Las distintas
/// instancias comparten el perfil, pero no deben ejecutar la misma tarea a la vez.
pub fn profile_lock(name: &str) -> Option<std::fs::File> {
    let base = crate::config::data_dir();
    private_dir().create(&base).ok()?;
    lock_file(&base.join(name))
}

/// Para un cambio corto de un fichero del perfil: si lo está haciendo otra instancia, la espera un
/// poco. Es solo un cuidado más: `None` (un disco sin bloqueos, otra instancia parada) no impide
/// hacer el cambio.
pub fn wait_lock(path: &std::path::Path) -> Option<std::fs::File> {
    // En las pruebas, sin rendirse: compiten a la vez muchos hilos en una máquina cargada.
    let limit = if cfg!(test) { 60 } else { 1 };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(limit);
    private_dir().create(path.parent()?).ok()?;
    loop {
        match try_lock(path) {
            Ok(lock) => return Some(lock),
            Err(e) if taken(&e) && std::time::Instant::now() < until => {},
            Err(_) => return None,
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Lo tiene otro.
fn taken(e: &std::io::Error) -> bool {
    #[cfg(windows)]
    const SHARING_VIOLATION: i32 = 32;
    #[cfg(windows)]
    return e.raw_os_error() == Some(SHARING_VIOLATION);
    #[cfg(unix)]
    return e.kind() == std::io::ErrorKind::WouldBlock;
}

pub(crate) fn lock_file(path: &std::path::Path) -> Option<std::fs::File> {
    try_lock(path).ok()
}

fn try_lock(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = private_file();
    options.create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let f = options.open(path)?;
    #[cfg(unix)]
    rustix::fs::flock(&f, rustix::fs::FlockOperation::NonBlockingLockExclusive)?;
    Ok(f)
}

#[test]
fn profile_jobs_are_exclusive_and_release_their_locks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("job.lock");
    let guard = lock_file(&path).unwrap();
    assert!(lock_file(&path).is_none());
    drop(guard);
    // Un fork simultáneo de otra prueba puede conservar el descriptor hasta exec.
    // Comprueba la exclusión de inmediato y espera solo si la liberación coincide con él.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while lock_file(&path).is_none() {
        assert!(std::time::Instant::now() < until, "el bloqueo del perfil sigue activo");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    // Quien puede esperar entra cuando el otro acaba. Sin bloqueos posibles no espera.
    let guard = wait_lock(&path).unwrap();
    std::thread::scope(|s| {
        let waiting = s.spawn(|| wait_lock(&path).is_some());
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(!waiting.is_finished());
        drop(guard);
        assert!(waiting.join().unwrap());
    });
    let start = std::time::Instant::now();
    assert!(wait_lock(dir.path()).is_none());
    assert!(start.elapsed() < std::time::Duration::from_millis(500));
}

pub fn sqlite() -> std::process::Command {
    #[cfg(unix)]
    let mut cmd = command("/usr/bin/sqlite3");
    #[cfg(windows)]
    let mut cmd = command(platform::which("sqlite3.exe").unwrap_or_else(|| platform::system32().join("sqlite3.exe")));
    cmd.args(["-init", if cfg!(windows) { "NUL" } else { "/dev/null" }, "-readonly", "-json"]);
    cmd
}
