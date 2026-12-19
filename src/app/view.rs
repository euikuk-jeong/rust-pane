//! Draws one pane (path line, column header, detail list). Reports input as
//! [`PaneOutput`]; the caller changes state, so drawing stays side-effect
//! free apart from scrolling.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Modifiers, Pos2, Rect, Sense, Stroke,
    StrokeKind, TextFormat, TextStyle, Ui, Vec2, text::LayoutJob,
};

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::pane::{LoadState, Row, TabState};
use super::path_bar::{self, PathBarEvent, PathEdit};
use super::rename::RenameEdit;
use super::tab_bar::{self, TabEvent, TabInfo};
use super::theme::Palette;
use super::{elide, layout};
use crate::config::ColumnWidths;
use crate::filesystem::listing::Entry;
use crate::filesystem::sort::SortKey;
use crate::filesystem::{format, name};
use crate::platform;

#[derive(Debug)]
pub struct PaneOutput {
    /// Any click inside the pane: make it the active pane.
    pub interacted: bool,
    pub clicked_row: Option<(usize, Modifiers)>,
    pub double_clicked_row: Option<usize>,
    pub clicked_empty: bool,
    pub sort_clicked: Option<SortKey>,
    pub drive_clicked: Option<PathBuf>,
    /// New column widths (header edge dragged or reset).
    pub columns: Option<ColumnWidths>,
    /// Full rows that fit in the list (for PageUp/PageDown).
    pub page_rows: usize,
    pub path_events: Vec<PathBarEvent>,
    /// Where the path bar is (recent-paths popup opens below it).
    pub path_bar_rect: Rect,
    /// Where the list is (IME candidate window placement).
    pub list_rect: Rect,
    pub rename: Option<RenameEvent>,
    /// Rows dragged from the other pane and released on this one.
    pub dropped: Option<DragFiles>,
    /// Middle click on a row: a folder opens in a new tab.
    pub middle_clicked_row: Option<usize>,
    /// Right click in the list: on a row (`Some`) or empty space, and
    /// where the pointer was.
    pub context_menu: Option<(Option<usize>, Pos2)>,
    /// The cursor row on screen, if drawn (`Shift+F10` menu opens there).
    pub cursor_rect: Option<Rect>,
    pub tab_events: Vec<TabEvent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameEvent {
    /// `Enter` in the field.
    Commit,
    /// `Esc`, a click elsewhere, or the row went away.
    Cancel,
}

/// Drag and drop payload: rows dragged out of pane `from`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragFiles {
    pub from: Id,
    pub paths: Vec<PathBuf>,
}

impl Default for PaneOutput {
    fn default() -> Self {
        Self {
            interacted: false,
            clicked_row: None,
            double_clicked_row: None,
            clicked_empty: false,
            sort_clicked: None,
            drive_clicked: None,
            columns: None,
            page_rows: 1,
            path_events: Vec::new(),
            path_bar_rect: Rect::NOTHING,
            list_rect: Rect::NOTHING,
            rename: None,
            dropped: None,
            middle_clicked_row: None,
            context_menu: None,
            cursor_rect: None,
            tab_events: Vec::new(),
        }
    }
}

/// Text field id for the inline rename in pane `id`.
pub fn rename_field_id(id: Id) -> Id {
    id.with("rename")
}

const MARK_W: f32 = 14.0;
const ICON_W: f32 = 20.0;
const PAD: f32 = 6.0;
/// Half width of the draggable strip on a header column edge.
const EDGE_GRAB: f32 = 3.0;
/// Frames the renamed row may stay undrawn before editing ends.
const RENAME_HIDDEN_FRAMES: u8 = 3;

/// Column rects inside a row: name, extension, size, date.
fn columns(row: Rect, widths: ColumnWidths) -> [Rect; 4] {
    let e = layout::column_edges(row.left(), row.right(), widths);
    let span = |l: f32, r: f32| Rect::from_x_y_ranges(l..=r, row.y_range());
    [
        span(e[0], e[1]),
        span(e[1], e[2]),
        span(e[2], e[3]),
        span(e[3], e[4]),
    ]
}

