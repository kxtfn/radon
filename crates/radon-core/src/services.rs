//! Службы Windows: какие работают в каком процессе, полный список с настройками,
//! действия (запуск, остановка, перезапуск, тип запуска) и журнал изменений для отмены.
//!
//! Всё здесь синхронное: интерфейс зовёт эти функции из своего фонового потока.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService, ENUM_SERVICE_STATE,
    ENUM_SERVICE_STATUS_PROCESSW, ENUM_SERVICE_STATUSW, ENUM_SERVICE_TYPE, EnumDependentServicesW,
    EnumServicesStatusExW, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfig2W,
    QueryServiceConfigW, QueryServiceStatusEx, SC_ACTION_REBOOT, SC_ACTION_RESTART, SC_ACTION_RUN_COMMAND,
    SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE, SC_STATUS_PROCESS_INFO,
    SERVICE_ACCEPT_STOP, SERVICE_ACTIVE, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG, SERVICE_CONFIG,
    SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONFIG_FAILURE_ACTIONS,
    SERVICE_CONFIG_TRIGGER_INFO, SERVICE_CONTROL_STOP, SERVICE_DELAYED_AUTO_START_INFO, SERVICE_DEMAND_START,
    SERVICE_DESCRIPTIONW, SERVICE_DISABLED, SERVICE_DRIVER, SERVICE_ENUMERATE_DEPENDENTS, SERVICE_ERROR,
    SERVICE_FAILURE_ACTIONSW, SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_START,
    SERVICE_START_TYPE, SERVICE_STATE_ALL, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_TRIGGER,
    SERVICE_TRIGGER_INFO, SERVICE_WIN32, StartServiceW,
};
use windows::core::PCWSTR;

use crate::util::{err_text, from_pcwstr, from_wide, wide};

pub type ActionResult = Result<(), String>;

#[derive(Clone, Debug)]
pub struct SvcRef {
    /// Внутреннее имя (wuauserv)
    pub name: String,
    /// Отображаемое имя (Центр обновления Windows)
    pub display: String,
}

/// SC_HANDLE, который закрывается сам.
struct Sc(SC_HANDLE);

impl Drop for Sc {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn open_scm(access: u32) -> Result<Sc, String> {
    unsafe { OpenSCManagerW(None, None, access) }
        .map(Sc)
        .map_err(|e| err_text(&e))
}

fn open_svc(scm: &Sc, name: &str, access: u32) -> Result<Sc, String> {
    let w = wide(name);
    unsafe { OpenServiceW(scm.0, PCWSTR(w.as_ptr()), access) }
        .map(Sc)
        .map_err(|e| err_text(&e))
}

/// Буфер с выравниванием 8 байт (структуры SCM содержат указатели).
fn aligned(bytes: usize) -> Vec<u64> {
    vec![0u64; bytes.div_ceil(8).max(1)]
}

fn as_bytes(buf: &mut [u64]) -> &mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 8) }
}

/// Все службы одним вызовом `EnumServicesStatusExW` (с продолжением, если буфер мал).
fn enum_raw(
    scm: &Sc,
    kind: ENUM_SERVICE_TYPE,
    state: ENUM_SERVICE_STATE,
    mut f: impl FnMut(&ENUM_SERVICE_STATUS_PROCESSW),
) {
    let mut buf = aligned(64 * 1024);
    let mut resume = 0u32;
    unsafe {
        loop {
            let mut needed = 0u32;
            let mut count = 0u32;
            let r = EnumServicesStatusExW(
                scm.0,
                SC_ENUM_PROCESS_INFO,
                kind,
                state,
                Some(as_bytes(&mut buf)),
                &mut needed,
                &mut count,
                Some(&mut resume),
                None,
            );
            let items = std::slice::from_raw_parts(buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(), count as usize);
            items.iter().for_each(&mut f);
            match r {
                Ok(()) => break,
                Err(_) if needed > 0 => {
                    // ERROR_MORE_DATA: увеличиваем буфер и продолжаем с resume.
                    let want = (needed as usize).div_ceil(8) + 1024;
                    if want > buf.len() {
                        buf = vec![0; want];
                    }
                }
                Err(_) => break,
            }
        }
    }
}

/// PID → запущенные в нём службы.
pub fn running_by_pid() -> HashMap<u32, Vec<SvcRef>> {
    let mut map: HashMap<u32, Vec<SvcRef>> = HashMap::new();
    let Ok(scm) = open_scm(SC_MANAGER_ENUMERATE_SERVICE) else {
        return map;
    };
    enum_raw(&scm, SERVICE_WIN32, SERVICE_ACTIVE, |s| {
        let pid = s.ServiceStatusProcess.dwProcessId;
        if pid != 0 {
            map.entry(pid).or_default().push(SvcRef {
                name: unsafe { from_pcwstr(PCWSTR(s.lpServiceName.0)) },
                display: unsafe { from_pcwstr(PCWSTR(s.lpDisplayName.0)) },
            });
        }
    });
    for v in map.values_mut() {
        v.sort_by_key(|a| a.display.to_lowercase());
    }
    map
}

