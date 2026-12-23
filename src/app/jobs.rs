//! Small file system checks off the UI thread: path bar completion and
//! resolution, existence of recent folders. Any of them can hang on an
//! unreachable network drive, so none runs on the UI thread.
//!
//! Like [`super::loader`]: one short-lived thread per request, results
//! tagged with a generation so the receiver drops stale ones.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use eframe::egui;

use crate::filesystem::info::Info;
use crate::filesystem::multi_rename;
use crate::filesystem::ops::OpError;
use crate::filesystem::ops::dest::Dest;
use crate::filesystem::ops::size::FolderSize;
use crate::filesystem::path_input::Resolved;

pub enum JobResult {
    /// Folder suggestions for a pane's path field.
    Completions {
        pane: usize,
        generation: u64,
        paths: Vec<PathBuf>,
    },
    /// What `Enter` in a pane's path field points at.
    Resolved {
        pane: usize,
        generation: u64,
        resolved: Resolved,
    },
    /// Whether entry `index` of the recent-folders popup still exists.
    RecentExists {
        generation: u64,
        index: usize,
        exists: bool,
    },
    /// What the folder of a `cd` typed in `pane`'s command field (in
    /// folder `from`) points at.
    Cd {
        pane: usize,
        from: PathBuf,
        command: String,
        resolved: Resolved,
    },
    /// Volumes for the sidebar and drive tabs.
    Volumes { generation: u64, list: Vec<PathBuf> },
    /// Kind and space of one volume.
    VolumeInfo {
        path: PathBuf,
        info: crate::platform::volumes::Info,
    },
    /// `F7` done in `pane`: the new folder's path.
    Created {
        pane: usize,
        result: Result<PathBuf, OpError>,
    },
    /// `F2` on `from` done in `pane`: the renamed entry's new path.
    Renamed {
        pane: usize,
        from: PathBuf,
        result: Result<PathBuf, OpError>,
    },
    /// `Alt+Shift+Enter` in `pane` (folder `dir`). Empty if cancelled.
    FolderSizes {
        pane: usize,
        generation: u64,
        dir: PathBuf,
        sizes: Vec<(OsString, FolderSize)>,
    },
    /// What the confirm dialog's target folder is (D2).
    DestChecked { generation: u64, dest: Dest },
    /// Properties window: details of one item (`None` for several), and
    /// the total size (`None` if cancelled).
    Properties {
        generation: u64,
        info: Option<std::io::Result<Info>>,
        total: Option<FolderSize>,
    },
    /// `F3`: the file read for preview window `id`.
    Preview {
        id: u64,
        result: std::io::Result<super::preview::Loaded>,
    },
    /// `Ctrl+M` in a search result list (search root `dir`): the names in
    /// the folders of `items` were read.
    RenameItems {
        dir: PathBuf,
        items: Vec<multi_rename::Item>,
        existing: multi_rename::Existing,
    },
    /// `Ctrl+M` run: what was renamed, where it stopped.
    MultiRenamed(multi_rename::Run),
    /// The last multi rename taken back.
    RenameUndone(multi_rename::Undone),
    /// Whether the cut files put on the OS clipboard as `seq` are all
    /// gone (moved by Explorer's paste).
    CutChecked { seq: u32, gone: bool },
}

pub struct Jobs {
    tx: Sender<JobResult>,
    rx: Receiver<JobResult>,
    next_generation: u64,
}

impl Jobs {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            tx,
            rx,
            next_generation: 1,
        }
    }

    pub fn next_generation(&mut self) -> u64 {
        let g = self.next_generation;
        self.next_generation += 1;
        g
    }

    /// Runs `job` on its own thread and repaints when it is done. False if
    /// no thread could be started: the request is dropped, and a caller
    /// that waits for the result must not wait for it.
    pub fn spawn(
        &self,
        ctx: &egui::Context,
        job: impl FnOnce() -> JobResult + Send + 'static,
    ) -> bool {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("fs-job".into())
            .spawn(move || {
                // Receiver gone means the app is closing; nothing to do.
                let _ = tx.send(job());
                ctx.request_repaint();
            })
            .is_ok()
    }

    pub fn try_recv(&self) -> Option<JobResult> {
        self.rx.try_recv().ok()
    }
}
