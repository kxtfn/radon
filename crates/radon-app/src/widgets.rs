//! Widgets of the "Instrument" theme: buttons, a tick gauge, tab "spines", fields and a property table.
//! All colors come from `theme::t(ui)`, so pages built from these widgets recolor themselves.

use eframe::egui::{self, Painter, Rect, Response, Sense, Stroke, StrokeKind, vec2};

use crate::glyphs::{self, Glyph};
use crate::theme::{self, size};

/// 24 px button: `btn` background, 1 px border, 14 px icon, text and a down arrow (if it is a menu).
/// `on` is the pressed state: `sel` fill, text and icon in `seltext`.
pub fn tool_button(ui: &mut egui::Ui, glyph: Option<Glyph>, text: Option<&str>, on: bool, dropdown: bool) -> Response {
    let t = theme::t(ui);
    let fg = if on { t.seltext } else { t.text };
    let font = egui::FontId::proportional(12.0);
    let galley = text.map(|s| ui.painter().layout_no_wrap(s.to_string(), font, fg));
    let pad = 8.0;
    let icon = 14.0;
    let mut w = 0.0;
    if glyph.is_some() {
        w += icon;
    }
    if let Some(g) = &galley {
        if glyph.is_some() {
            w += 5.0;
        }
        w += g.size().x;
    }
    if dropdown {
        w += 4.0 + 10.0;
    }
    let icon_only = text.is_none() && !dropdown;
    let width = if icon_only { 26.0 } else { w + pad * 2.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, size::CONTROL), Sense::click());
    let fill = if on {
        t.sel
    } else if resp.is_pointer_button_down_on() {
        t.panel
    } else if resp.hovered() {
        t.hover
    } else {
        t.btn
    };
    let border = if on { t.accent } else { t.ctl };
    let p = ui.painter();
    p.rect(rect, 2.0, fill, Stroke::new(1.0, border), StrokeKind::Inside);
    let mut x = if icon_only {
        rect.center().x - icon / 2.0
    } else {
        rect.left() + pad
    };
    let cy = rect.center().y;
    if let Some(g) = glyph {
        let c = if on { t.seltext } else { t.weak };
        glyphs::paint(
            p,
            Rect::from_min_size(egui::pos2(x, cy - icon / 2.0), vec2(icon, icon)),
            g,
            c,
        );
        x += icon + 5.0;
    }
    if let Some(g) = galley {
        let (gw, gh) = (g.size().x, g.size().y);
        p.galley(egui::pos2(x, cy - gh / 2.0), g, fg);
        x += gw + 4.0;
    }
    if dropdown {
        let c = if on { t.seltext } else { t.weak };
        glyphs::paint(
            p,
            Rect::from_min_size(egui::pos2(x - 1.0, cy - 5.0), vec2(10.0, 10.0)),
            Glyph::ChevronDown,
            c,
        );
    }
    focus(ui.painter(), t, &resp);
    resp
}

/// A gauge of 3×10 px ticks with a 1 px gap, like on a measuring instrument.
/// `filled` of `total` ticks are painted; the last `warn` painted ones use the warning color.
pub struct Scale {
    pub filled: usize,
    pub total: usize,
    pub warn_from: usize,
    pub selected: bool,
}

impl Scale {
    pub const WIDTH8: f32 = 8.0 * 4.0 - 1.0;

    /// Gauge for a fraction 0..1: tick count = 8·√fraction (so small loads are visible too).
    pub fn frac(frac: f32, selected: bool) -> Self {
        let f = frac.clamp(0.0, 1.0);
        let filled = if f <= 0.0 {
            0
        } else {
            ((8.0 * f.sqrt()).round() as usize).clamp(1, 8)
        };
        Scale {
            filled,
            total: 8,
            warn_from: 6,
            selected,
        }
    }

    pub fn paint(&self, p: &Painter, t: &theme::Tokens, left_center: egui::Pos2, height: f32) {
        for i in 0..self.total {
            let r = Rect::from_min_size(
                egui::pos2(left_center.x + i as f32 * 4.0, left_center.y - height / 2.0),
                vec2(3.0, height),
            );
            let c = if i < self.filled {
                if self.selected {
                    t.seltext
                } else if i >= self.warn_from {
                    t.amber
                } else {
                    t.load
                }
            } else if self.selected {
                t.tracksel
            } else {
                t.track
            };
            p.rect_filled(r, 0.0, c);
        }
    }
}

