//! File operations that change the disk: copy, move, delete, new folder,
//! rename; and the folder size count.
//!
//! Everything here blocks. Copy, move and delete run on the job queue
//! ([`queue`]); new folder, rename and folder size are single calls the
//! app runs on a short background thread. Nothing here deletes a file the
//! user did not ask to delete or replace: an overwrite writes a temporary
//! file first and only swaps it in when complete (see [`transfer`]).

pub mod delete;
pub mod dest;
pub mod queue;
pub mod receive;
pub mod size;
pub mod transfer;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::platform;
use crate::platform::names::{NameProblem, check_name};

/// Why an operation on one path failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpError {
    Io {
        kind: io::ErrorKind,
        message: String,
    },
    InvalidName(NameProblem),
    /// The target name is taken (rename and new folder never overwrite).
    AlreadyExists,
    /// Source and target are the same file.
    SameFile,
    /// A folder cannot go into itself or its own subfolder.
    IntoItself,
    /// Overwrite needs a file on both sides; a folder and a file (or the
    /// reverse) can only be skipped or renamed.
    KindMismatch,
    /// The path has no name to copy (a drive or file system root).
    NoName,
    /// A named pipe, socket or device: opening it can block or never end.
    Unsupported,
    /// The job thread crashed; the job stopped.
    Internal,
}

impl From<io::Error> for OpError {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::AlreadyExists {
            return OpError::AlreadyExists;
        }
        OpError::Io {
            kind: if in_use(&e) {
                io::ErrorKind::ResourceBusy
            } else {
                e.kind()
            },
            message: e.to_string(),
        }
    }
}

/// Another program has the file open or locked: `ERROR_SHARING_VIOLATION`,
/// `ERROR_LOCK_VIOLATION`. std has no kind for these two.
fn in_use(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))
}

/// A free name in `dir` for `name`: `report (2).pdf`, `report (3).pdf`,
/// ... (Windows Explorer style). The number goes before the extension of
/// a file; a folder or a dotfile such as `.bashrc` gets it at the end.
pub fn unique_name(dir: &Path, name: &OsStr, is_dir: bool) -> io::Result<OsString> {
    free_name(dir, name, is_dir, "", false)
}

/// What a copy pasted into its own folder is named: `report-복사본.pdf`,
/// then `report-복사본 (2).pdf`, `report-복사본 (3).pdf`, ... The suffix
/// goes where [`unique_name`] puts the number.
pub const COPY_SUFFIX: &str = "-복사본";

/// A free name in `dir` for a copy of `name` next to it.
pub fn copy_name(dir: &Path, name: &OsStr, is_dir: bool) -> io::Result<OsString> {
    free_name(dir, name, is_dir, COPY_SUFFIX, true)
}

