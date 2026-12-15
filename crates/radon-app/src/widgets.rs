//! Виджеты темы «Прибор»: кнопки, шкала из делений, вкладки-«корешки», поля и таблица свойств.
//! Все цвета — из `theme::t(ui)`, поэтому страницы, построенные на этих виджетах, перекрашиваются сами.

use eframe::egui::{self, Painter, Rect, Response, Sense, Stroke, StrokeKind, vec2};

use crate::glyphs::{self, Glyph};
use crate::theme::{self, size};

/// Кнопка 24 px: фон `btn`, рамка 1 px, значок 14 px, текст и стрелка вниз (если это меню).
/// `on` — включённое состояние: заливка `sel`, текст и значок `seltext`.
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
    let border = if on { t.sel } else { t.line };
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
    resp
}

/// Шкала из делений 3×10 px с промежутком 1 px, как на измерительном приборе.
/// `filled` из `total` делений закрашены; последние `warn` закрашенных — цветом предупреждения.
pub struct Scale {
    pub filled: usize,
    pub total: usize,
    pub warn_from: usize,
    pub selected: bool,
}

impl Scale {
    pub const WIDTH8: f32 = 8.0 * 4.0 - 1.0;

    /// Шкала для доли 0..1: число делений = 8·√доля (мелкая нагрузка тоже видна).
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

/// Шкала для строки состояния (восемь делений, высота 9 px).
pub fn meter(ui: &mut egui::Ui, frac: f32) {
    let t = theme::t(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(Scale::WIDTH8, 9.0), Sense::hover());
    Scale::frac(frac, false).paint(ui.painter(), t, rect.left_center(), 9.0);
}

/// Вкладки-«корешки»: полоса 26 px на фоне панели, у активной — фон страницы и черта 2 px сверху.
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
        if resp.clicked() {
            *current = *value;
        }
        x = r.right();
    }
}

/// Подпись поля (11,5 px, приглушённая).
fn key_label(ui: &mut egui::Ui, key: &str) {
    let t = theme::t(ui);
    ui.label(egui::RichText::new(key).size(size::SMALL).color(t.weak));
    ui.add_space(-4.0);
}

/// Поле «ключ над значением».
pub fn field(ui: &mut egui::Ui, key: &str, value: impl Into<egui::WidgetText>) {
    key_label(ui, key);
    ui.add(egui::Label::new(value).wrap());
}

/// Моноширинное значение в рамке (путь, командная строка, рабочая папка).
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

/// Ширина столбца ключей в таблице свойств.
const KV_KEY: f32 = 118.0;

/// Строка таблицы свойств в рамке: ключ на фоне панели (118 px), значение справа.
/// Перед первой строкой вызовите [`kv_top`].
pub fn kv_row(ui: &mut egui::Ui, key: &str, value: impl Into<egui::WidgetText>) {
    let t = theme::t(ui);
    let left = ui.cursor().left();
    let full = ui.available_width();
    let top = ui.cursor().top();
    // Сначала значение (оно задаёт высоту строки), потом под него — фон ключа и рамку.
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
    let bottom = inner.response.rect.bottom().max(top + size::ROW);
    ui.advance_cursor_after_rect(Rect::from_min_max(
        egui::pos2(left, top),
        egui::pos2(left + full, bottom),
    ));
    let key_rect = Rect::from_min_max(egui::pos2(left, top), egui::pos2(left + KV_KEY, bottom));
    ui.painter().set(bg, egui::Shape::rect_filled(key_rect, 0.0, t.panel));
    let p = ui.painter();
    let galley = p.layout(key.to_string(), egui::FontId::proportional(12.0), t.weak, KV_KEY - 14.0);
    p.galley(egui::pos2(left + 7.0, top + 3.0), galley, t.weak);
    p.vline(left + KV_KEY + 0.5, top..=bottom, Stroke::new(1.0, t.line));
    p.vline(left + 0.5, top..=bottom, Stroke::new(1.0, t.line));
    p.vline(left + full - 0.5, top..=bottom, Stroke::new(1.0, t.line));
    p.hline(left..=left + full, bottom - 0.5, Stroke::new(1.0, t.sep));
}

/// Верхняя граница таблицы свойств.
pub fn kv_top(ui: &mut egui::Ui) {
    let t = theme::t(ui);
    let left = ui.cursor().left();
    let full = ui.available_width();
    ui.painter()
        .hline(left..=left + full, ui.cursor().top() - 0.5, Stroke::new(1.0, t.line));
}

/// Переключатель (радиокнопка) 13 px, ровно по тексту. Строка 24 px.
pub fn radio(ui: &mut egui::Ui, on: bool, text: &str) -> Response {
    choice(ui, on, text, true, true)
}

/// Флажок 13 px, ровно по тексту. Строка 24 px.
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
        if round { t.accent } else { t.sel }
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
            if enabled { t.sel } else { t.faint },
            Stroke::NONE,
            StrokeKind::Inside,
        );
        let s = b.width() / 13.0;
        let at = |x: f32, y: f32| egui::pos2(b.left() + x * s, b.top() + y * s);
        p.line(
            vec![at(3.2, 6.8), at(5.6, 9.2), at(10.0, 4.4)],
            Stroke::new(1.5, t.seltext),
        );
    } else {
        p.rect(b, 1.0, t.field, Stroke::new(1.0, border), StrokeKind::Inside);
    }
    p.galley(
        egui::pos2(rect.left() + 20.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    resp
}

/// Нижняя граница таблицы свойств (после последней строки).
pub fn kv_bottom(ui: &mut egui::Ui) {
    let t = theme::t(ui);
    let left = ui.cursor().left();
    let full = ui.available_width();
    ui.painter()
        .hline(left..=left + full, ui.cursor().top() - 0.5, Stroke::new(1.0, t.line));
}
