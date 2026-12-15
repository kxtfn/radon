//! Кэш иконок программ. Иконки извлекаются в фоновом потоке и только для тех строк,
//! которые реально видны на экране; каждый файл — один раз за работу программы.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use radon_core::icons::{self, IconRgba};

/// Логический размер иконки в строке таблицы.
pub const ICON: f32 = 16.0;

enum Slot {
    Pending,
    Ready(TextureHandle),
    Missing,
}

pub struct Icons {
    tx: Sender<String>,
    rx: Receiver<(String, Option<IconRgba>)>,
    map: HashMap<String, Slot>,
    default: Option<TextureHandle>,
}

const DEFAULT_KEY: &str = "<default>";

impl Icons {
    pub fn new(ctx: &egui::Context) -> Self {
        // Под масштаб экрана: при 125 % иконка 20 px, чтобы не было мыла.
        let px = (ICON * ctx.pixels_per_point()).round().clamp(16.0, 64.0) as u32;
        let (tx, req_rx) = channel::<String>();
        let (res_tx, rx) = channel();
        let ctx2 = ctx.clone();
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || ctx2.request_repaint());
        std::thread::Builder::new()
            .name("radon-icons".into())
            .spawn(move || {
                while let Ok(first) = req_rx.recv() {
                    let mut batch = vec![first];
                    batch.extend(req_rx.try_iter());
                    for path in batch {
                        let icon = if path == DEFAULT_KEY {
                            icons::default_exe_icon()
                        } else {
                            icons::file_icon(&path, px)
                        };
                        if res_tx.send((path, icon)).is_err() {
                            return;
                        }
                    }
                    notify();
                }
            })
            .expect("поток иконок");
        let _ = tx.send(DEFAULT_KEY.into());
        Self {
            tx,
            rx,
            map: HashMap::new(),
            default: None,
        }
    }

    /// Забрать готовые иконки и превратить их в текстуры. Вызывается раз в кадр.
    pub fn poll(&mut self, ctx: &egui::Context) {
        for (path, icon) in self.rx.try_iter() {
            let tex = icon.map(|i| {
                let img = ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &i.rgba);
                ctx.load_texture(format!("icon:{path}"), img, TextureOptions::LINEAR)
            });
            if path == DEFAULT_KEY {
                self.default = tex;
            } else {
                self.map.insert(path, tex.map_or(Slot::Missing, Slot::Ready));
            }
        }
    }

    /// Иконка файла; пока она грузится или если её нет — стандартная иконка программы.
    pub fn get(&mut self, path: Option<&str>) -> Option<TextureId> {
        let Some(path) = path else {
            return self.default.as_ref().map(|t| t.id());
        };
        let key = path.to_lowercase();
        match self.map.get(&key) {
            Some(Slot::Ready(t)) => return Some(t.id()),
            Some(_) => {}
            None => {
                // Ключ кэша — путь в нижнем регистре; он же уходит в поток
                // (файловая система Windows регистр не различает), чтобы ответ лёг под тот же ключ.
                self.map.insert(key.clone(), Slot::Pending);
                let _ = self.tx.send(key);
            }
        }
        self.default.as_ref().map(|t| t.id())
    }

    /// Нарисовать иконку размером ICON×ICON (или пустое место того же размера).
    pub fn show(&mut self, ui: &mut egui::Ui, path: Option<&str>) {
        match self.get(path) {
            Some(id) => {
                ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(
                    id,
                    [ICON, ICON],
                )));
            }
            None => {
                ui.add_space(ICON);
            }
        }
    }
}
