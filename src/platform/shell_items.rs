//! Files that have no path (Windows): a camera or phone on USB (MTP/PTP),
//! the inside of a zip opened in Explorer. Explorer names them with item
//! ID lists on the clipboard (`Shell IDList Array`), and the shell reads
//! them as streams. [`ShellItems`] holds those ID lists as plain bytes, so
//! a job can wait in the queue while the clipboard moves on.
//!
//! The copy itself is [`crate::filesystem::ops::receive`]. macOS and
//! Linux: there never are any.

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// Absolute item ID lists, one per copied file or folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellItems(Vec<Vec<u8>>);

/// What is known of an item without reading it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ItemInfo {
    pub is_dir: bool,
    /// `None`: a folder, or the device does not tell.
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

/// A file or folder that is read through its provider, not by a path.
pub trait Item {
    /// The name to give the copy. Comes from the device: check it.
    fn name(&self) -> io::Result<OsString>;
    /// Where it is, for people (`내 PC\X-T5\...`). Not a path to open.
    fn shown_path(&self) -> PathBuf;
    fn info(&self) -> ItemInfo;
    /// What is in a folder.
    fn children(&self) -> io::Result<Vec<Box<dyn Item>>>;
    fn open(&self) -> io::Result<Box<dyn Read>>;
}

impl ShellItems {
    /// From the bytes of a `Shell IDList Array` (`CIDA`): a count, then
    /// that many offsets and one more, the first to the parent folder's ID
    /// list, the others to the items' own below it. `None` when broken or
    /// without items.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        let word = |i: usize| -> Option<usize> {
            let b = bytes.get(i * 4..i * 4 + 4)?;
            Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
        };
        let id_at = |i: usize| id_list(bytes.get(word(i)?..)?);
        let count = word(0)?;
        // Each item has an offset: no more than fit (a broken count).
        if count == 0 || count > bytes.len() / 4 {
            return None;
        }
        let parent = id_at(1)?;
        (2..count + 2)
            .map(|i| Some(join(parent, id_at(i)?)))
            .collect::<Option<Vec<_>>>()
            .map(Self)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The ID list at the start of `bytes`, with its two closing zero bytes:
/// each part starts with its own length (u16), a length of 0 ends it.
fn id_list(bytes: &[u8]) -> Option<&[u8]> {
    let mut at = 0;
    loop {
        let len = bytes.get(at..at + 2)?;
        match usize::from(u16::from_le_bytes([len[0], len[1]])) {
            0 => return Some(&bytes[..at + 2]),
            1 => return None, // Shorter than its own length field.
            n => at += n,
        }
    }
}

/// ID list `child` below `parent`, both closed with two zero bytes.
fn join(parent: &[u8], child: &[u8]) -> Vec<u8> {
    let mut id = parent[..parent.len() - 2].to_vec();
    id.extend_from_slice(child);
    id
}

/// A Windows `FILETIME` (100 ns units since 1601). `None` for 0 (not set)
/// and times before 1970.
#[cfg_attr(not(windows), allow(dead_code))]
fn from_filetime(ticks: u64) -> Option<SystemTime> {
    const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
    let since = ticks.checked_sub(UNIX_EPOCH_TICKS)?;
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(since / 10_000_000))?
        .checked_add(Duration::from_nanos(since % 10_000_000 * 100))
}

/// Runs `job` with the items opened, in order; one that is gone (camera
/// unplugged) is an error. Blocks on the device: off the UI thread.
#[cfg(windows)]
pub fn with_items<R>(
    items: &ShellItems,
    job: impl FnOnce(Vec<io::Result<Box<dyn Item>>>) -> R,
) -> R {
    win::with_items(items, job)
}

#[cfg(not(windows))]
pub fn with_items<R>(
    _items: &ShellItems,
    job: impl FnOnce(Vec<io::Result<Box<dyn Item>>>) -> R,
) -> R {
    job(Vec::new())
}

#[cfg(windows)]
mod win {
    use std::ffi::OsString;
    use std::io::{self, Read};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::time::SystemTime;

