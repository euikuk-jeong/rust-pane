//! File operation dialogs (copy/move confirm, new folder, delete, trash
//! failures, conflict) and the job panel. Each draws and reports what the user chose; the app
//! changes state.

use std::ffi::OsString;
use std::path::PathBuf;

use eframe::egui::{self, Id, Key, Modifiers, RichText};

use super::buttons::{self, Kind as B};
use super::path_bar;
use super::rename;
use super::tabs::LockKind;
use super::tasks::{self, PaneStamp, Tasks};
use super::theme::{self, Palette};
use crate::filesystem::external::Launch;
use crate::filesystem::ops::delete::Mode;
use crate::filesystem::ops::dest::Dest;
use crate::filesystem::ops::queue::JobId;
use crate::filesystem::ops::transfer::{Choice, Conflict, FileInfo, Kind, Policy};
use crate::filesystem::{format, name};
use crate::platform;
use crate::platform::names::check_name;

pub const CONFIRM_FIELD: &str = "confirm-target";
pub const NEW_FOLDER_FIELD: &str = "new-folder-name";
pub const TAB_NAME_FIELD: &str = "tab-name";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Open,
    Cancel,
    Run,
}

/// `F6`/`Shift+F6`/drop: what goes where, before it starts.
#[derive(Debug, Clone)]
pub struct Confirm {
    pub kind: Kind,
    pub sources: Vec<PathBuf>,
    pub stamp: Option<PaneStamp>,
    /// Target folder as typed; relative text is taken from `base`.
    pub target: String,
    /// The real folder and its display text. While the typed text still
    /// starts with `base_text`, that part means `base` itself, so a name
    /// that does not survive display (NFD, not UTF-8) is not rebuilt from
    /// text.
    pub base: PathBuf,
    pub base_text: String,
    pub policy: Policy,
    pub just_opened: bool,
    /// Target text the last background check was for.
    checked_text: Option<String>,
    /// That check, while it runs. Only one runs at a time: a check can
    /// hang on an unreachable network drive, and typing must not pile up
    /// one blocked thread per key.
    pending: Option<u64>,
    /// Its result: `None` while it runs.
    dest: Option<Dest>,
    /// The last result, kept on screen while a newer check runs so the
    /// hint does not flicker as the user types.
    shown: Option<Dest>,
    /// `Enter` came before the check of this text was done: decide when
    /// it is. Typing after `Enter` makes it lapse.
    run_for: Option<String>,
    /// The folder is missing and `Enter` came from elsewhere than the run
    /// button: the run button takes the focus (the next `Enter` makes it
    /// and runs).
    focus_run: bool,
    /// The run button had the focus last frame: `Enter` is a press of it.
    run_focused: bool,
    /// One source: its own name and how it shows. The target field then
    /// holds folder and name, and the name can be edited (2026-12-21,
    /// batch 2 item 7).
    single: Option<(OsString, String)>,
    /// That one source is a folder: the whole name is selected on open,
    /// not only up to the extension.
    pub is_dir: bool,
}

impl Confirm {
    pub fn new(kind: Kind, sources: Vec<PathBuf>, stamp: Option<PaneStamp>, dest: PathBuf) -> Self {
        let text = name::display(dest.as_os_str());
        let single = match sources.as_slice() {
            [one] => one
                .file_name()
                .map(|n| (n.to_os_string(), name::display(n))),
            _ => None,
        };
        let target = match &single {
            Some((_, shown)) => join_target(&text, shown),
            None => text.clone(),
        };
        Self {
            kind,
            sources,
            stamp,
            target,
            base_text: text,
            base: dest,
            policy: Policy::Ask,
            just_opened: true,
            checked_text: None,
            pending: None,
            dest: None,
            shown: None,
            run_for: None,
            focus_run: false,
            run_focused: false,
            single,
            is_dir: false,
        }
    }

    /// The folder part of the target text (the whole text for several
    /// sources).
    pub fn folder_text(&self) -> &str {
        match self.single {
            Some(_) => split_target(&self.target, &self.base_text).0,
            None => &self.target,
        }
    }

    /// The edited name of the one source: `Ok(None)` when it keeps its
    /// own (also for several sources, or a target ending in a separator),
    /// `Err` with the reason when it cannot be a name.
    pub fn new_name(&self) -> Result<Option<OsString>, String> {
        let Some((_, shown)) = &self.single else {
            return Ok(None);
        };
        match split_target(&self.target, &self.base_text).1 {
            None => Ok(None),
            Some(n) if n == shown => Ok(None),
            Some(n) => check_name(std::ffi::OsStr::new(n))
                .map(|()| Some(OsString::from(n)))
                .map_err(tasks::name_problem),
        }
    }

    /// Chars of the target text to select on open: the name without its
    /// extension (one source), else all.
    fn first_selection(&self) -> (usize, usize) {
        let len = self.target.chars().count();
        match &self.single {
            Some((_, shown)) => {
                let start = len - shown.chars().count();
                let end = rename::ext_start(shown, self.is_dir).map_or(len, |d| start + d);
                (start, end)
            }
            None => (0, len),
        }
    }

    fn what(&self) -> String {
        what(&self.sources)
    }

    /// The result for the text as it is now; `None` while it is checked
    /// or not yet.
    fn fresh(&self) -> Option<&Dest> {
        let current =
            self.pending.is_none() && self.checked_text.as_deref() == Some(self.target.as_str());
        if current { self.dest.as_ref() } else { None }
    }

    /// A check of the current text should start: none runs, and the last
    /// one was for other text (or none ran yet).
    pub fn needs_check(&self) -> bool {
        self.pending.is_none() && self.checked_text.as_deref() != Some(self.target.as_str())
    }

    /// A check for the current text started as `generation`.
    pub fn start_check(&mut self, generation: u64) {
        self.checked_text = Some(self.target.clone());
        self.pending = Some(generation);
        self.dest = None;
    }

    /// A check is done. True if the dialog should run now: an `Enter`
    /// waited for this text and the folder is there, or could not be
    /// checked. If the text changed meanwhile, the next frame checks again.
    pub fn check_done(&mut self, generation: u64, dest: Dest) -> bool {
        if self.pending != Some(generation) {
            return false;
        }
        self.pending = None;
        self.shown = Some(dest.clone());
        self.dest = Some(dest);
        if self.run_for.as_deref() != Some(self.target.as_str()) {
            self.run_for = None;
            return false;
        }
        let run = match self.fresh() {
            None => return false,
            Some(Dest::Missing { .. }) => {
                self.focus_run = true;
                false
            }
            Some(Dest::NotFolder) => false,
            Some(_) => true,
        };
        self.run_for = None;
        run
    }

    /// `Enter` or the run button, after this frame's typing. True if it
    /// runs now; until the text is checked it waits ([`Self::check_done`]).
    /// A missing folder is made only by the run button (`on_run`: clicked,
    /// or `Enter` while it has the focus). `Enter` elsewhere stops once
    /// and moves the focus there: typed or pasted text with `Enter` right
    /// after it would otherwise make a folder before the hint shows (a
    /// local check is done within a frame; Windows E2E D6).
    pub fn request_run(&mut self, on_run: bool) -> bool {
        if self.new_name().is_err() {
            return false;
        }
        match self.fresh() {
            None => {
                self.run_for = Some(self.target.clone());
                false
            }
            Some(Dest::NotFolder) => false,
            Some(Dest::Missing { .. }) if !on_run => {
                self.focus_run = true;
                false
            }
            Some(_) => true,
        }
    }

