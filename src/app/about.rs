//! ⚙ "정보…": app name, version, icon, repository and license. The values
//! come from Cargo.toml at build time.

use eframe::egui::{self, Id, RichText};

use super::buttons;
use super::theme::Palette;

pub const NAME: &str = env!("CARGO_PKG_NAME");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
pub const LICENSE: &str = env!("CARGO_PKG_LICENSE");

const ICON_PNG: &[u8] = include_bytes!("../../assets/icon/icon-256.png");
/// Icon side in points.
const ICON_SIDE: f32 = 64.0;

/// Open "정보" window. The icon texture is made on the first frame.
#[derive(Default)]
pub struct About {
    icon: Option<egui::TextureHandle>,
}

/// `v0.3.3` style, as on the release tags.
pub fn version_text() -> String {
    format!("v{VERSION}")
}

/// The main window's title: name and version (`rust-pane v0.5.0`,
/// 2026-12-21 batch 2 item 14).
pub fn window_title() -> String {
    format!("{NAME} {}", version_text())
}

fn icon_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png).ok()?;
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let pixels = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    Some(ctx.load_texture("about-icon", pixels, egui::TextureOptions::LINEAR))
}

/// Draws the window; `true` when the user closed it (button, `Esc`, click
/// outside).
pub fn show(ctx: &egui::Context, about: &mut About, pal: &Palette) -> bool {
    if about.icon.is_none() {
        about.icon = icon_texture(ctx);
    }
    let mut close = false;
    let modal = egui::Modal::new(Id::new("about-dialog")).show(ctx, |ui| {
        ui.set_width(320.0);
        ui.vertical_centered(|ui| {
            if let Some(tex) = &about.icon {
                ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(ICON_SIDE, ICON_SIDE)));
            }
            ui.add_space(4.0);
            ui.heading(NAME);
            ui.label(version_text());
            ui.add_space(8.0);
            ui.hyperlink_to("GitHub 저장소", REPOSITORY)
                .on_hover_text(REPOSITORY);
            ui.label(RichText::new(format!("라이선스: {LICENSE}")).color(pal.weak_fg));
            let ok = buttons::footer(ui, |ui| {
                buttons::button(ui, "닫기", buttons::Kind::Secondary, pal)
            });
            if ok.clicked() {
                close = true;
            }
        });
    });
    close || modal.should_close()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_cargo() {
        assert_eq!(version_text(), format!("v{}", env!("CARGO_PKG_VERSION")));
        assert!(!VERSION.is_empty());
        assert_eq!(
            window_title(),
            format!("rust-pane v{}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn repository_is_https_link() {
        assert!(REPOSITORY.starts_with("https://"));
        assert_eq!(LICENSE, "MIT OR Apache-2.0");
    }

    #[test]
    fn icon_decodes() {
        let img = image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png).unwrap();
        assert_eq!((img.width(), img.height()), (256, 256));
    }
}
