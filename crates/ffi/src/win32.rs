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

/// Restringe las cargas dinámicas de DLL (`LoadLibrary`, COM, Shell) a `System32`, evitando
/// el secuestro de DLL desde la carpeta de descargas o el directorio de trabajo actual.
pub fn harden_dll_search() {
    use windows_sys::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
    // SAFETY: llamada global sin punteros prestados antes de cargar DLLs opcionales.
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

/// Las aplicaciones GUI arrancan sin consola. Conservamos cualquier redirección
/// del llamador y solo nos unimos a su consola para las opciones de la CLI.
pub fn attach_cli() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::*;
    // SAFETY: AttachConsole no toma posesión de los handles del padre.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() || out == INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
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

/// Lleva un fichero a la papelera de reciclaje. Si ahí no cabe o el disco no tiene, Windows
/// pregunta antes de borrarlo del todo (`FOF_WANTNUKEWARNING`); al decir que no, da error.
pub fn recycle(path: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE,
        SHFILEOPSTRUCTW,
    };
    if !path.is_absolute() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    // git da las rutas con `/`, que aquí no valen. La lista acaba en dos ceros.
    let path =
        OsString::from_wide(&path.as_os_str().encode_wide().map(|c| if c == 47 { 92 } else { c }).collect::<Vec<_>>());
    let mut from = wide(&path).ok_or(std::io::ErrorKind::InvalidInput)?;
    from.push(0);
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING;
    let mut op = SHFILEOPSTRUCTW { wFunc: FO_DELETE, pFrom: from.as_ptr(), fFlags: flags as u16, ..Default::default() };
    // SAFETY: `from` termina en dos ceros y, como `op`, vive durante toda la llamada.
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

/// crossfont 0.9 rasteriza en Windows, pero deja a cero el avance de cada glifo.
/// DirectWrite lo da en unidades de diseño, también para los espacios en blanco.
pub struct Advances {
    face: IDWriteFontFace,
    scale: f32,
}

impl Advances {
    pub fn new(family: &str, bold: bool, px: f32) -> Option<Self> {
        let name = wide(OsStr::new(family))?;
        let weight = if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        // SAFETY: name termina en NUL y cada interfaz tiene su propia referencia COM.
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
        // SAFETY: un único código Unicode y un elemento de salida en ambas llamadas.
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
