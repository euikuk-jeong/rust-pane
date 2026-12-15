//! Listing order: folders first, natural order, case and Unicode
//! normalization ignored (via [`name::compare_key`]).

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use super::listing::Entry;
use super::name;

// Serialized into the settings file (per-pane sort).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    #[default]
    Name,
    Extension,
    Size,
    Modified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SortOrder {
    pub key: SortKey,
    pub descending: bool,
}

impl Default for SortOrder {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            descending: false,
        }
    }
}

impl SortOrder {
    /// Header click / `Cmd/Ctrl+F3~F6`: same key again flips the direction,
    /// a new key starts ascending.
    pub fn select(self, key: SortKey) -> Self {
        if self.key == key {
            Self {
                key,
                descending: !self.descending,
            }
        } else {
            Self {
                key,
                descending: false,
            }
        }
    }
}

/// Natural order of two already-normalized strings: digit runs compare by
/// numeric value (`file2` < `file10`), everything else by character.
/// Equal values with different zero padding order the shorter run first
/// so the result stays total (`a1` < `a01`).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut a = a.chars().peekable();
    let mut b = b.chars().peekable();
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let da = take_digits(&mut a);
                let db = take_digits(&mut b);
                let ord = cmp_digit_runs(&da, &db);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a.next();
                b.next();
            }
        }
    }
}

fn take_digits(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut s = String::new();
    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
        s.push(c);
        it.next();
    }
    s
}

fn cmp_digit_runs(a: &str, b: &str) -> Ordering {
    let ta = a.trim_start_matches('0');
    let tb = b.trim_start_matches('0');
    // No overflow: compare by length first, then digit by digit.
    ta.len()
        .cmp(&tb.len())
        .then_with(|| ta.cmp(tb))
        .then_with(|| a.len().cmp(&b.len()))
}

/// Normalized texts of one entry, computed once per sort.
struct Keys {
    name: String,
    ext: String,
}

impl Keys {
    fn of(e: &Entry) -> Self {
        Self {
            name: name::compare_key(&e.name),
            ext: e.extension().map(name::compare_key).unwrap_or_default(),
        }
    }
}

fn compare_with(a: &Entry, ka: &Keys, b: &Entry, kb: &Keys, order: SortOrder) -> Ordering {
    let group = b.is_dir().cmp(&a.is_dir());
    if group != Ordering::Equal {
        return group;
    }
    let by_name = natural_cmp(&ka.name, &kb.name)
        // Equal after normalization (`A` vs `a` on a case-sensitive file
        // system): raw bytes keep the order stable.
        .then_with(|| a.name.cmp(&b.name));
    let by_key = match order.key {
        SortKey::Name => by_name,
        SortKey::Extension => natural_cmp(&ka.ext, &kb.ext),
        SortKey::Size => a.size.cmp(&b.size),
        SortKey::Modified => a.modified.cmp(&b.modified),
    };
    let by_key = if order.descending {
        by_key.reverse()
    } else {
        by_key
    };
    by_key.then(by_name)
}

/// Order of two entries under `order`. Folders always come first, also when
/// descending. Ties on the sort key fall back to the name, ascending.
pub fn compare(a: &Entry, b: &Entry, order: SortOrder) -> Ordering {
    compare_with(a, &Keys::of(a), b, &Keys::of(b), order)
}

