//! File search (`Alt+F7`, M4): walks a folder tree and reports entries
//! whose name, kind, size, date and (for files) contents match. Blocks
//! on the file system: the app runs it on its own thread and stops it
//! through a flag.
//!
//! - Names: `;`-separated wildcards (`*.rs;*.toml`, `*` any run, `?` one
//!   character, `*.*` everything) or a regular expression, matched on the
//!   whole name (NFC), case ignored unless asked. A part without `*` or
//!   `?` is found anywhere in the name: `023` is `*023*` (as Total
//!   Commander; 2026-12-21, batch 2 item 11).
//! - Contents: plain text or a regular expression, files only, read to
//!   the end in pieces; encoding from the first bytes (as `F3`), files
//!   that start like binary data skipped.
//! - Symbolic links are listed but never followed into.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use regex::{Regex, RegexBuilder};
use unicode_normalization::UnicodeNormalization;

use super::listing::{Entry, read_entry};
use super::{name, preview};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KindFilter {
    #[default]
    Any,
    Files,
    Folders,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub root: PathBuf,
    /// Empty: every name.
    pub name: String,
    pub name_regex: bool,
    pub name_case: bool,
    /// Empty: contents not searched.
    pub content: String,
    pub content_regex: bool,
    pub content_case: bool,
    /// Folder levels below `root` to go into: `Some(0)` root only,
    /// `None` all.
    pub depth: Option<u32>,
    pub hidden: bool,
    pub kind: KindFilter,
    /// Bytes, both ends included; files only (a size limit leaves folders
    /// out).
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// Modified at or after / before.
    pub after: Option<SystemTime>,
    pub before: Option<SystemTime>,
}

impl Query {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            name: String::new(),
            name_regex: false,
            name_case: false,
            content: String::new(),
            content_regex: false,
            content_case: false,
            depth: None,
            hidden: false,
            kind: KindFilter::Any,
            min_size: None,
            max_size: None,
            after: None,
            before: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryError {
    Name(String),
    Content(String),
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueryError::Name(m) => write!(f, "이름: {m}"),
            QueryError::Content(m) => write!(f, "내용: {m}"),
        }
    }
}

/// A query with its patterns built.
#[derive(Debug, Clone)]
pub struct Compiled {
    query: Query,
    name: Option<Regex>,
    content: Option<Regex>,
    /// Folders of the root to search in (paths from it); empty: all of it.
    only: Vec<OsString>,
}

impl Compiled {
    /// Searches inside these folders of the root alone. Depth counts from
    /// each of them, and results are still named from the root.
    pub fn within(mut self, folders: Vec<OsString>) -> Self {
        self.only = folders;
        self
    }

    pub fn new(query: Query) -> Result<Self, QueryError> {
        let name = if query.name.trim().is_empty() {
            None
        } else {
            let pattern = if query.name_regex {
                query.name.clone()
            } else {
                wildcards(&query.name)
            };
            Some(build(&pattern, query.name_case).map_err(QueryError::Name)?)
        };
        let content = if query.content.is_empty() {
            None
        } else {
            let pattern = if query.content_regex {
                query.content.clone()
            } else {
                regex::escape(&query.content)
            };
            Some(build(&pattern, query.content_case).map_err(QueryError::Content)?)
        };
        Ok(Self {
            query,
            name,
            content,
            only: Vec::new(),
        })
    }

    pub fn query(&self) -> &Query {
        &self.query
    }
}

fn build(pattern: &str, case: bool) -> Result<Regex, String> {
    RegexBuilder::new(pattern)
        .case_insensitive(!case)
        .build()
        .map_err(|e| {
            let text = e.to_string();
            text.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or(&text)
                .trim()
                .trim_start_matches("error: ")
                .to_string()
        })
}

/// `*.rs; a?c; 023` → `^(?:.*\.rs|a.c|.*023.*)$`.
fn wildcards(text: &str) -> String {
    let parts: Vec<String> = text
        .split(';')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| {
            let p = if p == "*.*" { "*" } else { p };
            let mut out = String::new();
            // No wildcard: anywhere in the name.
            let anywhere = !p.contains(['*', '?']);
            if anywhere {
                out.push_str(".*");
            }
            for c in p.nfc() {
                match c {
                    '*' => out.push_str(".*"),
                    '?' => out.push('.'),
                    c => out.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
                }
            }
            if anywhere {
                out.push_str(".*");
            }
            out
        })
        .collect();
    format!("^(?:{})$", parts.join("|"))
}

