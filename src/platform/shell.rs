//! The OS file manager's part of the right-click menu (M3 stage 2).
//!
//! - Windows: Explorer's own menu for the items (`IContextMenu`), shown
//!   by the shell and run by the shell (delete, cut, "Open with", zip,
//!   extensions). Only "rename" comes back, for the app's inline rename:
//!   the shell's rename needs Explorer's view.
//! - macOS: "Finder에서 보기" (Finder window with the items selected) and
//!   "다음으로 열기" (apps that can open a file, from Launch Services).
//! - Linux (development only): none of them.

use std::io;
use std::path::{Path, PathBuf};

/// Which OS items the menu has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    None,
    Windows,
    Mac,
}

pub const KIND: Kind = if cfg!(windows) {
    Kind::Windows
} else if cfg!(target_os = "macos") {
    Kind::Mac
} else {
    Kind::None
};

/// An app that can open a file ("다음으로 열기").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// Shown name ("TextEdit").
    pub name: String,
    /// The `.app` bundle.
    pub path: PathBuf,
    /// The default app for the file (listed first).
    pub default: bool,
}

/// What the user picked in the Windows shell menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picked {
    /// Closed without a choice.
    Nothing,
    /// The shell ran a command (the folder may have changed).
    Ran,
    /// "이름 바꾸기": the app's inline rename does it.
    Rename,
}

/// Whether the Windows shell menu can take `paths` at once: one folder
/// holds them all (the shell builds the menu from one parent folder).
pub fn same_folder(paths: &[PathBuf]) -> bool {
    let mut parents = paths.iter().map(|p| p.parent());
    match parents.next() {
        Some(first) => parents.all(|p| p == first),
        None => false,
    }
}

/// Windows: shows Explorer's menu for `paths` (all in one folder) at
/// `at`, a point in the client area of `window` in physical pixels, and
/// runs the choice. `extended`: the menu of `Shift+right click` (more
/// verbs). Blocks until the menu closes (the shell runs its own message
/// loop). Call on the UI thread. Other systems: `Unsupported`.
pub fn shell_menu(
    window: isize,
    paths: &[PathBuf],
    at: (i32, i32),
    extended: bool,
) -> io::Result<Picked> {
    #[cfg(windows)]
    {
        win::shell_menu(window, paths, at, extended)
    }
    #[cfg(not(windows))]
    {
        let _ = (window, paths, at, extended);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// macOS: opens a Finder window with `paths` selected. Other systems:
/// `Unsupported`.
pub fn reveal(paths: &[PathBuf]) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        mac::reveal(paths);
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = paths;
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// macOS: the apps that can open `path`, the default one first, then by
/// name. Empty elsewhere or when none is known.
pub fn apps_for(path: &Path) -> Vec<App> {
    #[cfg(target_os = "macos")]
    {
        mac::apps_for(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Vec::new()
    }
}

/// macOS: opens `paths` with the app bundle `app` (`open -a`). Returns
/// once `open` started; it runs on a thread. Other systems: `Unsupported`.
pub fn open_with(app: &Path, paths: &[PathBuf]) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let child = std::process::Command::new("/usr/bin/open")
            .arg("-a")
            .arg(app)
            .arg("--")
            .args(paths)
            .spawn()?;
        // Reaped off the UI thread (`open` waits for Launch Services).
        std::thread::spawn(move || {
            let mut child = child;
            let _ = child.wait();
        });
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, paths);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Sorts apps: the default first, then by name (case ignored), one entry
/// per bundle path.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn sort_apps(mut apps: Vec<App>) -> Vec<App> {
    apps.sort_by(|a, b| {
        b.default
            .cmp(&a.default)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let mut seen = std::collections::HashSet::new();
    apps.retain(|a| seen.insert(a.path.clone()));
    apps
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};

    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSArray, NSFileManager, NSString, NSURL};

    use super::App;

    /// At most this many apps in the submenu (Finder lists all; a long
    /// list would not fit the screen). The default is always in.
    const MAX_APPS: usize = 30;

    fn url(path: &Path) -> objc2::rc::Retained<NSURL> {
        NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
    }

    pub fn reveal(paths: &[PathBuf]) {
        let urls: Vec<_> = paths.iter().map(|p| url(p)).collect();
        let array = NSArray::from_retained_slice(&urls);
        NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&array);
    }

    pub fn apps_for(path: &Path) -> Vec<App> {
        let ws = NSWorkspace::sharedWorkspace();
        let fm = NSFileManager::defaultManager();
        let file = url(path);
        let app = |u: &NSURL, default: bool| -> Option<App> {
            let p = u.path()?;
            let name = fm.displayNameAtPath(&p).to_string();
            let name = name.strip_suffix(".app").unwrap_or(&name).to_owned();
            Some(App {
                name,
                path: PathBuf::from(p.to_string()),
                default,
            })
        };
        let mut apps = Vec::new();
        if let Some(d) = ws.URLForApplicationToOpenURL(&file) {
            apps.extend(app(&d, true));
        }
        // `URLsForApplicationsToOpenURL:` is macOS 12+.
        if objc2::available!(macos = 12.0) {
            for u in ws.URLsForApplicationsToOpenURL(&file).iter() {
                apps.extend(app(&u, false));
            }
        }
        let mut apps = super::sort_apps(apps);
        apps.truncate(MAX_APPS);
        apps
    }
}

