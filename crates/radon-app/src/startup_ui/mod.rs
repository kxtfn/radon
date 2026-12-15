//! Раздел «Автозагрузка»: таблица элементов, подробности справа, своя запись (ТЗ 5.4).
//!
//! Ничего не читается, пока раздел не открыт. Перечисление идёт в фоновом потоке при первом
//! открытии и по кнопке «Обновить» — это не живой список, опроса нет. Изменения выполняются
//! в коротких фоновых потоках со своим COM.

mod form;
mod known;

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Key, Layout, RichText, Sense};
use egui_extras::{Column, TableBuilder};
use radon_core::fileinfo::SigStatus;
use radon_core::startup::{self, Entry, Kind, Scan};

use crate::glyphs::{self, Glyph};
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
}

type Id = (Kind, String);

/// Результат фоновой операции.
struct Done {
    result: Result<String, String>,
    /// Новое состояние переключённого элемента
    toggled: Option<(Id, bool)>,
    /// Что сделать со списком своих записей после успеха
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
    own: Own,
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
    form: Option<Form>,
    confirm: Option<Confirm>,
    message: Option<(String, bool, Instant)>,
    keys_prev: [bool; 5],
    shot_select: Option<String>,
    shot_form: Option<String>,
    /// Отладка: сразу нажать «Сохранить» в форме из RADON_SHOT_STARTUP_FORM
    shot_save: bool,
    scroll_to: Option<usize>,
    /// Отладочный режим снимка: изменения в системе запрещены
    shot: bool,
}

impl Default for StartupPage {
    fn default() -> Self {
        Self::new()
    }
}

impl StartupPage {
    /// Дёшево: ничего не читает, пока раздел не открыт.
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
            form: None,
            confirm: None,
            message: None,
            keys_prev: [false; 5],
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

