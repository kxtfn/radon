//! Processor: model, cores, cache, per-logical-core load and current frequency.
//!
//! Core load is the time difference from `NtQuerySystemInformation(SystemProcessorPerformanceInformation)`
//! (one call for all cores). Frequency is PDH `\Processor Information(_Total)\% Processor Performance`
//! x the base frequency, as in the standard Task Manager.

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessorPerformanceInformation};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, RelationAll};

use super::pdh::{Counter, Query};
use super::reg;

#[derive(Clone, Debug, Default)]
pub struct CpuInfo {
    pub name: String,
    /// Base frequency, MHz (from the registry, `~MHz`)
    pub base_mhz: u32,
    pub sockets: u32,
    pub cores: u32,
    pub threads: u32,
    /// Hybrid processor: (performance, efficiency) cores
    pub hybrid: Option<(u32, u32)>,
    /// Total cache size per level, bytes
    pub l1: u64,
    pub l2: u64,
    pub l3: u64,
}

#[derive(Clone, Debug, Default)]
pub struct CpuSample {
    /// Total load, %
    pub total: f32,
    /// Logical core load, %
    pub cores: Vec<f32>,
    /// Current frequency, MHz
    pub mhz: Option<f32>,
    pub processes: u32,
    pub threads: u32,
    pub handles: u32,
}

const KEY: &str = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0";

pub fn info() -> CpuInfo {
    let mut ci = CpuInfo {
        name: reg::string(HKEY_LOCAL_MACHINE, KEY, "ProcessorNameString")
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default(),
        base_mhz: reg::dword(HKEY_LOCAL_MACHINE, KEY, "~MHz").unwrap_or(0),
        ..Default::default()
    };
    topology(&mut ci);
    ci
}

/// Cores, threads, sockets and cache from `GetLogicalProcessorInformationEx(RelationAll)`.
fn topology(ci: &mut CpuInfo) {
    let mut len = 0u32;
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationAll, None, &mut len);
    }
    if len == 0 {
        return;
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    if unsafe { GetLogicalProcessorInformationEx(RelationAll, Some(buf.as_mut_ptr().cast()), &mut len) }.is_err() {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), len as usize) };
    let u16_at = |b: &[u8], o: usize| b.get(o..o + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]));
    let u32_at = |b: &[u8], o: usize| b.get(o..o + 4).map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()));
    let u64_at = |b: &[u8], o: usize| b.get(o..o + 8).map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap()));
    let mut classes: Vec<(u8, u32)> = Vec::new();
    let mut off = 0usize;
    while off + 8 <= bytes.len() {
        let rel = u32_at(bytes, off);
        let size = u32_at(bytes, off + 4) as usize;
        if size < 8 || off + size > bytes.len() {
            break;
        }
        let e = &bytes[off..off + size];
        match rel {
            // RelationProcessorCore
            0 => {
                ci.cores += 1;
                let class = e.get(9).copied().unwrap_or(0);
                match classes.iter_mut().find(|c| c.0 == class) {
                    Some(c) => c.1 += 1,
                    None => classes.push((class, 1)),
                }
                let groups = u16_at(e, 30) as usize;
                for g in 0..groups {
                    ci.threads += u64_at(e, 32 + g * 16).count_ones();
                }
            }
            // RelationCache: Level, Associativity, LineSize, CacheSize, Type
            2 => {
                let size = u32_at(e, 12) as u64;
                match e.get(8) {
                    Some(1) => ci.l1 += size,
                    Some(2) => ci.l2 += size,
                    Some(3) => ci.l3 += size,
                    _ => {}
                }
            }
            // RelationProcessorPackage
            3 => ci.sockets += 1,
            _ => {}
        }
        off += size;
    }
    if classes.len() == 2 {
        classes.sort_by_key(|c| std::cmp::Reverse(c.0));
        ci.hybrid = Some((classes[0].1, classes[1].1));
    }
}

/// SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: Idle, Kernel (includes Idle), User, Dpc, Interrupt, counter.
const PERF_SIZE: usize = 48;

pub(crate) struct CpuSampler {
    prev: Vec<(i64, i64)>,
    buf: Vec<u64>,
    perf: Option<Counter>,
}

impl CpuSampler {
    pub fn new(q: &mut Query, threads: u32) -> Self {
        Self {
            prev: Vec::new(),
            // The buffer length must be a multiple of the record size, otherwise the call returns an error.
            buf: vec![0; threads.max(1) as usize * PERF_SIZE / 8],
            perf: q.add("\\Processor Information(_Total)\\% Processor Performance"),
        }
    }

    pub fn sample(&mut self, q: &Query, base_mhz: u32) -> CpuSample {
        let mut s = CpuSample::default();
        let mut ret = 0u32;
        let st = unsafe {
            NtQuerySystemInformation(
                SystemProcessorPerformanceInformation,
                self.buf.as_mut_ptr().cast(),
                (self.buf.len() * 8) as u32,
                &mut ret,
            )
        };
        if st.is_ok() {
            let n = ret as usize / PERF_SIZE;
            let raw = unsafe { std::slice::from_raw_parts(self.buf.as_ptr().cast::<i64>(), n * PERF_SIZE / 8) };
            let now: Vec<(i64, i64)> = (0..n)
                .map(|i| {
                    let r = &raw[i * 6..i * 6 + 6];
                    // (idle, total): Kernel already includes Idle
                    (r[0], r[1] + r[2])
                })
                .collect();
            if self.prev.len() == n {
                let (mut busy_sum, mut all_sum) = (0i64, 0i64);
                for (a, b) in now.iter().zip(&self.prev) {
                    let all = (a.1 - b.1).max(0);
                    let idle = (a.0 - b.0).clamp(0, all);
                    busy_sum += all - idle;
                    all_sum += all;
                    s.cores.push(if all > 0 {
                        (all - idle) as f32 * 100.0 / all as f32
                    } else {
                        0.0
                    });
                }
                s.total = if all_sum > 0 {
                    busy_sum as f32 * 100.0 / all_sum as f32
                } else {
                    0.0
                };
            } else {
                s.cores = vec![0.0; n];
            }
            self.prev = now;
        }
        if base_mhz > 0 {
            s.mhz = q.value(self.perf).map(|p| (p * base_mhz as f64 / 100.0) as f32);
        }
        s
    }
}
