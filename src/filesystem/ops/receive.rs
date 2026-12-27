//! Paste of files that have no path: a camera or phone on USB, the inside
//! of a zip ([`crate::platform::shell_items`]). The rules are those of a
//! copy ([`super::transfer`]): folders merge, clashes follow the policy, a
//! `.part` file until complete. The source is only read, never changed.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::OpError;
use super::transfer::{Conflict, FileInfo, Kind, Observer, Policy, Report, Run, Stop};
use crate::platform::names::check_name;
use crate::platform::shell_items::{Item, ItemInfo};

/// An item and all below it, listed once: asking a device is slow.
struct Found {
    item: Box<dyn Item>,
    /// Where it is, for people.
    shown: PathBuf,
    name: OsString,
    info: ItemInfo,
    inside: Vec<Found>,
    /// Why the folder's contents could not be listed.
    unlisted: Option<OpError>,
}

/// Copies `items` into folder `dest`. An item that could not be opened is
/// an error in the list. The paths in the report tell people where a file
/// was; they do not open.
pub fn receive(
    items: Vec<io::Result<Box<dyn Item>>>,
    dest: &Path,
    policy: Policy,
    obs: &mut impl Observer,
) -> Report {
    let mut run = Run::new(Kind::Copy, policy, obs, false);
    if run.dest_is_dir(dest) && all(&mut run, items, dest).is_err() {
        run.report.cancelled = true;
    }
    run.report
}

fn all<O: Observer>(
    run: &mut Run<O>,
    items: Vec<io::Result<Box<dyn Item>>>,
    dest: &Path,
) -> Result<(), Stop> {
    run.progress.scanning = true;
    let mut found = Vec::with_capacity(items.len());
    for (i, item) in items.into_iter().enumerate() {
        match item {
            Ok(item) => found.extend(list(run, item, None)?),
            Err(e) => run.fail(Path::new(&format!("항목 {}", i + 1)), e.into()),
        }
    }
    run.progress.scanning = false;
    run.obs.progress(&run.progress);
    for f in &found {
        run.clean = true;
        if let Some(landed) = one(run, f, dest)? {
            run.report.targets.push(landed);
        }
        if run.clean {
            run.report.done.push(f.shown.clone());
        }
    }
    Ok(())
}

/// Lists `item` and all below it, and counts them. `None`: it has no name
/// that can be used here, which is reported.
fn list<O: Observer>(
    run: &mut Run<O>,
    item: Box<dyn Item>,
    parent: Option<&Path>,
) -> Result<Option<Found>, Stop> {
    if run.obs.cancelled() {
        return Err(Stop);
    }
    run.progress.total_items += 1;
    let place = |name: &str| match parent {
        Some(p) => p.join(name),
        None => item.shown_path(),
    };
    let name = match item.name() {
        Ok(name) => name,
        Err(e) => {
            run.fail(&place("?"), e.into());
            return Ok(None);
        }
    };
    // The device chose it: `..` or a separator would leave `dest`.
    if let Err(problem) = check_name(&name) {
        run.fail(
            &place(&name.to_string_lossy()),
            OpError::InvalidName(problem),
        );
        return Ok(None);
    }
    let shown = match parent {
        Some(p) => p.join(&name),
        // The shell's own text may lack the extension.
        None => item.shown_path().with_file_name(&name),
    };
    let info = item.info();
    run.progress.total_bytes += info.size.unwrap_or(0);
    run.progress.current = shown.clone();
    run.obs.progress(&run.progress);
    let mut inside = Vec::new();
    let mut unlisted = None;
    if info.is_dir {
        match item.children() {
            Ok(children) => {
                for child in children {
                    inside.extend(list(run, child, Some(&shown))?);
                }
            }
            Err(e) => unlisted = Some(e.into()),
        }
    }
    Ok(Some(Found {
        item,
        shown,
        name,
        info,
        inside,
        unlisted,
    }))
}

