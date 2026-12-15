//! Раздел «Процессы»: таблица (список или дерево), сортировка, поиск, контекстное меню.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use eframe::egui::{self, Align, Layout, RichText, Sense};
use egui_extras::{Column, TableBuilder};
use radon_core::collector::{Proc, Snapshot};
use serde::{Deserialize, Serialize};

use crate::icons_ui::Icons;
use crate::{fmt, theme};

pub type Key = (u32, i64);

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Col {
    Name,
    Pid,
    Status,
    Cpu,
    Gpu,
    Memory,
    Disk,
    Net,
    Publisher,
    Description,
    Ppid,
    User,
    Threads,
    Handles,
    Bits,
    Elevated,
    Session,
    StartTime,
    Path,
}

impl Col {
    pub const ALL: [Col; 19] = [
        Col::Name,
        Col::Pid,
        Col::Status,
        Col::Cpu,
        Col::Gpu,
        Col::Memory,
        Col::Disk,
        Col::Net,
        Col::Publisher,
        Col::Description,
        Col::Ppid,
        Col::User,
        Col::Threads,
        Col::Handles,
        Col::Bits,
        Col::Elevated,
        Col::Session,
        Col::StartTime,
        Col::Path,
    ];
    pub const DEFAULT: [Col; 6] = [Col::Name, Col::Status, Col::Cpu, Col::Gpu, Col::Memory, Col::Disk];

    pub fn title(self) -> &'static str {
        match self {
            Col::Name => "Имя",
            Col::Pid => "PID",
            Col::Status => "Состояние",
            Col::Cpu => "ЦП",
            Col::Gpu => "ГП",
            Col::Memory => "Память",
            Col::Disk => "Диск",
            Col::Net => "Сеть",
            Col::Publisher => "Издатель",
            Col::Description => "Описание",
            Col::Ppid => "Родитель",
            Col::User => "Пользователь",
            Col::Threads => "Потоки",
            Col::Handles => "Дескрипторы",
            Col::Bits => "Разрядность",
            Col::Elevated => "Повышен",
            Col::Session => "Сеанс",
            Col::StartTime => "Запущен",
            Col::Path => "Путь",
        }
    }

    pub fn hint(self) -> Option<&'static str> {
        match self {
            Col::Memory => Some("Частный рабочий набор: память, которую занимает только этот процесс"),
            Col::Disk => Some("Чтение и запись файлов, включая файловый кэш"),
            Col::Net => Some("Отправка + приём по сети. Видно только с правами администратора"),
            Col::Cpu => Some("Доля всех логических процессоров"),
            Col::Gpu => {
                Some("Видеокарта: самая высокая нагрузка процесса на один из её блоков (3D, видео, копирование)")
            }
            _ => None,
        }
    }

    pub fn width(self) -> f32 {
        match self {
            Col::Name => 230.0,
            Col::Pid | Col::Ppid | Col::Session | Col::Bits | Col::Threads => 70.0,
            Col::Cpu | Col::Gpu => 70.0,
            Col::Memory | Col::Disk | Col::Handles => 90.0,
            Col::Net => 100.0,
            Col::Status | Col::Elevated => 100.0,
            Col::Publisher | Col::Description | Col::User => 170.0,
            Col::StartTime => 140.0,
            Col::Path => 300.0,
        }
    }

    fn numeric(self) -> bool {
        matches!(
            self,
            Col::Pid
                | Col::Cpu
                | Col::Gpu
                | Col::Memory
                | Col::Disk
                | Col::Net
                | Col::Ppid
                | Col::Threads
                | Col::Handles
                | Col::Session
        )
    }

    /// Новый столбец сортировки: числа — по убыванию, текст — по возрастанию.
    pub fn default_desc(self) -> bool {
        matches!(
            self,
            Col::Cpu | Col::Gpu | Col::Memory | Col::Disk | Col::Net | Col::Threads | Col::Handles | Col::StartTime
        )
    }
}

#[derive(Clone, Copy)]
struct Row {
    idx: usize,
    depth: u16,
    has_children: bool,
}

#[derive(PartialEq, Clone)]
struct ViewKey {
    seq: u64,
    search: String,
    sort: Col,
    desc: bool,
    tree: bool,
    collapsed: u64,
}

#[derive(Default)]
pub struct ProcView {
    rows: Vec<Row>,
    key: Option<ViewKey>,
    pub collapsed: HashSet<Key>,
    collapsed_ver: u64,
    /// Перетаскиваемый заголовок столбца
    drag: Option<Col>,
    /// Прямоугольники заголовков прошлого кадра — для расчёта места вставки
    header_rects: Vec<(Col, egui::Rect)>,
}

