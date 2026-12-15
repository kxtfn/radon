//! База знаний о службах Windows (`data/services.json`, встроена в exe).
//!
//! Разбирается один раз — при первом открытии раздела «Службы», в фоновом потоке.
//! Ключ записи — внутреннее имя службы. Пользовательские службы с суффиксом
//! (`CDPUserSvc_1a2b3`) находят запись по имени до `_`; ключ с `*` на конце
//! (`GoogleUpdaterService*`) — запись для всех имён с таким началом.

use std::collections::HashMap;

use serde::Deserialize;

use crate::i18n::is_ru;

const JSON: &str = include_str!("../data/services.json");

/// Важность службы: насколько опасно её отключать.
#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Отключение ломает загрузку, вход, сеть или безопасность
    Critical,
    /// Windows работает, но ломаются заметные функции
    NotRecommended,
    /// Можно отключить, если функция не нужна
    Situational,
    /// Телеметрия, устаревшие и демонстрационные службы
    Safe,
    /// Нет в базе
    #[default]
    Unknown,
}

impl Level {
    pub const ALL: [Level; 5] = [
        Level::Critical,
        Level::NotRecommended,
        Level::Situational,
        Level::Safe,
        Level::Unknown,
    ];

    pub fn rank(self) -> u8 {
        match self {
            Level::Critical => 0,
            Level::NotRecommended => 1,
            Level::Situational => 2,
            Level::Safe => 3,
            Level::Unknown => 4,
        }
    }

    /// Нужен ли диалог подтверждения перед остановкой или отключением.
    pub fn risky(self) -> bool {
        matches!(self, Level::Critical | Level::NotRecommended)
    }
}

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Entry {
    pub name_en: String,
    pub name_ru: String,
    pub what_en: String,
    pub what_ru: String,
    pub if_disabled_en: Vec<String>,
    pub if_disabled_ru: Vec<String>,
    /// Внутренние имена связанных служб, на которые влияет отключение
    pub affects: Vec<String>,
    pub level: Level,
    pub note_en: String,
    pub note_ru: String,
    pub sources: Vec<String>,
    /// Производитель для сторонних служб (пусто — служба Windows)
    pub vendor: String,
    /// "win10", "win11" — с какой версии есть (необязательно)
    pub since: String,
}

fn pick<'a>(en: &'a str, ru: &'a str) -> &'a str {
    if is_ru() && !ru.is_empty() { ru } else { en }
}

impl Entry {
    pub fn name(&self) -> &str {
        pick(&self.name_en, &self.name_ru)
    }
    pub fn what(&self) -> &str {
        pick(&self.what_en, &self.what_ru)
    }
    pub fn note(&self) -> &str {
        pick(&self.note_en, &self.note_ru)
    }
    pub fn if_disabled(&self) -> &[String] {
        if is_ru() && !self.if_disabled_ru.is_empty() {
            &self.if_disabled_ru
        } else {
            &self.if_disabled_en
        }
    }
}

pub struct Kb {
    exact: HashMap<String, Entry>,
    /// (начало имени в нижнем регистре, ключ в `exact`), от длинных к коротким
    prefixes: Vec<(String, String)>,
}

impl Kb {
    pub fn parse(json: &str) -> Result<Self, String> {
        let raw: HashMap<String, Entry> = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let mut exact = HashMap::with_capacity(raw.len());
        let mut prefixes = vec![];
        for (k, v) in raw {
            let k = k.to_lowercase();
            if let Some(p) = k.strip_suffix('*') {
                prefixes.push((p.to_string(), k.clone()));
            }
            exact.insert(k, v);
        }
        prefixes.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        Ok(Self { exact, prefixes })
    }

    /// Встроенная база. Ошибка разбора не роняет программу: база будет пустой.
    pub fn load() -> Self {
        Self::parse(JSON).unwrap_or_else(|_| Self {
            exact: HashMap::new(),
            prefixes: vec![],
        })
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.exact.len()
    }

    pub fn get(&self, name: &str) -> Option<&Entry> {
        let low = name.to_lowercase();
        if let Some(e) = self.exact.get(&low) {
            return Some(e);
        }
        // Пользовательская служба: CDPUserSvc_1a2b3 → CDPUserSvc.
        if let Some((base, _)) = low.rsplit_once('_')
            && let Some(e) = self.exact.get(base)
        {
            return Some(e);
        }
        self.prefixes
            .iter()
            .find(|(p, _)| low.starts_with(p.as_str()))
            .and_then(|(_, k)| self.exact.get(k))
    }

