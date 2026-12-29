//! `Ctrl+M` multi rename window: rule fields, a live table of old and new
//! names with each item's status, presets, run and undo. The renaming
//! itself is `crate::filesystem::multi_rename`; the app runs it on a job
//! thread and reports back through [`RenameWindow::finished`].

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, Key, Modifiers, Rect, Sense, TextStyle, Vec2};

use super::buttons;
use super::elide;
use super::pane::name_under;
use super::tasks;
use super::theme::Palette;
use super::view::fits_in;
use crate::config::RenamePreset;
use crate::filesystem::multi_rename::{
    self, Case, Existing, Item, Planned, RuleError, Rules, Status,
};
use crate::filesystem::name;

/// What the window asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Rename each (path, new name) in its folder.
    Run(Vec<(PathBuf, OsString)>),
    /// Take back the last run (also a failed one).
    Undo,
    /// Save the current rules under this name (replacing one).
    SavePreset(String),
    DeletePreset(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Edit,
    Running,
    /// Stopped at an error: undo or keep what this run did (`can_undo`:
    /// it renamed something).
    Failed {
        message: String,
        can_undo: bool,
    },
    Undoing,
}

pub struct RenameWindow {
    /// The tab's folder (a search result list: its search root).
    dir: PathBuf,
    items: Vec<Item>,
    existing: Existing,
    pub rules: Rules,
    /// Plan of `planned_for` (redone when the rules change).
    planned: Result<Vec<Planned>, RuleError>,
    planned_for: Option<Rules>,
    pub phase: Phase,
    preset_name: String,
    pub close: bool,
    pub focus: bool,
    viewport: egui::ViewportId,
}

/// The window opens at this size.
const FIRST_SIZE: [f32; 2] = [860.0, 640.0];
/// It can be made this small.
const MIN_SIZE: [f32; 2] = [560.0, 360.0];

impl RenameWindow {
    pub fn new(dir: PathBuf, items: Vec<Item>, existing: Existing, rules: Rules) -> Self {
        Self {
            dir,
            items,
            existing,
            rules,
            planned: Ok(Vec::new()),
            planned_for: None,
            phase: Phase::Edit,
            preset_name: String::new(),
            close: false,
            focus: false,
            viewport: egui::ViewportId::from_hash_of("multi-rename"),
        }
    }

    /// The plan for the current rules (made again only when they changed).
    pub fn plan(&mut self) -> &Result<Vec<Planned>, RuleError> {
        if self.planned_for.as_ref() != Some(&self.rules) {
            self.planned = multi_rename::plan(&self.items, &self.rules, &self.existing);
            self.planned_for = Some(self.rules.clone());
        }
        &self.planned
    }

    /// The run stopped at an error (`None`: it went through).
    /// `renamed`: items this run renamed before it stopped (what undo
    /// would take back).
    pub fn finished(&mut self, error: Option<String>, renamed: usize) {
        match error {
            Some(message) => {
                self.phase = Phase::Failed {
                    message,
                    can_undo: renamed > 0,
                }
            }
            None => {
                // Out of `Running` too, or `show` keeps the window open.
                self.phase = Phase::Edit;
                self.close = true;
            }
        }
    }

    /// Where the items are, for the title.
    fn place(&self) -> String {
        let folders: HashSet<&Path> = self.items.iter().map(|i| i.folder.as_path()).collect();
        if folders.len() > 1 {
            return format!("폴더 {}곳", folders.len());
        }
        let folder = folders.into_iter().next().unwrap_or(&self.dir);
        folder.file_name().map(name::display).unwrap_or_default()
    }

