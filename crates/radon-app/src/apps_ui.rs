//! Apps section: programs with a visible window and their process trees.
//!
//! Windows are enumerated by a core background thread (`radon_core::apps`), one pass per new
//! collector snapshot and only while the section is on screen. The numbers come from the same
//! snapshot as in Processes: there is no separate collection.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Key as KeyCode, Layout, Modifiers, RichText, Sense, text::LayoutJob};
use egui_extras::{Column, TableBuilder};
#[cfg(test)]
use radon_core::actions;
use radon_core::apps::{self, AppList, AppWindow, AppsWorker};
use radon_core::collector::{Proc, Snapshot};

use crate::fmt;
use crate::glyphs::{self, Glyph};
use crate::i18n::l;
use crate::icons_ui::{self, Icons};
use crate::lf;
use crate::procs::{Key, display_name};
use crate::theme::{self, size};
use crate::widgets::{self, Scale};

/// What the section asks the app to do.
pub enum AppsAction {
    /// Open the process in the Processes section
    GoToProcess(u32),
    EndTree(String, Vec<(Key, String)>),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
pub enum ACol {
    Name,
    Title,
    Status,
    Cpu,
    Gpu,
    Memory,
    Disk,
}

/// The Apps table's columns: which ones, in what order, and widths the user set.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AppsLayout {
    pub columns: Vec<ACol>,
    pub widths: HashMap<ACol, f32>,
}

impl Default for AppsLayout {
    fn default() -> Self {
        Self {
            columns: ACol::ALL.to_vec(),
            widths: HashMap::new(),
        }
    }
}

/// A change to the column layout, applied after the table is drawn.
enum ColAct {
    Toggle(ACol),
    Move(ACol, usize),
    Width(ACol, f32),
    Reset,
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

    /// Width without the cell margins (8 px on each side), as in Processes.
    fn width(self) -> f32 {
        match self {
            ACol::Name => 220.0,
            ACol::Title => 200.0,
            ACol::Status => 96.0,
            ACol::Cpu | ACol::Gpu => 82.0,
            ACol::Memory => 102.0,
            ACol::Disk => 90.0,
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
    /// No visible window: lives in the notification area or in the background
    Background,
    Suspended,
    NotResponding,
}

impl Status {
    fn text(self) -> &'static str {
        match self {
            Status::Running => l("Running", "Выполняется"),
            Status::Background => l("Background", "В фоне"),
            Status::Suspended => l("Suspended", "Приостановлен"),
            Status::NotResponding => l("⚠ Not responding", "⚠ Не отвечает"),
        }
    }

    fn color(self, t: &theme::Tokens) -> egui::Color32 {
        match self {
            Status::Running | Status::Background => t.weak,
            Status::Suspended => t.amber,
            Status::NotResponding => t.red,
        }
    }
}

/// An app: a process with windows and its process tree in the current snapshot.
struct App {
    /// Key of the main process
    key: Key,
    name: String,
    exe: String,
    path: Option<String>,
    /// Visible windows; empty for a background app
    windows: Vec<AppWindow>,
    /// Hidden main windows of a background app ("Switch to" shows the first one again)
    hidden: Vec<AppWindow>,
    /// (index in snap.procs, depth) in traversal order; the main process comes first
    tree: Vec<(usize, u16)>,
    status: Status,
    sampled: bool,
    cpu: f32,
    gpu: f32,
    mem: u64,
    disk: u64,
    threads: u64,
}

impl App {
    /// Windows that "Switch to" and "End task" act on: the visible ones, or the hidden main
    /// windows of a background app.
    fn targets(&self) -> &[AppWindow] {
        if self.windows.is_empty() {
            &self.hidden
        } else {
            &self.windows
        }
    }
}

#[derive(Clone, Copy)]
enum Row {
    App(usize),
    Proc { app: usize, idx: usize, depth: u16 },
}

/// The selected row: an app row or a process row in an expanded tree.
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

/// Tabs of the details panel.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    General,
    Processes,
}

enum Act {
    Select(RowId),
    Toggle(Key),
    Sort(ACol),
    /// Switch to the app (to a specific window if an index is given)
    SwitchTo(Key, Option<usize>),
    EndTask(Key),
    KillTree(Key),
    GoTo(u32),
    Step(i32),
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
    /// Column being dragged to a new place, and last frame's header cells (for the drop spot)
    drag: Option<ACol>,
    header_rects: Vec<(ACol, egui::Rect)>,
    expanded: HashSet<Key>,
    expanded_ver: u64,
    selected: Option<RowId>,
    scroll_to: Option<usize>,
    tab: Tab,
    error: Option<(String, Instant)>,
    /// Snapshot mode: select and expand an app by exe name
    shot_select: Option<String>,
}

