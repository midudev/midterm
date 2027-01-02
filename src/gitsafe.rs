//! Git over repositories that may be untrusted.
//!
//! midterm queries git automatically (the file tree, the diff panel, branches), and the repo
//! config is written by whoever created it: in a `.git/config` shipped inside a zip, or in a bare
//! repo placed as regular files inside another cloned repo. Those can contain commands that
//! `git status` and `git diff` run on their own. All git invocations go through here, and the zsh
//! prompt does the same (`_midterm_git_query` in `assets/shell/midterm.zsh`):
//!
//! - No hooks: staging a change from the panel would run `post-index-change`.
//! - `core.fsmonitor` disabled; implicit bare repos disabled as well (`safe.bareRepository`).
//! - No network: for a missing object, a partial clone would fetch it via `core.sshCommand`.
//! - Filters (`filter.*`) defined by the repo itself are disabled. Filters from your own config
//!   (Git LFS) stay enabled, unless the repo attaches extensions (`lfs.extension.*`) or, when
//!   writing to the working tree, specifies a program to download missing files.
//! - A submodule has its own config, which is never inspected: we never recurse into it
//!   (`diff.submodule`).
//!
//! Reads also have a timeout (`read`).
//!
//! What the user orders (commit, push, worktrees…) is in `gitrun`.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use crate::i18n::{t, S};

/// On a stalled network drive git never returns, which would freeze the tree or diff panel.
/// Plenty of headroom for a huge cold repo.
const LIMIT: Duration = Duration::from_secs(60);

/// Keys a repo can use to hook commands into `status`, `diff`, `add`, or `apply`.
const FILTER_KEYS: &str = r"^(filter|lfs\.extension)\.";

/// Additionally, what Git LFS runs to download a missing file: only needed when writing to the
/// working tree (`apply` without `--cached`). A repo-specific ssh key is normal, so it does not
/// count for other commands.
const WRITE_KEYS: &str = r"^((filter|lfs\.extension|lfs\.customtransfer|credential)\.|lfs\.(.*\.)?standalonetransferagent$|core\.(sshcommand|askpass)$)";

fn keys(writes: bool) -> &'static str {
    if writes {
        WRITE_KEYS
    } else {
        FILTER_KEYS
    }
}

/// Git in `dir` with `args`, disabling anything the repo could execute. Fails if the repo's
/// defined filters cannot be checked.
pub(crate) fn command(bin: &str, dir: &Path, args: &[&str]) -> Result<Command, String> {
    let mut cmd = base(bin, dir);
    if let Some(writes) = filters_in(args) {
        disable(&mut cmd, &repo_filters(bin, dir, keys(writes))?);
    }
    cmd.args(args);
    Ok(cmd)
}

/// Whether the command reads files from disk (when filters run): does it also write them?
fn filters_in(args: &[&str]) -> Option<bool> {
    // Everything after `--` is a path: a file might be named `apply`.
    let args = args.split(|a| *a == "--").next().unwrap_or_default();
    let reads = args.iter().any(|a| matches!(*a, "status" | "diff" | "add" | "apply" | "reset"));
    reads.then(|| args.contains(&"apply") && !args.contains(&"--cached"))
}

/// Runs a read-only command from `command` with a timeout. Writing commands (`add`, `apply`) do
/// not go through here: killing them mid-flight would leave the index locked.
pub(crate) fn read(cmd: &mut Command, input: Option<Vec<u8>>) -> Result<Output, String> {
    crate::os::output_within(cmd, input, LIMIT).map_err(|e| match e.kind() {
        std::io::ErrorKind::TimedOut => t(S::GitTimeout).into(),
        _ => format!("git: {e}"),
    })
}

/// Does the repo define any filter disabled here? See `filtered`.
pub(crate) fn has_filters(bin: &str, dir: &Path) -> Result<bool, String> {
    repo_filters(bin, dir, keys(false)).map(|off| !off.is_empty())
}

/// Does `path` go through a filter disabled here? What would be shown (or staged in the index)
/// would be the unfiltered file: in a `git-crypt` repo, the plaintext secret. `writes`: whether
/// writing to the working tree rather than the index.
pub(crate) fn filtered(bin: &str, dir: &Path, path: &str, writes: bool) -> Result<bool, String> {
    let off = repo_filters(bin, dir, keys(writes))?;
    if off.is_empty() {
        return Ok(false);
    }
    let out = read(base(bin, dir).args(["check-attr", "-z", "filter", "--", path]), None)?;
    if !out.status.success() {
        return Err("git check-attr".into());
    }
    // "path NUL filter NUL value NUL"
    let value = out.stdout.split(|&b| b == 0).nth(2).unwrap_or_default();
    Ok(off.iter().any(|f| f.strip_prefix("filter.").is_some_and(|n| n.as_bytes() == value)))
}

