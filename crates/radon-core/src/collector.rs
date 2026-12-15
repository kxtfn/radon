//! Фоновый сбор данных. Раз в интервал делает снимок и отправляет его в интерфейс.
//! Интерфейс никогда не ждёт данных: он рисует последний полученный снимок.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

use crate::ntproc::{ProcQuery, RawProc};
use crate::procinfo::{self, StaticInfo};
use crate::services::{self, SvcRef};
use crate::util::ft_to_u64;

/// Процесс в снимке: сырые счётчики + вычисленные скорости + кэшированные сведения.
#[derive(Clone, Debug)]
pub struct Proc {
    pub raw: RawProc,
    /// Загрузка ЦП, % от всех логических процессоров
    pub cpu: f32,
    /// Чтение + запись, байт/с
    pub io_rate: u64,
    /// Загрузка видеокарты, % (максимум по движкам)
    pub gpu: f32,
    /// Сетевой трафик; None — наблюдение за трафиком выключено
    pub net: Option<NetStat>,
    pub info: Arc<StaticInfo>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NetStat {
    /// Байт/с
    pub send_rate: u64,
    pub recv_rate: u64,
    /// Байт с момента включения наблюдения
    pub sent: u64,
    pub received: u64,
}

impl NetStat {
    pub fn rate(&self) -> u64 {
        self.send_rate + self.recv_rate
    }
}

/// Состояние наблюдения за трафиком.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum NetStatus {
    /// Не запрошено (нет столбца «Сеть» и не открыта вкладка «Сеть»)
    #[default]
    Off,
    /// Нужны права администратора
    NeedAdmin,
    Running,
    Error(String),
}

impl Proc {
    pub fn pid(&self) -> u32 {
        self.raw.pid
    }
    pub fn key(&self) -> (u32, i64) {
        (self.raw.pid, self.raw.create_time)
    }
}

/// Процесс, который уже завершился, но мог быть чьим-то родителем.
#[derive(Clone, Debug)]
pub struct Exited {
    pub pid: u32,
    pub ppid: u32,
    pub create_time: i64,
    pub name: Arc<str>,
}

#[derive(Debug, Default)]
pub struct Snapshot {
    pub seq: u64,
    pub procs: Vec<Proc>,
    pub index: HashMap<u32, usize>,
    pub cpu_total: f32,
    pub mem_total: u64,
    pub mem_used: u64,
    pub ncpu: u32,
    /// Общая загрузка видеокарты; None — счётчики недоступны
    pub gpu_total: Option<f32>,
    pub threads_total: u64,
    pub handles_total: u64,
    pub services: Arc<HashMap<u32, Vec<SvcRef>>>,
    pub exited: Arc<Vec<Exited>>,
    pub net_status: NetStatus,
    /// Все соединения системы; собираются, только когда открыта вкладка «Сеть»
    pub conns: Option<Arc<Vec<crate::net::Conn>>>,
}

impl Snapshot {
    pub fn get(&self, pid: u32) -> Option<&Proc> {
        self.index.get(&pid).map(|&i| &self.procs[i])
    }

    /// Родитель с проверкой на повторное использование PID:
    /// настоящий родитель обязательно запущен раньше ребёнка.
    pub fn parent_of(&self, p: &RawProc) -> Option<&Proc> {
        if p.ppid == p.pid || p.ppid == 0 {
            return None;
        }
        self.get(p.ppid).filter(|par| par.raw.create_time <= p.create_time)
    }

    pub fn exited_parent_of(&self, p: &RawProc) -> Option<&Exited> {
        self.exited
            .iter()
            .filter(|e| e.pid == p.ppid && e.create_time <= p.create_time)
            .max_by_key(|e| e.create_time)
    }
}

pub enum Cmd {
    SetInterval(Duration),
    SetPaused(bool),
    RefreshNow,
}

/// Флаги, которые интерфейс выставляет без сообщений: читаются на каждом тике.
#[derive(Default)]
pub struct Flags {
    /// Окно свёрнуто: опрашивать реже и не будить интерфейс.
    pub minimized: AtomicBool,
    /// Нужен трафик по процессам (столбец «Сеть» или вкладка «Сеть»).
    pub want_traffic: AtomicBool,
    /// Нужен список соединений (открыта вкладка «Сеть»).
    pub want_conns: AtomicBool,
}

pub struct Collector {
    tx: Sender<Cmd>,
    pub rx: Receiver<Arc<Snapshot>>,
    pub flags: Arc<Flags>,
}

