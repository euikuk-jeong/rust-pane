//! Files on the OS clipboard (Windows): `Ctrl+C`/`X` in the app puts them
//! there for Explorer's `Ctrl+V`, and files copied or cut in Explorer can
//! be pasted in the app (2026-12-21, batch 2 item 10). The format is the
//! one Explorer uses: `CF_HDROP` (a `DROPFILES` header and the paths as
//! UTF-16) and "Preferred DropEffect" (move for a cut).
//!
//! Files without a path (a camera on USB) come as `Shell IDList Array`
//! instead ([`take_pathless`], 2026-12-27).
//!
//! macOS and Linux: not done (the app's own clipboard only), [`CAN`] false.

use std::path::PathBuf;

use super::shell_items::ShellItems;

/// The OS clipboard holds files for the app here.
pub const CAN: bool = cfg!(windows);

/// `DROPFILES` is 20 bytes: `pFiles` u32, `pt` 2×i32, `fNC` i32, `fWide`
/// i32 (little-endian).
const HEADER: usize = 20;

/// `DROPEFFECT_COPY` and `DROPEFFECT_MOVE`.
pub const EFFECT_COPY: u32 = 1;
pub const EFFECT_MOVE: u32 = 2;

/// `CF_HDROP` content for `paths`, each given as UTF-16 units: the
/// header, then each path and a NUL, then one more NUL.
pub fn encode(paths: &[Vec<u16>]) -> Vec<u8> {
    let mut out =
        Vec::with_capacity(HEADER + paths.iter().map(|p| p.len() * 2 + 2).sum::<usize>() + 2);
    out.extend_from_slice(&(HEADER as u32).to_le_bytes());
    out.extend_from_slice(&[0; 12]); // pt, fNC
    out.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for p in paths {
        for u in p.iter().take_while(|&&u| u != 0) {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&[0, 0]);
    }
    out.extend_from_slice(&[0, 0]);
    out
}

