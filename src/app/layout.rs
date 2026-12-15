//! Window layout rules (sidebar, pane split, highlighted place). Pure, so
//! they can be tested without a window.

use std::path::{Path, PathBuf};

use crate::config::SPLIT_RANGE;

/// Below this window width the sidebar folds away (setting unchanged).
pub const SIDEBAR_MIN_WINDOW_WIDTH: f32 = 900.0;
/// Width of the draggable divider between the panes.
pub const DIVIDER_WIDTH: f32 = 6.0;

/// Whether the sidebar is drawn this frame.
pub fn sidebar_shown(setting: bool, window_width: f32) -> bool {
    setting && window_width >= SIDEBAR_MIN_WINDOW_WIDTH
}

/// Left and right pane widths for a pane area `total` wide.
pub fn pane_widths(total: f32, split: f32) -> (f32, f32) {
    let usable = (total - DIVIDER_WIDTH).max(0.0);
    let left = (usable * split.clamp(SPLIT_RANGE.0, SPLIT_RANGE.1)).round();
    (left, usable - left)
}

/// Split ratio for the divider dragged to `x` (from the pane area's left
/// edge), kept inside [`SPLIT_RANGE`].
pub fn split_at(x: f32, total: f32) -> f32 {
    let usable = total - DIVIDER_WIDTH;
    if usable <= 0.0 || !x.is_finite() {
        return 0.5;
    }
    ((x - DIVIDER_WIDTH / 2.0) / usable).clamp(SPLIT_RANGE.0, SPLIT_RANGE.1)
}

/// The place `current` is in: the deepest of `places` that is `current`
/// or one of its ancestors (whole components, so `/home/ab` is not in
/// `/home/a`). Ties go to the first. `None` if none contains it.
pub fn best_match(places: &[PathBuf], current: &Path) -> Option<usize> {
    places
        .iter()
        .enumerate()
        .filter(|(_, p)| current.starts_with(p))
        .max_by(|(ia, a), (ib, b)| {
            let (da, db) = (a.components().count(), b.components().count());
            // Equal depth: the earlier index wins.
            da.cmp(&db).then(ib.cmp(ia))
        })
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn sidebar_folds_on_narrow_window() {
        assert!(sidebar_shown(true, 900.0));
        assert!(!sidebar_shown(true, 899.0));
        assert!(!sidebar_shown(false, 1600.0));
    }

    #[test]
    fn widths_follow_split_and_sum_to_usable() {
        let (l, r) = pane_widths(1006.0, 0.5);
        assert_eq!((l, r), (500.0, 500.0));
        let (l, r) = pane_widths(1006.0, 0.3);
        assert_eq!(l + r, 1000.0);
        assert_eq!(l, 300.0);
    }

    #[test]
    fn widths_clamp_split_and_tiny_area() {
        let (l, _) = pane_widths(1006.0, 0.0);
        assert_eq!(l, (1000.0 * SPLIT_RANGE.0).round());
        assert_eq!(pane_widths(2.0, 0.5), (0.0, 0.0));
    }

    #[test]
    fn split_from_drag_position() {
        assert_eq!(split_at(503.0, 1006.0), 0.5);
        assert_eq!(split_at(-50.0, 1006.0), SPLIT_RANGE.0);
        assert_eq!(split_at(5000.0, 1006.0), SPLIT_RANGE.1);
        assert_eq!(split_at(10.0, 4.0), 0.5);
        assert_eq!(split_at(f32::NAN, 1006.0), 0.5);
    }

    #[test]
    fn best_match_is_deepest_ancestor() {
        let places = [p("/"), p("/home/u"), p("/home/u/작업"), p("/Volumes/USB")];
        assert_eq!(best_match(&places, &p("/home/u/작업/src")), Some(2));
        assert_eq!(best_match(&places, &p("/home/u")), Some(1));
        assert_eq!(best_match(&places, &p("/etc")), Some(0));
        assert_eq!(best_match(&places, &p("/Volumes/USB/a")), Some(3));
    }

    #[test]
    fn best_match_compares_whole_components() {
        let places = [p("/home/a")];
        assert_eq!(best_match(&places, &p("/home/ab")), None);
    }

    #[test]
    fn best_match_tie_takes_first() {
        let places = [p("/home/u"), p("/x"), p("/home/u")];
        assert_eq!(best_match(&places, &p("/home/u/d")), Some(0));
        assert_eq!(best_match(&[], &p("/a")), None);
    }
}
