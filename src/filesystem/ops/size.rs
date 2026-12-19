//! Folder size (`Alt+Shift+Enter`): bytes of all files inside, links not
//! followed.

use std::fs;
use std::path::{Path, PathBuf};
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

/// Total of several entries (properties of a selection): files count as
/// themselves, folders with everything inside. A link given here is
/// followed (a link to a folder counts as that folder, as the list shows
/// it); links inside are not, so a loop cannot run forever. A broken link
/// counts as a file of its own size. `None` when `cancel` was set.
pub fn total_size(paths: &[PathBuf], cancel: &AtomicBool) -> Option<FolderSize> {
    let mut size = FolderSize::default();
    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(meta) = fs::metadata(path).or_else(|_| fs::symlink_metadata(path)) else {
            size.unreadable += 1;
            continue;
        };
        if meta.is_dir() {
            size.folders += 1;
            if !add(path, cancel, &mut size) {
                return None;
            }
        } else {
            size.files += 1;
            size.bytes += meta.len();
        }
    }
    Some(size)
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
    fn total_of_files_and_folders() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::write(dir.path().join("a/b/z"), vec![0u8; 30]).unwrap();
        fs::write(dir.path().join("x"), vec![0u8; 10]).unwrap();
        let paths = [
            dir.path().join("a"),
            dir.path().join("x"),
            dir.path().join("gone"),
        ];
        let no = AtomicBool::new(false);
        assert_eq!(
            total_size(&paths, &no),
            Some(FolderSize {
                bytes: 40,
                files: 2,
                folders: 2,
                unreadable: 1
            })
        );
        assert_eq!(total_size(&[], &no), Some(FolderSize::default()));
        assert_eq!(total_size(&paths, &AtomicBool::new(true)), None);
    }

    #[test]
    fn cancel_gives_none() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("x"), "x").unwrap();
        assert_eq!(folder_size(dir.path(), &AtomicBool::new(true)), None);
    }

    /// Review finding: a link to a folder counted as one small file. Given
    /// directly it is followed; a broken one is a file; links inside a
    /// followed folder are not followed.
    #[cfg(unix)]
    #[test]
    fn total_follows_given_links_only() {
        let dir = TempDir::new().unwrap();
        let real = dir.path().join("real");
        fs::create_dir_all(real.join("in")).unwrap();
        fs::write(real.join("in/f"), vec![0u8; 100]).unwrap();
        std::os::unix::fs::symlink(&real, real.join("loop")).unwrap();
        let link = dir.path().join("to-real");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let broken = dir.path().join("broken");
        std::os::unix::fs::symlink(dir.path().join("gone"), &broken).unwrap();
        let no = AtomicBool::new(false);

        let t = total_size(std::slice::from_ref(&link), &no).unwrap();
        // real (top) + in; files: f and the inner link `loop`.
        assert_eq!((t.folders, t.files, t.unreadable), (2, 2, 0));
        assert!(t.bytes >= 100);
        let t = total_size(&[broken], &no).unwrap();
        assert_eq!((t.folders, t.files, t.unreadable), (0, 1, 0));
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
