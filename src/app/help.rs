//! `F1` shortcut overlay. The table is built per OS so the names match the
//! keyboard (mac `Cmd`/`Option`, Windows `Ctrl`/`Alt`).

use eframe::egui::{
    self, Align2, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, TextStyle, Ui, Vec2,
};

use super::buttons;
use super::theme::{self, Palette};

pub struct Section {
    pub title: &'static str,
    /// Keys and what they do. ` / ` between keys: each gets its own box.
    pub rows: Vec<(String, &'static str)>,
}

/// Shortcut table. `{C}` = command (Cmd/Ctrl), `{A}` = Alt/Option.
pub fn sections(is_mac: bool) -> Vec<Section> {
    let (c, a) = if is_mac {
        ("Cmd", "Option")
    } else {
        ("Ctrl", "Alt")
    };
    let k = |s: &str| s.replace("{C}", c).replace("{A}", a);
    let mut sections = vec![
        Section {
            title: "이동",
            rows: vec![
                (k("↑ / ↓ / PgUp / PgDn / Home / End"), "커서 이동"),
                (k("← / →"), "목록: 옆 열로 · 썸네일: 옆 항목으로"),
                (
                    k("Enter / 더블클릭"),
                    "폴더 열기 · 파일을 기본 앱으로 (폴더 바로가기 .lnk는 그 폴더로)",
                ),
                (
                    k(if is_mac {
                        "{A}+↑ / {C}+↑"
                    } else {
                        "{A}+↑"
                    }),
                    "상위 폴더",
                ),
                (k("Tab / Shift+Tab"), "다른 pane으로"),
                (k("{A}+← / {A}+→"), "뒤로 / 앞으로"),
                (k("{A}+↓"), "최근 폴더"),
                (k("{A}+D"), "경로 편집 (↓ 폴더 제안, Tab 다른 pane)"),
                (
                    k("← / →"),
                    "명령 입력칸 (Enter 실행 · Esc/↑/↓ 복귀 · 옆 버튼 이력)",
                ),
                (k("F5 / {C}+R"), "새로고침"),
            ],
        },
        Section {
            title: "선택",
            rows: vec![
                (k("Space"), "선택 토글"),
                (k("Insert"), "선택 토글 후 아래로"),
                (
                    k("Shift+↑/↓"),
                    "지나온 항목 선택 (선택된 항목에서 시작하면 해제)",
                ),
                (k("Shift+클릭"), "범위 선택"),
                (k("{C}+클릭"), "항목 선택 토글"),
                (k("{C}+A"), "전체 선택"),
                (k("Esc / {C}+Shift+A"), "선택 해제"),
                (k("Num+ / Num-"), "패턴으로 선택 / 해제"),
            ],
        },
        Section {
            title: "파일 작업",
            rows: vec![
                (
                    k("F3"),
                    "미리보기 (별도 창, Markdown·HTML 서식, JSON 트리 · M 원문 · L 줄 번호)",
                ),
                (k("F4"), "외부 앱으로 열기 (⚙ F4 연결 앱에서 지정)"),
                (k("F6 / Shift+F6"), "다른 pane으로 복사 / 이동 (확인창)"),
                (k("F2"), "이름 변경 (F2 다시: 선택 범위 바꾸기)"),
                (
                    // The physical Control key on both OS (mac Cmd+M minimizes).
                    if is_mac {
                        "Control+M".to_string()
                    } else {
                        "Ctrl+M".to_string()
                    },
                    "이름 여러 개 바꾸기",
                ),
                (k("F7 / {C}+Shift+N"), "새 폴더"),
                (k("{A}+F7 / {C}+F"), "파일 검색"),
                (k("{A}+F / T / ↓"), "검색 창: 이름 칸 / 내용 칸 / 검색 이력"),
                (k("{A}+S / L"), "검색 창: 검색 / 목록으로 (새 탭)"),
                (
                    if is_mac {
                        k("F8 / Delete / {C}+Backspace")
                    } else {
                        k("F8 / Delete")
                    },
                    "휴지통으로 이동",
                ),
                (
                    if is_mac {
                        k("Shift+F8 / {C}+{A}+Backspace")
                    } else {
                        k("Shift+F8 / Shift+Delete")
                    },
                    "영구 삭제",
                ),
                (
                    k("{C}+C / X / V"),
                    // `file_clipboard::CAN`, for the OS the table is for.
                    if is_mac {
                        "복사 / 잘라내기 / 이 폴더에 붙여넣기"
                    } else {
                        "복사 / 잘라내기 / 이 폴더에 붙여넣기 (탐색기와 서로 됨, 카메라·휴대폰 포함)"
                    },
                ),
                (k("{C}+{A}+C"), "전체 경로를 텍스트로 복사"),
                (k("{A}+Shift+Enter"), "폴더 크기 계산"),
                (if is_mac { k("{C}+I") } else { k("{A}+Enter") }, "속성"),
                (
                    k("우클릭 / Shift+F10"),
                    if is_mac {
                        "메뉴"
                    } else {
                        "메뉴 (Shift+우클릭: Windows 메뉴, 설정에서 반대로)"
                    },
                ),
                (k("{C}+J"), "충돌 확인 · 작업 창"),
                (
                    k("끌어다 놓기"),
                    // `drop::kind`, as Explorer.
                    if is_mac {
                        "같은 볼륨은 이동, 다른 볼륨은 복사\n(Shift: 이동, Option: 복사)"
                    } else {
                        "같은 볼륨은 이동, 다른 볼륨은 복사\n(Shift: 이동, Ctrl: 복사)"
                    },
                ),
            ],
        },
        Section {
            title: "탭",
            rows: vec![
                (k("{C}+T / + 버튼"), "새 탭 (지금 폴더)"),
                (
                    if is_mac {
                        k("{C}+Enter / 휠 클릭")
                    } else {
                        k("{C}+↑ / 휠 클릭")
                    },
                    "커서 폴더를 새 탭으로",
                ),
                (k("{C}+W / 휠 클릭"), "탭 닫기 (잠긴 탭은 확인)"),
                (
                    // The physical Control key on both OS.
                    if is_mac {
                        "Control+Tab / Control+Shift+Tab".to_string()
                    } else {
                        "Ctrl+Tab / Ctrl+Shift+Tab".to_string()
                    },
                    "다음 / 이전 탭",
                ),
                (
                    k("탭 우클릭"),
                    "복제 · 이름 바꾸기/잠금 · 잠금 · 상대 pane으로 복사\n닫기 · 모든/중복 탭 닫기",
                ),
                (k("탭 끌기"), "탭 순서 바꾸기"),
            ],
        },
        Section {
            title: "보기",
            rows: vec![
                (k("문자 입력"), "빠른 검색(초성 가능), ↑/↓ 다음 일치"),
                (
                    k("{C}+F3 / F4 / F5 / F6"),
                    "이름 · 확장자 · 수정일 · 크기 정렬",
                ),
                (k("{C}+1 / 2 / 3"), "자세히 · 목록 · 썸네일 보기 (탭마다)"),
                (k("{C}+휠"), "썸네일 크기"),
                (
                    if is_mac { k("{C}+Shift+.") } else { k("{C}+H") },
                    "숨김 파일 표시",
                ),
                (
                    if is_mac { k("{C}+{A}+S") } else { k("{C}+F1") },
                    "사이드바 표시 / 접기",
                ),
                (k("{C}+ + / - / 0"), "확대 / 축소 / 원래 크기"),
                (k("F1"), "이 도움말"),
            ],
        },
    ];
    if is_mac {
        let nav = &mut sections[0].rows;
        nav.push(("Cmd+[ / Cmd+]".into(), "뒤로 / 앞으로"));
        nav.push(("Cmd+Shift+G".into(), "경로 편집"));
    }
    sections
}

/// Width of the dialog, in a window with room for it.
const WIDTH: f32 = 680.0;
/// Room at the right of the tables for the scroll bar, which is drawn over
/// the content.
const BAR_ROOM: f32 = 12.0;
/// Space around a cell's content.
const PAD: Vec2 = Vec2::new(10.0, 5.0);
/// Between two keys of a row.
const KEY_GAP: f32 = 5.0;
/// Around a key's text, inside its box.
const KEY_PAD: Vec2 = Vec2::new(6.0, 2.0);

/// Draws the overlay. Returns `true` when it should close (Esc, a click
/// outside, the close button). `F1` is handled by the caller.
pub fn show(ctx: &egui::Context, is_mac: bool, pal: &Palette) -> bool {
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::new("help")).show(ctx, |ui| {
        buttons::dialog_width(ui, WIDTH);
        ui.horizontal(|ui| {
            ui.heading("단축키");
            ui.label(egui::RichText::new("F1 또는 Esc로 닫기").color(pal.weak_fg));
        });
        ui.add_space(theme::SPACE_XS);
        // The minimum too: else a high window's dialog stays low at first.
        let height = ctx.screen_rect().height() * 0.7;
        egui::ScrollArea::vertical()
            .max_height(height)
            .min_scrolled_height(height)
            .show(ui, |ui| {
                let width = ui.available_width() - BAR_ROOM;
                for (n, section) in sections(is_mac).iter().enumerate() {
                    if n > 0 {
                        ui.add_space(theme::SPACE_S + theme::SPACE_XS);
                    }
                    table(ui, section, width, pal);
                }
            });
        if buttons::footer(ui, |ui| {
            buttons::button(ui, "닫기", buttons::Kind::Secondary, pal)
        })
        .clicked()
        {
            close = true;
        }
    });
    close || modal.should_close()
}

