//! Item layout of the list and thumbnail views, and how the arrow keys
//! move the cursor in each view. Pure, so it can be tested.
//!
//! - Details: one item per row; `←/→` do nothing.
//! - List: items flow down, then into the next column (column-major);
//!   `←/→` jump a column.
//! - Thumbnails: items flow right, then into the next row (row-major);
//!   `↑/↓` jump a row.

use super::keys::Move;

/// How far each key moves the cursor in the current view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Steps {
    /// `↑/↓`: 1, or a row of thumbnails.
    pub vertical: usize,
    /// `←/→`: `None` in the details view.
    pub horizontal: Option<usize>,
    /// `PageUp/PageDown`: about a screenful.
    pub page: usize,
}

impl Default for Steps {
    fn default() -> Self {
        Self {
            vertical: 1,
            horizontal: None,
            page: 1,
        }
    }
}

/// Where the cursor goes from `cur` (of `count` items) for `to`.
pub fn target(cur: usize, count: usize, to: Move, s: Steps) -> usize {
    let Some(last) = count.checked_sub(1) else {
        return 0;
    };
    let cur = cur.min(last);
    match to {
        Move::Up => step(cur, last, s.vertical, false),
        Move::Down => step(cur, last, s.vertical, true),
        Move::Left => s.horizontal.map_or(cur, |n| step(cur, last, n, false)),
        Move::Right => s.horizontal.map_or(cur, |n| step(cur, last, n, true)),
        Move::PageUp => cur.saturating_sub(s.page.max(1)),
        Move::PageDown => (cur + s.page.max(1)).min(last),
        Move::Home => 0,
        Move::End => last,
    }
}

/// One item steps stop at the ends. A block step (a column of the list,
/// a row of thumbnails) stays put at the first block; past the end it
/// lands on the last item if that is in a later block (a short last
/// column or row), else stays.
fn step(cur: usize, last: usize, n: usize, forward: bool) -> usize {
    let n = n.max(1);
    if n == 1 {
        return if forward {
            (cur + 1).min(last)
        } else {
            cur.saturating_sub(1)
        };
    }
    if !forward {
        return cur.checked_sub(n).unwrap_or(cur);
    }
    if cur + n <= last {
        cur + n
    } else if cur / n < last / n {
        last
    } else {
        cur
    }
}

/// Width of each list column: its widest item, kept in `min..=max`.
/// `item_widths` in list order, `rows` items per column.
pub fn list_columns(item_widths: &[f32], rows: usize, min: f32, max: f32) -> Vec<f32> {
    item_widths
        .chunks(rows.max(1))
        .map(|col| col.iter().copied().fold(min, f32::max).min(max))
        .collect()
}

/// Items per line that fit `width`: at least one.
pub fn fit_count(width: f32, item: f32) -> usize {
    if item <= 0.0 {
        return 1;
    }
    ((width / item).floor() as usize).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(page: usize) -> Steps {
        Steps {
            vertical: 1,
            horizontal: None,
            page,
        }
    }

    #[test]
    fn details_moves_rows_and_ignores_left_right() {
        let s = details(10);
        assert_eq!(target(5, 20, Move::Up, s), 4);
        assert_eq!(target(0, 20, Move::Up, s), 0);
        assert_eq!(target(19, 20, Move::Down, s), 19);
        assert_eq!(target(5, 20, Move::Left, s), 5);
        assert_eq!(target(5, 20, Move::Right, s), 5);
        assert_eq!(target(5, 20, Move::PageDown, s), 15);
        assert_eq!(target(15, 20, Move::PageDown, s), 19);
        assert_eq!(target(5, 20, Move::PageUp, s), 0);
        assert_eq!(target(5, 20, Move::End, s), 19);
        assert_eq!(target(5, 0, Move::Down, s), 0, "empty list");
    }

    /// 10 items, 4 per column: columns [0..4] [4..8] [8..10].
    #[test]
    fn list_left_right_jump_columns() {
        let s = Steps {
            vertical: 1,
            horizontal: Some(4),
            page: 8,
        };
        assert_eq!(target(1, 10, Move::Right, s), 5);
        assert_eq!(target(5, 10, Move::Right, s), 9);
        // Row 3 of column 1 has no neighbour in the short last column.
        assert_eq!(target(7, 10, Move::Right, s), 9);
        assert_eq!(target(9, 10, Move::Right, s), 9, "last column");
        assert_eq!(target(9, 10, Move::Left, s), 5);
        assert_eq!(target(2, 10, Move::Left, s), 2, "first column");
        // Up/down run through the column ends.
        assert_eq!(target(3, 10, Move::Down, s), 4);
        assert_eq!(target(4, 10, Move::Up, s), 3);
    }

    /// 10 thumbnails, 4 per row: rows [0..4] [4..8] [8..10].
    #[test]
    fn thumbnails_up_down_jump_rows() {
        let s = Steps {
            vertical: 4,
            horizontal: Some(1),
            page: 8,
        };
        assert_eq!(target(1, 10, Move::Down, s), 5);
        assert_eq!(target(6, 10, Move::Down, s), 9, "short last row");
        assert_eq!(target(9, 10, Move::Down, s), 9);
        assert_eq!(target(2, 10, Move::Up, s), 2, "first row");
        assert_eq!(target(6, 10, Move::Up, s), 2);
        assert_eq!(target(3, 10, Move::Right, s), 4);
        assert_eq!(target(9, 10, Move::Right, s), 9);
        assert_eq!(target(0, 10, Move::Left, s), 0);
    }

    #[test]
    fn list_column_widths() {
        let w = [10.0, 50.0, 30.0, 300.0, 5.0];
        assert_eq!(list_columns(&w, 2, 20.0, 200.0), [50.0, 200.0, 20.0]);
        assert_eq!(list_columns(&[], 2, 20.0, 200.0), Vec::<f32>::new());
        assert_eq!(
            list_columns(&w, 0, 0.0, 1000.0),
            [10.0, 50.0, 30.0, 300.0, 5.0]
        );
    }

    #[test]
    fn fit_at_least_one() {
        assert_eq!(fit_count(500.0, 120.0), 4);
        assert_eq!(fit_count(50.0, 120.0), 1);
        assert_eq!(fit_count(50.0, 0.0), 1);
    }
}
