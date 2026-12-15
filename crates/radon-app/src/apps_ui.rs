//! Раздел «Приложения»: программы с видимым окном и деревья их процессов.
//!
//! Окна перечисляет фоновый поток ядра (`radon_core::apps`), один проход на каждый новый
//! снимок сборщика и только пока раздел на экране. Числа берутся из того же снимка,
//! что и в «Процессах»: отдельного сбора нет.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Layout, RichText, Sense, text::LayoutJob};
use egui_extras::{Column, TableBuilder};
use radon_core::actions;
use radon_core::apps::{self, AppList, AppWindow, AppsWorker};
use radon_core::collector::{Proc, Snapshot};

use crate::glyphs::{self, Glyph};
use crate::i18n::l;
use crate::icons_ui::{self, Icons};
use crate::lf;
use crate::procs::{Key, display_name};
use crate::theme::{self, size};
use crate::{fmt, widgets};

/// Что раздел просит сделать у приложения.
pub enum AppsAction {
    /// Открыть процесс в разделе «Процессы»
    GoToProcess(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ACol {
    Name,
    Title,
    Status,
    Cpu,
    Gpu,
    Memory,
    Disk,
}

impl ACol {
    const ALL: [ACol; 7] = [
        ACol::Name,
        ACol::Title,
        ACol::Status,
        ACol::Cpu,
        ACol::Gpu,
        ACol::Memory,
        ACol::Disk,
    ];

    fn title(self) -> &'static str {
        match self {
            ACol::Name => l("Name", "Имя"),
            ACol::Title => l("Window title", "Заголовок окна"),
            ACol::Status => l("Status", "Состояние"),
            ACol::Cpu => l("CPU", "ЦП"),
            ACol::Gpu => l("GPU", "ГП"),
            ACol::Memory => l("Memory", "Память"),
            ACol::Disk => l("Disk", "Диск"),
        }
    }

    fn hint(self) -> Option<&'static str> {
        match self {
            ACol::Cpu | ACol::Gpu | ACol::Disk => Some(l(
                "Sum over the app and its child processes",
                "Сумма по приложению и его дочерним процессам",
            )),
            ACol::Memory => Some(l(
                "Private working set of the app and its child processes",
                "Частный рабочий набор приложения и его дочерних процессов",
            )),
            _ => None,
        }
    }

    fn width(self) -> f32 {
        match self {
            ACol::Name | ACol::Title => 0.0,
            ACol::Status => 112.0,
            ACol::Cpu => 60.0,
            ACol::Gpu => 56.0,
            ACol::Memory => 88.0,
            ACol::Disk => 80.0,
        }
    }

    fn numeric(self) -> bool {
        matches!(self, ACol::Cpu | ACol::Gpu | ACol::Memory | ACol::Disk)
    }

    fn default_desc(self) -> bool {
        matches!(self, ACol::Cpu | ACol::Gpu | ACol::Memory | ACol::Disk | ACol::Status)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Status {
    Running,
    Suspended,
    NotResponding,
}

impl Status {
    fn text(self) -> &'static str {
        match self {
            Status::Running => l("Running", "Выполняется"),
            Status::Suspended => l("Suspended", "Приостановлен"),
            Status::NotResponding => l("Not responding", "Не отвечает"),
        }
    }

    fn color(self, t: &theme::Tokens) -> egui::Color32 {
        match self {
            Status::Running => t.weak,
            Status::Suspended => t.amber,
            Status::NotResponding => t.red,
        }
    }
}

/// Приложение: процесс с окнами и его дерево процессов на текущем снимке.
struct App {
    /// Ключ главного процесса
    key: Key,
    name: String,
    exe: String,
    path: Option<String>,
    windows: Vec<AppWindow>,
    /// (индекс в snap.procs, глубина) в порядке обхода; главный процесс первым
    tree: Vec<(usize, u16)>,
    status: Status,
    cpu: f32,
    gpu: f32,
    mem: u64,
    disk: u64,
    threads: u64,
}

#[derive(Clone, Copy)]
enum Row {
    App(usize),
    Proc { app: usize, idx: usize, depth: u16 },
}

/// Выбранная строка: строка приложения или строка процесса в развёрнутом дереве.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowId {
    App(Key),
    Proc(Key, Key),
}

impl RowId {
    fn app(self) -> Key {
        match self {
            RowId::App(k) | RowId::Proc(k, _) => k,
        }
    }
}

#[derive(PartialEq, Clone)]
struct ViewKey {
    seq: u64,
    list: u64,
    search: String,
    sort: ACol,
    desc: bool,
    expanded: u64,
}

enum Act {
    Select(RowId),
    Toggle(Key),
    Sort(ACol),
    /// Переключиться на приложение (на конкретное окно, если указан номер)
    SwitchTo(Key, Option<usize>),
    EndTask(Key),
    KillTree(Key),
    GoTo(u32),
    Step(i32),
}

struct Confirm {
    name: String,
    /// Сначала дочерние, потом родители
    keys: Vec<Key>,
    critical: bool,
}

/// Нажатия, которые общий обработчик клавиш окна забирает себе: ловим их по состоянию «нажата».
#[derive(Default, Clone, Copy, PartialEq)]
struct Keys {
    find: bool,
    del: bool,
    up: bool,
    down: bool,
    enter: bool,
    esc: bool,
}

pub struct AppsPage {
    worker: Option<AppsWorker>,
    list: Arc<AppList>,
    list_ver: u64,
    requested_seq: u64,
    apps: Vec<App>,
    rows: Vec<Row>,
    key: Option<ViewKey>,
    search: String,
    search_id: egui::Id,
    sort: ACol,
    desc: bool,
    expanded: HashSet<Key>,
    expanded_ver: u64,
    selected: Option<RowId>,
    scroll_to: Option<usize>,
    confirm: Option<Confirm>,
    error: Option<(String, Instant)>,
    keys: Keys,
    /// Режим снимка: выбрать и развернуть приложение по имени exe
    shot_select: Option<String>,
}

