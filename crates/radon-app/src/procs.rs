//! The "Processes" section: the table (list or tree), sorting, search, context menu.

use crate::i18n::l;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use eframe::egui::{self, Align, Layout, RichText, Sense};
use egui_extras::{Column, TableBuilder};
use radon_core::collector::{Proc, Snapshot};
use serde::{Deserialize, Serialize};

use crate::glyphs::{self, Glyph};
use crate::icons_ui::Icons;
use crate::widgets::Scale;
use crate::{fmt, theme};

pub type Key = radon_core::actions::ProcessKey;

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
            // Widths without cell padding (8 px on each side): the mockup has 88 / 98 / 98 / 118 / 106 with padding.
            Col::Name => 176.0,
            Col::Status => 108.0,
            Col::Cpu | Col::Gpu => 82.0,
            Col::Memory => 102.0,
            Col::Disk => 90.0,
            Col::Net => 102.0,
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

    /// New sort column: numbers sort descending, text ascending.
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
    /// Collapsed tree node: the numbers in the row are totals for the whole branch.
    total: Option<Totals>,
}

/// Load totals for a tree branch (the process + all descendants).
#[derive(Clone, Copy, Default, PartialEq)]
struct Totals {
    sampled: bool,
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
            sampled: p.cpu_delta.is_some(),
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
        self.sampled |= o.sampled;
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

    /// Comparison by a numeric column; None if the column is not numeric.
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
    /// Column header being dragged
    drag: Option<Col>,
    /// Header rectangles from the previous frame, to compute the insertion point
    header_rects: Vec<(Col, egui::Rect)>,
}

/// What the user did in the table during the frame.
pub enum Act {
    Select(Key),
    Kill(Key),
    KillTree(Key),
    Suspend(Key, bool),
    Priority(Key, u32),
    OpenLocation(String),
    Properties(String),
    Copy(String),
    Search(String),
    RestartAdmin,
    SortBy(Col),
    ToggleColumn(Col),
    ToggleNode(Key),
    /// Move a column to a position (index in the list before the move)
    MoveColumn(Col, usize),
    /// The user changed a column width
    ColumnWidth(Col, f32),
}

impl ProcView {
    pub fn toggle(&mut self, k: Key) {
        if !self.collapsed.remove(&k) {
            self.collapsed.insert(k);
        }
        self.collapsed_ver += 1;
    }

    /// Recomputes the row order only when something changed.
    pub(crate) fn rebuild(&mut self, snap: &Snapshot, s: &crate::settings::Settings, search: &str) {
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
            // Branch totals: depth-first traversal, then add children to their parent bottom-up.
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
            // In the tree, numeric columns sort by branch total: a "heavy" tree with a light
            // parent (explorer → Telegram) rises to the top.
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
        if self.key.as_ref()?.seq != snap.seq {
            return None;
        }
        self.rows.iter().position(|r| snap.procs[r.idx].key() == k)
    }

    pub fn key_at(&self, snap: &Snapshot, row: usize) -> Option<Key> {
        if self.key.as_ref()?.seq != snap.seq {
            return None;
        }
        self.rows.get(row).map(|r| snap.procs[r.idx].key())
    }

