//! Настройки в %APPDATA%\Radon\settings.json.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::i18n::Language;
use crate::procs::Col;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    /// Версия формата: при смене набора столбцов по умолчанию старые настройки обновляются.
    /// В старых файлах поля нет — читается как 0.
    #[serde(default)]
    pub version: u32,
    pub interval_ms: u64,
    pub tree: bool,
    pub columns: Vec<Col>,
    pub sort: Col,
    pub sort_desc: bool,
    pub theme: Theme,
    /// Ширины столбцов, заданные пользователем
    pub widths: HashMap<Col, f32>,
    /// Определять имена узлов по IP (обратный DNS). Единственный сетевой запрос Radon.
    pub reverse_dns: bool,
    /// Язык интерфейса; по умолчанию английский.
    pub language: Language,
}

const VERSION: u32 = 4;

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            interval_ms: 1000,
            tree: false,
            columns: Col::DEFAULT.to_vec(),
            sort: Col::Memory,
            sort_desc: true,
            theme: Theme::System,
            widths: HashMap::new(),
            reverse_dns: true,
            language: Language::English,
        }
    }
}

fn path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Radon").join("settings.json"))
}

pub fn load() -> Settings {
    let mut s: Settings = path()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let migrate = s.version < VERSION;
    if s.version < 2 {
        // v2: новые столбцы по умолчанию (без PID и издателя, с ГП).
        s.columns = Col::DEFAULT.to_vec();
        s.widths.clear();
    }
    if s.version < 4 {
        // v3: ширины до этой версии сохранялись с полями ячейки и росли при каждом запуске;
        // v4: дизайн «Прибор» с другими ширинами столбцов.
        s.widths.clear();
    }
    s.version = VERSION;
    if migrate {
        save(&s);
    }
    if !s.columns.contains(&Col::Name) {
        s.columns.insert(0, Col::Name);
    }
    // Сортировка по скрытому столбцу выглядит как «без сортировки» — возвращаем память.
    if !s.columns.contains(&s.sort) {
        s.sort = if s.columns.contains(&Col::Memory) {
            Col::Memory
        } else {
            Col::Name
        };
        s.sort_desc = s.sort.default_desc();
    }
    s
}

pub fn save(s: &Settings) {
    let Some(p) = path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_vec_pretty(s) {
        let _ = std::fs::write(p, json);
    }
}
