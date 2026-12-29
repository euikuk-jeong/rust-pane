//! ⚙ "F4 연결 앱…": which app `F4` opens which files in. Edits a copy of
//! the settings; the caller stores it on [`Event::Save`]. The OS file
//! dialog for an app is the caller's too ([`Event::Pick`]).

use std::path::{Path, PathBuf};

use eframe::egui::{self, Id, RichText};

use super::buttons::{self, Kind as B};
use super::theme::Palette;
use crate::config::{ExternalApp, ExternalApps};
use crate::filesystem::name;

/// An open window.
pub struct Editor {
    rows: Vec<Row>,
    default: ExternalApp,
    /// Focus the extensions of the last row at the next frame.
    focus_last: bool,
}

struct Row {
    /// For the text field: rows above may be removed.
    id: u64,
    extensions: String,
    app: ExternalApp,
}

/// Whose app is picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Default,
    /// By [`Row::id`].
    Row(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The user wants to pick an app for this row.
    Pick(Slot),
    Save(ExternalApps),
    Cancel,
}

impl Editor {
    pub fn new(apps: &ExternalApps) -> Self {
        let rows = apps.apps.iter().zip(0..).map(|(app, id)| Row {
            id,
            extensions: app.extensions.join(", "),
            app: app.clone(),
        });
        let mut editor = Self {
            rows: rows.collect(),
            default: apps.default.clone().unwrap_or_default(),
            focus_last: false,
        };
        if editor.rows.is_empty() {
            editor.add_row();
        }
        editor
    }

    fn add_row(&mut self) {
        let id = self.rows.iter().map(|r| r.id + 1).max().unwrap_or(0);
        self.rows.push(Row {
            id,
            extensions: String::new(),
            app: ExternalApp::default(),
        });
        self.focus_last = true;
    }

    fn app_mut(&mut self, slot: Slot) -> Option<&mut ExternalApp> {
        match slot {
            Slot::Default => Some(&mut self.default),
            Slot::Row(id) => self
                .rows
                .iter_mut()
                .find(|r| r.id == id)
                .map(|r| &mut r.app),
        }
    }

    /// The program `slot` has now (the file dialog starts in its folder).
    pub fn program(&mut self, slot: Slot) -> Option<PathBuf> {
        self.app_mut(slot)
            .map(|a| a.program.clone())
            .filter(|p| !p.as_os_str().is_empty())
    }

    /// The user picked `program`. Arguments were written for the old one.
    pub fn picked(&mut self, slot: Slot, program: PathBuf) {
        if let Some(app) = self.app_mut(slot) {
            if app.program != program {
                app.program = program;
                app.args = ExternalApp::default().args;
            }
        }
    }

    /// The settings to store, or what is missing. Rows left empty are
    /// dropped.
    fn result(&self) -> Result<ExternalApps, &'static str> {
        let mut apps = Vec::new();
        for row in &self.rows {
            let extensions = extensions(&row.extensions);
            match (extensions.is_empty(), no_program(&row.app)) {
                (true, true) => {}
                (true, false) => return Err("확장자를 적지 않은 줄이 있습니다"),
                (false, true) => return Err("앱을 고르지 않은 줄이 있습니다"),
                (false, false) => apps.push(ExternalApp {
                    extensions,
                    ..row.app.clone()
                }),
            }
        }
        let default = (!no_program(&self.default)).then(|| self.default.clone());
        Ok(ExternalApps { default, apps })
    }

    /// The first extension that an earlier row has too.
    fn repeated(&self) -> Option<String> {
        let mut seen: Vec<String> = Vec::new();
        for row in &self.rows {
            let own = extensions(&row.extensions);
            if let Some(ext) = own.iter().find(|e| seen.contains(&e.to_lowercase())) {
                return Some(ext.clone());
            }
            seen.extend(own.iter().map(|e| e.to_lowercase()));
        }
        None
    }
}

fn no_program(app: &ExternalApp) -> bool {
    app.program.as_os_str().is_empty()
}

/// `jpg, .png *.gif` → `jpg`, `png`, `gif`, each once.
fn extensions(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';')) {
        let ext = part.trim_start_matches(['*', '.']);
        if !ext.is_empty() && !out.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
            out.push(ext.to_owned());
        }
    }
    out
}

/// `notepad++` for `C:\...\notepad++.exe`.
fn app_name(program: &Path) -> String {
    let stem = program.file_stem().unwrap_or(program.as_os_str());
    name::display(stem)
}

