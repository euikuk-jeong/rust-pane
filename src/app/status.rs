//! Status bar: `active pane info | message | jobs + ⚙`.
//!
//! One message at a time, by priority: quick search > error > info >
//! listing state. Errors stay until the next key or click.

use eframe::egui;

use super::glyphs::{self, Glyph};
use super::pane::LoadState;
use super::theme::Palette;
use crate::config::{Accent, Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Weak,
    Warn,
    Error,
}

/// Temporary message; cleared by the next key or click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub error: bool,
}

/// Quick search as the status bar shows it.
pub struct Search<'a> {
    pub text: &'a str,
    pub failed: bool,
}

/// The left zone: folder and file counts with nothing selected, else
/// the item count and the selection (`count`, formatted size).
pub fn pane_info(dirs: usize, files: usize, selected: Option<(usize, String)>) -> String {
    match selected {
        None => format!("폴더 {dirs}개, 파일 {files}개"),
        Some((count, size)) => format!("항목 {}개 · 선택 {count}개 ({size})", dirs + files),
    }
}

/// From the typed text to the caret line, in points.
const CARET_GAP: f32 = 2.0;

/// The middle zone's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    pub tone: Tone,
    /// Byte offset in `text` of the typing caret (quick search). Drawn as
    /// a line: as a character (`▏`) it covered the accent of the letter
    /// before it (`ć`) on Windows.
    pub caret: Option<usize>,
}

impl Message {
    pub fn new(text: impl Into<String>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            tone,
            caret: None,
        }
    }
}

/// The middle message, by priority.
pub fn message(
    search: Option<Search<'_>>,
    notice: Option<&Notice>,
    load: &LoadState,
    skipped: usize,
) -> Option<Message> {
    if let Some(s) = search {
        let typed = format!("검색: {}", s.text);
        let caret = Some(typed.len());
        let (text, tone) = if s.failed {
            // Two spaces: the caret stands in the gap.
            (typed + "  일치 없음", Tone::Error)
        } else {
            (typed, Tone::Normal)
        };
        return Some(Message { text, tone, caret });
    }
    if let Some(n) = notice {
        let tone = if n.error { Tone::Error } else { Tone::Weak };
        return Some(Message::new(n.text.clone(), tone));
    }
    match load {
        LoadState::Loading => Some(Message::new("불러오는 중…", Tone::Weak)),
        LoadState::Failed { message, .. } => {
            Some(Message::new(format!("오류: {message}"), Tone::Error))
        }
        LoadState::Ready if skipped > 0 => Some(Message::new(
            format!("항목 {skipped}개를 읽지 못했습니다"),
            Tone::Warn,
        )),
        LoadState::Ready => None,
    }
}

/// Settings the ⚙ menu changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewPrefs {
    pub theme: Theme,
    pub accent: Accent,
    pub show_hidden: bool,
    pub show_sidebar: bool,
    pub show_drive_tabs: bool,
    pub show_tab_bar_always: bool,
    pub confirm_trash: bool,
    pub right_click_shell_menu: bool,
}

/// ⚙ menu entries the app acts on (file dialogs, windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Export,
    Import,
    About,
    ExternalApps,
}

/// What the user did in the bar this frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusOutput {
    pub jobs_clicked: bool,
    pub menu_action: Option<MenuAction>,
}

