//! Правая панель: подробности о выбранном процессе.

use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use radon_core::collector::{Proc, Snapshot};
use radon_core::details::ProcDetails;
use radon_core::fileinfo::SigStatus;

use crate::procs::{Act, Key, display_name};
use crate::{fmt, theme, widgets};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    General,
    Origin,
    Resources,
    Modules,
    Network,
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    tab: &mut Tab,
    snap: &Snapshot,
    key: Key,
    det: Option<&ProcDetails>,
    loading: bool,
    hist: &crate::net_ui::History,
    dns: Option<&radon_core::net::Resolver>,
    icons: &mut crate::icons_ui::Icons,
    acts: &mut Vec<Act>,
) {
    let p = snap.get(key.0).filter(|p| p.key() == key);
    let t = theme::t(ui);
    // Заголовок: иконка 32 px, имя полужирным, PID и состояние.
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.x = 10.0;
        icons.show_sized(ui, p.and_then(|p| p.info.path.as_deref()), crate::icons_ui::LARGE);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (name, sub) = match p {
                Some(p) => {
                    let state = if p.raw.suspended {
                        "Приостановлен"
                    } else {
                        "Выполняется"
                    };
                    (display_name(p).to_string(), format!("PID {} · {state}", p.raw.pid))
                }
                None => (
                    "Процесс завершён".to_string(),
                    format!("PID {} больше не существует", key.0),
                ),
            };
            ui.add(egui::Label::new(RichText::new(name).font(theme::semibold(15.0)).color(t.text)).truncate());
            ui.label(RichText::new(sub).size(12.0).color(t.weak));
        });
    });
    ui.add_space(10.0);
    widgets::tabs(
        ui,
        tab,
        &[
            (Tab::General, "Общее"),
            (Tab::Origin, "Происхождение"),
            (Tab::Resources, "Ресурсы"),
            (Tab::Modules, "Модули"),
            (Tab::Network, "Сеть"),
        ],
    );

    let det = det.filter(|d| (d.pid, d.create_time) == key);
    if *tab == Tab::Modules {
        modules(ui, det, loading);
        return;
    }
    if *tab == Tab::Network {
        egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            crate::net_ui::show(ui, snap, p, hist, dns, acts);
        });
        return;
    }
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            match *tab {
                Tab::General => general(ui, p, det, loading, acts),
                Tab::Origin => match p {
                    Some(p) => origin(ui, snap, p, acts),
                    None => {
                        ui.label("Процесс уже завершился.");
                    }
                },
                Tab::Resources => resources(ui, p, det),
                Tab::Network | Tab::Modules => {}
            }
        });
    });
}

fn field(ui: &mut egui::Ui, name: &str, value: impl Into<egui::WidgetText>) {
    widgets::field(ui, name, value);
}

fn mono(s: &str) -> RichText {
    RichText::new(s).monospace()
}

