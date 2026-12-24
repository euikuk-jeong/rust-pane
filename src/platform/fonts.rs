//! OS fonts, read at startup (no bundled font; Apple's and Microsoft's
//! UI fonts may not be redistributed). The OS UI font replaces egui's
//! built-in Latin font. egui's fonts have no Hangul or Han, so OS CJK
//! fonts follow as fallbacks: the Korean font first, then Chinese/Japanese
//! ones for characters it lacks.

use std::fs;
use std::path::{Path, PathBuf};

/// One font to try: the first usable file of `paths` is used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontCandidate {
    pub name: &'static str,
    pub paths: Vec<PathBuf>,
    pub face: Face,
}

/// Which face of the file (a `.ttc` collection has several).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Index(u32),
    /// The first upright face of weight 700 with Hangul, wherever it is.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    BoldHangul,
}

#[derive(Debug)]
pub struct LoadedFont {
    pub name: &'static str,
    pub bytes: &'static [u8],
    pub index: u32,
}

/// Font files read so far, so that two faces of one collection share its
/// bytes. They are kept until the app exits: egui uses them that long,
/// and copies bytes it is given to own.
#[derive(Default)]
pub struct Files(Vec<(PathBuf, &'static [u8])>);

impl Files {
    fn read(&mut self, path: &Path) -> Option<&'static [u8]> {
        if let Some((_, bytes)) = self.0.iter().find(|(p, _)| p == path) {
            return Some(bytes);
        }
        let bytes = fs::read(path).ok().filter(|b| !b.is_empty())?;
        let bytes: &'static [u8] = Box::leak(bytes.into_boxed_slice());
        self.0.push((path.to_path_buf(), bytes));
        Some(bytes)
    }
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

/// Reads the first usable file of each candidate. Files that are missing,
/// unreadable or without the wanted face are skipped; an empty result
/// means no CJK font was found.
pub fn load(candidates: &[FontCandidate], files: &mut Files) -> Vec<LoadedFont> {
    candidates
        .iter()
        .filter_map(|c| {
            c.paths.iter().find_map(|p| {
                let bytes = files.read(p)?;
                let index = match c.face {
                    Face::Index(i) => i,
                    Face::BoldHangul => bold_hangul_face(bytes)?,
                };
                Some(LoadedFont {
                    name: c.name,
                    bytes,
                    index,
                })
            })
        })
        .collect()
}

fn bold_hangul_face(bytes: &[u8]) -> Option<u32> {
    let count = ttf_parser::fonts_in_collection(bytes).unwrap_or(1);
    (0..count).find(|&i| {
        ttf_parser::Face::parse(bytes, i).is_ok_and(|f| {
            f.weight() == ttf_parser::Weight::Bold
                && !f.is_italic()
                && f.glyph_index('가').is_some()
        })
    })
}

// Linux lists several paths per font instead.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn one(name: &'static str, path: impl Into<PathBuf>, index: u32) -> FontCandidate {
    FontCandidate {
        name,
        paths: vec![path.into()],
        face: Face::Index(index),
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{Face, FontCandidate, one};

    /// All weights of the Korean UI font.
    const SD_GOTHIC_NEO: &str = "/System/Library/Fonts/AppleSDGothicNeo.ttc";

    /// San Francisco (variable font: its default instance is Regular),
    /// Helvetica Neue on systems without it.
    pub fn ui_candidates() -> Vec<FontCandidate> {
        vec![FontCandidate {
            name: "System UI",
            paths: vec![
                "/System/Library/Fonts/SFNS.ttf".into(),
                "/System/Library/Fonts/HelveticaNeue.ttc".into(),
            ],
            face: Face::Index(0),
        }]
    }

    /// Arial Bold ships with every macOS (SF's bold is an instance of
    /// a variable font, which egui cannot pick). Hangul bold is a face of
    /// the regular font's own file.
    pub fn bold_candidates() -> Vec<FontCandidate> {
        vec![
            one(
                "Bold UI",
                "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
                0,
            ),
            FontCandidate {
                name: "Apple SD Gothic Neo Bold",
                paths: vec![SD_GOTHIC_NEO.into()],
                face: Face::BoldHangul,
            },
        ]
    }

    pub fn candidates() -> Vec<FontCandidate> {
        vec![
            one("Apple SD Gothic Neo", SD_GOTHIC_NEO, 0),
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
    use super::{Face, FontCandidate};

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
            face: Face::Index(1),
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
            face: Face::Index(1),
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
        let loaded = load(&bold_candidates(), &mut Files::default());
        assert_eq!(loaded.len(), bold_candidates().len());
        // Korean bold text needs a bold face with Hangul.
        let bold_hangul = loaded.iter().any(|f| {
            let face = ttf_parser::Face::parse(f.bytes, f.index).unwrap();
            face.weight() == ttf_parser::Weight::Bold && face.glyph_index('굵').is_some()
        });
        assert!(bold_hangul, "{:?}", loaded.iter().map(|f| f.name));
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn ui_font_exists_on_this_os() {
        assert_eq!(load(&ui_candidates(), &mut Files::default()).len(), 1);
    }

    /// A collection of faces with only the tables a parser insists on:
    /// each face is (weight, italic, its one character).
    fn collection(faces: &[(u16, bool, char)]) -> Vec<u8> {
        let mut out = b"ttcf\x00\x01\x00\x00".to_vec();
        out.extend((faces.len() as u32).to_be_bytes());
        let offsets = out.len();
        out.resize(offsets + faces.len() * 4, 0);
        for (i, &(weight, italic, ch)) in faces.iter().enumerate() {
            let mut head = vec![0; 54];
            head[18..20].copy_from_slice(&1000_u16.to_be_bytes());
            let mut maxp = 0x5000_u32.to_be_bytes().to_vec();
            maxp.extend(2_u16.to_be_bytes());
            let mut os2 = vec![0; 78];
            os2[4..6].copy_from_slice(&weight.to_be_bytes());
            os2[62..64].copy_from_slice(&u16::from(italic).to_be_bytes());
            // One subtable (platform 3, encoding 10) of format 12 with
            // one group: `ch` is glyph 1.
            let mut cmap = Vec::new();
            for v in [0_u16, 1, 3, 10, 0, 12, 12, 0] {
                cmap.extend(v.to_be_bytes());
            }
            for v in [28, 0, 1, ch as u32, ch as u32, 1] {
                cmap.extend(v.to_be_bytes());
            }
            let tables = [
                (b"OS/2", os2),
                (b"cmap", cmap),
                (b"head", head),
                (b"hhea", vec![0; 36]),
                (b"maxp", maxp),
            ];
            let start = out.len();
            out[offsets + i * 4..][..4].copy_from_slice(&(start as u32).to_be_bytes());
            out.extend(0x0001_0000_u32.to_be_bytes());
            out.extend((tables.len() as u16).to_be_bytes());
            out.extend([0; 6]);
            let mut at = start + 12 + tables.len() * 16;
            for (tag, data) in &tables {
                out.extend(*tag);
                out.extend([0; 4]);
                out.extend((at as u32).to_be_bytes());
                out.extend((data.len() as u32).to_be_bytes());
                at += data.len();
            }
            for (_, data) in tables {
                out.extend(data);
            }
        }
        out
    }

    fn bold_hangul(path: PathBuf) -> FontCandidate {
        FontCandidate {
            name: "Bold",
            paths: vec![path],
            face: Face::BoldHangul,
        }
    }

    #[test]
    fn bold_hangul_is_found_by_weight() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("neo.ttc");
        let faces = [
            (400, false, '가'),
            (700, false, 'A'),
            (700, true, '가'),
            (800, false, '가'),
            (700, false, '가'),
        ];
        fs::write(&path, collection(&faces)).unwrap();
        let candidates = [one("Regular", &path, 0), bold_hangul(path)];

        let loaded = load(&candidates, &mut Files::default());

        let got: Vec<_> = loaded.iter().map(|f| (f.name, f.index)).collect();
        assert_eq!(got, [("Regular", 0), ("Bold", 4)]);
        // Read once for both.
        assert!(std::ptr::eq(loaded[0].bytes, loaded[1].bytes));
    }

    /// No such face, or not a font at all: skipped (egui would panic on
    /// a face that does not exist).
    #[test]
    fn missing_bold_hangul_is_skipped() {
        let dir = TempDir::new().unwrap();
        let regular = dir.path().join("regular.ttc");
        fs::write(&regular, collection(&[(400, false, '가')])).unwrap();
        let broken = dir.path().join("broken.ttc");
        fs::write(&broken, b"ttcf\x00\x01\x00\x00\x00\x00\x00\x09").unwrap();
        let candidates = [bold_hangul(regular), bold_hangul(broken)];
        assert!(load(&candidates, &mut Files::default()).is_empty());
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
                face: Face::Index(2),
            },
            one("Missing", dir.path().join("nope.ttf"), 0),
            one("C", other, 0),
        ];

        let loaded = load(&candidates, &mut Files::default());

        let got: Vec<_> = loaded.iter().map(|f| (f.name, f.bytes, f.index)).collect();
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
        assert!(load(&candidates, &mut Files::default()).is_empty());
    }
}
