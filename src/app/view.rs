//! Draws one pane (path line, then the items in the tab's view: details
//! with a column header, list or thumbnails with a sort bar). Reports
//! input as [`PaneOutput`]; the caller changes state, so drawing stays
//! side-effect free apart from scrolling and thumbnail requests.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Modifiers, Pos2, Rect, Sense, Stroke,
    StrokeKind, TextFormat, TextStyle, Ui, Vec2, text::LayoutJob,
};

use std::collections::HashSet;
use std::ffi::OsString;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::command_line::{self, CommandEvent, CommandLine};
use super::glyphs::{self, Glyph};
use super::grid::{self, Steps};
use super::icons::Icons;
use super::pane::{LoadState, Row, TabState};
use super::path_bar::{self, PathBarEvent, PathEdit};
use super::rename::RenameEdit;
use super::sidebar;
use super::tab_bar::{self, TabEvent, TabInfo};
use super::theme::Palette;
use super::thumbs::{self, Thumbs};
use super::{elide, layout};
use crate::config::{ColumnWidths, ViewMode};
use crate::filesystem::listing::Entry;
use crate::filesystem::sort::SortKey;
use crate::filesystem::{format, name, preview};
use crate::platform;
use crate::platform::volumes::{Info, Space};

/// How the pane looks this frame (settings and state from the app).
#[derive(Debug, Clone, Copy)]
pub struct PaneLook {
    /// Details view column widths.
    pub columns: ColumnWidths,
    /// The active pane (accent outline, folder tab and cursor).
    pub active: bool,
    /// Thumbnail side in points.
    pub thumbnail_size: f32,
}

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
    /// How the arrow and page keys move in this frame's layout.
    pub steps: Steps,
    /// `Cmd/Ctrl+wheel` over the thumbnails: multiply their size.
    pub thumbnail_zoom: Option<f32>,
    pub path_events: Vec<PathBarEvent>,
    pub command_events: Vec<CommandEvent>,
    /// Where the path bar is (recent-paths popup opens below it).
    pub path_bar_rect: Rect,
    /// Where the list is (IME candidate window placement).
    pub list_rect: Rect,
    pub rename: Option<RenameEvent>,
    /// Rows dropped on this pane: on a folder row (into it, also from
    /// this pane) or on the list (into its folder, from the other pane).
    pub dropped: Option<(DragFiles, PathBuf)>,
    /// The folder a drop would go into now, while rows are dragged over
    /// this pane (the pointer hint says copy or move for it).
    pub drop_hover: Option<PathBuf>,
    /// The folder row under a drag, to outline after the rows.
    drop_row: Option<Rect>,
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
            steps: Steps::default(),
            thumbnail_zoom: None,
            path_events: Vec::new(),
            command_events: Vec::new(),
            path_bar_rect: Rect::NOTHING,
            list_rect: Rect::NOTHING,
            rename: None,
            dropped: None,
            drop_hover: None,
            drop_row: None,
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
    command: &mut CommandLine,
    history: &[String],
    rename: Option<&mut RenameEdit>,
    cut_names: Option<&HashSet<OsString>>,
    drives: Option<&[DriveTab]>,
    thumbs: &mut Thumbs,
    icons: &Icons,
    look: PaneLook,
    pal: &Palette,
) -> PaneOutput {
    let active = look.active;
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
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(CARD_INSET)
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            let gap = ui.spacing().item_spacing.y;
            ui.spacing_mut().item_spacing.y = 0.0;
            // Top band (drive buttons, folder tabs) on its own fill with a
            // hairline under it; the path field and the list below.
            if drives.is_some() || tabs.is_some() {
                let band = egui::Frame::new()
                    .fill(pal.band_bg)
                    .corner_radius(CornerRadius {
                        nw: CARD_RADIUS - CARD_INSET as u8,
                        ne: CARD_RADIUS - CARD_INSET as u8,
                        sw: 0,
                        se: 0,
                    })
                    .inner_margin(egui::Margin {
                        left: BODY_INSET,
                        right: BODY_INSET,
                        top: 4,
                        bottom: 4,
                    })
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = gap;
                        ui.set_width(ui.available_width());
                        if let Some(drives) = drives {
                            drive_tabs(ui, drives, &tab.path, pal, &mut out);
                        }
                        if let Some((infos, active_tab)) = tabs {
                            out.tab_events =
                                tab_bar::tab_bar(ui, id, infos, active_tab, active, pal);
                            if !out.tab_events.is_empty() {
                                out.interacted = true;
                            }
                        }
                    });
                let r = band.response.rect;
                ui.painter().hline(
                    r.x_range(),
                    r.bottom() - 0.5,
                    Stroke::new(1.0_f32, pal.pane_border),
                );
            }
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: BODY_INSET,
                    right: BODY_INSET,
                    top: 4,
                    bottom: 0,
                })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = gap;
                    ui.set_min_size(ui.available_size());
                    body(
                        ui, id, tab, edit, command, history, rename, cut_names, thumbs, icons,
                        look, pal, &mut out,
                    );
                });
        });
    out
}

/// Card corner radius and the gap between the card's edge and its band.
const CARD_RADIUS: u8 = 8;
const CARD_INSET: i8 = 2;
/// Side margin of the band and the body inside the card inset: together
/// the old 4 px around the list.
const BODY_INSET: i8 = 2;

/// Gap between the path field and the command field.
const PATH_GAP: f32 = 4.0;