/// Что пользователь сделал в таблице за кадр.
pub enum Act {
    Select(Key),
    Kill(Key),
    KillTree(Key),
    Suspend(u32, bool),
    Priority(u32, u32),
    OpenLocation(String),
    Properties(String),
    Copy(String),
    Search(String),
    RestartAdmin,
    SortBy(Col),
    ToggleColumn(Col),
    ToggleNode(Key),
    /// Переставить столбец на позицию (индекс в списке до перестановки)
    MoveColumn(Col, usize),
    /// Пользователь изменил ширину столбца
    ColumnWidth(Col, f32),
}

impl ProcView {
    pub fn toggle(&mut self, k: Key) {
        if !self.collapsed.remove(&k) {
            self.collapsed.insert(k);
        }
        self.collapsed_ver += 1;
    }

    /// Пересчитывает порядок строк только когда что-то поменялось.
    fn rebuild(&mut self, snap: &Snapshot, s: &crate::settings::Settings, search: &str) {
        let key = ViewKey {
            seq: snap.seq,
            search: search.to_string(),
            sort: s.sort,
            desc: s.sort_desc,
            tree: s.tree,
            collapsed: self.collapsed_ver,
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        let q = search.trim().to_lowercase();
        let cmp = |a: &usize, b: &usize| {
            let o = compare(&snap.procs[*a], &snap.procs[*b], s.sort);
            let o = if s.sort_desc { o.reverse() } else { o };
            o.then(snap.procs[*a].raw.pid.cmp(&snap.procs[*b].raw.pid))
        };

        self.rows.clear();
        if !q.is_empty() || !s.tree {
            let mut idx: Vec<usize> = (0..snap.procs.len()).filter(|&i| matches(&snap.procs[i], &q)).collect();
            idx.sort_by(cmp);
            self.rows.extend(idx.into_iter().map(|idx| Row {
                idx,
                depth: 0,
                has_children: false,
            }));
        } else {
            let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
            let mut roots = Vec::new();
            for (i, p) in snap.procs.iter().enumerate() {
                match snap.parent_of(&p.raw).and_then(|par| snap.index.get(&par.raw.pid)) {
                    Some(&pi) => children.entry(pi).or_default().push(i),
                    None => roots.push(i),
                }
            }
            roots.sort_by(cmp);
            for v in children.values_mut() {
                v.sort_by(cmp);
            }
            let mut stack: Vec<(usize, u16)> = roots.into_iter().rev().map(|i| (i, 0)).collect();
            while let Some((i, d)) = stack.pop() {
                let kids = children.get(&i);
                self.rows.push(Row {
                    idx: i,
                    depth: d,
                    has_children: kids.is_some(),
                });
                if let Some(k) = kids
                    && !self.collapsed.contains(&snap.procs[i].key())
                {
                    stack.extend(k.iter().rev().map(|&c| (c, d + 1)));
                }
            }
        }
        self.key = Some(key);
    }

    pub fn row_of(&self, snap: &Snapshot, k: Key) -> Option<usize> {
        self.rows.iter().position(|r| snap.procs[r.idx].key() == k)
    }

    pub fn key_at(&self, snap: &Snapshot, row: usize) -> Option<Key> {
        self.rows.get(row).map(|r| snap.procs[r.idx].key())
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        snap: &Snapshot,
        s: &crate::settings::Settings,
        search: &str,
        selected: Option<Key>,
        scroll_to: Option<usize>,
        icons: &mut Icons,
        acts: &mut Vec<Act>,
    ) {
        self.rebuild(snap, s, search);
        let cols: Vec<Col> = s.columns.clone();
        let tree = s.tree && search.trim().is_empty();
        // Состояние ширин egui хранит по номеру столбца, поэтому id таблицы зависит от порядка:
        // после перестановки ширины берутся из настроек, а не «съезжают» на соседей.
        let mut tb = TableBuilder::new(ui)
            .id_salt(("procs", &cols))
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center));
        for (i, c) in cols.iter().enumerate() {
            let w = s.widths.get(c).copied().unwrap_or_else(|| c.width());
            tb = tb.column(if i + 1 == cols.len() {
                Column::remainder().at_least(60.0).clip(true)
            } else {
                Column::initial(w).at_least(40.0).clip(true)
            });
        }
        if let Some(r) = scroll_to {
            tb = tb.scroll_to_row(r, None);
        }