fn general(ui: &mut egui::Ui, p: Option<&Proc>, det: Option<&ProcDetails>, loading: bool, acts: &mut Vec<Act>) {
    let t = theme::t(ui);
    let info = p.map(|p| p.info.clone());
    let path = det
        .and_then(|d| d.path.clone())
        .or_else(|| info.as_ref().and_then(|i| i.path.clone()));

    match &path {
        Some(path) => {
            field(ui, "Путь", path.as_str());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::tool_button(ui, None, Some("Открыть папку"), false, false).clicked() {
                    acts.push(Act::OpenLocation(path.clone()));
                }
                if widgets::tool_button(ui, None, Some("Свойства"), false, false).clicked() {
                    acts.push(Act::Properties(path.clone()));
                }
                if widgets::tool_button(ui, None, Some("Копировать"), false, false).clicked() {
                    acts.push(Act::Copy(path.clone()));
                }
            });
        }
        None => field(
            ui,
            "Путь",
            RichText::new("Нет доступа — нужны права администратора").color(t.weak),
        ),
    }

    let Some(d) = det else {
        if loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Загрузка подробностей…").color(t.weak));
            });
        }
        return;
    };

    match &d.cmdline {
        Ok(c) if !c.is_empty() => {
            let r = widgets::mono_box(ui, "Командная строка", c);
            r.context_menu(|ui| {
                if ui.button("Копировать командную строку").clicked() {
                    acts.push(Act::Copy(c.clone()));
                    ui.close();
                }
            });
        }
        Ok(_) => field(ui, "Командная строка", RichText::new("пустая").color(t.weak)),
        Err(e) => field(
            ui,
            "Командная строка",
            RichText::new(format!("Нет доступа: {e}")).color(t.weak),
        ),
    }
    match &d.cwd {
        Ok(c) if !c.is_empty() => field(ui, "Рабочая папка", c.as_str()),
        Ok(_) => {}
        Err(e) => field(
            ui,
            "Рабочая папка",
            RichText::new(format!("Нет доступа: {e}")).color(t.weak),
        ),
    }

    ui.add_space(2.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    widgets::kv_top(ui);
    let v = d.version.as_deref();
    let dash = || "—".to_string();
    widgets::kv_row(
        ui,
        "Описание",
        v.and_then(|v| v.description.clone()).unwrap_or_else(dash),
    );
    widgets::kv_row(ui, "Компания", v.and_then(|v| v.company.clone()).unwrap_or_else(dash));
    widgets::kv_row(ui, "Версия", v.and_then(|v| v.version.clone()).unwrap_or_else(dash));
    if let Some(sig) = &d.signature {
        let kind = if sig.catalog { " (каталог Windows)" } else { "" };
        let text = match &sig.status {
            SigStatus::Valid => RichText::new(format!(
                "Подписан: {}{kind}",
                sig.signer.as_deref().unwrap_or("неизвестно кем")
            ))
            .color(t.text),
            SigStatus::Unsigned => RichText::new("Не подписан").color(t.amber),
            SigStatus::Invalid(e) => RichText::new(format!("Подпись недействительна: {e}")).color(t.red),
            SigStatus::NoAccess => RichText::new("Файл не удалось открыть").color(t.weak),
        };
        widgets::kv_row(ui, "Цифровая подпись", text);
    }
    if let Some(i) = &info {
        widgets::kv_row(
            ui,
            "Пользователь",
            i.user_full.clone().or(i.user.clone()).unwrap_or_else(dash),
        );
        let elev = match i.elevated {
            Some(true) => "Да",
            Some(false) => "Нет",
            None => "—",
        };
        widgets::kv_row(ui, "Повышенные права", elev);
        widgets::kv_row(ui, "Целостность", i.integrity.unwrap_or("—"));
        let bits = match i.is_32bit {
            Some(true) => "32 бита",
            Some(false) => "64 бита",
            None => "—",
        };
        widgets::kv_row(ui, "Разрядность", bits);
    }
    if let Some(p) = p {
        let now = radon_core::util::now_filetime();
        let ago = ((now - p.raw.create_time).max(0) / 10_000_000) as u64;
        widgets::kv_row(
            ui,
            "Время запуска",
            radon_core::util::format_local_time(p.raw.create_time),
        );
        widgets::kv_row(ui, "Работает", fmt::duration(ago));
        widgets::kv_row(ui, "Сеанс", p.raw.session.to_string());
    }
    if let Some(pc) = d.priority_class {
        widgets::kv_row(ui, "Приоритет", radon_core::actions::priority_name(pc));
    }
}