/// Path and command fields, and the list in the current view mode.
#[allow(clippy::too_many_arguments)]
fn body(
    ui: &mut Ui,
    id: Id,
    tab: &mut TabState,
    edit: Option<&mut PathEdit>,
    command: &mut CommandLine,
    history: &[String],
    rename: Option<&mut RenameEdit>,
    cut_names: Option<&HashSet<OsString>>,
    thumbs: &mut Thumbs,
    icons: &Icons,
    look: PaneLook,
    pal: &Palette,
    out: &mut PaneOutput,
) {
    let PaneLook {
        columns: widths,
        active,
        ..
    } = look;
    let h = ui.text_style_height(&TextStyle::Body) + 8.0;
    let row = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), h));
    let command_width = command_line::width(row.width());
    let rect = row.with_max_x(row.right() - command_width - PATH_GAP);
    let events = path_bar::path_bar(ui, id, rect, &tab.path, edit, active, pal);
    if events.contains(&PathBarEvent::Activated) {
        out.interacted = true;
    }
    out.path_events = events;
    out.path_bar_rect = rect;
    let field = row.with_min_x(row.right() - command_width);
    out.command_events = command_line::command_field(ui, id, field, command, history);
    if out.command_events.contains(&CommandEvent::Activated) {
        out.interacted = true;
    }
    ui.advance_cursor_after_rect(row);
    ui.add_space(2.0);
    let body_size = TextStyle::Body.resolve(ui.style()).size;
    let items = Items {
        id,
        cut_names,
        active,
        pal,
        icons,
        dir: tab.path.clone(),
        icon_px: body_size * ICON_SCALE * ui.ctx().pixels_per_point(),
    };
    match tab.view {
        ViewMode::Details => {
            header(ui, id, tab, widths, pal, out);
            list(ui, &items, tab, rename, widths, out);
        }
        ViewMode::List => {
            sort_bar(ui, id, tab, pal, out);
            list_view(ui, &items, tab, rename, out);
        }
        ViewMode::Thumbnails => {
            sort_bar(ui, id, tab, pal, out);
            thumb_view(ui, &items, tab, rename, thumbs, look, out);
        }
    }
}

/// A button of the drive row.
pub struct DriveTab {
    pub path: PathBuf,
    pub label: String,
    /// What is known by now of its volume.
    pub info: Info,
}

/// A picture of a drive, then one chip per volume; the one holding the
/// pane's folder is raised (list fill, outline), and its space is at the
/// right end of the row. Neutral colors: in the band the accent belongs to
/// the active pane's folder tab.
fn drive_tabs(
    ui: &mut Ui,
    drives: &[DriveTab],
    current: &Path,
    pal: &Palette,
    out: &mut PaneOutput,
) {
    let paths: Vec<PathBuf> = drives.iter().map(|d| d.path.clone()).collect();
    let selected = layout::best_match(&paths, current);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let height = ui.text_style_height(&TextStyle::Body) + CHIP_PAD.y;
        glyphs::mark(ui, Glyph::Disk, height, pal.weak_fg).on_hover_text("드라이브");
        ui.add_space(tab_bar::MARK_GAP);
        for (i, drive) in drives.iter().enumerate() {
            let resp = drive_chip(ui, &drive.label, selected == Some(i), pal)
                .on_hover_text(sidebar::volume_hover(&drive.path, drive.info));
            if resp.clicked() {
                out.drive_clicked = Some(drive.path.clone());
                out.interacted = true;
            }
        }
        // A line of its own when the chips leave no room. By the widest
        // short text, not this drive's, so the list below stays in place
        // when the drive (or its free space) changes.
        let font = TextStyle::Small.resolve(ui.style());
        let galley = |text: String| {
            ui.painter()
                .layout_no_wrap(text, font.clone(), Color32::PLACEHOLDER)
        };
        let widest = galley("1023GB 남음".into()).size().x;
        let forms = selected.and_then(|i| {
            let drive = &drives[i];
            let space = drive.info.space?;
            Some((drive, space, sidebar::space_forms(space).map(&galley)))
        });
        if ui.available_size_before_wrap().x < SPACE_GAP + widest {
            ui.end_row();
            // Keeps the line without a space too.
            ui.allocate_exact_size(Vec2::new(0.0, height), Sense::hover());
        }
        if let Some((drive, space, forms)) = forms {
            let room = ui.available_size_before_wrap().x - SPACE_GAP;
            let fits = forms.iter().find(|g| g.size().x <= room);
            if let Some(text) = fits.or(forms.last()) {
                drive_space(ui, text.clone(), space, height, pal)
                    .on_hover_text(sidebar::volume_hover(&drive.path, drive.info));
            }
        }
    });
}

/// Least gap between the last drive chip and the space text.
const SPACE_GAP: f32 = 10.0;

/// The space of the pane's drive at the right end of the drive row: text,
/// and the bar of the sidebar under it.
fn drive_space(
    ui: &mut Ui,
    text: Arc<egui::Galley>,
    space: Space,
    height: f32,
    pal: &Palette,
) -> egui::Response {
    const BAR_GAP: f32 = 1.0;
    // The last point stays free: a full line could wrap by rounding.
    let end = 1.0;
    let size = Vec2::new(text.size().x, height);
    ui.add_space((ui.available_size_before_wrap().x - size.x - end).max(0.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let label = text.text().to_owned();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &label));
    let used = text.size().y + BAR_GAP + sidebar::BAR;
    let top = rect.top() + (height - used) / 2.0;
    let bar = Rect::from_min_size(
        Pos2::new(rect.left(), top + text.size().y + BAR_GAP),
        Vec2::new(rect.width(), sidebar::BAR),
    );
    ui.painter()
        .galley(Pos2::new(rect.left(), top), text, pal.weak_fg);
    sidebar::space_bar(ui.painter(), bar, space, pal);
    resp
}

const CHIP_PAD: Vec2 = Vec2::new(16.0, 6.0);

fn drive_chip(ui: &mut Ui, label: &str, selected: bool, pal: &Palette) -> egui::Response {
    let font = TextStyle::Body.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
    let size = galley.size() + CHIP_PAD;
    let (rect, resp) = ui.allocate_exact_size(size, Sense::CLICK);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
    });
    let (fill, stroke, fg) = if selected {
        (
            pal.list_bg,
            Stroke::new(1.0_f32, pal.pane_border),
            pal.text_fg,
        )
    } else if resp.hovered() {
        (pal.header_bg, Stroke::NONE, pal.text_fg)
    } else {
        (Color32::TRANSPARENT, Stroke::NONE, pal.weak_fg)
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(5),
        fill,
        stroke,
        StrokeKind::Inside,
    );
    if resp.has_focus() {
        painter.rect_stroke(
            rect,
            CornerRadius::same(5),
            Stroke::new(1.5_f32, pal.active_border),
            StrokeKind::Inside,
        );
    }
    painter.galley(rect.center() - galley.size() / 2.0, galley, fg);
    resp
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

/// What every view needs to draw and handle its items.
struct Items<'a> {
    id: Id,
    /// On the clipboard to be moved: drawn dimmed.
    cut_names: Option<&'a HashSet<OsString>>,
    active: bool,
    pal: &'a Palette,
    icons: &'a Icons,
    /// The tab's folder (icons of files with their own, by path).
    dir: PathBuf,
    /// Screen pixels of a row icon.
    icon_px: f32,
}

