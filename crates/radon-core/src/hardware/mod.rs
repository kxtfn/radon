//! The "PC Status" section: processor, memory, graphics cards, disks, network, battery, system.
//!
//! Everything is collected on a single background thread, [`HwWorker`], while the window is open
//! and not minimized: the UI tells it the [`Mode`] every frame. While another section is shown
//! the thread keeps sampling (so the graphs have no holes), but wakes the UI only rarely.
//! Constant information (processor model, SMBIOS, GPU names, disk models,
//! Windows version) is read once, when the thread starts.

pub mod battery;
pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod memory;
pub mod netif;
pub mod os;
pub mod smbios;

mod dev;
mod kmt;
mod nvml;
mod pdh;
mod reg;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::GetTickCount64;

/// How long the history is kept: the longest graph span, 15 minutes.
pub const HISTORY_MS: u64 = 15 * 60 * 1000;

/// Milliseconds since Windows started, including time spent in sleep and hibernation:
/// the time base of [`Sample::tick`], so a sleep shows up as a gap of the right length.
pub fn tick_ms() -> u64 {
    unsafe { GetTickCount64() }
}

/// Information that does not change while the program is running.
#[derive(Debug, Default)]
pub struct StaticInfo {
    pub cpu: cpu::CpuInfo,
    /// Physically installed memory, bytes
    pub mem_installed: Option<u64>,
    /// Memory modules, motherboard, BIOS
    pub smbios: smbios::Smbios,
    pub gpus: Vec<gpu::GpuInfo>,
    pub disks: Vec<disk::DiskInfo>,
    pub os: os::OsInfo,
    /// None means there is no battery
    pub battery: Option<battery::BatteryInfo>,
}

/// A single sample.
#[derive(Debug)]
pub struct Sample {
    /// When the sample was taken, [`tick_ms`]
    pub tick: u64,
    /// System uptime, s
    pub uptime: u64,
    pub cpu: cpu::CpuSample,
    pub mem: memory::MemSample,
    /// In the same order as [`StaticInfo::gpus`]
    pub gpus: Vec<gpu::GpuSample>,
    /// False: the GPUs were not read this time (in the background they are read less often),
    /// `gpus` repeats the previous values
    pub gpus_fresh: bool,
    /// In the same order as [`StaticInfo::disks`]
    pub disks: Vec<disk::DiskSample>,
    /// Active network adapters
    pub nets: Vec<netif::NetSample>,
    pub battery: Option<battery::BatterySample>,
}

pub enum Msg {
    Static(Arc<StaticInfo>),
    Sample(Box<Sample>),
}

/// What the collecting thread should do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// The window is minimized (or not shown yet): sleep.
    Off,
    /// The window is open on another section: keep the history going, wake the UI rarely.
    Background,
    /// The section is on screen: wake the UI after every sample.
    Visible,
}

impl Mode {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Mode::Background,
            2 => Mode::Visible,
            _ => Mode::Off,
        }
    }
}

/// In the background the UI is woken once per this many samples, only to take them out of the
/// channel (the history lives in the UI).
const BACKGROUND_NOTIFY: u32 = 10;

struct Shared {
    mode: AtomicU8,
    /// Read process, thread and handle counts (the UI has no fresher ones of its own)
    counts: AtomicBool,
    /// The thread is waiting for a wake-up
    sleeping: AtomicBool,
    interval_ms: AtomicU64,
    /// CPU cycles of the thread: for the first start (static information and PDH setup) and in
    /// total; the number of samples taken; the base CPU frequency (the cycle counter's rate), MHz
    start_cpu: AtomicU64,
    cpu: AtomicU64,
    samples: AtomicU64,
    mhz: AtomicU64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryThreadCycleTime(thread: *mut std::ffi::c_void, cycles: *mut u64) -> i32;
}

/// CPU cycles used by the current thread: exact, unlike `GetThreadTimes`, which counts
/// whole 15.6 ms clock ticks.
fn thread_cycles() -> u64 {
    let mut c = 0u64;
    unsafe {
        QueryThreadCycleTime(windows::Win32::System::Threading::GetCurrentThread().0, &mut c);
    }
    c
}

/// What the collecting thread has cost so far.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cost {
    /// First start: static information and PDH setup, ms
    pub start_ms: f64,
    /// Everything, start included, ms
    pub total_ms: f64,
    pub samples: u64,
}

impl Shared {
    fn mode(&self) -> Mode {
        Mode::from_u8(self.mode.load(Ordering::SeqCst))
    }
}

/// Background thread of the "PC Status" section.
///
/// It samples while the window is open and not minimized, whichever section is shown (as the
/// standard Task Manager does), so the graphs have no holes when the user comes back.
/// While the window is minimized the thread sleeps.
pub struct HwWorker {
    rx: Receiver<Msg>,
    wake: Sender<()>,
    shared: Arc<Shared>,
}