    /// Draws the window (its own OS window where the backend has them).
    /// `undo`: items the last run renamed, if it can be taken back.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        pal: &Palette,
        presets: &[RenamePreset],
        undo: Option<usize>,
    ) -> Option<Event> {
        if std::mem::take(&mut self.focus) {
            ctx.send_viewport_cmd_to(self.viewport, egui::ViewportCommand::Focus);
        }
        let title = format!("이름 여러 개 바꾸기 — {}", self.place());
        let builder = egui::ViewportBuilder::default()
            .with_title(&title)
            .with_inner_size(FIRST_SIZE)
            .with_min_inner_size(MIN_SIZE);
        let mut event = None;
        ctx.show_viewport_immediate(self.viewport, builder, |ctx, class| {
            if class == egui::ViewportClass::Embedded {
                let mut open = true;
                egui::Window::new(title.clone())
                    .id(egui::Id::new("multi-rename-embedded"))
                    .open(&mut open)
                    .default_size([760.0, 520.0])
                    .show(ctx, |ui| event = self.body(ui, pal, presets, undo));
                self.close |= !open;
                return;
            }
            if ctx.input(|i| i.viewport().close_requested()) {
                self.close = true;
            }
            let typing = ctx.memory(|m| m.focused().is_some());
            if !typing && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.close = true;
            }
            egui::CentralPanel::default().show(ctx, |ui| {
                event = self.body(ui, pal, presets, undo);
            });
        });
        // Busy: the window stays until the job reports.
        if matches!(self.phase, Phase::Running | Phase::Undoing) {
            self.close = false;
        }
        event
    }

    fn body(
        &mut self,
        ui: &mut egui::Ui,
        pal: &Palette,
        presets: &[RenamePreset],
        undo: Option<usize>,
    ) -> Option<Event> {
        let mut event = None;
        let editing = self.phase == Phase::Edit;
        ui.add_enabled_ui(editing, |ui| {
            event = self.presets_row(ui, presets);
            self.rule_fields(ui);
        });
        ui.separator();

        // Bottom bar first so the table takes the rest.
        let bottom = egui::TopBottomPanel::bottom(ui.id().with("multi-rename-bottom"))
            .show_separator_line(true)
            .show_inside(ui, |ui| self.bottom_bar(ui, pal, undo));
        if let Some(e) = bottom.inner {
            event = Some(e);
        }
        self.table(ui, pal);
        event
    }

    fn presets_row(&mut self, ui: &mut egui::Ui, presets: &[RenamePreset]) -> Option<Event> {
        let mut event = None;
        wrapped(ui, |ui| {
            ui.label("프리셋");
            egui::ComboBox::from_id_salt("multi-rename-preset")
                .selected_text("불러오기…")
                .width(180.0)
                .show_ui(ui, |ui| {
                    if presets.is_empty() {
                        ui.weak("저장한 프리셋 없음");
                    }
                    for p in presets {
                        if ui.selectable_label(false, &p.name).clicked() {
                            self.rules = p.rules.clone();
                            self.preset_name = p.name.clone();
                        }
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut self.preset_name)
                    .hint_text("프리셋 이름")
                    .desired_width(160.0),
            );
            let name = self.preset_name.trim().to_string();
            if ui
                .add_enabled(!name.is_empty(), egui::Button::new("저장"))
                .clicked()
            {
                event = Some(Event::SavePreset(name.clone()));
            }
            let known = presets.iter().any(|p| p.name == name);
            if ui.add_enabled(known, egui::Button::new("삭제")).clicked() {
                event = Some(Event::DeletePreset(name));
            }
        });
        event
    }

    fn rule_fields(&mut self, ui: &mut egui::Ui) {
        let r = &mut self.rules;
        rule_row(ui, "이름 마스크", |ui| {
            ui.add(egui::TextEdit::singleline(&mut r.name_mask).desired_width(260.0));
            for token in ["[N]", "[C]", "[P]", "[Y]-[M]-[D]"] {
                if ui.small_button(token).clicked() {
                    r.name_mask.push_str(token);
                }
            }
            labeled_field(ui, "확장자", &mut r.ext_mask, 80.0);
        })
        .on_hover_text(MASK_HELP);
        rule_row(ui, "찾기", |ui| {
            ui.add(egui::TextEdit::singleline(&mut r.search).desired_width(200.0));
            labeled_field(ui, "바꾸기", &mut r.replace, 200.0);
            ui.checkbox(&mut r.regex, "정규식");
            ui.checkbox(&mut r.case_sensitive, "대소문자 구분");
        });
        rule_row(ui, "대소문자", |ui| {
            case_combo(ui, "multi-rename-name-case", "이름", &mut r.name_case);
            case_combo(ui, "multi-rename-ext-case", "확장자", &mut r.ext_case);
        });
        rule_row(ui, "번호 [C]", |ui| {
            ui.label("시작");
            ui.add(egui::DragValue::new(&mut r.counter.start).range(0..=999_999_999));
            ui.label("증가");
            ui.add(egui::DragValue::new(&mut r.counter.step).range(0..=1_000_000));
            ui.label("자릿수");
            ui.add(
                egui::DragValue::new(&mut r.counter.digits)
                    .range(0..=12)
                    .custom_formatter(|v, _| {
                        if v == 0.0 {
                            "자동".into()
                        } else {
                            format!("{v}")
                        }
                    }),
            );
        });
    }

    fn bottom_bar(
        &mut self,
        ui: &mut egui::Ui,
        pal: &Palette,
        undo: Option<usize>,
    ) -> Option<Event> {
        let mut event = None;
        let phase = self.phase.clone();
        ui.add_space(4.0);
        if let Phase::Failed { message, can_undo } = &phase {
            ui.colored_label(pal.error_fg, message);
            ui.horizontal(|ui| {
                // Only this run's renames: none, nothing to ask.
                if !can_undo {
                    if ui.button("닫기").clicked() {
                        self.close = true;
                    }
                    return;
                }
                ui.label("앞서 바꾼 이름을 되돌릴까요?");
                if buttons::button(ui, "되돌리기", buttons::Kind::Primary, pal).clicked() {
                    self.phase = Phase::Undoing;
                    event = Some(Event::Undo);
                }
                if buttons::button(ui, "그대로 두기", buttons::Kind::Secondary, pal).clicked()
                {
                    self.close = true;
                }
            });
            ui.add_space(4.0);
            return event;
        }
        let (summary, color, runnable) = match self.plan() {
            Err(e) => (e.to_string(), pal.error_fg, false),
            Ok(planned) => {
                let changes = planned
                    .iter()
                    .filter(|p| p.status == Status::Rename)
                    .count();
                let problems = planned.iter().filter(|p| p.status.blocks()).count();
                if problems > 0 {
                    (
                        format!("문제 {problems}개: 고칠 때까지 실행할 수 없습니다"),
                        pal.error_fg,
                        false,
                    )
                } else {
                    let text = format!("{}개 중 {changes}개 바뀜", planned.len());
                    (text, pal.weak_fg, multi_rename::runnable(planned))
                }
            }
        };
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if buttons::button(ui, "닫기", buttons::Kind::Secondary, pal).clicked() {
                    self.close = true;
                }
                let idle = phase == Phase::Edit;
                let label = if idle { "실행" } else { "실행 중…" };
                let run = buttons::button_enabled(
                    ui,
                    label,
                    buttons::Kind::Primary,
                    idle && runnable,
                    pal,
                );
                if run.clicked() {
                    if let Ok(planned) = &self.planned {
                        event = Some(Event::Run(multi_rename::renames(planned)));
                        self.phase = Phase::Running;
                    }
                }
                if let Some(n) = undo {
                    let undo_btn = ui
                        .add_enabled(
                            idle,
                            egui::Button::new(format!("마지막 변경 되돌리기 ({n}개)")),
                        )
                        .on_hover_text("그사이 바뀐 항목은 건너뜁니다");
                    if undo_btn.clicked() {
                        self.phase = Phase::Undoing;
                        event = Some(Event::Undo);
                    }
                }
                // Last: a long message is cut (whole on hover), never the
                // buttons.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let text = egui::RichText::new(summary).color(color);
                    ui.add(egui::Label::new(text).truncate());
                });
            });
        });
        ui.add_space(4.0);
        event
    }

    fn table(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let row_h = ui.text_style_height(&TextStyle::Body) + 6.0;
        let font = TextStyle::Body.resolve(ui.style());
        let width = ui.available_width();
        let cols = [width * 0.38, width * 0.38, width * 0.24];
        let header = |ui: &mut egui::Ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
            ui.painter().rect_filled(rect, 0.0, pal.header_bg);
            let mut x = rect.left();
            for (w, label) in cols.iter().zip(["원래 이름", "새 이름", "상태"]) {
                let cell = Rect::from_min_size(egui::pos2(x, rect.top()), Vec2::new(*w, row_h));
                cell_text(ui, cell, label, &font, pal.weak_fg);
                x += w;
            }
        };
        header(ui);
        if self.items.is_empty() {
            ui.add_space(12.0);
            ui.weak("바꿀 항목이 없습니다 (마지막 변경 되돌리기만 할 수 있습니다)");
            return;
        }
        let planned = match self.plan() {
            Ok(p) => p.clone(),
            // Rules broken: the old names alone.
            Err(_) => self
                .items
                .iter()
                .map(|i| Planned {
                    folder: i.folder.clone(),
                    old: i.name.clone(),
                    new: None,
                    status: Status::Unchanged,
                })
                .collect(),
        };
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            row_h,
            planned.len(),
            |ui, range| {
                for i in range {
                    let p = &planned[i];
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
                    if i % 2 == 1 {
                        ui.painter().rect_filled(rect, 0.0, pal.stripe_bg);
                    }
                    let (status, color) = status_text(&p.status, pal);
                    let new = p.new.as_deref().unwrap_or("");
                    let new_color = if p.status == Status::Rename {
                        pal.text_fg
                    } else {
                        pal.weak_fg
                    };
                    let mut x = rect.left();
                    let texts = [
                        // With its folder where that is not the tab's.
                        (
                            name::display(&name_under(&self.dir, &p.folder.join(&p.old))),
                            pal.text_fg,
                        ),
                        (new.to_string(), new_color),
                        (status, color),
                    ];
                    for (col, (w, (text, color))) in cols.iter().zip(texts).enumerate() {
                        let cell =
                            Rect::from_min_size(egui::pos2(x, rect.top()), Vec2::new(*w, row_h));
                        if cell_text(ui, cell, &text, &font, color) {
                            ui.interact(cell, ui.id().with((i, col)), Sense::hover())
                                .on_hover_text(text);
                        }
                        x += w;
                    }
                }
            },
        );
    }
}

