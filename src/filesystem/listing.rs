//! Directory listing (read-only).
//!
//! [`list_dir`] blocks on the file system, so the app calls it on a
//! background thread. It never fails because of one bad entry: entries it
//! cannot read are counted in [`Listing::skipped`], and entries whose
//! metadata it cannot read keep their name with unknown size and date.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::platform;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Dir,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Original name from the OS. Use for file access and identity.
    pub name: OsString,
    /// `Dir` also for a symbolic link that points to a directory.
    pub kind: EntryKind,
    pub is_symlink: bool,
    pub hidden: bool,
    /// File size in bytes. `None` for directories and unreadable metadata.
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir
    }

    /// Extension part of a file name, without the dot. Directories and
    /// dotfiles such as `.bashrc` have none.
    pub fn extension(&self) -> Option<&OsStr> {
        if self.is_dir() {
            return None;
        }
        Path::new(&self.name).extension()
    }

    /// File name without the extension. Directories keep the full name.
    /// A relative path name (search results list, `deep\three.rs`) keeps
    /// its folders: only the extension goes.
    pub fn stem(&self) -> Cow<'_, OsStr> {
        let path = Path::new(&self.name);
        if self.is_dir() || path.extension().is_none() {
            return Cow::Borrowed(&self.name);
        }
        match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => {
                Cow::Owned(path.with_extension("").into_os_string())
            }
            _ => Cow::Borrowed(path.file_stem().unwrap_or(&self.name)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub path: PathBuf,
    /// In OS order. Sort with [`crate::filesystem::sort`].
    pub entries: Vec<Entry>,
    /// Entries the OS reported but that could not be read at all.
    pub skipped: usize,
}

/// Reads the entries of directory `path` (not recursive).
///
/// Errors only when the directory itself cannot be opened: not found,
/// permission denied, not a directory, disconnected drive.
pub fn list_dir(path: &Path) -> io::Result<Listing> {
    let mut entries = Vec::new();
    let mut skipped = 0;
    for item in fs::read_dir(path)? {
        match item {
            Ok(dir_entry) => entries.push(read_entry(&dir_entry)),
            Err(_) => skipped += 1,
        }
    }
    Ok(Listing {
        path: path.to_path_buf(),
        entries,
        skipped,
    })
}

/// The entries `names` (paths from `root`, as a search result list keeps
/// them) as they are now; ones gone since are left out. For refreshing a
/// search result list: only the names given, never the folder's others.
pub fn stat_entries(root: &Path, names: &[OsString]) -> Listing {
    let mut entries = Vec::new();
    for rel in names {
        let path = root.join(rel);
        let link_meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            // Cannot look now (permission, network): kept with unknown
            // size and date, as a listing keeps such an entry.
            Err(_) => {
                let own_name = path.file_name().unwrap_or(rel.as_os_str());
                entries.push(Entry {
                    hidden: platform::is_hidden(own_name, None),
                    name: rel.clone(),
                    kind: EntryKind::File,
                    is_symlink: false,
                    size: None,
                    modified: None,
                });
                continue;
            }
        };
        let is_symlink = link_meta.file_type().is_symlink();
        let target_meta = if is_symlink {
            fs::metadata(&path).ok()
        } else {
            None
        };
        let meta = target_meta.as_ref().unwrap_or(&link_meta);
        let kind = if meta.is_dir() {
            EntryKind::Dir
        } else {
            EntryKind::File
        };
        let own_name = path.file_name().unwrap_or(rel.as_os_str());
        entries.push(Entry {
            hidden: platform::is_hidden(own_name, Some(&link_meta)),
            size: (kind == EntryKind::File).then_some(meta.len()),
            modified: meta.modified().ok(),
            name: rel.clone(),
            kind,
            is_symlink,
        });
    }
    Listing {
        path: root.to_path_buf(),
        entries,
        skipped: 0,
    }
}

pub(crate) fn read_entry(dir_entry: &fs::DirEntry) -> Entry {
    let name = dir_entry.file_name();
    // Does not follow symbolic links (lstat on Unix; cheap on Windows,
    // where it comes from the directory enumeration).
    let Ok(link_meta) = dir_entry.metadata() else {
        return Entry {
            hidden: platform::is_hidden(&name, None),
            name,
            kind: EntryKind::File,
            is_symlink: false,
            size: None,
            modified: None,
        };
    };
    let is_symlink = link_meta.file_type().is_symlink();
    // A link shows what it points to; a broken link shows as a file.
    let target_meta = if is_symlink {
        fs::metadata(dir_entry.path()).ok()
    } else {
        None
    };
    let meta = target_meta.as_ref().unwrap_or(&link_meta);
    let kind = if meta.is_dir() {
        EntryKind::Dir
    } else {
        EntryKind::File
    };
    Entry {
        hidden: platform::is_hidden(&name, Some(&link_meta)),
        size: (kind == EntryKind::File).then_some(meta.len()),
        modified: meta.modified().ok(),
        name,
        kind,
        is_symlink,
    }
}

