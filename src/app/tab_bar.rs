//! The tab bar at the top of a pane (M3). Draws and reports what the user
//! did as [`TabEvent`]s; the app changes the tabs.
//!
//! Tabs shrink to fit, down to [`MIN_TAB_WIDTH`]; past that the bar
//! scrolls sideways and keeps the active tab in view.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Sense, Shape, Stroke, StrokeKind,
    TextStyle, Ui, Vec2,
};

use super::elide;
use super::glyphs::{self, Glyph};
use super::tabs::LockKind;
use super::theme::Palette;
use super::view::DragFiles;

const MIN_TAB_WIDTH: f32 = 80.0;
const MAX_TAB_WIDTH: f32 = 200.0;
const PLUS_WIDTH: f32 = 24.0;
const GAP: f32 = 2.0;
/// Extra space after the picture at the start of the bar (the drive row
/// has the same, so the first tab and the first drive line up).
pub const MARK_GAP: f32 = 4.0;

/// What the bar shows of one tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabInfo {
    pub title: String,
    /// Full path of the folder shown.
    pub tooltip: String,
    pub lock: LockKind,
    /// A search result list: duplicate, rename/lock and the locks are off
    /// (a copy, or the saved tab, would list the folder, not the results).
    pub results: bool,
    /// The pane's only tab: no `×`, close entries off.
    pub alone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabEvent {
    Activate(usize),
    /// `×`, middle click or the menu; the app applies the lock rules.
    Close(usize),
    /// `+` or a double click on the empty part of the bar.
    New,
    Move {
        from: usize,
        to: usize,
    },
    SetLock(usize, LockKind),
    CloseOthers(usize),
    CopyToOther(usize),
    /// "이 탭 복제".
    Duplicate(usize),
    /// "이름 바꾸기/잠금…": the app asks for the name.
    RenameLock(usize),
    /// "모든 탭 닫기" (the active tab and locked ones stay).
    CloseAll,
    /// "중복 탭 닫기".
    CloseDuplicates,
    /// Double click on a free-locked tab: back to its locked folder.
    GoHome(usize),
    /// Rows dragged over tab `i` now (the pointer hint).
    DropHover(usize),
    /// Rows dropped on tab `i`: into its folder.
    DropFiles(usize, DragFiles),
}

/// Drag payload: tab `index` of the bar `bar`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TabDrag {
    bar: Id,
    index: usize,
}

/// Tab width for `count` tabs in `width` (the `+` button not included).
pub fn tab_width(width: f32, count: usize) -> f32 {
    let count = count.max(1) as f32;
    ((width - GAP * (count - 1.0)) / count).clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH)
}

