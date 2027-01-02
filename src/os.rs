//! OS queries that do not belong to any specific module: accessibility settings, locale, machine
//! hostname, keyboard idle time, shortcut formatting, and whether this is the installed app. One
//! file per OS with the same API: each platform compiles only its own (see docs/linux.md).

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

/// Whether `path` is inside an App Translocation copy: macOS runs a downloaded app from a read-only
/// mount that vanishes on exit until the user moves it out of the folder it was downloaded to.
pub fn translocated(path: &std::path::Path) -> bool {
    path.components().any(|c| c.as_os_str() == "AppTranslocation")
}

/// Tools executed without a terminal (git, agents, code analysis).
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

/// Neutral directory outside the project for tools that must not load project config.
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

    /// With background priority (see `ffi::proc::background`).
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

/// Captures the output of `cmd` after feeding `input` to stdin. If it does not finish within
/// `limit`, kills the command and everything it spawned, returning `TimedOut`.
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
        // On a separate thread: the child may fill stdout/stderr before reading all of stdin.
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let (out, err) = (read_aside(child.stdout.take()), read_aside(child.stderr.take()));
    if let (Ok(stdout), Ok(stderr)) = (out.recv_timeout(left()), err.recv_timeout(left())) {
        // Output pipes closed: the process is finishing up.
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
    // Reaping can also block: a process stuck on an unresponsive disk won't exit until it recovers.
    std::thread::spawn(move || group.terminate(&mut child));
    Err(std::io::ErrorKind::TimedOut.into())
}

/// Reads all of `pipe` on a background thread.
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
    // More data than fits in pipe buffers, round-trip.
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

    // The grandchild writes after a delay unless terminated along with its parent.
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

/// On Unix we restrict permissions at creation time. On Windows, the private AppData profile ACL
/// is inherited; the remote-control key is additionally protected with DPAPI.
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

/// Each window or instance writes to its own temp file on the same volume.
/// If the write fails, the previous complete copy remains intact.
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

/// The lock lives as long as the process holds the file open. Separate instances share the
/// profile, but must not run the same job concurrently.
pub fn profile_lock(name: &str) -> Option<std::fs::File> {
    let base = crate::config::data_dir();
    private_dir().create(&base).ok()?;
    lock_file(&base.join(name))
}

/// For a short update to a profile file: if another instance holds it, waits briefly.
/// Best-effort only: `None` (a filesystem without locking, or a stalled instance) does not block
/// the update.
pub fn wait_lock(path: &std::path::Path) -> Option<std::fs::File> {
    // In tests, never give up early: many threads contend simultaneously on a busy machine.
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

/// Held by another process.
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
    // A concurrent fork in another test may inherit the fd until exec.
    // Check exclusion immediately and only wait if release races with it.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while lock_file(&path).is_none() {
        assert!(std::time::Instant::now() < until, "el bloqueo del perfil sigue activo");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    // A waiter acquires the lock once the holder finishes. Un-lockable paths return immediately.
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

/// Rows returned by `sql` from another program's database, without writing to it. Returns `None`
/// on failure (or if `sqlite3` is unavailable).
///
/// In WAL mode after the owning program exits cleanly, `-shm` is gone, and without it macOS's
/// SQLite refuses to open read-only (error 14). If `-wal` is also absent or empty, all data is in
/// the main database and nobody is writing to it, so `immutable` is safe and needs no `-shm`. If
/// `-wal` is non-empty, `immutable` cannot be used because it would miss those frames.
pub fn sqlite_rows<T: serde::de::DeserializeOwned>(db: &std::path::Path, sql: &str) -> Option<Vec<T>> {
    let query = |mode: &str| {
        let out = sqlite()
            .args([&format!("file:{}?{mode}", db.display()), sql])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        out.status.success().then_some(out.stdout)
    };
    let all_in_db = || {
        let mut wal = db.as_os_str().to_owned();
        wal.push("-wal");
        std::fs::metadata(wal).map_or_else(|e| e.kind() == std::io::ErrorKind::NotFound, |m| m.len() == 0)
    };
    let out = query("mode=ro").or_else(|| all_in_db().then(|| query("mode=ro&immutable=1"))?)?;
    // With no rows, sqlite3 prints nothing at all—not even `[]`.
    if out.is_empty() {
        return Some(Vec::new());
    }
    serde_json::from_slice(&out).ok()
}

#[cfg(unix)]
#[test]
fn reads_wal_databases_of_closed_programs() {
    // Ships with macOS; on Linux, only run if installed.
    if !std::path::Path::new("/usr/bin/sqlite3").exists() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("a.db");
    let side = |ext: &str| dir.path().join(format!("a.db{ext}"));
    let run = |sql: &str| {
        let out = command("/usr/bin/sqlite3").args(["-init", "/dev/null"]).arg(&db).arg(sql).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };
    run("pragma journal_mode=wal; create table t (x text); insert into t values ('uno');");
    let rows = || sqlite_rows::<serde_json::Value>(&db, "select x from t");
    // How a cleanly closed program leaves it: in WAL mode, without the two sidecar files.
    run("pragma wal_checkpoint(truncate);");
    for ext in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(side(ext));
    }
    assert_eq!(std::fs::read(&db).unwrap()[18..20], [2, 2], "sigue en modo WAL");
    assert_eq!(rows(), Some(vec![serde_json::json!({ "x": "uno" })]));
    assert_eq!(sqlite_rows::<serde_json::Value>(&db, "select x from t where x = 'dos'"), Some(Vec::new()));
    assert_eq!(sqlite_rows::<serde_json::Value>(&db, "select x from otra"), None);
    assert_eq!(sqlite_rows::<serde_json::Value>(&dir.path().join("no.db"), "select 1"), None);
}

fn sqlite() -> std::process::Command {
    #[cfg(unix)]
    let mut cmd = command("/usr/bin/sqlite3");
    #[cfg(windows)]
    let mut cmd = command(platform::which("sqlite3.exe").unwrap_or_else(|| platform::system32().join("sqlite3.exe")));
    cmd.args(["-init", if cfg!(windows) { "NUL" } else { "/dev/null" }, "-readonly", "-json"]);
    cmd
}
