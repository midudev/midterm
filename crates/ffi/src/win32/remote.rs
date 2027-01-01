//! Preferencias del control remoto bajo DPAPI del usuario y espera no activa con WinSock.
use std::io::{self, Error};
use std::net::{TcpStream, UdpSocket};
use std::os::windows::io::AsRawSocket;
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Networking::WinSock::*;
use windows_sys::Win32::Security::Cryptography::*;

pub fn protect(bytes: &[u8]) -> io::Result<Vec<u8>> {
    transform(bytes, true)
}
pub fn unprotect(bytes: &[u8]) -> io::Result<Vec<u8>> {
    transform(bytes, false)
}

fn transform(bytes: &[u8], save: bool) -> io::Result<Vec<u8>> {
    let len = u32::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    let source = CRYPT_INTEGER_BLOB { cbData: len, pbData: bytes.as_ptr().cast_mut() };
    let mut result = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI trata la entrada como solo lectura y devuelve un bloque LocalAlloc.
    // Se usa el perfil que ejecuta la aplicación, nunca el ámbito de toda la máquina.
    unsafe {
        let ok = if save {
            CryptProtectData(&source, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut result)
        } else {
            CryptUnprotectData(&source, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut result)
        };
        if ok == 0 {
            return Err(Error::last_os_error());
        }
        if result.pbData.is_null() {
            return Ok(Vec::new());
        }
        let bytes = std::slice::from_raw_parts(result.pbData, result.cbData as usize).to_vec();
        if !save {
            for b in std::slice::from_raw_parts_mut(result.pbData, result.cbData as usize) {
                std::ptr::write_volatile(b, 0);
            }
            std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
        }
        LocalFree(result.pbData.cast());
        Ok(bytes)
    }
}

/// El datagrama solo sirve para despertar al hilo: los datos viajan por el canal de Rust.
pub fn wait(wake: &UdpSocket, relay: Option<(&TcpStream, bool)>, timeout: Duration) -> (bool, bool) {
    let mut fds = [WSAPOLLFD { fd: wake.as_raw_socket() as _, events: POLLRDNORM, revents: 0 }, WSAPOLLFD::default()];
    if let Some((tcp, write)) = relay {
        fds[1].fd = tcp.as_raw_socket() as _;
        fds[1].events = POLLRDNORM | if write { POLLOUT } else { 0 };
    }
    // SAFETY: los dos sockets son prestados y el array tiene sitio para ambos.
    let ready = unsafe {
        WSAPoll(fds.as_mut_ptr(), if relay.is_some() { 2 } else { 1 }, timeout.as_millis().min(i32::MAX as u128) as i32)
    };
    if ready < 0 {
        return (true, false);
    }
    let r = fds[1].revents;
    (r & (POLLIN | POLLHUP | POLLERR | POLLNVAL) != 0, r & POLLOUT != 0)
}
