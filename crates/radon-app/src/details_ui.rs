//! Right panel: details of the selected process.

use crate::i18n::l;
use crate::lf;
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
    // Header: 24 px icon, bold name, PID and state in monospace.
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.spacing_mut().item_spacing.x = 9.0;
        icons.show_sized(ui, p.and_then(|p| p.info.path.as_deref()), crate::icons_ui::LARGE);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (name, sub) = match p {
                Some(p) => {
                    let state = if p.raw.suspended {
                        l("Suspended", "Приостановлен")
                    } else {
                        l("Running", "Выполняется")
                    };
                    (display_name(p).to_string(), format!("PID {} · {state}", p.raw.pid))
                }
                None => (
                    l("Process has exited", "Процесс завершён").to_string(),
                    lf!("PID {} no longer exists", "PID {} больше не существует", key.0),
                ),
            };
            ui.add(egui::Label::new(RichText::new(name).font(theme::semibold(13.5)).color(t.text)).truncate());
            ui.label(RichText::new(sub).font(theme::mono(theme::size::SMALL)).color(t.weak));
        });
    });
    if let Some(p) = p {
        ui.add_space(8.0);
        actions_bar(ui, p, acts);
    }
    ui.add_space(8.0);
    widgets::tabs(
        ui,
        tab,
        &[
            (Tab::General, l("General", "Общее")),
            (Tab::Origin, l("Origin", "Происхождение")),
            (Tab::Resources, l("Resources", "Ресурсы")),
            (Tab::Modules, l("Modules", "Модули")),
            (Tab::Network, l("Network", "Сеть")),
        ],
    );

    let det = det.filter(|d| (d.pid, d.create_time) == key);
    if *tab == Tab::Modules {
        modules(ui, det, loading);
        return;
    }
    if *tab == Tab::Network {
        egui::Frame::new().inner_margin(egui::Margin::same(10)).show(ui, |ui| {
            crate::net_ui::show(ui, snap, p, hist, dns, acts);
        });
        return;
    }
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        egui::Frame::new().inner_margin(egui::Margin::same(10)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            match *tab {
                Tab::General => general(ui, p, det, loading, acts),
                Tab::Origin => match p {
                    Some(p) => origin(ui, snap, p, acts),
                    None => {
                        ui.label(l("The process has already exited.", "Процесс уже завершился."));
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
            widgets::mono_box(ui, l("Path", "Путь"), path);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::tool_button(ui, None, Some(l("Open folder", "Открыть папку")), false, false).clicked()
                {
                    acts.push(Act::OpenLocation(path.clone()));
                }
                if widgets::tool_button(ui, None, Some(l("Properties", "Свойства")), false, false).clicked() {
                    acts.push(Act::Properties(path.clone()));
                }
                if widgets::tool_button(ui, None, Some(l("Copy", "Копировать")), false, false).clicked() {
                    acts.push(Act::Copy(path.clone()));
                }
            });
        }
        None => field(
            ui,
            l("Path", "Путь"),
            RichText::new(l(
                "No access: administrator rights required",
                "Нет доступа — нужны права администратора",
            ))
            .color(t.weak),
        ),
    }

    let Some(d) = det else {
        if loading {
            widgets::loading(ui);
        }
        return;
    };

    match &d.cmdline {
        Ok(c) if !c.is_empty() => {
            let r = widgets::mono_box(ui, l("Command line", "Командная строка"), c);
            r.context_menu(|ui| {
                if ui
                    .button(l("Copy command line", "Копировать командную строку"))
                    .clicked()
                {
                    acts.push(Act::Copy(c.clone()));
                    ui.close();
                }
            });
        }
        Ok(_) => field(
            ui,
            l("Command line", "Командная строка"),
            RichText::new(l("empty", "пустая")).color(t.weak),
        ),
        Err(e) => field(
            ui,
            l("Command line", "Командная строка"),
            RichText::new(lf!("No access: {}", "Нет доступа: {}", crate::i18n::core(e))).color(t.weak),
        ),
    }
    match &d.cwd {
        Ok(c) if !c.is_empty() => {
            widgets::mono_box(ui, l("Working folder", "Рабочая папка"), c);
        }
        Ok(_) => {}
        Err(e) => field(
            ui,
            l("Working folder", "Рабочая папка"),
            RichText::new(lf!("No access: {}", "Нет доступа: {}", crate::i18n::core(e))).color(t.weak),
        ),
    }

    ui.add_space(2.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    widgets::kv_top(ui);
    let v = d.version.as_deref();
    let dash = || "—".to_string();
    widgets::kv_row(
        ui,
        l("Description", "Описание"),
        v.and_then(|v| v.description.clone()).unwrap_or_else(dash),
    );
    widgets::kv_row(
        ui,
        l("Company", "Компания"),
        v.and_then(|v| v.company.clone()).unwrap_or_else(dash),
    );
    widgets::kv_row(
        ui,
        l("Version", "Версия"),
        v.and_then(|v| v.version.clone()).unwrap_or_else(dash),
    );
    if let Some(sig) = &d.signature {
        let kind = if sig.catalog {
            l(" (Windows catalog)", " (каталог Windows)")
        } else {
            ""
        };
        let text = match &sig.status {
            SigStatus::Valid => RichText::new(lf!(
                "Signed: {}{kind}",
                "Подписан: {}{kind}",
                sig.signer.as_deref().unwrap_or(l("unknown signer", "неизвестно кем"))
            ))
            .color(t.text),
            SigStatus::Unsigned => RichText::new(l("Not signed", "Не подписан")).color(t.amber),
            SigStatus::Invalid(e) => {
                RichText::new(lf!("Invalid signature: {e}", "Подпись недействительна: {e}")).color(t.red)
            }
            SigStatus::NoAccess => RichText::new(l("Could not open the file", "Файл не удалось открыть")).color(t.weak),
        };
        widgets::kv_row(ui, l("Digital signature", "Цифровая подпись"), text);
    }
    if let Some(i) = &info {
        widgets::kv_row(
            ui,
            l("User", "Пользователь"),
            i.user_full.clone().or(i.user.clone()).unwrap_or_else(dash),
        );
        let elev = match i.elevated {
            Some(true) => l("Yes", "Да"),
            Some(false) => l("No", "Нет"),
            None => "—",
        };
        widgets::kv_row(ui, l("Elevated", "Повышенные права"), elev);
        widgets::kv_row(
            ui,
            l("Integrity", "Целостность"),
            i.integrity.map_or("—".to_string(), crate::i18n::core),
        );
        let bits = match i.is_32bit {
            Some(true) => l("32-bit", "32 бита"),
            Some(false) => l("64-bit", "64 бита"),
            None => "—",
        };
        widgets::kv_row(ui, l("Architecture", "Разрядность"), bits);
    }
    if let Some(p) = p {
        let now = radon_core::util::now_filetime();
        let ago = ((now - p.raw.create_time).max(0) / 10_000_000) as u64;
        widgets::kv_row(ui, l("Started", "Время запуска"), fmt::datetime(p.raw.create_time));
        widgets::kv_row(ui, l("Running for", "Работает"), fmt::duration(ago));
        widgets::kv_row(ui, l("Session", "Сеанс"), p.raw.session.to_string());
    }
    if let Some(pc) = d.priority_class {
        widgets::kv_row(
            ui,
            l("Priority", "Приоритет"),
            crate::i18n::core(radon_core::actions::priority_name(pc)),
        );
    }
    widgets::kv_bottom(ui);
}

