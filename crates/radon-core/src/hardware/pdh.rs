//! Тонкая обёртка над PDH: один запрос на весь раздел «Состояние ПК».
//! Счётчики добавляются один раз при первом открытии раздела, дальше — один
//! `PdhCollectQueryData` за тик.

use windows::Win32::System::Performance::{
    PDH_FMT, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::core::PCWSTR;

use crate::util::wide;

const PDH_MORE_DATA: u32 = 0x8000_07D2;
/// Значения в double и без обрезки на 100 (у «% Processor Performance» бывает 180 %).
const FMT: PDH_FMT = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000);

pub struct Query {
    q: PDH_HQUERY,
    buf: Vec<u64>,
    name: String,
}

#[derive(Clone, Copy)]
pub struct Counter(PDH_HCOUNTER);

// Дескрипторы PDH живут в потоке сбора и только там используются.
unsafe impl Send for Query {}

impl Query {
    /// Если PDH недоступен, запрос остаётся пустым: счётчики просто не добавятся.
    pub fn open() -> Self {
        let mut q = PDH_HQUERY::default();
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut q) } != 0 {
            q = PDH_HQUERY::default();
        }
        Self {
            q,
            buf: Vec::new(),
            name: String::new(),
        }
    }

    pub fn add(&mut self, path: &str) -> Option<Counter> {
        if self.q.is_invalid() {
            return None;
        }
        let w = wide(path);
        let mut c = PDH_HCOUNTER::default();
        (unsafe { PdhAddEnglishCounterW(self.q, PCWSTR(w.as_ptr()), 0, &mut c) } == 0).then_some(Counter(c))
    }

    pub fn collect(&self) {
        if !self.q.is_invalid() {
            unsafe {
                let _ = PdhCollectQueryData(self.q);
            }
        }
    }

    /// Значение счётчика без подстановки (`_Total` и т. п.).
    pub fn value(&self, c: Option<Counter>) -> Option<f64> {
        let c = c?;
        let mut v = PDH_FMT_COUNTERVALUE::default();
        let st = unsafe { PdhGetFormattedCounterValue(c.0, FMT, None, &mut v) };
        if st != 0 || v.CStatus > 1 {
            return None;
        }
        let d = unsafe { v.Anonymous.doubleValue };
        d.is_finite().then_some(d)
    }

    /// Все экземпляры счётчика с `*`: имя экземпляра и значение.
    pub fn each(&mut self, c: Option<Counter>, mut f: impl FnMut(&str, f64)) {
        let Some(c) = c else { return };
        unsafe {
            let mut size = (self.buf.len() * 8) as u32;
            let mut count = 0u32;
            let mut st =
                PdhGetFormattedCounterArrayW(c.0, FMT, &mut size, &mut count, Some(self.buf.as_mut_ptr().cast()));
            if st == PDH_MORE_DATA || (st == 0 && self.buf.is_empty() && size > 0) {
                self.buf = vec![0; (size as usize).div_ceil(8) + 256];
                size = (self.buf.len() * 8) as u32;
                st = PdhGetFormattedCounterArrayW(c.0, FMT, &mut size, &mut count, Some(self.buf.as_mut_ptr().cast()));
            }
            if st != 0 {
                return;
            }
            let items =
                std::slice::from_raw_parts(self.buf.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(), count as usize);
            for it in items {
                if it.FmtValue.CStatus > 1 {
                    continue;
                }
                let v = it.FmtValue.Anonymous.doubleValue;
                if !v.is_finite() {
                    continue;
                }
                self.name.clear();
                self.name
                    .extend(char::decode_utf16(it.szName.as_wide().iter().copied()).map(|r| r.unwrap_or('?')));
                f(&self.name, v);
            }
        }
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        if !self.q.is_invalid() {
            unsafe {
                let _ = PdhCloseQuery(self.q);
            }
        }
    }
}
