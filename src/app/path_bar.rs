//! Path bar: breadcrumb by default, text field while editing (`Alt+D`,
//! click on empty space). Reports what happened as [`PathBarEvent`]s; the
//! app resolves paths and navigates.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, EventFilter, Id, Key, LayerId, Modifiers, Order, Rect,
    Sense, Stroke, TextStyle, Ui, Vec2, text::CCursor, text_selection::CCursorRange,
};

use super::theme::Palette;
use crate::filesystem::name;

/// Editing state of one pane's path bar.
#[derive(Debug, Default)]
pub struct PathEdit {
    pub text: String,
    /// Display text known to stand for an exact path: the folder the field
    /// opened with, or the last chosen suggestion. The display text is
    /// NFC and lossy, so it cannot be turned back into such a path.
    anchor: Option<(String, PathBuf)>,
    /// The last `Enter` named no existing path.
    pub error: bool,
    /// Folder suggestions (`↓`), empty when the list is closed.
    pub completions: Vec<PathBuf>,
    pub selected: Option<usize>,
    /// Generation of the suggestion request in flight.
    pub pending_completions: Option<u64>,
    /// Generation of the `Enter` resolution in flight.
    pub pending_commit: Option<u64>,
    /// First frame: focus the field and select all.
    pub just_opened: bool,
}

impl PathEdit {
    pub fn new(path: &Path) -> Self {
        let text = name::display(path.as_os_str());
        Self {
            anchor: Some((text.clone(), path.to_path_buf())),
            text,
            just_opened: true,
            ..Self::default()
        }
    }

    /// For [`crate::filesystem::path_input::expand_anchored`].
    pub fn anchor(&self) -> Option<(&str, &Path)> {
        self.anchor.as_ref().map(|(t, p)| (t.as_str(), p.as_path()))
    }

    pub fn set_completions(&mut self, paths: Vec<PathBuf>) {
        self.pending_completions = None;
        self.selected = (!paths.is_empty()).then_some(0);
        self.completions = paths;
    }