    /// Column header rectangle (by variant name, for debug mode).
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
        // egui stores width state by column index, so the table id depends on the order:
        // after a move the widths come from the settings instead of "sliding" to the neighbours.
        let mark = crate::widgets::row_marker(ui);
        let dark = ui.visuals().dark_mode;
        let elevated_normal = snap
            .procs
            .iter()
            .find(|p| p.raw.name.eq_ignore_ascii_case("explorer.exe"))
            .and_then(|p| p.info.elevated)
            .unwrap_or(false);
        let table_x = ui.clip_rect().x_range();
        let layer = ui.layer_id();
        crate::widgets::quiet_resize_lines(ui);
        let mut tb = TableBuilder::new(ui)
            .id_salt(("procs", &cols))
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center));
        // Name stretches over all free space (as in the mockup), other columns keep their own width.
        for c in &cols {
            let w = s.widths.get(c).copied().unwrap_or_else(|| c.width());
            tb = tb.column(if *c == Col::Name {
                Column::initial(w).at_least(120.0).clip(true)
            } else {
                Column::initial(w).at_least(40.0).clip(true)
            });
        }
        // An empty column on the right takes the free space (as in Explorer),
        // so every real column, including "Name", can be resized by dragging.
        tb = tb.column(Column::remainder().resizable(false));
        if let Some(r) = scroll_to {
            tb = tb.scroll_to_row(r, None);
        }

        let lead = Leaders::of(snap);
        let ncols = cols.len();
        let mut rects: Vec<(Col, egui::Rect)> = Vec::with_capacity(ncols);
        let prev_rects = std::mem::take(&mut self.header_rects);
        let drag = &mut self.drag;
        tb.header(theme::size::HEADER_TALL, |mut h| {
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
                    // Leave the edges free: the resize handles are there.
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
                    let total = column_total(c, snap);
                    header_label(ui, inner, c, sorted.then_some(s.sort_desc), color, total.as_deref());
                    crate::widgets::focus(ui.painter(), t, &r);
                    if c == Col::Cpu {
                        r = r.on_hover_ui(|ui| cpu_hint(ui, snap, selected, s.diagnostics));
                    } else if c == Col::Net {
                        r = r.on_hover_ui(|ui| {
                            use radon_core::collector::NetStatus;
                            match &snap.net_status {
                                NetStatus::NeedAdmin => ui.label(l(
                                    "⚠ ETW requires administrator rights",
                                    "⚠ Для ETW нужны права администратора",
                                )),
                                NetStatus::Error(e) => ui.label(format!("⚠ ETW · {}", crate::i18n::core(e))),
                                NetStatus::Off => ui.label(l("Waiting for ETW", "Ожидание запуска ETW")),
                                NetStatus::Running => ui.label(l(
                                    "Send + receive via ETW. Two samples are required.",
                                    "Отправка + приём через ETW. Требуется два замера.",
                                )),
                            };
                        });
                    } else if let Some(hint) = c.hint() {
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
            // Empty filler column.
            h.col(|_| {});
        })
        .body(|body| {
            body.rows(theme::size::ROW, self.rows.len(), |mut row| {
                let r = self.rows[row.index()];
                let p = &snap.procs[r.idx];
                let key = p.key();
                let sel = selected == Some(key);
                row.set_selected(sel);
                let tint = (s.kind_colors && !sel)
                    .then(|| kind(p, snap, elevated_normal))
                    .flatten()
                    .map(|k| k.tint(dark));
                for (i, &c) in cols.iter().enumerate() {
                    row.col(|ui| {
                        if i == 0
                            && let Some(tint) = tint
                        {
                            // The whole visible row, painted from the first cell before any content:
                            // the cell's own painter is clipped to the cell, so use the layer's,
                            // clipped to the table width and to the scrolled body.
                            let y = ui.max_rect().y_range().expand(0.5 * ui.spacing().item_spacing.y);
                            let row_rect = egui::Rect::from_x_y_ranges(table_x, y);
                            let body = egui::Rect::from_x_y_ranges(table_x, ui.clip_rect().y_range());
                            ui.ctx()
                                .layer_painter(layer)
                                .with_clip_rect(row_rect.intersect(body))
                                .rect_filled(row_rect, 0.0, tint);
                        }
                        cell(ui, c, p, r, tree, sel, &lead, snap, &self.collapsed, icons, acts);
                    });
                }
                row.col(|_| {});
                let resp = row.response();
                mark(&resp, sel);
                if resp.clicked() || resp.secondary_clicked() {
                    acts.push(Act::Select(key));
                }
                resp.context_menu(|ui| process_menu(ui, p, acts));
            });
        });

        // Column widths go to the settings.
        for (c, rect) in rects.iter() {
            {
                // rect is the outer cell rectangle, while Column::initial expects the width without padding (2×8 px).
                let w = rect.width() - 16.0;
                let saved = s.widths.get(c).copied().unwrap_or_else(|| c.width());
                if (saved - w).abs() > 0.5 {
                    acts.push(Act::ColumnWidth(*c, w));
                }
            }
        }

        // While a header is being dragged: a "ghost" at the cursor and an insertion line.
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

/// Where to insert a column dropped at x: before the first column
/// whose middle is right of x, or at the end.
fn drop_index(rects: &[(Col, egui::Rect)], x: f32) -> usize {
    rects.iter().position(|(_, r)| x < r.center().x).unwrap_or(rects.len())
}

pub fn cpu_hint(ui: &mut egui::Ui, s: &Snapshot, selected: Option<Key>, diagnostics: bool) {
    ui.label(l("Process CPU = 100 × Δ(kernel + user) / (elapsed time × logical processors). Tree rows include descendants.",
        "ЦП процесса = 100 × Δ(ядро + пользователь) / (интервал × число логических процессоров). В дереве учитываются потомки."));
    ui.label(l(
        "System CPU = 100 × (1 − Δidle / Δ(kernel + user))",
        "ЦП системы = 100 × (1 − Δпростоя / Δ(ядро + пользователь))",
    ));
    ui.label(crate::lf!(
        "Last sample {} · interval {:.3} s · {} logical processors",
        "Замер {} · интервал {:.3} с · логических процессоров {}",
        s.timestamp(),
        s.elapsed.as_secs_f64(),
        s.ncpu
    ));
    if diagnostics {
        ui.separator();
        ui.label(l("Raw deltas (100 ns ticks)", "Исходные дельты (единица 100 нс)"));
        if let Some((idle, kernel, user)) = s.system_delta {
            ui.monospace(format!("Δidle {idle} · Δkernel {kernel} · Δuser {user}"));
        } else {
            ui.label(l("Waiting for two samples", "Ожидание двух замеров"));
        }
        if let Some(k) = selected
            && let Some(p) = s.get(k.0).filter(|p| p.key() == k)
        {
            let delta = p.cpu_delta.as_ref().map_or_else(|| "—".into(), u64::to_string);
            ui.monospace(format!("PID {} · ΔCPU {delta}", p.pid()));
        }
    }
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

/// Column leaders: the load bar is scaled to the largest value in the column
/// (with a lower bound, so background noise does not draw full bars).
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
                continue; // "System Idle Process" is not load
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

/// A right-aligned number and a 2 px load bar at the bottom edge of the cell, growing from the right.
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
    // An eight-tick gauge on the left, the number on the right in monospace.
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
        ui.add(
            egui::Label::new(RichText::new(text).font(theme::mono(theme::size::MONO)).color(color)).selectable(false),
        );
    });
}

