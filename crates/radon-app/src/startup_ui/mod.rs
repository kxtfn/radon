//! Startup section: the table of items, details on the right, our own entries (spec 5.4).
//!
//! Nothing is read until the section is opened. Enumeration runs on a background thread on the
//! first opening and on the Refresh button: it is not a live list, there is no polling. Changes
//! run on short-lived background threads with their own COM.

mod form;
mod known;

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Key, Layout, Modifiers, RichText, Sense};
use egui_extras::{Column, TableBuilder};
use radon_core::fileinfo::SigStatus;
use radon_core::startup::{self, Entry, Kind, Scan};

use crate::apps_ui::{details_header, header_cell, search_field, toolbar_bar};
use crate::glyphs::Glyph;
use crate::i18n::l;
use crate::icons_ui::Icons;
use crate::lf;
use crate::theme::{self, size};
use crate::widgets;

use form::{Form, FormAct, Own, When};
use known::KnownList;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Col {
    Name,
    Publisher,
    Status,
    Source,
    Command,
}

impl Col {
    const ALL: [Col; 5] = [Col::Name, Col::Publisher, Col::Status, Col::Source, Col::Command];
    fn title(self) -> &'static str {
        match self {
            Col::Name => l("Name", "Имя"),
            Col::Publisher => l("Publisher", "Издатель"),
            Col::Status => l("Status", "Состояние"),
            Col::Source => l("Source", "Источник"),
            Col::Command => l("Command", "Команда"),
        }
    }

    /// Initial width without the cell margins (8 px on each side).
    fn width(self) -> f32 {
        match self {
            Col::Name => 210.0,
            Col::Publisher => 150.0,
            Col::Status => 72.0,
            Col::Source => 140.0,
            Col::Command => 320.0,
        }
    }
}

/// Tabs of the details panel.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    General,
    Source,
}

type Id = (Kind, String);

/// Result of a background operation.
struct Done {
    result: Result<String, String>,
    /// New state of the toggled item
    toggled: Option<(Id, bool)>,
    /// What to do with the list of our own entries on success
    own_add: Option<Own>,
    own_remove: Option<Own>,
    rescan: bool,
}

impl Done {
    fn msg(result: Result<String, String>) -> Self {
        Self {
            result,
            toggled: None,
            own_add: None,
            own_remove: None,
            rescan: false,
        }
    }
}

struct Confirm {
    /// Our own entry (also removed from Radon's list), or someone else's.
    own: Option<Own>,
    entry: Entry,
    title: String,
}

pub struct StartupPage {
    entries: Vec<Entry>,
    errors: Vec<String>,
    loaded: bool,
    scanning: Option<Receiver<Scan>>,
    scanned_at: Option<Instant>,
    job_tx: Sender<Done>,
    job_rx: Receiver<Done>,
    jobs: usize,
    known: Option<KnownList>,
    own: Vec<Own>,
    search: String,
    search_id: egui::Id,
    show_windows: bool,
    sort: Col,
    desc: bool,
    selected: Option<Id>,
    rows: Vec<usize>,
    tab: Tab,
    form: Option<Form>,
    confirm: Option<Confirm>,
    message: Option<(String, bool, Instant)>,
    shot_select: Option<String>,
    shot_form: Option<String>,
    /// Debugging: press Save right away in the form from RADON_SHOT_STARTUP_FORM
    shot_save: bool,
    scroll_to: Option<usize>,
    /// Debug snapshot mode: changes to the system are off
    shot: bool,
}

impl Default for StartupPage {
    fn default() -> Self {
        Self::new()
    }
}

impl StartupPage {
    /// Cheap: reads nothing until the section is opened.
    pub fn new() -> Self {
        let (job_tx, job_rx) = channel();
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let shot = std::env::var_os("RADON_SHOT").is_some();
        Self {
            entries: Vec::new(),
            errors: Vec::new(),
            loaded: false,
            scanning: None,
            scanned_at: None,
            job_tx,
            job_rx,
            jobs: 0,
            known: None,
            own: Vec::new(),
            search: String::new(),
            search_id: egui::Id::unique("startup-search"),
            show_windows: false,
            sort: Col::Name,
            desc: false,
            selected: None,
            rows: Vec::new(),
            tab: if shot && var("RADON_SHOT_TAB").as_deref() == Some("source") {
                Tab::Source
            } else {
                Tab::General
            },
            form: None,
            confirm: None,
            message: None,
            shot_select: if shot { var("RADON_SHOT_SELECT") } else { None },
            shot_form: if shot { var("RADON_SHOT_STARTUP_FORM") } else { None },
            shot_save: shot && var("RADON_SHOT_STARTUP_SAVE").is_some(),
            scroll_to: None,
            shot,
        }
    }

    fn rescan(&mut self, ctx: &egui::Context) {
        if self.scanning.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let c = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("radon-startup-scan".into())
            .spawn(move || {
                let _ = tx.send(startup::scan());
                c.request_repaint();
            });
        if spawned.is_ok() {
            self.scanning = Some(rx);
        }
    }

