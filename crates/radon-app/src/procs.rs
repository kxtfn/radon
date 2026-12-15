//! Раздел «Процессы»: таблица (список или дерево), сортировка, поиск, контекстное меню.

use crate::i18n::l;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use eframe::egui::{self, Align, Layout, RichText, Sense};
use egui_extras::{Column, TableBuilder};
use radon_core::collector::{Proc, Snapshot};
use serde::{Deserialize, Serialize};

use crate::glyphs::{self, Glyph};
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
            Col::Name => l("Name", "Имя"),
            Col::Pid => "PID",
            Col::Status => l("Status", "Состояние"),
            Col::Cpu => l("CPU", "ЦП"),
            Col::Gpu => l("GPU", "ГП"),
            Col::Memory => l("Memory", "Память"),
            Col::Disk => l("Disk", "Диск"),
            Col::Net => l("Network", "Сеть"),
            Col::Publisher => l("Publisher", "Издатель"),
            Col::Description => l("Description", "Описание"),
            Col::Ppid => l("Parent PID", "Родитель"),
            Col::User => l("User", "Пользователь"),
            Col::Threads => l("Threads", "Потоки"),
            Col::Handles => l("Handles", "Дескрипторы"),
            Col::Bits => l("Architecture", "Разрядность"),
            Col::Elevated => l("Elevated", "Повышен"),
            Col::Session => l("Session", "Сеанс"),
            Col::StartTime => l("Started", "Запущен"),
            Col::Path => l("Path", "Путь"),
        }
    }

    pub fn hint(self) -> Option<&'static str> {
        match self {
            Col::Memory => Some(l(
                "Private working set: memory used by this process alone",
                "Частный рабочий набор: память, которую занимает только этот процесс",
            )),
            Col::Disk => Some(l(
                "File reads and writes, including the file cache",
                "Чтение и запись файлов, включая файловый кэш",
            )),
            Col::Net => Some(l(
                "Network send + receive. Visible only as administrator",
                "Отправка + приём по сети. Видно только с правами администратора",
            )),
            Col::Cpu => Some(l("Share of all logical processors", "Доля всех логических процессоров")),
            Col::Gpu => Some(l(
                "Graphics card: the process's highest load on any one of its engines (3D, video, copy)",
                "Видеокарта: самая высокая нагрузка процесса на один из её блоков (3D, видео, копирование)",
            )),
            _ => None,
        }
    }

    pub fn width(self) -> f32 {
        match self {
            Col::Name => 240.0,
            Col::Status => 112.0,
            Col::Cpu => 60.0,
            Col::Gpu => 56.0,
            Col::Memory => 88.0,
            Col::Disk => 80.0,
            Col::Net => 96.0,
            Col::Pid | Col::Ppid | Col::Session | Col::Threads => 70.0,
            Col::Bits => 90.0,
            Col::Handles => 90.0,
            Col::Elevated => 80.0,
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
    /// Свёрнутый узел дерева: числа в строке — сумма по всей ветке.
    total: Option<Totals>,
}

/// Сумма нагрузки по ветке дерева (процесс + все потомки).
#[derive(Clone, Copy, Default, PartialEq)]
struct Totals {
    cpu: f32,
    gpu: f32,
    mem: u64,
    disk: u64,
    net: Option<u64>,
    threads: u64,
    handles: u64,
}

impl Totals {
    fn own(p: &Proc) -> Self {
        Totals {
            cpu: p.cpu,
            gpu: p.gpu,
            mem: p.raw.private_ws,
            disk: p.io_rate,
            net: p.net.map(|n| n.rate()),
            threads: p.raw.threads as u64,
            handles: p.raw.handles as u64,
        }
    }

    fn add(&mut self, o: &Totals) {
        self.cpu += o.cpu;
        self.gpu += o.gpu;
        self.mem += o.mem;
        self.disk += o.disk;
        self.net = match (self.net, o.net) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
        };
        self.threads += o.threads;
        self.handles += o.handles;
    }

    /// Сравнение по числовому столбцу; None — столбец не числовой.
    fn cmp(&self, o: &Totals, c: Col) -> Option<Ordering> {
        Some(match c {
            Col::Cpu => self.cpu.total_cmp(&o.cpu),
            Col::Gpu => self.gpu.total_cmp(&o.gpu),
            Col::Memory => self.mem.cmp(&o.mem),
            Col::Disk => self.disk.cmp(&o.disk),
            Col::Net => self.net.cmp(&o.net),
            Col::Threads => self.threads.cmp(&o.threads),
            Col::Handles => self.handles.cmp(&o.handles),
            _ => return None,
        })
    }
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
                total: None,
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
            // Суммы по веткам: обход в глубину, затем снизу вверх добавляем детей к родителю.
            let mut totals: Vec<Totals> = snap.procs.iter().map(Totals::own).collect();
            let mut order = Vec::with_capacity(snap.procs.len());
            let mut walk: Vec<usize> = roots.clone();
            while let Some(i) = walk.pop() {
                order.push(i);
                if let Some(k) = children.get(&i) {
                    walk.extend(k.iter().copied());
                }
            }
            for &i in order.iter().rev() {
                if let Some(k) = children.get(&i) {
                    for &c in k {
                        let t = totals[c];
                        totals[i].add(&t);
                    }
                }
            }
            // В дереве числовые столбцы сортируются по сумме ветки: «тяжёлое» дерево с лёгким
            // родителем (explorer → Telegram) поднимается наверх.
            let tree_cmp = |a: &usize, b: &usize| {
                let o = totals[*a]
                    .cmp(&totals[*b], s.sort)
                    .unwrap_or_else(|| compare(&snap.procs[*a], &snap.procs[*b], s.sort));
                let o = if s.sort_desc { o.reverse() } else { o };
                o.then(snap.procs[*a].raw.pid.cmp(&snap.procs[*b].raw.pid))
            };
            roots.sort_by(tree_cmp);
            for v in children.values_mut() {
                v.sort_by(tree_cmp);
            }
            let mut stack: Vec<(usize, u16)> = roots.into_iter().rev().map(|i| (i, 0)).collect();
            while let Some((i, d)) = stack.pop() {
                let kids = children.get(&i);
                let collapsed = kids.is_some() && self.collapsed.contains(&snap.procs[i].key());
                self.rows.push(Row {
                    idx: i,
                    depth: d,
                    has_children: kids.is_some(),
                    total: collapsed.then_some(totals[i]),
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

    /// Прямоугольник заголовка столбца (по имени варианта, для отладочного режима).
    pub fn header_rect(&self, name: &str) -> Option<egui::Rect> {
        self.header_rects
            .iter()
            .find(|(c, _)| format!("{c:?}") == name)
            .map(|(_, r)| *r)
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
        // Имя тянется на всё свободное место (как в макете), остальные столбцы — своей ширины.
        for c in &cols {
            let w = s.widths.get(c).copied().unwrap_or_else(|| c.width());
            tb = tb.column(if *c == Col::Name {
                Column::initial(w).at_least(120.0).clip(true)
            } else {
                Column::initial(w).at_least(40.0).clip(true)
            });
        }
        // Пустой столбец справа забирает свободное место (как в Проводнике),
        // поэтому все настоящие столбцы, включая «Имя», меняют ширину перетаскиванием.
        tb = tb.column(Column::remainder().resizable(false));
        if let Some(r) = scroll_to {
            tb = tb.scroll_to_row(r, None);
        }

        let lead = Leaders::of(snap);
        let ncols = cols.len();
        let mut rects: Vec<(Col, egui::Rect)> = Vec::with_capacity(ncols);
        let prev_rects = std::mem::take(&mut self.header_rects);
        let drag = &mut self.drag;
        tb.header(theme::size::HEADER, |mut h| {
            for (i, &c) in cols.iter().enumerate() {
                h.col(|ui| {
                    let t = theme::t(ui);
                    let inner = ui.max_rect();
                    let outer = inner.expand2(egui::vec2(8.0, 0.0));
                    rects.push((c, outer));
                    let dragging = *drag == Some(c);
                    if dragging {
                        ui.painter().rect_filled(outer, 0.0, t.hover);
                    }
                    if i < ncols {
                        ui.painter()
                            .vline(outer.right() - 0.5, outer.y_range(), egui::Stroke::new(1.0, t.line));
                    }
                    // Края оставляем свободными: там ручки изменения ширины.
                    let hit = outer.shrink2(egui::vec2(6.0, 0.0));
                    let mut r = ui.interact(hit, ui.scope_id().with(("hdr", c)), Sense::click_and_drag());
                    let sorted = s.sort == c;
                    let color = if dragging {
                        t.faint
                    } else if sorted || r.hovered() {
                        t.text
                    } else {
                        t.weak
                    };
                    header_label(ui, inner, c, sorted.then_some(s.sort_desc), color);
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
            // Пустой столбец-заполнитель.
            h.col(|_| {});
        })
        .body(|body| {
            body.rows(theme::size::ROW, self.rows.len(), |mut row| {
                let r = self.rows[row.index()];
                let p = &snap.procs[r.idx];
                let key = p.key();
                let sel = selected == Some(key);
                row.set_selected(sel);
                for (i, &c) in cols.iter().enumerate() {
                    row.col(|ui| {
                        if sel && i == 0 {
                            // Полоса 2 px акцентного цвета у выбранной строки.
                            let outer = ui.max_rect().expand2(egui::vec2(8.0, 0.0));
                            let stripe =
                                egui::Rect::from_min_size(outer.left_top(), egui::vec2(2.0, outer.height() + 1.0));
                            ui.painter()
                                .with_clip_rect(ui.clip_rect().expand2(egui::vec2(8.0, 1.0)))
                                .rect_filled(stripe, 0.0, theme::t(ui).accent);
                        }
                        cell(
                            ui,
                            c,
                            p,
                            r,
                            tree,
                            sel,
                            &lead,
                            snap.mem_total,
                            &self.collapsed,
                            icons,
                            acts,
                        );
                    });
                }
                row.col(|_| {});
                let resp = row.response();
                if resp.clicked() || resp.secondary_clicked() {
                    acts.push(Act::Select(key));
                }
                resp.context_menu(|ui| process_menu(ui, p, acts));
            });
        });

        // Ширины столбцов — в настройки.
        for (c, rect) in rects.iter() {
            {
                // rect — внешний прямоугольник ячейки, а Column::initial ждёт ширину без полей (2×8 px).
                let w = rect.width() - 16.0;
                let saved = s.widths.get(c).copied().unwrap_or_else(|| c.width());
                if (saved - w).abs() > 0.5 {
                    acts.push(Act::ColumnWidth(*c, w));
                }
            }
        }

        // Пока тянем заголовок: «призрак» у курсора и линия места вставки.
        if let Some(c) = self.drag {
            if let Some(pos) = ui.ctx().pointer_interact_pos() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                let t = theme::t(ui);
                let painter = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::unique("col-drag"),
                ));
                if let Some(first) = rects.first() {
                    let i = drop_index(&rects, pos.x);
                    let x = rects
                        .get(i)
                        .map(|r| r.1.left())
                        .unwrap_or_else(|| rects.last().unwrap().1.right());
                    let (top, bottom) = (first.1.top(), ui.max_rect().bottom());
                    painter.rect_filled(
                        egui::Rect::from_min_max(egui::pos2(x - 1.0, top), egui::pos2(x + 1.0, bottom)),
                        0.0,
                        t.accent,
                    );
                    let tri = |y: f32, dir: f32| {
                        egui::Shape::convex_polygon(
                            vec![
                                egui::pos2(x - 4.0, y),
                                egui::pos2(x + 4.0, y),
                                egui::pos2(x, y + 4.0 * dir),
                            ],
                            t.accent,
                            egui::Stroke::NONE,
                        )
                    };
                    painter.add(tri(top, 1.0));
                    painter.add(tri(bottom, -1.0));
                }
                let w = c.width().clamp(72.0, 140.0);
                let ghost = egui::Rect::from_min_size(pos + egui::vec2(-w / 2.0, -14.0), egui::vec2(w, 28.0));
                painter.rect(
                    ghost,
                    0.0,
                    t.panel,
                    egui::Stroke::new(1.0, t.accent),
                    egui::StrokeKind::Inside,
                );
                let inner = ghost.shrink2(egui::vec2(8.0, 0.0));
                let galley = painter.layout_no_wrap(c.title().to_string(), egui::FontId::proportional(12.0), t.text);
                let gx = if c.numeric() {
                    inner.right() - galley.size().x
                } else {
                    inner.left()
                };
                painter.galley(egui::pos2(gx, inner.center().y - galley.size().y / 2.0), galley, t.text);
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
        0 => l("System Idle Process", "Бездействие системы"),
        _ => &p.raw.name,
    }
}

/// Лидеры столбцов: полоса нагрузки считается от самого большого значения в столбце
/// (с нижней границей, чтобы фоновая мелочь не рисовала полные полосы).
struct Leaders {
    cpu: f32,
    gpu: f32,
    mem: f32,
    disk: f32,
    net: f32,
}

impl Leaders {
    fn of(snap: &Snapshot) -> Self {
        let mut l = Leaders {
            cpu: 10.0,
            gpu: 10.0,
            mem: 256.0 * MB,
            disk: MB,
            net: MB / 8.0,
        };
        for p in &snap.procs {
            if p.raw.pid == 0 {
                continue; // «Бездействие системы» — не нагрузка
            }
            l.cpu = l.cpu.max(p.cpu);
            l.gpu = l.gpu.max(p.gpu);
            l.mem = l.mem.max(p.raw.private_ws as f32);
            l.disk = l.disk.max(p.io_rate as f32);
            l.net = l.net.max(p.net.map_or(0, |n| n.rate()) as f32);
        }
        l
    }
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

/// Число справа и полоса нагрузки 2 px у нижнего края ячейки, растущая справа.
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

/// Подпись заголовка: 12 px, у отсортированного — треугольник.
fn header_label(ui: &mut egui::Ui, inner: egui::Rect, c: Col, sort_desc: Option<bool>, color: egui::Color32) {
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

#[allow(clippy::too_many_arguments)]
fn cell(
    ui: &mut egui::Ui,
    c: Col,
    p: &Proc,
    r: Row,
    tree: bool,
    sel: bool,
    lead: &Leaders,
    mem_total: u64,
    collapsed: &HashSet<Key>,
    icons: &mut Icons,
    acts: &mut Vec<Act>,
) {
    let t = theme::t(ui);
    let plain = |ui: &mut egui::Ui, s: &str, color: egui::Color32| {
        ui.add(
            egui::Label::new(RichText::new(s).color(color))
                .selectable(false)
                .truncate(),
        );
    };
    let right_plain = |ui: &mut egui::Ui, s: String| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(egui::Label::new(RichText::new(s).color(t.text)).selectable(false));
        });
    };
    let dash = "—";
    let name_color = if p.raw.suspended { t.amber } else { t.text };
    match c {
        Col::Name => {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(r.depth as f32 * theme::size::TREE_STEP - 2.0);
            if r.has_children {
                let open = !collapsed.contains(&p.key());
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), Sense::click());
                let g = if open { Glyph::ChevronDown } else { Glyph::ChevronRight };
                glyphs::paint(ui.painter(), rect, g, if resp.hovered() { t.text } else { t.weak });
                if resp.clicked() {
                    acts.push(Act::ToggleNode(p.key()));
                }
            } else if tree {
                ui.add_space(16.0);
            }
            ui.add_space(2.0);
            icons.show(ui, p.info.path.as_deref());
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(RichText::new(display_name(p)).color(name_color))
                    .selectable(false)
                    .truncate(),
            );
        }
        Col::Pid => right_plain(ui, p.raw.pid.to_string()),
        Col::Status => {
            if p.raw.suspended {
                plain(ui, l("Suspended", "Приостановлен"), t.amber);
            } else {
                plain(ui, l("Running", "Выполняется"), t.weak);
            }
        }
        Col::Cpu => {
            let v = r.total.map_or(p.cpu, |t| t.cpu);
            number(ui, fmt::pct(v), v / lead.cpu, level(v, 50.0, 85.0, 0.05), sel)
        }
        Col::Gpu => {
            let v = r.total.map_or(p.gpu, |t| t.gpu);
            number(ui, fmt::pct(v), v / lead.gpu, level(v, 50.0, 85.0, 0.05), sel)
        }
        Col::Memory => {
            let b = r.total.map_or(p.raw.private_ws, |t| t.mem);
            let total = mem_total.max(1) as f32;
            number(
                ui,
                fmt::bytes(b),
                b as f32 / lead.mem,
                level(b as f32 / total, 0.10, 0.25, 0.0),
                sel,
            )
        }
        Col::Disk => {
            let b = r.total.map_or(p.io_rate, |t| t.disk);
            let v = b as f32;
            number(
                ui,
                fmt::rate(b),
                v / lead.disk,
                level(v, 50.0 * MB, 200.0 * MB, 0.05 * MB),
                sel,
            )
        }
        Col::Net => match r.total.map_or(p.net.map(|n| n.rate()), |t| t.net) {
            Some(b) => {
                let v = b as f32;
                // 50 и 200 Мбит/с
                number(ui, fmt::bits(b), v / lead.net, level(v, 6.25e6, 25e6, 6250.0), sel)
            }
            None => number(ui, dash.into(), 0.0, Level::Zero, sel),
        },
        Col::Publisher => plain(ui, p.info.company().unwrap_or(dash), t.text),
        Col::Description => plain(ui, p.info.description().unwrap_or(dash), t.text),
        Col::Ppid => right_plain(
            ui,
            if p.raw.pid <= 4 {
                dash.into()
            } else {
                p.raw.ppid.to_string()
            },
        ),
        Col::User => plain(ui, p.info.user.as_deref().unwrap_or(dash), t.text),
        Col::Threads => right_plain(ui, r.total.map_or(p.raw.threads as u64, |t| t.threads).to_string()),
        Col::Handles => right_plain(ui, fmt::num(r.total.map_or(p.raw.handles as u64, |t| t.handles))),
        Col::Bits => plain(
            ui,
            match p.info.is_32bit {
                Some(true) => l("32-bit", "32 бит"),
                Some(false) => l("64-bit", "64 бит"),
                None => dash,
            },
            t.text,
        ),
        Col::Elevated => plain(
            ui,
            match p.info.elevated {
                Some(true) => l("Yes", "Да"),
                Some(false) => l("No", "Нет"),
                None => dash,
            },
            t.text,
        ),
        Col::Session => right_plain(ui, p.raw.session.to_string()),
        Col::StartTime => plain(ui, &fmt::datetime(p.raw.create_time), t.text),
        Col::Path => plain(ui, p.info.path.as_deref().unwrap_or(dash), t.weak),
    }
}

pub fn columns_menu(ui: &mut egui::Ui, cols: &[Col], acts: &mut Vec<Act>) {
    ui.label(
        RichText::new(l(
            "Columns · drag a header to reorder",
            "Столбцы · порядок меняется перетаскиванием заголовка",
        ))
        .size(12.0)
        .weak(),
    );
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

pub fn process_menu(ui: &mut egui::Ui, p: &Proc, acts: &mut Vec<Act>) {
    let key = p.key();
    ui.label(RichText::new(format!("{} · PID {}", display_name(p), p.raw.pid)).weak());
    ui.separator();
    if ui.button(l("End process", "Завершить процесс")).clicked() {
        acts.push(Act::Kill(key));
        ui.close();
    }
    if ui.button(l("End process tree", "Завершить дерево процессов")).clicked() {
        acts.push(Act::KillTree(key));
        ui.close();
    }
    let susp = p.raw.suspended;
    if ui
        .button(if susp {
            l("Resume", "Возобновить")
        } else {
            l("Suspend", "Приостановить")
        })
        .clicked()
    {
        acts.push(Act::Suspend(p.raw.pid, susp));
        ui.close();
    }
    ui.menu_button(l("Priority", "Приоритет"), |ui| {
        let cur = priority_from_base(p.raw.base_priority);
        for &(class, name) in radon_core::actions::PRIORITIES {
            if ui.radio(cur == Some(class), crate::i18n::core(name)).clicked() {
                acts.push(Act::Priority(p.raw.pid, class));
                ui.close();
            }
        }
    });
    ui.separator();
    let path = p.info.path.clone();
    let has = path.is_some();
    if ui
        .add_enabled(
            has,
            egui::Button::new(l("Open file location", "Открыть расположение файла")),
        )
        .clicked()
    {
        acts.push(Act::OpenLocation(path.clone().unwrap()));
        ui.close();
    }
    if ui
        .add_enabled(has, egui::Button::new(l("File properties", "Свойства файла")))
        .clicked()
    {
        acts.push(Act::Properties(path.clone().unwrap()));
        ui.close();
    }
    if ui
        .add_enabled(has, egui::Button::new(l("Copy path", "Копировать путь")))
        .clicked()
    {
        acts.push(Act::Copy(path.clone().unwrap()));
        ui.close();
    }
    if ui.button(l("Search online", "Найти в интернете")).clicked() {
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use radon_core::collector::{Proc, Snapshot};
    use radon_core::ntproc::RawProc;

    use super::*;

    fn proc(pid: u32, ppid: u32, mem_mb: u64) -> Proc {
        Proc {
            raw: RawProc {
                pid,
                ppid,
                name: format!("p{pid}.exe"),
                create_time: pid as i64,
                cpu_time: 0,
                private_ws: mem_mb << 20,
                ws: 0,
                peak_ws: 0,
                private_bytes: 0,
                page_faults: 0,
                threads: 1,
                handles: 1,
                session: 1,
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
            io_rate: 0,
            gpu: 0.0,
            net: None,
            info: Arc::default(),
        }
    }

    fn snap(procs: Vec<Proc>) -> Snapshot {
        let index = procs.iter().enumerate().map(|(i, p)| (p.raw.pid, i)).collect();
        Snapshot {
            seq: 1,
            procs,
            index,
            ..Default::default()
        }
    }

    /// В дереве ветка «лёгкий родитель + тяжёлый ребёнок» идёт выше среднего одиночного процесса,
    /// а у свёрнутой ветки в строке — сумма.
    #[test]
    fn tree_sorts_by_branch_total() {
        // 100: родитель 10 МБ → ребёнок 101 на 500 МБ; 200: одиночный на 300 МБ.
        let s = snap(vec![proc(100, 0, 10), proc(101, 100, 500), proc(200, 0, 300)]);
        let settings = crate::settings::Settings {
            tree: true,
            sort: Col::Memory,
            sort_desc: true,
            ..Default::default()
        };
        let mut v = ProcView::default();
        v.rebuild(&s, &settings, "");
        let order: Vec<u32> = v.rows.iter().map(|r| s.procs[r.idx].raw.pid).collect();
        assert_eq!(order, vec![100, 101, 200]);

        v.toggle((100, 100));
        v.rebuild(&s, &settings, "");
        let first = v.rows[0];
        assert_eq!(s.procs[first.idx].raw.pid, 100);
        assert_eq!(first.total.map(|t| t.mem >> 20), Some(510));
    }
}
