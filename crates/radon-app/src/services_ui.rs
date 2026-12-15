//! The Services section: the services table, a details panel with explanations from the knowledge base,
//! and actions (start, stop, startup type) with confirmation and undo.
//!
//! Lightness: until the section is opened nothing is read and no thread is created. Full service
//! settings are read in the background on first open and on "Refresh"; the state is read with one
//! `EnumServicesStatusExW` call every 2 s, and only while the section is on screen.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Layout, RichText, Sense, Stroke};
use egui_extras::{Column, TableBuilder};
use radon_core::fileinfo::{self, SigInfo, SigStatus, VersionInfo};
use radon_core::services::{self as svc, FailAction, LogEntry, StartType, State, SvcConfig, SvcStatus, TriggerKind};

use crate::glyphs::{self, Glyph};
use crate::i18n::{is_ru, l};
use crate::icons_ui::{self, Icons};
use crate::lf;
use crate::services_kb::{Entry, Kb, Level};
use crate::theme::{self, size};
use crate::widgets;

const STATUS_EVERY: Duration = Duration::from_secs(2);

// ───────────────────────────── Background thread ─────────────────────────────

enum Req {
    Load {
        drivers: bool,
    },
    /// `loud`: wake the UI when the answer arrives (after an action). Scheduled updates are quiet
    /// and show up on the next frame, so no extra frames are drawn.
    Status {
        drivers: bool,
        loud: bool,
    },
    Files {
        name: String,
        paths: Vec<String>,
    },
    Config(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Op {
    Start,
    Stop,
    Restart,
    SetStart(StartType),
    Undo,
}

enum Msg {
    Loaded {
        kb: Option<Arc<Kb>>,
        list: Vec<SvcStatus>,
        cfg: HashMap<String, SvcConfig>,
        last: Option<LogEntry>,
        drivers: bool,
        /// Driver names (lowercase) when drivers are not in the list: used to label dependencies
        driver_names: HashSet<String>,
    },
    Status {
        list: Vec<SvcStatus>,
        drivers: bool,
    },
    Files {
        name: String,
        files: Vec<FileInfo>,
    },
    Config {
        name: String,
        cfg: Option<SvcConfig>,
    },
    Done {
        name: String,
        op: Op,
        result: Result<Option<String>, String>,
        last: Option<LogEntry>,
    },
    Error(String),
}

struct FileInfo {
    exists: bool,
    ver: Option<Arc<VersionInfo>>,
    sig: SigInfo,
}

fn file_info(path: String) -> FileInfo {
    let exists = std::path::Path::new(&path).exists();
    FileInfo {
        ver: if exists {
            fileinfo::version_info_cached(&path)
        } else {
            None
        },
        sig: if exists {
            fileinfo::signature_cached(&path)
        } else {
            SigInfo {
                status: SigStatus::NoAccess,
                signer: None,
                catalog: false,
            }
        },
        exists,
    }
}

struct Worker {
    tx: Sender<Req>,
    out: Sender<Msg>,
    rx: Receiver<Msg>,
    notify: Arc<dyn Fn() + Send + Sync>,
}

impl Worker {
    fn spawn(ctx: &egui::Context) -> Self {
        let (tx, req_rx) = channel::<Req>();
        let (out, rx) = channel::<Msg>();
        let c = ctx.clone();
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || c.request_repaint());
        let (o, n) = (out.clone(), notify.clone());
        std::thread::Builder::new()
            .name("radon-services".into())
            .spawn(move || {
                // The knowledge base is parsed once per run, when the section is first opened.
                let mut kb: Option<Arc<Kb>> = None;
                while let Ok(first) = req_rx.recv() {
                    // Several state requests in a row: one is enough.
                    let mut batch = vec![first];
                    batch.extend(req_rx.try_iter());
                    let last_status = batch.iter().rposition(|r| matches!(r, Req::Status { .. }));
                    let mut loud_batch = false;
                    for (i, req) in batch.into_iter().enumerate() {
                        let mut loud = true;
                        let msg = match req {
                            Req::Load { drivers } => {
                                let fresh = kb.is_none();
                                let k = kb.get_or_insert_with(|| Arc::new(Kb::load())).clone();
                                match svc::load_all(drivers) {
                                    Ok((list, cfg)) => Msg::Loaded {
                                        kb: fresh.then_some(k),
                                        list,
                                        cfg,
                                        last: svc::last_change(),
                                        drivers,
                                        driver_names: if drivers {
                                            HashSet::new()
                                        } else {
                                            svc::enum_status(true)
                                                .unwrap_or_default()
                                                .into_iter()
                                                .filter(|s| s.is_driver())
                                                .map(|s| s.name.to_lowercase())
                                                .collect()
                                        },
                                    },
                                    Err(e) => Msg::Error(e),
                                }
                            }
                            Req::Status { drivers, loud: l } => {
                                if Some(i) != last_status {
                                    continue;
                                }
                                loud = l;
                                match svc::enum_status(drivers) {
                                    Ok(list) => Msg::Status { list, drivers },
                                    Err(e) => Msg::Error(e),
                                }
                            }
                            Req::Files { name, paths } => Msg::Files {
                                name,
                                files: paths.into_iter().map(file_info).collect(),
                            },
                            Req::Config(name) => Msg::Config {
                                cfg: svc::config(&name).ok(),
                                name,
                            },
                        };
                        if o.send(msg).is_err() {
                            return;
                        }
                        loud_batch |= loud;
                    }
                    if loud_batch {
                        n();
                    }
                }
            })
            .expect("services thread");
        Self { tx, out, rx, notify }
    }

    /// Actions run on their own thread: a stop can wait up to 30 s, and the state must keep updating.
    fn act(&self, name: String, display: String, op: Op) {
        let out = self.out.clone();
        let notify = self.notify.clone();
        std::thread::spawn(move || {
            let result = match op {
                Op::Start => svc::start(&name).map(|_| None),
                Op::Stop => svc::stop(&name).map(|_| None),
                Op::Restart => svc::restart(&name).map(|_| None),
                Op::SetStart(t) => svc::set_start_type(&name, &display, t).map(|c| c.log_error),
                Op::Undo => svc::undo_last().map(|e| Some(e.service)),
            };
            let _ = out.send(Msg::Done {
                name,
                op,
                result,
                last: svc::last_change(),
            });
            notify();
        });
    }
}

// ───────────────────────────── Page ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SCol {
    Display,
    Name,
    Status,
    Start,
    Account,
    Pid,
    Level,
}