const MASK_HELP: &str = "[N] 이름  [N2-5] 2~5번째 글자  [N3-] 3번째부터\n\
[E] 확장자  [C] 번호  [P] 상위 폴더 이름\n\
[Y] [M] [D] [h] [m] [s] 수정 시각  [[ 는 '[' 글자";

/// A row whose widgets go on in the next line where the window is narrow.
/// Without it the row widens the window's content, and the table and the
/// buttons below it end up outside.
fn wrapped(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    ui.horizontal_wrapped(|ui| {
        // A label or button moves as a whole.
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        add(ui);
    })
    .response
}

/// A rule: its name, then its widgets in a [`wrapped`] row beside it. Not
/// an `egui::Grid`: that centers a cell by the row height of the frame
/// before, and a cell of two lines ran into the next row (Windows E2E,
/// PR #80 N2).
fn rule_row(ui: &mut egui::Ui, name: &str, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let names = ["이름 마스크", "찾기", "대소문자", "번호 [C]"];
    let width = names
        .map(|n| text_width(ui, n))
        .into_iter()
        .fold(0.0, f32::max);
    ui.horizontal_top(|ui| {
        let size = Vec2::new(width, ui.spacing().interact_size.y);
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(size, layout, |ui| {
            ui.set_min_size(size);
            ui.label(name);
        });
        wrapped(ui, add)
    })
    .inner
}