/// The "who started whom" chain and a plain-language explanation.
fn origin(ui: &mut egui::Ui, snap: &Snapshot, p: &Proc, acts: &mut Vec<Act>) {
    ui.label(
        RichText::new(origin_summary(snap, p))
            .font(crate::theme::semibold(13.0))
            .color(crate::theme::t(ui).text),
    );
    ui.add_space(10.0);

    if let Some(svcs) = snap.services.get(&p.raw.pid) {
        ui.label(
            RichText::new(lf!(
                "Services in this process ({})",
                "Службы в этом процессе ({})",
                svcs.len()
            ))
            .small()
            .weak(),
        );
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            widgets::kv_top(ui);
            for s in svcs {
                widgets::kv_row(ui, &s.name, s.display.as_str());
            }
            widgets::kv_bottom(ui);
        });
    }

    ui.add_space(4.0);
    ui.label(
        RichText::new(l("Launch chain (bottom to top)", "Цепочка запуска (снизу вверх)"))
            .small()
            .weak(),
    );
    ui.spacing_mut().item_spacing.y = 4.0;
    let mut cur = p.raw.clone();
    let mut depth = 0;
    ui.label(format!("• {} (PID {})", display_name(p), p.raw.pid));
    while depth < 24 {
        depth += 1;
        if let Some(par) = snap.parent_of(&cur) {
            let text = format!("↑ {} (PID {})", display_name(par), par.raw.pid);
            if ui
                .link(text)
                .on_hover_text(l("Show this process", "Показать этот процесс"))
                .clicked()
            {
                acts.push(Act::Select(par.key()));
            }
            cur = par.raw.clone();
        } else if let Some(ex) = snap.exited_parent_of(&cur) {
            ui.label(
                RichText::new(lf!(
                    "↑ {} (PID {}): already exited",
                    "↑ {} (PID {}) — уже завершён",
                    ex.name,
                    ex.pid
                ))
                .weak(),
            );
            let mut next = cur.clone();
            next.pid = ex.pid;
            next.ppid = ex.ppid;
            next.create_time = ex.create_time;
            cur = next;
        } else {
            if cur.ppid != 0 && cur.pid > 4 {
                ui.label(
                    RichText::new(lf!(
                        "↑ PID {}: exited before Radon started",
                        "↑ PID {} — завершился до запуска Radon",
                        cur.ppid
                    ))
                    .weak(),
                );
            }
            break;
        }
    }
}

