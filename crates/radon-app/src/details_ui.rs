//! Правая панель: подробности о выбранном процессе.

use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use radon_core::collector::{Proc, Snapshot};
use radon_core::details::ProcDetails;
use radon_core::fileinfo::SigStatus;

use crate::procs::{Act, Key, display_name};
use crate::{fmt, theme};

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
    acts: &mut Vec<Act>,
) {
    let p = snap.get(key.0).filter(|p| p.key() == key);
    ui.add_space(6.0);
    match p {
        Some(p) => {
            ui.heading(display_name(p));
            let sub = p.info.description().map(str::to_string).unwrap_or_default();
            ui.label(
                RichText::new(format!(
                    "PID {}{}{}",
                    p.raw.pid,
                    if sub.is_empty() { "" } else { " · " },
                    sub
                ))
                .weak(),
            );
        }
        None => {
            ui.heading("Процесс завершён");
            ui.label(RichText::new(format!("PID {} больше не существует", key.0)).weak());
        }
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(tab, Tab::General, "Общее");
        ui.selectable_value(tab, Tab::Origin, "Происхождение");
        ui.selectable_value(tab, Tab::Resources, "Ресурсы");
        ui.selectable_value(tab, Tab::Modules, "Модули");
        ui.selectable_value(tab, Tab::Network, "Сеть");
    });
    ui.separator();

    let det = det.filter(|d| (d.pid, d.create_time) == key);
    if *tab == Tab::Modules {
        modules(ui, det, loading);
        return;
    }
    if *tab == Tab::Network {
        crate::net_ui::show(ui, snap, p, hist, dns, acts);
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| match *tab {
            Tab::General => general(ui, p, det, loading, acts),
            Tab::Origin => match p {
                Some(p) => origin(ui, snap, p, acts),
                None => {
                    ui.label("Процесс уже завершился.");
                }
            },
            Tab::Resources => resources(ui, p, det),
            Tab::Network | Tab::Modules => {}
        });
}

fn field(ui: &mut egui::Ui, name: &str, value: impl Into<egui::WidgetText>) {
    ui.label(RichText::new(name).small().weak());
    ui.add(egui::Label::new(value).wrap());
    ui.add_space(6.0);
}

fn mono(s: &str) -> RichText {
    RichText::new(s).monospace()
}

fn general(ui: &mut egui::Ui, p: Option<&Proc>, det: Option<&ProcDetails>, loading: bool, acts: &mut Vec<Act>) {
    let info = p.map(|p| p.info.clone());
    let path = det
        .and_then(|d| d.path.clone())
        .or_else(|| info.as_ref().and_then(|i| i.path.clone()));

    match &path {
        Some(path) => {
            field(ui, "Путь к файлу", mono(path));
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("Открыть расположение").clicked() {
                    acts.push(Act::OpenLocation(path.clone()));
                }
                if ui.small_button("Свойства").clicked() {
                    acts.push(Act::Properties(path.clone()));
                }
                if ui.small_button("Копировать").clicked() {
                    acts.push(Act::Copy(path.clone()));
                }
            });
            ui.add_space(8.0);
        }
        None => field(
            ui,
            "Путь к файлу",
            RichText::new("Нет доступа — нужны права администратора").weak(),
        ),
    }

    let Some(d) = det else {
        if loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Загрузка подробностей…");
            });
        }
        return;
    };

    match &d.cmdline {
        Ok(c) if !c.is_empty() => {
            field(ui, "Командная строка (параметры запуска)", mono(c));
            if ui.small_button("Копировать командную строку").clicked() {
                acts.push(Act::Copy(c.clone()));
            }
            ui.add_space(8.0);
        }
        Ok(_) => field(ui, "Командная строка", RichText::new("пустая").weak()),
        Err(e) => field(
            ui,
            "Командная строка",
            RichText::new(format!("Нет доступа: {e}")).weak(),
        ),
    }
    match &d.cwd {
        Ok(c) if !c.is_empty() => field(ui, "Рабочая папка", mono(c)),
        Ok(_) => {}
        Err(e) => field(ui, "Рабочая папка", RichText::new(format!("Нет доступа: {e}")).weak()),
    }

    if let Some(v) = &d.version {
        if let Some(x) = &v.description {
            field(ui, "Описание", x.as_str());
        }
        if let Some(x) = &v.company {
            field(ui, "Компания", x.as_str());
        }
        if let Some(x) = &v.product {
            field(ui, "Продукт", x.as_str());
        }
        if let Some(x) = &v.version {
            field(ui, "Версия файла", x.as_str());
        }
    }

    if let Some(sig) = &d.signature {
        let kind = if sig.catalog {
            " (через каталог Windows)"
        } else {
            ""
        };
        let text = match &sig.status {
            SigStatus::Valid => RichText::new(format!(
                "✔ Подписан: {}{kind}",
                sig.signer.as_deref().unwrap_or("неизвестно кем")
            ))
            .color(theme::ok(ui)),
            SigStatus::Unsigned => RichText::new("Не подписан").color(theme::warn(ui)),
            SigStatus::Invalid(e) => RichText::new(format!("⚠ Подпись недействительна: {e}")).color(theme::bad(ui)),
            SigStatus::NoAccess => RichText::new("Файл не удалось открыть для проверки").weak(),
        };
        field(ui, "Цифровая подпись", text);
    }

    if let Some(i) = &info {
        field(
            ui,
            "Пользователь",
            i.user_full.as_deref().or(i.user.as_deref()).unwrap_or("—"),
        );
        let elev = match i.elevated {
            Some(true) => "да",
            Some(false) => "нет",
            None => "—",
        };
        field(ui, "Права администратора (повышен)", elev);
        field(ui, "Уровень целостности", i.integrity.unwrap_or("—"));
        field(
            ui,
            "Разрядность",
            match i.is_32bit {
                Some(true) => "32 бит",
                Some(false) => "64 бит",
                None => "—",
            },
        );
    }
    if let Some(p) = p {
        let now = radon_core::util::now_filetime();
        let ago = ((now - p.raw.create_time).max(0) / 10_000_000) as u64;
        field(
            ui,
            "Запущен",
            format!(
                "{} (работает {})",
                radon_core::util::format_local_time(p.raw.create_time),
                fmt::duration(ago)
            ),
        );
        field(ui, "Сеанс", p.raw.session.to_string());
    }
    if let Some(pc) = d.priority_class {
        field(ui, "Приоритет", radon_core::actions::priority_name(pc));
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
        for s in svcs {
            ui.horizontal_wrapped(|ui| {
                ui.label(&s.display);
                ui.label(RichText::new(&s.name).weak().monospace());
            });
        }
        ui.add_space(10.0);
    }

    ui.label(RichText::new("Цепочка запуска (снизу вверх)").small().weak());
    let mut cur = p.raw.clone();
    let mut depth = 0;
    ui.label(format!("● {} (PID {})", display_name(p), p.raw.pid));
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
