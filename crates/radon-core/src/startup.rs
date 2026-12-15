//! Автозагрузка: ключи Run/RunOnce, папки «Автозагрузка», задачи Планировщика
//! с триггерами «При входе» и «При запуске», автоматические службы не от Microsoft.
//!
//! Состояние «Вкл/Выкл» хранится там же, где его хранит стандартный диспетчер задач:
//! `...\Explorer\StartupApproved\Run|Run32|StartupFolder`. Записи `Run` чужих программ
//! не удаляются никогда — только отключаются.
//!
//! Перечисление и все изменения задач идут через COM, поэтому вызываются из фонового
//! потока: [`scan`] и [`with_com`] сами инициализируют COM (MTA) на своём потоке.

use std::collections::HashMap;

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, VARIANT_FALSE, VARIANT_TRUE,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY, REG_BINARY,
    REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
    RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW,
    QUERY_SERVICE_CONFIGW, QueryServiceConfig2W, QueryServiceConfigW, SC_ENUM_PROCESS_INFO, SC_HANDLE,
    SC_MANAGER_ENUMERATE_SERVICE, SERVICE_AUTO_START, SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
    SERVICE_CONFIG_DESCRIPTION, SERVICE_DELAYED_AUTO_START_INFO, SERVICE_DESCRIPTIONW, SERVICE_QUERY_CONFIG,
    SERVICE_RUNNING, SERVICE_STATE_ALL, SERVICE_WIN32,
};
use windows::Win32::System::TaskScheduler::{
    IRegisteredTask, ITaskFolder, ITaskService, TASK_CREATE, TASK_CREATE_OR_UPDATE, TASK_ENUM_HIDDEN,
    TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Shell::{
    FOLDERID_CommonStartup, FOLDERID_Startup, IShellLinkDataList, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    SLDF_HAS_DARWINID, ShellExecuteW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{BSTR, Interface, PCWSTR, PWSTR, w};

use crate::fileinfo::{self, SigInfo, SigStatus};
use crate::util::{err_text, from_wide, wide};

pub type ActionResult = Result<(), String>;

pub const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_ONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
pub const RUN_WOW: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_ONCE_WOW: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\RunOnce";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

// ───────────────────────────── Модель ─────────────────────────────

/// Откуда запускается элемент.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Значение в `...\Run` или `...\RunOnce`. `machine` — HKLM, `wow` — ветка WOW6432Node.
    Run { machine: bool, once: bool, wow: bool },
    /// Файл в папке «Автозагрузка». `common` — общая папка для всех пользователей.
    Folder { common: bool },
    /// Задача Планировщика с триггером «При входе» или «При запуске».
    Task,
    /// Служба с типом запуска «Автоматически».
    Service,
}

impl Kind {
    /// Для изменения нужны права администратора.
    pub fn needs_admin(self) -> bool {
        match self {
            Kind::Run { machine, .. } => machine,
            Kind::Folder { common } => common,
            Kind::Task | Kind::Service => true,
        }
    }

    /// Можно ли включать и выключать (как в стандартном диспетчере задач).
    pub fn toggleable(self) -> bool {
        match self {
            Kind::Run { once, .. } => !once,
            Kind::Folder { .. } | Kind::Task => true,
            Kind::Service => false,
        }
    }

    /// Ветка реестра и подраздел StartupApproved, где хранится состояние.
    fn approved(self) -> Option<(HKEY, &'static str)> {
        let hive = |m: bool| if m { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
        match self {
            Kind::Run { once: true, .. } | Kind::Task | Kind::Service => None,
            Kind::Run {
                machine, wow: false, ..
            } => Some((hive(machine), "Run")),
            Kind::Run { machine, wow: true, .. } => Some((hive(machine), "Run32")),
            Kind::Folder { common } => Some((hive(common), "StartupFolder")),
        }
    }

    /// Раздел реестра для Run/RunOnce (без улья).
    pub fn run_key(self) -> Option<&'static str> {
        match self {
            Kind::Run {
                once: false,
                wow: false,
                ..
            } => Some(RUN),
            Kind::Run {
                once: true, wow: false, ..
            } => Some(RUN_ONCE),
            Kind::Run {
                once: false, wow: true, ..
            } => Some(RUN_WOW),
            Kind::Run {
                once: true, wow: true, ..
            } => Some(RUN_ONCE_WOW),
            _ => None,
        }
    }
}

/// Триггеры задачи, которые относятся к автозагрузке.
#[derive(Clone, Debug, Default)]
pub struct TaskInfo {
    pub logon: bool,
    pub boot: bool,
    /// Задержка в секундах (из ISO 8601 вида PT30S)
    pub delay: Option<u64>,
    pub highest: bool,
    pub author: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub kind: Kind,
    /// Имя значения реестра, имя файла ярлыка, путь задачи (`\Папка\Имя`) или имя службы
    pub id: String,
    /// Отображаемое имя
    pub name: String,
    /// Полный путь источника: ключ реестра, папка, папка задачи, ключ службы
    pub location: String,
    /// Команда так, как она записана в источнике (для ярлыка — цель и параметры)
    pub command: String,
    /// Исполняемый файл (если удалось найти)
    pub path: Option<String>,
    /// Полный путь ярлыка (для папки «Автозагрузка»)
    pub shortcut: Option<String>,
    pub enabled: bool,
    /// Когда отключён (FILETIME из StartupApproved)
    pub disabled_at: Option<i64>,
    pub publisher: Option<String>,
    /// FileDescription из VERSIONINFO
    pub description: Option<String>,
    pub version: Option<String>,
    pub signature: Option<SigInfo>,
    /// Описание задачи или службы
    pub note: Option<String>,
    /// От чьего имени запускается (задачи, службы)
    pub user: Option<String>,
    pub task: Option<TaskInfo>,
    /// Компонент Windows (задачи в `\Microsoft\`)
    pub windows: bool,
    /// Процессы с этим exe, запущенные сейчас
    pub pids: Vec<u32>,
}

impl Entry {
    fn new(kind: Kind, id: String, name: String, location: String, command: String) -> Self {
        Self {
            kind,
            id,
            name,
            location,
            command,
            path: None,
            shortcut: None,
            enabled: true,
            disabled_at: None,
            publisher: None,
            description: None,
            version: None,
            signature: None,
            note: None,
            user: None,
            task: None,
            windows: false,
            pids: Vec::new(),
        }
    }

    /// Ключ реестра, который стоит открыть в редакторе реестра (Run и StartupApproved).
    pub fn registry_key(&self) -> Option<String> {
        match self.kind {
            Kind::Run { machine, .. } => self.kind.run_key().map(|k| format!("{}\\{k}", hive_name(machine))),
            Kind::Service => Some(format!(
                r"HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Services\{}",
                self.id
            )),
            _ => None,
        }
    }

    /// Ключ StartupApproved с состоянием этого элемента.
    pub fn approved_key(&self) -> Option<String> {
        let (hive, sub) = self.kind.approved()?;
        let machine = hive == HKEY_LOCAL_MACHINE;
        Some(format!("{}\\{APPROVED}\\{sub}", hive_name(machine)))
    }
}

pub fn hive_name(machine: bool) -> &'static str {
    if machine {
        "HKEY_LOCAL_MACHINE"
    } else {
        "HKEY_CURRENT_USER"
    }
}