/// `pane_active`: this is the active pane's bar, its tab is in the accent.
pub fn tab_bar(
    ui: &mut Ui,
    id: Id,
    tabs: &[TabInfo],
    active: usize,
    pane_active: bool,
    pal: &Palette,
) -> Vec<TabEvent> {
    let mut events = Vec::new();
    let height = ui.text_style_height(&TextStyle::Body) + 8.0;
    let font = TextStyle::Body.resolve(ui.style());
    let mark = glyphs::MARK + MARK_GAP + GAP;
    let width = tab_width(ui.available_width() - mark - PLUS_WIDTH - GAP, tabs.len());
    // Scroll the active tab into view when it changes (new tab, Ctrl+Tab)
    // or the bar width does (window resized: E2E E1).
    let shown_id = id.with("tab-bar-active");
    let shown = (active, ui.available_width().round() as i32);
    let last: Option<(usize, i32)> = ui.data(|d| d.get_temp(shown_id));
    let scroll_to_active = last != Some(shown);
    ui.data_mut(|d| d.insert_temp(shown_id, shown));

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        glyphs::mark(ui, Glyph::Tabs, height, pal.weak_fg).on_hover_text("폴더 탭");
        ui.add_space(MARK_GAP);
        // A plain mouse wheel scrolls the tabs (egui scrolls a
        // horizontal-only area only with Shift otherwise), as in the list
        // view.
        ui.style_mut().always_scroll_the_only_direction = true;
        let bar_width = ui.available_width() - PLUS_WIDTH - GAP;
        egui::ScrollArea::horizontal()
            .id_salt(id.with("tab-bar"))
            .max_width(bar_width.max(0.0))
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                ui.horizontal(|ui| {
                    for (i, info) in tabs.iter().enumerate() {
                        let resp = one_tab(
                            ui,
                            id,
                            i,
                            info,
                            i == active,
                            pane_active,
                            width,
                            height,
                            &font,
                            pal,
                            &mut events,
                        );
                        if scroll_to_active && i == active {
                            resp.scroll_to_me(None);
                        }
                        // Hairline between two inactive tabs, so their
                        // edges show without a fill.
                        if i + 1 < tabs.len() && i != active && i + 1 != active {
                            let r = resp.rect;
                            ui.painter().vline(
                                r.right() + GAP / 2.0,
                                r.y_range().shrink(r.height() * 0.25),
                                Stroke::new(1.0_f32, pal.pane_border),
                            );
                        }
                    }
                    // The rest of the strip: double click = new tab.
                    // From the bar width: a horizontal scroll area may
                    // offer its content unbounded width.
                    let used = tabs.len() as f32 * (width + GAP);
                    let rest = (bar_width - used).max(0.0);
                    let (_, empty) = ui.allocate_exact_size(Vec2::new(rest, height), Sense::CLICK);
                    if empty.double_clicked() {
                        events.push(TabEvent::New);
                    }
                });
            });
        let (rect, plus) = ui.allocate_exact_size(Vec2::new(PLUS_WIDTH, height), Sense::CLICK);
        if plus.hovered() {
            ui.painter()
                .rect_filled(rect.shrink(2.0), CornerRadius::same(4), pal.header_bg);
        }
        paint_plus(ui, rect.center(), height * 0.32, pal.text_fg);
        if plus.on_hover_text("새 탭 (Cmd/Ctrl+T)").clicked() {
            events.push(TabEvent::New);
        }
    });
    events
}

