//! The OS file manager's part of the right-click menu (M3 stage 2).
//!
//! - Windows: Explorer's own menu for the items (`IContextMenu`), shown
//!   by the shell and run by the shell (delete, cut, "Open with", zip,
//!   extensions), also for items of several folders (a search result
//!   list) and for the folder itself (empty space: new, paste,
//!   properties). "Rename" comes back, for the app's inline rename: the
//!   shell's rename needs Explorer's view. For items of several folders
//!   the shell's own open, delete and properties do nothing: the app does
//!   them. The app may put its own lines on top ([`Extra`]: view, sort,
//!   refresh, as in Explorer).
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
    /// "삭제" of items of several folders, which the shell does not run:
    /// the app deletes them, with its own question.
    Delete,
    /// One of the app's lines: its [`Extra::Item`] `id`.
    Extra(u16),
}

/// What the Windows menu is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellTarget {
    /// Files and folders, from one folder or from several.
    Items(Vec<PathBuf>),
    /// The folder itself: Explorer's menu for empty space.
    Background(PathBuf),
}

/// A line the app puts at the top of the Windows menu (a separator
/// follows them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Extra {
    /// `id` comes back as [`Picked::Extra`]; `keys` shows at the right.
    Item {
        id: u16,
        label: String,
        keys: String,
        checked: bool,
    },
    Sub {
        label: String,
        items: Vec<Extra>,
    },
    Separator,
}

/// Whether one folder holds all of `paths` (the shell's menu is built
/// from that folder then; items of several folders take another way).
pub fn same_folder(paths: &[PathBuf]) -> bool {
    let mut parents = paths.iter().map(|p| p.parent());
    match parents.next() {
        Some(first) => parents.all(|p| p == first),
        None => false,
    }
}

/// The folder a command of the menu for `target` starts in: the items'
/// folder (the first item's when they are of several folders, as for F4),
/// or the folder the menu is for. Without it the shell uses this app's own
/// working folder, and a batch file's relative paths go there.
#[cfg(any(windows, test))]
fn work_dir(target: &ShellTarget) -> Option<&Path> {
    match target {
        ShellTarget::Items(paths) => paths
            .first()?
            .parent()
            .filter(|p| !p.as_os_str().is_empty()),
        ShellTarget::Background(folder) => Some(folder),
    }
}

/// Gets what the shell menu ended with (on the shell menu's thread).
pub type Done = Box<dyn FnOnce(io::Result<Picked>) + Send>;

/// Windows: shows Explorer's menu for `target` with the app's `extra`
/// lines on top at `at`, a point in the client area of `window` in
/// physical pixels, and runs the choice. `extended`: the menu of
/// `Shift+right click` (more verbs). Returns at once: the menu runs on its
/// own thread (with its own hidden window and message loop, so the
/// shell's modal menu loop never runs inside the app's frame), and `done`
/// gets the outcome there. Other systems: `done` gets `Unsupported` at
/// once.
pub fn shell_menu(
    window: isize,
    target: ShellTarget,
    extra: Vec<Extra>,
    at: (i32, i32),
    extended: bool,
    done: Done,
) {
    #[cfg(windows)]
    {
        win::shell_menu(window, target, extra, at, extended, done)
    }
    #[cfg(not(windows))]
    {
        let _ = (window, target, extra, at, extended);
        done(Err(io::ErrorKind::Unsupported.into()))
    }
}

