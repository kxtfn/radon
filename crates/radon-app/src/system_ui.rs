//! The System section: cards with key figures and graphs.
//!
//! Data is collected by [`HwWorker`] on its own thread, and only while the section is visible:
//! [`SystemPage::show`] marks the section as open on every frame. The history is kept here,
//! in the UI: at most [`HISTORY`] points per series; when the section is left it is kept
//! but not extended.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use radon_core::hardware::{HISTORY, HwWorker, Msg, Sample, StaticInfo};

use crate::fmt;
use crate::i18n::{is_ru, l};
use crate::lf;
use crate::theme::{self, size};
use crate::widgets::{self, Scale};

const INTERVAL: Duration = Duration::from_secs(1);
const GAP: f32 = 12.0;

#[derive(Clone, Copy, PartialEq)]
enum Span {
    M1,
    M5,
    M15,
}

impl Span {
    fn secs(self) -> u64 {
        match self {
            Span::M1 => 60,
            Span::M5 => 300,
            Span::M15 => 900,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Span::M1 => l("1 min", "1 мин"),
            Span::M5 => l("5 min", "5 мин"),
            Span::M15 => l("15 min", "15 мин"),
        }
    }
    /// How many history points fit in the graph window.
    fn points(self) -> usize {
        ((self.secs() * 1000 / INTERVAL.as_millis() as u64) as usize).clamp(2, HISTORY)
    }
}

// ───────────────────────────── History ─────────────────────────────

/// A series of values; NaN means no point (a gap in the line).
#[derive(Default)]
struct Series(VecDeque<f32>);

impl Series {
    fn padded(len: usize) -> Self {
        Series(std::iter::repeat_n(f32::NAN, len).collect())
    }
    fn push(&mut self, v: f32) {
        if self.0.len() >= HISTORY {
            self.0.pop_front();
        }
        self.0.push_back(v);
    }
    /// Maximum over the last `n` points.
    fn max_last(&self, n: usize) -> f32 {
        self.0
            .iter()
            .rev()
            .take(n)
            .copied()
            .filter(|v| v.is_finite())
            .fold(0.0, f32::max)
    }
}

/// Fit the number of series to the number of devices; new series are padded with empty points
/// so that all series stay the same length as the time axis.
fn fit<T>(v: &mut Vec<T>, n: usize, make: impl Fn() -> T) {
    v.truncate(n);
    while v.len() < n {
        v.push(make());
    }
}

#[derive(Default)]
struct History {
    times: VecDeque<Instant>,
    cpu: Series,
    mhz: Series,
    cores: Vec<Series>,
    mem_used: Series,
    mem_cached: Series,
    commit: Series,
    gpus: Vec<GpuHist>,
    disks: Vec<DiskHist>,
    /// By adapter LUID: adapters come and go
    nets: Vec<(u64, NetHist)>,
    battery: Series,
}

struct NetHist {
    send: Series,
    recv: Series,
}

#[derive(Default)]
struct DiskHist {
    active: Series,
    read: Series,
    write: Series,
}

#[derive(Default)]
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
        if self.times.len() >= HISTORY {
            self.times.pop_front();
        }
        let len = self.times.len();
        self.times.push_back(s.at);

        self.cpu.push(s.cpu.total);
        self.mhz.push(s.cpu.mhz.unwrap_or(f32::NAN));
        fit(&mut self.cores, s.cpu.cores.len(), || Series::padded(len));
        for (h, v) in self.cores.iter_mut().zip(&s.cpu.cores) {
            h.push(*v);
        }
        self.mem_used.push(s.mem.used() as f32);
        self.mem_cached.push(s.mem.cached.map_or(f32::NAN, |c| c as f32));
        self.commit.push(s.mem.commit as f32);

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
        // Forget an adapter that is long gone (no points in the whole history).
        self.nets.retain(|(_, h)| h.recv.0.iter().any(|v| v.is_finite()));

        self.battery
            .push(s.battery.and_then(|b| b.percent).map_or(f32::NAN, |p| p as f32));

        fit(&mut self.gpus, s.gpus.len(), || GpuHist::padded(len));
        for (h, g) in self.gpus.iter_mut().zip(&s.gpus) {
            for (e, v) in h.engines.iter_mut().zip(g.engines) {
                e.push(v);
            }
            h.dedicated.push(g.dedicated_used.map_or(f32::NAN, |v| v as f32));
            h.temp.push(g.temp.unwrap_or(f32::NAN));
        }
    }
}

// ───────────────────────────── Page ─────────────────────────────

pub struct SystemPage {
    ctx: egui::Context,
    /// The collecting thread is created when the section is first opened.
    worker: Option<HwWorker>,
    st: Option<Arc<StaticInfo>>,
    last: Option<Box<Sample>>,
    hist: History,
    span: Span,
    /// When "Copy all" was pressed, to show "Copied" for a moment.
    copied: Option<std::time::Instant>,
    /// Snapshot debugging: scroll the page by this many points (`RADON_SHOT_SCROLL`).
    shot_scroll: Option<f32>,
}

