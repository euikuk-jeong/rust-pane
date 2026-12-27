//! Copy, move and delete jobs as the window shows them: progress, waiting
//! conflicts, results. Fed by [`queue::Event`]s; no egui here.

use std::path::PathBuf;

use crate::filesystem::name;
use crate::filesystem::ops::OpError;
use crate::filesystem::ops::delete::{Mode, may_delete_for_good};
use crate::filesystem::ops::queue::{Event, JobId};
use crate::filesystem::ops::transfer::{Conflict, Kind, Progress, Report};
use crate::platform::names::NameProblem;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    Copy,
    Move,
    Trash,
    Delete,
}

impl From<Kind> for TaskKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Copy => TaskKind::Copy,
            Kind::Move => TaskKind::Move,
        }
    }
}

impl From<Mode> for TaskKind {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Trash => TaskKind::Trash,
            Mode::Permanent => TaskKind::Delete,
        }
    }
}

impl TaskKind {
    pub fn verb(self) -> &'static str {
        match self {
            TaskKind::Copy => "복사",
            TaskKind::Move => "이동",
            TaskKind::Trash => "휴지통 이동",
            TaskKind::Delete => "영구 삭제",
        }
    }

    /// The source rows leave their folder (cursor goes to the next one).
    pub fn removes_sources(self) -> bool {
        self != TaskKind::Copy
    }
}

/// The source pane as it was when the job was submitted. Results change
/// its cursor and selection only if the user has not moved since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneStamp {
    pub pane: usize,
    /// The tab's id: the user may have switched or closed tabs since.
    pub tab: u64,
    pub path: PathBuf,
    /// [`TabState::moves`](super::pane::TabState::moves) at submit time.
    pub moves: u64,
}

#[derive(Debug, Clone)]
pub struct Task {
    pub id: JobId,
    pub kind: TaskKind,
    /// Top-level items.
    pub count: usize,
    /// `None` for a delete.
    pub dest: Option<PathBuf>,
    /// `None` for files dropped from the OS.
    pub stamp: Option<PaneStamp>,
    pub started: bool,
    pub progress: Progress,
    /// Waiting conflict and the queue's `ask` number for the answer.
    pub ask: Option<(u64, Conflict)>,
    pub cancelling: bool,
    /// Set when finished; the task stays listed only if something failed.
    pub report: Option<Report>,
}

impl Task {
    pub fn title(&self) -> String {
        let verb = self.kind.verb();
        match &self.dest {
            Some(dest) => {
                let dest = name::display(dest.as_os_str());
                format!("{verb} {}개 항목 → {dest}", self.count)
            }
            None => format!("{verb} {}개 항목", self.count),
        }
    }

    /// Items a finished trash job could not put in the trash, to offer
    /// for permanent delete.
    pub fn trash_failures(&self) -> Vec<PathBuf> {
        match (&self.report, self.kind) {
            (Some(r), TaskKind::Trash) => r
                .failed
                .iter()
                .filter(|f| may_delete_for_good(f))
                .map(|f| f.path.clone())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// 0.0..=1.0 by bytes, else by items.
    pub fn fraction(&self) -> f32 {
        let p = &self.progress;
        let (done, total) = if p.total_bytes > 0 {
            (p.done_bytes, p.total_bytes)
        } else {
            (p.done_items, p.total_items)
        };
        if total == 0 {
            0.0
        } else {
            (done as f64 / total as f64).clamp(0.0, 1.0) as f32
        }
    }
}

pub fn verb(kind: Kind) -> &'static str {
    TaskKind::from(kind).verb()
}

#[derive(Debug, Default)]
pub struct Tasks {
    pub list: Vec<Task>,
}

impl Tasks {
    pub fn add(&mut self, task: Task) {
        self.list.push(task);
    }

    /// Applies a queue event. Returns the task when it just finished.
    pub fn apply(&mut self, event: Event) -> Option<Task> {
        let id = match &event {
            Event::Started(id) | Event::Progress(id, _) | Event::Finished(id, _) => *id,
            Event::Conflict { job, .. } => *job,
        };
        let i = self.list.iter().position(|t| t.id == id)?;
        let task = &mut self.list[i];
        match event {
            Event::Started(_) => task.started = true,
            Event::Progress(_, p) => task.progress = p,
            Event::Conflict { ask, conflict, .. } => task.ask = Some((ask, conflict)),
            Event::Finished(_, report) => {
                task.ask = None;
                task.report = Some(report);
                let done = task.clone();
                let keep = !done.report.as_ref().is_some_and(|r| r.failed.is_empty());
                if !keep {
                    self.list.remove(i);
                }
                return Some(done);
            }
        }
        None
    }

