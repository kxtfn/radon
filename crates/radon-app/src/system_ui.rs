//! The System section: an overview strip and cards with key figures and graphs.
//!
//! Data is collected by [`HwWorker`] on its own thread while the window is open and not
//! minimized, whichever section is shown: [`SystemPage::tick`] runs every frame, tells the thread
//! what to do and keeps the history here, in the UI. The history is time-based: every sample
//! keeps its time ([`tick_ms`], which also counts sleep), the x axis of the graphs is real time,
//! and a pause (minimized window, sleep) is a break in the line.
//!
//! Every card can be customized: the pencil in its header shows checkboxes next to its parts.
//! The choice is kept in [`Layout`], in the settings.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, Painter, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use radon_core::hardware::{HISTORY_MS, HwWorker, Mode, Msg, Sample, StaticInfo, tick_ms};
use serde::{Deserialize, Serialize};

use crate::fmt;
use crate::i18n::{is_ru, l};
use crate::lf;
use crate::theme::{self, size};
use crate::widgets;

const INTERVAL: Duration = Duration::from_secs(1);
const GAP: f32 = 12.0;
/// A longer step between two samples is a pause: the line breaks there.
const BREAK_MS: u64 = 2500;
/// The same for the GPU, which is read only every third second in the background.
const BREAK_GPU_MS: u64 = 4500;
/// Without the page on screen the sampling thread starts this long after the window opens,
/// so it does not compete with the first process scan.
const START_DELAY: Duration = Duration::from_secs(2);
/// Width of the checkbox column in edit mode.
const GUTTER: f32 = 20.0;
/// Opacity of hidden parts in edit mode.
const DIM: f32 = 0.38;

#[derive(Clone, Copy, PartialEq)]
enum Span {
    M1,
    M5,
    M15,
}

impl Span {
    fn ms(self) -> u64 {
        match self {
            Span::M1 => 60_000,
            Span::M5 => 300_000,
            Span::M15 => HISTORY_MS,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Span::M1 => l("1 min", "1 мин"),
            Span::M5 => l("5 min", "5 мин"),
            Span::M15 => l("15 min", "15 мин"),
        }
    }
}

// ───────────────────────────── Settings ─────────────────────────────

/// What the System page shows: overrides of the default visibility of cards and their parts.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Layout {
    /// `"cpu.cores"`: a part of the CPU card (of every card of that kind);
    /// `"card:disk:Samsung SSD 980"`: a whole card. Only values that differ from the default are kept.
    pub shown: BTreeMap<String, bool>,
}

impl Layout {
    fn get(&self, key: &str, default: bool) -> bool {
        self.shown.get(key).copied().unwrap_or(default)
    }
    fn set(&mut self, key: &str, default: bool, on: bool) {
        if on == default {
            self.shown.remove(key);
        } else {
            self.shown.insert(key.to_string(), on);
        }
    }
    /// Back to the defaults for the parts of every card of this kind.
    fn reset(&mut self, kind: Kind) {
        let prefix = format!("{}.", kind.key());
        self.shown.retain(|k, _| !k.starts_with(&prefix));
    }
}

// ───────────────────────────── Colors ─────────────────────────────

/// Component kind: each has its own color in graphs, scales and the strip on top of its card.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Cpu,
    Memory,
    Gpu,
    Disk,
    Net,
    Battery,
    System,
    Overview,
}

/// CPU, memory, GPU, disk, network, battery. Each passes 3:1 against the page, card and empty
/// scale tick colors of its palette (see the test below).
const GRAPHITE_DARK: [u32; 6] = [0x7DB4FF, 0xC39BFF, 0x5FD4C4, 0xA8D86E, 0xFFB070, 0xF2D16B];
const GRAPHITE_LIGHT: [u32; 6] = [0x1F5FC8, 0x7B3FCB, 0x00786C, 0x3F7D16, 0xB4510A, 0x8C6A00];
const INSTRUMENT_DARK: [u32; 6] = [0x6FA8DC, 0xB591D9, 0x55B3BC, 0x8DBF5A, 0xE0995A, 0xD9C25A];
const INSTRUMENT_LIGHT: [u32; 6] = [0x2F64A8, 0x7A4BA8, 0x17666E, 0x4A7A1E, 0xA85A1E, 0x8A6A0A];

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn palette(ui: &Ui) -> &'static [u32; 6] {
    let t = theme::t(ui);
    if t.bg == theme::DARK.bg {
        &GRAPHITE_DARK
    } else if t.bg == theme::LIGHT.bg {
        &GRAPHITE_LIGHT
    } else if ui.visuals().dark_mode {
        &INSTRUMENT_DARK
    } else {
        &INSTRUMENT_LIGHT
    }
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Kind::Cpu => "cpu",
            Kind::Memory => "memory",
            Kind::Gpu => "gpu",
            Kind::Disk => "disk",
            Kind::Net => "net",
            Kind::Battery => "battery",
            Kind::System => "system",
            Kind::Overview => "overview",
        }
    }

    fn color(self, ui: &Ui) -> Color32 {
        let c = palette(ui);
        match self {
            Kind::Cpu => hex(c[0]),
            Kind::Memory => hex(c[1]),
            Kind::Gpu => hex(c[2]),
            Kind::Disk => hex(c[3]),
            Kind::Net => hex(c[4]),
            Kind::Battery => hex(c[5]),
            Kind::System | Kind::Overview => theme::t(ui).ctl,
        }
    }

    /// Cards that exist once per device share their choice of parts.
    fn shared_note(self) -> Option<&'static str> {
        match self {
            Kind::Gpu => Some(l("Applies to every graphics card.", "Действует для всех видеокарт.")),
            Kind::Disk => Some(l("Applies to every disk.", "Действует для всех дисков.")),
            Kind::Net => Some(l(
                "Applies to every network adapter.",
                "Действует для всех сетевых адаптеров.",
            )),
            _ => None,
        }
    }
}

// ───────────────────────────── History ─────────────────────────────

/// Values of one track, one per sample time; NaN means no value (a gap in the line).
#[derive(Default)]
struct Series(VecDeque<f32>);

impl Series {
    fn padded(len: usize) -> Self {
        Series(std::iter::repeat_n(f32::NAN, len).collect())
    }
    fn push(&mut self, v: f32) {
        self.0.push_back(v);
    }
    fn trim(&mut self, n: usize) {
        let n = n.min(self.0.len());
        self.0.drain(..n);
    }
    /// Maximum over the points taken at `from` or later.
    fn max_since(&self, times: &VecDeque<u64>, from: u64) -> f32 {
        let i = times.partition_point(|t| *t < from);
        self.0
            .iter()
            .skip(i)
            .copied()
            .filter(|v| v.is_finite())
            .fold(0.0, f32::max)
    }
}

/// Fit the number of series to the number of devices; new series are padded with empty points
/// so that all series stay as long as their time track.
fn fit<T>(v: &mut Vec<T>, n: usize, make: impl Fn() -> T) {
    v.truncate(n);
    while v.len() < n {
        v.push(make());
    }
}

/// Two time tracks: the main one (a point per sample) and the GPU one (in the background the GPU
/// is read less often). Every series has exactly one value per time of its track.
#[derive(Default)]
struct History {
    times: VecDeque<u64>,
    cpu: Series,
    mhz: Series,
    cores: Vec<Series>,
    mem_used: Series,
    mem_cached: Series,
    disks: Vec<DiskHist>,
    /// By adapter LUID: adapters come and go
    nets: Vec<(u64, NetHist)>,
    battery: Series,
    gpu_times: VecDeque<u64>,
    gpus: Vec<GpuHist>,
}

struct NetHist {
    send: Series,
    recv: Series,
}

struct DiskHist {
    active: Series,
    read: Series,
    write: Series,
}

struct GpuHist {
    engines: [Series; 4],
    dedicated: Series,
    temp: Series,
}

impl GpuHist {
    fn padded(len: usize) -> Self {
        Self {
            engines: std::array::from_fn(|_| Series::padded(len)),
            dedicated: Series::padded(len),
            temp: Series::padded(len),
        }
    }
}

impl History {
    fn push(&mut self, s: &Sample) {
        // Times only grow; a sample from the past (should never happen) is dropped.
        if self.times.back().is_some_and(|t| *t >= s.tick) {
            return;
        }
        let len = self.times.len();
        self.times.push_back(s.tick);

        self.cpu.push(s.cpu.total);
        self.mhz.push(s.cpu.mhz.unwrap_or(f32::NAN));
        fit(&mut self.cores, s.cpu.cores.len(), || Series::padded(len));
        for (h, v) in self.cores.iter_mut().zip(&s.cpu.cores) {
            h.push(*v);
        }
        self.mem_used.push(s.mem.used() as f32);
        self.mem_cached.push(s.mem.cached.map_or(f32::NAN, |c| c as f32));

        fit(&mut self.disks, s.disks.len(), || DiskHist {
            active: Series::padded(len),
            read: Series::padded(len),
            write: Series::padded(len),
        });
        for (h, d) in self.disks.iter_mut().zip(&s.disks) {
            h.active.push(d.active);
            h.read.push(d.read as f32);
            h.write.push(d.write as f32);
        }

        for n in &s.nets {
            if !self.nets.iter().any(|(l, _)| *l == n.luid) {
                let h = NetHist {
                    send: Series::padded(len),
                    recv: Series::padded(len),
                };
                self.nets.push((n.luid, h));
            }
        }
        for (luid, h) in &mut self.nets {
            let n = s.nets.iter().find(|n| n.luid == *luid);
            h.send.push(n.map_or(f32::NAN, |n| n.send as f32));
            h.recv.push(n.map_or(f32::NAN, |n| n.recv as f32));
        }

        self.battery
            .push(s.battery.and_then(|b| b.percent).map_or(f32::NAN, |p| p as f32));

        if s.gpus_fresh {
            let glen = self.gpu_times.len();
            self.gpu_times.push_back(s.tick);
            fit(&mut self.gpus, s.gpus.len(), || GpuHist::padded(glen));
            for (h, g) in self.gpus.iter_mut().zip(&s.gpus) {
                for (e, v) in h.engines.iter_mut().zip(g.engines) {
                    e.push(v);
                }
                h.dedicated.push(g.dedicated_used.map_or(f32::NAN, |v| v as f32));
                h.temp.push(g.temp.unwrap_or(f32::NAN));
            }
        }
        self.trim(s.tick);
    }

    /// Forget what is older than the longest graph span.
    fn trim(&mut self, now: u64) {
        let from = now.saturating_sub(HISTORY_MS + 2 * BREAK_GPU_MS);
        let n = self.times.partition_point(|t| *t < from);
        if n > 0 {
            self.times.drain(..n);
            for s in [
                &mut self.cpu,
                &mut self.mhz,
                &mut self.mem_used,
                &mut self.mem_cached,
                &mut self.battery,
            ] {
                s.trim(n);
            }
            for s in &mut self.cores {
                s.trim(n);
            }
            for d in &mut self.disks {
                d.active.trim(n);
                d.read.trim(n);
                d.write.trim(n);
            }
            for (_, h) in &mut self.nets {
                h.send.trim(n);
                h.recv.trim(n);
            }
        }
        // Forget an adapter that is long gone (no points in the whole history).
        self.nets.retain(|(_, h)| h.recv.0.iter().any(|v| v.is_finite()));
        let n = self.gpu_times.partition_point(|t| *t < from);
        if n > 0 {
            self.gpu_times.drain(..n);
            for g in &mut self.gpus {
                for e in &mut g.engines {
                    e.trim(n);
                }
                g.dedicated.trim(n);
                g.temp.trim(n);
            }
        }
    }
}

// ───────────────────────────── Page ─────────────────────────────

pub struct SystemPage {
    ctx: egui::Context,
    /// The sampling thread: started on the first frame on this page, or [`START_DELAY`] after
    /// the window opens.
    worker: Option<HwWorker>,
    created: Instant,
    st: Option<Arc<StaticInfo>>,
    last: Option<Box<Sample>>,
    hist: History,
    span: Span,
    /// The card in edit mode (its id)
    editing: Option<String>,
    /// Hidden cards are listed (collapsed) so they can be shown again
    show_hidden: bool,
    /// Scroll to this card (a click in the overview)
    scroll_to: Option<String>,
    /// Process, thread and handle counts from the app's process collector, when it is running
    counts: Option<(usize, u64, u64)>,
    /// When "Copy all" was pressed, to show "Copied" for a moment.
    copied: Option<Instant>,
    /// Snapshot debugging: scroll the page by this many points (`RADON_SHOT_SCROLL`).
    shot_scroll: Option<f32>,
}