impl Items<'_> {
    /// How item `row` at `index` looks (cursor, selection, dimmed).
    fn look(&self, tab: &TabState, index: usize, row: Row<'_>) -> RowLook {
        RowLook {
            is_cursor: index == tab.cursor(),
            selected: matches!(row, Row::Entry(e) if tab.is_selected(e)),
            active: self.active,
            dimmed: matches!((row, self.cut_names), (Row::Entry(e), Some(c)) if c.contains(&e.name)),
            stripe: false,
            icon: self.icon(row, self.icon_px),
        }
    }

    /// The OS icon of `row` for `px` screen pixels, when there is one.
    fn icon(&self, row: Row<'_>, px: f32) -> Option<egui::TextureId> {
        match row {
            Row::Parent => self.icons.get(&self.dir, true, px),
            Row::Entry(e) => self.icons.get(&self.dir.join(&e.name), e.is_dir(), px),
        }
    }
}

/// Row icon size against the body text size.
const ICON_SCALE: f32 = 1.15;

/// Empty space of the item area: clicks clear the selection, a right
/// click opens the folder menu. Registered before the items, so items win
/// the hit test and this only sees empty space.
fn area_background(ui: &mut Ui, id: Id, area: Rect, out: &mut PaneOutput) -> egui::Response {
    let bg = ui.interact(area, id.with("list-bg"), Sense::CLICK);
    if bg.clicked() {
        out.clicked_empty = true;
        out.interacted = true;
    } else if bg.secondary_clicked() {
        let pos = bg.interact_pointer_pos().unwrap_or(area.left_top());
        out.context_menu = Some((None, pos));
        out.interacted = true;
    }
    bg
}

/// Clicks and drags on item `index`, drawn at `rect`.
fn item_input(
    ui: &Ui,
    id: Id,
    tab: &TabState,
    index: usize,
    rect: Rect,
    resp: &egui::Response,
    out: &mut PaneOutput,
) {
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
    if index == tab.cursor() {
        out.cursor_rect = Some(rect);
    }
    if let (true, Some(Row::Entry(e))) = (resp.drag_started(), tab.row(index)) {
        // A selected item drags the whole selection; another item drags
        // itself only.
        let names = if tab.is_selected(e) {
            tab.operation_names()
        } else {
            vec![e.name.clone()]
        };
        let paths = names.iter().map(|n| tab.path.join(n)).collect();
        resp.dnd_set_drag_payload(DragFiles { from: id, paths });
    }
    // A folder row takes a drop into it, also from this pane; not one of
    // the dragged items themselves.
    let folder = match tab.row(index) {
        Some(Row::Entry(e)) if e.is_dir() => Some(tab.path.join(&e.name)),
        Some(Row::Parent) => tab.path.parent().map(Path::to_path_buf),
        _ => None,
    };
    let Some(folder) = folder else {
        return;
    };
    if resp
        .dnd_hover_payload::<DragFiles>()
        .is_some_and(|f| !f.paths.contains(&folder))
    {
        out.drop_hover = Some(folder.clone());
        out.drop_row = Some(rect);
    }
    if let Some(files) = resp.dnd_release_payload::<DragFiles>() {
        out.dropped = Some(((*files).clone(), folder));
        out.interacted = true;
    }
}

/// The rename field over `rect` when `row` is the entry being renamed.
fn rename_over(
    ui: &mut Ui,
    items: &Items<'_>,
    row: Row<'_>,
    rect: Rect,
    rename: &mut Option<&mut RenameEdit>,
    out: &mut PaneOutput,
) -> bool {
    match (rename.as_deref_mut(), row) {
        (Some(edit), Row::Entry(e)) if e.name == edit.row => {
            if let Some(event) = rename_field(ui, items.id, rect, edit, items.pal) {
                out.rename = Some(event);
            }
            true
        }
        _ => false,
    }
}

/// After the items: editing ends when the renamed item was not drawn for
/// a few frames (scrolled away, gone after a refresh); drops from the
/// other pane; the empty-folder message at `message_y`.
#[allow(clippy::too_many_arguments)]
fn finish_area(
    ui: &Ui,
    items: &Items<'_>,
    tab: &TabState,
    area: Rect,
    bg: &egui::Response,
    rename: Option<&mut RenameEdit>,
    rename_drawn: bool,
    message_y: f32,
    out: &mut PaneOutput,
) {
    let (id, pal) = (items.id, items.pal);
    // A few frames of grace, as the first scroll to the item may take a
    // frame.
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
    // Folder rows took theirs first (`take_payload`).
    if let Some(files) = bg.dnd_release_payload::<DragFiles>() {
        if files.from != id {
            out.dropped = Some(((*files).clone(), tab.path.clone()));
            out.interacted = true;
        }
    }
    if let Some(row) = out.drop_row {
        ui.painter().rect_stroke(
            row.shrink(1.0),
            CornerRadius::same(3),
            Stroke::new(2.0_f32, pal.active_border),
            StrokeKind::Inside,
        );
    } else if bg
        .dnd_hover_payload::<DragFiles>()
        .is_some_and(|f| f.from != id)
    {
        out.drop_hover = Some(tab.path.clone());
        ui.painter().rect_stroke(
            area.shrink(1.0),
            CornerRadius::same(2),
            Stroke::new(2.0_f32, pal.active_border),
            StrokeKind::Inside,
        );
    }
    // Remember the viewport even on the first frame, then honor the request.
    if tab.scroll_to_cursor {
        ui.ctx().request_repaint();
    }
    if let Some((text, error)) = empty_message(tab) {
        let font = TextStyle::Body.resolve(ui.style());
        let color = if error { pal.error_fg } else { pal.weak_fg };
        let row_h = font.size + 8.0;
        let at = egui::pos2(area.center().x, message_y.min(area.bottom() - row_h));
        let hint = empty_hint(tab, cfg!(target_os = "macos"));
        if hint.is_some() {
            // An empty folder: a big folder shape above the words.
            paint_icon(
                ui,
                at - Vec2::new(0.0, row_h * 1.4),
                font.size * 2.2,
                true,
                false,
                pal,
            );
        }
        ui.painter()
            .text(at, Align2::CENTER_CENTER, text, font.clone(), color);
        if let Some(hint) = hint {
            let small = TextStyle::Small.resolve(ui.style());
            ui.painter().text(
                at + Vec2::new(0.0, row_h),
                Align2::CENTER_CENTER,
                hint,
                small,
                pal.weak_fg,
            );
        }
    }
}

