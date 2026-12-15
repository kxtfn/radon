//! RAM: used, cache, available, committed.
//!
//! "Cache" matches the standard Task Manager: the standby list plus modified pages.
//! PDH provides them (`\Memory\Standby Cache *`, `\Memory\Modified Page List Bytes`) without administrator rights.
//! Totals and commit come from `GlobalMemoryStatusEx`, pools from PDH: `GetPerformanceInfo` gives
//! the same numbers but walks every process and costs about 4 ms per call.

use windows::Win32::System::SystemInformation::{
    GetPhysicallyInstalledSystemMemory, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};

use super::pdh::{Counter, Query};

#[derive(Clone, Debug, Default)]
pub struct MemSample {
    /// Bytes visible to the system
    pub total: u64,
    pub available: u64,
    /// Standby list + modified pages; None means the counters are unavailable
    pub cached: Option<u64>,
    pub commit: u64,
    pub commit_limit: u64,
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
}

impl MemSample {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }
}

/// Physically installed (bytes): larger than the visible amount by what the hardware reserves.
pub fn installed() -> Option<u64> {
    let mut kb = 0u64;
    unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) }
        .ok()
        .map(|_| kb * 1024)
}

pub(crate) struct MemSampler {
    cache: [Option<Counter>; 4],
    paged: Option<Counter>,
    nonpaged: Option<Counter>,
}

impl MemSampler {
    pub fn new(q: &mut Query) -> Self {
        Self {
            cache: [
                q.add("\\Memory\\Standby Cache Reserve Bytes"),
                q.add("\\Memory\\Standby Cache Normal Priority Bytes"),
                q.add("\\Memory\\Standby Cache Core Bytes"),
                q.add("\\Memory\\Modified Page List Bytes"),
            ],
            paged: q.add("\\Memory\\Pool Paged Bytes"),
            nonpaged: q.add("\\Memory\\Pool Nonpaged Bytes"),
        }
    }

    pub fn sample(&self, q: &Query) -> MemSample {
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe {
            let _ = GlobalMemoryStatusEx(&mut ms);
        }
        let mut cached = None;
        for c in self.cache {
            if let Some(v) = q.value(c) {
                *cached.get_or_insert(0) += v as u64;
            }
        }
        // "Page file" in MEMORYSTATUSEX is the commit charge: the limit and what is left of it.
        MemSample {
            total: ms.ullTotalPhys,
            available: ms.ullAvailPhys,
            cached,
            commit: ms.ullTotalPageFile.saturating_sub(ms.ullAvailPageFile),
            commit_limit: ms.ullTotalPageFile,
            paged_pool: q.value(self.paged).unwrap_or(0.0) as u64,
            nonpaged_pool: q.value(self.nonpaged).unwrap_or(0.0) as u64,
        }
    }
}
