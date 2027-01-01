//! Funciones de Win32. Todos los punteros prestados terminan dentro de la llamada.
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows::core::{Interface, PCWSTR};
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION};

pub mod clipboard;
pub mod d3d12;
pub mod ipc;
pub mod pty;
pub mod remote;

pub(crate) fn wide(s: &OsStr) -> Option<Vec<u16>> {
    let mut buf: Vec<_> = s.encode_wide().collect();
    if buf.contains(&0) {
        return None;
    }
    buf.push(0);
    Some(buf)
}

pub const APP_ID: &str = "dev.midu.midterm";

pub fn app_id() {
    // SAFETY: el identificador de los accesos directos del instalador, terminado en cero.
    if let Some(id) = wide(OsStr::new(APP_ID)) {
        unsafe {
            let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr()));
        }
    }
}

pub fn locale() -> Option<String> {
    let mut buf = [0; 85];
    // SAFETY: el tamaño está en unidades UTF-16 e incluye el terminador.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    (len > 1).then(|| String::from_utf16_lossy(&buf[..len as usize - 1]).replace('-', "_"))
}

pub fn reduce_motion() -> bool {
    let mut animated = 1i32;
    // SAFETY: SPI_GETCLIENTAREAANIMATION recibe un puntero a un BOOL.
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut animated).cast(), 0) != 0 && animated == 0 }
}

pub fn idle_seconds() -> f64 {
    let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: estructura inicializada con su tamaño. Los dos contadores se desbordan a los 49 días.
    unsafe {
        if GetLastInputInfo(&mut last) == 0 {
            return 0.0;
        }
        f64::from(GetTickCount().wrapping_sub(last.dwTime)) / 1000.0
    }
}

pub fn monospace_families() -> Vec<String> {
    // SAFETY: DirectWrite devuelve interfaces con referencias propias. Se reservan todas
    // las unidades UTF-16 que pide GetString, incluido el cero final.
    unsafe {
        let Ok(factory) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) else { return Vec::new() };
        let mut collection = None;
        let _ = factory.GetSystemFontCollection(&mut collection, false);
        let Some(collection) = collection else { return Vec::new() };
        (0..collection.GetFontFamilyCount())
            .filter_map(|index| {
                let family = collection.GetFontFamily(index).ok()?;
                let font = family
                    .GetFirstMatchingFont(
                        DWRITE_FONT_WEIGHT_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                    )
                    .ok()?;
                if !font.cast::<IDWriteFont1>().ok()?.IsMonospacedFont().as_bool() {
                    return None;
                }
                let names = family.GetFamilyNames().ok()?;
                let len = names.GetStringLength(0).ok()? as usize;
                let mut buf = vec![0; len + 1];
                names.GetString(0, &mut buf).ok()?;
                Some(String::from_utf16_lossy(&buf[..len]))
            })
            .collect()
    }
}

pub fn pick(folder: bool, dir: Option<&Path>) -> Vec<PathBuf> {
    // SAFETY: se llama desde un hilo dedicado; las interfaces se sueltan antes del apartamento.
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return Vec::new();
        }
        let result = (|| -> windows::core::Result<Vec<PathBuf>> {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let mode = if folder { FOS_PICKFOLDERS } else { FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST };
            dlg.SetOptions(dlg.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | mode)?;
            if let Some(path) = dir.and_then(|p| wide(p.as_os_str())) {
                let item: windows::core::Result<IShellItem> = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None);
                if let Ok(item) = item {
                    let _ = dlg.SetFolder(&item);
                }
            }
            dlg.Show(None)?;
            let items = dlg.GetResults()?;
            let mut files = Vec::new();
            for index in 0..items.GetCount()? {
                let path = items.GetItemAt(index)?.GetDisplayName(SIGDN_FILESYSPATH)?;
                files.push(PathBuf::from(OsString::from_wide(path.as_wide())));
                CoTaskMemFree(Some(path.0.cast()));
            }
            Ok(files)
        })();
        CoUninitialize();
        result.unwrap_or_default()
    }
}