/// `path` if it is an existing directory, else its closest existing
/// ancestor directory. `None` if no ancestor exists (e.g. removed drive).
pub fn nearest_existing_dir(path: &Path) -> Option<PathBuf> {
    path.ancestors().find(|p| p.is_dir()).map(Path::to_path_buf)
}

/// Whether `path` is an existing folder (symlinks followed). Can block on
/// a slow or unreachable drive: call it off the UI thread.
pub fn is_existing_dir(path: &Path) -> bool {
    path.is_dir()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn stat_entries_keeps_paths_and_drops_gone_ones() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("sub/inner")).unwrap();
        fs::write(dir.path().join("sub/a.txt"), b"abc").unwrap();
        let names: Vec<OsString> = ["sub/a.txt", "sub/inner", "sub/gone.txt"]
            .iter()
            .map(|n| Path::new(n).iter().collect::<PathBuf>().into_os_string())
            .collect();
        let got = stat_entries(dir.path(), &names);
        assert_eq!(got.path, dir.path());
        assert_eq!(got.entries.len(), 2);
        assert_eq!(got.entries[0].name, names[0]);
        assert_eq!(got.entries[0].size, Some(3));
        assert!(got.entries[1].is_dir());
        // Extension of the last part only.
        assert_eq!(got.entries[0].extension(), Some(OsStr::new("txt")));
        // A name outside the root (a moved result) is the whole path.
        let other = TempDir::new().unwrap();
        let moved = other.path().join("moved.txt");
        fs::write(&moved, b"1").unwrap();
        let name = moved.into_os_string();
        let got = stat_entries(dir.path(), std::slice::from_ref(&name));
        assert_eq!(got.entries[0].name, name);
        assert_eq!(got.entries[0].size, Some(1));
    }

    #[test]
    fn existing_dir_check() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("f");
        fs::write(&file, b"").unwrap();
        assert!(is_existing_dir(dir.path()));
        assert!(!is_existing_dir(&file));
        assert!(!is_existing_dir(&dir.path().join("gone")));
    }

    fn find<'a>(listing: &'a Listing, name: &str) -> &'a Entry {
        listing
            .entries
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("{name} not listed"))
    }

    #[test]
    fn lists_files_and_dirs() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a.txt"), b"hello").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();

        let listing = list_dir(dir.path()).unwrap();

        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.skipped, 0);
        let file = find(&listing, "a.txt");
        assert_eq!(file.kind, EntryKind::File);
        assert_eq!(file.size, Some(5));
        assert!(file.modified.is_some());
        let sub = find(&listing, "sub");
        assert_eq!(sub.kind, EntryKind::Dir);
        assert_eq!(sub.size, None);
    }

    #[test]
    fn empty_dir_lists_nothing() {
        let dir = TempDir::new().unwrap();
        let listing = list_dir(dir.path()).unwrap();
        assert!(listing.entries.is_empty());
        assert_eq!(listing.path, dir.path());
    }

    #[test]
    fn empty_file_has_zero_size() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("empty"), b"").unwrap();
        assert_eq!(find(&list_dir(dir.path()).unwrap(), "empty").size, Some(0));
    }

    #[test]
    fn keeps_unicode_and_special_names() {
        let dir = TempDir::new().unwrap();
        let names = ["바나나.txt", "漢字 😀", "#%&[]' (1).md", "e\u{301}"];
        for n in names {
            fs::write(dir.path().join(n), b"").unwrap();
        }
        let listing = list_dir(dir.path()).unwrap();
        for n in names {
            find(&listing, n);
        }
    }

    #[test]
    fn missing_dir_is_not_found() {
        let dir = TempDir::new().unwrap();
        let err = list_dir(&dir.path().join("nope")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn file_path_is_an_error() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("f");
        fs::write(&file, b"").unwrap();
        assert!(list_dir(&file).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_dir_is_permission_denied() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let result = list_dir(&locked);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        // Root ignores permission bits; the scenario cannot be produced then.
        if let Err(e) = result {
            assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        }
    }

    /// An entry inside a folder that cannot be looked into now stays in a
    /// result list (unknown size), so a later refresh can find it again.
    #[cfg(unix)]
    #[test]
    fn stat_entries_keeps_unreadable_ones() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("a.txt"), b"abc").unwrap();
        let name = Path::new("locked").join("a.txt").into_os_string();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let got = stat_entries(dir.path(), std::slice::from_ref(&name));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(got.entries.len(), 1);
        assert_eq!(got.entries[0].name, name);
        // Root ignores permission bits and still reads the size.
        let again = stat_entries(dir.path(), &[name]);
        assert_eq!(again.entries[0].size, Some(3));
    }

    #[cfg(unix)]
    #[test]
    fn keeps_non_utf8_name_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let dir = TempDir::new().unwrap();
        let raw = OsStr::from_bytes(b"bad\xFFname");
        // Some file systems (e.g. APFS) reject invalid UTF-8 names.
        if fs::write(dir.path().join(raw), b"").is_err() {
            return;
        }
        let listing = list_dir(dir.path()).unwrap();
        assert_eq!(listing.entries[0].name, raw);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_show_their_target_kind() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("real")).unwrap();
        fs::write(dir.path().join("f.txt"), b"abc").unwrap();
        symlink(dir.path().join("real"), dir.path().join("to_dir")).unwrap();
        symlink(dir.path().join("f.txt"), dir.path().join("to_file")).unwrap();
        symlink(dir.path().join("gone"), dir.path().join("broken")).unwrap();

        let listing = list_dir(dir.path()).unwrap();

        let to_dir = find(&listing, "to_dir");
        assert!(to_dir.is_symlink && to_dir.is_dir());
        let to_file = find(&listing, "to_file");
        assert!(to_file.is_symlink && !to_file.is_dir());
        assert_eq!(to_file.size, Some(3));
        let broken = find(&listing, "broken");
        assert!(broken.is_symlink && !broken.is_dir());
    }

    #[test]
    fn extension_and_stem() {
        let entry = |name: &str, kind| Entry {
            name: name.into(),
            kind,
            is_symlink: false,
            hidden: false,
            size: None,
            modified: None,
        };
        let f = entry("archive.tar.gz", EntryKind::File);
        assert_eq!(f.extension(), Some(OsStr::new("gz")));
        assert_eq!(&*f.stem(), "archive.tar");
        let dot = entry(".bashrc", EntryKind::File);
        assert_eq!(dot.extension(), None);
        assert_eq!(&*dot.stem(), ".bashrc");
        let plain = entry("Makefile", EntryKind::File);
        assert_eq!(plain.extension(), None);
        assert_eq!(&*plain.stem(), "Makefile");
        let d = entry("my.folder", EntryKind::Dir);
        assert_eq!(d.extension(), None);
        assert_eq!(&*d.stem(), "my.folder");
    }

    /// Search results list names are relative paths: the folders stay in
    /// the name column (Windows E2E S7).
    #[test]
    fn stem_of_relative_path_keeps_folders() {
        let entry = |name: &str, kind| Entry {
            name: Path::new(name).as_os_str().to_owned(),
            kind,
            is_symlink: false,
            hidden: false,
            size: None,
            modified: None,
        };
        let sep = std::path::MAIN_SEPARATOR;
        let nested = entry(&format!("deep{sep}deeper{sep}four.rs"), EntryKind::File);
        assert_eq!(nested.extension(), Some(OsStr::new("rs")));
        assert_eq!(
            &*nested.stem(),
            OsStr::new(&format!("deep{sep}deeper{sep}four"))
        );
        let dotfile = entry(&format!("deep{sep}.hidden"), EntryKind::File);
        assert_eq!(&*dotfile.stem(), OsStr::new(&format!("deep{sep}.hidden")));
        let multi = entry(&format!("a.b{sep}x.tar.gz"), EntryKind::File);
        assert_eq!(&*multi.stem(), OsStr::new(&format!("a.b{sep}x.tar")));
        let dir = entry(&format!("deep{sep}sub.d"), EntryKind::Dir);
        assert_eq!(&*dir.stem(), OsStr::new(&format!("deep{sep}sub.d")));
    }

    #[test]
    fn nearest_existing_dir_walks_up() {
        let dir = TempDir::new().unwrap();
        let sub = dir.path().join("a");
        fs::create_dir(&sub).unwrap();
        assert_eq!(nearest_existing_dir(&sub), Some(sub.clone()));
        assert_eq!(
            nearest_existing_dir(&sub.join("gone").join("deeper")),
            Some(sub.clone())
        );
        // A file is not a directory: its parent is the answer.
        let file = sub.join("f");
        fs::write(&file, b"").unwrap();
        assert_eq!(nearest_existing_dir(&file), Some(sub));
    }
}
