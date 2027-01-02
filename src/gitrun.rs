//! Git commands the user orders from the app: staging, commit, push, stash, and worktrees.
//!
//! The queries the app makes on its own go through `gitsafe`, which runs nothing the repository
//! defines. Commit, push, stash, and worktrees do the same as typing them in the terminal: with
//! their hooks, filters, and network. Staging still goes through `gitsafe`: one key in the panel
//! must not run a program.
//!
//! They take as long as they need, so they run in the background, one at a time.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::diff::git_bin;
use crate::i18n::{t, tf, S};

/// Only for what hangs forever (a hook, a network that does not answer): a push may take long.
const LIMIT: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    StageAll,
    Unstage(String),
    /// Commit what is staged, or everything if nothing is.
    Commit(String),
    Push,
    Stash,
    /// New worktree for this branch, next to the repository.
    Worktree(String),
}

pub struct Done {
    pub op: Op,
    /// The worktree's directory, or why it failed.
    pub result: Result<Option<PathBuf>, String>,
}

impl Done {
    pub fn message(&self) -> String {
        if let Err(e) = &self.result {
            return e.clone();
        }
        match &self.op {
            Op::StageAll => t(S::StagedAllToast).into(),
            Op::Unstage(path) => tf(S::UnstagedToast, &[path]),
            Op::Commit(_) => t(S::CommittedToast).into(),
            Op::Push => t(S::PushedToast).into(),
            Op::Stash => t(S::StashedToast).into(),
            Op::Worktree(branch) => tf(S::WorktreeCreatedToast, &[branch]),
        }
    }
}

/// Runs `op` in the repository at `dir` on another thread and hands the result to `done`. Fails
/// if another one is still running.
pub fn start(dir: PathBuf, op: Op, done: impl FnOnce(Done) + Send + 'static) -> Result<(), String> {
    static BUSY: AtomicBool = AtomicBool::new(false);
    struct Free;
    impl Drop for Free {
        fn drop(&mut self) {
            BUSY.store(false, Ordering::Release);
        }
    }
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err(t(S::GitBusy).into());
    }
    let free = Free;
    let spawned = std::thread::Builder::new().name("git".into()).spawn(move || {
        let result = run(&dir, &op);
        drop(free);
        done(Done { op, result });
    });
    spawned.map(|_| ()).map_err(|e| e.to_string())
}

fn run(dir: &Path, op: &Op) -> Result<Option<PathBuf>, String> {
    let bin = git_bin().ok_or_else(|| t(if cfg!(target_os = "macos") { S::GitMissingMac } else { S::GitMissing }))?;
    let git = |args: &[&str]| check(output(&mut command(bin, dir, args))?);
    match op {
        Op::StageAll => {
            // What is staged would be the unfiltered file: in a `git-crypt` repo, the secret.
            if crate::gitsafe::has_filters(bin, dir)? {
                return Err(t(S::DiffRepoFilters).into());
            }
            check(output(&mut crate::gitsafe::command(bin, dir, &["add", "-A"])?)?)?;
        },
        Op::Unstage(path) => {
            let mut cmd = crate::gitsafe::command(bin, dir, &["reset", "-q", "--", path])?;
            // A file named `*` means that literal file, not a glob.
            check(output(cmd.env("GIT_LITERAL_PATHSPECS", "1"))?)?;
        },
        Op::Commit(message) => {
            let staged = output(&mut command(bin, dir, &["diff", "--cached", "--quiet"]))?;
            match staged.status.code() {
                Some(0) => git(&["add", "-A"])?,
                Some(1) => {},
                _ => check(staged)?,
            }
            git(&["commit", "-q", "-m", message])?;
        },
        // A branch without an upstream gets the one it would have, instead of an error.
        Op::Push => git(&["-c", "push.autoSetupRemote=true", "push"])?,
        Op::Stash => git(&["stash", "push", "-u"])?,
        Op::Worktree(branch) => {
            let path = worktree_dir(&crate::worktree::main_dir(dir)?, branch)?;
            let target = path.to_str().ok_or("path")?;
            let local = format!("refs/heads/{branch}");
            let remote = format!("refs/remotes/*/{branch}");
            let refs = output(&mut command(bin, dir, &["for-each-ref", "--count=1", &local, &remote]))?;
            if refs.stdout.is_empty() {
                git(&["worktree", "add", "-b", branch, target])?;
            } else {
                git(&["worktree", "add", target, branch])?;
            }
            return Ok(Some(path));
        },
    }
    Ok(None)
}

