//! Archived conversations: an agent archived from the sidebar (or whose pane is manually
//! closed while running) stops running, but we record which agent it was, in which folder,
//! what it was about, what was visible in its terminal, and, if known, its conversation id.
//! From the archive it can be restored (a new tab with what was visible and the conversation
//! resumed: `claude --resume`, `codex resume`, `agy --resume`) or deleted completely.
//!
//! Stored in `~/Library/Application Support/midterm/archive/` (`archive.toml` and one file
//! per terminal), readable only by the user. Every change operates on what is on disk at that
//! moment under a lock, so two open midterm instances do not overwrite each other's archive.
//!
//! Deleting only removes it from here: conversations remain in each agent's own directory
//! (`~/.claude/projects`, `~/.codex/sessions`, `~/.gemini/antigravity-cli`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::agents::Agent;
use crate::config;
use crate::restore::{self, BlockState};

const VERSION: u32 = 1;

/// An archived conversation.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Entry {
    /// Unique in the archive (the timestamp in milliseconds when it was archived).
    pub id: u64,
    /// Which agent it was (`Claude`, `Codex`…, see `Agent`), if recognized.
    pub agent: Option<String>,
    /// Display name ("Claude Code").
    pub name: String,
    /// What it was about: the title the agent set on the tab.
    pub title: Option<String>,
    pub cwd: Option<String>,
    /// Short folder name, as in the agents list.
    pub project: String,
    /// When it was archived, in seconds since 1970.
    pub archived: u64,
    /// Conversation id, for resuming it.
    pub session: Option<String>,
    /// File inside the archive directory containing what was visible in the terminal.
    pub screen: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<BlockState>,
}

impl Entry {
    pub fn agent(&self) -> Option<Agent> {
        let name = self.agent.as_deref()?;
        Agent::ALL.into_iter().find(|a| format!("{a:?}") == name)
    }

    /// What is shown: what it was about or, if unset, who it was.
    pub fn label(&self) -> &str {
        self.title.as_deref().filter(|t| !t.is_empty()).unwrap_or(&self.name)
    }

    /// The command that resumes the conversation (starts with a space: skipped by zsh history).
    pub fn command(&self) -> Option<String> {
        restore::resume_command(self.agent()?, self.session.as_deref()?)
    }

    /// Matches the sidebar search (case-insensitive).
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty()
            || [self.title.as_deref(), Some(self.project.as_str()), Some(self.name.as_str()), self.cwd.as_deref()]
                .into_iter()
                .flatten()
                .any(|s| s.to_lowercase().contains(&q))
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Stored {
    version: u32,
    /// Most recent first.
    entries: Vec<Entry>,
}

/// Archived conversations, most recent first.
#[derive(Default)]
pub struct Archive {
    pub entries: Vec<Entry>,
    dir: PathBuf,
}

impl Archive {
    pub fn load() -> Archive {
        Archive::at(config::data_dir().join("archive"))
    }

    fn at(dir: PathBuf) -> Archive {
        let entries = read(&dir);
        Archive { entries, dir }
    }

    /// Reloads from disk (another midterm instance may have archived something).
    pub fn reload(&mut self) {
        self.entries = read(&self.dir);
    }

    /// Ensures no one else modifies the archive while held. Placed next to the dir, which can be deleted.
    fn lock(&self) -> Option<std::fs::File> {
        crate::os::wait_lock(&self.dir.with_extension("lock"))
    }

