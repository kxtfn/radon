//! Program icon cache. Icons are extracted on a background thread and only for rows
//! actually visible on screen; each file and size once per run.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use radon_core::icons::{self, IconRgba};

/// Logical icon size in a table row.
pub const ICON: f32 = 16.0;
/// Logical icon size in the details panel header.
pub const LARGE: f32 = 24.0;

enum Slot {
    Pending,
    Ready(TextureHandle),
    Missing,
}

/// Request to the thread: cache key, path (None for the standard icon), size in pixels.
type Request = (String, Option<String>, u32);

pub struct Icons {
    tx: Sender<Request>,
    rx: Receiver<(String, Option<IconRgba>)>,
    map: HashMap<String, Slot>,
    ppp: f32,
}

impl Icons {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, req_rx) = channel::<Request>();
        let (res_tx, rx) = channel();
        let ctx2 = ctx.clone();
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || ctx2.request_repaint());
        std::thread::Builder::new()
            .name("radon-icons".into())
            .spawn(move || {
                while let Ok(first) = req_rx.recv() {
                    let mut batch = vec![first];
                    batch.extend(req_rx.try_iter());
                    for (key, path, px) in batch {
                        let icon = match path {
                            Some(p) => icons::file_icon(&p, px),
                            None => icons::default_exe_icon(),
                        };
                        if res_tx.send((key, icon)).is_err() {
                            return;
                        }
                    }
                    notify();
                }
            })
            .expect("icons thread");
        Self {
            tx,
            rx,
            map: HashMap::new(),
            ppp: ctx.pixels_per_point(),
        }
    }

    /// Collects finished icons and turns them into textures. Called once per frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.ppp = ctx.pixels_per_point();
        for (key, icon) in self.rx.try_iter() {
            let tex = icon.map(|i| {
                let img = ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &i.rgba);
                ctx.load_texture(format!("icon:{key}"), img, TextureOptions::LINEAR)
            });
            self.map.insert(key, tex.map_or(Slot::Missing, Slot::Ready));
        }
    }

    fn texture(&mut self, path: Option<&str>, size: f32) -> Option<TextureId> {
        // Match the display scale: at 125 % a 16 pt icon is 20 px, so it is not blurry.
        let px = (size * self.ppp).round().clamp(16.0, 256.0) as u32;
        // The cache key is the lowercased path and the size; the lowercased path is also sent to the thread
        // (the Windows file system is case-insensitive), so the reply lands under the same key.
        let lower = path.map(str::to_lowercase);
        let key = format!("{px}|{}", lower.as_deref().unwrap_or("<default>"));
        match self.map.get(&key) {
            Some(Slot::Ready(t)) => return Some(t.id()),
            Some(Slot::Pending | Slot::Missing) => {}
            None => {
                self.map.insert(key.clone(), Slot::Pending);
                let _ = self.tx.send((key, lower, px));
            }
        }
        // While loading, or if the file has no icon of its own: the standard application icon.
        if path.is_some() {
            return self.texture(None, size);
        }
        None
    }

    /// Icon of `size`×`size` (or empty space of the same size).
    pub fn show_sized(&mut self, ui: &mut egui::Ui, path: Option<&str>, size: f32) {
        match self.texture(path, size) {
            Some(id) => {
                ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(
                    id,
                    [size, size],
                )));
            }
            None => {
                ui.add_space(size);
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, path: Option<&str>) {
        self.show_sized(ui, path, ICON);
    }
}
