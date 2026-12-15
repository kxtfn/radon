//! Каркас окна: боковое меню, строка состояния, разделы, подтверждения, горячие клавиши.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eframe::egui::{self, Key, Modifiers, RichText};
use radon_core::actions;
use radon_core::collector::{Cmd, Collector, Snapshot};
use radon_core::details::{DetailsRequest, DetailsWorker, ProcDetails};

use crate::details_ui::{self, Tab};
use crate::icons_ui::Icons;
use crate::procs::{self, Act, Col, ProcView};
use crate::settings::{self, Settings, Theme};
use crate::{fmt, theme};

/// Заголовок окна. По нему вторая копия находит первую.
pub const TITLE: &str = "Radon";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Apps,
    Processes,
    Services,
    Startup,
    System,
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
            Section::Apps => "Приложения",
            Section::Processes => "Процессы",
            Section::Services => "Службы",
            Section::Startup => "Автозагрузка",
            Section::System => "Состояние ПК",
        }
    }
    fn icon(self) -> char {
        match self {
            Section::Apps => theme::icon::APPS,
            Section::Processes => theme::icon::PROCESSES,
            Section::Services => theme::icon::SERVICES,
            Section::Startup => theme::icon::STARTUP,
            Section::System => theme::icon::SYSTEM,
        }
    }
    fn planned(self) -> &'static str {
        match self {
            Section::Apps => "Раздел появится на этапе 3: программы с окнами и их дочерние процессы.",
            Section::Services => "Раздел появится на этапах 4–5: все службы Windows с объяснениями.",
            Section::Startup => "Раздел появится на этапе 6: всё, что запускается вместе с Windows.",
            Section::System => "Раздел появится на этапе 7: нагрузка, температуры и компоненты ПК.",
            Section::Processes => "",
        }
    }
}

struct Confirm {
    key: procs::Key,
    name: String,
    tree: bool,
    critical: bool,
    count: usize,
}

pub struct RadonApp {
    settings: Settings,
    saved: Settings,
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
    det_tab: Tab,
    confirm: Option<Confirm>,
    toast: Option<(String, Instant)>,
    elevated: bool,
    replaced: Option<String>,
    scroll_to: Option<usize>,
    show_details: bool,
    icons: Icons,
    last_save: Instant,
    /// Обратный DNS создаётся при первом открытии вкладки «Сеть»
    dns: Option<radon_core::net::Resolver>,
    net_hist: crate::net_ui::History,
}

