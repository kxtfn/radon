//! Тема «Строгий монохром» (вариант A): нейтральные серые, один акцент,
//! цвет — только для смысла (выделение, приостановлен, критично, нагрузка).
//! Шрифты Segoe UI берутся из системы и в exe не встраиваются.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle,
};

/// Цвета темы — один в один из таблицы токенов макета.
#[derive(Clone, Copy)]
pub struct Tokens {
    /// Фон таблицы и полей
    pub bg: Color32,
    /// Панели: панель инструментов, заголовок таблицы, подробности, строка состояния
    pub panel: Color32,
    /// Боковое меню
    pub side: Color32,
    /// Поле ввода
    pub field: Color32,
    pub text: Color32,
    pub weak: Color32,
    /// Нули и неактивное
    pub faint: Color32,
    /// Разделители строк
    pub sep: Color32,
    /// Границы панелей и кнопок
    pub line: Color32,
    pub hover: Color32,
    pub sel: Color32,
    pub accent: Color32,
    pub amber: Color32,
    pub red: Color32,
    /// Полоса нагрузки
    pub load: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const DARK: Tokens = Tokens {
    bg: hex(0x16181B),
    panel: hex(0x1B1E22),
    side: hex(0x131517),
    field: hex(0x111315),
    text: hex(0xE3E5E8),
    weak: hex(0x8B9199),
    faint: hex(0x5F656E),
    sep: hex(0x2A2E34),
    line: hex(0x363B42),
    hover: hex(0x242930),
    sel: hex(0x243850),
    accent: hex(0x4F9CF9),
    amber: hex(0xE0A93B),
    red: hex(0xF0605A),
    load: hex(0x6F7782),
};

pub const LIGHT: Tokens = Tokens {
    bg: hex(0xFFFFFF),
    panel: hex(0xF6F7F8),
    side: hex(0xEEF0F2),
    field: hex(0xFFFFFF),
    text: hex(0x1B1E22),
    weak: hex(0x636A73),
    faint: hex(0xA0A6AE),
    sep: hex(0xE6E9EC),
    line: hex(0xD5D9DE),
    hover: hex(0xEEF1F4),
    sel: hex(0xDAE6F8),
    accent: hex(0x1763D6),
    amber: hex(0xA16800),
    red: hex(0xC62828),
    load: hex(0xA3AAB3),
};

/// Токены текущей темы.
pub fn t(ui: &egui::Ui) -> &'static Tokens {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

/// Размеры из макета.
pub mod size {
    pub const ROW: f32 = 26.0;
    pub const HEADER: f32 = 28.0;
    pub const TOOLBAR: f32 = 40.0;
    pub const STATUS: f32 = 26.0;
    pub const SIDEBAR: f32 = 176.0;
    pub const NAV_ITEM: f32 = 32.0;
    pub const DETAILS: f32 = 340.0;
    pub const CONTROL: f32 = 26.0;
    pub const TREE_STEP: f32 = 16.0;
}

pub const SEMIBOLD: &str = "semibold";

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

pub fn setup(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let load = |file: &str| std::fs::read(format!("{windir}\\Fonts\\{file}")).ok();

    let mut add = |name: &str, file: &str, family: FontFamily| -> bool {
        let Some(b) = load(file) else { return false };
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_owned(b)));
        fonts.families.entry(family).or_default().insert(0, name.into());
        true
    };
    add("segoe", "segoeui.ttf", FontFamily::Proportional);
    add("consolas", "consola.ttf", FontFamily::Monospace);
    // Полужирный — для заголовков и высокой нагрузки.
    if !add("segoe-sb", "seguisb.ttf", FontFamily::Name(SEMIBOLD.into())) {
        add("segoe-b", "segoeuib.ttf", FontFamily::Name(SEMIBOLD.into()));
    }
    // У полужирной семьи должен быть запасной шрифт, даже если файлов нет.
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    fonts
        .families
        .entry(FontFamily::Name(SEMIBOLD.into()))
        .or_default()
        .extend(fallback);
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Body, FontId::proportional(13.0)),
            (TextStyle::Button, FontId::proportional(13.0)),
            (TextStyle::Heading, semibold(15.0)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(6.0, 6.0);
        s.spacing.button_padding = egui::vec2(9.0, 4.0);
        s.spacing.interact_size.y = size::CONTROL;
        s.spacing.menu_margin = Margin::same(4);
        s.interaction.selectable_labels = true;
    });
    ctx.style_mut_of(egui::Theme::Dark, |s| visuals(&mut s.visuals, &DARK, true));
    ctx.style_mut_of(egui::Theme::Light, |s| visuals(&mut s.visuals, &LIGHT, false));
}