impl SCol {
    const ALL: [SCol; 7] = [
        SCol::Display,
        SCol::Name,
        SCol::Status,
        SCol::Start,
        SCol::Account,
        SCol::Pid,
        SCol::Level,
    ];
    fn title(self) -> &'static str {
        match self {
            SCol::Display => l("Display name", "Отображаемое имя"),
            SCol::Name => l("Name", "Имя"),
            SCol::Status => l("Status", "Состояние"),
            SCol::Start => l("Start type", "Тип запуска"),
            SCol::Account => l("Account", "Учётная запись"),
            SCol::Pid => "PID",
            SCol::Level => l("Importance", "Важность"),
        }
    }
    fn width(self) -> f32 {
        match self {
            SCol::Display => 240.0,
            SCol::Name => 140.0,
            SCol::Status => 96.0,
            SCol::Start => 132.0,
            SCol::Account => 112.0,
            SCol::Pid => 56.0,
            SCol::Level => 128.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Tab {
    #[default]
    What,
    Disabled,
    Deps,
    Files,
    Params,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum StateFilter {
    #[default]
    All,
    Running,
    Stopped,
}

#[derive(Clone, PartialEq)]
struct ViewKey {
    search: String,
    sort: SCol,
    desc: bool,
    state: StateFilter,
    level: Option<Level>,
    data_gen: u64,
}

struct Confirm {
    name: String,
    display: String,
    op: Op,
    level: Level,
    breaks: Vec<String>,
    dependents: Vec<String>,
}

pub struct ServicesPage {
    w: Option<Worker>,
    kb: Option<Arc<Kb>>,
    list: Vec<SvcStatus>,
    cfg: HashMap<String, SvcConfig>,
    /// The list has been received (at least once)
    loaded: bool,
    loading: bool,
    /// Whether the current list includes drivers
    list_drivers: bool,
    status_pending: bool,
    last_status: Option<Instant>,
    driver_names: HashSet<String>,
    error: Option<String>,

    search: String,
    search_id: egui::Id,
    drivers: bool,
    state_filter: StateFilter,
    level_filter: Option<Level>,
    sort: SCol,
    desc: bool,
    data_gen: u64,
    view: Vec<usize>,
    view_key: Option<ViewKey>,

    selected: Option<String>,
    scroll_to: Option<String>,
    tab: Tab,
    files: Option<(String, Vec<FileInfo>)>,
    files_pending: Option<String>,

    busy: Option<(String, Op)>,
    confirm: Option<Confirm>,
    message: Option<(String, bool, Instant)>,
    last: Option<LogEntry>,
    shot: Option<ShotPlan>,
    table_frames: u8,
}

/// Debug snapshot: what to select and show (`RADON_SHOT_*` variables).
struct ShotPlan {
    select: Option<String>,
    confirm: Option<String>,
}

impl Default for ServicesPage {
    fn default() -> Self {
        Self::new()
    }
}

impl ServicesPage {
    /// Reads nothing: the thread and the data appear when the section is first shown.
    pub fn new() -> Self {
        Self {
            w: None,
            kb: None,
            list: vec![],
            cfg: HashMap::new(),
            loaded: false,
            loading: false,
            list_drivers: false,
            status_pending: false,
            last_status: None,
            driver_names: HashSet::new(),
            error: None,
            search: String::new(),
            search_id: egui::Id::unique("svc-search"),
            drivers: false,
            state_filter: StateFilter::All,
            level_filter: None,
            sort: SCol::Display,
            desc: false,
            data_gen: 0,
            view: vec![],
            view_key: None,
            selected: None,
            scroll_to: None,
            tab: Tab::What,
            files: None,
            files_pending: None,
            busy: None,
            confirm: None,
            message: None,
            last: None,
            shot: None,
            table_frames: 0,
        }
    }

    fn send(&mut self, ctx: &egui::Context, req: Req) {
        let w = self.w.get_or_insert_with(|| Worker::spawn(ctx));
        if let Err(e) = w.tx.send(req) {
            // The thread died (panic): create it again and retry.
            let w = Worker::spawn(ctx);
            let _ = w.tx.send(e.0);
            self.w = Some(w);
        }
    }

    fn reload(&mut self, ctx: &egui::Context) {
        self.loading = true;
        self.status_pending = false;
        let drivers = self.drivers;
        self.send(ctx, Req::Load { drivers });
    }

    fn status(&self, name: &str) -> Option<&SvcStatus> {
        self.list.iter().find(|s| s.name.eq_ignore_ascii_case(name))
    }

    fn config(&self, name: &str) -> Option<&SvcConfig> {
        self.cfg.get(&name.to_lowercase())
    }

    fn entry(&self, name: &str) -> Option<&Entry> {
        self.kb.as_deref().and_then(|k| k.get(name))
    }

    fn level(&self, name: &str) -> Level {
        self.kb.as_deref().map_or(Level::Unknown, |k| k.level(name))
    }

    fn select(&mut self, ctx: &egui::Context, name: &str) {
        let name = self.status(name).map_or(name.to_string(), |s| s.name.clone());
        if self.selected.as_deref() == Some(name.as_str()) {
            return;
        }
        self.selected = Some(name.clone());
        self.files = None;
        if let Some(c) = self.config(&name) {
            let mut paths = vec![c.image.clone()];
            paths.extend(c.service_dll.clone());
            self.files_pending = Some(name.clone());
            self.send(ctx, Req::Files { name, paths });
        }
    }

    /// Select a service from a link (dependencies): clear the filters if it is hidden, and scroll to it.
    fn navigate(&mut self, ctx: &egui::Context, name: &str) {
        if self.status(name).is_none() {
            self.message = Some((
                lf!("“{}” is not installed", "Служба «{}» не установлена", name),
                true,
                Instant::now(),
            ));
            return;
        }
        let hidden = !self.view.iter().any(|&i| self.list[i].name.eq_ignore_ascii_case(name));
        if hidden {
            self.search.clear();
            self.state_filter = StateFilter::All;
            self.level_filter = None;
        }
        self.select(ctx, name);
        self.scroll_to = self.selected.clone();
    }

    fn drain(&mut self, ctx: &egui::Context) {
        let Some(w) = &self.w else { return };
        let msgs: Vec<Msg> = w.rx.try_iter().collect();
        for m in msgs {
            match m {
                Msg::Loaded {
                    kb,
                    list,
                    cfg,
                    last,
                    drivers,
                    driver_names,
                } => {
                    if kb.is_some() {
                        self.kb = kb;
                    }
                    if drivers != self.drivers {
                        continue; // "Drivers" was toggled while reading: wait for the next answer
                    }
                    self.list = list;
                    self.cfg = cfg;
                    self.driver_names = driver_names;
                    self.list_drivers = drivers;
                    self.last = last;
                    self.loaded = true;
                    self.loading = false;
                    self.error = None;
                    self.last_status = Some(Instant::now());
                    self.data_gen += 1;
                    self.files = None;
                    if let Some(sel) = self.selected.take() {
                        self.select(ctx, &sel);
                    }
                }
                Msg::Status { list, drivers } => {
                    self.status_pending = false;
                    if drivers == self.list_drivers && !self.loading {
                        self.list = list;
                        self.data_gen += 1;
                    }
                }
                Msg::Files { name, files } => {
                    if self.files_pending.as_deref() == Some(name.as_str()) {
                        self.files_pending = None;
                    }
                    if self.selected.as_deref() == Some(name.as_str()) {
                        self.files = Some((name, files));
                    }
                }
                Msg::Config { name, cfg } => {
                    match cfg {
                        Some(c) => self.cfg.insert(name.to_lowercase(), c),
                        None => self.cfg.remove(&name.to_lowercase()),
                    };
                    self.data_gen += 1;
                }
                Msg::Done { name, op, result, last } => {
                    self.busy = None;
                    self.last = last;
                    // For undo, the service name comes in the result.
                    let target = match (&op, &result) {
                        (Op::Undo, Ok(Some(n))) => n.clone(),
                        _ => name.clone(),
                    };
                    let display = self.status(&name).map_or(name.clone(), |s| s.display.clone());
                    self.message = Some(match result {
                        Ok(warn) => {
                            let done = match op {
                                Op::Start => lf!("“{}” started", "«{}» запущена", display),
                                Op::Stop => lf!("“{}” stopped", "«{}» остановлена", display),
                                Op::Restart => lf!("“{}” restarted", "«{}» перезапущена", display),
                                Op::SetStart(t) => lf!(
                                    "“{}”: start type is now {}",
                                    "«{}»: тип запуска — {}",
                                    display,
                                    start_name(t).to_lowercase()
                                ),
                                Op::Undo => {
                                    let svc_name = warn.clone().unwrap_or_default();
                                    let d = self.status(&svc_name).map_or(svc_name.clone(), |s| s.display.clone());
                                    lf!("Undone: “{}” restored", "Отменено: «{}» возвращена как была", d)
                                }
                            };
                            match (op, warn) {
                                (Op::SetStart(_), Some(w)) => (
                                    lf!(
                                        "{done}. The action log was not written: {w}",
                                        "{done}. Журнал действий не записан: {w}"
                                    ),
                                    true,
                                    Instant::now(),
                                ),
                                _ => (done, false, Instant::now()),
                            }
                        }
                        Err(e) => (format!("{display}: {}", core_text(&e)), true, Instant::now()),
                    });
                    // Refresh the settings of the affected service and the state of all.
                    if !target.is_empty() {
                        self.send(ctx, Req::Config(target));
                    }
                    let drivers = self.list_drivers;
                    self.status_pending = true;
                    self.send(ctx, Req::Status { drivers, loud: true });
                }
                Msg::Error(e) => {
                    self.loading = false;
                    self.status_pending = false;
                    self.error = Some(core_text(&e));
                }
            }
        }
    }

    fn shot_plan(&mut self, ctx: &egui::Context) {
        if self.shot.is_some() || !crate::shot::Shot::enabled() {
            return;
        }
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        self.tab = match var("RADON_SHOT_TAB").as_deref() {
            Some("disabled") => Tab::Disabled,
            Some("deps") => Tab::Deps,
            Some("files") => Tab::Files,
            Some("params") => Tab::Params,
            _ => Tab::What,
        };
        if var("RADON_SHOT_DRIVERS").is_some() {
            self.drivers = true;
        }
        self.shot = Some(ShotPlan {
            select: var("RADON_SHOT_SELECT"),
            confirm: var("RADON_SHOT_CONFIRM"),
        });
        let _ = ctx;
    }

    fn shot_apply(&mut self, ctx: &egui::Context) {
        let Some(plan) = &mut self.shot else { return };
        if !self.loaded {
            return;
        }
        let (select, confirm) = (plan.select.take(), plan.confirm.take());
        if let Some(name) = select
            && self.status(&name).is_some()
        {
            self.navigate(ctx, &name);
        }
        if let (Some(kind), Some(name)) = (confirm, self.selected.clone()) {
            let op = if kind == "disable" {
                Op::SetStart(StartType::Disabled)
            } else {
                Op::Stop
            };
            self.confirm = Some(self.make_confirm(&name, op));
        }
    }

    /// Shows the section. Returns a PID if "Go to process" was clicked.
    pub fn show(&mut self, ui: &mut egui::Ui, icons: &mut Icons, elevated: bool) -> Option<u32> {
        let ctx = ui.ctx().clone();
        self.shot_plan(&ctx);
        if !self.loaded && !self.loading && self.error.is_none() {
            self.reload(&ctx);
        }
        self.drain(&ctx);
        self.shot_apply(&ctx);
        // State: every 2 s and only while the section is visible (this code runs only then).
        // The answer arrives quietly and shows up on the next frame (process updates draw frames anyway);
        // the fallback timer covers the case when there are no other frames (paused).
        if self.loaded && !self.loading {
            let due = self.last_status.is_none_or(|t| t.elapsed() >= STATUS_EVERY);
            if due && !self.status_pending {
                self.status_pending = true;
                self.last_status = Some(Instant::now());
                let drivers = self.list_drivers;
                self.send(&ctx, Req::Status { drivers, loud: false });
            }
            let left = STATUS_EVERY.saturating_sub(self.last_status.map_or(Duration::ZERO, |t| t.elapsed()));
            ctx.request_repaint_after(left.max(Duration::from_millis(100)));
        }
        if let Some((_, _, t)) = &self.message {
            let left = Duration::from_secs(8).saturating_sub(t.elapsed());
            if left.is_zero() {
                self.message = None;
            } else {
                ctx.request_repaint_after(left);
            }
        }

        let mut go = None;
        let t = theme::t(ui);
        if let Some(name) = self.selected.clone() {
            egui::Panel::right("svc-details")
                .resizable(true)
                // Russian tab names are wider: the whole tab strip must fit.
                .default_size(if is_ru() { 420.0 } else { size::DETAILS + 24.0 })
                .size_range(280.0..=760.0)
                .frame(egui::Frame::new().fill(t.panel))
                .show(ui, |ui| {
                    if let Some(pid) = self.details(ui, &ctx, &name, icons, elevated) {
                        go = Some(pid);
                    }
                });
        }
        // The right panel only moves the parent's cursor, so the rest is drawn
        // in an explicit rectangle to the left of it.
        let rest = ui.available_rect_before_wrap();
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(rest)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.shrink_clip_rect(rest);
                ui.spacing_mut().item_spacing.y = 0.0;
                self.toolbar(ui, &ctx, elevated);
                if let Some((text, err, _)) = &self.message {
                    message_bar(ui, text, *err);
                }
                ui.spacing_mut().item_spacing.y = 6.0;
                if let Some(e) = self.error.clone()
                    && !self.loaded
                {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new(lf!("Could not read services: {}", "Не удалось прочитать службы: {}", e))
                                .color(t.red),
                        );
                    });
                } else if !self.loaded {
                    ui.centered_and_justified(|ui| ui.label(RichText::new(l("Loading…", "Загрузка…")).color(t.weak)));
                } else if let Some(pid) = self.table(ui, &ctx, icons, elevated) {
                    go = Some(pid);
                }
            },
        );
        self.confirm_modal(&ctx);
        go
    }

    // ───────────────────────────── Toolbar ─────────────────────────────

    fn search_field(&mut self, ui: &mut egui::Ui, width: f32) {
        let t = theme::t(ui);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, size::CONTROL), Sense::hover());
        let focused = ui.ctx().memory(|m| m.has_focus(self.search_id));
        ui.painter().rect(
            rect,
            2.0,
            t.field,
            Stroke::new(1.0, if focused { t.accent } else { t.ctl }),
            egui::StrokeKind::Inside,
        );
        let icon = egui::Rect::from_center_size(rect.left_center() + egui::vec2(14.0, 0.0), egui::vec2(14.0, 14.0));
        glyphs::paint(ui.painter(), icon, Glyph::Search, t.weak);
        let edit_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 27.0, rect.top() + 1.0),
            egui::pos2(rect.right() - 6.0, rect.bottom() - 1.0),
        );
        let r = ui.put(
            edit_rect,
            egui::TextEdit::singleline(&mut self.search)
                .id(self.search_id)
                .frame(egui::Frame::NONE)
                .hint_text(
                    RichText::new(l("Search services", "Поиск служб"))
                        .size(12.0)
                        .color(t.faint),
                )
                .font(egui::FontId::proportional(12.0))
                .align(egui::Align2::LEFT_CENTER)
                .margin(egui::Margin::ZERO),
        );
        if r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.search.clear();
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, elevated: bool) {
        let t = theme::t(ui);
        let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), size::TOOLBAR), Sense::hover());
        ui.painter().rect_filled(bar, 0.0, t.panel);
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, t.line));
        let inner = bar.shrink2(egui::vec2(6.0, 0.0));
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // Narrow (details panel open): short labels and no counter.
                let compact = ui.available_width() < 780.0;
                let width = (ui.available_width() - if compact { 380.0 } else { 560.0 }).clamp(120.0, 240.0);
                self.search_field(ui, width);
                if widgets::tool_button(ui, None, Some(l("Drivers", "Драйверы")), self.drivers, false)
                    .on_hover_text(l("Also show drivers", "Показывать и драйверы"))
                    .clicked()
                {
                    self.drivers = !self.drivers;
                    self.reload(ctx);
                }
                let state_label = match self.state_filter {
                    StateFilter::All if compact => l("All", "Все"),
                    StateFilter::All => l("All states", "Все состояния"),
                    StateFilter::Running => l("Running", "Работают"),
                    StateFilter::Stopped => l("Stopped", "Остановлены"),
                };
                let sb = widgets::tool_button(ui, None, Some(state_label), self.state_filter != StateFilter::All, true);
                egui::Popup::menu(&sb).show(|ui| {
                    for (v, label) in [
                        (StateFilter::All, l("All states", "Все состояния")),
                        (StateFilter::Running, l("Running", "Работают")),
                        (StateFilter::Stopped, l("Stopped", "Остановлены")),
                    ] {
                        ui.selectable_value(&mut self.state_filter, v, label);
                    }
                });
                let level_label = match self.level_filter {
                    None if compact => l("Importance", "Важность"),
                    None => l("Any importance", "Любая важность"),
                    Some(lv) => level_name(lv),
                };
                let lb = widgets::tool_button(ui, None, Some(level_label), self.level_filter.is_some(), true);
                egui::Popup::menu(&lb).show(|ui| {
                    ui.selectable_value(&mut self.level_filter, None, l("Any importance", "Любая важность"));
                    for lv in Level::ALL {
                        ui.horizontal(|ui| {
                            level_dot(ui, lv, false);
                            ui.selectable_value(&mut self.level_filter, Some(lv), level_name(lv));
                        });
                    }
                });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let refresh_label = (!compact).then(|| l("Refresh", "Обновить"));
                    if widgets::tool_button(ui, Some(Glyph::Refresh), refresh_label, false, false)
                        .on_hover_text(l(
                            "Read all services and their settings again",
                            "Заново прочитать все службы и их настройки",
                        ))
                        .clicked()
                    {
                        self.reload(ctx);
                    }
                    let can_undo = elevated && self.busy.is_none() && self.last.is_some();
                    let hint = match &self.last {
                        Some(e) => lf!(
                            "Undo last change: return “{}” to {} (changed {})",
                            "Отменить последнее изменение: вернуть «{}» тип «{}» (изменено {})",
                            if e.display.is_empty() { &e.service } else { &e.display },
                            start_name(e.old),
                            e.time
                        ),
                        None => l("No changes to undo", "Нет изменений для отмены").to_string(),
                    };
                    let r = ui
                        .add_enabled_ui(can_undo, |ui| {
                            let label = if compact {
                                l("Undo", "Отменить")
                            } else {
                                l("Undo last change", "Отменить изменение")
                            };
                            widgets::tool_button(ui, None, Some(label), false, false)
                        })
                        .inner;
                    let r = if !elevated && self.last.is_some() {
                        r.on_disabled_hover_text(format!("{hint}\n{}", admin_hint()))
                    } else {
                        r.on_hover_text(&hint).on_disabled_hover_text(&hint)
                    };
                    if r.clicked() {
                        self.busy = Some((String::new(), Op::Undo));
                        self.send_act(ctx, String::new(), String::new(), Op::Undo);
                    }
                    if self.loading {
                        ui.label(RichText::new(l("Loading…", "Загрузка…")).size(12.0).color(t.weak));
                    }
                    let n = self.view.len();
                    if compact {
                        return;
                    }
                    let label = if n == self.list.len() {
                        count_label(n)
                    } else {
                        lf!("{} of {}", "{} из {}", n, self.list.len())
                    };
                    ui.label(RichText::new(label).size(12.0).color(t.weak));
                });
            },
        );
    }

    fn send_act(&mut self, ctx: &egui::Context, name: String, display: String, op: Op) {
        let w = self.w.get_or_insert_with(|| Worker::spawn(ctx));
        w.act(name, display, op);
    }

    // ───────────────────────────── Table ─────────────────────────────

    fn rebuild(&mut self) {
        let key = ViewKey {
            search: self.search.trim().to_lowercase(),
            sort: self.sort,
            desc: self.desc,
            state: self.state_filter,
            level: self.level_filter,
            data_gen: self.data_gen,
        };
        if self.view_key.as_ref() == Some(&key) {
            return;
        }
        let kb = self.kb.clone();
        let q = key.search.as_str();
        let mut view: Vec<usize> = (0..self.list.len())
            .filter(|&i| {
                let s = &self.list[i];
                let ok_state = match key.state {
                    StateFilter::All => true,
                    StateFilter::Running => s.state.is_active(),
                    StateFilter::Stopped => !s.state.is_active(),
                };
                let entry = kb.as_deref().and_then(|k| k.get(&s.name));
                let lv = entry.map_or(Level::Unknown, |e| e.level);
                let ok_level = key.level.is_none_or(|f| f == lv);
                let ok_search = q.is_empty()
                    || s.display.to_lowercase().contains(q)
                    || s.name.to_lowercase().contains(q)
                    || entry
                        .is_some_and(|e| e.name_en.to_lowercase().contains(q) || e.name_ru.to_lowercase().contains(q))
                    || self.cfg.get(&s.name.to_lowercase()).is_some_and(|c| {
                        c.image.to_lowercase().contains(q) || c.description.to_lowercase().contains(q)
                    })
                    || s.pid.to_string() == q;
                ok_state && ok_level && ok_search
            })
            .collect();
        let list = &self.list;
        let cfg = &self.cfg;
        let level = |i: usize| kb.as_deref().map_or(Level::Unknown, |k| k.level(&list[i].name));
        let conf = |i: usize| cfg.get(&list[i].name.to_lowercase());
        view.sort_by(|&a, &b| {
            let (sa, sb) = (&list[a], &list[b]);
            let o = match key.sort {
                SCol::Display => cmp_ci(&sa.display, &sb.display),
                SCol::Name => cmp_ci(&sa.name, &sb.name),
                SCol::Status => state_rank(sa.state).cmp(&state_rank(sb.state)),
                SCol::Start => conf(a)
                    .map_or(9, |c| c.start.rank())
                    .cmp(&conf(b).map_or(9, |c| c.start.rank())),
                SCol::Account => cmp_ci(
                    &conf(a).map(|c| account_name(&c.account)).unwrap_or_default(),
                    &conf(b).map(|c| account_name(&c.account)).unwrap_or_default(),
                ),
                SCol::Pid => sa.pid.cmp(&sb.pid),
                SCol::Level => level(a).rank().cmp(&level(b).rank()),
            };
            let o = if key.desc { o.reverse() } else { o };
            o.then_with(|| cmp_ci(&sa.display, &sb.display))
        });
        self.view = view;
        self.view_key = Some(key);
    }

    fn table(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, icons: &mut Icons, elevated: bool) -> Option<u32> {
        self.rebuild();
        let mut clicked: Option<String> = None;
        let mut sort_by: Option<SCol> = None;
        let mut menu_act: Option<RowAct> = None;
        // In the first frames the table has no size yet and scrolling does not work: keep the target.
        self.table_frames = self.table_frames.saturating_add(1);
        let target = if self.table_frames > 3 {
            self.scroll_to.take()
        } else {
            self.scroll_to.clone()
        };
        let scroll_row = target.and_then(|n| {
            self.view
                .iter()
                .position(|&i| self.list[i].name.eq_ignore_ascii_case(&n))
        });
        // Not enough room (details panel open): drop Account, Name and PID, in that order.
        let w = ui.available_width();
        let need = |cols: &[SCol]| -> f32 {
            cols.iter()
                .map(|&c| if c == SCol::Display { 140.0 } else { c.width() } + 16.0)
                .sum()
        };
        let mut cols: Vec<SCol> = SCol::ALL.to_vec();
        for drop in [SCol::Account, SCol::Name, SCol::Pid] {
            if need(&cols) <= w {
                break;
            }
            cols.retain(|&c| c != drop);
        }
        let mark = crate::widgets::row_marker(ui);
        crate::widgets::quiet_resize_lines(ui);
        let mut tb = TableBuilder::new(ui)
            .id_salt(("services-table", cols.len()))
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center));
        // The display name initially takes the room left by the other columns (within limits).
        let display_w = (w - need(&cols) + 140.0).clamp(140.0, 320.0);
        for &c in &cols {
            tb = tb.column(if c == SCol::Display {
                Column::initial(display_w).at_least(140.0).clip(true)
            } else {
                Column::initial(c.width()).at_least(40.0).clip(true)
            });
        }
        // An empty filler column on the right takes the free space (as in Processes),
        // so every real column, including the name, can be resized by dragging.
        tb = tb.column(Column::remainder().resizable(false));
        if let Some(r) = scroll_row {
            tb = tb.scroll_to_row(r, Some(Align::Center));
        }
        let (sort, desc) = (self.sort, self.desc);
        tb.header(size::HEADER, |mut h| {
            for (i, &c) in cols.iter().enumerate() {
                h.col(|ui| {
                    let t = theme::t(ui);
                    let inner = ui.max_rect();
                    let outer = inner.expand2(egui::vec2(8.0, 0.0));
                    ui.painter()
                        .vline(outer.right() - 0.5, outer.y_range(), Stroke::new(1.0, t.line));
                    // Leave the edges free: the resize handles live there.
                    let hit = outer.shrink2(egui::vec2(6.0, 0.0));
                    let r = ui.interact(hit, ui.scope_id().with(("svc-hdr", i)), Sense::click());
                    let sorted = sort == c;
                    let color = if sorted || r.hovered() { t.text } else { t.weak };
                    header_label(ui, inner, c, sorted.then_some(desc), color);
                    if r.clicked() {
                        sort_by = Some(c);
                    }
                });
            }
            // Empty filler column.
            h.col(|_| {});
        })
        .body(|body| {
            body.rows(size::ROW, self.view.len(), |mut row| {
                let s = &self.list[self.view[row.index()]];
                let sel = self.selected.as_deref() == Some(s.name.as_str());
                row.set_selected(sel);
                let c = self.cfg.get(&s.name.to_lowercase());
                let level = self.kb.as_deref().map_or(Level::Unknown, |k| k.level(&s.name));
                for &col in cols.iter() {
                    row.col(|ui| {
                        let t = theme::t(ui);
                        // On the selected row all text is `seltext` over the `sel` fill.
                        let fg = |c: Color32| if sel { t.seltext } else { c };
                        match col {
                            SCol::Display => {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                ui.add_space(2.0);
                                if s.is_driver() {
                                    let (r, _) = ui.allocate_exact_size(
                                        egui::vec2(icons_ui::ICON, icons_ui::ICON),
                                        Sense::hover(),
                                    );
                                    glyphs::paint(ui.painter(), r.shrink(1.0), Glyph::Services, fg(t.weak));
                                } else {
                                    icons.show(ui, c.map(|c| c.image.as_str()));
                                }
                                ui.add_space(6.0);
                                plain(ui, &s.display, fg(t.text));
                            }
                            SCol::Name => plain(ui, &s.name, fg(t.weak)),
                            SCol::Status => state_cell(ui, s.state, sel),
                            SCol::Start => match c {
                                Some(c) => {
                                    let color = if c.start == StartType::Disabled { t.weak } else { t.text };
                                    plain(ui, &start_label(c), fg(color));
                                }
                                None => plain(ui, "—", fg(t.faint)),
                            },
                            SCol::Account => match c {
                                Some(c) if !c.account.is_empty() => plain(ui, &account_name(&c.account), fg(t.text)),
                                _ => plain(ui, "—", fg(t.faint)),
                            },
                            SCol::Pid => {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if s.pid == 0 {
                                        mono(ui, "—", fg(t.faint));
                                    } else {
                                        mono(ui, &s.pid.to_string(), fg(t.text));
                                    }
                                });
                            }
                            SCol::Level => badge(ui, level, sel),
                        }
                    });
                }
                row.col(|_| {});
                let resp = row.response();
                mark(&resp, sel);
                if resp.clicked() || resp.secondary_clicked() {
                    clicked = Some(s.name.clone());
                }
                resp.context_menu(|ui| {
                    if let Some(a) = row_menu(ui, s, c, elevated) {
                        menu_act = Some(a);
                    }
                });
            });
        });
        if let Some(c) = sort_by {
            if self.sort == c {
                self.desc = !self.desc;
            } else {
                self.sort = c;
                self.desc = matches!(c, SCol::Pid);
            }
        }
        if let Some(n) = clicked {
            self.select(ctx, &n);
        }
        match menu_act {
            Some(RowAct::Op(name, op)) => self.request(ctx, &name, op),
            Some(RowAct::Go(pid)) => return Some(pid),
            Some(RowAct::Open(p)) => self.open_location(&p),
            Some(RowAct::Copy(s)) => ctx.copy_text(s),
            None => {}
        }
        None
    }

    fn open_location(&mut self, path: &str) {
        if let Err(e) = radon_core::actions::open_location(path) {
            self.message = Some((e, true, Instant::now()));
        }
    }

    // ───────────────────────────── Actions ─────────────────────────────

    /// An action from a button or menu: if it is risky, show the confirmation dialog first.
    fn request(&mut self, ctx: &egui::Context, name: &str, op: Op) {
        let level = self.level(name);
        let running_deps = match op {
            Op::Stop | Op::Restart => svc::active_dependents(name).map(|d| !d.is_empty()).unwrap_or(false),
            _ => false,
        };
        let risky = match op {
            Op::Stop | Op::Restart => level.risky() || running_deps,
            Op::SetStart(StartType::Disabled) => level.risky(),
            _ => false,
        };
        if risky {
            self.confirm = Some(self.make_confirm(name, op));
        } else {
            self.run(ctx, name, op);
        }
    }

    fn make_confirm(&self, name: &str, op: Op) -> Confirm {
        let display = self.status(name).map_or(name.to_string(), |s| s.display.clone());
        let dependents = match op {
            Op::Stop | Op::Restart | Op::SetStart(StartType::Disabled) => svc::active_dependents(name)
                .unwrap_or_default()
                .into_iter()
                .map(|d| d.display)
                .collect(),
            _ => vec![],
        };
        Confirm {
            name: name.to_string(),
            display,
            op,
            level: self.level(name),
            breaks: self.entry(name).map(|e| e.if_disabled().to_vec()).unwrap_or_default(),
            dependents,
        }
    }

    fn run(&mut self, ctx: &egui::Context, name: &str, op: Op) {
        let display = self.status(name).map_or(name.to_string(), |s| s.display.clone());
        self.busy = Some((name.to_string(), op));
        self.send_act(ctx, name.to_string(), display, op);
    }

    fn confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.confirm else { return };
        let mut decision = None;
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(egui::Margin::same(12));
        let m = egui::Modal::new(egui::Id::unique("svc-confirm")).frame(frame).show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.spacing_mut().item_spacing.y = 4.0;
            let t = theme::t(ui);
            let title = match c.op {
                Op::Stop => lf!("Stop “{}”?", "Остановить «{}»?", c.display),
                Op::Restart => lf!("Restart “{}”?", "Перезапустить «{}»?", c.display),
                _ => lf!("Disable “{}”?", "Отключить «{}»?", c.display),
            };
            ui.label(RichText::new(title).font(theme::semibold(13.5)).color(t.text));
            ui.add_space(2.0);
            match c.level {
                Level::Critical => {
                    ui.label(
                        RichText::new(l(
                            "Radon marks this service as critical: without it Windows may not boot, sign in, reach the network or stay protected.",
                            "Radon отмечает эту службу как критическую: без неё Windows может не загрузиться, не пустить в систему, остаться без сети или без защиты.",
                        ))
                        .color(t.red),
                    );
                }
                Level::NotRecommended => {
                    ui.label(
                        RichText::new(l(
                            "Not recommended: Windows keeps working, but noticeable features break.",
                            "Не рекомендуется: Windows продолжит работать, но заметные функции сломаются.",
                        ))
                        .color(t.amber),
                    );
                }
                _ => {}
            }
            if !c.breaks.is_empty() {
                ui.add_space(4.0);
                let head = if matches!(c.op, Op::SetStart(_)) {
                    l("What stops working:", "Что перестанет работать:")
                } else {
                    l("While it is stopped:", "Пока служба остановлена:")
                };
                ui.label(RichText::new(head).size(size::SMALL).color(t.weak));
                for b in &c.breaks {
                    bullet(ui, b, t.text);
                }
            }
            if !c.dependents.is_empty() {
                ui.add_space(4.0);
                let head = if matches!(c.op, Op::SetStart(_)) {
                    l(
                        "These running services depend on it and will fail to start next time:",
                        "От неё зависят эти запущенные службы — в следующий раз они не запустятся:",
                    )
                } else {
                    l(
                        "These running services depend on it and will be stopped too:",
                        "От неё зависят эти запущенные службы — они тоже будут остановлены:",
                    )
                };
                ui.label(RichText::new(head).size(size::SMALL).color(t.amber));
                for d in &c.dependents {
                    bullet(ui, d, t.text);
                }
            }
            if matches!(c.op, Op::SetStart(_)) {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(l(
                        "The previous start type is saved: “Undo last change” on the toolbar returns it.",
                        "Прежний тип запуска сохраняется: кнопка «Отменить изменение» на панели вернёт его.",
                    ))
                    .size(size::SMALL)
                    .color(t.weak),
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let yes = match c.op {
                    Op::Stop => l("Stop", "Остановить"),
                    Op::Restart => l("Restart", "Перезапустить"),
                    _ => l("Disable", "Отключить"),
                };
                if widgets::tool_button(ui, None, Some(yes), false, false).clicked() {
                    decision = Some(true);
                }
                if widgets::tool_button(ui, None, Some(l("Cancel", "Отмена")), false, false).clicked() {
                    decision = Some(false);
                }
            });
        });
        if m.should_close() && decision.is_none() {
            decision = Some(false);
        }
        if let Some(yes) = decision {
            let c = self.confirm.take().unwrap();
            if yes {
                self.run(ctx, &c.name, c.op);
            }
        }
    }

    // ───────────────────────────── Details ─────────────────────────────

    fn details(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        name: &str,
        icons: &mut Icons,
        elevated: bool,
    ) -> Option<u32> {
        let t = theme::t(ui);
        let Some(s) = self.status(name).cloned() else {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new(l("The service was removed.", "Служба удалена.")).color(t.weak));
            });
            return None;
        };
        let c = self.config(name).cloned();
        let entry = self.entry(name).cloned();
        let level = entry.as_ref().map_or(Level::Unknown, |e| e.level);
        let mut go = None;
        let mut nav: Option<String> = None;
        let mut op: Option<Op> = None;

        // Header: 24 px icon, name in semibold, internal name, state and PID in monospace.
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.spacing_mut().item_spacing.x = 9.0;
            if s.is_driver() {
                glyphs::show(ui, Glyph::Services, icons_ui::LARGE, t.weak);
            } else {
                icons.show_sized(ui, c.as_ref().map(|c| c.image.as_str()), icons_ui::LARGE);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add(
                    egui::Label::new(RichText::new(&s.display).font(theme::semibold(13.5)).color(t.text)).truncate(),
                );
                let mut sub = format!("{} · {}", s.name, state_name(s.state));
                if s.pid != 0 {
                    sub += &format!(" · PID {}", s.pid);
                }
                ui.add(egui::Label::new(RichText::new(sub).font(theme::mono(size::SMALL)).color(t.weak)).truncate());
            });
        });
        ui.add_space(8.0);

        // Actions.
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(10, 0))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    let busy = self.busy.is_some();
                    let driver = s.is_driver();
                    let disabled = c.as_ref().is_some_and(|c| c.start == StartType::Disabled);
                    let can = |ok: bool| elevated && !busy && !driver && ok;
                    let hint = |r: egui::Response, ok_hint: &str| -> egui::Response {
                        if !elevated {
                            r.on_disabled_hover_text(admin_hint())
                        } else if driver {
                            r.on_disabled_hover_text(l(
                                "Drivers are not started or stopped from here",
                                "Драйверы отсюда не запускаются и не останавливаются",
                            ))
                        } else {
                            r.on_disabled_hover_text(ok_hint)
                        }
                    };
                    let start_ok = s.state == State::Stopped && !disabled;
                    let r = wrap_button(
                        ui,
                        can(start_ok),
                        Some(Glyph::Play),
                        Some(l("Start", "Запустить")),
                        false,
                    );
                    let why = if disabled {
                        l(
                            "The service is disabled: change the start type first",
                            "Служба отключена: сначала смените тип запуска",
                        )
                    } else {
                        l("The service is already running", "Служба уже работает")
                    };
                    if hint(r, why).clicked() {
                        op = Some(Op::Start);
                    }
                    let stop_ok = matches!(s.state, State::Running | State::Paused) && s.can_stop;
                    let why = if s.state.is_active() {
                        l(
                            "This service does not accept the stop command",
                            "Эта служба не принимает команду остановки",
                        )
                    } else {
                        l("The service is not running", "Служба не запущена")
                    };
                    let r = wrap_button(
                        ui,
                        can(stop_ok),
                        Some(Glyph::Pause),
                        Some(l("Stop", "Остановить")),
                        false,
                    );
                    if hint(r, why).clicked() {
                        op = Some(Op::Stop);
                    }
                    let r = wrap_button(
                        ui,
                        can(stop_ok),
                        Some(Glyph::Refresh),
                        Some(l("Restart", "Перезапустить")),
                        false,
                    );
                    if hint(r, why).clicked() {
                        op = Some(Op::Restart);
                    }
                    let st = wrap_button(ui, can(c.is_some()), None, Some(l("Start type", "Тип запуска")), true);
                    let st = hint(st, l("Settings are not readable", "Настройки недоступны"));
                    egui::Popup::menu(&st).show(|ui| {
                        let cur = c.as_ref().map(|c| c.start);
                        for tpe in StartType::CHANGEABLE {
                            if ui.selectable_label(cur == Some(tpe), start_name(tpe)).clicked() && cur != Some(tpe) {
                                op = Some(Op::SetStart(tpe));
                                ui.close();
                            }
                        }
                    });
                    if let Some(path) = c
                        .as_ref()
                        .map(|c| c.service_dll.clone().unwrap_or_else(|| c.image.clone()))
                        && widgets::tool_button(
                            ui,
                            None,
                            Some(l("Open location", "Открыть расположение")),
                            false,
                            false,
                        )
                        .on_hover_text(&path)
                        .clicked()
                    {
                        self.open_location(&path);
                    }
                    if s.pid != 0
                        && widgets::tool_button(ui, None, Some(l("Go to process", "Перейти к процессу")), false, false)
                            .on_hover_text(lf!("Show PID {} in Processes", "Показать PID {} в «Процессах»", s.pid))
                            .clicked()
                    {
                        go = Some(s.pid);
                    }
                    if let Some((who, what)) = &self.busy
                        && (who.eq_ignore_ascii_case(&s.name) || *what == Op::Undo)
                    {
                        ui.label(RichText::new(busy_text(*what)).size(size::SMALL).color(t.weak));
                    }
                });
            });
        ui.add_space(8.0);
        // Importance: one line above the tabs.
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(10, 0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    badge(ui, level, false);
                });
                ui.add(egui::Label::new(RichText::new(level_meaning(level)).size(size::SMALL).color(t.weak)).wrap());
            });
        ui.add_space(8.0);
        widgets::tabs(
            ui,
            &mut self.tab,
            &[
                (Tab::What, l("What it is", "Что это")),
                (Tab::Disabled, l("If disabled", "Если отключить")),
                (Tab::Deps, l("Dependencies", "Зависимости")),
                (Tab::Files, l("Files", "Файлы")),
                (Tab::Params, l("Parameters", "Параметры")),
            ],
        );
        egui::ScrollArea::vertical()
            .id_salt("svc-details-scroll")
            .auto_shrink(false)
            .show(ui, |ui| {
                egui::Frame::new().inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    match self.tab {
                        Tab::What => self.tab_what(ui, &s, c.as_ref(), entry.as_ref()),
                        Tab::Disabled => self.tab_disabled(ui, &s, entry.as_ref(), &mut nav),
                        Tab::Deps => self.tab_deps(ui, &s, c.as_ref(), &mut nav),
                        Tab::Files => self.tab_files(ui, &s, c.as_ref()),
                        Tab::Params => {
                            if let Some(pid) = tab_params(ui, &s, c.as_ref()) {
                                go = Some(pid);
                            }
                        }
                    }
                });
            });
        if let Some(n) = nav {
            self.navigate(ctx, &n);
        }
        if let Some(o) = op {
            self.request(ctx, &s.name, o);
        }
        go
    }

    fn tab_what(&self, ui: &mut egui::Ui, s: &SvcStatus, c: Option<&SvcConfig>, e: Option<&Entry>) {
        let t = theme::t(ui);
        match e {
            Some(e) => {
                if e.name() != s.display {
                    widgets::field(ui, l("Also known as", "Другое название"), e.name());
                }
                widgets::field(
                    ui,
                    l("In plain words", "Простыми словами"),
                    RichText::new(e.what()).color(t.text),
                );
                if !e.vendor.is_empty() {
                    widgets::field(ui, l("Vendor", "Производитель"), e.vendor.as_str());
                }
            }
            None => {
                ui.label(
                    RichText::new(l(
                        "Radon's knowledge base has nothing on this service yet. Below is what Windows and the file itself say.",
                        "В базе Radon этой службы пока нет. Ниже — что о ней говорят Windows и сам файл.",
                    ))
                    .color(t.weak),
                );
                if let Some((_, files)) = self.files.as_ref().filter(|f| f.0.eq_ignore_ascii_case(&s.name)) {
                    let f = files.last().or(files.first());
                    if let Some(f) = f {
                        let company = f.ver.as_ref().and_then(|v| v.company.clone());
                        widgets::field(
                            ui,
                            l("Publisher", "Издатель"),
                            company.unwrap_or_else(|| "—".into()).as_str(),
                        );
                        widgets::field(ui, l("Signature", "Подпись"), sig_text(&f.sig, t));
                    }
                } else if self.files_pending.is_some() {
                    ui.label(RichText::new(l("Loading…", "Загрузка…")).color(t.weak));
                }
            }
        }
        let desc = c.map(|c| c.description.trim()).filter(|d| !d.is_empty());
        widgets::field(
            ui,
            l("Windows description", "Описание Windows"),
            match desc {
                Some(d) => RichText::new(d).color(t.text),
                None => RichText::new(l("No description", "Описания нет")).color(t.weak),
            },
        );
    }

    fn tab_disabled(&self, ui: &mut egui::Ui, s: &SvcStatus, e: Option<&Entry>, nav: &mut Option<String>) {
        let t = theme::t(ui);
        let Some(e) = e else {
            ui.label(
                RichText::new(l(
                    "Radon has no data about what breaks without this service. Check the publisher and the description on the “What it is” tab before changing it.",
                    "У Radon нет данных о том, что сломается без этой службы. Перед изменением посмотрите издателя и описание на вкладке «Что это».",
                ))
                .color(t.weak),
            );
            self.running_dependents_note(ui, s, nav);
            return;
        };
        let list = e.if_disabled();
        heading(ui, l("What stops working", "Что перестанет работать"), t.weak);
        if list.is_empty() {
            ui.label(RichText::new(l("Nothing noticeable", "Ничего заметного")).color(t.text));
        } else {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                for b in list {
                    bullet(ui, b, t.text);
                }
            });
        }
        let affects: Vec<&String> = e.affects.iter().collect();
        if !affects.is_empty() {
            heading(ui, l("Also affects", "Влияет также на"), t.weak);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                for a in affects {
                    self.service_link(ui, a, nav);
                }
            });
        }
        if !e.note().is_empty() {
            widgets::field(
                ui,
                l("Recommendation", "Рекомендация"),
                RichText::new(e.note()).color(t.text),
            );
        }
        self.running_dependents_note(ui, s, nav);
        if !e.sources.is_empty() {
            heading(ui, l("Sources", "Источники"), t.weak);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for u in &e.sources {
                    ui.hyperlink_to(RichText::new(short_url(u)).size(size::SMALL), u);
                }
            });
        }
    }

    /// Running services that would stop together with this one (from the dependency graph in the settings).
    fn running_dependents_note(&self, ui: &mut egui::Ui, s: &SvcStatus, nav: &mut Option<String>) {
        let deps = self.dependents_all(&s.name);
        let running: Vec<&String> = deps
            .iter()
            .filter(|d| self.status(d).is_some_and(|x| x.state.is_active()))
            .collect();
        if running.is_empty() {
            return;
        }
        let t = theme::t(ui);
        heading(
            ui,
            l(
                "Stopping it also stops these running services:",
                "Её остановка остановит и эти запущенные службы:",
            ),
            t.amber,
        );
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for d in running {
                self.service_link(ui, d, nav);
            }
        });
    }

    /// Direct dependents (from the dependencies field of other services).
    fn dependents_of(&self, name: &str) -> Vec<String> {
        let mut v: Vec<String> = self
            .list
            .iter()
            .filter(|x| {
                self.config(&x.name)
                    .is_some_and(|c| c.deps.iter().any(|d| d.eq_ignore_ascii_case(name)))
            })
            .map(|x| x.name.clone())
            .collect();
        v.sort_by(|a, b| cmp_ci(a, b));
        v
    }

    /// All dependents at any depth.
    fn dependents_all(&self, name: &str) -> Vec<String> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = vec![];
        let mut stack = vec![name.to_string()];
        while let Some(n) = stack.pop() {
            for d in self.dependents_of(&n) {
                if seen.insert(d.to_lowercase()) {
                    out.push(d.clone());
                    stack.push(d);
                }
            }
        }
        out
    }

    fn service_link(&self, ui: &mut egui::Ui, name: &str, nav: &mut Option<String>) {
        let t = theme::t(ui);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            match self.status(name) {
                Some(x) => {
                    state_dot(ui, x.state, false);
                    let r = ui
                        .add(egui::Label::new(RichText::new(&x.display).color(t.accent)).sense(Sense::click()))
                        .on_hover_text(lf!("{} · {}", "{} · {}", x.name, state_name(x.state)));
                    if r.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if r.clicked() {
                        *nav = Some(x.name.clone());
                    }
                }
                None => {
                    ui.add_space(8.0);
                    let text = if self.driver_names.contains(&name.to_lowercase()) {
                        lf!("{} (driver)", "{} (драйвер)", name)
                    } else {
                        lf!("{} (not installed)", "{} (не установлена)", name)
                    };
                    ui.label(RichText::new(text).color(t.weak));
                }
            }
        });
    }

    fn tab_deps(&self, ui: &mut egui::Ui, s: &SvcStatus, c: Option<&SvcConfig>, nav: &mut Option<String>) {
        let t = theme::t(ui);
        heading(ui, l("Depends on", "Зависит от"), t.weak);
        let deps = c.map(|c| c.deps.clone()).unwrap_or_default();
        if deps.is_empty() {
            ui.label(RichText::new(l("Nothing", "Ни от чего")).color(t.text));
        } else {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let mut seen = HashSet::new();
                for d in &deps {
                    self.dep_tree(ui, d, 0, &mut seen, nav, true);
                }
            });
        }
        heading(ui, l("Required by", "От неё зависят"), t.weak);
        let rev = self.dependents_of(&s.name);
        if rev.is_empty() {
            ui.label(RichText::new(l("No services", "Никакие службы")).color(t.text));
        } else {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let mut seen = HashSet::new();
                for d in &rev {
                    self.dep_tree(ui, d, 0, &mut seen, nav, false);
                }
            });
        }
        self.running_dependents_note(ui, s, nav);
    }

    /// Dependency tree: `up` shows what it depends on, otherwise what depends on it.
    fn dep_tree(
        &self,
        ui: &mut egui::Ui,
        name: &str,
        depth: usize,
        seen: &mut HashSet<String>,
        nav: &mut Option<String>,
        up: bool,
    ) {
        let t = theme::t(ui);
        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * size::TREE_STEP);
            if let Some(group) = name.strip_prefix('+') {
                ui.add_space(14.0);
                ui.label(RichText::new(lf!("Group “{}”", "Группа «{}»", group)).color(t.weak));
            } else {
                self.service_link(ui, name, nav);
            }
        });
        if name.starts_with('+') || depth >= 6 || !seen.insert(name.to_lowercase()) {
            return;
        }
        let next: Vec<String> = if up {
            self.config(name).map(|c| c.deps.clone()).unwrap_or_default()
        } else {
            self.dependents_of(name)
        };
        for n in next {
            self.dep_tree(ui, &n, depth + 1, seen, nav, up);
        }
    }

    fn tab_files(&mut self, ui: &mut egui::Ui, s: &SvcStatus, c: Option<&SvcConfig>) {
        let t = theme::t(ui);
        let Some(c) = c else {
            ui.label(RichText::new(l("Settings are not readable", "Настройки недоступны")).color(t.weak));
            return;
        };
        let files = self
            .files
            .as_ref()
            .filter(|f| f.0.eq_ignore_ascii_case(&s.name))
            .map(|f| &f.1);
        let mut open: Option<String> = None;
        let mut props: Option<String> = None;
        let mut copy: Option<String> = None;
        let mut show_file = |ui: &mut egui::Ui, title: &str, path: &str, info: Option<&FileInfo>| {
            let r = widgets::mono_box(ui, title, path);
            r.context_menu(|ui| {
                if ui.button(l("Copy path", "Копировать путь")).clicked() {
                    copy = Some(path.to_string());
                    ui.close();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::tool_button(ui, None, Some(l("Open location", "Открыть расположение")), false, false)
                    .clicked()
                {
                    open = Some(path.to_string());
                }
                if widgets::tool_button(ui, None, Some(l("Properties", "Свойства")), false, false).clicked() {
                    props = Some(path.to_string());
                }
            });
            ui.spacing_mut().item_spacing.y = 0.0;
            widgets::kv_top(ui);
            match info {
                Some(f) if !f.exists => {
                    widgets::kv_row(
                        ui,
                        l("File", "Файл"),
                        RichText::new(l("Not found", "Не найден")).color(t.amber),
                    );
                }
                Some(f) => {
                    let folder = std::path::Path::new(path)
                        .parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    widgets::kv_row(ui, l("Folder", "Папка"), folder);
                    widgets::kv_row(ui, l("Signature", "Подпись"), sig_text(&f.sig, t));
                    let v = f.ver.as_deref();
                    let dash = || "—".to_string();
                    widgets::kv_row(
                        ui,
                        l("Version", "Версия"),
                        v.and_then(|v| v.version.clone()).unwrap_or_else(dash),
                    );
                    widgets::kv_row(
                        ui,
                        l("Company", "Компания"),
                        v.and_then(|v| v.company.clone()).unwrap_or_else(dash),
                    );
                    widgets::kv_row(
                        ui,
                        l("Description", "Описание"),
                        v.and_then(|v| v.description.clone()).unwrap_or_else(dash),
                    );
                }
                None => {
                    widgets::kv_row(
                        ui,
                        l("Signature", "Подпись"),
                        RichText::new(l("Checking…", "Проверяется…")).color(t.weak),
                    );
                }
            }
            widgets::kv_bottom(ui);
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add_space(8.0);
        };
        let exe_title = if s.is_driver() {
            l("Driver file", "Файл драйвера")
        } else {
            l("Executable", "Исполняемый файл")
        };
        show_file(ui, exe_title, &c.image, files.and_then(|f| f.first()));
        if let Some(dll) = &c.service_dll {
            show_file(ui, l("Service DLL", "DLL службы"), dll, files.and_then(|f| f.get(1)));
        }
        let r = widgets::mono_box(ui, l("Command line", "Командная строка"), &c.binary);
        r.context_menu(|ui| {
            if ui
                .button(l("Copy command line", "Копировать командную строку"))
                .clicked()
            {
                copy = Some(c.binary.clone());
                ui.close();
            }
        });
        if let Some(p) = open {
            self.open_location(&p);
        }
        if let Some(p) = props
            && let Err(e) = radon_core::actions::file_properties(&p)
        {
            self.message = Some((e, true, Instant::now()));
        }
        if let Some(s) = copy {
            ui.ctx().copy_text(s);
        }
    }
}

