//! Project files for the sidebar (the view lives in `sidebar::tree`): what is in each folder,
//! what git reports as changed or ignored, and the full list for the file finder.
//!
//! Expanding a folder reads it synchronously (`read_dir`: a few microseconds); git queries and
//! re-reading all expanded folders run on a background thread (`spawn`), returning as
//! `UserEvent::Files`. `git status` runs without `--ignored` (which walks ignored directories:
//! 25x slower in this very repo), and ignored entries are checked with `git check-ignore` only
//! for what is currently visible.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use winit::event_loop::EventLoopProxy;

use crate::diff::Status;
use crate::pane::UserEvent;

/// Maximum number of entries read per folder; anything beyond this is skipped.
pub const MAX_ENTRIES: usize = 5000;
/// Maximum number of files indexed by the finder (and, outside a repo, maximum folders walked).
const MAX_FILES: usize = 50_000;
const MAX_WALK_DIRS: usize = 5000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
}

/// Git status information for the project.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Git {
    pub branch: String,
    /// Changed files, relative to the root.
    marks: HashMap<String, Status>,
    /// Whole untracked folders (git does not list their contents), with a trailing `/`.
    dir_marks: Vec<(String, Status)>,
    /// Folders containing changes, relative and without a trailing `/`.
    dirty: HashSet<String>,
    /// Ignored paths among those read (relative and without a trailing `/`).
    ignored: HashSet<String>,
}

impl Git {
    /// Status of `rel` (or of the untracked folder containing it).
    pub fn mark(&self, rel: &str) -> Option<Status> {
        if let Some(m) = self.marks.get(rel) {
            return Some(*m);
        }
        self.dir_marks.iter().find(|(d, _)| rel.starts_with(d.as_str())).map(|(_, m)| *m)
    }

    /// Whether there are changes inside the folder `rel`.
    pub fn dirty(&self, rel: &str) -> bool {
        self.dirty.contains(rel)
    }

    /// Whether git ignores `rel` (or an ancestor folder containing it).
    pub fn ignored(&self, rel: &str) -> bool {
        self.ignored.contains(rel) || ancestors(rel).any(|a| self.ignored.contains(a))
    }
}

/// Ancestor folders containing `rel`, from innermost to outermost (excluding the root).
fn ancestors(rel: &str) -> impl Iterator<Item = &str> {
    let mut cur = rel;
    std::iter::from_fn(move || {
        let i = cur.rfind('/')?;
        cur = &cur[..i];
        Some(cur)
    })
}

/// Project root for `cwd`: the repository root (first ancestor with `.git`, not going above
/// the home directory), or `cwd` itself if none is found.
pub fn project_root(cwd: &Path) -> PathBuf {
    let home = crate::config::home_dir();
    for dir in cwd.ancestors() {
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        if dir == home {
            break;
        }
    }
    cwd.to_path_buf()
}

/// Whether `path` is the root of a repository.
pub fn is_repo(path: &Path) -> bool {
    path.join(".git").exists()
}

/// Always hidden: OS clutter.
fn hidden(name: &str) -> bool {
    name == ".DS_Store"
}

/// Folders first, then files; each group sorted case-insensitively by name.
fn sort_entries(v: &mut [Entry]) {
    crate::sort::by_cached_key(v, |e| (!e.dir, e.name.to_lowercase(), e.name.clone()));
}

/// Sorted directory listing of `path`.
pub fn read_dir(path: &Path) -> Result<Vec<Entry>, String> {
    let rd = std::fs::read_dir(path).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if hidden(&name) {
            continue;
        }
        let dir = match e.file_type() {
            // A symlink to a folder expands just like a folder.
            Ok(t) if t.is_symlink() => std::fs::metadata(e.path()).is_ok_and(|m| m.is_dir()),
            Ok(t) => t.is_dir(),
            Err(_) => false,
        };
        out.push(Entry { name, dir });
        if out.len() >= MAX_ENTRIES {
            break;
        }
    }
    sort_entries(&mut out);
    Ok(out)
}