/// Gauge for the status bar (eight ticks, 9 px high).
pub fn meter(ui: &mut egui::Ui, frac: f32) {
    let t = theme::t(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(Scale::WIDTH8, 9.0), Sense::hover());
    Scale::frac(frac, false).paint(ui.painter(), t, rect.left_center(), 9.0);
}

/// Tab "spines": a 26 px strip on the panel background; the active one gets the page background and a 2 px line on top.
pub fn tabs<T: PartialEq + Copy>(ui: &mut egui::Ui, current: &mut T, items: &[(T, &str)]) {
    let t = theme::t(ui);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(row, 0.0, t.panel);
    p.hline(row.x_range(), row.top() + 0.5, Stroke::new(1.0, t.line));
    p.hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1.0, t.line));
    let mut x = row.left();
    for (value, label) in items {
        let active = *current == *value;
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_string(), egui::FontId::proportional(12.0), t.text);
        let r = Rect::from_min_size(egui::pos2(x, row.top()), vec2(galley.size().x + 18.0, row.height()));
        let resp = ui.interact(r, ui.scope_id().with(("tab", *label)), Sense::click());
        let p = ui.painter();
        if active {
            p.rect_filled(r.shrink2(vec2(0.0, 0.5)), 0.0, t.bg);
            p.rect_filled(Rect::from_min_size(r.left_top(), vec2(r.width(), 2.0)), 0.0, t.accent);
        } else if resp.hovered() {
            p.rect_filled(r.shrink2(vec2(0.0, 1.0)), 0.0, t.hover);
        }
        p.vline(r.right() - 0.5, r.y_range(), Stroke::new(1.0, t.line));
        let color = if active || resp.hovered() { t.text } else { t.weak };
        p.galley(
            egui::pos2(r.left() + 9.0, r.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        focus(p, t, &resp);
        if resp.clicked() {
            *current = *value;
        }
        x = r.right();
    }
}

/// Field caption (11.5 px, muted).
fn key_label(ui: &mut egui::Ui, key: &str) {
    let t = theme::t(ui);
    ui.label(egui::RichText::new(key).size(size::SMALL).color(t.weak));
    ui.add_space(-4.0);
}

/// A "key above value" field.
pub fn field(ui: &mut egui::Ui, key: &str, value: impl Into<egui::WidgetText>) {
    key_label(ui, key);
    ui.add(egui::Label::new(value).wrap());
}

/// Monospace value in a frame (path, command line, working directory).
pub fn mono_box(ui: &mut egui::Ui, key: &str, value: &str) -> Response {
    let t = theme::t(ui);
    key_label(ui, key);
    egui::Frame::new()
        .fill(t.field)
        .stroke(Stroke::new(1.0, t.line))
        .corner_radius(2.0)
        .inner_margin(egui::Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(egui::RichText::new(value).font(theme::mono(size::MONO)).color(t.text)).wrap());
        })
        .response
}

/// Width of the key column in the property table.
const KV_KEY: f32 = 118.0;

/// A framed property table row: key on the panel background (118 px), value to the right.
/// Call [`kv_top`] before the first row.
pub fn kv_row(ui: &mut egui::Ui, key: &str, value: impl Into<egui::WidgetText>) {
    let t = theme::t(ui);
    let value: egui::WidgetText = value.into();
    let text = value.text().to_string();
    let left = ui.cursor().left();
    let full = ui.available_width();
    let top = ui.cursor().top();
    // Value first (it sets the row height), then the key background and the frame under it.
    let bg = ui.painter().add(egui::Shape::Noop);
    let value_rect = Rect::from_min_size(
        egui::pos2(left + KV_KEY + 7.0, top),
        vec2((full - KV_KEY - 14.0).max(20.0), f32::INFINITY),
    );
    let inner = ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(value_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(3.0);
            ui.add(egui::Label::new(value).wrap());
            ui.add_space(3.0);
        },
    );
    // A long key wraps inside its 118 px column: the row must fit the taller of key and value.
    let galley = ui
        .painter()
        .layout(key.to_string(), egui::FontId::proportional(12.0), t.weak, KV_KEY - 14.0);
    let bottom = inner
        .response
        .rect
        .bottom()
        .max(top + 3.0 + galley.size().y + 3.0)
        .max(top + size::ROW);
    ui.advance_cursor_after_rect(Rect::from_min_max(
        egui::pos2(left, top),
        egui::pos2(left + full, bottom),
    ));
    let key_rect = Rect::from_min_max(egui::pos2(left, top), egui::pos2(left + KV_KEY, bottom));
    ui.painter().set(bg, egui::Shape::rect_filled(key_rect, 0.0, t.panel));
    let p = ui.painter();
    p.galley(egui::pos2(left + 7.0, top + 3.0), galley, t.weak);
    p.vline(left + KV_KEY + 0.5, top..=bottom, Stroke::new(1.0, t.line));
    p.vline(left + 0.5, top..=bottom, Stroke::new(1.0, t.line));
    p.vline(left + full - 0.5, top..=bottom, Stroke::new(1.0, t.line));
    p.hline(left..=left + full, bottom - 0.5, Stroke::new(1.0, t.sep));
    let row = Rect::from_min_max(egui::pos2(left, top), egui::pos2(left + full, bottom));
    copy_menu(ui, row, ui.scope_id().with(("kv", key, top as i32)), key, &text);
    copy_line(ui, format!("{key}: {text}"));
}