// ───────────────────────────── Типы ─────────────────────────────

/// Биты типа службы (`dwServiceType`).
pub mod kind {
    pub const KERNEL_DRIVER: u32 = 0x1;
    pub const FS_DRIVER: u32 = 0x2;
    pub const DRIVER: u32 = 0xB;
    pub const OWN_PROCESS: u32 = 0x10;
    pub const SHARE_PROCESS: u32 = 0x20;
    pub const USER_SERVICE: u32 = 0x40;
    pub const USER_INSTANCE: u32 = 0x80;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StartType {
    Boot,
    System,
    Auto,
    /// Автоматически, отложенный запуск
    Delayed,
    Manual,
    Disabled,
}

impl StartType {
    /// Что можно выставить из интерфейса (у драйверов Boot/System не меняем).
    pub const CHANGEABLE: [StartType; 4] = [
        StartType::Auto,
        StartType::Delayed,
        StartType::Manual,
        StartType::Disabled,
    ];

    /// Ключ для журнала.
    pub fn key(self) -> &'static str {
        match self {
            StartType::Boot => "boot",
            StartType::System => "system",
            StartType::Auto => "auto",
            StartType::Delayed => "delayed",
            StartType::Manual => "manual",
            StartType::Disabled => "disabled",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        Some(match s {
            "boot" => StartType::Boot,
            "system" => StartType::System,
            "auto" => StartType::Auto,
            "delayed" => StartType::Delayed,
            "manual" => StartType::Manual,
            "disabled" => StartType::Disabled,
            _ => return None,
        })
    }

    fn from_raw(start: u32, delayed: bool) -> Self {
        match start {
            0 => StartType::Boot,
            1 => StartType::System,
            2 if delayed => StartType::Delayed,
            2 => StartType::Auto,
            4 => StartType::Disabled,
            _ => StartType::Manual,
        }
    }