        let mem_scale = (snap.mem_total as f32 * 0.08).max(1.0);
        let mut rects: Vec<(Col, egui::Rect)> = Vec::with_capacity(cols.len());
        let prev_rects = std::mem::take(&mut self.header_rects);
        let drag = &mut self.drag;
        tb.header(28.0, |mut h| {
            for &c in &cols {
                h.col(|ui| {
                    let rect = ui.max_rect();
                    rects.push((c, rect));
                    // Края оставляем свободными: там ручки изменения ширины.
                    let hit = rect.shrink2(egui::vec2(6.0, 0.0));
                    let mut r = ui.interact(hit, ui.scope_id().with(("hdr", c)), Sense::click_and_drag());
                    let active = s.sort == c;
                    let arrow = if active {
                        if s.sort_desc { " ↓" } else { " ↑" }
                    } else {
                        ""
                    };
                    let mut text = RichText::new(format!("{}{arrow}", c.title())).small();
                    text = if active {
                        text.strong()
                    } else {
                        text.color(ui.visuals().weak_text_color())
                    };
                    let layout = if c.numeric() {
                        Layout::right_to_left(Align::Center)
                    } else {
                        Layout::left_to_right(Align::Center)
                    };
                    ui.with_layout(layout, |ui| {
                        ui.add(egui::Label::new(text).selectable(false));
                    });
                    if let Some(hint) = c.hint() {
                        r = r.on_hover_text(hint);
                    }
                    if r.clicked() {
                        acts.push(Act::SortBy(c));
                    }
                    if r.drag_started() {
                        *drag = Some(c);
                    }
                    if r.drag_stopped()
                        && let (Some(from), Some(pos)) = (drag.take(), r.interact_pointer_pos())
                    {
                        acts.push(Act::MoveColumn(from, drop_index(&prev_rects, pos.x)));
                    }
                    r.context_menu(|ui| columns_menu(ui, &cols, acts));
                });
            }
        })
        .body(|body| {
            body.rows(26.0, self.rows.len(), |mut row| {
                let r = self.rows[row.index()];
                let p = &snap.procs[r.idx];
                let key = p.key();
                row.set_selected(selected == Some(key));
                for &c in &cols {
                    row.col(|ui| {
                        cell(ui, c, p, r, tree, mem_scale, &self.collapsed, icons, acts);
                    });
                }
                let resp = row.response();
                if resp.clicked() || resp.secondary_clicked() {
                    acts.push(Act::Select(key));
                }
                resp.context_menu(|ui| process_menu(ui, p, acts));
            });
        });

        // Ширины столбцов (кроме последнего, он тянется на остаток) — в настройки.
        for (i, (c, rect)) in rects.iter().enumerate() {
            if i + 1 < rects.len() {
                let saved = s.widths.get(c).copied().unwrap_or_else(|| c.width());
                if (saved - rect.width()).abs() > 0.5 {
                    acts.push(Act::ColumnWidth(*c, rect.width()));
                }
            }
        }

        // Пока тянем заголовок: «призрак» у курсора и линия места вставки.
        if let Some(c) = self.drag {
            if let Some(pos) = ui.ctx().pointer_interact_pos() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                let painter = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::unique("col-drag"),
                ));
                let accent = ui.visuals().selection.stroke.color;
                if let Some(first) = rects.first() {
                    let i = drop_index(&rects, pos.x);
                    let x = rects
                        .get(i)
                        .map(|r| r.1.left())
                        .unwrap_or_else(|| rects.last().unwrap().1.right());
                    let top = first.1.top();
                    painter.line_segment(
                        [egui::pos2(x, top), egui::pos2(x, top + 28.0)],
                        egui::Stroke::new(2.0, accent),
                    );
                }
                let galley = painter.layout_no_wrap(
                    c.title().to_string(),
                    egui::FontId::proportional(12.0),
                    ui.visuals().strong_text_color(),
                );
                let rect =
                    egui::Rect::from_min_size(pos + egui::vec2(12.0, 4.0), galley.size() + egui::vec2(12.0, 6.0));
                painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
                painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0, accent), egui::StrokeKind::Inside);
                painter.galley(
                    rect.min + egui::vec2(6.0, 3.0),
                    galley,
                    ui.visuals().strong_text_color(),
                );
            }
            if !ui.ctx().input(|i| i.pointer.any_down()) {
                self.drag = None;
            }
        }
        self.header_rects = rects;
    }
}

/// Куда вставить столбец, если отпустить его в точке x: перед первым столбцом,
/// чья середина правее x, или в конец.
fn drop_index(rects: &[(Col, egui::Rect)], x: f32) -> usize {
    rects.iter().position(|(_, r)| x < r.center().x).unwrap_or(rects.len())
}

