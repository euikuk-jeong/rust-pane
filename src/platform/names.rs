//! File name rules of the OS: which names a new file or folder may get.
//!
//! - Windows: no `< > : " / \ | ? *` or control characters, no reserved
//!   device names (`CON`, `NUL`, `COM1`, ... also with an extension), no
//!   trailing space or dot, at most 255 UTF-16 units.
//! - macOS: no `/`, and no `:` (Finder shows `:` as `/`, so it confuses).
//! - Linux (dev only): no `/`.
//! - All: not empty, not `.` or `..`, no NUL, at most 255 bytes on Unix.

use std::ffi::OsStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameProblem {
    Empty,
    /// `.` or `..`.
    DotName,
    /// A character the OS does not allow in a name.
    ForbiddenChar(char),
    /// A Windows device name such as `CON` or `com1.txt`.
    Reserved,
    /// Windows drops a trailing space or dot without telling.
    TrailingSpaceOrDot,
    TooLong,
}

/// Checks `name` (one path component, not a path) against the rules of
/// the OS the app runs on.
pub fn check_name(name: &OsStr) -> Result<(), NameProblem> {
    if name.is_empty() {
        return Err(NameProblem::Empty);
    }
    if name == "." || name == ".." {
        return Err(NameProblem::DotName);
    }
    imp::check(name)
}

#[cfg(unix)]
mod imp {
    use super::NameProblem;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    const MAX_BYTES: usize = 255;
    const FORBIDDEN: &[char] = if cfg!(target_os = "macos") {
        &['/', ':', '\0']
    } else {
        &['/', '\0']
    };

    pub fn check(name: &OsStr) -> Result<(), NameProblem> {
        if name.as_bytes().len() > MAX_BYTES {
            return Err(NameProblem::TooLong);
        }
        // Names that are not UTF-8 are still valid on Unix; only the
        // forbidden ASCII bytes matter, and lossy text keeps them.
        let text = name.to_string_lossy();
        match text.chars().find(|c| FORBIDDEN.contains(c)) {
            Some(c) => Err(NameProblem::ForbiddenChar(c)),
            None => Ok(()),
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::NameProblem;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    const MAX_UNITS: usize = 255;
    const FORBIDDEN: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];

    pub fn check(name: &OsStr) -> Result<(), NameProblem> {
        if name.encode_wide().count() > MAX_UNITS {
            return Err(NameProblem::TooLong);
        }
        let text = name.to_string_lossy();
        if let Some(c) = text
            .chars()
            .find(|c| FORBIDDEN.contains(c) || (*c as u32) < 0x20)
        {
            return Err(NameProblem::ForbiddenChar(c));
        }
        if text.ends_with(' ') || text.ends_with('.') {
            return Err(NameProblem::TrailingSpaceOrDot);
        }
        // `con.txt` and `con .txt` are the device too.
        let base = text.split('.').next().unwrap_or("").trim_end();
        if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(base)) {
            return Err(NameProblem::Reserved);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(s: &str) -> Result<(), NameProblem> {
        check_name(OsStr::new(s))
    }

    #[test]
    fn ordinary_names_pass() {
        for name in [
            "report.pdf",
            "바나나",
            "漢字 😀 #%&[]' (1).txt",
            ".bashrc",
            "a..b",
        ] {
            assert_eq!(check(name), Ok(()), "{name}");
        }
    }

    #[test]
    fn empty_and_dot_names_fail() {
        assert_eq!(check(""), Err(NameProblem::Empty));
        assert_eq!(check("."), Err(NameProblem::DotName));
        assert_eq!(check(".."), Err(NameProblem::DotName));
    }

    #[test]
    fn slash_fails_everywhere() {
        assert_eq!(check("a/b"), Err(NameProblem::ForbiddenChar('/')));
    }

    #[test]
    fn too_long_fails() {
        assert_eq!(check(&"a".repeat(255)), Ok(()));
        assert_eq!(check(&"a".repeat(256)), Err(NameProblem::TooLong));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn colon_fails_on_macos() {
        assert_eq!(check("a:b"), Err(NameProblem::ForbiddenChar(':')));
    }

    #[cfg(unix)]
    #[test]
    fn hangul_length_counts_bytes_on_unix() {
        // 3 bytes per syllable: 85 fit, 86 do not.
        assert_eq!(check(&"가".repeat(85)), Ok(()));
        assert_eq!(check(&"가".repeat(86)), Err(NameProblem::TooLong));
    }

    #[cfg(windows)]
    #[test]
    fn windows_rules() {
        assert_eq!(check("a?b"), Err(NameProblem::ForbiddenChar('?')));
        assert_eq!(check("a\\b"), Err(NameProblem::ForbiddenChar('\\')));
        assert_eq!(check("tab\there"), Err(NameProblem::ForbiddenChar('\t')));
        assert_eq!(check("con"), Err(NameProblem::Reserved));
        assert_eq!(check("Con.docx"), Err(NameProblem::Reserved));
        assert_eq!(check("lpt9.tar.gz"), Err(NameProblem::Reserved));
        assert_eq!(check("console"), Ok(()));
        assert_eq!(check("name "), Err(NameProblem::TrailingSpaceOrDot));
        assert_eq!(check("name."), Err(NameProblem::TrailingSpaceOrDot));
        assert_eq!(check(&"가".repeat(255)), Ok(()));
    }
}
