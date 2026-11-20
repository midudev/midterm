//! midterm — una terminal mínima para macOS escrita en Rust.

mod agents;
mod agentstatus;
mod app;
mod archive;
mod blink;
mod blocks;
mod boxdraw;
mod branches;
mod clipboard;
mod config;
mod diff;
mod diffview;
mod draw;
mod font;
mod history;
mod home;
mod i18n;
mod icons;
mod input;
mod keycast;
mod layout;
mod logos;
mod mcp;
mod mcpsetup;
mod notify;
mod palette;
mod pane;
mod peek;
mod ports;
mod procs;
mod prefs;
mod quicklook;
mod redact;
mod renderer;
mod restore;
mod scanner;
mod search;
mod sidebar;
mod smart;
mod sort;
mod syntax;
mod techs;
mod themes;
mod updates;
mod usage;
mod voice;
mod web;
mod webpane;

use std::path::PathBuf;

#[cfg(feature = "memstats")]
pub mod memstats {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicIsize, Ordering};

    pub static ALLOCATED: AtomicIsize = AtomicIsize::new(0);
    pub static PEAK: AtomicIsize = AtomicIsize::new(0);

    pub struct Counting;
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            let n = ALLOCATED.fetch_add(l.size() as isize, Ordering::Relaxed) + l.size() as isize;
            PEAK.fetch_max(n, Ordering::Relaxed);
            unsafe { System.alloc(l) }
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            ALLOCATED.fetch_sub(l.size() as isize, Ordering::Relaxed);
            unsafe { System.dealloc(p, l) }
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
            let d = new as isize - l.size() as isize;
            let n = ALLOCATED.fetch_add(d, Ordering::Relaxed) + d;
            PEAK.fetch_max(n, Ordering::Relaxed);
            unsafe { System.realloc(p, l, new) }
        }
    }

    #[global_allocator]
    static A: Counting = Counting;

    pub fn report() {
        let mb = |v: isize| v as f64 / 1_048_576.0;
        eprintln!(
            "memstats: heap Rust {:.2} MB (pico {:.2} MB)",
            mb(ALLOCATED.load(Ordering::Relaxed)),
            mb(PEAK.load(Ordering::Relaxed))
        );
    }
}

use winit::event_loop::{ControlFlow, EventLoop};

/// The app sets the language when it loads the config; messages printed before that call this.
fn use_config_language() {
    i18n::set_from(&config::Config::load().0.language);
}

fn main() {
    // `midterm mcp`: el servidor MCP que lanzan los agentes (ver `mcp`), sin ventanas. Antes de
    // quitar `MIDTERM_SOCKET`, que es donde se conecta.
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        std::process::exit(mcp::bridge());
    }
    // Viene del Info.plist (LSEnvironment): con ella, malloc devuelve al sistema la memoria que se
    // libera (scrollback que se vacía, pestañas cerradas, la vista de cambios), que en macOS 27 si
    // no se queda en el proceso. Ya la ha leído al arrancar: se quita para que no la hereden las
    // shells ni lo que se ejecute en ellas.
    std::env::remove_var("MallocSpaceEfficient");
    // Si Midterm se abre desde una sesión de Claude Code (su Bash), hereda las marcas de esa
    // sesión y todo `claude` que se lance en sus pestañas se cree hijo de ella: no guarda
    // transcripciones («inherited CLAUDE_CODE_CHILD_SESSION marker») y apunta a un socket muerto.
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
        // El socket de la midterm desde la que se ha abierto esta.
        mcp::ENV,
    ] {
        std::env::remove_var(v);
    }
    let mut cwd: Option<PathBuf> = None;
    let mut diff = false;
    let mut panels = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--cwd" | "-d" | "--working-directory" => cwd = args.next().map(PathBuf::from),
            "--diff" => diff = true,
            "--agents" => panels.push(smart::Kind::Agents),
            "--ports" => panels.push(smart::Kind::Ports),
            "--procs" | "--processes" => panels.push(smart::Kind::Procs),
            "--version" | "-V" => {
                println!("midterm {}", env!("CARGO_PKG_VERSION"));
                return;
            },
            "--help" | "-h" => {
                use_config_language();
                println!("midterm {}\n\n{}", env!("CARGO_PKG_VERSION"), i18n::t(i18n::S::CliHelp));
                return;
            },
            // macOS añade -psn_* al abrir desde el Finder en versiones antiguas.
            _ => {},
        }
    }

    // Las fuentes se cargan en otro hilo mientras AppKit crea la aplicación y la ventana.
    app::App::preload_fonts();
    let mut builder = EventLoop::<pane::UserEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        builder.with_activate_ignoring_other_apps(!app::background());
    }
    let event_loop = match builder.build() {
        Ok(el) => el,
        Err(e) => {
            use_config_language();
            eprintln!("midterm: {}", i18n::tf(i18n::S::StartFailed, &[&e]));
            std::process::exit(1);
        },
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    if config::Config::load().0.agent_tools {
        mcp::start(event_loop.create_proxy());
        mcpsetup::start(event_loop.create_proxy());
    }
    let mut app = app::App::new(event_loop.create_proxy(), cwd);
    updates::start();
    if diff {
        app.start_with_diff();
    }
    app.start_with_panels(panels);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("midterm: {e}");
    }
}