fn matches(p: &Proc, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    p.raw.name.to_lowercase().contains(q)
        || p.raw.pid.to_string() == q
        || p.info.path.as_deref().is_some_and(|x| x.to_lowercase().contains(q))
        || p.info.description().is_some_and(|x| x.to_lowercase().contains(q))
        || p.info.company().is_some_and(|x| x.to_lowercase().contains(q))
}

fn compare(a: &Proc, b: &Proc, c: Col) -> Ordering {
    let s = |x: Option<&str>, y: Option<&str>| {
        x.unwrap_or("\u{10FFFF}")
            .to_lowercase()
            .cmp(&y.unwrap_or("\u{10FFFF}").to_lowercase())
    };
    match c {
        Col::Name => a.raw.name.to_lowercase().cmp(&b.raw.name.to_lowercase()),
        Col::Pid => a.raw.pid.cmp(&b.raw.pid),
        Col::Status => a.raw.suspended.cmp(&b.raw.suspended),
        Col::Cpu => a.cpu.total_cmp(&b.cpu),
        Col::Gpu => a.gpu.total_cmp(&b.gpu),
        Col::Memory => a.raw.private_ws.cmp(&b.raw.private_ws),
        Col::Disk => a.io_rate.cmp(&b.io_rate),
        Col::Net => a.net.map(|n| n.rate()).cmp(&b.net.map(|n| n.rate())),
        Col::Publisher => s(a.info.company(), b.info.company()),
        Col::Description => s(a.info.description(), b.info.description()),
        Col::Ppid => a.raw.ppid.cmp(&b.raw.ppid),
        Col::User => s(a.info.user.as_deref(), b.info.user.as_deref()),
        Col::Threads => a.raw.threads.cmp(&b.raw.threads),
        Col::Handles => a.raw.handles.cmp(&b.raw.handles),
        Col::Bits => a.info.is_32bit.cmp(&b.info.is_32bit),
        Col::Elevated => a.info.elevated.cmp(&b.info.elevated),
        Col::Session => a.raw.session.cmp(&b.raw.session),
        Col::StartTime => a.raw.create_time.cmp(&b.raw.create_time),
        Col::Path => s(a.info.path.as_deref(), b.info.path.as_deref()),
    }
}

pub fn display_name(p: &Proc) -> &str {
    match p.raw.pid {
        0 => "Бездействие системы",
        _ => &p.raw.name,
    }
}

#[allow(clippy::too_many_arguments)]
fn cell(
    ui: &mut egui::Ui,
    c: Col,
    p: &Proc,
    r: Row,
    tree: bool,
    mem_scale: f32,
    collapsed: &HashSet<Key>,
    icons: &mut Icons,
    acts: &mut Vec<Act>,
) {
    let right = |ui: &mut egui::Ui, text: String, heat: Option<egui::Color32>| {
        if let Some(col) = heat {
            let rect = ui.max_rect().expand2(egui::vec2(4.0, 2.0));
            ui.painter().rect_filled(rect, 0.0, col);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(egui::Label::new(text).selectable(false));
        });
    };
    let text = |ui: &mut egui::Ui, t: &str| {
        ui.add(egui::Label::new(t).selectable(false).truncate());
    };
    let dash = "—";
    match c {
        Col::Name => {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add_space(r.depth as f32 * 16.0);
            if r.has_children {
                let open = !collapsed.contains(&p.key());
                let glyph = if open {
                    theme::icon::CHEVRON_DOWN
                } else {
                    theme::icon::CHEVRON_RIGHT
                };
                let b = ui.add(
                    egui::Button::new(theme::icon_text(glyph, 9.0).color(ui.visuals().weak_text_color()))
                        .frame(false)
                        .min_size(egui::vec2(12.0, 12.0)),
                );
                if b.clicked() {
                    acts.push(Act::ToggleNode(p.key()));
                }
            } else if tree {
                ui.add_space(12.0);
            }
            icons.show(ui, p.info.path.as_deref());
            text(ui, display_name(p));
        }
        Col::Pid => right(ui, p.raw.pid.to_string(), None),
        Col::Status => {
            if p.raw.suspended {
                ui.add(egui::Label::new(RichText::new("Приостановлен").color(theme::warn(ui))).selectable(false));
            } else {
                text(ui, "Работает");
            }
        }
        Col::Cpu => right(ui, fmt::pct(p.cpu), theme::heat(ui, p.cpu / 25.0)),
        Col::Gpu => right(ui, fmt::pct(p.gpu), theme::heat(ui, p.gpu / 50.0)),
        Col::Memory => right(
            ui,
            fmt::bytes(p.raw.private_ws),
            theme::heat(ui, p.raw.private_ws as f32 / mem_scale),
        ),
        Col::Disk => right(
            ui,
            fmt::rate(p.io_rate),
            theme::heat(ui, p.io_rate as f32 / (50.0 * 1024.0 * 1024.0)),
        ),
        Col::Net => match p.net {
            Some(n) => right(
                ui,
                fmt::bits(n.rate()),
                theme::heat(ui, n.rate() as f32 / (5.0 * 1024.0 * 1024.0)),
            ),
            None => right(ui, dash.into(), None),
        },
        Col::Publisher => text(ui, p.info.company().unwrap_or(dash)),
        Col::Description => text(ui, p.info.description().unwrap_or(dash)),
        Col::Ppid => right(
            ui,
            if p.raw.pid <= 4 {
                dash.into()
            } else {
                p.raw.ppid.to_string()
            },
            None,
        ),
        Col::User => text(ui, p.info.user.as_deref().unwrap_or(dash)),
        Col::Threads => right(ui, p.raw.threads.to_string(), None),
        Col::Handles => right(ui, fmt::num(p.raw.handles as u64), None),
        Col::Bits => text(
            ui,
            match p.info.is_32bit {
                Some(true) => "32 бит",
                Some(false) => "64 бит",
                None => dash,
            },
        ),
        Col::Elevated => text(
            ui,
            match p.info.elevated {
                Some(true) => "Да",
                Some(false) => "Нет",
                None => dash,
            },
        ),
        Col::Session => right(ui, p.raw.session.to_string(), None),
        Col::StartTime => text(ui, &radon_core::util::format_local_time(p.raw.create_time)),
        Col::Path => text(ui, p.info.path.as_deref().unwrap_or(dash)),
    }
}