#[allow(clippy::too_many_arguments)]
fn one_tab(
    ui: &mut Ui,
    bar: Id,
    i: usize,
    info: &TabInfo,
    is_active: bool,
    pane_active: bool,
    width: f32,
    height: f32,
    font: &FontId,
    pal: &Palette,
    events: &mut Vec<TabEvent>,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::CLICK | Sense::DRAG);
    // Not `hovered()`: that turns false while the pointer is on this tab's
    // own `×`, which would then hide the `×` before it can be clicked.
    let hovered = resp.contains_pointer();
    // Like the cursor row: the active tab has the accent fill in the
    // active pane. In the other pane it is raised (list fill, outline).
    let on_accent = is_active && pane_active;
    let painter = ui.painter();
    if on_accent {
        painter.rect_filled(rect, CornerRadius::same(5), pal.cursor_bg);
    } else if is_active {
        painter.rect(
            rect,
            CornerRadius::same(5),
            pal.list_bg,
            Stroke::new(1.0_f32, pal.pane_border),
            egui::StrokeKind::Inside,
        );
    } else if hovered {
        painter.rect_filled(rect, CornerRadius::same(5), pal.header_bg);
    }
    let fg = if on_accent {
        pal.cursor_fg
    } else if is_active {
        pal.text_fg
    } else {
        pal.weak_fg
    };

    let mut left = rect.left() + 8.0;
    if info.lock != LockKind::None {
        let size = height * 0.42;
        paint_lock(
            ui,
            Pos2::new(left + size / 2.0, rect.center().y),
            size,
            info.lock == LockKind::Free,
            // Quieter than the title, also on the active tab.
            if on_accent {
                pal.cursor_fg.lerp_to_gamma(pal.cursor_bg, 0.25)
            } else {
                pal.weak_fg
            },
        );
        left += size + 5.0;
    }
    // `×` on the active and the hovered tab, never on a locked one.
    let close_size = height * 0.6;
    let show_close = (is_active || hovered) && info.lock == LockKind::None && !info.alone;
    let mut right = rect.right() - 6.0;
    let mut close_clicked = false;
    if show_close {
        let close_rect = Rect::from_center_size(
            Pos2::new(right - close_size / 2.0, rect.center().y),
            Vec2::splat(close_size),
        );
        let close = ui.interact(close_rect, bar.with(("tab-close", i)), Sense::CLICK);
        // On the accent the hovered `×` swaps its colors: a white cross
        // would vanish on the light hover fill.
        let (hover_fill, hover_fg) = if on_accent {
            (pal.cursor_fg, pal.cursor_bg)
        } else {
            (pal.header_bg, fg)
        };
        let mut cross = fg;
        if close.hovered() {
            ui.painter()
                .rect_filled(close_rect, CornerRadius::same(4), hover_fill);
            cross = hover_fg;
        }
        paint_cross(ui, close_rect.center(), close_size * 0.28, cross);
        close_clicked = close.on_hover_text("탭 닫기 (Cmd/Ctrl+W)").clicked();
        right -= close_size + 2.0;
    }
    let text_w = (right - left).max(0.0);
    let fits = |s: &str| {
        ui.fonts(|f| {
            f.layout_no_wrap(s.to_owned(), font.clone(), Color32::PLACEHOLDER)
                .size()
                .x
        }) <= text_w
    };
    let shown = elide::middle(&info.title, fits).unwrap_or_else(|| info.title.clone());
    ui.painter()
        .with_clip_rect(rect.intersect(ui.clip_rect()))
        .text(
            Pos2::new(left, rect.center().y),
            Align2::LEFT_CENTER,
            shown,
            font.clone(),
            fg,
        );

    if close_clicked || resp.middle_clicked() {
        events.push(TabEvent::Close(i));
    } else if resp.double_clicked() && info.lock == LockKind::Free {
        events.push(TabEvent::GoHome(i));
    } else if resp.clicked() {
        events.push(TabEvent::Activate(i));
    }

    // Reorder by dragging within this bar.
    if resp.drag_started() {
        resp.dnd_set_drag_payload(TabDrag { bar, index: i });
    }
    if let Some(drag) = resp.dnd_hover_payload::<TabDrag>() {
        if drag.bar == bar && drag.index != i {
            let x = if drag.index < i {
                rect.right()
            } else {
                rect.left()
            };
            // The accent line would vanish at the edge of an accent tab.
            let color = if on_accent {
                pal.text_fg
            } else {
                pal.active_border
            };
            ui.painter()
                .vline(x, rect.y_range(), Stroke::new(2.0_f32, color));
        }
    }
    // Only a tab drag: `take_payload` drops a payload of another type, so
    // asking for `TabDrag` would lose dragged files (E2E dragdrop D7).
    let tab_drag = egui::DragAndDrop::has_payload_of_type::<TabDrag>(ui.ctx());
    if let Some(drag) = tab_drag
        .then(|| resp.dnd_release_payload::<TabDrag>())
        .flatten()
    {
        if drag.bar == bar && drag.index != i {
            events.push(TabEvent::Move {
                from: drag.index,
                to: i,
            });
        }
    }

    // Files dragged from a list: into this tab's folder (not a result
    // list, which has no folder of its own).
    if !info.results {
        if resp.dnd_hover_payload::<DragFiles>().is_some() {
            events.push(TabEvent::DropHover(i));
            let color = if on_accent {
                pal.cursor_fg
            } else {
                pal.active_border
            };
            ui.painter().rect_stroke(
                rect.shrink(1.0),
                CornerRadius::same(4),
                Stroke::new(2.0_f32, color),
                StrokeKind::Inside,
            );
        }
        if let Some(files) = resp.dnd_release_payload::<DragFiles>() {
            events.push(TabEvent::DropFiles(i, (*files).clone()));
        }
    }

    let resp = resp.on_hover_text(&info.tooltip);
    resp.context_menu(|ui| tab_menu(ui, i, info, events));
    resp
}

