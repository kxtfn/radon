//! RAM: used, cache, available, committed.
//!
//! "Cache" matches the standard Task Manager: the standby list plus modified pages.
//! PDH provides them (`\Memory\Standby Cache *`, `\Memory\Modified Page List Bytes`) without administrator rights.

use windows::Win32::System::ProcessStatus::PERFORMANCE_INFORMATION;
use windows::Win32::System::SystemInformation::GetPhysicallyInstalledSystemMemory;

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
        }
    }

    pub fn sample(&self, q: &Query, pi: &PERFORMANCE_INFORMATION) -> MemSample {
        let page = pi.PageSize as u64;
        let mut cached = None;
        for c in self.cache {
            if let Some(v) = q.value(c) {
                *cached.get_or_insert(0) += v as u64;
            }
        }
        MemSample {
            total: pi.PhysicalTotal as u64 * page,
            available: pi.PhysicalAvailable as u64 * page,
            cached,
            commit: pi.CommitTotal as u64 * page,
            commit_limit: pi.CommitLimit as u64 * page,
            paged_pool: pi.KernelPaged as u64 * page,
            nonpaged_pool: pi.KernelNonpaged as u64 * page,
        }
    }
}
