//! Adds OS CJK fonts after egui's built-in ones (see
//! [`crate::platform::fonts`]).

use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

use crate::platform::fonts;

/// Installs the CJK fallback chain. Returns a warning when no CJK font
/// was found. The warning is in English: without a CJK font, Korean text
/// would show as boxes.
pub fn install(ctx: &egui::Context) -> Option<String> {
    let loaded = fonts::load(&fonts::cjk_candidates());
    if loaded.is_empty() {
        return Some("No CJK font found: Korean text may show as boxes".into());
    }
    let mut defs = FontDefinitions::default();
    for font in loaded {
        let mut data = FontData::from_owned(font.bytes);
        data.index = font.index;
        defs.font_data.insert(font.name.into(), Arc::new(data));
        // After the built-in fonts: Latin keeps its look, CJK falls through.
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            defs.families
                .entry(family)
                .or_default()
                .push(font.name.into());
        }
    }
    ctx.set_fonts(defs);
    None
}
