//! Draws one pane (path line, column header, detail list). Reports input as
//! [`PaneOutput`]; the caller changes state, so drawing stays side-effect
//! free apart from scrolling.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Modifiers, Rect, Sense, Stroke, StrokeKind,
    TextFormat, TextStyle, Ui, Vec2, text::LayoutJob,
};

use std::path::{Path, PathBuf};

use super::pane::{LoadState, Row, TabState};
use super::path_bar::{self, PathBarEvent, PathEdit};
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
        }
    }
}

const MARK_W: f32 = 14.0;
const ICON_W: f32 = 18.0;
const PAD: f32 = 6.0;
/// Half width of the draggable strip on a header column edge.
const EDGE_GRAB: f32 = 3.0;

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
    edit: Option<&mut PathEdit>,
    drives: Option<&[(PathBuf, String)]>,
    widths: ColumnWidths,
    active: bool,
    pal: &Palette,
) -> PaneOutput {
    let mut out = PaneOutput::default();
    let border = if active {
        Stroke::new(2.0_f32, pal.active_border)
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke
    };
    egui::Frame::new()
        .stroke(border)
        .inner_margin(2.0)
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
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
            list(ui, id, tab, widths, active, pal, &mut out);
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
    let h = ui.text_style_height(&TextStyle::Body) + 6.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, pal.header_bg);
    let cols = columns(rect, widths);
    let specs = [
        ("이름", SortKey::Name, Align2::LEFT_CENTER),
        ("확장자", SortKey::Extension, Align2::LEFT_CENTER),
        ("크기", SortKey::Size, Align2::RIGHT_CENTER),
        ("수정일", SortKey::Modified, Align2::LEFT_CENTER),
    ];
    let font = TextStyle::Body.resolve(ui.style());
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
            pal.text_fg,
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

fn list(
    ui: &mut Ui,
    id: Id,
    tab: &mut TabState,
    widths: ColumnWidths,
    active: bool,
    pal: &Palette,
    out: &mut PaneOutput,
) {
    let row_h = ui.text_style_height(&TextStyle::Body) + 6.0;
    let area = ui.available_rect_before_wrap();
    out.list_rect = area;
    // Registered before the rows, so rows win the hit test and this only
    // sees clicks on empty space.
    let bg = ui.interact(area, id.with("list-bg"), Sense::CLICK);
    if bg.clicked() {
        out.clicked_empty = true;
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
    let output = scroll.show_rows(ui, row_h, tab.row_count(), |ui, range| {
        for index in range {
            let (rect, resp) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::CLICK);
            if resp.double_clicked() {
                out.double_clicked_row = Some(index);
                out.interacted = true;
            } else if resp.clicked() {
                let mods = ui.input(|i| i.modifiers);
                out.clicked_row = Some((index, mods));
                out.interacted = true;
            }
            if let Some(row) = tab.row(index) {
                let is_cursor = index == tab.cursor();
                let selected = matches!(row, Row::Entry(e) if tab.is_selected(e));
                let cut = paint_row(
                    ui, rect, row, widths, is_cursor, selected, active, pal, &font, base,
                );
                // Full name (with extension) only when the row shortened it.
                if let (true, Row::Entry(e)) = (cut, row) {
                    resp.on_hover_text(name::display(&e.name));
                }
            }
        }
    });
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

/// Paints one row; `true` when the name or extension was shortened.
#[allow(clippy::too_many_arguments)]
fn paint_row(
    ui: &Ui,
    rect: Rect,
    row: Row<'_>,
    widths: ColumnWidths,
    is_cursor: bool,
    selected: bool,
    active: bool,
    pal: &Palette,
    font: &FontId,
    size_base: u64,
) -> bool {
    let painter = ui.painter();
    if is_cursor && active {
        painter.rect_filled(rect, CornerRadius::same(2), pal.cursor_bg);
    } else if selected {
        painter.rect_filled(rect, CornerRadius::ZERO, pal.selected_bg);
    }
    if is_cursor && !active {
        painter.rect_stroke(
            rect.shrink(0.5),
            CornerRadius::same(2),
            Stroke::new(1.0_f32, pal.cursor_outline),
            StrokeKind::Inside,
        );
    }

    let hidden = matches!(row, Row::Entry(e) if e.hidden);
    let fg = if is_cursor && active {
        pal.cursor_fg
    } else if selected {
        pal.selected_fg
    } else if hidden {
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
        pal,
    );

    let text_left = name_col.left() + MARK_W + ICON_W + 2.0;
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
    let size = if e.is_dir() {
        "<DIR>".to_string()
    } else {
        e.size
            .map(|s| format::size(s, size_base))
            .unwrap_or_default()
    };
    let date = e.modified.map(format::modified).unwrap_or_default();
    (name::display(e.stem()), ext, size, date)
}

/// Simple vector shapes instead of emoji icons: filled tab-folder for
/// folders, outlined sheet for files.
fn paint_icon(ui: &Ui, center: egui::Pos2, text_size: f32, is_dir: bool, pal: &Palette) {
    let s = text_size * 0.75;
    let painter = ui.painter();
    if is_dir {
        let body = Rect::from_center_size(center + Vec2::new(0.0, s * 0.08), Vec2::new(s, s * 0.7));
        let tab = Rect::from_min_size(
            body.left_top() - Vec2::new(0.0, s * 0.15),
            Vec2::new(s * 0.45, s * 0.2),
        );
        painter.rect_filled(tab, CornerRadius::same(1), pal.folder_icon);
        painter.rect_filled(body, CornerRadius::same(1), pal.folder_icon);
    } else {
        let sheet = Rect::from_center_size(center, Vec2::new(s * 0.7, s * 0.9));
        painter.rect_stroke(
            sheet,
            CornerRadius::same(1),
            Stroke::new(1.0_f32, pal.file_icon),
            StrokeKind::Inside,
        );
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
