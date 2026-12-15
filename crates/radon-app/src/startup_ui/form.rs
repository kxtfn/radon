//! Свой элемент автозагрузки (ТЗ 5.4.1): форма «Добавить» и список созданных Radon
//! элементов в `%APPDATA%\Radon\startup.json`.

use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};
use radon_core::startup::{self, Kind, Launch};
use serde::{Deserialize, Serialize};

use crate::i18n::l;
use crate::lf;
use crate::{theme, widgets};

// ─────────────────────────── Свои записи ───────────────────────────

/// Куда записан элемент.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// HKCU\…\Run
    #[default]
    UserRun,
    /// HKLM\…\Run
    MachineRun,
    /// Задача Планировщика «При входе»
    Task,
}

impl When {
    pub fn kind(self) -> Kind {
        match self {
            When::UserRun => Kind::Run {
                machine: false,
                once: false,
                wow: false,
            },
            When::MachineRun => Kind::Run {
                machine: true,
                once: false,
                wow: false,
            },
            When::Task => Kind::Task,
        }
    }
    pub fn needs_admin(self) -> bool {
        self != When::UserRun
    }
}

/// Элемент, созданный Radon: где он лежит и из чего собран (для изменения).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Own {
    pub when: When,
    /// Имя значения Run или путь задачи (`\Имя`)
    pub id: String,
    pub name: String,
    pub file: String,
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub workdir: String,
    #[serde(default)]
    pub delay: u32,
    #[serde(default)]
    pub highest: bool,
}

impl Own {
    pub fn matches(&self, kind: Kind, id: &str) -> bool {
        self.when.kind() == kind && self.id.eq_ignore_ascii_case(id)
    }
}

#[derive(Serialize, Deserialize, Default)]
struct StoreFile {
    entries: Vec<Own>,
}

fn store_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Radon").join("startup.json"))
}

pub fn load_own() -> Vec<Own> {
    store_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<StoreFile>(&s).ok())
        .map(|f| f.entries)
        .unwrap_or_default()
}

pub fn save_own(entries: &[Own]) -> Result<(), String> {
    let p = store_path().ok_or("APPDATA is not set")?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let f = StoreFile {
        entries: entries.to_vec(),
    };
    let s = serde_json::to_string_pretty(&f).map_err(|e| e.to_string())?;
    std::fs::write(p, s).map_err(|e| e.to_string())
}

// ───────────────────────────── Форма ─────────────────────────────

/// Что форма просит сделать.
pub enum FormAct {
    None,
    Cancel,
    TestRun(Plan),
    Save(Plan, Option<Own>),
}

/// Готовый к записи элемент.
#[derive(Clone, Debug)]
pub struct Plan {
    pub own: Own,
    pub launch: Launch,
    /// Рабочая папка (для задачи и пробного запуска)
    pub workdir: String,
}

pub struct Form {
    pub file: String,
    pub args: String,
    pub workdir: String,
    pub name: String,
    pub when: When,
    pub delay: u32,
    pub highest: bool,
    /// Изменяемый элемент (None — новый)
    pub editing: Option<Own>,
    /// Цель ярлыка: для какого файла, (программа, параметры)
    lnk: Option<(String, Option<(String, String)>)>,
    pub error: Option<String>,
}

impl Form {
    pub fn new() -> Self {
        Self {
            file: String::new(),
            args: String::new(),
            workdir: String::new(),
            name: String::new(),
            when: When::UserRun,
            delay: 0,
            highest: false,
            editing: None,
            lnk: None,
            error: None,
        }
    }

    pub fn edit(o: &Own) -> Self {
        Self {
            file: o.file.clone(),
            args: o.args.clone(),
            workdir: o.workdir.clone(),
            name: o.name.clone(),
            when: o.when,
            delay: o.delay,
            highest: o.highest,
            editing: Some(o.clone()),
            lnk: None,
            error: None,
        }
    }

    fn file_clean(&self) -> String {
        self.file.trim().trim_matches('"').replace('/', "\\")
    }

