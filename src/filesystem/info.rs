//! What the properties window shows about one file or folder (read-only).
//! Blocks on the file system: the app calls it on a background thread.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::platform;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// A folder, or a link to one.
    pub is_dir: bool,
    /// Where a symbolic link points (as stored in the link).
    pub link_target: Option<PathBuf>,
    /// File size in bytes; `None` for folders (counted separately).
    pub size: Option<u64>,
    /// `None` where the OS or file system does not record it.
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
    pub readonly: bool,
}

/// Reads `path`. A link shows its target's kind, size and dates; a
/// broken link shows as a file of its own size.
pub fn info(path: &Path) -> io::Result<Info> {
    let link_meta = fs::symlink_metadata(path)?;
    let is_link = link_meta.file_type().is_symlink();
    let target_meta = if is_link {
        fs::metadata(path).ok()
    } else {
        None
    };
    let meta = target_meta.as_ref().unwrap_or(&link_meta);
    let name = path.file_name().unwrap_or(path.as_os_str());
    Ok(Info {
        is_dir: meta.is_dir(),
        link_target: if is_link {
            fs::read_link(path).ok()
        } else {
            None
        },
        size: (!meta.is_dir()).then_some(meta.len()),
        created: meta.created().ok(),
        modified: meta.modified().ok(),
        hidden: platform::is_hidden(name, Some(&link_meta)),
        readonly: meta.permissions().readonly(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn file_and_folder() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, b"hello").unwrap();
        let i = info(&file).unwrap();
        assert!(!i.is_dir);
        assert_eq!(i.size, Some(5));
        assert!(i.modified.is_some());
        assert!(!i.readonly);
        assert_eq!(i.link_target, None);

        let i = info(dir.path()).unwrap();
        assert!(i.is_dir);
        assert_eq!(i.size, None);
    }

    #[test]
    fn readonly_file() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("ro.txt");
        fs::write(&file, b"x").unwrap();
        let mut perm = fs::metadata(&file).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(&file, perm.clone()).unwrap();
        assert!(info(&file).unwrap().readonly);
        // Let the temp dir clean up on Windows.
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        fs::set_permissions(&file, perm).unwrap();
    }

    #[test]
    fn missing_path_is_an_error() {
        let dir = TempDir::new().unwrap();
        let err = info(&dir.path().join("nope")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn hidden_dotfile_and_links() {
        let dir = TempDir::new().unwrap();
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(dir.path().join(".hidden"), b"").unwrap();
        assert!(info(&dir.path().join(".hidden")).unwrap().hidden);

        let link = dir.path().join("to-sub");
        std::os::unix::fs::symlink(&sub, &link).unwrap();
        let i = info(&link).unwrap();
        assert!(i.is_dir, "a link to a folder shows as a folder");
        assert_eq!(i.link_target, Some(sub));

        let broken = dir.path().join("broken");
        std::os::unix::fs::symlink(dir.path().join("gone"), &broken).unwrap();
        let i = info(&broken).unwrap();
        assert!(!i.is_dir);
        assert_eq!(i.link_target, Some(dir.path().join("gone")));
    }
}