impl HwWorker {
    pub fn spawn(interval: Duration, mode: Mode, notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        let shared = Arc::new(Shared {
            mode: AtomicU8::new(mode as u8),
            counts: AtomicBool::new(true),
            sleeping: AtomicBool::new(false),
            interval_ms: AtomicU64::new(interval.as_millis().max(250) as u64),
            start_cpu: AtomicU64::new(0),
            cpu: AtomicU64::new(0),
            samples: AtomicU64::new(0),
            mhz: AtomicU64::new(0),
        });
        let (tx, rx) = channel();
        let (wake, wake_rx) = channel();
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("radon-hardware".into())
            .spawn(move || {
                // An empty card reader must not trigger the system "Insert a disk" dialog.
                unsafe {
                    let _ = SetThreadErrorMode(SEM_FAILCRITICALERRORS, None);
                }
                // A panic inside a sample must not kill collection: start over.
                loop {
                    let r =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&sh, &wake_rx, &tx, &*notify)));
                    if r.is_ok() {
                        break; // the section is no longer needed (the app is closing)
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            })
            .expect("hardware thread");
        Self { rx, wake, shared }
    }

    /// Called every frame with the current state of the window and the section.
    pub fn set_mode(&self, mode: Mode) {
        let old = Mode::from_u8(self.shared.mode.swap(mode as u8, Ordering::SeqCst));
        if old != mode && self.shared.sleeping.load(Ordering::SeqCst) {
            let _ = self.wake.send(());
        }
    }

    /// Whether the thread should read process, thread and handle counts: `GetPerformanceInfo`
    /// walks every process (3-4 ms), and the app's process collector already knows them.
    pub fn set_counts_needed(&self, on: bool) {
        self.shared.counts.store(on, Ordering::SeqCst);
    }

    pub fn set_interval(&self, interval: Duration) {
        self.shared
            .interval_ms
            .store(interval.as_millis().max(250) as u64, Ordering::SeqCst);
    }

    pub fn cost(&self) -> Cost {
        // The cycle counter runs at the base frequency (invariant TSC).
        let khz = self.shared.mhz.load(Ordering::Relaxed).max(1) as f64 * 1000.0;
        let ms = |v: &AtomicU64| v.load(Ordering::Relaxed) as f64 / khz;
        Cost {
            start_ms: ms(&self.shared.start_cpu),
            total_ms: ms(&self.shared.cpu),
            samples: self.shared.samples.load(Ordering::Relaxed),
        }
    }

    pub fn try_recv(&self) -> Option<Msg> {
        self.rx.try_recv().ok()
    }
}

/// Ok(()) means the channel is closed and the thread can finish.
fn run(sh: &Shared, wake: &Receiver<()>, tx: &Sender<Msg>, notify: &(dyn Fn() + Send + Sync)) {
    let mut sampler: Option<Sampler> = None;
    // Samples sent since the UI was last woken.
    let mut unseen = 0u32;
    // Time of the previous sample, to notice that the system slept in between.
    let mut prev = tick_ms();
    loop {
        if sh.mode() == Mode::Off {
            // Go to sleep. Re-check after the flag: the mode could have changed in between.
            sh.sleeping.store(true, Ordering::SeqCst);
            if sh.mode() == Mode::Off && wake.recv().is_err() {
                return;
            }
            sh.sleeping.store(false, Ordering::SeqCst);
            while wake.try_recv().is_ok() {}
            // After a pause the first sample is a reference point, otherwise it would average over the whole pause.
            if let Some(s) = &mut sampler {
                prev = s.sample(false, false).tick;
            }
            continue;
        }
        let s = match &mut sampler {
            Some(s) => s,
            None => {
                let (st, s) = Sampler::new();
                sh.start_cpu.store(thread_cycles(), Ordering::Relaxed);
                sh.mhz.store(s.st.cpu.base_mhz as u64, Ordering::Relaxed);
                if tx.send(Msg::Static(st)).is_err() {
                    return;
                }
                notify();
                prev = tick_ms();
                sampler.insert(s)
            }
        };
        // Wait for the interval; a closed wake channel means the app is shutting down.
        let deadline = Instant::now() + Duration::from_millis(sh.interval_ms.load(Ordering::SeqCst));
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match wake.recv_timeout(left) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let visible = sh.mode() == Mode::Visible;
        let sample = s.sample(!visible, visible && sh.counts.load(Ordering::SeqCst));
        sh.cpu.store(thread_cycles(), Ordering::Relaxed);
        sh.samples.fetch_add(1, Ordering::Relaxed);
        // After a sleep the rates would be averaged over the whole sleep: this sample is only a
        // reference point, the next one is sent.
        let slept = sample.tick.saturating_sub(prev) > 3 * sh.interval_ms.load(Ordering::SeqCst);
        prev = sample.tick;
        if slept {
            continue;
        }
        if tx.send(Msg::Sample(Box::new(sample))).is_err() {
            return;
        }
        unseen += 1;
        if sh.mode() == Mode::Visible || unseen >= BACKGROUND_NOTIFY {
            unseen = 0;
            notify();
        }
    }
}

