//! The "Network" tab in process details: traffic, a chart and connections.

use crate::i18n::l;
use crate::lf;
use std::collections::VecDeque;

use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use radon_core::collector::{NetStatus, Proc, Snapshot};
use radon_core::net::{self, Lookup, Proto, Resolver};

use crate::procs::Act;
use crate::{fmt, theme, widgets};

/// The last 60 samples of (send, receive) bytes/s for the selected process.
pub type History = VecDeque<(u64, u64)>;
use radon_core::collector::HISTORY_LEN;

pub fn show(
    ui: &mut egui::Ui,
    snap: &Snapshot,
    p: Option<&Proc>,
    hist: &History,
    dns: Option<&Resolver>,
    acts: &mut Vec<Act>,
) {
    let Some(p) = p else {
        ui.label(l("The process has already exited.", "Процесс уже завершился."));
        return;
    };

    ui.label(
        RichText::new(l("Traffic", "Трафик"))
            .font(crate::theme::semibold(13.0))
            .color(crate::theme::t(ui).text),
    );
    match &snap.net_status {
        NetStatus::Running => match p.net {
            Some(n) => {
                egui::Grid::new("net_rates")
                    .num_columns(2)
                    .spacing([16.0, 4.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new(l("Sent", "Отправка")).weak());
                        ui.label(fmt::bits(n.send_rate));
                        ui.end_row();
                        ui.label(RichText::new(l("Received", "Приём")).weak());
                        ui.label(fmt::bits(n.recv_rate));
                        ui.end_row();
                        ui.label(RichText::new(l("Total since monitoring began", "Всего с начала наблюдения")).weak());
                        ui.label(format!("↑ {}   ↓ {}", fmt::bytes(n.sent), fmt::bytes(n.received)));
                        ui.end_row();
                    });
                ui.add_space(4.0);
                graph(ui, hist);
            }
            None => {
                ui.label(RichText::new(l("— Waiting for two samples", "— Ожидание двух замеров")).weak());
            }
        },
        NetStatus::NeedAdmin => {
            ui.label(
                RichText::new(l(
                    "⚠ — Windows shows per-process traffic only to programs running as administrator.",
                    "⚠ — Трафик по процессам Windows показывает только программам с правами администратора.",
                ))
                .weak(),
            );
            if ui
                .small_button(l("Restart as administrator", "Перезапустить от администратора"))
                .clicked()
            {
                acts.push(Act::RestartAdmin);
            }
        }
        NetStatus::Error(e) => {
            ui.label(
                RichText::new(lf!(
                    "⚠ — Could not start traffic monitoring: {}",
                    "⚠ — Не удалось включить наблюдение за трафиком: {}",
                    crate::i18n::core(e)
                ))
                .color(theme::bad(ui)),
            );
        }
        NetStatus::Off => {
            widgets::loading(ui);
        }
    }

    ui.add_space(10.0);
    let Some(all) = &snap.conns else {
        widgets::loading(ui);
        return;
    };
    let mut conns: Vec<&net::Conn> = all.iter().filter(|c| c.pid == p.raw.pid).collect();
    // Established first, then listening, then UDP.
    conns.sort_by_key(|c| {
        let rank = match (c.proto, c.state) {
            (Proto::Tcp, 5) => 0,
            (Proto::Tcp, 2) => 2,
            (Proto::Tcp, _) => 1,
            (Proto::Udp, _) => 3,
        };
        (rank, c.remote.map(|r| r.to_string()), c.local.port())
    });
    ui.label(
        RichText::new(lf!("Connections ({})", "Соединения ({})", conns.len()))
            .font(crate::theme::semibold(13.0))
            .color(crate::theme::t(ui).text),
    );
    if conns.is_empty() {
        ui.label(
            RichText::new(l(
                "This process has no open network connections.",
                "У процесса нет открытых сетевых соединений.",
            ))
            .weak(),
        );
        return;
    }

    crate::widgets::quiet_resize_lines(ui);

    TableBuilder::new(ui)
        .id_salt("conns")
        .striped(false)
        .resizable(true)
        .auto_shrink(false)
        .column(Column::initial(44.0))
        .column(Column::initial(150.0).clip(true))
        .column(Column::initial(150.0).clip(true))
        .column(Column::initial(150.0).clip(true))
        .column(Column::remainder().clip(true))
        .header(24.0, |mut h| {
            for t in [
                "",
                l("Remote address", "Удалённый адрес"),
                l("Host", "Узел"),
                l("Local address", "Локальный адрес"),
                l("Status", "Состояние"),
            ] {
                h.col(|ui| {
                    ui.label(RichText::new(t).small().weak());
                });
            }
        })
        .body(|body| {
            body.rows(24.0, conns.len(), |mut row| {
                let c = conns[row.index()];
                row.col(|ui| {
                    ui.label(
                        RichText::new(if c.proto == Proto::Tcp { "TCP" } else { "UDP" })
                            .small()
                            .weak(),
                    );
                });
                row.col(|ui| {
                    let text = c.remote.map(|r| r.to_string()).unwrap_or_else(|| "—".into());
                    let r = ui.add(egui::Label::new(RichText::new(&text).monospace()).truncate());
                    if let Some(addr) = c.remote {
                        r.context_menu(|ui| {
                            if ui.button(l("Copy address", "Копировать адрес")).clicked() {
                                acts.push(Act::Copy(addr.ip().to_string()));
                                ui.close();
                            }
                            if ui
                                .button(l("Search the address online", "Найти адрес в интернете"))
                                .clicked()
                            {
                                acts.push(Act::Search(addr.ip().to_string()));
                                ui.close();
                            }
                        });
                    }
                });
                row.col(|ui| {
                    let host = match c.remote {
                        None => String::new(),
                        Some(addr) => match net::special_address(&addr.ip()) {
                            Some(s) => crate::i18n::core(s),
                            None => match dns.map(|d| d.lookup(addr.ip())) {
                                Some(Lookup::Name(n)) => n,
                                Some(Lookup::Pending) => "…".into(),
                                Some(Lookup::NotFound) => "—".into(),
                                None => "".into(),
                            },
                        },
                    };
                    ui.add(egui::Label::new(&host).truncate()).on_hover_text(&host);
                });
                row.col(|ui| {
                    ui.add(egui::Label::new(RichText::new(c.local.to_string()).monospace().weak()).truncate());
                });
                row.col(|ui| {
                    let st = match c.proto {
                        Proto::Tcp => crate::i18n::core(net::tcp_state_name(c.state)),
                        Proto::Udp => l("Open", "Открыт").to_string(),
                    };
                    ui.add(egui::Label::new(st).truncate());
                });
            });
        });
}

