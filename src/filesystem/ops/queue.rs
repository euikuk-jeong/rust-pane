//! Background job queue: one worker thread runs copy, move and delete jobs one
//! after another, so browsing never waits for them.
//!
//! The app submits [`JobSpec`]s and polls [`Queue::try_recv`] each frame.
//! A conflict under [`Policy::Ask`] pauses the job: the queue sends
//! [`Event::Conflict`] and the job waits for [`Queue::answer`] (or a
//! cancel). Later jobs wait too, as the queue is sequential.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::OpError;
use super::delete::{Mode, delete};
use super::receive::receive;
use super::transfer::{
    Answer, Choice, Conflict, Failure, Kind, Observer, Policy, Progress, Report, duplicate,
    transfer, transfer_as,
};
use crate::platform::shell_items::{ShellItems, with_items};

pub type JobId = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobSpec {
    Transfer {
        kind: Kind,
        sources: Vec<PathBuf>,
        dest: PathBuf,
        policy: Policy,
        /// Make `dest` (and any missing parent) first: the user saw it
        /// was missing and chose "make and copy/move".
        create: bool,
        /// One source under this name in `dest` (edited in the confirm
        /// dialog) instead of its own.
        name: Option<OsString>,
    },
    Delete {
        mode: Mode,
        sources: Vec<PathBuf>,
    },
    /// Copies of `sources`, all in `dir`, next to them (`a-복사본.txt`):
    /// a paste into the folder they were copied from.
    Duplicate {
        sources: Vec<PathBuf>,
        dir: PathBuf,
    },
    /// Copies of files without a path (a camera on USB) into `dest`.
    Receive {
        items: ShellItems,
        dest: PathBuf,
        policy: Policy,
    },
}