    fn move_selection(&mut self, down: bool) {
        let n = self.completions.len();
        if n == 0 {
            return;
        }
        self.selected = Some(match (self.selected, down) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
    }

    /// Puts the chosen suggestion in the field, ending with a separator so
    /// the next `↓` lists inside it.
    fn accept(&mut self, index: usize) {
        if let Some(p) = self.completions.get(index) {
            let mut text = name::display(p.as_os_str());
            text.push(std::path::MAIN_SEPARATOR);
            self.anchor = Some((text.clone(), p.clone()));
            self.text = text;
        }
        self.completions.clear();
        self.selected = None;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathBarEvent {
    /// A breadcrumb piece was clicked.
    Navigate(PathBuf),
    BeginEdit,
    /// `Enter` in the field: resolve this text.
    Commit(String),
    Cancel,
    /// Right-click: copy the current folder path.
    CopyPath,
    /// `↓` with no list open: fill [`PathEdit::completions`].
    RequestCompletions,
    /// `Tab` in the field: leave it for the other pane.
    SwitchPane,
    /// Any click on the bar.
    Activated,
}

/// Breadcrumb pieces, root first: label and the path it leads to.
pub fn crumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = path
        .ancestors()
        .map(|a| {
            let label = match a.file_name() {
                Some(n) => name::display(n),
                None => name::display(a.as_os_str()),
            };
            (label, a.to_path_buf())
        })
        .filter(|(label, _)| !label.is_empty())
        .collect();
    out.reverse();
    out
}

/// Draws the bar in `rect` (the caller moves the cursor past the row).
pub fn path_bar(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    path: &Path,
    edit: Option<&mut PathEdit>,
    active: bool,
    pal: &Palette,
) -> Vec<PathBarEvent> {
    let mut events = Vec::new();
    match edit {
        Some(edit) => edit_field(ui, id, rect, edit, pal, &mut events),
        None => breadcrumb(ui, id, rect, path, active, pal, &mut events),
    }
    events
}

/// Text inset inside the path field.
const FIELD_PAD: f32 = 8.0;

fn breadcrumb(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    path: &Path,
    active: bool,
    pal: &Palette,
    events: &mut Vec<PathBarEvent>,
) {
    // Empty space: registered first so the pieces win their own clicks.
    let bg = ui.interact(rect, id.with("bar"), Sense::CLICK);
    if bg.clicked() {
        events.push(PathBarEvent::BeginEdit);
        events.push(PathBarEvent::Activated);
    }
    if bg.secondary_clicked() {
        events.push(PathBarEvent::CopyPath);
        events.push(PathBarEvent::Activated);
    }
    let painter = ui.painter_at(rect);
    // A field look (fill, outline), so it reads as clickable to edit; the
    // outline darkens on hover.
    let outline = if bg.hovered() {
        pal.weak_fg
    } else {
        pal.pane_border
    };
    painter.rect(
        rect.shrink(0.5),
        CornerRadius::same(6),
        pal.band_bg,
        Stroke::new(1.0_f32, outline),
        egui::StrokeKind::Inside,
    );

    let font = TextStyle::Body.resolve(ui.style());
    let text_color = if active { pal.text_fg } else { pal.weak_fg };
    let pieces = crumbs(path);
    let galleys: Vec<_> = pieces
        .iter()
        // Placeholder color: each piece gets its own color when painted
        // (a color baked in here wins over the one `painter.galley` gets).
        .map(|(label, _)| {
            ui.fonts(|f| f.layout_no_wrap(label.clone(), font.clone(), Color32::PLACEHOLDER))
        })
        .collect();
    let sep = ui.fonts(|f| f.layout_no_wrap(" › ".into(), font.clone(), pal.weak_fg));
    let ellipsis = ui.fonts(|f| f.layout_no_wrap("… ".into(), font.clone(), pal.weak_fg));

    // Show the tail when the whole path does not fit.
    let width_from = |start: usize| -> f32 {
        galleys[start..].iter().map(|g| g.size().x).sum::<f32>()
            + sep.size().x * (galleys.len() - start).saturating_sub(1) as f32
    };
    let avail = rect.width() - 2.0 * FIELD_PAD;
    let mut first = 0;
    while first + 1 < galleys.len() && width_from(first) + ellipsis.size().x > avail {
        first += 1;
    }

    let mut x = rect.left() + FIELD_PAD;
    let y = rect.center().y;
    if first > 0 {
        painter.galley(
            egui::pos2(x, y - ellipsis.size().y / 2.0),
            ellipsis.clone(),
            pal.weak_fg,
        );
        x += ellipsis.size().x;
    }
    let last = pieces.len().saturating_sub(1);
    for (i, ((_, target), galley)) in pieces.iter().zip(&galleys).enumerate().skip(first) {
        if i > first {
            painter.galley(
                egui::pos2(x, y - sep.size().y / 2.0),
                sep.clone(),
                pal.weak_fg,
            );
            x += sep.size().x;
        }
        let size = galley.size();
        let piece =
            Rect::from_min_size(egui::pos2(x, y - size.y / 2.0), size).expand2(Vec2::new(2.0, 2.0));
        let resp = ui.interact(piece, id.with(("crumb", i)), Sense::CLICK);
        if resp.hovered() {
            painter.rect_filled(piece, CornerRadius::same(3), pal.header_bg);
        }
        if resp.clicked() {
            events.push(PathBarEvent::Navigate(target.clone()));
            events.push(PathBarEvent::Activated);
        }
        if resp.secondary_clicked() {
            events.push(PathBarEvent::CopyPath);
            events.push(PathBarEvent::Activated);
        }
        // The current folder: full text color even in the inactive pane.
        let color = if i == last { pal.text_fg } else { text_color };
        painter.galley(egui::pos2(x, y - size.y / 2.0), galley.clone(), color);
        x += size.x;
    }
}

fn edit_field(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    edit: &mut PathEdit,
    pal: &Palette,
    events: &mut Vec<PathBarEvent>,
) {
    let field_id = id.with("edit");
    let focused = ui.memory(|m| m.has_focus(field_id));
    let list_open = !edit.completions.is_empty();

    // Keys the field would otherwise use itself (Enter/Esc end editing,
    // Tab is pane switching); taken before the field sees them.
    if focused {
        let take = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if take(Key::Enter) {
            match edit.selected.filter(|_| list_open) {
                Some(i) => {
                    edit.accept(i);
                    caret_to_end(ui.ctx(), field_id, &edit.text);
                }
                None => events.push(PathBarEvent::Commit(edit.text.clone())),
            }
        }
        if take(Key::Escape) {
            if list_open {
                edit.completions.clear();
                edit.selected = None;
            } else {
                events.push(PathBarEvent::Cancel);
            }
        }
        if take(Key::Tab) {
            events.push(PathBarEvent::SwitchPane);
        }
        if take(Key::ArrowDown) {
            if list_open {
                edit.move_selection(true);
            } else {
                events.push(PathBarEvent::RequestCompletions);
            }
        }
        if list_open && take(Key::ArrowUp) {
            edit.move_selection(false);
        }
    }

    let text_color = if edit.error {
        pal.error_fg
    } else {
        pal.text_fg
    };
    let mut field = egui::TextEdit::singleline(&mut edit.text)
        .id(field_id)
        .text_color(text_color)
        .desired_width(rect.width())
        // Same height as the field it replaces (E2E paneheader F2).
        .min_size(rect.size())
        .vertical_align(egui::Align::Center)
        .lock_focus(true);
    if edit.error {
        field = field.background_color(error_tint(pal));
    }
    let mut ui_field = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    let output = field.show(&mut ui_field);
    let resp = &output.response;

    if resp.has_focus() {
        // egui drops focus on Esc and moves it on arrows before the frame
        // starts unless the filter claims them; the field handles both
        // itself (above). Set after `show`, which installs its own filter.
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                field_id,
                EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            )
        });
    }

    if edit.just_opened {
        edit.just_opened = false;
        focus_select_all(ui.ctx(), &output, field_id, &edit.text);
    } else if !resp.has_focus() && !events.iter().any(|e| matches!(e, PathBarEvent::Commit(_))) {
        // A press on the suggestion list takes focus from the field; the
        // click completes on release. Otherwise: clicked elsewhere.
        let list = LayerId::new(Order::Foreground, completions_id(id));
        let on_list = !edit.completions.is_empty()
            && ui
                .input(|i| i.pointer.interact_pos())
                .and_then(|pos| ui.ctx().layer_id_at(pos))
                == Some(list);
        if !on_list {
            events.push(PathBarEvent::Cancel);
        } else if !ui.input(|i| i.pointer.any_down()) {
            // Released on the list but not on a row (scrollbar, frame).
            resp.request_focus();
        }
    }
    if resp.changed() {
        edit.error = false;
        edit.completions.clear();
        edit.selected = None;
        edit.pending_completions = None;
        edit.pending_commit = None;
    }
    if resp.clicked() {
        events.push(PathBarEvent::Activated);
    }

    if !edit.completions.is_empty() {
        completion_list(ui, id, rect, edit, pal);
    }
}

