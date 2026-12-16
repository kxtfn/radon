//! Startup: Run/RunOnce keys, Startup folders, Task Scheduler tasks with
//! "At log on" and "At startup" triggers, and automatic non-Microsoft services.
//!
//! The on/off state is stored where the built-in Task Manager stores it:
//! `...\Explorer\StartupApproved\Run|Run32|StartupFolder`. Other programs' `Run` entries
//! are never deleted, only disabled.
//!
//! Enumeration and all task changes go through COM, so they are called from a background
//! thread: [`scan`] and [`with_com`] initialize COM (MTA) on their own thread.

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

// ───────────────────────────── Model ─────────────────────────────

/// Where an item starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A value in `...\Run` or `...\RunOnce`. `machine` is HKLM, `wow` is the WOW6432Node branch.
    Run { machine: bool, once: bool, wow: bool },
    /// A file in a Startup folder. `common` is the all-users folder.
    Folder { common: bool },
    /// A Task Scheduler task with an "At log on" or "At startup" trigger.
    Task,
    /// A service with the "Automatic" start type.
    Service,
}

impl Kind {
    /// Changing it needs administrator rights.
    pub fn needs_admin(self) -> bool {
        match self {
            Kind::Run { machine, .. } => machine,
            Kind::Folder { common } => common,
            Kind::Task | Kind::Service => true,
        }
    }

    /// Whether it can be enabled and disabled. Services switch between Automatic and Manual
    /// start (recorded in the services undo log).
    pub fn toggleable(self) -> bool {
        match self {
            Kind::Run { once, .. } => !once,
            Kind::Folder { .. } | Kind::Task | Kind::Service => true,
        }
    }

    /// Whether the entry itself can be deleted (services are removed in no case).
    pub fn deletable(self) -> bool {
        !matches!(self, Kind::Service)
    }

    /// Registry hive and StartupApproved subkey that hold the state.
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

    /// Registry key for Run/RunOnce (without the hive).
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

/// Task triggers that matter for startup.
#[derive(Clone, Debug, Default)]
pub struct TaskInfo {
    pub logon: bool,
    pub boot: bool,
    /// Delay in seconds (from an ISO 8601 value like PT30S)
    pub delay: Option<u64>,
    pub highest: bool,
    pub author: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub kind: Kind,
    /// Registry value name, shortcut file name, task path (`\Folder\Name`) or service name
    pub id: String,
    /// Display name
    pub name: String,
    /// Full source path: registry key, folder, task folder or service key
    pub location: String,
    /// The command as written in the source (for a shortcut: target and arguments)
    pub command: String,
    /// The executable (if found)
    pub path: Option<String>,
    /// Full path of the shortcut (for Startup folders)
    pub shortcut: Option<String>,
    pub enabled: bool,
    /// When it was disabled (FILETIME from StartupApproved)
    pub disabled_at: Option<i64>,
    pub publisher: Option<String>,
    /// FileDescription from VERSIONINFO
    pub description: Option<String>,
    pub version: Option<String>,
    pub signature: Option<SigInfo>,
    /// Task or service description
    pub note: Option<String>,
    /// Account it runs as (tasks, services)
    pub user: Option<String>,
    pub task: Option<TaskInfo>,
    /// Part of Windows (tasks under `\Microsoft\`)
    pub windows: bool,
    /// Running processes of this exe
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

    /// Registry key worth opening in Registry Editor (Run and StartupApproved).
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

    /// The StartupApproved key that holds this item's state.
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
    /// What could not be read (in English, for the log and the tooltip)
    pub errors: Vec<String>,
}

// ───────────────────────── StartupApproved ─────────────────────────

/// Even first byte means enabled, odd means disabled. No value means enabled.
pub fn approved_enabled(data: &[u8]) -> bool {
    data.first().is_none_or(|b| b % 2 == 0)
}

/// Time of disabling from a StartupApproved value (bytes 4..12, FILETIME).
pub fn approved_time(data: &[u8]) -> Option<i64> {
    if approved_enabled(data) || data.len() < 12 {
        return None;
    }
    let ft = i64::from_le_bytes(data[4..12].try_into().ok()?);
    (ft > 0).then_some(ft)
}

/// A StartupApproved value as the built-in Task Manager writes it:
/// enabled is `02 00 … 00`, disabled is `03 00 00 00` plus the current time (FILETIME).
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

// ───────────────────────────── Registry ─────────────────────────────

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

/// All values of a key: (name, type, data).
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

/// States from StartupApproved: (HKLM?, subkey) → name → data.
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

/// Enables or disables a Run or Startup folder item (writes to StartupApproved).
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

// ─────────────────────────── Commands and paths ───────────────────────────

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

/// A file given by bare name, found the way Windows finds it (System32, Windows, PATH).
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

/// Splits a command line into program and arguments the way CreateProcess does:
/// a quoted path runs to the closing quote; an unquoted one is the shortest existing
/// prefix ending before a space (with or without `.exe`), otherwise the first word.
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

/// Full path of the program file from a command line.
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
        // A path from a 32-bit program: System32 maps to SysWOW64 for it; we do not look in Sysnative.
        return None;
    }
    search_path(&p)
}