    /// The job makes the target first (the user saw it is missing).
    pub fn create(&self) -> bool {
        matches!(self.fresh(), Some(Dest::Missing { .. }))
    }

    fn blocked(&self) -> bool {
        self.fresh() == Some(&Dest::NotFolder) || self.new_name().is_err()
    }

    fn waiting(&self) -> bool {
        self.run_for.as_deref() == Some(self.target.as_str())
    }
}

fn is_separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// `folder` and `name` as one target text.
fn join_target(folder: &str, name: &str) -> String {
    if folder.is_empty() || folder.ends_with(is_separator) {
        format!("{folder}{name}")
    } else {
        format!("{folder}{}{name}", std::path::MAIN_SEPARATOR)
    }
}

/// A one-item target text as folder and name: the last part is the name,
/// unless the text ends in a separator (then it is all folder and the
/// item keeps its name). A name alone goes into `base_text`. The folder
/// keeps its separator where it is a root (`/`, `C:\`).
fn split_target<'a>(text: &'a str, base_text: &'a str) -> (&'a str, Option<&'a str>) {
    let Some(i) = text.rfind(is_separator) else {
        return if text.is_empty() {
            (base_text, None)
        } else {
            (base_text, Some(text))
        };
    };
    let name = &text[i + 1..];
    let before = &text[..i];
    let folder = if before.is_empty() || before.ends_with(':') || before.ends_with(is_separator) {
        &text[..=i]
    } else {
        before
    };
    (folder, (!name.is_empty()).then_some(name))
}

fn policy_label(p: Policy) -> &'static str {
    match p {
        Policy::Ask => "묻기",
        Policy::Overwrite => "덮어쓰기",
        Policy::Skip => "건너뛰기",
        Policy::Rename => "이름 바꿔 저장",
    }
}

/// Enter runs (also from the path field), Esc or a click outside cancels.
/// Under the target field: whether the folder is missing (made on run) or
/// not a folder (run blocked), from the app's background check.
pub fn confirm_ui(ctx: &egui::Context, c: &mut Confirm, pal: &Palette) -> Outcome {
    let field_id = Id::new(CONFIRM_FIELD);
    let mut outcome = Outcome::Open;
    let modal = egui::Modal::new(Id::new("confirm-dialog")).show(ctx, |ui| {
        buttons::dialog_width(ui, 420.0);
        ui.heading(tasks::verb(c.kind));
        ui.label(c.what());
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut c.kind, Kind::Copy, "복사");
            ui.selectable_value(&mut c.kind, Kind::Move, "이동");
        });
        ui.label(if c.single.is_some() {
            "대상 (폴더와 이름)"
        } else {
            "대상 폴더"
        });
        // Taken before the field sees it (a single-line field would drop
        // the focus), decided after it: text typed in this same frame
        // must be checked before it runs.
        let enter = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let not_folder = c.shown == Some(Dest::NotFolder);
        let mut field = egui::TextEdit::singleline(&mut c.target)
            .id(field_id)
            .desired_width(f32::INFINITY);
        if not_folder {
            field = field.text_color(pal.error_fg);
        }
        let output = field.show(ui);
        if std::mem::take(&mut c.just_opened) {
            let (start, end) = c.first_selection();
            path_bar::focus_select(ui.ctx(), &output, field_id, start, end);
        }
        if enter && c.request_run(c.run_focused) {
            outcome = Outcome::Run;
        }
        let missing = match &c.shown {
            Some(Dest::Missing { first }) => Some(first),
            _ => None,
        };
        let new_name = c.new_name();
        match missing {
            _ if new_name.is_err() => ui.label(
                RichText::new(new_name.clone().err().unwrap_or_default()).color(pal.error_fg),
            ),
            Some(first) => ui.label(
                RichText::new(format!(
                    "새 폴더를 만듭니다: {}",
                    name::display(first.as_os_str())
                ))
                .color(pal.weak_fg),
            ),
            None if not_folder => {
                ui.label(RichText::new("대상이 폴더가 아닙니다").color(pal.error_fg))
            }
            None if c.waiting() => ui.label(RichText::new("대상 폴더 확인 중…").color(pal.weak_fg)),
            None => match &new_name {
                Ok(Some(n)) => ui.label(
                    RichText::new(format!("새 이름: {}", name::display(n))).color(pal.weak_fg),
                ),
                _ => ui.label(" "),
            },
        };
        let run_label = match (missing.is_some(), c.kind) {
            (true, Kind::Copy) => "만들고 복사",
            (true, Kind::Move) => "만들고 이동",
            (false, kind) => tasks::verb(kind),
        };
        ui.horizontal(|ui| {
            ui.label("같은 이름이 있으면");
            egui::ComboBox::from_id_salt("confirm-policy")
                .selected_text(policy_label(c.policy))
                .show_ui(ui, |ui| {
                    for p in [Policy::Ask, Policy::Overwrite, Policy::Skip, Policy::Rename] {
                        ui.selectable_value(&mut c.policy, p, policy_label(p));
                    }
                });
        });
        buttons::footer(ui, |ui| {
            if buttons::button(ui, "취소", B::Secondary, pal).clicked() {
                outcome = Outcome::Cancel;
            }
            let run = buttons::button_enabled(ui, run_label, B::Primary, !c.blocked(), pal);
            if std::mem::take(&mut c.focus_run) {
                run.request_focus();
            }
            if run.clicked() && c.request_run(true) {
                outcome = Outcome::Run;
            }
            c.run_focused = run.has_focus();
        });
    });
    if outcome == Outcome::Open && modal.should_close() {
        outcome = Outcome::Cancel;
    }
    outcome
}

/// `F7`: name of the new folder.
#[derive(Debug, Clone)]
pub struct NewFolder {
    pub pane: usize,
    pub text: String,
    pub just_opened: bool,
}

impl NewFolder {
    /// `folder`: the name of the folder under the cursor, to start from. A
    /// name that is not text is not used (its lossy form is another name).
    pub fn new(pane: usize, folder: Option<&std::ffi::OsStr>) -> Self {
        let folder = folder.filter(|n| n.to_str().is_some());
        Self {
            pane,
            text: folder.map_or_else(|| "새 폴더".into(), name::display),
            just_opened: true,
        }
    }

    pub fn problem(&self) -> Option<String> {
        check_name(std::ffi::OsStr::new(&self.text))
            .err()
            .map(tasks::name_problem)
    }
}

