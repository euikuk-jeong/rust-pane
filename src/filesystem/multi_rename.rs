//! Multi rename (`Ctrl+M`, M4): new names from masks, search/replace and
//! letter case ([`plan`], no file access), then the renames ([`execute`])
//! and taking them back ([`undo`]).
//!
//! Masks (case matters):
//! - `[N]` name without extension, `[N3]` its 3rd character, `[N2-5]`
//!   characters 2 to 5, `[N2-]` from the 2nd on. `[E]` the same for the
//!   extension (a folder has none: its whole name is `[N]`).
//! - `[C]` counter ([`Counter`]), `[P]` parent folder name.
//! - `[Y]` `[M]` `[D]` `[h]` `[m]` `[s]`: the item's modified time (local).
//! - `[[` is a literal `[`.
//!
//! Order: masks, then search/replace on the whole new name, then letter
//! case of name and extension. Text is NFC (macOS hands out NFD Hangul).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Datelike, Local, Timelike};
use regex::{NoExpand, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use super::name;
use super::ops::{self, OpError};
use crate::platform::names::{NameProblem, check_name};

/// What the multi rename window holds; saved as the last used values and
/// in presets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub name_mask: String,
    pub ext_mask: String,
    /// Empty: no search/replace.
    pub search: String,
    pub replace: String,
    /// `search` is a regular expression (`replace` may use `$1`).
    pub regex: bool,
    pub case_sensitive: bool,
    pub name_case: Case,
    pub ext_case: Case,
    pub counter: Counter,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            name_mask: "[N]".into(),
            ext_mask: "[E]".into(),
            search: String::new(),
            replace: String::new(),
            regex: false,
            case_sensitive: false,
            name_case: Case::Keep,
            ext_case: Case::Keep,
            counter: Counter::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Case {
    #[default]
    Keep,
    Lower,
    Upper,
    /// First letter upper, the rest lower.
    FirstUpper,
    /// Every word's first letter upper, the rest lower.
    Words,
}

impl Case {
    pub const ALL: [Case; 5] = [
        Case::Keep,
        Case::Lower,
        Case::Upper,
        Case::FirstUpper,
        Case::Words,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Case::Keep => "그대로",
            Case::Lower => "소문자",
            Case::Upper => "대문자",
            Case::FirstUpper => "첫 글자만 대문자",
            Case::Words => "단어마다 대문자",
        }
    }
}

/// `[C]`: `start`, `start + step`, ... in list order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Counter {
    pub start: u64,
    pub step: u64,
    /// Zero-padded to this many digits; 0 = as many as the largest number.
    pub digits: u32,
}

impl Default for Counter {
    fn default() -> Self {
        Self {
            start: 1,
            step: 1,
            digits: 0,
        }
    }
}

/// One file or folder to rename, in list order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The folder it is in: items of a search result list differ in it.
    pub folder: PathBuf,
    pub name: OsString,
    pub is_dir: bool,
    pub modified: Option<SystemTime>,
}

/// Rules that cannot be applied at all (nothing is planned).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleError {
    NameMask(String),
    ExtMask(String),
    Search(String),
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuleError::NameMask(m) => write!(f, "이름 마스크: {m}"),
            RuleError::ExtMask(m) => write!(f, "확장자 마스크: {m}"),
            RuleError::Search(m) => write!(f, "찾기: {m}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Gets the new name.
    Rename,
    /// The new name is the old one: left alone.
    Unchanged,
    /// The old name is not text (not UTF-8): left alone.
    NotText,
    /// The OS does not allow the new name.
    Invalid(NameProblem),
    /// Two items would get the same name (case ignored).
    Duplicate,
    /// Another file or folder in the folder has the new name.
    Exists,
}

impl Status {
    /// Nothing runs while any item has a blocking status.
    pub fn blocks(&self) -> bool {
        matches!(
            self,
            Status::Invalid(_) | Status::Duplicate | Status::Exists
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub folder: PathBuf,
    pub old: OsString,
    /// `None` when the old name is not text.
    pub new: Option<String>,
    pub status: Status,
}

/// Every name in each folder, hidden ones included, as
/// [`name::compare_key`].
pub type Existing = HashMap<PathBuf, HashSet<String>>;

/// Reads the names in the folders of `items`. A folder that cannot be read
/// has none here: the rename itself never overwrites.
pub fn read_existing(items: &[Item]) -> Existing {
    let mut existing = Existing::new();
    for item in items {
        if !existing.contains_key(&item.folder) {
            let entries = fs::read_dir(&item.folder).into_iter().flatten().flatten();
            let names = entries.map(|e| name::compare_key(&e.file_name())).collect();
            existing.insert(item.folder.clone(), names);
        }
    }
    existing
}

/// New names for `items`, numbered in list order. Names clash only within
/// one folder.
pub fn plan(items: &[Item], rules: &Rules, existing: &Existing) -> Result<Vec<Planned>, RuleError> {
    let compiled = Compiled::new(rules, items.len())?;
    // `[P]` goes into real names: no lossy text, only a name that is text.
    let parent_of = |item: &Item| match item.folder.file_name().unwrap_or_default().to_str() {
        Some(p) => Ok(p.nfc().collect::<String>()),
        None if compiled.uses_parent() => Err(RuleError::NameMask(
            "상위 폴더 이름을 텍스트로 읽을 수 없어 [P]를 쓸 수 없습니다".into(),
        )),
        None => Ok(String::new()),
    };
    let parents: Vec<String> = items.iter().map(parent_of).collect::<Result<_, _>>()?;
    let mut planned: Vec<Planned> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let Some(new) = compiled.new_name(item, i, &parents[i]) else {
                return Planned {
                    folder: item.folder.clone(),
                    old: item.name.clone(),
                    new: None,
                    status: Status::NotText,
                };
            };
            let old = name::display(&item.name);
            let status = if new == old {
                Status::Unchanged
            } else if let Err(problem) = check_name(OsStr::new(&new)) {
                Status::Invalid(problem)
            } else {
                Status::Rename
            };
            Planned {
                folder: item.folder.clone(),
                old: item.name.clone(),
                new: Some(new),
                status,
            }
        })
        .collect();