impl SystemPage {
    pub fn new(ctx: &egui::Context) -> Self {
        Self {
            ctx: ctx.clone(),
            worker: None,
            st: None,
            last: None,
            hist: History::default(),
            span: Span::M1,
            copied: None,
            shot_scroll: std::env::var_os("RADON_SHOT")
                .and_then(|_| std::env::var("RADON_SHOT_SCROLL").ok())
                .and_then(|v| v.parse().ok()),
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let minimized = ui.ctx().input(|i| i.viewport().minimized.unwrap_or(false));
        if !minimized {
            let worker = self.worker.get_or_insert_with(|| {
                let c = self.ctx.clone();
                HwWorker::spawn(INTERVAL, Arc::new(move || c.request_repaint()))
            });
            worker.touch();
        }
        if let Some(w) = &self.worker {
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

        ui.spacing_mut().item_spacing.y = 0.0;
        // Snapshot debugging: RADON_SHOT_COPY=file.txt writes "Copy all" there on every frame.
        let shot_copy = crate::shot::Shot::enabled()
            .then(|| std::env::var_os("RADON_SHOT_COPY"))
            .flatten();
        let copy = self.header(ui) || shot_copy.is_some();
        let (Some(st), Some(last)) = (self.st.clone(), self.last.as_deref()) else {
            let t = theme::t(ui);
            ui.centered_and_justified(|ui| ui.label(RichText::new(l("Loading…", "Загрузка…")).color(t.weak)));
            return;
        };
        let v = View {
            st: &st,
            s: last,
            h: &self.hist,
            window: self.span.points(),
        };
        let cards = v.cards();
        let mut area = egui::ScrollArea::vertical().auto_shrink(false);
        if let Some(y) = self.shot_scroll {
            area = area.vertical_scroll_offset(y);
        }
        if copy {
            widgets::copy_begin(ui.ctx());
        }
        area.show(ui, |ui| layout(ui, &v, &cards));
        if copy {
            let text = widgets::copy_end(ui.ctx()).trim().to_string();
            if let Some(path) = shot_copy {
                let _ = std::fs::write(path, text);
            } else {
                ui.ctx().copy_text(text);
                self.copied = Some(std::time::Instant::now());
            }
        }
    }

    /// The bar above the cards: history span switch, "Copy all" and uptime. True when
    /// "Copy all" was clicked.
    fn header(&mut self, ui: &mut Ui) -> bool {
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
                if let Some(at) = self.copied {
                    let left = std::time::Duration::from_secs(2).saturating_sub(at.elapsed());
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

/// Everything the cards need to draw one frame.
struct View<'a> {
    st: &'a StaticInfo,
    s: &'a Sample,
    h: &'a History,
    window: usize,
}

#[derive(Clone, Copy)]
enum Card {
    Cpu,
    Memory,
    Gpu(usize),
    Disk(usize),
    Net(usize),
    Battery,
    System,
}

impl View<'_> {
    fn cards(&self) -> Vec<Card> {
        let mut v = vec![Card::Cpu, Card::Memory];
        let n = self.st.gpus.len().min(self.s.gpus.len()).min(self.h.gpus.len());
        v.extend((0..n).map(Card::Gpu));
        let n = self.st.disks.len().min(self.s.disks.len()).min(self.h.disks.len());
        v.extend((0..n).map(Card::Disk));
        v.extend((0..self.s.nets.len()).map(Card::Net));
        if self.st.battery.is_some() && self.s.battery.is_some() {
            v.push(Card::Battery);
        }
        v.push(Card::System);
        v
    }

    fn draw(&self, ui: &mut Ui, c: Card) {
        match c {
            Card::Cpu => self.cpu(ui),
            Card::Memory => self.memory(ui),
            Card::Gpu(i) => self.gpu(ui, i),
            Card::Disk(i) => self.disk(ui, i),
            Card::Net(i) => self.net(ui, i),
            Card::Battery => self.battery(ui),
            Card::System => self.system(ui),
        }
    }
}

/// Two columns if there is room: each next card goes into the shorter one.
fn layout(ui: &mut Ui, v: &View, cards: &[Card]) {
    let full = ui.available_width();
    let cols = if full >= 860.0 { 2 } else { 1 };
    let cw = ((full - GAP * (cols as f32 + 1.0)) / cols as f32).floor();
    let origin = ui.cursor().min + vec2(GAP, GAP);
    let mut col_h = vec![0.0f32; cols];
    for &c in cards {
        let i = (0..cols).min_by(|a, b| col_h[*a].total_cmp(&col_h[*b])).unwrap_or(0);
        let min = origin + vec2(i as f32 * (cw + GAP), col_h[i]);
        let r = ui
            .scope_builder(
                UiBuilder::new()
                    .max_rect(Rect::from_min_size(min, vec2(cw, f32::INFINITY)))
                    .layout(egui::Layout::top_down(egui::Align::Min)),
                |ui| v.draw(ui, c),
            )
            .response
            .rect;
        col_h[i] += r.height() + GAP;
    }
    let total = col_h.iter().copied().fold(0.0, f32::max);
    ui.allocate_rect(
        Rect::from_min_size(origin - vec2(GAP, GAP), vec2(full, total + GAP)),
        Sense::hover(),
    );
}

// ───────────────────────────── Cards ─────────────────────────────

impl View<'_> {
    fn cpu(&self, ui: &mut Ui) {
        let t = theme::t(ui);
        let ci = &self.st.cpu;
        let s = &self.s.cpu;
        card(
            ui,
            l("CPU", "Процессор"),
            Some(fmt::pct(s.total)),
            Some(Scale::frac(s.total / 100.0, false)),
            Some(&ci.name),
            |ui| {
                let freq_max = nice(self.h.mhz.max_last(self.window).max(ci.base_mhz as f32 * 1.5), 100.0);
                graph(
                    ui,
                    self,
                    78.0,
                    None,
                    &[
                        Line::new(&self.h.cpu, t.accent, 100.0, pct_f)
                            .fill()
                            .label(l("Utilization", "Загрузка")),
                        Line::new(&self.h.mhz, t.load, freq_max, ghz).label(l("Speed", "Частота")),
                    ],
                );
                legend(
                    ui,
                    &[
                        (t.accent, l("Utilization", "Загрузка")),
                        (t.load, l("Speed", "Частота")),
                    ],
                );
                stats(
                    ui,
                    &[
                        (l("Utilization", "Загрузка"), fmt::pct(s.total)),
                        (l("Speed", "Частота"), s.mhz.map_or("—".into(), ghz)),
                        (l("Processes", "Процессы"), fmt::num(s.processes as u64)),
                        (l("Threads", "Потоки"), fmt::num(s.threads as u64)),
                        (l("Handles", "Дескрипторы"), fmt::num(s.handles as u64)),
                        (l("Uptime", "Время работы"), fmt::duration(self.s.uptime)),
                    ],
                );

                if !self.h.cores.is_empty() {
                    section(ui, l("Logical processors", "Логические процессоры"));
                    let n = self.h.cores.len();
                    let cols = ((ui.available_width() / 96.0) as usize).clamp(2, 8).min(n);
                    let names: Vec<String> = (0..n).map(|i| lf!("CPU {}", "ЦП {}", i)).collect();
                    grid(ui, cols, n, |ui, i| {
                        graph(
                            ui,
                            self,
                            40.0,
                            Some(&names[i]),
                            &[Line::new(&self.h.cores[i], t.accent, 100.0, pct_f).fill()],
                        );
                    });
                }

                section(ui, l("Details", "Сведения"));
                kv_table(ui, |ui| {
                    if ci.base_mhz > 0 {
                        kv(ui, l("Base speed", "Базовая частота"), ghz(ci.base_mhz as f32));
                    }
                    if ci.sockets > 1 {
                        kv(ui, l("Sockets", "Процессоров"), ci.sockets.to_string());
                    }
                    let cores = match ci.hybrid {
                        Some((p, e)) => lf!("{} ({} P + {} E)", "{} ({} P + {} E)", ci.cores, p, e),
                        None => ci.cores.to_string(),
                    };
                    kv(ui, l("Cores", "Ядра"), cores);
                    kv(
                        ui,
                        l("Logical processors", "Логические процессоры"),
                        ci.threads.to_string(),
                    );
                    let caches: Vec<String> = [("L1", ci.l1), ("L2", ci.l2), ("L3", ci.l3)]
                        .iter()
                        .filter(|c| c.1 > 0)
                        .map(|(n, b)| format!("{n} {}", fmt::bytes(*b)))
                        .collect();
                    if !caches.is_empty() {
                        kv(ui, l("Cache", "Кэш"), caches.join(" · "));
                    }
                    kv(ui, l("Temperature", "Температура"), RichText::new(l("n/a", "н/д")).color(t.weak)).on_hover_text(l(
                "Windows has no official API for CPU temperature. Reading it from LibreHardwareMonitor (when it is running) is planned.",
                "У Windows нет официального способа узнать температуру процессора. Чтение из LibreHardwareMonitor (если он запущен) запланировано.",
            ));
                });
            },
        );
    }
}

impl View<'_> {
    fn memory(&self, ui: &mut Ui) {
        let t = theme::t(ui);
        let m = &self.s.mem;
        let sm = &self.st.smbios;
        let used_pct = if m.total > 0 {
            m.used() as f32 * 100.0 / m.total as f32
        } else {
            0.0
        };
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
        card(
            ui,
            l("Memory", "Память"),
            Some(format!("{} · {}", fmt::bytes(m.used()), fmt::pct(used_pct))),
            Some(capacity(used_pct / 100.0)),
            Some(&sub),
            |ui| {
                graph(
                    ui,
                    self,
                    78.0,
                    None,
                    &[
                        Line::new(&self.h.mem_used, t.accent, m.total as f32, bytes_f)
                            .fill()
                            .label(l("In use", "Занято")),
                        Line::new(&self.h.mem_cached, t.load, m.total as f32, bytes_f).label(l("Cached", "Кэш")),
                    ],
                );
                legend(ui, &[(t.accent, l("In use", "Занято")), (t.load, l("Cached", "Кэш"))]);
                ui.add_space(6.0);
                // Memory composition: in use | cached | free.
                let cached = m.cached.unwrap_or(0).min(m.available);
                composition(
                    ui,
                    &[
                        (m.used() as f32, t.accent),
                        (cached as f32, t.load),
                        ((m.available - cached) as f32, t.track),
                    ],
                    m.total as f32,
                );
                stats(
                    ui,
                    &[
                        (l("In use", "Занято"), fmt::bytes(m.used())),
                        (l("Available", "Доступно"), fmt::bytes(m.available)),
                        (l("Cached", "Кэш"), m.cached.map_or("—".into(), fmt::bytes)),
                        (
                            l("Committed", "Выделено"),
                            format!("{} / {}", fmt::bytes(m.commit), fmt::bytes(m.commit_limit)),
                        ),
                        (l("Paged pool", "Выгружаемый пул"), fmt::bytes(m.paged_pool)),
                        (l("Non-paged pool", "Невыгружаемый пул"), fmt::bytes(m.nonpaged_pool)),
                    ],
                );

                section(ui, l("Details", "Сведения"));
                kv_table(ui, |ui| {
                    kv(ui, l("Installed", "Установлено"), fmt::bytes(installed));
                    if installed > m.total {
                        kv(
                            ui,
                            l("Hardware reserved", "Зарезервировано"),
                            fmt::bytes(installed - m.total),
                        );
                    }
                    if sm.slots > 0 {
                        kv(
                            ui,
                            l("Slots used", "Занято разъёмов"),
                            lf!("{} of {}", "{} из {}", sm.modules.len(), sm.slots),
                        );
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
                            kv(ui, &lf!("Module {}", "Модуль {}", i + 1), v).on_hover_text(slot);
                        } else {
                            kv(ui, slot, v);
                        }
                    }
                });
            },
        );
    }
}