pub fn new_folder_ui(ctx: &egui::Context, d: &mut NewFolder, pal: &Palette) -> Outcome {
    let field_id = Id::new(NEW_FOLDER_FIELD);
    let mut outcome = Outcome::Open;
    let problem = d.problem();
    let modal = egui::Modal::new(Id::new("new-folder-dialog")).show(ctx, |ui| {
        buttons::dialog_width(ui, 320.0);
        ui.heading("새 폴더");
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) && problem.is_none() {
            outcome = Outcome::Run;
        }
        let output = egui::TextEdit::singleline(&mut d.text)
            .id(field_id)
            .desired_width(f32::INFINITY)
            .show(ui);
        if std::mem::take(&mut d.just_opened) {
            path_bar::focus_select_all(ui.ctx(), &output, field_id, &d.text);
        }
        match &problem {
            Some(p) => ui.label(RichText::new(p).color(pal.error_fg)),
            None => ui.label(" "),
        };
        buttons::footer(ui, |ui| {
            if buttons::button(ui, "취소", B::Secondary, pal).clicked() {
                outcome = Outcome::Cancel;
            }
            if buttons::button_enabled(ui, "만들기", B::Primary, problem.is_none(), pal).clicked()
            {
                outcome = Outcome::Run;
            }
        });
    });
    if outcome == Outcome::Open && modal.should_close() {
        outcome = Outcome::Cancel;
    }
    outcome
}

/// "report.pdf" for one item, "3개 항목" for more.
fn what(sources: &[PathBuf]) -> String {
    match sources {
        [one] => one.file_name().map(name::display).unwrap_or_default(),
        many => format!("{}개 항목", many.len()),
    }
}

/// `F8`/`Delete` or `Shift+Delete`: what goes, before it starts.
#[derive(Debug, Clone)]
pub struct DeleteConfirm {
    pub mode: Mode,
    pub sources: Vec<PathBuf>,
    /// Per source (same order): a folder.
    pub is_dir: Vec<bool>,
    /// Bytes of the files among the sources (folders not counted).
    pub files_size: u64,
    pub stamp: Option<PaneStamp>,
    pub just_opened: bool,
}

/// "폴더 1개, 파일 2개 (12 KB)": the size is that of the files only, and
/// left out when there are no files.
fn delete_summary(is_dir: &[bool], files_size: u64) -> String {
    let folders = is_dir.iter().filter(|&&d| d).count();
    let files = is_dir.len() - folders;
    let size = format::size(files_size, platform::SIZE_UNIT_BASE);
    match (folders, files) {
        (0, f) => format!("파일 {f}개 ({size})"),
        (d, 0) => format!("폴더 {d}개"),
        (d, f) => format!("폴더 {d}개, 파일 {f}개 (파일 {size})"),
    }
}

/// The question at the top: the name for one item, the count for more.
fn delete_question(sources: &[PathBuf], forever: bool) -> String {
    // "항목" ends in a consonant: "을"; a file name may end in either.
    let what = match sources {
        [one] => format!(
            "\"{}\"을(를)",
            one.file_name().map(name::display).unwrap_or_default()
        ),
        many => format!("선택한 {}개 항목을", many.len()),
    };
    if forever {
        format!("{what} 영구 삭제할까요?")
    } else {
        format!("{what} 휴지통으로 보낼까요?")
    }
}

/// Trash: the trash button has the focus (Enter). Permanent: a framed
/// warning, a red delete button, and the cancel button has the focus, so
/// Enter keeps the files. Both list what goes (up to
/// [`MAX_NAMES_SHOWN`] names, folders ending in a separator) and where.
pub fn delete_ui(ctx: &egui::Context, d: &mut DeleteConfirm, pal: &Palette) -> Outcome {
    let mut outcome = Outcome::Open;
    let first = std::mem::take(&mut d.just_opened);
    let modal = egui::Modal::new(Id::new("delete-dialog")).show(ctx, |ui| {
        buttons::dialog_width(ui, 440.0);
        let forever = d.mode == Mode::Permanent;
        if forever {
            ui.heading(RichText::new("영구 삭제").color(pal.error_fg).strong());
            ui.add_space(theme::SPACE_XS);
            // First thing under the title: what makes this one different.
            egui::Frame::new()
                .fill(theme::DANGER_FILL)
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "휴지통을 거치지 않고 바로 지웁니다. 되돌릴 수 없습니다.",
                            )
                            .color(egui::Color32::WHITE)
                            .strong(),
                        )
                        .wrap(),
                    );
                });
        } else {
            ui.heading("휴지통으로 이동");
        }
        ui.add_space(theme::SPACE_S);
        ui.add(
            egui::Label::new(RichText::new(delete_question(&d.sources, forever)).strong()).wrap(),
        );
        ui.label(RichText::new(delete_summary(&d.is_dir, d.files_size)).color(pal.weak_fg));
        let one_folder = platform::shell::same_folder(&d.sources);
        ui.add_space(4.0);
        egui::Frame::new()
            .fill(pal.list_bg)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(4)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let sep = std::path::MAIN_SEPARATOR;
                for (i, p) in d.sources.iter().take(MAX_NAMES_SHOWN).enumerate() {
                    // Items from several folders (a search result list):
                    // whole paths, so two `x.log` are told apart.
                    let mut shown = if one_folder {
                        p.file_name().map(name::display).unwrap_or_default()
                    } else {
                        name::display(p.as_os_str())
                    };
                    if d.is_dir.get(i).copied().unwrap_or(false) {
                        shown.push(sep);
                    }
                    // One tooltip (the whole path), not also the
                    // elided label's own one.
                    ui.add(
                        egui::Label::new(shown)
                            .truncate()
                            .show_tooltip_when_elided(false),
                    )
                    .on_hover_text(name::display(p.as_os_str()));
                }
                let rest = d.sources.len().saturating_sub(MAX_NAMES_SHOWN);
                if rest > 0 {
                    ui.label(RichText::new(format!("외 {rest}개")).color(pal.weak_fg));
                }
            });
        let parent = d.sources.first().and_then(|p| p.parent());
        if !one_folder {
            ui.label(RichText::new("위치: 여러 폴더").color(pal.weak_fg));
        } else if let Some(parent) = parent {
            let at = name::display(parent.as_os_str());
            ui.add(
                egui::Label::new(RichText::new(format!("위치: {at}")).color(pal.weak_fg))
                    .truncate()
                    .show_tooltip_when_elided(false),
            )
            .on_hover_text(at);
        }
        buttons::footer(ui, |ui| {
            let cancel = buttons::button(ui, "취소 (N)", B::Secondary, pal);
            let run = if forever {
                buttons::button(ui, "영구 삭제 (Y)", B::Danger, pal)
            } else {
                buttons::button(ui, "휴지통으로 이동 (Y)", B::Primary, pal)
            };
            if first {
                if forever {
                    cancel.request_focus();
                } else {
                    run.request_focus();
                }
            }
            if run.clicked() {
                outcome = Outcome::Run;
            }
            if cancel.clicked() {
                outcome = Outcome::Cancel;
            }
        });
    });
    // `Y`/`N` answer (also a Korean keyboard's `ㅛ`/`ㅜ`), in both dialogs.
    // Not on the frame it opened: the key that opened it is not an answer.
    if outcome == Outcome::Open && !first {
        match ctx.input(|i| yes_no(&i.events)) {
            Some(true) => outcome = Outcome::Run,
            Some(false) => outcome = Outcome::Cancel,
            None => {}
        }
    }
    if outcome == Outcome::Open && modal.should_close() {
        outcome = Outcome::Cancel;
    }
    outcome
}