fn tab_params(ui: &mut egui::Ui, s: &SvcStatus, c: Option<&SvcConfig>) -> Option<u32> {
    let t = theme::t(ui);
    let mut go = None;
    ui.spacing_mut().item_spacing.y = 0.0;
    widgets::kv_top(ui);
    widgets::kv_row(ui, l("Name", "Имя"), s.name.as_str());
    widgets::kv_row(ui, l("Display name", "Отображаемое имя"), s.display.as_str());
    widgets::kv_row(ui, l("Status", "Состояние"), state_name(s.state));
    let Some(c) = c else {
        widgets::kv_row(
            ui,
            l("Settings", "Настройки"),
            RichText::new(l("Not readable", "Недоступны")).color(t.weak),
        );
        widgets::kv_bottom(ui);
        return None;
    };
    widgets::kv_row(ui, l("Service type", "Тип службы"), kind_name(c.kind));
    widgets::kv_row(ui, l("Start type", "Тип запуска"), start_name(c.start));
    let trig = if c.triggers.is_empty() {
        "—".to_string()
    } else {
        c.triggers
            .iter()
            .map(|tr| {
                let what = trigger_name(tr.kind);
                if tr.start {
                    lf!("Start: {}", "Запуск: {}", what)
                } else {
                    lf!("Stop: {}", "Остановка: {}", what)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    widgets::kv_row(ui, l("Triggers", "Триггеры"), trig);
    widgets::kv_row(
        ui,
        l("Account", "Учётная запись"),
        if c.account.is_empty() {
            "—".to_string()
        } else {
            account_name(&c.account)
        },
    );
    widgets::kv_row(
        ui,
        l("Load order group", "Группа загрузки"),
        if c.group.is_empty() { "—" } else { c.group.as_str() },
    );
    widgets::kv_row(
        ui,
        l("If it fails to start", "Ошибка запуска"),
        error_control_name(c.error_control),
    );
    let f = &c.failure;
    if f.actions.iter().all(|a| a.0 == FailAction::None) {
        widgets::kv_row(ui, l("On failure", "При сбое"), l("Take no action", "Ничего не делать"));
    } else {
        for (i, (a, delay)) in f.actions.iter().enumerate().take(3) {
            let label = match i {
                0 => l("First failure", "Первый сбой"),
                1 => l("Second failure", "Второй сбой"),
                _ => l("Later failures", "Последующие сбои"),
            };
            widgets::kv_row(ui, label, fail_text(*a, *delay, &f.command));
        }
        if f.reset_secs > 0 {
            widgets::kv_row(
                ui,
                l("Reset failure count", "Сброс счётчика сбоев"),
                lf!("after {}", "через {}", duration(f.reset_secs)),
            );
        }
    }
    if s.pid != 0 {
        // The whole row is a link to the process.
        let top = ui.cursor().top();
        let left = ui.cursor().left();
        let full = ui.available_width();
        widgets::kv_row(
            ui,
            l("Process", "Процесс"),
            RichText::new(lf!("PID {} — go to process", "PID {} — перейти к процессу", s.pid)).color(t.accent),
        );
        let row = egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(left + full, ui.cursor().top()));
        let r = ui.interact(row, ui.scope_id().with("svc-go-process"), Sense::click());
        if r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if r.clicked() {
            go = Some(s.pid);
        }
    }
    widgets::kv_bottom(ui);
    go
}

// ───────────────────────────── Row menu ─────────────────────────────

enum RowAct {
    Op(String, Op),
    Go(u32),
    Open(String),
    Copy(String),
}

fn row_menu(ui: &mut egui::Ui, s: &SvcStatus, c: Option<&SvcConfig>, elevated: bool) -> Option<RowAct> {
    let mut act = None;
    let admin = elevated && !s.is_driver();
    let disabled = c.is_some_and(|c| c.start == StartType::Disabled);
    let stop_ok = matches!(s.state, State::Running | State::Paused) && s.can_stop;
    if ui
        .add_enabled(
            admin && s.state == State::Stopped && !disabled,
            egui::Button::new(l("Start", "Запустить")),
        )
        .clicked()
    {
        act = Some(RowAct::Op(s.name.clone(), Op::Start));
        ui.close();
    }
    if ui
        .add_enabled(admin && stop_ok, egui::Button::new(l("Stop", "Остановить")))
        .clicked()
    {
        act = Some(RowAct::Op(s.name.clone(), Op::Stop));
        ui.close();
    }
    if ui
        .add_enabled(admin && stop_ok, egui::Button::new(l("Restart", "Перезапустить")))
        .clicked()
    {
        act = Some(RowAct::Op(s.name.clone(), Op::Restart));
        ui.close();
    }
    ui.add_enabled_ui(admin && c.is_some(), |ui| {
        ui.menu_button(l("Start type", "Тип запуска"), |ui| {
            let cur = c.map(|c| c.start);
            for tpe in StartType::CHANGEABLE {
                if ui.selectable_label(cur == Some(tpe), start_name(tpe)).clicked() && cur != Some(tpe) {
                    act = Some(RowAct::Op(s.name.clone(), Op::SetStart(tpe)));
                    ui.close();
                }
            }
        });
    });
    if !elevated {
        ui.label(RichText::new(admin_hint()).size(11.0).weak());
    }
    ui.separator();
    if let Some(c) = c
        && ui.button(l("Open location", "Открыть расположение")).clicked()
    {
        act = Some(RowAct::Open(c.service_dll.clone().unwrap_or_else(|| c.image.clone())));
        ui.close();
    }
    if ui
        .add_enabled(s.pid != 0, egui::Button::new(l("Go to process", "Перейти к процессу")))
        .clicked()
    {
        act = Some(RowAct::Go(s.pid));
        ui.close();
    }
    if ui.button(l("Copy name", "Копировать имя")).clicked() {
        act = Some(RowAct::Copy(s.name.clone()));
        ui.close();
    }
    act
}

// ───────────────────────────── Small widgets ─────────────────────────────

/// An action button that moves to a new line if it does not fit.
/// (`add_enabled_ui` creates a child ui where wrapping does not work, so we wrap by hand.)
fn wrap_button(
    ui: &mut egui::Ui,
    enabled: bool,
    glyph: Option<Glyph>,
    text: Option<&str>,
    dropdown: bool,
) -> egui::Response {
    let tw = text.map_or(0.0, |t| {
        ui.painter()
            .layout_no_wrap(t.to_string(), egui::FontId::proportional(12.0), Color32::WHITE)
            .size()
            .x
    });
    // Same arithmetic as `widgets::tool_button`: 8 px padding, 14 px icon + 5, arrow 4 + 10.
    let w = 16.0 + tw + if glyph.is_some() { 19.0 } else { 0.0 } + if dropdown { 14.0 } else { 0.0 };
    if ui.available_size_before_wrap().x < w && ui.cursor().left() > ui.max_rect().left() + 1.0 {
        ui.end_row();
    }
    ui.add_enabled_ui(enabled, |ui| widgets::tool_button(ui, glyph, text, false, dropdown))
        .inner
}

fn plain(ui: &mut egui::Ui, s: &str, color: Color32) {
    ui.add(
        egui::Label::new(RichText::new(s).color(color))
            .selectable(false)
            .truncate(),
    );
}

/// Monospace number (PID) without selection.
fn mono(ui: &mut egui::Ui, s: &str, color: Color32) {
    ui.add(egui::Label::new(RichText::new(s).font(theme::mono(size::MONO)).color(color)).selectable(false));
}

/// Caption above a list in the details panel (like the key of `widgets::field`).
fn heading(ui: &mut egui::Ui, text: &str, color: Color32) {
    ui.label(RichText::new(text).size(size::SMALL).color(color));
    ui.add_space(-4.0);
}

fn bullet(ui: &mut egui::Ui, text: &str, color: Color32) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(RichText::new("•").color(theme::t(ui).weak));
        ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
    });
}

