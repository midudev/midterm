//! Al salir no se queda nada de Midterm corriendo. macOS mete en la coalición de la app todo lo
//! que arranca desde ella, también lo que sigue vivo tras cerrar la shell (`nohup`, `setsid`,
//! demonios de los agentes como `codex app-server` u `opencode serve`). Mientras quede alguien en
//! ella, LaunchServices da la app por viva (`exited-with-subordinates` en `lsappinfo`) y el Dock la
//! enseña «Ejecutándose en segundo plano», aunque `midterm` ya haya terminado; y con lo que quede
//! de una vez anterior pasa lo mismo al salir de la siguiente (`relatedCoalitionPIDs`).
//!
//! Sacar a los hijos de la coalición al lanzarlos no se puede sin privilegios, y
//! `responsibility_spawnattrs_setdisclaim` no la cambia (probado en macOS 27): se cierra lo que
//! quede al salir.

use std::time::{Duration, Instant};

use rustix::process::{kill_process, Pid, Signal};

/// Cuándo arrancó el proceso (segundos y microsegundos), si sigue vivo (un zombi ya ha acabado).
fn born(pid: i32) -> Option<(u64, u64)> {
    let b = ffi::proc::bsd_info(pid).filter(|b| b.pbi_status != libc::SZOMB)?;
    Some((b.pbi_start_tvsec, b.pbi_start_tvusec))
}

/// Servicio XPC (de WebKit, del autorrelleno, de AppKit…): también van en la coalición, pero los
/// lanza `launchd` para la app y se van con ella. Ignoran SIGTERM: contarlos haría esperar a
/// todo el plazo en cada salida.
fn xpc_service(pid: i32) -> bool {
    ffi::proc::path(pid).is_some_and(|p| p.contains(".xpc/"))
}

/// Los demás procesos vivos de nuestra coalición, o `None` si no es nuestra: con el binario
/// lanzado desde una terminal (el banco, `cargo run`) va en la de la app de esa terminal, que
/// arrancó antes. En la coalición de una app todos nacen después de ella.
fn leftovers() -> Option<Vec<i32>> {
    let me = std::process::id() as i32;
    let id = ffi::proc::coalition(me)?;
    let since = born(me)?;
    let mut left = Vec::new();
    for pid in ffi::proc::all_pids() {
        let pid = pid as i32;
        if pid == me || ffi::proc::coalition(pid) != Some(id) {
            continue;
        }
        let Some(b) = born(pid) else { continue };
        if b < since {
            return None;
        }
        if !xpc_service(pid) {
            left.push(pid);
        }
    }
    Some(left)
}

fn send(pids: &[i32], sig: Signal) {
    for pid in pids.iter().filter_map(|&p| Pid::from_raw(p)) {
        let _ = kill_process(pid, sig);
    }
}

/// Al salir de la app, con las shells ya colgadas: SIGTERM a lo que quede en la coalición y,
/// pasado `grace`, SIGKILL a lo que siga. Las shells interactivas no hacen caso de SIGTERM: con
/// el SIGHUP de antes tienen hasta entonces para guardar el historial. Vuelve en cuanto no queda
/// nadie.
pub fn close(grace: Duration) {
    let Some(mut left) = leftovers().filter(|l| !l.is_empty()) else { return };
    send(&left, Signal::TERM);
    let until = Instant::now() + grace;
    loop {
        std::thread::sleep(Duration::from_millis(20));
        left.retain(|&pid| born(pid).is_some());
        if left.is_empty() {
            return;
        }
        if Instant::now() >= until {
            // Un último barrido completo por si nació algún nieto antes de `SIGKILL`.
            if let Some(final_left) = leftovers().filter(|l| !l.is_empty()) {
                send(&final_left, Signal::KILL);
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Los tests van en la coalición de la terminal que los lanza: no es nuestra y no se toca.
    #[test]
    fn leaves_alone_a_coalition_that_is_not_ours() {
        assert_eq!(leftovers(), None);
        let start = Instant::now();
        close(Duration::from_secs(5));
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}