/// Like the user's own git, except that it cannot ask anything: there is no terminal.
fn command(bin: &str, dir: &Path, args: &[&str]) -> Command {
    let mut cmd = crate::os::command(bin);
    // Hooks and credential helpers look for their programs, and from the Dock the PATH is minimal.
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("PATH", crate::home::agent_path(&crate::home::bin_dirs()))
        .env("GIT_TERMINAL_PROMPT", "0")
        // Messages in English, for `reason`, without changing the hooks' encoding.
        .env("LANGUAGE", "en");
    cmd
}

fn output(cmd: &mut Command) -> Result<Output, String> {
    crate::os::output_within(cmd, None, LIMIT).map_err(|e| match e.kind() {
        std::io::ErrorKind::TimedOut => t(S::GitTimeout).into(),
        _ => format!("git: {e}"),
    })
}

fn check(out: Output) -> Result<(), String> {
    if out.status.success() {
        Ok(())
    } else {
        Err(reason(&String::from_utf8_lossy(&out.stderr), &String::from_utf8_lossy(&out.stdout)))
    }
}

/// The line that explains the failure. A rejected push says it before its `error:`, a hook says
/// whatever it wants, and "nothing to commit" comes through the normal output.
fn reason(stderr: &str, stdout: &str) -> String {
    let lines = || stderr.lines().map(str::trim).filter(|l| !l.is_empty());
    let marked = |mark: &'static str| lines().find_map(move |l| l.strip_prefix(mark));
    marked("! ")
        .or_else(|| marked("fatal: "))
        .or_else(|| marked("error: "))
        .or_else(|| lines().next_back())
        .or_else(|| stdout.lines().map(str::trim).rfind(|l| !l.is_empty()))
        .unwrap_or("git")
        .to_string()
}