    /// The first conflict waiting for an answer (the queue is sequential,
    /// so there is at most one).
    pub fn waiting(&self) -> Option<&Task> {
        self.list.iter().find(|t| t.ask.is_some())
    }

    pub fn answered(&mut self, id: JobId) {
        if let Some(t) = self.list.iter_mut().find(|t| t.id == id) {
            t.ask = None;
        }
    }

    /// Cancel requested; the task shows it until the queue reports back.
    pub fn mark_cancelling(&mut self, id: JobId) {
        if let Some(t) = self.list.iter_mut().find(|t| t.id == id) {
            t.cancelling = true;
        }
    }

    pub fn dismiss(&mut self, id: JobId) {
        self.list.retain(|t| t.id != id || t.report.is_none());
    }

    /// The user answered the trash failure question for `paths` (delete
    /// for good or keep): those failures leave job `id`, and the job
    /// leaves the panel when no failure is left. Others (a missing item)
    /// stay listed.
    pub fn resolve(&mut self, id: JobId, paths: &[PathBuf]) {
        let Some(i) = self.list.iter().position(|t| t.id == id) else {
            return;
        };
        let Some(report) = self.list[i].report.as_mut() else {
            return;
        };
        report.failed.retain(|f| !paths.contains(&f.path));
        if report.failed.is_empty() {
            self.list.remove(i);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Status bar text and whether it needs the user (a waiting conflict).
    pub fn summary(&self) -> Option<(String, bool)> {
        if self.waiting().is_some() {
            return Some(("확인 필요".into(), true));
        }
        let running: Vec<&Task> = self.list.iter().filter(|t| t.report.is_none()).collect();
        if let Some(first) = running.iter().find(|t| t.started).or(running.first()) {
            let mut text = format!("{} {:.0}%", first.kind.verb(), first.fraction() * 100.0);
            if running.len() > 1 {
                text.push_str(&format!(" (+{} 대기)", running.len() - 1));
            }
            return Some((text, false));
        }
        let failed: usize = self
            .list
            .iter()
            .filter_map(|t| t.report.as_ref())
            .map(|r| r.failed.len())
            .sum();
        (failed > 0).then(|| (format!("실패 {failed}건"), true))
    }
}

/// One-line result for the status bar.
pub fn result_text(task: &Task) -> (String, bool) {
    let verb = task.kind.verb();
    let Some(r) = &task.report else {
        return (String::new(), false);
    };
    if r.cancelled {
        // "작업을" avoids the 를/을 choice after 복사/이동.
        return (format!("{verb} 작업을 취소했습니다"), false);
    }
    // Nothing done and something failed: not a "완료".
    let all_failed = r.done.is_empty() && !r.failed.is_empty();
    let mut text = if all_failed {
        format!("{verb} 실패: {}개 항목", r.failed.len())
    } else {
        format!("{verb} 완료: {}개 항목", r.done.len())
    };
    if !r.skipped.is_empty() {
        text.push_str(&format!(", 건너뜀 {}개", r.skipped.len()));
    }
    if all_failed {
        text.push_str(" (작업 창)");
    } else if !r.failed.is_empty() {
        text.push_str(&format!(", 실패 {}개 (작업 창)", r.failed.len()));
    }
    (text, !r.failed.is_empty())
}

/// Why something failed, for people.
pub fn describe(error: &OpError) -> String {
    match error {
        OpError::Io { kind, message } => match kind {
            std::io::ErrorKind::NotFound => "없는 항목입니다".into(),
            std::io::ErrorKind::PermissionDenied => "권한이 없습니다".into(),
            std::io::ErrorKind::StorageFull => "디스크 공간이 부족합니다".into(),
            std::io::ErrorKind::ReadOnlyFilesystem => "읽기 전용 디스크입니다".into(),
            std::io::ErrorKind::ResourceBusy => "다른 프로그램이 사용 중입니다".into(),
            std::io::ErrorKind::UnexpectedEof => {
                "장치가 파일을 끝까지 보내지 않았습니다. 연결을 확인하고 다시 복사하세요".into()
            }
            _ => message.clone(),
        },
        OpError::InvalidName(p) => name_problem(*p),
        OpError::AlreadyExists => "같은 이름이 이미 있습니다".into(),
        OpError::SameFile => "원본과 대상이 같습니다".into(),
        OpError::IntoItself => "폴더를 자기 자신이나 하위 폴더로 옮길 수 없습니다".into(),
        OpError::KindMismatch => "폴더와 파일은 서로 덮어쓸 수 없습니다".into(),
        OpError::NoName => "드라이브 자체는 대상이 될 수 없습니다".into(),
        OpError::Unsupported => "지원하지 않는 형식입니다(파이프·장치 파일)".into(),
        OpError::Internal => "내부 오류로 작업이 중단되었습니다".into(),
    }
}

pub fn name_problem(p: NameProblem) -> String {
    match p {
        NameProblem::Empty => "이름이 비어 있습니다".into(),
        NameProblem::DotName => "`.`과 `..`은 이름으로 쓸 수 없습니다".into(),
        NameProblem::ForbiddenChar(c) if c.is_control() => "제어 문자는 쓸 수 없습니다".into(),
        NameProblem::ForbiddenChar(c) => format!("`{c}` 문자는 쓸 수 없습니다"),
        NameProblem::Reserved => "Windows 예약어라 쓸 수 없습니다".into(),
        NameProblem::TrailingSpaceOrDot => "끝에 공백이나 마침표를 둘 수 없습니다".into(),
        NameProblem::TooLong => "이름이 너무 깁니다".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::ops::transfer::Failure;

    fn task(id: JobId) -> Task {
        Task {
            id,
            kind: TaskKind::Copy,
            count: 2,
            dest: Some("/d".into()),
            stamp: None,
            started: false,
            progress: Progress::default(),
            ask: None,
            cancelling: false,
            report: None,
        }
    }

    fn conflict() -> Conflict {
        Conflict {
            source: "/s/a".into(),
            target: "/d/a".into(),
            source_is_dir: false,
            target_is_dir: false,
            source_info: Default::default(),
            target_info: Default::default(),
        }
    }

    #[test]
    fn progress_and_summary() {
        let mut t = Tasks::default();
        t.add(task(1));
        t.add(task(2));
        t.apply(Event::Started(1));
        let p = Progress {
            done_bytes: 25,
            total_bytes: 100,
            ..Default::default()
        };
        t.apply(Event::Progress(1, p));
        assert_eq!(t.summary(), Some(("복사 25% (+1 대기)".into(), false)));
    }

    #[test]
    fn fraction_falls_back_to_items() {
        let mut x = task(1);
        x.progress.done_items = 1;
        x.progress.total_items = 4;
        assert_eq!(x.fraction(), 0.25);
        assert_eq!(task(1).fraction(), 0.0);
    }

    #[test]
    fn conflict_needs_attention_until_answered() {
        let mut t = Tasks::default();
        t.add(task(1));
        t.apply(Event::Conflict {
            job: 1,
            ask: 7,
            conflict: conflict(),
        });
        assert_eq!(t.waiting().unwrap().ask.as_ref().unwrap().0, 7);
        assert_eq!(t.summary(), Some(("확인 필요".into(), true)));
        t.answered(1);
        assert!(t.waiting().is_none());
    }

    #[test]
    fn finished_ok_leaves_list_failed_stays_until_dismissed() {
        let mut t = Tasks::default();
        t.add(task(1));
        t.add(task(2));
        let ok = t.apply(Event::Finished(1, Report::default())).unwrap();
        assert_eq!(ok.id, 1);
        assert_eq!(t.list.len(), 1);
        let bad = Report {
            failed: vec![Failure {
                path: "/s/x".into(),
                error: OpError::SameFile,
            }],
            ..Default::default()
        };
        t.apply(Event::Finished(2, bad));
        assert_eq!(t.list.len(), 1);
        assert_eq!(t.summary(), Some(("실패 1건".into(), true)));
        t.dismiss(2);
        assert!(t.is_empty());
        assert_eq!(t.summary(), None);
    }

    #[test]
    fn unknown_job_event_is_ignored() {
        let mut t = Tasks::default();
        assert!(t.apply(Event::Finished(9, Report::default())).is_none());
    }

    #[test]
    fn result_texts() {
        let mut x = task(1);
        x.report = Some(Report {
            done: vec!["/s/a".into()],
            skipped: vec!["/s/b".into()],
            ..Default::default()
        });
        assert_eq!(
            result_text(&x),
            ("복사 완료: 1개 항목, 건너뜀 1개".into(), false)
        );
        x.report = Some(Report {
            cancelled: true,
            ..Default::default()
        });
        assert_eq!(result_text(&x).0, "복사 작업을 취소했습니다");
    }

    #[test]
    fn delete_titles_and_texts() {
        let mut x = task(1);
        x.kind = TaskKind::Trash;
        x.dest = None;
        assert_eq!(x.title(), "휴지통 이동 2개 항목");
        x.report = Some(Report {
            done: vec!["/s/a".into(), "/s/b".into()],
            ..Default::default()
        });
        assert_eq!(result_text(&x).0, "휴지통 이동 완료: 2개 항목");
        x.kind = TaskKind::Delete;
        x.report = Some(Report {
            cancelled: true,
            ..Default::default()
        });
        assert_eq!(result_text(&x).0, "영구 삭제 작업을 취소했습니다");
    }

    #[test]
    fn all_failed_is_not_done() {
        let mut x = task(1);
        x.kind = TaskKind::Trash;
        x.report = Some(Report {
            failed: vec![Failure {
                path: "/s/net".into(),
                error: OpError::NoName,
            }],
            ..Default::default()
        });
        assert_eq!(
            result_text(&x),
            ("휴지통 이동 실패: 1개 항목 (작업 창)".into(), true)
        );
        let r = x.report.as_mut().unwrap();
        r.done.push("/s/a".into());
        assert_eq!(
            result_text(&x).0,
            "휴지통 이동 완료: 1개 항목, 실패 1개 (작업 창)"
        );
    }

    /// Answered trash failures leave the panel; others stay.
    #[test]
    fn resolve_removes_answered_failures() {
        let fail = |p: &str| Failure {
            path: p.into(),
            error: OpError::NoName,
        };
        let mut t = Tasks::default();
        t.add(task(1));
        t.apply(Event::Finished(
            1,
            Report {
                failed: vec![fail("/s/net"), fail("/s/gone")],
                ..Default::default()
            },
        ));
        t.resolve(1, &["/s/net".into()]);
        assert_eq!(t.summary(), Some(("실패 1건".into(), true)));
        t.resolve(1, &["/s/gone".into()]);
        assert!(t.is_empty());
        // Unknown or running jobs are left alone.
        t.add(task(2));
        t.resolve(2, &["/s/net".into()]);
        t.resolve(9, &["/s/net".into()]);
        assert_eq!(t.list.len(), 1);
    }

    /// Only trash jobs offer their failures, and not missing items.
    #[test]
    fn trash_failures_skip_missing() {
        let failed = vec![
            Failure {
                path: "/s/net".into(),
                error: OpError::Io {
                    kind: std::io::ErrorKind::Other,
                    message: "no trash".into(),
                },
            },
            Failure {
                path: "/s/gone".into(),
                error: OpError::Io {
                    kind: std::io::ErrorKind::NotFound,
                    message: String::new(),
                },
            },
        ];
        let mut x = task(1);
        x.report = Some(Report {
            failed,
            ..Default::default()
        });
        assert!(x.trash_failures().is_empty());
        x.kind = TaskKind::Trash;
        assert_eq!(x.trash_failures(), vec![PathBuf::from("/s/net")]);
    }

    #[test]
    fn descriptions_are_korean() {
        assert_eq!(describe(&OpError::SameFile), "원본과 대상이 같습니다");
        assert_eq!(
            describe(&OpError::InvalidName(NameProblem::ForbiddenChar('/'))),
            "`/` 문자는 쓸 수 없습니다"
        );
        let io = OpError::Io {
            kind: std::io::ErrorKind::Other,
            message: "boom".into(),
        };
        assert_eq!(describe(&io), "boom");
        let cut = std::io::Error::from(std::io::ErrorKind::UnexpectedEof);
        assert!(describe(&cut.into()).starts_with("장치가 파일을 끝까지"));
        #[cfg(windows)]
        for code in [32, 33] {
            let e = std::io::Error::from_raw_os_error(code);
            assert_eq!(describe(&e.into()), "다른 프로그램이 사용 중입니다");
        }
    }
}
