//! File name text handling.
//!
//! Rule: paths and names stay `OsStr`/`OsString`/`Path` everywhere. Convert
//! to `String` only for display ([`display`]) or comparison ([`compare_key`]).
//! Never open a file through a converted string: normalization and lossy
//! replacement change the bytes, so the result can name a different file.

use std::ffi::OsStr;

use unicode_normalization::UnicodeNormalization;

/// Text to show for a file name.
///
/// Invalid UTF-8 (Unix) or unpaired surrogates (Windows) become `U+FFFD`.
/// The result is NFC: macOS often returns Hangul in NFD (decomposed jamo),
/// and egui does no text shaping, so NFD would render as loose jamo.
pub fn display(name: &OsStr) -> String {
    name.to_string_lossy().nfc().collect()
}

/// Key for case-insensitive, normalization-insensitive comparison
/// (sorting, quick search, file search). NFC first, then lowercase.
pub fn compare_key(name: &OsStr) -> String {
    display(name).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BANANA_NFC: &str = "바나나.txt";
    // Same text, decomposed: ㅂ+ㅏ ㄴ+ㅏ ㄴ+ㅏ as conjoining jamo.
    const BANANA_NFD: &str = "\u{1107}\u{1161}\u{1102}\u{1161}\u{1102}\u{1161}.txt";

    #[test]
    fn display_keeps_plain_ascii() {
        assert_eq!(display(OsStr::new("readme.md")), "readme.md");
    }

    #[test]
    fn display_composes_nfd_hangul() {
        assert_ne!(BANANA_NFC, BANANA_NFD);
        assert_eq!(display(OsStr::new(BANANA_NFD)), BANANA_NFC);
    }

    #[test]
    fn display_keeps_cjk_emoji_and_symbols() {
        let name = "漢字 😀 #%&[]' (1).txt";
        assert_eq!(display(OsStr::new(name)), name);
    }

    #[test]
    fn display_empty_name() {
        assert_eq!(display(OsStr::new("")), "");
    }

    #[test]
    fn compare_key_ignores_case_and_normalization() {
        assert_eq!(
            compare_key(OsStr::new(BANANA_NFD)),
            compare_key(OsStr::new(BANANA_NFC))
        );
        assert_eq!(
            compare_key(OsStr::new("README.MD")),
            compare_key(OsStr::new("readme.md"))
        );
    }

    #[test]
    fn compare_key_keeps_hangul_and_cjk() {
        assert_eq!(compare_key(OsStr::new("漢字Ab가")), "漢字ab가");
    }

    #[cfg(unix)]
    #[test]
    fn display_replaces_invalid_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let name = OsStr::from_bytes(b"bad\xFFname");
        assert_eq!(display(name), "bad\u{FFFD}name");
    }

    #[cfg(windows)]
    #[test]
    fn display_replaces_unpaired_surrogate() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        let wide: Vec<u16> = vec![b'a' as u16, 0xD800, b'b' as u16];
        let name = OsString::from_wide(&wide);
        assert_eq!(display(&name), "a\u{FFFD}b");
    }
}