impl AppsPage {
    /// Starts nothing: the window enumeration thread appears when the section is first shown.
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
            drag: None,
            header_rects: Vec::new(),
            expanded: HashSet::new(),
            expanded_ver: 0,
            selected: None,
            scroll_to: None,
            tab: Tab::General,
            error: None,
            shot_select: crate::shot::Shot::enabled()
                .then(|| std::env::var("RADON_SHOT_SELECT").ok())
                .flatten()
                .filter(|s| !s.is_empty()),
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        snap: &Snapshot,
        icons: &mut Icons,
        modal: bool,
        layout: &mut AppsLayout,
    ) -> Option<AppsAction> {
        let ctx = ui.ctx().clone();
        let worker = self.worker.get_or_insert_with(|| {
            let c = ctx.clone();
            AppsWorker::spawn(Arc::new(move || c.request_repaint()))
        });
        // One pass over the windows per new snapshot: the same interval as the collector.
        let refresh = self.requested_seq != snap.seq;
        self.requested_seq = snap.seq;
        if let Some(l) = worker.fetch(refresh, Duration::from_millis(15)) {
            self.list = l;
            self.list_ver += 1;
        }
        self.rebuild(snap);
        self.shot_setup();

        let mut acts = Vec::new();
        // In snapshot mode the window may get focus: stray key presses must not touch other windows.
        if !modal && !crate::shot::Shot::enabled() {
            self.keyboard(&ctx, &mut acts);
        }

        let t = theme::t(ui);
        let sel_app = self
            .selected
            .and_then(|s| self.apps.iter().position(|a| a.key == s.app()));
        if let Some(i) = sel_app {
            let tab = &mut self.tab;
            let app = &self.apps[i];
            egui::Panel::right("apps-details")
                .resizable(true)
                .default_size(size::DETAILS)
                .size_range(280.0..=760.0)
                .frame(egui::Frame::new().fill(t.panel))
                .show(ui, |ui| details(ui, tab, snap, app, icons, &mut acts));
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        self.toolbar(ui);
        ui.spacing_mut().item_spacing.y = 6.0;
        if self.list_ver == 0 || snap.seq == 0 {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new(l("Loading…", "Загрузка…")).color(t.weak));
            });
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
            self.table(ui, layout, snap, icons, &mut acts);
        }

        self.apply(acts, snap)
    }

    /// Rebuilds the apps and rows only when something changed.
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
        // The app has closed: drop the selection, which hides the details panel.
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
            if let Ok(tab) = std::env::var("RADON_SHOT_TAB")
                && tab == "processes"
            {
                self.tab = Tab::Processes;
            }
        }
        self.shot_select = None;
    }

    /// Section shortcuts. The window-wide handler only takes keys while Processes is open,
    /// so the keys are consumed here directly.
    fn keyboard(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        // While a text field has focus, Delete, Enter and the arrows belong to it.
        let typing = ctx.text_edit_focused();
        let (find, esc, del, enter, up, down) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND, KeyCode::F),
                i.consume_key(Modifiers::NONE, KeyCode::Escape),
                !typing && i.consume_key(Modifiers::NONE, KeyCode::Delete),
                !typing && i.consume_key(Modifiers::NONE, KeyCode::Enter),
                !typing && i.consume_key(Modifiers::NONE, KeyCode::ArrowUp),
                !typing && i.consume_key(Modifiers::NONE, KeyCode::ArrowDown),
            )
        });
        if find {
            ctx.memory_mut(|m| m.request_focus(self.search_id));
        }
        if esc {
            if typing {
                self.search.clear();
                ctx.memory_mut(|m| m.surrender_focus(self.search_id));
            } else {
                self.selected = None;
            }
        }
        let app = self.selected.map(|s| s.app());
        if del && let Some(k) = app {
            acts.push(Act::EndTask(k));
        }
        if enter && let Some(k) = app {
            acts.push(Act::SwitchTo(k, None));
        }
        if up {
            acts.push(Act::Step(-1));
        }
        if down {
            acts.push(Act::Step(1));
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let t = theme::t(ui);
        let inner = toolbar_bar(ui);
        let n = self.apps.len();
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let width = (ui.available_width() - 330.0).clamp(140.0, 240.0);
                search_field(
                    ui,
                    &mut self.search,
                    self.search_id,
                    width,
                    l("Search: name, title or PID", "Поиск: имя, заголовок или PID"),
                );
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

    fn table(
        &mut self,
        ui: &mut egui::Ui,
        layout: &mut AppsLayout,
        snap: &Snapshot,
        icons: &mut Icons,
        acts: &mut Vec<Act>,
    ) {
        // Name is always there; the rest is the user's choice and order.
        let cols: Vec<ACol> = std::iter::once(ACol::Name)
            .chain(layout.columns.iter().copied().filter(|&c| c != ACol::Name))
            .collect();
        let width = |c: ACol| layout.widths.get(&c).copied().unwrap_or_else(|| c.width());
        let total: f32 = cols.iter().map(|&c| width(c) + 16.0).sum();
        let mut col_acts = Vec::new();
        // Widened columns scroll sideways instead of running under the details panel.
        egui::ScrollArea::horizontal()
            .id_salt("apps-h")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.set_min_width(total + 18.0);
                self.table_inner(ui, &cols, &width, snap, icons, acts, &mut col_acts)
            });
        for a in col_acts {
            match a {
                ColAct::Toggle(c) => {
                    if let Some(i) = layout.columns.iter().position(|&x| x == c) {
                        layout.columns.remove(i);
                    } else {
                        layout.columns.push(c);
                    }
                }
                ColAct::Move(c, to) => {
                    if let Some(from) = layout.columns.iter().position(|&x| x == c) {
                        layout.columns.remove(from);
                        let to = if to > from { to - 1 } else { to };
                        layout.columns.insert(to.min(layout.columns.len()), c);
                    }
                }
                ColAct::Width(c, w) => {
                    layout.widths.insert(c, w);
                }
                ColAct::Reset => *layout = AppsLayout::default(),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn table_inner(
        &mut self,
        ui: &mut egui::Ui,
        cols: &[ACol],
        width: &dyn Fn(ACol) -> f32,
        snap: &Snapshot,
        icons: &mut Icons,
        acts: &mut Vec<Act>,
        col_acts: &mut Vec<ColAct>,
    ) {
        let mark = crate::widgets::row_marker(ui);
        crate::widgets::quiet_resize_lines(ui);
        // The table id depends on the order: after a move the widths come from the settings.
        let mut tb = TableBuilder::new(ui)
            .id_salt(("apps", cols))
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center));
        for &c in cols {
            tb = tb.column(
                Column::initial(width(c))
                    .at_least(if c == ACol::Name { 100.0 } else { 40.0 })
                    .clip(true),
            );
        }
        // Empty filler, so the last column can be resized too.
        tb = tb.column(Column::remainder());
        if let Some(r) = self.scroll_to.take() {
            tb = tb.scroll_to_row(r, None);
        }
        let disk_lead = disk_lead(&self.apps);
        let (sort, desc) = (self.sort, self.desc);
        let apps = &self.apps;
        let rows = &self.rows;
        let expanded = &self.expanded;
        let selected = self.selected;
        let mut rects: Vec<(ACol, egui::Rect)> = Vec::with_capacity(cols.len());
        let prev_rects = std::mem::take(&mut self.header_rects);
        let drag = &mut self.drag;
        tb.header(size::HEADER_TALL, |mut h| {
            for &c in cols {
                h.col(|ui| {
                    rects.push((c, ui.max_rect().expand2(egui::vec2(8.0, 0.0))));
                    let sorted = (sort == c).then_some(desc);
                    let total = match c {
                        ACol::Cpu => crate::procs::column_total(crate::procs::Col::Cpu, snap),
                        ACol::Gpu => crate::procs::column_total(crate::procs::Col::Gpu, snap),
                        ACol::Memory => crate::procs::column_total(crate::procs::Col::Memory, snap),
                        ACol::Disk => crate::procs::column_total(crate::procs::Col::Disk, snap),
                        _ => None,
                    };
                    let r = header_cell(
                        ui,
                        ("apps-hdr", c as usize),
                        c.title(),
                        c.numeric(),
                        sorted,
                        total.as_deref(),
                    );
                    let r = match c.hint() {
                        Some(hint) => r.on_hover_text(hint),
                        None => r,
                    };
                    if r.clicked() {
                        acts.push(Act::Sort(c));
                    }
                    // Drag a header to move the column (Name stays first).
                    if c != ACol::Name && r.drag_started() {
                        *drag = Some(c);
                    }
                    if r.drag_stopped()
                        && let (Some(from), Some(pos)) = (drag.take(), r.interact_pointer_pos())
                    {
                        let i = prev_rects
                            .iter()
                            .position(|(_, rc)| pos.x < rc.center().x)
                            .unwrap_or(prev_rects.len());
                        // Index among the user's columns, which exclude Name.
                        col_acts.push(ColAct::Move(from, i.saturating_sub(1)));
                    }
                    r.context_menu(|ui| columns_menu(ui, cols, col_acts));
                });
            }
            h.col(|ui| {
                let r = ui.interact(ui.max_rect(), ui.scope_id().with("apps-hdr-fill"), Sense::click());
                r.context_menu(|ui| columns_menu(ui, cols, col_acts));
            });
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
                for &c in cols {
                    row.col(|ui| match r {
                        Row::App(_) => app_cell(ui, c, app, sel, disk_lead, snap, expanded, icons, acts),
                        Row::Proc { idx, depth, .. } => {
                            proc_cell(ui, c, &snap.procs[idx], depth, sel, disk_lead, snap, icons)
                        }
                    });
                }
                row.col(|_| {});
                let resp = row.response();
                mark(&resp, sel);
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
                            widgets::menu_begin(ui);
                            widgets::menu_header(ui, display_name(p), &format!("PID {}", p.raw.pid));
                            widgets::menu_separator(ui);
                            if widgets::menu_item(
                                ui,
                                Some(Glyph::Processes),
                                l("Go to process", "Перейти к процессу"),
                                None,
                                true,
                                false,
                            )
                            .clicked()
                            {
                                acts.push(Act::GoTo(p.raw.pid));
                                ui.close();
                            }
                        });
                    }
                }
            });
        });
        // Widths the user dragged go to the settings (cell rect minus the 2×8 px margins).
        for &(c, r) in &rects {
            let w = r.width() - 16.0;
            if (width(c) - w).abs() > 0.5 {
                col_acts.push(ColAct::Width(c, w));
            }
        }
        self.header_rects = rects;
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
                    let Some(win) = app.targets().get(w.unwrap_or(0)).cloned() else {
                        continue;
                    };
                    if let Err(e) = apps::switch_to(&win) {
                        self.fail(l("Could not switch", "Не удалось переключиться"), e);
                    }
                }
                Act::EndTask(k) => {
                    let Some(app) = self.app_by_key(k) else { continue };
                    let errors: Vec<String> = app.targets().iter().filter_map(|w| apps::close(w).err()).collect();
                    if let Some(e) = errors.into_iter().next() {
                        self.fail(l("Could not end the task", "Не удалось снять задачу"), e);
                    }
                }
                Act::KillTree(k) => {
                    let Some(app) = self.app_by_key(k) else { continue };
                    out = Some(AppsAction::EndTree(app.name.clone(), app_targets(app, snap)));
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
}