impl JobSpec {
    fn run(&self, obs: &mut impl Observer) -> Report {
        match self {
            JobSpec::Transfer {
                kind,
                sources,
                dest,
                policy,
                create,
                name,
            } => {
                if *create {
                    // Into a folder being moved or copied: the job would
                    // refuse it after making the folder, which then stays
                    // behind inside the source. Refuse before.
                    let inside: Vec<Failure> = sources
                        .iter()
                        .filter(|s| super::dest::inside(dest, s))
                        .map(|s| Failure {
                            path: s.clone(),
                            error: OpError::IntoItself,
                        })
                        .collect();
                    if !inside.is_empty() {
                        return Report {
                            failed: inside,
                            ..Report::default()
                        };
                    }
                    if let Err(e) = std::fs::create_dir_all(dest) {
                        return Report {
                            failed: vec![Failure {
                                path: dest.clone(),
                                error: e.into(),
                            }],
                            ..Report::default()
                        };
                    }
                }
                match (name, sources.as_slice()) {
                    (Some(name), [src]) => transfer_as(*kind, src, dest, name, *policy, obs),
                    _ => transfer(*kind, sources, dest, *policy, obs),
                }
            }
            JobSpec::Delete { mode, sources } => delete(*mode, sources, obs),
            JobSpec::Duplicate { sources, dir } => duplicate(sources, dir, obs),
            JobSpec::Receive {
                items,
                dest,
                policy,
            } => with_items(items, |items| receive(items, dest, *policy, obs)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Started(JobId),
    /// At most every [`PROGRESS_INTERVAL`] per job.
    Progress(JobId, Progress),
    /// The job waits for [`Queue::answer`] with this `ask` number.
    Conflict {
        job: JobId,
        ask: u64,
        conflict: Conflict,
    },
    /// Also sent for a job cancelled before it started.
    Finished(JobId, Report),
}

pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);
/// How often a job waiting for an answer looks at its cancel flag.
const ANSWER_POLL: Duration = Duration::from_millis(100);

/// Shared by the queue and its worker, one per job.
#[derive(Default)]
struct Flags {
    cancel: AtomicBool,
    /// Set by whoever deals with the job first: the worker that runs it,
    /// or the cancel of a job still waiting. The other leaves it alone.
    taken: AtomicBool,
}

struct Work {
    id: JobId,
    spec: JobSpec,
    flags: Arc<Flags>,
}

pub struct Queue {
    jobs: Option<Sender<Work>>,
    events: Receiver<Event>,
    answers: Sender<(u64, Answer)>,
    /// Flags of jobs not yet finished.
    flags: HashMap<JobId, Arc<Flags>>,
    next_id: JobId,
    /// `Finished` events made up for jobs the worker does not report: lost
    /// with it, or cancelled before their turn.
    lost: Vec<Event>,
    worker: Option<JoinHandle<()>>,
}

/// How long closing the app waits for the running job to stop and clean
/// up its `.part` file. A hung network drive must not keep the app open.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

fn cancelled_report() -> Report {
    Report {
        cancelled: true,
        ..Report::default()
    }
}

fn lost_report() -> Report {
    Report {
        failed: vec![Failure {
            path: PathBuf::new(),
            error: OpError::Internal,
        }],
        ..Report::default()
    }
}

impl Queue {
    /// Starts the worker thread. `wake` runs after each event (the app
    /// passes a repaint request).
    pub fn new(wake: impl Fn() + Send + 'static) -> io::Result<Self> {
        let (jobs_tx, jobs_rx) = channel();
        let (events_tx, events_rx) = channel();
        let (answers_tx, answers_rx) = channel();
        let handle = thread::Builder::new()
            .name("file-ops".into())
            // Deep folder trees recurse; Windows long paths allow thousands of levels.
            .stack_size(16 << 20)
            .spawn(move || worker(jobs_rx, events_tx, answers_rx, wake))?;
        Ok(Self {
            jobs: Some(jobs_tx),
            events: events_rx,
            answers: answers_tx,
            flags: HashMap::new(),
            next_id: 1,
            lost: Vec::new(),
            worker: Some(handle),
        })
    }

    pub fn submit(&mut self, spec: JobSpec) -> JobId {
        let id = self.next_id;
        self.next_id += 1;
        let flags = Arc::new(Flags::default());
        let sent = self.jobs.as_ref().is_some_and(|jobs| {
            jobs.send(Work {
                id,
                spec,
                flags: flags.clone(),
            })
            .is_ok()
        });
        if sent {
            self.flags.insert(id, flags);
        } else {
            // Worker gone: the job never runs, but it still finishes.
            self.lost.push(Event::Finished(id, lost_report()));
        }
        id
    }

    /// Stops a running job at the next file or chunk; its
    /// [`Event::Finished`] comes then. A waiting job ends at once: the job
    /// before it may wait for an answer for long (E2E v0.7.5 J5).
    pub fn cancel(&mut self, id: JobId) {
        let Some(flags) = self.flags.get(&id) else {
            return;
        };
        flags.cancel.store(true, Ordering::Relaxed);
        if !flags.taken.swap(true, Ordering::Relaxed) {
            self.flags.remove(&id);
            self.lost.push(Event::Finished(id, cancelled_report()));
        }
    }

    /// Answers the conflict sent with `ask`. A stale `ask` is ignored.
    pub fn answer(&self, ask: u64, answer: Answer) {
        let _ = self.answers.send((ask, answer));
    }

    pub fn try_recv(&mut self) -> Option<Event> {
        let event = match self.events.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Empty) => return self.lost.pop(),
            Err(TryRecvError::Disconnected) => {
                // Worker gone: every unfinished job ends now (once).
                if self.jobs.take().is_some() {
                    let ids: Vec<JobId> = self.flags.keys().copied().collect();
                    self.lost
                        .extend(ids.into_iter().map(|id| Event::Finished(id, lost_report())));
                }
                self.lost.pop()?
            }
        };
        if let Event::Finished(id, _) = &event {
            self.flags.remove(id);
        }
        Some(event)
    }

    /// No job is waiting or running.
    pub fn is_idle(&self) -> bool {
        self.flags.is_empty()
    }
}