/// Width of the key column: the same in every section, so the
/// descriptions line up down the whole list.
fn key_width(width: f32) -> f32 {
    (width * 0.4).clamp(120.0, 250.0)
}

/// One section: its title as the table's head, then a row per shortcut.
fn table(ui: &mut Ui, section: &Section, width: f32, pal: &Palette) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        // Under the rows, but its size is known only after them.
        let outline = ui.painter().add(Shape::Noop);
        let head = head(ui, section.title, width, pal);
        let mut all = head;
        for (i, (keys, what)) in section.rows.iter().enumerate() {
            let last = i + 1 == section.rows.len();
            all = all.union(row(ui, keys, what, width, i % 2 == 1, last, pal));
        }
        let line = Stroke::new(1.0_f32, pal.pane_border);
        ui.painter().set(
            outline,
            Shape::rect_filled(all.expand(1.0), CornerRadius::same(7), pal.pane_border),
        );
        let x = all.left() + key_width(width);
        ui.painter().vline(x, head.bottom()..=all.bottom(), line);
        ui.painter().hline(all.x_range(), head.bottom(), line);
    });
}

fn head(ui: &mut Ui, title: &str, width: f32, pal: &Palette) -> Rect {
    let font = TextStyle::Button.resolve(ui.style());
    let height = ui.fonts(|f| f.row_height(&font)) + 2.0 * PAD.y;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let top = CornerRadius {
        nw: 6,
        ne: 6,
        sw: 0,
        se: 0,
    };
    ui.painter().rect_filled(rect, top, pal.header_bg);
    let at = rect.left_center() + Vec2::new(PAD.x, 0.0);
    ui.painter()
        .text(at, Align2::LEFT_CENTER, title, font, pal.text_fg);
    rect
}

