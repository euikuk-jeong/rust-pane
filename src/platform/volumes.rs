//! Volumes for the sidebar and drive tabs.
//!
//! - Windows: drive letters from `GetLogicalDrives` (no drive is touched).
//! - macOS: `/` and the folders in `/Volumes`, minus the alias of `/`.
//! - Linux (dev only): `/` and folders in `/media/$USER`, `/run/media/$USER`,
//!   `/mnt`.
//!
//! Reading mount folders can block on a dead network mount: call
//! [`list`] off the UI thread.

use std::fs;
use std::path::{Path, PathBuf};

/// Current volumes, roots first in OS order.
pub fn list() -> Vec<PathBuf> {
    imp::list()
}

/// Folders directly inside `dir`, sorted by name; `skip` drops entries
/// that are the same folder as it (e.g. `/Volumes/Macintosh HD` → `/`).
/// A missing or unreadable `dir` gives none.
pub fn mounts_in(dir: &Path, skip: Option<&Path>) -> Vec<PathBuf> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let skip = skip.and_then(|s| fs::canonicalize(s).ok());
    let mut found: Vec<PathBuf> = read
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter(|p| skip.is_none() || fs::canonicalize(p).ok() != skip)
        .collect();
    found.sort();
    found
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::{Path, PathBuf};

    pub fn list() -> Vec<PathBuf> {
        let root = Path::new("/");
        let mut v = vec![root.to_path_buf()];
        v.extend(super::mounts_in(Path::new("/Volumes"), Some(root)));
        v
    }
}

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;

    pub fn list() -> Vec<PathBuf> {
        // SAFETY: no arguments; returns a bit mask (0 on failure).
        let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
        super::drives_from_mask(mask)
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    use std::path::{Path, PathBuf};

    pub fn list() -> Vec<PathBuf> {
        let root = Path::new("/");
        let mut v = vec![root.to_path_buf()];
        if let Some(user) = std::env::var_os("USER") {
            v.extend(super::mounts_in(&Path::new("/media").join(&user), None));
            v.extend(super::mounts_in(&Path::new("/run/media").join(&user), None));
        }
        v.extend(super::mounts_in(Path::new("/mnt"), None));
        v
    }
}

/// `GetLogicalDrives` bit mask (bit 0 = `A:`) → `A:\`, `C:\`, ...
#[cfg_attr(not(windows), allow(dead_code))]
fn drives_from_mask(mask: u32) -> Vec<PathBuf> {
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| PathBuf::from(format!("{}:\\", char::from(b'A' + i))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn mask_to_drive_letters() {
        assert!(drives_from_mask(0).is_empty());
        let got = drives_from_mask(0b101 | (1 << 25));
        assert_eq!(
            got,
            vec![
                PathBuf::from("A:\\"),
                PathBuf::from("C:\\"),
                PathBuf::from("Z:\\")
            ]
        );
    }

    #[test]
    fn mounts_lists_folders_sorted_without_files() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("USB 드라이브")).unwrap();
        fs::create_dir(dir.path().join("Backup")).unwrap();
        fs::write(dir.path().join("file.txt"), b"").unwrap();
        let got = mounts_in(dir.path(), None);
        assert_eq!(
            got,
            vec![dir.path().join("Backup"), dir.path().join("USB 드라이브")]
        );
    }

    #[test]
    fn mounts_of_missing_dir_is_empty() {
        let dir = TempDir::new().unwrap();
        assert!(mounts_in(&dir.path().join("gone"), None).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn mounts_skip_alias_of_root() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        fs::create_dir(&root).unwrap();
        let vols = dir.path().join("Volumes");
        fs::create_dir(&vols).unwrap();
        std::os::unix::fs::symlink(&root, vols.join("Macintosh HD")).unwrap();
        fs::create_dir(vols.join("Data")).unwrap();
        assert_eq!(mounts_in(&vols, Some(&root)), vec![vols.join("Data")]);
    }

    #[cfg(unix)]
    #[test]
    fn list_starts_with_root_on_unix() {
        assert_eq!(list().first(), Some(&PathBuf::from("/")));
    }

    #[cfg(windows)]
    #[test]
    fn list_has_system_drive_on_windows() {
        let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        assert!(list().contains(&PathBuf::from(format!("{sys}\\"))));
    }
}
