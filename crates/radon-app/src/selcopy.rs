//! Right-click on selected text keeps the selection and offers "Copy".
//!
//! egui clears a label selection on any mouse press, the right button included, so the
//! secondary press never reaches egui while something is selected. Instead an Event::Copy is
//! sent: egui hands back the selected text as a copy command, which is caught here (it does not
//! reach the clipboard) and offered in a small menu at the pointer.

use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::glyphs::Glyph;
use crate::i18n::l;
use crate::widgets;

#[derive(Default)]
struct Shared {
    /// The next copy command is ours: take the text instead of copying it.
    grab: bool,
    text: Option<String>,
}

struct Grab(Arc<Mutex<Shared>>);

impl egui::Plugin for Grab {
    fn debug_name(&self) -> &'static str {
        "radon-selection-menu"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        let mut s = self.0.lock().unwrap();
        if !s.grab {
            return;
        }
        s.grab = false;
        let cmds = &mut output.platform_output.commands;
        if let Some(i) = cmds.iter().position(|c| matches!(c, egui::OutputCommand::CopyText(_)))
            && let egui::OutputCommand::CopyText(text) = cmds.remove(i)
        {
            s.text = Some(text);
        }
    }
}

pub struct SelectionMenu {
    shared: Arc<Mutex<Shared>>,
    at: Option<egui::Pos2>,
}

impl SelectionMenu {
    pub fn new(ctx: &egui::Context) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        ctx.add_plugin(Grab(shared.clone()));
        Self { shared, at: None }
    }

    /// From `raw_input_hook`: swallows the right button while text is selected.
    pub fn input(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let selected = ctx
            .plugin_opt::<egui::text_selection::LabelSelectionState>()
            .is_some_and(|p| p.lock().has_selection());
        if !selected {
            return;
        }
        let mut at = None;
        raw.events.retain(|e| match e {
            egui::Event::PointerButton {
                button: egui::PointerButton::Secondary,
                pos,
                pressed,
                ..
            } => {
                if *pressed {
                    at = Some(*pos);
                }
                false
            }
            _ => true,
        });
        if let Some(pos) = at {
            raw.events.push(egui::Event::Copy);
            let mut s = self.shared.lock().unwrap();
            s.grab = true;
            s.text = None;
            self.at = Some(pos);
        }
    }

    /// Draws the menu while it is open.
    pub fn show(&mut self, ctx: &egui::Context) {
        let Some(at) = self.at else { return };
        let text = self.shared.lock().unwrap().text.clone();
        let mut done = false;
        let area = egui::Area::new(egui::Id::unique("radon-selection-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .show(ctx, |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    widgets::menu_begin(ui);
                    ui.set_min_width(160.0);
                    if widgets::menu_item(
                        ui,
                        Some(Glyph::Copy),
                        l("Copy", "Копировать"),
                        Some("Ctrl+C"),
                        text.is_some(),
                        false,
                    )
                    .clicked()
                        && let Some(t) = &text
                    {
                        ctx.copy_text(t.clone());
                        done = true;
                    }
                });
            });
        let outside = ctx.input(|i| i.pointer.any_pressed())
            && !ctx
                .pointer_interact_pos()
                .is_some_and(|p| area.response.rect.contains(p));
        if done || outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.at = None;
        }
    }
}
