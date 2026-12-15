//! Our own startup entry (spec 5.4.1): the Add form and the list of entries created by Radon
//! in `%APPDATA%\Radon\startup.json`.

use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};
use radon_core::startup::{self, Kind, Launch};
use serde::{Deserialize, Serialize};

use crate::apps_ui::{caption, details_header};
use crate::i18n::l;
use crate::icons_ui::Icons;
use crate::lf;
use crate::theme::{self, size};
use crate::widgets;

// ─────────────────────────── Our own entries ───────────────────────────

/// Where the item is written.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// HKCU\…\Run
    #[default]
    UserRun,
    /// HKLM\…\Run
    MachineRun,
    /// A Task Scheduler task "At log on"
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

/// An item created by Radon: where it lives and what it was built from (for editing).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Own {
    pub when: When,
    /// Run value name or task path (`\Name`)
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

// ───────────────────────────── Form ─────────────────────────────

/// What the form asks to do.
pub enum FormAct {
    None,
    Cancel,
    TestRun(Plan),
    Save(Plan, Option<Own>),
}

/// An item ready to be written.
#[derive(Clone, Debug)]
pub struct Plan {
    pub own: Own,
    pub launch: Launch,
    /// Working folder (for the task and the test run)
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
    /// The item being edited (None for a new one)
    pub editing: Option<Own>,
    /// Shortcut target: for which file, (program, arguments)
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

    /// Shortcut target (resolved once per file, on a separate thread with COM).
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

    /// The final command, or the error text.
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

    /// "Save" without a click (debug snapshot mode).
    pub fn save_act(&mut self) -> FormAct {
        match self.plan() {
            Ok(p) => FormAct::Save(p, self.editing.clone()),
            Err(e) => {
                self.error = Some(e);
                FormAct::None
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, icons: &mut Icons, elevated: bool, busy: bool) -> FormAct {
        let t = theme::t(ui);
        let mut act = FormAct::None;
        let file = self.file_clean();
        let title = if self.editing.is_some() {
            l("Edit startup entry", "Изменить элемент автозагрузки")
        } else {
            l("Add to startup", "Добавить в автозагрузку")
        };
        details_header(
            ui,
            icons,
            Path::new(&file).is_file().then_some(file.as_str()),
            title,
            RichText::new(super::source_text(self.when.kind()))
                .font(theme::mono(size::SMALL))
                .color(t.weak),
        );
        // The line where the details panel has its tab strip.
        let (sep, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
        ui.painter()
            .hline(sep.x_range(), sep.center().y, egui::Stroke::new(1.0, t.line));
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                let full = ui.available_width();
                let mono = theme::mono(size::MONO);

                caption(ui, l("File", "Файл"));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let browse = l("Browse…", "Обзор…");
                    let browse_w = ui
                        .painter()
                        .layout_no_wrap(browse.into(), egui::FontId::proportional(12.0), t.text)
                        .size()
                        .x
                        + 16.0;
                    ui.add(
                        egui::TextEdit::singleline(&mut self.file)
                            .font(mono.clone())
                            .desired_width(full - browse_w - 6.0)
                            .hint_text(r"C:\Program Files\…\program.exe"),
                    );
                    if widgets::tool_button(ui, None, Some(browse), false, false).clicked()
                        && let Some(p) = startup::pick_file(
                            l("Choose a program to start", "Выберите программу для запуска"),
                            l("Programs and scripts", "Программы и скрипты"),
                        )
                    {
                        self.file = p;
                    }
                });

                caption(ui, l("Arguments", "Параметры запуска"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.args)
                        .font(mono.clone())
                        .desired_width(full),
                );

                caption(ui, l("Working folder", "Рабочая папка"));
                let wd_hint = self.default_workdir();
                ui.add(
                    egui::TextEdit::singleline(&mut self.workdir)
                        .font(mono.clone())
                        .desired_width(full)
                        .hint_text(wd_hint),
                );

                caption(ui, l("Name", "Название"));
                let name_hint = self.default_name();
                ui.add(
                    egui::TextEdit::singleline(&mut self.name)
                        .desired_width(full)
                        .hint_text(name_hint),
                );

                caption(ui, l("When to start", "Когда запускать"));
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if widgets::radio(
                        ui,
                        self.when == When::UserRun,
                        l("At my sign-in", "При моём входе в систему"),
                    )
                    .clicked()
                    {
                        self.when = When::UserRun;
                    }
                    let admin_hint = l("Needs administrator rights", "Нужны права администратора");
                    ui.add_enabled_ui(elevated, |ui| {
                        if widgets::radio(
                            ui,
                            self.when == When::MachineRun,
                            l("For all users", "Для всех пользователей"),
                        )
                        .on_disabled_hover_text(admin_hint)
                        .clicked()
                        {
                            self.when = When::MachineRun;
                        }
                        if widgets::radio(
                            ui,
                            self.when == When::Task,
                            l(
                                "With a delay or with highest privileges (scheduled task)",
                                "С задержкой или с правами администратора (задача Планировщика)",
                            ),
                        )
                        .on_disabled_hover_text(admin_hint)
                        .clicked()
                        {
                            self.when = When::Task;
                        }
                    });
                });
                if !elevated {
                    hint(
                        ui,
                        l(
                            "Options for all users and tasks need administrator rights: restart Radon as administrator.",
                            "Для всех пользователей и задачи нужны права администратора: перезапустите Radon от администратора.",
                        ),
                    );
                }
                if self.when == When::Task {
                    ui.horizontal(|ui| {
                        ui.add_space(20.0);
                        ui.label(l("Delay", "Задержка"));
                        ui.add(egui::DragValue::new(&mut self.delay).range(0..=3600).speed(1.0));
                        ui.label(l("s after sign-in", "с после входа"));
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(20.0);
                        if widgets::check(
                            ui,
                            self.highest,
                            l(
                                "Run with highest privileges (no UAC prompt)",
                                "С правами администратора (без окна UAC)",
                            ),
                            true,
                        )
                        .clicked()
                        {
                            self.highest = !self.highest;
                        }
                    });
                } else {
                    hint(
                        ui,
                        l(
                            "Windows starts registry entries without a working folder of their choice; it is used for tasks and the test run.",
                            "Элементы в реестре Windows запускает без выбора рабочей папки; она используется для задачи и пробного запуска.",
                        ),
                    );
                }

                ui.add_space(2.0);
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
                        widgets::mono_box(ui, l("Will be written to", "Куда будет записано"), &place);
                    }
                    Err(e) => {
                        ui.label(RichText::new(e).color(t.weak));
                    }
                }
                if let Some(e) = &self.error {
                    ui.label(RichText::new(e).color(t.red));
                }

                ui.add_space(2.0);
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
                        ui.label(RichText::new(l("Loading…", "Загрузка…")).color(t.weak));
                    }
                });
            });
        });
        act
    }
}

/// A dimmed explanation under a group of options, indented to the option text.
fn hint(ui: &mut egui::Ui, text: &str) {
    let t = theme::t(ui);
    ui.horizontal(|ui| {
        ui.add_space(20.0);
        ui.add(egui::Label::new(RichText::new(text).size(size::SMALL).color(t.weak)).wrap());
    });
}