/// A `Y` (yes) or `N` (no) key press without modifiers among `events`.
/// Key events only: each carries the modifiers held when it came, also
/// when keys arrive in one burst (E2E deletekeys retest: a typed letter
/// has none of its own, and `Shift+Y` types `Y`). A Korean layout's
/// `ㅛ`/`ㅜ` keys come as `Y`/`N` too: egui-winit falls back to the
/// physical key for layouts without Latin letters.
fn yes_no(events: &[egui::Event]) -> Option<bool> {
    events.iter().find_map(|e| match e {
        egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } if !modifiers.any() => match key {
            egui::Key::Y => Some(true),
            egui::Key::N => Some(false),
            _ => None,
        },
        _ => None,
    })
}

/// "Close the locked tab?" for a fixed-locked tab.
#[derive(Debug, Clone)]
pub struct CloseTabAsk {
    pub pane: usize,
    /// Tab id (it may move while the question is open).
    pub tab: u64,
    pub title: String,
    pub just_opened: bool,
}

/// The close button has the focus: Enter closes (the user asked to).
pub fn close_tab_ui(ctx: &egui::Context, a: &mut CloseTabAsk, pal: &Palette) -> Outcome {
    let mut outcome = Outcome::Open;
    let first = std::mem::take(&mut a.just_opened);
    let modal = egui::Modal::new(Id::new("close-tab-dialog")).show(ctx, |ui| {
        buttons::dialog_width(ui, 320.0);
        ui.heading("잠긴 탭을 닫을까요?");
        ui.label(&a.title);
        buttons::footer(ui, |ui| {
            let cancel = buttons::button(ui, "취소", B::Secondary, pal);
            let run = buttons::button(ui, "닫기", B::Primary, pal);
            if first {
                run.request_focus();
            }
            if run.clicked() {
                outcome = Outcome::Run;
            }
            if cancel.clicked() {
                outcome = Outcome::Cancel;
            }
        });
    });
    if outcome == Outcome::Open && modal.should_close() {
        outcome = Outcome::Cancel;
    }
    outcome
}

/// Tab menu "이름 바꾸기/잠금…": a name and a lock for the tab (Total
/// Commander locks a tab it renames).
#[derive(Debug, Clone)]
pub struct RenameLockAsk {
    pub pane: usize,
    /// Tab id (it may move while the dialog is open).
    pub tab: u64,
    pub text: String,
    /// `Fixed` or `Free`.
    pub lock: LockKind,
    pub just_opened: bool,
}

/// `Enter` applies. An empty name goes back to the folder name.
pub fn rename_lock_ui(ctx: &egui::Context, a: &mut RenameLockAsk, pal: &Palette) -> Outcome {
    let field_id = Id::new(TAB_NAME_FIELD);
    let mut outcome = Outcome::Open;
    let modal = egui::Modal::new(Id::new("rename-lock-dialog")).show(ctx, |ui| {
        buttons::dialog_width(ui, 340.0);
        ui.heading("탭 이름 바꾸기/잠금");
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            outcome = Outcome::Run;
        }
        ui.label("탭 이름");
        let output = egui::TextEdit::singleline(&mut a.text)
            .id(field_id)
            .desired_width(f32::INFINITY)
            .show(ui);
        if std::mem::take(&mut a.just_opened) {
            path_bar::focus_select_all(ui.ctx(), &output, field_id, &a.text);
        }
        ui.label(RichText::new("비우면 폴더 이름으로 돌아갑니다.").color(pal.weak_fg));
        ui.add_space(4.0);
        ui.radio_value(&mut a.lock, LockKind::Fixed, "잠금 (다른 폴더는 새 탭으로)");
        ui.radio_value(&mut a.lock, LockKind::Free, "잠금 (경로 변경 허용)");
        buttons::footer(ui, |ui| {
            if buttons::button(ui, "취소", B::Secondary, pal).clicked() {
                outcome = Outcome::Cancel;
            }
            if buttons::button(ui, "확인", B::Primary, pal).clicked() {
                outcome = Outcome::Run;
            }
        });
    });
    if outcome == Outcome::Open && modal.should_close() {
        outcome = Outcome::Cancel;
    }
    outcome
}

/// `F4` on many files: start the apps?
#[derive(Debug, Clone)]
pub struct ExternalAsk {
    pub launches: Vec<Launch>,
    pub files: usize,
    pub just_opened: bool,
}

/// The open button has the focus: Enter opens (the user pressed `F4`).
pub fn external_ui(ctx: &egui::Context, a: &mut ExternalAsk, pal: &Palette) -> Outcome {
    let mut outcome = Outcome::Open;
    let first = std::mem::take(&mut a.just_opened);
    let defaults = a
        .launches
        .iter()
        .filter(|l| matches!(l, Launch::Default(_)))
        .count();
    let modal = egui::Modal::new(Id::new("external-dialog")).show(ctx, |ui| {
        buttons::dialog_width(ui, 360.0);
        ui.heading("여러 파일을 열까요?");
        ui.label(format!("파일 {}개를 외부 앱으로 엽니다.", a.files));
        if defaults > 0 {
            ui.label(format!(
                "기본 앱으로 여는 파일 {defaults}개는 하나씩 따로 열립니다."
            ));
        }
        buttons::footer(ui, |ui| {
            let cancel = buttons::button(ui, "취소", B::Secondary, pal);
            let run = buttons::button(ui, "열기", B::Primary, pal);
            if first {
                run.request_focus();
            }
            if run.clicked() {
                outcome = Outcome::Run;
            }
            if cancel.clicked() {
                outcome = Outcome::Cancel;
            }
        });
    });
    if outcome == Outcome::Open && modal.should_close() {
        outcome = Outcome::Cancel;
    }
    outcome
}

/// ⚙ "설정 가져오기…": replace the preferences with this file's?
#[derive(Debug, Clone)]
pub struct ImportAsk {
    pub file: PathBuf,
    pub import: crate::config::Import,
    /// Settings are written: `false` without a config folder, the import
    /// then lasts for this run.
    pub saved: bool,
    /// Where the current file is copied first (when there is one).
    pub backup: Option<PathBuf>,
    pub just_opened: bool,
}

