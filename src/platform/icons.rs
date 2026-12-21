//! The OS's own file icons, as its file manager shows them.
//!
//! - Windows: the shell's system image list (`SHGetFileInfoW` index,
//!   `SHGetImageList` at the size asked for). Most files are asked by
//!   extension only (`SHGFI_USEFILEATTRIBUTES`: no disk access, so a dead
//!   network drive cannot stall it); files that carry their own icon
//!   (`.exe`, `.lnk`, ...) are asked by path.
//! - Other systems: none yet (the app draws its own shapes). macOS
//!   (`NSWorkspace`) is left for later: it cannot be checked here.
//!
//! Called on a background thread: a per-file icon reads the file.

use std::path::{Path, PathBuf};

/// An icon as straight (not premultiplied) RGBA pixels, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba {
    pub size: [usize; 2],
    pub pixels: Vec<u8>,
}

/// What an icon depends on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IconKey {
    Folder,
    /// Lowercase extension without the dot; empty for none.
    Ext(String),
    /// A file whose icon is its own (an app, a shortcut, an icon file).
    File(PathBuf),
}

/// Whether this system has OS icons ([`load`] can give some).
pub const SUPPORTED: bool = cfg!(windows);

/// Extensions whose files carry their own icon: asked per file.
const OWN_ICON: [&str; 6] = ["exe", "lnk", "ico", "cur", "url", "scr"];

