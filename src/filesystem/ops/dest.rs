//! What the target folder of a copy or move is, checked while the user
//! types it in the confirm dialog (D2). Read only; it blocks (an
//! unreachable network drive), so the app runs it off the UI thread.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dest {
    /// An existing folder (or a link to one).
    Folder,
    /// Not there, but every missing step can be made: `first` is the
    /// highest missing folder, directly inside an existing one.
    Missing { first: PathBuf },
    /// The path or one of its parents is a file (or something else that
    /// is not a folder).
    NotFolder,
    /// Could not tell (no permission, no existing parent such as a drive
    /// that is not there). The job reports what really goes wrong.
    Unknown,
}

pub fn check(dest: &Path) -> Dest {
    match fs::metadata(dest) {
        Ok(m) if m.is_dir() => Dest::Folder,
        Ok(_) => Dest::NotFolder,
        Err(e) if e.kind() == io::ErrorKind::NotADirectory => Dest::NotFolder,
        Err(e) if e.kind() == io::ErrorKind::NotFound => missing(dest),
        Err(_) => Dest::Unknown,
    }
}

/// `dest` is not there: walk up to the first parent that is.
fn missing(dest: &Path) -> Dest {
    let mut first = dest;
    for parent in dest.ancestors().skip(1) {
        if parent.as_os_str().is_empty() {
            break;
        }
        match fs::metadata(parent) {
            Ok(m) if m.is_dir() => {
                // A link that points nowhere: no folder can be made there.
                if fs::symlink_metadata(first).is_ok() {
                    return Dest::NotFolder;
                }
                return Dest::Missing {
                    first: first.to_path_buf(),
                };
            }
            Ok(_) => return Dest::NotFolder,
            Err(e) if e.kind() == io::ErrorKind::NotADirectory => return Dest::NotFolder,
            Err(e) if e.kind() == io::ErrorKind::NotFound => first = parent,
            Err(_) => return Dest::Unknown,
        }
    }
    Dest::Unknown
}

/// Whether target `dest`, which may not exist yet, would lie in `src` or
/// be `src`. The part of `dest` that exists is resolved (links, letter
/// case on case-insensitive disks), the rest is taken as typed.
pub fn inside(dest: &Path, src: &Path) -> bool {
    if dest.starts_with(src) {
        return true;
    }
    let Ok(src) = fs::canonicalize(src) else {
        return false;
    };
    for existing in dest.ancestors() {
        if let Ok(real) = fs::canonicalize(existing) {
            let rest = dest.strip_prefix(existing).unwrap_or(Path::new(""));
            return real.join(rest).starts_with(src);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn existing_folder() {
        let t = TempDir::new().unwrap();
        assert_eq!(check(t.path()), Dest::Folder);
    }

    #[test]
    fn one_missing_step() {
        let t = TempDir::new().unwrap();
        let first = t.path().join("새 폴더");
        assert_eq!(check(&first), Dest::Missing { first });
    }

    #[test]
    fn several_missing_steps_give_the_highest() {
        let t = TempDir::new().unwrap();
        let first = t.path().join("a");
        assert_eq!(check(&first.join("b").join("c")), Dest::Missing { first });
    }

    #[test]
    fn a_file_is_not_a_folder() {
        let t = TempDir::new().unwrap();
        let file = t.path().join("f.txt");
        fs::write(&file, b"x").unwrap();
        assert_eq!(check(&file), Dest::NotFolder);
    }

    #[test]
    fn path_through_a_file_is_not_a_folder() {
        let t = TempDir::new().unwrap();
        let file = t.path().join("f.txt");
        fs::write(&file, b"x").unwrap();
        assert_eq!(check(&file.join("x")), Dest::NotFolder);
        assert_eq!(check(&file.join("x").join("y")), Dest::NotFolder);
    }

    #[test]
    fn inside_source_as_typed() {
        let t = TempDir::new().unwrap();
        let src = t.path().join("d");
        fs::create_dir(&src).unwrap();
        assert!(inside(&src, &src));
        assert!(inside(&src.join("new/deeper"), &src));
        assert!(!inside(&t.path().join("d2/new"), &src));
        assert!(!inside(&t.path().join("other"), &src));
    }

    /// Through a link to the source: still inside.
    #[cfg(unix)]
    #[test]
    fn inside_source_through_a_link() {
        let t = TempDir::new().unwrap();
        let src = t.path().join("d");
        fs::create_dir(&src).unwrap();
        let link = t.path().join("link");
        std::os::unix::fs::symlink(&src, &link).unwrap();
        assert!(inside(&link.join("new"), &src));
        assert!(!inside(&t.path().join("new"), &src));
    }

    #[cfg(unix)]
    #[test]
    fn link_to_folder_is_a_folder_and_dangling_link_is_not() {
        let t = TempDir::new().unwrap();
        let link = t.path().join("link");
        std::os::unix::fs::symlink(t.path(), &link).unwrap();
        assert_eq!(check(&link), Dest::Folder);
        let dangling = t.path().join("dangling");
        std::os::unix::fs::symlink(t.path().join("gone"), &dangling).unwrap();
        // The link itself is there: no folder can be made over it.
        assert_eq!(check(&dangling), Dest::NotFolder);
        assert_eq!(check(&dangling.join("x")), Dest::NotFolder);
    }
}