/// `path` relative to `root` (`""` for the root), using `/` regardless of OS separator.
pub fn rel(root: &Path, path: &Path) -> Option<String> {
    let r = path.strip_prefix(root).ok()?;
    Some(r.to_string_lossy().replace('\\', "/"))
}

// ───────────────────────── git ─────────────────────────

fn git(root: &Path, args: &[&str], input: Option<&[u8]>) -> Option<Vec<u8>> {
    let mut cmd = crate::gitsafe::command(crate::diff::git_bin()?, root, args).ok()?;
    let out = crate::gitsafe::read(&mut cmd, input.map(<[u8]>::to_vec)).ok()?;
    // `check-ignore` exits with 1 when nothing is ignored; that is also valid.
    (out.status.success() || out.status.code() == Some(1)).then_some(out.stdout)
}

/// Parses `git status --porcelain -z --branch`.
fn parse_status(out: &[u8]) -> Git {
    let mut g = Git::default();
    let mut it = out.split(|&b| b == 0).filter(|r| !r.is_empty());
    while let Some(rec) = it.next() {
        let rec = String::from_utf8_lossy(rec);
        if let Some(b) = rec.strip_prefix("## ") {
            g.branch = branch_of(b);
            continue;
        }
        if rec.len() < 4 {
            continue;
        }
        let (xy, path) = rec.split_at(3);
        let mut c = xy.chars();
        let (x, y) = (c.next().unwrap_or(' '), c.next().unwrap_or(' '));
        // For renames/copies, the previous path follows in the next NUL-delimited record.
        if x == 'R' || x == 'C' || y == 'R' || y == 'C' {
            it.next();
        }
        let st = match (x, y) {
            ('!', '!') => continue,
            ('?', '?') => Status::Untracked,
            ('R', _) | (_, 'R') => Status::Renamed,
            ('A', _) => Status::Added,
            (_, 'D') | ('D', ' ') => Status::Deleted,
            _ => Status::Modified,
        };
        let path = path.to_string();
        for a in ancestors(path.trim_end_matches('/')) {
            g.dirty.insert(a.to_string());
        }
        g.dirty.insert(String::new());
        if path.ends_with('/') {
            g.dir_marks.push((path, st));
        } else {
            g.marks.insert(path, st);
        }
    }
    g
}

/// Branch name from the `git status --branch` header: "main...origin/main [ahead 1]", "No commits
/// yet on main", or "HEAD (no branch)".
fn branch_of(s: &str) -> String {
    if let Some(b) = s.strip_prefix("No commits yet on ").or_else(|| s.strip_prefix("Initial commit on ")) {
        return b.trim().to_string();
    }
    let s = s.split(" [").next().unwrap_or(s);
    s.split("...").next().unwrap_or(s).split(' ').next().unwrap_or("").to_string()
}

// ───────────────────────── Background jobs ─────────────────────────

/// Work requested on a background thread.
#[derive(Debug, PartialEq)]
pub enum Job {
    /// Re-read these folders (root first) along with git status.
    Refresh { gen: u64, root: PathBuf, dirs: Vec<PathBuf> },
    /// All project files, for the file finder.
    List { gen: u64, root: PathBuf },
}

/// Result returned from a background job.
#[derive(Debug)]
pub enum Loaded {
    Refresh(Box<Snapshot>),
    List { gen: u64, root: PathBuf, files: Vec<String> },
}

impl Loaded {
    pub fn gen(&self) -> u64 {
        match self {
            Loaded::Refresh(s) => s.gen,
            Loaded::List { gen, .. } => *gen,
        }
    }
}

#[derive(Debug)]
pub struct Snapshot {
    pub gen: u64,
    pub root: PathBuf,
    pub dirs: Vec<(PathBuf, Result<Vec<Entry>, String>)>,
    pub git: Option<Git>,
    /// How long the refresh took (used to throttle refreshes if expensive).
    pub took: std::time::Duration,
}

