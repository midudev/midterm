//! midterm — a minimal terminal for macOS, Linux, and Windows written in Rust. The executable,
//! which only sets the version, lives in `src/bin/midterm.rs`.

// Anything requiring unsafe C or Objective-C lives in `crates/ffi` behind safe wrappers:
// the compiler forbids unsafe code in this crate.
#![forbid(unsafe_code)]

/// `eprintln!` without panicking (which would close the app and all its sessions) if writing
/// fails: the terminal that launched midterm may have already closed.
macro_rules! elog {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

mod agents;
mod agentstatus;
mod analysis;
mod anim;
mod app;
mod appupdate;
mod archive;
mod aside;
mod asking;
mod blink;
mod blocks;
mod boxdraw;
mod branches;
mod clipboard;
mod codexresume;
mod config;
mod confirm;
mod contextmenu;
mod dialog;
mod diff;
mod diffedit;
mod diffview;
mod draw;
mod fileicons;
mod filetree;
mod font;
mod gitrun;
mod gitsafe;
mod goal;
mod guard;
mod history;
mod home;
mod i18n;
mod icons;
mod images;
mod input;
mod keybindings;
mod keycast;
mod layout;
mod layouts;
mod ligatures;
mod logos;
mod mcp;
mod mcpsetup;
mod menu;
mod models;
mod notify;
mod os;
mod palette;
mod pane;
mod peek;
mod ports;
mod prefs;
mod procs;
mod projectsearch;
mod promptinput;
mod quake;
mod queue;
mod quicklook;
mod redact;
mod remote;
mod renderer;
mod rescue;
mod restore;
mod scanner;
mod search;
mod sidebar;
mod smart;
mod sort;
mod source;
mod ssh;
mod stats;
mod syntax;
mod tabmotion;
mod techs;
mod themes;
mod updates;
mod urls;
mod usage;
mod voice;
mod web;
mod webpane;
mod webpip;
mod worktree;

use std::path::PathBuf;
use std::sync::OnceLock;

#[cfg(not(feature = "memstats"))]
extern crate midterm_alloc as _;

#[cfg(feature = "memstats")]
mod memstats {
    use std::sync::atomic::Ordering;

    pub use ffi::alloc::{ALLOCATED, PEAK};

    #[global_allocator]
    static A: ffi::alloc::Counting = ffi::alloc::Counting;

    pub fn report() {
        let mb = |v: isize| v as f64 / 1_048_576.0;
        elog!(
            "memstats: heap Rust {:.2} MB (pico {:.2} MB)",
            mb(ALLOCATED.load(Ordering::Relaxed)),
            mb(PEAK.load(Ordering::Relaxed))
        );
    }
}

use winit::event_loop::{ControlFlow, EventLoop};

static VERSION: OnceLock<&str> = OnceLock::new();

/// Version from `Cargo.toml`. Provided by the executable so bumping it does not recompile the library.
fn version() -> &'static str {
    VERSION.get().copied().unwrap_or("0.0.0")
}

/// The app sets the language when it loads the config; messages printed before that call this.
fn use_config_language() {
    i18n::set_from(&config::Config::load().0.language);
}

fn cli_error(message: impl std::fmt::Display) -> ! {
    #[cfg(windows)]
    ffi::win32::attach_cli();
    elog!("midterm: {message}");
    std::process::exit(2);
}

// ConPTY requires an absolute path. An invalid explicit directory must fail
// before opening the window, without falling back to a previous session's path.
fn cli_directory(dir: &std::path::Path) -> std::io::Result<PathBuf> {
    let path = std::path::absolute(dir)?;
    if !path.metadata()?.is_dir() {
        return Err(std::io::ErrorKind::NotADirectory.into());
    }
    Ok(path)
}

