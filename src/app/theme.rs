//! Semantic color tokens and the egui style. Screen code uses these names
//! only, never raw color values, so light/dark (and later custom themes)
//! stay in one place.
//!
//! Look: neutral modern desktop (gray window, white list cards, rounded
//! accent pills), the same on every OS; only the font is the OS's.

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke, Style, TextStyle,
    Theme, Visuals,
};

use crate::config::Accent;

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Cursor row fill in the active pane.
    pub cursor_bg: Color32,
    /// Cursor row text in the active pane (on `cursor_bg`).
    pub cursor_fg: Color32,
    /// Cursor row fill in the inactive pane (text stays `text_fg`).
    pub cursor_inactive_bg: Color32,
    pub selected_bg: Color32,
    pub selected_fg: Color32,
    /// Accent as a line: active pane outline, drop target, dragged edges.
    pub active_border: Color32,
    /// Inactive pane outline.
    pub pane_border: Color32,
    /// Window background: sidebar, status bar, around the panes.
    pub window_bg: Color32,
    /// List background (the pane card).
    pub list_bg: Color32,
    /// Top band of a pane card (drive and folder tabs) and the path field:
    /// between `list_bg` and `window_bg`, so the card's parts read apart.
    pub band_bg: Color32,
    /// Every other list row.
    pub stripe_bg: Color32,
    pub text_fg: Color32,
    /// Hidden entries; at least 3:1 against `list_bg` and `stripe_bg`.
    pub hidden_fg: Color32,
    pub weak_fg: Color32,
    pub error_fg: Color32,
    pub warn_fg: Color32,
    /// Chips and hovered path pieces; also the button fill.
    pub header_bg: Color32,
    pub folder_icon: Color32,
    pub file_icon: Color32,
}

/// The part of a [`Palette`] the ⚙ accent color changes.
struct AccentColors {
    cursor_bg: Color32,
    selected_bg: Color32,
    selected_fg: Color32,
    active_border: Color32,
}

/// Every accent has the lightness steps of the blue one, so the contrasts
/// stay the same (checked in the tests): white on `cursor_bg` and
/// `selected_fg` on `selected_bg` at least 4.5:1, `active_border` at
/// least 3:1 on every background.
fn accent_colors(dark: bool, accent: Accent) -> AccentColors {
    let [cursor_bg, selected_bg, selected_fg, active_border] = match (accent, dark) {
        (Accent::Blue, false) => [0x0064E1, 0xD5E5FB, 0x0B3D91, 0x0064E1],
        (Accent::Blue, true) => [0x0A6CE0, 0x1F3A5F, 0xCFE1FF, 0x2F84F0],
        (Accent::Teal, false) => [0x007777, 0xC9EBEA, 0x034B4B, 0x007777],
        (Accent::Teal, true) => [0x047C7C, 0x074141, 0xBCE8E7, 0x099696],
        (Accent::Green, false) => [0x257A1E, 0xD6E9D4, 0x124E0D, 0x257A1E],
        (Accent::Green, true) => [0x2C8025, 0x21411E, 0xCEE6CA, 0x4A9743],
        (Accent::Violet, false) => [0x7D45E8, 0xE6E1FB, 0x50299A, 0x7D45E8],
        (Accent::Violet, true) => [0x824BEE, 0x3D345C, 0xE1DBFC, 0x956AFE],
        // Not pink: too close to the red of permanent actions.
        (Accent::Magenta, false) => [0xB3339F, 0xF5DDEF, 0x751C68, 0xB3339F],
        (Accent::Magenta, true) => [0xB93AA5, 0x532D4B, 0xF5D7ED, 0xD058BB],
    }
    .map(|rgb: u32| {
        let [_, r, g, b] = rgb.to_be_bytes();
        Color32::from_rgb(r, g, b)
    });
    AccentColors {
        cursor_bg,
        selected_bg,
        selected_fg,
        active_border,
    }
}

impl Palette {
    /// The palette `visuals` were made from: [`style`] puts
    /// `active_border`, different in every accent, in the link color.
    pub fn for_visuals(visuals: &Visuals) -> Self {
        Accent::ALL
            .into_iter()
            .map(|accent| Self::of(visuals.dark_mode, accent))
            .find(|pal| pal.active_border == visuals.hyperlink_color)
            .unwrap_or_else(|| Self::of(visuals.dark_mode, Accent::default()))
    }