fn app_targets(app: &App, snap: &Snapshot) -> Vec<(Key, String)> {
    app.tree
        .iter()
        .rev()
        .map(|&(i, _)| {
            let p = &snap.procs[i];
            (p.key(), p.raw.name.clone())
        })
        .collect()
}

pub fn current_tree(snap: &Snapshot, list: &AppList, key: Key) -> Option<Vec<(Key, String)>> {
    build_apps(snap, list)
        .iter()
        .find(|app| app.key == key)
        .map(|app| app_targets(app, snap))
}

fn build_apps(snap: &Snapshot, list: &AppList) -> Vec<App> {
    let mut kids: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, p) in snap.procs.iter().enumerate() {
        if let Some(par) = snap.parent_of(&p.raw)
            && let Some(&pi) = snap.index.get(&par.raw.pid)
        {
            kids.entry(pi).or_default().push(i);
        }
    }
    let visible: HashSet<u32> = list.apps.iter().map(|a| a.pid).collect();
    let background = background_roots(snap, list, &visible);
    // A program started by another program is a separate app, not a part of it.
    let roots: HashSet<u32> = visible.iter().chain(background.iter()).copied().collect();
    let entries = list
        .apps
        .iter()
        .map(|a| (a.pid, a.windows.as_slice(), false))
        .chain(background.iter().map(|&pid| (pid, &[][..], true)));
    let mut out = Vec::with_capacity(list.apps.len() + background.len());
    for (pid, windows, bg) in entries {
        let Some(&ri) = snap.index.get(&pid) else { continue };
        let root = &snap.procs[ri];
        // Everything started from the desktop is a child of the shell; take only its own processes.
        let shell = pid == list.shell_pid;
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
        // Hidden main windows of the whole tree: Steam's window belongs to steamwebhelper.
        let hidden: Vec<AppWindow> = if bg {
            tree.iter()
                .flat_map(|&(i, _)| list.hidden_of(snap.procs[i].raw.pid).iter().cloned())
                .collect()
        } else {
            Vec::new()
        };
        let status = if root.raw.suspended {
            Status::Suspended
        } else if windows.iter().chain(&hidden).any(|w| w.hung) {
            Status::NotResponding
        } else if bg {
            Status::Background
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
            windows: windows.to_vec(),
            hidden,
            sampled: tree.iter().any(|&(i, _)| snap.procs[i].cpu_delta.is_some()),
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

/// Background apps: programs without a visible window that still belong to the user, such as
/// Discord or Telegram minimized to the notification area, Steam or ShareX. A process counts if
/// it runs in the user's session under the user's account (taken from the shell, or from Radon
/// itself), its file is not under the Windows folder (system components), and it owns at least
/// one top-level window, visible or not (console tools and pure workers have none). It is the
/// root of an app only if no ancestor up to the shell is already an app or such a process:
/// helpers (Discord's renderers, steamwebhelper under Steam) stay in their parent's tree.
/// Returns the PIDs of the roots, sorted.
fn background_roots(snap: &Snapshot, list: &AppList, visible: &HashSet<u32>) -> Vec<u32> {
    let shell = list.shell_pid;
    let Some(me) = snap.get(shell).or_else(|| snap.get(std::process::id())) else {
        return Vec::new();
    };
    let user = |p: &Proc| p.info.user_full.clone().or_else(|| p.info.user.clone());
    let Some(my_user) = user(me) else {
        return Vec::new();
    };
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let windir = format!("{}\\", windir.trim_end_matches('\\').to_lowercase());
    let candidates: HashSet<u32> = snap
        .procs
        .iter()
        .filter(|p| {
            !visible.contains(&p.raw.pid)
                && p.raw.session == me.raw.session
                && list.has_window(p.raw.pid)
                && p.info
                    .path
                    .as_deref()
                    .is_some_and(|x| !x.to_lowercase().starts_with(&windir))
                && user(p).as_deref() == Some(my_user.as_str())
        })
        .map(|p| p.raw.pid)
        .collect();
    let listed = |pid: u32| candidates.contains(&pid) || (pid != shell && visible.contains(&pid));
    let mut roots: Vec<u32> = candidates
        .iter()
        .copied()
        .filter(|&pid| {
            let Some(mut cur) = snap.get(pid) else { return false };
            for _ in 0..64 {
                let Some(par) = snap.parent_of(&cur.raw) else {
                    return true;
                };
                if par.raw.pid == shell {
                    return true;
                }
                if listed(par.raw.pid) {
                    return false;
                }
                cur = par;
            }
            true
        })
        .collect();
    roots.sort_unstable();
    roots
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

// ───────────────────────────── Table ─────────────────────────────

/// Disk column leader: the scale is relative to the largest value (with a floor, so small
/// background I/O does not fill the whole scale), as in Processes.
fn disk_lead(apps: &[App]) -> f32 {
    apps.iter().fold(MB, |m, a| m.max(a.disk as f32))
}

const MB: f32 = 1024.0 * 1024.0;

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

/// Monospace number on the right and the 8-segment scale on the left (as `procs::number`).
fn number(ui: &mut egui::Ui, text: String, scale: Scale, lv: Level, sel: bool) {
    let t = theme::t(ui);
    let inner = ui.max_rect();
    let color = match lv {
        _ if sel => t.seltext,
        Level::Zero => t.faint,
        Level::Critical => t.red,
        Level::High => t.amber,
        _ => t.text,
    };
    if matches!(lv, Level::High | Level::Critical) {
        let r = ui.interact(inner, ui.auto_id_with("load"), Sense::hover());
        r.on_hover_text(if lv == Level::Critical {
            l("⚠ Critical load", "⚠ Критическая нагрузка")
        } else {
            l("⚠ High load", "⚠ Высокая нагрузка")
        });
        ui.painter().text(
            inner.left_center(),
            egui::Align2::LEFT_CENTER,
            "!",
            theme::semibold(13.),
            color,
        );
    } else if inner.width() > Scale::WIDTH8 + 40.0 {
        scale.paint(ui.painter(), t, inner.left_center(), 10.0);
    }
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.add(egui::Label::new(RichText::new(text).font(theme::mono(size::MONO)).color(color)).selectable(false));
    });
}

/// The four numeric columns: the same for app rows and process rows.
#[allow(clippy::too_many_arguments)]
fn numbers(
    ui: &mut egui::Ui,
    c: ACol,
    cpu: f32,
    gpu: f32,
    mem: u64,
    disk: u64,
    disk_lead: f32,
    snap: &Snapshot,
    sampled: bool,
    sel: bool,
) {
    match c {
        ACol::Cpu | ACol::Disk if !sampled => widgets::unavailable(ui, sel, widgets::waiting_for_sample()),
        ACol::Gpu if snap.gpu_total.is_none() => widgets::unavailable(ui, sel, widgets::gpu_unavailable()),
        ACol::Cpu => number(
            ui,
            fmt::pct(cpu),
            Scale::frac(cpu / 100.0, sel),
            level(cpu, 50.0, 85.0, 0.05),
            sel,
        ),
        ACol::Gpu => number(
            ui,
            fmt::pct(gpu),
            Scale::frac(gpu / 100.0, sel),
            level(gpu, 50.0, 85.0, 0.05),
            sel,
        ),
        ACol::Memory => {
            let total = snap.mem_total.max(1) as f32;
            // One segment is 128 MB.
            let filled = if mem == 0 {
                0
            } else {
                (mem.div_ceil(128 << 20) as usize).min(8)
            };
            let scale = Scale {
                filled,
                total: 8,
                warn_from: 6,
                selected: sel,
            };
            number(
                ui,
                fmt::bytes(mem),
                scale,
                level(mem as f32 / total, 0.10, 0.25, 0.0),
                sel,
            )
        }
        ACol::Disk => {
            let v = disk as f32;
            number(
                ui,
                fmt::rate(disk),
                Scale::frac(v / disk_lead, sel),
                level(v, 50.0 * MB, 200.0 * MB, 0.05 * MB),
                sel,
            )
        }
        _ => {}
    }
}

/// The 36 px toolbar strip: `panel` fill with a 1 px line at the bottom. Returns the inner rect.
pub(crate) fn toolbar_bar(ui: &mut egui::Ui) -> egui::Rect {
    let t = theme::t(ui);
    let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), size::TOOLBAR), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, t.panel);
    ui.painter()
        .hline(bar.x_range(), bar.bottom() - 0.5, egui::Stroke::new(1.0, t.line));
    bar.shrink2(egui::vec2(6.0, 0.0))
}

