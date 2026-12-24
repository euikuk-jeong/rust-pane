//! Installs OS fonts (see [`crate::platform::fonts`]): the OS UI font in
//! front of egui's built-in ones, CJK fonts after them.

use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

use super::markdown;
use crate::platform::fonts::{self, Files, LoadedFont};

/// Installs the UI font and the CJK fallback chain. Returns a warning when
/// no CJK font was found. The warning is in English: without a CJK font,
/// Korean text would show as boxes.
pub fn install(ctx: &egui::Context) -> Option<String> {
    let mut defs = FontDefinitions::default();
    let mut files = Files::default();
    // Proportional only: Monospace keeps egui's Hack (aligned key names).
    for font in fonts::load(&fonts::ui_candidates(), &mut files) {
        add(&mut defs, font, &[FontFamily::Proportional], true);
    }
    let cjk = fonts::load(&fonts::cjk_candidates(), &mut files);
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
    let bold = fonts::load(&fonts::bold_candidates(), &mut files);
    add_bold_family(&mut defs, bold);
    ctx.set_fonts(defs);
    warning
}

/// The Markdown bold family ([`markdown::BOLD_FAMILY`]): the bold fonts
/// found, then the whole regular chain for characters they lack. Only
/// made when a bold font exists (else bold text uses the strong color).
fn add_bold_family(defs: &mut FontDefinitions, bold: Vec<LoadedFont>) {
    if bold.is_empty() {
        return;
    }
    let mut list = Vec::new();
    for font in bold {
        let mut data = FontData::from_static(font.bytes);
        data.index = font.index;
        defs.font_data.insert(font.name.into(), Arc::new(data));
        list.push(font.name.to_string());
    }
    list.extend(
        defs.families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default(),
    );
    defs.families
        .insert(FontFamily::Name(markdown::BOLD_FAMILY.into()), list);
}

fn add(defs: &mut FontDefinitions, font: LoadedFont, families: &[FontFamily], first: bool) {
    let mut data = FontData::from_static(font.bytes);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn font(name: &'static str) -> LoadedFont {
        LoadedFont {
            name,
            bytes: &[0; 4],
            index: 0,
        }
    }

    /// Bold fonts first, then the regular chain; no bold font, no family
    /// (the renderer then falls back to the strong color).
    #[test]
    fn bold_family_puts_bold_first() {
        let mut defs = FontDefinitions::default();
        add_bold_family(&mut defs, Vec::new());
        let family = FontFamily::Name(markdown::BOLD_FAMILY.into());
        assert!(!defs.families.contains_key(&family));
        let regular = defs.families[&FontFamily::Proportional].clone();
        add_bold_family(&mut defs, vec![font("B1"), font("B2")]);
        let list = &defs.families[&family];
        assert_eq!(list[..2], ["B1".to_string(), "B2".to_string()]);
        assert_eq!(list[2..], regular[..]);
        assert!(defs.font_data.contains_key("B1"));
    }
}