    /// A background operation with its own COM (MTA) on a separate thread.
    fn job(&mut self, ctx: &egui::Context, f: impl FnOnce() -> Done + Send + 'static) {
        // Snapshot mode draws the window off-screen and catches stray key presses:
        // change nothing in the system.
        if self.shot {
            self.note(
                l(
                    "Changes are off in snapshot mode",
                    "В режиме снимка изменения отключены",
                ),
                true,
            );
            return;
        }
        let tx = self.job_tx.clone();
        let c = ctx.clone();
        let ok = std::thread::Builder::new()
            .name("radon-startup-job".into())
            .spawn(move || {
                let _com = startup::Com::mta();
                let _ = tx.send(f());
                c.request_repaint();
            })
            .is_ok();
        if ok {
            self.jobs += 1;
        }
    }

    fn note(&mut self, text: impl Into<String>, error: bool) {
        self.message = Some((text.into(), error, Instant::now()));
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.scanning
            && let Ok(scan) = rx.try_recv()
        {
            self.scanning = None;
            self.entries = scan.entries;
            self.errors = scan.errors;
            self.loaded = true;
            self.scanned_at = Some(Instant::now());
            if let Some(name) = self.shot_select.take() {
                let n = name.to_lowercase();
                self.selected = self
                    .entries
                    .iter()
                    .find(|e| {
                        e.name.to_lowercase().contains(&n)
                            || e.path.as_deref().is_some_and(|p| p.to_lowercase().ends_with(&n))
                    })
                    .map(|e| (e.kind, e.id.clone()));
                if let Some(e) = self.selected.as_ref().and_then(|s| self.find(s)) {
                    self.show_windows |= e.windows;
                }
            }
        }
        while let Ok(d) = self.job_rx.try_recv() {
            self.jobs = self.jobs.saturating_sub(1);
            let ok = d.result.is_ok();
            if ok {
                if let Some((id, en)) = &d.toggled
                    && let Some(e) = self.entries.iter_mut().find(|e| e.kind == id.0 && e.id == id.1)
                {
                    e.enabled = *en;
                    e.disabled_at = (!*en).then(radon_core::util::now_filetime);
                }
                let mut changed = false;
                if let Some(o) = &d.own_remove {
                    self.own.retain(|x| x != o);
                    changed = true;
                }
                if let Some(o) = d.own_add {
                    self.own.retain(|x| !x.matches(o.when.kind(), &o.id));
                    self.selected = Some((o.when.kind(), o.id.clone()));
                    self.own.push(o);
                    self.form = None;
                    changed = true;
                }
                if changed && let Err(e) = form::save_own(&self.own) {
                    self.note(
                        lf!(
                            "Could not save startup.json: {}",
                            "Не удалось сохранить startup.json: {}",
                            e
                        ),
                        true,
                    );
                }
                if d.rescan {
                    self.rescan(ctx);
                }
            } else if let Some(f) = &mut self.form {
                f.error = d.result.as_ref().err().cloned();
            }
            match d.result {
                Ok(m) if !m.is_empty() => self.note(m, false),
                Ok(_) => {}
                Err(e) => self.note(e, true),
            }
        }
    }

    fn find(&self, id: &Id) -> Option<&Entry> {
        self.entries.iter().find(|e| e.kind == id.0 && e.id == id.1)
    }

    fn own_of(&self, e: &Entry) -> Option<&Own> {
        self.own.iter().find(|o| o.matches(e.kind, &e.id))
    }

