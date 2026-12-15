//! Отладочный снимок окна для проверки дизайна без управления экраном.
//!
//! `RADON_SHOT=файл.bmp` — открыть окно за пределами экрана, дождаться данных,
//! сохранить кадр в BMP и закрыться. Дополнительно:
//! `RADON_SHOT_SELECT=имя.exe` — выбрать процесс, `RADON_SHOT_TAB=origin|resources|modules|network`,
//! `RADON_SHOT_THEME=dark|light`, `RADON_SHOT_SECTION=services`, `RADON_SHOT_LANG=ru|en`.
//! Настройки пользователя в этом режиме не сохраняются, «одна копия» не проверяется.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage};

pub struct Shot {
    pub path: PathBuf,
    pub select: Option<String>,
    pub tab: Option<String>,
    pub theme: Option<String>,
    pub section: Option<String>,
    pub lang: Option<String>,
    /// Сколько секунд работать до снимка (для поиска утечек), по умолчанию 4,5
    hold: f32,
    start: Instant,
    stage: u8,
    done: Arc<AtomicBool>,
}

impl Shot {
    pub fn from_env() -> Option<Self> {
        let path = std::env::var_os("RADON_SHOT")?;
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Some(Self {
            path: PathBuf::from(path),
            select: var("RADON_SHOT_SELECT"),
            tab: var("RADON_SHOT_TAB"),
            theme: var("RADON_SHOT_THEME"),
            section: var("RADON_SHOT_SECTION"),
            lang: var("RADON_SHOT_LANG"),
            hold: var("RADON_SHOT_HOLD").and_then(|v| v.parse().ok()).unwrap_or(4.5),
            start: Instant::now(),
            stage: 0,
            done: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn enabled() -> bool {
        std::env::var_os("RADON_SHOT").is_some()
    }

    /// Возвращает true, когда пора выбрать процесс и вкладку (один раз).
    pub fn step(&mut self, ctx: &egui::Context) -> bool {
        if self.stage < 2 && self.hold <= 5.0 {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if std::env::var_os("RADON_SHOT_SPIN").is_some() {
            // Непрерывная перерисовка — как при движении мыши над окном.
            ctx.request_repaint();
        } else {
            // Долгий прогон — как в обычной работе: перерисовка только по данным.
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        let t = self.start.elapsed();
        match self.stage {
            0 if t >= Duration::from_millis(1500) => {
                self.stage = 1;
                return true;
            }
            1 if t >= Duration::from_secs_f32(self.hold) => {
                self.stage = 2;
                let path = self.path.clone();
                let done = self.done.clone();
                ctx.request_screenshot(move |img| {
                    let _ = std::fs::write(&path, bmp(&img));
                    done.store(true, Ordering::SeqCst);
                });
            }
            2 if self.done.load(Ordering::SeqCst) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => {}
        }
        false
    }
}

/// 24-битный BMP снизу вверх.
fn bmp(img: &ColorImage) -> Vec<u8> {
    let (w, h) = (img.width() as u32, img.height() as u32);
    let row = (w * 3).div_ceil(4) * 4;
    let size = 54 + row * h;
    let mut f = Vec::with_capacity(size as usize);
    f.extend_from_slice(b"BM");
    f.extend_from_slice(&size.to_le_bytes());
    f.extend_from_slice(&[0; 4]);
    f.extend_from_slice(&54u32.to_le_bytes());
    f.extend_from_slice(&40u32.to_le_bytes());
    f.extend_from_slice(&(w as i32).to_le_bytes());
    f.extend_from_slice(&(h as i32).to_le_bytes());
    f.extend_from_slice(&1u16.to_le_bytes());
    f.extend_from_slice(&24u16.to_le_bytes());
    f.extend_from_slice(&[0; 24]);
    for y in (0..h).rev() {
        for x in 0..w {
            let c = img.pixels()[(y * w + x) as usize];
            f.extend_from_slice(&[c.b(), c.g(), c.r()]);
        }
        f.extend(std::iter::repeat_n(0u8, (row - w * 3) as usize));
    }
    f
}
