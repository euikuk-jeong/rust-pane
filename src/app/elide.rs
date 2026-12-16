//! Shortening text to fit a width. The caller measures (`fits`), so the
//! rules are tested without fonts. Works on `char`s: names are NFC
//! already (see `filesystem::name::display`), so a Hangul syllable is one
//! `char` and never splits.

const ELLIPSIS: char = '…';

/// `text` cut in the middle ("long_na…_2024") to the longest form that
/// `fits`, keeping a little more of the start (60 %) than of the end.
/// `None` when `text` fits as it is or is empty. If not even "…" fits,
/// gives "…" (the caller clips it).
pub fn middle(text: &str, fits: impl Fn(&str) -> bool) -> Option<String> {
    shorten(text, fits, |chars, kept| {
        let head = (kept * 3).div_ceil(5);
        let tail = kept - head;
        let mut s: String = chars[..head].iter().collect();
        s.push(ELLIPSIS);
        s.extend(&chars[chars.len() - tail..]);
        s
    })
}

/// `text` cut at the end ("lon…"); otherwise like [`middle`].
pub fn end(text: &str, fits: impl Fn(&str) -> bool) -> Option<String> {
    shorten(text, fits, |chars, kept| {
        let mut s: String = chars[..kept].iter().collect();
        s.push(ELLIPSIS);
        s
    })
}

/// Largest number of kept chars whose shortened form fits (binary search:
/// a longer form is never narrower).
fn shorten(
    text: &str,
    fits: impl Fn(&str) -> bool,
    build: impl Fn(&[char], usize) -> String,
) -> Option<String> {
    if text.is_empty() || fits(text) {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    // Invariant: `lo` kept chars fit (0 is the fallback), `hi` do not.
    let (mut lo, mut hi) = (0, chars.len());
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if fits(&build(&chars, mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(build(&chars, lo))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn max_chars(n: usize) -> impl Fn(&str) -> bool {
        move |s: &str| s.chars().count() <= n
    }

    #[test]
    fn fitting_text_is_unchanged() {
        assert_eq!(middle("short", max_chars(5)), None);
        assert_eq!(end("short", max_chars(10)), None);
        // Empty stays empty even in a column with no room.
        assert_eq!(middle("", |_: &str| false), None);
        assert_eq!(end("", |_: &str| false), None);
    }

    #[test]
    fn middle_keeps_more_of_the_start() {
        assert_eq!(
            middle("report_final_2024", max_chars(11)).as_deref(),
            Some("report…2024")
        );
        assert_eq!(
            middle("abcdefghij", max_chars(6)).as_deref(),
            Some("abc…ij")
        );
    }

    #[test]
    fn end_cuts_the_tail() {
        assert_eq!(end("abcdefghij", max_chars(4)).as_deref(), Some("abc…"));
    }

    #[test]
    fn hangul_syllables_stay_whole() {
        let name = "아주_긴_한글_파일_이름입니다";
        let out = middle(name, max_chars(8)).unwrap();
        assert_eq!(out, "아주_긴_…니다");
        assert!(out.chars().count() <= 8);
    }

    #[test]
    fn too_narrow_gives_ellipsis_only() {
        assert_eq!(middle("abc", max_chars(1)).as_deref(), Some("…"));
        assert_eq!(middle("abc", max_chars(0)).as_deref(), Some("…"));
        assert_eq!(end("abc", max_chars(0)).as_deref(), Some("…"));
    }

    #[test]
    fn result_always_fits_when_room_for_ellipsis() {
        let text = "0123456789abcdefghijklmnopqrstuvwxyz";
        for n in 1..text.len() {
            let out = middle(text, max_chars(n)).unwrap();
            assert_eq!(out.chars().count(), n, "width {n}: {out}");
        }
    }
}