    pub fn level(&self, name: &str) -> Level {
        self.get(name).map_or(Level::Unknown, |e| e.level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_valid_and_complete() {
        let raw: HashMap<String, Entry> = serde_json::from_str(JSON).expect("services.json must parse");
        let mut problems = vec![];
        for (k, e) in &raw {
            if e.level == Level::Unknown {
                problems.push(format!("{k}: level is missing"));
            }
            for (field, v) in [
                ("name_en", &e.name_en),
                ("name_ru", &e.name_ru),
                ("what_en", &e.what_en),
                ("what_ru", &e.what_ru),
            ] {
                if v.trim().is_empty() {
                    problems.push(format!("{k}: {field} is empty"));
                }
            }
            if e.if_disabled_en.len() != e.if_disabled_ru.len() {
                problems.push(format!("{k}: if_disabled_en and if_disabled_ru differ in length"));
            }
            if e.note_en.is_empty() != e.note_ru.is_empty() {
                problems.push(format!("{k}: note only in one language"));
            }
            if e.vendor.is_empty() && e.sources.is_empty() {
                problems.push(format!("{k}: a Windows service needs at least one source"));
            }
            for s in &e.sources {
                if !s.starts_with("https://") {
                    problems.push(format!("{k}: source is not an https URL: {s}"));
                }
            }
        }
        assert!(problems.is_empty(), "services.json problems:\n{}", problems.join("\n"));
    }

    #[test]
    fn lookup_rules() {
        let kb = Kb::parse(
            r#"{ "CDPUserSvc": {"level": "situational"}, "GoogleUpdaterService*": {"level": "safe"},
                 "Google*": {"level": "critical"} }"#,
        )
        .unwrap();
        assert_eq!(kb.level("cdpusersvc_1a2b3"), Level::Situational);
        assert_eq!(kb.level("GoogleUpdaterService160.0.1"), Level::Safe);
        assert_eq!(kb.level("GoogleChrome"), Level::Critical);
        assert_eq!(kb.level("nothing"), Level::Unknown);
    }

    /// Покрытие: каждая служба Microsoft на этой машине либо есть в базе, либо печатается
    /// в списке «ещё не описаны». Сборку не роняет — только показывает, что осталось.
    #[test]
    fn coverage_of_installed_microsoft_services() {
        let kb = Kb::load();
        let Ok((list, cfg)) = radon_core::services::load_all(false) else {
            println!("SCM is not available: coverage skipped");
            return;
        };
        let windir = std::env::var("SystemRoot")
            .unwrap_or_else(|_| "C:\\Windows".into())
            .to_lowercase();
        let mut covered = 0;
        let mut missing = vec![];
        let mut third_party_known = 0;
        let mut third_party_unknown = vec![];
        for s in &list {
            let c = cfg.get(&s.name.to_lowercase());
            let image = c.map(|c| c.service_dll.clone().unwrap_or_else(|| c.image.clone()));
            let microsoft = image.as_deref().is_some_and(|p| {
                let low = p.to_lowercase();
                low.starts_with(&windir) && !low.contains("\\driverstore\\")
                    || radon_core::fileinfo::version_info_cached(p)
                        .and_then(|v| v.company.clone())
                        .is_some_and(|c| c.contains("Microsoft"))
            });
            let known = kb.get(&s.name).is_some();
            match (microsoft, known) {
                (true, true) => covered += 1,
                (true, false) => missing.push(format!("{} ({})", s.name, s.display)),
                (false, true) => third_party_known += 1,
                (false, false) => third_party_unknown.push(s.name.clone()),
            }
        }
        println!(
            "knowledge base: {} entries; Microsoft services here: {} covered, {} not yet covered",
            kb.len(),
            covered,
            missing.len()
        );
        println!("not yet covered (Microsoft):");
        for m in &missing {
            println!("  {m}");
        }
        println!(
            "third-party here: {third_party_known} known, {} unknown: {}",
            third_party_unknown.len(),
            third_party_unknown.join(", ")
        );
    }
}