    fn rebuild(&mut self) {
        let q = self.search.trim().to_lowercase();
        let mut rows: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| self.show_windows || !e.windows)
            .filter(|(_, e)| {
                q.is_empty()
                    || e.name.to_lowercase().contains(&q)
                    || e.command.to_lowercase().contains(&q)
                    || e.publisher.as_deref().is_some_and(|p| p.to_lowercase().contains(&q))
                    || e.path.as_deref().is_some_and(|p| p.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect();
        let es = &self.entries;
        let key = |e: &Entry, c: Col| -> String {
            match c {
                Col::Name => e.name.to_lowercase(),
                Col::Publisher => e.publisher.as_deref().unwrap_or("\u{ffff}").to_lowercase(),
                Col::Status => (!e.enabled as u8).to_string(),
                Col::Source => source_text(e.kind).to_string(),
                Col::Command => e.command.to_lowercase(),
            }
        };
        rows.sort_by(|&a, &b| {
            let o = key(&es[a], self.sort)
                .cmp(&key(&es[b], self.sort))
                .then_with(|| es[a].name.to_lowercase().cmp(&es[b].name.to_lowercase()));
            if self.desc { o.reverse() } else { o }
        });
        self.rows = rows;
    }

    /// Section shortcuts. The window-wide handler only takes keys while Processes is open,
    /// so the keys are consumed here directly.
    fn keyboard(&mut self, ctx: &egui::Context) {
        // Any focused widget (the search or a form field) keeps Esc and the arrows.
        let typing = ctx.memory(|m| m.focused()).is_some();
        let in_search = ctx.memory(|m| m.has_focus(self.search_id));
        let list = !typing && self.form.is_none() && !self.rows.is_empty();
        // With the delete question open, Esc belongs to the dialog.
        let esc_ours = in_search || (!typing && self.confirm.is_none());
        let (find, refresh, esc, up, down) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND, Key::F),
                i.consume_key(Modifiers::NONE, Key::F5),
                esc_ours && i.consume_key(Modifiers::NONE, Key::Escape),
                list && i.consume_key(Modifiers::NONE, Key::ArrowUp),
                list && i.consume_key(Modifiers::NONE, Key::ArrowDown),
            )
        });
        if find {
            ctx.memory_mut(|m| m.request_focus(self.search_id));
        }
        if refresh {
            self.rescan(ctx);
        }
        if esc {
            if in_search {
                self.search.clear();
                ctx.memory_mut(|m| m.surrender_focus(self.search_id));
            } else if self.form.is_some() {
                self.form = None;
            } else {
                self.selected = None;
            }
        }
        if up || down {
            let cur = self.selected.as_ref().and_then(|s| {
                self.rows
                    .iter()
                    .position(|&i| self.entries[i].kind == s.0 && self.entries[i].id == s.1)
            });
            let n = self.rows.len();
            let next = match cur {
                Some(i) if up => i.saturating_sub(1),
                Some(i) => (i + 1).min(n - 1),
                None => 0,
            };
            let e = &self.entries[self.rows[next]];
            self.selected = Some((e.kind, e.id.clone()));
            self.scroll_to = Some(next);
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, icons: &mut Icons, elevated: bool) {
        let ctx = ui.ctx().clone();
        if !self.loaded && self.scanning.is_none() {
            self.known.get_or_insert_with(KnownList::load);
            self.own = form::load_own();
            self.rescan(&ctx);
        }
        self.poll(&ctx);
        self.keyboard(&ctx);
        if let Some(f) = self.shot_form.take() {
            let mut form = Form::new();
            form.file = f;
            self.form = Some(form);
        }
        if let Some((_, _, at)) = &self.message {
            let left = Duration::from_secs(8).saturating_sub(at.elapsed());
            if left.is_zero() {
                self.message = None;
            } else {
                ctx.request_repaint_after(left);
            }
        }
        self.rebuild();

        let t = theme::t(ui);
        let sel_entry = self.selected.as_ref().and_then(|s| self.find(s)).cloned();
        if self.form.is_some() || sel_entry.is_some() {
            egui::Panel::right("startup-details")
                .resizable(true)
                .default_size(size::DETAILS)
                .size_range(280.0..=760.0)
                .frame(egui::Frame::new().fill(t.panel))
                .show(ui, |ui| {
                    if let Some(f) = &mut self.form {
                        let mut act = f.show(ui, icons, elevated, self.jobs > 0);
                        if self.shot_save && self.loaded && matches!(act, FormAct::None) {
                            self.shot_save = false;
                            act = f.save_act();
                            // An explicit save ordered by the debug mode, not a stray key press.
                            self.shot = false;
                        }
                        self.form_act(&ctx, act, elevated);
                    } else if let Some(e) = &sel_entry {
                        self.details(ui, &ctx, e, icons, elevated);
                    }
                });
        }

        // The rest of the space, left of the details panel.
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(t.bg))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                self.toolbar(ui, &ctx);
                ui.spacing_mut().item_spacing.y = 6.0;
                if !self.loaded {
                    ui.centered_and_justified(|ui| {
                        ui.label(RichText::new(l("Loading…", "Загрузка…")).color(t.weak));
                    });
                } else if self.rows.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(l("Nothing found", "Ничего не найдено")).color(t.weak));
                    });
                } else {
                    self.table(ui, icons);
                }
            });
        self.confirm_modal(&ctx);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let t = theme::t(ui);
        let inner = toolbar_bar(ui);
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let width = (ui.available_width() - 520.0).clamp(140.0, 240.0);
                search_field(
                    ui,
                    &mut self.search,
                    self.search_id,
                    width,
                    l("Search: name, publisher or command", "Поиск: имя, издатель или команда"),
                );
                if widgets::tool_button(ui, Some(Glyph::Refresh), Some(l("Refresh", "Обновить")), false, false)
                    .on_hover_text(l(
                        "Read the startup list again (F5)",
                        "Перечитать список автозагрузки (F5)",
                    ))
                    .clicked()
                {
                    self.rescan(ctx);
                }
                if widgets::tool_button(
                    ui,
                    Some(Glyph::Health),
                    Some(l("Windows tasks", "Задачи Windows")),
                    self.show_windows,
                    false,
                )
                .on_hover_text(l(
                    "Show scheduled tasks of Windows itself (folder \\Microsoft\\)",
                    "Показать задачи самой Windows (папка \\Microsoft\\)",
                ))
                .clicked()
                {
                    self.show_windows = !self.show_windows;
                }
                if widgets::tool_button(ui, Some(Glyph::Startup), Some(l("Add…", "Добавить…")), false, false)
                    .on_hover_text(l(
                        "Add your own program to startup",
                        "Добавить свою программу в автозагрузку",
                    ))
                    .clicked()
                {
                    self.form = Some(Form::new());
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.scanning.is_some() && self.loaded {
                        ui.label(RichText::new(l("Loading…", "Загрузка…")).size(12.0).color(t.weak));
                    }
                    if let Some((m, err, _)) = &self.message {
                        ui.add(
                            egui::Label::new(RichText::new(m).size(12.0).color(if *err { t.red } else { t.weak }))
                                .truncate(),
                        );
                    } else if self.loaded {
                        let shown = self.rows.len();
                        let off = self.rows.iter().filter(|&&i| !self.entries[i].enabled).count();
                        let text = lf!("{} items · {} disabled", "Всего {} · откл. {}", shown, off);
                        let r = ui.add(egui::Label::new(RichText::new(text).size(12.0).color(t.weak)).truncate());
                        if !self.errors.is_empty() {
                            r.on_hover_text(self.errors.join("\n"));
                        }
                    }
                });
            },
        );
    }

    fn table(&mut self, ui: &mut egui::Ui, icons: &mut Icons) {
        let mark = crate::widgets::row_marker(ui);
        crate::widgets::quiet_resize_lines(ui);
        let mut tb = TableBuilder::new(ui)
            .id_salt("startup-table")
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center));
        for c in Col::ALL {
            let min = if c == Col::Name { 120.0 } else { 60.0 };
            tb = tb.column(Column::initial(c.width()).at_least(min).clip(true));
        }
        // An empty column on the right takes the free space (as in Processes),
        // so every real column, Command included, can be resized.
        tb = tb.column(Column::remainder().resizable(false));
        if let Some(r) = self.scroll_to.take() {
            tb = tb.scroll_to_row(r, None);
        }
        let mut sort_click = None;
        let mut select = None;
        tb.header(size::HEADER, |mut h| {
            for (i, c) in Col::ALL.iter().enumerate() {
                h.col(|ui| {
                    let sorted = (self.sort == *c).then_some(self.desc);
                    if header_cell(ui, ("startup-hdr", i), c.title(), false, sorted, None).clicked() {
                        sort_click = Some(*c);
                    }
                });
            }
            // The empty filler column.
            h.col(|_| {});
        })
        .body(|body| {
            body.rows(size::ROW, self.rows.len(), |mut row| {
                let e = &self.entries[self.rows[row.index()]];
                let sel = self.selected.as_ref().is_some_and(|s| s.0 == e.kind && s.1 == e.id);
                let own = self.own.iter().any(|o| o.matches(e.kind, &e.id));
                row.set_selected(sel);
                for c in Col::ALL {
                    row.col(|ui| {
                        let t = theme::t(ui);
                        // On the selected row every text is `seltext` over the `sel` fill.
                        let fg = |c: egui::Color32| if sel { t.seltext } else { c };
                        let dim = fg(if e.enabled { t.text } else { t.weak });
                        let plain = |ui: &mut egui::Ui, s: &str, color: egui::Color32| {
                            ui.add(
                                egui::Label::new(RichText::new(s).color(color))
                                    .selectable(false)
                                    .truncate(),
                            );
                        };
                        match c {
                            Col::Name => {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                icons.show(ui, icon_path(e));
                                ui.add_space(6.0);
                                let tag_font = egui::FontId::proportional(size::SMALL);
                                let tag_w = if own {
                                    ui.painter()
                                        .layout_no_wrap("Radon".into(), tag_font.clone(), t.accent)
                                        .size()
                                        .x
                                        + 8.0
                                } else {
                                    0.0
                                };
                                let w = (ui.available_width() - tag_w).max(20.0);
                                ui.allocate_ui_with_layout(
                                    egui::vec2(w, size::ROW),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.set_max_width(w);
                                        plain(ui, &e.name, dim);
                                    },
                                );
                                if own {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.add(
                                            egui::Label::new(RichText::new("Radon").font(tag_font).color(fg(t.accent)))
                                                .selectable(false),
                                        )
                                        .on_hover_text(l("Added by Radon", "Добавлено в Radon"));
                                    });
                                }
                            }
                            Col::Publisher => plain(ui, e.publisher.as_deref().unwrap_or("—"), dim),
                            Col::Status => {
                                if e.enabled {
                                    plain(ui, l("Enabled", "Включено"), fg(t.text))
                                } else {
                                    plain(ui, l("Disabled", "Отключено"), fg(t.faint))
                                }
                            }
                            Col::Source => plain(ui, source_text(e.kind), dim),
                            Col::Command => plain(ui, &e.command, fg(t.weak)),
                        }
                    });
                }
                row.col(|_| {});
                let resp = row.response();
                mark(&resp, sel);
                if resp.clicked() || resp.secondary_clicked() {
                    select = Some((e.kind, e.id.clone()));
                }
            });
        });
        if let Some(c) = sort_click {
            if self.sort == c {
                self.desc = !self.desc;
            } else {
                self.sort = c;
                self.desc = false;
            }
        }
        if let Some(s) = select {
            self.selected = Some(s);
            self.form = None;
        }
    }

    fn details(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, e: &Entry, icons: &mut Icons, elevated: bool) {
        let t = theme::t(ui);
        let state = if e.enabled {
            l("Enabled", "Включено")
        } else {
            l("Disabled", "Отключено")
        };
        details_header(
            ui,
            icons,
            icon_path(e),
            &e.name,
            RichText::new(format!("{state} · {}", source_text(e.kind)))
                .font(theme::mono(size::SMALL))
                .color(t.weak),
        );
        widgets::tabs(
            ui,
            &mut self.tab,
            &[
                (Tab::General, l("General", "Общее")),
                (Tab::Source, l("Source", "Источник")),
            ],
        );
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                match self.tab {
                    Tab::General => self.general(ui, ctx, e, elevated),
                    Tab::Source => self.source(ui, e),
                }
            });
        });
    }

    /// General tab: actions, what the item is, what happens if it is disabled, file properties.
    fn general(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, e: &Entry, elevated: bool) {
        let t = theme::t(ui);
        let known = self
            .known
            .as_ref()
            .and_then(|k| k.find(e))
            .map(|k| (k.what().to_string(), k.if_disabled().to_string(), k.level));
        let known = known.as_ref();
        let own = self.own_of(e).cloned();
        self.actions(ui, ctx, e, own.as_ref(), elevated);

        // What it is and what happens if it is disabled.
        let what = match known {
            Some(k) => k.0.clone(),
            None => match (&e.description, &e.publisher) {
                (Some(d), Some(p)) if !d.eq_ignore_ascii_case(p) => format!("{d} ({p})"),
                (Some(d), _) => d.clone(),
                (None, Some(p)) => lf!("A program from {}.", "Программа от «{}».", p),
                (None, None) => l(
                    "Unknown program: the file has no description or publisher. Check the path and the signature below.",
                    "Неизвестная программа: у файла нет описания и издателя. Проверьте путь и подпись ниже.",
                )
                .to_string(),
            },
        };
        widgets::field(ui, l("What it is", "Что это"), what);
        if let Some(n) = &e.note
            && known.is_none()
        {
            let k = if e.kind == Kind::Service {
                l("Service description", "Описание службы")
            } else {
                l("Task description", "Описание задачи")
            };
            widgets::field(ui, k, n.as_str());
        }
        if e.kind == Kind::Service {
            widgets::field(
                ui,
                l("Managing", "Управление"),
                RichText::new(l(
                    "This is a service that starts with Windows. Disable sets its start type to Manual: it no longer starts with Windows, but programs that need it can still start it. The change can be undone in the Services section.",
                    "Это служба, которая запускается вместе с Windows. «Отключить» переводит её на ручной запуск: она перестанет стартовать вместе с Windows, но программы, которым она нужна, смогут её запустить. Изменение можно отменить в разделе «Службы».",
                ))
                .color(t.weak),
            );
        } else {
            let ifd = match known {
                Some(k) => k.1.clone(),
                None => match e.kind {
                    Kind::Task => l(
                        "The task will not run at sign-in or at startup. The program itself stays installed.",
                        "Задача не будет выполняться при входе или при запуске. Сама программа останется установленной.",
                    )
                    .to_string(),
                    _ => lf!(
                        "{} will not start by itself at sign-in. You can still open it whenever you need.",
                        "Элемент «{}» не будет запускаться сам при входе. Программу по-прежнему можно открыть, когда нужно.",
                        e.name
                    ),
                },
            };
            widgets::field(ui, l("If disabled", "Если отключить"), ifd);
            if let Some(k) = known {
                let color = match k.2 {
                    known::Level::Safe => t.text,
                    known::Level::Situational => t.amber,
                    known::Level::NotRecommended => t.red,
                };
                widgets::field(
                    ui,
                    l("Recommendation", "Рекомендация"),
                    RichText::new(k.2.text()).color(color),
                );
            }
        }

        let r = widgets::mono_box(ui, l("Command", "Команда"), &e.command);
        let cmd = e.command.clone();
        r.context_menu(|ui| {
            if ui.button(l("Copy command", "Копировать команду")).clicked() {
                ui.ctx().copy_text(cmd.clone());
                ui.close();
            }
        });

        ui.add_space(2.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        widgets::kv_top(ui);
        let dash = "—".to_string();
        widgets::kv_row(ui, l("File", "Файл"), e.path.clone().unwrap_or_else(|| dash.clone()));
        widgets::kv_row(
            ui,
            l("Publisher", "Издатель"),
            e.publisher.clone().unwrap_or_else(|| dash.clone()),
        );
        widgets::kv_row(
            ui,
            l("Description", "Описание"),
            e.description.clone().unwrap_or_else(|| dash.clone()),
        );
        widgets::kv_row(
            ui,
            l("Version", "Версия"),
            e.version.clone().unwrap_or_else(|| dash.clone()),
        );
        if let Some(sig) = &e.signature {
            widgets::kv_row(ui, l("Digital signature", "Цифровая подпись"), sig_text(ui, sig));
        }
        let running = if e.pids.is_empty() {
            RichText::new(l("No", "Нет")).color(t.weak)
        } else {
            let pids: Vec<String> = e.pids.iter().map(|p| p.to_string()).collect();
            RichText::new(lf!("Yes, PID {}", "Да, PID {}", pids.join(", "))).color(t.text)
        };
        widgets::kv_row(ui, l("Running now", "Запущен сейчас"), running);
        if let Some(ft) = e.disabled_at {
            widgets::kv_row(ui, l("Disabled on", "Отключено"), crate::fmt::datetime(ft));
        }
        if own.is_some() {
            widgets::kv_row(
                ui,
                l("Added by", "Кем добавлено"),
                RichText::new("Radon").color(t.accent),
            );
        }
        widgets::kv_bottom(ui);
    }

    /// Buttons: enable/disable, edit/delete our own entry, open the file location.
    fn actions(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, e: &Entry, own: Option<&Own>, elevated: bool) {
        let t = theme::t(ui);
        let locked = e.kind.needs_admin() && !elevated;
        let admin = l("Needs administrator rights", "Нужны права администратора");
        let busy = self.jobs > 0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if e.kind.toggleable() {
                let text = if e.enabled {
                    l("Disable", "Отключить")
                } else {
                    l("Enable", "Включить")
                };
                let r = ui.add_enabled_ui(!locked && !busy, |ui| {
                    widgets::tool_button(ui, None, Some(text), false, false)
                });
                let r = r.inner.on_disabled_hover_text(if locked { admin } else { "" });
                if r.clicked() {
                    let (kind, id, en) = (e.kind, e.id.clone(), !e.enabled);
                    let name = e.name.clone();
                    self.job(ctx, move || {
                        let r = startup::set_enabled(kind, &id, en);
                        let service = matches!(kind, startup::Kind::Service);
                        let mut d = Done::msg(r.map(|_| {
                            if service && !en {
                                lf!(
                                    "“{}”: start type set to Manual (undo in Services)",
                                    "«{}»: тип запуска «Вручную» (отменить можно в «Службах»)",
                                    name
                                )
                            } else if en {
                                lf!("“{}” enabled", "«{}» включено", name)
                            } else {
                                lf!("“{}” disabled", "«{}» отключено", name)
                            }
                        }));
                        // A service set to Manual is no longer an auto-start item: rescan.
                        d.rescan = service;
                        d.toggled = Some(((kind, id), en));
                        d
                    });
                }
            }
            if let Some(o) = own {
                let locked = o.when.needs_admin() && !elevated;
                let r = ui
                    .add_enabled_ui(!locked && !busy, |ui| {
                        widgets::tool_button(ui, None, Some(l("Edit…", "Изменить…")), false, false)
                    })
                    .inner
                    .on_disabled_hover_text(admin);
                if r.clicked() {
                    self.form = Some(Form::edit(o));
                }
                let r = ui
                    .add_enabled_ui(!locked && !busy, |ui| {
                        widgets::tool_button(ui, None, Some(l("Delete…", "Удалить…")), false, false)
                    })
                    .inner
                    .on_disabled_hover_text(admin);
                if r.clicked() {
                    self.confirm = Some(Confirm {
                        own: Some(o.clone()),
                        entry: e.clone(),
                        title: e.name.clone(),
                    });
                }
            } else if e.kind.deletable() {
                let r = ui
                    .add_enabled_ui(!locked && !busy, |ui| {
                        widgets::tool_button(ui, None, Some(l("Delete…", "Удалить…")), false, false)
                    })
                    .inner
                    .on_disabled_hover_text(admin);
                if r.clicked() {
                    self.confirm = Some(Confirm {
                        own: None,
                        entry: e.clone(),
                        title: e.name.clone(),
                    });
                }
            }
            if let Some(p) = &e.path
                && widgets::tool_button(
                    ui,
                    None,
                    Some(l("Open file location", "Открыть папку файла")),
                    false,
                    false,
                )
                .clicked()
                && let Err(err) = radon_core::actions::open_location(p)
            {
                self.note(err, true);
            }
        });
        if locked && e.kind.toggleable() {
            ui.label(RichText::new(admin).size(12.0).color(t.amber));
        } else if matches!(e.kind, Kind::Run { once: true, .. }) {
            ui.label(
                RichText::new(l(
                    "RunOnce entries run one time at the next sign-in and then remove themselves; they cannot be disabled.",
                    "Элементы RunOnce выполняются один раз при следующем входе и сами удаляются; отключить их нельзя.",
                ))
                .size(12.0)
                .color(t.weak),
            );
        }
    }

    /// Source tab: the exact source with a button that opens it, and how the item starts.
    fn source(&mut self, ui: &mut egui::Ui, e: &Entry) {
        let (text, button): (String, Option<&str>) = match e.kind {
            Kind::Run { .. } => (
                format!("{}\n{}: {}", e.location, l("Value", "Значение"), e.id),
                Some(l("Open in Registry Editor", "Открыть в редакторе реестра")),
            ),
            Kind::Folder { .. } => (
                e.shortcut.clone().unwrap_or_else(|| e.location.clone()),
                Some(l("Open location", "Открыть расположение")),
            ),
            Kind::Task => (
                e.id.clone(),
                Some(l("Open Task Scheduler", "Открыть Планировщик заданий")),
            ),
            Kind::Service => (
                format!("{}\n{}", e.id, e.location),
                Some(l("Open in Registry Editor", "Открыть в редакторе реестра")),
            ),
        };
        widgets::mono_box(ui, l("Source", "Источник"), &text);
        let mut state = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(b) = button
                && widgets::tool_button(ui, None, Some(b), false, false).clicked()
            {
                let r = match e.kind {
                    Kind::Run { .. } | Kind::Service => {
                        startup::open_regedit(&e.registry_key().unwrap_or_else(|| e.location.clone()))
                    }
                    Kind::Folder { .. } => match &e.shortcut {
                        Some(s) => radon_core::actions::open_location(s),
                        None => startup::open_folder(&e.location),
                    },
                    Kind::Task => startup::open_task_scheduler(),
                };
                if let Err(err) = r {
                    self.note(err, true);
                }
            }
            if let Some(k) = e.approved_key()
                && widgets::tool_button(ui, None, Some(l("On/off state", "Где хранится вкл/выкл")), false, false)
                    .on_hover_text(lf!(
                        "Open {} in Registry Editor (value “{}”)",
                        "Открыть {} в редакторе реестра (значение «{}»)",
                        k,
                        e.id
                    ))
                    .clicked()
            {
                state = Some(k);
            }
        });
        if let Some(k) = state
            && let Err(err) = startup::open_regedit(&k)
        {
            self.note(err, true);
        }

        ui.add_space(2.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        widgets::kv_top(ui);
        widgets::kv_row(ui, l("Type", "Тип"), source_text(e.kind));
        if let Some(ti) = &e.task {
            let mut when = Vec::new();
            if e.kind == Kind::Service {
                when.push(l("Automatic (delayed start)", "Автоматически (отложенный запуск)").to_string());
            } else {
                if ti.logon {
                    when.push(l("At sign-in", "При входе").to_string());
                }
                if ti.boot {
                    when.push(l("At startup", "При запуске").to_string());
                }
                if let Some(d) = ti.delay {
                    when.push(lf!("delay {} s", "задержка {} с", d));
                }
            }
            widgets::kv_row(ui, l("Trigger", "Когда"), when.join(", "));
            if e.kind == Kind::Task {
                widgets::kv_row(
                    ui,
                    l("Highest privileges", "Права администратора"),
                    if ti.highest {
                        l("Yes", "Да")
                    } else {
                        l("No", "Нет")
                    },
                );
                if let Some(a) = &ti.author {
                    widgets::kv_row(ui, l("Author", "Автор"), a.as_str());
                }
            }
        } else if e.kind == Kind::Service {
            widgets::kv_row(ui, l("Trigger", "Когда"), l("Automatic", "Автоматически"));
        }
        if let Some(u) = &e.user {
            widgets::kv_row(ui, l("Runs as", "От имени"), u.as_str());
        }
        widgets::kv_bottom(ui);
    }

    fn form_act(&mut self, ctx: &egui::Context, act: FormAct, elevated: bool) {
        match act {
            FormAct::None => {}
            FormAct::Cancel => self.form = None,
            FormAct::TestRun(_) if self.shot => {
                self.note(
                    l(
                        "Changes are off in snapshot mode",
                        "В режиме снимка изменения отключены",
                    ),
                    true,
                );
            }
            FormAct::TestRun(p) => {
                // As Windows would start it: a task in its working folder, a registry entry from System32.
                let dir = if p.own.when == When::Task {
                    p.workdir.clone()
                } else {
                    format!(
                        "{}\\System32",
                        std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())
                    )
                };
                let runas = p.own.highest && !elevated;
                match startup::run_now(&p.launch.program, &p.launch.args, Some(&dir), runas) {
                    Ok(()) => self.note(lf!("Started: {}", "Запущено: {}", p.launch.command), false),
                    Err(e) => self.note(lf!("Could not start: {}", "Не удалось запустить: {}", e), true),
                }
            }
            FormAct::Save(p, old) => {
                if let Some(f) = &mut self.form {
                    f.error = None;
                }
                self.job(ctx, move || save_plan(p, old));
            }
        }
    }

    fn confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.confirm else { return };
        let mut decision = None;
        let m = egui::Modal::new(egui::Id::unique("startup-delete")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.label(
                RichText::new(lf!(
                    "Delete “{}” from startup?",
                    "Удалить «{}» из автозагрузки?",
                    c.title
                ))
                .font(crate::theme::semibold(13.0))
                .color(crate::theme::t(ui).text),
            );
            ui.add_space(6.0);
            if c.own.is_some() {
                ui.label(l(
                    "The entry created by Radon will be removed. The program file itself is not touched.",
                    "Запись, созданная Radon, будет удалена. Сам файл программы не затрагивается.",
                ));
            } else {
                ui.label(l(
                    "The startup entry is removed; the program itself stays installed. If you only want it not to start, Disable is enough and can be undone with one click.",
                    "Запись автозагрузки будет удалена, сама программа останется установленной. Если нужно только, чтобы она не запускалась, достаточно «Отключить» — это отменяется одним щелчком.",
                ));
                ui.add_space(4.0);
                ui.label(
                    RichText::new(l(
                        "What it was is written to %LOCALAPPDATA%\\Radon\\startup-deleted.log (a task also keeps its XML there); a shortcut goes to the Recycle Bin.",
                        "Что было удалено, записывается в %LOCALAPPDATA%\\Radon\\startup-deleted.log (у задачи там же сохраняется её XML); ярлык уходит в корзину.",
                    ))
                    .size(12.0)
                    .color(crate::theme::t(ui).weak),
                );
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button(l("Delete", "Удалить")).clicked() {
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
        if let Some(yes) = decision {
            let c = self.confirm.take().unwrap();
            if yes {
                let name = c.title.clone();
                self.job(ctx, move || {
                    let r = match &c.own {
                        Some(o) => remove_own(o),
                        None => startup::delete_entry(&c.entry),
                    };
                    let mut d = Done::msg(r.map(|_| lf!("“{}” deleted", "«{}» удалено", name)));
                    d.own_remove = c.own;
                    d.rescan = true;
                    d
                });
                self.selected = None;
            }
        }
    }
}

fn remove_own(o: &Own) -> Result<(), String> {
    match o.when {
        When::UserRun => startup::delete_run(false, &o.id),
        When::MachineRun => startup::delete_run(true, &o.id),
        When::Task => startup::delete_task(&o.id),
    }
}

/// Writes the item (runs on a background thread with COM).
fn save_plan(p: form::Plan, old: Option<Own>) -> Done {
    let same = old.as_ref().is_some_and(|o| o.matches(p.own.when.kind(), &p.own.id));
    let r = match p.own.when {
        When::UserRun | When::MachineRun => {
            startup::add_run(p.own.when == When::MachineRun, &p.own.id, &p.launch.command, same)
        }
        When::Task => startup::add_task(
            &startup::TaskSpec {
                path: p.own.id.clone(),
                program: p.launch.program.clone(),
                args: p.launch.args.clone(),
                workdir: p.workdir.clone(),
                delay_secs: p.own.delay as u64,
                highest: p.own.highest,
                description: "Added by Radon".into(),
            },
            same,
        ),
    };
    if let Err(e) = r {
        return Done::msg(Err(e));
    }
    // The place or the name changed: remove the old entry (it is ours too).
    let mut warn = None;
    if let Some(o) = &old
        && !same
        && let Err(e) = remove_own(o)
    {
        warn = Some(e);
    }
    let mut d = Done::msg(Ok(match warn {
        None => lf!("“{}” saved", "«{}» сохранено", p.own.name),
        Some(e) => lf!(
            "“{}” saved; the old entry was not removed: {}",
            "«{}» сохранено; старую запись удалить не удалось: {}",
            p.own.name,
            e
        ),
    }));
    d.own_remove = old;
    d.own_add = Some(p.own);
    d.rescan = true;
    d
}

/// Icon: the program file, otherwise the shortcut itself.
fn icon_path(e: &Entry) -> Option<&str> {
    e.path.as_deref().or(e.shortcut.as_deref())
}

fn source_text(k: Kind) -> &'static str {
    match k {
        Kind::Run {
            machine: false,
            once: false,
            wow: false,
        } => l("Registry, user", "Реестр, пользователь"),
        Kind::Run {
            machine: false,
            once: false,
            wow: true,
        } => l("Registry, user, 32-bit", "Реестр, пользователь, 32 бит"),
        Kind::Run {
            machine: true,
            once: false,
            wow: false,
        } => l("Registry, all users", "Реестр, все пользователи"),
        Kind::Run {
            machine: true,
            once: false,
            wow: true,
        } => l("Registry, all users, 32-bit", "Реестр, все, 32 бит"),
        Kind::Run {
            machine: false,
            once: true,
            ..
        } => l("Run once, user", "Однократно, пользователь"),
        Kind::Run {
            machine: true,
            once: true,
            ..
        } => l("Run once, all users", "Однократно, все пользователи"),
        Kind::Folder { common: false } => l("Startup folder", "Папка автозагрузки"),
        Kind::Folder { common: true } => l("Startup folder, all users", "Папка автозагрузки, все"),
        Kind::Task => l("Scheduled task", "Задача Планировщика"),
        Kind::Service => l("Service", "Служба"),
    }
}

fn sig_text(ui: &egui::Ui, sig: &radon_core::fileinfo::SigInfo) -> RichText {
    let t = theme::t(ui);
    let kind = if sig.catalog {
        l(" (Windows catalog)", " (каталог Windows)")
    } else {
        ""
    };
    match &sig.status {
        SigStatus::Valid => RichText::new(lf!(
            "Signed: {}{kind}",
            "Подписан: {}{kind}",
            sig.signer.as_deref().unwrap_or(l("unknown signer", "неизвестно кем"))
        ))
        .color(t.text),
        SigStatus::Unsigned => RichText::new(l("Not signed", "Не подписан")).color(t.amber),
        SigStatus::Invalid(e) => {
            RichText::new(lf!("Invalid signature: {e}", "Подпись недействительна: {e}")).color(t.red)
        }
        SigStatus::NoAccess => RichText::new(l("Could not open the file", "Файл не удалось открыть")).color(t.weak),
    }
}