/// `stem` + `suffix` [+ ` (n)`] + `.ext`: the first free one, trying the
/// bare suffix first when `bare_first`.
fn free_name(
    dir: &Path,
    name: &OsStr,
    is_dir: bool,
    suffix: &str,
    bare_first: bool,
) -> io::Result<OsString> {
    let path = Path::new(name);
    let (stem, ext) = match (is_dir, path.file_stem(), path.extension()) {
        (false, Some(stem), Some(ext)) => (stem, Some(ext)),
        _ => (name, None),
    };
    let first = if bare_first { 1 } else { 2 };
    for n in first..10_000u32 {
        let mut candidate = stem.to_os_string();
        candidate.push(suffix);
        if n > 1 {
            candidate.push(format!(" ({n})"));
        }
        if let Some(ext) = ext {
            candidate.push(".");
            candidate.push(ext);
        }
        if fs::symlink_metadata(dir.join(&candidate)).is_err() {
            return Ok(candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free numbered name",
    ))
}

/// Creates folder `name` in `parent` (`F7`). Fails if the name is taken.
pub fn create_dir(parent: &Path, name: &OsStr) -> Result<PathBuf, OpError> {
    check_name(name).map_err(OpError::InvalidName)?;
    let path = parent.join(name);
    fs::create_dir(&path)?;
    Ok(path)
}

/// Renames `path` to `new_name` in the same folder (`F2`). Never
/// overwrites. A change of letter case only (`a.txt` to `A.txt`) is
/// allowed, also on case-insensitive file systems where the new name
/// already "exists" as the file itself.
pub fn rename(path: &Path, new_name: &OsStr) -> Result<PathBuf, OpError> {
    let old_name = path.file_name().ok_or(OpError::NoName)?;
    if old_name == new_name {
        return Ok(path.to_path_buf());
    }
    check_name(new_name).map_err(OpError::InvalidName)?;
    let target = path.with_file_name(new_name);
    // A case-only change "exists" on a case-insensitive file system as the
    // file itself. On a case-sensitive one it can be a second real file.
    if fs::symlink_metadata(&target).is_ok() && !platform::same_entry(path, &target) {
        return Err(OpError::AlreadyExists);
    }
    fs::rename(path, &target)?;
    Ok(target)
}

/// Removes a file or a link (never what it points to). A Windows link to
/// a folder (or junction) is removed like a folder.
pub(crate) fn remove_file_or_link(path: &Path) -> io::Result<()> {
    platform::remove_file(path).or_else(|e| fs::remove_dir(path).map_err(|_| e))
}

/// Every one of `paths` is gone (not found). Any other answer (no
/// permission, a drive not ready) counts as still there; no paths, not
/// gone. Cut files moved by another program (Explorer's paste) are told
/// by this.
pub fn all_gone(paths: &[PathBuf]) -> bool {
    !paths.is_empty()
        && paths
            .iter()
            .all(|p| fs::symlink_metadata(p).is_err_and(|e| e.kind() == io::ErrorKind::NotFound))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn all_gone_only_when_none_is_found() {
        let dir = TempDir::new().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::write(&a, b"").unwrap();
        assert!(!all_gone(&[a.clone(), b.clone()]), "one still there");
        assert!(all_gone(std::slice::from_ref(&b)));
        fs::remove_file(&a).unwrap();
        assert!(all_gone(&[a, b]));
        assert!(!all_gone(&[]), "nothing is not gone");
        // A folder counts like a file.
        assert!(!all_gone(&[dir.path().to_path_buf()]));
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn unique_name_numbers_before_extension() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        fs::write(d.join("report.pdf"), b"").unwrap();
        let n = unique_name(d, OsStr::new("report.pdf"), false).unwrap();
        assert_eq!(n, "report (2).pdf");
        fs::write(d.join(&n), b"").unwrap();
        let n = unique_name(d, OsStr::new("report.pdf"), false).unwrap();
        assert_eq!(n, "report (3).pdf");
    }

    #[test]
    fn copy_name_suffix_then_numbers() {
        let dir = TempDir::new().unwrap();
        let c = |n: &str, is_dir| copy_name(dir.path(), OsStr::new(n), is_dir).unwrap();
        assert_eq!(c("report.pdf", false), "report-복사본.pdf");
        fs::write(dir.path().join("report-복사본.pdf"), "").unwrap();
        assert_eq!(c("report.pdf", false), "report-복사본 (2).pdf");
        fs::write(dir.path().join("report-복사본 (2).pdf"), "").unwrap();
        assert_eq!(c("report.pdf", false), "report-복사본 (3).pdf");
        // A copy of a copy gets its own suffix.
        assert_eq!(c("report-복사본.pdf", false), "report-복사본-복사본.pdf");
        assert_eq!(c("photos.2024", true), "photos.2024-복사본");
        assert_eq!(c(".bashrc", false), ".bashrc-복사본");
        assert_eq!(c("archive.tar.gz", false), "archive.tar-복사본.gz");
        assert_eq!(c("README", false), "README-복사본");
        // A folder taking the name counts too.
        fs::create_dir(dir.path().join("notes-복사본.txt")).unwrap();
        assert_eq!(c("notes.txt", false), "notes-복사본 (2).txt");
    }

    #[test]
    fn copy_name_in_missing_folder() {
        // A missing folder: every name is free, the first one wins.
        let n = copy_name(Path::new("/no/such/dir"), OsStr::new("a.txt"), false).unwrap();
        assert_eq!(n, "a-복사본.txt");
    }

    #[test]
    fn unique_name_for_folder_dotfile_and_double_extension() {
        let d = TempDir::new().unwrap();
        let d = d.path();
        let u = |n: &str, dir| unique_name(d, OsStr::new(n), dir).unwrap();
        assert_eq!(u("photos.2024", true), "photos.2024 (2)");
        assert_eq!(u(".bashrc", false), ".bashrc (2)");
        assert_eq!(u("archive.tar.gz", false), "archive.tar (2).gz");
        assert_eq!(u("바나나.txt", false), "바나나 (2).txt");
    }

    #[test]
    fn create_dir_makes_folder_and_refuses_taken_or_bad_name() {
        let dir = TempDir::new().unwrap();
        let p = create_dir(dir.path(), OsStr::new("새 폴더")).unwrap();
        assert!(p.is_dir());
        assert_eq!(
            create_dir(dir.path(), OsStr::new("새 폴더")),
            Err(OpError::AlreadyExists)
        );
        assert_eq!(
            create_dir(dir.path(), OsStr::new("a/b")),
            Err(OpError::InvalidName(NameProblem::ForbiddenChar('/')))
        );
        assert!(matches!(
            create_dir(&dir.path().join("missing"), OsStr::new("x")),
            Err(OpError::Io {
                kind: io::ErrorKind::NotFound,
                ..
            })
        ));
    }

    #[test]
    fn rename_changes_name_and_never_overwrites() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        fs::write(d.join("a.txt"), b"a").unwrap();
        fs::write(d.join("b.txt"), b"b").unwrap();
        assert_eq!(
            rename(&d.join("a.txt"), OsStr::new("b.txt")),
            Err(OpError::AlreadyExists)
        );
        assert_eq!(fs::read(d.join("b.txt")).unwrap(), b"b");
        let p = rename(&d.join("a.txt"), OsStr::new("c.txt")).unwrap();
        assert_eq!(p, d.join("c.txt"));
        assert_eq!(names_in(d), ["b.txt", "c.txt"]);
    }

    #[test]
    fn rename_same_name_is_noop_and_case_only_works() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        fs::write(d.join("note.txt"), b"x").unwrap();
        assert_eq!(
            rename(&d.join("note.txt"), OsStr::new("note.txt")).unwrap(),
            d.join("note.txt")
        );
        rename(&d.join("note.txt"), OsStr::new("Note.txt")).unwrap();
        assert_eq!(names_in(d), ["Note.txt"]);
    }

    /// Linux file systems are case-sensitive: `a.txt` and `A.txt` are two
    /// files, and a case-only rename must not replace the other one. Same
    /// for NFC and NFD spellings of one Hangul name.
    #[cfg(target_os = "linux")]
    #[test]
    fn case_or_normalization_twin_is_not_overwritten() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        fs::write(d.join("a.txt"), b"lower").unwrap();
        fs::write(d.join("A.txt"), b"upper").unwrap();
        assert_eq!(
            rename(&d.join("a.txt"), OsStr::new("A.txt")),
            Err(OpError::AlreadyExists)
        );
        assert_eq!(fs::read(d.join("A.txt")).unwrap(), b"upper");
        let nfc = "가.txt";
        let nfd = "\u{1100}\u{1161}.txt";
        fs::write(d.join(nfc), b"nfc").unwrap();
        fs::write(d.join(nfd), b"nfd").unwrap();
        assert_eq!(
            rename(&d.join(nfc), OsStr::new(nfd)),
            Err(OpError::AlreadyExists)
        );
        assert_eq!(fs::read(d.join(nfd)).unwrap(), b"nfd");
    }

    #[test]
    fn rename_rejects_bad_name_and_missing_source() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        fs::write(d.join("a"), b"").unwrap();
        assert_eq!(
            rename(&d.join("a"), OsStr::new("")),
            Err(OpError::InvalidName(NameProblem::Empty))
        );
        assert!(matches!(
            rename(&d.join("missing"), OsStr::new("b")),
            Err(OpError::Io {
                kind: io::ErrorKind::NotFound,
                ..
            })
        ));
    }
}
