//! OS-specific differences (Windows/macOS): hidden attributes, permissions,
//! symlinks, trash, modifier-key conventions.
//!
//! Add code here only when a real OS difference appears. Linux is a
//! development target only and follows the macOS (Unix) rules.

pub mod fonts;
pub mod names;
pub mod volumes;

use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::io;
use std::path::Path;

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

/// Creates a symbolic link at `link` that points where the link at
/// `original` points (the link is copied, not what it points to).
///
/// Windows needs Developer Mode or admin rights to create links; without
/// them this fails with permission denied.
pub fn copy_symlink(original: &Path, link: &Path) -> io::Result<()> {
    let target = fs::read_link(original)?;
    imp::symlink(original, &target, link)
}

/// Whether two existing paths are one directory entry (links not
/// followed). True for `a.txt` and `A.txt` only where the file system
/// folds case and both name one file; false for two real files.
pub fn same_entry(a: &Path, b: &Path) -> bool {
    imp::same_entry(a, b)
}

/// Removes a file or a link. Windows refuses to delete a read-only file,
/// so the attribute is cleared and the delete retried once.
pub fn remove_file(path: &Path) -> io::Result<()> {
    imp::remove_file(path)
}

/// Removes an empty folder. Windows refuses a folder with the read-only
/// attribute (which Explorer ignores), so it is cleared and the delete
/// retried once.
pub fn remove_dir(path: &Path) -> io::Result<()> {
    imp::remove_dir(path)
}

/// Moves a file, folder or link (not what it points to) to the Recycle
/// Bin / Trash. The only caller of the `trash` crate, so it can be
/// replaced by own OS calls.
///
/// macOS: `NSFileManager`, not the crate's default (an AppleScript to
/// Finder), which asks to control Finder (refused → every trash fails),
/// is slow and plays the Finder sound. Cost: Finder's "Put Back" may be
/// missing for these items (dragging out of the Trash still works).
///
/// Windows: the crate runs without UI, so on a drive with no Recycle Bin
/// (network, removable) the shell deletes for good and reports success.
/// Such a drive is refused here first (`Unsupported`), so the app asks.
pub fn trash(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if !imp::has_recycle_bin(path) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "이 드라이브에는 휴지통이 없습니다 (네트워크·이동식 드라이브)",
        ));
    }
    #[allow(unused_mut)]
    let mut ctx = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        ctx.set_delete_method(DeleteMethod::NsFileManager);
    }
    ctx.delete(path).map_err(|e| match e {
        // freedesktop: a plain I/O error (permission, read-only disk).
        #[cfg(all(unix, not(target_os = "macos")))]
        trash::Error::FileSystem { source, .. } => source,
        // OS error codes and messages; shown as they are.
        other => io::Error::other(format!("휴지통으로 보낼 수 없습니다: {other}")),
    })
}

#[cfg(unix)]
mod imp {
    use std::ffi::OsStr;
    use std::fs::{self, Metadata};
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    pub fn symlink(_original: &Path, target: &Path, link: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    pub fn same_entry(a: &Path, b: &Path) -> bool {
        match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
            _ => false,
        }
    }

    pub fn remove_file(path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    pub fn remove_dir(path: &Path) -> io::Result<()> {
        fs::remove_dir(path)
    }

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
    use std::io;
    use std::os::windows::fs::{FileTypeExt, MetadataExt};
    use std::path::Path;

    // winnt.h
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    // winbase.h
    const DRIVE_FIXED: u32 = 3;

    /// Whether the volume of `path` has a Recycle Bin. Only fixed drives
    /// have one; network, removable, optical and RAM drives do not. When
    /// the volume cannot be found, `false`: asking is safer than a silent
    /// permanent delete.
    pub fn has_recycle_bin(path: &Path) -> bool {
        volume_root(path).is_some_and(|root| {
            // SAFETY: `root` is a NUL-terminated UTF-16 string.
            let kind =
                unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) };
            kind == DRIVE_FIXED
        })
    }

    /// The mount point of the volume holding `path` (`C:\`, `\\server\share\`,
    /// or a folder a volume is mounted on), NUL-terminated UTF-16.
    fn volume_root(path: &Path) -> Option<Vec<u16>> {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // The mount point is never longer than the path plus a `\`.
        let mut buf = vec![0u16; wide.len() + 1];
        // SAFETY: `wide` is NUL-terminated; `buf` holds `buf.len()` u16s.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW(
                wide.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as u32,
            )
        };
        (ok != 0).then_some(buf)
    }

    /// No stable file id in std on Windows; the final path from the OS
    /// carries the stored letter case, so one file gives one path.
    pub fn same_entry(a: &Path, b: &Path) -> bool {
        match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
    }

    pub fn remove_file(path: &Path) -> io::Result<()> {
        without_read_only(path, |p| std::fs::remove_file(p))
    }

    pub fn remove_dir(path: &Path) -> io::Result<()> {
        without_read_only(path, |p| std::fs::remove_dir(p))
    }

    /// Runs `remove`; refused with the READONLY attribute set, clears it
    /// and runs `remove` once more.
    fn without_read_only(path: &Path, remove: fn(&Path) -> io::Result<()>) -> io::Result<()> {
        match remove(path) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                let meta = std::fs::symlink_metadata(path)?;
                let mut perms = meta.permissions();
                if !perms.readonly() {
                    return Err(e);
                }
                // Only the Windows READONLY attribute changes here.
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                std::fs::set_permissions(path, perms)?;
                remove(path)
            }
            result => result,
        }
    }

    /// Windows links are typed: a directory link must be made as one.
    pub fn symlink(original: &Path, target: &Path, link: &Path) -> io::Result<()> {
        if std::fs::symlink_metadata(original)?
            .file_type()
            .is_symlink_dir()
        {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }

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
    fn fixed_drive_has_recycle_bin() {
        let dir = TempDir::new().unwrap();
        assert!(imp::has_recycle_bin(dir.path()));
    }

    /// A network path never counts as having a Recycle Bin: either the
    /// share answers as a remote drive, or it cannot be found (refused
    /// too).
    #[cfg(windows)]
    #[test]
    fn network_path_has_no_recycle_bin() {
        assert!(!imp::has_recycle_bin(Path::new(
            r"\\localhost\C$\Windows\win.ini"
        )));
        assert!(!imp::has_recycle_bin(Path::new(
            r"\\rust-pane-no-such-host\share\file.txt"
        )));
    }

    /// Refused before the shell runs, so a network file stays on disk.
    #[cfg(windows)]
    #[test]
    fn trash_refuses_network_path() {
        let err = trash(Path::new(r"\\rust-pane-no-such-host\share\file.txt")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
    }

    #[cfg(windows)]
    #[test]
    fn dotfile_is_visible_on_windows() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join(".env"), b"").unwrap();
        assert!(!hidden_on_disk(&dir, ".env"));
    }
}
