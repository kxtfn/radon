//! Небольшие виджеты варианта A: кнопка панели инструментов, индикатор, вкладки, поля.

use eframe::egui::{self, Color32, Rect, Response, Sense, Stroke, StrokeKind, vec2};

use crate::glyphs::{self, Glyph};
use crate::theme::{self, size};

/// Кнопка 26 px: рамка 1 px, значок 16 px, текст и стрелка вниз (если это меню).
/// `on` — включённое состояние (заливка выбора и рамка акцентного цвета).
pub fn tool_button(ui: &mut egui::Ui, glyph: Option<Glyph>, text: Option<&str>, on: bool, dropdown: bool) -> Response {
    let t = theme::t(ui);
    let font = egui::FontId::proportional(13.0);
    let galley = text.map(|s| ui.painter().layout_no_wrap(s.to_string(), font, t.text));
    let pad = 9.0;
    let mut w = 0.0;
    if glyph.is_some() {
        w += 16.0;
    }
    if let Some(g) = &galley {
        if glyph.is_some() {
            w += 6.0;
        }
        w += g.size().x;
    }
    if dropdown {
        w += 4.0 + 10.0;
    }
    let width = if text.is_none() && !dropdown {
        size::CONTROL + 2.0
    } else {
        w + pad * 2.0
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, size::CONTROL), Sense::click());
    let (fill, stroke) = if on {
        (t.sel, t.accent)
    } else if resp.hovered() || resp.is_pointer_button_down_on() {
        (t.hover, t.line)
    } else {
        (Color32::TRANSPARENT, t.line)
    };
    let p = ui.painter();
    p.rect(rect, 3.0, fill, Stroke::new(1.0, stroke), StrokeKind::Inside);
    let mut x = if text.is_none() && !dropdown {
        rect.center().x - 8.0
    } else {
        rect.left() + pad
    };
    let cy = rect.center().y;
    if let Some(g) = glyph {
        let c = if on { t.accent } else { t.weak };
        glyphs::paint(p, Rect::from_min_size(egui::pos2(x, cy - 8.0), vec2(16.0, 16.0)), g, c);
        x += 22.0;
    }
    if let Some(g) = galley {
        let h = g.size().y;
        let gw = g.size().x;
        p.galley(egui::pos2(x, cy - h / 2.0), g, t.text);
        x += gw + 4.0;
    }
    if dropdown {
        glyphs::paint(
            p,
            Rect::from_min_size(egui::pos2(x - 1.0, cy - 5.0), vec2(10.0, 10.0)),
            Glyph::ChevronDown,
            t.weak,
        );
    }
    resp
}

/// Индикатор 36×3 px для строки состояния.
pub fn meter(ui: &mut egui::Ui, frac: f32) {
    let t = theme::t(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(36.0, 3.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, t.line);
    let w = rect.width() * frac.clamp(0.0, 1.0);
    ui.painter()
        .rect_filled(Rect::from_min_size(rect.min, vec2(w, rect.height())), 0.0, t.load);
}

/// Вкладки текстом с полосой 2 px акцентного цвета под активной.
pub fn tabs<T: PartialEq + Copy>(ui: &mut egui::Ui, current: &mut T, items: &[(T, &str)]) {
    let t = theme::t(ui);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    ui.painter()
        .hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1.0, t.line));
    let mut x = row.left() + 12.0;
    for (value, label) in items {
        let active = *current == *value;
        let color = if active { t.text } else { t.weak };
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_string(), egui::FontId::proportional(12.0), color);
        let r = Rect::from_min_size(egui::pos2(x, row.top()), vec2(galley.size().x, row.height()));
        let resp = ui.interact(r, ui.scope_id().with(("tab", *label)), Sense::click());
        let color = if resp.hovered() && !active { t.text } else { color };
        ui.painter().galley(
            egui::pos2(r.left(), r.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        if active {
            ui.painter().rect_filled(
                Rect::from_min_max(egui::pos2(r.left(), r.bottom() - 2.0), r.right_bottom()),
                0.0,
                t.accent,
            );
        }
        if resp.clicked() {
            *current = *value;
        }
        x = r.right() + 12.0;
    }
}