/// Toolbar search field, as in Processes: 24 px, radius 2, 14 px glyph, Ctrl+F hint.
pub(crate) fn search_field(ui: &mut egui::Ui, text: &mut String, id: egui::Id, width: f32, long_hint: &str) {
    let t = theme::t(ui);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, size::CONTROL), Sense::hover());
    let focused = ui.ctx().memory(|m| m.has_focus(id));
    ui.painter().rect(
        rect,
        2.0,
        t.field,
        egui::Stroke::new(1.0, if focused { t.accent } else { t.ctl }),
        egui::StrokeKind::Inside,
    );
    let icon = egui::Rect::from_center_size(rect.left_center() + egui::vec2(14.0, 0.0), egui::vec2(14.0, 14.0));
    glyphs::paint(ui.painter(), icon, Glyph::Search, t.weak);
    let kbd = ui
        .painter()
        .layout_no_wrap("Ctrl+F".into(), egui::FontId::proportional(11.0), t.faint);
    let kbd_w = kbd.size().x;
    // The Ctrl+F hint does not fit into a narrow field.
    let wide = width >= 220.0;
    if text.is_empty() && wide {
        ui.painter().galley(
            egui::pos2(rect.right() - 8.0 - kbd_w, rect.center().y - kbd.size().y / 2.0),
            kbd,
            t.faint,
        );
    }
    let edit_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 27.0, rect.top() + 1.0),
        egui::pos2(
            rect.right() - if wide { 12.0 + kbd_w } else { 6.0 },
            rect.bottom() - 1.0,
        ),
    );
    let hint = if width < 230.0 {
        l("Search", "Поиск")
    } else {
        long_hint
    };
    ui.put(
        edit_rect,
        egui::TextEdit::singleline(text)
            .id(id)
            .frame(egui::Frame::NONE)
            .hint_text(RichText::new(hint).size(12.0).color(t.faint))
            .font(egui::FontId::proportional(12.0))
            .align(egui::Align2::LEFT_CENTER)
            .margin(egui::Margin::ZERO),
    );
    // `put` leaves the cursor after the text edit, not after the frame: move it past the frame.
    let gap = rect.right() + ui.spacing().item_spacing.x - ui.cursor().left();
    if gap > 0.0 {
        ui.add_space(gap);
    }
}