pub fn run(version: &'static str) {
    let _ = VERSION.set(version);
    #[cfg(windows)]
    ffi::win32::harden_dll_search();
    // `midterm mcp`: the MCP server spawned by agents (see `mcp`), headless. Checked before
    // removing `MIDTERM_SOCKET`, which it connects to.
    let first = std::env::args_os().nth(1);
    if first.as_deref() == Some("mcp".as_ref()) {
        std::process::exit(mcp::bridge());
    }
    // `midterm --finish-update <pid> <kind> <staged> <target>`: finishes an update on exit.
    if first.as_deref() == Some(appupdate::FINISH_FLAG.as_ref()) {
        let args: Vec<_> = std::env::args_os().collect();
        std::process::exit(appupdate::finish(&args));
    }
    // Set in Info.plist (LSEnvironment): makes malloc return freed memory to the OS (cleared
    // scrollback, closed tabs, diff view), which on macOS 27 otherwise stays resident in the
    // process. Already read at startup, so remove it to avoid leaking into child shells and commands.
    std::env::remove_var("MallocSpaceEfficient");
    // If Midterm is launched from a Claude Code session (its Bash tool), it inherits that session's
    // markers and every `claude` started in its tabs thinks it is a child session: it skips saving
    // transcripts ("inherited CLAUDE_CODE_CHILD_SESSION marker") and points at a dead socket.
    for v in [
        "CLAUDECODE",
        "CLAUDE_PID",
        "CLAUDE_EFFORT",
        "CLAUDE_CODE_CHILD_SESSION",
        "CLAUDE_CODE_CHILD_NOTES_DIR",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_SESSION_ATTENDED",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_EXECPATH",
        "CLAUDE_CODE_MESSAGING_SOCKET",
        "CLAUDE_CODE_MESSAGING_TOKEN",
        // Socket of the parent midterm instance that launched this one.
        mcp::ENV,
    ] {
        std::env::remove_var(v);
    }
    let mut cwd: Option<PathBuf> = None;
    let mut diff = false;
    let mut panels = Vec::new();
    let mut args = std::env::args_os().skip(1);
    while let Some(a) = args.next() {
        match a.to_string_lossy().as_ref() {
            "--cwd" | "-d" | "--working-directory" => {
                let Some(dir) = args.next().filter(|d| !d.is_empty()) else {
                    cli_error("--cwd <directory>");
                };
                let path =
                    cli_directory(dir.as_ref()).unwrap_or_else(|e| cli_error(format_args!("--cwd {dir:?}: {e}")));
                cwd = Some(path);
            },
            #[cfg(windows)]
            "--shell" => {
                let Some(shell) = args.next().and_then(|s| s.into_string().ok()).filter(|s| !s.is_empty()) else {
                    cli_error("--shell <profile>");
                };
                if let Err(e) = pane::windows::resolve(&shell) {
                    cli_error(e);
                }
                let _ = pane::windows::SHELL.set(shell);
            },
            "--diff" => diff = true,
            "--agents" => panels.push(smart::Kind::Agents),
            "--ports" => panels.push(smart::Kind::Ports),
            "--procs" | "--processes" => panels.push(smart::Kind::Procs),
            "--version" | "-V" => {
                #[cfg(windows)]
                ffi::win32::attach_cli();
                println!("midterm {version}");
                return;
            },
            "--licenses" => {
                #[cfg(windows)]
                ffi::win32::attach_cli();
                use std::io::Write;
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(
                    concat!(
                        "Midterm\n",
                        include_str!("../LICENSE"),
                        "\nMaterial Icon Theme\n",
                        include_str!("../assets/file-icons/LICENSE"),
                        "\n",
                        include_str!("../assets/LICENSE-Icons.txt"),
                        "\n",
                        include_str!("../assets/THIRD-PARTY-NOTICES.txt"),
                    )
                    .as_bytes(),
                );
                #[cfg(unix)]
                let _ = out.write_all(concat!("\nHack\n", include_str!("../assets/fonts/LICENSE-Hack.md")).as_bytes());
                #[cfg(target_os = "linux")]
                let _ = out.write_all(
                    concat!("\nCantarell\n", include_str!("../assets/fonts/LICENSE-Cantarell.txt")).as_bytes(),
                );
                return;
            },
            "--help" | "-h" => {
                #[cfg(windows)]
                ffi::win32::attach_cli();
                use_config_language();
                println!("midterm {version}\n\n{}", i18n::t(i18n::S::CliHelp));
                #[cfg(windows)]
                println!("  --shell   pwsh | powershell | cmd | git-bash | wsl[:distro] | <.exe>");
                return;
            },
            // macOS passes -psn_* when launched from Finder on older versions.
            _ => {},
        }
    }

    // Fonts are loaded on a background thread while AppKit creates the application and window.
    app::App::preload_fonts();
    let mut builder = EventLoop::<pane::UserEvent>::with_user_event();
    os::event_loop(&mut builder, app::background());
    let event_loop = match builder.build() {
        Ok(el) => el,
        Err(e) => {
            use_config_language();
            elog!("midterm: {}", i18n::tf(i18n::S::StartFailed, &[&e]));
            std::process::exit(1);
        },
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = app::App::new(event_loop.create_proxy(), cwd);
    app.configure_agent_tools();
    app.start_updates();
    if diff {
        app.start_with_diff();
    }
    app.start_with_panels(panels);
    if let Err(e) = event_loop.run_app(&mut app) {
        elog!("midterm: {e}");
    }
}

#[test]
fn cli_requires_an_existing_directory_and_resolves_relative_paths() {
    use std::io::ErrorKind;
    use std::path::Path;

    assert_eq!(cli_directory(Path::new(".")).unwrap(), std::env::current_dir().unwrap());
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("código & pruebas");
    assert_eq!(cli_directory(&path).unwrap_err().kind(), ErrorKind::NotFound);
    std::fs::write(&path, "file").unwrap();
    assert_eq!(cli_directory(&path).unwrap_err().kind(), ErrorKind::NotADirectory);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert_eq!(cli_directory(&path).unwrap(), path);
}