    // Names that stay or are taken: two of them alike is a duplicate.
    let place = |p: &Planned, n: &OsStr| (p.folder.clone(), name::compare_key(n));
    let mut counts: HashMap<(PathBuf, String), usize> = HashMap::new();
    for p in &planned {
        if let (Status::Rename | Status::Unchanged, Some(new)) = (&p.status, &p.new) {
            *counts.entry(place(p, OsStr::new(new))).or_default() += 1;
        }
    }
    // Names freed by this run: taking one is fine (done in two steps).
    let moving: HashSet<(PathBuf, String)> = planned
        .iter()
        .filter(|p| p.status == Status::Rename)
        .map(|p| place(p, &p.old))
        .collect();
    for p in &mut planned {
        let (Status::Rename, Some(new)) = (&p.status, &p.new) else {
            continue;
        };
        let key = place(p, OsStr::new(new));
        let taken = existing.get(&key.0).is_some_and(|n| n.contains(&key.1));
        if counts.get(&key).is_some_and(|&n| n > 1) {
            p.status = Status::Duplicate;
        } else if taken && !moving.contains(&key) {
            p.status = Status::Exists;
        }
    }
    Ok(planned)
}

/// Whether the plan can run: something to rename, nothing blocking.
pub fn runnable(planned: &[Planned]) -> bool {
    planned.iter().any(|p| p.status == Status::Rename) && !planned.iter().any(|p| p.status.blocks())
}

/// What to hand to [`execute`]: (path now, new name).
pub fn renames(planned: &[Planned]) -> Vec<(PathBuf, OsString)> {
    planned
        .iter()
        .filter(|p| p.status == Status::Rename)
        .filter_map(|p| Some((p.folder.join(&p.old), OsString::from(p.new.as_ref()?))))
        .collect()
}

struct Compiled<'a> {
    rules: &'a Rules,
    name: Vec<Token>,
    ext: Vec<Token>,
    search: Option<Regex>,
    digits: usize,
}

impl<'a> Compiled<'a> {
    fn new(rules: &'a Rules, count: usize) -> Result<Self, RuleError> {
        let name = parse_mask(&rules.name_mask).map_err(RuleError::NameMask)?;
        let ext = parse_mask(&rules.ext_mask).map_err(RuleError::ExtMask)?;
        let search = if rules.search.is_empty() {
            None
        } else {
            let pattern = if rules.regex {
                rules.search.clone()
            } else {
                regex::escape(&rules.search)
            };
            let re = RegexBuilder::new(&pattern)
                .case_insensitive(!rules.case_sensitive)
                .build()
                .map_err(|e| RuleError::Search(regex_message(&e)))?;
            Some(re)
        };
        let c = rules.counter;
        let digits = if c.digits > 0 {
            c.digits as usize
        } else {
            let last = c
                .start
                .saturating_add(c.step.saturating_mul(count.saturating_sub(1) as u64));
            last.to_string().len()
        };
        Ok(Self {
            rules,
            name,
            ext,
            search,
            digits,
        })
    }

    fn uses_parent(&self) -> bool {
        self.name
            .iter()
            .chain(&self.ext)
            .any(|t| *t == Token::Parent)
    }

    /// The new name of item number `index`; `None` if its name is not text.
    fn new_name(&self, item: &Item, index: usize, parent: &str) -> Option<String> {
        let full: String = item.name.to_str()?.nfc().collect();
        let (stem, ext) = split(&full, item.is_dir);
        let date = item.modified.map(DateTime::<Local>::from);
        let c = self.rules.counter;
        let counter = c.start.saturating_add(c.step.saturating_mul(index as u64));
        let fill = |tokens: &[Token]| -> String {
            let mut out = String::new();
            for t in tokens {
                match t {
                    Token::Text(s) => out.push_str(s),
                    Token::Name(span) => out.push_str(&span.cut(stem)),
                    Token::Ext(span) => out.push_str(&span.cut(ext.unwrap_or(""))),
                    Token::Counter => out.push_str(&format!("{counter:0w$}", w = self.digits)),
                    Token::Parent => out.push_str(parent),
                    Token::Date(part) => {
                        if let Some(d) = date {
                            out.push_str(&part.format(&d));
                        }
                    }
                }
            }
            out
        };
        let name_part = fill(&self.name);
        let ext_part = fill(&self.ext);
        let mut joined = if ext_part.is_empty() {
            name_part
        } else {
            format!("{name_part}.{ext_part}")
        };
        if let Some(re) = &self.search {
            let replace = self.rules.replace.as_str();
            joined = if self.rules.regex {
                re.replace_all(&joined, replace).into_owned()
            } else {
                re.replace_all(&joined, NoExpand(replace)).into_owned()
            };
        }
        let (stem, ext) = split(&joined, item.is_dir);
        let stem = self.rules.name_case.apply(stem);
        Some(match ext {
            Some(ext) => format!("{stem}.{}", self.rules.ext_case.apply(ext)),
            None => stem,
        })
    }
}