fn message_bar(ui: &mut egui::Ui, text: &str, err: bool) {
    let t = theme::t(ui);
    let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, t.panel);
    ui.painter()
        .hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, t.line));
    let color = if err { t.red } else { t.text };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), egui::FontId::proportional(12.0), color);
    ui.painter().with_clip_rect(bar).galley(
        egui::pos2(bar.left() + 12.0, bar.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
}

/// Importance colours. Green and yellow are used only for the dot; the text stays neutral.
fn level_color(ui: &egui::Ui, lv: Level) -> Color32 {
    let t = theme::t(ui);
    let dark = ui.visuals().dark_mode;
    match lv {
        Level::Critical => t.red,
        Level::NotRecommended => t.amber,
        Level::Situational => {
            if dark {
                Color32::from_rgb(0xD4, 0xC0, 0x4A)
            } else {
                Color32::from_rgb(0x9A, 0x86, 0x00)
            }
        }
        Level::Safe => {
            if dark {
                Color32::from_rgb(0x4C, 0xB7, 0x82)
            } else {
                Color32::from_rgb(0x2E, 0x7D, 0x32)
            }
        }
        Level::Unknown => t.faint,
    }
}

/// A status dot: filled, or a ring for "nothing" (stopped, not in the database).
/// On the selected row it is drawn in `seltext`, so it stays readable over the `sel` fill.
fn dot(ui: &mut egui::Ui, color: Color32, ring: bool, sel: bool) {
    let t = theme::t(ui);
    let color = if sel { t.seltext } else { color };
    let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), Sense::hover());
    if ring {
        ui.painter().circle_stroke(r.center(), 3.5, Stroke::new(1.0, color));
    } else {
        ui.painter().circle_filled(r.center(), 3.5, color);
    }
}