/// Keys at the left, each in a box of its own, what they do at the right;
/// both wrap in their column.
fn row(
    ui: &mut Ui,
    keys: &str,
    what: &str,
    width: f32,
    stripe: bool,
    last: bool,
    pal: &Palette,
) -> Rect {
    let key_w = key_width(width);
    let small = TextStyle::Small.resolve(ui.style());
    let body = TextStyle::Body.resolve(ui.style());
    let (keys, what) = ui.fonts(|f| {
        let keys: Vec<_> = keys
            .split(" / ")
            .map(|k| f.layout_no_wrap(k.to_string(), small.clone(), pal.text_fg))
            .collect();
        let room = width - key_w - 2.0 * PAD.x;
        (keys, f.layout(what.to_string(), body, pal.text_fg, room))
    });
    let box_h = keys.iter().map(|k| k.size().y).fold(0.0, f32::max) + 2.0 * KEY_PAD.y;
    let widths: Vec<f32> = keys.iter().map(|k| k.size().x + 2.0 * KEY_PAD.x).collect();
    let places = flow(&widths, KEY_GAP, key_w - 2.0 * PAD.x);
    let lines = places.last().map_or(1, |p| p.1 + 1) as f32;
    let keys_h = lines * box_h + (lines - 1.0) * KEY_GAP;
    let height = keys_h.max(what.size().y) + 2.0 * PAD.y;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return rect;
    }
    let bottom = if last { 6 } else { 0 };
    let corners = CornerRadius {
        nw: 0,
        ne: 0,
        sw: bottom,
        se: bottom,
    };
    let fill = if stripe { pal.stripe_bg } else { pal.list_bg };
    let painter = ui.painter();
    painter.rect_filled(rect, corners, fill);
    let start = Pos2::new(rect.left() + PAD.x, rect.center().y - keys_h / 2.0);
    for ((key, w), (x, line)) in keys.into_iter().zip(widths).zip(places) {
        let at = start + Vec2::new(x, line as f32 * (box_h + KEY_GAP));
        let key_box = Rect::from_min_size(at, Vec2::new(w, box_h));
        painter.rect(
            key_box,
            CornerRadius::same(4),
            pal.band_bg,
            Stroke::new(1.0_f32, pal.pane_border),
            StrokeKind::Inside,
        );
        let text = key_box.center() - key.size() / 2.0;
        painter.galley(text, key, pal.text_fg);
    }
    let at = Pos2::new(
        rect.left() + key_w + PAD.x,
        rect.center().y - what.size().y / 2.0,
    );
    painter.galley(at, what, pal.text_fg);
    rect
}

