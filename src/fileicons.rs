//! Iconos del explorador: traduce las coincidencias de agente del catálogo de `midterm-icons`.

use std::path::Path;

use crate::agents::Agent;
pub use midterm_icons::fileicons::artwork;
use midterm_icons::fileicons::{lookup, Match};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Symbol {
    Catalog(u16),
    Agent(Agent),
}

pub fn of(path: &Path, folder: bool) -> Option<Symbol> {
    match lookup(path, folder)? {
        Match::Catalog(id) => Some(Symbol::Catalog(id)),
        Match::Agent(key) => Some(Symbol::Agent(match key {
            "codex" => Agent::Codex,
            "copilot" => Agent::Copilot,
            "kiro" => Agent::Kiro,
            "amp" => Agent::Amp,
            "qwen" => Agent::Qwen,
            "openclaw" => Agent::OpenClaw,
            "antigravity" => Agent::Antigravity,
            _ => return None,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn file(name: &str) -> Symbol {
        of(Path::new(name), false).unwrap_or_else(|| panic!("sin icono para {name}"))
    }

    #[test]
    fn file_names_and_specific_suffixes_win() {
        assert_eq!(file("src/main.rs"), file("Cargo.toml"));
        assert_eq!(file("Cargo.lock"), file("rustfmt.toml"));
        assert_eq!(file("Dockerfile.custom"), file("Dockerfile"));
        assert_eq!(file("README.es.md"), file("Readme.MD"));
        assert_eq!(file(".env.local.private"), file(".env.example"));
        assert_eq!(file("App.tsx"), file("src/Widget.TSX"));
        assert_ne!(file("vite.config.ts"), file("index.ts"));
        assert_ne!(file("app.section.button.test.tsx"), file("App.tsx"));
        assert_ne!(file("types.d.ts"), file("types.ts"));
        assert_ne!(file(".github/workflows/build.yml"), file("workflows/build.yml"));
        assert_ne!(file(".github/FUNDING.yml"), file("FUNDING.yml"));
        assert_ne!(file("README.md"), file("manual.md"));
        for name in [".gitignore", "Makefile", "LICENSE", "Info.plist", "photo.PNG", "song.mp3", "font.woff2", "a.zip"]
        {
            file(name);
        }
        assert_eq!(of(Path::new("unknown.midterm_xyz"), false), None);
        assert_eq!(of(Path::new("node_modules"), false), None);
    }

    #[test]
    fn folder_badges() {
        let mut badges = HashSet::new();
        for name in ["node_modules", ".claude", ".github", ".cargo", "assets", "src", "docs", "es.lproj"] {
            let Some(Symbol::Catalog(id)) = of(Path::new(name), true) else { panic!("{name}") };
            assert!(badges.insert(id), "{name}");
        }
        assert_eq!(of(Path::new("repo/.codex"), true), Some(Symbol::Agent(Agent::Codex)));
        assert_eq!(of(Path::new("not-a-file.ts"), true), None);
    }
}