/// The key for `path`. Folders share one icon (special folders keep the
/// plain one: asking each folder would read `desktop.ini` files).
pub fn key(path: &Path, is_dir: bool) -> IconKey {
    if is_dir {
        return IconKey::Folder;
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if OWN_ICON.contains(&ext.as_str()) {
        IconKey::File(path.to_path_buf())
    } else {
        IconKey::Ext(ext)
    }
}

/// The OS icon size to ask for `px` screen pixels: the next one up of
/// 16, 32, 48, 256 (Windows' image lists).
pub fn bucket(px: f32) -> u32 {
    match px {
        p if p <= 16.0 => 16,
        p if p <= 32.0 => 32,
        p if p <= 48.0 => 48,
        _ => 256,
    }
}

/// How far the visible pixels reach from the top left corner (the larger
/// of width and height): a 256 px "jumbo" icon of an old app is often a
/// 32 px picture in the corner.
pub fn content_extent(icon: &Rgba) -> usize {
    let [w, h] = icon.size;
    let mut extent = 0;
    for y in 0..h {
        for x in 0..w {
            if icon.pixels[(y * w + x) * 4 + 3] != 0 {
                extent = extent.max(x + 1).max(y + 1);
            }
        }
    }
    extent
}

/// Shortcut files: Explorer draws its arrow over their icon.
const LINK_EXT: [&str; 2] = ["lnk", "url"];

/// Whether `key` gets the shortcut arrow over its icon.
pub fn has_link_overlay(key: &IconKey) -> bool {
    match key {
        IconKey::File(p) => p
            .extension()
            .is_some_and(|e| LINK_EXT.contains(&e.to_string_lossy().to_lowercase().as_str())),
        _ => false,
    }
}

/// Whether `image` looks like an overlay (mostly clear): a whole icon
/// drawn "over" another would hide it instead.
pub fn is_overlay_like(image: &Rgba) -> bool {
    let total = image.pixels.len() / 4;
    let solid = image.pixels.chunks_exact(4).filter(|p| p[3] > 0).count();
    total > 0 && solid * 2 < total
}

/// Draws `top` over `base` (same size, straight alpha); a different size
/// leaves `base` as it is.
pub fn blend_over(base: &mut Rgba, top: &Rgba) {
    if base.size != top.size {
        return;
    }
    for (b, t) in base
        .pixels
        .chunks_exact_mut(4)
        .zip(top.pixels.chunks_exact(4))
    {
        let ta = f32::from(t[3]) / 255.0;
        if ta == 0.0 {
            continue;
        }
        let ba = f32::from(b[3]) / 255.0;
        let out_a = ta + ba * (1.0 - ta);
        for i in 0..3 {
            let c = (f32::from(t[i]) * ta + f32::from(b[i]) * ba * (1.0 - ta)) / out_a;
            b[i] = c.round().clamp(0.0, 255.0) as u8;
        }
        b[3] = (out_a * 255.0).round() as u8;
    }
}

/// The icon of `key` at a [`bucket`] size; `None` when the system has
/// none (or no OS icons at all). A per-file key that fails falls back to
/// its extension's icon. Shortcuts get Explorer's arrow (E2E uibatch U7).
pub fn load(key: &IconKey, px: u32) -> Option<Rgba> {
    #[cfg(windows)]
    {
        let mut icon = win::load(key, px).or_else(|| match key {
            IconKey::File(p) => win::load(&self::key(p, false).by_ext(), px),
            _ => None,
        })?;
        // A jumbo icon that is a small picture in a corner: the 48 px one.
        if px > 48 && content_extent(&icon) <= 48 {
            if let Some(small) = win::load(key, 48) {
                icon = small;
            }
        }
        if has_link_overlay(key) {
            if let Some(arrow) =
                win::link_overlay(bucket(icon.size[0] as f32)).filter(is_overlay_like)
            {
                blend_over(&mut icon, &arrow);
            }
        }
        Some(icon)
    }
    #[cfg(not(windows))]
    {
        let _ = (key, px);
        None
    }
}

impl IconKey {
    /// The extension key of a per-file key (its fallback).
    #[cfg_attr(not(windows), allow(dead_code))]
    fn by_ext(&self) -> IconKey {
        match self {
            IconKey::File(p) => IconKey::Ext(
                p.extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default(),
            ),
            other => other.clone(),
        }
    }
}

#[cfg(windows)]
mod win {
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
        GetDIBits, GetObjectW, HBITMAP, HGDIOBJ, ReleaseDC,
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
    };
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
    use windows::Win32::UI::Shell::{
        IDO_SHGIOI_LINK, SHFILEINFOW, SHGFI_FLAGS, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES,
        SHGetFileInfoW, SHGetIconOverlayIndexW, SHGetImageList, SHIL_EXTRALARGE, SHIL_JUMBO,
        SHIL_LARGE, SHIL_SMALL,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
    use windows::core::PCWSTR;

    use super::{IconKey, Rgba};

    thread_local! {
        /// The shell wants COM on the calling thread; once per thread,
        /// never uninitialized (the icon thread lasts as long as the app).
        static COM: () = {
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        };
    }

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    /// Index of `key`'s icon in the system image list.
    fn index(key: &IconKey) -> Option<i32> {
        let (name, attributes, flags): (Vec<u16>, FILE_FLAGS_AND_ATTRIBUTES, SHGFI_FLAGS) =
            match key {
                IconKey::Folder => (
                    wide("folder".as_ref()),
                    FILE_ATTRIBUTE_DIRECTORY,
                    SHGFI_USEFILEATTRIBUTES,
                ),
                IconKey::Ext(ext) if ext.is_empty() => (
                    wide("file".as_ref()),
                    FILE_ATTRIBUTE_NORMAL,
                    SHGFI_USEFILEATTRIBUTES,
                ),
                IconKey::Ext(ext) => (
                    wide(format!("file.{ext}").as_ref()),
                    FILE_ATTRIBUTE_NORMAL,
                    SHGFI_USEFILEATTRIBUTES,
                ),
                IconKey::File(path) => (
                    wide(path.as_os_str()),
                    FILE_FLAGS_AND_ATTRIBUTES(0),
                    SHGFI_FLAGS(0),
                ),
            };
        let mut info = SHFILEINFOW::default();
        let ok = unsafe {
            SHGetFileInfoW(
                PCWSTR(name.as_ptr()),
                attributes,
                Some(&mut info),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_SYSICONINDEX | flags,
            )
        };
        (ok != 0).then_some(info.iIcon)
    }

    pub fn load(key: &IconKey, px: u32) -> Option<Rgba> {
        COM.with(|_| {});
        image(index(key)?, px)
    }

    /// The shortcut arrow at `px` (transparent but the arrow): the
    /// system image list holds it like any icon.
    pub fn link_overlay(px: u32) -> Option<Rgba> {
        COM.with(|_| {});
        // An overlay *number* (2 for the arrow), not an image index:
        // using it as one gave the plain program icon (E2E uibatch retest).
        let overlay = unsafe { SHGetIconOverlayIndexW(PCWSTR::null(), IDO_SHGIOI_LINK as i32) };
        if overlay <= 0 {
            return None;
        }
        let index = unsafe { list(px)?.GetOverlayImage(overlay) }.ok()?;
        (index >= 0).then(|| image(index, px)).flatten()
    }

    /// The system image list of size `px`.
    fn list(px: u32) -> Option<IImageList> {
        let list = match px {
            16 => SHIL_SMALL,
            32 => SHIL_LARGE,
            48 => SHIL_EXTRALARGE,
            _ => SHIL_JUMBO,
        };
        unsafe { SHGetImageList(list as i32) }.ok()
    }

    /// Image `index` of the system image list of size `px`.
    fn image(index: i32, px: u32) -> Option<Rgba> {
        let list = list(px)?;
        let icon = unsafe { list.GetIcon(index, ILD_TRANSPARENT.0) }.ok()?;
        let rgba = icon_rgba(icon);
        let _ = unsafe { DestroyIcon(icon) };
        rgba
    }

    /// Pixels of a bitmap as 32-bit BGRA rows, top first.
    fn bits(bitmap: HBITMAP) -> Option<(usize, usize, Vec<u8>)> {
        let mut bm = BITMAP::default();
        let got = unsafe {
            GetObjectW(
                HGDIOBJ(bitmap.0),
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut BITMAP as *mut _),
            )
        };
        if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
            return None;
        }
        let (w, h) = (bm.bmWidth as usize, bm.bmHeight as usize);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // Negative: top-down rows.
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; w * h * 4];
        let dc = unsafe { GetDC(None) };
        let lines = unsafe {
            GetDIBits(
                dc,
                bitmap,
                0,
                h as u32,
                Some(buf.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            )
        };
        unsafe { ReleaseDC(None, dc) };
        (lines == h as i32).then_some((w, h, buf))
    }

    fn icon_rgba(icon: HICON) -> Option<Rgba> {
        let mut ii = ICONINFO::default();
        unsafe { GetIconInfo(icon, &mut ii) }.ok()?;
        let color = (!ii.hbmColor.is_invalid())
            .then(|| bits(ii.hbmColor))
            .flatten();
        let mask = (!ii.hbmMask.is_invalid())
            .then(|| bits(ii.hbmMask))
            .flatten();
        unsafe {
            if !ii.hbmColor.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
            }
            if !ii.hbmMask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
            }
        }
        let (w, h, mut px) = color?;
        // BGRA to RGBA.
        for p in px.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
        // Old icons have no alpha: the mask says what is transparent
        // (white = transparent).
        if px.chunks_exact(4).all(|p| p[3] == 0) {
            let (mw, mh, mask) = mask?;
            if (mw, mh) != (w, h) {
                return None;
            }
            for (p, m) in px.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                p[3] = if m[0] == 0 { 255 } else { 0 };
            }
        }
        Some(Rgba {
            size: [w, h],
            pixels: px,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_by_extension_folder_or_file() {
        assert_eq!(key(Path::new("/a/b"), true), IconKey::Folder);
        assert_eq!(
            key(Path::new("/a/R.TXT"), false),
            IconKey::Ext("txt".into())
        );
        assert_eq!(
            key(Path::new("/a/Makefile"), false),
            IconKey::Ext(String::new())
        );
        assert_eq!(
            key(Path::new("/a/.bashrc"), false),
            IconKey::Ext(String::new())
        );
        // Own icons: per file.
        let app = Path::new("/a/Setup.EXE");
        assert_eq!(key(app, false), IconKey::File(app.into()));
        assert_eq!(key(app, false).by_ext(), IconKey::Ext("exe".into()));
        // A folder named like an app is still a folder.
        assert_eq!(key(Path::new("/a/x.exe"), true), IconKey::Folder);
    }

    #[test]
    fn shortcuts_get_the_arrow() {
        assert!(has_link_overlay(&key(Path::new("/a/Calc.LNK"), false)));
        assert!(has_link_overlay(&key(Path::new("/a/site.url"), false)));
        assert!(!has_link_overlay(&key(Path::new("/a/app.exe"), false)));
        assert!(!has_link_overlay(&key(Path::new("/a/x.lnk"), true)));
        assert!(!has_link_overlay(&IconKey::Ext("lnk".into())));
    }

    #[test]
    fn only_mostly_clear_images_are_overlays() {
        let img = |solid: usize| Rgba {
            size: [4, 1],
            pixels: (0..4)
                .flat_map(|i| [9, 9, 9, if i < solid { 255 } else { 0 }])
                .collect(),
        };
        assert!(is_overlay_like(&img(1)), "an arrow in a corner");
        assert!(!is_overlay_like(&img(2)), "half covered");
        assert!(!is_overlay_like(&img(4)), "a whole icon");
        let empty = Rgba {
            size: [0, 0],
            pixels: vec![],
        };
        assert!(!is_overlay_like(&empty));
    }

    #[test]
    fn blend_puts_top_over_base() {
        let px = |p: [u8; 4]| Rgba {
            size: [1, 1],
            pixels: p.to_vec(),
        };
        // Clear top: base stays.
        let mut b = px([10, 20, 30, 255]);
        blend_over(&mut b, &px([255, 255, 255, 0]));
        assert_eq!(b.pixels, [10, 20, 30, 255]);
        // Solid top: top wins.
        blend_over(&mut b, &px([200, 0, 0, 255]));
        assert_eq!(b.pixels, [200, 0, 0, 255]);
        // Half top on solid base: halfway, still solid.
        let mut b = px([0, 0, 0, 255]);
        blend_over(&mut b, &px([255, 255, 255, 128]));
        assert_eq!(b.pixels[3], 255);
        assert!((127..=129).contains(&b.pixels[0]));
        // Over a clear base: the top as it is.
        let mut b = px([0, 0, 0, 0]);
        blend_over(&mut b, &px([50, 60, 70, 100]));
        assert_eq!(b.pixels, [50, 60, 70, 100]);
        // Sizes differ: nothing.
        let mut b = px([1, 2, 3, 4]);
        let wide = Rgba {
            size: [2, 1],
            pixels: vec![255; 8],
        };
        blend_over(&mut b, &wide);
        assert_eq!(b.pixels, [1, 2, 3, 4]);
    }

    #[test]
    fn buckets_round_up() {
        assert_eq!(bucket(1.0), 16);
        assert_eq!(bucket(16.0), 16);
        assert_eq!(bucket(16.5), 32);
        assert_eq!(bucket(32.0), 32);
        assert_eq!(bucket(40.0), 48);
        assert_eq!(bucket(49.0), 256);
    }

    #[test]
    fn extent_of_visible_pixels() {
        let mut icon = Rgba {
            size: [4, 4],
            pixels: vec![0; 4 * 4 * 4],
        };
        assert_eq!(content_extent(&icon), 0);
        // Pixel (x 2, y 1) visible: reaches 3 across.
        icon.pixels[(4 + 2) * 4 + 3] = 255;
        assert_eq!(content_extent(&icon), 3);
        icon.pixels[(3 * 4) * 4 + 3] = 1;
        assert_eq!(content_extent(&icon), 4);
    }

    #[cfg(not(windows))]
    #[test]
    fn no_os_icons_here() {
        const { assert!(!SUPPORTED) };
        assert_eq!(load(&IconKey::Folder, 16), None);
    }
}