/// A size or date field that could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadField;

/// A size field: bytes, or a number with `K`/`M`/`G` (binary units,
/// `B` after them optional), e.g. `10`, `1.5M`, `2 GB`. Empty: no limit.
pub fn parse_size(text: &str) -> Result<Option<u64>, BadField> {
    let t = text.trim().to_ascii_uppercase();
    if t.is_empty() {
        return Ok(None);
    }
    let t = t.strip_suffix('B').unwrap_or(&t).trim_end();
    let (num, mul) = match t.chars().last() {
        Some('K') => (&t[..t.len() - 1], 1u64 << 10),
        Some('M') => (&t[..t.len() - 1], 1 << 20),
        Some('G') => (&t[..t.len() - 1], 1 << 30),
        Some('T') => (&t[..t.len() - 1], 1 << 40),
        _ => (t, 1),
    };
    let value: f64 = num.trim().parse().map_err(|_| BadField)?;
    if !value.is_finite() || value < 0.0 {
        return Err(BadField);
    }
    Ok(Some((value * mul as f64).round() as u64))
}

/// A date field `YYYY-MM-DD`: the start of that day in local time
/// (`next_day`: of the day after, for an "until" limit that includes the
/// day). Empty: no limit.
pub fn parse_day(text: &str, next_day: bool) -> Result<Option<SystemTime>, BadField> {
    use chrono::{Days, Local, NaiveDate, TimeZone};
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let mut day = NaiveDate::parse_from_str(t, "%Y-%m-%d").map_err(|_| BadField)?;
    if next_day {
        day = day.checked_add_days(Days::new(1)).ok_or(BadField)?;
    }
    let start = day.and_hms_opt(0, 0, 0).ok_or(BadField)?;
    // A day that starts in a DST gap has no local midnight: take the
    // earliest time that exists.
    let local = Local
        .from_local_datetime(&start)
        .earliest()
        .or_else(|| {
            Local
                .from_local_datetime(&(start + chrono::Duration::hours(1)))
                .earliest()
        })
        .ok_or(BadField)?;
    Ok(Some(local.into()))
}

/// One match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Path from the search root (its last part is `entry.name`).
    pub rel: PathBuf,
    pub entry: Entry,
    /// Contents search: the line of the first match (from 1).
    pub line: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Hit(Hit),
    /// Now looking in folder `dir`. `done`: about how much of the tree
    /// was looked at before it, 0 to 1. Not counted ahead (that would
    /// walk the tree twice): each folder shares its parent's part equally
    /// with its siblings, so the value only grows and reaches about 1 at
    /// the last folder (2026-12-21, batch 2 item 13).
    Folder {
        dir: PathBuf,
        done: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    /// Folders looked into.
    pub folders: usize,
    /// Folders that could not be opened, files that could not be read.
    pub unreadable: usize,
    pub cancelled: bool,
}