/// The import button has the focus: the user just picked the file.
pub fn import_ui(ctx: &egui::Context, a: &mut ImportAsk, pal: &Palette) -> Outcome {
    let mut outcome = Outcome::Open;
    let first = std::mem::take(&mut a.just_opened);
    let modal = egui::Modal::new(Id::new("import-dialog")).show(ctx, |ui| {
        buttons::dialog_width(ui, 420.0);
        ui.heading("설정을 가져올까요?");
        let shown = a.file.file_name().map(name::display).unwrap_or_default();
        ui.label(RichText::new(shown).strong());
        ui.label(
            "테마, 숨김 파일, 사이드바, 컬럼 폭, 배율, 즐겨찾기, 멀티 rename 프리셋 같은 \
             환경 설정을 이 파일 내용으로 바꿉니다. 파일에 없는 항목은 기본값이 됩니다.",
        );
        ui.label(
            RichText::new("창 위치, 열린 폴더와 탭, 이동 기록, F4 앱 설정은 그대로 둡니다.")
                .color(pal.weak_fg),
        );
        if !a.saved {
            ui.label(
                RichText::new("설정 폴더가 없어 이번 실행에만 적용됩니다.").color(pal.warn_fg),
            );
        } else if let Some(b) = &a.backup {
            let shown = b.file_name().map(name::display).unwrap_or_default();
            ui.label(format!("지금 설정 파일은 {shown}(으)로 백업합니다."));
        }
        let im = &a.import;
        if im.newer_version {
            ui.label(
                RichText::new("새 버전 앱에서 만든 파일입니다. 아는 항목만 가져옵니다.")
                    .color(pal.warn_fg),
            );
        }
        if !im.invalid_keys.is_empty() {
            ui.label(
                RichText::new(format!(
                    "형식이 잘못되어 기본값으로 둘 항목: {}",
                    im.invalid_keys.join(", ")
                ))
                .color(pal.warn_fg),
            );
        }
        if !im.unknown_keys.is_empty() {
            ui.label(
                RichText::new(format!(
                    "알 수 없어 무시할 항목: {}",
                    im.unknown_keys.join(", ")
                ))
                .color(pal.warn_fg),
            );
        }
        buttons::footer(ui, |ui| {
            let cancel = buttons::button(ui, "취소", B::Secondary, pal);
            let run = buttons::button(ui, "가져오기", B::Primary, pal);
            if first {
                run.request_focus();
            }
            if run.clicked() {
                outcome = Outcome::Run;
            }
            if cancel.clicked() {
                outcome = Outcome::Cancel;
            }
        });
    });
    if outcome == Outcome::Open && modal.should_close() {
        outcome = Outcome::Cancel;
    }
    outcome
}

/// Items a trash job could not put in the trash (network drive, some
/// USB disks, too long paths): delete them for good?
#[derive(Debug, Clone)]
pub struct TrashFailed {
    pub paths: Vec<PathBuf>,
    /// The trash jobs these came from (their failure lists go away when
    /// the items are deleted for good).
    pub jobs: Vec<JobId>,
    pub stamp: Option<PaneStamp>,
    pub just_opened: bool,
}

/// Names listed at most in [`trash_failed_ui`] and [`delete_ui`]; the
/// rest are counted.
const MAX_NAMES_SHOWN: usize = 8;

/// The keep button has the focus: Enter keeps the files.
pub fn trash_failed_ui(ctx: &egui::Context, t: &mut TrashFailed, pal: &Palette) -> Outcome {
    let mut outcome = Outcome::Open;
    let first = std::mem::take(&mut t.just_opened);
    let modal = egui::Modal::new(Id::new("trash-failed-dialog")).show(ctx, |ui| {
        buttons::dialog_width(ui, 420.0);
        ui.heading("휴지통으로 보낼 수 없는 항목");
        ui.label(format!(
            "{}개 항목은 휴지통에 넣을 수 없습니다(네트워크 드라이브, 일부 USB 디스크, 너무 긴 경로 등).",
            t.paths.len()
        ));
        for p in t.paths.iter().take(MAX_NAMES_SHOWN) {
            let shown = p.file_name().map(name::display).unwrap_or_default();
            ui.label(format!("• {shown}"))
                .on_hover_text(name::display(p.as_os_str()));
        }
        let rest = t.paths.len().saturating_sub(MAX_NAMES_SHOWN);
        if rest > 0 {
            ui.label(RichText::new(format!("외 {rest}개")).color(pal.weak_fg));
        }
        ui.label(RichText::new("영구 삭제하면 되돌릴 수 없습니다.").color(pal.error_fg));
        buttons::footer(ui, |ui| {
            let keep = buttons::button(ui, "그대로 두기", B::Secondary, pal);
            let run = buttons::button(ui, "영구 삭제", B::Danger, pal);
            if first {
                keep.request_focus();
            }
            if run.clicked() {
                outcome = Outcome::Run;
            }
            if keep.clicked() {
                outcome = Outcome::Cancel;
            }
        });
    });
    if outcome == Outcome::Open && modal.should_close() {
        outcome = Outcome::Cancel;
    }
    outcome
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictOutcome {
    Answer(Choice),
    /// Esc or a click outside: hide; the job keeps waiting.
    Hide,
}

/// A name clash in a running job. Default (Enter) = skip.
pub fn conflict_ui(
    ctx: &egui::Context,
    c: &Conflict,
    apply_to_rest: &mut bool,
    pal: &Palette,
) -> Option<ConflictOutcome> {
    let mut outcome = None;
    let modal = egui::Modal::new(Id::new("conflict-dialog")).show(ctx, |ui| {
        buttons::dialog_width(ui, 480.0);
        ui.heading("같은 이름이 이미 있습니다");
        let shown = c.target.file_name().map(name::display).unwrap_or_default();
        ui.label(RichText::new(shown).strong());
        ui.add(
            egui::Label::new(RichText::new(name::display(c.target.as_os_str())).color(pal.weak_fg))
                .truncate(),
        );
        ui.add_space(theme::SPACE_S);
        let newer = newer_side(c.source_info, c.target_info);
        ui.columns(2, |cols| {
            info_card(
                &mut cols[0],
                "새 항목 (원본)",
                c.source_info,
                c.source_is_dir,
                newer == Some(Side::Source),
                pal,
            );
            info_card(
                &mut cols[1],
                "기존 항목 (대상)",
                c.target_info,
                c.target_is_dir,
                newer == Some(Side::Target),
                pal,
            );
        });
        if !c.can_overwrite() {
            ui.label(RichText::new("폴더와 파일은 서로 덮어쓸 수 없습니다").color(pal.weak_fg));
        }
        ui.add_space(theme::SPACE_XS);
        ui.checkbox(apply_to_rest, "남은 충돌에도 모두 적용");
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            outcome = Some(ConflictOutcome::Answer(Choice::Skip));
        }
        // Right to left: 작업 취소 | 건너뛰기 (Enter, primary) | 이름 바꿔
        // 저장 | 덮어쓰기 (danger, leftmost: away from the default).
        buttons::footer(ui, |ui| {
            if buttons::button(ui, "작업 취소", B::Secondary, pal).clicked() {
                outcome = Some(ConflictOutcome::Answer(Choice::Cancel));
            }
            if buttons::button(ui, "건너뛰기", B::Primary, pal)
                .on_hover_text("Enter")
                .clicked()
            {
                outcome = Some(ConflictOutcome::Answer(Choice::Skip));
            }
            if buttons::button(ui, "이름 바꿔 저장", B::Secondary, pal).clicked() {
                outcome = Some(ConflictOutcome::Answer(Choice::Rename));
            }
            if buttons::button_enabled(ui, "덮어쓰기", B::Danger, c.can_overwrite(), pal).clicked()
            {
                outcome = Some(ConflictOutcome::Answer(Choice::Overwrite));
            }
        });
    });
    if outcome.is_none() && modal.should_close() {
        outcome = Some(ConflictOutcome::Hide);
    }
    outcome
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Source,
    Target,
}

/// Which of the two was modified later; `None` when equal or unknown.
fn newer_side(source: FileInfo, target: FileInfo) -> Option<Side> {
    match (source.modified, target.modified) {
        (Some(s), Some(t)) if s > t => Some(Side::Source),
        (Some(s), Some(t)) if t > s => Some(Side::Target),
        _ => None,
    }
}