impl AppsPage {
    /// Ничего не запускает: поток перечисления окон появится при первом показе раздела.
    pub fn new(_ctx: &egui::Context) -> Self {
        Self {
            worker: None,
            list: Arc::new(AppList::default()),
            list_ver: 0,
            requested_seq: 0,
            apps: Vec::new(),
            rows: Vec::new(),
            key: None,
            search: String::new(),
            search_id: egui::Id::unique("apps-search"),
            sort: ACol::Memory,
            desc: true,
            expanded: HashSet::new(),
            expanded_ver: 0,
            selected: None,
            scroll_to: None,
            confirm: None,
            error: None,
            keys: Keys::default(),
            shot_select: crate::shot::Shot::enabled()
                .then(|| std::env::var("RADON_SHOT_SELECT").ok())
                .flatten()
                .filter(|s| !s.is_empty()),
        }
    }

    /// Id поля поиска: пока оно в фокусе, общие горячие клавиши окна не срабатывают.
    pub fn search_id(&self) -> egui::Id {
        self.search_id
    }

    pub fn show(&mut self, ui: &mut egui::Ui, snap: &Snapshot, icons: &mut Icons) -> Option<AppsAction> {
        let ctx = ui.ctx().clone();
        let worker = self.worker.get_or_insert_with(|| {
            let c = ctx.clone();
            AppsWorker::spawn(Arc::new(move || c.request_repaint()))
        });
        // Один проход по окнам на каждый новый снимок: тот же интервал, что у сборщика.
        let refresh = self.requested_seq != snap.seq;
        self.requested_seq = snap.seq;
        if let Some(l) = worker.fetch(refresh, Duration::from_millis(15)) {
            self.list = l;
            self.list_ver += 1;
        }
        self.rebuild(snap);
        self.shot_setup();

        let mut acts = Vec::new();
        // В режиме снимка окно может оказаться в фокусе: случайные нажатия не должны трогать чужие окна.
        if self.confirm.is_none() && !crate::shot::Shot::enabled() {
            self.keyboard(&ctx, &mut acts);
        }

        let t = theme::t(ui);
        let sel_app = self
            .selected
            .and_then(|s| self.apps.iter().position(|a| a.key == s.app()));
        if let Some(i) = sel_app {
            egui::Panel::right("apps-details")
                .resizable(true)
                .default_size(size::DETAILS)
                .size_range(280.0..=760.0)
                .frame(egui::Frame::new().fill(t.panel))
                .show(ui, |ui| details(ui, snap, &self.apps[i], icons, &mut acts));
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        self.toolbar(ui);
        ui.spacing_mut().item_spacing.y = 6.0;
        if self.list_ver == 0 || snap.seq == 0 {
            ui.centered_and_justified(|ui| ui.spinner());
        } else if self.rows.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(if self.search.trim().is_empty() {
                        l("No programs with windows", "Нет программ с окнами")
                    } else {
                        l("Nothing found", "Ничего не найдено")
                    })
                    .color(t.weak),
                );
            });
        } else {
            self.table(ui, snap, icons, &mut acts);
        }

        let out = self.apply(acts, snap);
        self.modal(&ctx, snap);
        out
    }

    /// Пересчитывает приложения и строки только когда что-то поменялось.
    fn rebuild(&mut self, snap: &Snapshot) {
        let key = ViewKey {
            seq: snap.seq,
            list: self.list_ver,
            search: self.search.clone(),
            sort: self.sort,
            desc: self.desc,
            expanded: self.expanded_ver,
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.apps = build_apps(snap, &self.list);
        let q = self.search.trim().to_lowercase();
        let mut order: Vec<usize> = (0..self.apps.len())
            .filter(|&i| matches(&self.apps[i], snap, &q))
            .collect();
        let (sort, desc) = (self.sort, self.desc);
        order.sort_by(|&a, &b| {
            let (x, y) = (&self.apps[a], &self.apps[b]);
            let o = compare(x, y, sort);
            let o = if desc { o.reverse() } else { o };
            o.then(x.key.0.cmp(&y.key.0))
        });
        self.rows.clear();
        for i in order {
            let a = &self.apps[i];
            self.rows.push(Row::App(i));
            if a.tree.len() > 1 && self.expanded.contains(&a.key) {
                self.rows.extend(a.tree.iter().map(|&(idx, d)| Row::Proc {
                    app: i,
                    idx,
                    depth: d + 1,
                }));
            }
        }
        // Приложение закрылось — снимаем выбор, панель подробностей скрывается.
        if self.list_ver > 0
            && let Some(s) = self.selected
            && !self.apps.iter().any(|a| a.key == s.app())
        {
            self.selected = None;
        }
        self.key = Some(key);
    }

    fn row_id(&self, snap: &Snapshot, r: Row) -> RowId {
        match r {
            Row::App(i) => RowId::App(self.apps[i].key),
            Row::Proc { app, idx, .. } => RowId::Proc(self.apps[app].key, snap.procs[idx].key()),
        }
    }

    fn shot_setup(&mut self) {
        let Some(name) = &self.shot_select else { return };
        if self.apps.is_empty() {
            return;
        }
        let name = name.to_lowercase();
        if let Some(a) = self
            .apps
            .iter()
            .filter(|a| a.exe.to_lowercase() == name || a.name.to_lowercase().contains(&name))
            .max_by_key(|a| a.mem)
        {
            self.selected = Some(RowId::App(a.key));
            self.expanded.insert(a.key);
            self.expanded_ver += 1;
        }
        self.shot_select = None;
    }

    fn keyboard(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let now = ctx.input(|i| {
            let plain = !i.modifiers.any();
            Keys {
                find: i.modifiers.command && i.key_down(egui::Key::F),
                del: plain && i.key_down(egui::Key::Delete),
                up: plain && i.key_down(egui::Key::ArrowUp),
                down: plain && i.key_down(egui::Key::ArrowDown),
                enter: plain && i.key_down(egui::Key::Enter),
                esc: i.key_down(egui::Key::Escape),
            }
        });
        let prev = std::mem::replace(&mut self.keys, now);
        let typing = ctx.memory(|m| m.has_focus(self.search_id));
        if now.find && !prev.find {
            ctx.memory_mut(|m| m.request_focus(self.search_id));
        }
        if now.esc && !prev.esc {
            if typing {
                self.search.clear();
                ctx.memory_mut(|m| m.surrender_focus(self.search_id));
            } else {
                self.selected = None;
            }
        }
        if typing {
            return;
        }
        let app = self.selected.map(|s| s.app());
        if now.del
            && !prev.del
            && let Some(k) = app
        {
            acts.push(Act::EndTask(k));
        }
        if now.enter
            && !prev.enter
            && let Some(k) = app
        {
            acts.push(Act::SwitchTo(k, None));
        }
        if now.up && !prev.up {
            acts.push(Act::Step(-1));
        }
        if now.down && !prev.down {
            acts.push(Act::Step(1));
        }
    }

    fn search_field(&mut self, ui: &mut egui::Ui, width: f32) {
        let t = theme::t(ui);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, size::CONTROL), Sense::hover());
        let focused = ui.ctx().memory(|m| m.has_focus(self.search_id));
        ui.painter().rect(
            rect,
            3.0,
            t.field,
            egui::Stroke::new(1.0, if focused { t.accent } else { t.line }),
            egui::StrokeKind::Inside,
        );
        let icon = egui::Rect::from_center_size(rect.left_center() + egui::vec2(16.0, 0.0), egui::vec2(16.0, 16.0));
        glyphs::paint(ui.painter(), icon, Glyph::Search, t.weak);
        let kbd = ui
            .painter()
            .layout_no_wrap("Ctrl+F".into(), egui::FontId::proportional(11.0), t.faint);
        let kbd_w = kbd.size().x;
        if self.search.is_empty() {
            ui.painter().galley(
                egui::pos2(rect.right() - 8.0 - kbd_w, rect.center().y - kbd.size().y / 2.0),
                kbd,
                t.faint,
            );
        }
        let edit_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 30.0, rect.top() + 1.0),
            egui::pos2(rect.right() - 12.0 - kbd_w, rect.bottom() - 1.0),
        );
        let hint = if width < 230.0 {
            l("Search", "Поиск")
        } else {
            l("Search: name, title or PID", "Поиск: имя, заголовок или PID")
        };
        ui.put(
            edit_rect,
            egui::TextEdit::singleline(&mut self.search)
                .id(self.search_id)
                .frame(egui::Frame::NONE)
                .hint_text(RichText::new(hint).color(t.weak))
                .align(egui::Align2::LEFT_CENTER)
                .margin(egui::Margin::ZERO),
        );
        // `put` ставит курсор за полем ввода, а не за рамкой: следующий элемент — после рамки.
        let gap = rect.right() - ui.cursor().left();
        if gap > 0.0 {
            ui.add_space(gap);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let t = theme::t(ui);
        let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), size::TOOLBAR), Sense::hover());
        ui.painter().rect_filled(bar, 0.0, t.panel);
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, egui::Stroke::new(1.0, t.line));
        let inner = bar.shrink2(egui::vec2(8.0, 0.0));
        let n = self.apps.len();
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                let width = (ui.available_width() - 330.0).clamp(140.0, 264.0);
                self.search_field(ui, width);
                ui.add_space(6.0);
                if self.list_ver > 0 {
                    ui.label(
                        RichText::new(lf!("Apps: {}", "Приложений: {}", n))
                            .size(12.0)
                            .color(t.weak),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some((msg, at)) = &self.error {
                        if at.elapsed() < Duration::from_secs(6) {
                            ui.add(
                                egui::Label::new(RichText::new(msg.as_str()).size(12.0).color(t.red))
                                    .truncate()
                                    .selectable(false),
                            );
                            ui.ctx().request_repaint_after(Duration::from_secs(6));
                        } else {
                            self.error = None;
                        }
                    }
                });
            },
        );
    }

    fn table(&mut self, ui: &mut egui::Ui, snap: &Snapshot, icons: &mut Icons, acts: &mut Vec<Act>) {
        // В узкой таблице (открыта панель подробностей) заголовок окна не помещается:
        // он есть в подробностях, а столбец прячем, чтобы числа не наезжали на панель.
        let cols: Vec<ACol> = ACol::ALL
            .into_iter()
            .filter(|&c| c != ACol::Title || ui.available_width() >= 760.0)
            .collect();
        let mut tb = TableBuilder::new(ui)
            .id_salt("apps")
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center));
        for &c in &cols {
            tb = tb.column(match c {
                // Имя и заголовок делят свободное место поровну и пересчитываются под окно каждый кадр:
                // с открытой панелью подробностей таблица должна уместиться в ~660 px.
                ACol::Name => Column::remainder().at_least(150.0).clip(true).resizable(false),
                ACol::Title => Column::remainder().at_least(90.0).clip(true).resizable(false),
                _ => Column::initial(c.width()).at_least(40.0).clip(true),
            });
        }
        if let Some(r) = self.scroll_to.take() {
            tb = tb.scroll_to_row(r, None);
        }
        let lead = Leaders::of(&self.apps);
        let (sort, desc) = (self.sort, self.desc);
        let apps = &self.apps;
        let rows = &self.rows;
        let expanded = &self.expanded;
        let selected = self.selected;
        let ncols = cols.len();
        tb.header(size::HEADER, |mut h| {
            for (i, &c) in cols.iter().enumerate() {
                h.col(|ui| {
                    let t = theme::t(ui);
                    let inner = ui.max_rect();
                    let outer = inner.expand2(egui::vec2(8.0, 0.0));
                    if i + 1 < ncols {
                        ui.painter()
                            .vline(outer.right() - 0.5, outer.y_range(), egui::Stroke::new(1.0, t.line));
                    }
                    let hit = outer.shrink2(egui::vec2(6.0, 0.0));
                    let mut r = ui.interact(hit, ui.scope_id().with(("apps-hdr", i)), Sense::click());
                    let sorted = sort == c;
                    let color = if sorted || r.hovered() { t.text } else { t.weak };
                    header_label(ui, inner, c, sorted.then_some(desc), color);
                    if let Some(hint) = c.hint() {
                        r = r.on_hover_text(hint);
                    }
                    if r.clicked() {
                        acts.push(Act::Sort(c));
                    }
                });
            }
        })
        .body(|body| {
            body.rows(size::ROW, rows.len(), |mut row| {
                let r = rows[row.index()];
                let (id, app) = match r {
                    Row::App(i) => (RowId::App(apps[i].key), &apps[i]),
                    Row::Proc { app, idx, .. } => (RowId::Proc(apps[app].key, snap.procs[idx].key()), &apps[app]),
                };
                let sel = selected == Some(id);
                row.set_selected(sel);
                for &c in &cols {
                    row.col(|ui| {
                        if sel && c == ACol::Name {
                            // Полоса 2 px акцентного цвета у выбранной строки.
                            let outer = ui.max_rect().expand2(egui::vec2(8.0, 0.0));
                            let stripe =
                                egui::Rect::from_min_size(outer.left_top(), egui::vec2(2.0, outer.height() + 1.0));
                            ui.painter()
                                .with_clip_rect(ui.clip_rect().expand2(egui::vec2(8.0, 1.0)))
                                .rect_filled(stripe, 0.0, theme::t(ui).accent);
                        }
                        match r {
                            Row::App(_) => app_cell(ui, c, app, sel, &lead, snap, expanded, icons, acts),
                            Row::Proc { idx, depth, .. } => {
                                proc_cell(ui, c, &snap.procs[idx], depth, sel, &lead, snap.mem_total, icons)
                            }
                        }
                    });
                }
                let resp = row.response();
                if resp.clicked() || resp.secondary_clicked() {
                    acts.push(Act::Select(id));
                }
                match r {
                    Row::App(_) => {
                        if resp.double_clicked() {
                            acts.push(Act::SwitchTo(app.key, None));
                        }
                        resp.context_menu(|ui| app_menu(ui, app, acts));
                    }
                    Row::Proc { idx, .. } => {
                        let p = &snap.procs[idx];
                        if resp.double_clicked() {
                            acts.push(Act::GoTo(p.raw.pid));
                        }
                        resp.context_menu(|ui| {
                            ui.label(RichText::new(format!("{} · PID {}", display_name(p), p.raw.pid)).weak());
                            ui.separator();
                            if ui.button(l("Go to process", "Перейти к процессу")).clicked() {
                                acts.push(Act::GoTo(p.raw.pid));
                                ui.close();
                            }
                        });
                    }
                }
            });
        });
    }

    fn app_by_key(&self, k: Key) -> Option<&App> {
        self.apps.iter().find(|a| a.key == k)
    }

    fn fail(&mut self, what: &str, e: String) {
        self.error = Some((format!("{what}: {}", crate::i18n::core(&e)), Instant::now()));
    }

    fn apply(&mut self, acts: Vec<Act>, snap: &Snapshot) -> Option<AppsAction> {
        let mut out = None;
        for a in acts {
            match a {
                Act::Select(id) => self.selected = Some(id),
                Act::Toggle(k) => {
                    if !self.expanded.remove(&k) {
                        self.expanded.insert(k);
                    }
                    self.expanded_ver += 1;
                }
                Act::Sort(c) => {
                    if self.sort == c {
                        self.desc = !self.desc;
                    } else {
                        self.sort = c;
                        self.desc = c.default_desc();
                    }
                }
                Act::SwitchTo(k, w) => {
                    let Some(app) = self.app_by_key(k) else { continue };
                    let Some(win) = app.windows.get(w.unwrap_or(0)).cloned() else {
                        continue;
                    };
                    if let Err(e) = apps::switch_to(&win) {
                        self.fail(l("Could not switch", "Не удалось переключиться"), e);
                    }
                }
                Act::EndTask(k) => {
                    let Some(app) = self.app_by_key(k) else { continue };
                    let errors: Vec<String> = app.windows.iter().filter_map(|w| apps::close(w).err()).collect();
                    if let Some(e) = errors.into_iter().next() {
                        self.fail(l("Could not end the task", "Не удалось снять задачу"), e);
                    }
                }
                Act::KillTree(k) => {
                    let Some(app) = self.app_by_key(k) else { continue };
                    // Обход дерева идёт от корня, завершаем в обратном порядке: сначала дочерние.
                    let procs: Vec<&Proc> = app.tree.iter().map(|&(i, _)| &snap.procs[i]).collect();
                    self.confirm = Some(Confirm {
                        name: app.name.clone(),
                        keys: procs.iter().rev().map(|p| p.key()).collect(),
                        critical: procs
                            .iter()
                            .any(|p| actions::is_critical(&p.raw.name) || p.raw.pid <= 4),
                    });
                }
                Act::GoTo(pid) => out = Some(AppsAction::GoToProcess(pid)),
                Act::Step(d) => {
                    let n = self.rows.len();
                    if n == 0 {
                        continue;
                    }
                    let cur = self
                        .selected
                        .and_then(|s| (0..n).find(|&i| self.row_id(snap, self.rows[i]) == s));
                    let next = match cur {
                        Some(i) if d < 0 => i.saturating_sub(1),
                        Some(i) => (i + 1).min(n - 1),
                        None => 0,
                    };
                    self.selected = Some(self.row_id(snap, self.rows[next]));
                    self.scroll_to = Some(next);
                }
            }
        }
        out
    }

    fn modal(&mut self, ctx: &egui::Context, snap: &Snapshot) {
        let Some(c) = &self.confirm else { return };
        let mut decision = None;
        let m = egui::Modal::new(egui::Id::unique("apps-confirm")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.label(
                RichText::new(lf!(
                    "End “{}” and all its child processes ({})?",
                    "Завершить «{}» и все дочерние процессы ({})?",
                    c.name,
                    c.keys.len()
                ))
                .strong(),
            );
            ui.add_space(6.0);
            if c.critical {
                ui.label(
                    RichText::new(l(
                        "This is a critical Windows process. Ending it causes a blue screen and a restart; unsaved work will be lost.",
                        "Это критический процесс Windows. Его завершение вызовет синий экран и перезагрузку, несохранённые данные пропадут.",
                    ))
                    .color(theme::bad(ui)),
                );
            } else {
                ui.label(l(
                    "Unsaved work in this program will be lost. To close it politely, use “End task”.",
                    "Несохранённые данные в этой программе будут потеряны. Чтобы закрыть её вежливо, выберите «Снять задачу».",
                ));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button(l("End", "Завершить")).clicked() {
                    decision = Some(true);
                }
                if ui.button(l("Cancel", "Отмена")).clicked() {
                    decision = Some(false);
                }
            });
        });
        if m.should_close() && decision.is_none() {
            decision = Some(false);
        }
        let Some(yes) = decision else { return };
        let c = self.confirm.take().unwrap();
        if !yes {
            return;
        }
        let mut errors = vec![];
        for k in c.keys {
            // PID мог смениться хозяином, пока открыт вопрос: завершаем только тот же процесс.
            if !snap.get(k.0).is_some_and(|p| p.key() == k) {
                continue;
            }
            if let Err(e) = actions::kill(k.0) {
                errors.push(format!("PID {}: {}", k.0, crate::i18n::core(&e)));
            }
        }
        if !errors.is_empty() {
            self.error = Some((
                lf!("Could not end: {}", "Не удалось завершить: {}", errors.join("; ")),
                Instant::now(),
            ));
        }
    }
}

