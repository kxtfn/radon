//! Per-process GPU usage from the `\GPU Engine(*)\Utilization Percentage` counters,
//! as in the standard Task Manager. Works with any GPU (Intel, NVIDIA, AMD).
//!
//! A counter instance is named like this:
//! `pid_1234_luid_0x00000000_0x0000D1B5_phys_0_eng_3_engtype_3D`.
//! Process usage = maximum across engines; total usage = maximum across engines
//! of the sum over all processes on that engine.

use std::collections::HashMap;

use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery,
    PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows::core::{PCWSTR, w};

const PDH_MORE_DATA: u32 = 0x8000_07D2;

pub struct GpuCounters {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    buf: Vec<u64>,
}

#[derive(Default, Debug)]
pub struct GpuSample {
    pub by_pid: HashMap<u32, f32>,
    pub total: f32,
}

// PDH handles may be used only from the thread that created them; the object lives on the collector thread.
unsafe impl Send for GpuCounters {}

impl GpuCounters {
    pub fn open() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut counter = PDH_HCOUNTER::default();
            if PdhAddEnglishCounterW(query, w!("\\GPU Engine(*)\\Utilization Percentage"), 0, &mut counter) != 0 {
                let _ = PdhCloseQuery(query);
                return None;
            }
            // The first sample is the baseline: values appear from the second one.
            let _ = PdhCollectQueryData(query);
            Some(Self {
                query,
                counter,
                buf: vec![0; 8192],
            })
        }
    }

    pub fn sample(&mut self) -> Option<GpuSample> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut size = (self.buf.len() * 8) as u32;
            let mut count = 0u32;
            let mut st = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                Some(self.buf.as_mut_ptr().cast()),
            );
            if st == PDH_MORE_DATA {
                self.buf = vec![0; (size as usize).div_ceil(8) + 1024];
                size = (self.buf.len() * 8) as u32;
                st = PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    Some(self.buf.as_mut_ptr().cast()),
                );
            }
            if st != 0 {
                return None;
            }
            let items =
                std::slice::from_raw_parts(self.buf.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(), count as usize);

            let mut per_proc_engine: HashMap<(u32, String), f64> = HashMap::new();
            for it in items {
                // CStatus 0 = PDH_CSTATUS_VALID_DATA, 1 = PDH_CSTATUS_NEW_DATA
                if it.FmtValue.CStatus > 1 {
                    continue;
                }
                let v = it.FmtValue.Anonymous.doubleValue;
                if v.is_nan() || v <= 0.0 {
                    continue;
                }
                let name = it.szName.to_string().unwrap_or_default();
                let Some((pid, engine)) = parse(&name) else { continue };
                *per_proc_engine.entry((pid, engine.to_string())).or_default() += v;
            }

            let mut sample = GpuSample::default();
            let mut per_engine: HashMap<&str, f64> = HashMap::new();
            for ((pid, engine), v) in &per_proc_engine {
                let e = sample.by_pid.entry(*pid).or_default();
                *e = e.max(*v as f32);
                *per_engine.entry(engine.as_str()).or_default() += v;
            }
            sample.total = per_engine.values().fold(0.0f64, |a, b| a.max(*b)).min(100.0) as f32;
            for v in sample.by_pid.values_mut() {
                *v = v.min(100.0);
            }
            Some(sample)
        }
    }
}

impl Drop for GpuCounters {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

/// `pid_1234_luid_..._eng_3_engtype_3D` → (1234, "luid_..._eng_3").
fn parse(name: &str) -> Option<(u32, &str)> {
    let rest = name.strip_prefix("pid_")?;
    let (pid, rest) = rest.split_once('_')?;
    let pid = pid.parse().ok()?;
    let engine = rest.split("_engtype").next()?;
    Some((pid, engine))
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_instance_name() {
        assert_eq!(
            super::parse("pid_1234_luid_0x00000000_0x0000D1B5_phys_0_eng_3_engtype_3D"),
            Some((1234, "luid_0x00000000_0x0000D1B5_phys_0_eng_3"))
        );
        assert_eq!(super::parse("garbage"), None);
    }
}