/// Table header cell as in Processes: 11.5 px title (right-aligned for numbers), the sorted
/// column in text colour with a triangle, a vertical separator in `line` on the right.
/// Returns the click response of the cell.
pub(crate) fn header_cell(
    ui: &mut egui::Ui,
    id: (&'static str, usize),
    title: &str,
    numeric: bool,
    sort_desc: Option<bool>,
    total: Option<&str>,
) -> egui::Response {
    let t = theme::t(ui);
    let inner = ui.max_rect();
    let outer = inner.expand2(egui::vec2(8.0, 0.0));
    ui.painter()
        .vline(outer.right() - 0.5, outer.y_range(), egui::Stroke::new(1.0, t.line));
    // The edges stay free: the column resize handles are there.
    let hit = outer.shrink2(egui::vec2(6.0, 0.0));
    let r = ui.interact(hit, ui.scope_id().with(id), Sense::click_and_drag());
    let color = if sort_desc.is_some() || r.hovered() {
        t.text
    } else {
        t.weak
    };
    let p = ui.painter();
    let tri = if sort_desc.is_some() { 12.0 } else { 0.0 };
    let cap = crate::widgets::header_text(p, inner, title, tri, total, numeric, color, t.text);
    if let Some(desc) = sort_desc {
        let r = egui::Rect::from_center_size(egui::pos2(cap.right() + 7.0, cap.center().y), egui::vec2(12.0, 12.0));
        glyphs::paint(p, r, if desc { Glyph::SortDown } else { Glyph::SortUp }, color);
    }
    r
}

/// Single-line text with a dimmed tail, truncated with an ellipsis.
fn text_with_tail(
    ui: &mut egui::Ui,
    text: &str,
    color: egui::Color32,
    tail: Option<String>,
    tail_color: egui::Color32,
) {
    let font = egui::FontId::proportional(size::TEXT);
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

/// Name with an icon and a dimmed monospace PID on the right.
fn name_cell(
    ui: &mut egui::Ui,
    icons: &mut Icons,
    path: Option<&str>,
    pid: u32,
    pid_color: egui::Color32,
    add: impl FnOnce(&mut egui::Ui),
) {
    icons.show(ui, path);
    ui.add_space(6.0);
    let font = theme::mono(size::SMALL);
    let pid_g = ui.painter().layout_no_wrap(pid.to_string(), font.clone(), pid_color);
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
        ui.add(egui::Label::new(RichText::new(pid.to_string()).font(font).color(pid_color)).selectable(false));
    });
}

fn status_label(ui: &mut egui::Ui, s: Status, sel: bool) {
    let t = theme::t(ui);
    if s == Status::Suspended {
        ui.spacing_mut().item_spacing.x = 3.;
        glyphs::show(ui, Glyph::Pause, 11., if sel { t.seltext } else { t.amber });
    }
    ui.add(
        egui::Label::new(RichText::new(s.text()).color(if sel { t.seltext } else { s.color(t) }))
            .selectable(false)
            .truncate(),
    );
}

#[allow(clippy::too_many_arguments)]
fn app_cell(
    ui: &mut egui::Ui,
    c: ACol,
    a: &App,
    sel: bool,
    disk_lead: f32,
    snap: &Snapshot,
    expanded: &HashSet<Key>,
    icons: &mut Icons,
    acts: &mut Vec<Act>,
) {
    let t = theme::t(ui);
    // On the selected row every text, glyph and number is `seltext` over the `sel` fill.
    let fg = |c: egui::Color32| if sel { t.seltext } else { c };
    match c {
        ACol::Name => {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(-2.0);
            if a.tree.len() > 1 {
                let open = expanded.contains(&a.key);
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), Sense::click());
                let g = if open { Glyph::ChevronDown } else { Glyph::ChevronRight };
                glyphs::paint(ui.painter(), rect, g, fg(if resp.hovered() { t.text } else { t.weak }));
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
            name_cell(ui, icons, a.path.as_deref(), a.key.0, fg(t.weak), |ui| {
                text_with_tail(ui, &a.name, fg(t.text), (n > 1).then(|| format!(" ({n})")), fg(t.weak));
            });
        }
        ACol::Title => {
            let first = a.windows.first().map(|w| w.title.as_str()).unwrap_or("—");
            let more = a.windows.len().saturating_sub(1);
            text_with_tail(
                ui,
                first,
                fg(t.text),
                (more > 0).then(|| format!("  +{more}")),
                fg(t.weak),
            );
        }
        ACol::Status => status_label(ui, a.status, sel),
        _ => numbers(ui, c, a.cpu, a.gpu, a.mem, a.disk, disk_lead, snap, a.sampled, sel),
    }
}