/// Поле «ключ над значением».
pub fn field(ui: &mut egui::Ui, key: &str, value: impl Into<egui::WidgetText>) {
    let t = theme::t(ui);
    ui.label(egui::RichText::new(key).size(12.0).color(t.weak));
    ui.add_space(-3.0);
    ui.add(egui::Label::new(value).wrap());
}

/// Моноширинное значение в рамке (командная строка, путь).
pub fn mono_box(ui: &mut egui::Ui, key: &str, value: &str) -> Response {
    let t = theme::t(ui);
    ui.label(egui::RichText::new(key).size(12.0).color(t.weak));
    ui.add_space(-3.0);
    egui::Frame::new()
        .fill(t.bg)
        .stroke(Stroke::new(1.0, t.line))
        .corner_radius(2.0)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(egui::RichText::new(value).monospace()).wrap());
        })
        .response
}

/// Строка таблицы «ключ — значение»: ключ 128 px, волосяная линия снизу.
/// Перед первой строкой вызовите [`kv_top`].
pub fn kv_row(ui: &mut egui::Ui, key: &str, value: impl Into<egui::WidgetText>) {
    let t = theme::t(ui);
    let left = ui.cursor().left();
    let full = ui.available_width();
    let r = ui
        .horizontal(|ui| {
            ui.set_min_height(26.0);
            ui.allocate_ui_with_layout(
                vec2(128.0, 26.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(128.0);
                    ui.add(egui::Label::new(egui::RichText::new(key).size(12.0).color(t.weak)).truncate());
                },
            );
            ui.add(egui::Label::new(value).wrap());
        })
        .response;
    ui.painter()
        .hline(left..=left + full, r.rect.bottom() + 0.5, Stroke::new(1.0, t.sep));
}

pub fn kv_top(ui: &mut egui::Ui) {
    let t = theme::t(ui);
    let left = ui.cursor().left();
    let full = ui.available_width();
    ui.painter()
        .hline(left..=left + full, ui.cursor().top() - 0.5, Stroke::new(1.0, t.sep));
}

/// Переключатель (радиокнопка) с ровным выравниванием кружка по тексту. Строка 28 px.
pub fn radio(ui: &mut egui::Ui, on: bool, text: &str) -> Response {
    choice(ui, on, text, true, true)
}

/// Флажок с ровным выравниванием по тексту. Строка 28 px.
pub fn check(ui: &mut egui::Ui, on: bool, text: &str, enabled: bool) -> Response {
    choice(ui, on, text, false, enabled)
}

fn choice(ui: &mut egui::Ui, on: bool, text: &str, round: bool, enabled: bool) -> Response {
    let t = theme::t(ui);
    let color = if enabled { t.text } else { t.faint };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), egui::FontId::proportional(13.0), color);
    let size = vec2(14.0 + 8.0 + galley.size().x, 28.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let p = ui.painter();
    let box_rect = Rect::from_center_size(egui::pos2(rect.left() + 7.0, rect.center().y), vec2(14.0, 14.0));
    let stroke = if !enabled {
        t.sep
    } else if on {
        t.accent
    } else if resp.hovered() {
        t.weak
    } else {
        t.line
    };
    if round {
        p.circle(box_rect.center(), 7.0, t.field, Stroke::new(1.0, stroke));
        if on {
            p.circle_filled(box_rect.center(), 3.5, if enabled { t.accent } else { t.faint });
        }
    } else if on {
        p.rect(
            box_rect,
            2.0,
            if enabled { t.accent } else { t.faint },
            Stroke::NONE,
            StrokeKind::Inside,
        );
        let s = box_rect.width() / 14.0;
        let at = |x: f32, y: f32| egui::pos2(box_rect.left() + x * s, box_rect.top() + y * s);
        p.line(
            vec![at(3.5, 7.2), at(6.0, 9.7), at(10.8, 4.6)],
            Stroke::new(1.6, t.field),
        );
    } else {
        p.rect(box_rect, 2.0, t.field, Stroke::new(1.0, stroke), StrokeKind::Inside);
    }
    p.galley(
        egui::pos2(rect.left() + 22.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    resp
}