    /// Порядок сортировки: от «раньше всех» к «никогда».
    pub fn rank(self) -> u8 {
        match self {
            StartType::Boot => 0,
            StartType::System => 1,
            StartType::Auto => 2,
            StartType::Delayed => 3,
            StartType::Manual => 4,
            StartType::Disabled => 5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Stopped,
    Starting,
    Stopping,
    Running,
    Continuing,
    Pausing,
    Paused,
    Unknown,
}

impl State {
    fn from_raw(v: u32) -> Self {
        match v {
            1 => State::Stopped,
            2 => State::Starting,
            3 => State::Stopping,
            4 => State::Running,
            5 => State::Continuing,
            6 => State::Pausing,
            7 => State::Paused,
            _ => State::Unknown,
        }
    }

    pub fn is_pending(self) -> bool {
        matches!(
            self,
            State::Starting | State::Stopping | State::Continuing | State::Pausing
        )
    }

    /// Запущена (в том числе приостановлена или в переходе).
    pub fn is_active(self) -> bool {
        !matches!(self, State::Stopped | State::Unknown)
    }
}

/// Состояние службы из одного вызова `EnumServicesStatusExW`.
#[derive(Clone, Debug)]
pub struct SvcStatus {
    pub name: String,
    pub display: String,
    pub state: State,
    pub pid: u32,
    /// Биты [`kind`]
    pub kind: u32,
    /// Служба принимает команду «Остановить»
    pub can_stop: bool,
}

impl SvcStatus {
    pub fn is_driver(&self) -> bool {
        self.kind & kind::DRIVER != 0
    }
}

/// Состояние всех служб (и драйверов, если `drivers`).
pub fn enum_status(drivers: bool) -> Result<Vec<SvcStatus>, String> {
    let scm = open_scm(SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE)?;
    Ok(enum_status_with(&scm, drivers))
}

fn enum_status_with(scm: &Sc, drivers: bool) -> Vec<SvcStatus> {
    let kind = if drivers {
        ENUM_SERVICE_TYPE(SERVICE_WIN32.0 | SERVICE_DRIVER.0)
    } else {
        SERVICE_WIN32
    };
    let mut out = Vec::with_capacity(400);
    enum_raw(scm, kind, SERVICE_STATE_ALL, |s| {
        let st = &s.ServiceStatusProcess;
        out.push(SvcStatus {
            name: unsafe { from_pcwstr(PCWSTR(s.lpServiceName.0)) },
            display: unsafe { from_pcwstr(PCWSTR(s.lpDisplayName.0)) },
            state: State::from_raw(st.dwCurrentState.0),
            pid: st.dwProcessId,
            kind: st.dwServiceType.0,
            can_stop: st.dwControlsAccepted & SERVICE_ACCEPT_STOP != 0,
        });
    });
    out
}

// ───────────────────────────── Настройки ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerKind {
    DeviceArrival,
    IpAddress,
    DomainJoin,
    FirewallPort,
    GroupPolicy,
    NetworkEndpoint,
    /// Событие ETW или смена состояния системы
    Custom,
    Other(u32),
}

#[derive(Clone, Debug)]
pub struct Trigger {
    pub kind: TriggerKind,
    /// true — запускает службу, false — останавливает
    pub start: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailAction {
    None,
    Restart,
    Reboot,
    RunCommand,
}

#[derive(Clone, Debug, Default)]
pub struct Failure {
    /// Через сколько секунд без сбоев счётчик сбрасывается
    pub reset_secs: u32,
    /// Действие и задержка в мс для 1-го, 2-го и последующих сбоев
    pub actions: Vec<(FailAction, u32)>,
    pub command: String,
}

#[derive(Clone, Debug)]
pub struct SvcConfig {
    pub kind: u32,
    pub start: StartType,
    /// 0 — игнорировать, 1 — обычный, 2 — серьёзный, 3 — критический
    pub error_control: u32,
    /// Командная строка, как записана в настройках
    pub binary: String,
    /// Путь к исполняемому файлу (развёрнутый)
    pub image: String,
    pub group: String,
    /// Зависимости: имена служб; группы — с префиксом '+'
    pub deps: Vec<String>,
    pub account: String,
    pub description: String,
    pub triggers: Vec<Trigger>,
    pub failure: Failure,
    /// Настоящая DLL для служб внутри svchost
    pub service_dll: Option<String>,
}

unsafe fn config2(h: &Sc, level: SERVICE_CONFIG) -> Option<Vec<u64>> {
    unsafe {
        let mut needed = 0u32;
        let _ = QueryServiceConfig2W(h.0, level, None, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut buf = aligned(needed as usize);
        let len = needed as usize;
        let bytes = &mut as_bytes(&mut buf)[..len];
        QueryServiceConfig2W(h.0, level, Some(bytes), &mut needed).ok()?;
        Some(buf)
    }
}

/// Список строк, разделённых нулями и завершённых двумя нулями.
unsafe fn multi_sz(p: *const u16) -> Vec<String> {
    let mut out = vec![];
    if p.is_null() {
        return out;
    }
    unsafe {
        let mut cur = p;
        loop {
            let s = from_pcwstr(PCWSTR(cur));
            if s.is_empty() {
                break;
            }
            cur = cur.add(s.encode_utf16().count() + 1);
            out.push(s);
        }
    }
    out
}

fn config_of(scm: &Sc, name: &str) -> Result<SvcConfig, String> {
    let h = open_svc(scm, name, SERVICE_QUERY_CONFIG)?;
    unsafe {
        let mut needed = 0u32;
        let _ = QueryServiceConfigW(h.0, None, 0, &mut needed);
        if needed == 0 {
            return Err("QueryServiceConfig failed".into());
        }
        let mut buf = aligned(needed as usize);
        QueryServiceConfigW(h.0, Some(buf.as_mut_ptr().cast()), needed, &mut needed).map_err(|e| err_text(&e))?;
        let c = &*buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>();

        let delayed = config2(&h, SERVICE_CONFIG_DELAYED_AUTO_START_INFO)
            .map(|b| {
                (*b.as_ptr().cast::<SERVICE_DELAYED_AUTO_START_INFO>())
                    .fDelayedAutostart
                    .as_bool()
            })
            .unwrap_or(false);
        let description = config2(&h, SERVICE_CONFIG_DESCRIPTION)
            .map(|b| from_pcwstr(PCWSTR((*b.as_ptr().cast::<SERVICE_DESCRIPTIONW>()).lpDescription.0)))
            .unwrap_or_default();
        let triggers = config2(&h, SERVICE_CONFIG_TRIGGER_INFO)
            .map(|b| {
                let ti = &*b.as_ptr().cast::<SERVICE_TRIGGER_INFO>();
                if ti.pTriggers.is_null() {
                    return vec![];
                }
                std::slice::from_raw_parts(ti.pTriggers as *const SERVICE_TRIGGER, ti.cTriggers as usize)
                    .iter()
                    .map(|t| Trigger {
                        kind: match t.dwTriggerType.0 {
                            1 => TriggerKind::DeviceArrival,
                            2 => TriggerKind::IpAddress,
                            3 => TriggerKind::DomainJoin,
                            4 => TriggerKind::FirewallPort,
                            5 => TriggerKind::GroupPolicy,
                            6 => TriggerKind::NetworkEndpoint,
                            7 | 20 => TriggerKind::Custom,
                            n => TriggerKind::Other(n),
                        },
                        start: t.dwAction.0 == 1,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let failure = config2(&h, SERVICE_CONFIG_FAILURE_ACTIONS)
            .map(|b| {
                let fa = &*b.as_ptr().cast::<SERVICE_FAILURE_ACTIONSW>();
                let actions = if fa.lpsaActions.is_null() {
                    vec![]
                } else {
                    std::slice::from_raw_parts(fa.lpsaActions, fa.cActions as usize)
                        .iter()
                        .map(|a| {
                            let k = match a.Type {
                                SC_ACTION_RESTART => FailAction::Restart,
                                SC_ACTION_REBOOT => FailAction::Reboot,
                                SC_ACTION_RUN_COMMAND => FailAction::RunCommand,
                                _ => FailAction::None,
                            };
                            (k, a.Delay)
                        })
                        .collect()
                };
                Failure {
                    reset_secs: fa.dwResetPeriod,
                    actions,
                    command: from_pcwstr(PCWSTR(fa.lpCommand.0)),
                }
            })
            .unwrap_or_default();

        let kind = c.dwServiceType.0;
        let binary = from_pcwstr(PCWSTR(c.lpBinaryPathName.0));
        Ok(SvcConfig {
            kind,
            start: StartType::from_raw(c.dwStartType.0, delayed),
            error_control: c.dwErrorControl.0,
            image: image_path(&binary),
            binary,
            group: from_pcwstr(PCWSTR(c.lpLoadOrderGroup.0)),
            deps: multi_sz(c.lpDependencies.0),
            account: from_pcwstr(PCWSTR(c.lpServiceStartName.0)),
            description,
            triggers,
            failure,
            service_dll: service_dll(name, kind),
        })
    }
}

/// Настройки одной службы.
pub fn config(name: &str) -> Result<SvcConfig, String> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    config_of(&scm, name)
}

/// Полный список: состояние и настройки всех служб (ключ настроек — имя в нижнем регистре).
/// Около 300 служб читаются за 0,1–0,3 с, поэтому зовите из фонового потока.
pub fn load_all(drivers: bool) -> Result<(Vec<SvcStatus>, HashMap<String, SvcConfig>), String> {
    let scm = open_scm(SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE)?;
    let list = enum_status_with(&scm, drivers);
    let mut cfg = HashMap::with_capacity(list.len());
    for s in &list {
        if let Ok(c) = config_of(&scm, &s.name) {
            cfg.insert(s.name.to_lowercase(), c);
        }
    }
    Ok((list, cfg))
}

fn reg_string(subkey: &str, value: &str) -> Option<String> {
    let k = wide(subkey);
    let v = wide(value);
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(k.as_ptr()),
            PCWSTR(v.as_ptr()),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if r.is_err() {
        return None;
    }
    let s = from_wide(&buf);
    (!s.trim().is_empty()).then(|| normalize_path(&s))
}

/// `ServiceDll` из `Services\<имя>\Parameters` (или прямо из ключа службы).
/// У пользовательских служб (`CDPUserSvc_1a2b3`) — из ключа шаблона (`CDPUserSvc`).
fn service_dll(name: &str, kind: u32) -> Option<String> {
    let mut names = vec![name.to_string()];
    if kind & kind::USER_INSTANCE != 0
        && let Some((base, _)) = name.rsplit_once('_')
    {
        names.push(base.to_string());
    }
    names.iter().find_map(|n| {
        let key = format!("SYSTEM\\CurrentControlSet\\Services\\{n}");
        reg_string(&format!("{key}\\Parameters"), "ServiceDll").or_else(|| reg_string(&key, "ServiceDll"))
    })
}

fn windir() -> String {
    std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())
}

/// `%SystemRoot%\x` → `C:\Windows\x`. Неизвестные переменные остаются как есть.
pub fn expand_env(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) if j > 0 && !after[..j].contains(' ') => {
                let var = &after[..j];
                match std::env::var(var) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(var);
                        out.push('%');
                    }
                }
                rest = &after[j + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    (s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix))
        .then(|| &s[prefix.len()..])
}

/// Путь из настроек службы → обычный путь: `\SystemRoot\…`, `system32\…`, `\??\C:\…`, переменные.
pub fn normalize_path(p: &str) -> String {
    let p = expand_env(p.trim());
    let p = p.strip_prefix("\\??\\").unwrap_or(&p);
    if let Some(rest) = strip_prefix_ci(p, "\\SystemRoot\\") {
        return format!("{}\\{rest}", windir());
    }
    if strip_prefix_ci(p, "system32\\").is_some() || strip_prefix_ci(p, "SysWOW64\\").is_some() {
        return format!("{}\\{p}", windir());
    }
    p.to_string()
}

/// Исполняемый файл из командной строки службы: `"C:\a b\x.exe" /svc` → `C:\a b\x.exe`,
/// `C:\Windows\system32\svchost.exe -k netsvcs` → `…\svchost.exe`.
pub fn image_path(cmd: &str) -> String {
    let s = cmd.trim();
    if let Some(rest) = s.strip_prefix('"') {
        return normalize_path(rest.split('"').next().unwrap_or(rest));
    }
    // Нижний регистр только для ASCII — так индексы совпадают с исходной строкой.
    let low = s.to_ascii_lowercase();
    for ext in [".exe", ".sys"] {
        if let Some(i) = low.find(ext) {
            let end = i + ext.len();
            if end == s.len() || s[end..].starts_with(' ') {
                return normalize_path(&s[..end]);
            }
        }
    }
    normalize_path(s)
}

// ───────────────────────────── Зависимые ─────────────────────────────

unsafe fn dependents_of(h: &Sc, state: ENUM_SERVICE_STATE) -> Result<Vec<SvcRef>, String> {
    unsafe {
        let mut needed = 0u32;
        let mut count = 0u32;
        if EnumDependentServicesW(h.0, state, None, 0, &mut needed, &mut count).is_ok() {
            return Ok(vec![]); // зависимых нет
        }
        if needed == 0 {
            return Err("EnumDependentServices failed".into());
        }
        let mut buf = aligned(needed as usize);
        EnumDependentServicesW(
            h.0,
            state,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
            &mut count,
        )
        .map_err(|e| err_text(&e))?;
        let items = std::slice::from_raw_parts(buf.as_ptr().cast::<ENUM_SERVICE_STATUSW>(), count as usize);
        Ok(items
            .iter()
            .map(|s| SvcRef {
                name: from_pcwstr(PCWSTR(s.lpServiceName.0)),
                display: from_pcwstr(PCWSTR(s.lpDisplayName.0)),
            })
            .collect())
    }
}

/// Запущенные службы, которые (прямо или через другие) зависят от `name`.
/// Порядок — тот, в котором их нужно останавливать.
pub fn active_dependents(name: &str) -> Result<Vec<SvcRef>, String> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let h = open_svc(&scm, name, SERVICE_ENUMERATE_DEPENDENTS)?;
    unsafe { dependents_of(&h, SERVICE_ACTIVE) }
}

// ───────────────────────────── Действия ─────────────────────────────

fn status_of(h: &Sc) -> Result<SERVICE_STATUS_PROCESS, String> {
    let mut st = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0u32;
    let bytes = unsafe {
        std::slice::from_raw_parts_mut(
            (&mut st as *mut SERVICE_STATUS_PROCESS).cast::<u8>(),
            std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
        )
    };
    unsafe { QueryServiceStatusEx(h.0, SC_STATUS_PROCESS_INFO, Some(bytes), &mut needed) }.map_err(|e| err_text(&e))?;
    Ok(st)
}

const WAIT: Duration = Duration::from_secs(30);

fn wait_for(h: &Sc, want: State) -> ActionResult {
    let t0 = Instant::now();
    loop {
        let st = State::from_raw(status_of(h)?.dwCurrentState.0);
        if st == want {
            return Ok(());
        }
        if want == State::Running && st == State::Stopped && t0.elapsed() > Duration::from_millis(300) {
            return Err("The service stopped right after starting".into());
        }
        if t0.elapsed() > WAIT {
            return Err("The service did not respond in 30 seconds".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

const ERROR_SERVICE_ALREADY_RUNNING: i32 = 0x8007_0420_u32 as i32;
const ERROR_SERVICE_NOT_ACTIVE: i32 = 0x8007_0426_u32 as i32;

fn start_with(scm: &Sc, name: &str) -> ActionResult {
    let h = open_svc(scm, name, SERVICE_START | SERVICE_QUERY_STATUS)?;
    match unsafe { StartServiceW(h.0, None) } {
        Ok(()) => {}
        Err(e) if e.code().0 == ERROR_SERVICE_ALREADY_RUNNING => return Ok(()),
        Err(e) => return Err(err_text(&e)),
    }
    wait_for(&h, State::Running)
}

fn stop_one(scm: &Sc, name: &str) -> ActionResult {
    let h = open_svc(scm, name, SERVICE_STOP | SERVICE_QUERY_STATUS)?;
    if State::from_raw(status_of(&h)?.dwCurrentState.0) == State::Stopped {
        return Ok(());
    }
    let mut st = SERVICE_STATUS::default();
    match unsafe { ControlService(h.0, SERVICE_CONTROL_STOP, &mut st) } {
        Ok(()) => {}
        Err(e) if e.code().0 == ERROR_SERVICE_NOT_ACTIVE => return Ok(()),
        Err(e) => return Err(err_text(&e)),
    }
    wait_for(&h, State::Stopped)
}

/// Остановить службу. Запущенные зависимые службы останавливаются первыми.
/// Возвращает остановленные зависимые (в порядке остановки).
fn stop_with(scm: &Sc, name: &str) -> Result<Vec<SvcRef>, String> {
    let deps = {
        let h = open_svc(scm, name, SERVICE_ENUMERATE_DEPENDENTS)?;
        unsafe { dependents_of(&h, SERVICE_ACTIVE) }?
    };
    for d in &deps {
        stop_one(scm, &d.name).map_err(|e| format!("{}: {e}", d.display))?;
    }
    stop_one(scm, name)?;
    Ok(deps)
}

pub fn start(name: &str) -> ActionResult {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    start_with(&scm, name)
}

pub fn stop(name: &str) -> ActionResult {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    stop_with(&scm, name).map(|_| ())
}

/// Остановить и снова запустить; зависимые службы, которые работали, запускаются обратно.
pub fn restart(name: &str) -> ActionResult {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let deps = stop_with(&scm, name)?;
    start_with(&scm, name)?;
    let mut failed = vec![];
    for d in deps.iter().rev() {
        if start_with(&scm, &d.name).is_err() {
            failed.push(d.display.clone());
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Restarted, but these dependent services did not start: {}",
            failed.join(", ")
        ))
    }
}

fn read_start(h: &Sc) -> Result<StartType, String> {
    unsafe {
        let mut needed = 0u32;
        let _ = QueryServiceConfigW(h.0, None, 0, &mut needed);
        let mut buf = aligned(needed.max(64) as usize);
        QueryServiceConfigW(h.0, Some(buf.as_mut_ptr().cast()), needed, &mut needed).map_err(|e| err_text(&e))?;
        let c = &*buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        let delayed = config2(h, SERVICE_CONFIG_DELAYED_AUTO_START_INFO)
            .map(|b| {
                (*b.as_ptr().cast::<SERVICE_DELAYED_AUTO_START_INFO>())
                    .fDelayedAutostart
                    .as_bool()
            })
            .unwrap_or(false);
        Ok(StartType::from_raw(c.dwStartType.0, delayed))
    }
}

fn set_delayed(h: &Sc, on: bool) -> windows::core::Result<()> {
    let info = SERVICE_DELAYED_AUTO_START_INFO {
        fDelayedAutostart: on.into(),
    };
    unsafe {
        ChangeServiceConfig2W(
            h.0,
            SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
            Some((&info as *const SERVICE_DELAYED_AUTO_START_INFO).cast()),
        )
    }
}

fn apply_start(h: &Sc, old: StartType, new: StartType) -> ActionResult {
    let raw = match new {
        StartType::Auto | StartType::Delayed => SERVICE_AUTO_START,
        StartType::Manual => SERVICE_DEMAND_START,
        StartType::Disabled => SERVICE_DISABLED,
        StartType::Boot | StartType::System => return Err("Boot and system start types are not changed here".into()),
    };
    unsafe {
        ChangeServiceConfigW(
            h.0,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            SERVICE_START_TYPE(raw.0),
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
    }
    .map_err(|e| err_text(&e))?;
    match new {
        StartType::Delayed => set_delayed(h, true).map_err(|e| err_text(&e))?,
        StartType::Auto => set_delayed(h, false).map_err(|e| err_text(&e))?,
        // Флаг «отложенный» у не-автоматических служб не действует, но снимаем его, чтобы не путал.
        _ if old == StartType::Delayed => {
            let _ = set_delayed(h, false);
        }
        _ => {}
    }
    Ok(())
}

/// Итог смены типа запуска.
#[derive(Clone, Debug)]
pub struct Changed {
    pub old: StartType,
    /// Тип изменён, но записать журнал не удалось
    pub log_error: Option<String>,
}

/// Сменить тип запуска и записать прежний в журнал действий. Нужны права администратора.
pub fn set_start_type(name: &str, display: &str, new: StartType) -> Result<Changed, String> {
    set_start_type_in(&log_path(), name, display, new)
}

pub fn set_start_type_in(log: &Path, name: &str, display: &str, new: StartType) -> Result<Changed, String> {
    change(log, name, display, new, "set")
}

fn change(log: &Path, name: &str, display: &str, new: StartType, action: &str) -> Result<Changed, String> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let h = open_svc(&scm, name, SERVICE_QUERY_CONFIG | SERVICE_CHANGE_CONFIG)?;
    let old = read_start(&h)?;
    if old == new {
        return Ok(Changed { old, log_error: None });
    }
    apply_start(&h, old, new)?;
    let entry = LogEntry {
        time: now_iso(),
        action: action.to_string(),
        service: name.to_string(),
        display: display.to_string(),
        old,
        new,
    };
    Ok(Changed {
        old,
        log_error: append_log(log, &entry).err(),
    })
}

// ───────────────────────────── Журнал действий ─────────────────────────────

/// Запись журнала о смене типа запуска службы.
#[derive(Clone, Debug, PartialEq)]
pub struct LogEntry {
    /// Местное время «2026-12-15 14:03:22»
    pub time: String,
    /// "set" — изменение, "undo" — отмена предыдущего
    pub action: String,
    pub service: String,
    pub display: String,
    pub old: StartType,
    pub new: StartType,
}

const LOG_KIND: &str = "service_start_type";

/// `%APPDATA%\Radon\actions.log` — общий журнал действий (JSON по строке на запись).
pub fn log_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Radon").join("actions.log")
}

fn now_iso() -> String {
    match crate::util::filetime_to_local(crate::util::now_filetime()) {
        Some(t) => format!(
            "{}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        ),
        None => String::new(),
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn to_json(e: &LogEntry) -> String {
    format!(
        "{{\"time\":{},\"kind\":{},\"action\":{},\"service\":{},\"display\":{},\"old\":{},\"new\":{}}}",
        json_str(&e.time),
        json_str(LOG_KIND),
        json_str(&e.action),
        json_str(&e.service),
        json_str(&e.display),
        json_str(e.old.key()),
        json_str(e.new.key()),
    )
}

pub fn append_log(path: &Path, e: &LogEntry) -> Result<(), String> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    f.write_all(format!("{}\n", to_json(e)).as_bytes())
        .map_err(|e| e.to_string())
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

fn skip_ws(it: &mut Chars) {
    while it.peek().is_some_and(|c| c.is_whitespace()) {
        it.next();
    }
}

/// Строка JSON после открывающей кавычки.
fn json_string(it: &mut Chars) -> Option<String> {
    let mut s = String::new();
    loop {
        match it.next()? {
            '"' => return Some(s),
            '\\' => match it.next()? {
                'n' => s.push('\n'),
                'r' => s.push('\r'),
                't' => s.push('\t'),
                'b' => s.push('\u{8}'),
                'f' => s.push('\u{c}'),
                'u' => {
                    let hex: String = (0..4).filter_map(|_| it.next()).collect();
                    let v = u32::from_str_radix(&hex, 16).ok()?;
                    s.push(char::from_u32(v).unwrap_or('\u{fffd}'));
                }
                c => s.push(c),
            },
            c => s.push(c),
        }
    }
}

/// Разбор плоского JSON-объекта: строковые поля забираем, остальные (числа, вложенные) пропускаем.
/// Журнал общий с другими разделами, поэтому чужие строки не должны ломать разбор.
fn parse_flat(line: &str) -> Option<HashMap<String, String>> {
    let mut it = line.trim().chars().peekable();
    let mut map = HashMap::new();
    skip_ws(&mut it);
    if it.next()? != '{' {
        return None;
    }
    loop {
        skip_ws(&mut it);
        match it.next()? {
            '}' => return Some(map),
            ',' => continue,
            '"' => {}
            _ => return None,
        }
        let key = json_string(&mut it)?;
        skip_ws(&mut it);
        if it.next()? != ':' {
            return None;
        }
        skip_ws(&mut it);
        if it.peek() == Some(&'"') {
            it.next();
            map.insert(key, json_string(&mut it)?);
        } else {
            // Не строка: пропускаем до запятой или '}' на том же уровне.
            let mut depth = 0i32;
            loop {
                match it.peek()? {
                    ',' | '}' if depth == 0 => break,
                    '{' | '[' => depth += 1,
                    '}' | ']' => depth -= 1,
                    '"' => {
                        it.next();
                        json_string(&mut it)?;
                        continue;
                    }
                    _ => {}
                }
                it.next();
            }
        }
    }
}

fn parse_entry(line: &str) -> Option<LogEntry> {
    let m = parse_flat(line)?;
    if m.get("kind").map(String::as_str) != Some(LOG_KIND) {
        return None;
    }
    Some(LogEntry {
        time: m.get("time").cloned().unwrap_or_default(),
        action: m.get("action").cloned().unwrap_or_else(|| "set".into()),
        service: m.get("service")?.clone(),
        display: m.get("display").cloned().unwrap_or_default(),
        old: StartType::from_key(m.get("old")?)?,
        new: StartType::from_key(m.get("new")?)?,
    })
}

/// Записи о службах из журнала, по порядку.
pub fn read_log(path: &Path) -> Vec<LogEntry> {
    std::fs::read_to_string(path)
        .map(|s| s.lines().filter_map(parse_entry).collect())
        .unwrap_or_default()
}

/// Последнее изменение, которое ещё не отменено. Отмены складываются как стек:
/// каждая запись "undo" снимает одно предыдущее "set".
pub fn undoable(entries: &[LogEntry]) -> Option<&LogEntry> {
    let mut skip = 0usize;
    for e in entries.iter().rev() {
        if e.action == "undo" {
            skip += 1;
        } else if skip > 0 {
            skip -= 1;
        } else {
            return Some(e);
        }
    }
    None
}

/// Что вернёт кнопка «Отменить последнее изменение».
pub fn last_change() -> Option<LogEntry> {
    undoable(&read_log(&log_path())).cloned()
}

/// Вернуть прежний тип запуска из последней неотменённой записи. Возвращает эту запись.
pub fn undo_last() -> Result<LogEntry, String> {
    undo_last_in(&log_path())
}

pub fn undo_last_in(log: &Path) -> Result<LogEntry, String> {
    let entries = read_log(log);
    let e = undoable(&entries)
        .cloned()
        .ok_or_else(|| "Nothing to undo".to_string())?;
    let r = change(log, &e.service, &e.display, e.old, "undo")?;
    if r.old == e.old {
        // Тип уже был прежним (поменяли в другом месте): всё равно отмечаем отмену.
        let entry = LogEntry {
            time: now_iso(),
            action: "undo".into(),
            service: e.service.clone(),
            display: e.display.clone(),
            old: r.old,
            new: e.old,
        };
        append_log(log, &entry)?;
    } else if let Some(err) = r.log_error {
        return Err(format!("Restored, but the action log was not written: {err}"));
    }
    Ok(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_paths() {
        let w = windir();
        assert_eq!(
            image_path("C:\\Windows\\system32\\svchost.exe -k netsvcs -p"),
            "C:\\Windows\\system32\\svchost.exe"
        );
        assert_eq!(
            image_path("\"C:\\Program Files\\A B\\x.exe\" /svc"),
            "C:\\Program Files\\A B\\x.exe"
        );
        assert_eq!(
            image_path("\\SystemRoot\\System32\\drivers\\x.sys"),
            format!("{w}\\System32\\drivers\\x.sys")
        );
        assert_eq!(
            image_path("system32\\drivers\\y.sys"),
            format!("{w}\\system32\\drivers\\y.sys")
        );
        assert_eq!(image_path("\\??\\C:\\x\\z.sys"), "C:\\x\\z.sys");
        assert_eq!(expand_env("%SystemRoot%\\a"), format!("{w}\\a"));
        assert_eq!(expand_env("100% sure %NO_SUCH_VAR_X%"), "100% sure %NO_SUCH_VAR_X%");
    }

    #[test]
    fn log_roundtrip_and_undo_stack() {
        let e = |action: &str, svc: &str, old, new| LogEntry {
            time: "2026-12-15 10:00:00".into(),
            action: action.into(),
            service: svc.into(),
            display: "Тест \"кавычки\" \\ ok".into(),
            old,
            new,
        };
        let a = e("set", "A", StartType::Manual, StartType::Disabled);
        assert_eq!(parse_entry(&to_json(&a)), Some(a.clone()));
        // Чужие строки журнала пропускаются.
        assert_eq!(parse_entry("{\"kind\":\"startup\",\"x\":[1,{\"y\":2}],\"n\":3}"), None);
        assert_eq!(parse_entry("not json"), None);

        let b = e("set", "B", StartType::Auto, StartType::Manual);
        let ub = e("undo", "B", StartType::Manual, StartType::Auto);
        assert_eq!(undoable(&[a.clone(), b.clone()]).unwrap().service, "B");
        assert_eq!(undoable(&[a.clone(), b.clone(), ub.clone()]).unwrap().service, "A");
        let ua = e("undo", "A", StartType::Disabled, StartType::Manual);
        assert_eq!(undoable(&[a, b, ub, ua]), None);
    }

    #[test]
    fn list_and_config_read() {
        let (list, cfg) = load_all(false).expect("SCM");
        assert!(list.len() > 50, "too few services: {}", list.len());
        let rpc = cfg.get("rpcss").expect("RpcSs config");
        assert!(rpc.image.to_lowercase().ends_with("svchost.exe"));
        assert!(
            rpc.service_dll
                .as_deref()
                .is_some_and(|d| d.to_lowercase().ends_with("rpcss.dll"))
        );
    }

    /// Проверка записи на своей временной службе. Нужны права администратора и служба
    /// `RadonTestSvc` (создаётся вручную:
    /// `sc.exe create RadonTestSvc binPath= "C:\Windows\System32\cmd.exe /c exit" start= demand`).
    #[test]
    #[ignore]
    fn write_path_on_test_service() {
        let log = std::env::temp_dir().join(format!("radon-test-actions-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let name = "RadonTestSvc";
        assert_eq!(config(name).unwrap().start, StartType::Manual);
        for t in [StartType::Delayed, StartType::Auto, StartType::Disabled] {
            set_start_type_in(&log, name, "Radon test", t).unwrap();
            assert_eq!(config(name).unwrap().start, t);
        }
        assert_eq!(read_log(&log).len(), 3);
        // Отмена по стеку: Disabled → Auto → Delayed → Manual.
        for want in [StartType::Auto, StartType::Delayed, StartType::Manual] {
            undo_last_in(&log).unwrap();
            assert_eq!(config(name).unwrap().start, want);
        }
        assert!(undo_last_in(&log).is_err());
        assert!(active_dependents(name).unwrap().is_empty());
        let _ = std::fs::remove_file(&log);
    }
}