/// The width a header edge resizes: edge 0 = extension, 1 = size,
/// 2 = modified (the column right of the edge).
fn width_mut(w: &mut ColumnWidths, edge: usize) -> &mut f32 {
    match edge {
        0 => &mut w.extension,
        1 => &mut w.size,
        _ => &mut w.modified,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn pane_ui(
    ui: &mut Ui,
    id: Id,
    tab: &mut TabState,
    tabs: Option<(&[TabInfo], usize)>,
    edit: Option<&mut PathEdit>,
    rename: Option<&mut RenameEdit>,
    cut_names: Option<&HashSet<OsString>>,
    drives: Option<&[(PathBuf, String)]>,
    widths: ColumnWidths,
    active: bool,
    pal: &Palette,
) -> PaneOutput {
    let mut out = PaneOutput::default();
    // A card per pane; the accent outline marks the active one.
    let border = if active {
        Stroke::new(1.5_f32, pal.active_border)
    } else {
        Stroke::new(1.0_f32, pal.pane_border)
    };
    egui::Frame::new()
        .fill(pal.list_bg)
        .stroke(border)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(4.0)
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if let Some((infos, active_tab)) = tabs {
                out.tab_events = tab_bar::tab_bar(ui, id, infos, active_tab, pal);
                if !out.tab_events.is_empty() {
                    out.interacted = true;
                }
            }
            if let Some(drives) = drives {
                drive_tabs(ui, drives, &tab.path, &mut out);
            }
            let (events, rect) = path_bar::path_bar(ui, id, &tab.path, edit, active, pal);
            if events.contains(&PathBarEvent::Activated) {
                out.interacted = true;
            }
            out.path_events = events;
            out.path_bar_rect = rect;
            header(ui, id, tab, widths, pal, &mut out);
            list(
                ui, id, tab, rename, cut_names, widths, active, pal, &mut out,
            );
        });
    out
}

/// One button per volume (path, label); the one holding the pane's folder
/// is selected.
fn drive_tabs(ui: &mut Ui, drives: &[(PathBuf, String)], current: &Path, out: &mut PaneOutput) {
    let paths: Vec<PathBuf> = drives.iter().map(|(p, _)| p.clone()).collect();
    let selected = layout::best_match(&paths, current);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (i, (drive, label)) in drives.iter().enumerate() {
            let resp = ui
                .add(egui::Button::selectable(selected == Some(i), label.as_str()).small())
                .on_hover_text(name::display(drive.as_os_str()));
            if resp.clicked() {
                out.drive_clicked = Some(drive.clone());
                out.interacted = true;
            }
        }
    });
}

fn header(
    ui: &mut Ui,
    id: Id,
    tab: &TabState,
    widths: ColumnWidths,
    pal: &Palette,
    out: &mut PaneOutput,
) {
    let h = ui.text_style_height(&TextStyle::Body) + 8.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
    // Flat header: smaller muted labels over a hairline.
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0_f32, pal.pane_border),
    );
    let cols = columns(rect, widths);
    let specs = [
        ("이름", SortKey::Name, Align2::LEFT_CENTER),
        ("확장자", SortKey::Extension, Align2::LEFT_CENTER),
        ("크기", SortKey::Size, Align2::RIGHT_CENTER),
        ("수정일", SortKey::Modified, Align2::LEFT_CENTER),
    ];
    let body = TextStyle::Body.resolve(ui.style());
    let font = FontId::new(body.size - 1.0, body.family);
    for (col, (label, key, align)) in cols.into_iter().zip(specs) {
        let resp = ui.interact(col, id.with(("sort", label)), Sense::CLICK);
        if resp.clicked() {
            out.sort_clicked = Some(key);
            out.interacted = true;
        }
        let arrow = match (tab.sort.key == key, tab.sort.descending) {
            (false, _) => "",
            (true, false) => " ▲",
            (true, true) => " ▼",
        };
        let pos = match align {
            Align2::RIGHT_CENTER => col.right_center() - Vec2::new(PAD, 0.0),
            _ => col.left_center() + Vec2::new(PAD, 0.0),
        };
        ui.painter().with_clip_rect(col).text(
            pos,
            align,
            format!("{label}{arrow}"),
            font.clone(),
            pal.weak_fg,
        );
    }
    column_edges(ui, id, rect, widths, pal, out);
}