pub fn spawn(job: Job, proxy: EventLoopProxy<UserEvent>) {
    let _ = std::thread::Builder::new().name("files".into()).spawn(move || {
        let loaded = match job {
            Job::Refresh { gen, root, dirs } => Loaded::Refresh(Box::new(refresh(gen, root, dirs))),
            Job::List { gen, root } => {
                let files = list(&root);
                Loaded::List { gen, root, files }
            },
        };
        let _ = proxy.send_event(UserEvent::Files(Box::new(loaded)));
    });
}

fn refresh(gen: u64, root: PathBuf, dirs: Vec<PathBuf>) -> Snapshot {
    let start = Instant::now();
    let read: Vec<(PathBuf, Result<Vec<Entry>, String>)> = dirs
        .into_iter()
        .map(|d| {
            let r = read_dir(&d);
            (d, r)
        })
        .collect();
    let git = is_repo(&root)
        .then(|| {
            // Skip submodules: each has its own configuration.
            let args =
                ["-c", "core.quotepath=off", "status", "--porcelain=v1", "-z", "--branch", "--ignore-submodules=dirty"];
            let out = git(&root, &args, None)?;
            let mut g = parse_status(&out);
            // Check ignored status only for currently visible entries.
            let mut ask = Vec::new();
            for (d, r) in &read {
                let (Ok(list), Some(base)) = (r, rel(&root, d)) else { continue };
                for e in list {
                    if e.name == ".git" {
                        continue;
                    }
                    if !base.is_empty() {
                        ask.extend_from_slice(base.as_bytes());
                        ask.push(b'/');
                    }
                    ask.extend_from_slice(e.name.as_bytes());
                    ask.push(0);
                }
            }
            if !ask.is_empty() {
                if let Some(out) = git(&root, &["check-ignore", "-z", "--stdin"], Some(&ask)) {
                    g.ignored = out
                        .split(|&b| b == 0)
                        .filter(|p| !p.is_empty())
                        .map(|p| String::from_utf8_lossy(p).trim_end_matches('/').to_string())
                        .collect();
                }
            }
            Some(g)
        })
        .flatten();
    Snapshot { gen, root, dirs: read, git, took: start.elapsed() }
}

/// All files under `root`, as relative paths: in a repo, files tracked or not ignored by git;
/// outside a repo, walked recursively (skipping hidden and dependency folders) up to a limit.
fn list(root: &Path) -> Vec<String> {
    if is_repo(root) {
        if let Some(out) = git(root, &["-c", "core.quotepath=off", "ls-files", "-co", "--exclude-standard", "-z"], None)
        {
            let mut files: Vec<String> = out
                .split(|&b| b == 0)
                .filter(|p| !p.is_empty())
                .take(MAX_FILES)
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect();
            // During a merge conflict, `-c` repeats the path (once per stage).
            files.dedup();
            return files;
        }
    }
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        seen += 1;
        if seen > MAX_WALK_DIRS || files.len() >= MAX_FILES {
            break;
        }
        let Ok(entries) = read_dir(&dir) else { continue };
        for e in entries.into_iter().rev() {
            let path = dir.join(&e.name);
            if e.dir {
                if !e.name.starts_with('.') && !matches!(e.name.as_str(), "node_modules" | "target" | "Library") {
                    stack.push(path);
                }
            } else if let Some(r) = rel(root, &path) {
                files.push(r);
            }
        }
    }
    files
}