// ───────────────────────────── Данные ─────────────────────────────

fn build_apps(snap: &Snapshot, list: &AppList) -> Vec<App> {
    let mut kids: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, p) in snap.procs.iter().enumerate() {
        if let Some(par) = snap.parent_of(&p.raw)
            && let Some(&pi) = snap.index.get(&par.raw.pid)
        {
            kids.entry(pi).or_default().push(i);
        }
    }
    // Программа, запущенная из другой программы, — отдельное приложение, а не её часть.
    let roots: HashSet<u32> = list.apps.iter().map(|a| a.pid).collect();
    let mut out = Vec::with_capacity(list.apps.len());
    for a in &list.apps {
        let Some(&ri) = snap.index.get(&a.pid) else { continue };
        let root = &snap.procs[ri];
        // Всё, что запущено с рабочего стола, — дети оболочки; у неё берём только свои процессы.
        let shell = a.pid == list.shell_pid;
        let mut tree = Vec::new();
        let mut stack = vec![(ri, 0u16)];
        while let Some((i, d)) = stack.pop() {
            tree.push((i, d));
            if tree.len() > 4096 {
                break;
            }
            if let Some(k) = kids.get(&i) {
                let mut k: Vec<usize> = k
                    .iter()
                    .copied()
                    .filter(|&c| {
                        let cp = &snap.procs[c];
                        !roots.contains(&cp.raw.pid) && (!shell || cp.raw.name.eq_ignore_ascii_case(&root.raw.name))
                    })
                    .collect();
                k.sort_by(|x, y| {
                    snap.procs[*y]
                        .raw
                        .private_ws
                        .cmp(&snap.procs[*x].raw.private_ws)
                        .then(snap.procs[*x].raw.pid.cmp(&snap.procs[*y].raw.pid))
                });
                stack.extend(k.into_iter().rev().map(|c| (c, d + 1)));
            }
        }
        let (mut cpu, mut gpu, mut mem, mut disk, mut threads) = (0.0f32, 0.0f32, 0u64, 0u64, 0u64);
        for &(i, _) in &tree {
            let p = &snap.procs[i];
            cpu += p.cpu;
            gpu += p.gpu;
            mem += p.raw.private_ws;
            disk += p.io_rate;
            threads += p.raw.threads as u64;
        }
        let status = if root.raw.suspended {
            Status::Suspended
        } else if a.windows.iter().any(|w| w.hung) {
            Status::NotResponding
        } else {
            Status::Running
        };
        let name = root
            .info
            .description()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| root.raw.name.clone());
        out.push(App {
            key: root.key(),
            name,
            exe: root.raw.name.clone(),
            path: root.info.path.clone(),
            windows: a.windows.clone(),
            tree,
            status,
            cpu: cpu.min(100.0),
            gpu: gpu.min(100.0),
            mem,
            disk,
            threads,
        });
    }
    out
}

