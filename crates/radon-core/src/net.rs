//! Сеть процессов: соединения TCP/UDP, трафик по процессам (ETW) и обратный DNS.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_UDP6ROW_OWNER_PID,
    MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};

// ───────────────────────────── Соединения ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    Tcp,
    Udp,
}

#[derive(Clone, Debug)]
pub struct Conn {
    pub proto: Proto,
    pub local: SocketAddr,
    /// Для UDP и прослушивающих TCP-сокетов удалённой стороны нет.
    pub remote: Option<SocketAddr>,
    /// Состояние TCP (MIB_TCP_STATE), для UDP 0
    pub state: u32,
    pub pid: u32,
}

const AF_INET: u32 = 2;
const AF_INET6: u32 = 23;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

fn port(p: u32) -> u16 {
    u16::from_be(p as u16)
}

/// Таблица целиком: буфер с числом строк в начале и строками следом.
fn table(f: impl Fn(Option<*mut core::ffi::c_void>, &mut u32) -> u32) -> Option<Vec<u64>> {
    let mut size = 16 * 1024u32;
    for _ in 0..4 {
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        match f(Some(buf.as_mut_ptr().cast()), &mut size) {
            0 => return Some(buf),
            ERROR_INSUFFICIENT_BUFFER => size += 4096,
            _ => return None,
        }
    }
    None
}

unsafe fn rows<T: Copy>(buf: &[u64]) -> Vec<T> {
    unsafe {
        let base = buf.as_ptr().cast::<u8>();
        let n = std::ptr::read_unaligned(base.cast::<u32>()) as usize;
        // Строки идут сразу после dwNumEntries, выравнивание строк — 4 байта.
        let first = base.add(4);
        (0..n)
            .map(|i| std::ptr::read_unaligned(first.add(i * std::mem::size_of::<T>()).cast::<T>()))
            .collect()
    }
}

/// Все соединения системы. Дёшево (около 1 мс), вызывается только когда открыта вкладка «Сеть».
pub fn connections() -> Vec<Conn> {
    let mut out = Vec::new();
    unsafe {
        if let Some(b) = table(|p, s| GetExtendedTcpTable(p, s, false, AF_INET, TCP_TABLE_OWNER_PID_ALL, 0)) {
            for r in rows::<MIB_TCPROW_OWNER_PID>(&b) {
                let l = SocketAddr::new(Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes()).into(), port(r.dwLocalPort));
                let rem = SocketAddr::new(
                    Ipv4Addr::from(r.dwRemoteAddr.to_ne_bytes()).into(),
                    port(r.dwRemotePort),
                );
                out.push(Conn {
                    proto: Proto::Tcp,
                    local: l,
                    remote: (r.dwState != 2).then_some(rem),
                    state: r.dwState,
                    pid: r.dwOwningPid,
                });
            }
        }
        if let Some(b) = table(|p, s| GetExtendedTcpTable(p, s, false, AF_INET6, TCP_TABLE_OWNER_PID_ALL, 0)) {
            for r in rows::<MIB_TCP6ROW_OWNER_PID>(&b) {
                let l = SocketAddr::new(Ipv6Addr::from(r.ucLocalAddr).into(), port(r.dwLocalPort));
                let rem = SocketAddr::new(Ipv6Addr::from(r.ucRemoteAddr).into(), port(r.dwRemotePort));
                out.push(Conn {
                    proto: Proto::Tcp,
                    local: l,
                    remote: (r.dwState != 2).then_some(rem),
                    state: r.dwState,
                    pid: r.dwOwningPid,
                });
            }
        }
        if let Some(b) = table(|p, s| GetExtendedUdpTable(p, s, false, AF_INET, UDP_TABLE_OWNER_PID, 0)) {
            for r in rows::<MIB_UDPROW_OWNER_PID>(&b) {
                let l = SocketAddr::new(Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes()).into(), port(r.dwLocalPort));
                out.push(Conn {
                    proto: Proto::Udp,
                    local: l,
                    remote: None,
                    state: 0,
                    pid: r.dwOwningPid,
                });
            }
        }
        if let Some(b) = table(|p, s| GetExtendedUdpTable(p, s, false, AF_INET6, UDP_TABLE_OWNER_PID, 0)) {
            for r in rows::<MIB_UDP6ROW_OWNER_PID>(&b) {
                let l = SocketAddr::new(Ipv6Addr::from(r.ucLocalAddr).into(), port(r.dwLocalPort));
                out.push(Conn {
                    proto: Proto::Udp,
                    local: l,
                    remote: None,
                    state: 0,
                    pid: r.dwOwningPid,
                });
            }
        }
    }
    out
}