impl SystemPage {
    pub fn new(ctx: &egui::Context) -> Self {
        let shot = |k: &str| std::env::var_os("RADON_SHOT").and_then(|_| std::env::var(k).ok());
        Self {
            ctx: ctx.clone(),
            worker: None,
            created: Instant::now(),
            st: None,
            last: None,
            hist: History::default(),
            span: Span::M1,
            // Snapshot debugging: RADON_SHOT_EDIT=cpu opens a card in edit mode,
            // RADON_SHOT_HIDDEN=1 lists hidden cards.
            editing: shot("RADON_SHOT_EDIT"),
            show_hidden: shot("RADON_SHOT_HIDDEN").is_some(),
            scroll_to: None,
            counts: None,
            copied: None,
            shot_scroll: shot("RADON_SHOT_SCROLL").and_then(|v| v.parse().ok()),
        }
    }

    /// Every frame, whichever section is shown: keeps the sampling thread in step with the
    /// window (it sleeps while the window is minimized) and moves new samples into the history.
    /// `counts`: processes, threads and handles, if the app's process collector has fresh ones
    /// (then the sampling thread does not count them itself).
    pub fn tick(&mut self, ctx: &egui::Context, visible: bool, counts: Option<(usize, u64, u64)>) {
        self.counts = counts;
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let mode = if minimized {
            Mode::Off
        } else if visible {
            Mode::Visible
        } else {
            Mode::Background
        };
        let mode = shot_mode(self.created.elapsed()).unwrap_or(mode);
        if self.worker.is_none() {
            if mode == Mode::Off {
                return;
            }
            let left = START_DELAY.saturating_sub(self.created.elapsed());
            if mode == Mode::Background && !left.is_zero() {
                ctx.request_repaint_after(left);
                return;
            }
            let c = self.ctx.clone();
            self.worker = Some(HwWorker::spawn(INTERVAL, mode, Arc::new(move || c.request_repaint())));
        }
        let Some(w) = &self.worker else { return };
        // Snapshot debugging: RADON_SHOT_HWCOST=file.txt writes what the sampling thread has cost.
        if let Some(path) = crate::shot::Shot::enabled()
            .then(|| std::env::var_os("RADON_SHOT_HWCOST"))
            .flatten()
        {
            let c = w.cost();
            let per = (c.total_ms - c.start_ms) / c.samples.max(1) as f64;
            let _ = std::fs::write(
                path,
                format!(
                    "samples {}, start {:.1} ms, total {:.1} ms, {per:.2} ms per sample, counts from the app: {}\n",
                    c.samples,
                    c.start_ms,
                    c.total_ms,
                    self.counts.is_some()
                ),
            );
        }
        w.set_mode(mode);
        w.set_counts_needed(counts.is_none());
        while let Some(m) = w.try_recv() {
            match m {
                Msg::Static(st) => self.st = Some(st),
                Msg::Sample(s) => {
                    self.hist.push(&s);
                    self.last = Some(s);
                }
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui, layout: &mut Layout) {
        if self.worker.is_none() {
            // The app did not call `tick` (it always does): start here.
            let ctx = ui.ctx().clone();
            self.tick(&ctx, true, None);
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        // Snapshot debugging: RADON_SHOT_COPY=file.txt writes "Copy all" there on every frame.
        let shot_copy = crate::shot::Shot::enabled()
            .then(|| std::env::var_os("RADON_SHOT_COPY"))
            .flatten();
        let cards = match (&self.st, &self.last) {
            (Some(st), Some(last)) => cards(st, last, &self.hist),
            _ => Vec::new(),
        };
        let hidden = cards.iter().filter(|c| !layout.get(&c.card_key(), true)).count();
        if hidden == 0 {
            self.show_hidden = false;
        }
        let copy = self.header(ui, hidden) || shot_copy.is_some();
        let (Some(st), Some(last)) = (self.st.clone(), self.last.as_deref()) else {
            let t = theme::t(ui);
            ui.centered_and_justified(|ui| ui.label(RichText::new(l("Loading…", "Загрузка…")).color(t.weak)));
            return;
        };
        let now = tick_ms();
        let newest = self.hist.times.back().copied().unwrap_or(now);
        // The right edge is the newest sample while samples keep coming (so the graphs do not
        // creep between them), and the current time after a pause.
        let right = if now.saturating_sub(newest) <= 2 * INTERVAL.as_millis() as u64 + 500 {
            newest
        } else {
            now
        };
        let v = View {
            st: &st,
            s: last,
            counts: self.counts,
            h: &self.hist,
            span: self.span,
            right,
            now,
        };
        let mut area = egui::ScrollArea::vertical().auto_shrink(false);
        if let Some(y) = self.shot_scroll {
            area = area.vertical_scroll_offset(y);
        }
        if copy {
            widgets::copy_begin(ui.ctx());
        }
        let mut cx = Cx {
            layout,
            editing: &mut self.editing,
            copy,
            show_hidden: self.show_hidden,
            scroll_to: &mut self.scroll_to,
        };
        area.show(ui, |ui| place(ui, &v, &cards, &mut cx));
        if copy {
            let text = widgets::copy_end(ui.ctx()).trim().to_string();
            if let Some(path) = shot_copy {
                let _ = std::fs::write(path, text);
            } else {
                ui.ctx().copy_text(text);
                self.copied = Some(Instant::now());
            }
        }
    }

    /// The bar above the cards: history span switch, "Copy all", hidden cards and uptime.
    /// True when "Copy all" was clicked.
    fn header(&mut self, ui: &mut Ui, hidden: usize) -> bool {
        let mut copy = false;
        let t = theme::t(ui);
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), size::TOOLBAR), Sense::hover());
        ui.painter().rect_filled(bar, 0.0, t.panel);
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, t.line));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(bar.shrink2(vec2(10.0, 0.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new(l("History", "История")).size(12.0).color(t.weak));
                ui.add_space(2.0);
                for s in [Span::M1, Span::M5, Span::M15] {
                    if widgets::tool_button(ui, None, Some(s.name()), self.span == s, false)
                        .on_hover_text(l(
                            "How much history the graphs show",
                            "Сколько истории показывают графики",
                        ))
                        .clicked()
                    {
                        self.span = s;
                    }
                }
                ui.add_space(8.0);
                copy = widgets::tool_button(ui, None, Some(l("Copy all", "Копировать всё")), false, false)
                    .on_hover_text(l(
                        "Copy everything on this page as text. Right-click a row to copy just that row.",
                        "Скопировать всё со страницы текстом. Правый клик по строке копирует только её.",
                    ))
                    .clicked();
                if hidden > 0 {
                    let text = lf!("Hidden cards: {}", "Скрытые карточки: {}", hidden);
                    if widgets::tool_button(ui, None, Some(&text), self.show_hidden, false)
                        .on_hover_text(l(
                            "List the hidden cards, to show them again",
                            "Показать список скрытых карточек, чтобы вернуть их",
                        ))
                        .clicked()
                    {
                        self.show_hidden = !self.show_hidden;
                    }
                }
                if let Some(at) = self.copied {
                    let left = Duration::from_secs(2).saturating_sub(at.elapsed());
                    if left.is_zero() {
                        self.copied = None;
                    } else {
                        ui.label(RichText::new(l("Copied", "Скопировано")).size(12.0).color(t.weak));
                        ui.ctx().request_repaint_after(left);
                    }
                }
                if let Some(s) = &self.last {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(
                            RichText::new(fmt::duration(s.uptime))
                                .font(theme::mono(size::MONO))
                                .color(t.text),
                        );
                        ui.label(RichText::new(l("Uptime", "Время работы")).size(12.0).color(t.weak));
                    });
                }
            },
        );
        copy
    }
}

/// Snapshot debugging: `RADON_SHOT_OFF=5-20` acts as if the window were minimized from the 5th
/// to the 20th second, `RADON_SHOT_BG=20-40` as if another section were shown.
fn shot_mode(elapsed: Duration) -> Option<Mode> {
    static RANGES: std::sync::OnceLock<Vec<(Mode, f32, f32)>> = std::sync::OnceLock::new();
    let ranges = RANGES.get_or_init(|| {
        if !crate::shot::Shot::enabled() {
            return Vec::new();
        }
        [("RADON_SHOT_OFF", Mode::Off), ("RADON_SHOT_BG", Mode::Background)]
            .into_iter()
            .filter_map(|(k, m)| {
                let v = std::env::var(k).ok()?;
                let (a, b) = v.split_once('-')?;
                Some((m, a.trim().parse().ok()?, b.trim().parse().ok()?))
            })
            .collect()
    });
    let s = elapsed.as_secs_f32();
    ranges.iter().find(|(_, a, b)| (*a..*b).contains(&s)).map(|r| r.0)
}

/// Everything the cards need to draw one frame.
struct View<'a> {
    st: &'a StaticInfo,
    s: &'a Sample,
    /// Processes, threads, handles from the app, if fresher than the sample's
    counts: Option<(usize, u64, u64)>,
    h: &'a History,
    span: Span,
    /// Time at the right edge of the graphs, [`tick_ms`]
    right: u64,
    now: u64,
}

impl View<'_> {
    /// Time at the left edge of the graphs.
    fn from(&self) -> u64 {
        self.right.saturating_sub(self.span.ms())
    }
}

/// What the cards change while they are drawn.
struct Cx<'a> {
    layout: &'a mut Layout,
    editing: &'a mut Option<String>,
    copy: bool,
    show_hidden: bool,
    scroll_to: &'a mut Option<String>,
}

#[derive(Clone, PartialEq)]
enum Card {
    Overview,
    Cpu,
    Memory,
    Gpu(usize, String),
    Disk(usize, String),
    Net(usize, String),
    Battery,
    System,
}

impl Card {
    fn kind(&self) -> Kind {
        match self {
            Card::Overview => Kind::Overview,
            Card::Cpu => Kind::Cpu,
            Card::Memory => Kind::Memory,
            Card::Gpu(..) => Kind::Gpu,
            Card::Disk(..) => Kind::Disk,
            Card::Net(..) => Kind::Net,
            Card::Battery => Kind::Battery,
            Card::System => Kind::System,
        }
    }
    /// Stable id: the device name, not its position, for devices.
    fn id(&self) -> String {
        match self {
            Card::Gpu(_, n) | Card::Disk(_, n) | Card::Net(_, n) => format!("{}:{n}", self.kind().key()),
            _ => self.kind().key().to_string(),
        }
    }
    fn card_key(&self) -> String {
        format!("card:{}", self.id())
    }
}

fn cards(st: &StaticInfo, s: &Sample, h: &History) -> Vec<Card> {
    let mut v = vec![Card::Overview, Card::Cpu, Card::Memory];
    let n = st.gpus.len().min(s.gpus.len()).min(h.gpus.len());
    v.extend((0..n).map(|i| Card::Gpu(i, st.gpus[i].name.clone())));
    let n = st.disks.len().min(s.disks.len()).min(h.disks.len());
    v.extend((0..n).map(|i| {
        let d = &st.disks[i];
        let name = if d.model.is_empty() {
            d.index.to_string()
        } else {
            d.model.clone()
        };
        Card::Disk(i, name)
    }));
    v.extend(
        s.nets
            .iter()
            .enumerate()
            .filter(|(_, n)| h.nets.iter().any(|(l, _)| *l == n.luid))
            .map(|(i, n)| Card::Net(i, n.name.to_string())),
    );
    if st.battery.is_some() && s.battery.is_some() {
        v.push(Card::Battery);
    }
    v.push(Card::System);
    v
}

/// The overview across the top, then the cards in two columns if there is room: each next card
/// goes into the shorter column.
fn place(ui: &mut Ui, v: &View, cards: &[Card], cx: &mut Cx) {
    let full = ui.available_width();
    let shown: Vec<&Card> = cards
        .iter()
        .filter(|c| cx.show_hidden || cx.layout.get(&c.card_key(), true))
        .collect();
    let origin = ui.cursor().min + vec2(GAP, GAP);
    let mut top = 0.0;
    let mut rest = shown.as_slice();
    if let Some((first, tail)) = rest.split_first()
        && **first == Card::Overview
    {
        let r = ui
            .scope_builder(
                UiBuilder::new()
                    .max_rect(Rect::from_min_size(origin, vec2(full - 2.0 * GAP, f32::INFINITY)))
                    .layout(egui::Layout::top_down(egui::Align::Min)),
                |ui| v.draw(ui, first, cards, cx),
            )
            .response
            .rect;
        top = r.height() + GAP;
        rest = tail;
    }
    let cols = if full >= 860.0 { 2 } else { 1 };
    let cw = ((full - GAP * (cols as f32 + 1.0)) / cols as f32).floor();
    let mut col_h = vec![top; cols];
    for &c in rest {
        let i = (0..cols).min_by(|a, b| col_h[*a].total_cmp(&col_h[*b])).unwrap_or(0);
        let min = origin + vec2(i as f32 * (cw + GAP), col_h[i]);
        let r = ui
            .scope_builder(
                UiBuilder::new()
                    .max_rect(Rect::from_min_size(min, vec2(cw, f32::INFINITY)))
                    .layout(egui::Layout::top_down(egui::Align::Min)),
                |ui| v.draw(ui, c, cards, cx),
            )
            .response
            .rect;
        col_h[i] += r.height() + GAP;
    }
    let total = col_h.iter().copied().fold(top, f32::max);
    ui.allocate_rect(
        Rect::from_min_size(origin - vec2(GAP, GAP), vec2(full, total + GAP)),
        Sense::hover(),
    );
}

