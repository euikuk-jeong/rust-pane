//! OS-specific differences (Windows/macOS): hidden attributes, permissions,
//! symlinks, trash, modifier-key conventions.
//!
//! Add code here only when a real OS difference appears. Linux is a
//! development target only and follows the macOS (Unix) rules.

pub mod fonts;
pub mod volumes;

use std::ffi::OsStr;
use std::fs::Metadata;

/// Opens `path` with the OS default app (Windows `ShellExecuteW`, macOS
/// `open`, Linux `xdg-open`). May block briefly (macOS waits for `open`),
/// so call it off the UI thread. The path goes to the OS unconverted.
pub fn open_with_default_app(path: &std::path::Path) -> std::io::Result<()> {
    open::that_detached(path)
}

/// Size unit base the OS file manager uses: Finder 1000, Explorer 1024.
pub const SIZE_UNIT_BASE: u64 = if cfg!(target_os = "macos") {
    1000
} else {
    1024
};

/// Whether the OS treats this entry as hidden.
///
/// - macOS: name starts with `.`, or the `UF_HIDDEN` flag (`chflags hidden`).
/// - Windows: the `HIDDEN` attribute. A leading `.` does not hide.
/// - Linux (dev only): name starts with `.`.
///
/// `meta` must not follow symbolic links (the link's own flags count).
/// Without it only the name rule applies.
pub fn is_hidden(name: &OsStr, meta: Option<&Metadata>) -> bool {
    imp::is_hidden(name, meta)
}

#[cfg(unix)]
mod imp {
    use std::ffi::OsStr;
    use std::fs::Metadata;
    use std::os::unix::ffi::OsStrExt;

    pub fn is_hidden(name: &OsStr, meta: Option<&Metadata>) -> bool {
        name.as_bytes().first() == Some(&b'.') || has_hidden_flag(meta)
    }

    #[cfg(target_os = "macos")]
    fn has_hidden_flag(meta: Option<&Metadata>) -> bool {
        use std::os::macos::fs::MetadataExt;
        // <sys/stat.h>
        const UF_HIDDEN: u32 = 0x0000_8000;
        meta.is_some_and(|m| m.st_flags() & UF_HIDDEN != 0)
    }

    #[cfg(not(target_os = "macos"))]
    fn has_hidden_flag(_meta: Option<&Metadata>) -> bool {
        false
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::OsStr;
    use std::fs::Metadata;
    use std::os::windows::fs::MetadataExt;

    // winnt.h
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

    pub fn is_hidden(_name: &OsStr, meta: Option<&Metadata>) -> bool {
        meta.is_some_and(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn hidden_on_disk(dir: &TempDir, name: &str) -> bool {
        let path = dir.path().join(name);
        let meta = fs::symlink_metadata(&path).unwrap();
        is_hidden(OsStr::new(name), Some(&meta))
    }

    #[test]
    fn plain_name_is_visible() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("visible.txt"), b"").unwrap();
        assert!(!hidden_on_disk(&dir, "visible.txt"));
        assert!(!is_hidden(OsStr::new("visible.txt"), None));
    }

    #[cfg(unix)]
    #[test]
    fn dotfile_is_hidden_on_unix() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join(".env"), b"").unwrap();
        assert!(hidden_on_disk(&dir, ".env"));
        assert!(is_hidden(OsStr::new(".env"), None));
        // A dot elsewhere does not hide.
        assert!(!is_hidden(OsStr::new("a.env"), None));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn uf_hidden_flag_hides_on_macos() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("flagged");
        fs::write(&path, b"").unwrap();
        assert!(!hidden_on_disk(&dir, "flagged"));
        let ok = std::process::Command::new("chflags")
            .arg("hidden")
            .arg(&path)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        assert!(hidden_on_disk(&dir, "flagged"));
    }

    #[cfg(windows)]
    #[test]
    fn hidden_attribute_hides_on_windows() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("flagged");
        fs::write(&path, b"").unwrap();
        assert!(!hidden_on_disk(&dir, "flagged"));
        let ok = std::process::Command::new("attrib")
            .arg("+h")
            .arg(&path)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        assert!(hidden_on_disk(&dir, "flagged"));
    }

    #[cfg(windows)]
    #[test]
    fn dotfile_is_visible_on_windows() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join(".env"), b"").unwrap();
        assert!(!hidden_on_disk(&dir, ".env"));
    }
}