fn matches(a: &App, snap: &Snapshot, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    a.name.to_lowercase().contains(q)
        || a.exe.to_lowercase().contains(q)
        || a.windows.iter().any(|w| w.title.to_lowercase().contains(q))
        || a.tree.iter().any(|&(i, _)| {
            let p = &snap.procs[i];
            p.raw.pid.to_string() == q || (i != a.tree[0].0 && p.raw.name.to_lowercase().contains(q))
        })
}

fn compare(a: &App, b: &App, c: ACol) -> std::cmp::Ordering {
    let title = |x: &App| x.windows.first().map(|w| w.title.to_lowercase()).unwrap_or_default();
    match c {
        ACol::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        ACol::Title => title(a).cmp(&title(b)),
        ACol::Status => a.status.cmp(&b.status),
        ACol::Cpu => a.cpu.total_cmp(&b.cpu),
        ACol::Gpu => a.gpu.total_cmp(&b.gpu),
        ACol::Memory => a.mem.cmp(&b.mem),
        ACol::Disk => a.disk.cmp(&b.disk),
    }
}

// ───────────────────────────── Таблица ─────────────────────────────

/// Лидеры столбцов среди приложений: полоса нагрузки считается от самого большого значения
/// (с нижней границей, чтобы мелочь не рисовала полные полосы) — как в «Процессах».
struct Leaders {
    cpu: f32,
    gpu: f32,
    mem: f32,
    disk: f32,
}

