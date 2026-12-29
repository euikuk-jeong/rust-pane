//! Dialog buttons in three kinds and the dialog's button row, so every
//! dialog shows which button runs and which has the keyboard focus the
//! same way.
//!
//! - Primary: the dialog's action (accent fill). One per dialog.
//! - Secondary: cancel and the rest (outline only).
//! - Danger: an action that cannot be undone (red fill).
//!
//! The focused button gets a 2 px accent ring outside its edge; the
//! theme gives other widgets the same ring through `widgets.active`.

use eframe::egui::{
    self, Color32, CornerRadius, Layout, Response, RichText, Stroke, StrokeKind, Ui, Vec2,
};

use super::theme::{self, Palette};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Secondary,
    Danger,
}

/// Fill and text color of a button of `kind`; `None` fill = the theme's.
pub fn colors(kind: Kind, pal: &Palette) -> (Option<Color32>, Color32) {
    match kind {
        Kind::Primary => (Some(pal.cursor_bg), pal.cursor_fg),
        Kind::Secondary => (None, pal.text_fg),
        Kind::Danger => (Some(theme::DANGER_FILL), Color32::WHITE),
    }
}

/// Smallest dialog button, so short labels ("확인") are not tiny targets.
pub const MIN_SIZE: Vec2 = Vec2::new(84.0, 28.0);

pub fn button(ui: &mut Ui, label: &str, kind: Kind, pal: &Palette) -> Response {
    button_enabled(ui, label, kind, true, pal)
}

pub fn button_enabled(
    ui: &mut Ui,
    label: &str,
    kind: Kind,
    enabled: bool,
    pal: &Palette,
) -> Response {
    let (fill, fg) = colors(kind, pal);
    let mut text = RichText::new(label).color(fg);
    if kind != Kind::Secondary {
        text = text.strong();
    }
    let mut b = egui::Button::new(text).min_size(MIN_SIZE);
    // An explicit stroke: the theme's focus stroke would draw a second
    // ring inside the one painted below.
    b = match fill {
        Some(fill) => b.fill(fill).stroke(Stroke::NONE),
        None => b.stroke(Stroke::new(1.0_f32, pal.pane_border)),
    };
    let resp = ui.add_enabled(enabled, b);
    let radius = ui.visuals().widgets.inactive.corner_radius;
    if fill.is_some() && enabled {
        // A filled button keeps its fill on hover: lighten it instead.
        let shade = if resp.is_pointer_button_down_on() {
            Some(Color32::from_black_alpha(40))
        } else if resp.hovered() {
            Some(Color32::from_white_alpha(28))
        } else {
            None
        };
        if let Some(shade) = shade {
            ui.painter().rect_filled(resp.rect, radius, shade);
        }
    }
    if resp.has_focus() {
        focus_ring(ui, resp.rect, radius, pal);
    }
    resp
}

/// The keyboard focus ring: 2 px accent, 2 px outside `rect`.
pub fn focus_ring(ui: &Ui, rect: egui::Rect, radius: CornerRadius, pal: &Palette) {
    ui.painter().rect_stroke(
        rect.expand(2.0),
        CornerRadius::from(radius.average() + 2.0),
        Stroke::new(2.0_f32, pal.active_border),
        StrokeKind::Outside,
    );
}

/// Least room beside a dialog's content: its frame and a small gap to
/// the window's edge, both sides together.
const DIALOG_MARGIN: f32 = 40.0;

/// Makes the dialog's content `width` wide, or as wide as the window has
/// room for.
pub fn dialog_width(ui: &mut Ui, width: f32) {
    let room = ui.ctx().screen_rect().width() - DIALOG_MARGIN;
    ui.set_width(width.min(room.max(0.0)));
}

/// The button row at the bottom of a dialog, right-aligned (Windows
/// order: the action left of cancel). Right to left: add cancel first,
/// then the action.
pub fn footer<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(theme::SPACE_L);
    // In a row first: a right-to-left layout straight in the dialog would
    // take all of its height.
    ui.horizontal(|ui| {
        // Wrapped: in a window too narrow for all of them, the last buttons
        // go to a second row instead of making the dialog wider.
        let layout = Layout::right_to_left(egui::Align::Center).with_main_wrap(true);
        ui.with_layout(layout, |ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            add(ui)
        })
        .inner
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_have_distinct_looks_in_both_themes() {
        for pal in [
            Palette::of(false, Default::default()),
            Palette::of(true, Default::default()),
        ] {
            let (p, pf) = colors(Kind::Primary, &pal);
            let (s, sf) = colors(Kind::Secondary, &pal);
            let (d, df) = colors(Kind::Danger, &pal);
            assert_eq!(p, Some(pal.cursor_bg));
            assert_eq!(pf, pal.cursor_fg);
            assert_eq!(s, None, "secondary: the theme's fill, an outline");
            assert_eq!(sf, pal.text_fg);
            assert_eq!(d, Some(theme::DANGER_FILL));
            assert_eq!(df, Color32::WHITE);
            assert_ne!(p, d);
        }
    }
}
