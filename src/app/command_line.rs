//! The command field at the right of the path bar: what is typed there
//! runs in a terminal window in the pane's folder (`platform::terminal`).
//! `←/→` with nowhere to go in the list enter it; `Esc`, `↑`, `↓` and
//! `Tab` go back.

use eframe::egui::{self, EventFilter, Id, Key, Modifiers, Rect, Ui};

use super::grid::{self, Steps};
use super::keys::Move;
use super::path_bar;

/// One pane's command field.
#[derive(Debug, Default)]
pub struct CommandLine {
    /// Kept when the field is left.
    pub text: String,
    /// Take the keyboard when next drawn.
    pub grab_focus: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandEvent {
    /// `Enter` on a non-empty command.
    Run(String),
    /// Back to the list; `switch` (`Tab`): to the other pane's.
    Leave { switch: bool },
    /// Clicked into.
    Activated,
}

/// The field's widget id in the pane with widget id `pane`.
pub fn field_id(pane: Id) -> Id {
    pane.with("cmd")
}

/// Width of the field in a path row `row` wide.
pub fn width(row: f32) -> f32 {
    (row * 0.3).clamp(90.0, 260.0).min(row * 0.5)
}

/// Whether this list move goes to the command field: `←/→` without
/// `Shift` that would leave the cursor where it is (always in the details
/// view; in the list view from the first or last column).
pub fn enters(to: Move, extend: bool, cursor: usize, count: usize, steps: Steps) -> bool {
    matches!(to, Move::Left | Move::Right)
        && !extend
        && grid::target(cursor, count, to, steps) == cursor
}

/// The folder text of a plain `cd` command (`cd x`, `cd..`, `cd /d D:\x`,
/// quoted or not). The app moves the pane there if it is a folder. `None`:
/// not a `cd` with a folder.
pub fn cd_argument(command: &str, windows: bool) -> Option<&str> {
    let command = command.trim();
    let head = command.get(..2)?;
    let is_cd = head == "cd" || (windows && head.eq_ignore_ascii_case("cd"));
    let rest = command.get(2..)?;
    // `cdrecord` is another program; `cd..` and `cd\` are `cmd` spellings.
    let attached = rest.starts_with("..") || (windows && rest.starts_with('\\'));
    if !is_cd || !(attached || rest.starts_with(char::is_whitespace)) {
        return None;
    }
    let mut rest = rest.trim();
    if windows {
        if let Some(after) = rest.strip_prefix("/d ").or(rest.strip_prefix("/D ")) {
            rest = after.trim_start();
        }
    }
    let unquoted = ['"', '\'']
        .into_iter()
        .find_map(|q| rest.strip_prefix(q).and_then(|inner| inner.strip_suffix(q)));
    let arg = unquoted.unwrap_or(rest);
    (!arg.is_empty()).then_some(arg)
}

/// Draws the field in `rect`.
pub fn command_field(
    ui: &mut Ui,
    pane: Id,
    rect: Rect,
    line: &mut CommandLine,
) -> Vec<CommandEvent> {
    let id = field_id(pane);
    let mut events = Vec::new();
    let mut enter = false;
    // Taken before the field sees them.
    if ui.memory(|m| m.has_focus(id)) {
        let take = |m, key| ui.input_mut(|i| i.consume_key(m, key));
        enter = take(Modifiers::NONE, Key::Enter);
        // `Shift+Tab` first: a plain pattern also matches it.
        let tab = take(Modifiers::SHIFT, Key::Tab) || take(Modifiers::NONE, Key::Tab);
        let back = take(Modifiers::NONE, Key::Escape)
            || take(Modifiers::NONE, Key::ArrowUp)
            || take(Modifiers::NONE, Key::ArrowDown);
        if tab || back {
            events.push(CommandEvent::Leave { switch: tab });
        }
    }

    let field = egui::TextEdit::singleline(&mut line.text)
        .id(id)
        .hint_text("명령")
        .desired_width(rect.width())
        .min_size(rect.size())
        .vertical_align(egui::Align::Center)
        .lock_focus(true);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    child.set_clip_rect(rect.expand(1.0).intersect(ui.clip_rect()));
    let output = field.show(&mut child);

    // Read after the field: an IME commits its last syllable on `Enter`.
    if enter {
        let command = line.text.trim();
        if command.is_empty() {
            events.push(CommandEvent::Leave { switch: false });
        } else {
            events.push(CommandEvent::Run(command.to_string()));
        }
    }
    if output.response.clicked() || output.response.gained_focus() {
        events.push(CommandEvent::Activated);
    }
    if std::mem::take(&mut line.grab_focus) {
        // The caret after what is there.
        let end = line.text.chars().count();
        path_bar::focus_select(ui.ctx(), &output, id, end, end);
        // The filter below holds from the next frame on: draw one before
        // the next key, or that key's `Esc` would be egui's.
        ui.ctx().request_repaint();
    }
    if ui.memory(|m| m.has_focus(id)) {
        // Keep egui from moving focus on these before the field runs.
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            )
        });
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        ctx: &egui::Context,
        line: &mut CommandLine,
        events: Vec<egui::Event>,
    ) -> Vec<CommandEvent> {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 100.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = Vec::new();
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let rect = Rect::from_min_size(ui.cursor().min, egui::vec2(200.0, 24.0));
                out = command_field(ui, Id::new("pane"), rect, line);
            });
        });
        out
    }

    fn key(key: Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn focused(ctx: &egui::Context, line: &mut CommandLine) {
        line.grab_focus = true;
        frame(ctx, line, Vec::new());
        // egui takes the focus filter from the frame after.
        frame(ctx, line, Vec::new());
        assert!(ctx.memory(|m| m.has_focus(field_id(Id::new("pane")))));
    }

    #[test]
    fn typed_text_runs_on_enter() {
        let ctx = egui::Context::default();
        let mut line = CommandLine::default();
        focused(&ctx, &mut line);
        frame(&ctx, &mut line, vec![egui::Event::Text("bash".into())]);
        // The last text and `Enter` in one frame: both count.
        let events = vec![egui::Event::Text(" -l".into()), key(Key::Enter)];
        let out = frame(&ctx, &mut line, events);
        assert!(
            out.contains(&CommandEvent::Run("bash -l".into())),
            "{out:?}"
        );
    }

    #[test]
    fn esc_and_arrows_leave_and_keep_the_text() {
        for k in [Key::Escape, Key::ArrowUp, Key::ArrowDown, Key::Tab] {
            let ctx = egui::Context::default();
            let mut line = CommandLine {
                text: "git".into(),
                ..Default::default()
            };
            focused(&ctx, &mut line);
            let out = frame(&ctx, &mut line, vec![key(k)]);
            let switch = k == Key::Tab;
            assert!(
                out.contains(&CommandEvent::Leave { switch }),
                "{k:?} {out:?}"
            );
            assert_eq!(line.text, "git");
        }
    }

    #[test]
    fn empty_enter_only_leaves() {
        let ctx = egui::Context::default();
        let mut line = CommandLine::default();
        focused(&ctx, &mut line);
        let out = frame(&ctx, &mut line, vec![key(Key::Enter)]);
        assert!(out.contains(&CommandEvent::Leave { switch: false }));
        assert!(!out.iter().any(|e| matches!(e, CommandEvent::Run(_))));
    }

    #[test]
    fn sideways_moves_with_nowhere_to_go_enter() {
        let details = Steps::default();
        assert!(enters(Move::Left, false, 3, 10, details));
        assert!(enters(Move::Right, false, 3, 10, details));
        assert!(!enters(Move::Left, true, 3, 10, details), "Shift selects");
        assert!(!enters(Move::Up, false, 0, 10, details));
        // List view, 4 rows per column, 10 rows: columns 0-3, 4-7, 8-9.
        let list = Steps {
            vertical: 1,
            horizontal: Some(4),
            page: 4,
        };
        assert!(enters(Move::Left, false, 2, 10, list), "first column");
        assert!(!enters(Move::Left, false, 5, 10, list));
        assert!(!enters(Move::Right, false, 7, 10, list), "to the last row");
        assert!(enters(Move::Right, false, 8, 10, list), "last column");
        // Thumbnails: one item at a time.
        let thumbs = Steps {
            vertical: 3,
            horizontal: Some(1),
            page: 3,
        };
        assert!(enters(Move::Left, false, 0, 10, thumbs));
        assert!(!enters(Move::Left, false, 3, 10, thumbs));
        assert!(enters(Move::Right, false, 9, 10, thumbs));
    }

    #[test]
    fn cd_argument_forms() {
        let win = |c| cd_argument(c, true);
        assert_eq!(win("cd foo"), Some("foo"));
        assert_eq!(win("  CD  foo bar "), Some("foo bar"));
        assert_eq!(win("cd.."), Some(".."));
        assert_eq!(win(r"cd\"), Some(r"\"));
        assert_eq!(win(r"cd /d D:\x"), Some(r"D:\x"));
        assert_eq!(win("cd \"a b\""), Some("a b"));
        assert_eq!(win("cd"), None);
        assert_eq!(win("cdrecord -x"), None);
        assert_eq!(win("git status"), None);
        assert_eq!(win("한글"), None);
        let unix = |c| cd_argument(c, false);
        assert_eq!(unix("cd ~/x"), Some("~/x"));
        assert_eq!(unix("cd '/d a'"), Some("/d a"));
        assert_eq!(unix("cd /d x"), Some("/d x"), "a path, not a flag");
        assert_eq!(unix("CD x"), None);
    }
}