impl View<'_> {
    fn gpu(&self, ui: &mut Ui, i: usize) {
        let t = theme::t(ui);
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
        let load = Some(Scale::frac(g.total / 100.0, false));
        card(
            ui,
            &gi.name,
            Some(fmt::pct(g.total)),
            load,
            Some(&sub.join(" · ")),
            |ui| {
                let names = [
                    l("3D", "3D"),
                    l("Copy", "Копирование"),
                    l("Video decode", "Видеодекодер"),
                    l("Video encode", "Видеокодер"),
                ];
                grid(ui, 2, 4, |ui, k| {
                    graph(
                        ui,
                        self,
                        48.0,
                        Some(names[k]),
                        &[Line::new(&h.engines[k], t.accent, 100.0, pct_f).fill()],
                    );
                });
                if gi.dedicated > 0 {
                    graph(
                        ui,
                        self,
                        48.0,
                        Some(l("Dedicated memory", "Выделенная память")),
                        &[Line::new(&h.dedicated, t.accent, gi.dedicated as f32, bytes_f).fill()],
                    );
                }
                if h.temp.max_last(self.window) > 0.0 {
                    ui.add_space(6.0);
                    graph(
                        ui,
                        self,
                        48.0,
                        Some(l("Temperature", "Температура")),
                        &[Line::new(&h.temp, t.accent, 100.0, celsius)],
                    );
                }

                let mut items = vec![(l("Utilization", "Загрузка"), fmt::pct(g.total))];
                if gi.dedicated > 0 {
                    items.push((
                        l("Dedicated memory", "Выделенная память"),
                        format!(
                            "{} / {}",
                            g.dedicated_used.map_or("—".into(), fmt::bytes),
                            fmt::bytes(gi.dedicated)
                        ),
                    ));
                }
                items.push((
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
                        items.push((l("Temperature", "Температура"), celsius(v)));
                    }
                    if let Some(v) = g.clock {
                        items.push((l("Clock", "Частота"), mhz(v)));
                    }
                    if let Some(v) = g.mem_clock {
                        items.push((l("Memory clock", "Частота памяти"), mhz(v)));
                    }
                    if let Some(v) = g.power_w {
                        items.push((l("Power", "Мощность"), watts(v)));
                    } else if let Some(v) = g.power_pct {
                        items.push((l("Power (of limit)", "Мощность (от предела)"), fmt::pct(v)));
                    }
                    if let Some(v) = g.fan_rpm {
                        items.push((l("Fan", "Вентилятор"), lf!("{} rpm", "{} об/мин", fmt::num(v as u64))));
                    } else if let Some(v) = g.fan_pct {
                        items.push((l("Fan", "Вентилятор"), fmt::pct(v as f32)));
                    }
                }
                stats(ui, &items);
                if g.asleep {
                    ui.label(RichText::new(l(
                    "The GPU is idle and may be powered down. Its temperature and clocks are read only while it works, so that Radon does not wake it up.",
                    "Видеокарта простаивает и, возможно, выключена. Температура и частоты читаются, только пока она работает, чтобы Radon её не будил.",
                ))
                .size(12.0)
                .color(t.weak));
                } else if g.temp.is_none() {
                    kv_table(ui, |ui| {
                        kv(
                            ui,
                            l("Temperature", "Температура"),
                            RichText::new(l("n/a", "н/д")).color(t.weak),
                        )
                        .on_hover_text(l(
                            "The GPU driver does not report the temperature to Windows.",
                            "Драйвер видеокарты не сообщает Windows её температуру.",
                        ));
                    });
                }
            },
        );
    }
}