/// The paths (UTF-16 units) of `CF_HDROP` content; none when it is not
/// wide (ANSI, from very old programs) or broken.
pub fn decode(bytes: &[u8]) -> Vec<Vec<u16>> {
    let word = |at: usize| -> Option<u32> {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (Some(start), Some(wide)) = (word(0), word(16)) else {
        return Vec::new();
    };
    if wide == 0 {
        return Vec::new();
    }
    let Some(rest) = bytes.get(start as usize..) else {
        return Vec::new();
    };
    let units: Vec<u16> = rest
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let mut paths = Vec::new();
    let mut current = Vec::new();
    for u in units {
        if u != 0 {
            current.push(u);
        } else if current.is_empty() {
            break;
        } else {
            paths.push(std::mem::take(&mut current));
        }
    }
    paths
}

/// A path (UTF-16 units) as Explorer takes it: without the `\\?\` prefix,
/// which a folder typed that way in the path bar has.
pub fn plain(path: &[u16]) -> Vec<u16> {
    let starts = |prefix: &str| {
        let prefix: Vec<u16> = prefix.encode_utf16().collect();
        path.starts_with(&prefix).then_some(prefix.len())
    };
    if let Some(n) = starts(r"\\?\UNC\") {
        let mut out: Vec<u16> = r"\\".encode_utf16().collect();
        out.extend_from_slice(&path[n..]);
        out
    } else {
        path[starts(r"\\?\").unwrap_or(0)..].to_vec()
    }
}

/// A "Preferred DropEffect" value: the files were cut (to be moved).
pub fn is_cut(effect: u32) -> bool {
    effect & EFFECT_MOVE != 0 && effect & EFFECT_COPY == 0
}

/// Files the OS clipboard holds, and whether they were cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Files {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

/// What the clipboard holds when there are no paths to paste ([`take`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pathless {
    /// Files on a camera or phone, or inside a zip.
    Items { items: ShellItems, cut: bool },
    /// Files that only their program can hand out (a mail attachment).
    Unsupported,
    /// Paths after all, of drives themselves.
    Drives,
    /// Another program has the clipboard open.
    Busy,
    /// No files.
    Nothing,
}

#[cfg(windows)]
pub use win::{can_paste, clear, put, sequence, take, take_pathless};

#[cfg(not(windows))]
pub fn put(_window: isize, _paths: &[PathBuf], _cut: bool) -> std::io::Result<u32> {
    Ok(0)
}

#[cfg(not(windows))]
pub fn take() -> Option<Files> {
    None
}

#[cfg(not(windows))]
pub fn take_pathless() -> Pathless {
    Pathless::Nothing
}

#[cfg(not(windows))]
pub fn can_paste() -> bool {
    false
}

#[cfg(not(windows))]
pub fn sequence() -> u32 {
    0
}

#[cfg(not(windows))]
pub fn clear(_window: isize) {}

#[cfg(windows)]
mod win {
    use std::ffi::OsString;
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::PathBuf;
    use std::thread;
    use std::time::Duration;

    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::Win32::System::Ole::CF_HDROP;
    use windows::core::w;

    use super::{
        EFFECT_COPY, EFFECT_MOVE, Files, Pathless, ShellItems, decode, encode, is_cut, plain,
    };

    fn effect_format() -> u32 {
        unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) }
    }

    fn items_format() -> u32 {
        unsafe { RegisterClipboardFormatW(w!("Shell IDList Array")) }
    }

    /// Files as contents, from any program.
    fn contents_format() -> u32 {
        unsafe { RegisterClipboardFormatW(w!("FileGroupDescriptorW")) }
    }

    fn available(format: u32) -> bool {
        unsafe { IsClipboardFormatAvailable(format) }.is_ok()
    }

    /// The clipboard, open until dropped. Another program may hold it a
    /// moment (a clipboard history tool reading what was just copied): up
    /// to 0.2 s of tries.
    struct Open;

    impl Open {
        fn new(window: Option<HWND>) -> io::Result<Self> {
            let mut last = None;
            for _ in 0..20 {
                match unsafe { OpenClipboard(window) } {
                    Ok(()) => return Ok(Open),
                    Err(e) => last = Some(e),
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(last.map_or_else(io::Error::last_os_error, io::Error::other))
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            let _ = unsafe { CloseClipboard() };
        }
    }

    /// `bytes` as clipboard data of `format`; the system owns it after.
    fn set(format: u32, bytes: &[u8]) -> io::Result<()> {
        unsafe {
            let mem = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(io::Error::other)?;
            let p = GlobalLock(mem) as *mut u8;
            if p.is_null() {
                let _ = GlobalFree(Some(mem));
                return Err(io::Error::last_os_error());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            let _ = GlobalUnlock(mem);
            if let Err(e) = SetClipboardData(format, Some(HANDLE(mem.0))) {
                let _ = GlobalFree(Some(mem));
                return Err(io::Error::other(e));
            }
        }
        Ok(())
    }

    /// The bytes of clipboard data of `format`, if there is some.
    fn get(format: u32) -> Option<Vec<u8>> {
        unsafe {
            let h = GetClipboardData(format).ok()?;
            let mem = HGLOBAL(h.0);
            let size = GlobalSize(mem);
            let p = GlobalLock(mem) as *const u8;
            if p.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(p, size).to_vec();
            let _ = GlobalUnlock(mem);
            Some(bytes)
        }
    }

    /// Puts `paths` on the clipboard as Explorer does (`cut`: to be moved
    /// by the one who pastes). Returns the clipboard's sequence number
    /// after, to tell later whether something newer came.
    pub fn put(window: isize, paths: &[PathBuf], cut: bool) -> io::Result<u32> {
        let wide: Vec<Vec<u16>> = paths
            .iter()
            .map(|p| plain(&p.as_os_str().encode_wide().collect::<Vec<_>>()))
            .collect();
        let effect = if cut { EFFECT_MOVE } else { EFFECT_COPY };
        {
            let _open = Open::new(Some(HWND(window as *mut _)))?;
            unsafe { EmptyClipboard() }.map_err(io::Error::other)?;
            set(u32::from(CF_HDROP.0), &encode(&wide))?;
            set(effect_format(), &effect.to_le_bytes())?;
        }
        Ok(sequence())
    }

    /// Files on the clipboard, if it holds any.
    pub fn take() -> Option<Files> {
        if !has_files() {
            return None;
        }
        let _open = Open::new(None).ok()?;
        let drop = get(u32::from(CF_HDROP.0))?;
        let paths: Vec<PathBuf> = decode(&drop)
            .into_iter()
            .map(|w| PathBuf::from(OsString::from_wide(&w)))
            .collect();
        if paths.is_empty() {
            return None;
        }
        Some(Files {
            paths,
            cut: cut_files(),
        })
    }

    /// The files on the open clipboard were cut.
    fn cut_files() -> bool {
        get(effect_format())
            .and_then(|b| {
                b.get(..4)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            })
            .is_some_and(is_cut)
    }

    /// Asked when [`take`] gave nothing to paste.
    pub fn take_pathless() -> Pathless {
        if !can_paste() && !available(contents_format()) {
            return Pathless::Nothing;
        }
        let Ok(_open) = Open::new(None) else {
            return Pathless::Busy;
        };
        // Drives have ID lists too: never copy a whole one by accident.
        if get(u32::from(CF_HDROP.0)).is_some_and(|b| !decode(&b).is_empty()) {
            return Pathless::Drives;
        }
        match get(items_format()).and_then(|b| ShellItems::decode(&b)) {
            Some(items) => Pathless::Items {
                items,
                cut: cut_files(),
            },
            None => Pathless::Unsupported,
        }
    }

    fn has_files() -> bool {
        available(u32::from(CF_HDROP.0))
    }

    /// The clipboard holds files, with or without a path.
    pub fn can_paste() -> bool {
        has_files() || available(items_format())
    }

    pub fn sequence() -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    /// Empties the clipboard: cut files were moved by a paste, as
    /// Explorer does after its own.
    pub fn clear(window: isize) {
        if let Ok(_open) = Open::new(Some(HWND(window as *mut _))) {
            let _ = unsafe { EmptyClipboard() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn hdrop_round_trip() {
        let paths = vec![wide(r"C:\a\b.txt"), wide(r"D:\한글 폴더\사진.jpg")];
        let bytes = encode(&paths);
        assert_eq!(&bytes[..4], &20u32.to_le_bytes());
        assert_eq!(&bytes[16..20], &1u32.to_le_bytes(), "wide");
        // Ends in two NULs: the last path's and the list's.
        assert_eq!(&bytes[bytes.len() - 4..], &[0, 0, 0, 0]);
        assert_eq!(decode(&bytes), paths);
    }

    #[test]
    fn hdrop_edge_cases() {
        assert!(decode(&encode(&[])).is_empty());
        assert!(decode(&[]).is_empty(), "too short");
        assert!(decode(&[1, 2, 3]).is_empty());
        // ANSI (fWide 0): not read.
        let mut ansi = encode(&[wide("x")]);
        ansi[16] = 0;
        assert!(decode(&ansi).is_empty());
        // pFiles past the end.
        let mut far = encode(&[wide("x")]);
        far[0] = 200;
        assert!(decode(&far).is_empty());
        // No closing NUL: the finished paths only.
        let mut open = encode(&[wide("ab"), wide("cd")]);
        open.truncate(open.len() - 4);
        assert_eq!(decode(&open), [wide("ab")]);
    }

    #[test]
    fn explorer_gets_plain_paths() {
        let p = |s: &str| String::from_utf16(&plain(&wide(s))).unwrap();
        assert_eq!(p(r"\\?\C:\한글\a.txt"), r"C:\한글\a.txt");
        assert_eq!(p(r"\\?\UNC\srv\share\x"), r"\\srv\share\x");
        assert_eq!(p(r"\\srv\share\x"), r"\\srv\share\x");
        assert_eq!(p(r"C:\a"), r"C:\a");
        assert_eq!(p(""), "");
    }

    #[test]
    fn cut_is_move_only() {
        assert!(is_cut(EFFECT_MOVE));
        assert!(!is_cut(EFFECT_COPY));
        // Explorer's copy offers copy and link (5): not a cut.
        assert!(!is_cut(5));
        assert!(!is_cut(EFFECT_COPY | EFFECT_MOVE));
        assert!(!is_cut(0));
    }
}