/// Draggable edges left of the extension, size and modified columns;
/// double-click restores the default width. Registered after the sort
/// areas, so they win the hit test on their strip.
fn column_edges(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    widths: ColumnWidths,
    pal: &Palette,
    out: &mut PaneOutput,
) {
    let edges = layout::column_edges(rect.left(), rect.right(), widths);
    let mut defaults = ColumnWidths::default();
    let mut changed = widths;
    for k in 0..3 {
        let x = edges[k + 1];
        let strip = Rect::from_x_y_ranges(x - EDGE_GRAB..=x + EDGE_GRAB, rect.y_range());
        let edge_id = id.with(("column-edge", k));
        let resp = ui.interact(strip, edge_id, Sense::CLICK | Sense::DRAG);
        // The column's right edge at drag start, fixed for the drag.
        let anchor_id = edge_id.with("anchor");
        if resp.drag_started() {
            ui.data_mut(|d| d.insert_temp(anchor_id, edges[k + 2]));
        }
        if resp.double_clicked() {
            *width_mut(&mut changed, k) = *width_mut(&mut defaults, k);
        } else if resp.dragged() {
            let right = ui.data(|d| d.get_temp(anchor_id)).unwrap_or(edges[k + 2]);
            if let Some(pos) = resp.interact_pointer_pos() {
                let w = width_mut(&mut changed, k);
                *w = layout::dragged_width(right, pos.x, rect.left(), *w);
            }
        }
        if resp.drag_started() || resp.clicked() {
            out.interacted = true;
        }
        let hot = resp.hovered() || resp.dragged();
        if hot {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        let stroke = if hot {
            Stroke::new(2.0_f32, pal.active_border)
        } else {
            ui.visuals().widgets.noninteractive.bg_stroke
        };
        ui.painter().vline(x, rect.y_range().shrink(3.0), stroke);
    }
    if changed != widths {
        out.columns = Some(changed);
    }
}

/// Scroll state kept between frames: offset and viewport height.
#[derive(Clone, Copy, Default)]
struct ScrollMemo {
    offset: f32,
    height: f32,
}

#[allow(clippy::too_many_arguments)]
fn list(
    ui: &mut Ui,
    id: Id,
    tab: &mut TabState,
    mut rename: Option<&mut RenameEdit>,
    cut_names: Option<&HashSet<OsString>>,
    widths: ColumnWidths,
    active: bool,
    pal: &Palette,
    out: &mut PaneOutput,
) {
    let row_h = ui.text_style_height(&TextStyle::Body) + 8.0;
    let area = ui.available_rect_before_wrap();
    out.list_rect = area;
    // Registered before the rows, so rows win the hit test and this only
    // sees clicks on empty space.
    let bg = ui.interact(area, id.with("list-bg"), Sense::CLICK);
    if bg.clicked() {
        out.clicked_empty = true;
        out.interacted = true;
    } else if bg.secondary_clicked() {
        let pos = bg.interact_pointer_pos().unwrap_or(area.left_top());
        out.context_menu = Some((None, pos));
        out.interacted = true;
    }

    let memo_id = id.with("scroll");
    let memo: ScrollMemo = ui.data(|d| d.get_temp(memo_id)).unwrap_or_default();
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(id.with("rows"))
        .auto_shrink(false);
    // Rows touch: the cursor and selection bands read as one block, and a
    // row's y is simply index × height.
    ui.spacing_mut().item_spacing.y = 0.0;
    if tab.scroll_to_cursor && memo.height > 0.0 {
        tab.scroll_to_cursor = false;
        let top = tab.cursor() as f32 * row_h;
        let bottom = top + row_h;
        if top < memo.offset {
            scroll = scroll.vertical_scroll_offset(top);
        } else if bottom > memo.offset + memo.height {
            scroll = scroll.vertical_scroll_offset(bottom - memo.height);
        }
    }

    let font = TextStyle::Body.resolve(ui.style());
    let base = platform::SIZE_UNIT_BASE;
    let mut rename_drawn = false;
    let output = scroll.show_rows(ui, row_h, tab.row_count(), |ui, range| {
        for index in range {
            let (rect, resp) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), row_h),
                Sense::CLICK | Sense::DRAG,
            );
            if resp.double_clicked() {
                out.double_clicked_row = Some(index);
                out.interacted = true;
            } else if resp.middle_clicked() {
                out.middle_clicked_row = Some(index);
                out.interacted = true;
            } else if resp.secondary_clicked() {
                let pos = resp.interact_pointer_pos().unwrap_or(rect.left_bottom());
                out.context_menu = Some((Some(index), pos));
                out.interacted = true;
            } else if resp.clicked() {
                let mods = ui.input(|i| i.modifiers);
                out.clicked_row = Some((index, mods));
                out.interacted = true;
            }
            let Some(row) = tab.row(index) else {
                continue;
            };
            if let (true, Row::Entry(e)) = (resp.drag_started(), row) {
                // A selected row drags the whole selection; another row
                // drags itself only.
                let names = if tab.is_selected(e) {
                    tab.operation_names()
                } else {
                    vec![e.name.clone()]
                };
                let paths = names.iter().map(|n| tab.path.join(n)).collect();
                resp.dnd_set_drag_payload(DragFiles { from: id, paths });
            }
            let is_cursor = index == tab.cursor();
            if is_cursor {
                out.cursor_rect = Some(rect);
            }
            let selected = matches!(row, Row::Entry(e) if tab.is_selected(e));
            let dimmed =
                matches!((row, cut_names), (Row::Entry(e), Some(c)) if c.contains(&e.name));
            let look = RowLook {
                is_cursor,
                selected,
                active,
                dimmed,
                stripe: index % 2 == 1,
            };
            let cut = paint_row(ui, rect, row, widths, look, pal, &font, base);
            let editing = match (&mut rename, row) {
                (Some(edit), Row::Entry(e)) if e.name == edit.original => Some(edit),
                _ => None,
            };
            if let Some(edit) = editing {
                rename_drawn = true;
                if let Some(event) = rename_field(ui, id, edit_rect(rect, widths), edit, pal) {
                    out.rename = Some(event);
                }
            } else if let (true, Row::Entry(e)) = (cut, row) {
                // Full name (with extension) only when the row shortened it.
                resp.on_hover_text(name::display(&e.name));
            }
        }
    });
    // The row scrolled away or vanished (refresh): editing ends. A few
    // frames of grace, as the first scroll to the row may take a frame.
    if let Some(edit) = rename {
        if rename_drawn {
            edit.hidden_frames = 0;
        } else {
            edit.hidden_frames += 1;
            if edit.hidden_frames > RENAME_HIDDEN_FRAMES {
                out.rename = Some(RenameEvent::Cancel);
            } else {
                ui.ctx().request_repaint();
            }
        }
    }
    if let Some(files) = bg.dnd_release_payload::<DragFiles>() {
        if files.from != id {
            out.dropped = Some((*files).clone());
            out.interacted = true;
        }
    }
    if bg
        .dnd_hover_payload::<DragFiles>()
        .is_some_and(|f| f.from != id)
    {
        ui.painter().rect_stroke(
            area.shrink(1.0),
            CornerRadius::same(2),
            Stroke::new(2.0_f32, pal.active_border),
            StrokeKind::Inside,
        );
    }
    ui.data_mut(|d| {
        d.insert_temp(
            memo_id,
            ScrollMemo {
                offset: output.state.offset.y,
                height: output.inner_rect.height(),
            },
        )
    });
    // Remember the viewport even on the first frame, then honor the request.
    if tab.scroll_to_cursor {
        ui.ctx().request_repaint();
    }
    out.page_rows = ((output.inner_rect.height() / row_h).floor() as usize).max(1);

    if let Some(msg) = empty_message(tab) {
        let (text, color) = msg;
        let color = if color { pal.error_fg } else { pal.weak_fg };
        let below = area.top() + tab.row_count() as f32 * row_h + 3.0 * row_h;
        ui.painter().text(
            egui::pos2(area.center().x, below.min(area.bottom() - row_h)),
            Align2::CENTER_CENTER,
            text,
            font,
            color,
        );
    }
}