/// Directory for the worktree of `branch`, next to the repository: `demo-feat-auth`.
fn worktree_dir(root: &Path, branch: &str) -> Result<PathBuf, String> {
    // It would be taken for an option. Git checks the rest of the name.
    if branch.starts_with('-') {
        return Err(t(S::BadBranchName).into());
    }
    let clean = |c: char| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' };
    let suffix: String = branch.chars().map(clean).collect();
    let suffix = suffix.trim_matches(['-', '.']);
    let (Some(parent), Some(name)) = (root.parent(), root.file_name().and_then(|n| n.to_str())) else {
        return Err(t(S::BadBranchName).into());
    };
    if suffix.is_empty() {
        return Err(t(S::BadBranchName).into());
    }
    let base = format!("{name}-{suffix}");
    let free = |p: &PathBuf| p.symlink_metadata().is_err();
    let numbered = (2..100).map(|n| parent.join(format!("{base}-{n}")));
    std::iter::once(parent.join(&base)).chain(numbered).find(free).ok_or_else(|| t(S::NameTaken).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gitsafe::tests::{repo, run as git};

    fn text(bin: &str, dir: &Path, args: &[&str]) -> String {
        let out = crate::os::command(bin).arg("-C").arg(dir).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn author(bin: &str, dir: &Path) {
        git(bin, dir, &["config", "user.name", "a"]);
        git(bin, dir, &["config", "user.email", "a@example.invalid"]);
        git(bin, dir, &["config", "commit.gpgsign", "false"]);
    }

    #[test]
    fn stages_commits_pushes_and_stashes() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, remote) = (tmp.path().join("r"), tmp.path().join("remote"));
        let Some(bin) = repo(&dir) else { return };
        author(bin, &dir);
        std::fs::write(dir.join("new.txt"), "x").unwrap();
        run(&dir, &Op::StageAll).unwrap();
        assert_eq!(text(bin, &dir, &["diff", "--cached", "--name-only"]), "a.txt\nnew.txt");
        run(&dir, &Op::Unstage("new.txt".into())).unwrap();
        assert_eq!(text(bin, &dir, &["diff", "--cached", "--name-only"]), "a.txt");

        // Only what is staged, and with nothing staged, everything.
        run(&dir, &Op::Commit("-one".into())).unwrap();
        assert_eq!(text(bin, &dir, &["log", "-1", "--format=%s", "--name-only"]), "-one\n\na.txt");
        run(&dir, &Op::Commit("two".into())).unwrap();
        assert_eq!(text(bin, &dir, &["log", "-1", "--format=%s", "--name-only"]), "two\n\nnew.txt");
        assert!(run(&dir, &Op::Commit("three".into())).unwrap_err().contains("nothing to commit"));

        // A branch without an upstream.
        std::fs::create_dir(&remote).unwrap();
        git(bin, &remote, &["init", "-q", "--bare"]);
        git(bin, &dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
        run(&dir, &Op::Push).unwrap();
        assert_eq!(text(bin, &remote, &["log", "--all", "-1", "--format=%s"]), "two");

        std::fs::write(dir.join("a.txt"), "tres\n").unwrap();
        std::fs::write(dir.join("other.txt"), "y").unwrap();
        run(&dir, &Op::Stash).unwrap();
        assert_eq!(text(bin, &dir, &["status", "--porcelain"]), "");
    }

    /// The user's own hook decides whether there is a commit, and its message is shown.
    #[cfg(unix)]
    #[test]
    fn hooks_run_on_commit_but_not_when_staging() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("r");
        let Some(bin) = repo(&dir) else { return };
        author(bin, &dir);
        let hook = |name: &str, body: &str| {
            let path = dir.join(".git/hooks").join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        hook("pre-commit", "echo checking >&2; echo 'lint failed' >&2; exit 1");
        hook("post-index-change", "touch ran");
        run(&dir, &Op::StageAll).unwrap();
        run(&dir, &Op::Unstage("a.txt".into())).unwrap();
        assert!(!dir.join("ran").exists());
        assert_eq!(run(&dir, &Op::Commit("no".into())).unwrap_err(), "lint failed");
        // With a filter of its own, staging would store something else.
        git(bin, &dir, &["config", "filter.x.clean", "cat"]);
        assert!(run(&dir, &Op::StageAll).is_err());
    }

    #[test]
    fn creates_worktrees_next_to_the_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let dir = root.join("demo");
        let Some(bin) = repo(&dir) else { return };
        let add = |from: &Path, branch: &str| run(from, &Op::Worktree(branch.into()));
        let first = add(&dir, "feat/auth").unwrap().unwrap();
        assert!(first.join("a.txt").is_file());
        assert_eq!(text(bin, &first, &["branch", "--show-current"]), "feat/auth");
        assert_eq!(first.file_name().unwrap(), "demo-feat-auth");
        // From inside another worktree it still goes next to the main one.
        assert_eq!(add(&first, "fix").unwrap().unwrap().file_name().unwrap(), "demo-fix");
        // Same directory name, and a branch already open elsewhere.
        assert_eq!(add(&dir, "feat-auth").unwrap().unwrap().file_name().unwrap(), "demo-feat-auth-2");
        assert!(add(&dir, "fix").is_err());
        for bad in ["--force", "", "..", "a b", "x~1"] {
            assert!(add(&dir, bad).is_err(), "{bad}");
        }
        assert_eq!(crate::worktree::list(&dir).unwrap().len(), 4);
    }

    #[test]
    fn says_why_it_failed() {
        let rejected = "To x:y.git\n ! [rejected]  main -> main (fetch first)\nerror: failed to push some refs\n";
        assert_eq!(reason(rejected, ""), "[rejected]  main -> main (fetch first)");
        assert_eq!(reason("warning: x\nfatal: no remote\nusage\n", ""), "no remote");
        assert_eq!(
            reason("", "On branch main\nnothing to commit, working tree clean\n"),
            "nothing to commit, working tree clean"
        );
    }
}