impl Drop for Queue {
    /// App closing: cancel everything and give the running job up to
    /// [`SHUTDOWN_WAIT`] to stop and remove its `.part` file.
    fn drop(&mut self) {
        for flags in self.flags.values() {
            flags.cancel.store(true, Ordering::Relaxed);
        }
        self.jobs = None;
        let Some(handle) = self.worker.take() else {
            return;
        };
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        while !handle.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if handle.is_finished() {
            let _ = handle.join();
        }
    }
}

fn worker(
    jobs: Receiver<Work>,
    events: Sender<Event>,
    answers: Receiver<(u64, Answer)>,
    wake: impl Fn(),
) {
    let send = |event| {
        // Receiver gone: the app is closing.
        let _ = events.send(event);
        wake();
    };
    let mut next_ask = 1;
    for work in jobs {
        if work.flags.taken.swap(true, Ordering::Relaxed) {
            // Cancelled while it waited: already reported.
            continue;
        }
        // The app is closing.
        if work.flags.cancel.load(Ordering::Relaxed) {
            send(Event::Finished(work.id, cancelled_report()));
            continue;
        }
        send(Event::Started(work.id));
        let mut obs = QueueObserver {
            id: work.id,
            cancel: &work.flags.cancel,
            send: &send,
            answers: &answers,
            next_ask: &mut next_ask,
            last_progress: None,
        };
        // A bug in one job must not end the queue for every later job.
        let report = panic::catch_unwind(AssertUnwindSafe(|| work.spec.run(&mut obs)))
            .unwrap_or_else(|_| lost_report());
        send(Event::Finished(work.id, report));
    }
}

struct QueueObserver<'a, F: Fn(Event)> {
    id: JobId,
    cancel: &'a AtomicBool,
    send: &'a F,
    answers: &'a Receiver<(u64, Answer)>,
    next_ask: &'a mut u64,
    last_progress: Option<Instant>,
}