const MB: f32 = 1024.0 * 1024.0;

impl Leaders {
    fn of(apps: &[App]) -> Self {
        let mut l = Leaders {
            cpu: 10.0,
            gpu: 10.0,
            mem: 256.0 * MB,
            disk: MB,
        };
        for a in apps {
            l.cpu = l.cpu.max(a.cpu);
            l.gpu = l.gpu.max(a.gpu);
            l.mem = l.mem.max(a.mem as f32);
            l.disk = l.disk.max(a.disk as f32);
        }
        l
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Zero,
    Normal,
    High,
    Critical,
}

fn level(v: f32, high: f32, critical: f32, zero: f32) -> Level {
    if v < zero {
        Level::Zero
    } else if v >= critical {
        Level::Critical
    } else if v >= high {
        Level::High
    } else {
        Level::Normal
    }
}

/// Число справа и полоса нагрузки 2 px у нижнего края ячейки (как `procs::number`).
fn number(ui: &mut egui::Ui, text: String, frac: f32, lv: Level, sel: bool) {
    let t = theme::t(ui);
    let inner = ui.max_rect();
    let color = match lv {
        Level::Zero if sel => t.weak,
        Level::Zero => t.faint,
        Level::Critical => t.red,
        _ => t.text,
    };
    let font = match lv {
        Level::High | Level::Critical => theme::semibold(13.0),
        _ => egui::FontId::proportional(13.0),
    };
    if lv != Level::Zero {
        let w = (inner.width() * frac.clamp(0.0, 1.0)).max(2.0);
        let bar_color = match lv {
            _ if sel => t.weak,
            Level::Critical => t.red,
            Level::High => t.text,
            _ => t.load,
        };
        let bar = egui::Rect::from_min_max(
            egui::pos2(inner.right() - w, inner.bottom() - 2.0),
            inner.right_bottom(),
        );
        ui.painter().rect_filled(bar, 0.0, bar_color);
    }
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.add(egui::Label::new(RichText::new(text).font(font).color(color)).selectable(false));
    });
}