impl View<'_> {
    fn draw(&self, ui: &mut Ui, c: &Card, all: &[Card], cx: &mut Cx) {
        match c {
            Card::Overview => self.overview(ui, all, cx),
            Card::Cpu => self.cpu(ui, cx),
            Card::Memory => self.memory(ui, cx),
            Card::Gpu(i, _) => self.gpu(ui, cx, c, *i),
            Card::Disk(i, _) => self.disk(ui, cx, c, *i),
            Card::Net(i, _) => self.net(ui, cx, c, *i),
            Card::Battery => self.battery(ui, cx),
            Card::System => self.system(ui, cx),
        }
    }
}

// ───────────────────────────── Card frame ─────────────────────────────

/// Card header: title, the main figure on the right with a scale before it, subtitle.
struct Head {
    card: Card,
    title: String,
    figure: Option<String>,
    /// Filled ticks of the 8-tick scale and whether the last ones turn amber
    scale: Option<(usize, bool)>,
    sub: String,
}

/// Editing context of one card: which parts are shown, whether checkboxes are drawn.
struct Ed<'a> {
    layout: &'a mut Layout,
    kind: Kind,
    editing: bool,
    copy: bool,
    /// A click in the overview: scroll to this card
    goto: Option<String>,
}

impl Ed<'_> {
    fn key(&self, item: &str) -> String {
        format!("{}.{item}", self.kind.key())
    }
    fn on(&self, item: &str, default: bool) -> bool {
        self.layout.get(&self.key(item), default)
    }
    fn flip(&mut self, item: &str, default: bool) {
        let key = self.key(item);
        let on = self.layout.get(&key, default);
        self.layout.set(&key, default, !on);
    }

    /// An optional part of a card (a graph, a group of rows). A `heading` part starts with a
    /// subheading. In edit mode a checkbox with the part's name comes first, and a hidden part is
    /// drawn dimmed; otherwise a hidden part is skipped.
    fn part(
        &mut self,
        ui: &mut Ui,
        item: &str,
        default: bool,
        label: &str,
        heading: bool,
        draw: impl FnOnce(&mut Ui, &mut Self),
    ) {
        let on = self.on(item, default);
        if !self.editing {
            if on {
                if heading {
                    section(ui, label);
                }
                draw(ui, self);
            }
            return;
        }
        ui.add_space(if heading { 6.0 } else { 2.0 });
        if widgets::check(ui, on, label, true).clicked() {
            self.flip(item, default);
        }
        if on {
            draw(ui, self);
        } else {
            let copy = self.copy;
            dimmed(ui, copy, |ui| draw(ui, self));
        }
    }
}

/// Draws hidden parts in edit mode: faded, and left out of "Copy all".
fn dimmed<R>(ui: &mut Ui, copy: bool, f: impl FnOnce(&mut Ui) -> R) -> R {
    let ctx = ui.ctx().clone();
    // Lines collected so far are put aside and returned afterwards, so the hidden part adds none.
    let saved = copy.then(|| widgets::copy_end(&ctx));
    let r = ui
        .scope(|ui| {
            ui.multiply_opacity(DIM);
            f(ui)
        })
        .inner;
    if let Some(s) = saved {
        widgets::copy_begin(&ctx);
        if !s.is_empty() {
            widgets::copy_line(ui, s);
        }
    }
    r
}

/// Card: a flat panel with a 1 px border and a 2 px strip of the component's color on top;
/// a pencil in the header switches the card into edit mode.
fn card(ui: &mut Ui, cx: &mut Cx, head: Head, body: impl FnOnce(&mut Ui, &mut Ed)) {
    let t = theme::t(ui);
    let kind = head.card.kind();
    let color = kind.color(ui);
    let id = head.card.id();
    let card_key = head.card.card_key();
    let hidden = !cx.layout.get(&card_key, true);
    let editing = !hidden && cx.editing.as_deref() == Some(id.as_str());
    // The overview repeats the cards: "Copy all" takes the cards only.
    if !hidden && kind != Kind::Overview {
        widgets::copy_line(ui, String::new());
        widgets::copy_line(
            ui,
            match &head.figure {
                Some(f) => format!("{} — {f}", head.title),
                None => head.title.clone(),
            },
        );
        if !head.sub.is_empty() {
            widgets::copy_line(ui, head.sub.clone());
        }
    }
    let frame = egui::Frame::new()
        .fill(t.panel)
        .stroke(Stroke::new(1.0, if editing { t.accent } else { t.line }))
        .corner_radius(2)
        .inner_margin(egui::Margin {
            left: 10,
            right: 10,
            top: 11,
            bottom: 10,
        });
    let mut goto = None;
    let resp = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        if hidden {
            ui.multiply_opacity(0.6);
        }
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.set_min_height(20.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add(egui::Label::new(RichText::new(&head.title).font(theme::semibold(12.5)).color(t.text)).truncate())
                .context_menu(|ui| copy_item(ui, &head.title));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if hidden {
                    if widgets::tool_button(ui, None, Some(l("Show", "Показать")), false, false)
                        .on_hover_text(l("Show this card again", "Снова показывать эту карточку"))
                        .clicked()
                    {
                        cx.layout.set(&card_key, true, true);
                    }
                    return;
                }
                if editing {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let done = widgets::tool_button(ui, None, Some(l("Done", "Готово")), true, false);
                    if done.clicked() {
                        // The pencil takes this place next frame: it must not inherit the focus.
                        done.surrender_focus();
                        *cx.editing = None;
                    }
                    if widgets::tool_button(ui, None, Some(l("Reset", "Сбросить")), false, false)
                        .on_hover_text(l(
                            "Show this card's default set of figures, rows and graphs",
                            "Вернуть набор цифр, строк и графиков по умолчанию",
                        ))
                        .clicked()
                    {
                        cx.layout.reset(kind);
                    }
                    return;
                }
                if pencil(ui)
                    .on_hover_text(l(
                        "Customize: choose the figures, rows and graphs this card shows",
                        "Настроить: выбрать, какие цифры, строки и графики показывает карточка",
                    ))
                    .clicked()
                {
                    *cx.editing = Some(id.clone());
                }
                if let Some(f) = &head.figure {
                    ui.label(RichText::new(f).font(theme::mono(13.0)).color(t.text));
                }
                if let Some((filled, warn)) = head.scale {
                    scale(ui, color, filled, warn);
                }
            });
        });
        if !head.sub.is_empty() {
            ui.add(egui::Label::new(RichText::new(&head.sub).size(size::SMALL).color(t.weak)).truncate())
                .context_menu(|ui| copy_item(ui, &head.sub));
        }
        if hidden {
            return;
        }
        if editing {
            ui.add_space(6.0);
            let mut hint = l("Tick what this card shows.", "Отметьте, что показывать в карточке.").to_string();
            if let Some(n) = kind.shared_note() {
                hint = format!("{hint} {n}");
            }
            ui.add(egui::Label::new(RichText::new(hint).size(size::SMALL).color(t.weak)).wrap());
            if widgets::check(ui, false, l("Hide the whole card", "Скрыть всю карточку"), true).clicked()
            {
                cx.layout.set(&card_key, true, false);
                *cx.editing = None;
            }
        }
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut ed = Ed {
            layout: &mut *cx.layout,
            kind,
            editing,
            copy: cx.copy,
            goto: None,
        };
        body(ui, &mut ed);
        goto = ed.goto;
    });
    let r = resp.response.rect;
    ui.painter().rect_filled(
        Rect::from_min_size(r.min, vec2(r.width(), 2.0)),
        egui::CornerRadius {
            nw: 2,
            ne: 2,
            sw: 0,
            se: 0,
        },
        color,
    );
    if cx.scroll_to.as_deref() == Some(id.as_str()) {
        ui.scroll_to_rect(r, Some(egui::Align::TOP));
        *cx.scroll_to = None;
    }
    if goto.is_some() {
        *cx.scroll_to = goto;
    }
}

/// A 20 px icon button with a pencil.
fn pencil(ui: &mut Ui) -> egui::Response {
    let t = theme::t(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    let p = ui.painter();
    if resp.hovered() {
        p.rect(rect, 2.0, t.hover, Stroke::new(1.0, t.ctl), StrokeKind::Inside);
    }
    let c = if resp.hovered() { t.text } else { t.weak };
    let at = |x: f32, y: f32| rect.min + vec2(x, y);
    // Body from the tip (bottom left) to the end (top right), a small tip and the eraser band.
    p.line_segment([at(6.6, 13.4), at(13.2, 6.8)], Stroke::new(3.0, c));
    p.add(egui::Shape::convex_polygon(
        vec![at(4.6, 15.4), at(5.3, 12.3), at(7.7, 14.7)],
        c,
        Stroke::NONE,
    ));
    p.line_segment([at(13.6, 6.4), at(14.8, 5.2)], Stroke::new(3.0, c));
    widgets::focus(p, t, &resp);
    resp
}

/// "Copy" in a right-click menu.
fn copy_item(ui: &mut Ui, text: &str) {
    widgets::menu_begin(ui);
    ui.set_min_width(160.0);
    if widgets::menu_item(
        ui,
        Some(crate::glyphs::Glyph::Copy),
        l("Copy", "Копировать"),
        None,
        true,
        false,
    )
    .clicked()
    {
        ui.ctx().copy_text(text.to_string());
        ui.close();
    }
}

// ───────────────────────────── Overview ─────────────────────────────

/// One tile of the overview: the component's main figure and its last minute.
struct Tile<'a> {
    card: &'a Card,
    name: String,
    figure: String,
    line: Option<Line<'a>>,
}

