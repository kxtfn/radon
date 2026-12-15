//! Раздел «Состояние ПК»: процессор, память, видеокарты, диски, сеть, батарея, система.
//!
//! Всё собирается в одном фоновом потоке [`HwWorker`] и только пока раздел виден:
//! интерфейс каждый кадр вызывает [`HwWorker::touch`], а если касаний не было
//! дольше двух интервалов (но не меньше 2 с), поток засыпает до следующего касания.
//! Постоянные сведения (модель процессора, SMBIOS, названия видеокарт, модели дисков,
//! версия Windows) читаются один раз — при первом открытии раздела.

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

/// Сколько точек хранится в каждом ряду истории (15 минут при обновлении раз в секунду).
pub const HISTORY: usize = 900;

/// Сведения, которые не меняются, пока работает программа.
#[derive(Debug, Default)]
pub struct StaticInfo {
    pub cpu: cpu::CpuInfo,
    /// Установлено памяти физически, байт
    pub mem_installed: Option<u64>,
    /// Модули памяти, материнская плата, BIOS
    pub smbios: smbios::Smbios,
    pub gpus: Vec<gpu::GpuInfo>,
    pub disks: Vec<disk::DiskInfo>,
    pub os: os::OsInfo,
    /// None — батареи нет
    pub battery: Option<battery::BatteryInfo>,
}

/// Один замер.
#[derive(Debug)]
pub struct Sample {
    pub at: Instant,
    /// Время работы системы, с
    pub uptime: u64,
    pub cpu: cpu::CpuSample,
    pub mem: memory::MemSample,
    /// В том же порядке, что [`StaticInfo::gpus`]
    pub gpus: Vec<gpu::GpuSample>,
    /// В том же порядке, что [`StaticInfo::disks`]
    pub disks: Vec<disk::DiskSample>,
    /// Активные сетевые адаптеры
    pub nets: Vec<netif::NetSample>,
    pub battery: Option<battery::BatterySample>,
}

pub enum Msg {
    Static(Arc<StaticInfo>),
    Sample(Box<Sample>),
}

struct Shared {
    /// Время последнего касания, мс от [`epoch`]
    touched: AtomicU64,
    /// Поток ждёт касания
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

/// Фоновый поток раздела «Состояние ПК».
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
                // Пустой кардридер не должен вызывать системное окно «Вставьте диск».
                unsafe {
                    let _ = SetThreadErrorMode(SEM_FAILCRITICALERRORS, None);
                }
                // Паника внутри замера не должна убивать сбор: начинаем заново.
                loop {
                    let r =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&sh, &wake_rx, &tx, &*notify)));
                    if r.is_ok() {
                        break; // раздел больше не нужен (приложение закрывается)
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            })
            .expect("hardware thread");
        Self { rx, wake, shared }
    }

    /// Раздел виден в этом кадре.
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

/// Ok(()) — канал закрыт, поток можно завершать.
fn run(sh: &Shared, wake: &Receiver<()>, tx: &Sender<Msg>, notify: &(dyn Fn() + Send + Sync)) {
    let mut sampler: Option<Sampler> = None;
    loop {
        if !sh.visible() {
            // Засыпаем. Повторная проверка после флага: касание могло прийти между ними.
            sh.sleeping.store(true, Ordering::SeqCst);
            if !sh.visible() && wake.recv().is_err() {
                return;
            }
            sh.sleeping.store(false, Ordering::SeqCst);
            while wake.try_recv().is_ok() {}
            // После паузы первый замер — точка отсчёта, иначе он усреднит всю паузу.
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
        // Ждём интервал; закрытый канал касаний — приложение завершается.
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

/// Всё, что живёт в потоке сбора: запрос PDH и предыдущие значения счётчиков.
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
        // Точка отсчёта для счётчиков-скоростей.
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