fn level_dot(ui: &mut egui::Ui, lv: Level, sel: bool) {
    let color = level_color(ui, lv);
    dot(ui, color, lv == Level::Unknown, sel);
}

/// Importance mark: coloured dot and a neutral name.
fn badge(ui: &mut egui::Ui, lv: Level, sel: bool) {
    ui.spacing_mut().item_spacing.x = 6.0;
    level_dot(ui, lv, sel);
    let t = theme::t(ui);
    let color = if sel {
        t.seltext
    } else if lv == Level::Unknown {
        t.weak
    } else {
        t.text
    };
    plain(ui, level_name(lv), color);
}

fn state_dot(ui: &mut egui::Ui, st: State, sel: bool) {
    let t = theme::t(ui);
    let color = match st {
        State::Running => level_color(ui, Level::Safe),
        State::Stopped | State::Unknown => t.faint,
        _ => t.amber,
    };
    dot(ui, color, matches!(st, State::Stopped | State::Unknown), sel);
}

fn state_cell(ui: &mut egui::Ui, st: State, sel: bool) {
    let t = theme::t(ui);
    ui.spacing_mut().item_spacing.x = 6.0;
    state_dot(ui, st, sel);
    let color = match st {
        _ if sel => t.seltext,
        State::Running => t.text,
        State::Stopped | State::Unknown => t.weak,
        _ => t.amber,
    };
    plain(ui, state_name(st), color);
}