impl View<'_> {
    fn overview(&self, ui: &mut Ui, all: &[Card], cx: &mut Cx) {
        let head = Head {
            card: Card::Overview,
            title: l("Overview", "Обзор").into(),
            figure: None,
            scale: None,
            sub: String::new(),
        };
        // A hidden card has no tile either.
        let tiles: Vec<Tile> = all
            .iter()
            .filter(|c| cx.layout.get(&c.card_key(), true))
            .filter_map(|c| self.tile(ui, c))
            .collect();
        card(ui, cx, head, |ui, ed| {
            let t = theme::t(ui);
            let shown: Vec<&Tile> = tiles
                .iter()
                .filter(|tl| ed.editing || ed.on(tl.card.kind().key(), true))
                .collect();
            if shown.is_empty() {
                return;
            }
            let gap = 6.0;
            let full = ui.available_width();
            let cols = (((full + gap) / (150.0 + gap)) as usize).clamp(1, shown.len());
            let w = ((full - gap * (cols as f32 - 1.0)) / cols as f32).floor();
            let h = 58.0;
            let rows = shown.len().div_ceil(cols);
            let (area, _) = ui.allocate_exact_size(vec2(full, rows as f32 * (h + gap) - gap), Sense::hover());
            for (k, tl) in shown.iter().enumerate() {
                let r = Rect::from_min_size(
                    area.min + vec2((k % cols) as f32 * (w + gap), (k / cols) as f32 * (h + gap)),
                    vec2(w, h),
                );
                let item = tl.card.kind().key();
                let on = ed.on(item, true);
                let id = tl.card.id();
                let resp = ui.interact(r, ui.scope_id().with(("tile", &id)), Sense::click());
                let mut p = ui.painter_at(r.expand(1.0));
                if !on {
                    p.set_opacity(DIM);
                }
                let color = tl.card.kind().color(ui);
                p.rect(
                    r,
                    0.0,
                    if resp.hovered() { t.hover } else { t.bg },
                    Stroke::new(1.0, t.line),
                    StrokeKind::Inside,
                );
                p.rect_filled(Rect::from_min_size(r.min, vec2(r.width(), 2.0)), 0.0, color);
                let figure = p.layout_no_wrap(tl.figure.clone(), theme::mono(12.5), t.text);
                let fw = figure.size().x;
                p.galley(pos2(r.right() - 7.0 - fw, r.top() + 7.0), figure, t.text);
                let name = one_line(
                    &p,
                    &tl.name,
                    egui::FontId::proportional(size::SMALL),
                    t.weak,
                    (r.width() - 22.0 - fw).max(10.0),
                );
                p.galley(pos2(r.left() + 7.0, r.top() + 8.0), name, t.weak);
                if let Some(line) = &tl.line {
                    let plot_r = Rect::from_min_max(pos2(r.left() + 1.0, r.top() + 27.0), r.max - vec2(1.0, 1.0));
                    plot(&p, plot_r, self.right, 60_000, std::slice::from_ref(line));
                }
                if ed.editing {
                    let b = Rect::from_min_size(pos2(r.right() - 22.0, r.bottom() - 24.0), vec2(20.0, 24.0));
                    if ui.put(b, |ui: &mut Ui| widgets::check(ui, on, "", true)).clicked() {
                        ed.flip(item, true);
                    }
                } else {
                    if resp.clicked() {
                        ed.goto = Some(id.clone());
                    }
                    resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                }
            }
        });
    }

    fn tile<'a>(&'a self, ui: &Ui, c: &'a Card) -> Option<Tile<'a>> {
        let color = c.kind().color(ui);
        let h = self.h;
        let line = |s: &'a Series, max: f32| Some(Line::new(&h.times, s, color, max, pct_f).fill());
        Some(match c {
            Card::Cpu => Tile {
                card: c,
                name: l("CPU", "Процессор").into(),
                figure: fmt::pct(self.s.cpu.total),
                line: line(&h.cpu, 100.0),
            },
            Card::Memory => {
                let m = &self.s.mem;
                Tile {
                    card: c,
                    name: l("Memory", "Память").into(),
                    figure: fmt::pct(pct_of(m.used(), m.total)),
                    line: line(&h.mem_used, m.total as f32),
                }
            }
            Card::Gpu(i, _) => {
                let gh = h.gpus.get(*i)?;
                let n = self.st.gpus.len();
                Tile {
                    card: c,
                    name: if n > 1 {
                        lf!("GPU {}", "ГП {}", i)
                    } else {
                        l("GPU", "ГП").into()
                    },
                    figure: fmt::pct(self.s.gpus.get(*i)?.total),
                    line: Some(
                        Line::new(&h.gpu_times, &gh.engines[0], color, 100.0, pct_f)
                            .fill()
                            .brk(BREAK_GPU_MS),
                    ),
                }
            }
            Card::Disk(i, _) => {
                let d = self.s.disks.get(*i)?;
                let letters: Vec<String> = d.volumes.iter().map(|v| format!("{}:", v.letter)).collect();
                let mut name = lf!("Disk {}", "Диск {}", self.st.disks[*i].index);
                if !letters.is_empty() {
                    name = format!("{name} ({})", letters.join(" "));
                }
                Tile {
                    card: c,
                    name,
                    figure: fmt::pct(d.active),
                    line: line(&h.disks.get(*i)?.active, 100.0),
                }
            }
            Card::Net(i, _) => {
                let n = self.s.nets.get(*i)?;
                let (_, nh) = h.nets.iter().find(|(l, _)| *l == n.luid)?;
                let from = self.right.saturating_sub(60_000);
                let peak = nh.recv.max_since(&h.times, from).max(nh.send.max_since(&h.times, from));
                Tile {
                    card: c,
                    name: n.name.to_string(),
                    figure: format!("↓ {}", fmt::bits(n.recv)),
                    line: Some(
                        Line::new(
                            &h.times,
                            &nh.recv,
                            color,
                            nice(peak * 8.0 / 1e6, 0.1) * 1e6 / 8.0,
                            bits_f,
                        )
                        .fill(),
                    ),
                }
            }
            Card::Battery => {
                let b = self.s.battery?;
                Tile {
                    card: c,
                    name: l("Battery", "Батарея").into(),
                    figure: b.percent.map_or("—".into(), |p| lf!("{}%", "{} %", p)),
                    line: line(&h.battery, 100.0),
                }
            }
            Card::Overview | Card::System => return None,
        })
    }
}

// ───────────────────────────── Cards ─────────────────────────────

