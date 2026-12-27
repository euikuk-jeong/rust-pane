//! Properties window (M3, right-click menu "속성", win `Alt+Enter`, mac
//! `Cmd+I`): view only, the same on both OS. One item shows its details;
//! several show a summary. Sizes of folders are counted in the background.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::{self, Id, Key, Modifiers, RichText};

use super::buttons;
use super::theme::Palette;
use crate::filesystem::info::Info;
use crate::filesystem::ops::size::FolderSize;
use crate::filesystem::{format, name};

pub struct Properties {
    /// Folder the items are in.
    pub folder: PathBuf,
    /// The items; empty for `folder` itself.
    pub names: Vec<OsString>,
    /// Folders among `names` (for "파일 a, 폴더 b").
    pub folders: usize,
    pub generation: u64,
    /// Set when the window closes: stops the count.
    pub cancel: Arc<AtomicBool>,
    /// One item (or the folder itself): its details, once read.
    pub info: Option<io::Result<Info>>,
    /// Everything inside, once counted.
    pub total: Option<FolderSize>,
    /// First frame: the key that opened the window (`Alt+Enter`, which
    /// egui also matches as `Enter`) must not close it.
    pub just_opened: bool,
}

impl Properties {
    pub fn new(folder: PathBuf, names: Vec<OsString>, folders: usize, generation: u64) -> Self {
        Self {
            folder,
            names,
            folders,
            generation,
            cancel: Arc::new(AtomicBool::new(false)),
            info: None,
            total: None,
            just_opened: true,
        }
    }

    /// Paths the background job reads.
    pub fn paths(&self) -> Vec<PathBuf> {
        if self.names.is_empty() {
            vec![self.folder.clone()]
        } else {
            self.names.iter().map(|n| self.folder.join(n)).collect()
        }
    }

    pub fn single(&self) -> bool {
        self.names.len() <= 1
    }

    pub fn close(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for Properties {
    fn drop(&mut self) {
        self.close();
    }
}

/// `1,234,567`.
pub fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `1.2 MB (1,234,567 바이트)`.
fn size_text(bytes: u64, base: u64) -> String {
    format!("{} ({} 바이트)", format::size(bytes, base), grouped(bytes))
}

/// What is inside, for a folder or a selection: `파일 3개, 폴더 1개`, and
/// the entries that could not be read.
fn contents_text(t: &FolderSize, top_folders: u64) -> String {
    let mut s = format!(
        "파일 {}개, 폴더 {}개",
        t.files,
        t.folders.saturating_sub(top_folders)
    );
    if t.unreadable > 0 {
        s.push_str(&format!(", 읽지 못한 항목 {}개", t.unreadable));
    }
    s
}

fn date_text(t: Option<std::time::SystemTime>) -> String {
    t.map(format::modified).unwrap_or_else(|| "—".into())
}

/// The rows of the window, `(label, value)`.
pub fn rows(p: &Properties, base: u64) -> Vec<(&'static str, String)> {
    let counting = || "계산 중…".to_owned();
    let mut rows = Vec::new();
    if !p.single() {
        let n = p.names.len();
        rows.push((
            "항목",
            format!("{n}개 (파일 {}개, 폴더 {}개)", n - p.folders, p.folders),
        ));
        rows.push(("위치", name::display(p.folder.as_os_str())));
        match &p.total {
            Some(t) => {
                rows.push(("크기", size_text(t.bytes, base)));
                rows.push(("포함", contents_text(t, p.folders as u64)));
            }
            None => rows.push(("크기", counting())),
        }
        return rows;
    }
    let path = p.paths().remove(0);
    let shown_name = match path.file_name() {
        Some(n) => name::display(n),
        None => name::display(path.as_os_str()),
    };
    rows.push(("이름", shown_name));
    let info = match &p.info {
        None => {
            rows.push(("상태", "읽는 중…".into()));
            return rows;
        }
        Some(Err(e)) => {
            rows.push(("오류", e.to_string()));
            return rows;
        }
        Some(Ok(i)) => i,
    };
    let mut kind = if info.is_dir {
        "폴더".to_owned()
    } else {
        match path.extension() {
            Some(ext) => format!("파일 (.{})", name::display(ext)),
            None => "파일".to_owned(),
        }
    };
    if let Some(target) = &info.link_target {
        kind = format!("링크 → {}", name::display(target.as_os_str()));
    }
    rows.push(("종류", kind));
    let parent = path.parent().map(|d| name::display(d.as_os_str()));
    rows.push(("위치", parent.unwrap_or_else(|| "—".into())));
    match (info.size, &p.total) {
        (Some(bytes), _) => rows.push(("크기", size_text(bytes, base))),
        (None, Some(t)) => {
            rows.push(("크기", size_text(t.bytes, base)));
            rows.push(("포함", contents_text(t, 1)));
        }
        (None, None) => rows.push(("크기", counting())),
    }
    rows.push(("만든 날짜", date_text(info.created)));
    rows.push(("수정한 날짜", date_text(info.modified)));
    let mut attrs = Vec::new();
    if info.hidden {
        attrs.push("숨김");
    }
    if info.readonly {
        attrs.push("읽기 전용");
    }
    let attrs = if attrs.is_empty() {
        "없음".to_owned()
    } else {
        attrs.join(", ")
    };
    rows.push(("특성", attrs));
    rows
}

/// Draws the window. True when it should close (`Esc`, `Enter`, 닫기, a
/// click outside).
pub fn ui(ctx: &egui::Context, p: &mut Properties, pal: &Palette, base: u64) -> bool {
    let first = std::mem::take(&mut p.just_opened);
    let enter = !first && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    let mut close = enter;
    let modal = egui::Modal::new(Id::new("properties")).show(ctx, |ui| {
        buttons::dialog_width(ui, 460.0);
        ui.heading("속성");
        ui.add_space(6.0);
        egui::Grid::new("properties-grid")
            .num_columns(2)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                for (label, value) in rows(p, base) {
                    ui.label(RichText::new(label).color(pal.weak_fg));
                    ui.add(egui::Label::new(value).wrap());
                    ui.end_row();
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

    fn props(names: &[&str], folders: usize) -> Properties {
        Properties::new(
            PathBuf::from("/d"),
            names.iter().map(OsString::from).collect(),
            folders,
            1,
        )
    }

    fn info(is_dir: bool, size: Option<u64>) -> Info {
        Info {
            is_dir,
            link_target: None,
            size,
            created: None,
            modified: None,
            hidden: false,
            readonly: true,
        }
    }

    fn value<'a>(rows: &'a [(&str, String)], label: &str) -> &'a str {
        rows.iter()
            .find(|(l, _)| *l == label)
            .map(|(_, v)| v.as_str())
            .unwrap_or_else(|| panic!("no {label} in {rows:?}"))
    }

    #[test]
    fn grouped_digits() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1234567), "1,234,567");
    }

