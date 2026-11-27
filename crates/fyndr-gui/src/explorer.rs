//! File-manager side of the app: navigation targets, directory listings, quick-access folders.

use fyndr_core::{Hit, SortKey, paths};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    ThisPc,
    Folder(PathBuf),
}

impl View {
    pub fn label(&self) -> String {
        match self {
            View::ThisPc => "Bu bilgisayar".to_owned(),
            View::Folder(p) => p.to_string_lossy().into_owned(),
        }
    }
}

pub struct Entry {
    pub hit: Hit,
    pub hidden: bool,
}

pub struct Listing {
    pub entries: Vec<Entry>,
    pub error: Option<String>,
}

fn is_hidden(name: &str, md: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let _ = name;
        md.file_attributes() & 0x6 != 0 // HIDDEN | SYSTEM
    }
    #[cfg(not(windows))]
    {
        let _ = md;
        name.starts_with('.')
    }
}

/// Read one directory from disk (blocking).
pub fn read_listing(path: &Path) -> Listing {
    let mut listing = Listing { entries: Vec::new(), error: None };
    let rd = match fs::read_dir(path) {
        Ok(rd) => rd,
        Err(e) => {
            listing.error = Some(e.to_string());
            return listing;
        }
    };
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        let modified = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        listing.entries.push(Entry {
            hidden: is_hidden(&name, &md),
            hit: Hit {
                path: e.path().to_string_lossy().into_owned(),
                is_dir: md.is_dir(),
                size: if md.is_dir() { 0 } else { md.len() },
                modified,
                name,
            },
        });
    }
    listing
}

/// Folders first, then the chosen key (name/size/modified); hidden entries optional.
pub fn sorted_rows(l: &Listing, key: SortKey, desc: bool, show_hidden: bool) -> Vec<Hit> {
    let mut rows: Vec<Hit> =
        l.entries.iter().filter(|e| show_hidden || !e.hidden).map(|e| e.hit.clone()).collect();
    rows.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            let ord = match key {
                SortKey::Size if !a.is_dir => a.size.cmp(&b.size),
                SortKey::Modified => a.modified.cmp(&b.modified),
                _ => std::cmp::Ordering::Equal,
            }
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            if desc { ord.reverse() } else { ord }
        })
    });
    rows
}

pub fn type_name(h: &Hit) -> String {
    if h.is_dir {
        return "Dosya klasörü".to_owned();
    }
    match Path::new(&h.name).extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => format!("{} Dosyası", ext.to_uppercase()),
        _ => "Dosya".to_owned(),
    }
}

pub fn parent_view(v: &View) -> Option<View> {
    match v {
        View::ThisPc => None,
        View::Folder(p) => Some(match p.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => View::Folder(parent.to_path_buf()),
            _ => View::ThisPc,
        }),
    }
}

/// (label, path) of the standard user folders that exist.
pub fn known_folders() -> Vec<(&'static str, PathBuf)> {
    [
        ("Masaüstü", dirs::desktop_dir()),
        ("İndirilenler", dirs::download_dir()),
        ("Belgeler", dirs::document_dir()),
        ("Resimler", dirs::picture_dir()),
        ("Müzikler", dirs::audio_dir()),
        ("Videolar", dirs::video_dir()),
    ]
    .into_iter()
    .filter_map(|(n, p)| p.filter(|p| p.is_dir()).map(|p| (n, p)))
    .collect()
}

fn pins_path() -> PathBuf {
    paths::data_dir().join("pins.txt")
}

pub fn load_pins() -> Vec<PathBuf> {
    fs::read_to_string(pins_path())
        .map(|s| s.lines().filter(|l| !l.is_empty()).map(PathBuf::from).filter(|p| p.is_dir()).collect())
        .unwrap_or_default()
}

pub fn save_pins(pins: &[PathBuf]) {
    let _ = fs::create_dir_all(paths::data_dir());
    let text: Vec<String> = pins.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let _ = fs::write(pins_path(), text.join("\n"));
}

/// `46,2 GB` / `476 GB`: three significant digits with a decimal comma, like Explorer.
pub fn fmt_capacity(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut v, mut u) = (n as f64, 0);
    while v >= 1024.0 && u < U.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    // Explorer truncates rather than rounds (930,99 GB shows as 930 GB).
    let trunc = |digits: i32| {
        let m = 10f64.powi(digits);
        let t = (v * m).floor() / m;
        format!("{t:.*}", digits as usize)
    };
    let s = if u == 0 || v >= 100.0 {
        trunc(0)
    } else if v >= 10.0 {
        trunc(1)
    } else {
        trunc(2)
    };
    format!("{} {}", s.replace('.', ","), U[u])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(name: &str, is_dir: bool, size: u64, modified: i64) -> Entry {
        Entry {
            hidden: name.starts_with('.'),
            hit: Hit { path: name.into(), name: name.into(), is_dir, size, modified },
        }
    }

    #[test]
    fn folders_first_and_hidden_filtered() {
        let l = Listing {
            error: None,
            entries: vec![
                hit("b.txt", false, 5, 1),
                hit("Zdir", true, 0, 2),
                hit("a.txt", false, 9, 3),
                hit(".secret", false, 1, 4),
                hit("adir", true, 0, 5),
            ],
        };
        let names = |rows: Vec<Hit>| rows.into_iter().map(|h| h.name).collect::<Vec<_>>();
        assert_eq!(names(sorted_rows(&l, SortKey::Name, false, false)), ["adir", "Zdir", "a.txt", "b.txt"]);
        assert_eq!(names(sorted_rows(&l, SortKey::Size, true, true)), ["Zdir", "adir", "a.txt", "b.txt", ".secret"]);
    }

    #[test]
    fn capacity_formatting() {
        assert_eq!(fmt_capacity(476 * 1024 * 1024 * 1024), "476 GB");
        // 46.25 GiB truncates (not rounds) to 46,2; 930.99 GiB shows as 930
        assert_eq!(fmt_capacity((46.25 * 1024.0 * 1024.0 * 1024.0) as u64), "46,2 GB");
        assert_eq!(fmt_capacity((930.99 * 1024.0 * 1024.0 * 1024.0) as u64), "930 GB");
    }

    #[test]
    #[cfg(windows)]
    fn parent_of_drive_root_is_this_pc() {
        assert_eq!(parent_view(&View::Folder("C:\\".into())), Some(View::ThisPc));
        assert_eq!(parent_view(&View::Folder("C:\\Users".into())), Some(View::Folder("C:\\".into())));
    }
}