/// Четыре числовых столбца: одинаково для строки приложения и строки процесса.
#[allow(clippy::too_many_arguments)]
fn numbers(
    ui: &mut egui::Ui,
    c: ACol,
    cpu: f32,
    gpu: f32,
    mem: u64,
    disk: u64,
    lead: &Leaders,
    mem_total: u64,
    sel: bool,
) {
    match c {
        ACol::Cpu => number(ui, fmt::pct(cpu), cpu / lead.cpu, level(cpu, 50.0, 85.0, 0.05), sel),
        ACol::Gpu => number(ui, fmt::pct(gpu), gpu / lead.gpu, level(gpu, 50.0, 85.0, 0.05), sel),
        ACol::Memory => {
            let v = mem as f32;
            let total = mem_total.max(1) as f32;
            number(
                ui,
                fmt::bytes(mem),
                v / lead.mem,
                level(v / total, 0.10, 0.25, 0.0),
                sel,
            )
        }
        ACol::Disk => {
            let v = disk as f32;
            number(
                ui,
                fmt::rate(disk),
                v / lead.disk,
                level(v, 50.0 * MB, 200.0 * MB, 0.05 * MB),
                sel,
            )
        }
        _ => {}
    }
}

/// Подпись заголовка: 12 px, у отсортированного — треугольник.
fn header_label(ui: &mut egui::Ui, inner: egui::Rect, c: ACol, sort_desc: Option<bool>, color: egui::Color32) {
    let p = ui.painter();
    let galley = p.layout_no_wrap(c.title().to_string(), egui::FontId::proportional(12.0), color);
    let tri = if sort_desc.is_some() { 12.0 } else { 0.0 };
    let w = galley.size().x + tri;
    let x = if c.numeric() { inner.right() - w } else { inner.left() };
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

/// Текст одной строкой с приглушённым хвостом, обрезается многоточием.
fn text_with_tail(
    ui: &mut egui::Ui,
    text: &str,
    color: egui::Color32,
    tail: Option<String>,
    tail_color: egui::Color32,
) {
    let font = egui::FontId::proportional(13.0);
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: font.clone(),
            color,
            ..Default::default()
        },
    );
    if let Some(tail) = tail {
        job.append(
            &tail,
            0.0,
            egui::TextFormat {
                font_id: font,
                color: tail_color,
                ..Default::default()
            },
        );
    }
    ui.add(egui::Label::new(job).selectable(false).truncate());
}

/// Имя с иконкой и приглушённым PID справа (как в «Процессах»).
fn name_cell(ui: &mut egui::Ui, icons: &mut Icons, path: Option<&str>, pid: u32, add: impl FnOnce(&mut egui::Ui)) {
    let t = theme::t(ui);
    icons.show(ui, path);
    ui.add_space(6.0);
    let pid_g = ui
        .painter()
        .layout_no_wrap(pid.to_string(), egui::FontId::proportional(12.0), t.weak);
    let name_w = (ui.available_width() - pid_g.size().x - 8.0).max(20.0);
    ui.allocate_ui_with_layout(
        egui::vec2(name_w, size::ROW),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_max_width(name_w);
            add(ui);
        },
    );
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.add(egui::Label::new(RichText::new(pid.to_string()).size(12.0).color(t.weak)).selectable(false));
    });
}

#[allow(clippy::too_many_arguments)]
fn app_cell(
    ui: &mut egui::Ui,
    c: ACol,
    a: &App,
    sel: bool,
    lead: &Leaders,
    snap: &Snapshot,
    expanded: &HashSet<Key>,
    icons: &mut Icons,
    acts: &mut Vec<Act>,
) {
    let t = theme::t(ui);
    match c {
        ACol::Name => {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(-2.0);
            if a.tree.len() > 1 {
                let open = expanded.contains(&a.key);
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), Sense::click());
                let g = if open { Glyph::ChevronDown } else { Glyph::ChevronRight };
                glyphs::paint(ui.painter(), rect, g, if resp.hovered() { t.text } else { t.weak });
                let resp = resp.on_hover_text(if open {
                    l("Hide the processes", "Скрыть процессы")
                } else {
                    l("Show the processes", "Показать процессы")
                });
                if resp.clicked() {
                    acts.push(Act::Toggle(a.key));
                }
            } else {
                ui.add_space(16.0);
            }
            ui.add_space(2.0);
            let n = a.tree.len();
            name_cell(ui, icons, a.path.as_deref(), a.key.0, |ui| {
                text_with_tail(ui, &a.name, t.text, (n > 1).then(|| format!(" ({n})")), t.weak);
            });
        }
        ACol::Title => {
            let first = a.windows.first().map(|w| w.title.as_str()).unwrap_or("—");
            let more = a.windows.len().saturating_sub(1);
            text_with_tail(ui, first, t.text, (more > 0).then(|| format!("  +{more}")), t.weak);
        }
        ACol::Status => {
            ui.add(
                egui::Label::new(RichText::new(a.status.text()).color(a.status.color(t)))
                    .selectable(false)
                    .truncate(),
            );
        }
        _ => numbers(ui, c, a.cpu, a.gpu, a.mem, a.disk, lead, snap.mem_total, sel),
    }
}