    /// Archives `e` along with what was visible in its terminal. Returns its id.
    pub fn add(&mut self, mut e: Entry, screen: &[u8]) -> std::io::Result<u64> {
        let _lock = self.lock();
        crate::os::private_dir().create(&self.dir)?;
        let mut list = match read_checked(&self.dir) {
            Some(list) => list,
            // From another version (or corrupted): set aside instead of overwriting with just this entry.
            None => {
                std::fs::rename(self.dir.join("archive.toml"), free_backup(&self.dir))?;
                Vec::new()
            },
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        e.id = now.max(list.iter().map(|x| x.id + 1).max().unwrap_or(0));
        e.screen = None;
        if !screen.is_empty() {
            let name = format!("{}.ans", e.id);
            let mut f = crate::os::private_file().create(true).truncate(true).open(self.dir.join(&name))?;
            f.write_all(screen)?;
            e.screen = Some(name);
        }
        let id = e.id;
        list.insert(0, e);
        write(&self.dir, &list)?;
        self.entries = list;
        Ok(id)
    }

    /// Returns an entry and what was visible in its terminal (to restore it; then removed with
    /// `forget`).
    pub fn open(&self, id: u64) -> Option<(Entry, Vec<u8>)> {
        let e = self.entries.iter().find(|e| e.id == id)?.clone();
        let screen = e.screen.as_deref().map(|n| self.read_screen(n)).unwrap_or_default();
        Some((e, screen))
    }

    /// Deletes it from the archive without restoring it.
    pub fn forget(&mut self, id: u64) {
        let _lock = self.lock();
        // If the file cannot be understood, better not touch it (it would be rewritten empty).
        let Some(stored) = read_checked(&self.dir) else { return };
        let (gone, list): (Vec<Entry>, Vec<Entry>) = stored.into_iter().partition(|e| e.id == id);
        if let Err(e) = write(&self.dir, &list) {
            elog!("midterm: archive: {e}");
            return;
        }
        for e in &gone {
            self.remove_screen(e);
        }
        self.entries = list;
    }

    /// Deletes the entire archive.
    pub fn clear(&mut self) {
        let _lock = self.lock();
        let _ = std::fs::remove_dir_all(&self.dir);
        self.entries.clear();
    }

    fn read_screen(&self, name: &str) -> Vec<u8> {
        if !safe_name(name) {
            return Vec::new();
        }
        std::fs::read(self.dir.join(name)).unwrap_or_default()
    }

    fn remove_screen(&self, e: &Entry) {
        if let Some(name) = e.screen.as_deref().filter(|n| safe_name(n)) {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
    }
}

/// A filename inside the directory (no paths).
fn safe_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\']) && !name.starts_with('.')
}

fn read(dir: &Path) -> Vec<Entry> {
    read_checked(dir).unwrap_or_default()
}

/// Archived entries; empty if none exist yet. `None` if the file exists but cannot be understood
/// (from another version of midterm, or corrupted): writers must not overwrite it.
fn read_checked(dir: &Path) -> Option<Vec<Entry>> {
    let text = match std::fs::read_to_string(dir.join("archive.toml")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    toml::from_str::<Stored>(&text).ok().filter(|s| s.version == VERSION).map(|s| s.entries)
}

/// Where to move an unrecognized `archive.toml` without overwriting previous backups.
fn free_backup(dir: &Path) -> PathBuf {
    let name = |n: u32| dir.join(if n == 0 { "archive.toml.bak".into() } else { format!("archive.toml.bak{n}") });
    (0..).map(name).find(|p| p.symlink_metadata().is_err()).expect("hay infinitos nombres")
}

/// Written to a temporary file and atomically swapped with the previous one.
fn write(dir: &Path, entries: &[Entry]) -> std::io::Result<()> {
    let text =
        toml::to_string(&Stored { version: VERSION, entries: entries.to_vec() }).map_err(std::io::Error::other)?;
    crate::os::write_private_cache(&dir.join("archive.toml"), text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("midterm-archive-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn entry(title: &str) -> Entry {
        Entry {
            agent: Some("Claude".into()),
            name: "Claude Code".into(),
            title: Some(title.into()),
            cwd: Some("/x/app".into()),
            project: "app".into(),
            session: Some("d8fa8fa6-c2aa".into()),
            ..Default::default()
        }
    }

    #[test]
    fn add_open_forget_and_clear() {
        let dir = scratch("store");
        let mut a = Archive::at(dir.clone());
        assert!(a.entries.is_empty());
        let one = a.add(entry("uno"), b"hola\r\n").unwrap();
        let two = a.add(entry("dos"), b"").unwrap();
        assert_ne!(one, two);
        // Most recent first, and still there when reloaded.
        let back = Archive::at(dir.clone());
        assert_eq!(back.entries.iter().map(|e| e.label()).collect::<Vec<_>>(), ["dos", "uno"]);
        let (e, screen) = a.open(one).unwrap();
        assert_eq!((e.label(), screen.as_slice()), ("uno", &b"hola\r\n"[..]));
        a.forget(one);
        assert!(!dir.join(format!("{one}.ans")).exists());
        assert_eq!(a.entries.len(), 1);
        a.forget(two);
        assert!(a.entries.is_empty() && Archive::at(dir.clone()).entries.is_empty());
        a.add(entry("tres"), b"x").unwrap();
        a.clear();
        assert!(!dir.exists() && a.entries.is_empty());
        let _ = std::fs::remove_file(dir.with_extension("lock"));
    }

    #[test]
    fn keeps_an_archive_it_cannot_read() {
        // From a newer version of midterm: neither `forget` nor `add` overwrites it.
        let dir = scratch("other-version");
        std::fs::create_dir_all(&dir).unwrap();
        let newer = "version = 999\n[[entries]]\nid = 1\n";
        std::fs::write(dir.join("archive.toml"), newer).unwrap();
        let mut a = Archive::at(dir.clone());
        a.forget(1);
        assert_eq!(std::fs::read_to_string(dir.join("archive.toml")).unwrap(), newer);
        a.add(entry("uno"), b"").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("archive.toml.bak")).unwrap(), newer);
        assert_eq!(Archive::at(dir.clone()).entries.len(), 1);
        // Another unrecognized file does not clobber the one already set aside.
        std::fs::write(dir.join("archive.toml"), "roto =").unwrap();
        a.add(entry("dos"), b"").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("archive.toml.bak")).unwrap(), newer);
        assert_eq!(std::fs::read_to_string(dir.join("archive.toml.bak1")).unwrap(), "roto =");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(dir.with_extension("lock"));
    }