const WIDTH: f32 = 520.0;
const EXTENSIONS_WIDTH: f32 = 150.0;
const REMOVE_WIDTH: f32 = 50.0;

pub fn show(ctx: &egui::Context, e: &mut Editor, pal: &Palette) -> Option<Event> {
    let mut event = None;
    let mut removed = None;
    let modal = egui::Modal::new(Id::new("external-apps-dialog")).show(ctx, |ui| {
        ui.set_width(WIDTH.min(ctx.screen_rect().width() - 60.0));
        ui.heading("F4 연결 앱");
        ui.label(
            RichText::new("F4를 누르면 파일을 확장자에 맞는 앱으로 엽니다.").color(pal.weak_fg),
        );
        ui.add_space(8.0);

        let list_height = (ctx.screen_rect().height() - 330.0).clamp(80.0, 260.0);
        egui::ScrollArea::vertical()
            .max_height(list_height)
            .show(ui, |ui| {
                let last = e.rows.len().saturating_sub(1);
                for (i, row) in e.rows.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        let field = ui.add(
                            egui::TextEdit::singleline(&mut row.extensions)
                                .id(Id::new(("external-apps-extensions", row.id)))
                                .hint_text("jpg, png")
                                .desired_width(EXTENSIONS_WIDTH),
                        );
                        if e.focus_last && i == last {
                            field.request_focus();
                            field.scroll_to_me(None);
                        }
                        let width = ui.available_width() - REMOVE_WIDTH - 8.0;
                        if app_button(ui, &row.app, "앱 선택…", width, pal) {
                            event = Some(Event::Pick(Slot::Row(row.id)));
                        }
                        if ui.button("삭제").clicked() {
                            removed = Some(row.id);
                        }
                    });
                }
                e.focus_last = false;
            });
        if ui.button("+ 확장자 추가").clicked() {
            e.add_row();
        }

        ui.add_space(8.0);
        ui.separator();
        ui.horizontal(|ui| {
            // As wide as the fields above: the app buttons line up.
            let size = egui::vec2(EXTENSIONS_WIDTH + 8.0, ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(
                size,
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(size);
                    ui.label("그 밖의 확장자");
                },
            );
            let width = ui.available_width() - REMOVE_WIDTH - 8.0;
            if app_button(ui, &e.default, "OS 기본 앱", width, pal) {
                event = Some(Event::Pick(Slot::Default));
            }
            let set = !no_program(&e.default);
            if ui
                .add_enabled(set, egui::Button::new("해제"))
                .on_hover_text("OS 기본 앱으로 엽니다")
                .clicked()
            {
                e.default = ExternalApp::default();
            }
        });

        let result = e.result();
        // One line kept free: the buttons do not move when it changes.
        let (note, color) = match (&result, e.repeated()) {
            (Err(missing), _) => ((*missing).to_owned(), pal.error_fg),
            (Ok(_), Some(ext)) => (
                format!("{ext}: 여러 줄에 있어 맨 위 줄의 앱으로 엽니다"),
                pal.warn_fg,
            ),
            (Ok(_), None) => (" ".to_owned(), pal.weak_fg),
        };
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(note).color(color)).truncate());
        buttons::footer(ui, |ui| {
            if buttons::button(ui, "취소", B::Secondary, pal).clicked() {
                event = Some(Event::Cancel);
            }
            let save = buttons::button_enabled(ui, "저장", B::Primary, result.is_ok(), pal);
            if let (true, Ok(apps)) = (save.clicked(), result) {
                event = Some(Event::Save(apps));
            }
        });
    });
    if let Some(id) = removed {
        e.rows.retain(|r| r.id != id);
    }
    // `Esc` only: a click beside the window must not drop the edits.
    if event.is_none() && modal.should_close() && !modal.backdrop_response.clicked() {
        event = Some(Event::Cancel);
    }
    event
}

