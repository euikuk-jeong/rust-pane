//! Small vector glyphs for icon buttons (settings gear, chevrons), drawn
//! with the painter instead of font symbols: a symbol's look depends on
//! the font, and some showed as a box (`✕`, see the preview's find bar).

use eframe::egui::{self, Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Gear,
    /// `«`: fold to the left.
    FoldLeft,
    Up,
    Down,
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
    }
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
