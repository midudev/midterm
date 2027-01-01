//! ConPTY con dos canales síncronos independientes. Así midterm conserva los mismos
//! lectores por lotes y el mismo parser de Alacritty en todos los sistemas.
//! Al terminar la shell o cerrar un panel, un hilo de espera cierra la pseudoconsola.
//! ClosePseudoConsole puede bloquear hasta que el lector consuma el último frame.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Error, Result};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::Threading::*;

use super::wide;

struct Console(HPCON);

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: CreatePseudoConsole tuvo éxito y el único dueño es Console.
        unsafe {
            ClosePseudoConsole(self.0);
        }
    }
}

pub struct Pty {
    pid: u32,
    console: Arc<Mutex<Option<Console>>>,
    close: Arc<OwnedHandle>,
}

fn size(cols: u16, lines: u16) -> COORD {
    COORD { X: cols.clamp(1, i16::MAX as u16) as i16, Y: lines.clamp(1, i16::MAX as u16) as i16 }
}

impl Pty {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn resize(&self, cols: u16, lines: u16) {
        if let Some(ref console) = *self.console.lock().unwrap_or_else(|e| e.into_inner()) {
            // SAFETY: el cerrojo impide que se cierre durante la llamada.
            unsafe {
                ResizePseudoConsole(console.0, size(cols, lines));
            }
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        // SAFETY: el hilo que espera tiene otra referencia al mismo evento.
        unsafe {
            SetEvent(self.close.as_raw_handle());
        }
    }
}

/// Citas compatibles con CommandLineToArgvW. Se pasa también la ruta de la aplicación
/// por separado: una ruta con espacios no puede elegir otro ejecutable.
fn command_line(exe: &Path, args: &[String]) -> Result<Vec<u16>> {
    let mut line = vec![b'"' as u16];
    line.extend(exe.as_os_str().encode_wide());
    line.push(b'"' as u16);
    for arg in args {
        line.push(32);
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            line.extend(arg.encode_utf16());
            continue;
        }
        line.push(34);
        let mut slashes = 0;
        for c in arg.encode_utf16() {
            if c == 92 {
                slashes += 1;
                continue;
            }
            line.extend(std::iter::repeat_n(92, if c == 34 { slashes * 2 + 1 } else { slashes }));
            slashes = 0;
            line.push(c);
        }
        line.extend(std::iter::repeat_n(92, slashes * 2));
        line.push(34);
    }
    if line.len() >= 32767 || line.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    line.push(0);
    Ok(line)
}