impl View<'_> {
    fn disk(&self, ui: &mut Ui, i: usize) {
        use radon_core::hardware::disk::Bus;
        let t = theme::t(ui);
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
        let sub: Vec<String> = [
            di.model.clone(),
            kind,
            if di.size > 0 {
                fmt::bytes(di.size)
            } else {
                String::new()
            },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
        let load = Some(Scale::frac(d.active / 100.0, false));
        card(
            ui,
            &title,
            Some(fmt::pct(d.active)),
            load,
            Some(&sub.join(" · ")),
            |ui| {
                graph(
                    ui,
                    self,
                    48.0,
                    Some(l("Active time", "Активность")),
                    &[Line::new(&h.active, t.accent, 100.0, pct_f).fill()],
                );
                ui.add_space(6.0);
                // Scale in round megabytes per second: 1, 2, 5, 10...
                const MB: f32 = 1024.0 * 1024.0;
                let top = nice(
                    h.read.max_last(self.window).max(h.write.max_last(self.window)) / MB,
                    1.0,
                ) * MB;
                graph_top(
                    ui,
                    self,
                    64.0,
                    Some(l("Transfer rate", "Скорость обмена")),
                    &rate_f(top),
                    &[
                        Line::new(&h.read, t.accent, top, rate_f)
                            .fill()
                            .label(l("Read", "Чтение")),
                        Line::new(&h.write, t.load, top, rate_f).label(l("Write", "Запись")),
                    ],
                );
                legend(ui, &[(t.accent, l("Read", "Чтение")), (t.load, l("Write", "Запись"))]);
                stats(
                    ui,
                    &[
                        (l("Active time", "Активность"), fmt::pct(d.active)),
                        (l("Read", "Чтение"), fmt::rate(d.read)),
                        (l("Write", "Запись"), fmt::rate(d.write)),
                    ],
                );
                if !d.volumes.is_empty() {
                    section(ui, l("Volumes", "Тома"));
                    for v in d.volumes.iter() {
                        let used = v.total.saturating_sub(v.free);
                        let name = match (v.label.is_empty(), v.fs.is_empty()) {
                            (true, true) => format!("{}:", v.letter),
                            (true, false) => format!("{}: · {}", v.letter, v.fs),
                            (false, true) => format!("{}: {}", v.letter, v.label),
                            (false, false) => format!("{}: {} · {}", v.letter, v.label, v.fs),
                        };
                        // One row per volume: name, then free space and a capacity scale on the right.
                        let r = ui
                            .horizontal(|ui| {
                                ui.set_min_height(size::ROW);
                                ui.add(egui::Label::new(RichText::new(name).color(t.text)).truncate());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.label(
                                        RichText::new(lf!(
                                            "{} free of {}",
                                            "свободно {} из {}",
                                            fmt::bytes(v.free),
                                            fmt::bytes(v.total)
                                        ))
                                        .font(theme::mono(size::SMALL))
                                        .color(t.weak),
                                    );
                                    let frac = if v.total > 0 { used as f32 / v.total as f32 } else { 0.0 };
                                    scale(ui, capacity(frac));
                                });
                            })
                            .response;
                        ui.painter()
                            .hline(r.rect.x_range(), r.rect.bottom() + 0.5, Stroke::new(1.0, t.sep));
                    }
                }
            },
        );
    }
}