/// Цепочка «кто кого запустил» и объяснение простыми словами.
fn origin(ui: &mut egui::Ui, snap: &Snapshot, p: &Proc, acts: &mut Vec<Act>) {
    ui.label(RichText::new(origin_summary(snap, p)).strong());
    ui.add_space(10.0);

    if let Some(svcs) = snap.services.get(&p.raw.pid) {
        ui.label(
            RichText::new(format!("Службы в этом процессе ({})", svcs.len()))
                .small()
                .weak(),
        );
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            widgets::kv_top(ui);
            for s in svcs {
                widgets::kv_row(ui, &s.name, s.display.as_str());
            }
        });
    }

    ui.add_space(4.0);
    ui.label(RichText::new("Цепочка запуска (снизу вверх)").small().weak());
    ui.spacing_mut().item_spacing.y = 4.0;
    let mut cur = p.raw.clone();
    let mut depth = 0;
    ui.label(format!("• {} (PID {})", display_name(p), p.raw.pid));
    while depth < 24 {
        depth += 1;
        if let Some(par) = snap.parent_of(&cur) {
            let text = format!("↑ {} (PID {})", display_name(par), par.raw.pid);
            if ui.link(text).on_hover_text("Показать этот процесс").clicked() {
                acts.push(Act::Select(par.key()));
            }
            cur = par.raw.clone();
        } else if let Some(ex) = snap.exited_parent_of(&cur) {
            ui.label(RichText::new(format!("↑ {} (PID {}) — уже завершён", ex.name, ex.pid)).weak());
            let mut next = cur.clone();
            next.pid = ex.pid;
            next.ppid = ex.ppid;
            next.create_time = ex.create_time;
            cur = next;
        } else {
            if cur.ppid != 0 && cur.pid > 4 {
                ui.label(RichText::new(format!("↑ PID {} — завершился до запуска Radon", cur.ppid)).weak());
            }
            break;
        }
    }
}

pub fn origin_summary(snap: &Snapshot, p: &Proc) -> String {
    let pid = p.raw.pid;
    let name = p.raw.name.to_lowercase();
    if pid == 0 {
        return "Не настоящая программа: так Windows показывает время, когда процессор ничем не занят.".into();
    }
    if pid == 4 || name == "system" {
        return "Ядро Windows. Работает всегда, завершить нельзя.".into();
    }
    if matches!(name.as_str(), "registry" | "memory compression" | "secure system") {
        return "Служебный процесс ядра Windows, создаётся при загрузке.".into();
    }
    if let Some(svcs) = snap.services.get(&pid) {
        return match svcs.len() {
            1 => format!("Служба Windows «{}». Запущена диспетчером служб.", svcs[0].display),
            n => format!("Общий процесс для {n} служб Windows (список ниже). Запущен диспетчером служб."),
        };
    }
    let parent = snap.parent_of(&p.raw);
    let pname = parent.map(|x| x.raw.name.to_lowercase());
    match pname.as_deref() {
        Some("services.exe") => "Запущен диспетчером служб Windows.".into(),
        Some("smss.exe" | "wininit.exe") => "Системный процесс Windows, запускается при загрузке.".into(),
        Some("winlogon.exe" | "userinit.exe") => "Запускается Windows при входе пользователя в систему.".into(),
        Some("explorer.exe") => {
            "Запущен пользователем из Проводника: ярлык, меню «Пуск», панель задач или двойной щелчок по файлу.".into()
        }
        Some("svchost.exe") => {
            let par = parent.unwrap();
            let svcs = snap.services.get(&par.raw.pid);
            let has = |n: &str| svcs.is_some_and(|v| v.iter().any(|s| s.name.eq_ignore_ascii_case(n)));
            if has("Schedule") {
                "Запущен Планировщиком заданий Windows (по расписанию или по событию).".into()
            } else if has("DcomLaunch") {
                "Запущен Windows по запросу другой программы (COM/DCOM): так стартуют фоновые части приложений и системы."
                    .into()
            } else if let Some(v) = svcs.filter(|v| v.len() == 1) {
                format!("Запущен службой «{}».", v[0].display)
            } else {
                "Запущен системным процессом-хостом служб (svchost.exe).".into()
            }
        }
        Some(_) => {
            let par = parent.unwrap();
            let who = par
                .info
                .description()
                .map(|d| format!("{d} ({})", par.raw.name))
                .unwrap_or(par.raw.name.clone());
            format!("Запущен программой «{who}».")
        }
        None => match snap.exited_parent_of(&p.raw) {
            Some(ex) => format!("Запущен процессом «{}», который уже завершился.", ex.name),
            None => "Родительский процесс завершился ещё до запуска Radon, поэтому узнать его нельзя.".into(),
        },
    }
}

