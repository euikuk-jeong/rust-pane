//! OS-specific differences (Windows/macOS): hidden attributes, permissions,
//! symlinks, trash, modifier-key conventions.
//!
//! Add code here only when a real OS difference appears. Linux is a
//! development target only and follows the macOS (Unix) rules.

pub mod file_clipboard;
pub mod fonts;
pub mod icons;
pub mod names;
pub mod shell;
pub mod shell_items;
pub mod terminal;
pub mod volumes;

use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};

/// Opens `path` with the OS default app (Windows `ShellExecuteExW`, macOS
/// `open`, Linux `xdg-open`). May block briefly (macOS waits for `open`),
/// so call it off the UI thread. The path goes to the OS unconverted.
///
/// Windows: the app starts in the file's folder, as from Explorer, so a
/// batch file's relative paths work. A `.lnk` keeps its own "Start in".
/// macOS: apps started by `open` do not take the caller's working folder.
pub fn open_with_default_app(path: &Path) -> io::Result<()> {
    imp::open_with_default_app(path)
}

/// Whether the window of `ns_view` is zoomed (Option + green button, or a
/// double-click on its title bar). `None`: the view is in no window.
///
/// egui does not ask on macOS while the app runs: winit may change the
/// window's style for the question, which hung windows without a title bar
/// (egui issue 3494). This only asks.
///
/// # Safety
/// `ns_view` must point to a live `NSView`, and this must be the main
/// thread.
#[cfg(target_os = "macos")]
pub unsafe fn is_window_zoomed(ns_view: std::ptr::NonNull<std::ffi::c_void>) -> Option<bool> {
    // SAFETY: a live `NSView` on its own thread, says the caller.
    let view = unsafe { ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
    Some(view.window()?.isZoomed())
}

/// Zooms the window of `ns_view` if it is not: its place now is the one it
/// returns to.
///
/// The current OpenGL context follows at once. eframe does that only on the
/// resize event, which comes after the first frame when the app is just
/// starting: that frame was drawn stretched (E2E PR #98).
///
/// # Safety
/// As [`is_window_zoomed`].
#[cfg(target_os = "macos")]
#[allow(deprecated)] // OpenGL on macOS: what eframe draws with.
pub unsafe fn zoom_window(ns_view: std::ptr::NonNull<std::ffi::c_void>) {
    // SAFETY: a live `NSView` on its own thread, says the caller.
    let view = unsafe { ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
    if let Some(window) = view.window().filter(|w| !w.isZoomed()) {
        window.zoom(None);
        if let (Some(gl), Some(mtm)) = (
            objc2_app_kit::NSOpenGLContext::currentContext(),
            objc2::MainThreadMarker::new(),
        ) {
            gl.update(mtm);
        }
    }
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

/// Whether `a` and `b` are on one volume, so a move there is a rename
/// (drag and drop moves by default then, as Explorer). Windows: the
/// drive letter or the UNC share. Unix: the device of the existing paths
/// (links followed); `false` when one cannot be read.
pub fn same_volume(a: &Path, b: &Path) -> bool {
    imp::same_volume(a, b)
}

/// Whether `path` is on a network drive (thumbnails stay off there by
/// default). Windows: UNC paths and mapped network drives. macOS and
/// Linux: always `false` for now. May wait on the network: call it off
/// the UI thread.
pub fn is_network_drive(path: &Path) -> bool {
    imp::is_network_drive(path)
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

/// `path` with Windows 8.3 short names (`EKJEON~1`) spelled out, as the
/// folder is really named, so it compares equal to the same folder
/// reached by its long name (sidebar highlight, history). `%TEMP%` often
/// holds short names. Unchanged when it has no `~`, when the OS cannot
/// resolve it (missing folder) and on other systems.
pub fn long_path(path: &Path) -> PathBuf {
    imp::long_path(path)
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
    use std::path::{Path, PathBuf};

    /// macOS: the volume lacks `MNT_LOCAL` (SMB, NFS, AFP, WebDAV...).
    /// Unknown (no such path) counts as local. May wait on a dead share:
    /// call off the UI thread.
    #[cfg(target_os = "macos")]
    pub fn is_network_drive(path: &Path) -> bool {
        let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: `c_path` is NUL-terminated and outlives the call;
        // `stats` is a plain C struct the call fills in.
        let mut stats: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c_path.as_ptr(), &mut stats) } != 0 {
            return false;
        }
        stats.f_flags & libc::MNT_LOCAL as u32 == 0
    }

    /// Linux (development only): not told apart.
    #[cfg(not(target_os = "macos"))]
    pub fn is_network_drive(_path: &Path) -> bool {
        false
    }

    pub fn open_with_default_app(path: &Path) -> io::Result<()> {
        open::that_detached(path)
    }

    /// No short names on Unix.
    pub fn long_path(path: &Path) -> PathBuf {
        path.to_path_buf()
    }

    pub fn symlink(_original: &Path, target: &Path, link: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    pub fn same_volume(a: &Path, b: &Path) -> bool {
        match (fs::metadata(a), fs::metadata(b)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev(),
            _ => false,
        }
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
    use std::path::{Path, PathBuf};

    // winnt.h
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    // winbase.h
    const DRIVE_FIXED: u32 = 3;

    /// `lpDirectory` is the parent folder. The `open` crate cannot pass a
    /// folder: it starts PowerShell, which hands our working folder on to
    /// the file.
    pub fn open_with_default_app(path: &Path) -> io::Result<()> {
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
        shell_execute(path.as_os_str(), None, dir)
    }

    /// `ShellExecuteExW` with the default verb.
    pub fn shell_execute(
        file: &OsStr,
        parameters: Option<&OsStr>,
        dir: Option<&Path>,
    ) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Foundation::ERROR_CANCELLED;
        use windows::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
        };
        use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::PCWSTR;

        let wide = |s: &OsStr| -> Vec<u16> { s.encode_wide().chain([0]).collect() };
        let file = wide(file);
        let parameters = parameters.map(wide);
        let dir = dir.map(|p| wide(p.as_os_str()));
        let text = |s: &Option<Vec<u16>>| s.as_ref().map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr()));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            // The caller's thread may end at once and has no message loop.
            fMask: SEE_MASK_NOASYNC,
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: text(&parameters),
            lpDirectory: text(&dir),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // Shell extensions behind a file type may need COM.
        // SAFETY: balanced by `CoUninitialize` below when it succeeds.
        let com =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        // SAFETY: `info` and the NUL-terminated strings it points to live
        // through the call.
        let result = unsafe { ShellExecuteExW(&mut info) };
        if com.is_ok() {
            // SAFETY: pairs with the successful `CoInitializeEx` above.
            unsafe { CoUninitialize() };
        }
        match result {
            // The user said no (UAC prompt): nothing to report.
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(()),
            result => result.map_err(io::Error::from),
        }
    }

    pub fn long_path(path: &Path) -> PathBuf {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        // Every 8.3 alias has a `~`; skip the call (it touches the disk)
        // for all other paths.
        if !path.as_os_str().encode_wide().any(|c| c == u16::from(b'~')) {
            return path.to_path_buf();
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut buf = vec![0u16; wide.len() + 64];
        loop {
            // SAFETY: `wide` is NUL-terminated; `buf` holds `buf.len()`
            // u16s. Returns the length written (no NUL), the size needed
            // (with NUL) when `buf` is too small, or 0 on failure.
            let n = unsafe {
                windows_sys::Win32::Storage::FileSystem::GetLongPathNameW(
                    wide.as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                )
            } as usize;
            if n == 0 {
                return path.to_path_buf();
            }
            if n < buf.len() {
                buf.truncate(n);
                return PathBuf::from(OsString::from_wide(&buf));
            }
            buf.resize(n, 0);
        }
    }

    /// A UNC path (`\\server\share`) or a mapped network drive. May wait
    /// on the network: call it off the UI thread.
    pub fn is_network_drive(path: &Path) -> bool {
        // winbase.h
        const DRIVE_REMOTE: u32 = 4;
        let s = path.as_os_str().to_string_lossy();
        let unc = s.starts_with(r"\\") && !s.starts_with(r"\\?\") && !s.starts_with(r"\\.\");
        unc || volume_root(path).is_some_and(|root| {
            // SAFETY: `root` is a NUL-terminated UTF-16 string.
            let kind =
                unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) };
            kind == DRIVE_REMOTE
        })
    }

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
    pub fn same_volume(a: &Path, b: &Path) -> bool {
        matches!((volume_key(a), volume_key(b)), (Some(x), Some(y)) if x == y)
    }

    /// `C:` or `\\server\share`, lowercased; `None` for a relative path.
    pub(super) fn volume_key(path: &Path) -> Option<String> {
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(p)) = path.components().next() else {
            return None;
        };
        let key = match p.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => format!("{}:", d as char),
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => format!(
                "\\\\{}\\{}",
                server.to_string_lossy(),
                share.to_string_lossy()
            ),
            _ => p.as_os_str().to_string_lossy().into_owned(),
        };
        Some(key.to_lowercase())
    }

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
    fn same_volume_for_paths_in_one_temp_dir() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("a")).unwrap();
        fs::write(dir.path().join("f.txt"), "").unwrap();
        assert!(same_volume(
            &dir.path().join("a"),
            &dir.path().join("f.txt")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn default_app_starts_in_the_files_folder() {
        use std::time::{Duration, Instant};
        let dir = TempDir::new().unwrap();
        let folder = dir.path().join("한글 폴더 (1) &x");
        fs::create_dir(&folder).unwrap();
        let bat = folder.join("probe.bat");
        // The marker's relative path lands in the batch file's working folder.
        fs::write(&bat, "@echo off\r\necho ok> marker.txt\r\n").unwrap();
        open_with_default_app(&bat).unwrap();
        let marker = folder.join("marker.txt");
        let start = Instant::now();
        while !marker.exists() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(marker.exists());
    }

    #[cfg(windows)]
    #[test]
    fn volume_keys_by_drive_or_share() {
        use std::path::Path;
        let k = |p: &str| imp::volume_key(Path::new(p));
        assert_eq!(k(r"C:\a\b"), Some("c:".into()));
        assert_eq!(k(r"c:\x"), k(r"C:\y"));
        assert_ne!(k(r"C:\a"), k(r"D:\a"));
        assert_eq!(k(r"\\?\C:\a"), Some("c:".into()));
        assert_eq!(k(r"\\Srv\Share\a"), Some(r"\\srv\share".into()));
        assert_ne!(k(r"\\srv\one\a"), k(r"\\srv\two\a"));
        assert_eq!(k(r"relative\path"), None);
        assert!(same_volume(Path::new(r"C:\a"), Path::new(r"c:\b\c")));
        assert!(!same_volume(Path::new(r"C:\a"), Path::new(r"D:\a")));
    }

    #[cfg(unix)]
    #[test]
    fn missing_path_is_not_same_volume() {
        let dir = TempDir::new().unwrap();
        assert!(!same_volume(dir.path(), &dir.path().join("missing")));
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

    #[test]
    fn long_path_keeps_plain_and_missing_paths() {
        let dir = TempDir::new().unwrap();
        let plain = dir.path().join("plain");
        fs::create_dir(&plain).unwrap();
        // The temp folder itself may sit under a short name (Windows CI:
        // `C:\Users\RUNNER~1`), so only the folder must stay the same.
        let resolved = long_path(&plain);
        assert!(same_entry(&resolved, &plain), "{}", resolved.display());
        #[cfg(unix)]
        assert_eq!(resolved, plain);
        assert_eq!(long_path(&resolved), resolved);
        // A `~` that names nothing on disk stays as it is.
        let missing = dir.path().join("NOSUCH~1").join("x");
        assert_eq!(long_path(&missing), missing);
    }

    /// The short alias of a real folder comes back as its long name.
    /// Skipped where the volume makes no 8.3 names.
    #[cfg(windows)]
    #[test]
    fn long_path_spells_out_short_names() {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let dir = TempDir::new().unwrap();
        let long = dir.path().join("rust-pane long folder name");
        fs::create_dir(&long).unwrap();
        let long = fs::canonicalize(&long).unwrap();
        let wide: Vec<u16> = long.as_os_str().encode_wide().chain([0]).collect();
        let mut buf = vec![0u16; wide.len() + 16];
        // SAFETY: `wide` is NUL-terminated; `buf` holds `buf.len()` u16s.
        let n = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(
                wide.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as u32,
            )
        } as usize;
        assert!(n > 0 && n < buf.len());
        buf.truncate(n);
        let short = std::path::PathBuf::from(std::ffi::OsString::from_wide(&buf));
        if !short.as_os_str().to_string_lossy().contains('~') {
            eprintln!("no 8.3 names on this volume: {}", short.display());
            return;
        }
        assert_eq!(long_path(&short), long);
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

    #[test]
    fn local_folder_is_not_network() {
        let dir = TempDir::new().unwrap();
        assert!(!is_network_drive(dir.path()));
    }

    #[cfg(windows)]
    #[test]
    fn unc_path_is_network() {
        assert!(is_network_drive(Path::new(
            r"\\rust-pane-no-such-host\share\a.jpg"
        )));
        assert!(!is_network_drive(Path::new(r"\\?\C:\Windows")));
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