/// In the background the GPU is read once per this many samples: its PDH counters
/// (`GPU Engine(*)` has an instance per process and engine) are the most expensive source.
const GPU_BACKGROUND_EVERY: u64 = 3;
/// The network adapter list and addresses are re-read once per this many samples
/// (`GetAdaptersAddresses` is slow); in the background less often.
const NET_REFRESH: u32 = 10;
const NET_REFRESH_BACKGROUND: u32 = 30;

/// Everything that lives on the collection thread: the PDH queries and previous counter values.
struct Sampler {
    st: Arc<StaticInfo>,
    /// Processor, memory and disk counters
    q: pdh::Query,
    /// GPU counters: a separate query, so that in the background it can be collected less often
    gq: pdh::Query,
    cpu: cpu::CpuSampler,
    mem: memory::MemSampler,
    gpu: gpu::GpuSampler,
    disk: disk::DiskSampler,
    net: netif::NetSampler,
    battery: Option<battery::BatteryDev>,
    ticks: u64,
    /// Last values of the sources that are skipped in the background
    counts: Option<(u32, u32, u32)>,
    gpus: Vec<gpu::GpuSample>,
}

impl Sampler {
    fn new() -> (Arc<StaticInfo>, Self) {
        let mut q = pdh::Query::open();
        let mut gq = pdh::Query::open();
        let (bat_info, bat_dev) = match battery::open() {
            Some((i, d)) => (Some(i), d),
            None => (None, None),
        };
        let st = Arc::new(StaticInfo {
            cpu: cpu::info(),
            mem_installed: memory::installed(),
            smbios: smbios::read(),
            gpus: gpu::adapters(),
            disks: disk::disks(),
            os: os::info(),
            battery: bat_info,
        });
        let cpu = cpu::CpuSampler::new(&mut q, st.cpu.threads);
        let mem = memory::MemSampler::new(&mut q);
        let gpu = gpu::GpuSampler::new(&mut gq, &st.gpus);
        let disk = disk::DiskSampler::new(&mut q, &st.disks);
        let mut s = Self {
            st: st.clone(),
            q,
            gq,
            cpu,
            mem,
            gpu,
            disk,
            net: netif::NetSampler::default(),
            battery: bat_dev,
            ticks: 0,
            counts: None,
            gpus: Vec::new(),
        };
        // Reference point for rate counters.
        s.sample(false, true);
        (st, s)
    }

    /// `light`: the section is not on screen, thin out the expensive sources.
    /// `counts`: read process, thread and handle counts.
    fn sample(&mut self, light: bool, counts: bool) -> Sample {
        self.q.collect();
        // Process, thread and handle counts are only shown as figures, never graphed, and
        // `GetPerformanceInfo` walks every process (3-4 ms): read them only when asked,
        // otherwise repeat the last values.
        if counts || self.counts.is_none() {
            let mut pi = PERFORMANCE_INFORMATION {
                cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
                ..Default::default()
            };
            if unsafe { GetPerformanceInfo(&mut pi, pi.cb) }.is_ok() {
                self.counts = Some((pi.ProcessCount, pi.ThreadCount, pi.HandleCount));
            }
        }
        let mut cpu = self.cpu.sample(&self.q, self.st.cpu.base_mhz);
        (cpu.processes, cpu.threads, cpu.handles) = self.counts.unwrap_or_default();
        let gpus_fresh = !light || self.ticks.is_multiple_of(GPU_BACKGROUND_EVERY) || self.gpus.is_empty();
        if gpus_fresh {
            self.gq.collect();
            self.gpus = self.gpu.sample(&mut self.gq, &self.st.gpus);
        }
        self.ticks += 1;
        let tick = tick_ms();
        Sample {
            tick,
            uptime: tick / 1000,
            cpu,
            mem: self.mem.sample(&self.q),
            gpus: self.gpus.clone(),
            gpus_fresh,
            disks: self.disk.sample(&mut self.q, &self.st.disks),
            nets: self
                .net
                .sample(if light { NET_REFRESH_BACKGROUND } else { NET_REFRESH }),
            battery: self
                .st
                .battery
                .is_some()
                .then(|| battery::sample(self.battery.as_ref())),
        }
    }
}

