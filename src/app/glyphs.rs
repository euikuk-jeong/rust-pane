//! Small vector glyphs for icon buttons (settings gear, chevrons), drawn
//! with the painter instead of font symbols: a symbol's look depends on
//! the font, and some showed as a box (`✕`, see the preview's find bar).

use eframe::egui::{
    self, Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Gear,
    /// `«`: fold to the left.
    FoldLeft,
    Up,
    Down,
    /// A folded tree row.
    Right,
    /// A built-in disk, and drives in general.
    Disk,
    Usb,
    Network,
    Optical,
    /// Folder tabs.
    Tabs,
}

impl Glyph {
    pub fn of_volume(kind: crate::platform::volumes::Kind) -> Self {
        use crate::platform::volumes::Kind;
        match kind {
            Kind::Fixed => Self::Disk,
            Kind::Removable => Self::Usb,
            Kind::Network => Self::Network,
            Kind::Optical => Self::Optical,
        }
    }
}

/// Draws `glyph` in `rect` (a square works best) in `color`.
pub fn paint(painter: &Painter, rect: Rect, glyph: Glyph, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) / 2.0;
    let stroke = Stroke::new((r * 0.18).max(1.3), color);
    match glyph {
        Glyph::Gear => {
            // Eight teeth around a ring, a hole in the middle.
            let ring = r * 0.62;
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                let dir = Vec2::angled(a);
                painter.line_segment(
                    [c + dir * ring * 0.9, c + dir * r * 0.98],
                    Stroke::new(r * 0.32, color),
                );
            }
            painter.circle_stroke(c, ring * 0.8, Stroke::new(r * 0.3, color));
        }
        Glyph::FoldLeft => {
            for dx in [-r * 0.3, r * 0.3] {
                chevron(
                    painter,
                    c + Vec2::new(dx, 0.0),
                    r * 0.45,
                    Vec2::LEFT,
                    stroke,
                );
            }
        }
        Glyph::Up => chevron(painter, c, r * 0.6, Vec2::UP, stroke),
        Glyph::Down => chevron(painter, c, r * 0.6, Vec2::DOWN, stroke),
        Glyph::Right => chevron(painter, c, r * 0.6, Vec2::RIGHT, stroke),
        Glyph::Disk => drive_box(painter, c, r, stroke),
        Glyph::Usb => {
            // A stick: the plug above the body.
            let at = |x: f32, y: f32| c + Vec2::new(x, y) * r;
            let body = Rect::from_min_max(at(-0.55, -0.25), at(0.55, 0.95));
            let plug = Rect::from_min_max(at(-0.32, -0.95), at(0.32, -0.25));
            painter.rect_stroke(body, r * 0.2, stroke, StrokeKind::Middle);
            painter.rect_stroke(plug, 0.0, stroke, StrokeKind::Middle);
        }
        Glyph::Network => {
            // A drive on a cable.
            drive_box(painter, c - Vec2::new(0.0, r * 0.4), r, stroke);
            let y = c.y + r * 0.75;
            painter.vline(c.x, (c.y + r * 0.1)..=y, stroke);
            painter.hline((c.x - r * 0.9)..=(c.x + r * 0.9), y, stroke);
            painter.circle_filled(Pos2::new(c.x, y), r * 0.24, color);
        }
        Glyph::Optical => {
            painter.circle_stroke(c, r * 0.9, stroke);
            painter.circle_stroke(c, r * 0.28, stroke);
        }
        Glyph::Tabs => {
            // A window with two tabs, the first one in front.
            let at = |x: f32, y: f32| c + Vec2::new(x, y) * r;
            let page = Rect::from_min_max(at(-0.95, -0.25), at(0.95, 0.8));
            painter.rect_stroke(page, r * 0.1, stroke, StrokeKind::Middle);
            let front = Rect::from_min_max(at(-0.95, -0.8), at(-0.05, -0.25));
            painter.rect_filled(front.expand(stroke.width / 2.0), r * 0.1, color);
            let back = vec![at(0.2, -0.75), at(0.95, -0.75), at(0.95, -0.25)];
            painter.add(Shape::line(back, stroke));
        }
    }
}

/// A flat drive with its light, `r` = half of the width.
fn drive_box(painter: &Painter, c: Pos2, r: f32, stroke: Stroke) {
    let body = Rect::from_center_size(c, Vec2::new(r * 1.9, r * 1.05));
    painter.rect_stroke(body, r * 0.2, stroke, StrokeKind::Middle);
    painter.circle_filled(c + Vec2::new(r * 0.55, 0.0), r * 0.17, stroke.color);
    painter.hline((c.x - r * 0.6)..=(c.x + r * 0.05), c.y, stroke);
}

/// Side of a [`mark`].
pub const MARK: f32 = 16.0;

/// A picture that tells what its row is (drives, tabs), not a button.
pub fn mark(ui: &mut Ui, glyph: Glyph, height: f32, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(MARK, height), Sense::hover());
    let square = Rect::from_center_size(rect.center(), Vec2::splat(MARK - 2.0));
    paint(ui.painter(), square, glyph, color);
    resp
}

/// A `>`-like stroke of half size `h` pointing toward `dir` (a unit axis).
fn chevron(painter: &Painter, c: Pos2, h: f32, dir: Vec2, stroke: Stroke) {
    let side = dir.rot90();
    let tip = c + dir * h * 0.5;
    let back = c - dir * h * 0.5;
    painter.add(Shape::line(
        vec![back + side * h, tip, back - side * h],
        stroke,
    ));
}

/// A frameless icon button the size of a small button, with a hover fill
/// and the focus ring of the dialog buttons.
pub fn button(ui: &mut Ui, glyph: Glyph, pal: &super::theme::Palette) -> Response {
    let side = ui.spacing().interact_size.y;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    let visuals = ui.style().interact(&resp);
    if resp.hovered() || resp.is_pointer_button_down_on() {
        ui.painter()
            .rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    }
    if resp.has_focus() {
        super::buttons::focus_ring(ui, rect, visuals.corner_radius, pal);
    }
    paint(ui.painter(), rect.shrink(side * 0.22), glyph, pal.text_fg);
    resp
}

/// A menu button showing `glyph` (the status bar's settings menu).
pub fn menu_button<R>(
    ui: &mut Ui,
    glyph: Glyph,
    pal: &super::theme::Palette,
    content: impl FnOnce(&mut Ui) -> R,
) -> (Response, Option<R>) {
    let side = ui.spacing().interact_size.y;
    let button = egui::Button::new("")
        .min_size(Vec2::splat(side))
        .frame_when_inactive(false);
    let (resp, inner) = egui::containers::menu::MenuButton::from_button(button).ui(ui, content);
    paint(
        ui.painter(),
        resp.rect.shrink(side * 0.22),
        glyph,
        pal.text_fg,
    );
    (resp, inner.map(|i| i.inner))
}