#[derive(Default)]
pub struct Scan {
    pub entries: Vec<Entry>,
    /// Что не удалось прочитать (по-английски, для журнала и подсказки)
    pub errors: Vec<String>,
}

// ───────────────────────── StartupApproved ─────────────────────────

/// Первый байт чётный — включено, нечётный — выключено. Нет значения — включено.
pub fn approved_enabled(data: &[u8]) -> bool {
    data.first().is_none_or(|b| b % 2 == 0)
}

/// Время отключения из значения StartupApproved (байты 4..12, FILETIME).
pub fn approved_time(data: &[u8]) -> Option<i64> {
    if approved_enabled(data) || data.len() < 12 {
        return None;
    }
    let ft = i64::from_le_bytes(data[4..12].try_into().ok()?);
    (ft > 0).then_some(ft)
}

/// Значение StartupApproved, как его пишет стандартный диспетчер задач:
/// включено — `02 00 … 00`, выключено — `03 00 00 00` и текущее время (FILETIME).
pub fn approved_bytes(enabled: bool, now: i64) -> [u8; 12] {
    let mut b = [0u8; 12];
    if enabled {
        b[0] = 2;
    } else {
        b[0] = 3;
        b[4..12].copy_from_slice(&now.to_le_bytes());
    }
    b
}

// ───────────────────────────── Реестр ─────────────────────────────

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open_key(root: HKEY, path: &str, access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Option<Key> {
    let p = wide(path);
    let mut h = HKEY::default();
    let r = unsafe { RegOpenKeyExW(root, PCWSTR(p.as_ptr()), None, access | KEY_WOW64_64KEY, &mut h) };
    (r == ERROR_SUCCESS).then_some(Key(h))
}

fn create_key(root: HKEY, path: &str) -> Result<Key, String> {
    let p = wide(path);
    let mut h = HKEY::default();
    let r = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(p.as_ptr()),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            None,
            &mut h,
            None,
        )
    };
    if r == ERROR_SUCCESS {
        Ok(Key(h))
    } else {
        Err(err_text(&windows::core::Error::from(r.to_hresult())))
    }
}

/// Все значения раздела: (имя, тип, данные).
fn values(key: &Key) -> Vec<(String, REG_VALUE_TYPE, Vec<u8>)> {
    let mut out = Vec::new();
    let (mut count, mut max_name, mut max_data) = (0u32, 0u32, 0u32);
    let r = unsafe {
        RegQueryInfoKeyW(
            key.0,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&mut count),
            Some(&mut max_name),
            Some(&mut max_data),
            None,
            None,
        )
    };
    if r != ERROR_SUCCESS {
        return out;
    }
    let mut name = vec![0u16; max_name as usize + 1];
    let mut data = vec![0u8; max_data as usize + 2];
    for i in 0..count {
        let mut nlen = name.len() as u32;
        let mut dlen = data.len() as u32;
        let mut ty = 0u32;
        let r = unsafe {
            RegEnumValueW(
                key.0,
                i,
                Some(PWSTR(name.as_mut_ptr())),
                &mut nlen,
                None,
                Some(&mut ty),
                Some(data.as_mut_ptr()),
                Some(&mut dlen),
            )
        };
        if r == ERROR_NO_MORE_ITEMS {
            break;
        }
        if r != ERROR_SUCCESS {
            continue;
        }
        out.push((
            String::from_utf16_lossy(&name[..nlen as usize]),
            REG_VALUE_TYPE(ty),
            data[..dlen as usize].to_vec(),
        ));
    }
    out
}

fn reg_string(data: &[u8]) -> String {
    let w: Vec<u16> = data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    from_wide(&w)
}

fn set_value(key: &Key, name: &str, ty: REG_VALUE_TYPE, data: &[u8]) -> ActionResult {
    let n = wide(name);
    let r = unsafe { RegSetValueExW(key.0, PCWSTR(n.as_ptr()), None, ty, Some(data)) };
    if r == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(err_text(&windows::core::Error::from(r.to_hresult())))
    }
}

fn set_string(key: &Key, name: &str, value: &str) -> ActionResult {
    let v = wide(value);
    let bytes = unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), v.len() * 2) };
    set_value(key, name, REG_SZ, bytes)
}

fn delete_value(root: HKEY, path: &str, name: &str) -> ActionResult {
    let Some(key) = open_key(root, path, KEY_SET_VALUE) else {
        return Ok(());
    };
    let n = wide(name);
    let r = unsafe { RegDeleteValueW(key.0, PCWSTR(n.as_ptr())) };
    if r == ERROR_SUCCESS || r == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(err_text(&windows::core::Error::from(r.to_hresult())))
    }
}

fn read_string(root: HKEY, path: &str, name: &str) -> Option<String> {
    let key = open_key(root, path, KEY_QUERY_VALUE)?;
    let n = wide(name);
    let mut size = 0u32;
    unsafe {
        if RegQueryValueExW(key.0, PCWSTR(n.as_ptr()), None, None, None, Some(&mut size)) != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u8; size as usize + 2];
        let mut size = buf.len() as u32;
        if RegQueryValueExW(
            key.0,
            PCWSTR(n.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        ) != ERROR_SUCCESS
        {
            return None;
        }
        Some(reg_string(&buf[..size as usize]))
    }
}

