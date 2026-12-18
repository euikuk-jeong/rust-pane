//! Delete: to the Recycle Bin / Trash, or for good (`F8`, `Delete`,
//! `Shift+Delete`).
//!
//! Rules:
//! - Links are removed as links; what they point to is never touched.
//! - A path without a name (a drive or file system root) is refused.
//! - Trash goes item by item, so cancel stops between items. An item the
//!   OS cannot put in the trash fails; the app then asks whether to delete
//!   those items for good (a separate job).
//! - Permanent delete goes file by file, deepest first; a cancel keeps
//!   what is not yet removed. A failed entry keeps its parent folders.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::transfer::{Failure, Observer, Progress, Report};
use super::{OpError, remove_file_or_link};
use crate::platform;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Trash,
    Permanent,
}

/// Deletes each of `sources`. Errors go to [`Report::failed`] and the job
/// goes on. [`Report::done`] lists the top-level items fully removed.
pub fn delete(mode: Mode, sources: &[PathBuf], obs: &mut impl Observer) -> Report {
    let mut run = Run {
        obs,
        progress: Progress::default(),
        report: Report::default(),
    };
    let finished = match mode {
        Mode::Trash => run.trash_all(sources),
        Mode::Permanent => run.remove_all(sources),
    };
    run.report.cancelled = finished.is_err();
    run.report
}

/// Cancel requested.
struct Stop;

struct Run<'a, O: Observer> {
    obs: &'a mut O,
    progress: Progress,
    report: Report,
}

impl<O: Observer> Run<'_, O> {
    fn trash_all(&mut self, sources: &[PathBuf]) -> Result<(), Stop> {
        self.progress.total_items = sources.len() as u64;
        for src in sources {
            self.check_cancel()?;
            self.progress.current = src.clone();
            self.obs.progress(&self.progress);
            if src.file_name().is_none() {
                self.fail(src, OpError::NoName);
            } else if let Err(e) = fs::symlink_metadata(src) {
                // The trash API reports a missing path vaguely.
                self.fail(src, e.into());
            } else {
                match platform::trash(src) {
                    Ok(()) => self.report.done.push(src.clone()),
                    Err(e) => self.fail(src, e.into()),
                }
            }
            self.progress.done_items += 1;
        }
        self.obs.progress(&self.progress);
        Ok(())
    }

    fn remove_all(&mut self, sources: &[PathBuf]) -> Result<(), Stop> {
        self.progress.scanning = true;
        // A refused root is not counted: that would read the whole disk.
        for src in sources.iter().filter(|s| s.file_name().is_some()) {
            self.scan(src)?;
        }
        self.progress.scanning = false;
        for src in sources {
            self.check_cancel()?;
            if src.file_name().is_none() {
                self.fail(src, OpError::NoName);
                continue;
            }
            let failed_before = self.report.failed.len();
            self.remove(src)?;
            if self.report.failed.len() == failed_before {
                self.report.done.push(src.clone());
            }
        }
        self.obs.progress(&self.progress);
        Ok(())
    }

    fn scan(&mut self, path: &Path) -> Result<(), Stop> {
        self.check_cancel()?;
        self.progress.total_items += 1;
        if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
            if let Ok(rd) = fs::read_dir(path) {
                for entry in rd.flatten() {
                    self.scan(&entry.path())?;
                }
            }
        }
        if self.progress.total_items % 256 == 0 {
            self.progress.current = path.to_path_buf();
            self.obs.progress(&self.progress);
        }
        Ok(())
    }

    /// Removes `path` and, for a real folder (not a link), everything in
    /// it first.
    fn remove(&mut self, path: &Path) -> Result<(), Stop> {
        self.check_cancel()?;
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e) => {
                self.fail(path, e.into());
                return Ok(());
            }
        };
        // `symlink_metadata` reports a link (or junction) as not a folder.
        if meta.is_dir() {
            let failed_before = self.report.failed.len();
            // Listed in full first: removing entries while the listing is
            // still being read can skip some (macOS HFS+, SMB shares).
            match fs::read_dir(path).and_then(|rd| rd.collect::<io::Result<Vec<_>>>()) {
                Ok(entries) => {
                    for entry in entries {
                        self.remove(&entry.path())?;
                    }
                }
                Err(e) => self.fail(path, e.into()),
            }
            // A failure inside already says why the folder stays.
            if self.report.failed.len() == failed_before {
                if let Err(e) = platform::remove_dir(path) {
                    self.fail(path, e.into());
                }
            }
        } else if let Err(e) = remove_file_or_link(path) {
            self.fail(path, e.into());
        }
        self.progress.done_items += 1;
        self.progress.current = path.to_path_buf();
        self.obs.progress(&self.progress);
        Ok(())
    }

    fn check_cancel(&self) -> Result<(), Stop> {
        if self.obs.cancelled() {
            Err(Stop)
        } else {
            Ok(())
        }
    }

    fn fail(&mut self, path: &Path, error: OpError) {
        self.report.failed.push(Failure {
            path: path.to_path_buf(),
            error,
        });
    }
}

