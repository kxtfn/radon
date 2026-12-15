//! Window frame: sidebar, status bar, sections, confirmations, keyboard shortcuts.

use crate::i18n::l;
use crate::lf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eframe::egui::{self, Key, Modifiers, RichText};
use radon_core::actions;
use radon_core::collector::{Cmd, Collector, Snapshot};
use radon_core::details::{DetailsRequest, DetailsWorker, ProcDetails};

use crate::details_ui::{self, Tab};
use crate::glyphs::{self, Glyph};
use crate::icons_ui::Icons;
use crate::procs::{self, Act, Col, ProcView};
use crate::settings::{self, Settings, Theme};
use crate::theme::size;
use crate::{fmt, theme, widgets};

/// Window title. A second instance finds the first one by it.
pub const TITLE: &str = "Radon";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Apps,
    Processes,
    Services,
    Startup,
    System,
    /// Settings: a separate item at the bottom of the sidebar.
    Settings,
}

impl Section {
    const ALL: [Section; 5] = [
        Section::Apps,
        Section::Processes,
        Section::Services,
        Section::Startup,
        Section::System,
    ];
    fn title(self) -> &'static str {
        match self {
            Section::Apps => l("Apps", "РџСЂРёР»РѕР¶РµРЅРёСЏ"),
            Section::Processes => l("Processes", "РџСЂРѕС†РµСЃСЃС‹"),
            Section::Services => l("Services", "РЎР»СѓР¶Р±С‹"),
            Section::Startup => l("Startup", "РђРІС‚РѕР·Р°РіСЂСѓР·РєР°"),
            Section::System => l("System", "РЎРѕСЃС‚РѕСЏРЅРёРµ РџРљ"),
            Section::Settings => l("Settings", "РќР°СЃС‚СЂРѕР№РєРё"),
        }
    }
    fn icon(self) -> Glyph {
        match self {
            Section::Apps => Glyph::Apps,
            Section::Processes => Glyph::Processes,
            Section::Services => Glyph::Services,
            Section::Startup => Glyph::Startup,
            Section::System => Glyph::Health,
            Section::Settings => Glyph::Gear,
        }
    }
    fn planned(self) -> &'static str {
        match self {
            Section::Apps => l(
                "Coming in stage 3: programs with windows and their child processes.",
                "Р Р°Р·РґРµР» РїРѕСЏРІРёС‚СЃСЏ РЅР° СЌС‚Р°РїРµ 3: РїСЂРѕРіСЂР°РјРјС‹ СЃ РѕРєРЅР°РјРё Рё РёС… РґРѕС‡РµСЂРЅРёРµ РїСЂРѕС†РµСЃСЃС‹.",
            ),
            Section::Services => l(
                "Coming in stages 4вЂ“5: every Windows service, explained.",
                "Р Р°Р·РґРµР» РїРѕСЏРІРёС‚СЃСЏ РЅР° СЌС‚Р°РїР°С… 4вЂ“5: РІСЃРµ СЃР»СѓР¶Р±С‹ Windows СЃ РѕР±СЉСЏСЃРЅРµРЅРёСЏРјРё.",
            ),
            Section::Startup => l(
                "Coming in stage 6: everything that starts with Windows.",
                "Р Р°Р·РґРµР» РїРѕСЏРІРёС‚СЃСЏ РЅР° СЌС‚Р°РїРµ 6: РІСЃС‘, С‡С‚Рѕ Р·Р°РїСѓСЃРєР°РµС‚СЃСЏ РІРјРµСЃС‚Рµ СЃ Windows.",
            ),
            Section::System => l(
                "Coming in stage 7: load, temperatures and hardware.",
                "Р Р°Р·РґРµР» РїРѕСЏРІРёС‚СЃСЏ РЅР° СЌС‚Р°РїРµ 7: РЅР°РіСЂСѓР·РєР°, С‚РµРјРїРµСЂР°С‚СѓСЂС‹ Рё РєРѕРјРїРѕРЅРµРЅС‚С‹ РџРљ.",
            ),
            Section::Processes | Section::Settings => "",
        }
    }
}

type Target = (procs::Key, String);
pub(crate) struct Confirm {
    name: String,
    tree: bool,
    apps: bool,
    targets: Vec<Target>,
    changed: bool,
    checking: Option<std::sync::mpsc::Receiver<Option<radon_core::collector::Targets>>>,
}

impl Confirm {
    pub(crate) fn new(name: String, tree: bool, apps: bool, targets: Vec<Target>) -> Self {
        Self {
            name,
            tree,
            apps,
            targets,
            changed: false,
            checking: None,
        }
    }

    fn root(&self) -> procs::Key {
        self.targets.last().unwrap().0
    }

    pub(crate) fn processes(snap: &Snapshot, root: procs::Key, tree: bool) -> Option<Vec<Target>> {
        use std::collections::{HashMap, HashSet};
        let p = snap.get(root.0).filter(|p| p.key() == root)?;
        let mut children = HashMap::new();
        if tree {
            for child in &snap.procs {
                if let Some(parent) = snap.parent_of(&child.raw) {
                    children.entry(parent.key()).or_insert_with(Vec::new).push(child);
                }
            }
        }
        let mut todo = vec![p];
        let mut seen = HashSet::new();
        let mut targets = vec![];
        while let Some(p) = todo.pop() {
            if !seen.insert(p.key()) {
                return None;
            }
            targets.push((p.key(), p.raw.name.clone()));
            if let Some(kids) = children.remove(&p.key()) {
                todo.extend(kids);
            }
        }
        targets.reverse();
        Some(targets)
    }

    // Sibling order can change with memory use in Apps. Compare membership,
    // but execute exactly the approved child-first sequence.
    pub(crate) fn execute(
        &mut self,
        current: Option<Vec<Target>>,
        mut kill: impl FnMut(procs::Key) -> actions::ActionResult,
    ) -> Result<bool, String> {
        let current = current.ok_or_else(|| crate::i18n::core(actions::STALE_PROCESS))?;
        let approved: std::collections::HashSet<_> = self.targets.iter().collect();
        if current.len() != self.targets.len() || current.iter().any(|t| !approved.contains(t)) {
            self.targets = current;
            self.changed = true;
            return Ok(false);
        }
        let mut failed = 0;
        let mut first = String::new();
        for (key, _) in &self.targets {
            if let Err(e) = kill(*key) {
                if failed == 0 {
                    first = format!("PID {} В· {}", key.0, crate::i18n::core(&e));
                }
                failed += 1;
            }
        }
        if failed > 0 {
            return Err(lf!(
                "Ended {} of {}. {}",
                "Р—Р°РІРµСЂС€РµРЅРѕ {} РёР· {}. {}",
                self.targets.len() - failed,
                self.targets.len(),
                first
            ));
        }
        Ok(true)
    }
}

pub struct RadonApp {
    settings: Settings,
    saved: Settings,
    failed_save: Option<Settings>,
    settings_warning: Option<String>,
    collector: Collector,
    details: DetailsWorker,
    snap: Arc<Snapshot>,
    section: Section,
    search: String,
    search_id: egui::Id,
    paused: bool,
    view: ProcView,
    selected: Option<procs::Key>,
    det: Option<ProcDetails>,
    det_pending: Option<procs::Key>,
    details_seq: u64,
    det_tab: Tab,
    confirm: Option<Confirm>,
    toast: Option<(String, Instant)>,
    elevated: bool,
    replaced: Option<String>,
    scroll_to: Option<usize>,
    icons: Icons,
    last_save: Instant,
    /// Start of the previous frame, for capping the frame rate without vsync
    last_frame: Instant,
    /// Title bar colors last sent to Windows: (dark, caption color).
    title_bar: Option<(bool, egui::Color32)>,
    /// Right-click on selected text: "Copy" without losing the selection.
    sel_menu: crate::selcopy::SelectionMenu,
    /// Reverse DNS is created when the "Network" tab is first opened
    dns: Option<radon_core::net::Resolver>,
    net_hist: crate::net_ui::History,
    shot: Option<crate::shot::Shot>,
    apps: crate::apps_ui::AppsPage,
    startup: crate::startup_ui::StartupPage,
    system: crate::system_ui::SystemPage,
    services: crate::services_ui::ServicesPage,
}