/// Header caption: 12 px, with a triangle on the sorted column.
fn header_label(
    ui: &mut egui::Ui,
    inner: egui::Rect,
    c: Col,
    sort_desc: Option<bool>,
    color: egui::Color32,
    total: Option<&str>,
) {
    let t = theme::t(ui);
    let p = ui.painter();
    let tri = if sort_desc.is_some() { 12.0 } else { 0.0 };
    let cap = crate::widgets::header_text(p, inner, c.title(), tri, total, c.numeric(), color, t.text);
    if let Some(desc) = sort_desc {
        let r = egui::Rect::from_center_size(egui::pos2(cap.right() + 7.0, cap.center().y), egui::vec2(12.0, 12.0));
        glyphs::paint(p, r, if desc { Glyph::SortDown } else { Glyph::SortUp }, color);
    }
}

/// Machine-wide total for a column header, as in Windows Task Manager.
pub fn column_total(c: Col, snap: &Snapshot) -> Option<String> {
    Some(match c {
        Col::Cpu => {
            if snap.system_delta.is_some() {
                fmt::pct(snap.cpu_total)
            } else {
                "—".into()
            }
        }
        Col::Gpu => fmt::pct(snap.gpu_total?),
        Col::Memory => {
            let total = snap.mem_total.max(1) as f32;
            fmt::pct(snap.mem_used as f32 / total * 100.0)
        }
        Col::Disk => fmt::rate(snap.procs.iter().map(|p| p.io_rate).sum()),
        Col::Net => {
            let mut any = false;
            let sum: u64 = snap
                .procs
                .iter()
                .filter_map(|p| p.net)
                .inspect(|_| any = true)
                .map(|n| n.send_rate + n.recv_rate)
                .sum();
            if !any {
                return None;
            }
            fmt::rate(sum)
        }
        _ => return None,
    })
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
    snap: &Snapshot,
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
            ui.add(egui::Label::new(RichText::new(s).color(if sel { t.seltext } else { t.text })).selectable(false));
        });
    };
    let dash = "—";
    // On the selected row all text is `seltext` over the `sel` fill.
    let fg = |c: egui::Color32| if sel { t.seltext } else { c };
    let name_color = fg(if p.raw.suspended { t.amber } else { t.text });
    match c {
        Col::Name => {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(r.depth as f32 * theme::size::TREE_STEP - 2.0);
            if r.has_children {
                let open = !collapsed.contains(&p.key());
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), Sense::click());
                let g = if open { Glyph::ChevronDown } else { Glyph::ChevronRight };
                glyphs::paint(ui.painter(), rect, g, fg(if resp.hovered() { t.text } else { t.weak }));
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
                ui.spacing_mut().item_spacing.x = 3.;
                glyphs::show(ui, Glyph::Pause, 11., fg(t.amber));
                plain(ui, l("Suspended", "Приостановлен"), fg(t.amber));
            } else {
                plain(ui, l("Running", "Выполняется"), fg(t.weak));
            }
        }
        Col::Cpu | Col::Disk if !r.total.map_or(p.cpu_delta.is_some(), |t| t.sampled) => {
            crate::widgets::unavailable(ui, sel, crate::widgets::waiting_for_sample())
        }
        Col::Gpu if snap.gpu_total.is_none() => crate::widgets::unavailable(ui, sel, crate::widgets::gpu_unavailable()),
        Col::Cpu => {
            let v = r.total.map_or(p.cpu, |t| t.cpu);
            number(
                ui,
                fmt::pct(v),
                Scale::frac(v / 100.0, sel),
                level(v, 50.0, 85.0, 0.05),
                sel,
            )
        }
        Col::Gpu => {
            let v = r.total.map_or(p.gpu, |t| t.gpu);
            number(
                ui,
                fmt::pct(v),
                Scale::frac(v / 100.0, sel),
                level(v, 50.0, 85.0, 0.05),
                sel,
            )
        }
        Col::Memory => {
            let b = r.total.map_or(p.raw.private_ws, |t| t.mem);
            let total = snap.mem_total.max(1) as f32;
            // One tick = 128 MB.
            let filled = if b == 0 {
                0
            } else {
                (b.div_ceil(128 << 20) as usize).min(8)
            };
            let scale = Scale {
                filled,
                total: 8,
                warn_from: 6,
                selected: sel,
            };
            number(ui, fmt::bytes(b), scale, level(b as f32 / total, 0.10, 0.25, 0.0), sel)
        }
        Col::Disk => {
            let b = r.total.map_or(p.io_rate, |t| t.disk);
            let v = b as f32;
            number(
                ui,
                fmt::rate(b),
                Scale::frac(v / lead.disk, sel),
                level(v, 50.0 * MB, 200.0 * MB, 0.05 * MB),
                sel,
            )
        }
        Col::Net => match r.total.map_or(p.net.map(|n| n.rate()), |t| t.net) {
            Some(b) => {
                let v = b as f32;
                // 50 and 200 Mbps
                number(
                    ui,
                    fmt::bits(b),
                    Scale::frac(v / lead.net, sel),
                    level(v, 6.25e6, 25e6, 6250.0),
                    sel,
                )
            }
            None => number(ui, dash.into(), Scale::frac(0.0, sel), Level::Zero, sel),
        },
        Col::Publisher => plain(ui, p.info.company().unwrap_or(dash), fg(t.text)),
        Col::Description => plain(ui, p.info.description().unwrap_or(dash), fg(t.text)),
        Col::Ppid => right_plain(
            ui,
            if p.raw.pid <= 4 {
                dash.into()
            } else {
                p.raw.ppid.to_string()
            },
        ),
        Col::User => plain(ui, p.info.user.as_deref().unwrap_or(dash), fg(t.text)),
        Col::Threads => right_plain(ui, r.total.map_or(p.raw.threads as u64, |t| t.threads).to_string()),
        Col::Handles => right_plain(ui, fmt::num(r.total.map_or(p.raw.handles as u64, |t| t.handles))),
        Col::Bits => plain(
            ui,
            match p.info.is_32bit {
                Some(true) => l("32-bit", "32 бит"),
                Some(false) => l("64-bit", "64 бит"),
                None => dash,
            },
            fg(t.text),
        ),
        Col::Elevated => plain(
            ui,
            match p.info.elevated {
                Some(true) => l("Yes", "Да"),
                Some(false) => l("No", "Нет"),
                None => dash,
            },
            fg(t.text),
        ),
        Col::Session => right_plain(ui, p.raw.session.to_string()),
        Col::StartTime => plain(ui, &fmt::datetime(p.raw.create_time), fg(t.text)),
        Col::Path => plain(ui, p.info.path.as_deref().unwrap_or(dash), fg(t.weak)),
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
    use crate::glyphs::Glyph;
    use crate::widgets::{menu_begin, menu_check, menu_header, menu_item, menu_separator, menu_submenu};
    let key = p.key();
    menu_begin(ui);
    menu_header(ui, display_name(p), &format!("PID {}", p.raw.pid));
    menu_separator(ui);
    let mut act = |ui: &mut egui::Ui, a: Act| {
        acts.push(a);
        ui.close();
    };
    if menu_item(
        ui,
        Some(Glyph::Close),
        l("End process", "Завершить процесс"),
        Some("Del"),
        true,
        true,
    )
    .clicked()
    {
        act(ui, Act::Kill(key));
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
        act(ui, Act::KillTree(key));
    }
    let susp = p.raw.suspended;
    let (g, text) = if susp {
        (Glyph::Play, l("Resume", "Возобновить"))
    } else {
        (Glyph::Pause, l("Suspend", "Приостановить"))
    };
    if menu_item(ui, Some(g), text, None, true, false).clicked() {
        act(ui, Act::Suspend(key, susp));
    }
    let pr = menu_submenu(ui, Some(Glyph::Startup), l("Priority", "Приоритет"));
    let mut chosen = None;
    egui::containers::menu::SubMenu::new().show(ui, &pr, |ui| {
        menu_begin(ui);
        ui.set_min_width(180.0);
        let cur = priority_from_base(p.raw.base_priority);
        for &(class, name) in radon_core::actions::PRIORITIES {
            // Realtime can starve the system: marked as dangerous.
            if menu_check(ui, cur == Some(class), &crate::i18n::core(name), class == 0x100).clicked() {
                chosen = Some(class);
                ui.close();
            }
        }
    });
    if let Some(class) = chosen {
        act(ui, Act::Priority(key, class));
    }
    menu_separator(ui);
    let path = p.info.path.clone();
    let has = path.is_some();
    if menu_item(
        ui,
        Some(Glyph::Folder),
        l("Open file location", "Открыть расположение файла"),
        None,
        has,
        false,
    )
    .clicked()
    {
        act(ui, Act::OpenLocation(path.clone().unwrap()));
    }
    if menu_item(
        ui,
        Some(Glyph::Info),
        l("File properties", "Свойства файла"),
        None,
        has,
        false,
    )
    .clicked()
    {
        act(ui, Act::Properties(path.clone().unwrap()));
    }
    if menu_item(
        ui,
        Some(Glyph::Copy),
        l("Copy path", "Копировать путь"),
        None,
        has,
        false,
    )
    .clicked()
    {
        act(ui, Act::Copy(path.clone().unwrap()));
    }
    if menu_item(
        ui,
        Some(Glyph::Copy),
        l("Copy name", "Копировать имя"),
        None,
        true,
        false,
    )
    .clicked()
    {
        act(ui, Act::Copy(p.raw.name.clone()));
    }
    menu_separator(ui);
    if menu_item(
        ui,
        Some(Glyph::Web),
        l("Search online", "Найти в интернете"),
        None,
        true,
        false,
    )
    .clicked()
    {
        act(ui, Act::Search(p.raw.name.clone()));
    }
}

