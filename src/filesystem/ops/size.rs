//! Folder size (`Alt+Shift+Enter`): bytes of all files inside, links not
//! followed.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FolderSize {
    pub bytes: u64,
    pub files: u64,
    pub folders: u64,
    /// Entries that could not be read (no permission, vanished): the
    /// total is then a lower bound.
    pub unreadable: u64,
}

/// Adds up the files under `path`. Links count as their own (small) size
/// and are not followed, so a link loop cannot run forever. `None` when
/// `cancel` was set.
pub fn folder_size(path: &Path, cancel: &AtomicBool) -> Option<FolderSize> {
    let mut size = FolderSize::default();
    add(path, cancel, &mut size).then_some(size)
}

/// False when cancelled.
fn add(dir: &Path, cancel: &AtomicBool, size: &mut FolderSize) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        size.unreadable += 1;
        return true;
    };
    for entry in rd {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let Ok(entry) = entry else {
            size.unreadable += 1;
            continue;
        };
        // `DirEntry::metadata` does not follow links.
        let Ok(meta) = entry.metadata() else {
            size.unreadable += 1;
            continue;
        };
        if meta.is_dir() {
            size.folders += 1;
            if !add(&entry.path(), cancel, size) {
                return false;
            }
        } else {
            size.files += 1;
            size.bytes += meta.len();
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn counts_nested_files() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::write(dir.path().join("x"), vec![0u8; 10]).unwrap();
        fs::write(dir.path().join("a/y"), vec![0u8; 20]).unwrap();
        fs::write(dir.path().join("a/b/z"), vec![0u8; 30]).unwrap();
        let size = folder_size(dir.path(), &AtomicBool::new(false)).unwrap();
        assert_eq!(
            size,
            FolderSize {
                bytes: 60,
                files: 3,
                folders: 2,
                unreadable: 0
            }
        );
    }

    #[test]
    fn empty_and_missing() {
        let dir = TempDir::new().unwrap();
        let no = AtomicBool::new(false);
        assert_eq!(folder_size(dir.path(), &no), Some(FolderSize::default()));
        let missing = folder_size(&dir.path().join("gone"), &no).unwrap();
        assert_eq!(missing.unreadable, 1);
    }

    #[test]
    fn cancel_gives_none() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("x"), "x").unwrap();
        assert_eq!(folder_size(dir.path(), &AtomicBool::new(true)), None);
    }

    /// A link loop (folder link to its parent) is counted once, not followed.
    #[cfg(unix)]
    #[test]
    fn links_not_followed() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("a")).unwrap();
        fs::write(dir.path().join("a/f"), vec![0u8; 5]).unwrap();
        std::os::unix::fs::symlink(dir.path(), dir.path().join("a/loop")).unwrap();
        let size = folder_size(dir.path(), &AtomicBool::new(false)).unwrap();
        assert_eq!((size.files, size.folders), (2, 1));
        assert!(size.bytes >= 5);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subfolder_counted() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("f"), "x").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let readable = fs::read_dir(&locked).is_ok(); // running as root
        let size = folder_size(dir.path(), &AtomicBool::new(false)).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        if !readable {
            assert_eq!((size.folders, size.unreadable), (1, 1));
        }
    }
}