/// Header caption: 11.5 px; the sorted column gets a triangle.
fn header_label(ui: &mut egui::Ui, inner: egui::Rect, c: SCol, sort_desc: Option<bool>, color: Color32) {
    let p = ui.painter();
    let galley = p.layout_no_wrap(c.title().to_string(), egui::FontId::proportional(size::SMALL), color);
    let tri = if sort_desc.is_some() { 12.0 } else { 0.0 };
    let w = galley.size().x + tri;
    let x = if c == SCol::Pid {
        inner.right() - w
    } else {
        inner.left()
    };
    let y = inner.center().y - galley.size().y / 2.0;
    p.galley(egui::pos2(x, y), galley.clone(), color);
    if let Some(desc) = sort_desc {
        let r = egui::Rect::from_center_size(
            egui::pos2(x + galley.size().x + 7.0, inner.center().y),
            egui::vec2(12.0, 12.0),
        );
        glyphs::paint(p, r, if desc { Glyph::SortDown } else { Glyph::SortUp }, color);
    }
}

// ───────────────────────────── Texts ─────────────────────────────

fn cmp_ci(a: &str, b: &str) -> std::cmp::Ordering {
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
}

fn state_rank(s: State) -> u8 {
    match s {
        State::Running => 0,
        State::Starting | State::Stopping | State::Continuing | State::Pausing => 1,
        State::Paused => 2,
        State::Stopped => 3,
        State::Unknown => 4,
    }
}