/// Right-click menu over `rect`: copy the value or the whole "key: value" line.
pub fn copy_menu(ui: &egui::Ui, rect: Rect, id: egui::Id, key: &str, value: &str) {
    use crate::i18n::l;
    ui.interact(rect, id, Sense::click()).context_menu(|ui| {
        menu_begin(ui);
        ui.set_min_width(180.0);
        if menu_item(
            ui,
            Some(Glyph::Copy),
            l("Copy value", "Копировать значение"),
            None,
            true,
            false,
        )
        .clicked()
        {
            ui.ctx().copy_text(value.to_string());
            ui.close();
        }
        if menu_item(ui, None, l("Copy row", "Копировать строку"), None, true, false).clicked() {
            ui.ctx().copy_text(format!("{key}: {value}"));
            ui.close();
        }
    });
}

/// Collects the lines of a page for "Copy all": while [`copy_begin`] is active, property rows,
/// figures and card titles add themselves here.
#[derive(Clone, Default)]
struct CopyBuffer(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

pub fn copy_begin(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::NULL, CopyBuffer::default()));
}

/// Ends collection and returns the text.
pub fn copy_end(ctx: &egui::Context) -> String {
    let buf = ctx.data_mut(|d| d.remove_temp::<CopyBuffer>(egui::Id::NULL));
    buf.map(|b| b.0.lock().unwrap().join("\n")).unwrap_or_default()
}

pub fn copy_line(ui: &egui::Ui, line: String) {
    if let Some(b) = ui.data(|d| d.get_temp::<CopyBuffer>(egui::Id::NULL)) {
        b.0.lock().unwrap().push(line);
    }
}

/// Top border of the property table.
pub fn kv_top(ui: &mut egui::Ui) {
    let t = theme::t(ui);
    let left = ui.cursor().left();
    let full = ui.available_width();
    ui.painter()
        .hline(left..=left + full, ui.cursor().top() - 0.5, Stroke::new(1.0, t.line));
}

/// 13 px radio button, aligned with the text. 24 px row.
pub fn radio(ui: &mut egui::Ui, on: bool, text: &str) -> Response {
    choice(ui, on, text, true, true)
}

/// 13 px checkbox, aligned with the text. 24 px row.
pub fn check(ui: &mut egui::Ui, on: bool, text: &str, enabled: bool) -> Response {
    choice(ui, on, text, false, enabled)
}