    /// Фоновая операция со своим COM (MTA) на отдельном потоке.
    fn job(&mut self, ctx: &egui::Context, f: impl FnOnce() -> Done + Send + 'static) {
        // Режим снимка рисует окно за пределами экрана и ловит чужие нажатия клавиш:
        // ничего не меняем в системе.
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

    /// Горячие клавиши. Каркас поглощает Ctrl+F, F5, Esc и стрелки сам, поэтому здесь
    /// смотрим на нажатое состояние клавиш и ловим момент нажатия.
    fn keyboard(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| {
            [
                i.modifiers.command && i.key_down(Key::F),
                i.key_down(Key::F5),
                i.key_down(Key::Escape),
                i.key_down(Key::ArrowUp),
                i.key_down(Key::ArrowDown),
            ]
        });
        let hit: Vec<bool> = now.iter().zip(self.keys_prev).map(|(n, p)| *n && !p).collect();
        self.keys_prev = now;
        let typing = ctx.memory(|m| m.focused()).is_some();
        if hit[0] {
            ctx.memory_mut(|m| m.request_focus(self.search_id));
        }
        if hit[1] {
            self.rescan(ctx);
        }
        if hit[2] {
            if ctx.memory(|m| m.has_focus(self.search_id)) {
                self.search.clear();
                ctx.memory_mut(|m| m.surrender_focus(self.search_id));
            } else if self.confirm.is_none() && !typing {
                if self.form.is_some() {
                    self.form = None;
                } else {
                    self.selected = None;
                }
            }
        }
        if (hit[3] || hit[4]) && !typing && self.form.is_none() && !self.rows.is_empty() {
            let cur = self.selected.as_ref().and_then(|s| {
                self.rows
                    .iter()
                    .position(|&i| self.entries[i].kind == s.0 && self.entries[i].id == s.1)
            });
            let n = self.rows.len();
            let next = match cur {
                Some(i) if hit[3] => i.saturating_sub(1),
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
                        let mut act = f.show(ui, elevated, self.jobs > 0);
                        if self.shot_save && self.loaded && matches!(act, FormAct::None) {
                            self.shot_save = false;
                            act = f.save_act();
                            // Явно заказанная запись из отладочного режима, не случайное нажатие.
                            self.shot = false;
                        }
                        self.form_act(&ctx, act, elevated);
                    } else if let Some(e) = &sel_entry {
                        self.details(ui, &ctx, e, icons, elevated);
                    }
                });
        }

        // Остаток места справа от панели подробностей.
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(t.bg))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                self.toolbar(ui, &ctx);
                ui.spacing_mut().item_spacing.y = 6.0;
                if !self.loaded {
                    ui.centered_and_justified(|ui| ui.spinner());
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
            l("Search: name, publisher or command", "Поиск: имя, издатель или команда")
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
        // `put` ставит курсор за полем ввода, а не за рамкой поиска: сдвигаем его за рамку.
        let gap = rect.right() + ui.spacing().item_spacing.x - ui.cursor().left();
        if gap > 0.0 {
            ui.add_space(gap);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let t = theme::t(ui);
        let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), size::TOOLBAR), Sense::hover());
        ui.painter().rect_filled(bar, 0.0, t.panel);
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, egui::Stroke::new(1.0, t.line));
        let inner = bar.shrink2(egui::vec2(8.0, 0.0));
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                let width = (ui.available_width() - 520.0).clamp(140.0, 264.0);
                self.search_field(ui, width);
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
                        ui.spinner();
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
        let mut tb = TableBuilder::new(ui)
            .id_salt("startup-table")
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::initial(210.0).at_least(120.0).clip(true))
            .column(Column::initial(150.0).at_least(60.0).clip(true))
            .column(Column::initial(84.0).at_least(60.0).clip(true))
            .column(Column::initial(140.0).at_least(60.0).clip(true))
            .column(Column::remainder().at_least(60.0).clip(true).resizable(false));
        if let Some(r) = self.scroll_to.take() {
            tb = tb.scroll_to_row(r, None);
        }
        let mut sort_click = None;
        let mut select = None;
        tb.header(size::HEADER, |mut h| {
            for (i, c) in Col::ALL.iter().enumerate() {
                h.col(|ui| {
                    let t = theme::t(ui);
                    let inner = ui.max_rect();
                    let outer = inner.expand2(egui::vec2(8.0, 0.0));
                    if i + 1 < Col::ALL.len() {
                        ui.painter()
                            .vline(outer.right() - 0.5, outer.y_range(), egui::Stroke::new(1.0, t.line));
                    }
                    let hit = outer.shrink2(egui::vec2(6.0, 0.0));
                    let r = ui.interact(hit, ui.scope_id().with(("startup-hdr", i)), Sense::click());
                    let sorted = self.sort == *c;
                    let color = if sorted || r.hovered() { t.text } else { t.weak };
                    let p = ui.painter();
                    let g = p.layout_no_wrap(c.title().to_string(), egui::FontId::proportional(12.0), color);
                    let y = inner.center().y - g.size().y / 2.0;
                    let gw = g.size().x;
                    p.galley(egui::pos2(inner.left(), y), g, color);
                    if sorted {
                        let rr = egui::Rect::from_center_size(
                            egui::pos2(inner.left() + gw + 7.0, inner.center().y),
                            egui::vec2(12.0, 12.0),
                        );
                        glyphs::paint(p, rr, if self.desc { Glyph::SortDown } else { Glyph::SortUp }, color);
                    }
                    if r.clicked() {
                        sort_click = Some(*c);
                    }
                });
            }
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
                        if sel && c == Col::Name {
                            let outer = ui.max_rect().expand2(egui::vec2(8.0, 0.0));
                            let stripe =
                                egui::Rect::from_min_size(outer.left_top(), egui::vec2(2.0, outer.height() + 1.0));
                            ui.painter()
                                .with_clip_rect(ui.clip_rect().expand2(egui::vec2(8.0, 1.0)))
                                .rect_filled(stripe, 0.0, t.accent);
                        }
                        let dim = if e.enabled { t.text } else { t.weak };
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
                                let tag = own.then(|| {
                                    ui.painter().layout_no_wrap(
                                        "Radon".into(),
                                        egui::FontId::proportional(11.0),
                                        t.accent,
                                    )
                                });
                                let tag_w = tag.as_ref().map_or(0.0, |g| g.size().x + 8.0);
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
                                            egui::Label::new(RichText::new("Radon").size(11.0).color(t.accent))
                                                .selectable(false),
                                        )
                                        .on_hover_text(l("Added by Radon", "Добавлено в Radon"));
                                    });
                                }
                            }
                            Col::Publisher => plain(ui, e.publisher.as_deref().unwrap_or("—"), dim),
                            Col::Status => {
                                if e.enabled {
                                    plain(ui, l("Enabled", "Включено"), t.text)
                                } else {
                                    plain(ui, l("Disabled", "Отключено"), t.faint)
                                }
                            }
                            Col::Source => plain(ui, source_text(e.kind), dim),
                            Col::Command => plain(ui, &e.command, t.weak),
                        }
                    });
                }
                let resp = row.response();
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
        let known = self
            .known
            .as_ref()
            .and_then(|k| k.find(e))
            .map(|k| (k.what().to_string(), k.if_disabled().to_string(), k.level));
        let known = known.as_ref();
        let own = self.own_of(e).cloned();
        // Заголовок: иконка 32 px, имя, под ним состояние и источник.
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.spacing_mut().item_spacing.x = 10.0;
            icons.show_sized(ui, icon_path(e), crate::icons_ui::LARGE);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add(egui::Label::new(RichText::new(&e.name).font(theme::semibold(15.0)).color(t.text)).truncate());
                let state = if e.enabled {
                    l("Enabled", "Включено")
                } else {
                    l("Disabled", "Отключено")
                };
                ui.label(
                    RichText::new(format!("{state} · {}", source_text(e.kind)))
                        .size(12.0)
                        .color(t.weak),
                );
            });
        });
        ui.add_space(10.0);
        let (sep, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter()
            .hline(sep.x_range(), sep.center().y, egui::Stroke::new(1.0, t.line));

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                self.actions(ui, ctx, e, own.as_ref(), elevated);

                // Что это и что будет, если отключить.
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
                            "This is a service that starts with Windows. It is shown here for completeness; services are managed in the Services section.",
                            "Это служба, которая запускается вместе с Windows. Она показана здесь для полноты картины; службами управляют в разделе «Службы».",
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

                self.source(ui, e);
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
                widgets::kv_row(ui, l("Publisher", "Издатель"), e.publisher.clone().unwrap_or_else(|| dash.clone()));
                widgets::kv_row(ui, l("Description", "Описание"), e.description.clone().unwrap_or_else(|| dash.clone()));
                widgets::kv_row(ui, l("Version", "Версия"), e.version.clone().unwrap_or_else(|| dash.clone()));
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
                            if ti.highest { l("Yes", "Да") } else { l("No", "Нет") },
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
                if let Some(ft) = e.disabled_at {
                    widgets::kv_row(ui, l("Disabled on", "Отключено"), crate::fmt::datetime(ft));
                }
                if own.is_some() {
                    widgets::kv_row(ui, l("Added by", "Кем добавлено"), RichText::new("Radon").color(t.accent));
                }
            });
        });
    }

    /// Кнопки: включить/отключить, изменить/удалить своё, открыть расположение файла.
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
                        let mut d = Done::msg(r.map(|_| {
                            if en {
                                lf!("“{}” enabled", "«{}» включено", name)
                            } else {
                                lf!("“{}” disabled", "«{}» отключено", name)
                            }
                        }));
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
                        own: o.clone(),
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

    /// Точный источник и кнопка, которая его открывает.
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
                // Как запустит Windows: задача — в своей рабочей папке, запись реестра — из системной папки.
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
                .strong(),
            );
            ui.add_space(6.0);
            ui.label(l(
                "The entry created by Radon will be removed. The program file itself is not touched.",
                "Запись, созданная Radon, будет удалена. Сам файл программы не затрагивается.",
            ));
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
                    let r = remove_own(&c.own);
                    let mut d = Done::msg(r.map(|_| lf!("“{}” deleted", "«{}» удалено", name)));
                    d.own_remove = Some(c.own);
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

/// Записать элемент (выполняется в фоновом потоке с COM).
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
    // Изменили место или имя — убираем старую запись (она тоже наша).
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

/// Иконка: файл программы, иначе сам ярлык.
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
