//! Semantic color tokens. Screen code uses these names only, never raw
//! color values, so light/dark (and later custom themes) stay in one place.

use eframe::egui::{Color32, Visuals};

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Cursor row fill in the active pane.
    pub cursor_bg: Color32,
    /// Cursor row text in the active pane (on `cursor_bg`).
    pub cursor_fg: Color32,
    /// Cursor row outline in the inactive pane.
    pub cursor_outline: Color32,
    pub selected_bg: Color32,
    pub selected_fg: Color32,
    pub active_border: Color32,
    pub text_fg: Color32,
    /// Hidden entries; at least 3:1 against the list background.
    pub hidden_fg: Color32,
    pub weak_fg: Color32,
    pub error_fg: Color32,
    pub warn_fg: Color32,
    pub header_bg: Color32,
    pub folder_icon: Color32,
    pub file_icon: Color32,
}

impl Palette {
    pub fn for_visuals(visuals: &Visuals) -> Self {
        if visuals.dark_mode {
            Self::DARK
        } else {
            Self::LIGHT
        }
    }

    const LIGHT: Self = Self {
        cursor_bg: Color32::from_rgb(0x25, 0x63, 0xEB),
        cursor_fg: Color32::WHITE,
        cursor_outline: Color32::from_rgb(0x25, 0x63, 0xEB),
        selected_bg: Color32::from_rgb(0xDB, 0xE8, 0xFE),
        selected_fg: Color32::from_rgb(0x1E, 0x3A, 0x8A),
        active_border: Color32::from_rgb(0x25, 0x63, 0xEB),
        text_fg: Color32::from_rgb(0x1F, 0x29, 0x37),
        // #6B7280 on #F8F8F8 ≈ 4.6:1.
        hidden_fg: Color32::from_rgb(0x6B, 0x72, 0x80),
        weak_fg: Color32::from_rgb(0x6B, 0x72, 0x80),
        error_fg: Color32::from_rgb(0xB9, 0x1C, 0x1C),
        warn_fg: Color32::from_rgb(0xB4, 0x53, 0x09),
        header_bg: Color32::from_rgb(0xEE, 0xEF, 0xF2),
        folder_icon: Color32::from_rgb(0xD9, 0x93, 0x1F),
        file_icon: Color32::from_rgb(0x9C, 0xA3, 0xAF),
    };

    const DARK: Self = Self {
        cursor_bg: Color32::from_rgb(0x3B, 0x82, 0xF6),
        cursor_fg: Color32::WHITE,
        cursor_outline: Color32::from_rgb(0x60, 0xA5, 0xFA),
        selected_bg: Color32::from_rgb(0x1E, 0x3A, 0x5F),
        selected_fg: Color32::from_rgb(0xBF, 0xDB, 0xFE),
        active_border: Color32::from_rgb(0x3B, 0x82, 0xF6),
        text_fg: Color32::from_rgb(0xE5, 0xE7, 0xEB),
        // #9CA3AF on #1B1B1B ≈ 7:1.
        hidden_fg: Color32::from_rgb(0x9C, 0xA3, 0xAF),
        weak_fg: Color32::from_rgb(0x9C, 0xA3, 0xAF),
        error_fg: Color32::from_rgb(0xF8, 0x71, 0x71),
        warn_fg: Color32::from_rgb(0xFB, 0xBF, 0x24),
        header_bg: Color32::from_rgb(0x26, 0x28, 0x2D),
        folder_icon: Color32::from_rgb(0xE8, 0xB3, 0x4B),
        file_icon: Color32::from_rgb(0x6B, 0x72, 0x80),
    };
}