/// Whether a failed trash item may be offered for permanent delete: not
/// when it is already gone or was refused before trying (a drive root).
pub fn may_delete_for_good(failure: &Failure) -> bool {
    !matches!(
        &failure.error,
        OpError::NoName
            | OpError::Io {
                kind: io::ErrorKind::NotFound,
                ..
            }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::ops::transfer::{Answer, Conflict};
    use tempfile::TempDir;

    #[derive(Default)]
    struct Obs {
        /// Cancel once this many progress calls happened.
        cancel_after: Option<usize>,
        calls: usize,
    }

    impl Observer for Obs {
        fn cancelled(&self) -> bool {
            self.cancel_after.is_some_and(|n| self.calls >= n)
        }
        fn progress(&mut self, _: &Progress) {
            self.calls += 1;
        }
        fn conflict(&mut self, _: &Conflict) -> Answer {
            unreachable!("delete has no conflicts")
        }
    }

    fn tree(dir: &TempDir) -> PathBuf {
        let root = dir.path().join("한글 폴더");
        fs::create_dir_all(root.join("sub/deeper")).unwrap();
        fs::write(root.join("a.txt"), "a").unwrap();
        fs::write(root.join("sub/b.txt"), "b").unwrap();
        fs::write(root.join("sub/deeper/c.txt"), "c").unwrap();
        root
    }

    #[test]
    fn permanent_removes_files_and_trees() {
        let dir = TempDir::new().unwrap();
        let root = tree(&dir);
        let file = dir.path().join("file #1.txt");
        fs::write(&file, "x").unwrap();
        let report = delete(
            Mode::Permanent,
            &[root.clone(), file.clone()],
            &mut Obs::default(),
        );
        assert_eq!(report.done, vec![root.clone(), file.clone()]);
        assert!(report.failed.is_empty() && !report.cancelled);
        assert!(!root.exists() && !file.exists());
    }

    #[test]
    fn permanent_missing_path_fails_and_goes_on() {
        let dir = TempDir::new().unwrap();
        let gone = dir.path().join("gone");
        let file = dir.path().join("f");
        fs::write(&file, "x").unwrap();
        let report = delete(
            Mode::Permanent,
            &[gone.clone(), file.clone()],
            &mut Obs::default(),
        );
        assert_eq!(report.done, vec![file]);
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].path, gone);
        assert!(!may_delete_for_good(&report.failed[0]));
    }

    #[test]
    fn root_is_refused() {
        let root = PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" });
        for mode in [Mode::Trash, Mode::Permanent] {
            let report = delete(mode, std::slice::from_ref(&root), &mut Obs::default());
            assert!(report.done.is_empty());
            assert_eq!(report.failed[0].error, OpError::NoName);
        }
        // `..` has no name either.
        let dir = TempDir::new().unwrap();
        let up = dir.path().join("x").join("..");
        let report = delete(Mode::Permanent, &[up], &mut Obs::default());
        assert_eq!(report.failed[0].error, OpError::NoName);
        assert!(dir.path().exists());
    }

    /// A link to a folder goes; the folder it points to and its files stay.
    #[cfg(unix)]
    #[test]
    fn permanent_does_not_follow_links() {
        let dir = TempDir::new().unwrap();
        let target = tree(&dir);
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let holder = dir.path().join("holder");
        fs::create_dir(&holder).unwrap();
        std::os::unix::fs::symlink(&target, holder.join("inner")).unwrap();
        let report = delete(
            Mode::Permanent,
            &[link.clone(), holder.clone()],
            &mut Obs::default(),
        );
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(fs::symlink_metadata(&link).is_err() && !holder.exists());
        assert!(target.join("sub/deeper/c.txt").exists());
    }

    /// An unreadable subfolder fails; its parents stay, the rest goes.
    #[cfg(unix)]
    #[test]
    fn permanent_keeps_parents_of_a_failure() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let root = tree(&dir);
        let locked = root.join("sub/deeper");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        // Root ignores permissions; nothing to test then.
        if fs::write(locked.join("probe"), "").is_ok() {
            return;
        }
        let other = dir.path().join("other.txt");
        fs::write(&other, "o").unwrap();
        let report = delete(
            Mode::Permanent,
            &[root.clone(), other.clone()],
            &mut Obs::default(),
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(report.done, vec![other.clone()]);
        assert_eq!(report.failed.len(), 1, "{:?}", report.failed);
        assert_eq!(report.failed[0].path, locked.join("c.txt"));
        assert!(root.join("sub/deeper").exists() && !root.join("a.txt").exists());
        assert!(!other.exists());
    }

    #[test]
    fn permanent_cancel_keeps_the_rest() {
        let dir = TempDir::new().unwrap();
        let names: Vec<PathBuf> = (0..5).map(|i| dir.path().join(format!("f{i}"))).collect();
        for n in &names {
            fs::write(n, "x").unwrap();
        }
        // The scan reports no progress for 5 items; each removal does
        // once, so this cancels after two removals.
        let mut obs = Obs {
            cancel_after: Some(2),
            ..Obs::default()
        };
        let report = delete(Mode::Permanent, &names, &mut obs);
        assert!(report.cancelled);
        assert!(!report.done.is_empty() && report.done.len() < names.len());
        let left = names.iter().filter(|n| n.exists()).count();
        assert_eq!(left, names.len() - report.done.len());
    }

    /// A read-only file is removed (Windows refuses until the attribute
    /// is cleared; Unix needs only a writable folder).
    #[test]
    fn permanent_removes_read_only_file() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("ro.txt");
        fs::write(&file, "x").unwrap();
        let mut perms = fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&file, perms).unwrap();
        let report = delete(
            Mode::Permanent,
            std::slice::from_ref(&file),
            &mut Obs::default(),
        );
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(!file.exists());
    }

    /// A folder with the Windows READONLY attribute (and a file in it) is
    /// removed. Unix only: a read-only folder there keeps its entries, so
    /// the case does not apply.
    #[cfg(windows)]
    #[test]
    fn permanent_removes_read_only_folder() {
        let dir = TempDir::new().unwrap();
        let folder = dir.path().join("ro-dir");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("in.txt"), "x").unwrap();
        let mut perms = fs::metadata(&folder).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&folder, perms).unwrap();
        let report = delete(
            Mode::Permanent,
            std::slice::from_ref(&folder),
            &mut Obs::default(),
        );
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(!folder.exists());
    }

    /// A drive without a Recycle Bin (`platform::trash` refuses it) must
    /// lead to the permanent delete question.
    #[test]
    fn trash_unsupported_drive_is_offered() {
        let failure = Failure {
            path: PathBuf::from(r"X:\net\file.txt"),
            error: io::Error::new(io::ErrorKind::Unsupported, "no recycle bin").into(),
        };
        assert!(may_delete_for_good(&failure));
    }

    #[test]
    fn trash_missing_path_fails_without_offer() {
        let dir = TempDir::new().unwrap();
        let gone = dir.path().join("gone");
        let report = delete(Mode::Trash, &[gone], &mut Obs::default());
        assert!(report.done.is_empty());
        assert!(!may_delete_for_good(&report.failed[0]));
    }

    /// Uses the real Recycle Bin / Trash: ignored locally, run by CI
    /// (`cargo test trash -- --ignored`).
    #[test]
    #[ignore]
    fn trash_moves_items_away() {
        let dir = TempDir::new().unwrap();
        let root = tree(&dir);
        let file = dir.path().join("rust-pane trash test.txt");
        fs::write(&file, "x").unwrap();
        let report = delete(
            Mode::Trash,
            &[root.clone(), file.clone()],
            &mut Obs::default(),
        );
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.done, vec![root.clone(), file.clone()]);
        assert!(!root.exists() && !file.exists());
    }

    /// Trashing a link leaves what it points to.
    #[cfg(unix)]
    #[test]
    #[ignore]
    fn trash_link_keeps_target() {
        let dir = TempDir::new().unwrap();
        let target = tree(&dir);
        let link = dir.path().join("rust-pane trash link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let report = delete(
            Mode::Trash,
            std::slice::from_ref(&link),
            &mut Obs::default(),
        );
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(fs::symlink_metadata(&link).is_err());
        assert!(target.join("a.txt").exists());
    }
}
