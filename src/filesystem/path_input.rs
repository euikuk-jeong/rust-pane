//! Path typed into the path bar: expansion, resolution, completion.
//!
//! The typed text is a `String` (it comes from a text field). It becomes a
//! `PathBuf` once, here, and is handled as a path from then on.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Component, Path, PathBuf};

use super::matcher::normalize_query;
use super::name;
use super::sort::natural_cmp;

/// Expands the path bar text into an absolute path:
/// - `~` / `~/…` → home folder
/// - `$VAR`, `${VAR}`, `%VAR%` → environment variable (unknown ones stay)
/// - relative → joined to `cwd` (the pane's folder)
/// - `.` and `..` removed lexically
pub fn expand(
    text: &str,
    cwd: &Path,
    home: Option<&Path>,
    env: impl Fn(&str) -> Option<OsString>,
) -> PathBuf {
    let text = text.trim();
    let with_vars = expand_vars(text, &env);
    let path = match (strip_tilde(&with_vars), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(with_vars),
    };
    // `join` also handles Windows `\x` (root, no drive): it keeps the
    // drive of `cwd`.
    let path = if path.is_absolute() {
        path
    } else if has_prefix(&path) {
        root_after_prefix(&path)
    } else {
        cwd.join(path)
    };
    normalize(&path)
}

/// Like [`expand`], but `anchor` is a piece of text known to stand for an
/// exact path (the path the field was opened with, a chosen suggestion).
/// When `text` still starts with it, the rest is resolved from that path,
/// so names that do not survive display conversion (NFD, non-UTF-8) keep
/// their original form.
pub fn expand_anchored(
    text: &str,
    anchor: Option<(&str, &Path)>,
    cwd: &Path,
    home: Option<&Path>,
    env: impl Fn(&str) -> Option<OsString>,
) -> PathBuf {
    if let Some((anchor_text, anchor_path)) = anchor {
        if let Some(rest) = anchored_rest(text.trim(), anchor_text) {
            return expand(rest, anchor_path, home, env);
        }
    }
    expand(text, cwd, home, env)
}

/// The part of `text` after `anchor`, if `anchor` ends at a name boundary.
fn anchored_rest<'a>(text: &'a str, anchor: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(anchor)?;
    let at_boundary = rest.is_empty() || ends_with_separator(anchor) || starts_with_separator(rest);
    at_boundary.then(|| rest.trim_start_matches(is_separator))
}

fn is_separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

fn ends_with_separator(s: &str) -> bool {
    s.chars().next_back().is_some_and(is_separator)
}

fn starts_with_separator(s: &str) -> bool {
    s.chars().next().is_some_and(is_separator)
}

fn has_prefix(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(_)))
}

/// Windows `D:` / `D:x` (relative to the drive's hidden current folder)
/// → `D:\` / `D:\x`: the path bar always means the drive root.
fn root_after_prefix(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        out.push(c.as_os_str());
        if matches!(c, Component::Prefix(_)) {
            out.push(std::path::MAIN_SEPARATOR_STR);
        }
    }
    out
}

/// `~`, `~/x`, `~\x` → the part after `~` (without the separator).
fn strip_tilde(text: &OsStr) -> Option<&Path> {
    let s = text.to_str()?;
    if s == "~" {
        return Some(Path::new(""));
    }
    s.strip_prefix("~/")
        .or_else(|| s.strip_prefix("~\\").filter(|_| cfg!(windows)))
        .map(Path::new)
}

fn expand_vars(text: &str, env: &impl Fn(&str) -> Option<OsString>) -> OsString {
    let mut out = OsString::new();
    let mut rest = text;
    while let Some(pos) = rest.find(['$', '%']) {
        out.push(&rest[..pos]);
        let tail = &rest[pos..];
        match parse_var(tail).and_then(|(name, len)| Some((env(name)?, len))) {
            Some((value, len)) => {
                out.push(value);
                rest = &tail[len..];
            }
            None => {
                out.push(&tail[..1]);
                rest = &tail[1..];
            }
        }
    }
    out.push(rest);
    out
}