pub fn origin_summary(snap: &Snapshot, p: &Proc) -> String {
    let pid = p.raw.pid;
    let name = p.raw.name.to_lowercase();
    if pid == 0 {
        return l(
            "Not a real program: this is how Windows shows the time the CPU is doing nothing.",
            "Не настоящая программа: так Windows показывает время, когда процессор ничем не занят.",
        )
        .into();
    }
    if pid == 4 || name == "system" {
        return l(
            "The Windows kernel. Always running; it can't be ended.",
            "Ядро Windows. Работает всегда, завершить нельзя.",
        )
        .into();
    }
    if matches!(name.as_str(), "registry" | "memory compression" | "secure system") {
        return l(
            "A Windows kernel helper process, created at boot.",
            "Служебный процесс ядра Windows, создаётся при загрузке.",
        )
        .into();
    }
    if let Some(svcs) = snap.services.get(&pid) {
        return match svcs.len() {
            1 => lf!(
                "Windows service “{}”. Started by the Service Control Manager.",
                "Служба Windows «{}». Запущена диспетчером служб.",
                svcs[0].display
            ),
            n => lf!(
                "Shared host for {n} Windows services (listed below). Started by the Service Control Manager.",
                "Общий процесс для {n} служб Windows (список ниже). Запущен диспетчером служб."
            ),
        };
    }
    let parent = snap.parent_of(&p.raw);
    let pname = parent.map(|x| x.raw.name.to_lowercase());
    match pname.as_deref() {
        Some("services.exe") => l(
            "Started by the Windows Service Control Manager.",
            "Запущен диспетчером служб Windows.",
        )
        .into(),
        Some("smss.exe" | "wininit.exe") => l(
            "A Windows system process, started at boot.",
            "Системный процесс Windows, запускается при загрузке.",
        )
        .into(),
        Some("winlogon.exe" | "userinit.exe") => l(
            "Started by Windows when a user signs in.",
            "Запускается Windows при входе пользователя в систему.",
        )
        .into(),
        Some("explorer.exe") => l(
            "Started by the user from Explorer: a shortcut, the Start menu, the taskbar or a double-click on a file.",
            "Запущен пользователем из Проводника: ярлык, меню «Пуск», панель задач или двойной щелчок по файлу.",
        )
        .into(),
        Some("svchost.exe") => {
            let par = parent.unwrap();
            let svcs = snap.services.get(&par.raw.pid);
            let has = |n: &str| svcs.is_some_and(|v| v.iter().any(|s| s.name.eq_ignore_ascii_case(n)));
            if has("Schedule") {
                l(
                    "Started by Windows Task Scheduler (on a schedule or an event).",
                    "Запущен Планировщиком заданий Windows (по расписанию или по событию).",
                )
                .into()
            } else if has("DcomLaunch") {
                l("Started by Windows at another program's request (COM/DCOM): this is how background parts of apps and the system start.", "Запущен Windows по запросу другой программы (COM/DCOM): так стартуют фоновые части приложений и системы.")
                    .into()
            } else if let Some(v) = svcs.filter(|v| v.len() == 1) {
                lf!("Started by the “{}” service.", "Запущен службой «{}».", v[0].display)
            } else {
                l(
                    "Started by a Windows service host process (svchost.exe).",
                    "Запущен системным процессом-хостом служб (svchost.exe).",
                )
                .into()
            }
        }
        Some(_) => {
            let par = parent.unwrap();
            let who = par
                .info
                .description()
                .map(|d| format!("{d} ({})", par.raw.name))
                .unwrap_or(par.raw.name.clone());
            lf!("Started by “{who}”.", "Запущен программой «{who}».")
        }
        None => match snap.exited_parent_of(&p.raw) {
            Some(ex) => lf!(
                "Started by “{}”, which has already exited.",
                "Запущен процессом «{}», который уже завершился.",
                ex.name
            ),
            None => l(
                "The parent process exited before Radon started, so it can't be identified.",
                "Родительский процесс завершился ещё до запуска Radon, поэтому узнать его нельзя.",
            )
            .into(),
        },
    }
}