/// Last line of a regex error (the rest repeats the pattern).
fn regex_message(e: &regex::Error) -> String {
    let text = e.to_string();
    text.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(&text)
        .trim()
        .trim_start_matches("error: ")
        .to_string()
}

/// Name and extension. A folder, a dotfile (`.bashrc`) or a name without
/// a dot has no extension.
fn split(full: &str, is_dir: bool) -> (&str, Option<&str>) {
    match full.rfind('.') {
        Some(i) if i > 0 && !is_dir => (&full[..i], Some(&full[i + 1..])),
        _ => (full, None),
    }
}

impl Case {
    fn apply(self, s: &str) -> String {
        match self {
            Case::Keep => s.to_string(),
            Case::Lower => s.to_lowercase(),
            Case::Upper => s.to_uppercase(),
            Case::FirstUpper => {
                let lower = s.to_lowercase();
                let mut chars = lower.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().chain(chars).collect(),
                    None => String::new(),
                }
            }
            Case::Words => {
                let mut out = String::with_capacity(s.len());
                let mut word_start = true;
                for ch in s.chars() {
                    if word_start {
                        out.extend(ch.to_uppercase());
                    } else {
                        out.extend(ch.to_lowercase());
                    }
                    // An apostrophe stays inside a word ("don't").
                    word_start = !ch.is_alphanumeric() && ch != '\'';
                }
                out
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Text(String),
    Name(Span),
    Ext(Span),
    Counter,
    Parent,
    Date(DatePart),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DatePart {
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
}

impl DatePart {
    fn format(self, d: &DateTime<Local>) -> String {
        match self {
            DatePart::Year => format!("{:04}", d.year()),
            DatePart::Month => format!("{:02}", d.month()),
            DatePart::Day => format!("{:02}", d.day()),
            DatePart::Hour => format!("{:02}", d.hour()),
            DatePart::Minute => format!("{:02}", d.minute()),
            DatePart::Second => format!("{:02}", d.second()),
        }
    }
}

/// Characters `from..=to`, counted from 1; `to: None` = to the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    from: usize,
    to: Option<usize>,
}

impl Span {
    fn cut(self, text: &str) -> String {
        let take = self.to.map_or(usize::MAX, |to| to + 1 - self.from);
        text.chars().skip(self.from - 1).take(take).collect()
    }

    /// `""` whole, `"3"`, `"2-5"`, `"2-"`.
    fn parse(s: &str) -> Option<Span> {
        if s.is_empty() {
            return Some(Span { from: 1, to: None });
        }
        let num = |t: &str| {
            t.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| t.parse::<usize>().ok())
                .flatten()
                .filter(|&n| n >= 1)
        };
        let span = match s.split_once('-') {
            None => {
                let n = num(s)?;
                Span {
                    from: n,
                    to: Some(n),
                }
            }
            Some((a, "")) => Span {
                from: num(a)?,
                to: None,
            },
            Some((a, b)) => Span {
                from: num(a)?,
                to: Some(num(b)?),
            },
        };
        span.to.is_none_or(|to| to >= span.from).then_some(span)
    }
}

fn parse_mask(mask: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut text = String::new();
    let mut chars = mask.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '[' {
            text.push(c);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            text.push('[');
            continue;
        }
        let mut body = String::new();
        loop {
            match chars.next() {
                Some(']') => break,
                Some(c) => body.push(c),
                None => return Err(format!("[{body} 를 닫는 ] 가 없습니다")),
            }
        }
        if !text.is_empty() {
            tokens.push(Token::Text(std::mem::take(&mut text)));
        }
        tokens.push(token(&body).ok_or_else(|| format!("알 수 없는 마스크 [{body}]"))?);
    }
    if !text.is_empty() {
        tokens.push(Token::Text(text));
    }
    Ok(tokens)
}

fn token(body: &str) -> Option<Token> {
    Some(match body {
        "C" => Token::Counter,
        "P" => Token::Parent,
        "Y" => Token::Date(DatePart::Year),
        "M" => Token::Date(DatePart::Month),
        "D" => Token::Date(DatePart::Day),
        "h" => Token::Date(DatePart::Hour),
        "m" => Token::Date(DatePart::Minute),
        "s" => Token::Date(DatePart::Second),
        _ => {
            let (kind, rest) = body.split_at_checked(1)?;
            let span = Span::parse(rest)?;
            match kind {
                "N" => Token::Name(span),
                "E" => Token::Ext(span),
                _ => return None,
            }
        }
    })
}

/// One rename done on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub from: PathBuf,
    pub to: PathBuf,
    /// The renamed file right after the step: undo skips it if the file
    /// under `to` is no longer this one.
    pub stamp: Option<Stamp>,
}

/// What tells a file apart from another one put under the same name
/// later (a rename keeps all of it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    is_dir: bool,
    /// Files only: a folder changes when its contents do.
    len: Option<u64>,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::symlink_metadata(path).ok()?;
    let is_dir = meta.is_dir();
    Some(Stamp {
        is_dir,
        len: (!is_dir).then_some(meta.len()),
        modified: if is_dir { None } else { meta.modified().ok() },
        created: meta.created().ok(),
    })
}

/// What [`execute`] did: the steps (to undo them) and the first failure,
/// where it stopped.
#[derive(Debug, Default)]
pub struct Run {
    pub steps: Vec<Step>,
    /// The item (old name) that failed.
    pub failed: Option<(OsString, OpError)>,
}

impl Run {
    /// Items that have their new name.
    pub fn renamed(&self) -> usize {
        renamed(&self.steps)
    }
}