#[allow(clippy::too_many_arguments)]
fn proc_cell(
    ui: &mut egui::Ui,
    c: ACol,
    p: &Proc,
    depth: u16,
    sel: bool,
    disk_lead: f32,
    snap: &Snapshot,
    icons: &mut Icons,
) {
    let t = theme::t(ui);
    let fg = |c: egui::Color32| if sel { t.seltext } else { c };
    match c {
        ACol::Name => {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(depth as f32 * size::TREE_STEP - 2.0 + 16.0 + 2.0);
            let color = fg(if p.raw.suspended { t.amber } else { t.text });
            name_cell(ui, icons, p.info.path.as_deref(), p.raw.pid, fg(t.weak), |ui| {
                text_with_tail(ui, display_name(p), color, None, color);
            });
        }
        ACol::Title => {}
        ACol::Status => {
            let s = if p.raw.suspended {
                Status::Suspended
            } else {
                Status::Running
            };
            status_label(ui, s, sel);
        }
        _ => numbers(
            ui,
            c,
            p.cpu,
            p.gpu,
            p.raw.private_ws,
            p.io_rate,
            disk_lead,
            snap,
            p.cpu_delta.is_some(),
            sel,
        ),
    }
}

/// Right-click on the header: which columns to show.
fn columns_menu(ui: &mut egui::Ui, cols: &[ACol], acts: &mut Vec<ColAct>) {
    widgets::menu_begin(ui);
    ui.set_min_width(200.0);
    for c in ACol::ALL.into_iter().filter(|&c| c != ACol::Name) {
        if widgets::menu_check(ui, cols.contains(&c), c.title(), false).clicked() {
            acts.push(ColAct::Toggle(c));
        }
    }
    widgets::menu_separator(ui);
    if widgets::menu_item(ui, None, l("Reset columns", "Столбцы по умолчанию"), None, true, false).clicked()
    {
        acts.push(ColAct::Reset);
        ui.close();
    }
}

fn app_menu(ui: &mut egui::Ui, a: &App, acts: &mut Vec<Act>) {
    use widgets::{menu_begin, menu_header, menu_item, menu_separator};
    menu_begin(ui);
    menu_header(ui, &a.name, &format!("PID {}", a.key.0));
    menu_separator(ui);
    let has = !a.targets().is_empty();
    let mut act = |ui: &mut egui::Ui, x: Act| {
        acts.push(x);
        ui.close();
    };
    if menu_item(ui, Some(Glyph::Apps), l("Switch to", "Переключиться"), None, has, false).clicked() {
        act(ui, Act::SwitchTo(a.key, None));
    }
    if menu_item(ui, Some(Glyph::Close), l("End task", "Снять задачу"), None, has, true).clicked() {
        act(ui, Act::EndTask(a.key));
    }
    if menu_item(
        ui,
        Some(Glyph::CloseTree),
        l("End process tree", "Завершить дерево процессов"),
        None,
        true,
        true,
    )
    .clicked()
    {
        act(ui, Act::KillTree(a.key));
    }
    menu_separator(ui);
    if menu_item(
        ui,
        Some(Glyph::Processes),
        l("Go to process", "Перейти к процессу"),
        None,
        true,
        false,
    )
    .clicked()
    {
        act(ui, Act::GoTo(a.key.0));
    }
}

// ───────────────────────────── Details ─────────────────────────────

/// Details panel header as in Processes: 24 px icon, name in semibold 13.5,
/// subtitle in small monospace.
pub(crate) fn details_header(
    ui: &mut egui::Ui,
    icons: &mut Icons,
    path: Option<&str>,
    name: &str,
    sub: impl Into<egui::WidgetText>,
) {
    let t = theme::t(ui);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.spacing_mut().item_spacing.x = 9.0;
        icons.show_sized(ui, path, icons_ui::LARGE);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add(egui::Label::new(RichText::new(name).font(theme::semibold(13.5)).color(t.text)).truncate());
            ui.add(egui::Label::new(sub).truncate());
        });
    });
    ui.add_space(8.0);
}

/// Small dimmed caption above a box or a table (as the key of `widgets::field`).
pub(crate) fn caption(ui: &mut egui::Ui, text: &str) {
    let t = theme::t(ui);
    ui.label(RichText::new(text).size(size::SMALL).color(t.weak));
    ui.add_space(-4.0);
}

/// One row of a bordered list (same frame as the property table): full width, 22 px,
/// hover fill, `line` borders on the sides and a `sep` line at the bottom. Open the list
/// with [`widgets::kv_top`] and close it with [`widgets::kv_bottom`].
fn list_row(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let t = theme::t(ui);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), size::ROW), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, 0.0, t.hover);
    }
    p.vline(rect.left() + 0.5, rect.y_range(), egui::Stroke::new(1.0, t.line));
    p.vline(rect.right() - 0.5, rect.y_range(), egui::Stroke::new(1.0, t.line));
    p.hline(rect.x_range(), rect.bottom() - 0.5, egui::Stroke::new(1.0, t.sep));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(7.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            add(ui)
        },
    );
    resp
}