/// Puts boxes of these `widths` side by side, `gap` apart, and on a next
/// line where `room` ends: each one's x and line.
fn flow(widths: &[f32], gap: f32, room: f32) -> Vec<(f32, usize)> {
    let (mut x, mut line) = (0.0, 0);
    let place = |&w: &f32| {
        if x > 0.0 && x + w > room {
            (x, line) = (0.0, line + 1);
        }
        let at = (x, line);
        x += w + gap;
        at
    };
    widths.iter().map(place).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_keys(is_mac: bool) -> Vec<String> {
        sections(is_mac)
            .into_iter()
            .flat_map(|s| s.rows.into_iter().map(|(k, _)| k))
            .collect()
    }

    #[test]
    fn placeholders_are_filled() {
        for mac in [false, true] {
            assert!(all_keys(mac).iter().all(|k| !k.contains('{')));
        }
    }

    #[test]
    fn drag_row_names_the_copy_key() {
        for (mac, copy_key) in [(false, "Ctrl: 복사"), (true, "Option: 복사")] {
            let row = sections(mac)
                .into_iter()
                .flat_map(|s| s.rows)
                .find(|(k, _)| k == "끌어다 놓기")
                .unwrap();
            assert!(row.1.contains(copy_key), "{}", row.1);
        }
    }

    #[test]
    fn parent_folder_has_one_row() {
        for (mac, keys) in [(false, "Alt+↑"), (true, "Option+↑ / Cmd+↑")] {
            let rows: Vec<String> = sections(mac)
                .into_iter()
                .flat_map(|s| s.rows)
                .filter(|(_, what)| *what == "상위 폴더")
                .map(|(k, _)| k)
                .collect();
            assert_eq!(rows, [keys]);
        }
    }

    #[test]
    fn names_have_no_shortcut_and_files_go_to_explorer() {
        for mac in [false, true] {
            assert!(all_keys(mac).iter().all(|k| !k.contains("Shift+C")));
            let rows = sections(mac).into_iter().flat_map(|s| s.rows);
            let explorer = rows.filter(|(_, what)| what.contains("탐색기")).count();
            assert_eq!(explorer, usize::from(!mac));
        }
    }

    #[test]
    fn keys_wrap_in_their_column() {
        assert_eq!(
            flow(&[40.0, 40.0, 40.0], 5.0, 90.0),
            [(0.0, 0), (45.0, 0), (0.0, 1)]
        );
        // Wider than the column: a line of its own, no empty line first.
        assert_eq!(flow(&[200.0, 40.0], 5.0, 90.0), [(0.0, 0), (0.0, 1)]);
        assert!(flow(&[], 5.0, 90.0).is_empty());
    }

    /// Nothing is cut off at the sides, also in a narrow window (E2E
    /// dialog_gutter_jobs: the old table needed 615), and the
    /// descriptions start at one x in every section.
    #[test]
    fn table_fits_the_window() {
        let ctx = egui::Context::default();
        super::super::fonts::install(&ctx);
        theme::install_style(&ctx, Default::default());
        let pal = Palette::of(false, Default::default());
        for (width, mac) in [
            (380.0, false),
            (380.0, true),
            (800.0, false),
            (1400.0, true),
        ] {
            // High enough for all rows, so none is left out.
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 6000.0));
            let mut out = Default::default();
            for _ in 0..4 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                out = ctx.run(input, |ctx| {
                    show(ctx, mac, &pal);
                });
            }
            let mut starts = Vec::new();
            let whats: Vec<&str> = sections(mac)
                .iter()
                .flat_map(|s| s.rows.iter().map(|r| r.1))
                .collect();
            for s in &out.shapes {
                let egui::Shape::Text(t) = &s.shape else {
                    continue;
                };
                let rect = t.visual_bounding_rect();
                let room = s.clip_rect.intersect(screen).x_range();
                let text = t.galley.text();
                assert!(
                    room.min <= rect.left() + 0.5 && rect.right() <= room.max + 0.5,
                    "{width} {mac}: {text} {rect:?} {room:?}"
                );
                if whats.contains(&text) {
                    starts.push(t.pos.x);
                }
            }
            assert_eq!(starts.len(), whats.len());
            assert!(starts.iter().all(|x| *x == starts[0]), "{starts:?}");
        }
    }

    #[test]
    fn modifier_names_follow_os() {
        let mac = all_keys(true);
        assert!(
            mac.iter()
                .all(|k| !k.contains("Ctrl") && !k.contains("Alt+"))
        );
        assert!(mac.iter().any(|k| k == "Cmd+Shift+."));
        let win = all_keys(false);
        assert!(
            win.iter()
                .all(|k| !k.contains("Cmd") && !k.contains("Option"))
        );
        assert!(win.iter().any(|k| k == "Ctrl+H"));
    }
}
