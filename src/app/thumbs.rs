//! Thumbnails for the thumbnail view: made on background threads, only
//! for items on screen, kept as GPU textures up to a memory budget (least
//! recently drawn go first). No disk cache yet.
//!
//! Each frame the view asks [`Thumbs::get`] for what it draws; what is
//! missing becomes the work queue (replacing last frame's), so scrolling
//! past a folder does not leave a backlog. Results come back through a
//! channel and are turned into textures in [`Thumbs::poll`].

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;

use eframe::egui;

use crate::filesystem::preview::{self, Image};
use crate::platform;

/// Pixels on the long side of a made thumbnail: the largest view size
/// (256 points) on a 2× (Retina) display. Smaller sizes scale it down;
/// denser displays stretch it a little.
pub const PIXELS: u32 = 512;
/// Texture memory kept (RGBA bytes).
const BUDGET: usize = 128 * 1024 * 1024;
/// Background threads making thumbnails.
const WORKERS: usize = 2;

/// One file version: a changed file (time or size) gets a new thumbnail.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    pub size: Option<u64>,
}

/// What the view can draw for a key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Look {
    /// Texture and the image's own pixel size (the texture may be
    /// smaller): the view never draws it above one image pixel per
    /// screen pixel.
    Ready(egui::TextureId, [usize; 2]),
    /// Being made, or waiting: draw the icon meanwhile.
    Pending,
    /// Could not be made (broken file, network drive off): the icon.
    None,
}

enum Slot {
    Ready {
        texture: egui::TextureHandle,
        size: [usize; 2],
        bytes: usize,
        /// Frame it was last drawn in.
        used: u64,
    },
    Failed,
}

#[derive(Default)]
struct Queue {
    /// Keys to make, first first.
    todo: Vec<Key>,
    /// Taken by a worker, result not received yet.
    busy: HashSet<Key>,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    /// Changed by a settings import while workers run.
    on_network: AtomicBool,
}

pub struct Thumbs {
    slots: HashMap<Key, Slot>,
    shared: Arc<Shared>,
    tx: Sender<(Key, io::Result<Image>)>,
    rx: Receiver<(Key, io::Result<Image>)>,
    /// Missing keys asked for this frame, in drawing order.
    wanted: Vec<Key>,
    frame: u64,
    bytes: usize,
    workers: usize,
    /// Texture bytes kept: [`BUDGET`] (smaller in tests).
    budget: usize,
}

impl Thumbs {
    /// `on_network`: make thumbnails on network drives too.
    pub fn new(on_network: bool) -> Self {
        let (tx, rx) = channel();
        Self {
            slots: HashMap::new(),
            shared: Arc::new(Shared {
                queue: Mutex::new(Queue::default()),
                ready: Condvar::new(),
                on_network: AtomicBool::new(on_network),
            }),
            tx,
            rx,
            wanted: Vec::new(),
            frame: 0,
            bytes: 0,
            workers: 0,
            budget: BUDGET,
        }
    }

    /// Settings import. Turning it on tries failed thumbnails again
    /// (network ones failed on purpose).
    pub fn set_on_network(&mut self, on: bool) {
        if self.shared.on_network.swap(on, Ordering::Relaxed) != on {
            self.slots.retain(|_, s| !matches!(s, Slot::Failed));
        }
    }

    /// The thumbnail of `key`, asking for it when missing.
    pub fn get(&mut self, key: &Key) -> Look {
        match self.slots.get_mut(key) {
            Some(Slot::Ready {
                texture,
                size,
                used,
                ..
            }) => {
                *used = self.frame;
                Look::Ready(texture.id(), *size)
            }
            Some(Slot::Failed) => Look::None,
            None => {
                self.wanted.push(key.clone());
                Look::Pending
            }
        }
    }

    /// After drawing: this frame's missing keys become the work queue.
    pub fn end_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        let wanted = std::mem::take(&mut self.wanted);
        let any = !wanted.is_empty();
        {
            let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            let busy = &q.busy;
            let todo: Vec<Key> = wanted.into_iter().filter(|k| !busy.contains(k)).collect();
            q.todo = todo;
        }
        if any {
            self.start_workers(ctx);
            self.shared.ready.notify_all();
        }
    }

    fn start_workers(&mut self, ctx: &egui::Context) {
        while self.workers < WORKERS {
            let shared = self.shared.clone();
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            let started = std::thread::Builder::new()
                .name("thumbnails".into())
                .spawn(move || work(&shared, &tx, &ctx))
                .is_ok();
            if !started {
                break;
            }
            self.workers += 1;
        }
    }

    /// Takes finished thumbnails (as textures) and keeps memory in budget.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((key, result)) = self.rx.try_recv() {
            self.shared
                .queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .busy
                .remove(&key);
            self.insert(ctx, key, result);
        }
        self.evict();
    }

    fn insert(&mut self, ctx: &egui::Context, key: Key, result: io::Result<Image>) {
        let slot = match result {
            Ok(img) => {
                let pixels = egui::ColorImage::from_rgba_unmultiplied(img.pixels_size, &img.rgba);
                let name = format!("thumb:{}", key.path.display());
                let texture = ctx.load_texture(name, pixels, egui::TextureOptions::LINEAR);
                self.bytes += img.rgba.len();
                Slot::Ready {
                    texture,
                    size: [img.width as usize, img.height as usize],
                    bytes: img.rgba.len(),
                    used: self.frame,
                }
            }
            Err(_) => Slot::Failed,
        };
        if let Some(Slot::Ready { bytes, .. }) = self.slots.insert(key, slot) {
            self.bytes -= bytes;
        }
    }

    /// Drops the least recently drawn textures over the budget; ones
    /// drawn in the last frame stay.
    fn evict(&mut self) {
        if self.bytes <= self.budget {
            return;
        }
        let mut ready: Vec<(u64, Key)> = self
            .slots
            .iter()
            .filter_map(|(k, s)| match s {
                Slot::Ready { used, .. } => Some((*used, k.clone())),
                Slot::Failed => None,
            })
            .collect();
        ready.sort_by_key(|(used, _)| *used);
        let recent = self.frame.saturating_sub(1);
        for (used, key) in ready {
            if self.bytes <= self.budget || used >= recent {
                break;
            }
            if let Some(Slot::Ready { bytes, .. }) = self.slots.remove(&key) {
                self.bytes -= bytes;
            }
        }
    }
}