/// Base process priority → priority class.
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

/// What kind of process a row is, for the row tint (as Process Hacker does).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Suspended,
    Service,
    System,
    Elevated,
    Store,
}

impl Kind {
    pub const ALL: [Kind; 5] = [
        Kind::Service,
        Kind::System,
        Kind::Elevated,
        Kind::Store,
        Kind::Suspended,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Suspended => l("Suspended", "Приостановлены"),
            Kind::Service => l("Services", "Службы"),
            Kind::System => l("Windows and system accounts", "Windows и системные учётные записи"),
            Kind::Elevated => l("Running as administrator", "Запущены от администратора"),
            Kind::Store => l("Store apps", "Приложения из Store"),
        }
    }

    /// Hue of the kind; the row gets it at low opacity, so it reads on both palettes.
    pub fn color(self) -> egui::Color32 {
        match self {
            Kind::Service => egui::Color32::from_rgb(0xE0, 0x6C, 0x9A),
            Kind::System => egui::Color32::from_rgb(0x5B, 0x8D, 0xEF),
            Kind::Elevated => egui::Color32::from_rgb(0xE8, 0x9A, 0x2E),
            Kind::Store => egui::Color32::from_rgb(0x2F, 0xB8, 0xC8),
            Kind::Suspended => egui::Color32::from_rgb(0x8A, 0x94, 0xA6),
        }
    }

    pub fn tint(self, dark: bool) -> egui::Color32 {
        self.color().gamma_multiply(if dark { 0.20 } else { 0.18 })
    }
}