impl View<'_> {
    fn net(&self, ui: &mut Ui, i: usize) {
        use radon_core::hardware::netif::NetKind;
        let t = theme::t(ui);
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
        let figure = format!("↓ {}  ↑ {}", fmt::bits(n.recv), fmt::bits(n.send));
        card(ui, &n.name, Some(figure), None, Some(&sub.join(" · ")), |ui| {
            // Scale in round megabits per second, at least 0.1 Mbps.
            let peak = h.recv.max_last(self.window).max(h.send.max_last(self.window));
            let top = nice(peak * 8.0 / 1e6, 0.1) * 1e6 / 8.0;
            graph_top(
                ui,
                self,
                64.0,
                None,
                &bits_f(top),
                &[
                    Line::new(&h.recv, t.accent, top, bits_f)
                        .fill()
                        .label(l("Receive", "Приём")),
                    Line::new(&h.send, t.load, top, bits_f).label(l("Send", "Отправка")),
                ],
            );
            legend(
                ui,
                &[(t.accent, l("Receive", "Приём")), (t.load, l("Send", "Отправка"))],
            );
            stats(
                ui,
                &[
                    (l("Receive", "Приём"), fmt::bits(n.recv)),
                    (l("Send", "Отправка"), fmt::bits(n.send)),
                    (
                        l("Link speed", "Скорость линка"),
                        if n.link > 0 { link(n.link) } else { "—".into() },
                    ),
                    (
                        l("IPv4 address", "Адрес IPv4"),
                        n.ipv4.as_deref().unwrap_or("—").to_string(),
                    ),
                ],
            );
        });
    }
}

