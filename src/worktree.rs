//! Worktrees of a repository (`git worktree`), to open each one in its own space so that several
//! agents do not overwrite each other. They are created in `gitrun`.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: String,
}

/// Worktrees of the repository containing `cwd`, the main one first. Empty if it has no others:
/// the palette asks every time it opens, and most repositories have none.
pub fn list(cwd: &Path) -> Result<Vec<Worktree>, String> {
    if !has_several(cwd) {
        return Ok(Vec::new());
    }
    read(cwd)
}

/// Checks it without starting git: a secondary one has a `.git` file, and the main one keeps
/// them in `.git/worktrees`.
fn has_several(cwd: &Path) -> bool {
    let Some(git) = cwd.ancestors().map(|d| d.join(".git")).find(|p| p.exists()) else { return false };
    git.is_file() || git.join("worktrees").is_dir()
}

/// Directory of the main worktree.
pub fn main_dir(cwd: &Path) -> Result<PathBuf, String> {
    read(cwd)?.into_iter().next().map(|w| w.path).ok_or_else(|| "git worktree list".into())
}

fn read(cwd: &Path) -> Result<Vec<Worktree>, String> {
    let out = crate::diff::git(cwd, &["worktree", "list", "--porcelain"])?;
    Ok(parse(&String::from_utf8_lossy(&out)))
}

/// One paragraph per worktree: `worktree <path>`, `HEAD <commit>`, and `branch <ref>` or `detached`.
fn parse(text: &str) -> Vec<Worktree> {
    let mut out: Vec<Worktree> = Vec::new();
    for line in text.lines() {
        match (line.split_once(' '), out.last_mut()) {
            (Some(("worktree", path)), _) => {
                out.push(Worktree { path: path.into(), branch: None, head: String::new() });
            },
            (Some(("HEAD", id)), Some(w)) => w.head = id.chars().take(7).collect(),
            (Some(("branch", name)), Some(w)) => {
                w.branch = Some(name.strip_prefix("refs/heads/").unwrap_or(name).into());
            },
            _ => {},
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_list() {
        let list = parse(
            "worktree /tmp/my repo\nHEAD abcdef123456\nbranch refs/heads/main\n\n\
             worktree /tmp/repo-feat\nHEAD 999999900000\nbranch refs/heads/feat/ui\n\n\
             worktree /tmp/old\nHEAD 123456789000\ndetached\n\n",
        );
        assert_eq!(list.len(), 3);
        assert_eq!((list[0].path.as_path(), list[0].branch.as_deref()), (Path::new("/tmp/my repo"), Some("main")));
        assert_eq!(list[1].branch.as_deref(), Some("feat/ui"));
        assert_eq!((list[2].branch.as_deref(), list[2].head.as_str()), (None, "1234567"));
    }

    #[test]
    fn a_repository_without_worktrees_lists_none() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("r");
        let Some(_) = crate::gitsafe::tests::repo(&dir) else { return };
        assert_eq!(list(&dir), Ok(Vec::new()));
        assert!(main_dir(&dir).unwrap().ends_with("r"));
    }
}