/// Puts `f` into folder `dir`. Returns where it landed.
fn one<O: Observer>(run: &mut Run<O>, f: &Found, dir: &Path) -> Result<Option<PathBuf>, Stop> {
    if run.obs.cancelled() {
        return Err(Stop);
    }
    run.progress.current = f.shown.clone();
    let mut dst = dir.join(&f.name);
    let mut overwrite = false;
    let mut merge = false;
    if let Ok(there) = fs::symlink_metadata(&dst) {
        if f.info.is_dir && there.is_dir() {
            merge = true;
        } else {
            let conflict = Conflict {
                source: f.shown.clone(),
                target: dst.clone(),
                source_is_dir: f.info.is_dir,
                target_is_dir: there.is_dir(),
                source_info: FileInfo {
                    size: f.info.size,
                    modified: f.info.modified,
                },
                target_info: FileInfo::of(&there),
            };
            match run.clash(&conflict, &mut dst)? {
                Some(o) => overwrite = o,
                None => return Ok(None),
            }
        }
    }
    if !f.info.is_dir {
        let input = f.item.open().map(|read| Whole {
            read,
            left: f.info.size.unwrap_or(0),
        });
        let options = OpenOptions::new();
        if !run.write_file(&f.shown, &dst, overwrite, input, options, f.info.modified)? {
            return Ok(None);
        }
        run.item_done();
        return Ok(Some(dst));
    }
    if !merge {
        if let Err(e) = fs::create_dir(&dst) {
            run.fail(&f.shown, e.into());
            return Ok(None);
        }
    }
    run.item_done();
    if let Some(e) = &f.unlisted {
        run.fail(&f.shown, e.clone());
    }
    for child in &f.inside {
        one(run, child, &dst)?;
    }
    Ok(Some(dst))
}

/// Ends with an error when fewer bytes came than the device announced: a
/// photo cut short must not look copied, the card may be wiped next. More
/// is fine (PTP cannot tell sizes from 4 GB).
struct Whole<R> {
    read: R,
    left: u64,
}