/// Состояния из StartupApproved: (HKLM?, подраздел) → имя → данные.
type Approved = HashMap<(bool, &'static str), HashMap<String, Vec<u8>>>;

fn read_approved() -> Approved {
    let mut map = Approved::new();
    for machine in [false, true] {
        let root = if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
        for sub in ["Run", "Run32", "StartupFolder"] {
            let mut m = HashMap::new();
            if let Some(k) = open_key(root, &format!("{APPROVED}\\{sub}"), KEY_READ) {
                for (name, ty, data) in values(&k) {
                    if ty == REG_BINARY {
                        m.insert(name.to_lowercase(), data);
                    }
                }
            }
            map.insert((machine, sub), m);
        }
    }
    map
}

fn apply_approved(e: &mut Entry, approved: &Approved) {
    let Some((hive, sub)) = e.kind.approved() else { return };
    let machine = hive == HKEY_LOCAL_MACHINE;
    if let Some(data) = approved.get(&(machine, sub)).and_then(|m| m.get(&e.id.to_lowercase())) {
        e.enabled = approved_enabled(data);
        e.disabled_at = approved_time(data);
    }
}

/// Включить или выключить элемент Run или папки «Автозагрузка» (запись в StartupApproved).
fn set_approved(kind: Kind, id: &str, enabled: bool) -> ActionResult {
    let (root, sub) = kind.approved().ok_or("This entry cannot be switched off")?;
    let key = create_key(root, &format!("{APPROVED}\\{sub}"))?;
    set_value(
        &key,
        id,
        REG_BINARY,
        &approved_bytes(enabled, crate::util::now_filetime()),
    )
}

// ─────────────────────────── Команды и пути ───────────────────────────

pub fn expand_env(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let src = wide(s);
    unsafe {
        let n = windows::Win32::System::Environment::ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), None);
        if n == 0 {
            return s.to_string();
        }
        let mut buf = vec![0u16; n as usize + 1];
        let n = windows::Win32::System::Environment::ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), Some(&mut buf));
        if n == 0 { s.to_string() } else { from_wide(&buf) }
    }
}

/// Файл по имени без папки: как его найдёт Windows (папка System32, Windows, PATH).
fn search_path(name: &str) -> Option<String> {
    let n = wide(name);
    let mut buf = vec![0u16; 1024];
    let len = unsafe {
        windows::Win32::Storage::FileSystem::SearchPathW(
            PCWSTR::null(),
            PCWSTR(n.as_ptr()),
            w!(".exe"),
            Some(&mut buf),
            None,
        )
    } as usize;
    (len > 0 && len < buf.len()).then(|| from_wide(&buf))
}

fn is_file(p: &str) -> bool {
    std::path::Path::new(p).is_file()
}

/// Разделяет командную строку на программу и параметры, как это делает CreateProcess:
/// путь в кавычках — до закрывающей кавычки; без кавычек — самый короткий существующий
/// префикс до пробела (с `.exe` или без), иначе первое слово.
pub fn split_command(cmd: &str) -> (String, String) {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        return match rest.find('"') {
            Some(i) => (rest[..i].to_string(), rest[i + 1..].trim().to_string()),
            None => (rest.to_string(), String::new()),
        };
    }
    let spaces: Vec<usize> = cmd.char_indices().filter(|c| c.1 == ' ').map(|c| c.0).collect();
    for &i in &spaces {
        let cand = expand_env(&cmd[..i]);
        if cand.contains('\\') && (is_file(&cand) || is_file(&format!("{cand}.exe"))) {
            return (cmd[..i].to_string(), cmd[i + 1..].trim().to_string());
        }
    }
    match cmd.split_once(' ') {
        Some((a, b)) if !std::path::Path::new(&expand_env(cmd)).is_file() => (a.to_string(), b.trim().to_string()),
        _ => (cmd.to_string(), String::new()),
    }
}

/// Полный путь к файлу программы из командной строки.
pub fn resolve_program(program: &str) -> Option<String> {
    let p = expand_env(program.trim().trim_matches('"'));
    if p.is_empty() {
        return None;
    }
    if p.contains('\\') || p.contains('/') {
        if is_file(&p) {
            return Some(p);
        }
        let exe = format!("{p}.exe");
        if is_file(&exe) {
            return Some(exe);
        }
        // Путь из 32-битной программы: System32 → SysWOW64 для неё, а для нас файл в Sysnative не нужен.
        return None;
    }
    search_path(&p)
}

/// Берёт строку в кавычки, если в ней есть пробелы или её надо отделить от параметров.
pub fn quote(s: &str) -> String {
    format!("\"{}\"", s.trim_matches('"'))
}

/// Как Windows запустит файл: программа, параметры и итоговая строка команды.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: String,
    pub command: String,
}

/// Итоговая команда для файла `file` с параметрами `args`.
/// `.ps1` запускается через PowerShell, остальное — напрямую, путь всегда в кавычках.
pub fn build_command(file: &str, args: &str) -> Launch {
    let file = file.trim().trim_matches('"');
    let args = args.trim();
    let ext = std::path::Path::new(file)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let (program, args) = if ext == "ps1" {
        let mut a = format!("-NoProfile -ExecutionPolicy Bypass -File {}", quote(file));
        if !args.is_empty() {
            a.push(' ');
            a.push_str(args);
        }
        ("powershell.exe".to_string(), a)
    } else {
        (file.to_string(), args.to_string())
    };
    let prog_q = if program.contains(['\\', ' ']) {
        quote(&program)
    } else {
        program.clone()
    };
    let command = if args.is_empty() {
        prog_q
    } else {
        format!("{prog_q} {args}")
    };
    Launch { program, args, command }
}

// ─────────────────────────────── COM ───────────────────────────────

/// COM на время жизни значения.
pub struct Com(bool);

impl Com {
    /// MTA для фоновых потоков.
    pub fn mta() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
    /// STA для потока интерфейса (диалог выбора файла).
    pub fn sta() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// Выполнить `f` в отдельном потоке с COM (MTA) и дождаться результата.
pub fn with_com<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .name("radon-startup-com".into())
        .spawn(move || {
            let _com = Com::mta();
            f()
        })
        .expect("startup thread")
        .join()
        .expect("startup thread panicked")
}