/// Items `steps` gave their new name.
pub fn renamed(steps: &[Step]) -> usize {
    steps.iter().filter(|s| !is_temp(&s.to)).count()
}

/// Old path → new path of each item `steps` renamed.
pub fn final_paths(steps: &[Step]) -> HashMap<PathBuf, PathBuf> {
    let mut origin_of_temp: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut paths = HashMap::new();
    for s in steps {
        let origin = origin_of_temp
            .remove(&s.from)
            .unwrap_or_else(|| s.from.clone());
        if is_temp(&s.to) {
            origin_of_temp.insert(s.to.clone(), origin);
        } else {
            paths.insert(origin, s.to.clone());
        }
    }
    paths
}

/// Start of the temporary names of the two-step renames.
const TEMP_PREFIX: &str = ".rust-pane-rename-";

fn is_temp(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(TEMP_PREFIX))
}

/// Renames each (path, new name) in its folder, one folder after the
/// other, never overwriting. Stops at the first failure: the rest stays;
/// [`undo`] the steps to take the whole run back.
pub fn execute(renames: &[(PathBuf, OsString)]) -> Run {
    let mut folders: Vec<(&Path, Vec<(OsString, OsString)>)> = Vec::new();
    for (path, new) in renames {
        let (Some(dir), Some(old)) = (path.parent(), path.file_name()) else {
            continue;
        };
        let pair = (old.to_os_string(), new.clone());
        match folders.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, pairs)) => pairs.push(pair),
            None => folders.push((dir, vec![pair])),
        }
    }
    let mut run = Run::default();
    for (dir, pairs) in folders {
        let one = execute_in(dir, &pairs);
        run.steps.extend(one.steps);
        run.failed = one.failed;
        if run.failed.is_some() {
            break;
        }
    }
    run
}

/// Renames in `dir`. A new name that an item of the
/// run still holds (swaps, a change of letter case only) goes through a
/// temporary name first. After a failure items still under a temporary
/// name get their old name back.
fn execute_in(dir: &Path, renames: &[(OsString, OsString)]) -> Run {
    let mut run = execute_steps(dir, renames);
    if run.failed.is_some() {
        restore_temps(&mut run);
    }
    run
}

/// After a failure: temporary names back to the old ones, their steps
/// dropped. A temporary name that cannot go back keeps its step.
fn restore_temps(run: &mut Run) {
    let finished: HashSet<PathBuf> = run.steps.iter().map(|s| s.from.clone()).collect();
    let stuck: Vec<Step> = run
        .steps
        .iter()
        .filter(|s| is_temp(&s.to) && !finished.contains(&s.to))
        .cloned()
        .collect();
    for s in stuck {
        let Some(old_name) = s.from.file_name() else {
            continue;
        };
        if ops::rename(&s.to, old_name).is_ok() {
            run.steps.retain(|x| x != &s);
        }
    }
}

fn execute_steps(dir: &Path, renames: &[(OsString, OsString)]) -> Run {
    let old_keys: HashSet<String> = renames.iter().map(|(o, _)| name::compare_key(o)).collect();
    let mut run = Run::default();
    let mut direct = Vec::new();
    let mut through_temp = Vec::new();
    for (i, (old, new)) in renames.iter().enumerate() {
        if !old_keys.contains(&name::compare_key(new)) {
            direct.push(i);
            continue;
        }
        let temp = match temp_name(dir, i) {
            Ok(t) => t,
            Err(e) => {
                run.failed = Some((old.clone(), e.into()));
                return run;
            }
        };
        if !step(&mut run, dir.join(old), &temp, old) {
            return run;
        }
        through_temp.push((i, dir.join(temp)));
    }
    // Plain renames first: their old names are what the others take.
    for i in direct {
        let (old, new) = &renames[i];
        if !step(&mut run, dir.join(old), new, old) {
            return run;
        }
    }
    for (i, temp) in through_temp {
        let (old, new) = &renames[i];
        if !step(&mut run, temp, new, old) {
            return run;
        }
    }
    run
}

fn step(run: &mut Run, from: PathBuf, new_name: &OsStr, item: &OsStr) -> bool {
    match ops::rename(&from, new_name) {
        Ok(to) => {
            let stamp = stamp(&to);
            run.steps.push(Step { from, to, stamp });
            true
        }
        Err(e) => {
            run.failed = Some((item.to_os_string(), e));
            false
        }
    }
}

fn temp_name(dir: &Path, index: usize) -> std::io::Result<OsString> {
    let base = format!("{TEMP_PREFIX}{}-{index}", std::process::id());
    for n in 0..1000 {
        let candidate = if n == 0 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        if fs::symlink_metadata(dir.join(&candidate)).is_err() {
            return Ok(candidate.into());
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no free temporary name",
    ))
}

/// What [`undo`] did.
#[derive(Debug, Default)]
pub struct Undone {
    /// Items back under their old name.
    pub restored: usize,
    /// Items left as they are: the file under the new name is gone or
    /// another one, the old name was taken since, or the undo stopped.
    pub failed: Vec<(PathBuf, OpError)>,
    /// Path before the undo → restored path.
    pub moved: HashMap<PathBuf, PathBuf>,
}