/// At a `$` or `%`: variable name and length of the whole reference.
fn parse_var(s: &str) -> Option<(&str, usize)> {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if let Some(body) = s.strip_prefix("${") {
        let end = body.find('}')?;
        return Some((&body[..end], end + 3)).filter(|(n, _)| !n.is_empty());
    }
    if let Some(body) = s.strip_prefix('$') {
        let end = body.find(|c| !is_name(c)).unwrap_or(body.len());
        return Some((&body[..end], end + 1)).filter(|(n, _)| !n.is_empty());
    }
    let body = s.strip_prefix('%')?;
    let end = body.find('%')?;
    Some((&body[..end], end + 2)).filter(|(n, _)| !n.is_empty() && n.chars().all(is_name))
}

/// Removes `.` and resolves `..` without touching the file system. `..`
/// at the root stays at the root.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if out.file_name().is_some() {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    Dir(PathBuf),
    /// A file: show its folder with the cursor on it.
    File {
        dir: PathBuf,
        name: OsString,
    },
    Missing(PathBuf),
}

pub fn resolve(path: PathBuf) -> Resolved {
    match fs::metadata(&path) {
        Ok(m) if m.is_dir() => Resolved::Dir(path),
        Ok(_) => match (path.parent(), path.file_name()) {
            (Some(dir), Some(name)) => Resolved::File {
                dir: dir.to_path_buf(),
                name: name.to_os_string(),
            },
            _ => Resolved::Missing(path),
        },
        Err(_) => Resolved::Missing(path),
    }
}