fn state_name(s: State) -> &'static str {
    match s {
        State::Running => l("Running", "Выполняется"),
        State::Stopped => l("Stopped", "Остановлена"),
        State::Starting => l("Starting…", "Запускается…"),
        State::Stopping => l("Stopping…", "Останавливается…"),
        State::Continuing => l("Resuming…", "Возобновляется…"),
        State::Pausing => l("Pausing…", "Приостанавливается…"),
        State::Paused => l("Paused", "Приостановлена"),
        State::Unknown => "—",
    }
}

fn start_name(t: StartType) -> &'static str {
    match t {
        StartType::Boot => l("Boot", "При загрузке"),
        StartType::System => l("System", "Системная"),
        StartType::Auto => l("Automatic", "Автоматически"),
        StartType::Delayed => l("Automatic (delayed)", "Автоматически (отложенный запуск)"),
        StartType::Manual => l("Manual", "Вручную"),
        StartType::Disabled => l("Disabled", "Отключена"),
    }
}

/// Short form for the table: "Automatic (delayed, trigger)".
fn start_label(c: &SvcConfig) -> String {
    let trig = !c.triggers.is_empty() && matches!(c.start, StartType::Auto | StartType::Delayed | StartType::Manual);
    let (base, delayed) = match c.start {
        StartType::Auto => (l("Automatic", "Авто"), false),
        StartType::Delayed => (l("Automatic", "Авто"), true),
        other => (start_name(other), false),
    };
    match (delayed, trig) {
        (false, false) => base.to_string(),
        (true, false) => format!("{base} ({})", l("delayed", "отложенный")),
        (false, true) => format!("{base} ({})", l("trigger", "по триггеру")),
        (true, true) => format!(
            "{base} ({}, {})",
            l("delayed", "отложенный"),
            l("trigger", "по триггеру")
        ),
    }
}