impl RadonApp {
    pub fn new(cc: &eframe::CreationContext<'_>, settings: Settings, warning: Option<String>) -> Self {
        if let Some(anon) = crate::shot::Anon::from_env() {
            cc.egui_ctx.add_plugin(anon);
        }
        theme::setup(&cc.egui_ctx);
        // RADON_SHOT_PALETTE=graphite|instrument overrides the setting in snapshot mode.
        let shot_palette = crate::shot::Shot::enabled()
            .then(|| std::env::var("RADON_SHOT_PALETTE").ok())
            .flatten();
        if shot_palette
            .as_deref()
            .map_or(settings.instrument, |p| p == "instrument")
        {
            theme::palette(&cc.egui_ctx, true);
        }
        if crate::shot::Shot::enabled()
            && let Ok(scale) = std::env::var("RADON_SHOT_SCALE")
            && let Ok(scale) = scale.parse::<f32>()
        {
            cc.egui_ctx.set_zoom_factor(scale.clamp(1., 2.));
        }
        theme::apply(&cc.egui_ctx, settings.theme);
        let ctx = cc.egui_ctx.clone();
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || ctx.request_repaint());
        let collector = Collector::spawn(Duration::from_millis(settings.interval_ms), notify.clone());
        let details = DetailsWorker::spawn(notify);
        Self {
            saved: settings.clone(),
            failed_save: None,
            settings_warning: warning,
            settings,
            collector,
            details,
            snap: Arc::new(Snapshot::default()),
            section: Section::Processes,
            search: String::new(),
            search_id: egui::Id::unique("search"),
            paused: false,
            view: ProcView::default(),
            selected: None,
            det: None,
            det_pending: None,
            details_seq: 0,
            det_tab: Tab::General,
            confirm: None,
            toast: None,
            elevated: radon_core::procinfo::current_process_elevated(),
            replaced: actions::taskmgr_replacement(),
            scroll_to: None,
            icons: Icons::new(&cc.egui_ctx),
            last_save: Instant::now(),
            last_frame: Instant::now(),
            title_bar: None,
            sel_menu: crate::selcopy::SelectionMenu::new(&cc.egui_ctx),
            dns: None,
            net_hist: Default::default(),
            shot: crate::shot::Shot::from_env(),
            apps: crate::apps_ui::AppsPage::new(&cc.egui_ctx),
            startup: crate::startup_ui::StartupPage::new(),
            system: crate::system_ui::SystemPage::new(&cc.egui_ctx),
            services: crate::services_ui::ServicesPage::new(),
        }
    }

    fn drain(&mut self) {
        if let Some(s) = self.collector.take_latest() {
            let manual = s.manual_seq != self.snap.manual_seq;
            if self.selected == s.history_key {
                self.net_hist.clone_from(&s.history);
            }
            self.snap = s;
            if manual {
                self.det = None;
                self.details_seq = self.snap.seq;
                self.request_details();
            }
        }
        while let Ok((seq, d)) = self.details.rx.try_recv() {
            if seq != self.details_seq {
                continue;
            }
            if Some((d.pid, d.create_time)) == self.det_pending {
                self.det_pending = None;
            }
            if Some((d.pid, d.create_time)) == self.selected {
                self.det = Some(d);
            }
        }
    }

    fn select(&mut self, k: procs::Key) {
        if self.selected == Some(k) {
            return;
        }
        self.selected = Some(k);
        self.collector.send(Cmd::Watch(Some(k)));
        self.det = None;
        self.net_hist.clear();
        self.request_details();
    }

    fn request_details(&mut self) {
        let Some(k) = self.selected else { return };
        let Some(p) = self.snap.get(k.0).filter(|p| p.key() == k) else {
            self.det_pending = None;
            return;
        };
        let path = p.info.path.clone();
        self.det_pending = Some(k);
        self.details_seq = self.snap.seq;
        self.details.request(
            self.details_seq,
            DetailsRequest {
                pid: k.0,
                create_time: k.1,
                path,
            },
        );
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn result(&mut self, what: &str, r: actions::ActionResult) {
        match r {
            Ok(()) => {
                self.collector.send(Cmd::AfterAction);
            }
            Err(e) => self.toast(format!("{what}: {}", crate::i18n::core(&e))),
        }
    }

    fn ask_kill(&mut self, key: procs::Key, tree: bool) {
        if let Some(targets) = Confirm::processes(&self.snap, key, tree) {
            self.confirm = Some(Confirm::new(targets.last().unwrap().1.clone(), tree, false, targets));
        } else {
            self.toast(crate::i18n::core(actions::STALE_PROCESS));
        }
    }

    fn apply(&mut self, ctx: &egui::Context, acts: Vec<Act>) {
        for a in acts {
            match a {
                Act::Select(k) => {
                    self.select(k);
                    self.scroll_to = self.view.row_of(&self.snap, k);
                }
                Act::Kill(k) => self.ask_kill(k, false),
                Act::KillTree(k) => self.ask_kill(k, true),
                Act::Suspend(key, resume) => {
                    let r = actions::suspend(key, resume);
                    self.result(
                        if resume {
                            l("Could not resume", "РќРµ СѓРґР°Р»РѕСЃСЊ РІРѕР·РѕР±РЅРѕРІРёС‚СЊ")
                        } else {
                            l("Could not suspend", "РќРµ СѓРґР°Р»РѕСЃСЊ РїСЂРёРѕСЃС‚Р°РЅРѕРІРёС‚СЊ")
                        },
                        r,
                    );
                }
                Act::Priority(key, class) => {
                    let r = actions::set_priority(key, class);
                    self.result(l("Could not change priority", "РќРµ СѓРґР°Р»РѕСЃСЊ СЃРјРµРЅРёС‚СЊ РїСЂРёРѕСЂРёС‚РµС‚"), r);
                    self.request_details();
                }
                Act::OpenLocation(p) => {
                    let r = actions::open_location(&p);
                    self.result(l("Could not open the location", "РќРµ СѓРґР°Р»РѕСЃСЊ РѕС‚РєСЂС‹С‚СЊ СЂР°СЃРїРѕР»РѕР¶РµРЅРёРµ"), r);
                }
                Act::Properties(p) => {
                    let r = actions::file_properties(&p);
                    self.result(l("Could not open properties", "РќРµ СѓРґР°Р»РѕСЃСЊ РѕС‚РєСЂС‹С‚СЊ СЃРІРѕР№СЃС‚РІР°"), r);
                }
                Act::Copy(s) => {
                    ctx.copy_text(s);
                    self.toast(l("Copied", "РЎРєРѕРїРёСЂРѕРІР°РЅРѕ"));
                }
                Act::Search(q) => {
                    let r = actions::search_web(&q);
                    self.result(l("Could not open the browser", "РќРµ СѓРґР°Р»РѕСЃСЊ РѕС‚РєСЂС‹С‚СЊ Р±СЂР°СѓР·РµСЂ"), r);
                }
                Act::SortBy(c) => {
                    if self.settings.sort == c {
                        self.settings.sort_desc = !self.settings.sort_desc;
                    } else {
                        self.settings.sort = c;
                        self.settings.sort_desc = c.default_desc();
                    }
                }
                Act::ToggleColumn(c) => {
                    if let Some(i) = self.settings.columns.iter().position(|x| *x == c) {
                        if c != Col::Name {
                            self.settings.columns.remove(i);
                            if self.settings.sort == c {
                                let fallback = if self.settings.columns.contains(&Col::Memory) {
                                    Col::Memory
                                } else {
                                    Col::Name
                                };
                                self.settings.sort = fallback;
                                self.settings.sort_desc = fallback.default_desc();
                            }
                        }
                    } else {
                        // Insert in Col::ALL order.
                        let pos = Col::ALL.iter().position(|x| *x == c).unwrap();
                        let at = self
                            .settings
                            .columns
                            .iter()
                            .position(|x| Col::ALL.iter().position(|y| y == x).unwrap() > pos)
                            .unwrap_or(self.settings.columns.len());
                        self.settings.columns.insert(at, c);
                    }
                }
                Act::ToggleNode(k) => self.view.toggle(k),
                Act::RestartAdmin => match actions::restart_as_admin() {
                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => self.toast(lf!(
                        "Could not restart: {}",
                        "РќРµ СѓРґР°Р»РѕСЃСЊ РїРµСЂРµР·Р°РїСѓСЃС‚РёС‚СЊ: {}",
                        crate::i18n::core(&e)
                    )),
                },
                Act::MoveColumn(c, to) => {
                    let cols = &mut self.settings.columns;
                    if let Some(from) = cols.iter().position(|x| *x == c) {
                        let to = if to > from { to - 1 } else { to };
                        let c = cols.remove(from);
                        cols.insert(to.min(cols.len()), c);
                    }
                }
                Act::ColumnWidth(c, w) => {
                    self.settings.widths.insert(c, w.round());
                }
            }
        }
    }

    fn finish_check(&mut self) {
        let Some(c) = self.confirm.as_mut() else { return };
        let Some(rx) = c.checking.as_ref() else { return };
        let current = match rx.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Ok(Some((snap, list))) => match list {
                Some(list) => crate::apps_ui::current_tree(&snap, &list, c.root()),
                None => Confirm::processes(&snap, c.root(), c.tree),
            },
            _ => None,
        };
        c.checking = None;
        let result = c.execute(current, actions::kill);
        if matches!(result, Ok(false)) {
            return;
        }
        self.confirm = None;
        if let Err(msg) = result {
            self.toast(msg);
        }
        self.collector.send(Cmd::AfterAction);
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        // Shortcuts of the "Processes" section. Other sections handle their own keys,
        // so nothing is intercepted here while another section is open.
        if self.section != Section::Processes {
            return;
        }
        // While any text field has focus, Space, Del and the arrow keys belong to the field.
        let typing = ctx.text_edit_focused();
        let (find, refresh, del, space, up, down, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND, Key::F),
                i.consume_key(Modifiers::NONE, Key::F5),
                !typing && i.consume_key(Modifiers::NONE, Key::Delete),
                !typing && i.consume_key(Modifiers::NONE, Key::Space),
                !typing && i.consume_key(Modifiers::NONE, Key::ArrowUp),
                !typing && i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if find {
            ctx.memory_mut(|m| m.request_focus(self.search_id));
        }
        if esc && !typing {
            // Esc outside the search box clears the selection and closes the details panel.
            self.selected = None;
            self.collector.send(Cmd::Watch(None));
            self.det = None;
        }
        if esc && typing {
            self.search.clear();
            ctx.memory_mut(|m| m.surrender_focus(self.search_id));
        }
        if refresh {
            self.collector.send(Cmd::RefreshNow);
        }
        if space {
            self.set_paused(!self.paused);
        }
        if self.section == Section::Processes {
            if del && let Some(k) = self.selected {
                self.ask_kill(k, false);
            }
            if up || down {
                self.view.rebuild(&self.snap, &self.settings, &self.search);
                let cur = self.selected.and_then(|k| self.view.row_of(&self.snap, k));
                let n = self.view.len();
                if n > 0 {
                    let next = match cur {
                        Some(i) if up => i.saturating_sub(1),
                        Some(i) => (i + 1).min(n - 1),
                        None => 0,
                    };
                    if let Some(k) = self.view.key_at(&self.snap, next) {
                        self.select(k);
                        self.scroll_to = Some(next);
                    }
                }
            }
        }
    }

    /// Snapshot mode: select the process, tab, section and theme from environment variables.
    fn shot_setup(&mut self, ctx: &egui::Context, sh: &crate::shot::Shot) {
        match sh.lang.as_deref() {
            Some("ru") => crate::i18n::set(crate::i18n::Language::Russian),
            Some("en") => crate::i18n::set(crate::i18n::Language::English),
            _ => {}
        }
        match sh.theme.as_deref() {
            Some("dark") => ctx.set_theme(egui::ThemePreference::Dark),
            Some("light") => ctx.set_theme(egui::ThemePreference::Light),
            _ => {}
        }
        if let Some(sec) = sh.section.as_deref() {
            self.section = match sec {
                "apps" => Section::Apps,
                "services" => Section::Services,
                "startup" => Section::Startup,
                "system" => Section::System,
                "settings" => Section::Settings,
                _ => Section::Processes,
            };
        }
        if let Some(name) = sh.select.as_deref() {
            let best = self
                .snap
                .procs
                .iter()
                .filter(|p| p.raw.name.eq_ignore_ascii_case(name))
                .max_by_key(|p| p.raw.private_ws)
                .map(|p| p.key());
            if let Some(k) = best {
                self.select(k);
                self.scroll_to = self.view.row_of(&self.snap, k);
            }
        }
        self.det_tab = match sh.tab.as_deref() {
            Some("origin") => Tab::Origin,
            Some("resources") => Tab::Resources,
            Some("modules") => Tab::Modules,
            Some("network") => Tab::Network,
            _ => Tab::General,
        };
    }

    fn set_paused(&mut self, p: bool) {
        self.paused = p;
        self.collector.send(Cmd::SetPaused(p));
    }

    fn nav(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        for sec in Section::ALL {
            self.nav_item(ui, sec);
        }
        // "Settings" is pinned to the bottom of the section column, with a line above it.
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            self.nav_item(ui, Section::Settings);
            let t = theme::t(ui);
            let r = ui.max_rect();
            ui.painter()
                .hline(r.x_range(), ui.cursor().bottom() + 0.5, egui::Stroke::new(1.0, t.line));
        });
    }

    /// An 84Г—56 section column item: a 20 px icon above an 11 px caption.
    fn nav_item(&mut self, ui: &mut egui::Ui, sec: Section) {
        let t = theme::t(ui);
        let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), size::NAV_ITEM), egui::Sense::click());
        let selected = self.section == sec;
        let p = ui.painter();
        if selected {
            p.rect_filled(rect, 0.0, t.sel);
            p.rect_filled(
                egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
                0.0,
                t.accent,
            );
        } else if r.hovered() {
            p.rect_filled(rect, 0.0, t.hover);
        }
        widgets::focus(p, t, &r);
        let color = if selected { t.seltext } else { t.weak };
        let icon = egui::Rect::from_center_size(rect.center() - egui::vec2(0.0, 8.0), egui::vec2(20.0, 20.0));
        glyphs::paint(p, icon, sec.icon(), color);
        p.text(
            rect.center() + egui::vec2(0.0, 13.0),
            egui::Align2::CENTER_CENTER,
            sec.title(),
            egui::FontId::proportional(11.0),
            color,
        );
        if r.clicked() {
            self.section = sec;
        }
    }

    /// Status bar cell: 12 px padding and a line on the right.
    fn status_item(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
        let t = theme::t(ui);
        ui.add_space(10.0);
        add(ui);
        ui.add_space(10.0);
        let x = ui.cursor().left() - ui.spacing().item_spacing.x / 2.0 + 3.0;
        let r = ui.max_rect();
        ui.painter().vline(x, r.y_range(), egui::Stroke::new(1.0, t.line));
    }

    fn status(&mut self, ui: &mut egui::Ui) {
        let s = self.snap.clone();
        let t = theme::t(ui);
        let weak = |text: &str| RichText::new(text).size(size::SMALL).color(t.weak);
        let val = |text: String| RichText::new(text).font(theme::mono(size::MONO)).color(t.text);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if self.paused {
                Self::status_item(ui, |ui| {
                    glyphs::show(ui, Glyph::Pause, 12., t.amber);
                    ui.label(
                        RichText::new(lf!("Paused В· {}", "РџР°СѓР·Р° В· {}", s.timestamp()))
                            .size(12.0)
                            .color(t.amber),
                    );
                });
            }
            if let Some((msg, at)) = &self.toast
                && at.elapsed() < Duration::from_secs(6)
            {
                let msg = msg.clone();
                Self::status_item(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&msg).size(12.0).color(t.red)).truncate())
                        .on_hover_text(msg);
                });
                ui.ctx().request_repaint_after(Duration::from_secs(6));
                return;
            }
            Self::status_item(ui, |ui| {
                ui.label(weak(l("CPU", "Р¦Рџ")))
                    .on_hover_ui(|ui| procs::cpu_hint(ui, &s, self.selected, self.settings.diagnostics));
                widgets::meter(ui, s.cpu_total / 100.0);
                ui.label(val(if s.system_delta.is_some() {
                    fmt::pct(s.cpu_total)
                } else {
                    "вЂ”".into()
                }));
            });
            if ui.available_width() > 390.
                && let Some(g) = s.gpu_total
            {
                Self::status_item(ui, |ui| {
                    ui.label(weak(l("GPU", "Р“Рџ")));
                    widgets::meter(ui, g / 100.0);
                    ui.label(val(fmt::pct(g)));
                });
            }
            let frac = if s.mem_total > 0 {
                s.mem_used as f32 / s.mem_total as f32
            } else {
                0.0
            };
            Self::status_item(ui, |ui| {
                ui.label(weak(l("Memory", "РџР°РјСЏС‚СЊ")));
                widgets::meter(ui, frac);
                if ui.available_width() < 260. {
                    ui.label(val(fmt::pct(frac * 100.)));
                } else {
                    ui.label(val(lf!(
                        "{} of {} ({:.0}%)",
                        "{} РёР· {} ({:.0} %)",
                        fmt::bytes(s.mem_used),
                        fmt::bytes(s.mem_total),
                        frac * 100.0
                    )));
                }
            });
            if ui.available_width() > 190. {
                Self::status_item(ui, |ui| {
                    ui.label(weak(l("Processes:", "РџСЂРѕС†РµСЃСЃРѕРІ:")));
                    ui.label(val(s.procs.len().to_string()));
                });
            }
            if ui.available_width() > 190. {
                Self::status_item(ui, |ui| {
                    ui.label(weak(l("Threads:", "РџРѕС‚РѕРєРѕРІ:")));
                    ui.label(val(fmt::num(s.threads_total)));
                });
            }
            if ui.available_width() < 245. {
                if ui.available_width() > 38. {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let r = widgets::tool_button(ui, Some(Glyph::Shield), None, self.elevated, false);
                        if self.elevated {
                            r.on_hover_text(l("Administrator", "РђРґРјРёРЅРёСЃС‚СЂР°С‚РѕСЂ"));
                        } else if r
                            .on_hover_text(l("Restart as administrator", "РџРµСЂРµР·Р°РїСѓСЃС‚РёС‚СЊ РѕС‚ Р°РґРјРёРЅРёСЃС‚СЂР°С‚РѕСЂР°"))
                            .clicked()
                        {
                            self.apply(ui.ctx(), vec![Act::RestartAdmin]);
                        }
                    });
                }
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(12.0);
                if self.elevated {
                    ui.label(
                        RichText::new(l("Administrator", "РђРґРјРёРЅРёСЃС‚СЂР°С‚РѕСЂ"))
                            .size(size::SMALL)
                            .color(t.text),
                    );
                    glyphs::show(ui, Glyph::Shield, 14.0, t.weak);
                } else {
                    let r = ui
                        .add(
                            egui::Label::new(
                                RichText::new(l("Restart as administrator", "РџРµСЂРµР·Р°РїСѓСЃС‚РёС‚СЊ РѕС‚ Р°РґРјРёРЅРёСЃС‚СЂР°С‚РѕСЂР°"))
                                    .size(12.0)
                                    .color(t.accent),
                            )
                            .sense(egui::Sense::click()),
                        )
                        .on_hover_text(l(
                            "Unlocks paths, command lines, traffic and actions for system processes",
                            "РћС‚РєСЂРѕРµС‚ РїСѓС‚Рё, РєРѕРјР°РЅРґРЅС‹Рµ СЃС‚СЂРѕРєРё, С‚СЂР°С„РёРє Рё РґРµР№СЃС‚РІРёСЏ РґР»СЏ СЃРёСЃС‚РµРјРЅС‹С… РїСЂРѕС†РµСЃСЃРѕРІ",
                        ));
                    glyphs::show(ui, Glyph::Shield, 14.0, t.weak);
                    if r.clicked() {
                        match actions::restart_as_admin() {
                            Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                            Err(e) => self.toast(lf!(
                                "Could not restart: {}",
                                "РќРµ СѓРґР°Р»РѕСЃСЊ РїРµСЂРµР·Р°РїСѓСЃС‚РёС‚СЊ: {}",
                                crate::i18n::core(&e)
                            )),
                        }
                    }
                }
                let x = ui.cursor().right() - 9.0;
                ui.painter()
                    .vline(x, ui.max_rect().y_range(), egui::Stroke::new(1.0, t.line));
            });
        });
    }

    fn search_field(&mut self, ui: &mut egui::Ui, width: f32) {
        let t = theme::t(ui);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, size::CONTROL), egui::Sense::hover());
        let focused = ui.ctx().memory(|m| m.has_focus(self.search_id));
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
        // In a narrow field the Ctrl+F hint does not fit, so it is not drawn.
        if self.search.is_empty() && width >= 220.0 {
            ui.painter().galley(
                egui::pos2(rect.right() - 8.0 - kbd_w, rect.center().y - kbd.size().y / 2.0),
                kbd,
                t.faint,
            );
        }
        let edit_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 27.0, rect.top() + 1.0),
            egui::pos2(
                rect.right() - if width >= 220.0 { 12.0 + kbd_w } else { 6.0 },
                rect.bottom() - 1.0,
            ),
        );
        let hint = if width < 230.0 {
            l("Search", "РџРѕРёСЃРє")
        } else {
            l("Search: name, PID or path", "РџРѕРёСЃРє: РёРјСЏ, PID РёР»Рё РїСѓС‚СЊ")
        };
        ui.place(
            edit_rect,
            egui::TextEdit::singleline(&mut self.search)
                .id(self.search_id)
                .frame(egui::Frame::NONE)
                .hint_text(RichText::new(hint).size(12.0).color(t.faint))
                .font(egui::FontId::proportional(12.0))
                .align(egui::Align2::LEFT_CENTER)
                .margin(egui::Margin::ZERO),
        );
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let t = theme::t(ui);
        let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), size::TOOLBAR), egui::Sense::hover());
        ui.painter().rect_filled(bar, 0.0, t.panel);
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, egui::Stroke::new(1.0, t.line));
        let inner = bar.shrink2(egui::vec2(6.0, 0.0));
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let available = ui.available_width();
                if available < 400. {
                    self.search_field(ui, (available - 52.).max(60.));
                    let menu = widgets::tool_button(ui, Some(Glyph::Columns), None, false, true);
                    egui::Popup::menu(&menu).show(|ui| {
                        ui.checkbox(&mut self.settings.tree, l("Tree", "Р”РµСЂРµРІРѕ"));
                        if ui
                            .button(if self.paused {
                                l("Resume", "РџСЂРѕРґРѕР»Р¶РёС‚СЊ")
                            } else {
                                l("Pause", "РџР°СѓР·Р°")
                            })
                            .clicked()
                        {
                            self.set_paused(!self.paused);
                        }
                        if ui.button(l("Refresh once (F5)", "РћР±РЅРѕРІРёС‚СЊ РѕРґРёРЅ СЂР°Р· (F5)")).clicked() {
                            self.collector.send(Cmd::RefreshNow);
                            ui.close();
                        }
                        ui.menu_button(l("Interval", "РРЅС‚РµСЂРІР°Р»"), |ui| self.intervals(ui));
                        ui.menu_button(l("Columns", "РЎС‚РѕР»Р±С†С‹"), |ui| {
                            procs::columns_menu(ui, &self.settings.columns, acts)
                        });
                    });
                    return;
                }
                let compact = available < 540.;
                let width = if compact { available - 285. } else { available - 470. };
                self.search_field(ui, width.clamp(105., 240.));
                if widgets::tool_button(
                    ui,
                    Some(Glyph::Processes),
                    (!compact).then(|| l("Tree", "Р”РµСЂРµРІРѕ")),
                    self.settings.tree,
                    false,
                )
                .on_hover_text(l(
                    "Show which process started which",
                    "РџРѕРєР°Р·Р°С‚СЊ, РєР°РєРѕР№ РїСЂРѕС†РµСЃСЃ РєР°РєРѕР№ Р·Р°РїСѓСЃС‚РёР»",
                ))
                .clicked()
                {
                    self.settings.tree = !self.settings.tree;
                }
                let cols = widgets::tool_button(
                    ui,
                    Some(Glyph::Columns),
                    (!compact).then(|| l("Columns", "РЎС‚РѕР»Р±С†С‹")),
                    false,
                    true,
                )
                .on_hover_text(l("Columns", "РЎС‚РѕР»Р±С†С‹"));
                egui::Popup::menu(&cols).show(|ui| procs::columns_menu(ui, &self.settings.columns, acts));

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let pause_glyph = if self.paused { Glyph::Play } else { Glyph::Pause };
                    if widgets::tool_button(ui, Some(pause_glyph), None, self.paused, false)
                        .on_hover_text(if self.paused {
                            l("Resume (Space)", "РџСЂРѕРґРѕР»Р¶РёС‚СЊ (РџСЂРѕР±РµР»)")
                        } else {
                            l("Pause (Space)", "РџР°СѓР·Р° (РџСЂРѕР±РµР»)")
                        })
                        .clicked()
                    {
                        self.set_paused(!self.paused);
                    }
                    if self.paused
                        && widgets::tool_button(ui, Some(Glyph::Refresh), Some("F5"), false, false)
                            .on_hover_text(l("Refresh once", "РћР±РЅРѕРІРёС‚СЊ РѕРґРёРЅ СЂР°Р·"))
                            .clicked()
                    {
                        self.collector.send(Cmd::RefreshNow);
                    }
                    let iv = self.settings.interval_ms;
                    let ivb = widgets::tool_button(ui, Some(Glyph::Refresh), Some(&interval_name(iv)), false, true)
                        .on_hover_text(l("How often to refresh", "РљР°Рє С‡Р°СЃС‚Рѕ РѕР±РЅРѕРІР»СЏС‚СЊ РґР°РЅРЅС‹Рµ"));
                    egui::Popup::menu(&ivb).show(|ui| self.intervals(ui));
                    if ui.available_width() > 94. {
                        ui.label(RichText::new(l("Refresh", "РћР±РЅРѕРІР»РµРЅРёРµ")).size(12.0).color(t.weak));
                    }
                });
            },
        );
    }

    fn intervals(&mut self, ui: &mut egui::Ui) {
        let before = self.settings.interval_ms;
        for ms in [500, 1000, 2000, 5000] {
            ui.selectable_value(&mut self.settings.interval_ms, ms, interval_name(ms));
        }
        if before != self.settings.interval_ms {
            self.collector
                .send(Cmd::SetInterval(Duration::from_millis(self.settings.interval_ms)));
        }
    }

    /// Settings page row: section name on the left (200 px), options on the right, a line below.
    fn settings_row(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
        let t = theme::t(ui);
        let left = ui.cursor().left();
        let top = ui.cursor().top();
        let full = ui.available_width();
        let r = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let (title_rect, _) = ui.allocate_exact_size(egui::vec2(200.0, 34.0), egui::Sense::hover());
                ui.painter().text(
                    title_rect.left_top() + egui::vec2(12.0, 10.0),
                    egui::Align2::LEFT_TOP,
                    title,
                    egui::FontId::proportional(size::TEXT),
                    t.weak,
                );
                ui.vertical(|ui| {
                    ui.add_space(6.0);
                    egui::Frame::new()
                        .inner_margin(egui::Margin {
                            left: 12,
                            right: 12,
                            top: 0,
                            bottom: 8,
                        })
                        .show(ui, add);
                });
            })
            .response;
        let bottom = r.rect.bottom();
        let p = ui.painter();
        p.vline(left + 200.5, top..=bottom, egui::Stroke::new(1.0, t.sep));
        p.hline(left..=left + full, bottom + 0.5, egui::Stroke::new(1.0, t.sep));
    }

    /// Settings page (the "Settings" item at the bottom of the section column).
    fn settings_page(&mut self, ui: &mut egui::Ui) {
        let t = theme::t(ui);
        // 36 px header, like the toolbar.
        let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), size::TOOLBAR), egui::Sense::hover());
        ui.painter().rect_filled(bar, 0.0, t.panel);
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, egui::Stroke::new(1.0, t.line));
        ui.painter().text(
            bar.left_center() + egui::vec2(12.0, 0.0),
            egui::Align2::LEFT_CENTER,
            l("Settings", "РќР°СЃС‚СЂРѕР№РєРё"),
            theme::semibold(13.5),
            t.text,
        );
        let hint = |ui: &mut egui::Ui, text: &str| {
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.add(egui::Label::new(RichText::new(text).size(size::SMALL).color(t.weak)).wrap());
            });
        };

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;

            Self::settings_row(ui, l("Language", "РЇР·С‹Рє"), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 24.0;
                    use crate::i18n::Language;
                    for (lang, name) in [(Language::English, "English"), (Language::Russian, "Р СѓСЃСЃРєРёР№")] {
                        if widgets::radio(ui, self.settings.language == lang, name).clicked() {
                            self.settings.language = lang;
                            crate::i18n::set(lang);
                        }
                    }
                });
            });

            Self::settings_row(ui, l("Theme", "РўРµРјР°"), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 24.0;
                    for (th, name) in [
                        (Theme::System, l("Same as Windows", "РљР°Рє РІ Windows")),
                        (Theme::Light, l("Light", "РЎРІРµС‚Р»Р°СЏ")),
                        (Theme::Dark, l("Dark", "РўС‘РјРЅР°СЏ")),
                    ] {
                        if widgets::radio(ui, self.settings.theme == th, name).clicked() {
                            self.settings.theme = th;
                            theme::apply(ui.ctx(), th);
                        }
                    }
                });
            });

            Self::settings_row(ui, l("Palette", "РџР°Р»РёС‚СЂР°"), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 24.0;
                    for (old, name) in [(false, l("Graphite", "Р“СЂР°С„РёС‚")), (true, l("Instrument", "РџСЂРёР±РѕСЂ"))]
                    {
                        if widgets::radio(ui, self.settings.instrument == old, name).clicked() {
                            self.settings.instrument = old;
                            theme::palette(ui.ctx(), old);
                        }
                    }
                });
            });
            Self::settings_row(ui, l("Row colors", "Р¦РІРµС‚ СЃС‚СЂРѕРє"), |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    if widgets::check(
                        ui,
                        self.settings.kind_colors,
                        l("Color processes by kind", "Р Р°СЃРєСЂР°С€РёРІР°С‚СЊ РїСЂРѕС†РµСЃСЃС‹ РїРѕ С‚РёРїСѓ"),
                        true,
                    )
                    .clicked()
                    {
                        self.settings.kind_colors = !self.settings.kind_colors;
                    }
                    let dark = ui.visuals().dark_mode;
                    for k in procs::Kind::ALL {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(28.0, 14.0), egui::Sense::hover());
                            ui.painter().rect_filled(r, 2.0, t.bg);
                            ui.painter().rect_filled(r, 2.0, k.tint(dark));
                            ui.painter().rect_filled(
                                egui::Rect::from_min_size(r.min, egui::vec2(3.0, r.height())),
                                0.0,
                                k.color(),
                            );
                            ui.add_space(8.0);
                            ui.label(RichText::new(k.name()).size(12.0).color(t.weak));
                        });
                    }
                    ui.label(
                        RichText::new(l(
                            "Your own programs have no color. \"Administrator\" is marked only when UAC is on.",
                            "Р’Р°С€Рё РѕР±С‹С‡РЅС‹Рµ РїСЂРѕРіСЂР°РјРјС‹ Р±РµР· С†РІРµС‚Р°. В«РћС‚ Р°РґРјРёРЅРёСЃС‚СЂР°С‚РѕСЂР°В» РѕС‚РјРµС‡Р°РµС‚СЃСЏ, С‚РѕР»СЊРєРѕ РµСЃР»Рё РІРєР»СЋС‡С‘РЅ UAC.",
                        ))
                        .size(12.0)
                        .color(t.faint),
                    );
                });
            });
            Self::settings_row(ui, l("Diagnostics", "Р”РёР°РіРЅРѕСЃС‚РёРєР°"), |ui| {
                if widgets::check(
                    ui,
                    self.settings.diagnostics,
                    l("Raw CPU deltas in tooltip", "РСЃС…РѕРґРЅС‹Рµ РґРµР»СЊС‚С‹ Р¦Рџ РІ РїРѕРґСЃРєР°Р·РєРµ"),
                    true,
                )
                .clicked()
                {
                    self.settings.diagnostics = !self.settings.diagnostics;
                }
            });
            Self::settings_row(
                ui,
                l("Task Manager replacement", "Р—Р°РјРµРЅР° РґРёСЃРїРµС‚С‡РµСЂР° Р·Р°РґР°С‡"),
                |ui| {
                    let exe = std::env::current_exe()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    let ours = self
                        .replaced
                        .as_deref()
                        .is_some_and(|v| v.to_lowercase().contains(&exe.to_lowercase()));
                    let r = widgets::check(
                        ui,
                        ours,
                        l(
                            "Open Radon instead of Windows Task Manager",
                            "РћС‚РєСЂС‹РІР°С‚СЊ Radon РІРјРµСЃС‚Рѕ РґРёСЃРїРµС‚С‡РµСЂР° Р·Р°РґР°С‡ Windows",
                        ),
                        self.elevated,
                    );
                    if r.clicked() {
                        let on = !ours;
                        match actions::set_taskmgr_replacement(on) {
                            Ok(()) => {
                                self.replaced = actions::taskmgr_replacement();
                                self.toast(if on {
                                    l(
                                        "Done: Ctrl+Shift+Esc now opens Radon. Don't move radon.exe",
                                        "Р“РѕС‚РѕРІРѕ: Ctrl+Shift+Esc С‚РµРїРµСЂСЊ РѕС‚РєСЂС‹РІР°РµС‚ Radon. РќРµ РїРµСЂРµРјРµС‰Р°Р№С‚Рµ radon.exe",
                                    )
                                } else {
                                    l("Windows Task Manager restored", "РЎС‚Р°РЅРґР°СЂС‚РЅС‹Р№ РґРёСЃРїРµС‚С‡РµСЂ Р·Р°РґР°С‡ РІРѕР·РІСЂР°С‰С‘РЅ")
                                });
                            }
                            Err(e) => self.toast(lf!(
                                "Could not change: {}",
                                "РќРµ СѓРґР°Р»РѕСЃСЊ РёР·РјРµРЅРёС‚СЊ: {}",
                                crate::i18n::core(&e)
                            )),
                        }
                    }
                    hint(
                        ui,
                        if self.elevated {
                            l(
                                "Ctrl+Shift+Esc, Ctrl+Alt+Del and the taskbar menu will open Radon.",
                                "Ctrl+Shift+Esc, Ctrl+Alt+Del Рё РјРµРЅСЋ РїР°РЅРµР»Рё Р·Р°РґР°С‡ Р±СѓРґСѓС‚ РѕС‚РєСЂС‹РІР°С‚СЊ Radon.",
                            )
                        } else {
                            l(
                                "Needs administrator rights: restart Radon as administrator.",
                                "РќСѓР¶РЅС‹ РїСЂР°РІР° Р°РґРјРёРЅРёСЃС‚СЂР°С‚РѕСЂР°: РїРµСЂРµР·Р°РїСѓСЃС‚РёС‚Рµ Radon РѕС‚ Р°РґРјРёРЅРёСЃС‚СЂР°С‚РѕСЂР°.",
                            )
                        },
                    );
                    if let Some(v) = &self.replaced
                        && !ours
                    {
                        hint(
                            ui,
                            &lf!(
                                "Task Manager is currently replaced by: {v}",
                                "РЎРµР№С‡Р°СЃ РґРёСЃРїРµС‚С‡РµСЂ Р·Р°РјРµРЅС‘РЅ РЅР°: {v}"
                            ),
                        );
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space(20.0);
                        if widgets::tool_button(
                            ui,
                            None,
                            Some(l("Open Windows Task Manager", "РћС‚РєСЂС‹С‚СЊ СЃС‚Р°РЅРґР°СЂС‚РЅС‹Р№ РґРёСЃРїРµС‚С‡РµСЂ Р·Р°РґР°С‡")),
                            false,
                            false,
                        )
                        .clicked()
                        {
                            let r = actions::open_real_taskmgr(self.elevated);
                            self.result(l("Could not open", "РќРµ СѓРґР°Р»РѕСЃСЊ РѕС‚РєСЂС‹С‚СЊ"), r);
                        }
                    });
                },
            );

            Self::settings_row(ui, l("Network", "РЎРµС‚СЊ"), |ui| {
                let dns = self.settings.reverse_dns;
                if widgets::check(
                    ui,
                    dns,
                    l(
                        "Resolve host names of connections",
                        "РћРїСЂРµРґРµР»СЏС‚СЊ РёРјРµРЅР° СѓР·Р»РѕРІ РІ СЃРѕРµРґРёРЅРµРЅРёСЏС…",
                    ),
                    true,
                )
                .clicked()
                {
                    self.settings.reverse_dns = !dns;
                    if !self.settings.reverse_dns {
                        self.dns = None;
                    }
                }
                hint(
                    ui,
                    l(
                        "Reverse DNS for addresses on the Network tab. This is the only network request Radon makes.",
                        "РћР±СЂР°С‚РЅС‹Р№ DNS РґР»СЏ Р°РґСЂРµСЃРѕРІ РЅР° РІРєР»Р°РґРєРµ В«РЎРµС‚СЊВ». Р­С‚Рѕ РµРґРёРЅСЃС‚РІРµРЅРЅС‹Р№ СЃРµС‚РµРІРѕР№ Р·Р°РїСЂРѕСЃ Radon.",
                    ),
                );
            });

            Self::settings_row(ui, l("About", "Рћ РїСЂРѕРіСЂР°РјРјРµ"), |ui| {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("Radon {}", env!("CARGO_PKG_VERSION")))
                        .font(theme::mono(size::MONO))
                        .color(t.text),
                );
            });
            if let Some(g) = crate::renderer::graphics() {
                Self::settings_row(ui, l("Graphics", "Р“СЂР°С„РёРєР°"), |ui| {
                    ui.add_space(4.0);
                    ui.label(RichText::new(g).size(size::TEXT).color(t.text));
                });
            }
        });
    }
}

