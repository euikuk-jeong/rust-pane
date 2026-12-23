//! Window layout rules (sidebar, pane split, highlighted place). Pure, so
//! they can be tested without a window.

use std::path::{Path, PathBuf};

use crate::config::{COLUMN_WIDTH_RANGE, ColumnWidths, SPLIT_RANGE};

/// Below this window width the sidebar folds away (setting unchanged).
pub const SIDEBAR_MIN_WINDOW_WIDTH: f32 = 900.0;
/// Width of the draggable divider between the panes.
pub const DIVIDER_WIDTH: f32 = 6.0;

/// Whether the sidebar is drawn this frame.
pub fn sidebar_shown(setting: bool, window_width: f32) -> bool {
    setting && window_width >= SIDEBAR_MIN_WINDOW_WIDTH
}

/// The sidebar setting after its key; `None` in a window too narrow for
/// the sidebar, where a change would not be seen.
pub fn sidebar_toggled(setting: bool, window_width: f32) -> Option<bool> {
    (window_width >= SIDEBAR_MIN_WINDOW_WIDTH).then_some(!setting)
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

/// The name column never gets narrower than this; columns past the
/// pane's right edge are clipped instead.
pub const NAME_MIN_WIDTH: f32 = 80.0;

/// Column x edges in a row from `left` to `right`: name, extension, size
/// and modified start at `[0..4]`, `[4]` is where modified ends. The three
/// fixed columns sit at the right; the name column takes the rest.
pub fn column_edges(left: f32, right: f32, w: ColumnWidths) -> [f32; 5] {
    let ext = (right - w.extension - w.size - w.modified).max(left + NAME_MIN_WIDTH);
    let size = ext + w.extension;
    let modified = size + w.size;
    [left, ext, size, modified, modified + w.modified]
}

/// Width of a fixed column whose left edge is dragged to `x`; dragging
/// left widens it. `right` is the column's right edge when the drag
/// started, kept for the whole drag: the live edge moves with the width
/// once the name column is at its minimum, and reading it back would make
/// the width run away. The edge never goes left of `name_left` plus
/// [`NAME_MIN_WIDTH`].
pub fn dragged_width(right: f32, x: f32, name_left: f32, current: f32) -> f32 {
    if !x.is_finite() || !right.is_finite() {
        return current;
    }
    let (lo, hi) = COLUMN_WIDTH_RANGE;
    let room = right - (name_left + NAME_MIN_WIDTH);
    (right - x).clamp(lo, room.min(hi).max(lo))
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
    fn columns_sit_right_and_name_takes_rest() {
        let w = ColumnWidths::default();
        let e = column_edges(10.0, 600.0, w);
        assert_eq!(e[4], 600.0);
        assert_eq!(e[3], 600.0 - w.modified);
        assert_eq!(e[2], e[3] - w.size);
        assert_eq!(e[1], e[2] - w.extension);
        assert_eq!(e[0], 10.0);
    }

    #[test]
    fn narrow_pane_keeps_name_min_and_pushes_columns_out() {
        let w = ColumnWidths::default();
        let e = column_edges(0.0, 200.0, w);
        assert_eq!(e[1], NAME_MIN_WIDTH);
        assert_eq!(e[4], NAME_MIN_WIDTH + w.extension + w.size + w.modified);
        assert!(e[4] > 200.0);
    }

    #[test]
    fn drag_widens_leftward_within_range() {
        assert_eq!(dragged_width(500.0, 420.0, 0.0, 64.0), 80.0);
        assert_eq!(dragged_width(500.0, 499.0, 0.0, 64.0), COLUMN_WIDTH_RANGE.0);
        assert_eq!(
            dragged_width(900.0, -900.0, 0.0, 64.0),
            COLUMN_WIDTH_RANGE.1
        );
        assert_eq!(dragged_width(500.0, f32::NAN, 0.0, 64.0), 64.0);
    }

    #[test]
    fn drag_stops_at_name_minimum() {
        // Right edge 300, name starts at 0: the edge may go down to 80.
        assert_eq!(dragged_width(300.0, 10.0, 0.0, 64.0), 220.0);
        assert_eq!(dragged_width(300.0, -500.0, 0.0, 64.0), 220.0);
        // No room at all: the column keeps the minimum width.
        assert_eq!(dragged_width(90.0, 0.0, 0.0, 64.0), COLUMN_WIDTH_RANGE.0);
    }

    #[test]
    fn held_pointer_gives_stable_width_in_narrow_pane() {
        // Regression: with the name column at its minimum, feeding the
        // live right edge back each frame grew the width every frame.
        // With the right edge fixed at drag start, frames agree.
        let mut w = ColumnWidths::default();
        let (left, right) = (0.0, 300.0);
        let start_right = column_edges(left, right, w)[2];
        let x = left + 60.0;
        let first = dragged_width(start_right, x, left, w.extension);
        for _ in 0..10 {
            w.extension = dragged_width(start_right, x, left, w.extension);
        }
        assert_eq!(w.extension, first);
        assert!(column_edges(left, right, w)[1] >= left + NAME_MIN_WIDTH);
    }

    #[test]
    fn sidebar_key_needs_a_wide_window() {
        let min = SIDEBAR_MIN_WINDOW_WIDTH;
        assert_eq!(sidebar_toggled(true, min), Some(false));
        assert_eq!(sidebar_toggled(false, min), Some(true));
        assert_eq!(sidebar_toggled(true, min - 1.0), None);
        assert_eq!(sidebar_toggled(false, min - 1.0), None);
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