fn choice(ui: &mut egui::Ui, on: bool, text: &str, round: bool, enabled: bool) -> Response {
    let t = theme::t(ui);
    let color = if enabled { t.text } else { t.faint };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), egui::FontId::proportional(size::TEXT), color);
    let size = vec2(13.0 + 7.0 + galley.size().x, size::CONTROL);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let p = ui.painter();
    let b = Rect::from_center_size(egui::pos2(rect.left() + 6.5, rect.center().y), vec2(13.0, 13.0));
    let border = if !enabled {
        t.sep
    } else if on {
        t.accent
    } else if resp.hovered() {
        t.text
    } else {
        t.ctl
    };
    if round {
        p.circle(b.center(), 6.5, t.field, Stroke::new(1.0, border));
        if on {
            p.circle_filled(b.center(), 3.5, if enabled { t.accent } else { t.faint });
        }
    } else if on {
        p.rect(
            b,
            1.0,
            if enabled { t.accent } else { t.faint },
            Stroke::NONE,
            StrokeKind::Inside,
        );
        let s = b.width() / 13.0;
        let at = |x: f32, y: f32| egui::pos2(b.left() + x * s, b.top() + y * s);
        p.line(
            vec![at(3.2, 6.8), at(5.6, 9.2), at(10.0, 4.4)],
            Stroke::new(1.5, t.field),
        );
    } else {
        p.rect(b, 1.0, t.field, Stroke::new(1.0, border), StrokeKind::Inside);
    }
    p.galley(
        egui::pos2(rect.left() + 20.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    focus(ui.painter(), t, &resp);
    resp
}

/// Bottom border of the property table (after the last row).
pub fn kv_bottom(ui: &mut egui::Ui) {
    let t = theme::t(ui);
    let left = ui.cursor().left();
    let full = ui.available_width();
    ui.painter()
        .hline(left..=left + full, ui.cursor().top() - 0.5, Stroke::new(1.0, t.line));
}

/// Static "Loading…" text instead of a spinner: no animation and no extra repaints.
pub fn loading(ui: &mut egui::Ui) {
    let t = theme::t(ui);
    ui.label(egui::RichText::new(crate::i18n::l("Loading…", "Загрузка…")).color(t.weak));
}

pub fn focus(p: &Painter, t: &theme::Tokens, r: &Response) {
    if r.has_focus() {
        p.rect_stroke(r.rect.shrink(1.), 1., Stroke::new(2., t.accent), StrokeKind::Inside);
    }
}

pub fn row_marker(ui: &egui::Ui) -> impl Fn(&Response, bool) + use<> {
    let p = ui.painter().clone();
    let t = theme::t(ui);
    move |r, selected| {
        let p = p.with_clip_rect(r.interact_rect);
        if selected {
            p.rect_filled(Rect::from_min_size(r.rect.min, vec2(3., r.rect.height())), 0., t.accent);
        }
        focus(&p, t, r);
    }
}

pub fn unavailable(ui: &mut egui::Ui, selected: bool, reason: &str) {
    let t = theme::t(ui);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.label(egui::RichText::new("—").color(if selected { t.seltext } else { t.faint }))
            .on_hover_text(reason);
    });
}

pub fn waiting_for_sample() -> &'static str {
    crate::i18n::l("Waiting for two samples", "Ожидание двух замеров")
}

pub fn gpu_unavailable() -> &'static str {
    crate::i18n::l("GPU counters unavailable", "Счётчики ГП недоступны")
}

/// A column header's text: in a tall header the total goes on top (monospace) and the
/// caption below it; otherwise the caption is centred. `reserve` keeps room after the caption
/// (for the sort triangle). Returns the caption's rect.
#[allow(clippy::too_many_arguments)]
pub fn header_text(
    p: &Painter,
    inner: Rect,
    title: &str,
    reserve: f32,
    total: Option<&str>,
    numeric: bool,
    color: egui::Color32,
    total_color: egui::Color32,
) -> Rect {
    let galley = p.layout_no_wrap(title.to_string(), egui::FontId::proportional(size::SMALL), color);
    let tall = inner.height() > 30.0;
    let y = if tall {
        inner.bottom() - 5.0 - galley.size().y
    } else {
        inner.center().y - galley.size().y / 2.0
    };
    if let Some(total) = total {
        let tg = p.layout_no_wrap(total.to_string(), theme::mono(12.5), total_color);
        let x = if numeric {
            inner.right() - tg.size().x
        } else {
            inner.left()
        };
        p.galley(egui::pos2(x, inner.top() + 4.0), tg, total_color);
    }
    let x = if numeric {
        inner.right() - galley.size().x - reserve
    } else {
        inner.left()
    };
    let rect = Rect::from_min_size(egui::pos2(x, y), galley.size());
    p.galley(rect.min, galley, color);
    rect
}

/// Menu height of one item, as in Windows 11 context menus but denser.
const MENU_ROW: f32 = 26.0;

/// Starts a context menu: fixed minimum width, no gaps between items.
pub fn menu_begin(ui: &mut egui::Ui) {
    ui.set_min_width(220.0);
    ui.spacing_mut().item_spacing.y = 0.0;
}

/// A context menu item: icon column, text, an optional key on the right. `danger` paints it red.
pub fn menu_item(
    ui: &mut egui::Ui,
    glyph: Option<Glyph>,
    text: &str,
    key: Option<&str>,
    enabled: bool,
    danger: bool,
) -> Response {
    let (rect, resp) = menu_row(ui, text, key, enabled, danger, false);
    if let Some(g) = glyph {
        let icon = Rect::from_center_size(egui::pos2(rect.left() + 16.0, rect.center().y), vec2(14.0, 14.0));
        let t = theme::t(ui);
        let ic = if !enabled {
            t.faint
        } else if danger {
            t.red
        } else {
            t.weak
        };
        glyphs::paint(ui.painter(), icon, g, ic);
    }
    resp
}