/// Цель ярлыка: (программа, параметры, рабочая папка). Нужен инициализированный COM.
pub fn resolve_shortcut(lnk: &str) -> Option<(String, String, String)> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        let p = wide(lnk);
        pf.Load(PCWSTR(p.as_ptr()), STGM_READ).ok()?;
        // Ярлык установщика MSI («рекламируемый»): GetPath возвращает не программу, а иконку.
        if let Ok(dl) = link.cast::<IShellLinkDataList>()
            && let Ok(flags) = dl.GetFlags()
            && flags & SLDF_HAS_DARWINID.0 as u32 != 0
        {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let _ = link.GetPath(&mut buf, std::ptr::null_mut(), 0);
        let target = from_wide(&buf);
        let mut args = vec![0u16; 2048];
        let _ = link.GetArguments(&mut args);
        let mut dir = vec![0u16; 1024];
        let _ = link.GetWorkingDirectory(&mut dir);
        Some((target, from_wide(&args), from_wide(&dir)))
    }
}

fn known_folder(id: &windows::core::GUID) -> Option<String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Папка «Автозагрузка»: пользователя или общая.
pub fn startup_folder(common: bool) -> Option<String> {
    known_folder(if common {
        &FOLDERID_CommonStartup
    } else {
        &FOLDERID_Startup
    })
}

fn variant_i4(v: i32) -> VARIANT {
    let mut var = VARIANT::default();
    unsafe {
        let inner = &mut *var.Anonymous.Anonymous;
        inner.vt = VT_I4;
        inner.Anonymous.lVal = v;
    }
    var
}

fn task_service() -> windows::core::Result<ITaskService> {
    unsafe {
        let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let e = VARIANT::default();
        s.Connect(&e, &e, &e, &e)?;
        Ok(s)
    }
}

// ───────────────────────────── Перечисление ─────────────────────────────

/// Перечислить всё. Вызывается в фоновом потоке; COM инициализируется здесь же.
pub fn scan() -> Scan {
    let _com = Com::mta();
    let mut scan = Scan::default();
    let approved = read_approved();

    for machine in [false, true] {
        let root = if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
        for (wow, once) in [(false, false), (false, true), (true, false), (true, true)] {
            let kind = Kind::Run { machine, once, wow };
            let path = kind.run_key().unwrap_or(RUN);
            let Some(key) = open_key(root, path, KEY_READ) else {
                continue;
            };
            for (name, ty, data) in values(&key) {
                if ty != REG_SZ && ty != REG_EXPAND_SZ {
                    continue;
                }
                let cmd = reg_string(&data);
                if name.is_empty() && cmd.trim().is_empty() {
                    continue;
                }
                let mut e = Entry::new(
                    kind,
                    name.clone(),
                    name,
                    format!("{}\\{path}", hive_name(machine)),
                    cmd.clone(),
                );
                let (prog, _) = split_command(&cmd);
                e.path = resolve_program(&prog);
                apply_approved(&mut e, &approved);
                scan.entries.push(e);
            }
        }
    }

    for common in [false, true] {
        let Some(dir) = startup_folder(common) else { continue };
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for f in rd.flatten() {
            let fname = f.file_name().to_string_lossy().to_string();
            let full = f.path().to_string_lossy().to_string();
            if fname.eq_ignore_ascii_case("desktop.ini") || !f.path().is_file() {
                continue;
            }
            let stem = std::path::Path::new(&fname)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| fname.clone());
            let is_lnk = fname.to_lowercase().ends_with(".lnk");
            let (command, path) = if is_lnk {
                match resolve_shortcut(&full) {
                    Some((target, args, _)) if !target.is_empty() => {
                        let c = build_command(&target, &args).command;
                        (c, is_file(&target).then_some(target))
                    }
                    _ => (quote(&full), None),
                }
            } else {
                (quote(&full), Some(full.clone()))
            };
            let mut e = Entry::new(Kind::Folder { common }, fname, stem, dir.clone(), command);
            e.path = path;
            e.shortcut = Some(full);
            apply_approved(&mut e, &approved);
            scan.entries.push(e);
        }
    }

    match scan_tasks(&mut scan.entries) {
        Ok(()) => {}
        Err(e) => scan.errors.push(format!("Task Scheduler: {}", err_text(&e))),
    }
    scan_services(&mut scan.entries);

    // Издатель, описание, версия, подпись — по файлу (с кэшем по пути).
    for e in &mut scan.entries {
        let Some(p) = e.path.clone() else { continue };
        if e.kind == Kind::Service && e.publisher.is_some() {
            // уже заполнено при отборе служб
        } else if let Some(v) = fileinfo::version_info_cached(&p) {
            // Бывает «TODO: <Company name>» из шаблона проекта — это не издатель.
            e.publisher = v
                .company
                .clone()
                .filter(|s| !s.trim().is_empty() && !s.starts_with("TODO"));
            e.description = v.description.clone().filter(|s| !s.trim().is_empty());
            e.version = v.version.clone();
        }
        let sig = fileinfo::signature_cached(&p);
        if e.publisher.is_none()
            && sig.status == SigStatus::Valid
            && let Some(s) = &sig.signer
        {
            e.publisher = Some(s.clone());
        }
        e.signature = Some(sig);
    }

    mark_running(&mut scan.entries);
    scan.entries.sort_by_key(|a| a.name.to_lowercase());
    scan
}

/// Значение XML-элемента `<tag>…</tag>` (первое вхождение) с раскрытыми сущностями.
fn xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let s = xml.find(&open)? + open.len();
    let e = xml[s..].find(&close)? + s;
    Some(xml_unescape(&xml[s..e]))
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// ISO 8601 «PT1M30S» → секунды.
pub fn parse_duration(s: &str) -> Option<u64> {
    let t = s.trim().strip_prefix('P')?;
    let (days, time) = match t.split_once('T') {
        Some((d, t)) => (d, t),
        None => (t, ""),
    };
    let mut total = 0u64;
    let mut num = String::new();
    for c in days.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else if c == 'D' {
            total += num.parse::<u64>().ok()? * 86400;
            num.clear();
        } else {
            return None;
        }
    }
    for c in time.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else {
            let n = num.parse::<u64>().ok()?;
            num.clear();
            total += match c {
                'H' => n * 3600,
                'M' => n * 60,
                'S' => n,
                _ => return None,
            };
        }
    }
    Some(total)
}