impl RadonApp {
    pub fn new(cc: &eframe::CreationContext<'_>, settings: Settings) -> Self {
        theme::setup(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx, settings.theme);
        let ctx = cc.egui_ctx.clone();
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || ctx.request_repaint());
        let collector = Collector::spawn(Duration::from_millis(settings.interval_ms), notify.clone());
        let details = DetailsWorker::spawn(notify);
        Self {
            saved: settings.clone(),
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
            det_tab: Tab::General,
            confirm: None,
            toast: None,
            elevated: radon_core::procinfo::current_process_elevated(),
            replaced: actions::taskmgr_replacement(),
            scroll_to: None,
            show_details: true,
            icons: Icons::new(&cc.egui_ctx),
            last_save: Instant::now(),
            dns: None,
            net_hist: Default::default(),
        }
    }

    fn drain(&mut self) {
        while let Ok(s) = self.collector.rx.try_recv() {
            if let Some(n) = self
                .selected
                .and_then(|k| s.get(k.0).filter(|p| p.key() == k))
                .and_then(|p| p.net)
            {
                if self.net_hist.len() >= crate::net_ui::HISTORY_LEN {
                    self.net_hist.pop_front();
                }
                self.net_hist.push_back((n.send_rate, n.recv_rate));
            }
            self.snap = s;
        }
        while let Ok(d) = self.details.rx.try_recv() {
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
        self.det = None;
        self.net_hist.clear();
        self.request_details();
    }

    fn request_details(&mut self) {
        let Some(k) = self.selected else { return };
        let path = self
            .snap
            .get(k.0)
            .filter(|p| p.key() == k)
            .and_then(|p| p.info.path.clone());
        self.det_pending = Some(k);
        self.details.request(DetailsRequest {
            pid: k.0,
            create_time: k.1,
            path,
        });
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn result(&mut self, what: &str, r: actions::ActionResult) {
        match r {
            Ok(()) => {
                self.collector.send(Cmd::RefreshNow);
            }
            Err(e) => self.toast(format!("{what}: {e}")),
        }
    }

    fn descendants(&self, root: procs::Key) -> Vec<u32> {
        let snap = &self.snap;
        let mut out = vec![];
        let mut stack = vec![root];
        while let Some(k) = stack.pop() {
            out.push(k.0);
            for p in &snap.procs {
                if snap.parent_of(&p.raw).is_some_and(|par| par.key() == k) {
                    stack.push(p.key());
                }
            }
        }
        out
    }

    fn ask_kill(&mut self, key: procs::Key, tree: bool) {
        let Some(p) = self.snap.get(key.0).filter(|p| p.key() == key) else {
            return;
        };
        let count = if tree { self.descendants(key).len() } else { 1 };
        let critical = if tree {
            self.descendants(key)
                .iter()
                .any(|pid| self.snap.get(*pid).is_some_and(|p| actions::is_critical(&p.raw.name)))
        } else {
            actions::is_critical(&p.raw.name) || p.raw.pid <= 4
        };
        self.confirm = Some(Confirm {
            key,
            name: procs::display_name(p).to_string(),
            tree,
            critical,
            count,
        });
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
                Act::Suspend(pid, resume) => {
                    let r = actions::suspend(pid, resume);
                    self.result(
                        if resume {
                            "Не удалось возобновить"
                        } else {
                            "Не удалось приостановить"
                        },
                        r,
                    );
                }
                Act::Priority(pid, class) => {
                    let r = actions::set_priority(pid, class);
                    self.result("Не удалось сменить приоритет", r);
                    self.request_details();
                }
                Act::OpenLocation(p) => {
                    let r = actions::open_location(&p);
                    self.result("Не удалось открыть расположение", r);
                }
                Act::Properties(p) => {
                    let r = actions::file_properties(&p);
                    self.result("Не удалось открыть свойства", r);
                }
                Act::Copy(s) => {
                    ctx.copy_text(s);
                    self.toast("Скопировано");
                }
                Act::Search(q) => {
                    let r = actions::search_web(&q);
                    self.result("Не удалось открыть браузер", r);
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
                        // Вставляем в порядке Col::ALL.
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
                    Err(e) => self.toast(format!("Не удалось перезапустить: {e}")),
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

    fn do_kill(&mut self, c: &Confirm) {
        let pids = if c.tree { self.descendants(c.key) } else { vec![c.key.0] };
        let mut errors = vec![];
        // Сначала дочерние, потом родитель.
        for pid in pids.iter().rev() {
            if let Err(e) = actions::kill(*pid) {
                errors.push(format!("PID {pid}: {e}"));
            }
        }
        if errors.is_empty() {
            self.collector.send(Cmd::RefreshNow);
        } else {
            self.toast(format!("Не удалось завершить: {}", errors.join("; ")));
        }
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        let typing = ctx.memory(|m| m.focused()).is_some_and(|id| id == self.search_id);
        let (find, refresh, del, space, up, down, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND, Key::F),
                i.consume_key(Modifiers::NONE, Key::F5),
                !typing && i.consume_key(Modifiers::NONE, Key::Delete),
                !typing && i.consume_key(Modifiers::NONE, Key::Space),
                !typing && i.consume_key(Modifiers::NONE, Key::ArrowUp),
                !typing && i.consume_key(Modifiers::NONE, Key::ArrowDown),
                typing && i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if find {
            ctx.memory_mut(|m| m.request_focus(self.search_id));
        }
        if esc {
            self.search.clear();
            ctx.memory_mut(|m| m.surrender_focus(self.search_id));
        }
        if refresh {
            self.collector.send(Cmd::RefreshNow);
            self.request_details();
        }
        if space {
            self.set_paused(!self.paused);
        }
        if self.section == Section::Processes {
            if del && let Some(k) = self.selected {
                self.ask_kill(k, false);
            }
            if up || down {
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

    fn set_paused(&mut self, p: bool) {
        self.paused = p;
        self.collector.send(Cmd::SetPaused(p));
    }

    fn nav(&mut self, ui: &mut egui::Ui) {
        ui.add_space(10.0);
        ui.label(RichText::new("Radon").heading().strong());
        ui.add_space(12.0);
        for s in Section::ALL {
            let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
            let selected = self.section == s;
            let v = ui.visuals();
            if selected {
                ui.painter().rect_filled(rect, 3.0, v.widgets.active.weak_bg_fill);
                let bar = egui::Rect::from_min_size(
                    rect.left_top() + egui::vec2(0.0, 8.0),
                    egui::vec2(3.0, rect.height() - 16.0),
                );
                ui.painter().rect_filled(bar, 1.5, v.selection.stroke.color);
            } else if r.hovered() {
                ui.painter().rect_filled(rect, 3.0, v.widgets.hovered.weak_bg_fill);
            }
            let color = if selected {
                v.strong_text_color()
            } else {
                v.text_color()
            };
            let icon_font = egui::FontId::new(15.0, egui::FontFamily::Name(theme::ICONS.into()));
            ui.painter().text(
                rect.left_center() + egui::vec2(14.0, 0.0),
                egui::Align2::LEFT_CENTER,
                s.icon(),
                icon_font,
                color,
            );
            ui.painter().text(
                rect.left_center() + egui::vec2(40.0, 0.0),
                egui::Align2::LEFT_CENTER,
                s.title(),
                egui::FontId::proportional(14.0),
                color,
            );
            if r.clicked() {
                self.section = s;
            }
        }
    }

    fn status(&mut self, ui: &mut egui::Ui) {
        let s = self.snap.clone();
        ui.horizontal(|ui| {
            ui.label(format!("ЦП {}", fmt::pct(s.cpu_total)));
            ui.separator();
            if let Some(g) = s.gpu_total {
                ui.label(format!("ГП {}", fmt::pct(g)));
                ui.separator();
            }
            let mp = if s.mem_total > 0 {
                s.mem_used as f32 / s.mem_total as f32 * 100.0
            } else {
                0.0
            };
            ui.label(format!(
                "Память {} из {} ({:.0} %)",
                fmt::bytes(s.mem_used),
                fmt::bytes(s.mem_total),
                mp
            ));
            ui.separator();
            ui.label(format!("Процессов: {}", s.procs.len()));
            ui.separator();
            ui.label(format!("Потоков: {}", fmt::num(s.threads_total)));
            if self.paused {
                ui.separator();
                ui.label(RichText::new("Обновление на паузе").color(theme::warn(ui)));
            }
            if let Some((msg, at)) = &self.toast
                && at.elapsed() < Duration::from_secs(6)
            {
                ui.separator();
                ui.label(RichText::new(msg).color(theme::bad(ui)));
                ui.ctx().request_repaint_after(Duration::from_secs(6));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.elevated {
                    ui.label(RichText::new("Администратор").weak());
                } else if ui
                    .small_button("Перезапустить от администратора")
                    .on_hover_text("Откроет пути, командные строки и действия для системных процессов")
                    .clicked()
                {
                    match actions::restart_as_admin() {
                        Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                        Err(e) => self.toast(format!("Не удалось перезапустить: {e}")),
                    }
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        ui.horizontal(|ui| {
            // Справа кнопки занимают ~560 px: поле поиска сужается, чтобы они не наезжали друг на друга.
            let width = (ui.available_width() - 560.0).clamp(110.0, 320.0);
            let hint = if width < 260.0 {
                "Поиск (Ctrl+F)"
            } else {
                "Поиск: имя, PID, путь, издатель  (Ctrl+F)"
            };
            let te = egui::TextEdit::singleline(&mut self.search)
                .id(self.search_id)
                .hint_text(hint)
                .desired_width(width);
            ui.add(te);
            ui.toggle_value(&mut self.settings.tree, "Дерево")
                .on_hover_text("Показать, какой процесс какой запустил");
            procs::columns_button(ui, &self.settings.columns, acts);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.settings_menu(ui);
                let label = if self.paused {
                    "Продолжить"
                } else {
                    "Пауза"
                };
                if ui.button(label).on_hover_text("Пробел").clicked() {
                    self.set_paused(!self.paused);
                }
                let iv = self.settings.interval_ms;
                egui::ComboBox::from_id_salt("interval")
                    .selected_text(interval_name(iv))
                    .width(70.0)
                    .show_ui(ui, |ui| {
                        for ms in [500, 1000, 2000, 5000] {
                            ui.selectable_value(&mut self.settings.interval_ms, ms, interval_name(ms));
                        }
                    })
                    .response
                    .on_hover_text("Как часто обновлять данные");
                if self.settings.interval_ms != iv {
                    self.collector
                        .send(Cmd::SetInterval(Duration::from_millis(self.settings.interval_ms)));
                }
                ui.checkbox(&mut self.show_details, "Подробности");
            });
        });
    }

    fn settings_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Настройки", |ui| {
            ui.label(RichText::new("Тема").weak());
            let before = self.settings.theme;
            ui.radio_value(&mut self.settings.theme, Theme::System, "Как в Windows");
            ui.radio_value(&mut self.settings.theme, Theme::Light, "Светлая");
            ui.radio_value(&mut self.settings.theme, Theme::Dark, "Тёмная");
            if before != self.settings.theme {
                theme::apply(ui.ctx(), self.settings.theme);
            }
            ui.separator();

            let exe = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let ours = self
                .replaced
                .as_deref()
                .is_some_and(|v| v.to_lowercase().contains(&exe.to_lowercase()));
            let mut on = ours;
            let r = ui
                .add_enabled(
                    self.elevated,
                    egui::Checkbox::new(&mut on, "Открывать Radon вместо диспетчера задач Windows"),
                )
                .on_hover_text("Ctrl+Shift+Esc, Ctrl+Alt+Del и меню панели задач будут открывать Radon")
                .on_disabled_hover_text("Нужны права администратора: перезапустите Radon от администратора");
            if r.clicked() {
                match actions::set_taskmgr_replacement(on) {
                    Ok(()) => {
                        self.replaced = actions::taskmgr_replacement();
                        self.toast(if on {
                            "Готово: Ctrl+Shift+Esc теперь открывает Radon. Не перемещайте radon.exe"
                        } else {
                            "Стандартный диспетчер задач возвращён"
                        });
                    }
                    Err(e) => self.toast(format!("Не удалось изменить: {e}")),
                }
            }
            if let Some(v) = &self.replaced
                && !ours
            {
                ui.label(
                    RichText::new(format!("Сейчас диспетчер заменён на: {v}"))
                        .small()
                        .color(theme::warn(ui)),
                );
            }
            ui.separator();
            ui.checkbox(&mut self.settings.reverse_dns, "Определять имена узлов в соединениях")
                .on_hover_text("Обратный DNS для адресов на вкладке «Сеть». Это единственный сетевой запрос Radon");
            if !self.settings.reverse_dns {
                self.dns = None;
            }
            if ui.button("Открыть стандартный диспетчер задач").clicked() {
                let r = actions::open_real_taskmgr(self.elevated);
                self.result("Не удалось открыть", r);
                ui.close();
            }
        });
    }
}

fn interval_name(ms: u64) -> String {
    match ms {
        500 => "0,5 с".into(),
        x => format!("{} с", x / 1000),
    }
}

impl eframe::App for RadonApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.drain();
        self.icons.poll(&ctx);
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let flags = &self.collector.flags;
        flags.minimized.store(minimized, Ordering::Relaxed);
        let net_tab = self.section == Section::Processes
            && self.show_details
            && self.selected.is_some()
            && self.det_tab == Tab::Network;
        let net_col = self.section == Section::Processes && self.settings.columns.contains(&Col::Net);
        flags.want_traffic.store(net_tab || net_col, Ordering::Relaxed);
        flags.want_conns.store(net_tab, Ordering::Relaxed);
        if net_tab && self.settings.reverse_dns && self.dns.is_none() {
            let c = ctx.clone();
            self.dns = Some(radon_core::net::Resolver::new(Arc::new(move || c.request_repaint())));
        }
        self.keyboard(&ctx);

        egui::Panel::left("nav")
            .resizable(false)
            .exact_size(150.0)
            .show(ui, |ui| self.nav(ui));
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(2.0);
            self.status(ui);
        });

        let mut acts = Vec::new();
        if self.section == Section::Processes {
            if self.show_details
                && let Some(k) = self.selected
            {
                let snap = self.snap.clone();
                let loading = self.det_pending == Some(k);
                egui::Panel::right("details")
                    .resizable(true)
                    .default_size(390.0)
                    .size_range(280.0..=760.0)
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
                            &mut acts,
                        );
                    });
            }
            egui::CentralPanel::default().show(ui, |ui| {
                self.toolbar(ui, &mut acts);
                ui.add_space(4.0);
                if self.snap.seq == 0 {
                    ui.centered_and_justified(|ui| ui.spinner());
                } else {
                    let snap = self.snap.clone();
                    let scroll = self.scroll_to.take();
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
                }
            });
        } else {
            let text = self.section.planned();
            egui::CentralPanel::default().show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new(text).weak());
                });
            });
        }
        self.apply(&ctx, acts);

        if let Some(c) = &self.confirm {
            let mut decision = None;
            let m = egui::Modal::new(egui::Id::unique("confirm")).show(&ctx, |ui| {
                ui.set_max_width(420.0);
                let title = if c.tree {
                    format!("Завершить «{}» и все дочерние процессы ({})?", c.name, c.count)
                } else {
                    format!("Завершить «{}»?", c.name)
                };
                ui.label(RichText::new(title).strong());
                ui.add_space(6.0);
                if c.critical {
                    ui.label(
                        RichText::new(
                            "Это критический процесс Windows. Его завершение вызовет синий экран и перезагрузку, несохранённые данные пропадут.",
                        )
                        .color(theme::bad(ui)),
                    );
                } else {
                    ui.label("Несохранённые данные в этой программе будут потеряны.");
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Завершить").clicked() {
                        decision = Some(true);
                    }
                    if ui.button("Отмена").clicked() {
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
                    self.do_kill(&c);
                }
            }
        }

        // Сохраняем не чаще раза в секунду: при перетаскивании ширины столбца настройки меняются каждый кадр.
        if self.settings != self.saved {
            if self.last_save.elapsed() >= Duration::from_secs(1) {
                settings::save(&self.settings);
                self.saved = self.settings.clone();
                self.last_save = Instant::now();
            } else {
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.settings != self.saved {
            settings::save(&self.settings);
        }
    }
}
