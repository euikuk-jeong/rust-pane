//! Where the main window is, for the settings file: its normal size and
//! position, and whether it is maximized.

use std::time::{Duration, Instant};

use crate::config::WindowGeometry;

/// A size or position counts once the window has kept it this long.
/// Maximizing is animated on macOS: the sizes on the way are not ones the
/// user chose (E2E v0.7.5 M13: one of them was saved as the normal size).
const SETTLE: Duration = Duration::from_millis(500);

/// The window's place as last seen, in OS logical points. `None`: not
/// known (Wayland has no position).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub size: Option<[f32; 2]>,
    pub pos: Option<[f32; 2]>,
}

#[derive(Debug)]
pub struct WindowState {
    /// What to save; `None` until the window was seen (and nothing was
    /// saved before).
    geometry: Option<WindowGeometry>,
    /// A new normal place and when it was first seen.
    moving: Option<(Place, Instant)>,
}

impl WindowState {
    pub fn new(saved: Option<WindowGeometry>) -> Self {
        Self {
            geometry: saved,
            moving: None,
        }
    }

    pub fn geometry(&self) -> Option<WindowGeometry> {
        self.geometry
    }

    /// The window is minimized or full screen: its place does not count.
    pub fn away(&mut self) {
        self.moving = None;
    }

    /// The window as it is in this frame. Returns when to look again, if
    /// it has to be seen once more: an idle app draws no frames, and the
    /// last one may still show a place on the way.
    pub fn seen(&mut self, place: Place, maximized: bool, now: Instant) -> Option<Duration> {
        let mut g = self.geometry.unwrap_or_default();
        g.maximized = maximized;
        let mut again = None;
        if maximized {
            // The normal place stays the one to return to.
            self.moving = None;
        } else {
            let since = match self.moving {
                Some((p, since)) if p == place => since,
                _ => now,
            };
            let kept = now.duration_since(since);
            let mut settled = g;
            if let Some([w, h]) = place.size {
                (settled.width, settled.height) = (w, h);
            }
            if let Some([x, y]) = place.pos {
                (settled.x, settled.y) = (Some(x), Some(y));
            }
            if settled == g {
                self.moving = None;
            } else if kept >= SETTLE {
                self.moving = None;
                g = settled;
            } else {
                self.moving = Some((place, since));
                again = Some(SETTLE - kept);
            }
        }
        self.geometry = Some(g);
        again
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NORMAL: Place = Place {
        size: Some([1173.0, 780.0]),
        pos: Some([100.0, 50.0]),
    };

    fn place(w: f32, h: f32) -> Place {
        Place {
            size: Some([w, h]),
            pos: Some([0.0, 32.0]),
        }
    }

    /// A window that stood at [`NORMAL`], and the time.
    fn settled() -> (WindowState, Instant) {
        let mut w = WindowState::new(None);
        let t = Instant::now();
        assert_eq!(w.seen(NORMAL, false, t), Some(SETTLE));
        let t = t + SETTLE;
        assert_eq!(w.seen(NORMAL, false, t), None);
        (w, t)
    }

    fn size(w: &WindowState) -> (f32, f32, bool) {
        let g = w.geometry().unwrap();
        (g.width, g.height, g.maximized)
    }

    #[test]
    fn a_kept_place_is_recorded() {
        let (mut w, t) = settled();
        let g = w.geometry().unwrap();
        assert_eq!((g.width, g.height), (1173.0, 780.0));
        assert_eq!((g.x, g.y), (Some(100.0), Some(50.0)));
        // Nothing new: no more frames asked for.
        assert_eq!(w.seen(NORMAL, false, t + SETTLE), None);
    }

    /// E2E v0.7.5 M13: the frames of the zoom animation, the last of them
    /// long before the next frame (idle app).
    #[test]
    fn sizes_on_the_way_to_maximized_are_not_the_normal_size() {
        let (mut w, t) = settled();
        let ms = Duration::from_millis;
        assert!(w.seen(place(1400.0, 860.0), false, t + ms(50)).is_some());
        let again = w.seen(place(1708.0, 942.0), false, t + ms(200));
        assert_eq!(again, Some(SETTLE));
        assert_eq!(size(&w), (1173.0, 780.0, false));
        assert_eq!(w.seen(place(1728.0, 962.0), true, t + ms(900)), None);
        assert_eq!(size(&w), (1173.0, 780.0, true));
        // Back: the same on the way down.
        assert!(w.seen(place(1500.0, 900.0), false, t + ms(5000)).is_some());
        assert_eq!(size(&w), (1173.0, 780.0, false));
        assert_eq!(w.seen(NORMAL, false, t + ms(5200)), None);
        assert_eq!(size(&w), (1173.0, 780.0, false));
    }

    #[test]
    fn waits_only_for_the_rest_of_the_time() {
        let (mut w, t) = settled();
        let ms = Duration::from_millis;
        assert_eq!(w.seen(place(900.0, 600.0), false, t), Some(SETTLE));
        let again = w.seen(place(900.0, 600.0), false, t + ms(200));
        assert_eq!(again, Some(SETTLE - ms(200)));
        assert_eq!(w.seen(place(900.0, 600.0), false, t + SETTLE), None);
        assert_eq!(size(&w), (900.0, 600.0, false));
    }

    #[test]
    fn started_maximized_keeps_the_saved_place() {
        let saved = WindowGeometry {
            width: 1173.0,
            height: 780.0,
            x: Some(100.0),
            y: Some(50.0),
            maximized: true,
        };
        let mut w = WindowState::new(Some(saved));
        assert_eq!(w.seen(place(1728.0, 962.0), true, Instant::now()), None);
        assert_eq!(w.geometry(), Some(saved));
    }

    #[test]
    fn an_unknown_position_keeps_the_old_one() {
        let (mut w, t) = settled();
        let only_size = Place {
            size: Some([900.0, 600.0]),
            pos: None,
        };
        w.seen(only_size, false, t);
        w.seen(only_size, false, t + SETTLE);
        let g = w.geometry().unwrap();
        assert_eq!((g.width, g.x), (900.0, Some(100.0)));
    }

    #[test]
    fn full_screen_and_minimized_do_not_count() {
        let (mut w, t) = settled();
        w.seen(place(1600.0, 900.0), false, t);
        w.away();
        // Seen anew after it: the time starts again.
        let again = w.seen(place(1600.0, 900.0), false, t + SETTLE);
        assert_eq!(again, Some(SETTLE));
        assert_eq!(size(&w), (1173.0, 780.0, false));
    }
}