/// What one sample costs, by source: `cargo test -p radon-core --release -- --ignored --nocapture sampling_cost`.
/// CPU time of this thread, from `QueryThreadCycleTime` (exact cycle counts, converted to time
/// with a busy-loop calibration).
#[cfg(test)]
mod cost {
    use super::*;

    fn cycles() -> u64 {
        thread_cycles()
    }

    #[test]
    #[ignore]
    fn sampling_cost() {
        // Cycles per microsecond of this thread.
        let (c0, t0) = (cycles(), Instant::now());
        while t0.elapsed() < Duration::from_millis(300) {
            std::hint::black_box(0u64);
        }
        let per_us = (cycles() - c0) as f64 / t0.elapsed().as_micros() as f64;
        const N: u32 = 60;
        let measure = |name: &str, f: &mut dyn FnMut()| {
            f();
            let mut total = 0u64;
            for _ in 0..N {
                std::thread::sleep(Duration::from_millis(100));
                let c = cycles();
                f();
                total += cycles() - c;
            }
            println!("{name:<34} {:>8.0} us/sample", total as f64 / N as f64 / per_us);
        };
        let c0 = cycles();
        let (st, mut s) = Sampler::new();
        println!(
            "start (static info, PDH setup)   {:>8.0} us once",
            (cycles() - c0) as f64 / per_us
        );
        println!(
            "gpus {} disks {} battery {}",
            st.gpus.len(),
            st.disks.len(),
            st.battery.is_some()
        );
        measure("full sample (visible, with counts)", &mut || {
            s.sample(false, true);
        });
        measure("visible sample (counts from the app)", &mut || {
            s.sample(false, false);
        });
        measure("light sample (background)", &mut || {
            s.sample(true, false);
        });
        measure("  PDH collect (CPU, memory, disk)", &mut || s.q.collect());
        measure("  PDH collect (GPU)", &mut || s.gq.collect());
        let mut gq = pdh::Query::open();
        let mut g = gpu::GpuSampler::new(&mut gq, &st.gpus);
        measure("  GPU: PDH engines+memory, sensors", &mut || {
            gq.collect();
            g.sample(&mut gq, &st.gpus);
        });
        let mut eq = pdh::Query::open();
        let e = eq.add("\\GPU Engine(*)\\Utilization Percentage");
        measure("    PDH GPU Engine(*) only", &mut || {
            eq.collect();
            eq.each(e, |_, _| {});
        });
        let mut empty = pdh::Query::open();
        let mut g2 = gpu::GpuSampler::new(&mut pdh::Query::open(), &st.gpus);
        measure("    GPU sensors (KMT/NVML) only", &mut || {
            g2.sample(&mut empty, &st.gpus);
        });
        let mut rq = pdh::Query::open();
        let mut c = cpu::CpuSampler::new(&mut rq, st.cpu.threads);
        let m = memory::MemSampler::new(&mut rq);
        let mut d = disk::DiskSampler::new(&mut rq, &st.disks);
        measure("  CPU+memory+disk (PDH + NT)", &mut || {
            rq.collect();
            let mut pi = PERFORMANCE_INFORMATION {
                cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
                ..Default::default()
            };
            unsafe {
                let _ = GetPerformanceInfo(&mut pi, pi.cb);
            }
            c.sample(&rq, st.cpu.base_mhz);
            m.sample(&rq);
            d.sample(&mut rq, &st.disks);
        });
        measure("    GetPerformanceInfo", &mut || {
            let mut pi = PERFORMANCE_INFORMATION {
                cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
                ..Default::default()
            };
            unsafe {
                let _ = GetPerformanceInfo(&mut pi, pi.cb);
            }
        });
        let mut cq = pdh::Query::open();
        let mut c2 = cpu::CpuSampler::new(&mut cq, st.cpu.threads);
        measure("    CPU (NT + PDH perf)", &mut || {
            cq.collect();
            c2.sample(&cq, st.cpu.base_mhz);
        });
        let mut mq = pdh::Query::open();
        memory::MemSampler::new(&mut mq);
        measure("    PDH memory cache", &mut || mq.collect());
        let mut dq = pdh::Query::open();
        let mut d2 = disk::DiskSampler::new(&mut dq, &st.disks);
        measure("    disk (PDH + volumes)", &mut || {
            dq.collect();
            d2.sample(&mut dq, &st.disks);
        });
        measure("    disk volumes (every 10th)", &mut || {
            disk::volumes();
        });
        let mut n = netif::NetSampler::default();
        measure("  network (list every 10th)", &mut || {
            n.sample(NET_REFRESH);
        });
        measure("  network (list every 30th)", &mut || {
            n.sample(NET_REFRESH_BACKGROUND);
        });
        let bat = battery::open();
        measure("  battery", &mut || {
            if let Some((_, dev)) = &bat {
                battery::sample(dev.as_ref());
            }
        });
    }
}