/// Message for a list without entries; `true` = error color.
fn empty_message(tab: &TabState) -> Option<(String, bool)> {
    match &tab.load {
        LoadState::Loading if tab.entry_count() == 0 => Some(("불러오는 중…".into(), false)),
        LoadState::Loading => None,
        LoadState::Ready if tab.entry_count() == 0 => Some(("빈 폴더".into(), false)),
        LoadState::Ready => None,
        LoadState::Failed { kind, message } => {
            let text = match kind {
                std::io::ErrorKind::PermissionDenied => "접근 권한이 없습니다".to_string(),
                std::io::ErrorKind::NotFound => "폴더가 없습니다".to_string(),
                _ => format!("폴더를 읽을 수 없습니다: {message}"),
            };
            Some((text, true))
        }
    }
}

#[derive(Clone, Copy)]
struct RowLook {
    is_cursor: bool,
    selected: bool,
    /// The pane is the active one.
    active: bool,
    /// On the clipboard to be moved (`Cmd/Ctrl+X`).
    dimmed: bool,
    /// Every other row gets the stripe background.
    stripe: bool,
}

/// Corner radius of the cursor pill.
const PILL_RADIUS: u8 = 5;

/// Paints one row; `true` when the name or extension was shortened.
#[allow(clippy::too_many_arguments)]
fn paint_row(
    ui: &Ui,
    rect: Rect,
    row: Row<'_>,
    widths: ColumnWidths,
    look: RowLook,
    pal: &Palette,
    font: &FontId,
    size_base: u64,
) -> bool {
    let RowLook {
        is_cursor,
        selected,
        active,
        dimmed,
        stripe,
    } = look;
    let painter = ui.painter();
    if stripe {
        painter.rect_filled(rect, CornerRadius::ZERO, pal.stripe_bg);
    }
    // Selection is a flat band (adjacent rows join); the cursor is a pill
    // on top: accent in the active pane, gray in the other.
    if selected {
        painter.rect_filled(rect, CornerRadius::ZERO, pal.selected_bg);
    }
    let on_accent = is_cursor && active;
    if is_cursor {
        let fill = if active {
            pal.cursor_bg
        } else {
            pal.cursor_inactive_bg
        };
        painter.rect_filled(
            rect.shrink2(Vec2::new(2.0, 1.0)),
            CornerRadius::same(PILL_RADIUS),
            fill,
        );
    }

    let hidden = matches!(row, Row::Entry(e) if e.hidden);
    let fg = if is_cursor && active {
        pal.cursor_fg
    } else if selected {
        pal.selected_fg
    } else if hidden || dimmed {
        pal.hidden_fg
    } else {
        pal.text_fg
    };

    let [name_col, ext_col, size_col, date_col] = columns(rect, widths);
    if selected {
        painter.text(
            name_col.left_center() + Vec2::new(3.0, 0.0),
            Align2::LEFT_CENTER,
            "●",
            FontId::proportional(font.size * 0.6),
            fg,
        );
    }
    let is_dir = match row {
        Row::Parent => true,
        Row::Entry(e) => e.is_dir(),
    };
    paint_icon(
        ui,
        name_col.left_center() + Vec2::new(MARK_W + ICON_W / 2.0, 0.0),
        font.size,
        is_dir,
        on_accent,
        pal,
    );

    let text_left = name_col.left() + MARK_W + ICON_W + 4.0;
    let name_rect = Rect::from_x_y_ranges(text_left..=name_col.right() - PAD, rect.y_range());
    let (name_text, ext_text, size_text, date_text) = match row {
        Row::Parent => (
            "..".to_string(),
            String::new(),
            String::new(),
            String::new(),
        ),
        Row::Entry(e) => cells(e, size_base),
    };
    let inner = |c: Rect| c.shrink2(Vec2::new(PAD, 0.0));
    let name_cut = elide::middle(&name_text, fits_in(ui, font, name_rect.width()));
    let ext_cut = elide::end(&ext_text, fits_in(ui, font, inner(ext_col).width()));
    let shown = |cut: &Option<String>, full: &str| cut.as_deref().unwrap_or(full).to_owned();
    cell(
        ui,
        name_rect,
        &shown(&name_cut, &name_text),
        font,
        fg,
        hidden,
        Align2::LEFT_CENTER,
    );
    cell(
        ui,
        inner(ext_col),
        &shown(&ext_cut, &ext_text),
        font,
        fg,
        hidden,
        Align2::LEFT_CENTER,
    );
    cell(
        ui,
        inner(size_col),
        &size_text,
        font,
        fg,
        false,
        Align2::RIGHT_CENTER,
    );
    cell(
        ui,
        inner(date_col),
        &date_text,
        font,
        fg,
        false,
        Align2::LEFT_CENTER,
    );
    name_cut.is_some() || ext_cut.is_some()
}

