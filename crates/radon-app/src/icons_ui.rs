//! Кэш иконок программ. Иконки извлекаются в фоновом потоке и только для тех строк,
//! которые реально видны на экране; каждый файл и размер — один раз за работу программы.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use radon_core::icons::{self, IconRgba};

/// Логический размер иконки в строке таблицы.
pub const ICON: f32 = 16.0;
/// Логический размер иконки в заголовке панели подробностей.
pub const LARGE: f32 = 24.0;

enum Slot {
    Pending,
    Ready(TextureHandle),
    Missing,
}

/// Запрос к потоку: ключ кэша, путь (None — стандартная иконка), размер в пикселях.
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

    /// Забрать готовые иконки и превратить их в текстуры. Вызывается раз в кадр.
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
        // Под масштаб экрана: при 125 % иконка 16 pt = 20 px, чтобы не было мыла.
        let px = (size * self.ppp).round().clamp(16.0, 256.0) as u32;
        // Ключ кэша — путь в нижнем регистре и размер; путь в нижнем регистре уходит и в поток
        // (файловая система Windows регистр не различает), чтобы ответ лёг под тот же ключ.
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
        // Пока грузится или если своей иконки нет — стандартная иконка программы.
        if path.is_some() {
            return self.texture(None, size);
        }
        None
    }

    /// Иконка размером `size`×`size` (или пустое место того же размера).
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
