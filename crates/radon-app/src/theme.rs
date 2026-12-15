//! Тема «Прибор» (направление 3): нейтральный серый без синевы, плотная сетка,
//! моноширинные числа, приглушённый тёмно-бирюзовый — только для выбранного и активного.
//! Шрифты (Segoe UI, Consolas) берутся из системы и в exe не встраиваются.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle,
};

/// Цвета темы — один в один из таблицы токенов макета.
#[derive(Clone, Copy)]
pub struct Tokens {
    /// Фон таблицы и страниц
    pub bg: Color32,
    /// Панели: панель инструментов, заголовки таблиц, вкладки, строка состояния
    pub panel: Color32,
    /// Колонка разделов и заголовок окна
    pub side: Color32,
    /// Поле ввода и значения в рамке
    pub field: Color32,
    /// Фон кнопок
    pub btn: Color32,
    pub text: Color32,
    pub weak: Color32,
    /// Нули и неактивное
    pub faint: Color32,
    /// Сетка таблицы
    pub sep: Color32,
    /// Границы панелей и кнопок
    pub line: Color32,
    /// Рамки переключателей и флажков
    pub ctl: Color32,
    pub hover: Color32,
    /// Заливка выбранной строки и включённой кнопки (текст на ней — `seltext`)
    pub sel: Color32,
    pub seltext: Color32,
    pub accent: Color32,
    /// Предупреждение: приостановлен, высокая нагрузка
    pub amber: Color32,
    /// Опасность: не отвечает, критично
    pub red: Color32,
    /// Заполненные деления шкалы нагрузки
    pub load: Color32,
    /// Пустые деления шкалы
    pub track: Color32,
    /// Пустые деления шкалы на выбранной строке
    pub tracksel: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const LIGHT: Tokens = Tokens {
    bg: hex(0xF7F7F5),
    panel: hex(0xE8E8E5),
    side: hex(0xDDDDD9),
    field: hex(0xFFFFFF),
    btn: hex(0xF7F7F5),
    text: hex(0x1D1E1F),
    weak: hex(0x5A5C5E),
    faint: hex(0x979894),
    sep: hex(0xE0E0DC),
    line: hex(0xBEBEB9),
    ctl: hex(0x77787A),
    hover: hex(0xECECE9),
    sel: hex(0x17666E),
    seltext: hex(0xFFFFFF),
    accent: hex(0x17666E),
    amber: hex(0x946000),
    red: hex(0xB3261E),
    load: hex(0x6C6E70),
    track: hex(0xDADAD6),
    tracksel: hex(0x4D8B91),
};

pub const DARK: Tokens = Tokens {
    bg: hex(0x2E2E2D),
    panel: hex(0x393938),
    side: hex(0x262625),
    field: hex(0x222221),
    btn: hex(0x444443),
    text: hex(0xE2E1DC),
    weak: hex(0xAAA9A3),
    faint: hex(0x777671),
    sep: hex(0x3B3B3A),
    line: hex(0x515150),
    ctl: hex(0x8B8A85),
    hover: hex(0x383837),
    sel: hex(0x1B6770),
    seltext: hex(0xFFFFFF),
    accent: hex(0x55B3BC),
    amber: hex(0xDDA83F),
    red: hex(0xE96B5F),
    load: hex(0x9B9A94),
    track: hex(0x414140),
    tracksel: hex(0x3F868E),
};

/// Токены текущей темы.
pub fn t(ui: &egui::Ui) -> &'static Tokens {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

/// Размеры из макета.
pub mod size {
    pub const ROW: f32 = 22.0;
    pub const HEADER: f32 = 24.0;
    pub const TOOLBAR: f32 = 36.0;
    pub const STATUS: f32 = 24.0;
    pub const SIDEBAR: f32 = 84.0;
    pub const NAV_ITEM: f32 = 56.0;
    pub const DETAILS: f32 = 340.0;
    pub const CONTROL: f32 = 24.0;
    pub const TREE_STEP: f32 = 14.0;
    /// Основной текст и числа
    pub const TEXT: f32 = 12.5;
    pub const SMALL: f32 = 11.5;
    pub const MONO: f32 = 12.0;
}

/// Моноширинный шрифт чисел (Consolas).
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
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
            (TextStyle::Small, FontId::proportional(size::SMALL)),
            (TextStyle::Body, FontId::proportional(size::TEXT)),
            (TextStyle::Button, FontId::proportional(size::TEXT)),
            (TextStyle::Heading, semibold(13.5)),
            (TextStyle::Monospace, FontId::monospace(size::MONO)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(6.0, 6.0);
        s.spacing.button_padding = egui::vec2(9.0, 4.0);
        s.spacing.interact_size.y = size::CONTROL;
        s.spacing.menu_margin = Margin::same(4);
        s.interaction.selectable_labels = true;
        // Как в диспетчере задач Windows: без анимаций и плавной прокрутки — всё меняется сразу,
        // поэтому лишних кадров (и нагрузки) нет.
        s.animation_time = 0.0;
        s.scroll_animation = egui::style::ScrollAnimation::none();
    });
    // Колесо мыши прокручивает ровно на три строки таблицы.
    ctx.options_mut(|o| o.input_options.line_scroll_speed = 3.0 * (size::ROW + 1.0));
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
    v.window_corner_radius = CornerRadius::same(2);
    v.menu_corner_radius = CornerRadius::same(2);
    v.window_shadow = Shadow::NONE;
    v.popup_shadow = Shadow::NONE;
    v.extreme_bg_color = t.field;
    v.text_edit_bg_color = Some(t.field);
    v.faint_bg_color = t.hover;
    v.hyperlink_color = t.accent;
    v.warn_fg_color = t.amber;
    v.error_fg_color = t.red;

    v.selection.bg_fill = t.sel;
    v.selection.stroke = Stroke::new(1.0, t.seltext);

    let r = CornerRadius::same(2);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.panel;
    w.noninteractive.weak_bg_fill = t.panel;
    w.noninteractive.bg_stroke = Stroke::new(1.0, t.line);
    w.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    w.noninteractive.corner_radius = r;

    w.inactive.bg_fill = t.field;
    w.inactive.weak_bg_fill = t.btn;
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
    w.active.bg_stroke = Stroke::new(1.0, t.sel);
    w.active.fg_stroke = Stroke::new(1.0, t.seltext);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;

    w.open = w.active;

    // Таблицы: без «зебры», волосяные разделители строк, заливка при наведении и выборе.
    let tb = &mut v.table;
    tb.striped = false;
    tb.header_fill = t.panel;
    tb.header_stroke = Stroke::new(1.0, t.line);
    tb.row_stroke = Stroke::new(1.0, t.sep);
    tb.column_stroke = Stroke::new(1.0, t.sep);
    // Сетка столбцов в теле таблицы (у изменяемых столбцов вместо column_stroke рисуется resize_stroke).
    tb.resize_stroke = Some(Stroke::new(1.0, t.sep));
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