pub fn tcp_state_name(s: u32) -> &'static str {
    match s {
        1 => "Закрыто",
        2 => "Ожидает подключений",
        3 => "Подключается",
        4 => "Принимает подключение",
        5 => "Установлено",
        6 | 7 | 9 | 10 => "Закрывается",
        8 => "Ожидает закрытия",
        11 => "Завершено (TIME_WAIT)",
        12 => "Удаляется",
        _ => "—",
    }
}

/// Адрес, для которого нет смысла спрашивать DNS, и его описание.
pub fn special_address(ip: &IpAddr) -> Option<&'static str> {
    if ip.is_unspecified() {
        return Some("все адреса");
    }
    if ip.is_loopback() {
        return Some("этот компьютер");
    }
    match ip {
        IpAddr::V4(v) if v.is_private() || v.is_link_local() => Some("локальная сеть"),
        IpAddr::V6(v) if v.is_unicast_link_local() || (v.segments()[0] & 0xfe00) == 0xfc00 => Some("локальная сеть"),
        IpAddr::V4(v) if v.is_multicast() || v.is_broadcast() => Some("широковещательный"),
        IpAddr::V6(v) if v.is_multicast() => Some("широковещательный"),
        _ => None,
    }
}

// ───────────────────────────── Обратный DNS ─────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    Pending,
    Name(String),
    NotFound,
}

/// Обратный DNS в фоне: несколько потоков (запрос к неотвечающему серверу может висеть секунды),
/// результат кэшируется на всё время работы.
pub struct Resolver {
    tx: Sender<IpAddr>,
    cache: Arc<Mutex<HashMap<IpAddr, Lookup>>>,
}

impl Resolver {
    pub fn new(notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        wsa_init();
        let (tx, rx) = channel::<IpAddr>();
        let rx = Arc::new(Mutex::new(rx));
        let cache: Arc<Mutex<HashMap<IpAddr, Lookup>>> = Arc::default();
        for i in 0..3 {
            let rx = rx.clone();
            let cache = cache.clone();
            let notify = notify.clone();
            let _ = std::thread::Builder::new()
                .name(format!("radon-dns-{i}"))
                .spawn(move || {
                    loop {
                        let ip = match rx.lock().unwrap().recv() {
                            Ok(ip) => ip,
                            Err(_) => return,
                        };
                        let r = reverse(ip).map_or(Lookup::NotFound, Lookup::Name);
                        cache.lock().unwrap().insert(ip, r);
                        notify();
                    }
                });
        }
        Self { tx, cache }
    }

    pub fn lookup(&self, ip: IpAddr) -> Lookup {
        let mut c = self.cache.lock().unwrap();
        if let Some(v) = c.get(&ip) {
            return v.clone();
        }
        c.insert(ip, Lookup::Pending);
        let _ = self.tx.send(ip);
        Lookup::Pending
    }
}

fn wsa_init() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| unsafe {
        let mut d = windows::Win32::Networking::WinSock::WSADATA::default();
        let _ = windows::Win32::Networking::WinSock::WSAStartup(0x0202, &mut d);
    });
}

