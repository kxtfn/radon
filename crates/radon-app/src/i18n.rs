//! UI language. English by default; Russian is turned on in the settings.
//!
//! Every label in the code is written as a pair: `l("English", "Русский")`; strings with arguments
//! use the macro `lf!("{} of {}", "{} из {}", a, b)`. The core (radon-core) writes its strings
//! in English, and [`core`] translates them to Russian.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Language {
    #[default]
    English,
    Russian,
}

static RUSSIAN: AtomicBool = AtomicBool::new(false);

pub fn set(lang: Language) {
    RUSSIAN.store(lang == Language::Russian, Ordering::Relaxed);
}

pub fn is_ru() -> bool {
    RUSSIAN.load(Ordering::Relaxed)
}

/// Label in the current language.
pub fn l(en: &'static str, ru: &'static str) -> &'static str {
    if is_ru() { ru } else { en }
}

/// `format!` in the current language: both templates take the same arguments.
#[macro_export]
macro_rules! lf {
    ($en:literal, $ru:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::is_ru() { format!($ru $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}

/// Core strings (English) in the current language.
pub fn core(s: &str) -> String {
    if !is_ru() {
        return s.to_string();
    }
    let ru = match s {
        radon_core::actions::STALE_PROCESS => "Процесс завершился или сменился. Обновите список",
        "Closed" => "Закрыто",
        "Listening" => "Ожидает подключений",
        "Connecting" => "Подключается",
        "Accepting" => "Принимает подключение",
        "Established" => "Установлено",
        "Closing" => "Закрывается",
        "Waiting to close" => "Ожидает закрытия",
        "Finished (TIME_WAIT)" => "Завершено (TIME_WAIT)",
        "Deleting" => "Удаляется",
        "all addresses" => "все адреса",
        "this computer" => "этот компьютер",
        "local network" => "локальная сеть",
        "broadcast" => "широковещательный",
        "failed to open the ETW session" => "не удалось открыть сессию ETW",
        "Realtime" => "Реального времени",
        "High" => "Высокий",
        "Above normal" => "Выше среднего",
        "Normal" => "Обычный",
        "Below normal" => "Ниже среднего",
        "Low" => "Низкий",
        "Untrusted" => "Ненадёжный",
        "Medium" => "Средний",
        "System" => "Системный",
        "Protected" => "Защищённый",
        "command line is too long" => "слишком длинная командная строка",
        "no PEB" => "нет PEB",
        "Not a regular process: the kernel has no user-mode modules" => {
            "Это не обычный процесс: у ядра нет модулей пользовательского режима"
        }
        "Replacement is on: restart Radon as administrator to open the standard Task Manager" => {
            "Замена включена: чтобы открыть стандартный диспетчер, перезапустите Radon от администратора"
        }
        other => return other.to_string(),
    };
    ru.to_string()
}