impl View<'_> {
    fn cpu(&self, ui: &mut Ui, cx: &mut Cx) {
        let ci = &self.st.cpu;
        let s = &self.s.cpu;
        let (procs, threads, handles) =
            self.counts
                .unwrap_or((s.processes as usize, s.threads as u64, s.handles as u64));
        let head = Head {
            card: Card::Cpu,
            title: l("CPU", "Процессор").into(),
            figure: Some(fmt::pct(s.total)),
            scale: Some((load_ticks(s.total / 100.0), true)),
            sub: ci.name.clone(),
        };
        card(ui, cx, head, |ui, ed| {
            let t = theme::t(ui);
            let c = Kind::Cpu.color(ui);
            ed.part(
                ui,
                "graph",
                true,
                l("Utilization and speed graph", "График загрузки и частоты"),
                false,
                |ui, _| {
                    let top = nice(
                        self.h
                            .mhz
                            .max_since(&self.h.times, self.from())
                            .max(ci.base_mhz as f32 * 1.5),
                        100.0,
                    );
                    self.main_graph(
                        ui,
                        84.0,
                        "",
                        &[
                            Line::new(&self.h.times, &self.h.cpu, c, 100.0, pct_f)
                                .fill()
                                .label(l("Utilization", "Загрузка")),
                            Line::new(&self.h.times, &self.h.mhz, c, top, ghz)
                                .dashed()
                                .label(l("Speed", "Частота")),
                        ],
                    );
                },
            );
            figures(
                ui,
                ed,
                &[
                    Fig::new("util", l("Utilization", "Загрузка"), fmt::pct(s.total)),
                    Fig::new("speed", l("Speed", "Частота"), s.mhz.map_or("—".into(), ghz)),
                    Fig::new("processes", l("Processes", "Процессы"), fmt::num(procs as u64)),
                    Fig::new("threads", l("Threads", "Потоки"), fmt::num(threads)),
                    Fig::new("handles", l("Handles", "Дескрипторы"), fmt::num(handles)),
                    Fig::new("uptime", l("Uptime", "Время работы"), fmt::duration(self.s.uptime)).off(),
                ],
            );
            if !self.h.cores.is_empty() {
                ed.part(
                    ui,
                    "cores",
                    true,
                    l("Logical processors", "Логические процессоры"),
                    true,
                    |ui, _| {
                        let n = self.h.cores.len();
                        let cols = ((ui.available_width() / 96.0) as usize).clamp(2, 8).min(n);
                        grid(ui, cols, n, |ui, i| {
                            self.graph(
                                ui,
                                40.0,
                                Some(&lf!("CPU {}", "ЦП {}", i)),
                                &[Line::new(&self.h.times, &self.h.cores[i], c, 100.0, pct_f).fill()],
                            );
                        });
                    },
                );
            }
            ed.part(ui, "details", true, l("Details", "Сведения"), true, |ui, ed| {
                let mut r = Vec::new();
                if ci.base_mhz > 0 {
                    r.push(Row::new("base", l("Base speed", "Базовая частота"), ghz(ci.base_mhz as f32)));
                }
                if ci.sockets > 1 {
                    r.push(Row::new("sockets", l("Sockets", "Процессоров"), ci.sockets.to_string()));
                }
                let cores = match ci.hybrid {
                    Some((p, e)) => lf!("{} ({} P + {} E)", "{} ({} P + {} E)", ci.cores, p, e),
                    None => ci.cores.to_string(),
                };
                r.push(Row::new("cores", l("Cores", "Ядра"), cores));
                r.push(Row::new(
                    "threads",
                    l("Logical processors", "Логические процессоры"),
                    ci.threads.to_string(),
                ));
                let caches: Vec<String> = [("L1", ci.l1), ("L2", ci.l2), ("L3", ci.l3)]
                    .iter()
                    .filter(|c| c.1 > 0)
                    .map(|(n, b)| format!("{n} {}", fmt::bytes(*b)))
                    .collect();
                if !caches.is_empty() {
                    r.push(Row::new("cache", l("Cache", "Кэш"), caches.join(" · ")));
                }
                r.push(
                    Row::new("temp", l("Temperature", "Температура"), RichText::new(l("n/a", "н/д")).color(t.weak))
                        .hint(l(
                            "Windows has no official API for CPU temperature. Reading it from LibreHardwareMonitor (when it is running) is planned.",
                            "У Windows нет официального способа узнать температуру процессора. Чтение из LibreHardwareMonitor (если он запущен) запланировано.",
                        )),
                );
                rows(ui, ed, r);
            });
        });
    }

    fn memory(&self, ui: &mut Ui, cx: &mut Cx) {
        let m = &self.s.mem;
        let sm = &self.st.smbios;
        let used_pct = pct_of(m.used(), m.total);
        // "32 GB DDR4-3200": installed memory size, module type and speed.
        let installed = self.st.mem_installed.unwrap_or(m.total);
        let mut sub = fmt::bytes(installed);
        if let Some(mm) = sm.modules.first() {
            if !mm.kind.is_empty() {
                sub = format!("{sub} {}", mm.kind);
                if mm.speed > 0 {
                    sub = format!("{sub}-{}", mm.speed);
                }
            }
            if !mm.form.is_empty() {
                sub = format!("{sub} · {}", mm.form);
            }
        }
        let head = Head {
            card: Card::Memory,
            title: l("Memory", "Память").into(),
            figure: Some(format!("{} · {}", fmt::bytes(m.used()), fmt::pct(used_pct))),
            scale: Some((capacity_ticks(used_pct / 100.0), true)),
            sub,
        };
        card(ui, cx, head, |ui, ed| {
            let t = theme::t(ui);
            let c = Kind::Memory.color(ui);
            ed.part(
                ui,
                "graph",
                true,
                l("Usage graph", "График использования"),
                false,
                |ui, _| {
                    self.main_graph(
                        ui,
                        84.0,
                        &fmt::bytes(m.total),
                        &[
                            Line::new(&self.h.times, &self.h.mem_used, c, m.total as f32, bytes_f)
                                .fill()
                                .label(l("In use", "Занято")),
                            Line::new(&self.h.times, &self.h.mem_cached, c, m.total as f32, bytes_f)
                                .dashed()
                                .label(l("Cached", "Кэш")),
                        ],
                    );
                },
            );
            ed.part(
                ui,
                "composition",
                true,
                l("Composition bar", "Полоса состава"),
                false,
                |ui, _| {
                    // Memory composition: in use | cached | free.
                    ui.add_space(4.0);
                    let cached = m.cached.unwrap_or(0).min(m.available);
                    let free = m.available - cached;
                    let parts = [
                        (m.used(), c, l("In use", "Занято")),
                        (cached, c.gamma_multiply(0.45), l("Cached", "Кэш")),
                        (free, t.track, l("Free", "Свободно")),
                    ];
                    composition(ui, &parts, m.total);
                },
            );
            figures(
                ui,
                ed,
                &[
                    Fig::new("used", l("In use", "Занято"), fmt::bytes(m.used())),
                    Fig::new("available", l("Available", "Доступно"), fmt::bytes(m.available)),
                    Fig::new("cached", l("Cached", "Кэш"), m.cached.map_or("—".into(), fmt::bytes)),
                    Fig::new(
                        "commit",
                        l("Committed", "Выделено"),
                        format!("{} / {}", fmt::bytes(m.commit), fmt::bytes(m.commit_limit)),
                    ),
                    Fig::new("paged", l("Paged pool", "Выгружаемый пул"), fmt::bytes(m.paged_pool)),
                    Fig::new(
                        "nonpaged",
                        l("Non-paged pool", "Невыгружаемый пул"),
                        fmt::bytes(m.nonpaged_pool),
                    ),
                ],
            );
            ed.part(ui, "details", true, l("Details", "Сведения"), true, |ui, ed| {
                let mut r = vec![Row::new(
                    "installed",
                    l("Installed", "Установлено"),
                    fmt::bytes(installed),
                )];
                if installed > m.total {
                    r.push(Row::new(
                        "reserved",
                        l("Hardware reserved", "Зарезервировано"),
                        fmt::bytes(installed - m.total),
                    ));
                }
                if sm.slots > 0 {
                    r.push(Row::new(
                        "slots",
                        l("Slots used", "Занято разъёмов"),
                        lf!("{} of {}", "{} из {}", sm.modules.len(), sm.slots),
                    ));
                }
                // "Controller0-ChannelA-DIMM0" -> "ChannelA-DIMM0", if the short names stay unique.
                let full: Vec<&str> = sm
                    .modules
                    .iter()
                    .map(|m| {
                        if m.slot.is_empty() {
                            m.bank.as_str()
                        } else {
                            m.slot.as_str()
                        }
                    })
                    .collect();
                let short: Vec<&str> = full.iter().map(|s| s.find("Channel").map_or(*s, |i| &s[i..])).collect();
                let unique = short.iter().enumerate().all(|(i, a)| !short[..i].contains(a));
                let names = if unique { short } else { full };
                for (i, (mm, slot)) in sm.modules.iter().zip(names).enumerate() {
                    let mut v = fmt::bytes(mm.size);
                    if !mm.kind.is_empty() {
                        v = format!("{v} {}", mm.kind);
                    }
                    let speed = if mm.configured > 0 { mm.configured } else { mm.speed };
                    if speed > 0 {
                        v = lf!("{} · {} MT/s", "{} · {} МТ/с", v, speed);
                    }
                    let maker = [mm.manufacturer.as_str(), mm.part.as_str()]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !maker.is_empty() {
                        v = format!("{v} · {maker}");
                    }
                    // A long slot name does not fit the key column: number the module
                    // and show the slot name on hover.
                    if slot.chars().count() > 15 {
                        r.push(Row::new("modules", &lf!("Module {}", "Модуль {}", i + 1), v).hint(slot));
                    } else {
                        r.push(Row::new("modules", slot, v));
                    }
                }
                rows(ui, ed, r);
            });
        });
    }

    fn gpu(&self, ui: &mut Ui, cx: &mut Cx, cd: &Card, i: usize) {
        let gi = &self.st.gpus[i];
        let g = &self.s.gpus[i];
        let h = &self.h.gpus[i];
        let mut sub = Vec::new();
        if gi.dedicated > 0 {
            sub.push(lf!("{} dedicated", "{} выделенной памяти", fmt::bytes(gi.dedicated)));
        }
        if let Some(d) = &gi.driver {
            sub.push(match gi.nvidia_driver() {
                Some(nv) => lf!("driver {} ({})", "драйвер {} ({})", nv, d),
                None => lf!("driver {}", "драйвер {}", d),
            });
        }
        let head = Head {
            card: cd.clone(),
            title: gi.name.clone(),
            figure: Some(fmt::pct(g.total)),
            scale: Some((load_ticks(g.total / 100.0), true)),
            sub: sub.join(" · "),
        };
        card(ui, cx, head, |ui, ed| {
            let t = theme::t(ui);
            let c = Kind::Gpu.color(ui);
            let gt = &self.h.gpu_times;
            let engines: [(&str, &str); 4] = [
                ("3d", l("3D", "3D")),
                ("copy", l("Copy", "Копирование")),
                ("decode", l("Video decode", "Видеодекодер")),
                ("encode", l("Video encode", "Видеокодер")),
            ];
            toggle_grid(ui, ed, 2, &engines, |ui, k| {
                self.graph(
                    ui,
                    52.0,
                    Some(engines[k].1),
                    &[Line::new(gt, &h.engines[k], c, 100.0, pct_f).fill().brk(BREAK_GPU_MS)],
                );
            });
            if gi.dedicated > 0 {
                ed.part(
                    ui,
                    "vram",
                    true,
                    l("Dedicated memory graph", "График выделенной памяти"),
                    false,
                    |ui, _| {
                        self.graph_top(
                            ui,
                            48.0,
                            Some(l("Dedicated memory", "Выделенная память")),
                            &fmt::bytes(gi.dedicated),
                            &[Line::new(gt, &h.dedicated, c, gi.dedicated as f32, bytes_f)
                                .fill()
                                .brk(BREAK_GPU_MS)],
                        );
                    },
                );
            }
            if h.temp.max_since(gt, self.from()) > 0.0 {
                ed.part(
                    ui,
                    "temp_graph",
                    true,
                    l("Temperature graph", "График температуры"),
                    false,
                    |ui, _| {
                        ui.add_space(2.0);
                        self.graph_top(
                            ui,
                            48.0,
                            Some(l("Temperature", "Температура")),
                            "100 °C",
                            &[Line::new(gt, &h.temp, c, 100.0, celsius).brk(BREAK_GPU_MS)],
                        );
                    },
                );
            }

            let mut items = vec![Fig::new("util", l("Utilization", "Загрузка"), fmt::pct(g.total))];
            if gi.dedicated > 0 {
                items.push(Fig::new(
                    "dedicated",
                    l("Dedicated memory", "Выделенная память"),
                    format!(
                        "{} / {}",
                        g.dedicated_used.map_or("—".into(), fmt::bytes),
                        fmt::bytes(gi.dedicated)
                    ),
                ));
            }
            items.push(Fig::new(
                "shared",
                l("Shared memory", "Общая память"),
                format!(
                    "{} / {}",
                    g.shared_used.map_or("—".into(), fmt::bytes),
                    fmt::bytes(gi.shared)
                ),
            ));
            if !g.asleep {
                let mhz = |v: u32| lf!("{} MHz", "{} МГц", v);
                if let Some(v) = g.temp {
                    items.push(Fig::new("temp", l("Temperature", "Температура"), celsius(v)));
                }
                if let Some(v) = g.clock {
                    items.push(Fig::new("clock", l("Clock", "Частота"), mhz(v)));
                }
                if let Some(v) = g.mem_clock {
                    items.push(Fig::new("mem_clock", l("Memory clock", "Частота памяти"), mhz(v)));
                }
                if let Some(v) = g.power_w {
                    items.push(Fig::new("power", l("Power", "Мощность"), watts(v)));
                } else if let Some(v) = g.power_pct {
                    items.push(Fig::new(
                        "power",
                        l("Power (of limit)", "Мощность (от предела)"),
                        fmt::pct(v),
                    ));
                }
                if let Some(v) = g.fan_rpm {
                    items.push(Fig::new(
                        "fan",
                        l("Fan", "Вентилятор"),
                        lf!("{} rpm", "{} об/мин", fmt::num(v as u64)),
                    ));
                } else if let Some(v) = g.fan_pct {
                    items.push(Fig::new("fan", l("Fan", "Вентилятор"), fmt::pct(v as f32)));
                }
            }
            figures(ui, ed, &items);
            if g.asleep {
                ed.part(ui, "note", true, l("Sleep note", "Пояснение о сне"), false, |ui, _| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(l(
                                "The GPU is idle and may be powered down. Its temperature and clocks are read only while it works, so that Radon does not wake it up.",
                                "Видеокарта простаивает и, возможно, выключена. Температура и частоты читаются, только пока она работает, чтобы Radon её не будил.",
                            ))
                            .size(size::SMALL)
                            .color(t.weak),
                        )
                        .wrap(),
                    );
                });
            } else if g.temp.is_none() {
                rows(
                    ui,
                    ed,
                    vec![
                        Row::new(
                            "temp_na",
                            l("Temperature", "Температура"),
                            RichText::new(l("n/a", "н/д")).color(t.weak),
                        )
                        .hint(l(
                            "The GPU driver does not report the temperature to Windows.",
                            "Драйвер видеокарты не сообщает Windows её температуру.",
                        )),
                    ],
                );
            }
        });
    }

    fn disk(&self, ui: &mut Ui, cx: &mut Cx, cd: &Card, i: usize) {
        use radon_core::hardware::disk::Bus;
        let di = &self.st.disks[i];
        let d = &self.s.disks[i];
        let h = &self.h.disks[i];
        let letters: Vec<String> = d.volumes.iter().map(|v| format!("{}:", v.letter)).collect();
        let title = if letters.is_empty() {
            lf!("Disk {}", "Диск {}", di.index)
        } else {
            lf!("Disk {} ({})", "Диск {} ({})", di.index, letters.join(" "))
        };
        let kind = match di.ssd {
            Some(true) => "SSD",
            Some(false) => "HDD",
            None => "",
        };
        let bus = match di.bus {
            Bus::Nvme => "NVMe",
            Bus::Sata => "SATA",
            Bus::Ata => "ATA",
            Bus::Usb => "USB",
            Bus::Sd => "SD",
            Bus::Raid => "RAID",
            Bus::Scsi => "SCSI",
            Bus::Virtual => l("virtual", "виртуальный"),
            Bus::Other => "",
        };
        let kind = match (kind, bus) {
            ("", b) => b.to_string(),
            (k, "") => k.to_string(),
            (k, b) => format!("{k} ({b})"),
        };
        let size_s = if di.size > 0 {
            fmt::bytes(di.size)
        } else {
            String::new()
        };
        let sub: Vec<String> = [di.model.clone(), kind, size_s]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        let head = Head {
            card: cd.clone(),
            title,
            figure: Some(fmt::pct(d.active)),
            scale: Some((load_ticks(d.active / 100.0), true)),
            sub: sub.join(" · "),
        };
        card(ui, cx, head, |ui, ed| {
            let t = theme::t(ui);
            let c = Kind::Disk.color(ui);
            ed.part(
                ui,
                "active",
                true,
                l("Active time graph", "График активности"),
                false,
                |ui, _| {
                    self.graph(
                        ui,
                        52.0,
                        Some(l("Active time", "Активность")),
                        &[Line::new(&self.h.times, &h.active, c, 100.0, pct_f).fill()],
                    );
                },
            );
            ed.part(
                ui,
                "rate",
                true,
                l("Transfer rate graph", "График скорости обмена"),
                false,
                |ui, _| {
                    // Scale in round megabytes per second: 1, 2, 5, 10...
                    const MB: f32 = 1024.0 * 1024.0;
                    let from = self.from();
                    let top = nice(
                        h.read
                            .max_since(&self.h.times, from)
                            .max(h.write.max_since(&self.h.times, from))
                            / MB,
                        1.0,
                    ) * MB;
                    ui.add_space(2.0);
                    self.main_graph(
                        ui,
                        64.0,
                        &rate_f(top),
                        &[
                            Line::new(&self.h.times, &h.read, c, top, rate_f)
                                .fill()
                                .label(l("Read", "Чтение")),
                            Line::new(&self.h.times, &h.write, c, top, rate_f)
                                .dashed()
                                .label(l("Write", "Запись")),
                        ],
                    );
                },
            );
            figures(
                ui,
                ed,
                &[
                    Fig::new("active", l("Active time", "Активность"), fmt::pct(d.active)),
                    Fig::new("read", l("Read", "Чтение"), fmt::rate(d.read)),
                    Fig::new("write", l("Write", "Запись"), fmt::rate(d.write)),
                ],
            );
            if !d.volumes.is_empty() {
                ed.part(ui, "volumes", true, l("Volumes", "Тома"), true, |ui, _| {
                    widgets::kv_top(ui);
                    for v in d.volumes.iter() {
                        let used = v.total.saturating_sub(v.free);
                        let name = match (v.label.is_empty(), v.fs.is_empty()) {
                            (true, true) => format!("{}:", v.letter),
                            (true, false) => format!("{}: · {}", v.letter, v.fs),
                            (false, true) => format!("{}: {}", v.letter, v.label),
                            (false, false) => format!("{}: {} · {}", v.letter, v.label, v.fs),
                        };
                        let free = lf!(
                            "{} free of {}",
                            "свободно {} из {}",
                            fmt::bytes(v.free),
                            fmt::bytes(v.total)
                        );
                        // One row per volume: name, then free space and a capacity scale on the right.
                        let r = ui
                            .horizontal(|ui| {
                                ui.set_min_height(size::ROW);
                                ui.add_space(7.0);
                                ui.add(egui::Label::new(RichText::new(&name).color(t.text)).truncate());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.add_space(7.0);
                                    ui.label(RichText::new(&free).font(theme::mono(size::SMALL)).color(t.weak));
                                    let frac = if v.total > 0 { used as f32 / v.total as f32 } else { 0.0 };
                                    scale(ui, c, capacity_ticks(frac), true);
                                });
                            })
                            .response;
                        let p = ui.painter();
                        p.vline(r.rect.left() + 0.5, r.rect.y_range(), Stroke::new(1.0, t.line));
                        p.vline(r.rect.right() - 0.5, r.rect.y_range(), Stroke::new(1.0, t.line));
                        p.hline(r.rect.x_range(), r.rect.bottom() - 0.5, Stroke::new(1.0, t.sep));
                        widgets::copy_menu(ui, r.rect, ui.scope_id().with(("vol", v.letter)), &name, &free);
                        widgets::copy_line(ui, format!("{name}: {free}"));
                    }
                    widgets::kv_bottom(ui);
                });
            }
        });
    }

    fn net(&self, ui: &mut Ui, cx: &mut Cx, cd: &Card, i: usize) {
        use radon_core::hardware::netif::NetKind;
        let n = &self.s.nets[i];
        let Some((_, h)) = self.h.nets.iter().find(|(l, _)| *l == n.luid) else {
            return;
        };
        let kind = match n.kind {
            NetKind::Ethernet => "Ethernet",
            NetKind::WiFi => "Wi-Fi",
            NetKind::Cellular => l("Cellular", "Мобильная сеть"),
            NetKind::Other => "",
        };
        let sub: Vec<&str> = [n.description.as_ref(), kind]
            .into_iter()
            .filter(|s| !s.is_empty() && *s != n.name.as_ref())
            .collect();
        let head = Head {
            card: cd.clone(),
            title: n.name.to_string(),
            figure: Some(format!("↓ {}  ↑ {}", fmt::bits(n.recv), fmt::bits(n.send))),
            scale: None,
            sub: sub.join(" · "),
        };
        card(ui, cx, head, |ui, ed| {
            let c = Kind::Net.color(ui);
            ed.part(
                ui,
                "graph",
                true,
                l("Throughput graph", "График скорости"),
                false,
                |ui, _| {
                    // Scale in round megabits per second, at least 0.1 Mbps.
                    let from = self.from();
                    let peak = h
                        .recv
                        .max_since(&self.h.times, from)
                        .max(h.send.max_since(&self.h.times, from));
                    let top = nice(peak * 8.0 / 1e6, 0.1) * 1e6 / 8.0;
                    self.main_graph(
                        ui,
                        84.0,
                        &bits_f(top),
                        &[
                            Line::new(&self.h.times, &h.recv, c, top, bits_f)
                                .fill()
                                .label(l("Receive", "Приём")),
                            Line::new(&self.h.times, &h.send, c, top, bits_f)
                                .dashed()
                                .label(l("Send", "Отправка")),
                        ],
                    );
                },
            );
            figures(
                ui,
                ed,
                &[
                    Fig::new("recv", l("Receive", "Приём"), fmt::bits(n.recv)),
                    Fig::new("send", l("Send", "Отправка"), fmt::bits(n.send)),
                    Fig::new(
                        "link",
                        l("Link speed", "Скорость линка"),
                        if n.link > 0 { link(n.link) } else { "—".into() },
                    ),
                    Fig::new(
                        "ipv4",
                        l("IPv4 address", "Адрес IPv4"),
                        n.ipv4.as_deref().unwrap_or("—").to_string(),
                    ),
                ],
            );
        });
    }

    fn battery(&self, ui: &mut Ui, cx: &mut Cx) {
        let (Some(bi), Some(b)) = (&self.st.battery, &self.s.battery) else {
            return;
        };
        let sub: Vec<&str> = [bi.manufacturer.as_str(), bi.name.as_str(), bi.chemistry.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        let head = Head {
            card: Card::Battery,
            title: l("Battery", "Батарея").into(),
            figure: b.percent.map(|p| lf!("{}%", "{} %", p)),
            scale: b.percent.map(|p| (capacity_ticks(p as f32 / 100.0), false)),
            sub: sub.join(" · "),
        };
        card(ui, cx, head, |ui, ed| {
            let t = theme::t(ui);
            let c = Kind::Battery.color(ui);
            ed.part(
                ui,
                "graph",
                true,
                l("Charge graph", "График заряда"),
                false,
                |ui, _| {
                    self.graph(
                        ui,
                        52.0,
                        Some(l("Charge", "Заряд")),
                        &[Line::new(&self.h.times, &self.h.battery, c, 100.0, pct_f).fill()],
                    );
                },
            );
            let source = match b.ac {
                Some(true) => l("AC power", "От сети"),
                Some(false) => l("Battery", "От батареи"),
                None => "—",
            };
            let state = if b.charging {
                l("Charging", "Заряжается")
            } else if b.ac == Some(true) {
                if b.percent == Some(100) {
                    l("Fully charged", "Заряжена")
                } else {
                    l("Not charging", "Не заряжается")
                }
            } else {
                l("Discharging", "Разряжается")
            };
            let mut items = vec![
                Fig::new(
                    "charge",
                    l("Charge", "Заряд"),
                    b.percent.map_or("—".into(), |p| lf!("{}%", "{} %", p)),
                ),
                Fig::new("source", l("Power source", "Питание"), source.to_string()),
                Fig::new("state", l("State", "Состояние"), state.to_string()),
            ];
            if b.ac == Some(false) {
                items.push(Fig::new(
                    "left",
                    l("Time left", "Осталось"),
                    b.secs_left.map_or(l("estimating…", "оценивается…").into(), |s| {
                        fmt::duration(s as u64)
                    }),
                ));
            }
            if let Some(r) = b.rate.filter(|r| *r != 0) {
                let label = if r > 0 {
                    l("Charge rate", "Мощность заряда")
                } else {
                    l("Discharge rate", "Мощность разряда")
                };
                items.push(Fig::new("rate", label, watts(r.unsigned_abs() as f32 / 1000.0)));
            }
            figures(ui, ed, &items);

            ed.part(ui, "capacity", true, l("Capacity", "Ёмкость"), true, |ui, ed| {
                let mwh = |v: Option<u32>| v.map_or("—".into(), |v| lf!("{} mWh", "{} мВт·ч", fmt::num(v as u64)));
                let wear = bi.wear().map_or("—".into(), fmt::pct);
                let color = if bi.wear().is_some_and(|w| w >= 40.0) {
                    t.amber
                } else {
                    t.text
                };
                let mut r = vec![
                    Row::new("designed", l("Design capacity", "Проектная ёмкость"), mwh(bi.designed)),
                    Row::new("full", l("Full charge capacity", "Полная ёмкость"), mwh(bi.full)),
                    Row::new("wear", l("Wear", "Износ"), RichText::new(wear).color(color)),
                ];
                if let Some(c) = bi.cycles {
                    r.push(Row::new(
                        "cycles",
                        l("Charge cycles", "Циклов заряда"),
                        fmt::num(c as u64),
                    ));
                }
                rows(ui, ed, r);
            });
        });
    }

    fn system(&self, ui: &mut Ui, cx: &mut Cx) {
        let os = &self.st.os;
        let b = &self.st.smbios.board;
        let title = [os.product.as_str(), os.version.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let join = |a: &str, c: &str| {
            [a, c]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let sub = if b.system_product.is_empty() {
            os.computer.clone()
        } else {
            b.system_product.clone()
        };
        let head = Head {
            card: Card::System,
            title: l("System", "Система").into(),
            figure: None,
            scale: None,
            sub,
        };
        card(ui, cx, head, |ui, ed| {
            let mut r = vec![
                Row::new("windows", l("Windows", "Windows"), title.clone()),
                Row::new("build", l("Build", "Сборка"), os.build.clone()),
            ];
            if let Some(ft) = os.installed {
                r.push(Row::new("installed", l("Installed", "Установлена"), fmt::datetime(ft)));
            }
            r.push(Row::new(
                "computer",
                l("Computer name", "Имя компьютера"),
                os.computer.clone(),
            ));
            let model = join(&b.system_vendor, &b.system_product);
            if !model.is_empty() {
                r.push(Row::new("model", l("Model", "Модель"), model));
            }
            let board = join(&b.board_vendor, &b.board_product);
            if !board.is_empty() {
                r.push(Row::new("board", l("Motherboard", "Материнская плата"), board));
            }
            let mut bios = join(&b.bios_vendor, &b.bios_version);
            if !b.bios_date.is_empty() {
                bios = format!("{bios} ({})", b.bios_date);
            }
            if !bios.is_empty() {
                r.push(Row::new("bios", "BIOS", bios));
            }
            r.push(Row::new(
                "uptime",
                l("Uptime", "Время работы"),
                fmt::duration(self.s.uptime),
            ));
            rows(ui, ed, r);
        });
    }
}

// ───────────────────────────── Parts ─────────────────────────────

/// A key figure: caption and value.
struct Fig<'a> {
    item: &'static str,
    label: &'a str,
    value: String,
    default: bool,
}

impl<'a> Fig<'a> {
    fn new(item: &'static str, label: &'a str, value: String) -> Self {
        Self {
            item,
            label,
            value,
            default: true,
        }
    }
    /// Hidden unless the user turns it on.
    fn off(mut self) -> Self {
        self.default = false;
        self
    }
}

/// Key figures: a framed strip of cells, a caption above a monospace value in each.
fn figures(ui: &mut Ui, ed: &mut Ed, items: &[Fig]) {
    let t = theme::t(ui);
    let shown: Vec<&Fig> = items
        .iter()
        .filter(|f| ed.editing || ed.on(&format!("fig.{}", f.item), f.default))
        .collect();
    if shown.is_empty() {
        return;
    }
    ui.add_space(4.0);
    let full = ui.available_width();
    // As many columns as fit, then as few as fill the rows evenly (6 figures: 3 + 3, not 4 + 2).
    let max_cols = ((full / 118.0) as usize).clamp(1, 6);
    let rows_n = shown.len().div_ceil(max_cols);
    let cols = shown.len().div_ceil(rows_n);
    let cw = full / cols as f32;
    let ch = 36.0;
    let (rect, _) = ui.allocate_exact_size(vec2(full, ch * rows_n as f32), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, 0.0, t.bg);
    for (k, f) in shown.iter().enumerate() {
        let on = ed.on(&format!("fig.{}", f.item), f.default);
        let (row, col) = (k / cols, k % cols);
        let cell = Rect::from_min_size(
            rect.min + vec2(col as f32 * cw, row as f32 * ch),
            vec2(if col + 1 == cols { full - col as f32 * cw } else { cw }, ch),
        );
        if col > 0 {
            p.vline(cell.left().round() + 0.5, cell.y_range(), Stroke::new(1.0, t.sep));
        }
        if row > 0 {
            p.hline(cell.x_range(), cell.top().round() + 0.5, Stroke::new(1.0, t.sep));
        }
        let mut pc = p.clone();
        if !on {
            pc.set_opacity(DIM);
        }
        let text_w = cell.width() - 14.0 - if ed.editing { 18.0 } else { 0.0 };
        let cap = one_line(&pc, f.label, egui::FontId::proportional(size::SMALL), t.weak, text_w);
        pc.galley(cell.min + vec2(7.0, 4.0), cap, t.weak);
        let val = one_line(&pc, &f.value, theme::mono(size::MONO), t.text, cell.width() - 14.0);
        pc.galley(cell.min + vec2(7.0, 19.0), val, t.text);
        widgets::copy_menu(ui, cell, ui.scope_id().with(("fig", f.item, k)), f.label, &f.value);
        if on {
            widgets::copy_line(ui, format!("{}: {}", f.label, f.value));
        }
        if ed.editing {
            let b = Rect::from_min_size(pos2(cell.right() - 20.0, cell.top()), vec2(20.0, 20.0));
            if ui.put(b, |ui: &mut Ui| widgets::check(ui, on, "", true)).clicked() {
                ed.flip(&format!("fig.{}", f.item), f.default);
            }
        }
    }
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, t.line), StrokeKind::Inside);
}