    pub fn of(dark: bool, accent: Accent) -> Self {
        let colors = accent_colors(dark, accent);
        if dark {
            Self::dark(colors)
        } else {
            Self::light(colors)
        }
    }

    fn light(accent: AccentColors) -> Self {
        Self {
            cursor_bg: accent.cursor_bg,
            cursor_fg: Color32::WHITE,
            cursor_inactive_bg: Color32::from_rgb(0xDC, 0xDC, 0xE1),
            selected_bg: accent.selected_bg,
            selected_fg: accent.selected_fg,
            active_border: accent.active_border,
            pane_border: Color32::from_rgb(0xD6, 0xD6, 0xDB),
            window_bg: Color32::from_rgb(0xEC, 0xEC, 0xEF),
            list_bg: Color32::WHITE,
            band_bg: Color32::from_rgb(0xF3, 0xF3, 0xF6),
            stripe_bg: Color32::from_rgb(0xF4, 0xF5, 0xF7),
            text_fg: Color32::from_rgb(0x1D, 0x1D, 0x1F),
            // #6E6E73 on #F4F5F7 ≈ 4.7:1.
            hidden_fg: Color32::from_rgb(0x6E, 0x6E, 0x73),
            weak_fg: Color32::from_rgb(0x6E, 0x6E, 0x73),
            error_fg: Color32::from_rgb(0xB9, 0x1C, 0x1C),
            warn_fg: Color32::from_rgb(0xB4, 0x53, 0x09),
            header_bg: Color32::from_rgb(0xE3, 0xE3, 0xE8),
            folder_icon: Color32::from_rgb(0x4A, 0xA3, 0xEF),
            file_icon: Color32::from_rgb(0x9A, 0x9A, 0xA0),
        }
    }

    fn dark(accent: AccentColors) -> Self {
        Self {
            cursor_bg: accent.cursor_bg,
            cursor_fg: Color32::WHITE,
            cursor_inactive_bg: Color32::from_rgb(0x3A, 0x3A, 0x3E),
            selected_bg: accent.selected_bg,
            selected_fg: accent.selected_fg,
            active_border: accent.active_border,
            pane_border: Color32::from_rgb(0x3A, 0x3A, 0x3E),
            window_bg: Color32::from_rgb(0x28, 0x28, 0x2B),
            list_bg: Color32::from_rgb(0x1E, 0x1E, 0x20),
            band_bg: Color32::from_rgb(0x2A, 0x2A, 0x2D),
            stripe_bg: Color32::from_rgb(0x24, 0x24, 0x27),
            text_fg: Color32::from_rgb(0xE8, 0xE8, 0xED),
            // #98989D on #242427 ≈ 6:1.
            hidden_fg: Color32::from_rgb(0x98, 0x98, 0x9D),
            weak_fg: Color32::from_rgb(0x98, 0x98, 0x9D),
            error_fg: Color32::from_rgb(0xF8, 0x71, 0x71),
            warn_fg: Color32::from_rgb(0xFB, 0xBF, 0x24),
            header_bg: Color32::from_rgb(0x3A, 0x3A, 0x3E),
            folder_icon: Color32::from_rgb(0x5A, 0xAF, 0xF5),
            file_icon: Color32::from_rgb(0x7C, 0x7C, 0x82),
        }
    }
}

/// Spacing steps (4-point grid): gaps inside a group, between groups,
/// around a dialog and its button row.
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_S: f32 = 8.0;
pub const SPACE_L: f32 = 16.0;

/// Fill of irreversible actions (permanent delete, overwrite): white text
/// on it in both themes (`error_fg` of the dark theme is too light for
/// white text). #B91C1C: white on it ≈ 6.5:1.
pub const DANGER_FILL: Color32 = Color32::from_rgb(0xB9, 0x1C, 0x1C);

/// Sets sizes, spacing and colors for both themes; `ctx.set_theme` picks
/// one later. Again when the accent changes.
pub fn install_style(ctx: &egui::Context, accent: Accent) {
    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |s| {
            style(s, Palette::of(theme == Theme::Dark, accent))
        });
    }
}

