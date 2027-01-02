//! Win32 helpers. All borrowed pointers end within the call.
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows::core::{Interface, PCWSTR};
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows_sys::Win32::Globalization::{GetUserDefaultLocaleName, GetUserDefaultUILanguage, LCIDToLocaleName};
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

/// Restricts dynamic DLL loads (`LoadLibrary`, COM, Shell) to `System32`, preventing
/// DLL hijacking from the downloads folder or the current working directory.
pub fn harden_dll_search() {
    use windows_sys::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
    // SAFETY: global call with no borrowed pointers before loading optional DLLs.
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

/// GUI applications start without a console. We preserve any redirection
/// from the caller and only attach to its console for CLI options.
pub fn attach_cli() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::*;
    // SAFETY: AttachConsole does not take ownership of the parent's handles.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() || out == INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// Plays the default alert sound without waiting for it to end.
pub fn beep() {
    use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows_sys::Win32::UI::WindowsAndMessaging::MB_OK;
    // SAFETY: no pointers; the sound plays on its own.
    unsafe {
        MessageBeep(MB_OK);
    }
}

pub const APP_ID: &str = "dev.midu.midterm";

pub fn app_id() {
    // SAFETY: NUL-terminated identifier matching the installer shortcuts.
    if let Some(id) = wide(OsStr::new(APP_ID)) {
        unsafe {
            let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr()));
        }
    }
}

pub fn locale() -> Option<String> {
    let mut buf = [0; 85];
    // SAFETY: size is in UTF-16 code units and includes the NUL terminator.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    (len > 1).then(|| String::from_utf16_lossy(&buf[..len as usize - 1]).replace('-', "_"))
}

/// Windows display language, which is not always the date/number format locale (`locale`).
pub fn ui_locale() -> Option<String> {
    let mut buf = [0; 85];
    // SAFETY: size is in UTF-16 code units and includes the NUL terminator.
    let len = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage().into(), buf.as_mut_ptr(), buf.len() as i32, 0) };
    (len > 1).then(|| String::from_utf16_lossy(&buf[..len as usize - 1]).replace('-', "_"))
}

/// Moves a file to the Recycle Bin. If it does not fit or the drive has none, Windows
/// prompts before permanently deleting it (`FOF_WANTNUKEWARNING`); declining returns an error.
pub fn recycle(path: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE,
        SHFILEOPSTRUCTW,
    };
    if !path.is_absolute() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    // git yields paths with `/`, which do not work here. The list must be double-NUL terminated.
    let path =
        OsString::from_wide(&path.as_os_str().encode_wide().map(|c| if c == 47 { 92 } else { c }).collect::<Vec<_>>());
    let mut from = wide(&path).ok_or(std::io::ErrorKind::InvalidInput)?;
    from.push(0);
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING;
    let mut op = SHFILEOPSTRUCTW { wFunc: FO_DELETE, pFrom: from.as_ptr(), fFlags: flags as u16, ..Default::default() };
    // SAFETY: `from` is double-NUL terminated and, like `op`, lives for the entire call.
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 {
        return Err(std::io::Error::other(format!("SHFileOperation: {code:#x}")));
    }
    if op.fAnyOperationsAborted != 0 {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

pub fn reduce_motion() -> bool {
    let mut animated = 1i32;
    // SAFETY: SPI_GETCLIENTAREAANIMATION expects a pointer to a BOOL.
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut animated).cast(), 0) != 0 && animated == 0 }
}

pub fn idle_seconds() -> f64 {
    let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: struct initialized with its size. Both counters wrap around after 49 days.
    unsafe {
        if GetLastInputInfo(&mut last) == 0 {
            return 0.0;
        }
        f64::from(GetTickCount().wrapping_sub(last.dwTime)) / 1000.0
    }
}

pub fn monospace_families() -> Vec<String> {
    // SAFETY: DirectWrite returns interfaces with their own references. We allocate all
    // UTF-16 code units requested by GetString, including the trailing NUL.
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

/// crossfont 0.9 rasterizes on Windows, but leaves every glyph advance at zero.
/// DirectWrite provides it in design units, including for whitespace.
pub struct Advances {
    face: IDWriteFontFace,
    scale: f32,
}

impl Advances {
    pub fn new(family: &str, bold: bool, px: f32) -> Option<Self> {
        let name = wide(OsStr::new(family))?;
        let weight = if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        // SAFETY: `name` is NUL-terminated and each interface holds its own COM reference.
        unsafe {
            let factory = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let mut collection = None;
            factory.GetSystemFontCollection(&mut collection, false).ok()?;
            let collection = collection?;
            let (mut index, mut exists) = (0, windows::core::BOOL::default());
            collection.FindFamilyName(PCWSTR(name.as_ptr()), &mut index, &mut exists).ok()?;
            if !exists.as_bool() {
                return None;
            }
            let family = collection.GetFontFamily(index).ok()?;
            let font =
                family.GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL).ok()?;
            let face = font.CreateFontFace().ok()?;
            let mut metrics = DWRITE_FONT_METRICS::default();
            face.GetMetrics(&mut metrics);
            Some(Self { face, scale: px / f32::from(metrics.designUnitsPerEm.max(1)) })
        }
    }

    pub fn advance(&self, c: char) -> Option<f32> {
        let mut id = 0;
        let mut metrics = DWRITE_GLYPH_METRICS::default();
        // SAFETY: a single Unicode code point and one output element in both calls.
        unsafe {
            self.face.GetGlyphIndices(&(c as u32), 1, &mut id).ok()?;
            if id == 0 {
                return None;
            }
            self.face.GetDesignGlyphMetrics(&id, 1, &mut metrics, false).ok()?;
        }
        Some(metrics.advanceWidth as f32 * self.scale)
    }
}

pub fn pick(folder: bool, dir: Option<&Path>) -> Vec<PathBuf> {
    // SAFETY: called from a dedicated thread; COM interfaces are dropped before uninitializing the apartment.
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