impl Collector {
    pub fn spawn(interval: Duration, notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, cmd_rx) = channel();
        let (snap_tx, rx) = channel();
        let flags = Arc::new(Flags::default());
        let flags2 = flags.clone();
        std::thread::Builder::new()
            .name("radon-collector".into())
            .spawn(move || {
                let mut state = State::new(interval);
                // Паника внутри тика не должна убивать сбор: начинаем заново.
                loop {
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        state.run(&cmd_rx, &snap_tx, &flags2, &*notify)
                    }));
                    match r {
                        Ok(()) => break, // канал закрыт — приложение завершается
                        Err(_) => {
                            let iv = state.interval;
                            state = State::new(iv);
                            std::thread::sleep(Duration::from_millis(500));
                        }
                    }
                }
            })
            .expect("collector thread");
        Self { tx, rx, flags }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

struct Prev {
    create_time: i64,
    cpu_time: u64,
    io: u64,
}

struct State {
    interval: Duration,
    paused: bool,
    query: ProcQuery,
    seq: u64,
    last_at: Option<Instant>,
    prev: HashMap<u32, Prev>,
    infos: HashMap<(u32, i64), Arc<StaticInfo>>,
    names: HashMap<(u32, i64), (u32, Arc<str>)>,
    exited: Arc<Vec<Exited>>,
    sys_prev: Option<(u64, u64, u64)>,
    services: Arc<HashMap<u32, Vec<SvcRef>>>,
    services_at: Option<Instant>,
    ncpu: u32,
    gpu: Option<crate::gpu::GpuCounters>,
    elevated: bool,
    traffic: Option<crate::net::Traffic>,
    traffic_error: Option<(String, Instant)>,
    net_prev: HashMap<u32, (u64, u64)>,
}

impl State {
    fn new(interval: Duration) -> Self {
        Self {
            interval,
            paused: false,
            query: ProcQuery::default(),
            seq: 0,
            last_at: None,
            prev: HashMap::new(),
            infos: HashMap::new(),
            names: HashMap::new(),
            exited: Arc::new(Vec::new()),
            sys_prev: None,
            services: Arc::new(HashMap::new()),
            services_at: None,
            gpu: crate::gpu::GpuCounters::open(),
            elevated: procinfo::current_process_elevated(),
            traffic: None,
            traffic_error: None,
            net_prev: HashMap::new(),
            ncpu: std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(1),
        }
    }