/// Where the rename field goes: name and extension columns, after the icon.
fn edit_rect(row: Rect, widths: ColumnWidths) -> Rect {
    let [name_col, ext_col, ..] = columns(row, widths);
    let left = name_col.left() + MARK_W + ICON_W;
    Rect::from_x_y_ranges(left..=ext_col.right().max(left + 40.0), row.y_range())
}

/// Inline rename field. `Enter` commits (the app checks the name), `F2`
/// cycles the selection, losing focus (Esc, click elsewhere) cancels.
fn rename_field(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    edit: &mut RenameEdit,
    pal: &Palette,
) -> Option<RenameEvent> {
    let field_id = rename_field_id(id);
    let mut event = None;
    if ui.memory(|m| m.has_focus(field_id)) {
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, egui::Key::Enter)) {
            event = Some(RenameEvent::Commit);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, egui::Key::F2)) {
            edit.cycle();
        }
    }
    let problem = edit.problem();
    let before = edit.text.clone();
    let output = ui
        .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            let mut field = egui::TextEdit::singleline(&mut edit.text)
                .id(field_id)
                .desired_width(rect.width())
                .margin(Vec2::new(2.0, 1.0));
            if problem.is_some() {
                field = field.text_color(pal.error_fg);
            }
            field.show(ui)
        })
        .inner;
    if edit.text != before {
        edit.error = None;
    }
    if std::mem::take(&mut edit.select_pending) {
        output.response.request_focus();
        let (start, end) = edit.selection();
        let mut state = output.state.clone();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(start),
                egui::text::CCursor::new(end),
            )));
        state.store(ui.ctx(), field_id);
    } else if output.response.lost_focus() && event.is_none() {
        event = Some(RenameEvent::Cancel);
    }
    // Live reason while the name is not allowed; stronger after Enter.
    if let Some(text) = edit.error.as_ref().or(problem.as_ref()) {
        output.response.show_tooltip_text(text.clone());
    }
    event
}