/// Windows: gives the app back its pointer position after the shell menu.
///
/// The menu took the mouse, so the app got "cursor left" and egui forgot
/// where the pointer is: it ignores clicks until the mouse moves (E2E N2).
/// This posts two mouse moves to the app window (1 px off, then the real
/// spot; one at the same spot is dropped by winit as a spurious move),
/// only when the app window is under the cursor. Posted, not sent: safe
/// to call during a frame.
///
/// Right after the menu closes its fading window can still take the
/// mouse, and a "mouse left" cancels the moves (E2E retests 2-4: sent at
/// 0-25 ms they failed, from 100 ms on they worked). The app therefore
/// calls this again until egui has a pointer position (see the app's
/// `pointer_nudge`), instead of guessing a delay. Other systems: nothing.
pub fn nudge_pointer(window: isize) {
    #[cfg(windows)]
    win::nudge_pointer(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// Whether [`drag_out`] works here (Windows only for now: winit has no
/// drag source; macOS needs its own `NSDraggingSession` code).
pub const CAN_DRAG_OUT: bool = cfg!(windows);

/// How a [`drag_out`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOut {
    /// Dropped on a target (Explorer, the desktop, an app); the target
    /// did the work. A move into Explorer is done by Explorer itself:
    /// this app never deletes anything after a drag out.
    Dropped,
    /// `Esc`, or released where nothing takes files.
    Cancelled,
}

/// Windows: drags `paths` out of the app as Explorer does (the shell's
/// own data object: Explorer, the desktop and other apps take it). Call
/// on the UI thread while the left button is down; returns once it is
/// released or `Esc` is pressed, then posts the app window `window` the
/// button release its message loop did not get. Other systems:
/// `Unsupported`.
pub fn drag_out(window: isize, paths: &[PathBuf]) -> io::Result<DragOut> {
    #[cfg(windows)]
    {
        win::drag_out(window, paths)
    }
    #[cfg(not(windows))]
    {
        let _ = (window, paths);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Windows: the cursor in `window`'s client area, physical pixels (maybe
/// outside it). For files dropped back in after [`drag_out`]: the app saw
/// no mouse moves during the drag, so egui's pointer is stale (E2E
/// dragdrop D14). Other systems: `None`.
pub fn cursor_in(window: isize) -> Option<(i32, i32)> {
    #[cfg(windows)]
    {
        win::cursor_in(window)
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        None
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

/// Whether `path` names a Windows shortcut (`.lnk`, case ignored).
pub fn is_shortcut_name(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
}

/// Windows: the folder a shortcut (`.lnk`) points to, read from the
/// shortcut itself (`IShellLinkW`: the target is not touched, so a dead
/// network share does not stall). `None` for a shortcut to a file, to a
/// shell item with no path (Control Panel, a printer), or one that
/// cannot be read; such a shortcut is opened as before. Other systems:
/// `None`.
pub fn shortcut_folder(path: &Path) -> Option<PathBuf> {
    if !is_shortcut_name(path) {
        return None;
    }
    #[cfg(windows)]
    {
        win::shortcut_folder(path)
    }
    #[cfg(not(windows))]
    {
        None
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
    //! The shell menu runs on one long-lived thread of its own: an STA
    //! with a hidden helper window that owns the menu and a message loop.
    //! The app's window and its event loop are never touched: no window
    //! subclass, no modal menu loop inside the app's frame (E2E D1: the
    //! release build died after such a menu, `0xc000041d`). The thread
    //! lives as long as the process, so shell work that outlives the menu
    //! (zip, property sheets) keeps its apartment and message loop.

    use std::cell::RefCell;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use std::sync::mpsc::{Sender, channel};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Ole::{OleFlushClipboard, OleInitialize};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_SFUIObject,
        CMF_CANRENAME,
        CMF_EXTENDEDVERBS,
        CMF_NORMAL,
        CMIC_MASK_PTINVOKE,
        CMINVOKECOMMANDINFO,
        CMINVOKECOMMANDINFOEX,
        GCS_VERBW,
        IContextMenu,
        IContextMenu2,
        IContextMenu3,
        ILFindLastID,
        IShellFolder,
        // `CMIC_MASK_UNICODE` has the same value; the crate has only this name.
        SEE_MASK_UNICODE as CMIC_MASK_UNICODE,
        SHBindToParent,
        SHCreateShellItemArrayFromIDLists,
        SHGetDesktopFolder,
        SHMultiFileProperties,
        SHParseDisplayName,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
        GetClientRect, GetCursorPos, GetMessageW, HMENU, InsertMenuW, MF_BYPOSITION, MF_CHECKED,
        MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, PM_NOREMOVE, PeekMessageW, PostMessageW,
        PostThreadMessageW, RegisterClassW, SW_SHOWNORMAL, SetForegroundWindow, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage, WM_APP, WM_DRAWITEM, WM_INITMENUPOPUP,
        WM_MEASUREITEM, WM_MENUCHAR, WM_MOUSEMOVE, WM_NULL, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
        WindowFromPoint,
    };
    use windows::core::{Interface, PCSTR, PCWSTR, PSTR, w};

    use super::{Done, DragOut, Extra, Picked, ShellTarget, same_folder, work_dir};
    use windows::Win32::Foundation::{
        DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, S_OK,
    };
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{
        DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE, DoDragDrop,
        IDropSource, IDropSource_Impl,
    };
    use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
    use windows::Win32::UI::Shell::{BHID_DataObject, IDataObjectAsyncCapability};
    use windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP;
    use windows::core::{BOOL, HRESULT, implement};

    /// See [`super::shortcut_folder`]. Runs on the calling (UI) thread:
    /// it reads only the small `.lnk` file.
    pub fn shortcut_folder(path: &Path) -> Option<PathBuf> {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, WIN32_FIND_DATAW};
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, CoUninitialize, IPersistFile, STGM_READ,
        };
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

        // S_OK / S_FALSE: this call owns one init to undo; a thread that
        // is already in another apartment mode (RPC_E_CHANGED_MODE) can
        // still create the object.
        let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let read = || -> Option<(PathBuf, u32)> {
            let link: IShellLinkW =
                unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.ok()?;
            let file: IPersistFile = link.cast().ok()?;
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            unsafe { file.Load(PCWSTR(wide.as_ptr()), STGM_READ) }.ok()?;
            // Long paths: up to the shell's 32767-character limit.
            let mut buf = vec![0u16; 32768];
            let mut data = WIN32_FIND_DATAW::default();
            unsafe { link.GetPath(&mut buf, &mut data, 0) }.ok()?;
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            if len == 0 {
                return None;
            }
            let target = PathBuf::from(OsString::from_wide(&buf[..len]));
            Some((target, data.dwFileAttributes))
        };
        let found = read();
        if init.is_ok() {
            unsafe { CoUninitialize() };
        }
        let (target, attributes) = found?;
        // The shortcut stores the target's attributes when made; some
        // tools leave them 0, then the target itself says.
        let is_dir = if attributes != 0 {
            attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
        } else {
            target.is_dir()
        };
        is_dir.then_some(target)
    }

    /// Command ids the shell may use: `FIRST..=LAST`.
    const FIRST: u32 = 1;
    const LAST: u32 = 0x7FFF;
    /// The app's lines: `EXTRA_FIRST + id` (menu ids are 16 bits).
    const EXTRA_FIRST: u32 = 0x8000;
    /// Thread message: requests are waiting in the channel.
    const WM_REQUEST: u32 = WM_APP + 1;

    struct Request {
        owner: isize,
        target: ShellTarget,
        extra: Vec<Extra>,
        at: (i32, i32),
        extended: bool,
        done: Done,
    }

    struct MenuThread {
        tx: Sender<Request>,
        id: u32,
    }

    static THREAD: OnceLock<Result<MenuThread, String>> = OnceLock::new();

    thread_local! {
        /// The menu that is up (on the menu thread), for its owner-drawn
        /// submenus.
        static CURRENT: RefCell<Option<Handler>> = const { RefCell::new(None) };
    }

    pub fn shell_menu(
        owner: isize,
        target: ShellTarget,
        extra: Vec<Extra>,
        at: (i32, i32),
        extended: bool,
        done: Done,
    ) {
        let thread = match THREAD.get_or_init(start) {
            Ok(t) => t,
            Err(e) => return done(Err(io::Error::other(e.clone()))),
        };
        let req = Request {
            owner,
            target,
            extra,
            at,
            extended,
            done,
        };
        if let Err(back) = thread.tx.send(req) {
            return (back.0.done)(Err(io::Error::other("메뉴 스레드가 끝났습니다")));
        }
        // On failure the request waits for the thread's next message.
        let _ = unsafe { PostThreadMessageW(thread.id, WM_REQUEST, WPARAM(0), LPARAM(0)) };
    }

    fn start() -> Result<MenuThread, String> {
        let (tx, rx) = channel::<Request>();
        let (id_tx, id_rx) = channel::<Result<u32, String>>();
        std::thread::Builder::new()
            .name("shell-menu".into())
            .spawn(move || {
                // OLE, not only COM: the shell's Copy/Cut/Copy as path call
                // `OleSetClipboard`, which fails without it (E2E shellmenu
                // S13). Never uninitialized: the thread lasts as long as
                // the app.
                let _ = unsafe { OleInitialize(None) };
                let mut msg = MSG::default();
                // Makes the thread's message queue before its id is used.
                let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
                let helper = match helper_window() {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = id_tx.send(Err(e.message()));
                        return;
                    }
                };
                let _ = id_tx.send(Ok(unsafe { GetCurrentThreadId() }));
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                    if msg.message == WM_REQUEST {
                        while let Ok(req) = rx.try_recv() {
                            let out = show(helper, &req);
                            (req.done)(out);
                        }
                        continue;
                    }
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let id = id_rx.recv().map_err(|e| e.to_string())??;
        Ok(MenuThread { tx, id })
    }

    /// An invisible window that owns the menu (it must be the foreground
    /// window while the menu is up, as for tray icon menus).
    fn helper_window() -> windows::core::Result<HWND> {
        let instance = unsafe { GetModuleHandleW(None) }?;
        let class = w!("RustPaneShellMenu");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(helper_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        if unsafe { RegisterClassW(&wc) } == 0 {
            return Err(windows::core::Error::from_thread());
        }
        unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )
        }
    }

    /// Absolute item id lists, freed on drop.
    struct Pidls(Vec<*mut ITEMIDLIST>);

    impl Drop for Pidls {
        fn drop(&mut self) {
            for p in &self.0 {
                unsafe { CoTaskMemFree(Some(*p as *const _)) };
            }
        }
    }

    /// The menu's owner-drawn submenus ("Open with", "Send to") are drawn
    /// by the shell: it needs these window messages while the menu is up.
    struct Handler {
        menu3: Option<IContextMenu3>,
        menu2: Option<IContextMenu2>,
    }

    /// Window procedure of the helper window (menu thread only).
    unsafe extern "system" fn helper_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if matches!(
            msg,
            WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
        ) {
            // `try_borrow`: never panic inside a window procedure.
            let handled = CURRENT.with(|c| {
                let current = c.try_borrow().ok()?;
                let handler = current.as_ref()?;
                if let Some(m3) = &handler.menu3 {
                    let mut result = LRESULT(0);
                    unsafe { m3.HandleMenuMsg2(msg, wparam, lparam, Some(&mut result)) }
                        .ok()
                        .map(|_| result)
                } else if let Some(m2) = &handler.menu2 {
                    if msg == WM_MENUCHAR {
                        return None;
                    }
                    unsafe { m2.HandleMenuMsg(msg, wparam, lparam) }
                        .ok()
                        // INITMENUPOPUP: 0; DRAWITEM/MEASUREITEM: TRUE.
                        .map(|_| LRESULT((msg != WM_INITMENUPOPUP) as isize))
                } else {
                    None
                }
            });
            if let Some(result) = handled {
                return result;
            }
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn err(e: windows::core::Error) -> io::Error {
        io::Error::other(e.message())
    }

    /// Shows the menu (on the menu thread), owned by `helper`, at `at` in
    /// the client area of the app window `owner`, and runs the choice.
    /// The app window gets the foreground back afterwards.
    fn show(helper: HWND, req: &Request) -> io::Result<Picked> {
        if matches!(&req.target, ShellTarget::Items(p) if p.is_empty()) {
            return Ok(Picked::Nothing);
        }
        let owner = HWND(req.owner as *mut _);
        let picked = menu_for(helper, owner, req);
        // Back to the app (a dialog the command opened comes up on top).
        let _ = unsafe { SetForegroundWindow(owner) };
        picked
    }

    /// The drag source: goes on while the left button is down, `Esc`
    /// cancels, the shell draws the cursors.
    #[implement(IDropSource)]
    struct Source;

    impl IDropSource_Impl for Source_Impl {
        fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
            if escape.as_bool() {
                DRAGDROP_S_CANCEL
            } else if (keys & MK_LBUTTON).0 == 0 {
                DRAGDROP_S_DROP
            } else {
                S_OK
            }
        }

        fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    /// The shell's data object for `paths`, whose id lists are `pidls`. As
    /// for the menu: one folder's own object, else a shell item array of
    /// whole id lists (a search result list).
    fn data_object(owner: HWND, paths: &[PathBuf], pidls: &Pidls) -> io::Result<IDataObject> {
        if same_folder(paths) {
            let folder: IShellFolder = unsafe { SHBindToParent(pidls.0[0], None) }.map_err(err)?;
            let children: Vec<*const ITEMIDLIST> = pidls
                .0
                .iter()
                .map(|p| unsafe { ILFindLastID(*p) } as *const _)
                .collect();
            unsafe { folder.GetUIObjectOf(owner, &children, None) }.map_err(err)
        } else {
            let full: Vec<*const ITEMIDLIST> = pidls.0.iter().map(|p| *p as *const _).collect();
            unsafe { SHCreateShellItemArrayFromIDLists(&full) }
                .and_then(|a| unsafe { a.BindToHandler(None, &BHID_DataObject) })
                .map_err(err)
        }
    }

    /// See [`super::drag_out`].
    pub fn drag_out(owner: isize, paths: &[PathBuf]) -> io::Result<DragOut> {
        let owner = HWND(owner as *mut _);
        let mut pidls = Pidls(Vec::with_capacity(paths.len()));
        for p in paths {
            pidls.0.push(parse(p)?);
        }
        if pidls.0.is_empty() {
            return Ok(DragOut::Cancelled);
        }
        let data = data_object(owner, paths, &pidls)?;
        // Offer the target to work on its own thread (async drop). Known
        // limit: Explorer's overwrite question still holds the app until
        // answered (E2E dragdrop retest 3 R2; user: leave it, 2026-12-21).
        if let Ok(async_op) = data.cast::<IDataObjectAsyncCapability>() {
            let _ = unsafe { async_op.SetAsyncMode(true) };
        }
        let source: IDropSource = Source.into();
        let mut effect = DROPEFFECT_NONE;
        let allowed = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
        let hr = unsafe { DoDragDrop(&data, &source, allowed, &mut effect) };
        // The drag's own loop took the button release: winit still holds
        // the button down (and the mouse captured) until it sees one.
        release_button(owner);
        drop(data);
        drop(pidls);
        // A drop, whatever the effect: Explorer's own move on one volume
        // (and an async one) reports `DROPEFFECT_NONE` (E2E retest 2 R1).
        Ok(if hr == DRAGDROP_S_DROP {
            DragOut::Dropped
        } else {
            DragOut::Cancelled
        })
    }

    /// See [`super::cursor_in`].
    pub fn cursor_in(owner: isize) -> Option<(i32, i32)> {
        let mut pt = POINT::default();
        unsafe { GetCursorPos(&mut pt) }.ok()?;
        unsafe { ScreenToClient(HWND(owner as *mut _), &mut pt) }
            .as_bool()
            .then_some((pt.x, pt.y))
    }

    /// Posts `WM_LBUTTONUP` at the cursor (client coordinates, maybe
    /// outside the window).
    fn release_button(owner: HWND) {
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err()
            || !unsafe { ScreenToClient(owner, &mut pt) }.as_bool()
        {
            pt = POINT::default();
        }
        let lparam = LPARAM((((pt.y as u16 as u32) << 16) | pt.x as u16 as u32) as isize);
        let _ = unsafe { PostMessageW(Some(owner), WM_LBUTTONUP, WPARAM(0), lparam) };
    }

    /// See [`super::nudge_pointer`].
    pub fn nudge_pointer(owner: isize) {
        let owner = HWND(owner as *mut _);
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() || unsafe { WindowFromPoint(pt) } != owner {
            return;
        }
        if !unsafe { ScreenToClient(owner, &mut pt) }.as_bool() {
            return;
        }
        let mut client = RECT::default();
        if unsafe { GetClientRect(owner, &mut client) }.is_err()
            || pt.x < client.left
            || pt.y < client.top
            || pt.x >= client.right
            || pt.y >= client.bottom
        {
            return;
        }
        // MAKELPARAM: x low word, y high word (16-bit each, signed).
        let lparam =
            |x: i32, y: i32| LPARAM((((y as u16 as u32) << 16) | x as u16 as u32) as isize);
        let off = if pt.x > 0 { pt.x - 1 } else { pt.x + 1 };
        for x in [off, pt.x] {
            let _ = unsafe { PostMessageW(Some(owner), WM_MOUSEMOVE, WPARAM(0), lparam(x, pt.y)) };
        }
    }

    fn parse(path: &Path) -> io::Result<*mut ITEMIDLIST> {
        let mut pidl = std::ptr::null_mut();
        unsafe { SHParseDisplayName(PCWSTR(wide(path).as_ptr()), None, &mut pidl, 0, None) }
            .map_err(err)?;
        Ok(pidl)
    }

    /// The shell's menu object for `target`. The id lists are returned
    /// with it: they must live until the menu is done.
    fn shell_object(helper: HWND, target: &ShellTarget) -> io::Result<(IContextMenu, Pidls)> {
        match target {
            ShellTarget::Background(folder) => {
                let pidls = Pidls(vec![parse(folder)?]);
                let desktop = unsafe { SHGetDesktopFolder() }.map_err(err)?;
                // The desktop's own id list is empty: nothing to bind to.
                let shell_folder: IShellFolder = if unsafe { (*pidls.0[0]).mkid.cb } == 0 {
                    desktop
                } else {
                    unsafe { desktop.BindToObject(pidls.0[0], None) }.map_err(err)?
                };
                // Explorer's own background menu (new, paste, properties,
                // extensions), as file managers built on the shell get it.
                let menu = unsafe { shell_folder.CreateViewObject(helper) }.map_err(err)?;
                Ok((menu, pidls))
            }
            ShellTarget::Items(paths) => {
                let mut pidls = Pidls(Vec::with_capacity(paths.len()));
                for p in paths {
                    pidls.0.push(parse(p)?);
                }
                let menu = if same_folder(paths) {
                    let folder: IShellFolder =
                        unsafe { SHBindToParent(pidls.0[0], None) }.map_err(err)?;
                    let children: Vec<*const ITEMIDLIST> = pidls
                        .0
                        .iter()
                        .map(|p| unsafe { ILFindLastID(*p) } as *const _)
                        .collect();
                    unsafe { folder.GetUIObjectOf(helper, &children, None) }.map_err(err)?
                } else {
                    // Several folders (a search result list): a shell item
                    // array of the whole id lists, as Explorer's search
                    // results; failing that, the desktop folder, which
                    // takes whole id lists as its children.
                    let full: Vec<*const ITEMIDLIST> =
                        pidls.0.iter().map(|p| *p as *const _).collect();
                    let by_array = unsafe { SHCreateShellItemArrayFromIDLists(&full) }
                        .and_then(|a| unsafe { a.BindToHandler(None, &BHID_SFUIObject) });
                    match by_array {
                        Ok(menu) => menu,
                        Err(_) => {
                            let desktop = unsafe { SHGetDesktopFolder() }.map_err(err)?;
                            unsafe { desktop.GetUIObjectOf(helper, &full, None) }.map_err(err)?
                        }
                    }
                };
                Ok((menu, pidls))
            }
        }
    }

    /// Puts the app's lines at the top of `hmenu`, then a separator.
    fn add_extras(hmenu: HMENU, extras: &[Extra]) -> io::Result<()> {
        if extras.is_empty() {
            return Ok(());
        }
        for (i, e) in extras.iter().enumerate() {
            insert_extra(hmenu, i as u32, e)?;
        }
        unsafe {
            InsertMenuW(
                hmenu,
                extras.len() as u32,
                MF_BYPOSITION | MF_SEPARATOR,
                0,
                PCWSTR::null(),
            )
        }
        .map_err(err)
    }

    fn insert_extra(hmenu: HMENU, at: u32, e: &Extra) -> io::Result<()> {
        let text = |s: &str| -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() };
        match e {
            Extra::Item {
                id,
                label,
                keys,
                checked,
            } => {
                // A tab puts the keys in the menu's right column.
                let shown = if keys.is_empty() {
                    text(label)
                } else {
                    text(&format!("{label}\t{keys}"))
                };
                let mut flags = MF_BYPOSITION | MF_STRING;
                if *checked {
                    flags |= MF_CHECKED;
                }
                let id = (EXTRA_FIRST + u32::from(*id)) as usize;
                unsafe { InsertMenuW(hmenu, at, flags, id, PCWSTR(shown.as_ptr())) }.map_err(err)
            }
            Extra::Sub { label, items } => {
                let sub = unsafe { CreatePopupMenu() }.map_err(err)?;
                let filled = items
                    .iter()
                    .enumerate()
                    .try_for_each(|(i, it)| insert_extra(sub, i as u32, it));
                let shown = text(label);
                let added = filled.and_then(|()| {
                    unsafe {
                        InsertMenuW(
                            hmenu,
                            at,
                            MF_BYPOSITION | MF_POPUP | MF_STRING,
                            sub.0 as usize,
                            PCWSTR(shown.as_ptr()),
                        )
                    }
                    .map_err(err)
                });
                if added.is_err() {
                    // Not attached: the parent's `DestroyMenu` misses it.
                    let _ = unsafe { DestroyMenu(sub) };
                }
                added
            }
            Extra::Separator => {
                unsafe { InsertMenuW(hmenu, at, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null()) }
                    .map_err(err)
            }
        }
    }

    /// Runs the menu's command `offset` in the folder `dir`.
    fn invoke(
        menu: &IContextMenu,
        helper: HWND,
        offset: usize,
        dir: Option<&Path>,
        pt: POINT,
    ) -> io::Result<()> {
        let dir: Option<Vec<u16>> =
            dir.map(|d| d.as_os_str().encode_wide().chain(Some(0)).collect());
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
            // Dialogs of the command (delete confirmation) belong to
            // the menu thread, not the app's window.
            hwnd: helper,
            // MAKEINTRESOURCE: the command offset as a pointer.
            lpVerb: PCSTR(offset as *const u8),
            lpVerbW: PCWSTR(offset as *const u16),
            lpDirectoryW: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            nShow: SW_SHOWNORMAL.0,
            ptInvoke: pt,
            ..Default::default()
        };
        // SAFETY: `info` and the folder text it points to live through the
        // call.
        unsafe { menu.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO) }.map_err(err)
    }

    /// The command's language-independent name ("open"), in lower case;
    /// empty when it has none.
    fn verb_of(menu: &IContextMenu, offset: usize) -> String {
        // MAX_PATH: some handlers ignore the size they are given.
        let mut verb = [0u16; 260];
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
            String::from_utf16_lossy(&verb[..end]).to_ascii_lowercase()
        } else {
            String::new()
        }
    }

    /// Runs the picked command `offset` of the menu for `target` (its id
    /// lists: `pidls`), except the ones the app does: "rename" (it needs
    /// Explorer's view) and "delete" of items of several folders.
    ///
    /// For items of several folders the shell's own open, delete and
    /// properties report success and do nothing (E2E M6, R4, R6), however
    /// the menu is made. Cut, copy and other programs' commands work.
    fn run_choice(
        menu: &IContextMenu,
        helper: HWND,
        offset: usize,
        target: &ShellTarget,
        pidls: &Pidls,
        pt: POINT,
    ) -> io::Result<Picked> {
        let verb = verb_of(menu, offset);
        if verb == "rename" {
            return Ok(Picked::Rename);
        }
        match target {
            ShellTarget::Items(paths) if !same_folder(paths) => match verb.as_str() {
                "open" => {
                    open_each(paths)?;
                    return Ok(Picked::Ran);
                }
                "delete" => return Ok(Picked::Delete),
                "properties" => {
                    let data = data_object(helper, paths, pidls)?;
                    // Returns at once; the window has its own thread.
                    unsafe { SHMultiFileProperties(&data, 0) }.map_err(err)?;
                    return Ok(Picked::Ran);
                }
                _ => {}
            },
            _ => {}
        }
        invoke(menu, helper, offset, work_dir(target), pt)?;
        Ok(Picked::Ran)
    }

    /// Opens every path as `Enter` does, in its own folder; one that fails does not stop the others. The
    /// first error comes back.
    fn open_each(paths: &[PathBuf]) -> io::Result<()> {
        let mut result = Ok(());
        for path in paths {
            result = result.and(crate::platform::open_with_default_app(path));
        }
        result
    }

    fn menu_for(helper: HWND, owner: HWND, req: &Request) -> io::Result<Picked> {
        let (menu, pidls) = shell_object(helper, &req.target)?;
        let hmenu = unsafe { CreatePopupMenu() }.map_err(err)?;
        let picked = (|| {
            // `CMF_CANRENAME`: the shell adds "이름 바꾸기" only with it
            // (E2E D2).
            let mut flags = CMF_NORMAL;
            if matches!(req.target, ShellTarget::Items(_)) {
                flags |= CMF_CANRENAME;
            }
            if req.extended {
                flags |= CMF_EXTENDEDVERBS;
            }
            unsafe { menu.QueryContextMenu(hmenu, 0, FIRST, LAST, flags) }
                .ok()
                .map_err(err)?;
            add_extras(hmenu, &req.extra)?;

            let mut pt = POINT {
                x: req.at.0,
                y: req.at.1,
            };
            let _ = unsafe { ClientToScreen(owner, &mut pt) };

            CURRENT.with(|c| {
                *c.borrow_mut() = Some(Handler {
                    menu3: menu.cast().ok(),
                    menu2: menu.cast().ok(),
                })
            });
            // The owner of a menu must be the foreground window, or the
            // menu does not close when clicking elsewhere.
            let _ = unsafe { SetForegroundWindow(helper) };
            let cmd = unsafe {
                TrackPopupMenuEx(
                    hmenu,
                    (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
                    pt.x,
                    pt.y,
                    helper,
                    None,
                )
            }
            .0 as u32;
            // Documented follow-up of a menu on a background window.
            let _ = unsafe { PostMessageW(Some(helper), WM_NULL, WPARAM(0), LPARAM(0)) };
            CURRENT.with(|c| *c.borrow_mut() = None);
            if cmd >= EXTRA_FIRST {
                return Ok(Picked::Extra((cmd - EXTRA_FIRST) as u16));
            }
            if cmd < FIRST {
                return Ok(Picked::Nothing);
            }
            let offset = (cmd - FIRST) as usize;

            let picked = run_choice(&menu, helper, offset, &req.target, &pidls, pt)?;
            if picked != Picked::Ran {
                return Ok(picked);
            }
            // A Copy/Cut put its data object on the clipboard: render it
            // now so it outlives the app (as Explorer does). Nothing to do
            // (and harmless) when the clipboard is not ours.
            let _ = unsafe { OleFlushClipboard() };
            Ok(Picked::Ran)
        })();
        let _ = unsafe { DestroyMenu(hmenu) };
        // Keep the menu (and the id lists) alive until the command ran.
        drop(menu);
        drop(pidls);
        picked
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::{Duration, Instant};
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetClassNameW, GetMenuItemCount, GetMenuItemID, GetWindowThreadProcessId,
            IsWindowVisible, PM_REMOVE, WM_CLOSE,
        };

        type Job = Box<dyn FnOnce() + Send>;

        /// Runs `test` on the one thread all these tests share, as the app
        /// has one menu thread. Shell menus made on several threads at once
        /// crashed the test process (E2E retest 2, T1).
        fn on_menu_thread(test: impl FnOnce() + Send + 'static) {
            static JOBS: OnceLock<Sender<Job>> = OnceLock::new();
            let jobs = JOBS.get_or_init(|| {
                let (tx, rx) = channel::<Job>();
                std::thread::spawn(move || {
                    unsafe { OleInitialize(None) }.unwrap();
                    loop {
                        match rx.try_recv() {
                            Ok(job) => job(),
                            // Windows of earlier tests may still need it.
                            Err(_) => pump(),
                        }
                    }
                });
                tx
            });
            let (tx, rx) = channel();
            let job = move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test));
                let _ = tx.send(result);
            };
            jobs.send(Box::new(job)).unwrap();
            if let Err(panic) = rx.recv().unwrap() {
                std::panic::resume_unwind(panic);
            }
        }

        /// The shell may need this thread's messages, as in the app.
        fn pump() {
            let mut msg = MSG::default();
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&msg) };
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        /// Picks the command `verb` of the Windows menu for `paths`,
        /// without showing the menu.
        fn pick(verb: &str, paths: Vec<PathBuf>) -> Picked {
            let target = ShellTarget::Items(paths);
            let helper = HWND::default();
            let (menu, pidls) = shell_object(helper, &target).unwrap();
            let hmenu = unsafe { CreatePopupMenu() }.unwrap();
            unsafe { menu.QueryContextMenu(hmenu, 0, FIRST, LAST, CMF_NORMAL) }
                .ok()
                .unwrap();
            let count = unsafe { GetMenuItemCount(Some(hmenu)) };
            let offset = (0..count)
                .map(|i| unsafe { GetMenuItemID(hmenu, i) })
                .filter(|id| (FIRST..=LAST).contains(id))
                .map(|id| (id - FIRST) as usize)
                .find(|&offset| verb_of(&menu, offset) == verb)
                .unwrap_or_else(|| panic!("no {verb} in the menu"));
            let picked =
                run_choice(&menu, helper, offset, &target, &pidls, POINT::default()).unwrap();
            let _ = unsafe { DestroyMenu(hmenu) };
            picked
        }

        /// Runs "열기" of the Windows menu for a batch file in each of
        /// `folders`. Each one's relative path must land in its own folder.
        fn open_from_menu(folders: &[&str]) {
            let dir = tempfile::tempdir().unwrap();
            let folders: Vec<_> = folders.iter().map(|f| dir.path().join(f)).collect();
            let mut bats = Vec::new();
            for folder in &folders {
                std::fs::create_dir(folder).unwrap();
                let bat = folder.join("probe.bat");
                std::fs::write(&bat, "@echo off\r\necho ok> marker.txt\r\n").unwrap();
                bats.push(bat);
            }

            assert_eq!(pick("open", bats), Picked::Ran);

            let done = || folders.iter().all(|f| f.join("marker.txt").exists());
            let start = Instant::now();
            while !done() && start.elapsed() < Duration::from_secs(10) {
                pump();
            }
            assert!(done());
        }

        #[test]
        fn menu_command_starts_in_the_items_folder() {
            on_menu_thread(|| open_from_menu(&["한글 폴더 (1) &x"]));
        }

        #[test]
        fn menu_opens_items_of_several_folders() {
            on_menu_thread(|| open_from_menu(&["one", "한글 둘"]));
        }

        /// A file in each of two folders.
        fn two_folders(dir: &Path) -> Vec<PathBuf> {
            ["one", "한글 둘"]
                .map(|name| {
                    std::fs::create_dir(dir.join(name)).unwrap();
                    let file = dir.join(name).join("a.txt");
                    std::fs::write(&file, "x").unwrap();
                    file
                })
                .into()
        }

        #[test]
        fn delete_of_several_folders_is_left_to_the_app() {
            on_menu_thread(|| {
                let dir = tempfile::tempdir().unwrap();
                let files = two_folders(dir.path());
                assert_eq!(pick("delete", files.clone()), Picked::Delete);
                assert!(files.iter().all(|f| f.exists()));
            });
        }

        /// Closes this process's visible dialogs; `lparam` counts them.
        unsafe extern "system" fn close_dialog(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            let mut class = [0u16; 32];
            let n = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
            if pid == std::process::id()
                && unsafe { IsWindowVisible(hwnd) }.as_bool()
                && String::from_utf16_lossy(&class[..n]) == "#32770"
            {
                unsafe { *(lparam.0 as *mut u32) += 1 };
                let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            true.into()
        }

        #[test]
        fn properties_of_several_folders_open_a_window() {
            on_menu_thread(|| {
                let dir = tempfile::tempdir().unwrap();
                assert_eq!(pick("properties", two_folders(dir.path())), Picked::Ran);
                let mut seen = 0u32;
                let start = Instant::now();
                while seen == 0 && start.elapsed() < Duration::from_secs(10) {
                    pump();
                    let count = LPARAM(&mut seen as *mut u32 as isize);
                    let _ = unsafe { EnumWindows(Some(close_dialog), count) };
                }
                assert!(seen > 0);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_commands_start_in_the_folder() {
        let items = |paths: &[&str]| ShellTarget::Items(paths.iter().map(PathBuf::from).collect());
        let folder = Path::new("/x/한글 a");
        assert_eq!(work_dir(&items(&["/x/한글 a/b.bat"])), Some(folder));
        // Several folders: the first item's.
        assert_eq!(
            work_dir(&items(&["/x/한글 a/b.bat", "/y/c.bat"])),
            Some(folder)
        );
        assert_eq!(
            work_dir(&ShellTarget::Background(folder.into())),
            Some(folder)
        );
        // A volume root has no folder around it.
        assert_eq!(work_dir(&items(&["/"])), None);
        assert_eq!(work_dir(&items(&["b.bat"])), None);
        assert_eq!(work_dir(&items(&[])), None);
    }

    #[test]
    fn shortcut_names() {
        assert!(is_shortcut_name(Path::new("C:/x/Docs.lnk")));
        assert!(is_shortcut_name(Path::new("Docs.LNK")));
        assert!(!is_shortcut_name(Path::new("lnk")));
        assert!(!is_shortcut_name(Path::new("a.lnk.txt")));
        assert!(!is_shortcut_name(Path::new("a.url")));
    }

    /// A file that only looks like a shortcut is not a folder link (on
    /// Windows the shell cannot read it; elsewhere there are none).
    #[test]
    fn broken_shortcut_is_not_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("fake.lnk");
        std::fs::write(&fake, b"not a shell link").unwrap();
        assert_eq!(shortcut_folder(&fake), None);
        assert_eq!(shortcut_folder(&dir.path().join("missing.lnk")), None);
        assert_eq!(shortcut_folder(dir.path()), None, "not a .lnk name");
    }

    /// Real shortcuts made with the shell: one to a folder (with a Korean
    /// name) gives the folder, one to a file gives `None`.
    #[cfg(windows)]
    #[test]
    fn real_shortcuts() {
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            IPersistFile,
        };
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        use windows::core::{HSTRING, Interface};

        fn make(target: &Path, link: &Path) {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let sl: IShellLinkW =
                    CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
                sl.SetPath(&HSTRING::from(target.as_os_str())).unwrap();
                let file: IPersistFile = sl.cast().unwrap();
                file.Save(&HSTRING::from(link.as_os_str()), true).unwrap();
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("대상 폴더");
        std::fs::create_dir(&folder).unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let to_folder = dir.path().join("폴더.lnk");
        let to_file = dir.path().join("file.lnk");
        make(&folder, &to_folder);
        make(&file, &to_file);
        let got = shortcut_folder(&to_folder).expect("folder shortcut");
        assert!(crate::platform::same_entry(&got, &folder), "{got:?}");
        assert_eq!(shortcut_folder(&to_file), None);
    }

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
