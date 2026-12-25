//! The jobs window (2026-12-21, batch 2 item 5): copy/move/delete progress
//! in a window of its own instead of a bottom dock. Modeless: it opens
//! without taking the focus, can go behind the main window, and the app
//! goes on working meanwhile.

use eframe::egui::{self, Key, Modifiers, Pos2, Rect, Vec2};

use super::dialogs::{self, PanelAction};
use super::tasks::Tasks;
use super::theme::Palette;

const SIZE: Vec2 = Vec2::new(460.0, 260.0);
const MIN_SIZE: Vec2 = Vec2::new(320.0, 140.0);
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
            self.place = Some(
                self.seen
                    .unwrap_or_else(|| (first_position(main, SIZE), SIZE)),
            );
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
                    .show(ctx, |ui| actions = dialogs::job_list(ui, tasks, pal));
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
            egui::CentralPanel::default().show(ctx, |ui| {
                actions.extend(dialogs::job_list(ui, tasks, pal));
            });
        });
        actions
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
    fn opens_bottom_right_inside_the_main_window() {
        let main = Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(1200.0, 800.0));
        let p = first_position(Some(main), SIZE);
        assert_eq!(p, Pos2::new(1300.0 - 460.0 - 24.0, 850.0 - 260.0 - 48.0));
        // A small main window: not left of or above it.
        let small = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(300.0, 200.0));
        assert_eq!(first_position(Some(small), SIZE), Pos2::new(10.0, 20.0));
        assert_eq!(first_position(None, SIZE), Pos2::new(24.0, 24.0));
    }
}
