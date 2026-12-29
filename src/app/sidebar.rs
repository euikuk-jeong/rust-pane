//! Left sidebar: home, favorites, volumes. A click moves the active pane.
//! Like [`super::view`], drawing reports what happened and the caller
//! changes state.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, Rect, TextStyle};

use super::glyphs::{self, Glyph};
use super::theme::Palette;
use super::view::DragFiles;
use super::{elide, layout};
use crate::filesystem::{format, name};
use crate::platform;
use crate::platform::volumes::{Info, Space};

/// The keys of [`super::keys::Action::ToggleSidebar`], for tooltips.
pub const TOGGLE_KEYS: &str = if cfg!(target_os = "macos") {
    "Cmd+Option+S"
} else {
    "Ctrl+F1"
};

/// The answer to those keys in a window too narrow for the sidebar.
/// Short: it shows in narrow windows only (E2E sidebarkey I1).
pub const NO_ROOM: &str = "사이드바를 보려면 창을 넓혀 주세요";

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
    /// What is known by now of `volumes`.
    pub volume_info: &'a HashMap<PathBuf, Info>,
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
    // One item; `index` follows `flat` order. `info`: a volume.
    let mut item = |ui: &mut egui::Ui, path: &Path, label: String, info: Option<Info>| {
        let selected = highlight == Some(index);
        index += 1;
        let resp = match info {
            None => ui
                .add(egui::Button::selectable(selected, label).truncate())
                .on_hover_text(name::display(path.as_os_str())),
            Some(info) => {
                volume_row(ui, &label, info, selected, pal).on_hover_text(volume_hover(path, info))
            }
        };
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
                .on_hover_text(format!(
                    "사이드바 접기 ({TOGGLE_KEYS} 또는 설정 메뉴로 다시 표시)"
                ))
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
                item(ui, home, "홈".into(), None);
            }

            ui.add_space(8.0);
            heading(ui, "즐겨찾기", pal);
            for (i, fav) in places.favorites.iter().enumerate() {
                let resp = item(ui, fav, place_label(fav), None);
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

            ui.add_space(4.0);
            ui.separator();
            heading(ui, "볼륨", pal);
            for vol in places.volumes {
                let info = places.volume_info.get(vol).copied().unwrap_or_default();
                item(ui, vol, place_label(vol), Some(info));
            }
        });
    });
    out
}

/// "3.65TB 중 15.3GB 사용 가능".
fn space_text(s: Space) -> String {
    let [total, free] = [s.total, s.free].map(|b| format::capacity(b, platform::SIZE_UNIT_BASE));
    format!("{total} 중 {free} 사용 가능")
}

/// [`space_text`] and shorter ones for a narrow place, longest first.
pub fn space_forms(s: Space) -> [String; 3] {
    let [total, free] = [s.total, s.free].map(|b| format::capacity(b, platform::SIZE_UNIT_BASE));
    [
        space_text(s),
        format!("{total} 중 {free} 남음"),
        format!("{free} 남음"),
    ]
}

/// Tooltip of a volume: its path, and all of its space line.
pub fn volume_hover(path: &Path, info: Info) -> String {
    let path = name::display(path.as_os_str());
    match info.space {
        Some(s) => format!("{path}\n{}", space_text(s)),
        None => path,
    }
}

/// Height of [`space_bar`].
pub const BAR: f32 = 3.0;

/// The used part of a volume as a thin bar over `track`; red when little
/// is free.
pub fn space_bar(painter: &egui::Painter, track: Rect, s: Space, pal: &Palette) {
    let mut used = track;
    used.set_width(track.width() * s.used());
    let fill = if s.low() {
        pal.error_fg
    } else {
        pal.folder_icon
    };
    painter.rect_filled(track, BAR / 2.0, pal.pane_border);
    painter.rect_filled(used, BAR / 2.0, fill);
}

