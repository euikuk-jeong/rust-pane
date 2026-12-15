//! Quick search state: typed text, IME composition, timeout, failure flag.
//! Time is passed in, so the rules are testable without waiting.

use std::time::{Duration, Instant};

use super::pane::TabState;
use crate::filesystem::matcher::normalize_query;

/// No input for this long ends the search (paused while composing).
pub const TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, Default)]
pub struct QuickSearch {
    /// Accepted text, normalized.
    query: String,
    /// IME composition in progress (not yet committed).
    preedit: String,
    last_input: Option<Instant>,
    /// The last input matched nothing and was rejected.
    pub failed: bool,
}

impl QuickSearch {
    pub fn is_active(&self) -> bool {
        !self.query.is_empty() || !self.preedit.is_empty()
    }

    pub fn is_composing(&self) -> bool {
        !self.preedit.is_empty()
    }

    /// Text for the status bar: accepted text plus composition.
    pub fn text(&self) -> String {
        format!("{}{}", self.query, self.preedit)
    }

    pub fn end(&mut self) {
        *self = Self::default();
    }

    /// Typed or IME-committed text. Moves the cursor to the first match
    /// from the cursor on; rejects the text if nothing matches.
    pub fn type_text(&mut self, tab: &mut TabState, text: &str, now: Instant) {
        self.preedit.clear();
        self.last_input = Some(now);
        let candidate = format!("{}{}", self.query, normalize_query(text));
        match tab.find_match(&candidate, false, tab.cursor(), true) {
            Some(row) => {
                tab.set_cursor(row);
                self.query = candidate;
                self.failed = false;
            }
            None => self.failed = true,
        }
    }

    /// IME composition changed. Follows it live; an empty preedit means
    /// the composition was cancelled (the app passes egui's
    /// `ImeEvent::Disabled` as one).
    pub fn compose(&mut self, tab: &mut TabState, preedit: &str, now: Instant) {
        self.last_input = Some(now);
        self.preedit = normalize_query(preedit);
        if self.preedit.is_empty() {
            self.failed = false;
            return;
        }
        let candidate = self.text();
        match tab.find_match(&candidate, true, tab.cursor(), true) {
            Some(row) => {
                tab.set_cursor(row);
                self.failed = false;
            }
            None => self.failed = true,
        }
    }

    /// `Backspace`: drops the last accepted character. Ends the search when
    /// nothing is left. The cursor stays (it still matches a shorter prefix).
    pub fn backspace(&mut self, now: Instant) {
        self.query.pop();
        self.failed = false;
        self.last_input = Some(now);
        if self.query.is_empty() {
            self.end();
        }
    }

    /// `↑`/`↓`: previous/next entry with the same prefix.
    pub fn step(&mut self, tab: &mut TabState, forward: bool, now: Instant) {
        self.last_input = Some(now);
        let n = tab.row_count().max(1);
        let from = if forward {
            (tab.cursor() + 1) % n
        } else {
            (tab.cursor() + n - 1) % n
        };
        if let Some(row) = tab.find_match(&self.query, false, from, forward) {
            tab.set_cursor(row);
        }
    }

