//! Writes the settings file on its own thread, so a slow config folder
//! (roaming profile on a network share) never stalls a frame. Only the
//! newest queued snapshot is written. [`Saver::finish`] waits for the last
//! write on exit, so an older snapshot can never land after it.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};

use eframe::egui;

use crate::config::{self, Settings};

pub struct Saver {
    tx: Option<Sender<Settings>>,
    handle: Option<JoinHandle<()>>,
    errors: Receiver<String>,
}

impl Saver {
    pub fn new(ctx: &egui::Context, path: PathBuf) -> Self {
        let (tx, rx) = channel::<Settings>();
        let (err_tx, errors) = channel();
        let ctx = ctx.clone();
        let handle = thread::Builder::new()
            .name("save-settings".into())
            .spawn(move || {
                while let Ok(mut settings) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        settings = newer;
                    }
                    if let Err(e) = config::save(&path, &settings) {
                        // Receiver gone means the app is closing.
                        let _ = err_tx.send(e.to_string());
                        ctx.request_repaint();
                    }
                }
            })
            .ok();
        Self {
            tx: handle.is_some().then_some(tx),
            handle,
            errors,
        }
    }

    /// Queues a write. `false` if the thread could not be started.
    pub fn save(&self, settings: Settings) -> bool {
        self.tx.as_ref().is_some_and(|tx| tx.send(settings).is_ok())
    }

    /// A write that failed since the last call.
    pub fn try_error(&self) -> Option<String> {
        self.errors.try_recv().ok()
    }

    /// Queues `last` (if any) and waits until everything queued is written.
    pub fn finish(&mut self, last: Option<Settings>) {
        if let Some(s) = last {
            self.save(s);
        }
        self.tx = None;
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Theme;
    use tempfile::TempDir;

    #[test]
    fn newest_snapshot_is_on_disk_after_finish() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("설정").join("config.toml");
        let mut saver = Saver::new(&egui::Context::default(), path.clone());
        assert!(saver.save(Settings::default()));
        let last = Settings {
            theme: Theme::Dark,
            ..Settings::default()
        };
        saver.finish(Some(last.clone()));
        assert_eq!(config::load(&path).unwrap().unwrap().settings, last);
        assert!(saver.try_error().is_none());
    }

    #[test]
    fn failed_write_is_reported() {
        let dir = TempDir::new().unwrap();
        // The parent "folder" is a file: create_dir_all fails.
        let blocker = dir.path().join("file");
        std::fs::write(&blocker, b"").unwrap();
        let mut saver = Saver::new(&egui::Context::default(), blocker.join("config.toml"));
        saver.finish(Some(Settings::default()));
        assert!(saver.try_error().is_some());
    }
}
