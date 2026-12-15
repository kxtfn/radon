//! Debug window snapshot for checking the design without controlling the screen.
//!
//! `RADON_SHOT=file.bmp`: open the window off screen, wait for data,
//! save a frame as BMP and exit. Also:
//! `RADON_SHOT_SELECT=name.exe` selects a process, `RADON_SHOT_TAB=origin|resources|modules|network`,
//! `RADON_SHOT_THEME=dark|light`, `RADON_SHOT_SECTION=services`, `RADON_SHOT_LANG=ru|en`.
//! `RADON_SHOT_ANON` hides personal data (see [`Anon`]).
//! RADON_SHOT_SCALE controls egui zoom (1.0 to 2.0) at a fixed window size.
//! User settings are not saved in this mode, and "single instance" is not checked.

use std::collections::VecDeque;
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
    /// Drag a column's right edge: (column name, offset in points). `RADON_SHOT_DRAG=Status:60`
    pub drag: Option<(String, f32)>,
    drag_events: VecDeque<egui::Event>,
    drag_started: bool,
    /// Clicks to replay after the data is in: `RADON_SHOT_CLICKS=r@400,200;l@450,215`
    /// (r = right button, l = left, w = left double-click), one click every few frames.
    clicks: Vec<(char, egui::Pos2)>,
    /// How many seconds to run before the snapshot (for leak hunting); 4.5 by default
    hold: f32,
    start: Instant,
    /// Number of frames drawn (to measure frame cost)
    pub frames: u64,
    /// Total frame build time (ui), µs
    pub ui_us: u64,
    /// Frame time according to eframe (without waiting for vsync), µs
    pub frame_us: u64,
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
            drag: var("RADON_SHOT_DRAG").and_then(|v| {
                let (c, d) = v.split_once(':')?;
                Some((c.to_string(), d.parse().ok()?))
            }),
            drag_events: VecDeque::new(),
            drag_started: false,
            clicks: var("RADON_SHOT_CLICKS")
                .map(|v| {
                    v.split(';')
                        .filter_map(|c| {
                            let (b, xy) = c.split_once('@')?;
                            let (x, y) = xy.split_once(',')?;
                            Some((
                                b.chars().next()?,
                                egui::pos2(x.trim().parse().ok()?, y.trim().parse().ok()?),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            hold: var("RADON_SHOT_HOLD").and_then(|v| v.parse().ok()).unwrap_or(4.5),
            start: Instant::now(),
            frames: 0,
            ui_us: 0,
            frame_us: 0,
            stage: 0,
            done: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn enabled() -> bool {
        std::env::var_os("RADON_SHOT").is_some()
    }

    /// Returns true when it is time to select the process and tab (once).
    pub fn step(&mut self, ctx: &egui::Context) -> bool {
        self.frames += 1;
        if self.stage < 2 && self.hold <= 5.0 {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if std::env::var_os("RADON_SHOT_SPIN").is_some() {
            // Continuous repainting, as when the mouse moves over the window.
            ctx.request_repaint();
        } else {
            // Long run, as in normal use: repaint only on new data.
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
                let secs = self.start.elapsed().as_secs_f64();
                let _ = std::fs::write(
                    self.path.with_extension("txt"),
                    format!(
                        "frames {} in {secs:.1} s, ui {:.2} ms/frame, eframe {:.2} ms/frame\n",
                        self.frames,
                        self.ui_us as f64 / 1000.0 / self.frames.max(1) as f64,
                        self.frame_us as f64 / 1000.0 / self.frames.max(1) as f64
                    ),
                );
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => {}
        }
        false
    }
}

impl Shot {
    /// Whether it is time to start dragging (data is in, the snapshot is not taken yet).
    pub fn wants_drag(&self) -> Option<&(String, f32)> {
        (self.stage == 1 && !self.drag_started && self.start.elapsed() >= Duration::from_millis(2500))
            .then_some(self.drag.as_ref())
            .flatten()
    }

    /// Press at `from`, move to `to` over 8 frames, release.
    pub fn start_drag(&mut self, from: egui::Pos2, to: egui::Pos2) {
        use egui::{Event, Modifiers, PointerButton};
        self.drag_started = true;
        let e = &mut self.drag_events;
        e.push_back(Event::PointerMoved(from));
        e.push_back(Event::PointerButton {
            pos: from,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        for k in 1..=8 {
            e.push_back(Event::PointerMoved(from + (to - from) * (k as f32 / 8.0)));
        }
        e.push_back(Event::PointerButton {
            pos: to,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        e.push_back(Event::PointerMoved(to + egui::vec2(0.0, 200.0)));
    }

    /// One mouse event per frame.
    pub fn next_event(&mut self) -> Option<egui::Event> {
        if !self.clicks.is_empty() && self.stage == 1 && self.start.elapsed() >= Duration::from_millis(3000) {
            use egui::{Event, Modifiers, PointerButton};
            for (kind, pos) in std::mem::take(&mut self.clicks) {
                let button = if kind == 'r' {
                    PointerButton::Secondary
                } else {
                    PointerButton::Primary
                };
                let e = &mut self.drag_events;
                e.push_back(Event::PointerMoved(pos));
                for _ in 0..if kind == 'w' { 2 } else { 1 } {
                    for pressed in [true, false] {
                        e.push_back(Event::PointerButton {
                            pos,
                            button,
                            pressed,
                            modifiers: Modifiers::NONE,
                        });
                    }
                }
                // A few idle frames, so a menu can open before the next click.
                for _ in 0..4 {
                    e.push_back(Event::PointerMoved(pos));
                }
            }
        }
        self.drag_events.pop_front()
    }
}

/// 24-bit bottom-up BMP.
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

/// `RADON_SHOT_ANON`: hide personal data in the snapshot (for public screenshots).
///
/// Only the drawn text changes, after the frame is built, so paths, icons and
/// version info still resolve. The user name (whole word), the computer name and the
/// profile folder are replaced automatically; extra `from=to` pairs separated by `;`
/// cover the rest. `*suffix=to` replaces a whole text that ends with `suffix`
/// (window titles: `* - Discord=Discord`).
pub struct Anon {
    pairs: Vec<(String, String)>,
    suffixes: Vec<(String, String)>,
    user: Option<String>,
}

impl Anon {
    pub fn from_env() -> Option<Self> {
        std::env::var_os("RADON_SHOT")?;
        let spec = std::env::var("RADON_SHOT_ANON").ok()?;
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let mut pairs = Vec::new();
        let mut suffixes = Vec::new();
        if let Some(p) = env("USERPROFILE") {
            pairs.push((p, r"C:\Users\User".to_string()));
        }
        for part in spec.split(';') {
            if let Some((from, to)) = part.split_once('=')
                && !from.is_empty()
            {
                match from.strip_prefix('*') {
                    Some(suffix) => suffixes.push((suffix.to_string(), to.to_string())),
                    None => pairs.push((from.to_string(), to.to_string())),
                }
            }
        }
        if let Some(c) = env("COMPUTERNAME") {
            pairs.push((c, "DESKTOP-PC".to_string()));
        }
        Some(Self {
            pairs,
            suffixes,
            user: env("USERNAME").map(|u| u.to_lowercase()),
        })
    }

    fn scrub(&self, s: &str) -> Option<String> {
        if let Some((_, to)) = self
            .suffixes
            .iter()
            .find(|(suf, to)| s.ends_with(suf.as_str()) && s != to)
        {
            return Some(to.clone());
        }
        let mut out = s.to_string();
        for (from, to) in &self.pairs {
            if out.contains(from.as_str()) {
                out = out.replace(from.as_str(), to);
            }
        }
        if let Some(user) = &self.user {
            out = replace_word(&out, user, "User");
        }
        (out != s).then_some(out)
    }

    fn fix(&self, ctx: &egui::Context, shape: &mut egui::Shape) {
        match shape {
            egui::Shape::Vec(v) => v.iter_mut().for_each(|s| self.fix(ctx, s)),
            egui::Shape::Text(t) => {
                let job = &t.galley.job;
                if self.scrub(&job.text).is_none() {
                    return;
                }
                let mut new = (**job).clone();
                new.text.clear();
                new.sections.clear();
                for sec in &job.sections {
                    let part = &job.text[sec.byte_range.start.0..sec.byte_range.end.0];
                    let part = self.scrub(part).unwrap_or_else(|| part.to_string());
                    let start = new.text.len();
                    new.text.push_str(&part);
                    let mut sec = sec.clone();
                    sec.byte_range = egui::text::ByteIndex(start)..egui::text::ByteIndex(new.text.len());
                    new.sections.push(sec);
                }
                t.galley = ctx.fonts_mut(|f| f.layout_job(new));
            }
            _ => {}
        }
    }
}

/// Case-insensitive replace of `word` (lowercase) where it is not part of a longer word.
fn replace_word(s: &str, word: &str, to: &str) -> String {
    let lower = s.to_lowercase();
    if lower.len() != s.len() || !lower.contains(word) {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let is_word = |i: usize| bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric());
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(off) = lower[i..].find(word) {
        let at = i + off;
        let end = at + word.len();
        out.push_str(&s[i..at]);
        if (at == 0 || !is_word(at - 1)) && !is_word(end) {
            out.push_str(to);
        } else {
            out.push_str(&s[at..end]);
        }
        i = end;
    }
    out.push_str(&s[i..]);
    out
}

impl egui::Plugin for Anon {
    fn debug_name(&self) -> &'static str {
        "radon-anon"
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        for clipped in &mut output.shapes {
            self.fix(ctx, &mut clipped.shape);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::replace_word;

    #[test]
    fn whole_words_only() {
        assert_eq!(replace_word("Autorun for Evil", "evil", "User"), "Autorun for User");
        assert_eq!(replace_word("Devil evil_x evil", "evil", "User"), "Devil User_x User");
    }
}