fn account_name(id: &str) -> String {
    match id {
        "S-1-5-18" => "SYSTEM".into(),
        "S-1-5-19" => "LOCAL SERVICE".into(),
        "S-1-5-20" => "NETWORK SERVICE".into(),
        "S-1-5-32-545" => "Users".into(),
        "S-1-5-32-544" => "Administrators".into(),
        "S-1-5-4" => "INTERACTIVE".into(),
        other if other.starts_with("S-1-") => sid_to_name(other).unwrap_or_else(|| other.to_string()),
        other => other.to_string(),
    }
}

fn sid_to_name(sid: &str) -> Option<String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows::Win32::Security::PSID;
    let w = wide(sid);
    unsafe {
        let mut p = PSID::default();
        ConvertStringSidToSidW(PCWSTR(w.as_ptr()), &mut p).ok()?;
        let r = crate::procinfo::sid_name(p).map(|(_, full)| full);
        let _ = LocalFree(Some(HLOCAL(p.0)));
        r
    }
}

fn scan_tasks(out: &mut Vec<Entry>) -> windows::core::Result<()> {
    let svc = task_service()?;
    let root = unsafe { svc.GetFolder(&BSTR::from("\\"))? };
    let mut stack = vec![root];
    while let Some(folder) = stack.pop() {
        unsafe {
            if let Ok(subs) = folder.GetFolders(0) {
                let n = subs.Count().unwrap_or(0);
                for i in 1..=n {
                    if let Ok(f) = subs.get_Item(&variant_i4(i)) {
                        stack.push(f);
                    }
                }
            }
            let Ok(tasks) = folder.GetTasks(TASK_ENUM_HIDDEN.0) else {
                continue;
            };
            let n = tasks.Count().unwrap_or(0);
            for i in 1..=n {
                let Ok(t) = tasks.get_Item(&variant_i4(i)) else {
                    continue;
                };
                if let Some(e) = task_entry(&t) {
                    out.push(e);
                }
            }
        }
    }
    Ok(())
}

unsafe fn task_entry(t: &IRegisteredTask) -> Option<Entry> {
    let xml = unsafe { t.Xml() }.ok()?.to_string();
    let logon = xml.contains("<LogonTrigger");
    let boot = xml.contains("<BootTrigger");
    if !logon && !boot {
        return None;
    }
    let path = unsafe { t.Path() }.ok()?.to_string();
    let name = unsafe { t.Name() }.ok()?.to_string();
    let enabled = unsafe { t.Enabled() }.map(|v| v.as_bool()).unwrap_or(true);
    let folder = match path.rfind('\\') {
        Some(0) | None => "\\".to_string(),
        Some(i) => path[..i].to_string(),
    };
    let (command, prog) = if let Some(exec) = xml.find("<Exec>").map(|i| &xml[i..]) {
        let cmd = xml_tag(exec, "Command").unwrap_or_default();
        let args = xml_tag(exec, "Arguments").unwrap_or_default();
        let c = if args.is_empty() {
            build_command(&cmd, "").command
        } else {
            format!("{} {args}", build_command(&cmd, "").command)
        };
        (c, Some(cmd))
    } else if let Some(h) = xml.find("<ComHandler>").map(|i| &xml[i..]) {
        (
            format!("COM handler {}", xml_tag(h, "ClassId").unwrap_or_default()),
            None,
        )
    } else {
        (String::new(), None)
    };
    let delay = ["LogonTrigger", "BootTrigger"].iter().find_map(|tag| {
        let s = xml.find(&format!("<{tag}"))?;
        let e = xml[s..].find(&format!("</{tag}>"))? + s;
        xml_tag(&xml[s..e], "Delay").and_then(|d| parse_duration(&d))
    });
    let principal = xml.find("<Principal ").map(|i| &xml[i..]).unwrap_or("");
    let user = xml_tag(principal, "UserId")
        .or_else(|| xml_tag(principal, "GroupId"))
        .map(|u| account_name(&u));
    let mut e = Entry::new(Kind::Task, path.clone(), name, folder, command);
    e.enabled = enabled;
    e.path = prog.and_then(|p| resolve_program(&p));
    e.note = xml_tag(&xml, "Description").filter(|s| !s.trim().is_empty() && !s.starts_with('$'));
    e.user = user;
    e.windows = path.to_lowercase().starts_with("\\microsoft\\");
    e.task = Some(TaskInfo {
        logon,
        boot,
        delay: delay.filter(|d| *d > 0),
        highest: principal.contains("<RunLevel>HighestAvailable</RunLevel>"),
        author: xml_tag(&xml, "Author").filter(|s| !s.starts_with('$')),
    });
    Some(e)
}

struct Scm(SC_HANDLE);

impl Drop for Scm {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn is_microsoft(company: Option<&str>, sig: Option<&SigInfo>) -> bool {
    let ms = |s: &str| s.to_lowercase().contains("microsoft");
    company.is_some_and(ms) || sig.and_then(|s| s.signer.as_deref()).is_some_and(ms)
}

fn scan_services(out: &mut Vec<Entry>) {
    unsafe {
        let Ok(scm) = OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE) else {
            return;
        };
        let scm = Scm(scm);
        let mut buf: Vec<u64> = vec![0; 64 * 1024 / 8];
        let mut resume = 0u32;
        let mut list: Vec<(String, String, u32, bool)> = Vec::new();
        loop {
            let mut needed = 0u32;
            let mut count = 0u32;
            let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 8);
            let r = EnumServicesStatusExW(
                scm.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                Some(bytes),
                &mut needed,
                &mut count,
                Some(&mut resume),
                None,
            );
            let items = std::slice::from_raw_parts(buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(), count as usize);
            for s in items {
                let st = &s.ServiceStatusProcess;
                list.push((
                    crate::util::from_pcwstr(PCWSTR(s.lpServiceName.0)),
                    crate::util::from_pcwstr(PCWSTR(s.lpDisplayName.0)),
                    st.dwProcessId,
                    st.dwCurrentState == SERVICE_RUNNING,
                ));
            }
            match r {
                Ok(()) => break,
                Err(_) if needed > 0 => {
                    let want = (needed as usize).div_ceil(8) + 1024;
                    if want > buf.len() {
                        buf = vec![0; want];
                    }
                }
                Err(_) => break,
            }
        }
        drop(buf);

