//! The jobs window (2026-12-21, batch 2 item 5): copy/move/delete progress
//! in a window of its own instead of a bottom dock. Modeless: it opens
//! without taking the focus, can go behind the main window, and the app
//! goes on working meanwhile.

use eframe::egui::{self, Key, Modifiers, Pos2, Rect, Vec2};

use super::dialogs::{self, PanelAction};
use super::tasks::Tasks;
use super::theme::Palette;

/// About the room for one running job, its title row and progress bar; the
/// exact height depends on the font ([`Fit`]).
const SIZE: Vec2 = Vec2::new(460.0, 60.0);
const MIN_SIZE: Vec2 = Vec2::new(320.0, 48.0);
/// The window grows with its content up to here; longer lists scroll.
const MAX_HEIGHT: f32 = 260.0;
/// Gap to the main window's edges when it first opens.
const MARGIN: f32 = 24.0;

pub struct JobsWindow {
    viewport: egui::ViewportId,
    /// Where it opens (screen points) and its size, fixed while it is
    /// shown: a builder that changes every frame would move the window
    /// back each frame.
    place: Option<(Pos2, Vec2)>,
    /// Where it was last seen, kept for the next opening (E2E jobswindow
    /// J3: a moved window came back at the first place).
    seen: Option<(Pos2, Vec2)>,
    fit: Fit,
    /// Shown last frame.
    open: bool,
    /// Bring it to the front on the next frame (badge, `Ctrl+J`).
    raise: bool,
}

impl JobsWindow {
    pub fn new() -> Self {
        Self {
            viewport: egui::ViewportId::from_hash_of("jobs-window"),
            place: None,
            seen: None,
            fit: Fit::default(),
            open: false,
            raise: false,
        }
    }

    /// Asked for by the user: shown and brought to the front.
    pub fn raise(&mut self) {
        self.raise = true;
    }

    /// Not drawn this frame: the window is gone, and opens next time
    /// where it was last.
    pub fn hide(&mut self) {
        self.open = false;
    }

    /// Draws the window; the actions of its buttons, `Hide` when closed
    /// (its `×` or `Esc`).
    pub fn show(&mut self, ctx: &egui::Context, tasks: &Tasks, pal: &Palette) -> Vec<PanelAction> {
        if !std::mem::replace(&mut self.open, true) || self.place.is_none() {
            let main = ctx.input(|i| i.viewport().outer_rect);
            // Placed as if at its full height: it grows downward.
            let full = Vec2::new(SIZE.x, MAX_HEIGHT);
            let place = self
                .seen
                .unwrap_or_else(|| (first_position(main, full), SIZE));
            self.place = Some(place);
            self.fit.asked(place.1.y);
        }
        let (at, size) = self.place.unwrap_or((Pos2::ZERO, SIZE));
        if std::mem::take(&mut self.raise) {
            ctx.send_viewport_cmd_to(self.viewport, egui::ViewportCommand::Focus);
        }
        let title = format!("작업 ({})", tasks.list.len());
        let builder = egui::ViewportBuilder::default()
            .with_title(&title)
            .with_inner_size(size)
            .with_min_inner_size(MIN_SIZE)
            .with_position(at)
            // Opening must not take the keyboard from the list.
            .with_active(false);
        let mut actions = Vec::new();
        ctx.show_viewport_immediate(self.viewport, builder, |ctx, class| {
            if class == egui::ViewportClass::Embedded {
                let mut open = true;
                egui::Window::new(title.clone())
                    .id(egui::Id::new("jobs-embedded"))
                    .open(&mut open)
                    .default_size(SIZE)
                    .show(ctx, |ui| actions = dialogs::job_list(ui, tasks, pal).0);
                if !open {
                    actions.push(PanelAction::Hide);
                }
                return;
            }
            let info = ctx.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect));
            if let (Some(outer), Some(inner)) = info {
                // A list scrolled to its end is moved back into a larger
                // window only on the next frame: until then it is blank.
                if self.seen.is_some_and(|(_, size)| size != inner.size()) {
                    ctx.request_repaint();
                }
                self.seen = Some((outer.min, inner.size()));
            }
            if ctx.input(|i| i.viewport().close_requested())
                || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            {
                actions.push(PanelAction::Hide);
            }
            let frame = egui::Frame::central_panel(&ctx.style());
            let margin = frame.total_margin().sum().y;
            let content = egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
                let (done, height) = dialogs::job_list(ui, tasks, pal);
                actions.extend(done);
                height
            });
            let want = (content.inner + margin)
                .ceil()
                .clamp(MIN_SIZE.y, MAX_HEIGHT);
            if let Some(inner) = info.1 {
                if let Some(height) = self.fit.step(inner.height(), want) {
                    let size = Vec2::new(inner.width(), height);
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                }
            }
        });
        actions
    }
}

/// Keeps the window as high as its content, until the user gives it a
/// height: that one stays, for as long as the app runs.
#[derive(Debug, Default)]
struct Fit {
    /// The height last asked for, and the frames left to wait for it (the
    /// OS resizes later, and may round or refuse).
    waiting: Option<(f32, u8)>,
    /// The height last asked for, not asked for again: when the OS gives
    /// another one, asking every frame would not end.
    last: f32,
    /// The height the window took: another one is the user's.
    settled: Option<f32>,
    by_user: bool,
}

impl Fit {
    /// Heights closer than this are the same (rounding to pixels).
    const SAME: f32 = 2.0;
    const WAIT: u8 = 30;

    fn asked(&mut self, height: f32) {
        self.waiting = Some((height, Self::WAIT));
        self.last = height;
    }

