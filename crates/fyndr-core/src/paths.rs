//! Locations and root discovery.

use std::path::{Path, PathBuf};

pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("FYNDR_DATA_DIR") {
        return PathBuf::from(d);
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("fyndr")
}

pub fn index_path() -> PathBuf {
    data_dir().join("index.bin")
}

/// All fixed drives on Windows, `/` elsewhere.
pub fn default_roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
        const DRIVE_FIXED: u32 = 3;
        ('A'..='Z')
            .map(|l| format!("{l}:\\"))
            .filter(|root| {
                let wide: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
                // SAFETY: `wide` is a valid NUL-terminated UTF-16 string that outlives the call.
                unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_FIXED }
            })
            .map(PathBuf::from)
            .collect()
    }
    #[cfg(not(windows))]
    {
        vec![PathBuf::from("/")]
    }
}

/// Absolute path without trailing separators (except for a bare root like `C:\`).
pub fn normalize_root(p: &Path) -> std::io::Result<PathBuf> {
    let s = p.to_string_lossy();
    if cfg!(windows) && s.len() == 2 && s.ends_with(':') {
        return Ok(PathBuf::from(format!("{s}\\")));
    }
    let abs = std::path::absolute(p)?;
    let t = abs.to_string_lossy();
    let trimmed = t.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() || (cfg!(windows) && trimmed.len() == 2 && trimmed.ends_with(':')) {
        return Ok(abs);
    }
    Ok(PathBuf::from(trimmed))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    Other,
}

#[derive(Clone, Debug)]
pub struct Drive {
    pub root: PathBuf,
    pub letter: char,
    /// Volume label (may be empty).
    pub label: String,
    pub kind: DriveKind,
    /// Bytes; both 0 when the volume cannot be queried (e.g. empty card reader).
    pub total: u64,
    pub free: u64,
}

impl Drive {
    /// Explorer-style caption, e.g. `Yeni Birim (C:)`.
    pub fn display_name(&self) -> String {
        let base = if !self.label.is_empty() {
            self.label.as_str()
        } else {
            match self.kind {
                DriveKind::Fixed => "Yerel Disk",
                DriveKind::Removable => "Çıkarılabilir Disk",
                DriveKind::Network => "Ağ Sürücüsü",
                DriveKind::Optical => "DVD Sürücüsü",
                DriveKind::Other => "Sürücü",
            }
        };
        format!("{base} ({}:)", self.letter)
    }
}

/// All mounted volumes (Windows drive letters; `/` elsewhere).
pub fn drives() -> Vec<Drive> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{
            GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
        };
        use windows_sys::Win32::System::Diagnostics::Debug::SetErrorMode;
        const SEM_FAILCRITICALERRORS: u32 = 1;
        // SAFETY: plain Win32 calls; every pointer passed is valid for the duration of the call.
        unsafe {
            // No "insert a disk" dialogs for empty card readers.
            SetErrorMode(SEM_FAILCRITICALERRORS);
            let mask = GetLogicalDrives();
            let mut out = Vec::new();
            for i in 0..26u32 {
                if mask & (1 << i) == 0 {
                    continue;
                }
                let letter = (b'A' + i as u8) as char;
                let root = format!("{letter}:\\");
                let wide: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
                let kind = match GetDriveTypeW(wide.as_ptr()) {
                    2 => DriveKind::Removable,
                    3 => DriveKind::Fixed,
                    4 => DriveKind::Network,
                    5 => DriveKind::Optical,
                    _ => DriveKind::Other,
                };
                let mut label_buf = [0u16; 261];
                let ok = GetVolumeInformationW(
                    wide.as_ptr(),
                    label_buf.as_mut_ptr(),
                    label_buf.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                ) != 0;
                let label = if ok {
                    let n = label_buf.iter().position(|&c| c == 0).unwrap_or(label_buf.len());
                    String::from_utf16_lossy(&label_buf[..n])
                } else {
                    String::new()
                };
                let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
                if GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) == 0 {
                    total = 0;
                    avail = 0;
                }
                out.push(Drive { root: PathBuf::from(root), letter, label, kind, total, free: avail });
            }
            out
        }
    }
    #[cfg(not(windows))]
    {
        vec![Drive {
            root: PathBuf::from("/"),
            letter: '/',
            label: String::new(),
            kind: DriveKind::Fixed,
            total: 0,
            free: 0,
        }]
    }
}
