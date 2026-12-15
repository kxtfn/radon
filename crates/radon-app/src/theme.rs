//! Шрифты и стиль: Segoe UI из системы (не встраивается в exe), спокойная палитра.

use std::sync::Arc;

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, TextStyle};

pub fn setup(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let load = |file: &str| std::fs::read(format!("{windir}\\Fonts\\{file}")).ok();

    if let Some(b) = load("segoeui.ttf") {
        fonts.font_data.insert("segoe".into(), Arc::new(FontData::from_owned(b)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe".into());
    }
    if let Some(b) = load("consola.ttf") {
        fonts.font_data.insert("consolas".into(), Arc::new(FontData::from_owned(b)));
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "consolas".into());
    }
    // Значки (▸ ▾ ⏸ ✔ ⚠ ●): в Segoe UI их нет, берём из Segoe UI Symbol как запасной шрифт.
    if let Some(b) = load("seguisym.ttf") {
        fonts.font_data.insert("symbols".into(), Arc::new(FontData::from_owned(b)));
        for fam in [FontFamily::Proportional, FontFamily::Monospace] {
            let list = fonts.families.entry(fam).or_default();
            let at = list.iter().position(|n| n == "segoe" || n == "consolas").map_or(0, |i| i + 1);
            list.insert(at, "symbols".into());
        }
    }
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(11.5)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Heading, FontId::proportional(18.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 5.0);
        s.spacing.button_padding = egui::vec2(8.0, 3.0);
        s.spacing.interact_size.y = 24.0;
        s.interaction.selectable_labels = true;
    });
}

pub fn apply(ctx: &egui::Context, t: crate::settings::Theme) {
    use crate::settings::Theme;
    ctx.set_theme(match t {
        Theme::System => egui::ThemePreference::System,
        Theme::Light => egui::ThemePreference::Light,
        Theme::Dark => egui::ThemePreference::Dark,
    });
}

/// Цвета статусов — единственное место, где используется цвет кроме акцента.
pub fn ok(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(110, 200, 120) } else { Color32::from_rgb(30, 130, 50) }
}
pub fn warn(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(235, 190, 80) } else { Color32::from_rgb(170, 110, 0) }
}
pub fn bad(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(240, 110, 100) } else { Color32::from_rgb(190, 40, 30) }
}

/// Подсветка нагрузки в ячейке: от прозрачного к тёплому. `t` от 0 до 1.
pub fn heat(ui: &egui::Ui, t: f32) -> Option<Color32> {
    if t < 0.02 {
        return None;
    }
    let t = t.clamp(0.0, 1.0);
    let a = if ui.visuals().dark_mode { 25.0 + t * 90.0 } else { 20.0 + t * 110.0 };
    Some(Color32::from_rgba_unmultiplied(255, 165, 0, a as u8))
}