        let mut cfg: Vec<u64> = vec![0; 8 * 1024 / 8];
        for (name, display, pid, running) in list {
            let n = wide(&name);
            let Ok(h) = OpenServiceW(scm.0, PCWSTR(n.as_ptr()), SERVICE_QUERY_CONFIG) else {
                continue;
            };
            let h = Scm(h);
            let mut needed = 0u32;
            let qc = cfg.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
            if QueryServiceConfigW(h.0, Some(qc), (cfg.len() * 8) as u32, &mut needed).is_err() {
                if needed as usize <= cfg.len() * 8 {
                    continue;
                }
                cfg = vec![0; (needed as usize).div_ceil(8)];
                let qc = cfg.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
                if QueryServiceConfigW(h.0, Some(qc), (cfg.len() * 8) as u32, &mut needed).is_err() {
                    continue;
                }
            }
            let c = &*cfg.as_ptr().cast::<QUERY_SERVICE_CONFIGW>();
            if c.dwStartType != SERVICE_AUTO_START {
                continue;
            }
            let bin = crate::util::from_pcwstr(PCWSTR(c.lpBinaryPathName.0));
            let account = crate::util::from_pcwstr(PCWSTR(c.lpServiceStartName.0));
            let (prog, _) = split_command(&bin);
            let path = resolve_program(&prog);
            let ver = path.as_deref().and_then(fileinfo::version_info_cached);
            let company = ver.as_ref().and_then(|v| v.company.clone());
            if is_microsoft(company.as_deref(), None) {
                continue;
            }
            let sig = path.as_deref().map(fileinfo::signature_cached);
            if company.is_none() && is_microsoft(None, sig.as_ref()) {
                continue;
            }
            // Нет файла — всё равно показываем: это может быть след удалённой программы.
            let mut e = Entry::new(
                Kind::Service,
                name.clone(),
                display,
                format!(r"HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Services\{name}"),
                bin,
            );
            e.path = path;
            e.publisher = company
                .filter(|s| !s.trim().is_empty())
                .or_else(|| sig.as_ref().and_then(|s| s.signer.clone()));
            e.description = ver.as_ref().and_then(|v| v.description.clone());
            e.version = ver.as_ref().and_then(|v| v.version.clone());
            e.user = Some(if account.is_empty() {
                "LocalSystem".into()
            } else {
                account
            });
            e.note = service_description(h.0);
            if delayed_auto(h.0) {
                e.task = Some(TaskInfo {
                    delay: Some(120),
                    ..Default::default()
                });
            }
            if running && pid != 0 {
                e.pids.push(pid);
            }
            out.push(e);
        }
    }
}

unsafe fn service_config2(h: SC_HANDLE, level: windows::Win32::System::Services::SERVICE_CONFIG) -> Option<Vec<u64>> {
    let mut needed = 0u32;
    unsafe {
        let _ = QueryServiceConfig2W(h, level, None, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 8);
        QueryServiceConfig2W(h, level, Some(bytes), &mut needed).ok()?;
        Some(buf)
    }
}

fn service_description(h: SC_HANDLE) -> Option<String> {
    unsafe {
        let buf = service_config2(h, SERVICE_CONFIG_DESCRIPTION)?;
        let d = &*buf.as_ptr().cast::<SERVICE_DESCRIPTIONW>();
        let s = crate::util::from_pcwstr(PCWSTR(d.lpDescription.0));
        (!s.trim().is_empty() && !s.starts_with('@')).then_some(s)
    }
}

fn delayed_auto(h: SC_HANDLE) -> bool {
    unsafe {
        service_config2(h, SERVICE_CONFIG_DELAYED_AUTO_START_INFO)
            .map(|b| {
                (*b.as_ptr().cast::<SERVICE_DELAYED_AUTO_START_INFO>())
                    .fDelayedAutostart
                    .as_bool()
            })
            .unwrap_or(false)
    }
}

/// Какие из файлов запущены сейчас: имя процесса совпадает, затем сверяем полный путь.
fn mark_running(entries: &mut [Entry]) {
    use windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
    let mut want: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        if e.kind == Kind::Service {
            continue;
        }
        if let Some(p) = &e.path {
            let name = p.rsplit('\\').next().unwrap_or(p).to_lowercase();
            want.entry(name).or_default().push(i);
        }
    }
    if want.is_empty() {
        return;
    }
    let Ok(procs) = crate::ntproc::ProcQuery::default().query() else {
        return;
    };
    let mut paths: HashMap<u32, Option<String>> = HashMap::new();
    for p in &procs {
        let Some(idx) = want.get(&p.name.to_lowercase()) else {
            continue;
        };
        let img = paths
            .entry(p.pid)
            .or_insert_with(|| {
                crate::util::open_process(p.pid, PROCESS_QUERY_LIMITED_INFORMATION)
                    .ok()
                    .and_then(|h| crate::procinfo::image_path(h.0))
            })
            .clone();
        for &i in idx {
            let e = &mut entries[i];
            let same = match (&img, &e.path) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                // Нет доступа к чужому процессу: совпало имя — считаем, что это он.
                (None, _) => true,
                _ => false,
            };
            if same {
                e.pids.push(p.pid);
            }
        }
    }
}

// ───────────────────────────── Изменения ─────────────────────────────

/// Включить или выключить. Для задач — `IRegisteredTask::Enabled` (нужен COM на этом потоке).
pub fn set_enabled(kind: Kind, id: &str, enabled: bool) -> ActionResult {
    match kind {
        Kind::Run { .. } | Kind::Folder { .. } => set_approved(kind, id, enabled),
        Kind::Task => unsafe {
            let svc = task_service().map_err(|e| err_text(&e))?;
            let root = svc.GetFolder(&BSTR::from("\\")).map_err(|e| err_text(&e))?;
            let t = root.GetTask(&BSTR::from(id)).map_err(|e| err_text(&e))?;
            t.SetEnabled(if enabled { VARIANT_TRUE } else { VARIANT_FALSE })
                .map_err(|e| err_text(&e))
        },
        Kind::Service => Err("Services are managed in the Services section".into()),
    }
}

