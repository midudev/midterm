//! CF_UNICODETEXT and CF_HDROP, without altering clipboard contents when pasting an image.
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr;

use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows_sys::Win32::UI::Shell::DragQueryFileW;

const TEXT: u32 = 13;
const FILES: u32 = 15;

struct Board;
impl Board {
    fn open() -> Option<Self> {
        // SAFETY: owned by the current thread; the guard closes it on this same thread.
        (unsafe { OpenClipboard(GetActiveWindow()) } != 0).then(|| Self)
    }
}
impl Drop for Board {
    fn drop(&mut self) {
        // SAFETY: only constructed while the clipboard is open.
        unsafe {
            CloseClipboard();
        }
    }
}

pub fn text() -> Option<String> {
    let _board = Board::open()?;
    // SAFETY: memory is only read within GlobalSize while locked.
    unsafe {
        let data = GetClipboardData(TEXT);
        if data.is_null() {
            return None;
        }
        let len = GlobalSize(data) / 2;
        if len == 0 || len > isize::MAX as usize / 2 {
            return None;
        }
        let ptr = GlobalLock(data).cast::<u16>();
        if ptr.is_null() {
            return None;
        }
        let buf = std::slice::from_raw_parts(ptr, len);
        let end = buf.iter().position(|&n| n == 0).unwrap_or(len);
        let text = String::from_utf16_lossy(&buf[..end]);
        GlobalUnlock(data);
        Some(text)
    }
}

pub fn set(text: &str) {
    let Some(_board) = Board::open() else { return };
    let buf: Vec<_> = text.encode_utf16().chain([0]).collect();
    // SAFETY: movable memory ownership is transferred only if SetClipboardData succeeds.
    // Otherwise the memory remains ours.
    unsafe {
        let data = GlobalAlloc(GMEM_MOVEABLE, buf.len() * 2);
        if data.is_null() {
            return;
        }
        let dst = GlobalLock(data).cast::<u16>();
        if !dst.is_null() {
            ptr::copy_nonoverlapping(buf.as_ptr(), dst, buf.len());
            GlobalUnlock(data);
            if EmptyClipboard() != 0 && !SetClipboardData(TEXT, data).is_null() {
                return;
            }
        }
        GlobalFree(data);
    }
}

pub fn files() -> Vec<PathBuf> {
    let Some(_board) = Board::open() else { return Vec::new() };
    // SAFETY: HDROP remains owned by the clipboard. The second query bounds the write
    // to the path capacity computed by the first.
    unsafe {
        let h = GetClipboardData(FILES);
        if h.is_null() {
            return Vec::new();
        }
        let count = DragQueryFileW(h, u32::MAX, ptr::null_mut(), 0);
        (0..count.min(4096))
            .filter_map(|i| {
                let len = DragQueryFileW(h, i, ptr::null_mut(), 0);
                if len == 0 || len > 32767 {
                    return None;
                }
                let mut path = vec![0u16; len as usize + 1];
                let read = DragQueryFileW(h, i, path.as_mut_ptr(), len + 1);
                (read == len).then(|| PathBuf::from(OsString::from_wide(&path[..len as usize])))
            })
            .collect()
    }
}

pub fn image() -> bool {
    // SAFETY: only queries standard formats CF_BITMAP, CF_DIB, and CF_DIBV5.
    [2, 8, 17].into_iter().any(|id| unsafe { IsClipboardFormatAvailable(id) != 0 })
}
