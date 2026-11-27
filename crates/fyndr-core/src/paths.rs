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