#[cfg(windows)]
mod win {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        CMF_EXTENDEDVERBS,
        CMF_NORMAL,
        CMIC_MASK_PTINVOKE,
        CMINVOKECOMMANDINFO,
        CMINVOKECOMMANDINFOEX,
        DefSubclassProc,
        GCS_VERBW,
        IContextMenu,
        IContextMenu2,
        IContextMenu3,
        ILFindLastID,
        IShellFolder,
        RemoveWindowSubclass,
        // `CMIC_MASK_UNICODE` has the same value; the crate has only this name.
        SEE_MASK_UNICODE as CMIC_MASK_UNICODE,
        SHBindToParent,
        SHParseDisplayName,
        SetWindowSubclass,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, DestroyMenu, SW_SHOWNORMAL, TPM_RETURNCMD, TPM_RIGHTBUTTON,
        TrackPopupMenuEx, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
    };
    use windows::core::{Interface, PCSTR, PCWSTR, PSTR};

    use super::Picked;

    /// Command ids the shell may use: `FIRST..=LAST`.
    const FIRST: u32 = 1;
    const LAST: u32 = 0x7FFF;
    const SUBCLASS_ID: usize = 0x5250_4D4E; // "RPMN"

    /// Absolute item id lists, freed on drop.
    struct Pidls(Vec<*mut ITEMIDLIST>);

    impl Drop for Pidls {
        fn drop(&mut self) {
            for p in &self.0 {
                unsafe { CoTaskMemFree(Some(*p as *const _)) };
            }
        }
    }

    /// Balances a successful `CoInitializeEx` (also `S_FALSE`: already
    /// initialized on this thread, still counted).
    struct Com(bool);

    impl Drop for Com {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    /// The menu's owner-drawn submenus ("Open with", "Send to") are drawn
    /// by the shell: it needs these window messages while the menu is up.
    struct Handler {
        menu3: Option<IContextMenu3>,
        menu2: Option<IContextMenu2>,
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        data: usize,
    ) -> LRESULT {
        let handler = unsafe { &*(data as *const Handler) };
        if matches!(
            msg,
            WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
        ) {
            if let Some(m3) = &handler.menu3 {
                let mut result = LRESULT(0);
                if unsafe { m3.HandleMenuMsg2(msg, wparam, lparam, Some(&mut result)) }.is_ok() {
                    return result;
                }
            } else if let Some(m2) = &handler.menu2 {
                if msg != WM_MENUCHAR && unsafe { m2.HandleMenuMsg(msg, wparam, lparam) }.is_ok() {
                    // INITMENUPOPUP: 0; DRAWITEM/MEASUREITEM: TRUE.
                    return LRESULT((msg != WM_INITMENUPOPUP) as isize);
                }
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn err(e: windows::core::Error) -> io::Error {
        io::Error::other(e.message())
    }

    pub fn shell_menu(
        window: isize,
        paths: &[PathBuf],
        at: (i32, i32),
        extended: bool,
    ) -> io::Result<Picked> {
        if paths.is_empty() {
            return Ok(Picked::Nothing);
        }
        let hwnd = HWND(window as *mut _);
        let _com = Com(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok());

        let mut pidls = Pidls(Vec::with_capacity(paths.len()));
        for p in paths {
            let mut pidl = std::ptr::null_mut();
            unsafe { SHParseDisplayName(PCWSTR(wide(p).as_ptr()), None, &mut pidl, 0, None) }
                .map_err(err)?;
            pidls.0.push(pidl);
        }
        let folder: IShellFolder = unsafe { SHBindToParent(pidls.0[0], None) }.map_err(err)?;
        let children: Vec<*const ITEMIDLIST> = pidls
            .0
            .iter()
            .map(|p| unsafe { ILFindLastID(*p) } as *const _)
            .collect();
        let menu: IContextMenu =
            unsafe { folder.GetUIObjectOf(hwnd, &children, None) }.map_err(err)?;

        let hmenu = unsafe { CreatePopupMenu() }.map_err(err)?;
        let picked = (|| {
            let mut flags = CMF_NORMAL;
            if extended {
                flags |= CMF_EXTENDEDVERBS;
            }
            unsafe { menu.QueryContextMenu(hmenu, 0, FIRST, LAST, flags) }
                .ok()
                .map_err(err)?;

            let mut pt = POINT { x: at.0, y: at.1 };
            let _ = unsafe { ClientToScreen(hwnd, &mut pt) };

            let handler = Handler {
                menu3: menu.cast().ok(),
                menu2: menu.cast().ok(),
            };
            let subclassed = unsafe {
                SetWindowSubclass(
                    hwnd,
                    Some(subclass_proc),
                    SUBCLASS_ID,
                    &handler as *const _ as usize,
                )
            }
            .as_bool();
            let cmd = unsafe {
                TrackPopupMenuEx(
                    hmenu,
                    (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
                    pt.x,
                    pt.y,
                    hwnd,
                    None,
                )
            }
            .0 as u32;
            if subclassed {
                let _ = unsafe { RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID) };
            }
            if cmd < FIRST {
                return Ok(Picked::Nothing);
            }
            let offset = (cmd - FIRST) as usize;

            // "rename" needs Explorer's view: the app renames instead.
            let mut verb = [0u16; 64];
            let got = unsafe {
                menu.GetCommandString(
                    offset,
                    GCS_VERBW,
                    None,
                    PSTR(verb.as_mut_ptr().cast()),
                    verb.len() as u32,
                )
            };
            if got.is_ok() {
                let end = verb.iter().position(|&c| c == 0).unwrap_or(verb.len());
                if String::from_utf16_lossy(&verb[..end]).eq_ignore_ascii_case("rename") {
                    return Ok(Picked::Rename);
                }
            }

            let info = CMINVOKECOMMANDINFOEX {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
                hwnd,
                // MAKEINTRESOURCE: the command offset as a pointer.
                lpVerb: PCSTR(offset as *const u8),
                lpVerbW: PCWSTR(offset as *const u16),
                nShow: SW_SHOWNORMAL.0,
                ptInvoke: pt,
                ..Default::default()
            };
            unsafe { menu.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO) }
                .map_err(err)?;
            Ok(Picked::Ran)
        })();
        let _ = unsafe { DestroyMenu(hmenu) };
        // Keep the menu alive until the command ran.
        drop(menu);
        drop(folder);
        picked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_folder_needs_one_parent() {
        let a = PathBuf::from("/x/a.txt");
        let b = PathBuf::from("/x/b.txt");
        let c = PathBuf::from("/x/deep/c.txt");
        assert!(same_folder(std::slice::from_ref(&a)));
        assert!(same_folder(&[a.clone(), b.clone()]));
        assert!(!same_folder(&[a, b, c]));
        assert!(!same_folder(&[]));
    }

    #[test]
    fn apps_default_first_then_by_name_once_each() {
        let app = |name: &str, path: &str, default| App {
            name: name.into(),
            path: path.into(),
            default,
        };
        let sorted = sort_apps(vec![
            app("zed", "/A/Zed.app", false),
            app("TextEdit", "/A/TextEdit.app", false),
            app("Preview", "/A/Preview.app", true),
            app("Preview", "/A/Preview.app", false),
            app("atom", "/A/Atom.app", false),
        ]);
        let names: Vec<_> = sorted.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Preview", "atom", "TextEdit", "zed"]);
        assert!(sorted[0].default);
    }
}