    use windows::Win32::Devices::PortableDevices::WPD_OBJECT_ORIGINAL_FILE_NAME;
    use windows::Win32::Foundation::{HWND, PROPERTYKEY};
    use windows::Win32::Storage::EnhancedStorage::{
        PKEY_DateCreated, PKEY_DateModified, PKEY_FileName, PKEY_Size,
    };
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize, IStream,
    };
    use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_STREAM};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_SFObject, BHID_Stream, IShellFolder, IShellItem2, SHCONTF_FOLDERS,
        SHCONTF_INCLUDEHIDDEN, SHCONTF_INCLUDESUPERHIDDEN, SHCONTF_NONFOLDERS,
        SHCreateItemFromIDList, SIGDN, SIGDN_DESKTOPABSOLUTEEDITING, SIGDN_NORMALDISPLAY,
    };
    use windows::core::PWSTR;

    use super::{Item, ItemInfo, ShellItems, from_filetime, join};

    /// COM on this thread until dropped. The queue's thread waits without
    /// a message loop between jobs, which an apartment must not.
    struct Com(bool);

    impl Com {
        fn new() -> Self {
            Com(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
        }
    }

    impl Drop for Com {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    pub fn with_items<R>(
        items: &ShellItems,
        job: impl FnOnce(Vec<io::Result<Box<dyn Item>>>) -> R,
    ) -> R {
        // Dropped last, after every object made here.
        let _com = Com::new();
        job(items
            .0
            .iter()
            .map(|id| ShellItem::new(id.clone()))
            .collect())
    }

    /// A Win32 code inside a COM error keeps its meaning (no permission,
    /// file in use); others only have their text.
    fn err(e: windows::core::Error) -> io::Error {
        let code = e.code().0 as u32;
        if code >> 16 == 0x8007 {
            io::Error::from_raw_os_error((code & 0xffff) as i32)
        } else {
            io::Error::other(e.to_string())
        }
    }

    /// Text the shell allocated, freed here; `None` when empty.
    fn text(s: windows::core::Result<PWSTR>) -> Option<OsString> {
        let s = s.ok().filter(|s| !s.is_null())?;
        let text = OsString::from_wide(unsafe { s.as_wide() });
        unsafe { CoTaskMemFree(Some(s.0 as *const _)) };
        (!text.is_empty()).then_some(text)
    }

    struct ShellItem {
        /// Its absolute ID list.
        id: Vec<u8>,
        item: IShellItem2,
    }

    impl ShellItem {
        #[allow(clippy::new_ret_no_self)]
        fn new(id: Vec<u8>) -> io::Result<Box<dyn Item>> {
            // The list was checked to be closed (`id_list`); `ITEMIDLIST`
            // has no alignment.
            let item =
                unsafe { SHCreateItemFromIDList(id.as_ptr() as *const ITEMIDLIST) }.map_err(err)?;
            Ok(Box::new(ShellItem { id, item }))
        }

        fn property(&self, key: &PROPERTYKEY) -> Option<OsString> {
            text(unsafe { self.item.GetString(key) })
        }

        fn time(&self, key: &PROPERTYKEY) -> Option<SystemTime> {
            let t = unsafe { self.item.GetFileTime(key) }.ok()?;
            from_filetime(u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime))
        }

        fn display(&self, form: SIGDN) -> Option<OsString> {
            text(unsafe { self.item.GetDisplayName(form) })
        }
    }

    impl Item for ShellItem {
        /// The display name is last: Explorer's "hide extensions" setting
        /// cuts it. (A device's parsing name is an object number.)
        fn name(&self) -> io::Result<OsString> {
            self.property(&PKEY_FileName)
                .or_else(|| self.property(&WPD_OBJECT_ORIGINAL_FILE_NAME))
                .or_else(|| self.display(SIGDN_NORMALDISPLAY))
                .ok_or_else(|| io::Error::other("no name"))
        }

        fn shown_path(&self) -> PathBuf {
            self.display(SIGDN_DESKTOPABSOLUTEEDITING)
                .unwrap_or_default()
                .into()
        }

        fn info(&self) -> ItemInfo {
            let flags =
                unsafe { self.item.GetAttributes(SFGAO_FOLDER | SFGAO_STREAM) }.unwrap_or_default();
            // A zip is both; it is copied as the file it is.
            let is_dir = flags.contains(SFGAO_FOLDER) && !flags.contains(SFGAO_STREAM);
            let size = unsafe { self.item.GetUInt64(&PKEY_Size) }.ok();
            ItemInfo {
                is_dir,
                size: size.filter(|_| !is_dir),
                // A camera gives only the time the photo was taken, as
                // "created" (X-T5, E2E D3 and D7).
                modified: self
                    .time(&PKEY_DateModified)
                    .or_else(|| self.time(&PKEY_DateCreated)),
            }
        }

        fn children(&self) -> io::Result<Vec<Box<dyn Item>>> {
            // Not `BHID_EnumItems`: that leaves hidden items out silently.
            let folder: IShellFolder =
                unsafe { self.item.BindToHandler(None, &BHID_SFObject) }.map_err(err)?;
            let all = SHCONTF_FOLDERS.0
                | SHCONTF_NONFOLDERS.0
                | SHCONTF_INCLUDEHIDDEN.0
                | SHCONTF_INCLUDESUPERHIDDEN.0;
            let mut ids = None;
            // No window: the shell asks nothing (a password, a disk).
            unsafe { folder.EnumObjects(HWND::default(), all as u32, &mut ids) }
                .ok()
                .map_err(err)?;
            let mut out = Vec::new();
            // No list at all (`S_FALSE`): empty.
            let Some(ids) = ids else {
                return Ok(out);
            };
            loop {
                let mut next = [std::ptr::null_mut::<ITEMIDLIST>()];
                unsafe { ids.Next(&mut next, None) }.ok().map_err(err)?;
                if next[0].is_null() {
                    return Ok(out);
                }
                let child = unsafe { bytes_of(next[0]) };
                unsafe { CoTaskMemFree(Some(next[0] as *const _)) };
                out.push(ShellItem::new(join(&self.id, &child))?);
            }
        }

        fn open(&self) -> io::Result<Box<dyn Read>> {
            let stream: IStream =
                unsafe { self.item.BindToHandler(None, &BHID_Stream) }.map_err(err)?;
            Ok(Box::new(Stream(stream)))
        }
    }

    /// The bytes of the shell's ID list at `id`, with the closing zeros.
    ///
    /// # Safety
    /// `id` points to a whole, closed ID list.
    unsafe fn bytes_of(id: *const ITEMIDLIST) -> Vec<u8> {
        let start = id as *const u8;
        let mut len = 0;
        loop {
            match unsafe { (start.add(len) as *const u16).read_unaligned() } {
                0 => return unsafe { std::slice::from_raw_parts(start, len + 2) }.to_vec(),
                n => len += usize::from(n),
            }
        }
    }

    struct Stream(IStream);

    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let want = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            let mut got = 0;
            unsafe {
                self.0
                    .Read(buf.as_mut_ptr() as *mut _, want, Some(&mut got))
            }
            .ok()
            .map_err(err)?;
            Ok(got as usize)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// An ID list of `parts`, closed.
    fn id(parts: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for p in parts {
            out.extend_from_slice(&(p.len() as u16 + 2).to_le_bytes());
            out.extend_from_slice(p);
        }
        out.extend_from_slice(&[0, 0]);
        out
    }

    /// `Shell IDList Array` bytes as Explorer makes them.
    pub(crate) fn cida(parent: &[u8], items: &[Vec<u8>]) -> Vec<u8> {
        let mut at = 4 + 4 * (items.len() + 1);
        let mut head = (items.len() as u32).to_le_bytes().to_vec();
        let mut body = Vec::new();
        for list in std::iter::once(parent).chain(items.iter().map(Vec::as_slice)) {
            head.extend_from_slice(&(at as u32).to_le_bytes());
            at += list.len();
            body.extend_from_slice(list);
        }
        head.extend(body);
        head
    }

    #[test]
    fn items_get_their_parents_id() {
        let bytes = cida(
            &id(&[b"pc", b"camera"]),
            &[id(&[b"a.jpg"]), id(&[b"sub", b"b"])],
        );
        let items = ShellItems::decode(&bytes).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(
            items.0,
            [
                id(&[b"pc", b"camera", b"a.jpg"]),
                id(&[b"pc", b"camera", b"sub", b"b"])
            ]
        );
        // Below the desktop (an empty parent), and memory rounded up.
        let mut bytes = cida(&id(&[]), &[id(&[b"x"])]);
        bytes.extend_from_slice(&[0xff; 7]);
        assert_eq!(ShellItems::decode(&bytes).unwrap().0, [id(&[b"x"])]);
    }

    #[test]
    fn broken_lists_are_refused() {
        let good = cida(&id(&[b"pc"]), &[id(&[b"a"])]);
        for len in 0..good.len() {
            assert_eq!(ShellItems::decode(&good[..len]), None, "cut at {len}");
        }
        assert_eq!(ShellItems::decode(&cida(&id(&[]), &[])), None, "no items");
        let mut many = good.clone();
        many[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(ShellItems::decode(&many), None, "count");
        let mut far = good.clone();
        far[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(ShellItems::decode(&far), None, "offset");
        let mut one = good;
        let last = one.len() - 5;
        one[last..last + 2].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(ShellItems::decode(&one), None, "part of length 1");
    }

    #[test]
    fn filetimes() {
        let unix = 116_444_736_000_000_000;
        assert_eq!(from_filetime(unix), Some(SystemTime::UNIX_EPOCH));
        assert_eq!(
            from_filetime(unix + 15_000_000),
            Some(SystemTime::UNIX_EPOCH + Duration::from_millis(1500))
        );
        assert_eq!(from_filetime(0), None, "not set");
        assert_eq!(from_filetime(unix - 1), None);
    }

    /// The real shell: a zip's inside has no path either, so it stands in
    /// for a camera. Names, sizes, sub folders and bytes come through.
    #[cfg(windows)]
    #[test]
    fn reads_the_inside_of_a_zip() {
        use std::fs;
        use windows::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree,
        };
        use windows::Win32::UI::Shell::{ILGetSize, SHParseDisplayName};
        use windows::core::HSTRING;

        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("DCIM");
        fs::create_dir_all(src.join("105_FUJI")).unwrap();
        // More than one read, and not all the same.
        let photo: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(src.join("105_FUJI").join("DSCF0001.JPG"), &photo).unwrap();
        fs::write(src.join("한글 이름.txt"), "안녕").unwrap();
        let zip = dir.path().join("card.zip");
        let made = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command"])
            .arg(format!(
                "Compress-Archive -LiteralPath '{}' -DestinationPath '{}'",
                src.display(),
                zip.display()
            ))
            .status()
            .unwrap();
        assert!(made.success());

        // As Explorer puts it on the clipboard: the zip, and DCIM below it.
        let parse = |path: &std::path::Path| unsafe {
            let mut id = std::ptr::null_mut();
            SHParseDisplayName(&HSTRING::from(path.as_os_str()), None, &mut id, 0, None).unwrap();
            let bytes =
                std::slice::from_raw_parts(id as *const u8, ILGetSize(Some(id)) as usize).to_vec();
            CoTaskMemFree(Some(id as *const _));
            bytes
        };
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let parent = parse(&zip);
        let whole = parse(&zip.join("DCIM"));
        let child = whole[parent.len() - 2..].to_vec();
        let items = ShellItems::decode(&cida(&parent, &[child])).unwrap();

        let dest = dir.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let report = with_items(&items, |roots| {
            let root = roots[0].as_ref().unwrap();
            assert_eq!(root.name().unwrap(), "DCIM");
            assert!(root.info().is_dir);
            assert!(root.shown_path().ends_with("DCIM"));
            crate::filesystem::ops::receive::tests::receive_quietly(roots, &dest)
        });
        assert_eq!(report.failed, []);
        let got = dest.join("DCIM");
        assert!(fs::read(got.join("105_FUJI").join("DSCF0001.JPG")).unwrap() == photo);
        let text = got.join("한글 이름.txt");
        assert_eq!(fs::read_to_string(&text).unwrap(), "안녕");
        // The time too (a zip keeps every other second).
        let time = |p: &std::path::Path| fs::metadata(p).unwrap().modified().unwrap();
        let (a, b) = (time(&src.join("한글 이름.txt")), time(&text));
        let off = a.duration_since(b).unwrap_or_else(|e| e.duration());
        assert!(off < Duration::from_secs(3), "{off:?}");
    }

    /// An item that is gone is an error, not a crash.
    #[cfg(windows)]
    #[test]
    fn unknown_items_fail() {
        let items = ShellItems(vec![id(&[b"no such thing"])]);
        with_items(&items, |roots| {
            // Made from any bytes; it fails when opened or used.
            if let Ok(item) = &roots[0] {
                assert!(item.open().is_err());
            }
        });
    }
}