impl View<'_> {
    fn battery(&self, ui: &mut Ui) {
        let t = theme::t(ui);
        let (Some(bi), Some(b)) = (&self.st.battery, &self.s.battery) else {
            return;
        };
        let sub: Vec<&str> = [bi.manufacturer.as_str(), bi.name.as_str(), bi.chemistry.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        let figure = b.percent.map(|p| lf!("{}%", "{} %", p));
        card(
            ui,
            l("Battery", "Батарея"),
            figure,
            None,
            Some(&sub.join(" · ")),
            |ui| {
                graph(
                    ui,
                    self,
                    48.0,
                    Some(l("Charge", "Заряд")),
                    &[Line::new(&self.h.battery, t.accent, 100.0, pct_f).fill()],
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
                    (
                        l("Charge", "Заряд"),
                        b.percent.map_or("—".into(), |p| lf!("{}%", "{} %", p)),
                    ),
                    (l("Power source", "Питание"), source.to_string()),
                    (l("State", "Состояние"), state.to_string()),
                ];
                if b.ac == Some(false) {
                    items.push((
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
                    items.push((label, watts(r.unsigned_abs() as f32 / 1000.0)));
                }
                stats(ui, &items);

                section(ui, l("Capacity", "Ёмкость"));
                kv_table(ui, |ui| {
                    let mwh =
                        |v: Option<u32>| v.map_or("—".into(), |v| lf!("{} mWh", "{} мВт·ч", fmt::num(v as u64)));
                    kv(ui, l("Design capacity", "Проектная ёмкость"), mwh(bi.designed));
                    kv(ui, l("Full charge capacity", "Полная ёмкость"), mwh(bi.full));
                    let wear = bi.wear().map_or("—".into(), fmt::pct);
                    let color = if bi.wear().is_some_and(|w| w >= 40.0) {
                        t.amber
                    } else {
                        t.text
                    };
                    kv(ui, l("Wear", "Износ"), RichText::new(wear).color(color));
                    if let Some(c) = bi.cycles {
                        kv(ui, l("Charge cycles", "Циклов заряда"), fmt::num(c as u64));
                    }
                });
            },
        );
    }

    fn system(&self, ui: &mut Ui) {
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
            os.computer.as_str()
        } else {
            b.system_product.as_str()
        };
        card(ui, l("System", "Система"), None, None, Some(sub), |ui| {
            kv_table(ui, |ui| {
                kv(ui, l("Windows", "Windows"), title.clone());
                kv(ui, l("Build", "Сборка"), os.build.clone());
                if let Some(ft) = os.installed {
                    kv(ui, l("Installed", "Установлена"), fmt::datetime(ft));
                }
                kv(ui, l("Computer name", "Имя компьютера"), os.computer.clone());
                let model = join(&b.system_vendor, &b.system_product);
                if !model.is_empty() {
                    kv(ui, l("Model", "Модель"), model);
                }
                let board = join(&b.board_vendor, &b.board_product);
                if !board.is_empty() {
                    kv(ui, l("Motherboard", "Материнская плата"), board);
                }
                let mut bios = join(&b.bios_vendor, &b.bios_version);
                if !b.bios_date.is_empty() {
                    bios = format!("{bios} ({})", b.bios_date);
                }
                if !bios.is_empty() {
                    kv(ui, "BIOS", bios);
                }
                kv(ui, l("Uptime", "Время работы"), fmt::duration(self.s.uptime));
            })
        });
    }
}

// ───────────────────────────── Widgets ─────────────────────────────

/// A bar made of parts (memory composition): flat, on the `track` colour, 1 px border.
fn composition(ui: &mut Ui, parts: &[(f32, Color32)], total: f32) {
    let t = theme::t(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 0.0, t.track);
    let mut x = rect.left();
    for (v, c) in parts {
        let w = if total > 0.0 {
            rect.width() * (v / total).clamp(0.0, 1.0)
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
}

/// An eight-segment scale for a share of a capacity (memory, volume): linear, unlike
/// [`Scale::frac`], which stretches small loads.
fn capacity(frac: f32) -> Scale {
    let f = frac.clamp(0.0, 1.0);
    Scale {
        filled: if f <= 0.0 {
            0
        } else {
            ((8.0 * f).round() as usize).clamp(1, 8)
        },
        total: 8,
        warn_from: 6,
        selected: false,
    }
}

/// Paints a scale at the start of the next 10 px of the layout.
fn scale(ui: &mut Ui, s: Scale) {
    let t = theme::t(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(Scale::WIDTH8, 10.0), Sense::hover());
    s.paint(ui.painter(), t, rect.left_center(), 10.0);
}

/// Card: a flat panel with a 1 px border and a 10 px margin; title, the main figure on the right
/// (monospace, with a load scale before it), subtitle.
fn card(
    ui: &mut Ui,
    title: &str,
    figure: Option<String>,
    load: Option<Scale>,
    sub: Option<&str>,
    body: impl FnOnce(&mut Ui),
) {
    let t = theme::t(ui);
    widgets::copy_line(ui, String::new());
    widgets::copy_line(
        ui,
        match &figure {
            Some(f) => format!("{title} — {f}"),
            None => title.to_string(),
        },
    );
    if let Some(s) = sub.filter(|s| !s.is_empty()) {
        widgets::copy_line(ui, s.to_string());
    }
    egui::Frame::new()
        .fill(t.panel)
        .stroke(Stroke::new(1.0, t.line))
        .corner_radius(2)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.horizontal(|ui| {
                ui.set_min_height(18.0);
                ui.add(egui::Label::new(RichText::new(title).font(theme::semibold(12.5)).color(t.text)).truncate())
                    .context_menu(|ui| copy_item(ui, title));
                if figure.is_some() || load.is_some() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if let Some(f) = figure {
                            ui.label(RichText::new(f).font(theme::mono(13.0)).color(t.text));
                        }
                        if let Some(s) = load {
                            scale(ui, s);
                        }
                    });
                }
            });
            if let Some(s) = sub.filter(|s| !s.is_empty()) {
                ui.add(egui::Label::new(RichText::new(s).size(size::SMALL).color(t.weak)).truncate())
                    .context_menu(|ui| copy_item(ui, s));
            }
            ui.add_space(8.0);
            ui.spacing_mut().item_spacing.y = 4.0;
            body(ui);
        });
}