/// Добавить своё значение в Run (HKCU или HKLM).
pub fn add_run(machine: bool, name: &str, command: &str, overwrite: bool) -> ActionResult {
    let root = if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
    if !overwrite && read_string(root, RUN, name).is_some() {
        return Err("An entry with this name already exists".into());
    }
    let key = create_key(root, RUN)?;
    set_string(&key, name, command)?;
    // Новое значение включено; старое «выключено» в StartupApproved не должно к нему прилипнуть.
    let _ = delete_value(root, &format!("{APPROVED}\\Run"), name);
    Ok(())
}

/// Удалить своё значение из Run вместе с его состоянием в StartupApproved.
pub fn delete_run(machine: bool, name: &str) -> ActionResult {
    let root = if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
    delete_value(root, RUN, name)?;
    delete_value(root, &format!("{APPROVED}\\Run"), name)
}

/// Параметры своей задачи «При входе».
#[derive(Clone, Debug)]
pub struct TaskSpec {
    /// Путь задачи: `\Имя`
    pub path: String,
    pub program: String,
    pub args: String,
    pub workdir: String,
    pub delay_secs: u64,
    pub highest: bool,
    pub description: String,
}

/// Учётная запись текущего пользователя `ДОМЕН\имя`.
pub fn current_user() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    match std::env::var("USERDOMAIN") {
        Ok(d) if !d.is_empty() => format!("{d}\\{user}"),
        _ => user,
    }
}

/// XML задачи: триггер «При входе» текущего пользователя, задержка, уровень прав.
pub fn task_xml(spec: &TaskSpec, user: &str) -> String {
    let delay = if spec.delay_secs > 0 {
        format!("<Delay>PT{}S</Delay>", spec.delay_secs)
    } else {
        String::new()
    };
    let level = if spec.highest {
        "HighestAvailable"
    } else {
        "LeastPrivilege"
    };
    let args = if spec.args.trim().is_empty() {
        String::new()
    } else {
        format!("<Arguments>{}</Arguments>", xml_escape(spec.args.trim()))
    };
    let wd = if spec.workdir.trim().is_empty() {
        String::new()
    } else {
        format!(
            "<WorkingDirectory>{}</WorkingDirectory>",
            xml_escape(spec.workdir.trim())
        )
    };
    let user = xml_escape(user);
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Author>Radon</Author><Description>{desc}</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId>{delay}</LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>{level}</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Enabled>true</Enabled>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{cmd}</Command>{args}{wd}</Exec></Actions>
</Task>"#,
        desc = xml_escape(&spec.description),
        cmd = xml_escape(&spec.program),
    )
}

/// Создать (или обновить свою) задачу. Нужны права администратора и COM на этом потоке.
pub fn add_task(spec: &TaskSpec, overwrite: bool) -> ActionResult {
    let xml = task_xml(spec, &current_user());
    unsafe {
        let svc = task_service().map_err(|e| err_text(&e))?;
        let root: ITaskFolder = svc.GetFolder(&BSTR::from("\\")).map_err(|e| err_text(&e))?;
        if !overwrite && root.GetTask(&BSTR::from(spec.path.as_str())).is_ok() {
            return Err("A task with this name already exists".into());
        }
        let e = VARIANT::default();
        let flags = if overwrite {
            TASK_CREATE_OR_UPDATE.0
        } else {
            TASK_CREATE.0
        };
        root.RegisterTask(
            &BSTR::from(spec.path.as_str()),
            &BSTR::from(xml.as_str()),
            flags,
            &e,
            &e,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &e,
        )
        .map(|_| ())
        .map_err(|e| format!("{} (0x{:08X})", err_text(&e), e.code().0))
    }
}

/// Удалить свою задачу. Нужен COM на этом потоке.
pub fn delete_task(path: &str) -> ActionResult {
    unsafe {
        let svc = task_service().map_err(|e| err_text(&e))?;
        let root = svc.GetFolder(&BSTR::from("\\")).map_err(|e| err_text(&e))?;
        match root.DeleteTask(&BSTR::from(path), 0) {
            Ok(()) => Ok(()),
            // Уже удалена — это не ошибка.
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(()),
            Err(e) => Err(err_text(&e)),
        }
    }
}

/// Есть ли задача по этому пути. Нужен COM на этом потоке.
pub fn task_exists(path: &str) -> bool {
    unsafe {
        task_service()
            .and_then(|s| s.GetFolder(&BSTR::from("\\")))
            .and_then(|r| r.GetTask(&BSTR::from(path)))
            .is_ok()
    }
}

/// Есть ли значение в Run.
pub fn run_exists(machine: bool, name: &str) -> bool {
    let root = if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
    read_string(root, RUN, name).is_some()
}

fn shell_execute(verb: &str, file: &str, args: &str, dir: Option<&str>) -> ActionResult {
    let v = wide(verb);
    let f = wide(file);
    let a = wide(args);
    let d = dir.filter(|d| !d.trim().is_empty()).map(wide);
    let r = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(v.as_ptr()),
            PCWSTR(f.as_ptr()),
            if args.is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(a.as_ptr())
            },
            d.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            SW_SHOWNORMAL,
        )
    };
    if r.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecute: code {}", r.0 as isize))
    }
}

/// Запустить программу один раз сейчас (кнопка «Проверить запуск»).
pub fn run_now(program: &str, args: &str, workdir: Option<&str>, elevated: bool) -> ActionResult {
    shell_execute(if elevated { "runas" } else { "open" }, program, args, workdir)
}