/// Vertical scroll offset that brings `top..top + height` into a view
/// last seen at `memo`, or `None` when it is already in view.
fn reveal(memo: ScrollMemo, top: f32, height: f32) -> Option<f32> {
    if top < memo.offset {
        Some(top)
    } else if top + height > memo.offset + memo.height {
        Some(top + height - memo.height)
    } else {
        None
    }
}

/// Details view: one row per item with the columns.
fn list(
    ui: &mut Ui,
    items: &Items<'_>,
    tab: &mut TabState,
    mut rename: Option<&mut RenameEdit>,
    widths: ColumnWidths,
    out: &mut PaneOutput,
) {
    let (id, pal) = (items.id, items.pal);
    let row_h = ui.text_style_height(&TextStyle::Body) + 8.0;
    let area = ui.available_rect_before_wrap();
    out.list_rect = area;
    let bg = area_background(ui, id, area, out);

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
        if let Some(y) = reveal(memo, tab.cursor() as f32 * row_h, row_h) {
            scroll = scroll.vertical_scroll_offset(y);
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
            item_input(ui, id, tab, index, rect, &resp, out);
            let Some(row) = tab.row(index) else {
                continue;
            };
            let look = RowLook {
                stripe: index % 2 == 1,
                ..items.look(tab, index, row)
            };
            let cut = paint_row(ui, rect, row, widths, look, pal, &font, base);
            if rename_over(ui, items, row, edit_rect(rect, widths), &mut rename, out) {
                rename_drawn = true;
            } else if let (true, Row::Entry(e)) = (cut, row) {
                // Full name (with extension) only when the row shortened it.
                resp.on_hover_text(name::display(&e.name));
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
    let page = ((output.inner_rect.height() / row_h).floor() as usize).max(1);
    out.steps = Steps {
        vertical: 1,
        horizontal: None,
        page,
    };
    let below = area.top() + tab.row_count() as f32 * row_h + 3.0 * row_h;
    finish_area(ui, items, tab, area, &bg, rename, rename_drawn, below, out);
}

/// Smallest list view column.
const LIST_MIN_WIDTH: f32 = 80.0;

/// List view: names only, flowing down then into the next column; each
/// column as wide as its longest name (at most half the pane).
fn list_view(
    ui: &mut Ui,
    items: &Items<'_>,
    tab: &mut TabState,
    mut rename: Option<&mut RenameEdit>,
    out: &mut PaneOutput,
) {
    let (id, pal) = (items.id, items.pal);
    let font = TextStyle::Body.resolve(ui.style());
    let row_h = ui.text_style_height(&TextStyle::Body) + 8.0;
    let area = ui.available_rect_before_wrap();
    out.list_rect = area;
    let bg = area_background(ui, id, area, out);
    // Room for the horizontal scroll bar under the last row.
    let bar = ui.spacing().scroll.bar_width + 4.0;
    let rows = grid::fit_count(area.height() - bar, row_h);
    let count = tab.row_count();
    let widths = item_widths(ui, id, tab, &font);
    let max_width = (area.width() * 0.5).max(LIST_MIN_WIDTH);
    let cols = grid::list_columns(&widths, rows, LIST_MIN_WIDTH, max_width);
    let lefts: Vec<f32> = cols
        .iter()
        .scan(0.0, |x, w| {
            let left = *x;
            *x += w;
            Some(left)
        })
        .collect();
    let total: f32 = cols.iter().sum();

    let memo_id = id.with("list-scroll");
    let memo: ScrollMemo = ui.data(|d| d.get_temp(memo_id)).unwrap_or_default();
    let mut scroll = egui::ScrollArea::horizontal()
        .id_salt(id.with("list-columns"))
        .auto_shrink(false);
    if tab.scroll_to_cursor && memo.height > 0.0 {
        tab.scroll_to_cursor = false;
        let c = tab.cursor() / rows;
        if let (Some(&left), Some(&w)) = (lefts.get(c), cols.get(c)) {
            if let Some(x) = reveal(memo, left, w) {
                scroll = scroll.horizontal_scroll_offset(x);
            }
        }
    }
    // A plain mouse wheel turns the columns (egui scrolls a horizontal-only
    // area only with Shift otherwise).
    ui.style_mut().always_scroll_the_only_direction = true;
    let mut rename_drawn = false;
    let output = scroll.show_viewport(ui, |ui, viewport| {
        ui.set_min_size(Vec2::new(total, rows as f32 * row_h));
        let origin = ui.max_rect().min;
        for (c, (&left, &w)) in lefts.iter().zip(&cols).enumerate() {
            if left + w < viewport.left() || left > viewport.right() {
                continue;
            }
            for r in 0..rows {
                let index = c * rows + r;
                let Some(row) = tab.row(index) else {
                    break;
                };
                let rect = Rect::from_min_size(
                    origin + Vec2::new(left, r as f32 * row_h),
                    Vec2::new(w, row_h),
                );
                let resp = ui.interact(rect, id.with(("item", index)), Sense::CLICK | Sense::DRAG);
                item_input(ui, id, tab, index, rect, &resp, out);
                let cut = paint_line_item(ui, rect, row, items.look(tab, index, row), pal, &font);
                let left = rect.left() + MARK_W + ICON_W;
                let field = Rect::from_x_y_ranges(
                    left..=(rect.right() - PAD).max(left + 160.0),
                    rect.y_range(),
                );
                if rename_over(ui, items, row, field, &mut rename, out) {
                    rename_drawn = true;
                } else if let (true, Row::Entry(e)) = (cut, row) {
                    resp.on_hover_text(name::display(&e.name));
                }
            }
        }
    });
    ui.data_mut(|d| {
        d.insert_temp(
            memo_id,
            ScrollMemo {
                offset: output.state.offset.x,
                height: output.inner_rect.width(),
            },
        )
    });
    let mean = if cols.is_empty() {
        LIST_MIN_WIDTH
    } else {
        total / cols.len() as f32
    };
    let shown = grid::fit_count(output.inner_rect.width(), mean);
    out.steps = Steps {
        vertical: 1,
        horizontal: Some(rows),
        page: rows * shown,
    };
    let below = area.top() + count.min(rows) as f32 * row_h + 3.0 * row_h;
    finish_area(ui, items, tab, area, &bg, rename, rename_drawn, below, out);
}

/// Width each list view item needs (dot, icon, full name), in list order.
/// Measured once per listing, sort and font size: a big folder has
/// thousands of names.
fn item_widths(ui: &Ui, id: Id, tab: &TabState, font: &FontId) -> Arc<Vec<f32>> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    tab.path.hash(&mut h);
    tab.generation.hash(&mut h);
    std::mem::discriminant(&tab.sort.key).hash(&mut h);
    tab.sort.descending.hash(&mut h);
    tab.row_count().hash(&mut h);
    font.size.to_bits().hash(&mut h);
    let key = h.finish();
    let cache_id = id.with("list-widths");
    if let Some((k, widths)) = ui.data(|d| d.get_temp::<(u64, Arc<Vec<f32>>)>(cache_id)) {
        if k == key {
            return widths;
        }
    }
    let widths: Vec<f32> = ui.fonts(|f| {
        (0..tab.row_count())
            .map(|i| {
                let text = match tab.row(i) {
                    Some(Row::Entry(e)) => name::display(&e.name),
                    _ => "..".to_string(),
                };
                let w = f
                    .layout_no_wrap(text, font.clone(), Color32::PLACEHOLDER)
                    .size()
                    .x;
                MARK_W + ICON_W + 4.0 + w + PAD * 2.0
            })
            .collect()
    });
    let widths = Arc::new(widths);
    ui.data_mut(|d| d.insert_temp(cache_id, (key, widths.clone())));
    widths
}

/// Padding around a thumbnail and its name.
const THUMB_PAD: f32 = 6.0;

/// Thumbnail view: a grid of pictures (images) and big icons, the name
/// under each. `Cmd/Ctrl+wheel` resizes.
fn thumb_view(
    ui: &mut Ui,
    items: &Items<'_>,
    tab: &mut TabState,
    mut rename: Option<&mut RenameEdit>,
    thumbs: &mut Thumbs,
    look: PaneLook,
    out: &mut PaneOutput,
) {
    let (id, pal) = (items.id, items.pal);
    let font = TextStyle::Body.resolve(ui.style());
    let line_h = ui.text_style_height(&TextStyle::Body);
    let side = look.thumbnail_size;
    let cell = Vec2::new(side + 2.0 * THUMB_PAD, side + line_h + 3.0 * THUMB_PAD);
    let area = ui.available_rect_before_wrap();
    out.list_rect = area;
    let bg = area_background(ui, id, area, out);
    if ui.rect_contains_pointer(area) {
        let z = ui.input(|i| i.zoom_delta());
        if z != 1.0 {
            out.thumbnail_zoom = Some(z);
        }
    }
    let bar = ui.spacing().scroll.bar_width + 4.0;
    let cols = grid::fit_count(area.width() - bar, cell.x);
    let count = tab.row_count();
    let lines = count.div_ceil(cols);

    let memo_id = id.with("thumb-scroll");
    let memo: ScrollMemo = ui.data(|d| d.get_temp(memo_id)).unwrap_or_default();
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(id.with("thumbs"))
        .auto_shrink(false);
    if tab.scroll_to_cursor && memo.height > 0.0 {
        tab.scroll_to_cursor = false;
        let top = (tab.cursor() / cols) as f32 * cell.y;
        if let Some(y) = reveal(memo, top, cell.y) {
            scroll = scroll.vertical_scroll_offset(y);
        }
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut rename_drawn = false;
    let output = scroll.show_rows(ui, cell.y, lines, |ui, range| {
        for line in range {
            let (_, line_rect) = ui.allocate_space(Vec2::new(ui.available_width(), cell.y));
            for c in 0..cols {
                let index = line * cols + c;
                let Some(row) = tab.row(index) else {
                    break;
                };
                let rect =
                    Rect::from_min_size(line_rect.min + Vec2::new(c as f32 * cell.x, 0.0), cell);
                let resp = ui.interact(rect, id.with(("item", index)), Sense::CLICK | Sense::DRAG);
                item_input(ui, id, tab, index, rect, &resp, out);
                let picture = thumb_key(tab, row).and_then(|k| match thumbs.get(&k) {
                    thumbs::Look::Ready(texture, size) => Some((texture, size)),
                    thumbs::Look::Pending | thumbs::Look::None => None,
                });
                let mut row_look = items.look(tab, index, row);
                if picture.is_none() {
                    let ppp = ui.ctx().pixels_per_point();
                    row_look.icon = items.icon(row, side * THUMB_ICON * ppp);
                }
                let cut = paint_thumb(ui, rect, row, row_look, side, picture, pal, &font);
                let label = Rect::from_min_max(
                    egui::pos2(rect.left() + 2.0, rect.bottom() - line_h - 2.0 * THUMB_PAD),
                    egui::pos2(rect.right() - 2.0, rect.bottom() - THUMB_PAD),
                );
                if rename_over(ui, items, row, label, &mut rename, out) {
                    rename_drawn = true;
                } else if let (true, Row::Entry(e)) = (cut, row) {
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
    out.steps = Steps {
        vertical: cols,
        horizontal: Some(1),
        page: cols * grid::fit_count(output.inner_rect.height(), cell.y),
    };
    let below = area.top() + lines as f32 * cell.y + 2.0 * line_h;
    finish_area(ui, items, tab, area, &bg, rename, rename_drawn, below, out);
}

/// Thumbnail cache key of a row: image files only.
fn thumb_key(tab: &TabState, row: Row<'_>) -> Option<thumbs::Key> {
    let Row::Entry(e) = row else {
        return None;
    };
    let path = tab.path.join(&e.name);
    (!e.is_dir() && preview::is_image_name(&path)).then_some(thumbs::Key {
        path,
        modified: e.modified,
        size: e.size,
    })
}

/// Sort keys as a thin bar for the list and thumbnail views (they have
/// no column header): click to sort, again to reverse.
fn sort_bar(ui: &mut Ui, id: Id, tab: &TabState, pal: &Palette, out: &mut PaneOutput) {
    let h = ui.text_style_height(&TextStyle::Body) + 6.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0_f32, pal.pane_border),
    );
    let body = TextStyle::Body.resolve(ui.style());
    let font = FontId::new(body.size - 1.0, body.family);
    let mut x = rect.left() + 2.0;
    for (label, key) in SORT_LABELS {
        let current = tab.sort.key == key;
        let arrow = match (current, tab.sort.descending) {
            (false, _) => "",
            (true, false) => " ▲",
            (true, true) => " ▼",
        };
        let color = if current { pal.text_fg } else { pal.weak_fg };
        let galley = ui.fonts(|f| f.layout_no_wrap(format!("{label}{arrow}"), font.clone(), color));
        let chip = Rect::from_min_size(
            egui::pos2(x, rect.top() + 2.0),
            Vec2::new(galley.size().x + 2.0 * PAD, h - 4.0),
        );
        let resp = ui.interact(chip, id.with(("sort", label)), Sense::CLICK);
        if resp.clicked() {
            out.sort_clicked = Some(key);
            out.interacted = true;
        }
        if resp.hovered() {
            ui.painter()
                .rect_filled(chip, CornerRadius::same(4), pal.header_bg);
        }
        let pos = Align2::CENTER_CENTER
            .align_size_within_rect(galley.size(), chip)
            .left_top();
        ui.painter().galley(pos, galley, color);
        x = chip.right() + 2.0;
    }
}

/// Sort keys and their labels, in header order.
const SORT_LABELS: [(&str, SortKey); 4] = [
    ("이름", SortKey::Name),
    ("확장자", SortKey::Extension),
    ("크기", SortKey::Size),
    ("수정일", SortKey::Modified),
];

/// What can be done in an empty folder (a search result list has no
/// folder to add to).
fn empty_hint(tab: &TabState, is_mac: bool) -> Option<&'static str> {
    let empty = matches!(tab.load, LoadState::Ready) && tab.entry_count() == 0;
    match (empty && !tab.is_results(), is_mac) {
        (false, _) => None,
        (true, true) => Some("F7 새 폴더 · Cmd+V 붙여넣기"),
        (true, false) => Some("F7 새 폴더 · Ctrl+V 붙여넣기"),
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
    /// The OS icon, when loaded (else the app's shape).
    icon: Option<egui::TextureId>,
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
    let fg = paint_back(ui, rect, row, look, pal);
    let hidden = matches!(row, Row::Entry(e) if e.hidden);
    let [name_col, ext_col, size_col, date_col] = columns(rect, widths);
    let text_left = paint_lead(ui, name_col, row, look, fg, font, pal);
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

/// Stripe, selection band and cursor pill behind an item; returns the
/// text color on them.
fn paint_back(ui: &Ui, rect: Rect, row: Row<'_>, look: RowLook, pal: &Palette) -> Color32 {
    let painter = ui.painter();
    if look.stripe {
        painter.rect_filled(rect, CornerRadius::ZERO, pal.stripe_bg);
    }
    // Selection is a flat band (adjacent rows join); the cursor is a pill
    // on top: accent in the active pane, gray in the other.
    if look.selected {
        painter.rect_filled(rect, CornerRadius::ZERO, pal.selected_bg);
    }
    if look.is_cursor {
        let fill = if look.active {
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
    item_fg(row, look, pal)
}

/// Text color of an item: hidden and cut entries are dimmed unless on
/// the cursor or selected.
fn item_fg(row: Row<'_>, look: RowLook, pal: &Palette) -> Color32 {
    let hidden = matches!(row, Row::Entry(e) if e.hidden);
    if look.is_cursor && look.active {
        pal.cursor_fg
    } else if look.selected {
        pal.selected_fg
    } else if hidden || look.dimmed {
        pal.hidden_fg
    } else {
        pal.text_fg
    }
}

/// Selection dot and small icon at the left of `rect`; returns where the
/// name starts.
fn paint_lead(
    ui: &Ui,
    rect: Rect,
    row: Row<'_>,
    look: RowLook,
    fg: Color32,
    font: &FontId,
    pal: &Palette,
) -> f32 {
    if look.selected {
        ui.painter().text(
            rect.left_center() + Vec2::new(3.0, 0.0),
            Align2::LEFT_CENTER,
            "●",
            FontId::proportional(font.size * 0.6),
            fg,
        );
    }
    let center = rect.left_center() + Vec2::new(MARK_W + ICON_W / 2.0, 0.0);
    match look.icon {
        Some(texture) => paint_texture(ui, texture, center, font.size * ICON_SCALE),
        None => paint_icon(
            ui,
            center,
            font.size,
            is_folder(row),
            look.is_cursor && look.active,
            pal,
        ),
    }
    rect.left() + MARK_W + ICON_W + 4.0
}

fn is_folder(row: Row<'_>) -> bool {
    match row {
        Row::Parent => true,
        Row::Entry(e) => e.is_dir(),
    }
}

/// One list view item: icon and full name. `true` when the name was
/// shortened.
fn paint_line_item(
    ui: &Ui,
    rect: Rect,
    row: Row<'_>,
    look: RowLook,
    pal: &Palette,
    font: &FontId,
) -> bool {
    let fg = paint_back(ui, rect, row, look, pal);
    let left = paint_lead(ui, rect, row, look, fg, font, pal);
    let text_rect = Rect::from_x_y_ranges(left..=rect.right() - PAD, rect.y_range());
    let text = match row {
        Row::Parent => "..".to_string(),
        Row::Entry(e) => name::display(&e.name),
    };
    let hidden = matches!(row, Row::Entry(e) if e.hidden);
    let cut = elide::middle(&text, fits_in(ui, font, text_rect.width()));
    let shown = cut.as_deref().unwrap_or(&text);
    cell(ui, text_rect, shown, font, fg, hidden, Align2::LEFT_CENTER);
    cut.is_some()
}

/// One thumbnail cell: the picture (or a big icon with the extension),
/// the name under it. `true` when the name was shortened.
#[allow(clippy::too_many_arguments)]
fn paint_thumb(
    ui: &Ui,
    rect: Rect,
    row: Row<'_>,
    look: RowLook,
    side: f32,
    picture: Option<(egui::TextureId, [usize; 2])>,
    pal: &Palette,
    font: &FontId,
) -> bool {
    let painter = ui.painter();
    let back = rect.shrink(2.0);
    if look.selected {
        painter.rect_filled(back, CornerRadius::same(6), pal.selected_bg);
    }
    if look.is_cursor {
        let fill = if look.active {
            pal.cursor_bg
        } else {
            pal.cursor_inactive_bg
        };
        painter.rect_filled(back, CornerRadius::same(6), fill);
    }
    let fg = item_fg(row, look, pal);
    let on_accent = look.is_cursor && look.active;
    let pic = Rect::from_min_size(rect.min + Vec2::splat(THUMB_PAD), Vec2::splat(side));
    match picture {
        Some((texture, [w, h])) => {
            // Fit the square, never above one image pixel per screen pixel.
            let ppp = ui.ctx().pixels_per_point();
            let natural = Vec2::new(w as f32, h as f32) / ppp;
            let scale = (side / natural.x.max(natural.y)).min(1.0);
            let at = Rect::from_center_size(pic.center(), natural * scale);
            let uv = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
            painter.image(texture, at, uv, Color32::WHITE);
        }
        None if look.icon.is_some() => {
            // The OS icon shows the type itself: no extension label.
            if let Some(texture) = look.icon {
                paint_texture(ui, texture, pic.center(), side * THUMB_ICON);
            }
        }
        None => {
            let folder = is_folder(row);
            paint_icon(ui, pic.center(), side * 0.55, folder, on_accent, pal);
            let ext = match row {
                Row::Entry(e) if !folder => e.extension().map(name::display),
                _ => None,
            };
            if let Some(ext) = ext.filter(|e| !e.is_empty()) {
                let size = (side * 0.11).clamp(8.0, 18.0);
                let label = elide::end(&ext.to_uppercase(), |s| s.chars().count() <= 5);
                painter.text(
                    pic.center() + Vec2::new(0.0, side * 0.1),
                    Align2::CENTER_CENTER,
                    label.unwrap_or(ext.to_uppercase()),
                    FontId::proportional(size),
                    fg,
                );
            }
        }
    }
    if look.selected {
        painter.text(
            rect.left_top() + Vec2::splat(THUMB_PAD + 2.0),
            Align2::LEFT_TOP,
            "●",
            FontId::proportional(font.size * 0.7),
            fg,
        );
    }
    let line_h = ui.text_style_height(&TextStyle::Body);
    let label = Rect::from_min_max(
        egui::pos2(rect.left() + 4.0, rect.bottom() - line_h - 2.0 * THUMB_PAD),
        egui::pos2(rect.right() - 4.0, rect.bottom() - THUMB_PAD),
    );
    let text = match row {
        Row::Parent => "..".to_string(),
        Row::Entry(e) => name::display(&e.name),
    };
    let hidden = matches!(row, Row::Entry(e) if e.hidden);
    let cut = elide::middle(&text, fits_in(ui, font, label.width()));
    let shown = cut.as_deref().unwrap_or(&text);
    cell(ui, label, shown, font, fg, hidden, Align2::CENTER_CENTER);
    cut.is_some()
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
pub(super) fn fits_in<'a>(ui: &'a Ui, font: &'a FontId, width: f32) -> impl Fn(&str) -> bool + 'a {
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
    (name::display(&e.stem()), ext, size, date)
}

/// Big icon size in a thumbnail cell against the cell's picture side.
const THUMB_ICON: f32 = 0.6;

/// An OS icon texture in a `size` square around `center`.
fn paint_texture(ui: &Ui, texture: egui::TextureId, center: Pos2, size: f32) {
    let uv = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
    ui.painter().image(
        texture,
        Rect::from_center_size(center, Vec2::splat(size)),
        uv,
        Color32::WHITE,
    );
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
        // Thicker for the big thumbnail view icons.
        let stroke = Stroke::new((s * 0.07).max(1.2), color);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::listing::{EntryKind, Listing};

    /// A tab at `/d` with `n` files `f00.txt`… and every fifth an image.
    fn tab_with(n: usize, view: ViewMode) -> TabState {
        let mut tab = TabState::new("/d".into());
        tab.navigate("/d".into(), None, 1);
        let entries = (0..n)
            .map(|i| Entry {
                name: if i % 5 == 0 {
                    format!("p{i:02}.png").into()
                } else {
                    format!("f{i:02}.txt").into()
                },
                kind: EntryKind::File,
                is_symlink: false,
                hidden: false,
                size: Some(1),
                modified: None,
            })
            .collect();
        let listing = Listing {
            path: "/d".into(),
            entries,
            skipped: 0,
        };
        assert!(tab.apply(1, Ok(listing), false));
        tab.view = view;
        tab
    }

    #[test]
    fn empty_folder_hint_only_when_ready_and_empty() {
        let empty = tab_with(0, ViewMode::Details);
        assert_eq!(
            empty_hint(&empty, false),
            Some("F7 새 폴더 · Ctrl+V 붙여넣기")
        );
        assert_eq!(
            empty_hint(&empty, true),
            Some("F7 새 폴더 · Cmd+V 붙여넣기")
        );
        assert_eq!(empty_hint(&tab_with(3, ViewMode::Details), false), None);
        let mut loading = TabState::new("/d".into());
        loading.navigate("/d".into(), None, 1);
        assert_eq!(empty_hint(&loading, false), None, "still loading");
    }

    fn input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            events,
            ..Default::default()
        }
    }

    fn click_at(pos: Pos2) -> Vec<Vec<egui::Event>> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        vec![
            vec![egui::Event::PointerMoved(pos)],
            vec![button(true)],
            vec![button(false)],
        ]
    }

    /// Draws the pane for a few frames per event batch; returns the last
    /// output that reported a click, else the last output.
    fn run(
        ctx: &egui::Context,
        tab: &mut TabState,
        thumbs: &mut Thumbs,
        batches: Vec<Vec<egui::Event>>,
    ) -> PaneOutput {
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let look = PaneLook {
            columns: ColumnWidths::default(),
            active: true,
            thumbnail_size: 96.0,
        };
        let mut command = CommandLine::default();
        let mut last = PaneOutput::default();
        let mut clicked = None;
        for events in batches {
            let _ = ctx.run(input(events), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let id = Id::new("pane-test");
                    let out = pane_ui(
                        ui,
                        id,
                        tab,
                        None,
                        None,
                        &mut command,
                        &[],
                        None,
                        None,
                        None,
                        thumbs,
                        &Icons::new(),
                        look,
                        &pal,
                    );
                    if out.clicked_row.is_some() {
                        clicked = out.clicked_row;
                    }
                    last = out;
                });
            });
        }
        last.clicked_row = clicked;
        last
    }

    /// In every view the item under the pointer is the one clicked, and
    /// the keys get that view's steps.
    #[test]
    fn click_hits_the_item_in_every_view() {
        for view in [ViewMode::Details, ViewMode::List, ViewMode::Thumbnails] {
            let ctx = egui::Context::default();
            let mut thumbs = Thumbs::new(false);
            let mut tab = tab_with(40, view);
            tab.set_cursor(7);
            // Two frames: the first remembers the viewport, the second
            // scrolls the cursor into view and reports where it is.
            let out = run(&ctx, &mut tab, &mut thumbs, vec![vec![], vec![], vec![]]);
            let rect = out
                .cursor_rect
                .unwrap_or_else(|| panic!("{view:?}: cursor drawn"));
            match view {
                ViewMode::Details => assert_eq!(out.steps.horizontal, None),
                ViewMode::List => {
                    let rows = out.steps.horizontal.expect("list jumps columns");
                    assert!(rows > 1 && rows < 40, "{rows} rows per column");
                    assert_eq!(out.steps.vertical, 1);
                }
                ViewMode::Thumbnails => {
                    assert!(out.steps.vertical > 1, "several per row");
                    assert_eq!(out.steps.horizontal, Some(1));
                }
            }
            tab.set_cursor(0);
            let out = run(&ctx, &mut tab, &mut thumbs, click_at(rect.center()));
            assert_eq!(
                out.clicked_row.map(|(i, _)| i),
                Some(7),
                "{view:?}: clicked item"
            );
            thumbs.end_frame(&ctx);
        }
    }

    /// A plain (vertical) wheel turns the list view's columns.
    #[test]
    fn wheel_scrolls_list_columns() {
        let ctx = egui::Context::default();
        let mut thumbs = Thumbs::new(false);
        let mut tab = tab_with(400, ViewMode::List);
        let first = run(&ctx, &mut tab, &mut thumbs, vec![vec![], vec![]]);
        let before = first.cursor_rect.expect("cursor drawn").left();
        let at = Pos2::new(300.0, 300.0);
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -300.0),
            modifiers: Modifiers::NONE,
        };
        let mut frames = vec![vec![egui::Event::PointerMoved(at), wheel]];
        frames.extend((0..30).map(|_| vec![]));
        let out = run(&ctx, &mut tab, &mut thumbs, frames);
        let moved = out.cursor_rect.is_none_or(|r| r.left() < before);
        assert!(moved, "columns scrolled: {:?} vs {before}", out.cursor_rect);
    }

    /// `Cmd/Ctrl+wheel` over the thumbnails reports a size change.
    #[test]
    fn zoom_over_thumbnails() {
        let ctx = egui::Context::default();
        let mut thumbs = Thumbs::new(false);
        let mut tab = tab_with(3, ViewMode::Thumbnails);
        let at = Pos2::new(300.0, 300.0);
        let zoom = vec![egui::Event::PointerMoved(at), egui::Event::Zoom(1.2)];
        let out = run(&ctx, &mut tab, &mut thumbs, vec![vec![], zoom]);
        assert_eq!(out.thumbnail_zoom, Some(1.2));
    }

    const DISK: Space = Space {
        total: 4_013_150_000_000,
        free: 16_430_000_000,
    };

    /// `count` drives `/a`, `/b`…, all with `space`.
    fn drives(count: u8, space: Option<Space>) -> Vec<DriveTab> {
        let drive = |i| {
            let letter = char::from(b'a' + i);
            DriveTab {
                path: format!("/{letter}").into(),
                label: format!("{}:", letter.to_ascii_uppercase()),
                info: Info {
                    space,
                    ..Info::default()
                },
            }
        };
        (0..count).map(drive).collect()
    }

    /// The drive row in `width`: its texts with their boxes, its height.
    fn drive_row(width: f32, drives: &[DriveTab], at: &str) -> (Vec<(String, Rect)>, f32) {
        let ctx = egui::Context::default();
        super::super::theme::install_style(&ctx, Default::default());
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let mut height = 0.0;
        let mut texts = Vec::new();
        for _ in 0..3 {
            let out = ctx.run(input(vec![]), |ctx| {
                let area = egui::Area::new(Id::new("row")).fixed_pos(Pos2::ZERO);
                area.show(ctx, |ui| {
                    ui.set_width(width);
                    let mut out = PaneOutput::default();
                    let row = ui.scope(|ui| drive_tabs(ui, drives, Path::new(at), &pal, &mut out));
                    height = row.response.rect.height();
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
        (texts, height)
    }

    #[test]
    fn the_space_of_the_panes_drive_is_at_the_right_end() {
        let forms = sidebar::space_forms(DISK);
        for count in [1, 3, 8, 20] {
            // Shorter as the pane narrows, never back; always there.
            let mut last = 0;
            for width in [900.0, 500.0, 300.0, 200.0, 118.0] {
                let row = drives(count, Some(DISK));
                let (texts, _) = drive_row(width, &row, "/a/x");
                let mut space = texts.iter().filter(|(t, _)| forms.contains(t));
                let (text, rect) = space
                    .next()
                    .unwrap_or_else(|| panic!("{count} {width}: {texts:?}"));
                assert!(space.next().is_none(), "one drive only: {texts:?}");
                assert!(
                    rect.right() <= width && rect.right() > width - 6.0,
                    "{count} {width}: {rect:?}"
                );
                for (other, r) in texts.iter().filter(|(t, _)| t != text) {
                    assert!(!r.intersects(*rect), "{count} {width}: {other} {text}");
                }
                if count == 1 {
                    let form = forms.iter().position(|f| f == text).unwrap();
                    assert!(form >= last, "{width}: {text}");
                    last = form;
                }
            }
        }
    }

    #[test]
    fn the_drive_row_keeps_its_height_whatever_the_space() {
        let full = Space {
            total: 2_000_000_000_000,
            free: 0,
        };
        for count in 1..14 {
            for width in [118.0, 200.0, 300.0, 420.0] {
                let height = |space, at| drive_row(width, &drives(count, space), at).1;
                let known = height(Some(DISK), "/a");
                assert_eq!(known, height(Some(full), "/a"), "{count} {width}");
                assert_eq!(known, height(None, "/a"), "no disk: {count} {width}");
                assert_eq!(known, height(Some(DISK), "/else"), "{count} {width}");
            }
        }
    }

    #[test]
    fn no_space_text_without_a_disk() {
        let (texts, _) = drive_row(500.0, &drives(3, None), "/b");
        assert_eq!(texts.len(), 3, "{texts:?}");
    }
}
