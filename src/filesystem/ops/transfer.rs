//! Copy and move of files and folders into a destination folder (`F6`,
//! `Shift+F6`, drag and drop, paste).
//!
//! Rules:
//! - A folder onto an existing folder merges: its entries go in one by
//!   one, each with the conflict rules.
//! - Any other name clash is a [`Conflict`], settled by the [`Policy`] or,
//!   for [`Policy::Ask`], by the [`Observer`]. Overwrite needs a file (or
//!   link) on both sides.
//! - A file is written to a temporary `.part` file next to the target and
//!   renamed into place only when complete. Cancel or an error removes the
//!   `.part` file, so an existing target is never half-replaced.
//! - Symbolic links are copied as links; what they point to is not read.
//! - Move uses a rename where it can. Across volumes it copies each file
//!   and deletes its source right after, so a cancel leaves every file in
//!   exactly one place. Folders are removed once empty.
//! - Copies keep the modified time and permissions of the file (not
//!   folder times, macOS extended attributes or ACLs).

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use super::{OpError, copy_name, remove_file_or_link, unique_name};
use crate::platform;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Copy,
    Move,
}

/// What to do when a target name is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    Ask,
    Overwrite,
    Skip,
    /// Keep both: the new one gets `name (2).ext`.
    Rename,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub source: PathBuf,
    pub target: PathBuf,
    pub source_is_dir: bool,
    pub target_is_dir: bool,
    /// Size and modified time of each side, for the user to compare.
    pub source_info: FileInfo,
    pub target_info: FileInfo,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileInfo {
    /// `None` for folders.
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

impl FileInfo {
    pub(super) fn of(meta: &Metadata) -> Self {
        Self {
            size: meta.is_file().then_some(meta.len()),
            modified: meta.modified().ok(),
        }
    }
}

impl Conflict {
    /// Overwrite is offered only for a file (or link) onto a file.
    pub fn can_overwrite(&self) -> bool {
        !self.source_is_dir && !self.target_is_dir
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Overwrite,
    Skip,
    Rename,
    /// Stops the whole job, like the cancel button.
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    pub choice: Choice,
    /// "Apply to all remaining conflicts" of this job.
    pub apply_to_rest: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    /// Counting what to do; the totals still grow.
    pub scanning: bool,
    pub done_items: u64,
    pub total_items: u64,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub current: PathBuf,
}

/// The job's link to the outside: cancel flag, progress, conflict answers.
pub trait Observer {
    fn cancelled(&self) -> bool;
    /// Called often (each item and each copied chunk); throttle if needed.
    fn progress(&mut self, progress: &Progress);
    /// Called for [`Policy::Ask`]. May block until the user answers.
    fn conflict(&mut self, conflict: &Conflict) -> Answer;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub path: PathBuf,
    pub error: OpError,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Top-level sources finished with nothing inside skipped or failed.
    /// The app clears the selection of exactly these.
    pub done: Vec<PathBuf>,
    /// Where each top-level source landed, also when only part of it did.
    pub targets: Vec<PathBuf>,
    /// Paths (any depth) left alone by a skip choice.
    pub skipped: Vec<PathBuf>,
    pub failed: Vec<Failure>,
    pub cancelled: bool,
    /// What a move took from its place, as (from, to). A folder that left
    /// as a whole is one pair; inside it only names a clash changed have
    /// their own. A search result list follows these ([`moved_to`]).
    pub moved: Vec<(PathBuf, PathBuf)>,
}

/// Where `path` is after a move: under the longest source in `moved`
/// ([`Report::moved`]) it is at or below. `None`: not moved.
pub fn moved_to(path: &Path, moved: &HashMap<&Path, &Path>) -> Option<PathBuf> {
    path.ancestors().find_map(|a| {
        let to = moved.get(a)?;
        let rest = path.strip_prefix(a).ok()?;
        // `join("")` would add a trailing separator.
        Some(if rest.as_os_str().is_empty() {
            to.to_path_buf()
        } else {
            to.join(rest)
        })
    })
}

/// Copies or moves each of `sources` into folder `dest`. Never panics on
/// file system errors: they end up in [`Report::failed`] and the job goes
/// on with the next item.
pub fn transfer(
    kind: Kind,
    sources: &[PathBuf],
    dest: &Path,
    policy: Policy,
    obs: &mut impl Observer,
) -> Report {
    Run::new(kind, policy, obs, true).execute(sources, dest)
}

/// One item `src` into folder `dest` under a new `name` (one item copied
/// or moved with its name edited in the confirm dialog, 2026-12-21 batch 2
/// item 7). A move within one folder is a rename. Clashes, the policy and
/// cancel work as in [`transfer`]. `name` must be a plain file name
/// (checked by the caller): a separator in it would go elsewhere.
pub fn transfer_as(
    kind: Kind,
    src: &Path,
    dest: &Path,
    name: &OsStr,
    policy: Policy,
    obs: &mut impl Observer,
) -> Report {
    let mut run = Run::new(kind, policy, obs, true);
    run.name = Some(name.to_os_string());
    run.execute(std::slice::from_ref(&src.to_path_buf()), dest)
}

/// Copies each of `sources`, all in folder `dir`, next to itself under a
/// [`copy_name`] (`a-복사본.txt`): a paste into the folder they came
/// from. The new name is always free, so nothing is asked.
pub fn duplicate(sources: &[PathBuf], dir: &Path, obs: &mut impl Observer) -> Report {
    let mut run = Run::new(Kind::Copy, Policy::Ask, obs, true);
    run.duplicate = true;
    run.execute(sources, dir)
}

const CHUNK: usize = 1 << 20;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Cancel requested: unwind to the top and stop.
pub(super) struct Stop;

/// One running job. [`receive`](super::receive) uses it too, for the
/// parts that do not read the source from the disk.
pub(super) struct Run<'a, O: Observer> {
    kind: Kind,
    policy: Policy,
    pub(super) obs: &'a mut O,
    /// False only in tests, to force the cross-volume path of move.
    try_rename: bool,
    pub(super) progress: Progress,
    pub(super) report: Report,
    /// The current top-level item had no skip and no failure so far.
    pub(super) clean: bool,
    buf: Vec<u8>,
    /// Each top-level item is copied into its own folder under a
    /// [`copy_name`] ([`duplicate`]).
    duplicate: bool,
    /// The top-level item's name in the target, instead of its own
    /// ([`transfer_as`], one item).
    name: Option<OsString>,
}

impl<'a, O: Observer> Run<'a, O> {
    pub(super) fn new(kind: Kind, policy: Policy, obs: &'a mut O, try_rename: bool) -> Self {
        Self {
            kind,
            policy,
            obs,
            try_rename,
            progress: Progress::default(),
            report: Report::default(),
            clean: true,
            buf: Vec::new(),
            duplicate: false,
            name: None,
        }
    }

    /// Whether `dest` is a folder; if not, that is reported.
    pub(super) fn dest_is_dir(&mut self, dest: &Path) -> bool {
        let error = match fs::metadata(dest) {
            Ok(m) if m.is_dir() => return true,
            Ok(_) => io::Error::from(io::ErrorKind::NotADirectory),
            Err(e) => e,
        };
        self.fail(dest, error.into());
        false
    }

    fn execute(mut self, sources: &[PathBuf], dest: &Path) -> Report {
        if !self.dest_is_dir(dest) {
            return self.report;
        }
        let Ok(sizes) = self.scan_all(sources) else {
            self.report.cancelled = true;
            return self.report;
        };
        let mut base = (0, 0);
        for (src, size) in sources.iter().zip(sizes) {
            self.clean = true;
            match self.top(src, dest) {
                Ok(Some(landed)) => self.report.targets.push(landed),
                Ok(None) => {}
                Err(Stop) => {
                    self.report.cancelled = true;
                    break;
                }
            }
            if self.clean {
                self.report.done.push(src.clone());
            }
            // A rename moves a whole tree at once; catch the counts up.
            base = (base.0 + size.0, base.1 + size.1);
            self.progress.done_items = self.progress.done_items.max(base.0);
            self.progress.done_bytes = self.progress.done_bytes.max(base.1);
            self.obs.progress(&self.progress);
        }
        self.report
    }

    /// Items and bytes under each source, for the progress totals.
    fn scan_all(&mut self, sources: &[PathBuf]) -> Result<Vec<(u64, u64)>, Stop> {
        self.progress.scanning = true;
        let mut sizes = Vec::with_capacity(sources.len());
        for src in sources {
            let before = (self.progress.total_items, self.progress.total_bytes);
            self.scan(src)?;
            sizes.push((
                self.progress.total_items - before.0,
                self.progress.total_bytes - before.1,
            ));
        }
        self.progress.scanning = false;
        self.obs.progress(&self.progress);
        Ok(sizes)
    }

    fn scan(&mut self, path: &Path) -> Result<(), Stop> {
        if self.obs.cancelled() {
            return Err(Stop);
        }
        // Unreadable entries count as one item and fail later with a reason.
        self.progress.total_items += 1;
        let Ok(meta) = fs::symlink_metadata(path) else {
            return Ok(());
        };
        if meta.is_file() {
            self.progress.total_bytes += meta.len();
        } else if meta.is_dir() {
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

    fn top(&mut self, src: &Path, dest: &Path) -> Result<Option<PathBuf>, Stop> {
        if self.obs.cancelled() {
            return Err(Stop);
        }
        let Some(name) = src.file_name() else {
            self.fail(src, OpError::NoName);
            return Ok(None);
        };
        if self.duplicate {
            let is_dir = fs::symlink_metadata(src).is_ok_and(|m| m.is_dir());
            return match copy_name(dest, name, is_dir) {
                Ok(free) => self.entry(src, &dest.join(free), false),
                Err(e) => {
                    self.fail(src, e.into());
                    Ok(None)
                }
            };
        }
        if into_itself(src, dest) {
            self.fail(src, OpError::IntoItself);
            return Ok(None);
        }
        let name = self.name.clone().unwrap_or_else(|| name.to_os_string());
        self.entry(src, &dest.join(name), false)
    }

    /// One source path onto one target path. `by_copy`: inside a move
    /// that already fell back to copy and delete.
    fn entry(&mut self, src: &Path, dst: &Path, by_copy: bool) -> Result<Option<PathBuf>, Stop> {
        if self.obs.cancelled() {
            return Err(Stop);
        }
        self.progress.current = src.to_path_buf();
        let meta = match fs::symlink_metadata(src) {
            Ok(m) => m,
            Err(e) => {
                self.fail(src, e.into());
                return Ok(None);
            }
        };
        let mut dst = dst.to_path_buf();
        let mut overwrite = false;
        if let Ok(dst_meta) = fs::symlink_metadata(&dst) {
            if same_file(src, &dst) {
                self.fail(src, OpError::SameFile);
                return Ok(None);
            }
            if meta.is_dir() && dst_meta.is_dir() {
                return self.merge(src, &dst, by_copy);
            }
            let conflict = Conflict {
                source: src.to_path_buf(),
                target: dst.clone(),
                source_is_dir: meta.is_dir(),
                target_is_dir: dst_meta.is_dir(),
                source_info: FileInfo::of(&meta),
                target_info: FileInfo::of(&dst_meta),
            };
            match self.clash(&conflict, &mut dst)? {
                Some(o) => overwrite = o,
                None => return Ok(None),
            }
        }
        self.place(src, &dst, &meta, overwrite, by_copy)
    }

    /// Settles `conflict`: whether to replace the target, with `dst` made
    /// a free name when both are kept. `None`: leave this item, which is
    /// reported.
    pub(super) fn clash(
        &mut self,
        conflict: &Conflict,
        dst: &mut PathBuf,
    ) -> Result<Option<bool>, Stop> {
        let src = &conflict.source;
        match self.resolve(conflict) {
            Choice::Cancel => Err(Stop),
            Choice::Skip => {
                self.skip(src);
                Ok(None)
            }
            Choice::Overwrite if !conflict.can_overwrite() => {
                self.fail(src, OpError::KindMismatch);
                Ok(None)
            }
            Choice::Overwrite => Ok(Some(true)),
            Choice::Rename => {
                let parent = dst.parent().unwrap_or(Path::new("")).to_path_buf();
                let name = dst.file_name().unwrap_or_default().to_os_string();
                match unique_name(&parent, &name, conflict.source_is_dir) {
                    Ok(free) => {
                        *dst = parent.join(free);
                        Ok(Some(false))
                    }
                    Err(e) => {
                        self.fail(src, e.into());
                        Ok(None)
                    }
                }
            }
        }
    }

    fn resolve(&mut self, conflict: &Conflict) -> Choice {
        match self.policy {
            Policy::Overwrite => Choice::Overwrite,
            Policy::Skip => Choice::Skip,
            Policy::Rename => Choice::Rename,
            Policy::Ask => {
                let answer = self.obs.conflict(conflict);
                if answer.apply_to_rest {
                    self.policy = match answer.choice {
                        Choice::Overwrite => Policy::Overwrite,
                        Choice::Skip => Policy::Skip,
                        Choice::Rename => Policy::Rename,
                        Choice::Cancel => Policy::Ask,
                    };
                }
                answer.choice
            }
        }
    }

    /// Folder onto an existing folder: its entries go in one by one.
    fn merge(&mut self, src: &Path, dst: &Path, by_copy: bool) -> Result<Option<PathBuf>, Stop> {
        self.item_done();
        let start = self.report.moved.len();
        self.children(src, dst, by_copy)?;
        if self.kind == Kind::Move {
            self.remove_empty_dir(src);
            self.folder_left(start, src, dst);
        }
        Ok(Some(dst.to_path_buf()))
    }

    /// `dst` is free, or (with `overwrite`) a file to replace.
    fn place(
        &mut self,
        src: &Path,
        dst: &Path,
        meta: &Metadata,
        overwrite: bool,
        by_copy: bool,
    ) -> Result<Option<PathBuf>, Stop> {
        if self.kind == Kind::Move && !by_copy && self.try_rename {
            match fs::rename(src, dst) {
                Ok(()) => {
                    self.report
                        .moved
                        .push((src.to_path_buf(), dst.to_path_buf()));
                    self.item_done();
                    return Ok(Some(dst.to_path_buf()));
                }
                Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {}
                Err(e) => {
                    self.fail(src, e.into());
                    return Ok(None);
                }
            }
        }
        let moving = self.kind == Kind::Move;
        if meta.is_dir() {
            if let Err(e) = fs::create_dir(dst) {
                self.fail(src, e.into());
                return Ok(None);
            }
            self.item_done();
            let start = self.report.moved.len();
            self.children(src, dst, true)?;
            if moving {
                self.remove_empty_dir(src);
                self.folder_left(start, src, dst);
            }
            return Ok(Some(dst.to_path_buf()));
        }
        let copied = if meta.is_symlink() {
            self.copy_link(src, dst)
        } else if meta.is_file() {
            self.copy_file(src, dst, meta, overwrite)?
        } else {
            // FIFO, socket, device: open() can block for ever (a pipe with
            // no writer) or read for ever (`/dev/zero`). A rename above
            // still moves one within a volume.
            self.fail(src, OpError::Unsupported);
            false
        };
        if !copied {
            return Ok(None);
        }
        if moving {
            match remove_file_or_link(src) {
                Ok(()) => self
                    .report
                    .moved
                    .push((src.to_path_buf(), dst.to_path_buf())),
                Err(e) => self.fail(src, e.into()),
            }
        }
        self.item_done();
        Ok(Some(dst.to_path_buf()))
    }

    fn children(&mut self, src: &Path, dst: &Path, by_copy: bool) -> Result<(), Stop> {
        // Read all names first: a move removes entries while we go.
        let entries: Vec<io::Result<OsString>> = match fs::read_dir(src) {
            Ok(rd) => rd.map(|e| e.map(|e| e.file_name())).collect(),
            Err(e) => {
                self.fail(src, e.into());
                return Ok(());
            }
        };
        for entry in entries {
            match entry {
                Ok(name) => {
                    self.entry(&src.join(&name), &dst.join(&name), by_copy)?;
                }
                Err(e) => self.fail(src, e.into()),
            }
        }
        Ok(())
    }

    /// After a move: the source folder goes when nothing was left behind.
    fn remove_empty_dir(&mut self, src: &Path) {
        if let Err(e) = platform::remove_dir(src) {
            // Skipped or failed entries keep it; that is already reported.
            if self.clean {
                self.fail(src, e.into());
            }
        }
    }

    /// After moving folder `src` onto `dst`: if it is gone, one pair
    /// stands for it and for all inside that kept its name. `start` is
    /// where its contents begin in [`Report::moved`].
    fn folder_left(&mut self, start: usize, src: &Path, dst: &Path) {
        let gone =
            matches!(fs::symlink_metadata(src), Err(e) if e.kind() == io::ErrorKind::NotFound);
        if !gone {
            return;
        }
        let inside = self.report.moved.split_off(start);
        self.report
            .moved
            .push((src.to_path_buf(), dst.to_path_buf()));
        self.report
            .moved
            .extend(inside.into_iter().filter(|(from, to)| {
                from.strip_prefix(src)
                    .ok()
                    .is_none_or(|rest| dst.join(rest) != *to)
            }));
    }

    fn copy_link(&mut self, src: &Path, dst: &Path) -> bool {
        let tmp = temp_path(dst);
        let result = platform::copy_symlink(src, &tmp).and_then(|()| fs::rename(&tmp, dst));
        match result {
            Ok(()) => true,
            Err(e) => {
                let _ = remove_file_or_link(&tmp);
                self.fail(src, e.into());
                false
            }
        }
    }

    /// Returns whether the file is now at `dst`.
    fn copy_file(
        &mut self,
        src: &Path,
        dst: &Path,
        meta: &Metadata,
        overwrite: bool,
    ) -> Result<bool, Stop> {
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        {
            // Born with the source's mode, so a private file is never
            // readable by others mid-copy. Our handle stays writable.
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            options.mode(meta.permissions().mode() & 0o777);
        }
        let input = File::open(src);
        let modified = meta.modified().ok();
        let copied = self.write_file(src, dst, overwrite, input, options, modified)?;
        if copied {
            // After the rename: a read-only copy could not be renamed over on Windows.
            let _ = fs::set_permissions(dst, meta.permissions());
        }
        Ok(copied)
    }

    /// Writes what `input` gives to `dst`, by way of a `.part` file made
    /// with `options`. `src` is only named in the report. Returns whether
    /// the file is now at `dst`.
    pub(super) fn write_file(
        &mut self,
        src: &Path,
        dst: &Path,
        overwrite: bool,
        input: io::Result<impl Read>,
        options: OpenOptions,
        modified: Option<SystemTime>,
    ) -> Result<bool, Stop> {
        let tmp = temp_path(dst);
        let written = self.write_copy(input, &tmp, options, modified);
        let result = match written {
            Ok(()) if !overwrite && fs::symlink_metadata(dst).is_ok() => {
                // Appeared while we copied: do not replace what we never asked about.
                Err(io::Error::from(io::ErrorKind::AlreadyExists))
            }
            Ok(()) => fs::rename(&tmp, dst),
            Err(CopyErr::Io(e)) => Err(e),
            Err(CopyErr::Cancelled) => {
                let _ = fs::remove_file(&tmp);
                return Err(Stop);
            }
        };
        if let Err(e) = result {
            let _ = fs::remove_file(&tmp);
            self.fail(src, e.into());
            return Ok(false);
        }
        Ok(true)
    }

    /// Copies the bytes of `input` into new file `tmp`.
    fn write_copy(
        &mut self,
        input: io::Result<impl Read>,
        tmp: &Path,
        mut options: OpenOptions,
        modified: Option<SystemTime>,
    ) -> Result<(), CopyErr> {
        let mut input = input?;
        let mut output = options.write(true).create_new(true).open(tmp)?;
        if self.buf.is_empty() {
            self.buf = vec![0; CHUNK];
        }
        loop {
            if self.obs.cancelled() {
                return Err(CopyErr::Cancelled);
            }
            let n = match input.read(&mut self.buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            output.write_all(&self.buf[..n])?;
            self.progress.done_bytes += n as u64;
            self.obs.progress(&self.progress);
        }
        if let Some(modified) = modified {
            // Best effort: some file systems (FAT on network shares) refuse.
            let _ = output.set_modified(modified);
        }
        Ok(())
    }

    pub(super) fn item_done(&mut self) {
        self.progress.done_items += 1;
        self.obs.progress(&self.progress);
    }

    fn skip(&mut self, path: &Path) {
        self.clean = false;
        self.report.skipped.push(path.to_path_buf());
        self.item_done();
    }

    pub(super) fn fail(&mut self, path: &Path, error: OpError) {
        self.clean = false;
        self.report.failed.push(Failure {
            path: path.to_path_buf(),
            error,
        });
    }
}

/// Why [`Run::write_copy`] stopped early.
enum CopyErr {
    Cancelled,
    Io(io::Error),
}

impl From<io::Error> for CopyErr {
    fn from(e: io::Error) -> Self {
        CopyErr::Io(e)
    }
}

/// A hidden temporary name next to `dst`, unique in this process.
fn temp_path(dst: &Path) -> PathBuf {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = format!(".rust-pane-{}-{n}.part", std::process::id());
    dst.with_file_name(name)
}

/// Whether two existing paths are the same file (also through a link or a
/// different letter case on a case-insensitive file system).
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Whether `dest` is folder `src` or inside it (links not followed for `src`).
fn into_itself(src: &Path, dest: &Path) -> bool {
    let is_real_dir = fs::symlink_metadata(src).is_ok_and(|m| m.is_dir());
    if !is_real_dir {
        return false;
    }
    match (fs::canonicalize(src), fs::canonicalize(dest)) {
        (Ok(src), Ok(dest)) => dest.starts_with(src),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};
    use tempfile::TempDir;

    /// Answers conflicts from a script, records what it saw, and cancels
    /// after `cancel_after` progress calls.
    #[derive(Default)]
    struct Script {
        answers: Vec<Answer>,
        asked: Vec<Conflict>,
        progress_calls: usize,
        cancel_after: Option<usize>,
        last: Progress,
    }

    impl Observer for Script {
        fn cancelled(&self) -> bool {
            self.cancel_after.is_some_and(|n| self.progress_calls >= n)
        }
        fn progress(&mut self, p: &Progress) {
            self.progress_calls += 1;
            self.last = p.clone();
        }
        fn conflict(&mut self, c: &Conflict) -> Answer {
            self.asked.push(c.clone());
            if self.answers.is_empty() {
                panic!("unexpected conflict {c:?}");
            }
            self.answers.remove(0)
        }
    }

    fn answer(choice: Choice, apply_to_rest: bool) -> Answer {
        Answer {
            choice,
            apply_to_rest,
        }
    }

    struct Fixture {
        _dir: TempDir,
        src: PathBuf,
        dst: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        Fixture {
            _dir: dir,
            src,
            dst,
        }
    }

    fn write(path: &Path, text: &str) {
        if let Some(p) = path.parent() {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    /// Sorted relative paths under `root`, folders with a trailing `/`.
    fn tree(root: &Path) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            for e in fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                let rel = p
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if fs::symlink_metadata(&p).unwrap().is_dir() {
                    out.push(format!("{rel}/"));
                    walk(root, &p, out);
                } else {
                    out.push(rel);
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out.sort();
        out
    }

    fn run(kind: Kind, f: &Fixture, names: &[&str], policy: Policy, obs: &mut Script) -> Report {
        let sources: Vec<PathBuf> = names.iter().map(|n| f.src.join(n)).collect();
        transfer(kind, &sources, &f.dst, policy, obs)
    }

    #[test]
    fn copies_file_and_folder_tree_with_content_and_counts() {
        let f = fixture();
        write(&f.src.join("a.txt"), "aaa");
        write(&f.src.join("docs/b.md"), "bb");
        write(&f.src.join("docs/deep/c.bin"), "c");
        fs::create_dir(f.src.join("docs/empty")).unwrap();
        let mut obs = Script::default();
        let r = run(Kind::Copy, &f, &["a.txt", "docs"], Policy::Ask, &mut obs);
        assert_eq!(r.done, [f.src.join("a.txt"), f.src.join("docs")]);
        assert_eq!(r.targets, [f.dst.join("a.txt"), f.dst.join("docs")]);
        assert!(r.failed.is_empty() && r.skipped.is_empty() && !r.cancelled);
        assert_eq!(
            tree(&f.dst),
            [
                "a.txt",
                "docs/",
                "docs/b.md",
                "docs/deep/",
                "docs/deep/c.bin",
                "docs/empty/"
            ]
        );
        assert_eq!(read(&f.dst.join("docs/deep/c.bin")), "c");
        // Sources stay.
        assert_eq!(read(&f.src.join("a.txt")), "aaa");
        assert_eq!((obs.last.done_items, obs.last.total_items), (6, 6));
        assert_eq!((obs.last.done_bytes, obs.last.total_bytes), (6, 6));
        assert!(!obs.last.scanning);
    }

    #[test]
    fn copy_keeps_modified_time_and_leaves_no_temp_files() {
        let f = fixture();
        let path = f.src.join("old.txt");
        write(&path, "x");
        let past = SystemTime::now() - Duration::from_secs(86_400 * 30);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(past)
            .unwrap();
        run(
            Kind::Copy,
            &f,
            &["old.txt"],
            Policy::Ask,
            &mut Script::default(),
        );
        let copied = fs::metadata(f.dst.join("old.txt"))
            .unwrap()
            .modified()
            .unwrap();
        let diff = copied.duration_since(past).unwrap_or_else(|e| e.duration());
        assert!(diff < Duration::from_secs(2), "{diff:?}");
        assert_eq!(tree(&f.dst), ["old.txt"]);
    }

    #[test]
    fn folder_onto_folder_merges_and_asks_per_file() {
        let f = fixture();
        write(&f.src.join("d/new.txt"), "new");
        write(&f.src.join("d/same.txt"), "from src");
        write(&f.dst.join("d/same.txt"), "old");
        write(&f.dst.join("d/keep.txt"), "keep");
        let mut obs = Script {
            answers: vec![answer(Choice::Overwrite, false)],
            ..Default::default()
        };
        let r = run(Kind::Copy, &f, &["d"], Policy::Ask, &mut obs);
        assert_eq!(obs.asked.len(), 1);
        assert_eq!(obs.asked[0].target, f.dst.join("d/same.txt"));
        assert!(obs.asked[0].can_overwrite());
        assert_eq!(r.done, [f.src.join("d")]);
        assert_eq!(
            tree(&f.dst),
            ["d/", "d/keep.txt", "d/new.txt", "d/same.txt"]
        );
        assert_eq!(read(&f.dst.join("d/same.txt")), "from src");
    }

    #[test]
    fn skip_keeps_target_and_marks_top_item_not_done() {
        let f = fixture();
        write(&f.src.join("d/x.txt"), "new");
        write(&f.src.join("d/y.txt"), "y");
        write(&f.dst.join("d/x.txt"), "old");
        write(&f.src.join("free.txt"), "free");
        let mut obs = Script::default();
        let r = run(Kind::Copy, &f, &["d", "free.txt"], Policy::Skip, &mut obs);
        assert_eq!(read(&f.dst.join("d/x.txt")), "old");
        assert_eq!(read(&f.dst.join("d/y.txt")), "y");
        assert_eq!(r.skipped, [f.src.join("d/x.txt")]);
        assert_eq!(r.done, [f.src.join("free.txt")]);
        assert_eq!(r.targets, [f.dst.join("d"), f.dst.join("free.txt")]);
    }

    #[test]
    fn rename_policy_keeps_both() {
        let f = fixture();
        write(&f.src.join("report.pdf"), "new");
        write(&f.dst.join("report.pdf"), "old");
        write(&f.dst.join("report (2).pdf"), "older");
        let r = run(
            Kind::Copy,
            &f,
            &["report.pdf"],
            Policy::Rename,
            &mut Script::default(),
        );
        assert_eq!(r.targets, [f.dst.join("report (3).pdf")]);
        assert_eq!(read(&f.dst.join("report.pdf")), "old");
        assert_eq!(read(&f.dst.join("report (3).pdf")), "new");
    }

    #[test]
    fn apply_to_rest_answers_later_conflicts() {
        let f = fixture();
        for n in ["1", "2", "3"] {
            write(&f.src.join(n), "new");
            write(&f.dst.join(n), "old");
        }
        let mut obs = Script {
            answers: vec![answer(Choice::Skip, false), answer(Choice::Overwrite, true)],
            ..Default::default()
        };
        let r = run(Kind::Copy, &f, &["1", "2", "3"], Policy::Ask, &mut obs);
        assert_eq!(obs.asked.len(), 2);
        assert_eq!(read(&f.dst.join("1")), "old");
        assert_eq!(read(&f.dst.join("2")), "new");
        assert_eq!(read(&f.dst.join("3")), "new");
        assert_eq!(r.done, [f.src.join("2"), f.src.join("3")]);
    }

    #[test]
    fn cancel_answer_stops_job() {
        let f = fixture();
        write(&f.src.join("a"), "new");
        write(&f.dst.join("a"), "old");
        write(&f.src.join("b"), "b");
        let mut obs = Script {
            answers: vec![answer(Choice::Cancel, false)],
            ..Default::default()
        };
        let r = run(Kind::Copy, &f, &["a", "b"], Policy::Ask, &mut obs);
        assert!(r.cancelled);
        assert!(r.done.is_empty());
        assert_eq!(tree(&f.dst), ["a"]);
        assert_eq!(read(&f.dst.join("a")), "old");
    }

    #[test]
    fn folder_against_file_cannot_be_overwritten() {
        let f = fixture();
        write(&f.src.join("x/inner"), "i");
        write(&f.dst.join("x"), "file");
        let mut obs = Script {
            answers: vec![answer(Choice::Overwrite, false)],
            ..Default::default()
        };
        let r = run(Kind::Copy, &f, &["x"], Policy::Ask, &mut obs);
        assert!(!obs.asked[0].can_overwrite());
        assert_eq!(r.failed[0].error, OpError::KindMismatch);
        assert_eq!(read(&f.dst.join("x")), "file");
        // Rename works for a kind clash.
        let r = run(
            Kind::Copy,
            &f,
            &["x"],
            Policy::Rename,
            &mut Script::default(),
        );
        assert_eq!(r.targets, [f.dst.join("x (2)")]);
        assert_eq!(read(&f.dst.join("x (2)/inner")), "i");
    }

    #[test]
    fn duplicate_copies_next_to_source_with_suffix() {
        let f = fixture();
        write(&f.src.join("a.txt"), "A");
        write(&f.src.join("d/inner"), "i");
        let sources = [f.src.join("a.txt"), f.src.join("d")];
        let mut obs = Script::default();
        let r = duplicate(&sources, &f.src, &mut obs);
        assert!(obs.asked.is_empty(), "nothing to ask");
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert_eq!(r.done, sources);
        assert_eq!(
            r.targets,
            [f.src.join("a-복사본.txt"), f.src.join("d-복사본")]
        );
        assert_eq!(read(&f.src.join("a-복사본.txt")), "A");
        assert_eq!(read(&f.src.join("d-복사본/inner")), "i");
        // Originals stay.
        assert_eq!(read(&f.src.join("a.txt")), "A");
        assert_eq!(read(&f.src.join("d/inner")), "i");
        // Again: numbered, the first copies untouched.
        write(&f.src.join("a-복사본.txt"), "first copy");
        let r = duplicate(&sources[..1], &f.src, &mut Script::default());
        assert_eq!(r.targets, [f.src.join("a-복사본 (2).txt")]);
        assert_eq!(read(&f.src.join("a-복사본 (2).txt")), "A");
        assert_eq!(read(&f.src.join("a-복사본.txt")), "first copy");
    }

    #[test]
    fn duplicate_missing_source_fails_others_go_on() {
        let f = fixture();
        write(&f.src.join("b.txt"), "B");
        let sources = [f.src.join("gone.txt"), f.src.join("b.txt")];
        let r = duplicate(&sources, &f.src, &mut Script::default());
        assert_eq!(r.failed.len(), 1);
        assert_eq!(r.failed[0].path, f.src.join("gone.txt"));
        assert_eq!(read(&f.src.join("b-복사본.txt")), "B");
        assert!(!f.src.join("gone-복사본.txt").exists());
    }

    #[test]
    fn folder_into_itself_or_own_subfolder_fails() {
        let f = fixture();
        write(&f.src.join("d/sub/a"), "a");
        let sources = [f.src.join("d")];
        for dest in [f.src.join("d"), f.src.join("d/sub")] {
            for kind in [Kind::Copy, Kind::Move] {
                let r = transfer(kind, &sources, &dest, Policy::Ask, &mut Script::default());
                assert_eq!(r.failed[0].error, OpError::IntoItself, "{kind:?} {dest:?}");
            }
        }
        assert_eq!(tree(&f.src), ["d/", "d/sub/", "d/sub/a"]);
    }

    #[test]
    fn same_folder_as_source_fails_as_same_file() {
        let f = fixture();
        write(&f.src.join("a.txt"), "a");
        for kind in [Kind::Copy, Kind::Move] {
            for policy in [Policy::Ask, Policy::Overwrite] {
                let sources = [f.src.join("a.txt")];
                let r = transfer(kind, &sources, &f.src, policy, &mut Script::default());
                assert_eq!(r.failed[0].error, OpError::SameFile);
            }
        }
        assert_eq!(read(&f.src.join("a.txt")), "a");
    }

    #[test]
    fn missing_source_fails_and_others_continue() {
        let f = fixture();
        write(&f.src.join("ok"), "ok");
        let r = run(
            Kind::Copy,
            &f,
            &["gone", "ok"],
            Policy::Ask,
            &mut Script::default(),
        );
        assert_eq!(r.failed.len(), 1);
        assert_eq!(r.failed[0].path, f.src.join("gone"));
        assert_eq!(r.done, [f.src.join("ok")]);
    }

    #[test]
    fn transfer_as_gives_the_new_name() {
        let f = fixture();
        write(&f.src.join("a.txt"), "a");
        write(&f.src.join("d/x"), "x");
        let mut obs = Script::default();
        let r = transfer_as(
            Kind::Copy,
            &f.src.join("a.txt"),
            &f.dst,
            OsStr::new("b.txt"),
            Policy::Ask,
            &mut obs,
        );
        assert!(r.failed.is_empty());
        assert_eq!(r.targets, [f.dst.join("b.txt")]);
        assert_eq!(read(&f.dst.join("b.txt")), "a");
        assert!(f.src.join("a.txt").exists(), "copy keeps the source");
        // A folder, moved: its content goes along under the new name.
        let r = transfer_as(
            Kind::Move,
            &f.src.join("d"),
            &f.dst,
            OsStr::new("e"),
            Policy::Ask,
            &mut obs,
        );
        assert!(r.failed.is_empty());
        assert_eq!(tree(&f.dst), ["b.txt", "e/", "e/x"]);
        assert_eq!(tree(&f.src), ["a.txt"]);
    }

    #[test]
    fn transfer_as_in_its_own_folder() {
        let f = fixture();
        write(&f.src.join("a.txt"), "a");
        // Copy next to itself under another name.
        let r = transfer_as(
            Kind::Copy,
            &f.src.join("a.txt"),
            &f.src,
            OsStr::new("a2.txt"),
            Policy::Ask,
            &mut Script::default(),
        );
        assert!(r.failed.is_empty());
        assert_eq!(tree(&f.src), ["a.txt", "a2.txt"]);
        // Move in its own folder: a rename.
        let r = transfer_as(
            Kind::Move,
            &f.src.join("a2.txt"),
            &f.src,
            OsStr::new("c.txt"),
            Policy::Ask,
            &mut Script::default(),
        );
        assert!(r.failed.is_empty());
        assert_eq!(tree(&f.src), ["a.txt", "c.txt"]);
    }

    #[test]
    fn transfer_as_onto_an_existing_name_asks() {
        let f = fixture();
        write(&f.src.join("a.txt"), "new");
        write(&f.dst.join("b.txt"), "old");
        let mut obs = Script {
            answers: vec![answer(Choice::Skip, false)],
            ..Script::default()
        };
        let r = transfer_as(
            Kind::Copy,
            &f.src.join("a.txt"),
            &f.dst,
            OsStr::new("b.txt"),
            Policy::Ask,
            &mut obs,
        );
        assert_eq!(obs.asked.len(), 1);
        assert_eq!(read(&f.dst.join("b.txt")), "old");
        assert!(r.failed.is_empty());
        // Overwrite by policy.
        let r = transfer_as(
            Kind::Copy,
            &f.src.join("a.txt"),
            &f.dst,
            OsStr::new("b.txt"),
            Policy::Overwrite,
            &mut Script::default(),
        );
        assert!(r.failed.is_empty());
        assert_eq!(read(&f.dst.join("b.txt")), "new");
        // Into itself under another name: still refused.
        write(&f.src.join("d/x"), "x");
        let r = transfer_as(
            Kind::Copy,
            &f.src.join("d"),
            &f.src.join("d"),
            OsStr::new("d2"),
            Policy::Ask,
            &mut Script::default(),
        );
        assert_eq!(r.failed.len(), 1);
        assert_eq!(tree(&f.src.join("d")), ["x"]);
        // A missing source fails with its own path.
        let r = transfer_as(
            Kind::Copy,
            &f.src.join("gone"),
            &f.dst,
            OsStr::new("g"),
            Policy::Ask,
            &mut Script::default(),
        );
        assert_eq!(r.failed[0].path, f.src.join("gone"));
    }

    #[test]
    fn destination_must_be_existing_folder() {
        let f = fixture();
        write(&f.src.join("a"), "a");
        let sources = [f.src.join("a")];
        let r = transfer(
            Kind::Copy,
            &sources,
            &f.dst.join("none"),
            Policy::Ask,
            &mut Script::default(),
        );
        assert_eq!(r.failed[0].path, f.dst.join("none"));
        assert!(r.done.is_empty());
        let r = transfer(
            Kind::Copy,
            &sources,
            &sources[0],
            Policy::Ask,
            &mut Script::default(),
        );
        assert!(r.done.is_empty() && r.failed.len() == 1);
    }

    #[test]
    fn cancel_during_copy_removes_partial_and_keeps_finished() {
        let f = fixture();
        write(&f.src.join("a_small"), "done");
        // Two chunks, so cancel lands between them.
        fs::write(f.src.join("b_big"), vec![7u8; CHUNK + 10]).unwrap();
        write(&f.dst.join("b_big"), "old target");
        // Progress calls: scan end (1); a_small chunk, item, top (2-4);
        // b_big first chunk (5). Cancel is seen before the second chunk.
        let mut obs = Script {
            cancel_after: Some(5),
            ..Default::default()
        };
        let r = run(
            Kind::Copy,
            &f,
            &["a_small", "b_big"],
            Policy::Overwrite,
            &mut obs,
        );
        assert!(r.cancelled);
        assert_eq!(r.done, [f.src.join("a_small")]);
        assert_eq!(tree(&f.dst), ["a_small", "b_big"]);
        assert_eq!(read(&f.dst.join("b_big")), "old target");
    }

    #[test]
    fn move_renames_and_merges_removing_emptied_folders() {
        let f = fixture();
        write(&f.src.join("a.txt"), "a");
        write(&f.src.join("d/x"), "x");
        write(&f.src.join("d/sub/y"), "y");
        write(&f.dst.join("d/z"), "z");
        let r = run(
            Kind::Move,
            &f,
            &["a.txt", "d"],
            Policy::Ask,
            &mut Script::default(),
        );
        assert_eq!(r.done, [f.src.join("a.txt"), f.src.join("d")]);
        assert!(tree(&f.src).is_empty());
        assert_eq!(
            tree(&f.dst),
            ["a.txt", "d/", "d/sub/", "d/sub/y", "d/x", "d/z"]
        );
    }

    #[test]
    fn move_with_skip_keeps_skipped_source_and_its_folder() {
        let f = fixture();
        write(&f.src.join("d/keep"), "new");
        write(&f.src.join("d/go"), "go");
        write(&f.dst.join("d/keep"), "old");
        let r = run(Kind::Move, &f, &["d"], Policy::Skip, &mut Script::default());
        assert!(r.done.is_empty());
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert_eq!(tree(&f.src), ["d/", "d/keep"]);
        assert_eq!(read(&f.dst.join("d/keep")), "old");
        assert_eq!(read(&f.dst.join("d/go")), "go");
    }

    #[test]
    fn move_overwrite_replaces_target_file() {
        let f = fixture();
        write(&f.src.join("a"), "new");
        write(&f.dst.join("a"), "old");
        let r = run(
            Kind::Move,
            &f,
            &["a"],
            Policy::Overwrite,
            &mut Script::default(),
        );
        assert_eq!(r.done.len(), 1);
        assert_eq!(read(&f.dst.join("a")), "new");
        assert!(tree(&f.src).is_empty());
    }

    /// The cross-volume path: copy each file, delete its source.
    fn move_by_copy(f: &Fixture, names: &[&str], policy: Policy, obs: &mut Script) -> Report {
        let sources: Vec<PathBuf> = names.iter().map(|n| f.src.join(n)).collect();
        Run::new(Kind::Move, policy, obs, false).execute(&sources, &f.dst)
    }

    #[test]
    fn move_across_volumes_copies_then_deletes() {
        let f = fixture();
        write(&f.src.join("a"), "a");
        write(&f.src.join("d/sub/b"), "b");
        write(&f.src.join("d/keep"), "new");
        write(&f.dst.join("d/keep"), "old");
        let r = move_by_copy(&f, &["a", "d"], Policy::Skip, &mut Script::default());
        assert_eq!(r.done, [f.src.join("a")]);
        assert_eq!(tree(&f.src), ["d/", "d/keep"]);
        assert_eq!(tree(&f.dst), ["a", "d/", "d/keep", "d/sub/", "d/sub/b"]);
        assert_eq!(read(&f.dst.join("d/keep")), "old");
    }

    #[test]
    fn move_across_volumes_cancel_leaves_each_file_in_one_place() {
        let f = fixture();
        for n in ["1", "2", "3"] {
            write(&f.src.join(n), n);
        }
        let mut obs = Script {
            cancel_after: Some(3),
            ..Default::default()
        };
        let r = move_by_copy(&f, &["1", "2", "3"], Policy::Ask, &mut obs);
        assert!(r.cancelled);
        let mut all = tree(&f.src);
        all.extend(tree(&f.dst));
        all.sort();
        assert_eq!(all, ["1", "2", "3"]);
    }

    /// Windows refuses to delete a read-only file; the move must still
    /// remove the source after copying it.
    #[test]
    fn move_across_volumes_removes_read_only_source() {
        let f = fixture();
        let path = f.src.join("ro.txt");
        write(&path, "ro");
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms).unwrap();
        let r = move_by_copy(&f, &["ro.txt"], Policy::Ask, &mut Script::default());
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert!(tree(&f.src).is_empty());
        assert_eq!(read(&f.dst.join("ro.txt")), "ro");
    }

    #[cfg(unix)]
    #[test]
    fn named_pipe_fails_without_blocking() {
        let f = fixture();
        let ok = std::process::Command::new("mkfifo")
            .arg(f.src.join("pipe"))
            .status()
            .unwrap()
            .success();
        assert!(ok);
        write(&f.src.join("after"), "a");
        let r = run(
            Kind::Copy,
            &f,
            &["pipe", "after"],
            Policy::Ask,
            &mut Script::default(),
        );
        assert_eq!(r.failed[0].error, OpError::Unsupported);
        assert_eq!(r.done, [f.src.join("after")]);
        assert_eq!(tree(&f.dst), ["after"]);
    }

    #[cfg(unix)]
    #[test]
    fn private_file_stays_private_in_copy() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        let path = f.src.join("key");
        write(&path, "secret");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        run(
            Kind::Copy,
            &f,
            &["key"],
            Policy::Ask,
            &mut Script::default(),
        );
        let mode = fs::metadata(f.dst.join("key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_is_copied_as_link() {
        let f = fixture();
        write(&f.src.join("real/big"), "data");
        std::os::unix::fs::symlink(f.src.join("real"), f.src.join("link")).unwrap();
        let r = run(
            Kind::Copy,
            &f,
            &["link"],
            Policy::Ask,
            &mut Script::default(),
        );
        assert_eq!(r.done.len(), 1);
        let copied = f.dst.join("link");
        assert!(fs::symlink_metadata(&copied).unwrap().is_symlink());
        assert_eq!(fs::read_link(&copied).unwrap(), f.src.join("real"));
    }

    #[cfg(unix)]
    #[test]
    fn link_to_its_own_target_is_same_file() {
        let f = fixture();
        write(&f.dst.join("t"), "keep me");
        std::os::unix::fs::symlink(f.dst.join("t"), f.src.join("t")).unwrap();
        let r = run(
            Kind::Copy,
            &f,
            &["t"],
            Policy::Overwrite,
            &mut Script::default(),
        );
        assert_eq!(r.failed[0].error, OpError::SameFile);
        assert_eq!(read(&f.dst.join("t")), "keep me");
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_file_fails_and_others_copy() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        write(&f.src.join("d/secret"), "s");
        write(&f.src.join("d/open"), "o");
        fs::set_permissions(f.src.join("d/secret"), fs::Permissions::from_mode(0o000)).unwrap();
        let r = run(Kind::Copy, &f, &["d"], Policy::Ask, &mut Script::default());
        fs::set_permissions(f.src.join("d/secret"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(r.done.is_empty());
        assert_eq!(r.failed.len(), 1);
        assert!(matches!(
            r.failed[0].error,
            OpError::Io {
                kind: io::ErrorKind::PermissionDenied,
                ..
            }
        ));
        assert_eq!(tree(&f.dst), ["d/", "d/open"]);
    }

    #[cfg(windows)]
    #[test]
    fn file_open_elsewhere_is_in_use() {
        use std::os::windows::fs::OpenOptionsExt;
        let f = fixture();
        write(&f.src.join("a"), "a");
        let mut open = fs::OpenOptions::new();
        let held = open.read(true).share_mode(0).open(f.src.join("a")).unwrap();
        let r = run(Kind::Copy, &f, &["a"], Policy::Ask, &mut Script::default());
        drop(held);
        assert!(matches!(
            r.failed[0].error,
            OpError::Io {
                kind: io::ErrorKind::ResourceBusy,
                ..
            }
        ));
        assert!(tree(&f.dst).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn read_only_destination_fails_cleanly() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        write(&f.src.join("a"), "a");
        fs::set_permissions(&f.dst, fs::Permissions::from_mode(0o555)).unwrap();
        let r = run(Kind::Copy, &f, &["a"], Policy::Ask, &mut Script::default());
        fs::set_permissions(&f.dst, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            r.failed[0].error,
            OpError::Io {
                kind: io::ErrorKind::PermissionDenied,
                ..
            }
        ));
        assert!(tree(&f.dst).is_empty());
    }

    #[test]
    fn unicode_and_special_names_copy() {
        let f = fixture();
        let names = ["한글 파일.txt", "漢字", "😀 emoji", "#%&[]' (1).txt"];
        for n in names {
            write(&f.src.join(n), n);
        }
        let r = run(Kind::Copy, &f, &names, Policy::Ask, &mut Script::default());
        assert_eq!(r.done.len(), names.len());
        for n in names {
            assert_eq!(read(&f.dst.join(n)), n);
        }
    }

    fn pairs(r: &Report) -> Vec<(PathBuf, PathBuf)> {
        let mut p = r.moved.clone();
        p.sort();
        p
    }

    /// A whole folder or file that left is one pair, by rename or by copy.
    #[test]
    fn move_records_where_things_went() {
        for try_rename in [true, false] {
            let f = fixture();
            write(&f.src.join("a.txt"), "a");
            write(&f.src.join("d/inner/b.txt"), "b");
            let mut obs = Script::default();
            let sources = [f.src.join("a.txt"), f.src.join("d")];
            let r =
                Run::new(Kind::Move, Policy::Ask, &mut obs, try_rename).execute(&sources, &f.dst);
            assert_eq!(
                pairs(&r),
                [
                    (f.src.join("a.txt"), f.dst.join("a.txt")),
                    (f.src.join("d"), f.dst.join("d")),
                ],
                "try_rename {try_rename}"
            );
        }
    }

    /// Merged folders: a name changed by a clash keeps its own pair; a
    /// folder kept by a skip is not recorded, what left it is.
    #[test]
    fn move_records_renames_and_partial_folders() {
        let f = fixture();
        write(&f.src.join("d/same.txt"), "new");
        write(&f.src.join("d/other.txt"), "o");
        write(&f.dst.join("d/same.txt"), "old");
        let mut obs = Script::default();
        let sources = [f.src.join("d")];
        let r = Run::new(Kind::Move, Policy::Rename, &mut obs, true).execute(&sources, &f.dst);
        assert_eq!(
            pairs(&r),
            [
                (f.src.join("d"), f.dst.join("d")),
                (f.src.join("d/same.txt"), f.dst.join("d/same (2).txt")),
            ]
        );
        let map: HashMap<&Path, &Path> = r
            .moved
            .iter()
            .map(|(a, b)| (a.as_path(), b.as_path()))
            .collect();
        assert_eq!(
            moved_to(&f.src.join("d/same.txt"), &map),
            Some(f.dst.join("d/same (2).txt"))
        );
        assert_eq!(
            moved_to(&f.src.join("d/other.txt"), &map),
            Some(f.dst.join("d/other.txt"))
        );
        assert_eq!(moved_to(&f.src.join("d"), &map), Some(f.dst.join("d")));
        assert_eq!(moved_to(&f.src.join("dd"), &map), None);

        let f = fixture();
        write(&f.src.join("d/same.txt"), "new");
        write(&f.src.join("d/other.txt"), "o");
        write(&f.dst.join("d/same.txt"), "old");
        let sources = [f.src.join("d")];
        let r = Run::new(Kind::Move, Policy::Skip, &mut obs, true).execute(&sources, &f.dst);
        assert_eq!(
            pairs(&r),
            [(f.src.join("d/other.txt"), f.dst.join("d/other.txt"))]
        );
    }

    #[test]
    fn copy_records_no_moves() {
        let f = fixture();
        write(&f.src.join("a.txt"), "a");
        let mut obs = Script::default();
        let r = Run::new(Kind::Copy, Policy::Ask, &mut obs, true)
            .execute(&[f.src.join("a.txt")], &f.dst);
        assert!(r.moved.is_empty());
    }
}