/// Открыть редактор реестра на ключе `key` (полный путь с `HKEY_…`).
/// Редактор запоминает последний ключ в `LastKey`; `-m` открывает новое окно,
/// даже если редактор уже запущен (иначе он просто выйдет на передний план).
pub fn open_regedit(key: &str) -> ActionResult {
    const APPLET: &str = r"Software\Microsoft\Windows\CurrentVersion\Applets\Regedit";
    // Корень дерева называется по-разному в разных языках Windows («Computer», «Компьютер»):
    // берём его из прежнего значения LastKey, если оно есть.
    let root = read_string(HKEY_CURRENT_USER, APPLET, "LastKey")
        .and_then(|v| {
            let first = v.split('\\').next()?.to_string();
            (!first.is_empty() && !first.starts_with("HKEY_")).then_some(first)
        })
        .unwrap_or_else(|| "Computer".into());
    let k = create_key(HKEY_CURRENT_USER, APPLET)?;
    set_string(&k, "LastKey", &format!("{root}\\{key}"))?;
    shell_execute("open", "regedit.exe", "-m", None)
}

/// Открыть Планировщик заданий.
pub fn open_task_scheduler() -> ActionResult {
    shell_execute("open", "taskschd.msc", "", None)
}

/// Открыть папку в Проводнике.
pub fn open_folder(dir: &str) -> ActionResult {
    shell_execute("open", dir, "", None)
}

/// Стандартный диалог выбора файла. Вызывается на потоке интерфейса (STA).
pub fn pick_file(title: &str, filter_name: &str) -> Option<String> {
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NODEREFERENCELINKS, FileOpenDialog, IFileOpenDialog,
        SIGDN_FILESYSPATH,
    };
    let _com = Com::sta();
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let name = wide(filter_name);
        let spec = wide("*.exe;*.bat;*.cmd;*.ps1;*.lnk");
        let all_name = wide("*.*");
        let all = wide("*.*");
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(name.as_ptr()),
                pszSpec: PCWSTR(spec.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(all_name.as_ptr()),
                pszSpec: PCWSTR(all.as_ptr()),
            },
        ];
        dlg.SetFileTypes(&filters).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NODEREFERENCELINKS)
            .ok()?;
        let t = wide(title);
        let _ = dlg.SetTitle(PCWSTR(t.as_ptr()));
        let owner = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        dlg.Show(Some(owner).filter(|h| !h.is_invalid())).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Сведения о файле для формы: (издатель, описание).
pub fn file_brief(path: &str) -> (Option<String>, Option<String>) {
    match fileinfo::version_info_cached(path) {
        Some(v) => (v.company.clone(), v.description.clone()),
        None => (None, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_parity() {
        assert!(approved_enabled(&[]));
        assert!(approved_enabled(&[2, 0, 0, 0]));
        assert!(approved_enabled(&[6, 0, 0, 0]));
        assert!(!approved_enabled(&[3, 0, 0, 0]));
        assert!(!approved_enabled(&[7, 0, 0, 0]));
        assert!(!approved_enabled(&[1]));
    }

    #[test]
    fn approved_write_bytes() {
        assert_eq!(approved_bytes(true, 123), [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let ft: i64 = 0x01DB_4F2A_1234_5678;
        let b = approved_bytes(false, ft);
        assert_eq!(&b[..4], &[3, 0, 0, 0]);
        assert_eq!(&b[4..], &ft.to_le_bytes());
        assert!(!approved_enabled(&b));
        assert_eq!(approved_time(&b), Some(ft));
        assert_eq!(approved_time(&approved_bytes(true, ft)), None);
    }

    #[test]
    fn command_quoting() {
        let l = build_command(r"C:\Program Files\App\app.exe", "");
        assert_eq!(l.command, r#""C:\Program Files\App\app.exe""#);
        let l = build_command(r"C:\Tools\app.exe", "--min -x");
        assert_eq!(l.command, r#""C:\Tools\app.exe" --min -x"#);
        assert_eq!(l.program, r"C:\Tools\app.exe");
        assert_eq!(l.args, "--min -x");
        let l = build_command(r#""C:\My Scripts\a.bat""#, "  1 2 ");
        assert_eq!(l.command, r#""C:\My Scripts\a.bat" 1 2"#);
        let l = build_command(r"C:\My Scripts\run me.ps1", "-Fast");
        assert_eq!(l.program, "powershell.exe");
        assert_eq!(
            l.command,
            r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -File "C:\My Scripts\run me.ps1" -Fast"#
        );
        let l = build_command(r"D:\x.PS1", "");
        assert_eq!(
            l.command,
            r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -File "D:\x.PS1""#
        );
    }

    #[test]
    fn command_split() {
        assert_eq!(
            split_command(r#""C:\Program Files\A\a.exe" /min"#),
            (r"C:\Program Files\A\a.exe".into(), "/min".into())
        );
        assert_eq!(
            split_command("notepad.exe a.txt"),
            ("notepad.exe".into(), "a.txt".into())
        );
        assert_eq!(
            split_command(r"C:\Windows\notepad.exe"),
            (r"C:\Windows\notepad.exe".into(), String::new())
        );
        // Путь без кавычек с пробелом: находится по существующему файлу.
        let (p, a) = split_command(r"C:\Windows\System32\rundll32.exe shell32.dll,Control_RunDLL");
        assert_eq!(p, r"C:\Windows\System32\rundll32.exe");
        assert_eq!(a, "shell32.dll,Control_RunDLL");
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("PT30S"), Some(30));
        assert_eq!(parse_duration("PT1M30S"), Some(90));
        assert_eq!(parse_duration("PT2H"), Some(7200));
        assert_eq!(parse_duration("P1DT1S"), Some(86401));
        assert_eq!(parse_duration("garbage"), None);
    }

    #[test]
    fn task_xml_escapes() {
        let spec = TaskSpec {
            path: r"\Radon test".into(),
            program: r"C:\A & B\x.exe".into(),
            args: r#"--name "<x>""#.into(),
            workdir: r"C:\A & B".into(),
            delay_secs: 30,
            highest: true,
            description: "Added by Radon".into(),
        };
        let x = task_xml(&spec, r"PC\user");
        assert!(x.contains(r"<Command>C:\A &amp; B\x.exe</Command>"));
        assert!(x.contains("<Arguments>--name &quot;&lt;x&gt;&quot;</Arguments>"));
        assert!(x.contains("<Delay>PT30S</Delay>"));
        assert!(x.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert_eq!(xml_tag(&x, "Command").as_deref(), Some(r"C:\A & B\x.exe"));
    }
}
