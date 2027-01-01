//! Git sobre repositorios que pueden no ser de fiar.
//!
//! midterm pregunta a git sin que nadie lo pida (el árbol de ficheros, el panel de cambios, las
//! ramas) y la configuración del repo la escribe quien lo hizo: en un `.git/config` que venga en un
//! zip, o en un repo «bare» metido como ficheros normales dentro de otro que se clona. Ahí caben
//! órdenes que `git status` y `git diff` ejecutan solos. Todas las llamadas a git pasan por aquí, y
//! el prompt de zsh hace lo mismo (`_midterm_git_query` en `assets/shell/midterm.zsh`):
//!
//! - Ningún hook: preparar un cambio desde el panel lanzaría `post-index-change`.
//! - `core.fsmonitor`, fuera; los repos «bare» sin pedirlos, también (`safe.bareRepository`).
//! - Nada de red: con un objeto que falta, un clon parcial lo pediría con `core.sshCommand`.
//! - Los filtros (`filter.*`) que define el propio repo se anulan. Los de tu configuración
//!   (Git LFS) siguen, salvo que el repo les cuelgue extensiones suyas (`lfs.extension.*`) o, al
//!   escribir en la carpeta, diga con qué programa se descarga lo que falte.
//! - Un submódulo tiene su propia configuración, que no se mira: nunca se entra en él
//!   (`diff.submodule`).
//!
//! Las lecturas tienen además un plazo (`read`).

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use crate::i18n::{t, S};

/// Con un disco de red caído git no vuelve nunca, y con él se quedarían el árbol o el panel de
/// cambios. De sobra para un repo enorme que aún no está en la caché del disco.
const LIMIT: Duration = Duration::from_secs(60);

/// Lo que un repo puede usar para colgar órdenes de `status`, `diff`, `add` o `apply`.
const FILTER_KEYS: &str = r"^(filter|lfs\.extension)\.";

/// Además, lo que Git LFS ejecuta para bajarse un fichero que no tiene: solo lo pide al escribirlo
/// en la carpeta (`apply` sin `--cached`). Una clave de ssh propia del repo es normal, así que no
/// cuenta para lo demás.
const WRITE_KEYS: &str = r"^((filter|lfs\.extension|lfs\.customtransfer|credential)\.|lfs\.(.*\.)?standalonetransferagent$|core\.(sshcommand|askpass)$)";

fn keys(writes: bool) -> &'static str {
    if writes {
        WRITE_KEYS
    } else {
        FILTER_KEYS
    }
}

/// Git en `dir` con `args`, sin nada que el repo pueda ejecutar. Falla si no se puede comprobar
/// qué filtros define.
pub(crate) fn command(bin: &str, dir: &Path, args: &[&str]) -> Result<Command, String> {
    let mut cmd = base(bin, dir);
    if let Some(writes) = filters_in(args) {
        disable(&mut cmd, &repo_filters(bin, dir, keys(writes))?);
    }
    cmd.args(args);
    Ok(cmd)
}

/// Si la orden lee ficheros del disco, que es cuando actúan los filtros: ¿los escribe también?
fn filters_in(args: &[&str]) -> Option<bool> {
    // Lo que va tras `--` son rutas: un fichero puede llamarse `apply`.
    let args = args.split(|a| *a == "--").next().unwrap_or_default();
    let reads = args.iter().any(|a| matches!(*a, "status" | "diff" | "add" | "apply"));
    reads.then(|| args.contains(&"apply") && !args.contains(&"--cached"))
}

/// Ejecuta una orden de `command` que solo lee, con un plazo. Las que escriben (`add`, `apply`) no
/// van por aquí: cortadas a medias dejarían el índice bloqueado.
pub(crate) fn read(cmd: &mut Command, input: Option<Vec<u8>>) -> Result<Output, String> {
    crate::os::output_within(cmd, input, LIMIT).map_err(|e| match e.kind() {
        std::io::ErrorKind::TimedOut => t(S::GitTimeout).into(),
        _ => format!("git: {e}"),
    })
}

/// ¿Pasa `path` por un filtro que aquí se anula? Lo que se vería (o se guardaría en el índice)
/// sería el fichero sin filtrar: en un repo con `git-crypt`, el secreto en claro. `writes`: se va a
/// escribir en la carpeta, no en el índice.
pub(crate) fn filtered(bin: &str, dir: &Path, path: &str, writes: bool) -> Result<bool, String> {
    let off = repo_filters(bin, dir, keys(writes))?;
    if off.is_empty() {
        return Ok(false);
    }
    let out = read(base(bin, dir).args(["check-attr", "-z", "filter", "--", path]), None)?;
    if !out.status.success() {
        return Err("git check-attr".into());
    }
    // «ruta NUL filter NUL valor NUL»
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
        // Para los git que no conocen la anterior: ningún transporte vale.
        .env("GIT_ALLOW_PROTOCOL", "none")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    cmd
}