fn visuals(v: &mut egui::Visuals, t: &Tokens, dark: bool) {
    v.dark_mode = dark;
    v.override_text_color = None;
    v.weak_text_color = Some(t.weak);
    v.panel_fill = t.bg;
    v.window_fill = t.panel;
    v.window_stroke = Stroke::new(1.0, t.line);
    v.window_corner_radius = CornerRadius::same(4);
    v.menu_corner_radius = CornerRadius::same(3);
    v.window_shadow = Shadow::NONE;
    v.popup_shadow = Shadow::NONE;
    v.extreme_bg_color = t.field;
    v.text_edit_bg_color = Some(t.field);
    v.faint_bg_color = t.hover;
    v.hyperlink_color = t.accent;
    v.warn_fg_color = t.amber;
    v.error_fg_color = t.red;

    v.selection.bg_fill = t.sel;
    v.selection.stroke = Stroke::new(1.0, t.accent);

    let r = CornerRadius::same(3);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.panel;
    w.noninteractive.weak_bg_fill = t.panel;
    w.noninteractive.bg_stroke = Stroke::new(1.0, t.line);
    w.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    w.noninteractive.corner_radius = r;

    w.inactive.bg_fill = t.field;
    w.inactive.weak_bg_fill = Color32::TRANSPARENT;
    w.inactive.bg_stroke = Stroke::new(1.0, t.line);
    w.inactive.fg_stroke = Stroke::new(1.0, t.text);
    w.inactive.corner_radius = r;
    w.inactive.expansion = 0.0;

    w.hovered.bg_fill = t.hover;
    w.hovered.weak_bg_fill = t.hover;
    w.hovered.bg_stroke = Stroke::new(1.0, t.line);
    w.hovered.fg_stroke = Stroke::new(1.0, t.text);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = t.sel;
    w.active.weak_bg_fill = t.sel;
    w.active.bg_stroke = Stroke::new(1.0, t.accent);
    w.active.fg_stroke = Stroke::new(1.0, t.text);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;

    w.open = w.active;

    // Таблицы: без «зебры», волосяные разделители строк, заливка при наведении и выборе.
    let tb = &mut v.table;
    tb.striped = false;
    tb.header_fill = t.panel;
    tb.header_stroke = Stroke::new(1.0, t.line);
    tb.row_stroke = Stroke::new(1.0, t.sep);
    tb.column_stroke = Stroke::NONE;
    tb.resize_stroke = Some(Stroke::new(1.0, Color32::TRANSPARENT));
    tb.hovered_row_fill = Some(t.hover);
    tb.selected_row_fill = Some(t.sel);
    tb.outer_stroke = Stroke::NONE;
    tb.cell_margin = Margin::symmetric(8, 0);
}

pub fn apply(ctx: &egui::Context, theme: crate::settings::Theme) {
    use crate::settings::Theme;
    ctx.set_theme(match theme {
        Theme::System => egui::ThemePreference::System,
        Theme::Light => egui::ThemePreference::Light,
        Theme::Dark => egui::ThemePreference::Dark,
    });
}

/// Цвета статусов.
#[allow(dead_code)]
pub fn warn(ui: &egui::Ui) -> Color32 {
    t(ui).amber
}
pub fn bad(ui: &egui::Ui) -> Color32 {
    t(ui).red
}