/// Takes `steps` back: each item from where it is now to its old name, as
/// one more run per folder (swaps through temporary names, never
/// overwriting). Items changed since are skipped.
pub fn undo(steps: &[Step]) -> Undone {
    let mut done = Undone::default();
    // Where each item is now (last step's `to`): its old name and stamp.
    let mut now: HashMap<PathBuf, (OsString, Option<Stamp>)> = HashMap::new();
    for s in steps {
        let origin = match now.remove(&s.from) {
            Some((origin, _)) => origin,
            None => s.from.file_name().unwrap_or_default().to_os_string(),
        };
        now.insert(s.to.clone(), (origin, s.stamp.clone()));
    }
    let mut folders: BTreeMap<PathBuf, Vec<(PathBuf, OsString, Option<Stamp>)>> = BTreeMap::new();
    for (path, (origin, stamp)) in now {
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        folders.entry(dir).or_default().push((path, origin, stamp));
    }
    for (dir, mut items) in folders {
        items.sort_by(|a, b| a.0.cmp(&b.0));
        undo_in(&dir, items, &mut done);
    }
    done
}

/// [`undo`] in one folder: (path now, old name, stamp) of each item.
fn undo_in(dir: &Path, items: Vec<(PathBuf, OsString, Option<Stamp>)>, done: &mut Undone) {
    // The file under the new name must still be the renamed one.
    let mut back = Vec::new();
    for (path, origin, recorded) in items {
        if recorded.is_none() || stamp(&path) != recorded {
            let changed = OpError::Io {
                kind: std::io::ErrorKind::NotFound,
                message: "그사이 바뀌었거나 없어졌습니다".into(),
            };
            done.failed.push((path, changed));
        } else {
            back.push((path, origin));
        }
    }
    // An old name taken since by something outside the undo: skip.
    let freed: HashSet<String> = back
        .iter()
        .filter_map(|(p, _)| p.file_name())
        .map(name::compare_key)
        .collect();
    let mut renames = Vec::new();
    for (path, origin) in back {
        let taken = fs::symlink_metadata(dir.join(&origin)).is_ok()
            && !freed.contains(&name::compare_key(&origin));
        match path.file_name() {
            Some(current) if !taken => renames.push((current.to_os_string(), origin)),
            _ => done.failed.push((path, OpError::AlreadyExists)),
        }
    }

    let run = execute_in(dir, &renames);
    done.restored += run.renamed();
    let restored = final_paths(&run.steps);
    if let Some((_, e)) = &run.failed {
        for (current, _) in &renames {
            let path = dir.join(current);
            if !restored.contains_key(&path) {
                done.failed.push((path, e.clone()));
            }
        }
    }
    done.moved.extend(restored);
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use tempfile::TempDir;

    /// [`plan`] with every item in one folder named `parent`.
    fn plan_in(
        items: &[Item],
        parent: &OsStr,
        rules: &Rules,
        existing: &HashSet<String>,
    ) -> Result<Vec<Planned>, RuleError> {
        let mut items = items.to_vec();
        for item in &mut items {
            item.folder = parent.into();
        }
        let existing = Existing::from([(parent.into(), existing.clone())]);
        plan(&items, rules, &existing)
    }

    fn file(name: &str) -> Item {
        Item {
            folder: PathBuf::new(),
            name: name.into(),
            is_dir: false,
            modified: None,
        }
    }

    fn rules(name_mask: &str, ext_mask: &str) -> Rules {
        Rules {
            name_mask: name_mask.into(),
            ext_mask: ext_mask.into(),
            ..Rules::default()
        }
    }

    /// New names in order (`?` when there is none).
    fn new_names(items: &[Item], r: &Rules) -> Vec<String> {
        plan_in(items, OsStr::new("photos"), r, &HashSet::new())
            .unwrap()
            .into_iter()
            .map(|p| p.new.unwrap_or_else(|| "?".into()))
            .collect()
    }

    fn statuses(items: &[Item], r: &Rules, existing: &[&str]) -> Vec<Status> {
        let existing = existing
            .iter()
            .map(|n| name::compare_key(OsStr::new(n)))
            .collect();
        plan_in(items, OsStr::new("d"), r, &existing)
            .unwrap()
            .into_iter()
            .map(|p| p.status)
            .collect()
    }

    #[test]
    fn default_rules_change_nothing() {
        let items = [file("a.txt"), file("b"), file(".bashrc")];
        assert_eq!(
            statuses(&items, &Rules::default(), &["a.txt", "b", ".bashrc"]),
            [Status::Unchanged, Status::Unchanged, Status::Unchanged]
        );
        assert!(!runnable(
            &plan_in(&items, OsStr::new("d"), &Rules::default(), &HashSet::new()).unwrap()
        ));
    }

    #[test]
    fn name_and_extension_ranges() {
        let items = [file("abcdef.jpeg")];
        let got = |n: &str, e: &str| new_names(&items, &rules(n, e)).remove(0);
        assert_eq!(got("[N2-4]", "[E]"), "bcd.jpeg");
        assert_eq!(got("[N3]", "[E]"), "c.jpeg");
        assert_eq!(got("[N4-]", "[E1-3]"), "def.jpe");
        // Past the end: what there is.
        assert_eq!(got("[N5-99]", "[E9]"), "ef");
        assert_eq!(got("x[[1]_[N]", "[E]"), "x[1]_abcdef.jpeg");
        // Characters, not bytes.
        assert_eq!(
            new_names(&[file("가나다.txt")], &rules("[N2]", "[E]")),
            ["나.txt"]
        );
    }

    #[test]
    fn folders_have_no_extension() {
        let dir = Item {
            folder: PathBuf::new(),
            name: "v1.2".into(),
            is_dir: true,
            modified: None,
        };
        assert_eq!(new_names(&[dir], &rules("[N]_old", "[E]")), ["v1.2_old"]);
    }

    #[test]
    fn counter_parent_and_date() {
        let items: Vec<Item> = (0..12).map(|i| file(&format!("f{i}.png"))).collect();
        let got = new_names(&items, &rules("[P]_[C]", "[E]"));
        assert_eq!(got[0], "photos_01.png", "auto: two digits for 12");
        assert_eq!(got[11], "photos_12.png");
        let mut r = rules("[C]", "[E]");
        r.counter = Counter {
            start: 10,
            step: 5,
            digits: 4,
        };
        assert_eq!(new_names(&items[..2], &r), ["0010.png", "0015.png"]);

        let when = Local.with_ymd_and_hms(2024, 3, 5, 7, 8, 9).unwrap();
        let item = Item {
            modified: Some(when.into()),
            ..file("img.jpg")
        };
        assert_eq!(
            new_names(&[item], &rules("[Y]-[M]-[D] [h][m][s]", "[E]")),
            ["2024-03-05 070809.jpg"]
        );
        // No time known: empty.
        assert_eq!(
            new_names(&[file("a.jpg")], &rules("[Y]a", "[E]")),
            ["a.jpg"]
        );
    }

    #[test]
    fn search_and_replace() {
        let items = [file("IMG_001.JPG"), file("img_002.jpg")];
        let mut r = Rules {
            search: "img_".into(),
            replace: "photo-".into(),
            ..Rules::default()
        };
        assert_eq!(new_names(&items, &r), ["photo-001.JPG", "photo-002.jpg"]);
        r.case_sensitive = true;
        assert_eq!(new_names(&items, &r), ["IMG_001.JPG", "photo-002.jpg"]);
        // Plain text: `.` and `$1` mean themselves.
        r = Rules {
            search: ".".into(),
            replace: "$1".into(),
            ..Rules::default()
        };
        assert_eq!(new_names(&[file("a.b.c")], &r), ["a$1b$1c"]);
        r = Rules {
            search: r"(\w+)_(\d+)".into(),
            replace: "${2}_$1".into(),
            regex: true,
            ..Rules::default()
        };
        assert_eq!(new_names(&items[..1], &r), ["001_IMG.JPG"]);
    }

    #[test]
    fn letter_case_per_part() {
        let r = Rules {
            name_case: Case::Words,
            ext_case: Case::Lower,
            ..Rules::default()
        };
        assert_eq!(
            new_names(&[file("my DON'T stop-me.JPG")], &r),
            ["My Don't Stop-Me.jpg"]
        );
        let r = Rules {
            name_case: Case::FirstUpper,
            ext_case: Case::Upper,
            ..Rules::default()
        };
        assert_eq!(
            new_names(&[file("hELLO wORLD.txt")], &r),
            ["Hello world.TXT"]
        );
    }

    #[test]
    fn bad_rules_are_errors() {
        let items = [file("a")];
        let err = |r: Rules| plan_in(&items, OsStr::new("d"), &r, &HashSet::new()).unwrap_err();
        assert!(matches!(err(rules("[N", "[E]")), RuleError::NameMask(_)));
        assert!(matches!(err(rules("[X]", "[E]")), RuleError::NameMask(_)));
        assert!(matches!(
            err(rules("[N3-1]", "[E]")),
            RuleError::NameMask(_)
        ));
        assert!(matches!(err(rules("[N0]", "[E]")), RuleError::NameMask(_)));
        assert!(matches!(err(rules("[N]", "[e]")), RuleError::ExtMask(_)));
        let r = Rules {
            search: "(".into(),
            regex: true,
            ..Rules::default()
        };
        assert!(matches!(err(r), RuleError::Search(_)));
    }

    #[test]
    fn statuses_block_clashes_and_bad_names() {
        // Both become "x.txt": duplicates.
        let items = [file("a.txt"), file("b.txt")];
        let r = rules("x", "[E]");
        assert_eq!(
            statuses(&items, &r, &[]),
            [Status::Duplicate, Status::Duplicate]
        );
        // Another file (not in the run) has the name, case ignored.
        let r = rules("[N]_1", "[E]");
        let got = statuses(&items, &r, &["a.txt", "b.txt", "A_1.TXT"]);
        assert_eq!(got, [Status::Exists, Status::Rename]);
        // A name the run frees is fine: 1 -> 2, 2 -> 3.
        let mut r = rules("[C]", "[E]");
        r.counter.start = 2;
        let got = statuses(&[file("1.txt"), file("2.txt")], &r, &["1.txt", "2.txt"]);
        assert_eq!(got, [Status::Rename, Status::Rename]);
        // Empty name and a slash.
        let got = statuses(&[file("a"), file("b")], &rules("[N2]", ""), &[]);
        assert_eq!(got[0], Status::Invalid(NameProblem::Empty));
        let got = statuses(&[file("a")], &rules("x/y", ""), &[]);
        assert!(matches!(
            got[0],
            Status::Invalid(NameProblem::ForbiddenChar('/'))
        ));
        assert!(!runnable(
            &plan_in(
                &[file("a")],
                OsStr::new("d"),
                &rules("", ""),
                &HashSet::new()
            )
            .unwrap()
        ));
    }

    #[test]
    fn nfd_name_left_as_is_is_unchanged() {
        let nfd = "\u{1107}\u{1161}\u{1102}\u{1161}.txt"; // 바나.txt
        let got = plan_in(
            &[file(nfd)],
            OsStr::new("d"),
            &Rules::default(),
            &HashSet::new(),
        )
        .unwrap();
        assert_eq!(got[0].status, Status::Unchanged);
        assert_eq!(got[0].new.as_deref(), Some("바나.txt"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn name_not_text_is_left_alone() {
        use std::os::unix::ffi::OsStringExt;
        let item = Item {
            folder: PathBuf::new(),
            name: OsString::from_vec(vec![b'a', 0xff]),
            is_dir: false,
            modified: None,
        };
        let got = plan_in(
            &[item, file("b")],
            OsStr::new("d"),
            &rules("x[N]", "[E]"),
            &HashSet::new(),
        )
        .unwrap();
        assert_eq!(got[0].status, Status::NotText);
        assert_eq!(got[1].status, Status::Rename);
        assert!(runnable(&got));
        // A parent that is not text: `[P]` refused (no lossy text in real
        // names), other masks fine.
        let parent = OsString::from_vec(vec![b'p', 0xff]);
        let err = plan_in(
            &[file("b")],
            &parent,
            &rules("[P]_[N]", ""),
            &HashSet::new(),
        );
        assert!(matches!(err, Err(RuleError::NameMask(_))));
        assert!(plan_in(&[file("b")], &parent, &rules("x[N]", ""), &HashSet::new()).is_ok());
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn touch(dir: &Path, names: &[&str]) {
        for n in names {
            fs::write(dir.join(n), n.as_bytes()).unwrap();
        }
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        list.iter().map(|(a, b)| (a.into(), b.into())).collect()
    }

    #[test]
    fn execute_and_undo_plain_renames() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        touch(dir, &["a.txt", "b.txt", "keep.txt"]);
        let run = execute_in(dir, &pairs(&[("a.txt", "1.txt"), ("b.txt", "2.txt")]));
        assert!(run.failed.is_none());
        assert_eq!(run.renamed(), 2);
        assert_eq!(names_in(dir), ["1.txt", "2.txt", "keep.txt"]);
        // Content went with the name.
        assert_eq!(fs::read(dir.join("1.txt")).unwrap(), b"a.txt");
        let undone = undo(&run.steps);
        assert_eq!((undone.restored, undone.failed.len()), (2, 0));
        assert_eq!(names_in(dir), ["a.txt", "b.txt", "keep.txt"]);
    }

    #[test]
    fn swaps_chains_and_case_only_go_through_temp_names() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        touch(dir, &["a", "b", "c", "x"]);
        // a <-> b swap; x takes c's name while c moves on to d.
        let list = pairs(&[("a", "b"), ("b", "a"), ("c", "d"), ("x", "c")]);
        let run = execute_in(dir, &list);
        assert!(run.failed.is_none(), "{:?}", run.failed);
        assert_eq!(run.renamed(), 4);
        assert_eq!(names_in(dir), ["a", "b", "c", "d"]);
        assert_eq!(fs::read(dir.join("a")).unwrap(), b"b");
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"a");
        assert_eq!(fs::read(dir.join("c")).unwrap(), b"x");
        assert_eq!(fs::read(dir.join("d")).unwrap(), b"c");
        let undone = undo(&run.steps);
        assert_eq!(undone.restored, 4);
        assert_eq!(names_in(dir), ["a", "b", "c", "x"]);
        assert_eq!(fs::read(dir.join("a")).unwrap(), b"a");

        let run = execute_in(dir, &pairs(&[("a", "A")]));
        assert!(run.failed.is_none(), "{:?}", run.failed);
        assert_eq!(names_in(dir), ["A", "b", "c", "x"]);
        assert_eq!(final_paths(&run.steps)[&dir.join("a")], dir.join("A"));
    }

    #[test]
    fn new_names_follow_temp_steps() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        touch(dir, &["a", "b", "c"]);
        let run = execute_in(dir, &pairs(&[("a", "b"), ("b", "a"), ("c", "z")]));
        let paths = final_paths(&run.steps);
        assert_eq!(paths.len(), 3);
        for (old, new) in [("a", "b"), ("b", "a"), ("c", "z")] {
            assert_eq!(paths[&dir.join(old)], dir.join(new));
        }
    }

    /// A failure after the temporary step leaves no temporary names: those
    /// items get their old names back; finished ones keep the new names.
    #[test]
    fn failure_leaves_no_temporary_names() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        touch(dir, &["a", "b", "late"]);
        // a <-> b go through temp names first; then `q` (gone) fails.
        let run = execute_in(dir, &pairs(&[("a", "b"), ("b", "a"), ("q", "late")]));
        assert!(run.failed.is_some());
        assert_eq!(names_in(dir), ["a", "b", "late"]);
        assert!(run.steps.is_empty(), "{:?}", run.steps);
        assert_eq!(fs::read(dir.join("a")).unwrap(), b"a");
    }

    #[test]
    fn failure_stops_and_undo_takes_back_what_was_done() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        touch(dir, &["a", "b", "taken"]);
        // `b -> taken`: the name appeared after planning. Never overwritten.
        let run = execute_in(dir, &pairs(&[("a", "1"), ("b", "taken")]));
        let (item, err) = run.failed.clone().unwrap();
        assert_eq!(item, "b");
        assert_eq!(err, OpError::AlreadyExists);
        assert_eq!(run.renamed(), 1);
        assert_eq!(fs::read(dir.join("taken")).unwrap(), b"taken");
        undo(&run.steps);
        assert_eq!(names_in(dir), ["a", "b", "taken"]);
        // A missing item fails too.
        let run = execute_in(dir, &pairs(&[("gone", "x")]));
        assert!(run.failed.is_some());
        assert!(run.steps.is_empty());
    }

    #[test]
    fn undo_skips_what_changed_since() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        touch(dir, &["a", "b"]);
        let run = execute_in(dir, &pairs(&[("a", "1"), ("b", "2")]));
        // Since then: "1" renamed by hand, "b" made again.
        fs::rename(dir.join("1"), dir.join("one")).unwrap();
        touch(dir, &["b"]);
        let undone = undo(&run.steps);
        assert_eq!(undone.restored, 0);
        assert_eq!(undone.failed.len(), 2);
        assert_eq!(names_in(dir), ["2", "b", "one"]);
    }

    /// Another file saved under the new name since is not the renamed one:
    /// undo leaves it alone (and still takes back the rest).
    #[test]
    fn undo_skips_another_file_under_the_new_name() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        touch(dir, &["a.txt", "b.txt"]);
        let run = execute_in(dir, &pairs(&[("a.txt", "1.txt"), ("b.txt", "2.txt")]));
        fs::remove_file(dir.join("1.txt")).unwrap();
        fs::write(dir.join("1.txt"), b"unrelated, longer content").unwrap();
        let undone = undo(&run.steps);
        assert_eq!((undone.restored, undone.failed.len()), (1, 1));
        assert_eq!(names_in(dir), ["1.txt", "b.txt"]);
        assert_eq!(
            fs::read(dir.join("1.txt")).unwrap(),
            b"unrelated, longer content"
        );
    }

    /// Undo of a swap swaps back; a case-only change whose old name was
    /// taken since stays as it is, never under a temporary name.
    #[test]
    fn undo_of_swaps_and_blocked_case_change() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        touch(dir, &["a", "b"]);
        let run = execute_in(dir, &pairs(&[("a", "b"), ("b", "a")]));
        assert_eq!(undo(&run.steps).restored, 2);
        assert_eq!(fs::read(dir.join("a")).unwrap(), b"a");

        // Case-sensitive file systems only: `x` again next to `X`.
        if cfg!(target_os = "linux") {
            touch(dir, &["x"]);
            let run = execute_in(dir, &pairs(&[("x", "X")]));
            assert!(run.failed.is_none());
            touch(dir, &["x"]);
            let undone = undo(&run.steps);
            assert_eq!((undone.restored, undone.failed.len()), (0, 1));
            assert_eq!(names_in(dir), ["X", "a", "b", "x"]);
        }
    }

    /// Items of a search result list: each folder has its own names, the
    /// numbers run through, and one undo takes all of it back.
    #[test]
    fn items_in_several_folders() {
        let t = TempDir::new().unwrap();
        let (one, two) = (t.path().join("one"), t.path().join("two"));
        for dir in [&one, &two] {
            fs::create_dir(dir).unwrap();
        }
        let files = [one.join("a.txt"), one.join("b.txt"), two.join("a.txt")];
        for f in &files {
            fs::write(f, f.to_str().unwrap()).unwrap();
        }
        fs::write(two.join("same.txt"), b"other").unwrap();
        let items: Vec<Item> = files
            .iter()
            .map(|f| Item {
                folder: f.parent().unwrap().into(),
                name: f.file_name().unwrap().into(),
                is_dir: false,
                modified: None,
            })
            .collect();
        let existing = read_existing(&items);
        let statuses = |r: &Rules| -> Vec<Status> {
            let planned = plan(&items, r, &existing).unwrap();
            planned.into_iter().map(|p| p.status).collect()
        };
        // One name for all: twice in `one`, taken in `two`.
        assert_eq!(
            statuses(&rules("same", "[E]")),
            [Status::Duplicate, Status::Duplicate, Status::Exists]
        );
        // The same new name in two folders is no clash.
        let mut swap = rules("[N]", "[E]");
        swap.search = "a.txt".into();
        swap.replace = "z.txt".into();
        assert_eq!(
            statuses(&swap),
            [Status::Rename, Status::Unchanged, Status::Rename]
        );

        let planned = plan(&items, &rules("[P]_[C]", "[E]"), &existing).unwrap();
        let run = execute(&renames(&planned));
        assert!(run.failed.is_none());
        let after = [
            one.join("one_1.txt"),
            one.join("one_2.txt"),
            two.join("two_3.txt"),
        ];
        let moved = final_paths(&run.steps);
        for (before, now) in files.iter().zip(&after) {
            assert_eq!(&moved[before], now);
            assert_eq!(fs::read(now).unwrap(), before.to_str().unwrap().as_bytes());
        }
        let undone = undo(&run.steps);
        assert_eq!((undone.restored, undone.failed.len()), (3, 0));
        for (before, now) in files.iter().zip(&after) {
            assert_eq!(&undone.moved[now], before);
            assert!(before.is_file() && !now.exists());
        }
    }

    /// A failure in a later folder keeps what the earlier one did, for the
    /// undo; folders after it are not touched.
    #[test]
    fn a_failure_stops_before_the_next_folder() {
        let t = TempDir::new().unwrap();
        let dir = |n: &str| t.path().join(n);
        for d in ["1", "2", "3"] {
            fs::create_dir(dir(d)).unwrap();
        }
        fs::write(dir("1").join("a"), b"1").unwrap();
        fs::write(dir("3").join("a"), b"3").unwrap();
        let all = ["1", "2", "3"].map(|d| (dir(d).join("a"), OsString::from("b")));
        let run = execute(&all);
        assert_eq!(run.failed.as_ref().unwrap().0, "a");
        assert_eq!(run.renamed(), 1);
        assert!(dir("1").join("b").exists() && dir("3").join("a").exists());
        assert_eq!(undo(&run.steps).restored, 1);
        assert!(dir("1").join("a").exists());
    }
}