fn reverse(ip: IpAddr) -> Option<String> {
    use windows::Win32::Networking::WinSock::{
        AF_INET as WAF_INET, AF_INET6 as WAF_INET6, GetNameInfoW, IN_ADDR, IN_ADDR_0, IN6_ADDR, IN6_ADDR_0,
        NI_NAMEREQD, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6, socklen_t,
    };
    let mut host = [0u16; 1025];
    let r = unsafe {
        match ip {
            IpAddr::V4(v) => {
                let mut sa = SOCKADDR_IN {
                    sin_family: WAF_INET,
                    ..Default::default()
                };
                sa.sin_addr = IN_ADDR {
                    S_un: IN_ADDR_0 {
                        S_addr: u32::from_ne_bytes(v.octets()),
                    },
                };
                GetNameInfoW(
                    (&sa as *const SOCKADDR_IN).cast::<SOCKADDR>(),
                    socklen_t(std::mem::size_of::<SOCKADDR_IN>() as i32),
                    Some(&mut host),
                    None,
                    NI_NAMEREQD as i32,
                )
            }
            IpAddr::V6(v) => {
                let mut sa = SOCKADDR_IN6 {
                    sin6_family: WAF_INET6,
                    ..Default::default()
                };
                sa.sin6_addr = IN6_ADDR {
                    u: IN6_ADDR_0 { Byte: v.octets() },
                };
                GetNameInfoW(
                    (&sa as *const SOCKADDR_IN6).cast::<SOCKADDR>(),
                    socklen_t(std::mem::size_of::<SOCKADDR_IN6>() as i32),
                    Some(&mut host),
                    None,
                    NI_NAMEREQD as i32,
                )
            }
        }
    };
    (r == 0)
        .then(|| crate::util::from_wide(&host))
        .filter(|s| !s.is_empty())
}

// ───────────────────────────── Трафик (ETW) ─────────────────────────────

/// Накопленный трафик по PID с момента запуска наблюдения: (отправлено, принято), байты.
type Totals = HashMap<u32, (u64, u64)>;

fn totals() -> &'static Mutex<Totals> {
    static T: OnceLock<Mutex<Totals>> = OnceLock::new();
    T.get_or_init(Default::default)
}

/// Сессия ETW с провайдером Microsoft-Windows-Kernel-Network. Нужны права администратора.
/// Пока объект жив — идёт подсчёт; при удалении сессия останавливается.
pub struct Traffic {
    handle: u64,
    props: Vec<u64>,
}

const SESSION: &str = "Radon Network Traffic";
const KERNEL_NETWORK: windows::core::GUID = windows::core::GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88);

unsafe extern "system" fn on_event(rec: *mut windows::Win32::System::Diagnostics::Etw::EVENT_RECORD) {
    let r = unsafe { &*rec };
    // 10/26 TCP отправка, 11/27 TCP приём, 42/58 UDP отправка, 43/59 UDP приём (IPv4/IPv6).
    let send = match r.EventHeader.EventDescriptor.Id {
        10 | 26 | 42 | 58 => true,
        11 | 27 | 43 | 59 => false,
        _ => return,
    };
    if r.UserDataLength < 8 || r.UserData.is_null() {
        return;
    }
    // Данные события начинаются с полей PID (u32) и size (u32).
    let (pid, size) = unsafe {
        let p = r.UserData.cast::<u8>();
        (
            std::ptr::read_unaligned(p.cast::<u32>()),
            std::ptr::read_unaligned(p.add(4).cast::<u32>()),
        )
    };
    if let Ok(mut t) = totals().lock() {
        let e = t.entry(pid).or_default();
        if send {
            e.0 += size as u64;
        } else {
            e.1 += size as u64;
        }
    }
}