/// Walks the tree below the query's root, reporting each match as it is
/// found. Stops soon after `cancel` is set.
pub fn search(c: &Compiled, cancel: &AtomicBool, mut emit: impl FnMut(Event)) -> Summary {
    let q = &c.query;
    let mut summary = Summary::default();
    // Depth first, folders in name order. Each folder carries where its
    // part of the whole starts and how wide it is.
    let mut stack: Vec<(PathBuf, PathBuf, u32, f64, f64)> = if c.only.is_empty() {
        vec![(q.root.clone(), PathBuf::new(), 0, 0.0, 1.0)]
    } else {
        let share = 1.0 / c.only.len() as f64;
        c.only
            .iter()
            .enumerate()
            .map(|(i, n)| (q.root.join(n), PathBuf::from(n), 0, share * i as f64, share))
            .rev()
            .collect()
    };
    while let Some((dir, rel, depth, start, span)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            summary.cancelled = true;
            return summary;
        }
        emit(Event::Folder {
            dir: dir.clone(),
            done: start as f32,
        });
        let mut entries: Vec<Entry> = match fs::read_dir(&dir) {
            Ok(items) => items
                .filter_map(Result::ok)
                .map(|d| read_entry(&d))
                .collect(),
            Err(_) => {
                summary.unreadable += 1;
                continue;
            }
        };
        summary.folders += 1;
        entries.sort_by_cached_key(|e| name::compare_key(&e.name));
        let mut subfolders = Vec::new();
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                summary.cancelled = true;
                return summary;
            }
            if entry.hidden && !q.hidden {
                continue;
            }
            let path = dir.join(&entry.name);
            let entry_rel = rel.join(&entry.name);
            let descend =
                entry.is_dir() && !entry.is_symlink && q.depth.is_none_or(|limit| depth < limit);
            if descend {
                subfolders.push((path.clone(), entry_rel.clone(), depth + 1));
            }
            if !matches_entry(c, &entry) {
                continue;
            }
            let line = match &c.content {
                None => None,
                Some(re) => match file_contains(&path, re, cancel, CHUNK) {
                    Ok(Some(line)) => Some(line),
                    Ok(None) => continue,
                    Err(_) => {
                        summary.unreadable += 1;
                        continue;
                    }
                },
            };
            emit(Event::Hit(Hit {
                rel: entry_rel,
                entry,
                line,
            }));
        }
        let share = span / subfolders.len().max(1) as f64;
        stack.extend(
            subfolders
                .into_iter()
                .enumerate()
                .map(|(i, (p, r, d))| (p, r, d, start + share * i as f64, share))
                .rev(),
        );
    }
    summary
}

/// Everything but the contents.
fn matches_entry(c: &Compiled, e: &Entry) -> bool {
    let q = &c.query;
    let is_dir = e.is_dir();
    let kind_ok = match q.kind {
        KindFilter::Any => true,
        KindFilter::Files => !is_dir,
        KindFilter::Folders => is_dir,
    };
    // Contents are in files; a size limit is about files.
    let sized = q.min_size.is_some() || q.max_size.is_some();
    if !kind_ok || (is_dir && (c.content.is_some() || sized)) {
        return false;
    }
    if sized {
        let Some(size) = e.size else {
            return false;
        };
        if q.min_size.is_some_and(|m| size < m) || q.max_size.is_some_and(|m| size > m) {
            return false;
        }
    }
    if q.after.is_some() || q.before.is_some() {
        let Some(t) = e.modified else {
            return false;
        };
        if q.after.is_some_and(|a| t < a) || q.before.is_some_and(|b| t >= b) {
            return false;
        }
    }
    match &c.name {
        None => true,
        Some(re) => re.is_match(&name::display(&e.name)),
    }
}

/// Bytes read at a time.
const CHUNK: usize = 1 << 20;
/// Text kept from the previous piece, so a match across two pieces is
/// found (longer matches across a boundary are not).
const OVERLAP: usize = 4096;

/// Line (from 1) of the first match of `re` in the file, `None` if none
/// or binary. Reads `chunk` bytes at a time.
fn file_contains(
    path: &Path,
    re: &Regex,
    cancel: &AtomicBool,
    chunk: usize,
) -> io::Result<Option<u64>> {
    let mut file = File::open(path)?;
    let mut buf = vec![0; chunk];
    let mut n = read_full(&mut file, &mut buf)?;
    let mut last = n < chunk;
    let Some(encoding) = preview::detect(&buf[..n], last) else {
        return Ok(None);
    };
    let mut decoder = encoding.new_decoder_with_bom_removal();
    let mut text = String::new();
    let mut lines_before = 0u64;
    loop {
        let room = decoder
            .max_utf8_buffer_length(n)
            .unwrap_or(n.saturating_mul(3) + 16);
        text.reserve(room);
        let _ = decoder.decode_to_string(&buf[..n], &mut text, last);
        if let Some(m) = re.find(&text) {
            let line = lines_before + text[..m.start()].matches('\n').count() as u64 + 1;
            return Ok(Some(line));
        }
        if last || cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let mut cut = text.len().saturating_sub(OVERLAP);
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        lines_before += text[..cut].matches('\n').count() as u64;
        text.drain(..cut);
        n = read_full(&mut file, &mut buf)?;
        last = n < chunk;
    }
}