impl<R: Read> Read for Whole<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.read.read(buf)?;
        if n == 0 && self.left > 0 && !buf.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left = self.left.saturating_sub(n as u64);
        Ok(n)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::filesystem::ops::transfer::{Answer, Choice, Progress};
    use crate::platform::names::NameProblem;
    use std::time::{Duration, SystemTime};
    use tempfile::TempDir;

    /// A device's file or folder. The target side is always a real folder.
    #[derive(Clone, Default)]
    struct Fake {
        name: &'static str,
        data: &'static [u8],
        /// Announced size when not the real one.
        says: Option<u64>,
        inside: Option<Vec<Fake>>,
        modified: Option<SystemTime>,
        unplugged: bool,
    }

    fn file(name: &'static str, data: &'static str) -> Fake {
        Fake {
            name,
            data: data.as_bytes(),
            ..Fake::default()
        }
    }

    fn folder(name: &'static str, inside: Vec<Fake>) -> Fake {
        Fake {
            name,
            inside: Some(inside),
            ..Fake::default()
        }
    }

    impl Item for Fake {
        fn name(&self) -> io::Result<OsString> {
            Ok(self.name.into())
        }
        fn shown_path(&self) -> PathBuf {
            Path::new("X-T5").join("no extension")
        }
        fn info(&self) -> ItemInfo {
            ItemInfo {
                is_dir: self.inside.is_some(),
                size: self
                    .inside
                    .is_none()
                    .then_some(self.says.unwrap_or(self.data.len() as u64)),
                modified: self.modified,
            }
        }
        fn children(&self) -> io::Result<Vec<Box<dyn Item>>> {
            if self.unplugged {
                return Err(io::Error::other("unplugged"));
            }
            let inside = self.inside.clone().unwrap();
            Ok(inside.into_iter().map(|f| Box::new(f) as _).collect())
        }
        fn open(&self) -> io::Result<Box<dyn Read>> {
            if self.unplugged {
                return Err(io::Error::other("unplugged"));
            }
            Ok(Box::new(self.data))
        }
    }

    #[derive(Default)]
    struct Script {
        answers: Vec<Choice>,
        asked: Vec<Conflict>,
        /// Cancel once a file's bytes are being written.
        cancel_in_file: bool,
        last: Progress,
    }

    impl Observer for Script {
        fn cancelled(&self) -> bool {
            self.cancel_in_file && self.last.done_bytes > 0
        }
        fn progress(&mut self, p: &Progress) {
            self.last = p.clone();
        }
        fn conflict(&mut self, c: &Conflict) -> Answer {
            self.asked.push(c.clone());
            Answer {
                choice: self.answers.remove(0),
                apply_to_rest: false,
            }
        }
    }

    pub(crate) fn receive_quietly(items: Vec<io::Result<Box<dyn Item>>>, dest: &Path) -> Report {
        receive(items, dest, Policy::Ask, &mut Script::default())
    }

    fn run(items: Vec<Fake>, dest: &Path, obs: &mut Script) -> Report {
        let items = items.into_iter().map(|f| Ok(Box::new(f) as _)).collect();
        receive(items, dest, Policy::Ask, obs)
    }

    /// Names in `dir`, sorted: also shows a `.part` file left behind.
    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn copies_files_and_folders() {
        let dir = TempDir::new().unwrap();
        let taken = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let photo = Fake {
            modified: Some(taken),
            ..file("DSCF0001.JPG", "photo")
        };
        let mut obs = Script::default();
        let r = run(
            vec![
                photo,
                folder(
                    "105_FUJI",
                    vec![file("사진.RAF", "raw"), folder("empty", vec![])],
                ),
            ],
            dir.path(),
            &mut obs,
        );
        assert!(r.failed.is_empty() && !r.cancelled);
        assert_eq!(names(dir.path()), ["105_FUJI", "DSCF0001.JPG"]);
        let photo = dir.path().join("DSCF0001.JPG");
        assert_eq!(fs::read(&photo).unwrap(), b"photo");
        assert_eq!(fs::metadata(&photo).unwrap().modified().unwrap(), taken);
        let sub = dir.path().join("105_FUJI");
        assert_eq!(names(&sub), ["empty", "사진.RAF"]);
        assert_eq!(fs::read(sub.join("사진.RAF")).unwrap(), b"raw");
        // Shown with the real name, extension included.
        assert_eq!(r.done[0], Path::new("X-T5").join("DSCF0001.JPG"));
        assert_eq!(r.targets, [photo, sub]);
        assert_eq!((obs.last.done_items, obs.last.total_items), (4, 4));
        assert_eq!((obs.last.done_bytes, obs.last.total_bytes), (8, 8));
    }

    #[test]
    fn clashes_ask_and_folders_merge() {
        let dir = TempDir::new().unwrap();
        for name in ["a", "b", "c"] {
            fs::write(dir.path().join(name), "old").unwrap();
        }
        fs::create_dir(dir.path().join("d")).unwrap();
        fs::write(dir.path().join("d").join("kept"), "old").unwrap();
        let mut obs = Script {
            answers: vec![Choice::Overwrite, Choice::Skip, Choice::Rename],
            ..Script::default()
        };
        let r = run(
            vec![
                file("a", "new"),
                file("b", "new"),
                file("c", "new"),
                folder("d", vec![file("e", "new")]),
            ],
            dir.path(),
            &mut obs,
        );
        let read = |name: &str| fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!((read("a"), read("b")), ("new".into(), "old".into()));
        assert_eq!((read("c"), read("c (2)")), ("old".into(), "new".into()));
        assert_eq!(names(&dir.path().join("d")), ["e", "kept"]);
        assert_eq!(obs.asked.len(), 3);
        assert_eq!(obs.asked[0].source, Path::new("X-T5").join("a"));
        assert_eq!(obs.asked[0].source_info.size, Some(3));
        assert_eq!(r.skipped, [Path::new("X-T5").join("b")]);
        assert_eq!(r.done.len(), 3);
        // A folder onto a file cannot replace it.
        obs.answers = vec![Choice::Overwrite];
        let r = run(vec![folder("a", vec![])], dir.path(), &mut obs);
        assert_eq!(r.failed[0].error, OpError::KindMismatch);
        assert_eq!(read("a"), "new");
    }

    /// Unplugged halfway: no cut photo, and the old file stays.
    #[test]
    fn too_few_bytes_is_a_failure() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a.jpg"), "old").unwrap();
        let cut = Fake {
            says: Some(100),
            ..file("a.jpg", "half")
        };
        let mut obs = Script {
            answers: vec![Choice::Overwrite],
            ..Script::default()
        };
        let r = run(vec![cut, file("b.jpg", "whole")], dir.path(), &mut obs);
        assert!(matches!(
            r.failed[0].error,
            OpError::Io {
                kind: io::ErrorKind::UnexpectedEof,
                ..
            }
        ));
        assert_eq!(fs::read(dir.path().join("a.jpg")).unwrap(), b"old");
        // The next one still comes, and no `.part` file is left.
        assert_eq!(names(dir.path()), ["a.jpg", "b.jpg"]);
        // More than announced is taken whole.
        let more = Fake {
            says: Some(1),
            ..file("c.mov", "long")
        };
        assert!(run(vec![more], dir.path(), &mut obs).failed.is_empty());
        assert_eq!(fs::read(dir.path().join("c.mov")).unwrap(), b"long");
    }

    #[test]
    fn unreadable_items_fail_and_others_copy() {
        let dir = TempDir::new().unwrap();
        let gone = |f: Fake| Fake {
            unplugged: true,
            ..f
        };
        let items: Vec<io::Result<Box<dyn Item>>> = vec![
            Err(io::Error::other("no item")),
            Ok(Box::new(gone(file("x", "")))),
            Ok(Box::new(gone(folder("d", vec![])))),
            Ok(Box::new(file("ok", "1"))),
        ];
        let r = receive_quietly(items, dir.path());
        assert_eq!(r.failed.len(), 3);
        assert_eq!(names(dir.path()), ["d", "ok"]);
        assert_eq!(r.done, [Path::new("X-T5").join("ok")]);
    }

    /// Names come from the device: none may lead out of the folder.
    #[test]
    fn bad_names_do_not_leave_the_folder() {
        let dir = TempDir::new().unwrap();
        let dest = dir.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let r = run(
            vec![
                file("../evil", "x"),
                file("..", "x"),
                folder("d", vec![file("../../evil", "x"), file("", "x")]),
            ],
            &dest,
            &mut Script::default(),
        );
        assert_eq!(names(dir.path()), ["dest"]);
        assert_eq!(names(&dest), ["d"]);
        assert!(names(&dest.join("d")).is_empty());
        assert_eq!(r.failed.len(), 4);
        assert_eq!(
            r.failed[1].error,
            OpError::InvalidName(NameProblem::DotName)
        );
    }

    #[test]
    fn cancel_removes_the_part_file_and_keeps_finished_ones() {
        let dir = TempDir::new().unwrap();
        let mut obs = Script {
            cancel_in_file: true,
            ..Script::default()
        };
        let r = run(
            vec![file("empty", ""), file("a", "1"), file("b", "2")],
            dir.path(),
            &mut obs,
        );
        assert!(r.cancelled);
        assert_eq!(names(dir.path()), ["empty"]);
    }

    #[test]
    fn missing_destination_fails() {
        let dir = TempDir::new().unwrap();
        let dest = dir.path().join("none");
        let r = run(vec![file("a", "1")], &dest, &mut Script::default());
        assert_eq!(r.failed[0].path, dest);
        assert!(names(dir.path()).is_empty());
    }
}