fn style(s: &mut Style, pal: Palette) {
    let prop = |size| FontId::new(size, FontFamily::Proportional);
    s.text_styles = [
        (TextStyle::Heading, prop(17.0)),
        (TextStyle::Body, prop(13.0)),
        (TextStyle::Button, prop(13.0)),
        // 12, not 11: the smallest text the app shows (status bar job
        // button, key hints) stays readable.
        (TextStyle::Small, prop(12.0)),
        (
            TextStyle::Monospace,
            FontId::new(12.5, FontFamily::Monospace),
        ),
    ]
    .into();

    let sp = &mut s.spacing;
    sp.item_spacing = egui::vec2(SPACE_S, SPACE_XS);
    sp.button_padding = egui::vec2(10.0, SPACE_XS);
    sp.interact_size.y = 22.0;
    sp.menu_margin = Margin::same(SPACE_S as i8);
    sp.window_margin = Margin::same(SPACE_L as i8);

    let v = &mut s.visuals;
    v.panel_fill = pal.window_bg;
    v.window_fill = pal.list_bg;
    v.extreme_bg_color = pal.list_bg;
    v.faint_bg_color = pal.stripe_bg;
    // `Palette::for_visuals` tells the accent by this one.
    v.hyperlink_color = pal.active_border;
    // Text selection and selected buttons (sidebar, drive tabs).
    v.selection.bg_fill = pal.selected_bg;
    v.selection.stroke = Stroke::new(1.0_f32, pal.selected_fg);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_stroke = Stroke::new(1.0_f32, pal.pane_border);
    let shadow = |y, blur, alpha| Shadow {
        offset: [0, y],
        blur,
        spread: 0,
        color: Color32::from_black_alpha(alpha),
    };
    v.window_shadow = shadow(8, 24, 50);
    v.popup_shadow = shadow(4, 12, 35);

    let hover = pal.header_bg.lerp_to_gamma(pal.text_fg, 0.06);
    let press = pal.header_bg.lerp_to_gamma(pal.text_fg, 0.12);
    let w = &mut v.widgets;
    for (state, fill) in [
        (&mut w.noninteractive, pal.window_bg),
        (&mut w.inactive, pal.header_bg),
        (&mut w.hovered, hover),
        (&mut w.active, press),
        (&mut w.open, press),
    ] {
        state.corner_radius = CornerRadius::same(6);
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        // Thin outline: text fields share it and would vanish on a white
        // dialog without one.
        state.bg_stroke = Stroke::new(1.0_f32, pal.pane_border);
        state.fg_stroke = Stroke::new(1.0_f32, pal.text_fg);
        state.expansion = 0.0;
    }
    // egui draws a focused widget (and a pressed one) as `active`: a 2 px
    // accent outline makes the keyboard focus visible (it was a 12% fill
    // change, E2E UI review: "which button is selected").
    w.active.bg_stroke = Stroke::new(2.0_f32, pal.active_border);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast ratio of two opaque colors.
    fn contrast(a: Color32, b: Color32) -> f32 {
        let luminance = |c: Color32| {
            let [r, g, b, _] = egui::Rgba::from(c).to_array();
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_accent_is_readable_in_both_themes() {
        for dark in [false, true] {
            for accent in Accent::ALL {
                let p = Palette::of(dark, accent);
                let at_least = |min: f32, what: &str, a, b| {
                    let got = contrast(a, b);
                    assert!(got >= min, "{accent:?} dark={dark} {what}: {got}");
                };
                at_least(4.5, "cursor text", p.cursor_fg, p.cursor_bg);
                at_least(4.5, "selected text", p.selected_fg, p.selected_bg);
                for bg in [p.list_bg, p.stripe_bg, p.band_bg, p.window_bg] {
                    at_least(3.0, "outline", p.active_border, bg);
                }
            }
        }
    }

    #[test]
    fn visuals_tell_their_accent() {
        let ctx = egui::Context::default();
        for accent in Accent::ALL {
            install_style(&ctx, accent);
            for (theme, dark) in [(Theme::Light, false), (Theme::Dark, true)] {
                let got = Palette::for_visuals(&ctx.style_of(theme).visuals);
                let want = Palette::of(dark, accent);
                assert_eq!(got.cursor_bg, want.cursor_bg, "{accent:?} {theme:?}");
                assert_eq!(got.list_bg, want.list_bg, "{accent:?} {theme:?}");
            }
        }
    }
}