#[allow(clippy::too_many_arguments)]
fn proc_cell(
    ui: &mut egui::Ui,
    c: ACol,
    p: &Proc,
    depth: u16,
    sel: bool,
    lead: &Leaders,
    mem_total: u64,
    icons: &mut Icons,
) {
    let t = theme::t(ui);
    match c {
        ACol::Name => {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(depth as f32 * size::TREE_STEP - 2.0 + 16.0 + 2.0);
            name_cell(ui, icons, p.info.path.as_deref(), p.raw.pid, |ui| {
                text_with_tail(ui, display_name(p), t.text, None, t.weak);
            });
        }
        ACol::Title => {}
        ACol::Status => {
            let s = if p.raw.suspended {
                Status::Suspended
            } else {
                Status::Running
            };
            ui.add(
                egui::Label::new(RichText::new(s.text()).color(s.color(t)))
                    .selectable(false)
                    .truncate(),
            );
        }
        _ => numbers(ui, c, p.cpu, p.gpu, p.raw.private_ws, p.io_rate, lead, mem_total, sel),
    }
}

fn app_menu(ui: &mut egui::Ui, a: &App, acts: &mut Vec<Act>) {
    ui.label(RichText::new(format!("{} · PID {}", a.name, a.key.0)).weak());
    ui.separator();
    if ui.button(l("Switch to", "Переключиться")).clicked() {
        acts.push(Act::SwitchTo(a.key, None));
        ui.close();
    }
    if ui.button(l("End task", "Снять задачу")).clicked() {
        acts.push(Act::EndTask(a.key));
        ui.close();
    }
    if ui.button(l("End process tree", "Завершить дерево процессов")).clicked() {
        acts.push(Act::KillTree(a.key));
        ui.close();
    }
    ui.separator();
    if ui.button(l("Go to process", "Перейти к процессу")).clicked() {
        acts.push(Act::GoTo(a.key.0));
        ui.close();
    }
}

// ───────────────────────────── Подробности ─────────────────────────────

fn details(ui: &mut egui::Ui, snap: &Snapshot, a: &App, icons: &mut Icons, acts: &mut Vec<Act>) {
    let t = theme::t(ui);
    // Заголовок: иконка 32 px, имя полужирным, PID и состояние.
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.x = 10.0;
        icons.show_sized(ui, a.path.as_deref(), icons_ui::LARGE);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add(egui::Label::new(RichText::new(&a.name).font(theme::semibold(15.0)).color(t.text)).truncate());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.label(
                    RichText::new(format!("{} · PID {} · ", a.exe, a.key.0))
                        .size(12.0)
                        .color(t.weak),
                );
                ui.label(RichText::new(a.status.text()).size(12.0).color(a.status.color(t)));
            });
        });
    });
    ui.add_space(10.0);
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(12, 0))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                if widgets::tool_button(ui, None, Some(l("Switch to", "Переключиться")), false, false)
                    .on_hover_text(l(
                        "Bring the window to the front (Enter, double-click)",
                        "Вывести окно на передний план (Enter, двойной щелчок)",
                    ))
                    .clicked()
                {
                    acts.push(Act::SwitchTo(a.key, None));
                }
                if widgets::tool_button(ui, None, Some(l("End task", "Снять задачу")), false, false)
                    .on_hover_text(l(
                        "Ask the program to close its windows; it may offer to save your work (Del)",
                        "Попросить программу закрыть окна; она может предложить сохранить данные (Del)",
                    ))
                    .clicked()
                {
                    acts.push(Act::EndTask(a.key));
                }
                if widgets::tool_button(ui, None, Some(l("End process tree", "Завершить дерево")), false, false)
                    .on_hover_text(l(
                        "End the app and its child processes immediately (asks first)",
                        "Сразу завершить приложение и его дочерние процессы (с подтверждением)",
                    ))
                    .clicked()
                {
                    acts.push(Act::KillTree(a.key));
                }
                if widgets::tool_button(ui, None, Some(l("Go to process", "К процессу")), false, false)
                    .on_hover_text(l("Open in the Processes section", "Открыть в разделе «Процессы»"))
                    .clicked()
                {
                    acts.push(Act::GoTo(a.key.0));
                }
            });
        });
    ui.add_space(8.0);
    let r = ui.available_rect_before_wrap();
    ui.painter()
        .hline(r.x_range(), r.top() - 0.5, egui::Stroke::new(1.0, t.line));

    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            let small = |s: String| RichText::new(s).size(12.0).color(t.weak);

            ui.label(small(lf!("Windows ({})", "Окна ({})", a.windows.len())));
            ui.add_space(-6.0);
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                widgets::kv_top(ui);
                for (i, w) in a.windows.iter().enumerate() {
                    window_row(ui, w, || acts.push(Act::SwitchTo(a.key, Some(i))));
                }
            });

            ui.label(small(l("Whole process tree", "Всё дерево процессов").into()));
            ui.add_space(-6.0);
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                widgets::kv_top(ui);
                widgets::kv_row(ui, l("Processes", "Процессов"), a.tree.len().to_string());
                widgets::kv_row(ui, l("CPU", "ЦП"), fmt::pct(a.cpu));
                widgets::kv_row(ui, l("GPU", "ГП"), fmt::pct(a.gpu));
                widgets::kv_row(ui, l("Memory", "Память"), fmt::bytes(a.mem));
                widgets::kv_row(ui, l("Disk", "Диск"), fmt::rate(a.disk));
                widgets::kv_row(ui, l("Threads", "Потоков"), fmt::num(a.threads));
            });

            ui.label(small(l("Processes", "Процессы").into()));
            ui.add_space(-6.0);
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for &(i, d) in &a.tree {
                    let p = &snap.procs[i];
                    ui.horizontal(|ui| {
                        ui.set_min_height(24.0);
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add_space(d as f32 * size::TREE_STEP);
                        icons.show(ui, p.info.path.as_deref());
                        let r = ui
                            .add(
                                egui::Label::new(RichText::new(display_name(p)).color(t.accent))
                                    .truncate()
                                    .sense(Sense::click()),
                            )
                            .on_hover_text(l("Open in the Processes section", "Открыть в разделе «Процессы»"));
                        if r.clicked() {
                            acts.push(Act::GoTo(p.raw.pid));
                        }
                        ui.label(RichText::new(p.raw.pid.to_string()).size(12.0).color(t.weak));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(fmt::bytes(p.raw.private_ws)).size(12.0).color(t.weak));
                        });
                    });
                }
            });

            if let Some(path) = &a.path {
                widgets::field(ui, l("Path", "Путь"), path.as_str());
            }
        });
    });
}