    #[test]
    fn one_file() {
        let mut p = props(&["a.txt"], 0);
        assert_eq!(value(&rows(&p, 1024), "상태"), "읽는 중…");
        p.info = Some(Ok(info(false, Some(2048))));
        let r = rows(&p, 1024);
        assert_eq!(value(&r, "이름"), "a.txt");
        assert_eq!(value(&r, "종류"), "파일 (.txt)");
        assert_eq!(value(&r, "크기"), "2.0 KB (2,048 바이트)");
        assert_eq!(value(&r, "만든 날짜"), "—");
        assert_eq!(value(&r, "특성"), "읽기 전용");
    }

    #[test]
    fn one_folder_counts_inside() {
        let mut p = props(&["docs"], 1);
        p.info = Some(Ok(info(true, None)));
        assert_eq!(value(&rows(&p, 1024), "크기"), "계산 중…");
        p.total = Some(FolderSize {
            bytes: 10,
            files: 2,
            folders: 3,
            unreadable: 1,
        });
        let r = rows(&p, 1024);
        assert_eq!(value(&r, "크기"), "10 B (10 바이트)");
        assert_eq!(
            value(&r, "포함"),
            "파일 2개, 폴더 2개, 읽지 못한 항목 1개",
            "the folder itself is not inside"
        );
    }

    #[test]
    fn several_items_summary() {
        let mut p = props(&["a", "b", "c"], 1);
        let r = rows(&p, 1000);
        assert_eq!(value(&r, "항목"), "3개 (파일 2개, 폴더 1개)");
        assert_eq!(value(&r, "크기"), "계산 중…");
        p.total = Some(FolderSize {
            bytes: 1500,
            files: 4,
            folders: 1,
            unreadable: 0,
        });
        let r = rows(&p, 1000);
        assert_eq!(value(&r, "크기"), "1.5 KB (1,500 바이트)");
        assert_eq!(value(&r, "포함"), "파일 4개, 폴더 0개");
    }

    #[test]
    fn folder_itself_and_errors() {
        let mut p = props(&[], 0);
        assert_eq!(p.paths(), vec![PathBuf::from("/d")]);
        assert_eq!(value(&rows(&p, 1024), "이름"), "d");
        p.info = Some(Err(io::Error::from(io::ErrorKind::NotFound)));
        assert!(rows(&p, 1024).iter().any(|(l, _)| *l == "오류"));
    }

    /// Review finding: on Windows the `Alt+Enter` that opened the window
    /// closed it in the same frame (egui matches it as `Enter`).
    #[test]
    fn opening_key_does_not_close_it_but_a_later_enter_does() {
        let ctx = egui::Context::default();
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let mut p = props(&["a"], 0);
        let enter = |modifiers| egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let frame = |p: &mut Properties, events| {
            let mut close = false;
            let raw = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| close = ui(ctx, p, &pal, 1024));
            close
        };
        assert!(!frame(&mut p, vec![enter(Modifiers::ALT)]));
        assert!(!frame(&mut p, vec![]));
        assert!(frame(&mut p, vec![enter(Modifiers::NONE)]));
    }

    #[test]
    fn closing_cancels_the_count() {
        let p = props(&["a"], 0);
        let cancel = p.cancel.clone();
        drop(p);
        assert!(cancel.load(Ordering::Relaxed));
    }
}