/// Whether a text fits `width` in `font` (one line), for [`elide`].
fn fits_in<'a>(ui: &'a Ui, font: &'a FontId, width: f32) -> impl Fn(&str) -> bool + 'a {
    move |s: &str| {
        let w = ui.fonts(|f| {
            f.layout_no_wrap(s.to_owned(), font.clone(), Color32::PLACEHOLDER)
                .size()
                .x
        });
        w <= width
    }
}

fn cells(e: &Entry, size_base: u64) -> (String, String, String, String) {
    let ext = e.extension().map(name::display).unwrap_or_default();
    // A folder has a size only once counted (`Alt+Shift+Enter`).
    let size = match e.size {
        Some(s) => format::size(s, size_base),
        None if e.is_dir() => "<DIR>".to_string(),
        None => String::new(),
    };
    let date = e.modified.map(format::modified).unwrap_or_default();
    (name::display(e.stem()), ext, size, date)
}

/// Simple vector shapes instead of emoji icons: tabbed folder (darker
/// back, lighter front) for folders, dog-eared sheet for files. On the
/// accent pill they turn light so they stay visible.
fn paint_icon(
    ui: &Ui,
    center: egui::Pos2,
    text_size: f32,
    is_dir: bool,
    on_accent: bool,
    pal: &Palette,
) {
    let s = text_size * 1.05;
    let painter = ui.painter();
    if is_dir {
        let front = if on_accent {
            pal.folder_icon.lerp_to_gamma(Color32::WHITE, 0.6)
        } else {
            pal.folder_icon
        };
        let back = front.lerp_to_gamma(Color32::BLACK, 0.18);
        let body =
            Rect::from_center_size(center + Vec2::new(0.0, s * 0.06), Vec2::new(s, s * 0.72));
        let tab = Rect::from_min_size(
            body.left_top() - Vec2::new(0.0, s * 0.12),
            Vec2::new(s * 0.42, s * 0.3),
        );
        painter.rect_filled(tab, CornerRadius::same(2), back);
        painter.rect_filled(body, CornerRadius::same(2), back);
        let lid = Rect::from_min_max(body.left_top() + Vec2::new(0.0, s * 0.14), body.max);
        painter.rect_filled(lid, CornerRadius::same(2), front);
    } else {
        let color = if on_accent {
            pal.cursor_fg
        } else {
            pal.file_icon
        };
        let sheet = Rect::from_center_size(center, Vec2::new(s * 0.7, s * 0.88));
        let fold = s * 0.22;
        let stroke = Stroke::new(1.2_f32, color);
        let corner = sheet.right_top();
        let outline = vec![
            sheet.left_top(),
            corner - Vec2::new(fold, 0.0),
            corner + Vec2::new(0.0, fold),
            sheet.right_bottom(),
            sheet.left_bottom(),
        ];
        painter.add(egui::Shape::closed_line(outline, stroke));
        painter.add(egui::Shape::line(
            vec![
                corner - Vec2::new(fold, 0.0),
                corner + Vec2::new(-fold, fold),
                corner + Vec2::new(0.0, fold),
            ],
            stroke,
        ));
    }
}

fn cell(
    ui: &Ui,
    rect: Rect,
    text: &str,
    font: &FontId,
    color: Color32,
    italics: bool,
    align: Align2,
) {
    if text.is_empty() || rect.width() <= 0.0 {
        return;
    }
    let mut job = LayoutJob::single_section(
        text.to_owned(),
        TextFormat {
            font_id: font.clone(),
            color,
            italics,
            ..Default::default()
        },
    );
    job.wrap.max_width = f32::INFINITY;
    let galley = ui.fonts(|f| f.layout_job(job));
    let pos = align.align_size_within_rect(galley.size(), rect).left_top();
    ui.painter().with_clip_rect(rect).galley(pos, galley, color);
}