/// Focuses a text field and selects all of `text`, so typing replaces it.
/// egui only puts the cursor at the end on focus.
pub fn focus_select_all(
    ctx: &egui::Context,
    output: &egui::text_edit::TextEditOutput,
    id: Id,
    text: &str,
) {
    focus_select(ctx, output, id, 0, text.chars().count());
}

/// Focuses a text field and selects chars `start..end` of it.
pub fn focus_select(
    ctx: &egui::Context,
    output: &egui::text_edit::TextEditOutput,
    id: Id,
    start: usize,
    end: usize,
) {
    output.response.request_focus();
    let mut state = output.state.clone();
    state.cursor.set_char_range(Some(CCursorRange::two(
        CCursor::new(start),
        CCursor::new(end),
    )));
    state.store(ctx, id);
}

/// Puts a text field's caret after `text`. egui keeps the old caret when the
/// text is replaced from outside the field.
pub fn caret_to_end(ctx: &egui::Context, id: Id, text: &str) {
    let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    let end = CCursor::new(text.chars().count());
    state.cursor.set_char_range(Some(CCursorRange::one(end)));
    state.store(ctx, id);
}

fn error_tint(pal: &Palette) -> Color32 {
    pal.error_fg.gamma_multiply(0.15)
}

fn completions_id(pane_id: Id) -> Id {
    pane_id.with("completions")
}