fn text_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = TextStyle::Body.resolve(ui.style());
    let layout =
        |f: &egui::text::Fonts| f.layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER);
    ui.fonts(layout).size().x
}

/// A label and its field as one piece: in a [`wrapped`] row they go to the
/// next line together (a field alone would shrink instead).
fn labeled_field(ui: &mut egui::Ui, label: &str, text: &mut String, width: f32) {
    // Inner margins of the field: 4 on each side.
    let needed = text_width(ui, label) + ui.spacing().item_spacing.x + width + 8.0;
    let size = Vec2::new(needed, ui.spacing().interact_size.y);
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    ui.allocate_ui_with_layout(size, layout, |ui| {
        ui.label(label);
        ui.add(egui::TextEdit::singleline(text).desired_width(width));
    });
}

fn case_combo(ui: &mut egui::Ui, id: &str, label: &str, case: &mut Case) {
    ui.label(label);
    egui::ComboBox::from_id_salt(id)
        .selected_text(case.label())
        .width(130.0)
        .show_ui(ui, |ui| {
            for c in Case::ALL {
                ui.selectable_value(case, c, c.label());
            }
        });
}

fn status_text(status: &Status, pal: &Palette) -> (String, Color32) {
    match status {
        Status::Rename => ("바뀜".into(), pal.text_fg),
        Status::Unchanged => ("그대로".into(), pal.weak_fg),
        Status::NotText => ("건너뜀(이름을 읽을 수 없음)".into(), pal.weak_fg),
        Status::Invalid(p) => (tasks::name_problem(*p), pal.error_fg),
        Status::Duplicate => ("새 이름이 겹칩니다".into(), pal.error_fg),
        Status::Exists => ("같은 이름이 이미 있습니다".into(), pal.error_fg),
    }
}