/// Fills `buf` unless the file ends first; returns the bytes read.
fn read_full(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(k) => filled += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::TempDir;

    /// root: a.rs, b.TXT, notes.md ("hello\nworld"), sub/c.rs,
    /// sub/deep/d.rs, sub/deep/big.bin (NUL), .hid/e.rs, .x.rs
    fn tree() -> TempDir {
        let t = TempDir::new().unwrap();
        let r = t.path();
        fs::create_dir_all(r.join("sub/deep")).unwrap();
        fs::create_dir_all(r.join(".hid")).unwrap();
        for (p, c) in [
            ("a.rs", "fn main() {}\n"),
            ("b.TXT", "Some Text\n"),
            ("notes.md", "hello\nworld\n"),
            ("sub/c.rs", "// c\nlet x = 42;\n"),
            ("sub/deep/d.rs", "x"),
            (".hid/e.rs", "e"),
            (".x.rs", "x"),
        ] {
            fs::write(r.join(p), c).unwrap();
        }
        fs::write(r.join("sub/deep/big.bin"), b"ab\0cd world").unwrap();
        // Windows hides by attribute, not by a leading dot.
        #[cfg(windows)]
        for p in [".hid", ".x.rs"] {
            let ok = std::process::Command::new("attrib")
                .arg("+h")
                .arg(r.join(p))
                .status()
                .unwrap()
                .success();
            assert!(ok);
        }
        t
    }

    fn run(q: Query) -> Vec<String> {
        let c = Compiled::new(q).unwrap();
        let mut hits = Vec::new();
        search(&c, &AtomicBool::new(false), |e| {
            if let Event::Hit(h) = e {
                hits.push(h.rel.to_string_lossy().replace('\\', "/"));
            }
        });
        hits
    }

    /// Folder events in order with their share done.
    fn progress(q: Query) -> Vec<(String, f32)> {
        let c = Compiled::new(q).unwrap();
        let root = c.query.root.clone();
        let mut out = Vec::new();
        search(&c, &AtomicBool::new(false), |e| {
            if let Event::Folder { dir, done } = e {
                let rel = dir.strip_prefix(&root).unwrap().to_string_lossy();
                out.push((rel.replace('\\', "/"), done));
            }
        });
        out
    }

    #[test]
    fn progress_grows_by_folder_shares() {
        let t = TempDir::new().unwrap();
        for d in ["a/a1", "a/a2", "b", "c/c1/c11"] {
            fs::create_dir_all(t.path().join(d)).unwrap();
        }
        let got = progress(query(t.path(), ""));
        let names: Vec<&str> = got.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            ["", "a", "a/a1", "a/a2", "b", "c", "c/c1", "c/c1/c11"]
        );
        let third = 1.0 / 3.0;
        let expected = [
            0.0,
            0.0,
            0.0,
            third / 2.0,
            third,
            2.0 * third,
            2.0 * third,
            2.0 * third,
        ];
        for ((name, done), want) in got.iter().zip(expected) {
            assert!((done - want).abs() < 1e-6, "{name}: {done} != {want}");
        }
        // Never goes back.
        assert!(got.windows(2).all(|w| w[0].1 <= w[1].1));
        // A depth limit: only the root's own folders share.
        let mut q = query(t.path(), "");
        q.depth = Some(0);
        assert_eq!(progress(q), [(String::new(), 0.0)]);
    }

    fn query(root: &Path, name: &str) -> Query {
        Query {
            name: name.into(),
            ..Query::new(root.to_path_buf())
        }
    }

    #[test]
    fn wildcards_case_and_order() {
        let t = tree();
        let got = run(query(t.path(), "*.rs"));
        // Depth first in name order; hidden skipped.
        assert_eq!(got, ["a.rs", "sub/c.rs", "sub/deep/d.rs"]);
        assert_eq!(run(query(t.path(), "*.txt; *.md")), ["b.TXT", "notes.md"]);
        let mut q = query(t.path(), "*.txt");
        q.name_case = true;
        assert!(run(q).is_empty());
        // `*.*` is everything, `?` one character.
        assert_eq!(run(query(t.path(), "?.rs")).len(), 3);
        assert_eq!(run(query(t.path(), "*.*")).len(), 8);
    }

    #[test]
    fn a_part_without_wildcards_is_found_anywhere() {
        let t = tree();
        assert_eq!(wildcards("023"), "^(?:.*023.*)$");
        assert_eq!(wildcards("*.rs; 023"), r"^(?:.*\.rs|.*023.*)$");
        assert_eq!(
            run(query(t.path(), "rs")),
            ["a.rs", "sub/c.rs", "sub/deep/d.rs"]
        );
        // Case ignored; a folder too; parts mixed with wildcards.
        assert_eq!(run(query(t.path(), "txt; deep")), ["b.TXT", "sub/deep"]);
        assert_eq!(run(query(t.path(), "note;*.TXT")), ["b.TXT", "notes.md"]);
        // With a wildcard the whole name counts, as before.
        assert!(run(query(t.path(), "ote*")).is_empty());
        assert_eq!(run(query(t.path(), "?otes.md")), ["notes.md"]);
        // Regex characters in plain text are plain.
        assert!(run(query(t.path(), "a.r.")).is_empty());
        assert_eq!(run(query(t.path(), ".md")), ["notes.md"]);
    }

    #[test]
    fn regex_names_and_errors() {
        let t = tree();
        let mut q = query(t.path(), r"^[ab]\.");
        q.name_regex = true;
        assert_eq!(run(q.clone()), ["a.rs", "b.TXT"]);
        q.name = "(".into();
        assert!(matches!(Compiled::new(q), Err(QueryError::Name(_))));
        let mut q = query(t.path(), "");
        q.content = "(".into();
        q.content_regex = true;
        assert!(matches!(Compiled::new(q), Err(QueryError::Content(_))));
    }

    #[test]
    fn within_chosen_folders() {
        let t = tree();
        let within = |folders: &[&str], depth| {
            let mut q = query(t.path(), "*.rs");
            q.depth = depth;
            let c = Compiled::new(q)
                .unwrap()
                .within(folders.iter().map(OsString::from).collect());
            let mut hits = Vec::new();
            let summary = search(&c, &AtomicBool::new(false), |e| {
                if let Event::Hit(h) = e {
                    hits.push(h.rel.to_string_lossy().replace('\\', "/"));
                }
            });
            (hits, summary)
        };
        // The root's own `a.rs` is left out; names still start at the root.
        assert_eq!(within(&["sub"], None).0, ["sub/c.rs", "sub/deep/d.rs"]);
        // A chosen hidden folder is searched; folders in the order given.
        assert_eq!(
            within(&[".hid", "sub"], None).0,
            [".hid/e.rs", "sub/c.rs", "sub/deep/d.rs"]
        );
        // Depth counts from each chosen folder.
        assert_eq!(within(&["sub"], Some(0)).0, ["sub/c.rs"]);
        // A folder that is gone is counted, the others still searched.
        let (hits, summary) = within(&["gone", "sub"], Some(0));
        assert_eq!(hits, ["sub/c.rs"]);
        assert_eq!(summary.unreadable, 1);
    }

    #[test]
    fn depth_kind_and_hidden() {
        let t = tree();
        let mut q = query(t.path(), "*.rs");
        q.depth = Some(0);
        assert_eq!(run(q.clone()), ["a.rs"]);
        q.depth = Some(1);
        assert_eq!(run(q.clone()), ["a.rs", "sub/c.rs"]);
        let mut q = query(t.path(), "");
        q.kind = KindFilter::Folders;
        assert_eq!(run(q.clone()), ["sub", "sub/deep"]);
        q.hidden = true;
        assert_eq!(run(q), [".hid", "sub", "sub/deep"]);
        let mut q = query(t.path(), "*.rs");
        q.hidden = true;
        // A folder's own entries first, then its subfolders.
        assert_eq!(
            run(q),
            [".x.rs", "a.rs", ".hid/e.rs", "sub/c.rs", "sub/deep/d.rs"]
        );
    }

    #[test]
    fn size_and_date() {
        let t = tree();
        let mut q = query(t.path(), "");
        q.min_size = Some(12);
        q.max_size = Some(13);
        // a.rs 13 bytes, notes.md 12; folders out with a size limit.
        assert_eq!(run(q), ["a.rs", "notes.md"]);
        let now = SystemTime::now();
        let mut q = query(t.path(), "a.rs");
        q.after = Some(now + Duration::from_secs(3600));
        assert!(run(q.clone()).is_empty());
        q.after = Some(now - Duration::from_secs(3600));
        q.before = Some(now + Duration::from_secs(3600));
        assert_eq!(run(q), ["a.rs"]);
    }

    #[test]
    fn contents_lines_case_and_binary() {
        let t = tree();
        let mut q = query(t.path(), "");
        q.content = "world".into();
        // big.bin has "world" but starts like binary data.
        let c = Compiled::new(q.clone()).unwrap();
        let mut lines = Vec::new();
        search(&c, &AtomicBool::new(false), |e| {
            if let Event::Hit(h) = e {
                lines.push((h.rel.to_string_lossy().into_owned(), h.line));
            }
        });
        assert_eq!(lines, [("notes.md".to_string(), Some(2))]);
        q.content = "some text".into();
        assert_eq!(run(q.clone()), ["b.TXT"]);
        q.content_case = true;
        assert!(run(q.clone()).is_empty());
        q.content = r"x = \d+".into();
        q.content_regex = true;
        assert_eq!(run(q), ["sub/c.rs"]);
    }

    #[test]
    fn contents_in_other_encodings() {
        let t = TempDir::new().unwrap();
        let (cp949, _, _) =
            encoding_rs::EUC_KR.encode("첫 줄\n한국어 텍스트 파일입니다. 검색어: 사과나무");
        fs::write(t.path().join("k.txt"), &cp949).unwrap();
        let mut utf16 = vec![0xFF, 0xFE];
        for u in "line\n사과나무".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        fs::write(t.path().join("u.txt"), &utf16).unwrap();
        let mut q = query(t.path(), "");
        q.content = "사과나무".into();
        assert_eq!(run(q), ["k.txt", "u.txt"]);
    }

    /// Pieces of 16 bytes: a match across a boundary and a line count over
    /// many pieces.
    #[test]
    fn match_across_pieces() {
        let t = TempDir::new().unwrap();
        let path = t.path().join("f.txt");
        let text = format!("{}needle here\n", "aaaa\n".repeat(10));
        fs::write(&path, &text).unwrap();
        let re = build("needle", false).unwrap();
        let no = AtomicBool::new(false);
        assert_eq!(file_contains(&path, &re, &no, 16).unwrap(), Some(11));
        let re = build("missing", false).unwrap();
        assert_eq!(file_contains(&path, &re, &no, 16).unwrap(), None);
        // A Hangul character cut between pieces.
        fs::write(&path, format!("{}가나다", "a".repeat(15))).unwrap();
        let re = build("가나", false).unwrap();
        assert_eq!(file_contains(&path, &re, &no, 16).unwrap(), Some(1));
    }

    #[test]
    fn size_and_day_fields() {
        assert_eq!(parse_size(""), Ok(None));
        assert_eq!(parse_size("10"), Ok(Some(10)));
        assert_eq!(parse_size("1.5k"), Ok(Some(1536)));
        assert_eq!(parse_size("2 MB"), Ok(Some(2 << 20)));
        assert_eq!(parse_size("1G"), Ok(Some(1 << 30)));
        assert_eq!(parse_size("abc"), Err(BadField));
        assert_eq!(parse_size("-1"), Err(BadField));
        assert_eq!(parse_day("  ", false), Ok(None));
        assert_eq!(parse_day("2026-13-01", false), Err(BadField));
        let a = parse_day("2026-12-19", false).unwrap().unwrap();
        let b = parse_day("2026-12-19", true).unwrap().unwrap();
        let hours = b.duration_since(a).unwrap().as_secs() / 3600;
        assert!((23..=25).contains(&hours), "{hours}");
    }

    #[test]
    fn cancel_stops_and_missing_root_counts() {
        let t = tree();
        let c = Compiled::new(query(t.path(), "")).unwrap();
        let s = search(&c, &AtomicBool::new(true), |_| {
            panic!("nothing after cancel")
        });
        assert!(s.cancelled);
        let c = Compiled::new(query(&t.path().join("none"), "")).unwrap();
        let s = search(&c, &AtomicBool::new(false), |_| {});
        assert_eq!((s.folders, s.unreadable), (0, 1));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_listed_not_followed() {
        let t = tree();
        std::os::unix::fs::symlink(t.path().join("sub"), t.path().join("link")).unwrap();
        let got = run(query(t.path(), "*.rs"));
        assert_eq!(got, ["a.rs", "sub/c.rs", "sub/deep/d.rs"]);
        let got = run(query(t.path(), "link"));
        assert_eq!(got, ["link"]);
    }
}