/// Строка окна: заголовок (щелчок — переключиться на это окно) и его состояние.
fn window_row(ui: &mut egui::Ui, w: &AppWindow, mut on_click: impl FnMut()) {
    let t = theme::t(ui);
    let left = ui.cursor().left();
    let full = ui.available_width();
    let r = ui
        .horizontal(|ui| {
            ui.set_min_height(26.0);
            ui.spacing_mut().item_spacing.x = 8.0;
            let state = if w.hung {
                Some((l("Not responding", "Не отвечает"), t.red))
            } else if w.minimized {
                Some((l("Minimized", "Свёрнуто"), t.weak))
            } else {
                None
            };
            let state_w = state.map_or(0.0, |(s, _)| {
                ui.painter()
                    .layout_no_wrap(s.to_string(), egui::FontId::proportional(12.0), t.weak)
                    .size()
                    .x
                    + 8.0
            });
            let title_w = (ui.available_width() - state_w).max(40.0);
            ui.allocate_ui_with_layout(egui::vec2(title_w, 26.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_max_width(title_w);
                let r = ui
                    .add(
                        egui::Label::new(RichText::new(&w.title).color(t.text))
                            .truncate()
                            .sense(Sense::click()),
                    )
                    .on_hover_text(l("Switch to this window", "Переключиться на это окно"));
                if r.clicked() {
                    on_click();
                }
            });
            if let Some((s, c)) = state {
                ui.label(RichText::new(s).size(12.0).color(c));
            }
        })
        .response;
    ui.painter()
        .hline(left..=left + full, r.rect.bottom() + 0.5, egui::Stroke::new(1.0, t.sep));
}

#[cfg(test)]
mod tests {
    use super::*;
    use radon_core::collector::Collector;

    /// Свой `cmd /c start /min /wait notepad` (окна свёрнуты и без перехвата фокуса):
    /// блокнот — отдельное приложение, а не часть дерева cmd; затем «Завершить дерево» для cmd
    /// и «Снять задачу» для блокнота (с `RADON_TEST_SWITCH=1` ещё и «Переключиться»). Открывает
    /// окна на рабочем столе, поэтому только вручную: `cargo test -p radon-app -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn own_cmd_and_notepad() {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x10;
        let mut cmd = std::process::Command::new("cmd.exe")
            .raw_arg("/c start /min /wait notepad.exe")
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .expect("start cmd");
        let cmd_pid = cmd.id();
        let col = Collector::spawn(Duration::from_millis(300), Arc::new(|| {}));
        let mut found = None;
        for _ in 0..40 {
            let snap = col.rx.recv_timeout(Duration::from_secs(2)).expect("snapshot");
            let list = apps::enumerate();
            let apps = build_apps(&snap, &list);
            let cmd_app = apps.iter().find(|a| a.key.0 == cmd_pid);
            let note = apps.iter().find(|a| {
                a.exe.eq_ignore_ascii_case("notepad.exe") && snap.get(a.key.0).is_some_and(|p| p.raw.ppid == cmd_pid)
            });
            if let (Some(c), Some(n)) = (cmd_app, note) {
                let names: Vec<String> = c.tree.iter().map(|&(i, _)| snap.procs[i].raw.name.clone()).collect();
                println!(
                    "cmd {cmd_pid}: {} window(s) {:?}, tree {names:?}",
                    c.windows.len(),
                    c.windows[0].title
                );
                println!("notepad {}: {:?}, tree {}", n.key.0, n.windows[0].title, n.tree.len());
                assert!(!names.iter().any(|x| x.eq_ignore_ascii_case("notepad.exe")));
                let kill: Vec<Key> = c.tree.iter().rev().map(|&(i, _)| snap.procs[i].key()).collect();
                found = Some((kill, n.windows.clone(), n.key.0));
                break;
            }
        }
        let (kill, note_windows, note_pid) = found.expect("cmd and notepad apps not found");
        // «Переключиться» разворачивает блокнот поверх рабочего стола, поэтому только по явной просьбе.
        if std::env::var_os("RADON_TEST_SWITCH").is_some() {
            println!("switch to notepad: {:?}", apps::switch_to(&note_windows[0]));
        }
        // «Завершить дерево» cmd: дочерние первыми.
        for k in &kill {
            actions::kill(k.0).expect("kill");
        }
        let _ = cmd.wait();
        // «Снять задачу» блокнота: вежливое закрытие.
        apps::close(&note_windows[0]).expect("WM_CLOSE");
        let mut gone = false;
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(100));
            let l = apps::enumerate();
            if let Some(a) = l.get(note_pid) {
                println!(
                    "still: {:?}",
                    a.windows.iter().map(|w| (&w.title, w.hung)).collect::<Vec<_>>()
                );
            }
            if l.get(note_pid).is_none() {
                gone = true;
                break;
            }
        }
        if !gone {
            let _ = actions::kill(note_pid);
        }
        assert!(gone, "notepad did not close");
    }
}
