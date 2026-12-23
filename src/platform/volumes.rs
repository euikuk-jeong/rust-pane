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

/// What a volume is, for its picture in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Fixed,
    /// USB stick, card reader; on macOS any other local volume in
    /// `/Volumes`.
    Removable,
    Network,
    Optical,
}

/// Bytes of a volume. `free` is what this user may still write (quotas).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    pub free: u64,
}

impl Space {
    /// Used part, 0 to 1.
    pub fn used(self) -> f32 {
        let used = self.total.saturating_sub(self.free);
        (used as f64 / self.total.max(1) as f64) as f32
    }

    /// Less than a tenth free, as Explorer's red bar.
    pub fn low(self) -> bool {
        self.free < self.total / 10
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Info {
    pub kind: Kind,
    /// `None`: no disk in the drive, a share out of reach.
    pub space: Option<Space>,
}

/// Kind and space of the volume mounted at `root`. Waits on a dead network
/// drive (maybe a minute): off the UI thread, one thread per volume.
pub fn info(root: &Path) -> Info {
    let (kind, space) = imp::info(root);
    Info {
        kind,
        // A drive without a disk may report zero bytes.
        space: space.filter(|s| s.total > 0),
    }
}

/// Total and free bytes from `statfs`, and its answer for more.
#[cfg(unix)]
fn statfs(root: &Path) -> Option<(Space, libc::statfs)> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(root.as_os_str().as_bytes()).ok()?;
    // SAFETY: a plain C struct the call below fills in.
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is NUL-terminated and outlives the call.
    if unsafe { libc::statfs(path.as_ptr(), &mut st) } != 0 {
        return None;
    }
    // The field types differ between macOS and Linux.
    #[allow(clippy::unnecessary_cast)]
    let (block, blocks, free) = (st.f_bsize as u64, st.f_blocks as u64, st.f_bavail as u64);
    let space = Space {
        total: blocks.saturating_mul(block),
        free: free.saturating_mul(block),
    };
    Some((space, st))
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
    use super::{Kind, Space};
    use std::path::{Path, PathBuf};

    pub fn list() -> Vec<PathBuf> {
        let root = Path::new("/");
        let mut v = vec![root.to_path_buf()];
        v.extend(super::mounts_in(Path::new("/Volumes"), Some(root)));
        v
    }

    pub fn info(root: &Path) -> (Kind, Option<Space>) {
        let Some((space, st)) = super::statfs(root) else {
            return (Kind::default(), None);
        };
        let fs: Vec<u8> = st
            .f_fstypename
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| *c as u8)
            .collect();
        let kind = if st.f_flags & libc::MNT_LOCAL as u32 == 0 {
            Kind::Network
        } else if matches!(fs.as_slice(), b"cd9660" | b"udf" | b"cddafs") {
            Kind::Optical
        } else if root == Path::new("/") {
            Kind::Fixed
        } else {
            Kind::Removable
        };
        (kind, Some(space))
    }
}

#[cfg(windows)]
mod imp {
    use super::{Kind, Space};
    use std::path::{Path, PathBuf};

    pub fn list() -> Vec<PathBuf> {
        // SAFETY: no arguments; returns a bit mask (0 on failure).
        let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
        super::drives_from_mask(mask)
    }

    pub fn info(root: &Path) -> (Kind, Option<Space>) {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW};
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SetThreadErrorMode,
        };
        // winbase.h
        const DRIVE_REMOVABLE: u32 = 2;
        const DRIVE_REMOTE: u32 = 4;
        const DRIVE_CDROM: u32 = 5;

        let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `wide` is NUL-terminated.
        let kind = match unsafe { GetDriveTypeW(wide.as_ptr()) } {
            DRIVE_REMOVABLE => Kind::Removable,
            DRIVE_REMOTE => Kind::Network,
            DRIVE_CDROM => Kind::Optical,
            _ => Kind::Fixed,
        };
        let (mut free, mut total, mut old_mode) = (0u64, 0u64, 0u32);
        // SAFETY: `wide` is NUL-terminated, the out pointers are valid for
        // the calls. The error mode is this thread's own and is put back.
        let ok = unsafe {
            // No "insert a disk" box for an empty drive.
            let set = SetThreadErrorMode(SEM_FAILCRITICALERRORS, &mut old_mode);
            let ok =
                GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, std::ptr::null_mut());
            if set != 0 {
                SetThreadErrorMode(old_mode, std::ptr::null_mut());
            }
            ok
        };
        (kind, (ok != 0).then_some(Space { total, free }))
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    use super::{Kind, Space};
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

    /// Kinds are not told apart (development only).
    pub fn info(root: &Path) -> (Kind, Option<Space>) {
        (Kind::default(), super::statfs(root).map(|(space, _)| space))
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
    fn info_of_the_system_volume_and_of_none() {
        let root = list().into_iter().find(|p| info(p).space.is_some());
        let got = info(&root.expect("a readable volume"));
        let space = got.space.unwrap();
        assert!(space.total > 0 && space.free <= space.total, "{space:?}");
        let dir = TempDir::new().unwrap();
        assert_eq!(info(&dir.path().join("gone")).space, None);
    }

    #[cfg(windows)]
    #[test]
    fn system_drive_is_fixed_with_space() {
        let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let got = info(&PathBuf::from(format!("{sys}\\")));
        assert_eq!(got.kind, Kind::Fixed);
        assert!(got.space.is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn root_is_fixed_with_space() {
        let got = info(Path::new("/"));
        assert_eq!(got.kind, Kind::Fixed);
        assert!(got.space.is_some());
    }

    #[test]
    fn used_part_and_low_space() {
        let space = |total, free| Space { total, free };
        assert_eq!(space(100, 25).used(), 0.75);
        assert_eq!(space(100, 0).used(), 1.0);
        // Free above total (odd quotas) and an empty answer stay in range.
        assert_eq!(space(100, 150).used(), 0.0);
        assert_eq!(space(0, 0).used(), 0.0);
        assert!(space(100, 9).low());
        assert!(!space(100, 10).low());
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