/// Draws the bar; `prefs` is changed by the ⚙ menu. `jobs`: summary text
/// and whether it needs the user.
pub fn status_bar(
    ui: &mut egui::Ui,
    info: &str,
    msg: Option<Message>,
    jobs: Option<(String, bool)>,
    prefs: &mut ViewPrefs,
    pal: &Palette,
) -> StatusOutput {
    let mut out = StatusOutput::default();
    let h = ui.spacing().interact_size.y;
    let total = ui.available_width();
    let left_w = (total * 0.3).min(360.0);
    ui.horizontal(|ui| {
        zone(ui, left_w, h, |ui| {
            ui.add(egui::Label::new(info).truncate());
        });
        ui.separator();
        // ⚙ and the jobs from the right end, then the message in all that
        // is left.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (resp, chosen) =
                glyphs::menu_button(ui, Glyph::Gear, pal, |ui| prefs_menu(ui, prefs, pal));
            resp.on_hover_text("설정");
            out.menu_action = chosen.flatten();
            if prefs.show_hidden {
                ui.label(egui::RichText::new("숨김 표시").color(pal.weak_fg));
            }
            if let Some((text, attention)) = jobs {
                let color = if attention { pal.warn_fg } else { pal.text_fg };
                let resp = ui
                    .add(egui::Button::new(egui::RichText::new(text).color(color)).small())
                    .on_hover_text("작업 창 (Cmd/Ctrl+J)");
                out.jobs_clicked = resp.clicked();
            }
            let rest = ui.available_width().max(0.0);
            zone(ui, rest, h, |ui| {
                if let Some(Message { text, tone, caret }) = msg {
                    let color = match tone {
                        Tone::Normal => pal.text_fg,
                        Tone::Weak => pal.weak_fg,
                        Tone::Warn => pal.warn_fg,
                        Tone::Error => pal.error_fg,
                    };
                    // A cut label shows all of its text as a tooltip itself.
                    let typed = caret.map(|at| {
                        let font = egui::TextStyle::Body.resolve(ui.style());
                        let before = text[..at].to_string();
                        ui.fonts(|f| f.layout_no_wrap(before, font, color)).size().x
                    });
                    let label = egui::Label::new(egui::RichText::new(text).color(color)).truncate();
                    let rect = ui.add(label).rect;
                    if let Some(w) = typed {
                        let x = (rect.left() + w).min(rect.right()) + CARET_GAP;
                        let stroke = egui::Stroke::new(1.0_f32, color);
                        ui.painter().vline(x, rect.y_range(), stroke);
                    }
                }
            });
        });
    });
    out
}

fn zone(ui: &mut egui::Ui, w: f32, h: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(w, h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_width(w);
            add(ui);
        },
    );
}

fn accent_name(accent: Accent) -> &'static str {
    match accent {
        Accent::Blue => "파랑",
        Accent::Teal => "청록",
        Accent::Green => "초록",
        Accent::Violet => "보라",
        Accent::Magenta => "자홍",
    }
}

/// One line: a swatch per accent color, a check mark on the chosen one and
/// its name (the color alone does not tell).
fn accent_row(ui: &mut egui::Ui, accent: &mut Accent, pal: &Palette) {
    ui.horizontal(|ui| {
        ui.label("강조색");
        for option in Accent::ALL {
            if swatch(ui, option, *accent == option, pal).clicked() {
                *accent = option;
            }
        }
        ui.label(egui::RichText::new(accent_name(*accent)).color(pal.weak_fg));
    });
}

fn swatch(ui: &mut egui::Ui, accent: Accent, chosen: bool, pal: &Palette) -> egui::Response {
    let side = ui.spacing().interact_size.y;
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::click());
    let name = accent_name(accent);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, chosen, name)
    });
    let radius = egui::CornerRadius::same(6);
    let own = Palette::of(ui.visuals().dark_mode, accent);
    // Smaller than its click area; full size under the pointer.
    let grow = if resp.hovered() { 0.0 } else { 2.0 };
    ui.painter()
        .rect_filled(rect.shrink(grow), radius, own.cursor_bg);
    if chosen {
        let at = |x: f32, y: f32| rect.center() + egui::vec2(x, y) * side;
        let check = vec![at(-0.18, 0.01), at(-0.05, 0.14), at(0.19, -0.13)];
        let stroke = egui::Stroke::new(2.0_f32, own.cursor_fg);
        ui.painter().add(egui::Shape::line(check, stroke));
    }
    if resp.has_focus() {
        super::buttons::focus_ring(ui, rect.shrink(2.0), radius, pal);
    }
    resp.on_hover_text(name)
}