fn completion_list(ui: &Ui, id: Id, below: Rect, edit: &mut PathEdit, pal: &Palette) {
    let mut clicked = None;
    egui::Area::new(completions_id(id))
        .order(egui::Order::Foreground)
        .fixed_pos(below.left_bottom())
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(below.width() - 12.0);
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        let row_h = ui.text_style_height(&TextStyle::Body) + 4.0;
                        let font = TextStyle::Body.resolve(ui.style());
                        for (i, p) in edit.completions.iter().enumerate() {
                            let (r, resp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), row_h),
                                Sense::CLICK,
                            );
                            let selected = edit.selected == Some(i);
                            if selected {
                                ui.painter()
                                    .rect_filled(r, CornerRadius::same(2), pal.cursor_bg);
                            } else if resp.hovered() {
                                ui.painter()
                                    .rect_filled(r, CornerRadius::same(2), pal.selected_bg);
                            }
                            let label = p.file_name().map(name::display).unwrap_or_default();
                            let color = if selected { pal.cursor_fg } else { pal.text_fg };
                            ui.painter().text(
                                r.left_center() + Vec2::new(6.0, 0.0),
                                Align2::LEFT_CENTER,
                                label,
                                font.clone(),
                                color,
                            );
                            if resp.clicked() {
                                clicked = Some(i);
                            }
                        }
                    });
            });
        });
    if let Some(i) = clicked {
        let field_id = id.with("edit");
        edit.accept(i);
        caret_to_end(ui.ctx(), field_id, &edit.text);
        ui.memory_mut(|m| m.request_focus(field_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn crumbs_unix() {
        let c = crumbs(Path::new("/home/user/문서"));
        let labels: Vec<_> = c.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["/", "home", "user", "문서"]);
        assert_eq!(c[2].1, Path::new("/home/user"));
        assert_eq!(crumbs(Path::new("/")).len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn crumbs_windows() {
        let c = crumbs(Path::new(r"C:\Users\me"));
        let labels: Vec<_> = c.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, [r"C:\", "Users", "me"]);
        assert_eq!(c[0].1, Path::new(r"C:\"));
    }

    #[test]
    fn crumbs_nfd_label_is_nfc() {
        let p = std::env::temp_dir().join("\u{1107}\u{1161}"); // 바 NFD
        assert_eq!(crumbs(&p).last().unwrap().0, "바");
    }

    #[test]
    fn completion_selection_wraps() {
        let mut e = PathEdit {
            completions: vec!["/a".into(), "/b".into()],
            ..PathEdit::default()
        };
        e.move_selection(true);
        assert_eq!(e.selected, Some(0));
        e.move_selection(false);
        assert_eq!(e.selected, Some(1));
        e.move_selection(true);
        assert_eq!(e.selected, Some(0));
    }

    #[test]
    fn accept_fills_text_with_separator() {
        let target = std::env::temp_dir().join("x");
        let mut e = PathEdit {
            completions: vec![target.clone()],
            selected: Some(0),
            ..PathEdit::default()
        };
        e.accept(0);
        assert!(e.completions.is_empty());
        assert_eq!(e.selected, None);
        assert!(e.text.ends_with(std::path::MAIN_SEPARATOR));
        assert_eq!(PathBuf::from(&e.text), target);
    }

    /// Where `draw` puts the field.
    const FIELD: Rect = Rect {
        min: egui::pos2(10.0, 10.0),
        max: egui::pos2(310.0, 34.0),
    };

    /// One frame of the bar being edited.
    fn draw(
        ctx: &egui::Context,
        edit: &mut PathEdit,
        events: Vec<egui::Event>,
    ) -> Vec<PathBarEvent> {
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut out = Vec::new();
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let id = Id::new("pane");
                out = path_bar(ui, id, FIELD, Path::new("/a"), Some(edit), true, &pal);
            });
        });
        out
    }

    fn key(key: Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    /// Typing goes on after a chosen suggestion, and `↓` lists again.
    #[test]
    fn the_caret_follows_a_chosen_suggestion() {
        let typed = || egui::Event::Text("Z".into());
        let at = FIELD.left_bottom() + Vec2::new(30.0, 14.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let by_enter = vec![vec![key(Key::Enter)], vec![typed()]];
        let in_one_frame = vec![vec![key(Key::Enter), typed()]];
        let by_click = vec![
            vec![egui::Event::PointerMoved(at)],
            vec![button(true)],
            vec![button(false)],
            vec![typed()],
        ];
        for frames in [by_enter, in_one_frame, by_click] {
            let ctx = egui::Context::default();
            let mut edit = PathEdit::new(Path::new("/a"));
            draw(&ctx, &mut edit, Vec::new());
            draw(&ctx, &mut edit, vec![key(Key::End)]);
            // Longer in chars than the opening text, and in bytes than chars.
            edit.set_completions(vec!["/a/문서".into()]);
            draw(&ctx, &mut edit, Vec::new());
            draw(&ctx, &mut edit, Vec::new());
            for events in frames {
                assert_eq!(draw(&ctx, &mut edit, events), []);
            }
            assert_eq!(edit.text, format!("/a/문서{}Z", std::path::MAIN_SEPARATOR));
            assert_eq!(
                draw(&ctx, &mut edit, vec![key(Key::ArrowDown)]),
                [PathBarEvent::RequestCompletions]
            );
        }
    }

    /// `Tab` leaves for the other pane; folders are suggested on `↓` only.
    #[test]
    fn tab_switches_panes_and_down_asks_for_folders() {
        for listed in [false, true] {
            let ctx = egui::Context::default();
            let mut edit = PathEdit::new(Path::new("/a"));
            if listed {
                edit.set_completions(vec!["/a/b".into(), "/a/c".into()]);
            }
            let mut draw = |events| draw(&ctx, &mut edit, events);
            draw(Vec::new());
            draw(Vec::new());
            assert_eq!(draw(vec![key(Key::Tab)]), [PathBarEvent::SwitchPane]);
            let down = draw(vec![key(Key::ArrowDown)]);
            if listed {
                assert_eq!(down, [], "moves in the list");
            } else {
                assert_eq!(down, [PathBarEvent::RequestCompletions]);
            }
        }
    }
}