/// A worker: takes the first queued key, makes its thumbnail, sends it.
fn work(shared: &Shared, tx: &Sender<(Key, io::Result<Image>)>, ctx: &egui::Context) {
    loop {
        let key = {
            let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            while q.todo.is_empty() {
                q = shared.ready.wait(q).unwrap_or_else(|e| e.into_inner());
            }
            let key = q.todo.remove(0);
            q.busy.insert(key.clone());
            key
        };
        let result = if !shared.on_network.load(Ordering::Relaxed)
            && platform::is_network_drive(&key.path)
        {
            Err(io::Error::other("network drive"))
        } else {
            preview::thumbnail(&key.path, PIXELS)
        };
        if tx.send((key, result)).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn key(name: &str) -> Key {
        Key {
            path: PathBuf::from(name),
            modified: None,
            size: None,
        }
    }

    fn image(side: usize) -> Image {
        Image {
            width: side as u32,
            height: side as u32,
            pixels_size: [side, side],
            rgba: vec![0; side * side * 4],
        }
    }

    #[test]
    fn missing_keys_queue_in_drawing_order() {
        let ctx = egui::Context::default();
        let mut t = Thumbs::new(true);
        // No workers: keep the queue as it is (`end_frame` would start
        // them), so fill it by hand like `end_frame` does.
        assert_eq!(t.get(&key("b")), Look::Pending);
        assert_eq!(t.get(&key("a")), Look::Pending);
        assert_eq!(t.wanted, [key("b"), key("a")]);
        t.insert(&ctx, key("a"), Ok(image(2)));
        t.insert(&ctx, key("c"), Err(io::Error::other("x")));
        assert!(matches!(t.get(&key("a")), Look::Ready(_, [2, 2])));
        assert_eq!(t.get(&key("c")), Look::None);
        assert_eq!(t.bytes, 16);
        // Replacing a texture keeps the byte count right.
        t.insert(&ctx, key("a"), Ok(image(1)));
        assert_eq!(t.bytes, 4);
    }

    #[test]
    fn eviction_drops_least_recently_drawn() {
        let ctx = egui::Context::default();
        let mut t = Thumbs::new(true);
        // Each 8² texture is 256 bytes: three exceed a 600 byte budget.
        t.budget = 600;
        for (i, name) in ["old", "mid", "new"].into_iter().enumerate() {
            t.frame = i as u64 * 10;
            t.insert(&ctx, key(name), Ok(image(8)));
        }
        t.frame = 30;
        t.evict();
        assert!(!t.slots.contains_key(&key("old")));
        assert!(t.slots.contains_key(&key("mid")));
        assert!(t.slots.contains_key(&key("new")));
        assert_eq!(t.bytes, 512);
        // Drawn in the last frame: kept even over budget.
        t.budget = 0;
        t.frame = 31;
        if let Some(Slot::Ready { used, .. }) = t.slots.get_mut(&key("new")) {
            *used = 30;
        }
        t.evict();
        assert!(!t.slots.contains_key(&key("mid")));
        assert!(t.slots.contains_key(&key("new")));
    }

    #[test]
    fn workers_make_thumbnails() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("p.png");
        image::RgbaImage::new(1024, 320).save(&path).unwrap();
        let ctx = egui::Context::default();
        let mut t = Thumbs::new(false);
        let k = Key {
            path,
            modified: None,
            size: None,
        };
        let missing = Key {
            path: dir.path().join("none.png"),
            ..k.clone()
        };
        t.get(&k);
        t.get(&missing);
        t.end_frame(&ctx);
        let start = Instant::now();
        while t.slots.len() < 2 && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
            t.poll(&ctx);
        }
        // The image's size, not the (smaller) texture's.
        assert_eq!(t.get(&k), Look::Ready(t.texture_id(&k), [1024, 320]));
        assert_eq!(t.bytes, PIXELS as usize * 160 * 4);
        assert_eq!(t.get(&missing), Look::None);
    }

    impl Thumbs {
        fn texture_id(&self, k: &Key) -> egui::TextureId {
            match &self.slots[k] {
                Slot::Ready { texture, .. } => texture.id(),
                Slot::Failed => panic!("failed"),
            }
        }
    }
}
