//! Windows shell integration: file operations with the native progress/conflict dialogs,
//! the real file clipboard (shared with Explorer), Properties and "Open with".

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Copy,
    Move,
    /// Move to the Recycle Bin.
    Recycle,
    /// Delete permanently (the shell asks for confirmation).
    Delete,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::ptr::null_mut;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows_sys::Win32::UI::Shell::{
        DragQueryFileW, SHELLEXECUTEINFOW, SHFILEOPSTRUCTW, SHFileOperationW, ShellExecuteExW, ShellExecuteW,
    };

    const CF_HDROP: u32 = 15;
    const FO_MOVE: u32 = 1;
    const FO_COPY: u32 = 2;
    const FO_DELETE: u32 = 3;
    const FOF_RENAMEONCOLLISION: u16 = 0x0008;
    const FOF_ALLOWUNDO: u16 = 0x0040;
    const SEE_MASK_INVOKEIDLIST: u32 = 0x0000_000C;
    const SW_SHOW: i32 = 5;

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    /// `a\0b\0\0` as required by SHFileOperation.
    fn wide_list(paths: &[PathBuf]) -> Vec<u16> {
        let mut v = Vec::new();
        for p in paths {
            v.extend(p.as_os_str().encode_wide());
            v.push(0);
        }
        v.push(0);
        v
    }

    pub fn file_op(op: Op, from: &[PathBuf], to: Option<&Path>) -> Result<(), String> {
        if from.is_empty() {
            return Ok(());
        }
        let from_w = wide_list(from);
        let to_w = to.map(|t| wide_list(&[t.to_path_buf()]));
        let (func, mut flags) = match op {
            Op::Copy => (FO_COPY, 0u16),
            Op::Move => (FO_MOVE, 0),
            Op::Recycle => (FO_DELETE, FOF_ALLOWUNDO),
            Op::Delete => (FO_DELETE, 0),
        };
        if op == Op::Copy && to.is_some_and(|t| from.iter().all(|f| f.parent() == Some(t))) {
            flags |= FOF_RENAMEONCOLLISION;
        }
        let mut s = SHFILEOPSTRUCTW {
            hwnd: null_mut(),
            wFunc: func,
            pFrom: from_w.as_ptr(),
            pTo: to_w.as_ref().map_or(std::ptr::null(), |t| t.as_ptr()),
            fFlags: flags,
            fAnyOperationsAborted: 0,
            hNameMappings: null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };
        // SAFETY: `s` points at NUL-terminated buffers that outlive the call.
        let code = unsafe { SHFileOperationW(&mut s) };
        if code != 0 && s.fAnyOperationsAborted == 0 {
            return Err(format!("İşlem başarısız (kod 0x{code:X})"));
        }
        Ok(())
    }

    pub fn clipboard_set(paths: &[PathBuf], cut: bool) -> Result<(), String> {
        let mut bytes: Vec<u8> = Vec::new();
        // DROPFILES: pFiles = 20, pt = (0,0), fNC = 0, fWide = 1
        for v in [20u32, 0, 0, 0, 1] {
            bytes.extend(v.to_le_bytes());
        }
        for u in wide_list(paths) {
            bytes.extend(u.to_le_bytes());
        }
        // SAFETY: standard clipboard protocol; every handle is checked and released on all paths.
        unsafe {
            let h = alloc_with(&bytes).ok_or("Bellek ayrılamadı")?;
            let effect = alloc_with(&(if cut { 2u32 } else { 5u32 }).to_le_bytes()).ok_or("Bellek ayrılamadı")?;
            if OpenClipboard(null_mut()) == 0 {
                return Err("Pano açılamadı".into());
            }
            EmptyClipboard();
            let ok = !SetClipboardData(CF_HDROP, h).is_null();
            let fmt = RegisterClipboardFormatW(wide(OsStr::new("Preferred DropEffect")).as_ptr());
            SetClipboardData(fmt, effect);
            CloseClipboard();
            if ok { Ok(()) } else { Err("Panoya yazılamadı".into()) }
        }
    }

    unsafe fn alloc_with(data: &[u8]) -> Option<*mut core::ffi::c_void> {
        // SAFETY: caller upholds clipboard usage; we copy `data.len()` bytes into a fresh allocation.
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, data.len());
            if h.is_null() {
                return None;
            }
            let p = GlobalLock(h) as *mut u8;
            if p.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            GlobalUnlock(h);
            Some(h)
        }
    }

    /// (paths, cut). Empty when the clipboard holds no files.
    pub fn clipboard_get() -> (Vec<PathBuf>, bool) {
        // SAFETY: handles from the clipboard are only read while it is open.
        unsafe {
            if OpenClipboard(null_mut()) == 0 {
                return (Vec::new(), false);
            }
            let mut out = Vec::new();
            let mut cut = false;
            let h = GetClipboardData(CF_HDROP);
            if !h.is_null() {
                let n = DragQueryFileW(h, u32::MAX, null_mut(), 0);
                for i in 0..n {
                    let len = DragQueryFileW(h, i, null_mut(), 0) as usize;
                    let mut buf = vec![0u16; len + 1];
                    DragQueryFileW(h, i, buf.as_mut_ptr(), buf.len() as u32);
                    out.push(PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])));
                }
                let fmt = RegisterClipboardFormatW(wide(OsStr::new("Preferred DropEffect")).as_ptr());
                let e = GetClipboardData(fmt);
                if !e.is_null() {
                    let p = GlobalLock(e) as *const u32;
                    if !p.is_null() {
                        let effect = *p;
                        cut = effect & 2 != 0 && effect & 1 == 0;
                        GlobalUnlock(e);
                    }
                }
            }
            CloseClipboard();
            (out, cut)
        }
    }

    /// Cheap check (no clipboard open) used every frame for enabling "Paste".
    pub fn clipboard_get_has_files() -> bool {
        // SAFETY: plain query.
        unsafe { IsClipboardFormatAvailable(CF_HDROP) != 0 }
    }

    pub fn clipboard_clear() {
        // SAFETY: plain clipboard calls.
        unsafe {
            if OpenClipboard(null_mut()) != 0 {
                EmptyClipboard();
                CloseClipboard();
            }
        }
    }

    pub fn properties(path: &Path) -> Result<(), String> {
        let file = wide(path.as_os_str());
        let verb = wide(OsStr::new("properties"));
        // SAFETY: zeroed SHELLEXECUTEINFOW with the documented fields set; buffers outlive the call.
        unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_INVOKEIDLIST;
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.nShow = SW_SHOW;
            if ShellExecuteExW(&mut info) == 0 {
                return Err("Özellikler penceresi açılamadı".into());
            }
        }
        Ok(())
    }

    pub fn open_with(path: &Path) {
        let file = wide(path.as_os_str());
        let verb = wide(OsStr::new("openas"));
        // SAFETY: valid NUL-terminated strings for the duration of the call.
        unsafe {
            ShellExecuteW(null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOW);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    const NA: &str = "Bu özellik yalnızca Windows'ta var";
    pub fn file_op(_: Op, _: &[PathBuf], _: Option<&Path>) -> Result<(), String> {
        Err(NA.into())
    }
    pub fn clipboard_set(_: &[PathBuf], _: bool) -> Result<(), String> {
        Err(NA.into())
    }
    pub fn clipboard_get() -> (Vec<PathBuf>, bool) {
        (Vec::new(), false)
    }
    pub fn clipboard_clear() {}
    pub fn clipboard_get_has_files() -> bool {
        false
    }
    pub fn properties(_: &Path) -> Result<(), String> {
        Err(NA.into())
    }
    pub fn open_with(_: &Path) {}
}

pub use imp::*;