/// An item that opens a submenu: chevron on the right. Show the submenu with
/// `egui::containers::menu::SubMenu::new().show(ui, &response, ...)`.
pub fn menu_submenu(ui: &mut egui::Ui, glyph: Option<Glyph>, text: &str) -> Response {
    let (rect, resp) = menu_row(ui, text, None, true, false, true);
    let t = theme::t(ui);
    if let Some(g) = glyph {
        let icon = Rect::from_center_size(egui::pos2(rect.left() + 16.0, rect.center().y), vec2(14.0, 14.0));
        glyphs::paint(ui.painter(), icon, g, t.weak);
    }
    let chev = Rect::from_center_size(egui::pos2(rect.right() - 12.0, rect.center().y), vec2(10.0, 10.0));
    glyphs::paint(ui.painter(), chev, Glyph::ChevronRight, t.weak);
    resp
}

/// A choice in a submenu: a check mark in the icon column when `on`.
pub fn menu_check(ui: &mut egui::Ui, on: bool, text: &str, danger: bool) -> Response {
    let (rect, resp) = menu_row(ui, text, None, true, danger, false);
    if on {
        let t = theme::t(ui);
        let icon = Rect::from_center_size(egui::pos2(rect.left() + 16.0, rect.center().y), vec2(14.0, 14.0));
        glyphs::paint(ui.painter(), icon, Glyph::Check, t.accent);
    }
    resp
}

fn menu_row(
    ui: &mut egui::Ui,
    text: &str,
    key: Option<&str>,
    enabled: bool,
    danger: bool,
    open: bool,
) -> (Rect, Response) {
    let t = theme::t(ui);
    let color = if !enabled {
        t.faint
    } else if danger {
        t.red
    } else {
        t.text
    };
    let p = ui.painter();
    let galley = p.layout_no_wrap(text.to_string(), egui::FontId::proportional(12.5), color);
    let key = key.map(|k| p.layout_no_wrap(k.to_string(), egui::FontId::proportional(11.5), t.faint));
    let want = 32.0 + galley.size().x + key.as_ref().map_or(0.0, |k| k.size().x + 24.0) + 28.0;
    let width = want.max(ui.min_rect().width()).max(220.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, MENU_ROW), sense);
    let p = ui.painter();
    if enabled && (resp.hovered() || open && resp.contains_pointer()) {
        p.rect_filled(rect.shrink2(vec2(0.0, 1.0)), 2.0, t.hover);
    }
    p.galley(
        egui::pos2(rect.left() + 32.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    if let Some(k) = key {
        p.galley(
            egui::pos2(rect.right() - 10.0 - k.size().x, rect.center().y - k.size().y / 2.0),
            k,
            t.faint,
        );
    }
    focus(p, t, &resp);
    (rect, resp)
}

/// A thin line between groups of menu items.
pub fn menu_separator(ui: &mut egui::Ui) {
    let t = theme::t(ui);
    let w = ui.min_rect().width().max(220.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 9.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range().shrink(6.0), rect.center().y, Stroke::new(1.0, t.sep));
}

/// Menu title: what the menu acts on (name, then a monospace detail).
pub fn menu_header(ui: &mut egui::Ui, title: &str, detail: &str) {
    let t = theme::t(ui);
    let w = ui.min_rect().width().max(220.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
    let p = ui.painter();
    let title = p.layout_no_wrap(title.to_string(), theme::semibold(12.5), t.text);
    let tw = title.size().x;
    p.galley(
        egui::pos2(rect.left() + 10.0, rect.center().y - title.size().y / 2.0),
        title,
        t.text,
    );
    p.text(
        egui::pos2(rect.left() + 10.0 + tw + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        detail,
        theme::mono(11.5),
        t.faint,
    );
}

/// Before a table: egui paints a hovered or dragged column border in the hovered/active text
/// color (a dark or white line across the whole table). Keep it the plain separator color; the
/// resize cursor still shows where to drag.
pub fn quiet_resize_lines(ui: &mut egui::Ui) {
    let t = theme::t(ui);
    let w = &mut ui.visuals_mut().widgets;
    w.hovered.fg_stroke = Stroke::new(1.0, t.sep);
    w.active.fg_stroke = Stroke::new(1.0, t.sep);
}
