//! Форматирование чисел по-русски: «812,4 МБ», «3,1 %».

fn dec(v: f64, digits: usize) -> String {
    format!("{v:.digits$}").replace('.', ",")
}

pub fn bytes(b: u64) -> String {
    const K: f64 = 1024.0;
    let v = b as f64;
    if v < K {
        format!("{b} Б")
    } else if v < K * K {
        format!("{} КБ", dec(v / K, 0))
    } else if v < K * K * K {
        format!("{} МБ", dec(v / K / K, 1))
    } else {
        format!("{} ГБ", dec(v / K / K / K, 2))
    }
}

pub fn rate(b: u64) -> String {
    // Обычное округление: фоновая мелочь меньше 0,05 МБ/с показывается как «0», чтобы не шуметь.
    let mb = b as f64 / 1024.0 / 1024.0;
    if mb < 0.05 {
        return "0 МБ/с".into();
    }
    format!("{} МБ/с", dec(mb, 1))
}

/// Сетевая скорость из байт/с: «1,2 Мбит/с».
pub fn bits(bytes_per_sec: u64) -> String {
    let mbit = bytes_per_sec as f64 * 8.0 / 1_000_000.0;
    if mbit < 0.05 {
        return "0 Мбит/с".into();
    }
    format!("{} Мбит/с", dec(mbit, 1))
}

pub fn pct(v: f32) -> String {
    format!("{} %", dec(v as f64, 1))
}

/// Число с разделением разрядов: «12 345».
pub fn num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('\u{202F}');
        }
        out.push(c);
    }
    out
}

/// Длительность: «2 ч 14 мин», «3 дн 5 ч», «45 с».
pub fn duration(secs: u64) -> String {
    let (d, h, m, s) = (secs / 86400, secs / 3600 % 24, secs / 60 % 60, secs % 60);
    if d > 0 {
        format!("{d} дн {h} ч")
    } else if h > 0 {
        format!("{h} ч {m} мин")
    } else if m > 0 {
        format!("{m} мин {s} с")
    } else {
        format!("{s} с")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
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
    }
}