/// Folders that can complete `text`: if it ends with a separator, the
/// folders inside it; else folders in its parent whose names start with the
/// last part (case and normalization ignored). Hidden folders only when
/// `show_hidden`. Natural order, at most `limit`. `anchor` as in
/// [`expand_anchored`].
pub fn complete(
    text: &str,
    anchor: Option<(&str, &Path)>,
    cwd: &Path,
    home: Option<&Path>,
    env: impl Fn(&str) -> Option<OsString>,
    show_hidden: bool,
    limit: usize,
) -> Vec<PathBuf> {
    let ends_with_sep = ends_with_separator(text);
    let path = expand_anchored(text, anchor, cwd, home, env);
    let (dir, prefix) = if ends_with_sep || text.trim().is_empty() {
        (path, String::new())
    } else {
        match (path.parent(), path.file_name()) {
            (Some(dir), Some(last)) => (dir.to_path_buf(), name::compare_key(last)),
            _ => (path, String::new()),
        }
    };
    let prefix = normalize_query(&prefix);
    let Ok(listing) = super::listing::list_dir(&dir) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = listing
        .entries
        .into_iter()
        .filter(|e| e.is_dir() && (show_hidden || !e.hidden))
        .map(|e| (name::compare_key(&e.name), dir.join(&e.name)))
        .filter(|(key, _)| key.starts_with(&prefix))
        .collect();
    found.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    found.into_iter().take(limit).map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn no_env(_: &str) -> Option<OsString> {
        None
    }

    fn env(name: &str) -> Option<OsString> {
        match name {
            "HOME" => Some("/h/me".into()),
            "APPDATA" => Some("/h/me/AppData".into()),
            _ => None,
        }
    }

    fn root() -> PathBuf {
        // An absolute base that works on every OS.
        std::env::temp_dir()
    }

    #[test]
    fn relative_joins_cwd() {
        let cwd = root().join("a");
        assert_eq!(expand("b/c", &cwd, None, no_env), cwd.join("b").join("c"));
        assert_eq!(expand("", &cwd, None, no_env), cwd);
        assert_eq!(expand("  b  ", &cwd, None, no_env), cwd.join("b"));
    }

    #[test]
    fn dots_are_resolved() {
        let cwd = root().join("a").join("b");
        assert_eq!(expand("..", &cwd, None, no_env), root().join("a"));
        assert_eq!(expand("./x/../y", &cwd, None, no_env), cwd.join("y"));
    }

    #[cfg(unix)]
    #[test]
    fn parent_at_root_stays() {
        assert_eq!(normalize(Path::new("/../..")), Path::new("/"));
        assert_eq!(normalize(Path::new("/../x")), Path::new("/x"));
    }

    #[cfg(windows)]
    #[test]
    fn parent_at_root_stays() {
        assert_eq!(normalize(Path::new(r"C:\..\..")), Path::new(r"C:\"));
        assert_eq!(normalize(Path::new(r"C:\..\x")), Path::new(r"C:\x"));
    }

    #[cfg(windows)]
    #[test]
    fn rooted_without_drive_keeps_cwd_drive() {
        let cwd = PathBuf::from(r"D:\work");
        assert_eq!(
            expand(r"\tmp", &cwd, None, no_env),
            PathBuf::from(r"D:\tmp")
        );
    }

    #[cfg(windows)]
    #[test]
    fn drive_only_means_drive_root() {
        let cwd = PathBuf::from(r"C:\work");
        assert_eq!(expand("D:", &cwd, None, no_env), PathBuf::from(r"D:\"));
        assert_eq!(expand("d:x", &cwd, None, no_env), PathBuf::from(r"d:\x"));
        assert_eq!(expand(r"D:\a", &cwd, None, no_env), PathBuf::from(r"D:\a"));
    }

    #[cfg(windows)]
    #[test]
    fn env_vars_windows() {
        let env = |n: &str| (n == "APPDATA").then(|| OsString::from(r"C:\Users\me\AppData"));
        let cwd = PathBuf::from(r"C:\c");
        assert_eq!(
            expand(r"%APPDATA%\x", &cwd, None, env),
            PathBuf::from(r"C:\Users\me\AppData\x")
        );
    }

    #[test]
    fn percent_var_any_os() {
        assert_eq!(
            expand_vars("%APPDATA%\\x", &env),
            OsString::from("/h/me/AppData\\x")
        );
    }

    #[test]
    fn anchored_keeps_original_path() {
        let cwd = root();
        // The original has a name the display text cannot reproduce.
        let original = root().join("\u{1107}\u{1161}"); // 바 NFD
        let shown = format!("{}", root().join("바").display());
        let anchor = Some((shown.as_str(), original.as_path()));
        let exp = |t: &str| expand_anchored(t, anchor, &cwd, None, no_env);
        assert_eq!(exp(&shown), original, "unchanged text → original");
        assert_eq!(exp(&format!("{shown}/sub")), original.join("sub"));
        assert_eq!(exp(&format!("{shown}/..")), root());
        // Not at a name boundary: plain expansion.
        assert_eq!(exp(&format!("{shown}x")), root().join("바x"));
        // Edited elsewhere: plain expansion.
        assert_eq!(exp("other"), cwd.join("other"));
    }

    #[test]
    fn anchor_with_trailing_separator() {
        let original = root().join("a");
        let shown = format!("{}/", root().join("a").display());
        let anchor = Some((shown.as_str(), original.as_path()));
        assert_eq!(
            expand_anchored(&format!("{shown}b"), anchor, &root(), None, no_env),
            original.join("b")
        );
    }

    #[test]
    fn tilde_is_home() {
        let home = root().join("home");
        let cwd = root();
        assert_eq!(expand("~", &cwd, Some(&home), no_env), home);
        assert_eq!(
            expand("~/docs", &cwd, Some(&home), no_env),
            home.join("docs")
        );
        // Only a leading `~` alone or before a separator.
        assert_eq!(expand("~x", &cwd, Some(&home), no_env), cwd.join("~x"));
        // No home known: literal.
        assert_eq!(expand("~", &cwd, None, no_env), cwd.join("~"));
    }

    #[cfg(unix)]
    #[test]
    fn env_vars_all_forms() {
        let cwd = PathBuf::from("/c");
        assert_eq!(expand("$HOME/x", &cwd, None, env), PathBuf::from("/h/me/x"));
        assert_eq!(
            expand("${HOME}/x", &cwd, None, env),
            PathBuf::from("/h/me/x")
        );
        assert_eq!(
            expand("%APPDATA%", &cwd, None, env),
            PathBuf::from("/h/me/AppData")
        );
    }

    #[test]
    fn unknown_or_partial_vars_stay_literal() {
        assert_eq!(expand_vars("$NOPE/x", &env), OsString::from("$NOPE/x"));
        assert_eq!(expand_vars("100%", &env), OsString::from("100%"));
        assert_eq!(expand_vars("a%b c%", &env), OsString::from("a%b c%"));
        assert_eq!(expand_vars("${HOME", &env), OsString::from("${HOME"));
        assert_eq!(expand_vars("$", &env), OsString::from("$"));
        assert_eq!(expand_vars("50% off", &env), OsString::from("50% off"));
    }

    #[test]
    fn resolve_dir_file_missing() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("f.txt");
        fs::write(&file, b"").unwrap();
        assert_eq!(
            resolve(dir.path().to_path_buf()),
            Resolved::Dir(dir.path().to_path_buf())
        );
        assert_eq!(
            resolve(file),
            Resolved::File {
                dir: dir.path().to_path_buf(),
                name: "f.txt".into()
            }
        );
        let gone = dir.path().join("gone");
        assert_eq!(resolve(gone.clone()), Resolved::Missing(gone));
    }

    #[test]
    fn complete_prefix_case_insensitive_dirs_only() {
        let dir = TempDir::new().unwrap();
        for d in ["Docs", "downloads", "desk", ".dotdir", "music"] {
            fs::create_dir(dir.path().join(d)).unwrap();
        }
        fs::write(dir.path().join("data.txt"), b"").unwrap();
        let cwd = dir.path();

        let c = |text: &str, hidden: bool, limit: usize| {
            complete(text, None, cwd, None, no_env, hidden, limit)
        };
        let names: Vec<_> = c("d", false, 10)
            .iter()
            .map(|p| p.file_name().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["desk", "Docs", "downloads"]);

        let all = c(&format!("{}/", cwd.display()), true, 10);
        assert_eq!(
            all.len(),
            5,
            "trailing separator lists inside, hidden shown"
        );

        assert_eq!(c("d", false, 2).len(), 2, "limit");
        assert!(c("zzz", false, 10).is_empty());
        assert!(c("nope/", false, 10).is_empty());
    }

    #[test]
    fn complete_hangul_nfd_prefix() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("\u{1107}\u{1161}\u{1102}\u{1161}")).unwrap(); // 바나 NFD
        let got = complete("바", None, dir.path(), None, no_env, false, 10);
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn complete_inside_anchor() {
        let dir = TempDir::new().unwrap();
        let nfd = dir.path().join("\u{1107}\u{1161}"); // 바 NFD
        fs::create_dir_all(nfd.join("in")).unwrap();
        let shown = format!("{}/", dir.path().join("바").display());
        let got = complete(
            &shown,
            Some((&shown, &nfd)),
            dir.path(),
            None,
            no_env,
            false,
            10,
        );
        assert_eq!(got, [nfd.join("in")]);
    }

    #[cfg(unix)]
    #[test]
    fn complete_unreadable_folder_is_empty() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir_all(locked.join("sub")).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let readable = fs::read_dir(&locked).is_ok(); // root ignores modes
        let got = complete("locked/", None, dir.path(), None, no_env, false, 10);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if !readable {
            assert!(got.is_empty());
        }
    }
}