fn environment(overrides: &HashMap<String, String>) -> Result<Vec<u16>> {
    let mut entries = BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        entries.insert(name.to_ascii_uppercase(), (name, value));
    }
    for (name, value) in overrides {
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        entries.insert(OsStr::new(name).to_ascii_uppercase(), (name.into(), value.into()));
    }
    let mut block = Vec::new();
    for (_, (name, value)) in entries {
        block.extend(name.encode_wide());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn start(
    console: &Console,
    exe: &Path,
    args: &[String],
    cwd: &Path,
    env: &HashMap<String, String>,
) -> Result<(OwnedHandle, u32)> {
    if !exe.is_absolute() || !cwd.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let app = wide(exe.as_os_str()).ok_or(io::ErrorKind::InvalidInput)?;
    let dir = wide(cwd.as_os_str()).ok_or(io::ErrorKind::InvalidInput)?;
    let mut line = command_line(exe, args)?;
    let vars = environment(env)?;
    // SAFETY: la lista de atributos vive en memoria alineada hasta después de
    // CreateProcessW. El HPCON va por valor y no se hereda ningún handle de la app.
    unsafe {
        let mut bytes = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        if bytes == 0 {
            return Err(Error::last_os_error());
        }
        let mut list = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let attrs = list.as_mut_ptr().cast();
        if InitializeProcThreadAttributeList(attrs, 1, 0, &mut bytes) == 0 {
            return Err(Error::last_os_error());
        }
        let mut info = STARTUPINFOEXW::default();
        info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        // Con los tres handles a NULL, la shell abre los canales de ConPTY incluso
        // cuando midterm se lanza desde otro terminal con stdout redirigido.
        info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        info.lpAttributeList = attrs;
        let mut child = PROCESS_INFORMATION::default();
        let ok = UpdateProcThreadAttribute(
            attrs,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            console.0 as *const _,
            size_of::<HPCON>(),
            null_mut(),
            null(),
        ) != 0
            && CreateProcessW(
                app.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                vars.as_ptr().cast(),
                dir.as_ptr(),
                &info.StartupInfo,
                &mut child,
            ) != 0;
        let error = (!ok).then(Error::last_os_error);
        DeleteProcThreadAttributeList(attrs);
        if let Some(e) = error {
            return Err(e);
        }
        CloseHandle(child.hThread);
        Ok((OwnedHandle::from_raw_handle(child.hProcess), child.dwProcessId))
    }
}

// ConPTY exige E/S síncrona. No dependemos de que std::io::pipe la use en Windows.
fn channel() -> Result<(File, File)> {
    let (mut reader, mut writer) = (null_mut(), null_mut());
    // SAFETY: CreatePipe entrega dos handles privados y cada File consume uno.
    unsafe {
        if windows_sys::Win32::System::Pipes::CreatePipe(&mut reader, &mut writer, null(), 0) == 0 {
            return Err(Error::last_os_error());
        }
        Ok((File::from_raw_handle(reader), File::from_raw_handle(writer)))
    }
}

/// Devuelve (sesión, salida, entrada). La salida se drena hasta EOF aunque se cierre el panel.
pub fn spawn(
    exe: &Path,
    args: &[String],
    cwd: &Path,
    env: &HashMap<String, String>,
    cols: u16,
    lines: u16,
) -> Result<(Pty, File, File)> {
    let (input, writer) = channel()?;
    let (reader, output) = channel()?;
    // SAFETY: evento privado sin nombre. Se comparte por Arc entre el panel y el hilo.
    let close = unsafe {
        let handle = CreateEventW(null(), 1, 0, null());
        if handle.is_null() {
            return Err(Error::last_os_error());
        }
        Arc::new(OwnedHandle::from_raw_handle(handle))
    };
    let mut id = 0;
    // SAFETY: las dos tuberías están abiertas y separadas. Windows duplica sus extremos.
    let hr =
        unsafe { CreatePseudoConsole(size(cols, lines), input.as_raw_handle(), output.as_raw_handle(), 0, &mut id) };
    if hr < 0 {
        return Err(Error::other(format!("CreatePseudoConsole: {hr:#x}")));
    }
    let console = Console(id);
    drop((input, output));
    let (child, pid) = start(&console, exe, args, cwd, env)?;
    let console = Arc::new(Mutex::new(Some(console)));
    let pty = Pty { pid, console: console.clone(), close: close.clone() };
    std::thread::Builder::new().name("conpty-exit".into()).spawn(move || {
        let handles = [child.as_raw_handle(), close.as_raw_handle()];
        // SAFETY: se mantienen vivos el proceso y el evento mientras se espera.
        unsafe {
            WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
        }
        let to_close = console.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(to_close);
    })?;
    Ok((pty, reader, writer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::Duration;

    #[test]
    fn escapes_spaces_quotes_and_final_backslashes() {
        let line =
            command_line(Path::new(r"C:\Program Files\sh.exe"), &["".into(), "x\"y".into(), "a b\\".into()]).unwrap();
        assert_eq!(String::from_utf16_lossy(&line[..line.len() - 1]), r#""C:\Program Files\sh.exe" "" "x\"y" "a b\\""#);
    }

    #[test]
    fn conpty_input_resize_output_and_exit() {
        let exe = std::env::var_os("ComSpec").unwrap();
        let cwd = std::env::current_dir().unwrap();
        let (pty, mut reader, mut writer) = spawn(
            Path::new(&exe),
            &["/d".into(), "/q".into()],
            &cwd,
            &HashMap::from([("MIDTERM_TEST".into(), "conpty-ok".into())]),
            80,
            24,
        )
        .unwrap();
        assert_ne!(pty.pid(), 0);
        pty.resize(110, 30);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut out = String::new();
            let _ = reader.read_to_string(&mut out);
            let _ = tx.send(out);
        });
        writer.write_all(b"echo %MIDTERM_TEST%\rexit\r").unwrap();
        let output = rx.recv_timeout(Duration::from_secs(15)).expect("ConPTY did not close");
        assert!(output.contains("conpty-ok"), "{output:?}");
    }
}