/// The app of a row; a click picks another. Its path on hover.
fn app_button(ui: &mut egui::Ui, app: &ExternalApp, none: &str, width: f32, pal: &Palette) -> bool {
    let empty = no_program(app);
    let text = if empty {
        RichText::new(none).color(pal.weak_fg)
    } else {
        RichText::new(app_name(&app.program))
    };
    let size = egui::vec2(width.max(60.0), ui.spacing().interact_size.y);
    let resp = ui.add(egui::Button::new(text).truncate().min_size(size));
    let mut hover = String::from("눌러서 앱을 고릅니다");
    if !empty {
        hover = format!("{}\n{hover}", name::display(app.program.as_os_str()));
        if app.args != ExternalApp::default().args {
            // Kept as written in `config.toml`.
            hover = format!("{hover}\n인자: {}", app.args.join(" "));
        }
    }
    resp.on_hover_text(hover).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(exts: &[&str], program: &str, args: &[&str]) -> ExternalApp {
        ExternalApp {
            extensions: exts.iter().map(|s| s.to_string()).collect(),
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn extensions_as_people_write_them() {
        assert_eq!(
            extensions("jpg, .PNG;*.gif  jpg JPG"),
            ["jpg", "PNG", "gif"]
        );
        assert!(extensions(" , ; . *.").is_empty());
        assert_eq!(extensions("한글"), ["한글"]);
    }

    #[test]
    fn unchanged_settings_come_back_with_their_arguments() {
        let apps = ExternalApps {
            default: Some(app(&[], "/bin/ed", &["-n", "%P"])),
            apps: vec![
                app(&["jpg", "png"], "/bin/view", &["-f", "%P"]),
                app(&["md"], "/bin/md", &["%P"]),
            ],
        };
        assert_eq!(Editor::new(&apps).result(), Ok(apps));
        let none = ExternalApps::default();
        assert_eq!(Editor::new(&none).result(), Ok(none));
    }

    #[test]
    fn half_filled_rows_are_not_stored() {
        let mut e = Editor::new(&ExternalApps::default());
        e.rows[0].extensions = "txt".into();
        assert!(e.result().unwrap_err().contains("앱"));
        e.picked(Slot::Row(0), "/bin/ed".into());
        assert_eq!(
            e.result().unwrap().apps,
            [app(&["txt"], "/bin/ed", &["%P"])]
        );
        e.rows[0].extensions = " ".into();
        assert!(e.result().unwrap_err().contains("확장자"));
    }

    #[test]
    fn another_app_drops_the_old_arguments() {
        let mut e = Editor::new(&ExternalApps {
            default: None,
            apps: vec![app(&["txt"], "/bin/ed", &["-n", "%P"])],
        });
        e.picked(Slot::Row(0), "/bin/ed".into());
        assert_eq!(e.result().unwrap().apps[0].args, ["-n", "%P"]);
        e.picked(Slot::Row(0), "/bin/vi".into());
        assert_eq!(e.result().unwrap().apps[0].args, ["%P"]);
        assert_eq!(e.program(Slot::Row(0)), Some("/bin/vi".into()));
        assert_eq!(e.program(Slot::Default), None);
    }

    #[test]
    fn a_picked_app_goes_to_its_row_after_a_removal() {
        let mut e = Editor::new(&ExternalApps::default());
        e.add_row();
        e.add_row();
        e.rows.retain(|r| r.id != 1);
        e.picked(Slot::Row(2), "/bin/ed".into());
        assert_eq!(e.rows[1].app.program, PathBuf::from("/bin/ed"));
        assert!(no_program(&e.rows[0].app));
    }

    #[test]
    fn repeated_extensions_are_named() {
        let mut e = Editor::new(&ExternalApps::default());
        e.add_row();
        e.rows[0].extensions = "jpg png".into();
        e.rows[1].extensions = "gif PNG".into();
        assert_eq!(e.repeated().as_deref(), Some("PNG"));
        e.rows[1].extensions = "gif".into();
        assert_eq!(e.repeated(), None);
    }

    /// The smallest main window (800x500) shows the whole dialog, however
    /// many rows there are.
    #[test]
    fn fits_the_smallest_window() {
        let ctx = egui::Context::default();
        super::super::theme::install_style(&ctx, Default::default());
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let mut e = Editor::new(&ExternalApps::default());
        for _ in 0..30 {
            e.add_row();
        }
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let mut texts = Vec::new();
        for _ in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                assert_eq!(show(ctx, &mut e, &pal), None);
            });
            let shown = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    t.visual_bounding_rect(),
                    s.clip_rect,
                )),
                _ => None,
            });
            texts = shown.collect();
        }
        for label in ["F4 연결 앱", "+ 확장자 추가", "OS 기본 앱", "취소", "저장"] {
            let found = texts.iter().find(|(t, ..)| t == label);
            let (_, rect, clip) = found.unwrap_or_else(|| panic!("no {label}"));
            assert!(screen.intersect(*clip).contains_rect(*rect), "{label}");
        }
    }
}