fn details(ui: &mut egui::Ui, tab: &mut Tab, snap: &Snapshot, a: &App, icons: &mut Icons, acts: &mut Vec<Act>) {
    let t = theme::t(ui);
    let font = theme::mono(size::SMALL);
    let mut sub = LayoutJob::default();
    let fmt_weak = egui::TextFormat {
        font_id: font.clone(),
        color: t.weak,
        ..Default::default()
    };
    sub.append(&format!("{} · PID {} · ", a.exe, a.key.0), 0.0, fmt_weak.clone());
    sub.append(
        a.status.text(),
        0.0,
        egui::TextFormat {
            color: a.status.color(t),
            ..fmt_weak
        },
    );
    details_header(ui, icons, a.path.as_deref(), &a.name, sub);
    let procs_tab = lf!("Processes ({})", "Процессы ({})", a.tree.len());
    widgets::tabs(
        ui,
        tab,
        &[
            (Tab::General, l("General", "Общее")),
            (Tab::Processes, procs_tab.as_str()),
        ],
    );

    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        egui::Frame::new().inner_margin(egui::Margin::same(10)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            match *tab {
                Tab::General => general(ui, snap, a, acts),
                Tab::Processes => processes(ui, snap, a, icons, acts),
            }
        });
    });
}

fn general(ui: &mut egui::Ui, snap: &Snapshot, a: &App, acts: &mut Vec<Act>) {
    let t = theme::t(ui);
    let targets = a.targets();
    let no_window = l(
        "The app has no window to show: it works in the notification area or in the background",
        "У приложения нет окна, которое можно показать: оно работает в области уведомлений или в фоне",
    );
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let has = !targets.is_empty();
        let r = ui
            .add_enabled_ui(has, |ui| {
                widgets::tool_button(ui, None, Some(l("Switch to", "Переключиться")), false, false)
            })
            .inner
            .on_hover_text(if a.windows.is_empty() {
                l("Show the app's hidden window (Enter)", "Показать скрытое окно приложения (Enter)")
            } else {
                l(
                    "Bring the window to the front (Enter, double-click)",
                    "Вывести окно на передний план (Enter, двойной щелчок)",
                )
            })
            .on_disabled_hover_text(no_window);
        if r.clicked() {
            acts.push(Act::SwitchTo(a.key, None));
        }
        let r = ui
            .add_enabled_ui(has, |ui| {
                widgets::tool_button(ui, None, Some(l("End task", "Снять задачу")), false, false)
            })
            .inner
            .on_hover_text(if a.windows.is_empty() {
                l(
                    "Ask the program to close its windows (Del). A program in the notification area may only hide them: use “End process tree” then",
                    "Попросить программу закрыть окна (Del). Программа в области уведомлений может их просто скрыть: тогда выберите «Завершить дерево»",
                )
            } else {
                l(
                    "Ask the program to close its windows; it may offer to save your work (Del)",
                    "Попросить программу закрыть окна; она может предложить сохранить данные (Del)",
                )
            })
            .on_disabled_hover_text(no_window);
        if r.clicked() {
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

    caption(ui, &lf!("Windows ({})", "Окна ({})", targets.len()));
    if targets.is_empty() {
        ui.add(egui::Label::new(RichText::new(no_window).color(t.weak)).wrap());
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if !targets.is_empty() {
            widgets::kv_top(ui);
        }
        for (i, w) in targets.iter().enumerate() {
            let state = if w.hung {
                Some((l("Not responding", "Не отвечает"), t.red))
            } else if a.windows.is_empty() {
                Some((l("Hidden", "Скрыто"), t.weak))
            } else if w.minimized {
                Some((l("Minimized", "Свёрнуто"), t.weak))
            } else {
                None
            };
            let r = list_row(ui, |ui| {
                let state_w = state.map_or(0.0, |(s, _)| {
                    ui.painter()
                        .layout_no_wrap(s.to_string(), egui::FontId::proportional(size::SMALL), t.weak)
                        .size()
                        .x
                        + 8.0
                });
                let title_w = (ui.available_width() - state_w).max(40.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(title_w, size::ROW),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_max_width(title_w);
                        ui.add(
                            egui::Label::new(RichText::new(&w.title).color(t.text))
                                .selectable(false)
                                .truncate(),
                        );
                    },
                );
                if let Some((s, c)) = state {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(s).size(size::SMALL).color(c)).selectable(false));
                    });
                }
            });
            if r.on_hover_text(l("Switch to this window", "Переключиться на это окно"))
                .clicked()
            {
                acts.push(Act::SwitchTo(a.key, Some(i)));
            }
        }
        if !targets.is_empty() {
            widgets::kv_bottom(ui);
        }
    });

    caption(ui, l("Whole process tree", "Всё дерево процессов"));
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        widgets::kv_top(ui);
        widgets::kv_row(ui, l("Processes", "Процессов"), a.tree.len().to_string());
        widgets::kv_row(
            ui,
            l("CPU", "ЦП"),
            if a.sampled {
                fmt::pct(a.cpu)
            } else {
                format!("— {}", widgets::waiting_for_sample())
            },
        );
        widgets::kv_row(
            ui,
            l("GPU", "ГП"),
            if snap.gpu_total.is_some() {
                fmt::pct(a.gpu)
            } else {
                format!("— {}", widgets::gpu_unavailable())
            },
        );
        widgets::kv_row(ui, l("Memory", "Память"), fmt::bytes(a.mem));
        widgets::kv_row(
            ui,
            l("Disk", "Диск"),
            if a.sampled {
                fmt::rate(a.disk)
            } else {
                format!("— {}", widgets::waiting_for_sample())
            },
        );
        widgets::kv_row(ui, l("Threads", "Потоков"), fmt::num(a.threads));
        widgets::kv_bottom(ui);
    });

    if let Some(path) = &a.path {
        widgets::mono_box(ui, l("Path", "Путь"), path);
    }
}