/// One side of a name clash: title, size, modified, and "더 최근" on the
/// later one (text, not only color).
fn info_card(
    ui: &mut egui::Ui,
    title: &str,
    info: FileInfo,
    is_dir: bool,
    newer: bool,
    pal: &Palette,
) {
    let stroke = if newer {
        egui::Stroke::new(1.5_f32, pal.active_border)
    } else {
        egui::Stroke::new(1.0_f32, pal.pane_border)
    };
    egui::Frame::new()
        .fill(pal.band_bg)
        .stroke(stroke)
        .corner_radius(6)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).color(pal.weak_fg));
                if newer {
                    ui.label(RichText::new("더 최근").color(pal.active_border).strong());
                }
            });
            let size = match (is_dir, info.size) {
                (true, _) => "<DIR>".to_string(),
                (false, Some(s)) => format::size(s, platform::SIZE_UNIT_BASE),
                (false, None) => "-".to_string(),
            };
            ui.label(RichText::new(size).strong());
            ui.label(
                info.modified
                    .map(format::modified)
                    .unwrap_or_else(|| "-".into()),
            );
        });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelAction {
    Cancel(JobId),
    Dismiss(JobId),
    OpenConflict,
    Hide,
}

/// Failures listed per finished task at most; the rest are counted.
const MAX_FAILURES_SHOWN: usize = 50;

/// The jobs window's content ([`super::jobs_window`]): one block per job,
/// scrolling in the window. A job's title row, with its buttons, stays at
/// the top while the job's failures scroll under it. Also returns the
/// height all of it takes unscrolled.
pub fn job_list(ui: &mut egui::Ui, tasks: &Tasks, pal: &Palette) -> (Vec<PanelAction>, f32) {
    let mut actions = Vec::new();
    let top = ui.available_rect_before_wrap().top();
    let spacing = ui.spacing();
    let head_height = (ui.text_style_height(&egui::TextStyle::Button)
        + 2.0 * spacing.button_padding.y)
        .max(spacing.interact_size.y);
    let shown = egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (i, task) in tasks.list.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                let size = egui::vec2(ui.available_width(), head_height);
                let (_, place) = ui.allocate_space(size);
                let body = ui.scope(|ui| {
                    // Not under the title row (nor its tooltips there).
                    let mut clip = ui.clip_rect();
                    clip.min.y = clip.min.y.max(top + head_height);
                    ui.set_clip_rect(clip);
                    job_body(ui, task, pal);
                });
                // Scrolled past the top: held there, until the job's end
                // pushes it out.
                let y = top
                    .min(body.response.rect.bottom() - head_height)
                    .max(place.top());
                let head = egui::UiBuilder::new()
                    .id_salt(("job-title", task.id))
                    .max_rect(place.translate(egui::vec2(0.0, y - place.top())))
                    .layout(egui::Layout::right_to_left(egui::Align::Center));
                job_title(&mut ui.new_child(head), task, pal, &mut actions);
            }
        });
    (actions, shown.content_size.y)
}

/// Buttons at the right, the title in the room they leave.
fn job_title(ui: &mut egui::Ui, task: &tasks::Task, pal: &Palette, actions: &mut Vec<PanelAction>) {
    if task.report.is_some() {
        if ui.small_button("닫기").clicked() {
            actions.push(PanelAction::Dismiss(task.id));
        }
    } else if !task.cancelling && ui.small_button("취소").clicked() {
        actions.push(PanelAction::Cancel(task.id));
    }
    if task.ask.is_some()
        && ui
            .button(RichText::new("확인 필요").color(pal.warn_fg).strong())
            .clicked()
    {
        actions.push(PanelAction::OpenConflict);
    }
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.add(egui::Label::new(task.title()).truncate());
    });
}

/// Height of a job's progress bar: just enough for its small text.
const BAR_HEIGHT: f32 = 16.0;