/// Right-click menu of tab `i`, in Total Commander's order. The two lock
/// entries are check marks: picking a checked one unlocks the tab.
fn tab_menu(ui: &mut Ui, i: usize, info: &TabInfo, events: &mut Vec<TabEvent>) {
    let lock = info.lock;
    let many = !info.alone;
    let mut pick = |ui: &mut Ui, event: TabEvent| {
        events.push(event);
        ui.close();
    };
    if ui
        .add_enabled(!info.results, egui::Button::new("이 탭 복제"))
        .on_disabled_hover_text("검색 결과 탭은 복제할 수 없습니다")
        .clicked()
    {
        pick(ui, TabEvent::Duplicate(i));
    }
    // Off for result lists: they are saved as their folder, so a lock or
    // a name would come back on a plain folder tab (E2E E3).
    const NO_LOCK: &str = "검색 결과 탭은 잠그거나 이름을 붙일 수 없습니다";
    if ui
        .add_enabled(!info.results, egui::Button::new("이름 바꾸기/잠금…"))
        .on_disabled_hover_text(NO_LOCK)
        .clicked()
    {
        pick(ui, TabEvent::RenameLock(i));
    }
    for (kind, label) in [
        (LockKind::Fixed, "이 탭 잠금"),
        (LockKind::Free, "잠금 (경로 변경 허용)"),
    ] {
        let mut on = lock == kind;
        let check = ui.add_enabled(!info.results, egui::Checkbox::new(&mut on, label));
        if check.on_disabled_hover_text(NO_LOCK).clicked() {
            let to = if on { kind } else { LockKind::None };
            pick(ui, TabEvent::SetLock(i, to));
        }
    }
    if ui.button("상대 pane으로 복사").clicked() {
        pick(ui, TabEvent::CopyToOther(i));
    }
    ui.separator();
    if ui
        .add_enabled(
            many && lock != LockKind::Free,
            egui::Button::new("이 탭 닫기"),
        )
        .clicked()
    {
        pick(ui, TabEvent::Close(i));
    }
    if ui
        .add_enabled(many, egui::Button::new("다른 탭 모두 닫기"))
        .clicked()
    {
        pick(ui, TabEvent::CloseOthers(i));
    }
    if ui
        .add_enabled(many, egui::Button::new("모든 탭 닫기"))
        .clicked()
    {
        pick(ui, TabEvent::CloseAll);
    }
    if ui
        .add_enabled(many, egui::Button::new("중복 탭 닫기"))
        .clicked()
    {
        pick(ui, TabEvent::CloseDuplicates);
    }
}

/// A padlock in thin lines, like the other pictures of the bar: body and
/// shackle; an open one (free lock) has the shackle lifted on one side.
fn paint_lock(ui: &Ui, center: Pos2, size: f32, open: bool, color: Color32) {
    let painter = ui.painter();
    let stroke = Stroke::new(1.2_f32, color);
    let body = Rect::from_center_size(
        center + Vec2::new(0.0, size * 0.22),
        Vec2::new(size * 0.82, size * 0.56),
    );
    painter.rect_stroke(body, size * 0.12, stroke, StrokeKind::Middle);
    let r = size * 0.24;
    let base = body.top();
    let lift = if open { size * 0.14 } else { 0.0 };
    let cx = body.center().x;
    // Left leg on the body, arc over the top, right leg: down to the body
    // when closed, short of it when open.
    let top = base - size * 0.2 - lift;
    let mut points = vec![Pos2::new(cx - r, base)];
    for k in 0..=8 {
        let a = std::f32::consts::PI * (1.0 - k as f32 / 8.0);
        points.push(Pos2::new(cx + r * a.cos(), top - r * a.sin()));
    }
    if !open {
        points.push(Pos2::new(cx + r, base));
    }
    painter.add(Shape::line(points, stroke));
}

fn paint_cross(ui: &Ui, center: Pos2, half: f32, color: Color32) {
    let stroke = Stroke::new(1.3_f32, color);
    let d = Vec2::splat(half);
    ui.painter().line_segment([center - d, center + d], stroke);
    ui.painter().line_segment(
        [
            center + Vec2::new(-half, half),
            center + Vec2::new(half, -half),
        ],
        stroke,
    );
}