impl Traffic {
    fn properties() -> Vec<u64> {
        use windows::Win32::System::Diagnostics::Etw::{
            EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, WNODE_FLAG_TRACED_GUID,
        };
        let head = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
        let total = head + 1024;
        let mut buf = vec![0u64; total.div_ceil(8)];
        let p = unsafe { &mut *(buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES) };
        p.Wnode.BufferSize = total as u32;
        p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        p.Wnode.ClientContext = 1; // QPC
        p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        p.FlushTimer = 1;
        p.LoggerNameOffset = head as u32;
        buf
    }

    pub fn start() -> Result<Self, String> {
        use windows::Win32::System::Diagnostics::Etw::{
            CONTROLTRACE_HANDLE, ControlTraceW, EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_TRACE_CONTROL_STOP,
            EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES, EnableTraceEx2, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD,
            PROCESS_TRACE_MODE_REAL_TIME, ProcessTrace, StartTraceW,
        };
        use windows::core::{PCWSTR, PWSTR};

        let name = crate::util::wide(SESSION);
        unsafe {
            // Сессия могла остаться от прошлого запуска, если Radon закрыли аварийно.
            let mut old = Self::properties();
            let _ = ControlTraceW(
                CONTROLTRACE_HANDLE { Value: 0 },
                PCWSTR(name.as_ptr()),
                old.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>(),
                EVENT_TRACE_CONTROL_STOP,
            );

            let mut props = Self::properties();
            let mut h = CONTROLTRACE_HANDLE::default();
            let e = StartTraceW(
                &mut h,
                PCWSTR(name.as_ptr()),
                props.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>(),
            );
            if e.0 != 0 {
                return Err(crate::util::err_text(&windows::core::Error::from_hresult(
                    e.to_hresult(),
                )));
            }
            let e = EnableTraceEx2(
                h,
                &KERNEL_NETWORK,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                4,
                0x30,
                0,
                0,
                None,
            );
            if e.0 != 0 {
                let _ = ControlTraceW(h, PCWSTR::null(), props.as_mut_ptr().cast(), EVENT_TRACE_CONTROL_STOP);
                return Err(crate::util::err_text(&windows::core::Error::from_hresult(
                    e.to_hresult(),
                )));
            }

            totals().lock().unwrap().clear();
            let mut name2 = name.clone();
            let mut lf = EVENT_TRACE_LOGFILEW {
                LoggerName: PWSTR(name2.as_mut_ptr()),
                ..Default::default()
            };
            lf.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
            lf.Anonymous2.EventRecordCallback = Some(on_event);
            let th = OpenTraceW(&mut lf);
            if th.Value == u64::MAX {
                let _ = ControlTraceW(h, PCWSTR::null(), props.as_mut_ptr().cast(), EVENT_TRACE_CONTROL_STOP);
                return Err("не удалось открыть сессию ETW".into());
            }
            let _ = std::thread::Builder::new().name("radon-etw".into()).spawn(move || {
                let _keep = name2;
                let _ = ProcessTrace(&[th], None, None);
                let _ = windows::Win32::System::Diagnostics::Etw::CloseTrace(th);
            });
            Ok(Self { handle: h.Value, props })
        }
    }

    /// Накопленные байты по PID (отправлено, принято).
    pub fn totals(&self) -> Totals {
        totals().lock().map(|t| t.clone()).unwrap_or_default()
    }
}

impl Drop for Traffic {
    fn drop(&mut self) {
        use windows::Win32::System::Diagnostics::Etw::{CONTROLTRACE_HANDLE, ControlTraceW, EVENT_TRACE_CONTROL_STOP};
        unsafe {
            let _ = ControlTraceW(
                CONTROLTRACE_HANDLE { Value: self.handle },
                windows::core::PCWSTR::null(),
                self.props.as_mut_ptr().cast(),
                EVENT_TRACE_CONTROL_STOP,
            );
        }
    }
}

/// Процессы, у которых есть хотя бы одно соединение (для фильтров в будущем).
pub fn pids_with_connections(conns: &[Conn]) -> HashSet<u32> {
    conns.iter().map(|c| c.pid).collect()
}