/// Progress, or what failed.
fn job_body(ui: &mut egui::Ui, task: &tasks::Task, pal: &Palette) {
    match &task.report {
        None => {
            let p = &task.progress;
            let text = if task.cancelling {
                "취소하는 중…".to_string()
            } else if !task.started {
                "대기 중".to_string()
            } else if p.scanning {
                format!("항목 세는 중… {}개", p.total_items)
            } else {
                p.current.file_name().map(name::display).unwrap_or_default()
            };
            let pct = task.fraction() * 100.0;
            let text = RichText::new(format!("{pct:.0}%  {text}")).small();
            let bar = egui::ProgressBar::new(task.fraction()).desired_height(BAR_HEIGHT);
            ui.add(bar.text(text));
        }
        Some(report) => {
            ui.label(RichText::new(format!("실패 {}개", report.failed.len())).color(pal.error_fg));
            for f in report.failed.iter().take(MAX_FAILURES_SHOWN) {
                let what = f
                    .path
                    .file_name()
                    .map(name::display)
                    .unwrap_or_else(|| name::display(f.path.as_os_str()));
                ui.label(format!("{what} — {}", tasks::describe(&f.error)))
                    .on_hover_text(name::display(f.path.as_os_str()));
            }
            let rest = report.failed.len().saturating_sub(MAX_FAILURES_SHOWN);
            if rest > 0 {
                ui.label(RichText::new(format!("외 {rest}개")).color(pal.weak_fg));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `ui` for one frame; the texts it drew that are at least partly
    /// visible, with the visible part's place and whether that is all.
    fn texts(
        ctx: &egui::Context,
        screen: egui::Vec2,
        events: Vec<egui::Event>,
        ui: impl FnMut(&egui::Context),
    ) -> Vec<(String, egui::Rect, bool)> {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, screen);
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let out = ctx.run(input, ui);
        let shown = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => {
                let rect = t.visual_bounding_rect();
                let clip = s.clip_rect.intersect(screen);
                let text = t.galley.text().to_string();
                (rect.is_positive() && clip.intersects(rect)).then(|| {
                    // Half a point: glyph edges are rounded to pixels.
                    let whole = clip.expand(0.5).contains_rect(rect);
                    (text, rect.intersect(clip), whole)
                })
            }
            _ => None,
        });
        shown.collect()
    }

    fn styled() -> egui::Context {
        let ctx = egui::Context::default();
        super::super::fonts::install(&ctx);
        theme::install_style(&ctx, Default::default());
        ctx
    }

    /// A window narrower than the dialogs shows them whole (E2E T7: the
    /// trash question was cut off at both sides at 380).
    #[test]
    fn dialogs_fit_a_narrow_window() {
        let pal = Palette::of(false, Default::default());
        let path = || PathBuf::from("/a/휴지통에 못 가는 아주 긴 이름의 파일.txt");
        let mut trash = TrashFailed {
            paths: vec![path(); 10],
            jobs: Vec::new(),
            stamp: None,
            just_opened: true,
        };
        let mut confirm = confirm();
        let mut folder = NewFolder::new(0, None);
        let conflict = Conflict {
            source: path(),
            target: path(),
            source_is_dir: false,
            target_is_dir: false,
            source_info: Default::default(),
            target_info: Default::default(),
        };
        let mut rest = false;
        type Show<'a> = Box<dyn FnMut(&egui::Context) + 'a>;
        let dialogs: [(&str, &str, Show); 4] = [
            (
                "영구 삭제",
                "그대로 두기",
                Box::new(|c| {
                    trash_failed_ui(c, &mut trash, &pal);
                }),
            ),
            (
                "대상 (폴더와 이름)",
                "취소",
                Box::new(|c| {
                    confirm_ui(c, &mut confirm, &pal);
                }),
            ),
            (
                "만들기",
                "취소",
                Box::new(|c| {
                    new_folder_ui(c, &mut folder, &pal);
                }),
            ),
            (
                "덮어쓰기",
                "작업 취소",
                Box::new(|c| {
                    conflict_ui(c, &conflict, &mut rest, &pal);
                }),
            ),
        ];
        for (one, other, mut show) in dialogs {
            let ctx = styled();
            let mut shown = Vec::new();
            for _ in 0..4 {
                shown = texts(&ctx, egui::vec2(380.0, 700.0), Vec::new(), &mut show);
            }
            for label in [one, other] {
                assert!(shown.iter().any(|(t, ..)| t == label), "no {label}");
            }
            for (text, rect, whole) in &shown {
                assert!(whole, "{one}: {text} {rect:?}");
            }
        }
    }

    fn failed_job(id: JobId, failures: usize) -> tasks::Task {
        let failed = (0..failures).map(|i| crate::filesystem::ops::transfer::Failure {
            path: format!("/s/{id}-{i}.txt").into(),
            error: crate::filesystem::ops::OpError::AlreadyExists,
        });
        tasks::Task {
            id,
            kind: tasks::TaskKind::Copy,
            count: failures,
            dest: Some(format!("/대상/{}", "긴 폴더 이름/".repeat(20)).into()),
            stamp: None,
            started: true,
            progress: Default::default(),
            ask: None,
            cancelling: false,
            report: Some(crate::filesystem::ops::transfer::Report {
                failed: failed.collect(),
                ..Default::default()
            }),
        }
    }

    /// Wherever the list is scrolled, the job at the top shows its title
    /// row, nothing is drawn under a title row, and its button works.
    /// Windows E2E Q3: `닫기` scrolled away with a long list.
    #[test]
    fn job_title_stays_while_its_failures_scroll() {
        let pal = Palette::of(false, Default::default());
        let ctx = styled();
        let mut tasks = Tasks::default();
        tasks.add(failed_job(1, 30));
        tasks.add(failed_job(2, 30));
        let screen = egui::vec2(460.0, 260.0);
        let mut actions = Vec::new();
        let mut run = |events| {
            actions.clear();
            let shown = texts(&ctx, screen, events, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    actions.extend(job_list(ui, &tasks, &pal).0);
                });
            });
            (shown, actions.clone())
        };
        let click = |at: egui::Pos2, pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let middle = egui::pos2(200.0, 130.0);
        run(vec![egui::Event::PointerMoved(middle)]);
        let mut dismissed = Vec::new();
        for _ in 0..120 {
            run(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -15.0),
                modifiers: Modifiers::NONE,
            }]);
            let (shown, _) = run(Vec::new());
            let close: Vec<_> = shown.iter().filter(|(t, ..)| t == "닫기").collect();
            assert!(!close.is_empty(), "no button: {shown:?}");
            for (_, button, _) in &close {
                for (text, rect, _) in shown.iter().filter(|(t, ..)| t.contains(" — ")) {
                    let apart = rect.top() >= button.bottom() || rect.bottom() <= button.top();
                    assert!(apart, "{text} under a title row: {rect:?} {button:?}");
                }
            }
            // Between two jobs the first title is being pushed out.
            let Some((_, button, _)) = close.iter().find(|(.., whole)| *whole) else {
                continue;
            };
            let at = button.center();
            run(vec![egui::Event::PointerMoved(at), click(at, true)]);
            let (_, done) = run(vec![click(at, false)]);
            assert_eq!(done.len(), 1, "{done:?}");
            if dismissed.last() != done.first() {
                dismissed.extend(done);
            }
            run(vec![egui::Event::PointerMoved(middle)]);
        }
        assert_eq!(
            dismissed,
            [PanelAction::Dismiss(1), PanelAction::Dismiss(2)],
            "scrolled through both jobs"
        );
    }

    #[test]
    fn new_folder_starts_from_the_folder_under_the_cursor() {
        let name = std::ffi::OsStr::new("2026-11");
        assert_eq!(NewFolder::new(0, Some(name)).text, "2026-11");
        assert_eq!(NewFolder::new(0, None).text, "새 폴더");
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let bad = std::ffi::OsStr::from_bytes(b"a\xff");
            assert_eq!(NewFolder::new(0, Some(bad)).text, "새 폴더");
        }
    }

    #[test]
    fn one_item_target_is_folder_and_name() {
        assert_eq!(split_target("/b/x.txt", "/b"), ("/b", Some("x.txt")));
        assert_eq!(split_target("/b/c/", "/b"), ("/b/c", None));
        assert_eq!(split_target("/x.txt", "/b"), ("/", Some("x.txt")));
        assert_eq!(split_target("/", "/b"), ("/", None));
        assert_eq!(split_target("y.txt", "/b"), ("/b", Some("y.txt")));
        assert_eq!(split_target("", "/b"), ("/b", None));
        assert_eq!(split_target("~/x", "/b"), ("~", Some("x")));
        #[cfg(windows)]
        {
            assert_eq!(
                split_target(r"C:\b\x.txt", r"C:\b"),
                (r"C:\b", Some("x.txt"))
            );
            assert_eq!(split_target(r"C:\x.txt", r"C:\b"), (r"C:\", Some("x.txt")));
            assert_eq!(
                split_target(r"\\s\share\x", r"C:\b"),
                (r"\\s\share", Some("x"))
            );
        }
        assert_eq!(
            join_target("/b", "x"),
            format!("/b{}x", std::path::MAIN_SEPARATOR)
        );
        assert_eq!(join_target("/", "x"), "/x");
    }

    #[test]
    fn one_item_confirm_name_and_selection() {
        let sep = std::path::MAIN_SEPARATOR;
        let mut c = Confirm::new(
            Kind::Copy,
            vec![PathBuf::from("/a/x.tar.gz")],
            None,
            "/b".into(),
        );
        assert_eq!(c.target, format!("/b{sep}x.tar.gz"));
        assert_eq!(c.folder_text(), "/b");
        assert_eq!(c.new_name(), Ok(None));
        // The name up to its extension.
        assert_eq!(c.first_selection(), (3, 8));
        c.is_dir = true;
        assert_eq!(c.first_selection(), (3, 11));
        c.target = "/b/y.txt".into();
        assert_eq!(c.new_name(), Ok(Some(OsString::from("y.txt"))));
        c.target = "/c/".into();
        assert_eq!((c.folder_text(), c.new_name()), ("/c", Ok(None)));
        // Not a name: refused, with the reason.
        c.target = "/b/..".into();
        assert!(c.new_name().is_err());
        assert!(!c.request_run(true));
        // Several sources: the folder alone, all selected.
        let c = Confirm::new(
            Kind::Move,
            vec![PathBuf::from("/a/x"), PathBuf::from("/a/y")],
            None,
            "/b".into(),
        );
        assert_eq!((c.target.as_str(), c.folder_text()), ("/b", "/b"));
        assert_eq!(c.first_selection(), (0, 2));
        assert_eq!(c.new_name(), Ok(None));
    }

    #[test]
    fn yes_no_only_bare_key_presses() {
        let key = |k, pressed, m| egui::Event::Key {
            key: k,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: m,
        };
        let none = egui::Modifiers::NONE;
        assert_eq!(yes_no(&[key(egui::Key::Y, true, none)]), Some(true));
        assert_eq!(yes_no(&[key(egui::Key::N, true, none)]), Some(false));
        assert_eq!(yes_no(&[key(egui::Key::A, true, none)]), None);
        assert_eq!(yes_no(&[key(egui::Key::Y, false, none)]), None, "release");
        assert_eq!(yes_no(&[]), None);
        for held in [
            egui::Modifiers::SHIFT,
            egui::Modifiers::ALT,
            egui::Modifiers::CTRL,
        ] {
            assert_eq!(yes_no(&[key(egui::Key::Y, true, held)]), None, "{held:?}");
        }
        // A burst: Shift down, Y (with Shift), its typed "Y", Shift up.
        let burst = [
            key(egui::Key::Y, true, egui::Modifiers::SHIFT),
            egui::Event::Text("Y".into()),
            key(egui::Key::Y, false, egui::Modifiers::SHIFT),
        ];
        assert_eq!(yes_no(&burst), None);
        // Typed letters alone never answer (the key event does).
        assert_eq!(yes_no(&[egui::Event::Text("y".into())]), None);
        assert_eq!(yes_no(&[egui::Event::Text("ㅛ".into())]), None);
    }

    #[test]
    fn newer_side_by_modified_time() {
        use std::time::{Duration, SystemTime};
        let at = |secs| FileInfo {
            size: Some(1),
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
        };
        let unknown = FileInfo {
            size: None,
            modified: None,
        };
        assert_eq!(newer_side(at(2), at(1)), Some(Side::Source));
        assert_eq!(newer_side(at(1), at(2)), Some(Side::Target));
        assert_eq!(newer_side(at(1), at(1)), None, "equal: neither");
        assert_eq!(newer_side(unknown, at(1)), None, "unknown: neither");
    }

    #[test]
    fn delete_texts() {
        let one = [PathBuf::from("/a/보고서.pdf")];
        assert_eq!(
            delete_question(&one, true),
            "\"보고서.pdf\"을(를) 영구 삭제할까요?"
        );
        let two = [PathBuf::from("/a/x"), PathBuf::from("/a/y")];
        assert_eq!(
            delete_question(&two, false),
            "선택한 2개 항목을 휴지통으로 보낼까요?"
        );
        assert_eq!(delete_summary(&[true], 0), "폴더 1개");
        assert!(delete_summary(&[false, false], 2048).starts_with("파일 2개 ("));
        assert!(delete_summary(&[true, false], 10).starts_with("폴더 1개, 파일 1개 (파일 "));
    }

    fn confirm() -> Confirm {
        Confirm::new(Kind::Copy, vec![PathBuf::from("/a/x")], None, "/b".into())
    }

    fn missing() -> Dest {
        Dest::Missing {
            first: PathBuf::from("/b/new"),
        }
    }

    /// One check per text, and one at a time: typing while a check runs
    /// starts the next only when it is done.
    #[test]
    fn checks_once_per_text_one_at_a_time() {
        let mut c = confirm();
        assert!(c.needs_check());
        c.start_check(1);
        assert!(!c.needs_check());
        c.target.push_str("/n");
        assert!(!c.needs_check(), "a check still runs");
        c.target.push_str("ew");
        assert!(!c.check_done(1, Dest::Folder));
        assert!(c.needs_check());
        c.start_check(2);
        assert!(!c.check_done(2, missing()));
        assert!(!c.needs_check());
        assert!(c.create());
    }

    /// `(dest, field Enter runs, run button runs, create)`.
    #[test]
    fn enter_after_check_runs_or_blocks() {
        for (dest, field, button, create) in [
            (Dest::Folder, true, true, false),
            (Dest::Unknown, true, true, false),
            (missing(), false, true, true),
            (Dest::NotFolder, false, false, false),
        ] {
            let mut c = confirm();
            c.start_check(1);
            assert!(!c.check_done(1, dest.clone()));
            assert_eq!(c.request_run(false), field, "{dest:?}");
            assert_eq!(c.focus_run, dest == missing(), "{dest:?}");
            assert_eq!(c.request_run(true), button, "{dest:?}");
            assert_eq!(c.create(), create, "{dest:?}");
        }
    }

    /// `Enter` before the result: a folder runs on arrival, a missing one
    /// stops (focus on the run button), the next `Enter` makes and runs.
    #[test]
    fn enter_before_check_waits() {
        let mut c = confirm();
        c.start_check(1);
        assert!(!c.request_run(false));
        assert!(c.check_done(1, Dest::Folder));

        let mut c = confirm();
        c.start_check(1);
        assert!(!c.request_run(false));
        assert!(!c.check_done(1, missing()));
        assert!(c.focus_run);
        assert!(c.request_run(true));
        assert!(c.create());

        let mut c = confirm();
        c.start_check(1);
        assert!(!c.request_run(false));
        assert!(!c.check_done(1, Dest::NotFolder));
        assert!(!c.request_run(false));
    }

    /// Typing after `Enter` makes the wait lapse (the `Enter` was for the
    /// old text); a result of another generation is ignored.
    #[test]
    fn typing_after_enter_drops_the_wait() {
        let mut c = confirm();
        c.start_check(1);
        assert!(!c.request_run(false));
        c.target.push('x');
        assert!(!c.check_done(7, Dest::Folder));
        assert_eq!(c.shown, None);
        assert!(!c.check_done(1, Dest::Folder));
        assert!(!c.waiting());
        c.start_check(2);
        assert!(!c.check_done(2, Dest::Folder), "nobody pressed Enter");
        assert!(c.request_run(false));
    }

    /// Text changed in the same frame as `Enter` (or while the old check
    /// ran): the old result does not decide, the new text is checked and
    /// then runs. Review finding: it ran with the old `create`.
    #[test]
    fn enter_with_new_text_waits_for_its_check() {
        let mut c = confirm();
        c.start_check(1);
        c.check_done(1, missing());
        c.target.push('2');
        assert_eq!(c.shown, Some(missing()));
        assert!(!c.create());
        assert!(!c.blocked());
        assert!(!c.request_run(false));
        assert!(c.waiting());
        assert!(c.needs_check());
        c.start_check(2);
        assert!(c.check_done(2, Dest::Folder));
        assert!(!c.create());
    }

    /// `Enter` typed while an old check still runs: the old result shows
    /// but the new text is checked before anything runs.
    #[test]
    fn enter_during_old_check_waits_for_new_one() {
        let mut c = confirm();
        c.start_check(1);
        c.target.push('x');
        assert!(!c.request_run(false));
        assert!(!c.check_done(1, Dest::Folder));
        assert!(c.waiting());
        c.start_check(2);
        assert!(!c.check_done(2, missing()));
        assert!(c.focus_run);
        assert!(c.request_run(true));
        assert!(c.create());
    }
}