    #[test]
    fn several_midterms_archive_at_once_without_losing_any() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("archive");
        let gone = Archive::at(dir.clone()).add(entry("fuera"), b"x").unwrap();
        std::thread::scope(|s| {
            for n in 0..4 {
                let dir = dir.clone();
                s.spawn(move || {
                    let mut a = Archive::at(dir);
                    for i in 0..8 {
                        a.add(entry(&format!("{n}-{i}")), format!("{n}-{i}").as_bytes()).unwrap();
                        a.forget(gone);
                    }
                });
            }
        });
        let a = Archive::at(dir.clone());
        let ids: std::collections::HashSet<u64> = a.entries.iter().map(|e| e.id).collect();
        assert_eq!((a.entries.len(), ids.len()), (32, 32));
        for e in &a.entries {
            let (_, screen) = a.open(e.id).unwrap();
            assert_eq!(e.label().as_bytes(), screen);
        }
    }

    #[test]
    fn resume_commands() {
        let mut e = entry("x");
        assert_eq!(e.command().as_deref(), Some(" claude --resume d8fa8fa6-c2aa"));
        e.agent = Some("Codex".into());
        assert_eq!(e.command().as_deref(), Some(" codex resume d8fa8fa6-c2aa"));
        e.agent = Some("Antigravity".into());
        assert_eq!(e.command().as_deref(), Some(" agy --resume d8fa8fa6-c2aa"));
        e.session = Some("$(rm -rf)".into());
        assert_eq!(e.command(), None);
        e.session = Some("abc".into());
        e.agent = Some("Gemini".into());
        assert_eq!(e.command(), None);
        assert_eq!(e.agent(), Some(Agent::Gemini));
        e.title = None;
        assert_eq!(e.label(), "Claude Code");
        assert!(e.matches("APP") && e.matches("claude") && !e.matches("nada"));
    }
}