    fn default_name(&self) -> String {
        Path::new(&self.file_clean())
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    fn default_workdir(&self) -> String {
        Path::new(&self.file_clean())
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    fn eff_name(&self) -> String {
        let n = self.name.trim();
        if n.is_empty() {
            self.default_name()
        } else {
            n.to_string()
        }
    }

    fn eff_workdir(&self) -> String {
        let w = self.workdir.trim().trim_matches('"');
        if w.is_empty() {
            self.default_workdir()
        } else {
            w.to_string()
        }
    }

    /// Цель ярлыка (разбирается один раз на файл, в отдельном потоке с COM).
    fn shortcut_target(&mut self) -> Option<(String, String)> {
        let f = self.file_clean();
        if !f.to_lowercase().ends_with(".lnk") {
            return None;
        }
        if self.lnk.as_ref().is_none_or(|(p, _)| *p != f) {
            let p = f.clone();
            let t = startup::with_com(move || startup::resolve_shortcut(&p))
                .filter(|(t, _, _)| !t.is_empty())
                .map(|(t, a, _)| (t, a));
            self.lnk = Some((f, t));
        }
        self.lnk.as_ref().and_then(|(_, t)| t.clone())
    }

    /// Итоговая команда или текст ошибки.
    fn plan(&mut self) -> Result<Plan, String> {
        let file = self.file_clean();
        if file.is_empty() {
            return Err(l("Choose a file to start.", "Выберите файл для запуска.").into());
        }
        if !Path::new(&file).is_file() {
            return Err(l("The file was not found.", "Файл не найден.").into());
        }
        let name = self.eff_name();
        if name.is_empty() {
            return Err(l("Enter a name.", "Введите название.").into());
        }
        if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
            return Err(l(
                "The name cannot contain \\ / : * ? \" < > |",
                "В названии нельзя использовать \\ / : * ? \" < > |",
            )
            .into());
        }
        let (target, args) = match self.shortcut_target() {
            Some((t, a)) => {
                let a = format!("{a} {}", self.args.trim()).trim().to_string();
                (t, a)
            }
            None if file.to_lowercase().ends_with(".lnk") => {
                return Err(l(
                    "This shortcut has no program path (for example, an installer shortcut). Choose the program itself.",
                    "У ярлыка нет пути к программе (например, ярлык установщика). Выберите саму программу.",
                )
                .into());
            }
            None => (file.clone(), self.args.trim().to_string()),
        };
        let launch = startup::build_command(&target, &args);
        let id = match self.when {
            When::Task => format!("\\{name}"),
            _ => name.clone(),
        };
        Ok(Plan {
            own: Own {
                when: self.when,
                id,
                name,
                file,
                args: self.args.trim().to_string(),
                workdir: self.workdir.trim().to_string(),
                delay: if self.when == When::Task { self.delay } else { 0 },
                highest: self.when == When::Task && self.highest,
            },
            launch,
            workdir: self.eff_workdir(),
        })
    }

    /// «Сохранить» без нажатия (отладочный режим снимка).
    pub fn save_act(&mut self) -> FormAct {
        match self.plan() {
            Ok(p) => FormAct::Save(p, self.editing.clone()),
            Err(e) => {
                self.error = Some(e);
                FormAct::None
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, elevated: bool, busy: bool) -> FormAct {
        let t = theme::t(ui);
        let mut act = FormAct::None;
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new(if self.editing.is_some() {
                    l("Edit startup entry", "Изменить элемент автозагрузки")
                } else {
                    l("Add to startup", "Добавить в автозагрузку")
                })
                .font(theme::semibold(15.0))
                .color(t.text),
            );
        });
        ui.add_space(6.0);
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                let full = ui.available_width();

                label(ui, l("File", "Файл"));
                ui.horizontal(|ui| {
                    let browse_w = 84.0;
                    ui.add(
                        egui::TextEdit::singleline(&mut self.file)
                            .desired_width(full - browse_w - 6.0)
                            .hint_text(r"C:\Program Files\…\program.exe"),
                    );
                    if widgets::tool_button(ui, None, Some(l("Browse…", "Обзор…")), false, false).clicked()
                        && let Some(p) = startup::pick_file(
                            l("Choose a program to start", "Выберите программу для запуска"),
                            l("Programs and scripts", "Программы и скрипты"),
                        )
                    {
                        self.file = p;
                    }
                });

                label(ui, l("Arguments", "Параметры запуска"));
                ui.add(egui::TextEdit::singleline(&mut self.args).desired_width(full));

                label(ui, l("Working folder", "Рабочая папка"));
                let wd_hint = self.default_workdir();
                ui.add(
                    egui::TextEdit::singleline(&mut self.workdir)
                        .desired_width(full)
                        .hint_text(wd_hint),
                );

                label(ui, l("Name", "Название"));
                let name_hint = self.default_name();
                ui.add(
                    egui::TextEdit::singleline(&mut self.name)
                        .desired_width(full)
                        .hint_text(name_hint),
                );

                label(ui, l("When to start", "Когда запускать"));
                ui.radio_value(&mut self.when, When::UserRun, l("At my sign-in", "При моём входе в систему"));
                let admin_hint = l("Needs administrator rights", "Нужны права администратора");
                ui.add_enabled_ui(elevated, |ui| {
                    ui.radio_value(&mut self.when, When::MachineRun, l("For all users", "Для всех пользователей"))
                        .on_disabled_hover_text(admin_hint);
                    ui.radio_value(
                        &mut self.when,
                        When::Task,
                        l(
                            "With a delay or with highest privileges (scheduled task)",
                            "С задержкой или с правами администратора (задача Планировщика)",
                        ),
                    )
                    .on_disabled_hover_text(admin_hint);
                });
                if !elevated {
                    ui.label(
                        RichText::new(l(
                            "Options for all users and tasks need administrator rights: restart Radon as administrator.",
                            "Для всех пользователей и задачи нужны права администратора: перезапустите Radon от администратора.",
                        ))
                        .size(12.0)
                        .color(t.weak),
                    );
                }
                if self.when == When::Task {
                    ui.horizontal(|ui| {
                        ui.add_space(22.0);
                        ui.label(l("Delay", "Задержка"));
                        ui.add(egui::DragValue::new(&mut self.delay).range(0..=3600).speed(1.0));
                        ui.label(l("s after sign-in", "с после входа"));
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(22.0);
                        ui.checkbox(
                            &mut self.highest,
                            l(
                                "Run with highest privileges (no UAC prompt)",
                                "С правами администратора (без окна UAC)",
                            ),
                        );
                    });
                } else {
                    ui.label(
                        RichText::new(l(
                            "Windows starts registry entries without a working folder of their choice; it is used for tasks and the test run.",
                            "Элементы в реестре Windows запускает без выбора рабочей папки; она используется для задачи и пробного запуска.",
                        ))
                        .size(12.0)
                        .color(t.weak),
                    );
                }

                ui.add_space(4.0);
                let plan = self.plan();
                match &plan {
                    Ok(p) => {
                        widgets::mono_box(
                            ui,
                            l("Command Windows will run", "Команда, которую выполнит Windows"),
                            &p.launch.command,
                        );
                        let place = match p.own.when {
                            When::UserRun => format!(r"HKEY_CURRENT_USER\{}  →  {}", startup::RUN, p.own.id),
                            When::MachineRun => format!(r"HKEY_LOCAL_MACHINE\{}  →  {}", startup::RUN, p.own.id),
                            When::Task => lf!(
                                "Task Scheduler: {}  (working folder {})",
                                "Планировщик заданий: {}  (рабочая папка {})",
                                p.own.id,
                                p.workdir
                            ),
                        };
                        widgets::field(ui, l("Will be written to", "Куда будет записано"), RichText::new(place).monospace());
                    }
                    Err(e) => {
                        ui.label(RichText::new(e).color(t.weak));
                    }
                }
                if let Some(e) = &self.error {
                    ui.label(RichText::new(e).color(t.red));
                }

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let ok = plan.is_ok() && !busy;
                    let save = ui
                        .add_enabled_ui(ok && (elevated || !self.when.needs_admin()), |ui| {
                            widgets::tool_button(ui, None, Some(l("Save", "Сохранить")), true, false)
                        })
                        .inner;
                    if save.clicked()
                        && let Ok(p) = &plan
                    {
                        act = FormAct::Save(p.clone(), self.editing.clone());
                    }
                    let test = ui
                        .add_enabled_ui(ok, |ui| {
                            widgets::tool_button(ui, None, Some(l("Test run", "Проверить запуск")), false, false)
                        })
                        .inner
                        .on_hover_text(l("Start it once now", "Запустить один раз прямо сейчас"));
                    if test.clicked()
                        && let Ok(p) = &plan
                    {
                        act = FormAct::TestRun(p.clone());
                    }
                    if widgets::tool_button(ui, None, Some(l("Cancel", "Отмена")), false, false).clicked() {
                        act = FormAct::Cancel;
                    }
                    if busy {
                        ui.spinner();
                    }
                });
            });
        });
        act
    }
}

fn label(ui: &mut egui::Ui, s: &str) {
    let t = theme::t(ui);
    ui.add_space(2.0);
    ui.label(RichText::new(s).size(12.0).color(t.weak));
    ui.add_space(-5.0);
}