/// Files in `files` matching `query`, best first (at most `limit`). Matching the filename
/// scores higher than matching a folder path.
pub fn search(files: &[String], query: &str, limit: usize) -> Vec<usize> {
    if limit == 0 {
        return Vec::new();
    }
    let q = crate::palette::Fuzzy::new(query);
    // The worst visible match sits at the top. The index preserves original order on ties.
    let mut best = BinaryHeap::with_capacity(limit.min(files.len()));
    for (i, path) in files.iter().enumerate() {
        let score = match path.rsplit_once('/') {
            Some((_, name)) => q.score(name).map(|s| s + 20).or_else(|| q.score(path)),
            None => q.score(path).map(|s| s + 20),
        };
        let Some(score) = score else { continue };
        let key = (Reverse(score), path.len(), i);
        if best.len() < limit {
            best.push(key);
        } else if let Some(mut worst) = best.peek_mut() {
            if key < *worst {
                *worst = key;
            }
        }
    }
    best.into_sorted_vec().into_iter().map(|(_, _, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_marks_files_and_their_folders() {
        let out = b"## main...origin/main [ahead 1]\0 M src/app.rs\0?? notes/\0R  new.rs\0old.rs\0 D gone/x.txt\0";
        let g = parse_status(out);
        assert_eq!(g.branch, "main");
        assert_eq!(g.mark("src/app.rs"), Some(Status::Modified));
        assert_eq!(g.mark("notes/a/b.md"), Some(Status::Untracked));
        assert_eq!(g.mark("new.rs"), Some(Status::Renamed));
        assert_eq!(g.mark("old.rs"), None);
        assert_eq!(g.mark("src/main.rs"), None);
        assert!(g.dirty("src") && g.dirty("gone") && g.dirty(""));
        assert!(!g.dirty("notes/a"));
    }

    #[test]
    fn branch_header_variants() {
        assert_eq!(branch_of("main"), "main");
        assert_eq!(branch_of("feat/x...origin/feat/x [behind 2]"), "feat/x");
        assert_eq!(branch_of("No commits yet on trunk"), "trunk");
        assert_eq!(branch_of("HEAD (no branch)"), "HEAD");
    }

    #[test]
    fn ignored_covers_what_is_inside() {
        let g = Git { ignored: ["target".to_string()].into_iter().collect(), ..Default::default() };
        assert!(g.ignored("target"));
        assert!(g.ignored("target/debug/x"));
        assert!(!g.ignored("src/target.rs"));
    }

    #[test]
    fn folders_first_then_names_ignoring_case() {
        let mut v = vec![
            Entry { name: "b.rs".into(), dir: false },
            Entry { name: "Zeta".into(), dir: true },
            Entry { name: "A.md".into(), dir: false },
            Entry { name: ".git".into(), dir: true },
            Entry { name: "alpha".into(), dir: true },
        ];
        sort_entries(&mut v);
        let names: Vec<&str> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, [".git", "alpha", "Zeta", "A.md", "b.rs"]);
    }

    #[test]
    fn search_prefers_the_file_name() {
        let files: Vec<String> = ["src/app/sideglue.rs", "src/sidebar.rs", "docs/side.md"].map(String::from).to_vec();
        let found = search(&files, "sidebar", 10);
        assert_eq!(files[found[0]], "src/sidebar.rs");
        assert!(search(&files, "zzz", 10).is_empty());
    }

    #[test]
    fn limited_search_matches_stable_sort() {
        let files: Vec<_> = (0..1200)
            .map(|i| format!("dir{:03}/{}", i % 137, ["app.ts", "A.ts", "lib/a.ts", "índice.md"][i % 4]))
            .collect();
        for query in ["a", "ts", "dir", "í", "dt", " ", "zzz"] {
            let q = crate::palette::Fuzzy::new(query);
            let mut all: Vec<_> = files
                .iter()
                .enumerate()
                .filter_map(|(i, path)| {
                    let name = path.rsplit('/').next().unwrap();
                    let score = q.score(name).map(|s| s + 20).or_else(|| q.score(path))?;
                    Some((Reverse(score), path.len(), i))
                })
                .collect();
            crate::sort::by_key(&mut all, |&(score, len, _)| (score, len));
            for limit in [0, 1, 299, 300, 301, usize::MAX] {
                let expected: Vec<_> = all.iter().take(limit).map(|&(_, _, i)| i).collect();
                assert_eq!(search(&files, query, limit), expected, "{query:?} {limit}");
            }
        }
    }

    #[test]
    fn project_root_is_the_repo() {
        let tmp = std::env::temp_dir().join(format!("midterm-filetree-{}", std::process::id()));
        let deep = tmp.join("a/b");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(tmp.join(".git")).unwrap();
        assert_eq!(project_root(&deep), tmp);
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