/// Quotes the string if it has spaces or must be kept apart from the arguments.
pub fn quote(s: &str) -> String {
    format!("\"{}\"", s.trim_matches('"'))
}

/// How Windows will start a file: program, arguments and the final command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: String,
    pub command: String,
}

/// The final command for `file` with arguments `args`.
/// `.ps1` runs through PowerShell, everything else directly; the path is always quoted.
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

/// COM for the lifetime of the value.
pub struct Com(bool);

impl Com {
    /// MTA for background threads.
    pub fn mta() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
    /// STA for the UI thread (the file picker).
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

/// Runs `f` on a separate thread with COM (MTA) and waits for the result.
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

/// Shortcut target: (program, arguments, working folder). Needs COM initialized.
pub fn resolve_shortcut(lnk: &str) -> Option<(String, String, String)> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        let p = wide(lnk);
        pf.Load(PCWSTR(p.as_ptr()), STGM_READ).ok()?;
        // An MSI installer ("advertised") shortcut: GetPath returns the icon, not the program.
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

/// The Startup folder: the user's or the all-users one.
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

// ───────────────────────────── Enumeration ─────────────────────────────

/// Enumerates everything. Called on a background thread; COM is initialized here.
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

    // Publisher, description, version and signature come from the file (cached by path).
    for e in &mut scan.entries {
        let Some(p) = e.path.clone() else { continue };
        if e.kind == Kind::Service && e.publisher.is_some() {
            // already filled in while selecting services
        } else if let Some(v) = fileinfo::version_info_cached(&p) {
            // "TODO: <Company name>" from a project template happens; that is not a publisher.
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

/// Value of the XML element `<tag>…</tag>` (first occurrence) with entities decoded.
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

/// ISO 8601 "PT1M30S" → seconds.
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
            // No file: show it anyway, it may be left over from an uninstalled program.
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

/// Which files are running now: the process name matches, then the full path is compared.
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
                // No access to another user's process: a matching name counts as a match.
                (None, _) => true,
                _ => false,
            };
            if same {
                e.pids.push(p.pid);
            }
        }
    }
}

// ───────────────────────────── Changes ─────────────────────────────

/// Enables or disables an item. Tasks use `IRegisteredTask::Enabled` (needs COM on this thread).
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
        // Off = Manual start: the service no longer starts with Windows, but whatever needs it
        // can still start it. Recorded in the services undo log.
        Kind::Service => {
            let new = if enabled {
                crate::services::StartType::Auto
            } else {
                crate::services::StartType::Manual
            };
            crate::services::set_start_type(id, id, new).map(|_| ())
        }
    }
}

