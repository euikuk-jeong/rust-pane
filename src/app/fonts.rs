//! Installs OS fonts (see [`crate::platform::fonts`]): the OS UI font in
//! front of egui's built-in ones, CJK fonts after them.

use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

use crate::platform::fonts::{self, LoadedFont};

/// Installs the UI font and the CJK fallback chain. Returns a warning when
/// no CJK font was found. The warning is in English: without a CJK font,
/// Korean text would show as boxes.
pub fn install(ctx: &egui::Context) -> Option<String> {
    let mut defs = FontDefinitions::default();
    // Proportional only: Monospace keeps egui's Hack (aligned key names).
    for font in fonts::load(&fonts::ui_candidates()) {
        add(&mut defs, font, &[FontFamily::Proportional], true);
    }
    let cjk = fonts::load(&fonts::cjk_candidates());
    let warning = cjk
        .is_empty()
        .then(|| "No CJK font found: Korean text may show as boxes".to_string());
    for font in cjk {
        // After the built-in fonts: CJK falls through from the Latin font.
        add(
            &mut defs,
            font,
            &[FontFamily::Proportional, FontFamily::Monospace],
            false,
        );
    }
    ctx.set_fonts(defs);
    warning
}

fn add(defs: &mut FontDefinitions, font: LoadedFont, families: &[FontFamily], first: bool) {
    let mut data = FontData::from_owned(font.bytes);
    data.index = font.index;
    defs.font_data.insert(font.name.into(), Arc::new(data));
    for family in families {
        let list = defs.families.entry(family.clone()).or_default();
        if first {
            list.insert(0, font.name.into());
        } else {
            list.push(font.name.into());
        }
    }
}