/// A row of a property table.
struct Row {
    item: &'static str,
    key: String,
    value: egui::WidgetText,
    hint: Option<String>,
}

impl Row {
    fn new(item: &'static str, key: &str, value: impl Into<egui::WidgetText>) -> Self {
        Self {
            item,
            key: key.to_string(),
            value: value.into(),
            hint: None,
        }
    }
    fn hint(mut self, h: &str) -> Self {
        self.hint = Some(h.to_string());
        self
    }
}

/// A bordered property table ([`widgets::kv_row`]); in edit mode every row gets a checkbox
/// in a column on the left.
fn rows(ui: &mut Ui, ed: &mut Ed, rows: Vec<Row>) {
    let shown: Vec<Row> = rows
        .into_iter()
        .filter(|r| ed.editing || ed.on(&format!("row.{}", r.item), true))
        .collect();
    if shown.is_empty() {
        return;
    }
    let indent = if ed.editing { GUTTER } else { 0.0 };
    let avail = ui.available_rect_before_wrap();
    let rect = Rect::from_min_max(pos2(avail.left() + indent, avail.top()), avail.max);
    // Checkboxes are placed after the table, from this Ui: placed inside the table's Ui, left of
    // its rect, they would widen it to the left, and each next row would start further left.
    let mut checks: Vec<(Rect, &'static str, bool)> = Vec::new();
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            widgets::kv_top(ui);
            let mut last_item = "";
            for r in shown {
                let on = ed.on(&format!("row.{}", r.item), true);
                let top = ui.cursor().top();
                let left = ui.cursor().left();
                let resp = if on {
                    kv(ui, &r.key, r.value)
                } else {
                    let copy = ed.copy;
                    dimmed(ui, copy, |ui| kv(ui, &r.key, r.value))
                };
                if let Some(h) = &r.hint {
                    resp.on_hover_text(h);
                }
                // Rows of one item (memory modules) share the checkbox on the first of them.
                if ed.editing && r.item != last_item {
                    checks.push((
                        Rect::from_min_size(pos2(left - GUTTER, top), vec2(GUTTER, size::ROW)),
                        r.item,
                        on,
                    ));
                }
                last_item = r.item;
            }
            widgets::kv_bottom(ui);
        },
    );
    for (b, item, on) in checks {
        if ui.put(b, |ui: &mut Ui| widgets::check(ui, on, "", true)).clicked() {
            ed.flip(&format!("row.{item}"), true);
        }
    }
}