    /// The window is `shown` high and its content needs `want`: the
    /// height to ask for, if any.
    fn step(&mut self, shown: f32, want: f32) -> Option<f32> {
        let same = |a: f32, b: f32| (a - b).abs() <= Self::SAME;
        if self.by_user {
            return None;
        }
        if let Some((height, left)) = self.waiting {
            if !same(shown, height) && left > 0 {
                self.waiting = Some((height, left - 1));
                return None;
            }
            self.waiting = None;
            self.settled = Some(shown);
        }
        if self.settled.is_some_and(|s| !same(shown, s)) {
            self.by_user = true;
            return None;
        }
        // A little too low is not enough: it would scroll by that little.
        if want == self.last || same(shown, want) && shown + 0.5 >= want {
            return None;
        }
        self.asked(want);
        Some(want)
    }
}

/// Bottom right inside the main window `main` (screen points), so it is
/// seen and does not cover the lists' tops; the screen origin when the
/// main window's place is not known.
fn first_position(main: Option<Rect>, size: Vec2) -> Pos2 {
    match main {
        Some(r) => Pos2::new(
            (r.right() - size.x - MARGIN).max(r.left()),
            (r.bottom() - size.y - MARGIN * 2.0).max(r.top()),
        ),
        None => Pos2::new(MARGIN, MARGIN),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn height_follows_the_content_until_the_user_resizes() {
        let mut fit = Fit::default();
        fit.asked(58.0);
        // Opening: not yet at its height.
        assert_eq!(fit.step(40.0, 58.0), None);
        assert_eq!(fit.step(58.4, 58.0), None);
        // A second job: asked once, while the OS has not resized yet.
        assert_eq!(fit.step(58.4, 110.0), Some(110.0));
        assert_eq!(fit.step(58.4, 110.0), None);
        assert_eq!(fit.step(110.0, 110.0), None);
        // Back to one.
        assert_eq!(fit.step(110.0, 58.0), Some(58.0));
        assert_eq!(fit.step(58.0, 58.0), None);
        // The font needs a little more than it opened with.
        assert_eq!(fit.step(58.0, 59.0), Some(59.0));
        assert_eq!(fit.step(59.0, 59.0), None);
        // Dragged by the user: left alone, also when opened again.
        assert_eq!(fit.step(90.0, 58.0), None);
        assert_eq!(fit.step(200.0, 110.0), None);
        fit.asked(200.0);
        assert_eq!(fit.step(200.0, 58.0), None);
    }

    #[test]
    fn a_height_the_os_refuses_is_not_the_users() {
        let mut fit = Fit::default();
        fit.asked(58.0);
        for _ in 0..Fit::WAIT {
            assert_eq!(fit.step(70.0, 58.0), None);
        }
        // Settled there: not asked again, nor taken for the user's.
        assert_eq!(fit.step(70.0, 58.0), None);
        assert_eq!(fit.step(70.0, 58.0), None);
        assert!(!fit.by_user);
        assert_eq!(fit.step(70.0, 110.0), Some(110.0));
    }

    /// The window height that shows `report` (or a running job) whole.
    fn needed(report: Option<crate::filesystem::ops::transfer::Report>) -> f32 {
        let ctx = egui::Context::default();
        super::super::fonts::install(&ctx);
        super::super::theme::install_style(&ctx, Default::default());
        let mut tasks = Tasks::default();
        tasks.add(super::super::tasks::Task {
            id: 1,
            kind: super::super::tasks::TaskKind::Copy,
            count: 1,
            dest: Some("/대상".into()),
            stamp: None,
            started: true,
            progress: Default::default(),
            ask: None,
            cancelling: false,
            report,
        });
        let mut need = 0.0;
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                let frame = egui::Frame::central_panel(&ctx.style());
                let margin = frame.total_margin().sum().y;
                egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
                    let pal = Palette::of(false, Default::default());
                    need = dialogs::job_list(ui, &tasks, &pal).1 + margin;
                });
            });
        }
        need
    }

    /// One running job fills the window it opens with: nothing to scroll,
    /// no empty room under it.
    #[test]
    fn opens_as_high_as_one_job() {
        let need = needed(None);
        // The OS fonts differ a little in height.
        assert!((need - SIZE.y).abs() <= 8.0, "{need}");
    }

    /// Windows E2E J6: the OS's long text for files in use took two lines
    /// each, and the sixth was cut off.
    #[test]
    fn six_files_in_use_show_whole() {
        use crate::filesystem::ops::{OpError, transfer};
        let failed = (1..=6).map(|i| transfer::Failure {
            path: format!("/s/f{i}.txt").into(),
            error: OpError::Io {
                kind: std::io::ErrorKind::ResourceBusy,
                message: "긴 문구 ".repeat(20),
            },
        });
        let need = needed(Some(transfer::Report {
            failed: failed.collect(),
            ..Default::default()
        }));
        assert!(need <= MAX_HEIGHT, "{need}");
    }

    #[test]
    fn opens_bottom_right_inside_the_main_window() {
        let main = Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(1200.0, 800.0));
        let size = Vec2::new(460.0, 260.0);
        let p = first_position(Some(main), size);
        assert_eq!(p, Pos2::new(1300.0 - 460.0 - 24.0, 850.0 - 260.0 - 48.0));
        // A small main window: not left of or above it.
        let small = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(300.0, 200.0));
        assert_eq!(first_position(Some(small), size), Pos2::new(10.0, 20.0));
        assert_eq!(first_position(None, size), Pos2::new(24.0, 24.0));
    }
}