/// Los filtros que hay que anular en `dir` (`filter.<nombre>`) si el repo define alguna de `keys`.
fn repo_filters(bin: &str, dir: &Path, keys: &str) -> Result<Vec<String>, String> {
    let out = read(base(bin, dir).args(["config", "--show-scope", "--name-only", "--get-regexp", keys]), None)?;
    match out.status.code() {
        // Un nombre que no es UTF-8 no se podría anular tal cual: mejor no seguir.
        Some(0) => String::from_utf8(out.stdout).map(|s| parse_filters(&s)).map_err(|_| "git config".into()),
        Some(1) => Ok(Vec::new()),
        _ => {
            let msg = String::from_utf8_lossy(&out.stderr);
            Err(msg.lines().next().unwrap_or("git config").trim_start_matches("fatal: ").to_string())
        },
    }
}

/// Lee «ámbito TAB clave» por línea. Lo que no es tuyo (`global`, `system`, `command`) es del repo:
/// `local`, `worktree` y lo que incluyan con `include.path`. Como `unknown` sale la configuración que
/// trae el git de Apple (`credential.helper`), así que sola no cuenta como del repo.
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

/// Por el entorno y no con `-c`: `-c` corta por el primer `=`, y un filtro puede llamarse `a=b`.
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

    /// Un repo con un commit y `a.txt` cambiado (del mismo tamaño, para que git tenga que leerlo), sin la configuración de quien lanza los tests.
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

    /// Un filtro que deja `mark` si llega a ejecutarse.
    fn trap(mark: &Path) -> String {
        format!("touch '{}'; cat", mark.to_string_lossy().replace('\\', "/"))
    }

    /// Ni la app ni el prompt de zsh ejecutan nada en `dir`.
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
        // El nombre lleva `=` y punto, y la definición está en otro fichero.
        std::fs::write(dir.join(".git/info/attributes"), "*.txt filter=x=y.z\n").unwrap();
        run(bin, &dir, &["config", "--file", ".git/otro", "filter.x=y.z.clean", &trap(&mark)]);
        run(bin, &dir, &["config", "--file", ".git/otro", "filter.x=y.z.required", "true"]);
        run(bin, &dir, &["config", "include.path", "otro"]);
        // Sin la protección se ejecuta: si no, la prueba no probaría nada.
        let _ = crate::os::command(bin).arg("-C").arg(&dir).args(["diff", "HEAD", "--"]).output();
        assert!(mark.exists());
        std::fs::remove_file(&mark).unwrap();
        probe(bin, &dir, &mark);
        // Y el diff sigue saliendo.
        let out = command(bin, &dir, &["diff", "HEAD", "--"]).unwrap().output().unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("+dos"));
        assert!(filtered(bin, &dir, "a.txt", false).unwrap());
        assert!(!filtered(bin, &dir, "b.rs", false).unwrap());
    }

    /// Con `diff.submodule = diff`, git lanza otro `git diff` dentro del submódulo, con la
    /// configuración de este y sin `--no-ext-diff`.
    #[test]
    fn commands_of_a_submodule_never_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, sub, mark) = (tmp.path().join("r"), tmp.path().join("r/sub"), tmp.path().join("mark"));
        let Some(bin) = repo(&dir) else { return };
        repo(&sub);
        let commit = ["-c", "user.name=a", "-c", "user.email=a@example.invalid", "commit", "-q", "-m", "s"];
        run(bin, &dir, &["add", "sub"]);
        run(bin, &dir, &commit);
        // Otro commit en el submódulo: ya no es el que apunta el repo.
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

    /// Git LFS baja lo que le falta al escribir en la carpeta, con el programa que diga el repo.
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
            // Solo la del repo: la de quien lanza los tests puede tener Git LFS.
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
        // Las que Git LFS deja en cualquier clon no cuentan.
        run(bin, &dir, &["config", "lfs.repositoryformatversion", "0"]);
        run(bin, &dir, &["config", "lfs.https://a.b/c/info/lfs.access", "basic"]);
        assert!(repo_filters(bin, &dir, WRITE_KEYS).unwrap().is_empty());
        let lfs = "global\tfilter.lfs.smudge\nlocal\tcore.sshcommand\n";
        assert_eq!(parse_filters(lfs), ["filter.lfs"]);
        let apple = "unknown\tcredential.helper\nglobal\tfilter.lfs.smudge\n";
        assert!(parse_filters(apple).is_empty());
        // Preparar un fichero que se llama `apply` no es escribir en la carpeta.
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
        // Sin la protección se ejecuta.
        run(bin, &dir, &["add", "a.txt"]);
        assert!(mark.exists());
        std::fs::remove_file(&mark).unwrap();
        std::fs::write(dir.join("a.txt"), "tres\n").unwrap();
        assert!(command(bin, &dir, &["add", "--", "a.txt"]).unwrap().output().unwrap().status.success());
        assert!(!mark.exists());
    }

    /// Un repo «bare» metido como ficheros normales en otro: es lo que llega con un `git clone`.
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

    /// Un objeto que falta en un clon parcial se pediría con la orden que diga el repo.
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
        // Con una extensión del repo, el filtro global de LFS la ejecutaría.
        assert_eq!(parse_filters(&format!("{lfs}local\tlfs.extension.foo.clean\n")), ["filter.lfs"]);
        assert!(parse_filters(&format!("{lfs}global\tlfs.extension.foo.clean\n")).is_empty());
    }
}