fn resources(ui: &mut egui::Ui, p: Option<&Proc>, det: Option<&ProcDetails>) {
    let Some(p) = p else {
        ui.label(l("The process has already exited.", "Процесс уже завершился."));
        return;
    };
    let r = &p.raw;
    ui.label(
        RichText::new(l("CPU and memory", "Процессор и память"))
            .font(crate::theme::semibold(13.0))
            .color(crate::theme::t(ui).text),
    );
    egui::Grid::new("res_mem")
        .num_columns(2)
        .spacing([16.0, 4.0])
        .show(ui, |ui| {
            let mut row = |k: &str, v: String| {
                ui.label(RichText::new(k).weak());
                ui.label(v);
                ui.end_row();
            };
            row(
                l("CPU", "ЦП"),
                if p.cpu_delta.is_some() {
                    fmt::pct(p.cpu)
                } else {
                    format!("— {}", widgets::waiting_for_sample())
                },
            );
            row(
                l("Memory (private working set)", "Память (частный рабочий набор)"),
                fmt::bytes(r.private_ws),
            );
            row(l("Working set", "Рабочий набор"), fmt::bytes(r.ws));
            row(l("Peak working set", "Пиковый рабочий набор"), fmt::bytes(r.peak_ws));
            row(l("Commit size", "Выделено (commit)"), fmt::bytes(r.private_bytes));
            row(l("Page faults", "Ошибки страниц"), fmt::num(r.page_faults as u64));
            row(l("Threads", "Потоки"), r.threads.to_string());
            row(l("Handles", "Дескрипторы"), fmt::num(r.handles as u64));
            if let Some(d) = det {
                if let Some(g) = d.gdi_objects {
                    row(l("GDI objects", "Объекты GDI"), g.to_string());
                }
                if let Some(u) = d.user_objects {
                    row(l("USER objects", "Объекты USER"), u.to_string());
                }
            }
        });
    ui.add_space(10.0);
    ui.label(
        RichText::new(l("I/O (since start)", "Ввод-вывод (с момента запуска)"))
            .font(crate::theme::semibold(13.0))
            .color(crate::theme::t(ui).text),
    );
    egui::Grid::new("res_io")
        .num_columns(2)
        .spacing([16.0, 4.0])
        .show(ui, |ui| {
            let mut row = |k: &str, v: String| {
                ui.label(RichText::new(k).weak());
                ui.label(v);
                ui.end_row();
            };
            row(
                l("Now (read + write)", "Сейчас (чтение + запись)"),
                if p.cpu_delta.is_some() {
                    fmt::rate(p.io_rate)
                } else {
                    format!("— {}", widgets::waiting_for_sample())
                },
            );
            row(
                l("Read", "Прочитано"),
                lf!(
                    "{} · {} operations",
                    "{} · {} операций",
                    fmt::bytes(r.read_bytes),
                    fmt::num(r.read_ops)
                ),
            );
            row(
                l("Written", "Записано"),
                lf!(
                    "{} · {} operations",
                    "{} · {} операций",
                    fmt::bytes(r.write_bytes),
                    fmt::num(r.write_ops)
                ),
            );
            row(
                l("Other (network, devices)", "Прочее (сеть, устройства)"),
                lf!(
                    "{} · {} operations",
                    "{} · {} операций",
                    fmt::bytes(r.other_bytes),
                    fmt::num(r.other_ops)
                ),
            );
        });
}

fn modules(ui: &mut egui::Ui, det: Option<&ProcDetails>, loading: bool) {
    // The same 12 px margins as the other tabs.
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 12,
            right: 12,
            top: 10,
            bottom: 0,
        })
        .show(ui, |ui| modules_inner(ui, det, loading));
}

