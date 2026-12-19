//! What the `F3` preview window shows: text in a guessed encoding, or an
//! image. Blocks on the file system and on decoding: the app calls it on a
//! background thread.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::Encoding;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader};

/// Text past this many bytes is left out (the window says so).
pub const TEXT_LIMIT: usize = 10 * 1024 * 1024;
/// A NUL byte in this many first bytes marks a binary file (UTF-16 has
/// NULs too, but is only taken with a BOM).
const BINARY_PROBE: usize = 8 * 1024;
/// Extensions decoded as images (lowercase). The format itself is read
/// from the file's first bytes.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "webp"];

#[derive(Debug)]
pub enum Content {
    Text(Text),
    Image(Image),
    /// Not text and not a known image: nothing to show.
    Binary,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Text {
    pub text: String,
    /// WHATWG name (`UTF-8`, `UTF-16LE`, `EUC-KR` = CP949, ...).
    pub encoding: &'static str,
    /// Only the first [`TEXT_LIMIT`] bytes were read.
    pub truncated: bool,
    /// File size in bytes.
    pub size: u64,
}

#[derive(Debug)]
pub struct Image {
    /// Size of the image in the file.
    pub width: u32,
    pub height: u32,
    /// Pixels, maybe scaled down to fit `max_side`: `[w, h]` and RGBA
    /// bytes, not premultiplied.
    pub pixels_size: [usize; 2],
    pub rgba: Vec<u8>,
}

/// Reads `path` for the preview. Images larger than `max_side` on a side
/// are scaled down (the GPU texture limit).
pub fn load(path: &Path, max_side: u32) -> io::Result<Content> {
    if is_image_name(path) {
        return load_image(path, max_side).map(Content::Image);
    }
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    file.take(TEXT_LIMIT as u64).read_to_end(&mut bytes)?;
    let truncated = size > bytes.len() as u64;
    Ok(match decode(&bytes, truncated) {
        Some((text, encoding)) => Content::Text(Text {
            text,
            encoding,
            truncated,
            size,
        }),
        None => Content::Binary,
    })
}

/// Whether the name has an image extension (case ignored).
pub fn is_image_name(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Decodes `path` upright: EXIF orientation applied (phone photos are
/// often stored sideways). Width and height are those of the upright image.
fn open_image(path: &Path) -> io::Result<DynamicImage> {
    let bad = |e| io::Error::new(io::ErrorKind::InvalidData, e);
    let mut decoder = ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()
        .map_err(bad)?;
    // A broken EXIF block only loses the rotation, not the picture.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(bad)?;
    img.apply_orientation(orientation);
    Ok(img)
}

fn load_image(path: &Path, max_side: u32) -> io::Result<Image> {
    let img = open_image(path)?;
    let (width, height) = (img.width(), img.height());
    let max_side = max_side.max(1);
    let img = if width > max_side || height > max_side {
        img.resize(max_side, max_side, FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.into_rgba8();
    Ok(Image {
        width,
        height,
        pixels_size: [rgba.width() as usize, rgba.height() as usize],
        rgba: rgba.into_raw(),
    })
}

/// A small picture of the image at `path`, at most `max_side` pixels on
/// a side (never enlarged), for the thumbnail view. Faster but rougher
/// scaling than [`load`].
pub fn thumbnail(path: &Path, max_side: u32) -> io::Result<Image> {
    let img = open_image(path)?;
    let (width, height) = (img.width(), img.height());
    let max_side = max_side.max(1);
    let img = if width > max_side || height > max_side {
        img.thumbnail(max_side, max_side)
    } else {
        img
    };
    let rgba = img.into_rgba8();
    Ok(Image {
        width,
        height,
        pixels_size: [rgba.width() as usize, rgba.height() as usize],
        rgba: rgba.into_raw(),
    })
}

/// Text of `bytes` and its encoding, or `None` for binary data.
/// `truncated`: the bytes stop before the file ends, so a character cut
/// at the end is not an error.
///
/// Order: a BOM decides (UTF-8, UTF-16LE/BE); a NUL byte means binary;
/// valid UTF-8 is UTF-8; else the encoding is guessed (Korean: CP949).
pub fn decode(bytes: &[u8], truncated: bool) -> Option<(String, &'static str)> {
    if let Some((enc, bom)) = Encoding::for_bom(bytes) {
        let (text, _) = enc.decode_without_bom_handling(&bytes[bom..]);
        return Some((text.into_owned(), enc.name()));
    }
    if bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => return Some((s.to_owned(), "UTF-8")),
        // Cut inside the last character: the rest is UTF-8.
        Err(e) if truncated && e.error_len().is_none() => {
            let valid = std::str::from_utf8(&bytes[..e.valid_up_to()]).ok()?;
            return Some((valid.to_owned(), "UTF-8"));
        }
        Err(_) => {}
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(bytes, !truncated);
    let enc = detector.guess(None, Utf8Detection::Deny);
    let (text, _) = enc.decode_without_bom_handling(bytes);
    Some((text.into_owned(), enc.name()))
}

/// Encoding of a file from its first bytes (`head`), as [`decode`] picks
/// it, or `None` for binary data. `whole`: `head` is the whole file.
pub fn detect(head: &[u8], whole: bool) -> Option<&'static Encoding> {
    if let Some((enc, _)) = Encoding::for_bom(head) {
        return Some(enc);
    }
    if head[..head.len().min(BINARY_PROBE)].contains(&0) {
        return None;
    }
    match std::str::from_utf8(head) {
        Ok(_) => return Some(encoding_rs::UTF_8),
        Err(e) if !whole && e.error_len().is_none() => return Some(encoding_rs::UTF_8),
        Err(_) => {}
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(head, whole);
    Some(detector.guess(None, Utf8Detection::Deny))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    const KOREAN: &str = "안녕하세요. 이 파일은 한국어 텍스트입니다. \
                          미리보기 창에서 인코딩을 자동으로 판별해야 합니다.";

    #[test]
    fn utf8_with_and_without_bom() {
        assert_eq!(
            decode("abc 한글".as_bytes(), false).unwrap(),
            ("abc 한글".into(), "UTF-8")
        );
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice("한글".as_bytes());
        assert_eq!(decode(&bom, false).unwrap(), ("한글".into(), "UTF-8"));
    }

    #[test]
    fn utf16_needs_a_bom() {
        let mut le = vec![0xFF, 0xFE];
        le.extend("a한".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode(&le, false).unwrap(), ("a한".into(), "UTF-16LE"));
        let mut be = vec![0xFE, 0xFF];
        be.extend("a한".encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode(&be, false).unwrap(), ("a한".into(), "UTF-16BE"));
        // Without a BOM the NULs of ASCII in UTF-16 mean binary.
        let bare: Vec<u8> = "abc".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&bare, false), None);
    }

    #[test]
    fn cp949_is_guessed() {
        let (bytes, _, bad) = encoding_rs::EUC_KR.encode(KOREAN);
        assert!(!bad);
        assert_eq!(decode(&bytes, false).unwrap(), (KOREAN.into(), "EUC-KR"));
    }

    #[test]
    fn nul_means_binary() {
        assert_eq!(decode(b"PK\x03\x04\x00\x00", false), None);
        // A NUL past the probe is text (a long log with one stray NUL).
        let mut late = vec![b'a'; BINARY_PROBE];
        late.push(0);
        assert!(decode(&late, false).is_some());
    }

    #[test]
    fn empty_is_text() {
        assert_eq!(decode(b"", false).unwrap(), (String::new(), "UTF-8"));
    }

    #[test]
    fn character_cut_at_the_limit() {
        let bytes = "ab한".as_bytes();
        let cut = &bytes[..bytes.len() - 1];
        assert_eq!(decode(cut, true).unwrap(), ("ab".into(), "UTF-8"));
        // Not truncated: the same bytes are not UTF-8, so guessed.
        let (text, enc) = decode(cut, false).unwrap();
        assert_ne!(enc, "UTF-8");
        assert!(text.starts_with("ab"));
    }

    #[test]
    fn load_text_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "hello\n").unwrap();
        match load(&path, 4096).unwrap() {
            Content::Text(t) => {
                assert_eq!(t.text, "hello\n");
                assert_eq!(t.size, 6);
                assert!(!t.truncated);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn load_large_text_is_cut() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("big.log");
        fs::write(&path, vec![b'x'; TEXT_LIMIT + 10]).unwrap();
        match load(&path, 4096).unwrap() {
            Content::Text(t) => {
                assert_eq!(t.text.len(), TEXT_LIMIT);
                assert_eq!(t.size, TEXT_LIMIT as u64 + 10);
                assert!(t.truncated);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn load_binary_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("a.bin");
        fs::write(&path, [1, 2, 0, 3]).unwrap();
        assert!(matches!(load(&path, 4096).unwrap(), Content::Binary));
    }

    fn write_png(path: &Path, w: u32, h: u32) {
        let img = image::RgbaImage::from_fn(w, h, |x, _| image::Rgba([x as u8, 0, 0, 255]));
        img.save(path).unwrap();
    }

    #[test]
    fn load_image_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("a.PNG");
        write_png(&path, 3, 2);
        match load(&path, 4096).unwrap() {
            Content::Image(i) => {
                assert_eq!((i.width, i.height), (3, 2));
                assert_eq!(i.pixels_size, [3, 2]);
                assert_eq!(i.rgba.len(), 3 * 2 * 4);
                assert_eq!(&i.rgba[4..8], &[1, 0, 0, 255]);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn large_image_is_scaled_down() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("wide.png");
        write_png(&path, 40, 10);
        match load(&path, 20).unwrap() {
            Content::Image(i) => {
                assert_eq!((i.width, i.height), (40, 10));
                assert_eq!(i.pixels_size, [20, 5]);
                assert_eq!(i.rgba.len(), 20 * 5 * 4);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn thumbnail_keeps_shape_and_never_enlarges() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("t.png");
        write_png(&path, 300, 150);
        let t = thumbnail(&path, 100).unwrap();
        assert_eq!((t.width, t.height), (300, 150));
        assert_eq!(t.pixels_size, [100, 50]);
        let small = dir.path().join("s.png");
        write_png(&small, 10, 20);
        assert_eq!(thumbnail(&small, 100).unwrap().pixels_size, [10, 20]);
        let bad = dir.path().join("bad.png");
        fs::write(&bad, b"x").unwrap();
        assert!(thumbnail(&bad, 100).is_err());
        assert_eq!(
            thumbnail(&dir.path().join("none.png"), 100)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    /// A phone photo stored sideways (EXIF Orientation 6 = turn 90°
    /// clockwise) comes out upright in both the preview and the thumbnail.
    #[test]
    fn exif_orientation_is_applied() {
        use image::ImageEncoder;
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("phone.png");
        let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([9, 9, 9, 255]));
        let mut bytes = Vec::new();
        let mut enc = image::codecs::png::PngEncoder::new(&mut bytes);
        // Big-endian TIFF header, one IFD entry: 0x0112 SHORT 1 = 6.
        let exif = [
            b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0,
            0,
        ];
        enc.set_exif_metadata(exif.to_vec()).unwrap();
        enc.write_image(&img, 40, 20, image::ExtendedColorType::Rgba8)
            .unwrap();
        fs::write(&path, bytes).unwrap();
        let t = thumbnail(&path, 100).unwrap();
        assert_eq!((t.width, t.height), (20, 40));
        assert_eq!(t.pixels_size, [20, 40]);
        match load(&path, 4096).unwrap() {
            Content::Image(i) => assert_eq!((i.width, i.height), (20, 40)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn broken_image_is_an_error() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("bad.jpg");
        fs::write(&path, b"not an image").unwrap();
        let err = load(&path, 4096).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn missing_file_is_not_found() {
        let dir = TempDir::new().unwrap();
        for name in ["none.txt", "none.png"] {
            let err = load(&dir.path().join(name), 4096).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::NotFound, "{name}");
        }
    }

    #[test]
    fn image_extension_check() {
        assert!(is_image_name(Path::new("a.JpEg")));
        assert!(is_image_name(Path::new("x/b.webp")));
        assert!(!is_image_name(Path::new("png")));
        assert!(!is_image_name(Path::new("a.tiff")));
    }
}