/// A row of the bordered property table ([`widgets::kv_row`]); the response covers the row,
/// for a hover hint.
fn kv(ui: &mut Ui, key: &str, value: egui::WidgetText) -> egui::Response {
    let top = ui.cursor().top();
    let left = ui.cursor().left();
    let full = ui.available_width();
    widgets::kv_row(ui, key, value);
    let row = Rect::from_min_max(pos2(left, top), pos2(left + full, ui.cursor().top()));
    ui.interact(row, ui.scope_id().with(("kv", key, top as i32)), Sense::hover())
}

/// A grid of optional cells (GPU engines): in normal mode only the shown ones, in edit mode all,
/// each with a checkbox in its top right corner.
fn toggle_grid(
    ui: &mut Ui,
    ed: &mut Ed,
    cols: usize,
    items: &[(&'static str, &str)],
    mut cell: impl FnMut(&mut Ui, usize),
) {
    let shown: Vec<usize> = (0..items.len())
        .filter(|k| ed.editing || ed.on(items[*k].0, true))
        .collect();
    if shown.is_empty() {
        return;
    }
    let cols = cols.min(shown.len());
    let copy = ed.copy;
    let mut flips = Vec::new();
    grid(ui, cols, shown.len(), |ui, j| {
        let k = shown[j];
        let on = ed.on(items[k].0, true);
        let top = ui.cursor().min;
        if on {
            cell(ui, k);
        } else {
            dimmed(ui, copy, |ui| cell(ui, k));
        }
        if ed.editing {
            let b = Rect::from_min_size(pos2(top.x + ui.available_width() - 20.0, top.y), vec2(20.0, 20.0));
            if ui.put(b, |ui: &mut Ui| widgets::check(ui, on, "", true)).clicked() {
                flips.push(k);
            }
        }
    });
    for k in flips {
        ed.flip(items[k].0, true);
    }
}

/// Subheading inside a card: muted text and a hairline to the right edge.
fn section(ui: &mut Ui, text: &str) {
    let t = theme::t(ui);
    ui.add_space(8.0);
    let r = ui.label(RichText::new(text).size(size::SMALL).color(t.weak)).rect;
    let right = ui.max_rect().right();
    if r.right() + 8.0 < right {
        ui.painter().hline(
            r.right() + 8.0..=right,
            r.center().y.round() + 0.5,
            Stroke::new(1.0, t.sep),
        );
    }
}

/// A grid of `n` cells of equal width.
fn grid(ui: &mut Ui, cols: usize, n: usize, mut cell: impl FnMut(&mut Ui, usize)) {
    let gap = 6.0;
    let w = ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).floor();
    for row in 0..n.div_ceil(cols) {
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing = vec2(gap, 0.0);
            for i in row * cols..((row + 1) * cols).min(n) {
                ui.allocate_ui_with_layout(vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_width(w);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    cell(ui, i);
                });
            }
        });
        ui.add_space(gap);
    }
}

/// A bar made of parts (memory composition) with a caption of each part under it.
fn composition(ui: &mut Ui, parts: &[(u64, Color32, &str)], total: u64) {
    let t = theme::t(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 0.0, t.track);
    let mut x = rect.left();
    for (v, c, _) in parts {
        let w = if total > 0 {
            rect.width() * (*v as f32 / total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let w = w.min(rect.right() - x);
        if w > 0.0 {
            p.rect_filled(
                Rect::from_min_size(pos2(x, rect.top()), vec2(w, rect.height())),
                0.0,
                *c,
            );
        }
        x += w;
    }
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, t.line), StrokeKind::Outside);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        for (i, (v, c, name)) in parts.iter().enumerate() {
            if i > 0 {
                ui.add_space(9.0);
            }
            let (r, _) = ui.allocate_exact_size(vec2(9.0, 14.0), Sense::hover());
            let sw = Rect::from_center_size(r.center(), vec2(9.0, 9.0));
            ui.painter().rect_filled(sw, 0.0, *c);
            ui.painter()
                .rect_stroke(sw, 0.0, Stroke::new(1.0, t.line), StrokeKind::Inside);
            ui.label(RichText::new(*name).size(size::SMALL).color(t.weak));
            ui.label(
                RichText::new(fmt::bytes(*v))
                    .font(theme::mono(size::SMALL))
                    .color(t.text),
            );
        }
    });
}

/// Ticks of an 8-tick scale for a load: 8·√fraction, so small loads are visible too
/// (as [`widgets::Scale::frac`]).
fn load_ticks(frac: f32) -> usize {
    let f = frac.clamp(0.0, 1.0);
    if f <= 0.0 {
        0
    } else {
        ((8.0 * f.sqrt()).round() as usize).clamp(1, 8)
    }
}

/// Ticks for a share of a capacity (memory, volume, charge): linear.
fn capacity_ticks(frac: f32) -> usize {
    let f = frac.clamp(0.0, 1.0);
    if f <= 0.0 {
        0
    } else {
        ((8.0 * f).round() as usize).clamp(1, 8)
    }
}

/// The 8-tick scale of [`widgets::Scale`] in the component's color; with `warn` the last two
/// filled ticks turn amber.
fn scale(ui: &mut Ui, color: Color32, filled: usize, warn: bool) {
    let t = theme::t(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(widgets::Scale::WIDTH8, 10.0), Sense::hover());
    let p = ui.painter();
    for i in 0..8 {
        let r = Rect::from_min_size(pos2(rect.left() + i as f32 * 4.0, rect.top()), vec2(3.0, 10.0));
        let c = if i >= filled {
            t.track
        } else if warn && i >= 6 {
            t.amber
        } else {
            color
        };
        p.rect_filled(r, 0.0, c);
    }
}

/// A single line of text cut with "…" to `width`.
fn one_line(p: &Painter, text: &str, font: egui::FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping {
        max_width: width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    p.layout_job(job)
}

// ───────────────────────────── Graphs ─────────────────────────────

/// A graph line: a series with its time track, color, top of the scale and the value format.
#[derive(Clone)]
struct Line<'a> {
    times: &'a VecDeque<u64>,
    s: &'a Series,
    color: Color32,
    max: f32,
    fmt: fn(f32) -> String,
    fill: bool,
    /// Second line of a graph: dashed, without fill
    dashed: bool,
    label: &'a str,
    /// A longer step between samples breaks the line
    brk: u64,
}

impl<'a> Line<'a> {
    fn new(times: &'a VecDeque<u64>, s: &'a Series, color: Color32, max: f32, fmt: fn(f32) -> String) -> Self {
        Self {
            times,
            s,
            color,
            max: max.max(f32::MIN_POSITIVE),
            fmt,
            fill: false,
            dashed: false,
            label: "",
            brk: BREAK_MS,
        }
    }
    fn fill(mut self) -> Self {
        self.fill = true;
        self
    }
    fn dashed(mut self) -> Self {
        self.dashed = true;
        self
    }
    fn label(mut self, label: &'a str) -> Self {
        self.label = label;
        self
    }
    fn brk(mut self, ms: u64) -> Self {
        self.brk = ms;
        self
    }
}

/// Draws the lines into `inner`: x is time (`right` at the right edge, `span` ms across),
/// points closer than 2 px are averaged, a step longer than the line's `brk` or a missing value
/// breaks the line.
fn plot(p: &Painter, inner: Rect, right: u64, span: u64, lines: &[Line]) {
    let x_of = |t: u64| inner.right() - (right as f64 - t as f64) as f32 / span as f32 * inner.width();
    let left_t = right.saturating_sub(span);
    for line in lines {
        let y_of = |v: f32| inner.bottom() - (v / line.max).clamp(0.0, 1.0) * (inner.height() - 2.0);
        let times = line.times;
        let vals = &line.s.0;
        let n = times.len().min(vals.len());
        // One point before the left edge, so the line enters from the edge.
        let start = times.partition_point(|t| *t < left_t).saturating_sub(1);
        let mut seg: Vec<Pos2> = Vec::new();
        let flush = |seg: &mut Vec<Pos2>| {
            if seg.len() >= 2 {
                if line.fill {
                    fill_under(p, seg, inner.bottom(), line.color.gamma_multiply(0.16));
                }
                if line.dashed {
                    p.extend(egui::Shape::dashed_line(seg, Stroke::new(1.25, line.color), 4.0, 3.0));
                } else {
                    p.add(egui::Shape::line(std::mem::take(seg), Stroke::new(1.5, line.color)));
                }
            } else if seg.len() == 1 {
                // A lone sample between two gaps: a dot, so it is not lost.
                p.circle_filled(seg[0], 1.2, line.color);
            }
            seg.clear();
        };
        let (mut col, mut sx, mut sy, mut cnt) = (i64::MIN, 0.0f32, 0.0f32, 0u32);
        let mut prev: Option<u64> = None;
        for i in start..n {
            let t = times[i];
            if t > right {
                break;
            }
            let v = vals[i];
            let broken = prev.is_some_and(|pt| t.saturating_sub(pt) > line.brk);
            prev = Some(t);
            if broken || !v.is_finite() {
                if cnt > 0 {
                    seg.push(pos2(sx / cnt as f32, y_of(sy / cnt as f32)));
                }
                cnt = 0;
                col = i64::MIN;
                flush(&mut seg);
                if !v.is_finite() {
                    continue;
                }
            }
            let x = x_of(t);
            let c = (x / 2.0).floor() as i64;
            if c != col && cnt > 0 {
                seg.push(pos2(sx / cnt as f32, y_of(sy / cnt as f32)));
                cnt = 0;
                sx = 0.0;
                sy = 0.0;
            }
            if cnt == 0 {
                sx = 0.0;
                sy = 0.0;
            }
            col = c;
            sx += x;
            sy += v;
            cnt += 1;
        }
        if cnt > 0 {
            seg.push(pos2(sx / cnt as f32, y_of(sy / cnt as f32)));
        }
        flush(&mut seg);
    }
}