/// "Copy" in a right-click menu.
fn copy_item(ui: &mut Ui, text: &str) {
    if ui.button(l("Copy", "Копировать")).clicked() {
        ui.ctx().copy_text(text.to_string());
        ui.close();
    }
}

/// A row of the bordered property table ([`widgets::kv_row`]); the response covers the row,
/// for a hover hint.
fn kv(ui: &mut Ui, key: &str, value: impl Into<egui::WidgetText>) -> egui::Response {
    let top = ui.cursor().top();
    let left = ui.cursor().left();
    let full = ui.available_width();
    widgets::kv_row(ui, key, value);
    let row = Rect::from_min_max(pos2(left, top), pos2(left + full, ui.cursor().top()));
    ui.interact(row, ui.scope_id().with(("kv", key)), Sense::hover())
}

/// A property table: top border, rows, bottom border; no spacing between rows.
fn kv_table(ui: &mut Ui, rows: impl FnOnce(&mut Ui)) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        widgets::kv_top(ui);
        rows(ui);
        widgets::kv_bottom(ui);
    });
}

/// Subheading inside a card.
fn section(ui: &mut Ui, text: &str) {
    let t = theme::t(ui);
    ui.add_space(8.0);
    ui.label(RichText::new(text).size(size::SMALL).color(t.weak));
}

/// Key figures: caption above a monospace value, a grid across the card.
fn stats(ui: &mut Ui, items: &[(&str, String)]) {
    let t = theme::t(ui);
    ui.add_space(6.0);
    let cols = ((ui.available_width() / 130.0) as usize)
        .clamp(2, 6)
        .min(items.len().max(1));
    grid(ui, cols, items.len(), |ui, i| {
        let (k, v) = &items[i];
        ui.add(egui::Label::new(RichText::new(*k).size(size::SMALL).color(t.weak)).truncate());
        ui.add(egui::Label::new(RichText::new(v).font(theme::mono(size::MONO)).color(t.text)).truncate());
        widgets::copy_menu(ui, ui.min_rect(), ui.scope_id().with(("stat", i)), k, v);
        widgets::copy_line(ui, format!("{k}: {v}"));
    });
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

/// Line captions under a graph.
fn legend(ui: &mut Ui, items: &[(Color32, &str)]) {
    let t = theme::t(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        for (c, text) in items {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 12.0), Sense::hover());
            ui.painter().hline(r.x_range(), r.center().y, Stroke::new(2.0, *c));
            ui.add_space(-8.0);
            ui.label(RichText::new(*text).size(size::SMALL).color(t.weak));
        }
    });
}

/// A graph line: series, colour, top of the scale and the value format for the readout.
struct Line<'a> {
    s: &'a Series,
    color: Color32,
    max: f32,
    fmt: fn(f32) -> String,
    fill: bool,
    label: &'a str,
}

impl<'a> Line<'a> {
    fn new(s: &'a Series, color: Color32, max: f32, fmt: fn(f32) -> String) -> Self {
        Self {
            s,
            color,
            max: max.max(f32::MIN_POSITIVE),
            fmt,
            fill: false,
            label: "",
        }
    }
    fn fill(mut self) -> Self {
        self.fill = true;
        self
    }
    fn label(mut self, label: &'a str) -> Self {
        self.label = label;
        self
    }
}

/// A history graph: new points on the right. If there are more points than pixels,
/// neighbouring points are averaged. On hover: a vertical line, the values and "N s ago".
fn graph(ui: &mut Ui, v: &View, height: f32, title: Option<&str>, lines: &[Line]) {
    graph_top(ui, v, height, title, "", lines);
}