/// Picture, name and free space on one line, a thin bar of the used part
/// under them.
fn volume_row(
    ui: &mut egui::Ui,
    label: &str,
    info: Info,
    selected: bool,
    pal: &Palette,
) -> egui::Response {
    const PAD: f32 = 6.0;
    const GAP: f32 = 6.0;
    // A long name is cut to this before the space text goes.
    const MIN_NAME: f32 = 32.0;
    let line = ui.spacing().interact_size.y;
    let size = egui::vec2(ui.available_width(), line + BAR + 4.0);
    // An empty button: fill, hover and focus ring as the other places.
    let resp = ui.add(egui::Button::selectable(selected, "").min_size(size));
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
    });
    let rect = resp.rect.shrink2(egui::vec2(PAD, 0.0));
    let text_y = rect.top() + line / 2.0 + 1.0;
    let (fg, weak) = if selected {
        let fg = ui.visuals().selection.stroke.color;
        (fg, fg)
    } else {
        (pal.text_fg, pal.weak_fg)
    };

    let icon = Rect::from_center_size(
        egui::pos2(rect.left() + glyphs::MARK / 2.0, text_y),
        egui::Vec2::splat(glyphs::MARK - 2.0),
    );
    glyphs::paint(ui.painter(), icon, Glyph::of_volume(info.kind), fg);

    let galley = |text: &str, style: TextStyle| {
        let font = style.resolve(ui.style());
        ui.painter()
            .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
    };
    let left = icon.right() + GAP;
    let room = rect.right() - left;
    let full = galley(label, TextStyle::Body);
    // The longest space text that leaves the name two fifths of the line,
    // else the shortest beside a name cut further.
    let leaves = |g: &std::sync::Arc<egui::Galley>, name: f32| {
        g.size().x + GAP + full.size().x.min(name) <= room
    };
    let space = info.space.and_then(|s| {
        let forms = space_forms(s).map(|t| galley(&t, TextStyle::Small));
        let fits = forms.iter().find(|g| leaves(g, room * 0.4));
        let last = forms.last().filter(|g| leaves(g, MIN_NAME));
        fits.or(last).cloned()
    });
    let taken = space.as_ref().map_or(0.0, |g| g.size().x + GAP);
    let shown = elide::middle(label, |t| {
        galley(t, TextStyle::Body).size().x <= room - taken
    });
    let shown = shown.map_or(full, |t| galley(&t, TextStyle::Body));
    let painter = ui
        .painter()
        .with_clip_rect(resp.rect.intersect(ui.clip_rect()));
    painter.galley(egui::pos2(left, text_y - shown.size().y / 2.0), shown, fg);
    if let Some(g) = space {
        let at = egui::pos2(rect.right() - g.size().x, text_y - g.size().y / 2.0);
        painter.galley(at, g, weak);
    }

    if let Some(s) = info.space {
        let bottom = resp.rect.bottom() - 3.0;
        let track = Rect::from_min_max(
            egui::pos2(rect.left(), bottom - BAR),
            egui::pos2(rect.right(), bottom),
        );
        space_bar(&painter, track, s, pal);
    }
    resp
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

    const SPACE: Space = Space {
        total: 4_013_150_000_000,
        free: 16_430_000_000,
    };

    #[test]
    fn space_is_total_then_free() {
        let text = space_text(SPACE);
        let expected = if platform::SIZE_UNIT_BASE == 1024 {
            "3.64TB 중 15.3GB 사용 가능"
        } else {
            "4.01TB 중 16.4GB 사용 가능"
        };
        assert_eq!(text, expected);
        let info = Info {
            space: Some(SPACE),
            ..Info::default()
        };
        assert_eq!(volume_hover(Path::new("/x"), info), format!("/x\n{text}"));
        assert_eq!(volume_hover(Path::new("/x"), Info::default()), "/x");
    }

    /// Texts of the sidebar at `width`, with their rects.
    fn drawn(width: f32, volume: &str, info: Info) -> Vec<(String, Rect)> {
        let ctx = egui::Context::default();
        super::super::theme::install_style(&ctx, Default::default());
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let volumes = [PathBuf::from(volume)];
        let known = HashMap::from([(volumes[0].clone(), info)]);
        let mut texts = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 500.0),
                )),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::SidePanel::left("s")
                    .exact_width(width)
                    .show(ctx, |ui| {
                        let places = Places {
                            home: None,
                            favorites: &[],
                            volumes: &volumes,
                            volume_info: &known,
                        };
                        sidebar_ui(ui, &places, Path::new("/elsewhere"), &pal);
                    });
            });
            let shown = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if !t.galley.text().is_empty() => {
                    Some((t.galley.text().to_string(), t.visual_bounding_rect()))
                }
                _ => None,
            });
            texts = shown.collect();
        }
        texts
    }

    #[test]
    fn a_volume_is_one_line_at_every_sidebar_width() {
        let info = Info {
            space: Some(SPACE),
            ..Info::default()
        };
        let forms = space_forms(SPACE);
        let (lo, hi) = crate::config::SIDEBAR_WIDTH_RANGE;
        for volume in ["/C", "/Volumes/아주 긴 이름의 외장 디스크 2026"] {
            // Shorter forms as the sidebar narrows, never back.
            let mut last = 0;
            for width in [hi, 240.0, 200.0, lo] {
                let texts = drawn(width, volume, info);
                let space = texts.iter().find(|(t, _)| forms.contains(t));
                let (text, rect) = space.unwrap_or_else(|| panic!("{width} {volume}: {texts:?}"));
                assert!(rect.right() <= width, "{width}: {rect:?}");
                let form = forms.iter().position(|f| f == text).unwrap();
                assert!(form >= last, "{width} {volume}: {text}");
                assert!(width < hi || form == 0, "{volume}: {text}");
                last = form;
                let (_, name) = texts
                    .iter()
                    .find(|(t, r)| t != text && (r.center().y - rect.center().y).abs() < 4.0)
                    .expect("the name on the same line");
                assert!(name.right() < rect.left(), "{width} {volume}: {texts:?}");
            }
        }
    }

    #[test]
    fn a_volume_without_a_disk_shows_its_name_only() {
        let texts = drawn(200.0, "/C", Info::default());
        assert!(texts.iter().any(|(t, _)| t == "C"), "{texts:?}");
        assert!(!texts.iter().any(|(t, _)| t.contains('중')), "{texts:?}");
    }

    #[test]
    fn flat_order_matches_drawing() {
        let favs = [PathBuf::from("/f")];
        let vols = [PathBuf::from("/")];
        let places = Places {
            home: Some(Path::new("/h")),
            favorites: &favs,
            volumes: &vols,
            volume_info: &HashMap::new(),
        };
        assert_eq!(
            places.flat(),
            vec![PathBuf::from("/h"), PathBuf::from("/f"), PathBuf::from("/")]
        );
    }
}
