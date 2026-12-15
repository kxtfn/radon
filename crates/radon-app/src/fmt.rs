//! Форматирование чисел, единиц и дат на языке интерфейса:
//! английский — «812.4 MB», «3.1%», «2026-12-15 14:03:22»;
//! русский — «812,4 МБ», «3,1 %», «15.12.2026 14:03:22».

use crate::i18n::{is_ru, l};

fn dec(v: f64, digits: usize) -> String {
    let s = format!("{v:.digits$}");
    if is_ru() { s.replace('.', ",") } else { s }
}

pub fn bytes(b: u64) -> String {
    const K: f64 = 1024.0;
    let v = b as f64;
    if v < K {
        format!("{b} {}", l("B", "Б"))
    } else if v < K * K {
        format!("{} {}", dec(v / K, 0), l("KB", "КБ"))
    } else if v < K * K * K {
        format!("{} {}", dec(v / K / K, 1), l("MB", "МБ"))
    } else {
        format!("{} {}", dec(v / K / K / K, 2), l("GB", "ГБ"))
    }
}

pub fn rate(b: u64) -> String {
    // Обычное округление: фоновая мелочь меньше 0,05 МБ/с показывается как «0», чтобы не шуметь.
    let mb = b as f64 / 1024.0 / 1024.0;
    let unit = l("MB/s", "МБ/с");
    if mb < 0.05 {
        return format!("0 {unit}");
    }
    format!("{} {unit}", dec(mb, 1))
}

/// Сетевая скорость из байт/с: «1.2 Mbps» / «1,2 Мбит/с».
pub fn bits(bytes_per_sec: u64) -> String {
    let mbit = bytes_per_sec as f64 * 8.0 / 1_000_000.0;
    let unit = l("Mbps", "Мбит/с");
    if mbit < 0.05 {
        return format!("0 {unit}");
    }
    format!("{} {unit}", dec(mbit, 1))
}

pub fn pct(v: f32) -> String {
    if is_ru() {
        format!("{} %", dec(v as f64, 1))
    } else {
        format!("{}%", dec(v as f64, 1))
    }
}

/// Число с разделением разрядов: «12,345» / «12 345».
pub fn num(n: u64) -> String {
    let sep = if is_ru() { '\u{202F}' } else { ',' };
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

/// Длительность: «2 h 14 min» / «2 ч 14 мин».
pub fn duration(secs: u64) -> String {
    let (d, h, m, s) = (secs / 86400, secs / 3600 % 24, secs / 60 % 60, secs % 60);
    let (ud, uh, um, us) = if is_ru() {
        ("дн", "ч", "мин", "с")
    } else {
        ("d", "h", "min", "s")
    };
    if d > 0 {
        format!("{d} {ud} {h} {uh}")
    } else if h > 0 {
        format!("{h} {uh} {m} {um}")
    } else if m > 0 {
        format!("{m} {um} {s} {us}")
    } else {
        format!("{s} {us}")
    }
}

/// Дата и время из FILETIME в местном часовом поясе.
pub fn datetime(ft: i64) -> String {
    match radon_core::util::filetime_to_local(ft) {
        Some(t) if is_ru() => format!(
            "{:02}.{:02}.{} {:02}:{:02}:{:02}",
            t.wDay, t.wMonth, t.wYear, t.wHour, t.wMinute, t.wSecond
        ),
        Some(t) => format!(
            "{}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        ),
        None => "—".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Language, set};

    // Язык — глобальная настройка, поэтому обе проверки в одном тесте, по очереди.
    #[test]
    fn formats_in_both_languages() {
        set(Language::Russian);
        assert_eq!(bytes(512), "512 Б");
        assert_eq!(bytes(812 * 1024 * 1024 + 400 * 1024), "812,4 МБ");
        assert_eq!(pct(3.12), "3,1 %");
        assert_eq!(num(1234567), "1\u{202F}234\u{202F}567");
        assert_eq!(duration(2 * 3600 + 14 * 60 + 5), "2 ч 14 мин");
        assert_eq!(rate(0), "0 МБ/с");
        assert_eq!(bits(0), "0 Мбит/с");
        assert_eq!(bits(150_000), "1,2 Мбит/с");
        assert_eq!(rate(10), "0 МБ/с");
        assert_eq!(rate(1024 * 1024 * 3 / 2), "1,5 МБ/с");

        set(Language::English);
        assert_eq!(bytes(812 * 1024 * 1024 + 400 * 1024), "812.4 MB");
        assert_eq!(pct(3.12), "3.1%");
        assert_eq!(num(1234567), "1,234,567");
        assert_eq!(duration(2 * 3600 + 14 * 60 + 5), "2 h 14 min");
        assert_eq!(bits(150_000), "1.2 Mbps");
        assert_eq!(rate(1024 * 1024 * 3 / 2), "1.5 MB/s");
    }
}