/// Deletes any Run value, Startup folder shortcut or scheduled task, after writing what it
/// was to `%LOCALAPPDATA%\Radon\startup-deleted.log` (a task's XML goes next to it), so it can
/// be restored by hand. Folder files go to the Recycle Bin. Tasks need COM on this thread.
pub fn delete_entry(e: &Entry) -> ActionResult {
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(|d| std::path::PathBuf::from(d).join("Radon"))
        .ok_or("LOCALAPPDATA is not set")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = crate::util::format_local_time(crate::util::now_filetime());
    let mut note = format!(
        "[{stamp}] {} · {:?} · id: {} · command: {}",
        e.name, e.kind, e.id, e.command
    );
    match e.kind {
        Kind::Run { machine, .. } => {
            let root = if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
            let key = e.kind.run_key().ok_or("Unknown registry key")?;
            note.push_str(&format!(
                " · registry: {}\\{key}",
                if machine { "HKLM" } else { "HKCU" }
            ));
            append_log(&dir, &note)?;
            delete_value(root, key, &e.id)?;
            if let Some((root, sub)) = e.kind.approved() {
                let _ = delete_value(root, &format!("{APPROVED}\\{sub}"), &e.id);
            }
            Ok(())
        }
        Kind::Folder { common } => {
            let folder = startup_folder(common).ok_or("Startup folder not found")?;
            let file = format!("{folder}\\{}", e.id);
            note.push_str(&format!(" · file: {file} (moved to the Recycle Bin)"));
            append_log(&dir, &note)?;
            recycle(&file)?;
            if let Some((root, sub)) = e.kind.approved() {
                let _ = delete_value(root, &format!("{APPROVED}\\{sub}"), &e.id);
            }
            Ok(())
        }
        Kind::Task => unsafe {
            let svc = task_service().map_err(|e| err_text(&e))?;
            let root = svc.GetFolder(&BSTR::from("\\")).map_err(|e| err_text(&e))?;
            let t = root.GetTask(&BSTR::from(e.id.as_str())).map_err(|e| err_text(&e))?;
            if let Ok(xml) = t.Xml() {
                let safe: String = e
                    .name
                    .chars()
                    .map(|c| {
                        if c.is_alphanumeric() || c == ' ' || c == '-' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let file = dir.join(format!("deleted task - {safe} - {}.xml", crate::util::now_filetime()));
                std::fs::write(&file, xml.to_string()).map_err(|e| e.to_string())?;
                note.push_str(&format!(" · task XML: {}", file.display()));
            }
            append_log(&dir, &note)?;
            match root.DeleteTask(&BSTR::from(e.id.as_str()), 0) {
                Ok(()) => Ok(()),
                Err(err) if err.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(()),
                Err(err) => Err(err_text(&err)),
            }
        },
        Kind::Service => Err("Services are not deleted from startup; switch them off instead".into()),
    }
}

fn append_log(dir: &std::path::Path, line: &str) -> ActionResult {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("startup-deleted.log"))
        .map_err(|e| e.to_string())?;
    writeln!(f, "{line}").map_err(|e| e.to_string())
}

/// Moves a file to the Recycle Bin.
fn recycle(path: &str) -> ActionResult {
    use windows::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    // pFrom is a list ending with an extra null.
    let mut from: Vec<u16> = path.encode_utf16().collect();
    from.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    if r != 0 || op.fAnyOperationsAborted.as_bool() {
        return Err(format!("Could not move the file to the Recycle Bin (code {r})"));
    }
    Ok(())
}

/// Adds our own value to Run (HKCU or HKLM).
pub fn add_run(machine: bool, name: &str, command: &str, overwrite: bool) -> ActionResult {
    let root = if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
    if !overwrite && read_string(root, RUN, name).is_some() {
        return Err("An entry with this name already exists".into());
    }
    let key = create_key(root, RUN)?;
    set_string(&key, name, command)?;
    // The new value is enabled; a stale "disabled" state in StartupApproved must not stick to it.
    let _ = delete_value(root, &format!("{APPROVED}\\Run"), name);
    Ok(())
}

/// Deletes our own Run value together with its StartupApproved state.
pub fn delete_run(machine: bool, name: &str) -> ActionResult {
    let root = if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
    delete_value(root, RUN, name)?;
    delete_value(root, &format!("{APPROVED}\\Run"), name)
}

/// Settings of our own "At log on" task.
#[derive(Clone, Debug)]
pub struct TaskSpec {
    /// Task path: `\Name`
    pub path: String,
    pub program: String,
    pub args: String,
    pub workdir: String,
    pub delay_secs: u64,
    pub highest: bool,
    pub description: String,
}

/// The current user's account as `DOMAIN\name`.
pub fn current_user() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    match std::env::var("USERDOMAIN") {
        Ok(d) if !d.is_empty() => format!("{d}\\{user}"),
        _ => user,
    }
}

/// Task XML: "At log on" trigger for the current user, delay and run level.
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

/// Creates (or updates our own) task. Needs administrator rights and COM on this thread.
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

/// Deletes our own task. Needs COM on this thread.
pub fn delete_task(path: &str) -> ActionResult {
    unsafe {
        let svc = task_service().map_err(|e| err_text(&e))?;
        let root = svc.GetFolder(&BSTR::from("\\")).map_err(|e| err_text(&e))?;
        match root.DeleteTask(&BSTR::from(path), 0) {
            Ok(()) => Ok(()),
            // Already deleted: not an error.
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(()),
            Err(e) => Err(err_text(&e)),
        }
    }
}

/// Whether a task exists at this path. Needs COM on this thread.
pub fn task_exists(path: &str) -> bool {
    unsafe {
        task_service()
            .and_then(|s| s.GetFolder(&BSTR::from("\\")))
            .and_then(|r| r.GetTask(&BSTR::from(path)))
            .is_ok()
    }
}

/// Whether the Run value exists.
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

/// Starts the program once now (the "Test run" button).
pub fn run_now(program: &str, args: &str, workdir: Option<&str>, elevated: bool) -> ActionResult {
    shell_execute(if elevated { "runas" } else { "open" }, program, args, workdir)
}

/// Opens Registry Editor at `key` (a full path starting with `HKEY_…`).
/// The editor remembers the last key in `LastKey`; `-m` opens a new window
/// even if the editor is already running (otherwise it would just come to the front).
pub fn open_regedit(key: &str) -> ActionResult {
    const APPLET: &str = r"Software\Microsoft\Windows\CurrentVersion\Applets\Regedit";
    // The tree root name depends on the Windows language ("Computer" in English):
    // take it from the previous LastKey value if there is one.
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

/// Opens Task Scheduler.
pub fn open_task_scheduler() -> ActionResult {
    shell_execute("open", "taskschd.msc", "", None)
}

/// Opens a folder in Explorer.
pub fn open_folder(dir: &str) -> ActionResult {
    shell_execute("open", dir, "", None)
}

/// The standard file picker. Called on the UI thread (STA).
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

/// File details for the form: (publisher, description).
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
        // An unquoted path with a space is resolved by the existing file.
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