    /// Ends the search after [`TIMEOUT`] without input, unless composing.
    /// Returns how long until the next check is needed.
    pub fn tick(&mut self, now: Instant) -> Option<Duration> {
        if !self.is_active() || !self.preedit.is_empty() {
            return None;
        }
        let since = now.duration_since(self.last_input?);
        if since >= TIMEOUT {
            self.end();
            None
        } else {
            Some(TIMEOUT - since)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::listing::{Entry, EntryKind, Listing};

    fn tab() -> TabState {
        let mut tab = TabState::new("/s".into());
        tab.navigate("/s".into(), None, 1);
        let entries = ["apple", "banana", "berry", "바나나", "바다"]
            .into_iter()
            .map(|n| Entry {
                name: n.into(),
                kind: EntryKind::File,
                is_symlink: false,
                hidden: false,
                size: Some(1),
                modified: None,
            })
            .collect();
        tab.apply(
            1,
            Ok(Listing {
                path: "/s".into(),
                entries,
                skipped: 0,
            }),
            false,
        );
        tab
    }

    fn cursor_name(tab: &TabState) -> String {
        tab.cursor_entry()
            .map(|e| e.name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "..".into())
    }

    #[test]
    fn typing_moves_cursor_and_rejects_misses() {
        let mut t = tab();
        let mut qs = QuickSearch::default();
        let now = Instant::now();
        qs.type_text(&mut t, "B", now);
        assert!(qs.is_active());
        assert_eq!(cursor_name(&t), "banana");
        qs.type_text(&mut t, "e", now);
        assert_eq!(cursor_name(&t), "berry");
        qs.type_text(&mut t, "z", now);
        assert!(qs.failed);
        assert_eq!(qs.text(), "be", "rejected char not added");
        assert_eq!(cursor_name(&t), "berry");
    }

    #[test]
    fn first_char_miss_keeps_search_inactive() {
        let mut t = tab();
        let mut qs = QuickSearch::default();
        qs.type_text(&mut t, "z", Instant::now());
        assert!(qs.failed);
        assert!(!qs.is_active());
    }

    #[test]
    fn step_cycles_same_prefix() {
        let mut t = tab();
        let mut qs = QuickSearch::default();
        let now = Instant::now();
        qs.type_text(&mut t, "b", now);
        qs.step(&mut t, true, now);
        assert_eq!(cursor_name(&t), "berry");
        qs.step(&mut t, true, now);
        assert_eq!(cursor_name(&t), "banana", "wraps");
        qs.step(&mut t, false, now);
        assert_eq!(cursor_name(&t), "berry");
    }

    #[test]
    fn backspace_shortens_then_ends() {
        let mut t = tab();
        let mut qs = QuickSearch::default();
        let now = Instant::now();
        qs.type_text(&mut t, "b", now);
        qs.type_text(&mut t, "e", now);
        qs.backspace(now);
        assert_eq!(qs.text(), "b");
        qs.backspace(now);
        assert!(!qs.is_active());
    }

    #[test]
    fn ime_composition_follows_live() {
        let mut t = tab();
        let mut qs = QuickSearch::default();
        let now = Instant::now();
        qs.compose(&mut t, "ㅂ", now);
        assert_eq!(cursor_name(&t), "바나나");
        qs.compose(&mut t, "바", now);
        qs.compose(&mut t, "반", now);
        assert!(!qs.failed, "반 may become 바나");
        assert_eq!(cursor_name(&t), "바나나");
        // IME commits 바 and starts composing 나.
        qs.type_text(&mut t, "바", now);
        qs.compose(&mut t, "나", now);
        assert_eq!(cursor_name(&t), "바나나");
        // Changing the composed syllable re-searches from the cursor.
        qs.compose(&mut t, "다", now);
        assert!(!qs.failed);
        assert_eq!(cursor_name(&t), "바다");
        qs.compose(&mut t, "도", now);
        assert!(qs.failed);
        assert_eq!(cursor_name(&t), "바다", "cursor stays on a miss");
    }

    #[test]
    fn timeout_ends_unless_composing() {
        let mut t = tab();
        let mut qs = QuickSearch::default();
        let start = Instant::now();
        qs.type_text(&mut t, "a", start);
        assert!(qs.tick(start + Duration::from_millis(500)).is_some());
        assert!(qs.is_active());
        qs.tick(start + TIMEOUT);
        assert!(!qs.is_active());

        qs.compose(&mut t, "ㅂ", start);
        assert_eq!(qs.tick(start + TIMEOUT * 3), None);
        assert!(qs.is_active(), "composing pauses the timer");
    }

    #[test]
    fn empty_preedit_cancels_composition() {
        let mut t = tab();
        let mut qs = QuickSearch::default();
        let now = Instant::now();
        qs.compose(&mut t, "ㅂ", now);
        qs.compose(&mut t, "", now);
        assert!(!qs.is_active());
    }
}
