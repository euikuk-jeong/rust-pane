//! OS file icons as textures ([`crate::platform::icons`]), loaded on one
//! background thread and kept for the run: most keys are an extension,
//! so there are few.
//!
//! The view asks with [`Icons::get`] while it draws (a shared reference:
//! the list painting code passes `&Icons` around); what is missing goes
//! to the thread at the next [`Icons::poll`], which also turns results
//! into textures. Until then the view draws its own shapes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;

use crate::platform::icons::{self, IconKey, Rgba};

/// Per-file keys (apps, shortcuts) kept at most; past that they are
/// dropped and asked again when drawn.
const MAX_FILE_KEYS: usize = 2000;

type Wanted = (IconKey, u32);

enum Slot {
    Asked,
    Ready(egui::TextureHandle),
    /// The OS has none: the view's shape.
    None,
}

#[derive(Default)]
struct Inner {
    slots: HashMap<Wanted, Slot>,
    /// Asked this frame, not sent yet.
    wanted: Vec<Wanted>,
}

pub struct Icons {
    inner: RefCell<Inner>,
    /// To the loading thread; started at the first [`Icons::poll`] with
    /// something to load.
    to_worker: Option<Sender<Wanted>>,
    from_worker: Option<Receiver<(Wanted, Option<Rgba>)>>,
}

impl Default for Icons {
    fn default() -> Self {
        Self::new()
    }
}

impl Icons {
    pub fn new() -> Self {
        Self {
            inner: RefCell::new(Inner::default()),
            to_worker: None,
            from_worker: None,
        }
    }

    /// The icon of `path` for `px` screen pixels, if the OS has one and it
    /// is loaded; asks for it otherwise.
    pub fn get(&self, path: &Path, is_dir: bool, px: f32) -> Option<egui::TextureId> {
        if !icons::SUPPORTED {
            return None;
        }
        let wanted = (icons::key(path, is_dir), icons::bucket(px));
        let mut inner = self.inner.borrow_mut();
        match inner.slots.get(&wanted) {
            Some(Slot::Ready(t)) => Some(t.id()),
            Some(Slot::Asked | Slot::None) => None,
            None => {
                inner.slots.insert(wanted.clone(), Slot::Asked);
                inner.wanted.push(wanted);
                None
            }
        }
    }

    /// Sends what was asked, takes what is loaded (once per frame).
    pub fn poll(&mut self, ctx: &egui::Context) {
        let inner = self.inner.get_mut();
        if let Some(rx) = &self.from_worker {
            while let Ok((wanted, rgba)) = rx.try_recv() {
                let slot = match rgba {
                    Some(icon) => {
                        let image =
                            egui::ColorImage::from_rgba_unmultiplied(icon.size, &icon.pixels);
                        let name = format!("icon-{:?}-{}", wanted.0, wanted.1);
                        Slot::Ready(ctx.load_texture(name, image, egui::TextureOptions::LINEAR))
                    }
                    None => Slot::None,
                };
                inner.slots.insert(wanted, slot);
            }
        }
        if inner.wanted.is_empty() {
            return;
        }
        let files = inner
            .slots
            .keys()
            .filter(|(k, _)| matches!(k, IconKey::File(_)))
            .count();
        if files > MAX_FILE_KEYS {
            inner
                .slots
                .retain(|(k, _), s| !matches!(k, IconKey::File(_)) || matches!(s, Slot::Asked));
        }
        if self.to_worker.is_none() {
            let (to_worker, from_worker) = start(ctx.clone());
            self.to_worker = Some(to_worker);
            self.from_worker = Some(from_worker);
        }
        let Some(tx) = &self.to_worker else {
            return;
        };
        for wanted in inner.wanted.drain(..) {
            if tx.send(wanted).is_err() {
                break;
            }
        }
    }
}

/// The loading thread: one request at a time, a repaint per result.
fn start(ctx: egui::Context) -> (Sender<Wanted>, Receiver<(Wanted, Option<Rgba>)>) {
    let (to_worker, requests) = channel::<Wanted>();
    let (results, from_worker) = channel();
    let spawned = std::thread::Builder::new()
        .name("file-icons".into())
        .spawn(move || {
            while let Ok(wanted) = requests.recv() {
                let icon = icons::load(&wanted.0, wanted.1);
                if results.send((wanted, icon)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
    // No thread: requests are dropped, the view keeps its shapes.
    let _ = spawned;
    (to_worker, from_worker)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_without_os_icons() {
        let mut icons = Icons::new();
        let ctx = egui::Context::default();
        let got = icons.get(Path::new("/a/b.txt"), false, 16.0);
        icons.poll(&ctx);
        if !crate::platform::icons::SUPPORTED {
            assert_eq!(got, None);
            assert!(icons.to_worker.is_none(), "no thread without OS icons");
        }
    }

    #[test]
    fn asks_once_per_key_and_size() {
        let icons = Icons::new();
        if !crate::platform::icons::SUPPORTED {
            return;
        }
        icons.get(Path::new("/a/b.txt"), false, 16.0);
        icons.get(Path::new("/c/d.TXT"), false, 14.0);
        icons.get(Path::new("/c/d.txt"), false, 40.0);
        assert_eq!(icons.inner.borrow().wanted.len(), 2);
    }
}