impl View<'_> {
    /// The main graph of a card: a legend with the top of the scale above it, the time axis below.
    fn main_graph(&self, ui: &mut Ui, height: f32, top: &str, lines: &[Line]) {
        let t = theme::t(ui);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            for (i, line) in lines.iter().enumerate() {
                if i > 0 {
                    ui.add_space(9.0);
                }
                let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                swatch(ui.painter(), r, line);
                ui.label(RichText::new(line.label).size(size::SMALL).color(t.weak));
            }
            if !top.is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(top).font(theme::mono(size::SMALL)).color(t.faint));
                });
            }
        });
        self.graph(ui, height, None, lines);
        // Time axis: how far back the left edge is, and "now" at the right.
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 12.0), Sense::hover());
        let font = egui::FontId::proportional(10.5);
        let left = match self.span {
            Span::M1 => l("1 min ago", "1 мин назад"),
            Span::M5 => l("5 min ago", "5 мин назад"),
            Span::M15 => l("15 min ago", "15 мин назад"),
        };
        ui.painter()
            .text(r.left_top(), egui::Align2::LEFT_TOP, left, font.clone(), t.faint);
        ui.painter().text(
            r.right_top(),
            egui::Align2::RIGHT_TOP,
            l("now", "сейчас"),
            font,
            t.faint,
        );
    }

    fn graph(&self, ui: &mut Ui, height: f32, title: Option<&str>, lines: &[Line]) {
        self.graph_top(ui, height, title, "", lines);
    }

    /// A history graph: new points on the right, real time across. On hover: a vertical line,
    /// the values and how long ago.
    fn graph_top(&self, ui: &mut Ui, height: f32, title: Option<&str>, top: &str, lines: &[Line]) {
        let t = theme::t(ui);
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, t.bg);
        let inner = rect.shrink(1.0);
        let rows: &[f32] = if height >= 60.0 { &[0.25, 0.5, 0.75] } else { &[0.5] };
        for f in rows {
            p.hline(
                inner.x_range(),
                (inner.top() + inner.height() * f).round() + 0.5,
                Stroke::new(1.0, t.sep),
            );
        }
        if height >= 60.0 {
            for f in [0.25, 0.5, 0.75] {
                p.vline(
                    (inner.left() + inner.width() * f).round() + 0.5,
                    inner.y_range(),
                    Stroke::new(1.0, t.sep),
                );
            }
        }
        let span = self.span.ms();
        plot(&p, inner, self.right, span, lines);
        p.rect_stroke(rect, 0.0, Stroke::new(1.0, t.line), StrokeKind::Inside);
        if let Some(title) = title {
            p.text(
                inner.left_top() + vec2(4.0, 2.0),
                egui::Align2::LEFT_TOP,
                title,
                egui::FontId::proportional(11.0),
                t.weak,
            );
        }
        if !top.is_empty() {
            p.text(
                inner.right_top() + vec2(-4.0, 2.0),
                egui::Align2::RIGHT_TOP,
                top,
                theme::mono(10.5),
                t.faint,
            );
        }

        // Hover readout: the sample nearest to the pointer, if there is one close enough.
        let Some(hp) = resp.hover_pos().or_else(|| shot_hover().filter(|p| rect.contains(*p))) else {
            return;
        };
        let Some(first) = lines.first() else { return };
        let times = first.times;
        if times.is_empty() {
            return;
        }
        let ms_per_px = span as f64 / inner.width() as f64;
        let at = self.right as f64 - (inner.right() - hp.x) as f64 * ms_per_px;
        let i = times.partition_point(|t| (*t as f64) < at);
        let near = [i.checked_sub(1), (i < times.len()).then_some(i)]
            .into_iter()
            .flatten()
            .min_by(|a, b| (times[*a] as f64 - at).abs().total_cmp(&(times[*b] as f64 - at).abs()));
        let Some(k) = near else { return };
        if (times[k] as f64 - at).abs() > (first.brk as f64 / 2.0).max(ms_per_px * 3.0) {
            return; // in a gap
        }
        let x = inner.right() - (self.right as f64 - times[k] as f64) as f32 / span as f32 * inner.width();
        p.vline(x, inner.y_range(), Stroke::new(1.0, t.weak));
        let mut out: Vec<(Option<&Line>, String)> = Vec::new();
        for line in lines {
            let Some(val) = line.s.0.get(k).copied().filter(|v| v.is_finite()) else {
                continue;
            };
            let y = inner.bottom() - (val / line.max).clamp(0.0, 1.0) * (inner.height() - 2.0);
            p.circle_filled(pos2(x, y), 2.5, line.color);
            let text = if line.label.is_empty() {
                (line.fmt)(val)
            } else {
                format!("{}  {}", line.label, (line.fmt)(val))
            };
            out.push((Some(line), text));
        }
        let ago = self.now.saturating_sub(times[k]) / 1000;
        out.push((
            None,
            if ago == 0 {
                l("now", "сейчас").to_string()
            } else {
                lf!("{} ago", "{} назад", fmt::duration(ago))
            },
        ));
        readout(ui, pos2(x, rect.top()), &out);
    }
}

/// The sample of a line in a legend or a readout: solid or dashed.
fn swatch(p: &Painter, r: Rect, line: &Line) {
    let y = r.center().y;
    if line.dashed {
        p.hline(r.left()..=r.left() + 5.0, y, Stroke::new(2.0, line.color));
        p.hline(r.right() - 5.0..=r.right(), y, Stroke::new(2.0, line.color));
    } else {
        p.hline(r.x_range(), y, Stroke::new(2.0, line.color));
    }
}

/// Snapshot debugging: a point "under the cursor" to check the readout (`RADON_SHOT_HOVER=x,y`).
fn shot_hover() -> Option<Pos2> {
    static HOVER: std::sync::OnceLock<Option<Pos2>> = std::sync::OnceLock::new();
    *HOVER.get_or_init(|| {
        std::env::var_os("RADON_SHOT")?;
        let v = std::env::var("RADON_SHOT_HOVER").ok()?;
        let (x, y) = v.split_once(',')?;
        Some(pos2(x.trim().parse().ok()?, y.trim().parse().ok()?))
    })
}

/// Fill under a line: strips from the points down to the bottom edge.
fn fill_under(p: &Painter, pts: &[Pos2], bottom: f32, color: Color32) {
    let mut mesh = egui::Mesh::default();
    for (i, q) in pts.iter().enumerate() {
        mesh.colored_vertex(*q, color);
        mesh.colored_vertex(pos2(q.x, bottom), color);
        if i > 0 {
            let b = (i * 2) as u32;
            mesh.add_triangle(b - 2, b - 1, b);
            mesh.add_triangle(b - 1, b, b + 1);
        }
    }
    p.add(egui::Shape::mesh(mesh));
}

/// Values at the point under the cursor, drawn on top so small graphs do not clip the text.
fn readout(ui: &Ui, at: Pos2, rows: &[(Option<&Line>, String)]) {
    let t = theme::t(ui);
    let p = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::unique("system_readout"),
    ));
    let font = egui::FontId::proportional(11.5);
    let galleys: Vec<_> = rows
        .iter()
        .map(|(line, s)| {
            let color = if line.is_some() { t.text } else { t.weak };
            (line, p.layout_no_wrap(s.clone(), font.clone(), color))
        })
        .collect();
    let w = galleys.iter().map(|(_, g)| g.size().x).fold(0.0, f32::max) + 8.0 + 18.0;
    let lh = 15.0;
    let h = galleys.len() as f32 * lh + 8.0;
    let screen = ui.ctx().content_rect();
    let mut x = at.x + 8.0;
    if x + w > screen.right() - 4.0 {
        x = at.x - 8.0 - w;
    }
    let y = (at.y + 4.0).min(screen.bottom() - h - 4.0);
    let r = Rect::from_min_size(pos2(x, y), vec2(w, h));
    p.rect(r, 2.0, t.panel, Stroke::new(1.0, t.line), StrokeKind::Inside);
    for (i, (line, g)) in galleys.into_iter().enumerate() {
        let row_y = r.top() + 4.0 + i as f32 * lh;
        if let Some(line) = line {
            swatch(
                &p,
                Rect::from_min_size(pos2(r.left() + 6.0, row_y), vec2(12.0, lh)),
                line,
            );
        }
        p.galley(pos2(r.left() + 22.0, row_y + (lh - g.size().y) / 2.0), g, t.text);
    }
}

// ───────────────────────────── Numbers ─────────────────────────────

fn pct_of(part: u64, total: u64) -> f32 {
    if total > 0 {
        part as f32 * 100.0 / total as f32
    } else {
        0.0
    }
}

fn dec(v: f64, digits: usize) -> String {
    let s = format!("{v:.digits$}");
    if is_ru() { s.replace('.', ",") } else { s }
}

fn bytes_f(v: f32) -> String {
    fmt::bytes(v.max(0.0) as u64)
}

fn celsius(v: f32) -> String {
    format!("{v:.0} °C")
}

fn watts(v: f32) -> String {
    format!("{} {}", dec(v as f64, 1), l("W", "Вт"))
}

fn rate_f(v: f32) -> String {
    fmt::rate(v.max(0.0) as u64)
}

fn bits_f(v: f32) -> String {
    fmt::bits(v.max(0.0) as u64)
}

/// Link speed from bits per second: "866.7 Mbps", "1 Gbps".
fn link(bps: u64) -> String {
    if bps >= 1_000_000_000 {
        let g = bps as f64 / 1e9;
        let digits = if g.fract().abs() < 0.05 { 0 } else { 1 };
        format!("{} {}", dec(g, digits), l("Gbps", "Гбит/с"))
    } else {
        let m = bps as f64 / 1e6;
        let digits = if m.fract().abs() < 0.05 { 0 } else { 1 };
        format!("{} {}", dec(m, digits), l("Mbps", "Мбит/с"))
    }
}

fn pct_f(v: f32) -> String {
    fmt::pct(v)
}

fn ghz(mhz: f32) -> String {
    format!("{} {}", dec(mhz as f64 / 1000.0, 2), l("GHz", "ГГц"))
}

/// Top of the scale: the nearest "round" number 1-2-5 × 10ⁿ above, at least `floor`.
fn nice(v: f32, floor: f32) -> f32 {
    let v = v.max(floor);
    let e = 10f32.powf(v.log10().floor());
    for m in [1.0, 2.0, 2.5, 5.0, 10.0] {
        if v <= m * e {
            return m * e;
        }
    }
    10.0 * e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_scale() {
        assert_eq!(nice(0.0, 100.0), 100.0);
        assert_eq!(nice(130.0, 1.0), 200.0);
        assert_eq!(nice(4600.0, 100.0), 5000.0);
        assert_eq!(nice(2100.0, 100.0), 2500.0);
    }

    #[test]
    fn layout_keeps_only_changes() {
        let mut lay = Layout::default();
        lay.set("cpu.cores", true, false);
        lay.set("cpu.uptime", false, true);
        lay.set("disk.volumes", true, true);
        assert_eq!(lay.shown.len(), 2);
        assert!(!lay.get("cpu.cores", true));
        assert!(lay.get("cpu.uptime", false));
        lay.set("card:disk:X", true, false);
        lay.reset(Kind::Cpu);
        assert_eq!(lay.shown.keys().collect::<Vec<_>>(), ["card:disk:X"]);
        let json = serde_json::to_string(&lay).unwrap();
        assert_eq!(serde_json::from_str::<Layout>(&json).unwrap(), lay);
        assert_eq!(serde_json::from_str::<Layout>("{}").unwrap(), Layout::default());
    }

    fn sample(tick: u64, cpu: f32, gpus_fresh: bool) -> Sample {
        Sample {
            tick,
            uptime: tick / 1000,
            cpu: radon_core::hardware::cpu::CpuSample {
                total: cpu,
                cores: vec![cpu, cpu],
                ..Default::default()
            },
            mem: Default::default(),
            gpus: vec![Default::default()],
            gpus_fresh,
            disks: Vec::new(),
            nets: Vec::new(),
            battery: None,
        }
    }

    #[test]
    fn history_is_time_based() {
        let mut h = History::default();
        for i in 0..5u64 {
            h.push(&sample(10_000 + i * 1000, i as f32, i % 3 == 0));
        }
        // A pause: two minutes later.
        h.push(&sample(134_000, 9.0, true));
        assert_eq!(h.times.len(), 6);
        assert_eq!(h.cpu.0.len(), 6);
        assert_eq!(h.cores[1].0.len(), 6);
        // The GPU track holds only the samples where the GPU was read.
        assert_eq!(
            h.gpu_times.iter().copied().collect::<Vec<_>>(),
            [10_000, 13_000, 134_000]
        );
        assert_eq!(h.gpus[0].engines[0].0.len(), 3);
        // A sample from the past is ignored.
        h.push(&sample(134_000, 1.0, true));
        assert_eq!(h.times.len(), 6);
        // Old points are dropped by time, not by count.
        h.push(&sample(134_000 + HISTORY_MS, 1.0, true));
        assert_eq!(
            h.times.iter().copied().collect::<Vec<_>>(),
            [134_000, 134_000 + HISTORY_MS]
        );
        assert_eq!(h.cpu.0.len(), 2);
        assert_eq!(h.gpus[0].temp.0.len(), 2);
        assert_eq!(h.cpu.max_since(&h.times, 134_001), 1.0);
    }

    fn luminance(c: Color32) -> f32 {
        let lin = |v: u8| {
            let v = v as f32 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// Component colors against the page (graph background), the card and the empty scale ticks.
    #[test]
    fn component_colors_contrast() {
        let t = |tk: &theme::Tokens| [tk.bg, tk.panel, tk.track];
        // The Instrument tokens are private to the theme: bg, panel, track.
        let instrument_dark = [hex(0x2E2E2D), hex(0x393938), hex(0x414140)];
        let instrument_light = [hex(0xF7F7F5), hex(0xE8E8E5), hex(0xDADAD6)];
        for (colors, backs) in [
            (GRAPHITE_DARK, t(&theme::DARK)),
            (GRAPHITE_LIGHT, t(&theme::LIGHT)),
            (INSTRUMENT_DARK, instrument_dark),
            (INSTRUMENT_LIGHT, instrument_light),
        ] {
            for c in colors {
                for b in backs {
                    let r = contrast(hex(c), b);
                    assert!(r >= 3.0, "{c:06X} on {b:?}: {r:.2}");
                }
            }
        }
    }
}
