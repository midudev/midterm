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

/// Cuándo arrancó el proceso (microsegundos desde 1970), si sigue vivo (un zombi ya ha acabado).
fn born(pid: i32) -> Option<u64> {
    ffi::proc::info(pid).filter(|i| !i.zombie).map(|i| i.start_us)
}

/// Servicio XPC (de WebKit, del autorrelleno, de AppKit…): también van en la coalición, pero los
/// lanza `launchd` para la app y se van con ella. Ignoran SIGTERM: contarlos haría esperar a
/// todo el plazo en cada salida.
fn xpc_service(pid: i32) -> bool {
    ffi::proc::path(pid).is_some_and(|p| p.contains(".xpc/"))
}

/// Los demás procesos vivos de nuestra coalición, o `None` si no es nuestra: con el binario
/// lanzado desde una terminal (el banco, `cargo run`) va en la de la app de esa terminal, que
/// arrancó antes. `spare` es el que tiene que sobrevivirnos (ver [`close`]).
fn leftovers(spare: Option<u32>) -> Option<Vec<i32>> {
    let me = std::process::id() as i32;
    let id = ffi::proc::coalition(me)?;
    let since = born(me)?;
    let others = ffi::proc::all_pids()
        .into_iter()
        .map(|pid| pid as i32)
        .filter(|&pid| pid != me && ffi::proc::coalition(pid) == Some(id))
        .filter_map(|pid| Some((pid, born(pid)?)));
    to_close(since, others, spare, xpc_service)
}

/// De los demás de la coalición (con cuándo arrancó cada uno), a cuáles toca cerrar. En la de una
/// app todos nacen después de ella (`since`): si alguno es anterior, no es la nuestra.
fn to_close(
    since: u64,
    others: impl Iterator<Item = (i32, u64)>,
    spare: Option<u32>,
    service: impl Fn(i32) -> bool,
) -> Option<Vec<i32>> {
    let mut left = Vec::new();
    for (pid, born) in others {
        if born < since {
            return None;
        }
        if spare != Some(pid as u32) && !service(pid) {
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
///
/// `spare` se queda: el ayudante que instala una actualización espera a que acabemos, y cerrarlo
/// aquí la dejaba sin instalar y a midterm sin volver a abrirse. Es hijo nuestro y nadie lo
/// recoge: su pid no puede ser de otro.
pub fn close(grace: Duration, spare: Option<u32>) {
    let Some(mut left) = leftovers(spare).filter(|l| !l.is_empty()) else { return };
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
            if let Some(final_left) = leftovers(spare).filter(|l| !l.is_empty()) {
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
        assert_eq!(leftovers(None), None);
        let start = Instant::now();
        close(Duration::from_secs(5), None);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn the_update_helper_outlives_us_and_the_rest_does_not() {
        // (pid, nacimiento): un demonio, el ayudante de la actualización y un servicio XPC.
        let others = [(20, 105), (21, 110), (22, 101)];
        let service = |pid| pid == 22;
        assert_eq!(to_close(100, others.into_iter(), Some(21), service), Some(vec![20]));
        assert_eq!(to_close(100, others.into_iter(), None, service), Some(vec![20, 21]));
        // Alguien anterior a nosotros: la coalición es de otra app y no se toca a nadie.
        assert_eq!(to_close(104, others.into_iter(), Some(21), service), None);
    }
}
