//! The "PC Status" section: processor, memory, graphics cards, disks, network, battery, system.
//!
//! Everything is collected on a single background thread, [`HwWorker`], and only while the section is visible:
//! the UI calls [`HwWorker::touch`] every frame, and if there were no touches
//! for more than two intervals (but at least 2 s), the thread sleeps until the next touch.
//! Constant information (processor model, SMBIOS, GPU names, disk models,
//! Windows version) is read once, when the section is first opened.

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

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::GetTickCount64;

/// How many points each history series holds (15 minutes at one update per second).
pub const HISTORY: usize = 900;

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
    pub at: Instant,
    /// System uptime, s
    pub uptime: u64,
    pub cpu: cpu::CpuSample,
    pub mem: memory::MemSample,
    /// In the same order as [`StaticInfo::gpus`]
    pub gpus: Vec<gpu::GpuSample>,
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

struct Shared {
    /// Time of the last touch, ms since [`epoch`]
    touched: AtomicU64,
    /// The thread is waiting for a touch
    sleeping: AtomicBool,
    interval_ms: AtomicU64,
}

fn now_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

impl Shared {
    fn visible(&self) -> bool {
        let iv = self.interval_ms.load(Ordering::SeqCst);
        let window = (iv * 2 + 500).max(2000);
        now_ms().saturating_sub(self.touched.load(Ordering::SeqCst)) < window
    }
}

/// Background thread of the "PC Status" section.
pub struct HwWorker {
    rx: Receiver<Msg>,
    wake: Sender<()>,
    shared: Arc<Shared>,
}

impl HwWorker {
    pub fn spawn(interval: Duration, notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        let shared = Arc::new(Shared {
            touched: AtomicU64::new(now_ms()),
            sleeping: AtomicBool::new(false),
            interval_ms: AtomicU64::new(interval.as_millis().max(250) as u64),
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

    /// The section is visible in this frame.
    pub fn touch(&self) {
        self.shared.touched.store(now_ms(), Ordering::SeqCst);
        if self.shared.sleeping.load(Ordering::SeqCst) {
            let _ = self.wake.send(());
        }
    }

    pub fn set_interval(&self, interval: Duration) {
        self.shared
            .interval_ms
            .store(interval.as_millis().max(250) as u64, Ordering::SeqCst);
    }

    pub fn try_recv(&self) -> Option<Msg> {
        self.rx.try_recv().ok()
    }
}

/// Ok(()) means the channel is closed and the thread can finish.
fn run(sh: &Shared, wake: &Receiver<()>, tx: &Sender<Msg>, notify: &(dyn Fn() + Send + Sync)) {
    let mut sampler: Option<Sampler> = None;
    loop {
        if !sh.visible() {
            // Go to sleep. Re-check after the flag: a touch could have arrived in between.
            sh.sleeping.store(true, Ordering::SeqCst);
            if !sh.visible() && wake.recv().is_err() {
                return;
            }
            sh.sleeping.store(false, Ordering::SeqCst);
            while wake.try_recv().is_ok() {}
            // After a pause the first sample is a reference point, otherwise it would average over the whole pause.
            if let Some(s) = &mut sampler {
                s.sample();
            }
            continue;
        }
        let s = match &mut sampler {
            Some(s) => s,
            None => {
                let (st, s) = Sampler::new();
                if tx.send(Msg::Static(st)).is_err() {
                    return;
                }
                notify();
                sampler.insert(s)
            }
        };
        // Wait for the interval; a closed touch channel means the app is shutting down.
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
        let sample = s.sample();
        if tx.send(Msg::Sample(Box::new(sample))).is_err() {
            return;
        }
        notify();
    }
}

/// Everything that lives on the collection thread: the PDH query and previous counter values.
struct Sampler {
    st: Arc<StaticInfo>,
    q: pdh::Query,
    cpu: cpu::CpuSampler,
    mem: memory::MemSampler,
    gpu: gpu::GpuSampler,
    disk: disk::DiskSampler,
    net: netif::NetSampler,
    battery: Option<battery::BatteryDev>,
}

impl Sampler {
    fn new() -> (Arc<StaticInfo>, Self) {
        let mut q = pdh::Query::open();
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
        let gpu = gpu::GpuSampler::new(&mut q, &st.gpus);
        let disk = disk::DiskSampler::new(&mut q, &st.disks);
        let mut s = Self {
            st: st.clone(),
            q,
            cpu,
            mem,
            gpu,
            disk,
            net: netif::NetSampler::default(),
            battery: bat_dev,
        };
        // Reference point for rate counters.
        s.sample();
        (st, s)
    }

    fn sample(&mut self) -> Sample {
        self.q.collect();
        let mut pi = PERFORMANCE_INFORMATION {
            cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
            ..Default::default()
        };
        unsafe {
            let _ = GetPerformanceInfo(&mut pi, pi.cb);
        }
        let mut cpu = self.cpu.sample(&self.q, self.st.cpu.base_mhz);
        cpu.processes = pi.ProcessCount;
        cpu.threads = pi.ThreadCount;
        cpu.handles = pi.HandleCount;
        Sample {
            at: Instant::now(),
            uptime: unsafe { GetTickCount64() } / 1000,
            cpu,
            mem: self.mem.sample(&self.q, &pi),
            gpus: self.gpu.sample(&mut self.q, &self.st.gpus),
            disks: self.disk.sample(&mut self.q, &self.st.disks),
            nets: self.net.sample(),
            battery: self
                .st
                .battery
                .is_some()
                .then(|| battery::sample(self.battery.as_ref())),
        }
    }
}