/// The app's process tree; a click opens the process in the Processes section.
fn processes(ui: &mut egui::Ui, snap: &Snapshot, a: &App, icons: &mut Icons, acts: &mut Vec<Act>) {
    let t = theme::t(ui);
    caption(
        ui,
        l(
            "Click a process to open it in the Processes section",
            "Щелчок по процессу открывает его в разделе «Процессы»",
        ),
    );
    let font = theme::mono(size::SMALL);
    // Fixed slots, so PIDs and memory line up in columns: 6 and 9 monospace characters.
    let ch = ui.painter().layout_no_wrap("0".into(), font.clone(), t.weak).size().x;
    let (pid_w, mem_w) = (6.0 * ch, 9.0 * ch);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        widgets::kv_top(ui);
        for &(i, d) in &a.tree {
            let p = &snap.procs[i];
            let r = list_row(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add_space(d as f32 * size::TREE_STEP);
                icons.show(ui, p.info.path.as_deref());
                ui.add_space(6.0);
                let right = ui.max_rect().right();
                let cy = ui.max_rect().center().y;
                let painter = ui.painter();
                painter.text(
                    egui::pos2(right, cy),
                    egui::Align2::RIGHT_CENTER,
                    fmt::bytes(p.raw.private_ws),
                    font.clone(),
                    t.weak,
                );
                painter.text(
                    egui::pos2(right - mem_w - 10.0, cy),
                    egui::Align2::RIGHT_CENTER,
                    p.raw.pid.to_string(),
                    font.clone(),
                    t.weak,
                );
                let name_w = (ui.available_width() - mem_w - pid_w - 18.0).max(20.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(name_w, size::ROW),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_max_width(name_w);
                        ui.add(
                            egui::Label::new(RichText::new(display_name(p)).color(t.accent))
                                .selectable(false)
                                .truncate(),
                        );
                    },
                );
            });
            if r.clicked() {
                acts.push(Act::GoTo(p.raw.pid));
            }
        }
        widgets::kv_bottom(ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use radon_core::collector::Collector;
    use radon_core::ntproc::RawProc;
    use radon_core::procinfo::StaticInfo;

    fn proc(pid: u32, ppid: u32, name: &str, path: &str, user: &str, session: u32) -> Proc {
        Proc {
            raw: RawProc {
                pid,
                ppid,
                name: name.into(),
                create_time: pid as i64,
                cpu_time: 0,
                private_ws: 1 << 20,
                ws: 0,
                peak_ws: 0,
                private_bytes: 0,
                page_faults: 0,
                threads: 1,
                handles: 1,
                session,
                base_priority: 8,
                read_ops: 0,
                write_ops: 0,
                other_ops: 0,
                read_bytes: 0,
                write_bytes: 0,
                other_bytes: 0,
                suspended: false,
            },
            cpu: 0.0,
            cpu_delta: Some(0),
            io_rate: 0,
            gpu: 0.0,
            net: None,
            info: Arc::new(StaticInfo {
                path: Some(path.into()),
                user_full: Some(user.into()),
                ..Default::default()
            }),
        }
    }

    /// Background apps: the user's own windowed processes outside the Windows folder;
    /// helpers stay in their parent's tree; system, other users' and windowless ones are left out.
    #[test]
    fn background_apps() {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let me = r"PC\me";
        let procs = vec![
            proc(10, 1, "explorer.exe", &format!(r"{windir}\explorer.exe"), me, 1),
            proc(20, 10, "Discord.exe", r"C:\Users\me\Discord\Discord.exe", me, 1),
            proc(21, 20, "Discord.exe", r"C:\Users\me\Discord\Discord.exe", me, 1),
            proc(30, 10, "steam.exe", r"C:\Steam\steam.exe", me, 1),
            proc(31, 30, "steamwebhelper.exe", r"C:\Steam\steamwebhelper.exe", me, 1),
            proc(
                40,
                10,
                "RuntimeBroker.exe",
                &format!(r"{windir}\System32\RuntimeBroker.exe"),
                me,
                1,
            ),
            proc(50, 10, "tool.exe", r"C:\Tools\tool.exe", me, 1),
            proc(60, 2, "other.exe", r"C:\Other\other.exe", r"PC\other", 1),
            proc(70, 2, "svc.exe", r"C:\Svc\svc.exe", me, 0),
        ];
        let index = procs.iter().enumerate().map(|(i, p)| (p.raw.pid, i)).collect();
        let snap = Snapshot {
            seq: 1,
            procs,
            index,
            ..Default::default()
        };
        let list = AppList {
            any_window: vec![10, 20, 21, 30, 31, 40, 60, 70],
            shell_pid: 10,
            ..Default::default()
        };
        let visible = HashSet::from([10]);
        assert_eq!(background_roots(&snap, &list, &visible), vec![20, 30]);
        let apps = build_apps(&snap, &list);
        let steam = apps.iter().find(|a| a.key.0 == 30).unwrap();
        assert_eq!(steam.tree.len(), 2);
        assert!(steam.status == Status::Background);
        let mut consent = crate::app::Confirm::new(steam.name.clone(), true, true, app_targets(steam, &snap));
        let mut split = list.clone();
        split.apps.push(apps::AppProc {
            pid: 31,
            windows: vec![],
        });
        let current = current_tree(&snap, &split, steam.key);
        assert_eq!(current.as_ref().unwrap().len(), 1);
        assert_eq!(consent.execute(current, |_| panic!("app split")), Ok(false));
    }

    /// Our own `cmd /c start /min /wait notepad` (windows minimized, focus not stolen):
    /// Notepad is a separate app, not part of the cmd tree; then "End process tree" for cmd
    /// and "End task" for Notepad (plus "Switch to" with `RADON_TEST_SWITCH=1`). Opens
    /// windows on the desktop, so it is manual only: `cargo test -p radon-app -- --ignored --nocapture`.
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
            std::thread::sleep(Duration::from_millis(300));
            let Some(snap) = col.take_latest() else { continue };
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
                found = Some((kill, n.windows.clone(), n.key));
                break;
            }
        }
        let (kill, note_windows, note_key) = found.expect("cmd and notepad apps not found");
        // "Switch to" brings Notepad up over the desktop, so only when explicitly asked.
        if std::env::var_os("RADON_TEST_SWITCH").is_some() {
            println!("switch to notepad: {:?}", apps::switch_to(&note_windows[0]));
        }
        // "End process tree" for cmd: children first.
        for k in &kill {
            actions::kill(*k).expect("kill");
        }
        let _ = cmd.wait();
        // "End task" for Notepad: a polite close.
        apps::close(&note_windows[0]).expect("WM_CLOSE");
        let mut gone = false;
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(100));
            let l = apps::enumerate();
            if let Some(a) = l.get(note_key.0) {
                println!(
                    "still: {:?}",
                    a.windows.iter().map(|w| (&w.title, w.hung)).collect::<Vec<_>>()
                );
            }
            if l.get(note_key.0).is_none() {
                gone = true;
                break;
            }
        }
        if !gone {
            let _ = actions::kill(note_key);
        }
        assert!(gone, "notepad did not close");
    }
}
