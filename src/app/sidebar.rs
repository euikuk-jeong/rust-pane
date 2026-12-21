//! Left sidebar: home, favorites, volumes. A click moves the active pane.
//! Like [`super::view`], drawing reports what happened and the caller
//! changes state.

use std::path::{Path, PathBuf};

use eframe::egui;

use super::glyphs::{self, Glyph};
use super::layout;
use super::theme::Palette;
use super::view::DragFiles;
use crate::filesystem::name;

#[derive(Debug, Default)]
pub struct SidebarOutput {
    pub navigate: Option<PathBuf>,
    pub add_favorite: bool,
    pub remove_favorite: Option<usize>,
    pub collapse: bool,
    /// Rows dragged over a place now: its path (the pointer hint).
    pub drop_hover: Option<PathBuf>,
    /// Rows dropped on a place: into its path.
    pub dropped: Option<(DragFiles, PathBuf)>,
}

pub struct Places<'a> {
    pub home: Option<&'a Path>,
    pub favorites: &'a [PathBuf],
    pub volumes: &'a [PathBuf],
}

impl Places<'_> {
    /// Every place in drawing order, for [`layout::best_match`].
    fn flat(&self) -> Vec<PathBuf> {
        self.home
            .iter()
            .map(|h| h.to_path_buf())
            .chain(self.favorites.iter().cloned())
            .chain(self.volumes.iter().cloned())
            .collect()
    }
}

/// Short name for a place: its last component, or the whole path for a
/// root (`/`, `C:\` → `C:`).
pub fn place_label(path: &Path) -> String {
    match path.file_name() {
        Some(n) => name::display(n),
        None => {
            let s = name::display(path.as_os_str());
            match s.strip_suffix('\\') {
                Some(drive) if drive.ends_with(':') => drive.to_owned(),
                _ => s,
            }
        }
    }
}

pub fn sidebar_ui(
    ui: &mut egui::Ui,
    places: &Places<'_>,
    current: &Path,
    pal: &Palette,
) -> SidebarOutput {
    let mut out = SidebarOutput::default();
    let flat = places.flat();
    let highlight = layout::best_match(&flat, current);
    let mut index = 0;
    // One item; `index` follows `flat` order.
    let mut item = |ui: &mut egui::Ui, path: &Path, label: String| -> egui::Response {
        let selected = highlight == Some(index);
        index += 1;
        let resp = ui
            .add(egui::Button::selectable(selected, label).truncate())
            .on_hover_text(name::display(path.as_os_str()));
        if resp.clicked() {
            out.navigate = Some(path.to_path_buf());
        }
        if resp.dnd_hover_payload::<DragFiles>().is_some() {
            out.drop_hover = Some(path.to_path_buf());
            ui.painter().rect_stroke(
                resp.rect,
                egui::CornerRadius::same(4),
                egui::Stroke::new(2.0_f32, pal.active_border),
                egui::StrokeKind::Inside,
            );
        }
        if let Some(files) = resp.dnd_release_payload::<DragFiles>() {
            out.dropped = Some(((*files).clone(), path.to_path_buf()));
        }
        resp
    };

    ui.horizontal(|ui| {
        heading(ui, "위치", pal);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if glyphs::button(ui, Glyph::FoldLeft, pal)
                .on_hover_text("사이드바 접기 (설정 메뉴에서 다시 표시)")
                .clicked()
            {
                out.collapse = true;
            }
        });
    });
    egui::ScrollArea::vertical().show(ui, |ui| {
        // Full-width, left-aligned items: the selected one is a pill
        // across the sidebar.
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
            if let Some(home) = places.home {
                item(ui, home, "홈".into());
            }

            ui.add_space(8.0);
            heading(ui, "즐겨찾기", pal);
            for (i, fav) in places.favorites.iter().enumerate() {
                let resp = item(ui, fav, place_label(fav));
                resp.context_menu(|ui| {
                    if ui.button("즐겨찾기에서 제거").clicked() {
                        out.remove_favorite = Some(i);
                        ui.close();
                    }
                });
            }
            let already = places.favorites.iter().any(|f| f == current);
            let add = ui
                .add_enabled(!already, egui::Button::new("+ 현재 폴더 추가").small())
                .on_hover_text(name::display(current.as_os_str()));
            if add.clicked() {
                out.add_favorite = true;
            }

            ui.add_space(8.0);
            heading(ui, "볼륨", pal);
            for vol in places.volumes {
                item(ui, vol, place_label(vol));
            }
        });
    });
    out
}

fn heading(ui: &mut egui::Ui, text: &str, pal: &Palette) {
    ui.label(
        egui::RichText::new(text)
            .small()
            .strong()
            .color(pal.weak_fg),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(place_label(Path::new("/home/u/작업")), "작업");
        assert_eq!(place_label(Path::new("/Volumes/USB 1")), "USB 1");
        assert_eq!(place_label(Path::new("/")), "/");
    }

    #[cfg(windows)]
    #[test]
    fn drive_label_drops_backslash() {
        assert_eq!(place_label(Path::new(r"C:\")), "C:");
        assert_eq!(place_label(Path::new(r"C:\Users")), "Users");
    }

    #[test]
    fn flat_order_matches_drawing() {
        let favs = [PathBuf::from("/f")];
        let vols = [PathBuf::from("/")];
        let places = Places {
            home: Some(Path::new("/h")),
            favorites: &favs,
            volumes: &vols,
        };
        assert_eq!(
            places.flat(),
            vec![PathBuf::from("/h"), PathBuf::from("/f"), PathBuf::from("/")]
        );
    }
}