fn columns_menu(ui: &mut egui::Ui, cols: &[Col], acts: &mut Vec<Act>) {
    ui.label(RichText::new("Столбцы").weak());
    for c in Col::ALL {
        let mut on = cols.contains(&c);
        let enabled = c != Col::Name;
        if ui
            .add_enabled(enabled, egui::Checkbox::new(&mut on, c.title()))
            .clicked()
        {
            acts.push(Act::ToggleColumn(c));
        }
    }
}

pub fn columns_button(ui: &mut egui::Ui, cols: &[Col], acts: &mut Vec<Act>) {
    ui.menu_button("Столбцы", |ui| columns_menu(ui, cols, acts));
}

pub fn process_menu(ui: &mut egui::Ui, p: &Proc, acts: &mut Vec<Act>) {
    let key = p.key();
    ui.label(RichText::new(format!("{} · PID {}", display_name(p), p.raw.pid)).weak());
    ui.separator();
    if ui.button("Завершить процесс").clicked() {
        acts.push(Act::Kill(key));
        ui.close();
    }
    if ui.button("Завершить дерево процессов").clicked() {
        acts.push(Act::KillTree(key));
        ui.close();
    }
    let susp = p.raw.suspended;
    if ui
        .button(if susp {
            "Возобновить"
        } else {
            "Приостановить"
        })
        .clicked()
    {
        acts.push(Act::Suspend(p.raw.pid, susp));
        ui.close();
    }
    ui.menu_button("Приоритет", |ui| {
        let cur = priority_from_base(p.raw.base_priority);
        for &(class, name) in radon_core::actions::PRIORITIES {
            if ui.radio(cur == Some(class), name).clicked() {
                acts.push(Act::Priority(p.raw.pid, class));
                ui.close();
            }
        }
    });
    ui.separator();
    let path = p.info.path.clone();
    let has = path.is_some();
    if ui
        .add_enabled(has, egui::Button::new("Открыть расположение файла"))
        .clicked()
    {
        acts.push(Act::OpenLocation(path.clone().unwrap()));
        ui.close();
    }
    if ui.add_enabled(has, egui::Button::new("Свойства файла")).clicked() {
        acts.push(Act::Properties(path.clone().unwrap()));
        ui.close();
    }
    if ui.add_enabled(has, egui::Button::new("Копировать путь")).clicked() {
        acts.push(Act::Copy(path.clone().unwrap()));
        ui.close();
    }
    if ui.button("Найти в интернете").clicked() {
        acts.push(Act::Search(p.raw.name.clone()));
        ui.close();
    }
}

/// Базовый приоритет процесса → класс приоритета.
pub fn priority_from_base(base: i32) -> Option<u32> {
    Some(match base {
        4 => 0x40,
        6 => 0x4000,
        8 => 0x20,
        10 => 0x8000,
        13 => 0x80,
        24 => 0x100,
        _ => return None,
    })
}
