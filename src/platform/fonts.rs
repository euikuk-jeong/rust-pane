//! OS fonts, read at startup (no bundled font; Apple's and Microsoft's
//! UI fonts may not be redistributed). The OS UI font replaces egui's
//! built-in Latin font. egui's fonts have no Hangul or Han, so OS CJK
//! fonts follow as fallbacks: the Korean font first, then Chinese/Japanese
//! ones for characters it lacks.

use std::fs;
use std::path::{Path, PathBuf};

/// One font to try: the first existing file of `paths` is used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontCandidate {
    pub name: &'static str,
    pub paths: Vec<PathBuf>,
    /// Face index inside a `.ttc` collection.
    pub index: u32,
}

#[derive(Debug)]
pub struct LoadedFont {
    pub name: &'static str,
    pub bytes: Vec<u8>,
    pub index: u32,
}

/// Fallback chain for this OS, most preferred first.
pub fn cjk_candidates() -> Vec<FontCandidate> {
    imp::candidates()
}

/// The OS UI font for Latin text, most preferred first. Empty on Linux
/// (dev only): egui's built-in font stays.
pub fn ui_candidates() -> Vec<FontCandidate> {
    imp::ui_candidates()
}

/// Bold fonts for Markdown `**bold**` and headings (F3), Latin first, then
/// Korean. Missing ones fall back to the regular fonts.
pub fn bold_candidates() -> Vec<FontCandidate> {
    imp::bold_candidates()
}

/// Reads the first existing file of each candidate. Missing or unreadable
/// files are skipped; an empty result means no CJK font was found.
pub fn load(candidates: &[FontCandidate]) -> Vec<LoadedFont> {
    candidates
        .iter()
        .filter_map(|c| {
            c.paths
                .iter()
                .find_map(|p| read_font(p))
                .map(|bytes| LoadedFont {
                    name: c.name,
                    bytes,
                    index: c.index,
                })
        })
        .collect()
}

fn read_font(path: &Path) -> Option<Vec<u8>> {
    fs::read(path).ok().filter(|b| !b.is_empty())
}

// Linux lists several paths per font instead.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn one(name: &'static str, path: impl Into<PathBuf>, index: u32) -> FontCandidate {
    FontCandidate {
        name,
        paths: vec![path.into()],
        index,
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{FontCandidate, one};

    /// San Francisco (variable font: its default instance is Regular),
    /// Helvetica Neue on systems without it.
    pub fn ui_candidates() -> Vec<FontCandidate> {
        vec![FontCandidate {
            name: "System UI",
            paths: vec![
                "/System/Library/Fonts/SFNS.ttf".into(),
                "/System/Library/Fonts/HelveticaNeue.ttc".into(),
            ],
            index: 0,
        }]
    }

    /// Arial Bold ships with every macOS (SF's bold is an instance of
    /// a variable font, which egui cannot pick). Hangul bold: Apple SD
    /// Gothic Neo has no separate bold file, so it stays regular (only
    /// the strong color marks it).
    pub fn bold_candidates() -> Vec<FontCandidate> {
        vec![one(
            "Bold UI",
            "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
            0,
        )]
    }

    pub fn candidates() -> Vec<FontCandidate> {
        vec![
            one(
                "Apple SD Gothic Neo",
                "/System/Library/Fonts/AppleSDGothicNeo.ttc",
                0,
            ),
            // Not present on every macOS version (may live in asset
            // storage); Hiragino covers Han then.
            one("PingFang", "/System/Library/Fonts/PingFang.ttc", 0),
            one(
                "Hiragino Sans",
                "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
                0,
            ),
        ]
    }
}

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;

    use super::{FontCandidate, one};

    fn fonts_dir() -> PathBuf {
        std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("Fonts")
    }

    /// Segoe UI: on every Windows since Vista. (Segoe UI Variable is
    /// Windows 11 only and a variable font; the static one renders the
    /// same at list sizes.)
    pub fn ui_candidates() -> Vec<FontCandidate> {
        vec![one("System UI", fonts_dir().join("segoeui.ttf"), 0)]
    }

    pub fn bold_candidates() -> Vec<FontCandidate> {
        let dir = fonts_dir();
        vec![
            one("Bold UI", dir.join("segoeuib.ttf"), 0),
            one("Malgun Gothic Bold", dir.join("malgunbd.ttf"), 0),
        ]
    }

    pub fn candidates() -> Vec<FontCandidate> {
        let dir = fonts_dir();
        vec![
            one("Malgun Gothic", dir.join("malgun.ttf"), 0),
            one("Microsoft YaHei", dir.join("msyh.ttc"), 0),
            one("Yu Gothic", dir.join("YuGothR.ttc"), 0),
        ]
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    use super::FontCandidate;

    pub fn ui_candidates() -> Vec<FontCandidate> {
        Vec::new()
    }

    pub fn bold_candidates() -> Vec<FontCandidate> {
        vec![FontCandidate {
            name: "Noto Sans CJK KR Bold",
            paths: [
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
                "/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc",
                "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Bold.ttc",
            ]
            .iter()
            .map(Into::into)
            .collect(),
            index: 1,
        }]
    }

    /// Linux (dev only): Noto Sans CJK where distributions put it. In the
    /// collection face 1 is the Korean (KR) one.
    pub fn candidates() -> Vec<FontCandidate> {
        vec![FontCandidate {
            name: "Noto Sans CJK KR",
            paths: [
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            ]
            .iter()
            .map(Into::into)
            .collect(),
            index: 1,
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn every_os_has_candidates() {
        let c = cjk_candidates();
        assert!(!c.is_empty());
        assert!(c.iter().all(|c| !c.paths.is_empty()));
        assert!(ui_candidates().iter().all(|c| !c.paths.is_empty()));
        assert!(!bold_candidates().is_empty());
    }

    /// Every bold font listed for Windows and macOS is on the CI images
    /// (Linux dev machines may lack Noto CJK Bold).
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn bold_fonts_exist_on_this_os() {
        assert_eq!(load(&bold_candidates()).len(), bold_candidates().len());
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn ui_font_exists_on_this_os() {
        assert_eq!(load(&ui_candidates()).len(), 1);
    }

    #[test]
    fn load_takes_first_existing_file_per_candidate() {
        let dir = TempDir::new().unwrap();
        let second = dir.path().join("b.ttc");
        fs::write(&second, b"font-b").unwrap();
        let other = dir.path().join("한글 폰트.ttf");
        fs::write(&other, b"font-c").unwrap();
        let candidates = vec![
            FontCandidate {
                name: "A",
                paths: vec![dir.path().join("missing.ttc"), second],
                index: 2,
            },
            one("Missing", dir.path().join("nope.ttf"), 0),
            one("C", other, 0),
        ];

        let loaded = load(&candidates);

        let got: Vec<_> = loaded
            .iter()
            .map(|f| (f.name, f.bytes.as_slice(), f.index))
            .collect();
        assert_eq!(
            got,
            vec![("A", &b"font-b"[..], 2), ("C", &b"font-c"[..], 0)]
        );
    }

    #[test]
    fn empty_or_directory_paths_are_skipped() {
        let dir = TempDir::new().unwrap();
        let empty = dir.path().join("empty.ttf");
        fs::write(&empty, b"").unwrap();
        let candidates = vec![
            one("Empty", empty, 0),
            one("Dir", dir.path().to_path_buf(), 0),
        ];
        assert!(load(&candidates).is_empty());
    }
}