    fn run(&mut self, cmd_rx: &Receiver<Cmd>, tx: &Sender<Arc<Snapshot>>, flags: &Flags, notify: &dyn Fn()) {
        let mut next = Instant::now();
        loop {
            let wait = next.saturating_duration_since(Instant::now());
            match cmd_rx.recv_timeout(wait) {
                Ok(Cmd::SetInterval(d)) => {
                    self.interval = d;
                    next = Instant::now().min(next);
                    continue;
                }
                Ok(Cmd::SetPaused(p)) => {
                    self.paused = p;
                    continue;
                }
                Ok(Cmd::RefreshNow) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let is_min = flags.minimized.load(Ordering::Relaxed);
            if !self.paused
                && let Some(snap) = self.tick(flags)
            {
                if tx.send(Arc::new(snap)).is_err() {
                    return;
                }
                if !is_min {
                    notify();
                }
            }
            let iv = if is_min {
                self.interval.max(Duration::from_secs(5))
            } else {
                self.interval
            };
            next = Instant::now() + iv;
        }
    }

    fn tick(&mut self, flags: &Flags) -> Option<Snapshot> {
        let now = Instant::now();
        let raws = self.query.query().ok()?;
        let elapsed = self.last_at.map(|t| now.duration_since(t)).unwrap_or_default();
        self.last_at = Some(now);
        // В 100-нс интервалах, на все логические процессоры.
        let budget = (elapsed.as_nanos() as f64 / 100.0) * self.ncpu as f64;
        let secs = elapsed.as_secs_f64();

        // Службы меняются редко: обновляем раз в 5 с.
        if self
            .services_at
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(5))
        {
            self.services = Arc::new(services::running_by_pid());
            self.services_at = Some(now);
        }

        let gpu_sample = self.gpu.as_mut().and_then(|g| g.sample());
        let net_status = self.update_traffic(flags.want_traffic.load(Ordering::Relaxed), now);
        let net_totals = self.traffic.as_ref().map(|t| t.totals());
        let mut net_next = HashMap::new();
        let conns = flags
            .want_conns
            .load(Ordering::Relaxed)
            .then(|| Arc::new(crate::net::connections()));
        let mut procs = Vec::with_capacity(raws.len());
        let mut next_prev = HashMap::with_capacity(raws.len());
        let mut threads_total = 0u64;
        let mut handles_total = 0u64;
        for raw in raws {
            let key = (raw.pid, raw.create_time);
            let io = raw.read_bytes + raw.write_bytes;
            let (cpu, io_rate) = match self.prev.get(&raw.pid) {
                Some(p) if p.create_time == raw.create_time && budget > 0.0 => (
                    ((raw.cpu_time.saturating_sub(p.cpu_time)) as f64 / budget * 100.0).clamp(0.0, 100.0) as f32,
                    if secs > 0.0 {
                        (io.saturating_sub(p.io) as f64 / secs) as u64
                    } else {
                        0
                    },
                ),
                _ => (0.0, 0),
            };
            next_prev.insert(
                raw.pid,
                Prev {
                    create_time: raw.create_time,
                    cpu_time: raw.cpu_time,
                    io,
                },
            );
            let info = self
                .infos
                .entry(key)
                .or_insert_with(|| Arc::new(procinfo::resolve(raw.pid)))
                .clone();
            self.names
                .entry(key)
                .or_insert_with(|| (raw.ppid, Arc::from(raw.name.as_str())));
            threads_total += raw.threads as u64;
            handles_total += raw.handles as u64;
            let gpu = gpu_sample
                .as_ref()
                .and_then(|g| g.by_pid.get(&raw.pid).copied())
                .unwrap_or(0.0);
            let net = net_totals.as_ref().map(|t| {
                let (sent, received) = t.get(&raw.pid).copied().unwrap_or_default();
                let (ps, pr) = self.net_prev.get(&raw.pid).copied().unwrap_or((sent, received));
                net_next.insert(raw.pid, (sent, received));
                let per_s = |d: u64| if secs > 0.0 { (d as f64 / secs) as u64 } else { 0 };
                NetStat {
                    send_rate: per_s(sent.saturating_sub(ps)),
                    recv_rate: per_s(received.saturating_sub(pr)),
                    sent,
                    received,
                }
            });
            procs.push(Proc {
                raw,
                cpu,
                io_rate,
                gpu,
                net,
                info,
            });
        }
        self.prev = next_prev;
        self.net_prev = net_next;

        // Завершившиеся процессы: убираем из кэша, запоминаем имя для «Происхождения».
        let alive: std::collections::HashSet<(u32, i64)> = procs.iter().map(|p| p.key()).collect();
        let dead: Vec<(u32, i64)> = self.names.keys().filter(|k| !alive.contains(k)).copied().collect();
        if !dead.is_empty() {
            let mut ex = (*self.exited).clone();
            for k in dead {
                self.infos.remove(&k);
                if let Some((ppid, name)) = self.names.remove(&k) {
                    ex.push(Exited {
                        pid: k.0,
                        ppid,
                        create_time: k.1,
                        name,
                    });
                }
            }
            if ex.len() > 2000 {
                ex.drain(..ex.len() - 2000);
            }
            self.exited = Arc::new(ex);
        }

        procs.sort_by_key(|p| p.raw.pid);
        let index = procs.iter().enumerate().map(|(i, p)| (p.raw.pid, i)).collect();
        let (mem_total, mem_used) = memory();
        self.seq += 1;
        Some(Snapshot {
            seq: self.seq,
            procs,
            index,
            cpu_total: self.system_cpu(),
            mem_total,
            mem_used,
            ncpu: self.ncpu,
            gpu_total: gpu_sample.map(|g| g.total),
            threads_total,
            handles_total,
            services: self.services.clone(),
            exited: self.exited.clone(),
            net_status,
            conns,
        })
    }

    /// Включает или выключает ETW-сессию трафика по запросу интерфейса.
    fn update_traffic(&mut self, want: bool, now: Instant) -> NetStatus {
        if !want {
            if self.traffic.take().is_some() {
                self.net_prev.clear();
            }
            return NetStatus::Off;
        }
        if !self.elevated {
            return NetStatus::NeedAdmin;
        }
        if self.traffic.is_none() {
            // После ошибки пробуем снова не чаще раза в 30 секунд.
            if let Some((e, at)) = &self.traffic_error
                && now.duration_since(*at) < Duration::from_secs(30)
            {
                return NetStatus::Error(e.clone());
            }
            match crate::net::Traffic::start() {
                Ok(t) => {
                    self.traffic = Some(t);
                    self.traffic_error = None;
                }
                Err(e) => {
                    self.traffic_error = Some((e.clone(), now));
                    return NetStatus::Error(e);
                }
            }
        }
        NetStatus::Running
    }

    fn system_cpu(&mut self) -> f32 {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
            return 0.0;
        }
        let cur = (ft_to_u64(&idle), ft_to_u64(&kernel), ft_to_u64(&user));
        let r = match self.sys_prev {
            Some((i0, k0, u0)) => {
                let total = (cur.1 - k0) + (cur.2 - u0); // kernel включает idle
                let idle = cur.0 - i0;
                if total == 0 {
                    0.0
                } else {
                    (100.0 * (1.0 - idle as f64 / total as f64)).clamp(0.0, 100.0) as f32
                }
            }
            None => 0.0,
        };
        self.sys_prev = Some(cur);
        r
    }
}

fn memory() -> (u64, u64) {
    let mut m = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
        (m.ullTotalPhys, m.ullTotalPhys - m.ullAvailPhys)
    } else {
        (0, 0)
    }
}