fn paint_plus(ui: &Ui, center: Pos2, half: f32, color: Color32) {
    let stroke = Stroke::new(1.5_f32, color);
    ui.painter().line_segment(
        [center - Vec2::new(half, 0.0), center + Vec2::new(half, 0.0)],
        stroke,
    );
    ui.painter().line_segment(
        [center - Vec2::new(0.0, half), center + Vec2::new(0.0, half)],
        stroke,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_shrink_to_fit_then_stop_at_minimum() {
        assert_eq!(tab_width(1000.0, 1), MAX_TAB_WIDTH);
        let w = tab_width(500.0, 4);
        assert!((w * 4.0 + GAP * 3.0 - 500.0).abs() < 0.01, "{w}");
        assert_eq!(tab_width(500.0, 20), MIN_TAB_WIDTH);
        assert_eq!(tab_width(0.0, 0), MIN_TAB_WIDTH);
    }

    fn infos(n: usize) -> Vec<TabInfo> {
        (0..n)
            .map(|i| TabInfo {
                title: format!("t{i}"),
                tooltip: format!("/t{i}"),
                lock: LockKind::None,
                results: false,
                alone: false,
            })
            .collect()
    }

    /// One frame `width` wide; returns the bar's events.
    fn frame(
        ctx: &egui::Context,
        width: f32,
        tabs: &[TabInfo],
        active: usize,
        events: Vec<egui::Event>,
    ) -> Vec<TabEvent> {
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 400.0))),
            events,
            ..Default::default()
        };
        let mut out = Vec::new();
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                out = tab_bar(ui, Id::new("bar"), tabs, active, true, &pal);
            });
        });
        out
    }

    fn click(at: Pos2) -> Vec<Vec<egui::Event>> {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![
            vec![egui::Event::PointerMoved(at)],
            vec![button(true)],
            vec![button(false)],
        ]
    }

    /// E2E E1: after the window narrows, the active (last) tab is still
    /// in view: a click just left of `+` hits it.
    #[test]
    fn active_tab_stays_in_view_when_narrowed() {
        let ctx = egui::Context::default();
        let tabs = infos(12);
        for _ in 0..3 {
            frame(&ctx, 1400.0, &tabs, 11, vec![]);
        }
        for _ in 0..30 {
            frame(&ctx, 600.0, &tabs, 11, vec![]);
        }
        // Inside the bar, right end, left of `+` (panel margin ~8).
        let at = Pos2::new(600.0 - 8.0 - PLUS_WIDTH - GAP - 20.0, 20.0);
        let mut got = Vec::new();
        for events in click(at) {
            got.extend(frame(&ctx, 600.0, &tabs, 11, events));
        }
        // A click on the active tab reports `Activate` of it.
        assert_eq!(got, vec![TabEvent::Activate(11)]);
    }

    /// E2E E2: a plain (vertical) wheel scrolls the tabs sideways.
    #[test]
    fn plain_wheel_scrolls_tabs() {
        let ctx = egui::Context::default();
        let tabs = infos(20);
        for _ in 0..3 {
            frame(&ctx, 600.0, &tabs, 0, vec![]);
        }
        // The left part of the first tab (its `×` is on the right), past
        // the picture.
        let at = Pos2::new(24.0 + glyphs::MARK + MARK_GAP + GAP, 20.0);
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -2000.0),
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &ctx,
            600.0,
            &tabs,
            0,
            vec![egui::Event::PointerMoved(at), wheel],
        );
        for _ in 0..60 {
            frame(&ctx, 600.0, &tabs, 0, vec![]);
        }
        let mut got = Vec::new();
        for events in click(at) {
            got.extend(frame(&ctx, 600.0, &tabs, 0, events));
        }
        match got.as_slice() {
            [TabEvent::Activate(i)] => assert!(*i > 0, "scrolled past the first tab"),
            other => panic!("{other:?}"),
        }
    }

    /// Fill of tab 1 of 2 (the active one), and the title colors.
    fn active_tab_look(pane_active: bool, pal: &Palette) -> (Color32, Vec<Color32>) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
            ..Default::default()
        };
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tab_bar(ui, Id::new("bar"), &infos(2), 1, pane_active, pal);
                });
            });
        }
        let shapes = || out.shapes.iter().map(|s| &s.shape);
        let width = tab_width(f32::INFINITY, 1);
        let fill = shapes().find_map(|s| match s {
            Shape::Rect(r) if (r.rect.width() - width).abs() < 0.5 => Some(r.fill),
            _ => None,
        });
        let titles = shapes().filter_map(|s| match s {
            Shape::Text(t) => Some(t.fallback_color),
            _ => None,
        });
        (fill.unwrap(), titles.collect())
    }

    #[test]
    fn active_tab_has_the_accent_only_in_the_active_pane() {
        for dark in [false, true] {
            for accent in crate::config::Accent::ALL {
                let pal = Palette::of(dark, accent);
                let on = active_tab_look(true, &pal);
                assert_eq!(on, (pal.cursor_bg, vec![pal.weak_fg, pal.cursor_fg]));
                let off = active_tab_look(false, &pal);
                assert_eq!(off, (pal.list_bg, vec![pal.weak_fg, pal.text_fg]));
            }
        }
    }
}