fn interval_name(ms: u64) -> String {
    match ms {
        500 => l("0.5 s", "0,5 СЃ").into(),
        x => lf!("{} s", "{} СЃ", x / 1000),
    }
}

impl eframe::App for RadonApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Vsync is off (Intel's OpenGL driver spins a core waiting for it), so frames are paced
        // here. Clicks, keys and the wheel are drawn at once: waiting would only add latency.
        // Plain mouse movement and repaint requests are capped at 60 frames a second, so moving
        // the mouse over the window does not turn into hundreds of frames.
        // In software rendering (WARP, e.g. a VM without 3D) a full frame costs ~0.3 s of CPU:
        // repaints that no input asked for are limited to one a second there.
        let frame = if crate::renderer::software() {
            Duration::from_millis(1000)
        } else {
            Duration::from_micros(16_667)
        };
        let user_input = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key { .. }
                        | egui::Event::Text(_)
                        | egui::Event::MouseWheel { .. }
                        | egui::Event::PointerButton { .. }
                        | egui::Event::Copy
                        | egui::Event::Cut
                        | egui::Event::Paste(_)
                )
            })
        });
        let since = self.last_frame.elapsed();
        if !user_input && since < frame {
            std::thread::sleep(frame - since);
        }
        self.last_frame = Instant::now();
    }

    /// Debug mode: injects mouse movements (dragging a column border).
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if let Some(sh) = &mut self.shot {
            if let Some((col, dx)) = sh.wants_drag().cloned()
                && let Some(r) = self.view.header_rect(&col)
            {
                let from = egui::pos2(r.right(), r.center().y);
                sh.start_drag(from, from + egui::vec2(dx, 0.0));
            }
            if let Some(e) = sh.next_event() {
                raw.events.push(e);
            }
        }
        self.sel_menu.input(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let frame_start = Instant::now();
        let ctx = ui.ctx().clone();
        self.drain();
        self.icons.poll(&ctx);
        // The System page keeps sampling in the background (not while minimized). Process counts
        // come from the process collector while it runs at a short interval.
        let counts = (!self.paused && self.settings.interval_ms <= 2000 && !self.snap.procs.is_empty())
            .then(|| (self.snap.procs.len(), self.snap.threads_total, self.snap.handles_total));
        self.system.tick(&ctx, self.section == Section::System, counts);
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let flags = &self.collector.flags;
        if flags.minimized.swap(minimized, Ordering::Relaxed) && !minimized {
            // Nothing was sent while minimized: get fresh data right away.
            self.collector.send(Cmd::Restore);
        }
        let net_tab = self.section == Section::Processes && self.selected.is_some() && self.det_tab == Tab::Network;
        let net_col = self.section == Section::Processes && self.settings.columns.contains(&Col::Net);
        flags.want_traffic.store(net_tab || net_col, Ordering::Relaxed);
        flags.want_conns.store(net_tab, Ordering::Relaxed);
        if net_tab && self.settings.reverse_dns && self.dns.is_none() {
            let c = ctx.clone();
            self.dns = Some(radon_core::net::Resolver::new(Arc::new(move || c.request_repaint())));
        }
        // A newer regular snapshot may already show that the root is gone.
        if self
            .confirm
            .as_ref()
            .is_some_and(|c| self.snap.get(c.root().0).is_none_or(|p| p.key() != c.root()))
        {
            self.confirm = None;
            self.toast(crate::i18n::core(actions::STALE_PROCESS));
        }
        self.finish_check();
        if self.confirm.is_none() && self.settings_warning.is_none() && self.shot.is_none() {
            self.keyboard(&ctx);
        }

        let t = theme::t(ui);
        let want = (ui.visuals().dark_mode, t.panel);
        if self.title_bar != Some(want) {
            self.title_bar = Some(want);
            title_bar(frame, want.0, t.panel, t.text);
        }
        egui::Panel::left("nav")
            .resizable(false)
            .exact_size(size::SIDEBAR)
            .frame(egui::Frame::new().fill(t.side))
            .show(ui, |ui| self.nav(ui));
        egui::Panel::bottom("status")
            .resizable(false)
            .exact_size(size::STATUS)
            .frame(egui::Frame::new().fill(t.panel))
            .show(ui, |ui| self.status(ui));

        let mut acts = Vec::new();
        if self.section == Section::Processes {
            if let Some(k) = self.selected {
                let snap = self.snap.clone();
                let loading = self.det_pending == Some(k);
                egui::Panel::right("details")
                    .resizable(true)
                    .default_size(size::DETAILS)
                    .size_range(280.0..=(ui.available_width() - 156.).clamp(280., 760.))
                    .frame(egui::Frame::new().fill(t.panel))
                    .show(ui, |ui| {
                        details_ui::show(
                            ui,
                            &mut self.det_tab,
                            &snap,
                            k,
                            self.det.as_ref(),
                            loading,
                            &self.net_hist,
                            self.dns.as_ref(),
                            &mut self.icons,
                            &mut acts,
                        );
                    });
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(t.bg))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    self.toolbar(ui, &mut acts);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    if self.snap.seq == 0 {
                        ui.centered_and_justified(widgets::loading);
                    } else {
                        let snap = self.snap.clone();
                        let scroll = self.scroll_to.take();
                        egui::ScrollArea::horizontal().auto_shrink(false).show(ui, |ui| {
                            let width = self
                                .settings
                                .columns
                                .iter()
                                .map(|c| self.settings.widths.get(c).copied().unwrap_or_else(|| c.width()) + 16.)
                                .sum::<f32>();
                            ui.set_min_width(width + 18.);
                            self.view.show(
                                ui,
                                &snap,
                                &self.settings,
                                &self.search,
                                self.selected,
                                scroll,
                                &mut self.icons,
                                &mut acts,
                            );
                        });
                    }
                });
        } else if self.section == Section::Settings {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(t.bg))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    self.settings_page(ui);
                });
        } else if self.section == Section::Apps {
            let snap = self.snap.clone();
            let mut go = None;
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(t.bg))
                .show(ui, |ui| {
                    go = self.apps.show(ui, &snap, &mut self.icons, self.confirm.is_some())
                });
            if let Some(crate::apps_ui::AppsAction::EndTree(name, targets)) = go {
                self.confirm = Some(Confirm::new(name, true, true, targets));
            } else if let Some(crate::apps_ui::AppsAction::GoToProcess(pid)) = go
                && let Some(k) = self.snap.get(pid).map(|p| p.key())
            {
                self.section = Section::Processes;
                self.view.rebuild(&self.snap, &self.settings, &self.search);
                self.select(k);
                self.scroll_to = self.view.row_of(&self.snap, k);
            }
        } else if self.section == Section::Services {
            let mut go = None;
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(t.bg))
                .show(ui, |ui| {
                    go = self.services.show(ui, &mut self.icons, self.elevated);
                });
            if let Some(pid) = go
                && let Some(k) = self.snap.get(pid).map(|p| p.key())
            {
                self.section = Section::Processes;
                self.view.rebuild(&self.snap, &self.settings, &self.search);
                self.select(k);
                self.scroll_to = self.view.row_of(&self.snap, k);
            }
        } else if self.section == Section::Startup {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(t.bg))
                .show(ui, |ui| self.startup.show(ui, &mut self.icons, self.elevated));
        } else if self.section == Section::System {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(t.bg))
                .show(ui, |ui| self.system.show(ui, &mut self.settings.system));
        } else {
            let text = self.section.planned();
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(t.bg))
                .show(ui, |ui| {
                    // The section is not ready yet: the logo and one line about when it will arrive.
                    let c = ui.max_rect().center();
                    let logo = egui::Rect::from_center_size(c - egui::vec2(0.0, 36.0), egui::vec2(48.0, 48.0));
                    glyphs::logo(ui.painter(), logo, t.faint, t.accent);
                    ui.painter().text(
                        c + egui::vec2(0.0, 12.0),
                        egui::Align2::CENTER_CENTER,
                        text,
                        egui::FontId::proportional(13.0),
                        t.weak,
                    );
                });
        }
        self.apply(&ctx, acts);

        if let Some(c) = &self.confirm {
            let mut decision = None;
            let m = egui::Modal::new(egui::Id::unique("confirm")).show(&ctx, |ui| {
                ui.set_max_width(420.0);
                let title = if c.tree {
                    lf!("End вЂњ{}вЂќ and all its child processes ({})?", "Р—Р°РІРµСЂС€РёС‚СЊ В«{}В» Рё РІСЃРµ РґРѕС‡РµСЂРЅРёРµ РїСЂРѕС†РµСЃСЃС‹ ({})?", c.name, c.targets.len())
                } else {
                    lf!("End вЂњ{}вЂќ?", "Р—Р°РІРµСЂС€РёС‚СЊ В«{}В»?", c.name)
                };
                ui.label(RichText::new(title).font(theme::semibold(13.5)));
                ui.add_space(6.0);
                if c.changed {
                    ui.colored_label(theme::warn(ui),l("вљ  The process tree changed. Review it again.","вљ  РЎРѕСЃС‚Р°РІ РґРµСЂРµРІР° РёР·РјРµРЅРёР»СЃСЏ. РџСЂРѕРІРµСЂСЊС‚Рµ СЃРїРёСЃРѕРє РµС‰С‘ СЂР°Р·."));
                }
                if c.tree {
                    egui::ScrollArea::vertical().max_height(160.).show(ui,|ui|{
                        for ((pid,_),name) in &c.targets {ui.label(format!("{name} В· PID {pid}"));}
                    });
                }
                if c.targets.iter().any(|((pid,_),name)| *pid<=4 || actions::is_critical(name)) {
                    ui.label(
                        RichText::new(
                            l("вљ  This is a critical Windows process. Ending it causes a blue screen and a restart; unsaved work will be lost.", "вљ  Р­С‚Рѕ РєСЂРёС‚РёС‡РµСЃРєРёР№ РїСЂРѕС†РµСЃСЃ Windows. Р•РіРѕ Р·Р°РІРµСЂС€РµРЅРёРµ РІС‹Р·РѕРІРµС‚ СЃРёРЅРёР№ СЌРєСЂР°РЅ Рё РїРµСЂРµР·Р°РіСЂСѓР·РєСѓ, РЅРµСЃРѕС…СЂР°РЅС‘РЅРЅС‹Рµ РґР°РЅРЅС‹Рµ РїСЂРѕРїР°РґСѓС‚."),
                        )
                        .color(theme::bad(ui)),
                    );
                } else {
                    ui.label(l("Unsaved work in this program will be lost.", "РќРµСЃРѕС…СЂР°РЅС‘РЅРЅС‹Рµ РґР°РЅРЅС‹Рµ РІ СЌС‚РѕР№ РїСЂРѕРіСЂР°РјРјРµ Р±СѓРґСѓС‚ РїРѕС‚РµСЂСЏРЅС‹."));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if c.checking.is_some() {
                        ui.label(l("CheckingвЂ¦","РџСЂРѕРІРµСЂРєР°вЂ¦"));
                    } else if widgets::tool_button(ui, None, Some(l("End", "Р—Р°РІРµСЂС€РёС‚СЊ")), true, false).clicked() {
                        decision = Some(true);
                    }
                    if widgets::tool_button(ui, None, Some(l("Cancel", "РћС‚РјРµРЅР°")), false, false).clicked() {
                        decision = Some(false);
                    }
                });
            });
            if m.should_close() && decision.is_none() {
                decision = Some(false);
            }
            if let Some(yes) = decision {
                if yes {
                    let (reply, rx) = std::sync::mpsc::channel();
                    self.collector.send(Cmd::CheckTargets { apps: c.apps, reply });
                    self.confirm.as_mut().unwrap().checking = Some(rx);
                } else {
                    self.confirm = None;
                }
            }
        }

        self.sel_menu.show(&ctx);

        if let Some(mut sh) = self.shot.take() {
            sh.ui_us += frame_start.elapsed().as_micros() as u64;
            sh.frame_us += (frame.info().cpu_usage.unwrap_or(0.0) * 1e6) as u64;
            if sh.step(&ctx) {
                self.shot_setup(&ctx, &sh);
            }
            self.shot = Some(sh);
            return; // settings are not saved in snapshot mode
        }

        // Save at most once a second: while a column is being resized, the settings change every frame.
        if let Some(msg) = &self.settings_warning {
            let m = egui::Modal::new(egui::Id::unique("settings-error")).show(&ctx, |ui| {
                ui.set_max_width(440.);
                ui.colored_label(theme::bad(ui), l("вљ  Settings error", "вљ  РћС€РёР±РєР° РЅР°СЃС‚СЂРѕРµРє"));
                ui.label(msg);
                if self.failed_save.is_some() && ui.button(l("Retry", "РџРѕРІС‚РѕСЂРёС‚СЊ")).clicked() {
                    self.failed_save = None;
                    return true;
                }
                ui.button("OK").clicked()
            });
            if m.inner || m.should_close() {
                self.settings_warning = None;
            }
        }
        if self.failed_save.as_ref() != Some(&self.settings) {
            self.failed_save = None;
        }
        if self.settings != self.saved && self.failed_save.is_none() {
            if self.last_save.elapsed() >= Duration::from_secs(1) {
                match settings::save(&self.settings) {
                    Ok(()) => self.saved = self.settings.clone(),
                    Err(e) => {
                        self.failed_save = Some(self.settings.clone());
                        self.settings_warning = Some(lf!(
                            "Could not save settings. {}",
                            "РќРµ СѓРґР°Р»РѕСЃСЊ СЃРѕС…СЂР°РЅРёС‚СЊ РЅР°СЃС‚СЂРѕР№РєРё. {}",
                            e
                        ));
                        ctx.request_repaint();
                    }
                }
                self.last_save = Instant::now();
            } else {
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.shot.is_none()
            && self.settings != self.saved
            && self.failed_save.is_none()
            && let Err(e) = settings::save(&self.settings)
        {
            use windows::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MessageBoxW};
            use windows::core::{PCWSTR, w};
            let msg = radon_core::util::wide(&lf!(
                "Could not save settings. {}",
                "РќРµ СѓРґР°Р»РѕСЃСЊ СЃРѕС…СЂР°РЅРёС‚СЊ РЅР°СЃС‚СЂРѕР№РєРё. {}",
                e
            ));
            unsafe {
                MessageBoxW(None, PCWSTR(msg.as_ptr()), w!("Radon"), MB_ICONWARNING);
            }
        }
    }
}

/// Colors the window's title bar to match the theme. Windows draws it, so this costs nothing
/// per frame; it runs again only when the theme or palette changes.
/// Windows 10 knows only a dark or light title bar; Windows 11 also takes exact colors.
fn title_bar(frame: &eframe::Frame, dark: bool, caption: egui::Color32, text: egui::Color32) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::{COLORREF, HWND};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };
    use windows::core::BOOL;
    let Ok(handle) = frame.window_handle() else { return };
    let RawWindowHandle::Win32(h) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(h.hwnd.get() as *mut _);
    let colorref = |c: egui::Color32| COLORREF(c.r() as u32 | (c.g() as u32) << 8 | (c.b() as u32) << 16);
    unsafe {
        let dark = BOOL::from(dark);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            size_of::<BOOL>() as u32,
        );
        // Windows 11 only; Windows 10 refuses these and keeps the dark/light caption.
        for (attr, c) in [(DWMWA_CAPTION_COLOR, caption), (DWMWA_TEXT_COLOR, text)] {
            let c = colorref(c);
            let _ = DwmSetWindowAttribute(hwnd, attr, (&raw const c).cast(), size_of::<COLORREF>() as u32);
        }
        // Windows 10 repaints the caption only on the next frame change.
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}