/// Sorts in place. Normalized names are computed once per entry, not per
/// comparison, so large folders stay fast.
pub fn sort_entries(entries: &mut Vec<Entry>, order: SortOrder) {
    let keys: Vec<Keys> = entries.iter().map(Keys::of).collect();
    let mut idx: Vec<usize> = (0..entries.len()).collect();
    idx.sort_by(|&i, &j| compare_with(&entries[i], &keys[i], &entries[j], &keys[j], order));
    let mut slots: Vec<Option<Entry>> = entries.drain(..).map(Some).collect();
    entries.extend(
        idx.into_iter()
            .map(|i| slots[i].take().expect("each index once")),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::listing::EntryKind;
    use std::time::{Duration, SystemTime};

    fn file(name: &str, size: u64, secs: u64) -> Entry {
        Entry {
            name: name.into(),
            kind: EntryKind::File,
            is_symlink: false,
            hidden: false,
            size: Some(size),
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
        }
    }

    fn dir(name: &str) -> Entry {
        Entry {
            kind: EntryKind::Dir,
            size: None,
            ..file(name, 0, 0)
        }
    }

    fn names(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| e.name.to_string_lossy().into_owned())
            .collect()
    }

    fn sorted(mut entries: Vec<Entry>, key: SortKey, descending: bool) -> Vec<String> {
        sort_entries(&mut entries, SortOrder { key, descending });
        names(&entries)
    }

    #[test]
    fn natural_numbers() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("file10", "file9"), Ordering::Greater);
        assert_eq!(natural_cmp("a", "a"), Ordering::Equal);
        assert_eq!(natural_cmp("", "a"), Ordering::Less);
        assert_eq!(natural_cmp("1", "a"), Ordering::Less);
    }

    #[test]
    fn natural_zero_padding_is_total() {
        assert_eq!(natural_cmp("a1", "a01"), Ordering::Less);
        assert_eq!(natural_cmp("a01", "a1"), Ordering::Greater);
        assert_eq!(natural_cmp("a01b", "a1c"), Ordering::Greater);
        assert_eq!(natural_cmp("0", "00"), Ordering::Less);
    }

    #[test]
    fn natural_huge_numbers_do_not_overflow() {
        let big = "9".repeat(40);
        let bigger = format!("1{}", "0".repeat(40));
        assert_eq!(natural_cmp(&big, &bigger), Ordering::Less);
    }

    #[test]
    fn folders_first_then_natural_case_insensitive() {
        let entries = vec![
            file("b10.txt", 1, 0),
            dir("Zeta"),
            file("B2.txt", 1, 0),
            dir("alpha"),
            file("a.txt", 1, 0),
        ];
        assert_eq!(
            sorted(entries, SortKey::Name, false),
            ["alpha", "Zeta", "a.txt", "B2.txt", "b10.txt"]
        );
    }

    #[test]
    fn descending_keeps_folders_first() {
        let entries = vec![file("a", 1, 0), dir("d1"), file("b", 1, 0), dir("d2")];
        assert_eq!(sorted(entries, SortKey::Name, true), ["d2", "d1", "b", "a"]);
    }

    #[test]
    fn nfd_hangul_sorts_like_nfc() {
        // "나" (NFC) vs "가" in NFD: 가 must still come first.
        let ga_nfd = "\u{1100}\u{1161}";
        let entries = vec![file("나", 1, 0), file(ga_nfd, 1, 0)];
        assert_eq!(sorted(entries, SortKey::Name, false), [ga_nfd, "나"]);
    }

    #[test]
    fn case_only_difference_is_stable() {
        let entries = vec![file("a", 1, 0), file("A", 1, 0)];
        assert_eq!(sorted(entries, SortKey::Name, false), ["A", "a"]);
    }

    #[test]
    fn by_size_with_name_tiebreak() {
        let entries = vec![
            file("big", 100, 0),
            file("b-small", 1, 0),
            file("a-small", 1, 0),
            dir("folder"),
        ];
        assert_eq!(
            sorted(entries.clone(), SortKey::Size, false),
            ["folder", "a-small", "b-small", "big"]
        );
        assert_eq!(
            sorted(entries, SortKey::Size, true),
            ["folder", "big", "a-small", "b-small"]
        );
    }

    #[test]
    fn by_extension_no_extension_first() {
        let entries = vec![
            file("z.rs", 1, 0),
            file("Makefile", 1, 0),
            file("a.TOML", 1, 0),
            file("b.md", 1, 0),
        ];
        assert_eq!(
            sorted(entries, SortKey::Extension, false),
            ["Makefile", "b.md", "z.rs", "a.TOML"]
        );
    }

    #[test]
    fn by_modified_unknown_first() {
        let mut unknown = file("unknown", 1, 0);
        unknown.modified = None;
        let entries = vec![file("new", 1, 200), unknown, file("old", 1, 100)];
        assert_eq!(
            sorted(entries, SortKey::Modified, false),
            ["unknown", "old", "new"]
        );
    }

    #[test]
    fn select_same_key_flips() {
        let o = SortOrder::default();
        assert!(o.select(SortKey::Name).descending);
        assert!(!o.select(SortKey::Name).select(SortKey::Name).descending);
        let by_size = o.select(SortKey::Name).select(SortKey::Size);
        assert_eq!(by_size.key, SortKey::Size);
        assert!(!by_size.descending);
    }
}