impl<F: Fn(Event)> Observer for QueueObserver<'_, F> {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn progress(&mut self, progress: &Progress) {
        let now = Instant::now();
        if self
            .last_progress
            .is_some_and(|t| now.duration_since(t) < PROGRESS_INTERVAL)
        {
            return;
        }
        self.last_progress = Some(now);
        (self.send)(Event::Progress(self.id, progress.clone()));
    }

    fn conflict(&mut self, conflict: &Conflict) -> Answer {
        let ask = *self.next_ask;
        *self.next_ask += 1;
        (self.send)(Event::Conflict {
            job: self.id,
            ask,
            conflict: conflict.clone(),
        });
        let cancel = Answer {
            choice: Choice::Cancel,
            apply_to_rest: false,
        };
        loop {
            match self.answers.recv_timeout(ANSWER_POLL) {
                Ok((n, answer)) if n == ask => return answer,
                Ok(_) => {} // Answer to an earlier question; ignore.
                Err(RecvTimeoutError::Timeout) if !self.cancelled() => {}
                Err(_) => return cancel,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn queue() -> Queue {
        Queue::new(|| {}).unwrap()
    }

    /// Next event, waiting up to 10 s.
    fn next(q: &mut Queue) -> Event {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(e) = q.try_recv() {
                return e;
            }
            assert!(Instant::now() < deadline, "no event");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Next event that is not progress.
    fn next_main(q: &mut Queue) -> Event {
        loop {
            match next(q) {
                Event::Progress(..) => {}
                e => return e,
            }
        }
    }

    fn copy_spec(dir: &TempDir, names: &[&str], policy: Policy) -> JobSpec {
        JobSpec::Transfer {
            kind: Kind::Copy,
            sources: names
                .iter()
                .map(|n| dir.path().join("src").join(n))
                .collect(),
            dest: dir.path().join("dst"),
            policy,
            create: false,
            name: None,
        }
    }

    fn setup() -> TempDir {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::create_dir(dir.path().join("dst")).unwrap();
        dir
    }

    fn with_conflict(dir: &TempDir, name: &str) {
        fs::write(dir.path().join("src").join(name), "new").unwrap();
        fs::write(dir.path().join("dst").join(name), "old").unwrap();
    }

    #[test]
    fn runs_jobs_in_order() {
        let dir = setup();
        fs::write(dir.path().join("src/a"), "a").unwrap();
        fs::write(dir.path().join("src/b"), "b").unwrap();
        let mut q = queue();
        let first = q.submit(copy_spec(&dir, &["a"], Policy::Ask));
        let second = q.submit(copy_spec(&dir, &["b"], Policy::Ask));
        assert!(!q.is_idle());
        assert_eq!(next_main(&mut q), Event::Started(first));
        let Event::Finished(id, report) = next_main(&mut q) else {
            panic!()
        };
        assert_eq!((id, report.done.len()), (first, 1));
        assert_eq!(next_main(&mut q), Event::Started(second));
        assert!(matches!(next_main(&mut q), Event::Finished(id, _) if id == second));
        assert!(q.is_idle());
        assert_eq!(fs::read_to_string(dir.path().join("dst/b")).unwrap(), "b");
    }

    /// "Make and copy": every missing step of the target is made first.
    #[test]
    fn create_makes_missing_target() {
        let dir = setup();
        fs::write(dir.path().join("src/a"), "a").unwrap();
        let mut q = queue();
        let dest = dir.path().join("new/deeper");
        let id = q.submit(JobSpec::Transfer {
            kind: Kind::Copy,
            sources: vec![dir.path().join("src/a")],
            dest: dest.clone(),
            policy: Policy::Ask,
            create: true,
            name: None,
        });
        assert_eq!(next_main(&mut q), Event::Started(id));
        let Event::Finished(_, report) = next_main(&mut q) else {
            panic!()
        };
        assert!(report.failed.is_empty(), "{report:?}");
        assert_eq!(fs::read_to_string(dest.join("a")).unwrap(), "a");
    }

    /// The target cannot be made (a file is in the way): the job fails
    /// on the target and the source stays.
    #[test]
    fn create_failure_is_a_job_failure() {
        let dir = setup();
        fs::write(dir.path().join("src/a"), "a").unwrap();
        fs::write(dir.path().join("blocker"), "x").unwrap();
        let mut q = queue();
        let dest = dir.path().join("blocker/sub");
        let id = q.submit(JobSpec::Transfer {
            kind: Kind::Move,
            sources: vec![dir.path().join("src/a")],
            dest: dest.clone(),
            policy: Policy::Ask,
            create: true,
            name: None,
        });
        assert_eq!(next_main(&mut q), Event::Started(id));
        let Event::Finished(_, report) = next_main(&mut q) else {
            panic!()
        };
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].path, dest);
        assert!(report.done.is_empty());
        assert!(dir.path().join("src/a").exists());
    }

    /// A missing target inside a source folder is refused before it is
    /// made: no empty folder stays behind in the source.
    #[test]
    fn create_into_source_makes_nothing() {
        let dir = setup();
        fs::create_dir(dir.path().join("src/d")).unwrap();
        let mut q = queue();
        let source = dir.path().join("src/d");
        let id = q.submit(JobSpec::Transfer {
            kind: Kind::Move,
            sources: vec![source.clone()],
            dest: source.join("new"),
            policy: Policy::Ask,
            create: true,
            name: None,
        });
        assert_eq!(next_main(&mut q), Event::Started(id));
        let Event::Finished(_, report) = next_main(&mut q) else {
            panic!()
        };
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].error, OpError::IntoItself);
        assert!(!source.join("new").exists());
        assert!(source.exists());
    }

    /// Without `create` a missing target stays a failure, as before.
    #[test]
    fn missing_target_without_create_fails() {
        let dir = setup();
        fs::write(dir.path().join("src/a"), "a").unwrap();
        let mut q = queue();
        let dest = dir.path().join("nope");
        let id = q.submit(JobSpec::Transfer {
            kind: Kind::Copy,
            sources: vec![dir.path().join("src/a")],
            dest: dest.clone(),
            policy: Policy::Ask,
            create: false,
            name: None,
        });
        assert_eq!(next_main(&mut q), Event::Started(id));
        let Event::Finished(_, report) = next_main(&mut q) else {
            panic!()
        };
        assert_eq!(report.failed.len(), 1);
        assert!(!dest.exists());
    }

    /// A delete waits behind a copy like any job.
    #[test]
    fn delete_job_runs_in_queue() {
        let dir = setup();
        fs::write(dir.path().join("src/a"), "a").unwrap();
        let mut q = queue();
        let copy = q.submit(copy_spec(&dir, &["a"], Policy::Ask));
        let del = q.submit(JobSpec::Delete {
            mode: Mode::Permanent,
            sources: vec![dir.path().join("src/a")],
        });
        assert_eq!(next_main(&mut q), Event::Started(copy));
        assert!(matches!(next_main(&mut q), Event::Finished(id, _) if id == copy));
        assert_eq!(next_main(&mut q), Event::Started(del));
        let Event::Finished(id, report) = next_main(&mut q) else {
            panic!()
        };
        assert_eq!((id, report.done.len()), (del, 1));
        assert!(!dir.path().join("src/a").exists());
        assert!(dir.path().join("dst/a").exists());
    }

    #[test]
    fn conflict_waits_for_answer() {
        let dir = setup();
        with_conflict(&dir, "x");
        let mut q = queue();
        let id = q.submit(copy_spec(&dir, &["x"], Policy::Ask));
        assert_eq!(next_main(&mut q), Event::Started(id));
        let Event::Conflict { job, ask, conflict } = next_main(&mut q) else {
            panic!()
        };
        assert_eq!(job, id);
        assert!(conflict.can_overwrite());
        // A stale answer is ignored.
        q.answer(
            ask + 100,
            Answer {
                choice: Choice::Skip,
                apply_to_rest: false,
            },
        );
        q.answer(
            ask,
            Answer {
                choice: Choice::Overwrite,
                apply_to_rest: false,
            },
        );
        assert!(matches!(next_main(&mut q), Event::Finished(_, r) if r.done.len() == 1));
        assert_eq!(fs::read_to_string(dir.path().join("dst/x")).unwrap(), "new");
    }

    /// Closing the app mid-copy waits for the job to remove its `.part`.
    #[test]
    fn drop_leaves_no_partial_file() {
        let dir = setup();
        fs::write(dir.path().join("src/big"), vec![1u8; 32 << 20]).unwrap();
        let mut q = queue();
        let id = q.submit(copy_spec(&dir, &["big"], Policy::Ask));
        assert_eq!(next_main(&mut q), Event::Started(id));
        drop(q);
        let names: Vec<String> = fs::read_dir(dir.path().join("dst"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.ends_with(".part")), "{names:?}");
    }

    #[test]
    fn cancel_while_asking_and_cancel_waiting_job() {
        let dir = setup();
        with_conflict(&dir, "x");
        fs::write(dir.path().join("src/later"), "l").unwrap();
        let mut q = queue();
        let first = q.submit(copy_spec(&dir, &["x"], Policy::Ask));
        let second = q.submit(copy_spec(&dir, &["later"], Policy::Ask));
        assert_eq!(next_main(&mut q), Event::Started(first));
        assert!(matches!(next_main(&mut q), Event::Conflict { .. }));
        // The waiting job ends while the first one still asks (macOS E2E
        // v0.7.5 J5: it stayed until the question was answered).
        q.cancel(second);
        assert!(matches!(next_main(&mut q), Event::Finished(id, r) if id == second && r.cancelled));
        assert!(!q.is_idle());
        // Reported once.
        q.cancel(second);
        assert_eq!(q.try_recv(), None);
        q.cancel(first);
        assert!(matches!(next_main(&mut q), Event::Finished(id, r) if id == first && r.cancelled));
        // The worker skips the cancelled job and goes on with later ones.
        fs::write(dir.path().join("src/last"), "z").unwrap();
        let third = q.submit(copy_spec(&dir, &["last"], Policy::Ask));
        assert_eq!(next_main(&mut q), Event::Started(third));
        assert!(
            matches!(next_main(&mut q), Event::Finished(id, r) if id == third && r.done.len() == 1)
        );
        assert!(q.is_idle());
        assert_eq!(fs::read_to_string(dir.path().join("dst/x")).unwrap(), "old");
        assert!(!dir.path().join("dst/later").exists());
    }
}