fn base(bin: &str, dir: &Path) -> Command {
    let mut cmd = crate::os::command(bin);
    cmd.arg("--no-optional-locks")
        .args(["-c", "core.fsmonitor=false", "-c", "core.untrackedCache=false"])
        .args(["-c", "safe.bareRepository=explicit", "-c", "core.hooksPath=/dev/null"])
        .args(["-c", "diff.submodule=short"])
        .arg("-C")
        .arg(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        // For git versions that do not support the previous variable: disallow all transports.
        .env("GIT_ALLOW_PROTOCOL", "none")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    cmd
}

/// Filters to disable in `dir` (`filter.<name>`) if the repo defines any of `keys`.
fn repo_filters(bin: &str, dir: &Path, keys: &str) -> Result<Vec<String>, String> {
    let out = read(base(bin, dir).args(["config", "--show-scope", "--name-only", "--get-regexp", keys]), None)?;
    match out.status.code() {
        // A non-UTF-8 name could not be disabled verbatim: better not proceed.
        Some(0) => String::from_utf8(out.stdout).map(|s| parse_filters(&s)).map_err(|_| "git config".into()),
        Some(1) => Ok(Vec::new()),
        _ => {
            let msg = String::from_utf8_lossy(&out.stderr);
            Err(msg.lines().next().unwrap_or("git config").trim_start_matches("fatal: ").to_string())
        },
    }
}

/// Parses "scope TAB key" per line. Anything not yours (`global`, `system`, `command`) belongs to
/// the repo: `local`, `worktree`, and whatever they pull in via `include.path`. Apple's bundled
/// git config (`credential.helper`) reports scope `unknown`, so alone it does not count as repo.
fn parse_filters(out: &str) -> Vec<String> {
    let (mut own, mut all, mut extended) = (Vec::new(), Vec::new(), false);
    for (scope, key) in out.lines().filter_map(|l| l.split_once('\t')) {
        let repo = !matches!(scope, "global" | "system" | "command");
        if !key.starts_with("filter.") {
            extended |= repo && scope != "unknown";
        } else if let Some((name, _)) = key.rsplit_once('.') {
            if repo {
                own.push(name.to_string());
            }
            all.push(name.to_string());
        }
    }
    let mut off = if extended { all } else { own };
    off.dedup();
    off
}

/// Via env vars instead of `-c`: `-c` splits on the first `=`, and a filter can be named `a=b`.
fn disable(cmd: &mut Command, filters: &[String]) {
    let mut n: usize = std::env::var("GIT_CONFIG_COUNT").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    for f in filters {
        for (var, value) in [("clean", ""), ("smudge", ""), ("process", ""), ("required", "false")] {
            cmd.env(format!("GIT_CONFIG_KEY_{n}"), format!("{f}.{var}")).env(format!("GIT_CONFIG_VALUE_{n}"), value);
            n += 1;
        }
    }
    cmd.env("GIT_CONFIG_COUNT", n.to_string());
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A repo with one commit and `a.txt` modified (same size, so git must read it), without the
    /// test runner's git config.
    pub(crate) fn repo(dir: &Path) -> Option<&'static str> {
        let bin = crate::diff::git_bin()?;
        std::fs::create_dir_all(dir).unwrap();
        run(bin, dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "uno\n").unwrap();
        run(bin, dir, &["add", "."]);
        run(bin, dir, &["-c", "user.name=a", "-c", "user.email=a@example.invalid", "commit", "-q", "-m", "i"]);
        std::fs::write(dir.join("a.txt"), "dos\n").unwrap();
        Some(bin)
    }

    pub(crate) fn run(bin: &str, dir: &Path, args: &[&str]) {
        let out = crate::os::command(bin).arg("-C").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    /// A filter that creates `mark` if it ever runs.
    fn trap(mark: &Path) -> String {
        format!("touch '{}'; cat", mark.to_string_lossy().replace('\\', "/"))
    }

    /// Neither the app nor the zsh prompt executes anything in `dir`.
    fn probe(bin: &str, dir: &Path, mark: &Path) {
        #[cfg(unix)]
        if Path::new("/bin/zsh").exists() {
            let zsh = include_str!("../assets/shell/midterm.zsh");
            let from = zsh.find("_midterm_git_query() {").unwrap();
            let body = &zsh[from..from + zsh[from..].find("\n}\n").unwrap() + 3];
            let out = Command::new("/bin/zsh")
                .args(["-fc", &format!("{body}_midterm_git_query")])
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(out.status.success() && out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
            assert!(!mark.exists(), "el prompt ha ejecutado lo que dice el repo");
        }
        for args in [&["status", "--porcelain"][..], &["diff", "--no-ext-diff", "--no-textconv", "HEAD", "--"]] {
            let _ = command(bin, dir, args).map(|mut c| c.output());
            assert!(!mark.exists(), "{args:?} ha ejecutado lo que dice el repo");
        }
    }

    #[test]
    fn filters_of_the_repo_never_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, mark) = (tmp.path().join("r"), tmp.path().join("mark"));
        let Some(bin) = repo(&dir) else { return };
        // The name contains `=` and a dot, and its definition lives in another file.
        std::fs::write(dir.join(".git/info/attributes"), "*.txt filter=x=y.z\n").unwrap();
        run(bin, &dir, &["config", "--file", ".git/otro", "filter.x=y.z.clean", &trap(&mark)]);
        run(bin, &dir, &["config", "--file", ".git/otro", "filter.x=y.z.required", "true"]);
        run(bin, &dir, &["config", "include.path", "otro"]);
        // Without protection it runs; otherwise the test would not test anything.
        let _ = crate::os::command(bin).arg("-C").arg(&dir).args(["diff", "HEAD", "--"]).output();
        assert!(mark.exists());
        std::fs::remove_file(&mark).unwrap();
        probe(bin, &dir, &mark);
        // And the diff still works.
        let out = command(bin, &dir, &["diff", "HEAD", "--"]).unwrap().output().unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("+dos"));
        assert!(filtered(bin, &dir, "a.txt", false).unwrap());
        assert!(!filtered(bin, &dir, "b.rs", false).unwrap());
    }

    /// With `diff.submodule = diff`, git spawns another `git diff` inside the submodule, using
    /// its config and without `--no-ext-diff`.
    #[test]
    fn commands_of_a_submodule_never_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, sub, mark) = (tmp.path().join("r"), tmp.path().join("r/sub"), tmp.path().join("mark"));
        let Some(bin) = repo(&dir) else { return };
        repo(&sub);
        let commit = ["-c", "user.name=a", "-c", "user.email=a@example.invalid", "commit", "-q", "-m", "s"];
        run(bin, &dir, &["add", "sub"]);
        run(bin, &dir, &commit);
        // Another commit in the submodule: it no longer matches the commit pointed to by the repo.
        run(bin, &sub, &["add", "."]);
        run(bin, &sub, &commit);
        run(bin, &sub, &["config", "diff.evil.command", &trap(&mark)]);
        std::fs::write(sub.join(".git/info/attributes"), "*.txt diff=evil\n").unwrap();
        run(bin, &dir, &["config", "diff.submodule", "diff"]);
        let _ = crate::os::command(bin).arg("-C").arg(&dir).args(["diff", "--no-ext-diff", "HEAD", "--"]).output();
        assert!(mark.exists());
        std::fs::remove_file(&mark).unwrap();
        probe(bin, &dir, &mark);
        let set = crate::diff::load(1, &dir);
        assert!(!mark.exists(), "el panel de cambios ha ejecutado lo que dice el submódulo");
        assert!(set.files.iter().any(|f| f.path == "sub"), "{:?}", set.error);
    }

    /// Git LFS downloads missing files when writing to the working tree using the repo's program.
    #[test]
    fn downloads_of_the_repo_turn_off_lfs_when_writing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("r");
        let Some(bin) = repo(&dir) else { return };
        std::fs::write(dir.join(".git/info/attributes"), "*.txt filter=mine\n").unwrap();
        for key in ["lfs.standalonetransferagent", "lfs.https://a.b/c.standalonetransferagent", "core.sshCommand"]
            .into_iter()
            .chain(["lfs.customtransfer.x.path", "credential.helper", "core.askPass"])
        {
            run(bin, &dir, &["config", key, "x"]);
            // Only the repo's config: the test runner's environment may have Git LFS configured.
            let found = |writes| {
                let out = base(bin, &dir)
                    .args(["config", "--local", "--name-only", "--get-regexp", keys(writes)])
                    .output()
                    .unwrap();
                !out.stdout.is_empty()
            };
            assert!(found(true) && !found(false), "{key}");
            run(bin, &dir, &["config", "--unset", key]);
        }
        // Keys that Git LFS leaves in any clone do not count.
        run(bin, &dir, &["config", "lfs.repositoryformatversion", "0"]);
        run(bin, &dir, &["config", "lfs.https://a.b/c/info/lfs.access", "basic"]);
        assert!(repo_filters(bin, &dir, WRITE_KEYS).unwrap().is_empty());
        let lfs = "global\tfilter.lfs.smudge\nlocal\tcore.sshcommand\n";
        assert_eq!(parse_filters(lfs), ["filter.lfs"]);
        let apple = "unknown\tcredential.helper\nglobal\tfilter.lfs.smudge\n";
        assert!(parse_filters(apple).is_empty());
        // Staging a file named `apply` does not write to the working tree.
        assert_eq!(filters_in(&["add", "--", "apply"]), Some(false));
        assert_eq!(filters_in(&["apply", "--reverse", "-"]), Some(true));
        assert_eq!(filters_in(&["apply", "--cached", "-"]), Some(false));
        assert_eq!(filters_in(&["rev-parse", "--", "diff"]), None);
    }

    #[cfg(unix)]
    #[test]
    fn hooks_of_the_repo_never_run() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (dir, mark) = (tmp.path().join("r"), tmp.path().join("mark"));
        let Some(bin) = repo(&dir) else { return };
        let hook = dir.join(".git/hooks/post-index-change");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, format!("#!/bin/sh\n{}\n", trap(&mark))).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Without protection it runs.
        run(bin, &dir, &["add", "a.txt"]);
        assert!(mark.exists());
        std::fs::remove_file(&mark).unwrap();
        std::fs::write(dir.join("a.txt"), "tres\n").unwrap();
        assert!(command(bin, &dir, &["add", "--", "a.txt"]).unwrap().output().unwrap().status.success());
        assert!(!mark.exists());
    }

    /// A bare repo placed as regular files inside another repo: this is what comes in a `git clone`.
    #[test]
    fn a_bare_repo_inside_a_clone_is_not_used() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, mark) = (tmp.path().join("r"), tmp.path().join("mark"));
        let Some(bin) = repo(&dir) else { return };
        let evil: PathBuf = tmp.path().join("evil");
        std::fs::rename(dir.join(".git"), &evil).unwrap();
        std::fs::write(evil.join("a.txt"), "dos\n").unwrap();
        std::fs::write(evil.join("info/attributes"), "*.txt filter=x\n").unwrap();
        let config = evil.join("config");
        let config = config.to_str().unwrap();
        run(bin, tmp.path(), &["config", "--file", config, "core.worktree", "."]);
        run(bin, tmp.path(), &["config", "--file", config, "filter.x.clean", &trap(&mark)]);
        let _ = crate::os::command(bin).arg("-C").arg(&evil).args(["diff", "HEAD", "--"]).output();
        assert!(mark.exists());
        std::fs::remove_file(&mark).unwrap();
        probe(bin, &evil, &mark);
    }

    /// A missing object in a partial clone would be fetched with the command specified by the repo.
    #[test]
    fn missing_objects_are_not_fetched() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, mark) = (tmp.path().join("r"), tmp.path().join("mark"));
        let Some(bin) = repo(&dir) else { return };
        let out = crate::os::command(bin).arg("-C").arg(&dir).args(["rev-parse", "HEAD:a.txt"]).output().unwrap();
        let oid = String::from_utf8(out.stdout).unwrap();
        let blob = dir.join(".git/objects").join(&oid[..2]).join(oid[2..].trim());
        #[cfg(windows)]
        {
            let mut perms = std::fs::metadata(&blob).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            std::fs::set_permissions(&blob, perms).unwrap();
        }
        std::fs::remove_file(blob).unwrap();
        for (k, v) in [
            ("core.repositoryformatversion", "1"),
            ("extensions.partialClone", "origin"),
            ("remote.origin.promisor", "true"),
            ("remote.origin.url", "ssh://example.invalid/x"),
            ("core.sshCommand", &format!("{}; false", trap(&mark).trim_end_matches("; cat"))),
        ] {
            run(bin, &dir, &["config", k, v]);
        }
        probe(bin, &dir, &mark);
    }

    #[test]
    fn only_the_filters_of_the_repo_are_turned_off() {
        let lfs = "global\tfilter.lfs.clean\nglobal\tfilter.lfs.required\n";
        assert!(parse_filters(lfs).is_empty());
        assert_eq!(parse_filters(&format!("{lfs}local\tfilter.a=b.c.clean\n")), ["filter.a=b.c"]);
        assert_eq!(parse_filters(&format!("{lfs}worktree\tfilter.x.process\n")), ["filter.x"]);
        // With a repo extension, the global LFS filter would execute it.
        assert_eq!(parse_filters(&format!("{lfs}local\tlfs.extension.foo.clean\n")), ["filter.lfs"]);
        assert!(parse_filters(&format!("{lfs}global\tlfs.extension.foo.clean\n")).is_empty());
    }
}