fn modules_inner(ui: &mut egui::Ui, det: Option<&ProcDetails>, loading: bool) {
    let Some(d) = det else {
        if loading {
            widgets::loading(ui);
        }
        return;
    };
    let mods = match &d.modules {
        Ok(m) => m,
        Err(e) => {
            ui.label(
                RichText::new(lf!(
                    "Modules unavailable: {}",
                    "Список модулей недоступен: {}",
                    crate::i18n::core(e)
                ))
                .weak(),
            );
            return;
        }
    };
    ui.label(
        RichText::new(lf!(
            "Loaded modules (DLL): {}",
            "Загружено модулей (DLL): {}",
            mods.len()
        ))
        .weak(),
    );
    crate::widgets::quiet_resize_lines(ui);
    TableBuilder::new(ui)
        .id_salt("modules")
        .striped(false)
        .resizable(true)
        .auto_shrink(false)
        .column(Column::initial(150.0).clip(true))
        .column(Column::initial(140.0).clip(true))
        .column(Column::remainder().clip(true))
        .header(22.0, |mut h| {
            h.col(|ui| {
                ui.strong(l("Name", "Имя"));
            });
            h.col(|ui| {
                ui.strong(l("Company", "Компания"));
            });
            h.col(|ui| {
                ui.strong(l("Path", "Путь"));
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

/// The process's main actions under the header: end, end tree, suspend, priority, then
/// file actions. Icon buttons with hints, so they fit a narrow panel.
fn actions_bar(ui: &mut egui::Ui, p: &Proc, acts: &mut Vec<Act>) {
    use crate::glyphs::Glyph;
    let key = p.key();
    let path = p.info.path.clone();
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.spacing_mut().item_spacing.x = 4.0;
        if widgets::tool_button(ui, Some(Glyph::Close), Some(l("End", "Завершить")), false, false)
            .on_hover_text(l("End process (Del)", "Завершить процесс (Del)"))
            .clicked()
        {
            acts.push(Act::Kill(key));
        }
        if widgets::tool_button(ui, Some(Glyph::CloseTree), None, false, false)
            .on_hover_text(l("End process tree", "Завершить дерево процессов"))
            .clicked()
        {
            acts.push(Act::KillTree(key));
        }
        let susp = p.raw.suspended;
        let (g, hint) = if susp {
            (Glyph::Play, l("Resume", "Возобновить"))
        } else {
            (Glyph::Pause, l("Suspend", "Приостановить"))
        };
        if widgets::tool_button(ui, Some(g), None, susp, false)
            .on_hover_text(hint)
            .clicked()
        {
            acts.push(Act::Suspend(key, susp));
        }
        let pr =
            widgets::tool_button(ui, Some(Glyph::Startup), None, false, true).on_hover_text(l("Priority", "Приоритет"));
        egui::Popup::menu(&pr).show(|ui| {
            widgets::menu_begin(ui);
            ui.set_min_width(180.0);
            let cur = crate::procs::priority_from_base(p.raw.base_priority);
            for &(class, name) in radon_core::actions::PRIORITIES {
                if widgets::menu_check(ui, cur == Some(class), &crate::i18n::core(name), class == 0x100).clicked() {
                    acts.push(Act::Priority(key, class));
                    ui.close();
                }
            }
        });
        ui.add_space(8.0);
        let has = path.is_some();
        let file = |ui: &mut egui::Ui, g: Glyph, hint: &str| {
            ui.add_enabled_ui(has, |ui| {
                widgets::tool_button(ui, Some(g), None, false, false).on_hover_text(hint)
            })
            .inner
            .clicked()
        };
        if file(ui, Glyph::Folder, l("Open file location", "Открыть расположение файла")) {
            acts.push(Act::OpenLocation(path.clone().unwrap()));
        }
        if file(ui, Glyph::Info, l("File properties", "Свойства файла")) {
            acts.push(Act::Properties(path.clone().unwrap()));
        }
        if file(ui, Glyph::Copy, l("Copy path", "Копировать путь")) {
            acts.push(Act::Copy(path.clone().unwrap()));
        }
        if widgets::tool_button(ui, Some(Glyph::Web), None, false, false)
            .on_hover_text(l("Search online", "Найти в интернете"))
            .clicked()
        {
            acts.push(Act::Search(p.raw.name.clone()));
        }
    });
}