/// A simple chart: receive in the accent color, send in a muted one.
fn graph(ui: &mut egui::Ui, hist: &History) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 64.0), egui::Sense::hover());
    let v = ui.visuals();
    let painter = ui.painter_at(rect);
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
    let max = hist.iter().map(|(s, r)| (*s).max(*r)).max().unwrap_or(0).max(16 * 1024) as f32;
    let line = |pick: fn(&(u64, u64)) -> u64, color: egui::Color32| {
        if hist.len() < 2 {
            return;
        }
        let step = rect.width() / (HISTORY_LEN - 1) as f32;
        let start = HISTORY_LEN - hist.len();
        let pts: Vec<egui::Pos2> = hist
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let y = rect.bottom() - 2.0 - (pick(x) as f32 / max) * (rect.height() - 4.0);
                egui::pos2(rect.left() + (start + i) as f32 * step, y)
            })
            .collect();
        painter.add(egui::Shape::line(pts, egui::Stroke::new(1.5, color)));
    };
    line(|x| x.0, v.weak_text_color());
    line(|x| x.1, v.selection.stroke.color);
    painter.text(
        rect.left_top() + egui::vec2(6.0, 4.0),
        egui::Align2::LEFT_TOP,
        lf!("max {}", "макс. {}", fmt::bits(max as u64)),
        egui::FontId::proportional(11.0),
        v.weak_text_color(),
    );
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(l("— received", "— приём"))
                .small()
                .color(ui.visuals().selection.stroke.color),
        );
        ui.label(RichText::new(l("— sent", "— отправка")).small().weak());
        ui.label(
            RichText::new(l("over the last minute", "за последнюю минуту"))
                .small()
                .weak(),
        );
    });
}
