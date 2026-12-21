//! Drag and drop rules (2026-12-21, as Explorer): what a drop does and
//! where it may not go. The file work itself is the copy/move job.

use std::path::{Path, PathBuf};

use crate::filesystem::ops::dest;
use crate::filesystem::ops::transfer::Kind;
use crate::platform;

/// Keys held at the drop that choose the kind. `copy`: `Ctrl` (Windows)
/// or `Option` (macOS); `move_`: `Shift`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Keys {
    pub copy: bool,
    pub move_: bool,
}

impl Keys {
    pub fn from(m: &eframe::egui::Modifiers, is_mac: bool) -> Self {
        Self {
            copy: if is_mac { m.alt } else { m.ctrl },
            move_: m.shift,
        }
    }
}

/// Move when every item is on the volume of `dest` (a rename there),
/// else copy; `Shift` forces a move, `Ctrl`/`Option` a copy.
pub fn kind(sources: &[PathBuf], dest: &Path, keys: Keys) -> Kind {
    kind_by(sources, dest, keys, platform::same_volume)
}

fn kind_by(
    sources: &[PathBuf],
    dest: &Path,
    keys: Keys,
    same_volume: impl Fn(&Path, &Path) -> bool,
) -> Kind {
    if keys.move_ {
        Kind::Move
    } else if keys.copy {
        Kind::Copy
    } else if !sources.is_empty() && sources.iter().all(|s| same_volume(s, dest)) {
        Kind::Move
    } else {
        Kind::Copy
    }
}

/// Why `sources` cannot be dropped into `dest`: all already there (also
/// a pane's own background), or `dest` is one of them or inside one.
pub fn refusal(sources: &[PathBuf], dest: &Path) -> Option<&'static str> {
    if sources.iter().any(|s| dest::inside(dest, s)) {
        Some("폴더를 자기 자신 안에 넣을 수 없습니다")
    } else if sources.iter().all(|s| s.parent() == Some(dest)) {
        Some("이미 이 폴더에 있습니다")
    } else {
        None
    }
}

/// The text next to the pointer while dragging; `kind` is what a drop on
/// the hovered place would do, if there is one.
pub fn tip(count: usize, kind: Option<Kind>, is_mac: bool) -> String {
    let copy_key = if is_mac { "Option" } else { "Ctrl" };
    match kind {
        Some(k) => {
            let verb = match k {
                Kind::Copy => "복사",
                Kind::Move => "이동",
            };
            format!("{count}개 항목 {verb} ({copy_key}: 복사, Shift: 이동)")
        }
        None => format!("{count}개 항목"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn paths(v: &[&str]) -> Vec<PathBuf> {
        v.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn kind_by_volume_and_keys() {
        // "Volume" = first letter here.
        let same = |a: &Path, b: &Path| a.to_str().unwrap()[..2] == b.to_str().unwrap()[..2];
        let k = |src: &[&str], dest: &str, keys| kind_by(&paths(src), Path::new(dest), keys, same);
        let none = Keys::default();
        assert_eq!(k(&["/c/a", "/c/b"], "/c/x", none), Kind::Move);
        assert_eq!(
            k(&["/c/a", "/d/b"], "/c/x", none),
            Kind::Copy,
            "one elsewhere"
        );
        assert_eq!(k(&["/d/a"], "/c/x", none), Kind::Copy);
        let copy = Keys {
            copy: true,
            move_: false,
        };
        let move_ = Keys {
            copy: false,
            move_: true,
        };
        assert_eq!(k(&["/c/a"], "/c/x", copy), Kind::Copy);
        assert_eq!(k(&["/d/a"], "/c/x", move_), Kind::Move);
        let both = Keys {
            copy: true,
            move_: true,
        };
        assert_eq!(k(&["/d/a"], "/c/x", both), Kind::Move, "Shift wins");
        assert_eq!(k(&[], "/c/x", none), Kind::Copy);
    }

    #[test]
    fn kind_on_one_real_volume_is_move() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a.txt"), "").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        let k = kind(
            &[dir.path().join("a.txt")],
            &dir.path().join("sub"),
            Keys::default(),
        );
        assert_eq!(k, Kind::Move);
    }

    #[test]
    fn refusals() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        fs::create_dir_all(d.join("f/sub")).unwrap();
        fs::write(d.join("a.txt"), "").unwrap();
        fs::create_dir(d.join("other")).unwrap();
        let src = vec![d.join("a.txt"), d.join("f")];
        assert_eq!(refusal(&src, d), Some("이미 이 폴더에 있습니다"));
        assert!(refusal(&src, &d.join("f")).is_some(), "onto itself");
        assert!(
            refusal(&src, &d.join("f/sub")).is_some(),
            "into its subfolder"
        );
        assert_eq!(refusal(&src, &d.join("other")), None);
        // From two folders: not all in `d`.
        let mixed = vec![d.join("a.txt"), d.join("other/x")];
        assert_eq!(refusal(&mixed, d), None);
    }

    #[test]
    fn tips() {
        assert_eq!(
            tip(3, Some(Kind::Move), false),
            "3개 항목 이동 (Ctrl: 복사, Shift: 이동)"
        );
        assert_eq!(
            tip(1, Some(Kind::Copy), true),
            "1개 항목 복사 (Option: 복사, Shift: 이동)"
        );
        assert_eq!(tip(2, None, false), "2개 항목");
    }
}
