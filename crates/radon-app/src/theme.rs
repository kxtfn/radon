//! Graphite and the original Instrument palette.
//! Fonts (Segoe UI, Consolas) come from the system and are not embedded in the exe.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle,
};

/// Theme colors, exactly as in the mockup's token table.
#[derive(Clone, Copy)]
pub struct Tokens {
    /// Table and page background
    pub bg: Color32,
    /// Panels: toolbar, table headers, tabs, status bar
    pub panel: Color32,
    /// Section column and window title
    pub side: Color32,
    /// Input fields and framed values
    pub field: Color32,
    /// Button background
    pub btn: Color32,
    pub text: Color32,
    pub weak: Color32,
    /// Zeros and inactive items
    pub faint: Color32,
    /// Table grid
    pub sep: Color32,
    /// Panel and button borders
    pub line: Color32,
    /// Radio button and checkbox borders
    pub ctl: Color32,
    pub hover: Color32,
    /// Fill of the selected row and pressed button (text on it uses `seltext`)
    pub sel: Color32,
    pub seltext: Color32,
    pub accent: Color32,
    /// Warning: suspended, high load
    pub amber: Color32,
    /// Danger: not responding, critical
    pub red: Color32,
    /// Filled ticks of the load gauge
    pub load: Color32,
    /// Empty gauge ticks
    pub track: Color32,
    /// Empty gauge ticks on the selected row
    pub tracksel: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

const OLD_LIGHT: Tokens = Tokens {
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

const OLD_DARK: Tokens = Tokens {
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

pub const DARK: Tokens = Tokens {
    bg: hex(0x101722),
    panel: hex(0x182231),
    side: hex(0x0C131D),
    field: hex(0x0D1521),
    btn: hex(0x223249),
    text: hex(0xE6EDF7),
    weak: hex(0xADBDD2),
    faint: hex(0x91A4BD),
    sep: hex(0x243248),
    line: hex(0x374A63),
    ctl: hex(0x899FBD),
    hover: hex(0x1C3048),
    sel: hex(0x244777),
    seltext: hex(0xF5F9FF),
    accent: hex(0x8BBAFF),
    amber: hex(0xFFCA74),
    red: hex(0xFFA1AB),
    load: hex(0x67DACA),
    track: hex(0x304156),
    tracksel: hex(0x335687),
};

pub const LIGHT: Tokens = Tokens {
    bg: hex(0xF6F8FC),
    panel: hex(0xEAF0F8),
    side: hex(0xE1E9F4),
    field: hex(0xFFFFFF),
    btn: hex(0xFDFEFF),
    text: hex(0x162438),
    weak: hex(0x475970),
    faint: hex(0x586A82),
    sep: hex(0xDCE4EF),
    line: hex(0xB9C9DE),
    ctl: hex(0x566D8A),
    hover: hex(0xE5EFFD),
    sel: hex(0xD5E6FF),
    seltext: hex(0x102647),
    accent: hex(0x204EAD),
    amber: hex(0x7B4800),
    red: hex(0xA21D38),
    load: hex(0x006D65),
    track: hex(0xCEDBEA),
    tracksel: hex(0xBACEEA),
};

/// Tokens of the current theme.
pub fn t(ui: &egui::Ui) -> &'static Tokens {
    let v = ui.visuals();
    if v.panel_fill == OLD_DARK.bg {
        &OLD_DARK
    } else if v.panel_fill == OLD_LIGHT.bg {
        &OLD_LIGHT
    } else if v.dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

/// Sizes from the mockup.
pub mod size {
    pub const ROW: f32 = 22.0;
    pub const HEADER: f32 = 24.0;
    /// Header with a total above the caption (Processes, Apps).
    pub const HEADER_TALL: f32 = 38.0;
    pub const TOOLBAR: f32 = 36.0;
    pub const STATUS: f32 = 24.0;
    pub const SIDEBAR: f32 = 84.0;
    pub const NAV_ITEM: f32 = 56.0;
    pub const DETAILS: f32 = 340.0;
    pub const CONTROL: f32 = 24.0;
    pub const TREE_STEP: f32 = 14.0;
    /// Body text and numbers
    pub const TEXT: f32 = 12.5;
    pub const SMALL: f32 = 11.5;
    pub const MONO: f32 = 12.0;
}

/// Monospace font for numbers (Consolas).
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

pub const SEMIBOLD: &str = "semibold";

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Vertical shift of Consolas as a share of the font size (see `setup`).
const MONO_Y: f32 = 0.2;

pub fn setup(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let load = |file: &str| std::fs::read(format!("{windir}\\Fonts\\{file}")).ok();

    let mut add = |name: &str, file: &str, family: FontFamily| -> bool {
        let Some(b) = load(file) else { return false };
        let mut data = FontData::from_owned(b);
        if name == "consolas" {
            // Consolas has a smaller ascent than Segoe UI, so in a mixed line its digits sit
            // about 2 px higher than the words next to them: lower it onto Segoe's baseline.

            data = data.tweak(egui::FontTweak {
                y_offset_factor: MONO_Y,
                ..Default::default()
            });
        }
        fonts.font_data.insert(name.into(), Arc::new(data));
        fonts.families.entry(family).or_default().insert(0, name.into());
        true
    };
    add("symbols", "seguisym.ttf", FontFamily::Proportional);
    add("segoe", "segoeui.ttf", FontFamily::Proportional);
    add("consolas", "consola.ttf", FontFamily::Monospace);
    // Bold is for headers and high load.
    if !add("segoe-sb", "seguisb.ttf", FontFamily::Name(SEMIBOLD.into())) {
        add("segoe-b", "segoeuib.ttf", FontFamily::Name(SEMIBOLD.into()));
    }
    // The bold family must have a fallback font even if the files are missing.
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
        // As in Windows Task Manager: no animations or smooth scrolling, everything changes at once,
        // so there are no extra frames (and no extra load).
        s.animation_time = 0.0;
        s.scroll_animation = egui::style::ScrollAnimation::none();
        // Solid scroll bars of a fixed width: no fade-in and no widening on hover.
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        // Tooltips: no delay animation games — short fixed delay, no grace period.
        s.interaction.tooltip_delay = 0.25;
        s.interaction.tooltip_grace_time = 0.0;
    });
    // The mouse wheel scrolls exactly three table rows.
    ctx.options_mut(|o| o.input_options.line_scroll_speed = 3.0 * (size::ROW + 1.0));
    palette(ctx, false);
}

pub fn palette(ctx: &egui::Context, instrument: bool) {
    let (dark, light) = if instrument {
        (&OLD_DARK, &OLD_LIGHT)
    } else {
        (&DARK, &LIGHT)
    };
    ctx.style_mut_of(egui::Theme::Dark, |s| visuals(&mut s.visuals, dark, true));
    ctx.style_mut_of(egui::Theme::Light, |s| visuals(&mut s.visuals, light, false));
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
    w.inactive.bg_stroke = Stroke::new(1.0, t.ctl);
    w.inactive.fg_stroke = Stroke::new(1.0, t.text);
    w.inactive.corner_radius = r;
    w.inactive.expansion = 0.0;

    w.hovered.bg_fill = t.hover;
    w.hovered.weak_bg_fill = t.hover;
    w.hovered.bg_stroke = Stroke::new(1.5, t.accent);
    w.hovered.fg_stroke = Stroke::new(1.0, t.text);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = t.sel;
    w.active.weak_bg_fill = t.sel;
    w.active.bg_stroke = Stroke::new(1.5, t.accent);
    w.active.fg_stroke = Stroke::new(1.0, t.seltext);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;

    w.open = w.active;

    // Tables: no striping, hairline row separators, fill on hover and selection.
    let tb = &mut v.table;
    tb.striped = false;
    tb.header_fill = t.panel;
    tb.header_stroke = Stroke::new(1.0, t.line);
    tb.row_stroke = Stroke::new(1.0, t.sep);
    tb.column_stroke = Stroke::new(1.0, t.sep);
    // Column grid in the table body (resizable columns draw resize_stroke instead of column_stroke).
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

/// Status colors.
#[allow(dead_code)]
pub fn warn(ui: &egui::Ui) -> Color32 {
    t(ui).amber
}
pub fn bad(ui: &egui::Ui) -> Color32 {
    t(ui).red
}

#[test]
fn graphite_contrast() {
    fn luminance(c: Color32) -> f32 {
        let lin = |v: u8| {
            let v = v as f32 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }
    let check = |a, b, limit| {
        let (x, y) = (luminance(a), luminance(b));
        let ratio = (x.max(y) + 0.05) / (x.min(y) + 0.05);
        assert!(ratio >= limit, "{a:?} {b:?} {ratio}");
    };
    for t in [LIGHT, DARK] {
        for bg in [t.bg, t.panel, t.hover, t.field] {
            for color in [t.text, t.weak, t.faint, t.red, t.amber, t.accent] {
                check(color, bg, 4.5);
            }
            check(t.ctl, bg, 3.);
        }
        check(t.seltext, t.sel, 4.5);
        check(t.accent, t.sel, 3.);
        check(t.load, t.track, 3.);
        check(t.seltext, t.tracksel, 3.);
    }
}