/// Paints `text`, cut in the middle when the cell is too narrow (the end
/// of a path is the file name). `true` when it was cut.
fn cell_text(ui: &egui::Ui, cell: Rect, text: &str, font: &egui::FontId, color: Color32) -> bool {
    let inner = cell.shrink2(Vec2::new(6.0, 0.0));
    let cut = elide::middle(text, fits_in(ui, font, inner.width()));
    ui.painter().with_clip_rect(inner).text(
        inner.left_center(),
        Align2::LEFT_CENTER,
        cut.as_deref().unwrap_or(text),
        font.clone(),
        color,
    );
    cut.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(names: &[&str]) -> RenameWindow {
        let items = names
            .iter()
            .map(|n| Item {
                folder: "/d/pics".into(),
                name: n.into(),
                is_dir: false,
                modified: None,
            })
            .collect();
        let existing = names
            .iter()
            .map(|n| name::compare_key(std::ffi::OsStr::new(n)))
            .collect();
        let existing = Existing::from([("/d/pics".into(), existing)]);
        RenameWindow::new("/d/pics".into(), items, existing, Rules::default())
    }

    /// An item outside the search root shows its whole path: cut so that
    /// the file name stays, all of it on hover (Windows E2E, PR #79).
    #[test]
    fn a_long_path_keeps_its_file_name() {
        let ctx = egui::Context::default();
        ctx.style_mut(|s| {
            s.interaction.tooltip_delay = 0.0;
            s.interaction.show_tooltips_only_when_still = false;
        });
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let mut w = window(&["short.txt", "a023.txt"]);
        let folder: PathBuf = "/a long way/from/the search root/to/this/folder/out".into();
        w.items[1].folder = folder.clone();
        let full = name::display(folder.join("a023.txt").as_os_str());
        let mut frame = |pointer: Option<egui::Pos2>| -> Vec<(String, egui::Pos2)> {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(860.0, 640.0),
                )),
                events: pointer.map(egui::Event::PointerMoved).into_iter().collect(),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    w.body(ui, &pal, &[], None);
                });
            });
            let texts = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos)),
                _ => None,
            });
            texts.collect()
        };
        frame(None);
        let texts = frame(None);
        assert!(texts.iter().any(|(t, _)| t == "short.txt"));
        assert!(!texts.iter().any(|(t, _)| *t == full));
        let (_, pos) = texts
            .iter()
            .find(|(t, _)| t.contains('…') && t.ends_with("a023.txt"))
            .expect("the cut path");
        let at = *pos + Vec2::new(20.0, 5.0);
        for _ in 0..3 {
            frame(Some(at));
        }
        assert!(frame(Some(at)).iter().any(|(t, _)| *t == full), "tooltip");
    }

    /// The narrowest window the OS allows still shows everything: rule rows
    /// wrap, the table and the buttons keep to the width (Windows
    /// E2E, PR #79).
    #[test]
    fn every_control_is_shown_at_the_narrowest_and_the_first_size() {
        let mask = |name_mask: String| Rules {
            name_mask,
            ..Rules::default()
        };
        let problem = mask("same".into());
        let broken = mask("[이상한 마스크".repeat(8));
        for (size, rules, phase) in [
            (MIN_SIZE, Rules::default(), Phase::Edit),
            (MIN_SIZE, problem, Phase::Edit),
            (MIN_SIZE, broken, Phase::Edit),
            (MIN_SIZE, Rules::default(), Phase::Running),
            (FIRST_SIZE, Rules::default(), Phase::Edit),
        ] {
            let ctx = egui::Context::default();
            super::super::theme::install_style(&ctx, Default::default());
            let pal = Palette::for_visuals(&ctx.style().visuals);
            let mut w = window(&["a.txt", "b.txt"]);
            w.rules = rules;
            w.phase = phase;
            let screen = Rect::from_min_size(egui::Pos2::ZERO, size.into());
            let mut texts = Vec::new();
            let mut boxes: Vec<Rect> = Vec::new();
            for _ in 0..4 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        w.body(ui, &pal, &[], Some(1234));
                    });
                });
                let shown = out.shapes.iter().filter_map(|s| match &s.shape {
                    // An empty field has no rect.
                    egui::Shape::Text(t) if !t.galley.text().is_empty() => {
                        let rect = t.visual_bounding_rect();
                        Some((t.galley.text().to_string(), rect, s.clip_rect))
                    }
                    _ => None,
                });
                texts = shown.collect();
                // Fields, buttons and lists: what has its own background.
                let painted = out.shapes.iter().filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r) => Some(r.rect.intersect(s.clip_rect)),
                    _ => None,
                });
                boxes = painted
                    .filter(|r| (12.0..40.0).contains(&r.height()))
                    .collect();
            }
            let find = |label: &str| {
                let found = texts.iter().find(|(t, ..)| t == label);
                found.unwrap_or_else(|| panic!("no {label}"))
            };
            let run = if w.phase == Phase::Edit {
                "실행"
            } else {
                "실행 중…"
            };
            let undo = "마지막 변경 되돌리기 (1234개)";
            for label in [
                "닫기",
                run,
                undo,
                "상태",
                "바꾸기",
                "대소문자 구분",
                "확장자",
                "자릿수",
            ] {
                let (_, rect, clip) = find(label);
                assert!(
                    screen.intersect(*clip).contains_rect(*rect),
                    "{label} is cut"
                );
            }
            // Wide enough: one line per row, as before.
            let line = |label: &str| find(label).1.center().y;
            let same_line = (line("찾기") - line("대소문자 구분")).abs() < 3.0;
            assert_eq!(same_line, size == FIRST_SIZE);
            let off = (line("바꾸기") - line("대소문자 구분")).abs();
            assert!(off < 1.5, "labels of one line are {off} apart");
            assert!(boxes.len() > 12, "fields, lists, buttons: {boxes:?}");
            for (i, a) in boxes.iter().enumerate() {
                for b in &boxes[i + 1..] {
                    // One widget may paint its background twice.
                    let one = a.expand(1.5).contains_rect(*b) || b.expand(1.5).contains_rect(*a);
                    let both = a.shrink(0.5).intersect(b.shrink(0.5));
                    assert!(one || !both.is_positive(), "{a:?} is over {b:?}");
                }
            }
            // Long text in a field goes on unseen outside its clip.
            let seen = |i: usize| texts[i].1.intersect(texts[i].2).shrink(1.0);
            for (i, (a, ..)) in texts.iter().enumerate() {
                for (j, (b, ..)) in texts.iter().enumerate().skip(i + 1) {
                    let both = seen(i).intersect(seen(j));
                    assert!(!both.is_positive(), "{a:?} is over {b:?}");
                }
            }
        }
    }

    #[test]
    fn title_names_the_folder_or_counts_them() {
        let mut w = window(&["a.txt", "b.txt"]);
        assert_eq!(w.place(), "pics");
        w.items[1].folder = "/d/other".into();
        assert_eq!(w.place(), "폴더 2곳");
        w.items.remove(0);
        assert_eq!(w.place(), "other");
        w.items.clear();
        assert_eq!(w.place(), "pics");
    }

    #[test]
    fn plan_follows_rule_changes() {
        let mut w = window(&["a.txt", "b.txt"]);
        let renamed = |w: &mut RenameWindow| {
            w.plan()
                .as_ref()
                .unwrap()
                .iter()
                .filter(|p| p.status == Status::Rename)
                .count()
        };
        assert_eq!(renamed(&mut w), 0);
        w.rules.name_mask = "[P]_[C]".into();
        assert_eq!(renamed(&mut w), 2);
        assert_eq!(
            w.plan().as_ref().unwrap()[1].new.as_deref(),
            Some("pics_2.txt")
        );
        w.rules.name_mask = "[".into();
        assert!(w.plan().is_err());
    }

    /// Headless frames in every phase draw without panicking; a run ends
    /// by closing, a failure waits for undo or keep.
    #[test]
    fn phases_draw_and_finish() {
        let ctx = egui::Context::default();
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let presets = [RenamePreset {
            name: "p".into(),
            rules: Rules::default(),
        }];
        let mut w = window(&["a.txt", "b.txt"]);
        w.rules.name_mask = "x".into();
        for phase in [
            Phase::Edit,
            Phase::Running,
            Phase::Failed {
                message: "실패".into(),
                can_undo: true,
            },
            Phase::Failed {
                message: "실패".into(),
                can_undo: false,
            },
            Phase::Undoing,
        ] {
            w.phase = phase;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert_eq!(w.body(ui, &pal, &presets, Some(3)), None);
                });
            });
        }
        let mut empty = window(&[]);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                empty.body(ui, &pal, &[], Some(1));
            });
        });
        w.phase = Phase::Running;
        // Nothing renamed before the failure: no undo offered (it would
        // take back an earlier run).
        w.finished(Some("실패".into()), 0);
        assert!(matches!(
            w.phase,
            Phase::Failed {
                can_undo: false,
                ..
            }
        ));
        w.finished(Some("실패".into()), 2);
        assert!(matches!(w.phase, Phase::Failed { can_undo: true, .. }));
        w.finished(None, 2);
        assert!(w.close);
    }

    /// A run that went through closes the window: the close survives the
    /// next `show`, which keeps a busy window open (Windows E2E M4).
    #[test]
    fn finished_run_closes_through_show() {
        let ctx = egui::Context::default();
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let mut w = window(&["a.txt"]);
        w.phase = Phase::Running;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            w.show(ctx, &pal, &[], None);
        });
        assert!(!w.close, "busy window stays");

        w.finished(None, 1);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            w.show(ctx, &pal, &[], Some(1));
        });
        assert_eq!(w.phase, Phase::Edit);
        assert!(w.close);
    }
}