/// Kind of a process; `None` for the user's own ordinary programs (no tint).
/// `elevated_normal`: the shell itself runs elevated (UAC off), so elevation marks nothing.
pub fn kind(p: &Proc, snap: &Snapshot, elevated_normal: bool) -> Option<Kind> {
    if p.raw.suspended {
        return Some(Kind::Suspended);
    }
    if snap.services.contains_key(&p.raw.pid) {
        return Some(Kind::Service);
    }
    let info = &p.info;
    if p.raw.pid <= 4 || info.system_account || (!info.access && info.user.is_none()) {
        return Some(Kind::System);
    }
    let path = info.path.as_deref().unwrap_or("").to_ascii_lowercase();
    if path.contains("\\windowsapps\\") || path.contains("\\systemapps\\") {
        return Some(Kind::Store);
    }
    if !elevated_normal && info.elevated == Some(true) {
        return Some(Kind::Elevated);
    }
    None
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
            cpu_delta: Some(0),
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

    /// In the tree, a "light parent + heavy child" branch ranks above an average standalone process,
    /// and a collapsed branch shows the total in its row.
    #[test]
    fn tree_sorts_by_branch_total() {
        // 100: parent at 10 MB → child 101 at 500 MB; 200: standalone at 300 MB.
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

    #[test]
    #[ignore = "release performance measurement"]
    fn search_5000() {
        let ctx = egui::Context::default();
        theme::setup(&ctx);
        let mut icons = Icons::new(&ctx);
        let mut view = ProcView::default();
        let settings = crate::settings::Settings::default();
        let mut data = snap(
            (1..=5000)
                .map(|id| {
                    let mut p = proc(id, 0, id as u64);
                    let info = Arc::make_mut(&mut p.info);
                    info.path = Some(format!("C:/Program Files/Программы/Тест {id}/p{id}.exe"));
                    if id % 4 != 0 {
                        info.version = Some(Arc::new(radon_core::fileinfo::VersionInfo {
                            company: Some(format!("Компания {}", id % 10)),
                            description: Some(format!("Тестовый процесс {id}")),
                            ..Default::default()
                        }));
                    }
                    p
                })
                .collect(),
        );
        data.gpu_total = Some(0.);
        let mut times = Vec::new();
        for i in 0..=100 {
            if i % 10 == 0 {
                data.seq += 1;
            }
            let start = std::time::Instant::now();
            let query = [
                "п",
                "Про",
                "ПРОЦЕСС",
                "КОМПАНИЯ 3",
                "123",
                "p1",
                "exe",
                "нет совпадений",
                "тест 5",
                "",
            ][i % 10];
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1180., 700.))),
                    ..Default::default()
                },
                |ui| {
                    view.show(ui, &data, &settings, query, None, None, &mut icons, &mut Vec::new());
                },
            );
            std::hint::black_box(ctx.tessellate(out.shapes, out.pixels_per_point));
            if i != 0 {
                times.push(start.elapsed());
            }
            assert_eq!(
                view.len(),
                [5000, 5000, 3750, 500, 15, 1111, 5000, 0, 112, 5000][i % 10]
            );
        }
        times.sort();
        println!("5000 rows, 100 edits, median {:?}, p95 {:?}", times[49], times[94]);
        assert!(times[94].as_millis() < 100);
    }

    #[test]
    fn confirmation_is_bound_to_the_tree() {
        use crate::app::Confirm;
        let tree = |items| Confirm::processes(&snap(items), (10, 10), true);
        let original = tree(vec![proc(10, 0, 1), proc(11, 10, 1), proc(12, 11, 1)]).unwrap();
        let mut reused = proc(11, 10, 2);
        reused.raw.create_time = 20;
        for current in [
            tree(vec![proc(10, 0, 1), reused, proc(12, 10, 1)]),
            tree(vec![proc(10, 0, 1), proc(11, 10, 1), proc(12, 11, 1), proc(13, 10, 1)]),
            tree(vec![proc(11, 10, 1)]),
        ] {
            let mut c = Confirm::new("root".into(), true, false, original.clone());
            let missing = current.is_none();
            let result = c.execute(current.clone(), |_| panic!("unapproved change"));
            if missing {
                assert!(result.is_err())
            } else {
                assert_eq!(result, Ok(false));
                let mut actual = vec![];
                assert_eq!(
                    c.execute(current.clone(), |k| {
                        actual.push(k);
                        Ok(())
                    }),
                    Ok(true)
                );
                assert_eq!(actual, current.unwrap().into_iter().map(|t| t.0).collect::<Vec<_>>());
            }
        }
        let mut c = Confirm::new("root".into(), true, false, original.clone());
        let mut order = vec![];
        assert_eq!(
            c.execute(Some(original.clone()), |k| {
                order.push(k.0);
                Ok(())
            }),
            Ok(true)
        );
        assert_eq!(order, vec![12, 11, 10]);
        assert!(
            c.execute(Some(original), |k| if k.0 == 11 {
                Err("denied".into())
            } else {
                Ok(())
            })
            .is_err()
        );
    }

    #[test]
    fn search_during_refresh_and_pid_reuse() {
        let mut data = snap(vec![proc(42, 0, 1)]);
        let mut v = ProcView::default();
        let s = crate::settings::Settings::default();
        v.rebuild(&data, &s, "ФИР");
        assert_eq!(v.len(), 0);
        data.seq += 1;
        Arc::make_mut(&mut data.procs[0].info).version = Some(Arc::new(radon_core::fileinfo::VersionInfo {
            company: Some("Фирма".into()),
            ..Default::default()
        }));
        v.rebuild(&data, &s, "ФИР");
        assert_eq!(v.len(), 1);
        data.seq += 1;
        assert_eq!(v.key_at(&data, 0), None);
        assert_eq!(v.row_of(&data, (42, 42)), None);
        data.procs[0] = proc(42, 0, 2);
        data.procs[0].raw.create_time = 55;
        v.rebuild(&data, &s, "фиРм");
        assert_eq!(v.len(), 0);
        v.rebuild(&data, &s, "42");
        assert_eq!(v.key_at(&data, 0), Some((42, 55)));
    }
}