fn prefs_menu(ui: &mut egui::Ui, prefs: &mut ViewPrefs, pal: &Palette) -> Option<MenuAction> {
    ui.label("테마");
    ui.radio_value(&mut prefs.theme, Theme::System, "시스템 설정 따름");
    ui.radio_value(&mut prefs.theme, Theme::Light, "라이트");
    ui.radio_value(&mut prefs.theme, Theme::Dark, "다크");
    accent_row(ui, &mut prefs.accent, pal);
    ui.separator();
    ui.checkbox(&mut prefs.show_sidebar, "사이드바")
        .on_hover_text(super::sidebar::TOGGLE_KEYS);
    ui.checkbox(&mut prefs.show_drive_tabs, "드라이브 탭");
    ui.checkbox(&mut prefs.show_tab_bar_always, "탭이 1개여도 탭 바 표시");
    ui.checkbox(&mut prefs.show_hidden, "숨김 파일 표시");
    ui.separator();
    ui.checkbox(&mut prefs.confirm_trash, "휴지통으로 보내기 전에 묻기");
    if crate::platform::shell::KIND == crate::platform::shell::Kind::Windows {
        ui.checkbox(
            &mut prefs.right_click_shell_menu,
            "우클릭하면 Windows 메뉴 바로 열기",
        )
        .on_hover_text("Shift+우클릭은 rust-pane 메뉴");
    }
    ui.separator();
    let mut chosen = None;
    if ui.button("F4 연결 앱…").clicked() {
        chosen = Some(MenuAction::ExternalApps);
    }
    ui.separator();
    if ui.button("설정 내보내기…").clicked() {
        chosen = Some(MenuAction::Export);
    }
    if ui.button("설정 가져오기…").clicked() {
        chosen = Some(MenuAction::Import);
    }
    ui.separator();
    if ui.button("정보…").clicked() {
        chosen = Some(MenuAction::About);
    }
    if chosen.is_some() {
        ui.close();
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    fn pane_info_splits_folders_and_files_without_selection() {
        assert_eq!(pane_info(3, 10, None), "폴더 3개, 파일 10개");
        assert_eq!(pane_info(0, 0, None), "폴더 0개, 파일 0개");
        assert_eq!(
            pane_info(3, 10, Some((2, "1.5 KB".into()))),
            "항목 13개 · 선택 2개 (1.5 KB)"
        );
    }

    fn err(text: &str) -> Notice {
        Notice {
            text: text.into(),
            error: true,
        }
    }

    #[test]
    fn search_beats_notice_and_load_state() {
        let n = err("열 수 없습니다");
        let s = Search {
            text: "ab",
            failed: false,
        };
        let got = message(Some(s), Some(&n), &LoadState::Loading, 0);
        let want = Message {
            text: "검색: ab".into(),
            tone: Tone::Normal,
            caret: Some("검색: ab".len()),
        };
        assert_eq!(got, Some(want));
    }

    #[test]
    fn failed_search_is_error_with_words() {
        let s = Search {
            text: "zz",
            failed: true,
        };
        let m = message(Some(s), None, &LoadState::Ready, 0).unwrap();
        assert_eq!(m.tone, Tone::Error);
        assert!(m.text.contains("일치 없음"));
        // The caret is right after what was typed.
        assert_eq!(&m.text[..m.caret.unwrap()], "검색: zz");
    }

    #[test]
    fn notice_beats_load_state() {
        let n = Notice {
            text: "경로를 복사했습니다".into(),
            error: false,
        };
        let got = message(None, Some(&n), &LoadState::Loading, 3);
        assert_eq!(got, Some(Message::new("경로를 복사했습니다", Tone::Weak)));
        assert_eq!(
            message(None, Some(&err("x")), &LoadState::Ready, 0)
                .unwrap()
                .tone,
            Tone::Error
        );
    }

    #[test]
    fn load_state_messages() {
        assert_eq!(message(None, None, &LoadState::Ready, 0), None);
        assert_eq!(
            message(None, None, &LoadState::Ready, 2).unwrap().tone,
            Tone::Warn
        );
        let failed = LoadState::Failed {
            kind: io::ErrorKind::PermissionDenied,
            message: "denied".into(),
        };
        assert_eq!(
            message(None, None, &failed, 0),
            Some(Message::new("오류: denied", Tone::Error))
        );
    }

    /// Texts of the bar in a window `width` wide, with their boxes; the
    /// pointer rests on `hover`.
    fn drawn(
        width: f32,
        msg: &str,
        jobs: Option<&str>,
        hover: Option<egui::Pos2>,
    ) -> Vec<(String, egui::Rect)> {
        let ctx = egui::Context::default();
        super::super::theme::install_style(&ctx, Default::default());
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let mut prefs = ViewPrefs {
            theme: Theme::System,
            accent: Accent::Blue,
            show_hidden: true,
            show_sidebar: true,
            show_drive_tabs: true,
            show_tab_bar_always: true,
            confirm_trash: true,
            right_click_shell_menu: false,
        };
        let mut texts = Vec::new();
        for frame in 0..8 {
            let screen = egui::vec2(width, 500.0);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)),
                time: Some(f64::from(frame)),
                events: hover
                    .filter(|_| frame == 1)
                    .map(egui::Event::PointerMoved)
                    .into_iter()
                    .collect(),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                    let msg = Some(Message::new(msg, Tone::Weak));
                    let jobs = jobs.map(|j| (j.to_owned(), false));
                    status_bar(ui, "info", msg, jobs, &mut prefs, &pal);
                });
            });
            let shown = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => {
                    Some((t.galley.text().to_string(), t.visual_bounding_rect()))
                }
                _ => None,
            });
            texts = shown.collect();
        }
        texts
    }

    /// Main window's least width (`main.rs`).
    const MIN_WINDOW: f32 = 800.0;

    #[test]
    fn the_message_takes_all_the_room_beside_the_right_end() {
        let long = "x".repeat(400);
        for jobs in [None, Some("jobs jobs jobs jobs")] {
            for width in [MIN_WINDOW, 1000.0, 1300.0] {
                let texts = drawn(width, &long, jobs, None);
                let find = |t: &str| texts.iter().find(|(x, _)| x == t).unwrap().1;
                let msg = find(&long);
                // The leftmost thing of the right end.
                let next = find(jobs.unwrap_or("숨김 표시"));
                assert!(msg.right() <= next.left(), "{width}: {texts:?}");
                assert!(next.left() - msg.right() < 30.0, "{width}: {texts:?}");
                // Korean letters are as wide as the font is high; the test
                // fonts have none, so count.
                let hint = super::super::sidebar::NO_ROOM.chars().count() as f32 * 14.0;
                assert!(msg.width() >= hint, "{width}: {} < {hint}", msg.width());
            }
        }
    }

    #[test]
    fn a_cut_message_has_one_tooltip() {
        let long = "x".repeat(400);
        let at = drawn(MIN_WINDOW, &long, None, None)
            .into_iter()
            .find(|(t, _)| *t == long)
            .unwrap()
            .1
            .center();
        let texts = drawn(MIN_WINDOW, &long, None, Some(at));
        let shown = texts.iter().filter(|(t, _)| *t == long).count();
        assert_eq!(shown, 2, "the label and one tooltip");
    }

    /// A click on each swatch picks its color, and only one is chosen.
    #[test]
    fn swatches_pick_the_accent() {
        let ctx = egui::Context::default();
        super::super::theme::install_style(&ctx, Accent::Blue);
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let mut accent = Accent::Blue;
        let frame = |events: Vec<egui::Event>, accent: &mut Accent| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 100.0),
                )),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| accent_row(ui, accent, &pal));
            })
        };
        // Center of the swatch of `of`, by its fill.
        let place = |out: &egui::FullOutput, of: Accent| {
            let fill = Palette::of(ctx.style().visuals.dark_mode, of).cursor_bg;
            let mut rects = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == fill => Some(r.rect.center()),
                _ => None,
            });
            rects.next_back().unwrap()
        };
        for want in Accent::ALL.into_iter().rev() {
            let out = frame(vec![], &mut accent);
            let pos = place(&out, want);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(pos)], &mut accent);
            frame(vec![button(true)], &mut accent);
            frame(vec![button(false)], &mut accent);
            assert_eq!(accent, want);
            let out = frame(vec![], &mut accent);
            let checks = out
                .shapes
                .iter()
                .filter(|s| matches!(s.shape, egui::Shape::Path(_)))
                .count();
            assert_eq!(checks, 1, "one check mark");
        }
    }
}
