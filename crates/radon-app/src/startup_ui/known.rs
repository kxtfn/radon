//! Built-in list of known startup items: what each one is and what happens if it is disabled.
//! A match is looked up by exe name (in the path or the command), by item name, by part of
//! the path and, as a last resort, by publisher.

use radon_core::startup::Entry;
use serde::Deserialize;

use crate::i18n::{is_ru, l};

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Safe,
    Situational,
    NotRecommended,
}

impl Level {
    pub fn text(self) -> &'static str {
        match self {
            Level::Safe => l("Usually safe to disable", "Обычно можно отключить"),
            Level::Situational => l(
                "Disable if you don't need this feature",
                "Отключайте, если эта функция не нужна",
            ),
            Level::NotRecommended => l("Better keep it enabled", "Лучше не отключать"),
        }
    }
}

#[derive(Deserialize, Debug)]
pub struct Known {
    #[serde(default)]
    exe: Vec<String>,
    #[serde(default)]
    name: Vec<String>,
    #[serde(default)]
    path: Vec<String>,
    #[serde(default)]
    publisher: Vec<String>,
    what_en: String,
    what_ru: String,
    if_disabled_en: String,
    if_disabled_ru: String,
    pub level: Level,
}

impl Known {
    pub fn what(&self) -> &str {
        if is_ru() { &self.what_ru } else { &self.what_en }
    }
    pub fn if_disabled(&self) -> &str {
        if is_ru() {
            &self.if_disabled_ru
        } else {
            &self.if_disabled_en
        }
    }
}

pub struct KnownList(Vec<Known>);

impl KnownList {
    pub fn load() -> Self {
        Self(serde_json::from_str(include_str!("known.json")).unwrap_or_default())
    }

    /// The best match for the item, or None.
    pub fn find(&self, e: &Entry) -> Option<&Known> {
        let file = e
            .path
            .as_deref()
            .map(|p| p.rsplit(['\\', '/']).next().unwrap_or(p).to_lowercase())
            .unwrap_or_default();
        let cmd = e.command.to_lowercase();
        let name = e.name.to_lowercase();
        let path = e.path.as_deref().unwrap_or("").to_lowercase();
        let publisher = e.publisher.as_deref().unwrap_or("").to_lowercase();
        let by = |f: &dyn Fn(&Known) -> bool| self.0.iter().find(|k| f(k));
        by(&|k| k.exe.contains(&file))
            .or_else(|| by(&|k| k.exe.iter().any(|x| has_token(&cmd, x))))
            .or_else(|| by(&|k| k.name.iter().any(|x| name.contains(x.as_str()))))
            .or_else(|| {
                by(&|k| {
                    k.path
                        .iter()
                        .any(|x| path.contains(x.as_str()) || cmd.contains(x.as_str()))
                })
            })
            .or_else(|| by(&|k| !publisher.is_empty() && k.publisher.iter().any(|x| publisher.contains(x.as_str()))))
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.len()
    }
}

/// `needle` occurs in `hay` as a file name: preceded by the start of the string, a path
/// separator, a quote, a space or "=", and followed by the end, a quote or a space.
fn has_token(hay: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(i) = hay[from..].find(needle) {
        let s = from + i;
        let e = s + needle.len();
        let before = hay[..s].chars().next_back();
        let after = hay[e..].chars().next();
        let ok_b = before.is_none_or(|c| matches!(c, '\\' | '/' | '"' | ' ' | '='));
        let ok_a = after.is_none_or(|c| matches!(c, '"' | ' ' | ','));
        if ok_b && ok_a {
            return true;
        }
        from = e;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_parses() {
        assert!(KnownList::load().len() >= 30);
    }

    #[test]
    fn tokens() {
        assert!(has_token(
            r#""c:\x\update.exe" --processstart discord.exe"#,
            "discord.exe"
        ));
        assert!(has_token(r#"c:\a\obs64.exe"#, "obs64.exe"));
        assert!(!has_token(r#"c:\a\jobs.exe"#, "obs.exe"));
        assert!(!has_token(r#"c:\a\ms-teams.exe"#, "teams.exe"));
    }
}