fn resources(ui: &mut egui::Ui, p: Option<&Proc>, det: Option<&ProcDetails>) {
    let Some(p) = p else {
        ui.label("Процесс уже завершился.");
        return;
    };
    let r = &p.raw;
    ui.label(RichText::new("Процессор и память").strong());
    egui::Grid::new("res_mem")
        .num_columns(2)
        .spacing([16.0, 4.0])
        .show(ui, |ui| {
            let mut row = |k: &str, v: String| {
                ui.label(RichText::new(k).weak());
                ui.label(v);
                ui.end_row();
            };
            row("ЦП", fmt::pct(p.cpu));
            row("Память (частный рабочий набор)", fmt::bytes(r.private_ws));
            row("Рабочий набор", fmt::bytes(r.ws));
            row("Пиковый рабочий набор", fmt::bytes(r.peak_ws));
            row("Выделено (commit)", fmt::bytes(r.private_bytes));
            row("Ошибки страниц", fmt::num(r.page_faults as u64));
            row("Потоки", r.threads.to_string());
            row("Дескрипторы", fmt::num(r.handles as u64));
            if let Some(d) = det {
                if let Some(g) = d.gdi_objects {
                    row("Объекты GDI", g.to_string());
                }
                if let Some(u) = d.user_objects {
                    row("Объекты USER", u.to_string());
                }
            }
        });
    ui.add_space(10.0);
    ui.label(RichText::new("Ввод-вывод (с момента запуска)").strong());
    egui::Grid::new("res_io")
        .num_columns(2)
        .spacing([16.0, 4.0])
        .show(ui, |ui| {
            let mut row = |k: &str, v: String| {
                ui.label(RichText::new(k).weak());
                ui.label(v);
                ui.end_row();
            };
            row("Сейчас (чтение + запись)", fmt::rate(p.io_rate));
            row(
                "Прочитано",
                format!("{} · {} операций", fmt::bytes(r.read_bytes), fmt::num(r.read_ops)),
            );
            row(
                "Записано",
                format!("{} · {} операций", fmt::bytes(r.write_bytes), fmt::num(r.write_ops)),
            );
            row(
                "Прочее (сеть, устройства)",
                format!("{} · {} операций", fmt::bytes(r.other_bytes), fmt::num(r.other_ops)),
            );
        });
}

fn modules(ui: &mut egui::Ui, det: Option<&ProcDetails>, loading: bool) {
    let Some(d) = det else {
        if loading {
            ui.spinner();
        }
        return;
    };
    let mods = match &d.modules {
        Ok(m) => m,
        Err(e) => {
            ui.label(RichText::new(format!("Список модулей недоступен: {e}")).weak());
            return;
        }
    };
    ui.label(RichText::new(format!("Загружено модулей (DLL): {}", mods.len())).weak());
    TableBuilder::new(ui)
        .id_salt("modules")
        .striped(true)
        .resizable(true)
        .auto_shrink(false)
        .column(Column::initial(150.0).clip(true))
        .column(Column::initial(140.0).clip(true))
        .column(Column::remainder().clip(true))
        .header(22.0, |mut h| {
            h.col(|ui| {
                ui.strong("Имя");
            });
            h.col(|ui| {
                ui.strong("Компания");
            });
            h.col(|ui| {
                ui.strong("Путь");
            });
        })
        .body(|body| {
            body.rows(22.0, mods.len(), |mut row| {
                let m = &mods[row.index()];
                row.col(|ui| {
                    ui.add(egui::Label::new(&m.name).truncate())
                        .on_hover_text(m.description.as_deref().unwrap_or(&m.name));
                });
                row.col(|ui| {
                    ui.add(egui::Label::new(m.company.as_deref().unwrap_or("—")).truncate());
                });
                row.col(|ui| {
                    ui.add(egui::Label::new(mono(&m.path)).truncate())
                        .on_hover_text(&m.path);
                });
            });
        });
}