fn account_name(a: &str) -> String {
    let low = a.to_lowercase();
    match low.as_str() {
        "localsystem" | ".\\localsystem" | "nt authority\\system" => l("Local System", "Локальная система").into(),
        "nt authority\\localservice" | "nt authority\\local service" => l("Local Service", "Локальная служба").into(),
        "nt authority\\networkservice" | "nt authority\\network service" => {
            l("Network Service", "Сетевая служба").into()
        }
        _ => a.to_string(),
    }
}

fn kind_name(k: u32) -> &'static str {
    use svc::kind;
    if k & kind::KERNEL_DRIVER != 0 {
        l("Kernel driver", "Драйвер ядра")
    } else if k & kind::FS_DRIVER != 0 {
        l("File system driver", "Драйвер файловой системы")
    } else if k & kind::USER_SERVICE != 0 {
        l("Per-user service", "Служба пользователя")
    } else if k & kind::SHARE_PROCESS != 0 {
        l("Shared process (svchost)", "Общий процесс (svchost)")
    } else if k & kind::OWN_PROCESS != 0 {
        l("Own process", "Свой процесс")
    } else {
        "—"
    }
}

fn trigger_name(k: TriggerKind) -> String {
    match k {
        TriggerKind::DeviceArrival => l("a device is connected", "подключение устройства").into(),
        TriggerKind::IpAddress => l(
            "network address appears or goes away",
            "появление или потеря сетевого адреса",
        )
        .into(),
        TriggerKind::DomainJoin => l("joining or leaving a domain", "вход в домен или выход из него").into(),
        TriggerKind::FirewallPort => l(
            "a firewall port opens or closes",
            "открытие или закрытие порта брандмауэра",
        )
        .into(),
        TriggerKind::GroupPolicy => l("Group Policy changes", "изменение групповой политики").into(),
        TriggerKind::NetworkEndpoint => l(
            "a network request (RPC, named pipe)",
            "сетевой запрос (RPC, именованный канал)",
        )
        .into(),
        TriggerKind::Custom => l("a system event", "системное событие").into(),
        TriggerKind::Other(n) => lf!("other ({})", "другое ({})", n),
    }
}

fn error_control_name(v: u32) -> &'static str {
    match v {
        0 => l("Ignore", "Пропустить"),
        1 => l("Log and continue", "Записать в журнал и продолжить"),
        2 => l(
            "Severe: retry with last good settings",
            "Серьёзная: повтор с последними удачными настройками",
        ),
        3 => l(
            "Critical: boot fails without it",
            "Критическая: без неё загрузка не продолжится",
        ),
        _ => "—",
    }
}

fn duration(secs: u32) -> String {
    if secs >= 86400 && secs.is_multiple_of(86400) {
        lf!("{} d", "{} дн.", secs / 86400)
    } else if secs >= 3600 && secs.is_multiple_of(3600) {
        lf!("{} h", "{} ч", secs / 3600)
    } else if secs >= 60 && secs.is_multiple_of(60) {
        lf!("{} min", "{} мин", secs / 60)
    } else {
        lf!("{} s", "{} с", secs)
    }
}

fn fail_text(a: FailAction, delay_ms: u32, cmd: &str) -> String {
    let after = duration(delay_ms / 1000);
    match a {
        FailAction::None => l("Take no action", "Ничего не делать").into(),
        FailAction::Restart => lf!("Restart the service after {}", "Перезапустить службу через {}", after),
        FailAction::Reboot => lf!(
            "Restart the computer after {}",
            "Перезагрузить компьютер через {}",
            after
        ),
        FailAction::RunCommand if cmd.is_empty() => l("Run a program", "Запустить программу").into(),
        FailAction::RunCommand => lf!("Run: {}", "Запустить: {}", cmd),
    }
}

fn sig_text(s: &SigInfo, t: &theme::Tokens) -> RichText {
    match &s.status {
        SigStatus::Valid => {
            let who = s.signer.clone().unwrap_or_default();
            let how = if s.catalog {
                l(" (Windows catalog)", " (каталог Windows)")
            } else {
                ""
            };
            RichText::new(lf!("Valid · {}{}", "Действительна · {}{}", who, how)).color(t.text)
        }
        SigStatus::Unsigned => RichText::new(l("Not signed", "Нет подписи")).color(t.amber),
        SigStatus::Invalid(e) => RichText::new(lf!("Invalid: {}", "Недействительна: {}", e)).color(t.red),
        SigStatus::NoAccess => RichText::new(l("Cannot read the file", "Файл не читается")).color(t.weak),
    }
}

fn level_name(lv: Level) -> &'static str {
    match lv {
        Level::Critical => l("Critical", "Критическая"),
        Level::NotRecommended => l("Not recommended", "Не рекомендуется"),
        Level::Situational => l("Situational", "По ситуации"),
        Level::Safe => l("Safe to disable", "Можно отключить"),
        Level::Unknown => l("Not in database", "Нет в базе"),
    }
}

fn level_meaning(lv: Level) -> &'static str {
    match lv {
        Level::Critical => l(
            "Disabling it breaks boot, sign-in, networking or security. Do not disable.",
            "Отключение ломает загрузку, вход, сеть или безопасность. Отключать нельзя.",
        ),
        Level::NotRecommended => l(
            "Windows keeps working, but noticeable features break.",
            "Windows работает, но ломаются заметные функции.",
        ),
        Level::Situational => l(
            "Can be disabled if you don't use this feature.",
            "Можно отключить, если эта функция не нужна.",
        ),
        Level::Safe => l(
            "Telemetry, legacy or demo service: safe to disable.",
            "Телеметрия, устаревшая или демонстрационная служба: можно отключить.",
        ),
        Level::Unknown => l(
            "Third-party or unknown service. Shown: the Windows description and the publisher.",
            "Сторонняя или неизвестная служба. Показаны описание из Windows и издатель.",
        ),
    }
}

fn busy_text(op: Op) -> &'static str {
    match op {
        Op::Start => l("Starting…", "Запуск…"),
        Op::Stop => l("Stopping…", "Остановка…"),
        Op::Restart => l("Restarting…", "Перезапуск…"),
        Op::SetStart(_) => l("Changing…", "Изменение…"),
        Op::Undo => l("Undoing…", "Отмена…"),
    }
}

fn admin_hint() -> &'static str {
    l(
        "Needs administrator rights: use “Restart as administrator” in the status bar",
        "Нужны права администратора: нажмите «Перезапустить от администратора» в строке состояния",
    )
}

/// "312 services" / "312 служб".
fn count_label(n: usize) -> String {
    count_in(n, is_ru())
}

fn count_in(n: usize, ru: bool) -> String {
    if !ru {
        return if n == 1 {
            "1 service".into()
        } else {
            format!("{n} services")
        };
    }
    let word = match (n % 10, n % 100) {
        (1, x) if x != 11 => "служба",
        (2..=4, x) if !(12..=14).contains(&x) => "службы",
        _ => "служб",
    };
    format!("{n} {word}")
}

fn short_url(u: &str) -> String {
    let s = u.trim_start_matches("https://").trim_start_matches("www.");
    if s.chars().count() > 52 {
        format!("{}…", s.chars().take(51).collect::<String>())
    } else {
        s.to_string()
    }
}

/// Core's English messages in the UI language.
fn core_text(e: &str) -> String {
    if !is_ru() {
        return e.to_string();
    }
    if let Some(rest) = e.strip_prefix("Restarted, but these dependent services did not start: ") {
        return format!("Перезапущена, но эти зависимые службы не запустились: {rest}");
    }
    if let Some(rest) = e.strip_prefix("Restored, but the action log was not written: ") {
        return format!("Возвращено, но журнал действий не записан: {rest}");
    }
    match e {
        "The service stopped right after starting" => "Служба остановилась сразу после запуска".into(),
        "The service did not respond in 30 seconds" => "Служба не ответила за 30 секунд".into(),
        "Nothing to undo" => "Нечего отменять".into(),
        "Boot and system start types are not changed here" => {
            "Типы запуска «При загрузке» и «Системная» здесь не меняются".into()
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn russian_plural() {
        // Without switching the global language: tests run in parallel.
        assert_eq!(count_in(1, true), "1 служба");
        assert_eq!(count_in(3, true), "3 службы");
        assert_eq!(count_in(11, true), "11 служб");
        assert_eq!(count_in(312, true), "312 служб");
        assert_eq!(count_in(322, true), "322 службы");
        assert_eq!(count_in(1, false), "1 service");
    }
}
