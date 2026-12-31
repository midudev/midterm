//! Iconos del explorador. Solo se indexan al abrirlo y solo se rasterizan los que se ven.
//! La misma asociación sirve de icono de fichero o de insignia en la esquina de una carpeta.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use crate::agents::Agent;
use crate::logos::{colored, logo, Logo, Paint};

struct Entry {
    files: &'static str,
    extensions: &'static str,
    folders: &'static str,
    dark: Logo,
    light: Option<Logo>,
}

include!("../assets/file-icons/catalog.rs");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Symbol {
    Catalog(u16),
    Agent(Agent),
}

const _: () = assert!(CATALOG.len() <= 1024);

type Index = HashMap<&'static str, u16>;

#[derive(Default)]
struct Catalog {
    files: Index,
    extensions: Index,
    folders: Index,
}

static INDEX: LazyLock<Catalog> = LazyLock::new(|| {
    let mut index = Catalog::default();
    for (i, entry) in CATALOG.iter().enumerate() {
        for (map, keys) in [
            (&mut index.files, entry.files),
            (&mut index.extensions, entry.extensions),
            (&mut index.folders, entry.folders),
        ] {
            map.extend(keys.split_ascii_whitespace().map(|key| (key, i as u16)));
        }
    }
    index
});

/// Claves propias en la caché del renderizador. 512 tamaños por variante de cada diseño,
/// por encima de los sustitutos de UTF-16. Las dos variantes comparten entrada si son iguales.
pub fn artwork(id: u16, dark: bool, size: u32) -> (char, &'static Logo) {
    let entry = &CATALOG[id as usize];
    let light = entry.light.as_ref().filter(|_| !dark);
    let key = 0x10000 + u32::from(id) * 1024 + u32::from(light.is_some()) * 512 + size.min(511);
    (char::from_u32(key).unwrap(), light.unwrap_or(&entry.dark))
}

pub fn of(path: &Path, folder: bool) -> Option<Symbol> {
    let file = path.file_name()?.to_str()?;
    let parent = path.parent().and_then(Path::file_name).and_then(|p| p.to_str()).unwrap_or_default();
    let mut pair = format!("{parent}/{file}");
    pair.make_ascii_lowercase();
    let name = &pair[parent.len() + 1..];
    let table = if folder { &INDEX.folders } else { &INDEX.files };
    // Las reglas específicas de una carpeta (.github/workflows, .config/eslintrc…) van primero.
    if let Some(&id) = table.get(pair.as_str()).or_else(|| table.get(name)) {
        return Some(Symbol::Catalog(id));
    }
    if folder {
        return match name {
            ".codex" | "codex" => Some(Symbol::Agent(Agent::Codex)),
            ".copilot" => Some(Symbol::Agent(Agent::Copilot)),
            ".kiro" => Some(Symbol::Agent(Agent::Kiro)),
            ".amp" => Some(Symbol::Agent(Agent::Amp)),
            ".qwen" => Some(Symbol::Agent(Agent::Qwen)),
            ".openclaw" => Some(Symbol::Agent(Agent::OpenClaw)),
            ".antigravity" => Some(Symbol::Agent(Agent::Antigravity)),
            n if n.ends_with(".lproj") => table.get("i18n").copied().map(Symbol::Catalog),
            n if n.ends_with(".xcodeproj") || n.ends_with(".xcworkspace") => {
                table.get("xcode").copied().map(Symbol::Catalog)
            },
            _ => None,
        };
    }
    let alias = match name {
        "codex.md" => return Some(Symbol::Agent(Agent::Codex)),
        n if n.starts_with(".env.") => ".env.example",
        n if n.starts_with("dockerfile.") || n.starts_with("containerfile.") => "dockerfile",
        n if n.starts_with("readme.") && n.ends_with(".md") => "readme.md",
        n if n.starts_with("license.") => "license",
        n if n.starts_with("tsconfig.") && n.ends_with(".json") => "tsconfig.json",
        n if parent.eq_ignore_ascii_case("workflows")
            && (n.ends_with(".yml") || n.ends_with(".yaml"))
            && path.ancestors().nth(2).and_then(Path::file_name).is_some_and(|p| p.eq_ignore_ascii_case(".github")) =>
        {
            ".github/workflows/*.yml"
        },
        _ => return extension(name).map(Symbol::Catalog),
    };
    table.get(alias).copied().map(Symbol::Catalog)
}

/// Primero el sufijo más largo (p. ej. test.tsx antes que tsx). El catálogo tiene hasta tres
/// componentes. Limitar la búsqueda evita repasar una y otra vez nombres con muchos puntos.
fn extension(name: &str) -> Option<u16> {
    let start = name.rmatch_indices('.').nth(3).map_or(0, |(i, _)| i + 1);
    let tail = &name[start..];
    tail.match_indices('.').find_map(|(i, _)| INDEX.extensions.get(&tail[i + 1..]).copied())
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

    #[test]
    fn catalog_has_visible_art_and_distinct_cache_keys() {
        assert!(INDEX.extensions.keys().all(|ext| ext.matches('.').count() < 3));
        let mut keys = HashSet::new();
        let mut logos = Vec::new();
        for (i, entry) in CATALOG.iter().enumerate() {
            for dark in [true, false] {
                if !dark && entry.light.is_none() {
                    continue;
                }
                let (key, logo) = artwork(i as u16, dark, 16);
                assert!(keys.insert(key));
                logos.push((i, dark, logo));
            }
        }

        // Las claves se comprueban juntas, pero cada variante se puede rasterizar por separado.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
        std::thread::scope(|scope| {
            for batch in logos.chunks(logos.len().div_ceil(threads)) {
                scope.spawn(move || {
                    for &(i, dark, logo) in batch {
                        let art = crate::logos::rasterize(logo, 16);
                        let alpha = art.color.iter().flatten().skip(3).step_by(4);
                        assert!(art.ink.iter().flatten().chain(alpha).any(|a| *a > 64), "icono {i}, dark={dark}");
                    }
                });
            }
        });
    }
}
