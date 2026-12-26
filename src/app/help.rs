//! `F1` shortcut overlay. The table is built per OS so the names match the
//! keyboard (mac `Cmd`/`Option`, Windows `Ctrl`/`Alt`).

use eframe::egui;

use super::buttons;
use super::theme::Palette;

pub struct Section {
    pub title: &'static str,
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
                (k("↑ ↓ PgUp PgDn Home End"), "커서 이동"),
                (k("← →"), "목록: 옆 열로 · 썸네일: 옆 항목으로"),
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
                    k("←/→"),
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
                (k("검색 창 {A}+F / T / ↓"), "이름 칸 / 내용 칸 / 검색 이력"),
                (k("검색 창 {A}+S / L"), "검색 / 목록으로 (새 탭)"),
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
                    k("{C}+C / X → {C}+V"),
                    "복사 / 잘라내기 → 이 폴더에 붙여넣기",
                ),
                (
                    k("{C}+Shift+C / {C}+{A}+C"),
                    "이름 / 전체 경로를 텍스트로 복사",
                ),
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
                (k("{C}+F3 F4 F5 F6"), "이름 · 확장자 · 수정일 · 크기 정렬"),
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

/// Draws the overlay. Returns `true` when it should close (Esc, a click
/// outside, the close button). `F1` is handled by the caller.
pub fn show(ctx: &egui::Context, is_mac: bool, pal: &Palette) -> bool {
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::new("help")).show(ctx, |ui| {
        buttons::dialog_width(ui, 520.0);
        ui.heading("단축키");
        ui.label(egui::RichText::new("F1 또는 Esc로 닫기").color(pal.weak_fg));
        egui::ScrollArea::vertical()
            .max_height(ctx.screen_rect().height() * 0.7)
            .show(ui, |ui| {
                for (n, section) in sections(is_mac).into_iter().enumerate() {
                    ui.add_space(8.0);
                    ui.strong(section.title);
                    egui::Grid::new(("help-grid", n))
                        .num_columns(2)
                        .spacing([24.0, 4.0])
                        .show(ui, |ui| {
                            for (keys, what) in &section.rows {
                                ui.label(egui::RichText::new(keys).monospace());
                                ui.label(*what);
                                ui.end_row();
                            }
                        });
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
