//! Runs directory listings off the UI thread.
//!
//! One short-lived thread per request: listings are rare (navigation,
//! refresh) and a slow network drive must not block other requests.
//! Results carry the request's generation; the tab drops stale ones.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use eframe::egui;

use crate::filesystem::listing::{self, Listing};

/// Which tab asked: pane index (0 left, 1 right) and tab id (stable when
/// tabs are moved or closed meanwhile).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub pane: usize,
    pub tab: u64,
}

pub struct Finished {
    pub target: Target,
    pub generation: u64,
    pub result: io::Result<Listing>,
}

pub struct Loader {
    tx: Sender<Finished>,
    rx: Receiver<Finished>,
    next_generation: u64,
    /// Last resort when no ancestor of a missing folder exists either
    /// (unplugged drive).
    home: Option<PathBuf>,
}

impl Loader {
    pub fn new(home: Option<PathBuf>) -> Self {
        let (tx, rx) = channel();
        Self {
            tx,
            rx,
            next_generation: 1,
            home,
        }
    }

    /// New request id. Give it to the tab before calling [`Self::spawn`].
    pub fn next_generation(&mut self) -> u64 {
        let g = self.next_generation;
        self.next_generation += 1;
        g
    }

    /// Lists `path` in the background. With `fallback_up`, a missing folder
    /// (deleted while shown, gone since last run) lists its nearest
    /// existing ancestor instead, or the home folder if none exists.
    pub fn spawn(
        &self,
        ctx: &egui::Context,
        target: Target,
        generation: u64,
        path: PathBuf,
        fallback_up: bool,
    ) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let home = self.home.clone();
        let spawned = thread::Builder::new()
            .name("list-dir".into())
            .spawn(move || {
                let mut result = listing::list_dir(&path);
                let gone = matches!(&result, Err(e) if e.kind() == io::ErrorKind::NotFound);
                if fallback_up && gone {
                    if let Some(up) = listing::nearest_existing_dir(&path).or(home) {
                        result = listing::list_dir(&up);
                    }
                }
                // Receiver gone means the app is closing; nothing to do.
                let _ = tx.send(Finished {
                    target,
                    generation,
                    result,
                });
                ctx.request_repaint();
            });
        if let Err(e) = spawned {
            let _ = self.tx.send(Finished {
                target,
                generation,
                result: Err(e),
            });
        }
    }

    /// A search result list again: the entries `names` (from `root`) as
    /// they are now.
    pub fn spawn_list(
        &self,
        ctx: &egui::Context,
        target: Target,
        generation: u64,
        root: PathBuf,
        names: Vec<OsString>,
    ) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let spawned = thread::Builder::new()
            .name("stat-list".into())
            .spawn(move || {
                let result = Ok(listing::stat_entries(&root, &names));
                let _ = tx.send(Finished {
                    target,
                    generation,
                    result,
                });
                ctx.request_repaint();
            });
        if let Err(e) = spawned {
            let _ = self.tx.send(Finished {
                target,
                generation,
                result: Err(e),
            });
        }
    }

    pub fn try_recv(&self) -> Option<Finished> {
        self.rx.try_recv().ok()
    }
}