/// The same, with the top of the scale labelled at the top right.
fn graph_top(ui: &mut Ui, v: &View, height: f32, title: Option<&str>, top: &str, lines: &[Line]) {
    let t = theme::t(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, t.bg);
    let inner = rect.shrink(1.0);
    let grid = if height >= 60.0 {
        &[0.25, 0.5, 0.75][..]
    } else {
        &[0.5][..]
    };
    for f in grid {
        p.hline(
            inner.x_range(),
            (inner.top() + inner.height() * f).round() + 0.5,
            Stroke::new(1.0, t.sep),
        );
    }

    let window = v.window;
    let n = v.h.times.len();
    let vis = n.min(window);
    let step = inner.width() / (window - 1) as f32;
    let bucket = ((window as f32 / inner.width()).ceil() as usize).max(1);
    let y_of = |val: f32, max: f32| inner.bottom() - (val / max).clamp(0.0, 1.0) * (inner.height() - 2.0);

    for line in lines {
        let s = &line.s.0;
        let mut seg: Vec<Pos2> = Vec::new();
        let flush = |seg: &mut Vec<Pos2>| {
            if seg.len() >= 2 {
                if line.fill {
                    fill_under(&p, seg, inner.bottom(), line.color.gamma_multiply(0.14));
                }
                p.add(egui::Shape::line(std::mem::take(seg), Stroke::new(1.5, line.color)));
            }
            seg.clear();
        };
        let mut k = 0;
        while k < vis {
            let end = (k + bucket).min(vis);
            let (mut sum, mut cnt) = (0.0f32, 0);
            for j in k..end {
                if let Some(x) = s.len().checked_sub(1 + j).map(|i| s[i])
                    && x.is_finite()
                {
                    sum += x;
                    cnt += 1;
                }
            }
            if cnt > 0 {
                let x = inner.right() - (k + end - 1) as f32 / 2.0 * step;
                seg.push(pos2(x, y_of(sum / cnt as f32, line.max)));
            } else {
                flush(&mut seg);
            }
            k = end;
        }
        flush(&mut seg);
    }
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

    // Hover readout.
    let Some(hp) = resp.hover_pos().or_else(|| shot_hover().filter(|p| rect.contains(*p))) else {
        return;
    };
    if vis == 0 {
        return;
    }
    let k = ((inner.right() - hp.x) / step).round().max(0.0) as usize;
    if k >= vis {
        return;
    }
    let x = inner.right() - k as f32 * step;
    p.vline(x, inner.y_range(), Stroke::new(1.0, t.weak));
    let mut rows: Vec<(Option<Color32>, String)> = Vec::new();
    for line in lines {
        let val = line.s.0.len().checked_sub(1 + k).map(|i| line.s.0[i]);
        let Some(val) = val.filter(|v| v.is_finite()) else {
            continue;
        };
        p.circle_filled(pos2(x, y_of(val, line.max)), 2.5, line.color);
        let text = if line.label.is_empty() {
            (line.fmt)(val)
        } else {
            format!("{}  {}", line.label, (line.fmt)(val))
        };
        rows.push((Some(line.color), text));
    }
    let ago = v.h.times[n - 1 - k].elapsed().as_secs();
    rows.push((
        None,
        if ago == 0 {
            l("now", "сейчас").to_string()
        } else {
            lf!("{} ago", "{} назад", fmt::duration(ago))
        },
    ));
    readout(ui, pos2(x, rect.top()), &rows);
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
fn fill_under(p: &egui::Painter, pts: &[Pos2], bottom: f32, color: Color32) {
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
fn readout(ui: &Ui, at: Pos2, rows: &[(Option<Color32>, String)]) {
    let t = theme::t(ui);
    let p = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::unique("system_readout"),
    ));
    let font = egui::FontId::proportional(11.5);
    let galleys: Vec<_> = rows
        .iter()
        .map(|(c, s)| {
            let color = if c.is_some() { t.text } else { t.weak };
            (c, p.layout_no_wrap(s.clone(), font.clone(), color))
        })
        .collect();
    let w = galleys.iter().map(|(_, g)| g.size().x).fold(0.0, f32::max) + 8.0 + 14.0;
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
    for (i, (c, g)) in galleys.into_iter().enumerate() {
        let row_y = r.top() + 4.0 + i as f32 * lh;
        if let Some(c) = c {
            p.hline(r.left() + 6.0..=r.left() + 14.0, row_y + lh / 2.0, Stroke::new(2.0, *c));
        }
        p.galley(pos2(r.left() + 18.0, row_y + (lh - g.size().y) / 2.0), g, t.text);
    }
}

// ───────────────────────────── Numbers ─────────────────────────────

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
    #[test]
    fn nice_scale() {
        assert_eq!(super::nice(0.0, 100.0), 100.0);
        assert_eq!(super::nice(130.0, 1.0), 200.0);
        assert_eq!(super::nice(4600.0, 100.0), 5000.0);
        assert_eq!(super::nice(2100.0, 100.0), 2500.0);
    }
}
