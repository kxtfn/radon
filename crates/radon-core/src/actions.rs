//! Actions on processes and the system.

use windows::Win32::Foundation::{HANDLE, HWND, NTSTATUS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    CreateProcessW, DEBUG_ONLY_THIS_PROCESS, GetProcessTimes, PROCESS_ACCESS_RIGHTS, PROCESS_CREATION_FLAGS,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SUSPEND_RESUME,
    PROCESS_TERMINATE, STARTUPINFOW, SetPriorityClass, TerminateProcess,
};
use windows::Win32::UI::Shell::{SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{SW_SHOW, SW_SHOWNORMAL};
use windows::core::{PCWSTR, PWSTR, w};

use crate::util::{Handle, err_text, from_wide, open_process, wide};

pub type ActionResult = Result<(), String>;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtSuspendProcess(process: HANDLE) -> NTSTATUS;
    fn NtResumeProcess(process: HANDLE) -> NTSTATUS;
}

/// Processes whose termination crashes Windows into a blue screen.
pub const CRITICAL_PROCESSES: &[&str] = &[
    "csrss.exe",
    "wininit.exe",
    "smss.exe",
    "lsass.exe",
    "services.exe",
    "winlogon.exe",
    "system",
    "registry",
];

pub fn is_critical(name: &str) -> bool {
    CRITICAL_PROCESSES.iter().any(|c| c.eq_ignore_ascii_case(name))
}

pub type ProcessKey = (u32, i64);
pub const STALE_PROCESS: &str = "The process exited or changed. Refresh the list.";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Operation {
    Kill,
    Suspend,
    Resume,
    Priority(u32),
}

fn checked<H>(
    (pid, expected): ProcessKey,
    op: Operation,
    open: impl FnOnce(u32, PROCESS_ACCESS_RIGHTS) -> Option<H>,
    created: impl FnOnce(&H) -> Option<i64>,
    apply: impl FnOnce(&H, Operation) -> ActionResult,
) -> ActionResult {
    let access = match op {
        Operation::Kill => PROCESS_TERMINATE,
        Operation::Suspend | Operation::Resume => PROCESS_SUSPEND_RESUME,
        Operation::Priority(_) => PROCESS_SET_INFORMATION,
    };
    let handle = open(pid, access | PROCESS_QUERY_LIMITED_INFORMATION).ok_or(STALE_PROCESS)?;
    if expected <= 0 || created(&handle) != Some(expected) {
        return Err(STALE_PROCESS.into());
    }
    apply(&handle, op)
}

pub(crate) fn created_at(h: &Handle) -> Option<i64> {
    use windows::Win32::Foundation::FILETIME;
    let [mut start, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    unsafe { GetProcessTimes(h.0, &mut start, &mut exit, &mut kernel, &mut user) }.ok()?;
    (crate::util::ft_to_u64(&exit) == 0).then(|| crate::util::ft_to_u64(&start) as i64)
}

fn perform(key: ProcessKey, op: Operation) -> ActionResult {
    checked(
        key,
        op,
        |pid, access| open_process(pid, access).ok(),
        created_at,
        |h, op| {
            unsafe {
                match op {
                    Operation::Kill => TerminateProcess(h.0, 1),
                    Operation::Suspend => NtSuspendProcess(h.0).ok(),
                    Operation::Resume => NtResumeProcess(h.0).ok(),
                    Operation::Priority(class) => SetPriorityClass(h.0, PROCESS_CREATION_FLAGS(class)),
                }
            }
            .map_err(|e| err_text(&e))
        },
    )
}

pub fn kill(key: ProcessKey) -> ActionResult {
    perform(key, Operation::Kill)
}

pub fn suspend(key: ProcessKey, resume: bool) -> ActionResult {
    perform(key, if resume { Operation::Resume } else { Operation::Suspend })
}

#[test]
fn validate_each_operation_on_the_same_handle() {
    for op in [
        Operation::Kill,
        Operation::Suspend,
        Operation::Resume,
        Operation::Priority(0x4000),
    ] {
        for (opened, time) in [(false, None), (true, None), (true, Some(12)), (true, Some(11))] {
            let mut calls = vec![];
            let result = checked(
                (42, 11),
                op,
                |pid, rights| {
                    assert_eq!(pid, 42);
                    assert!(rights.contains(PROCESS_QUERY_LIMITED_INFORMATION));
                    opened.then_some(123)
                },
                |h| {
                    assert_eq!(*h, 123);
                    time
                },
                |h, action| {
                    calls.push((*h, action));
                    Ok(())
                },
            );
            if time == Some(11) {
                assert_eq!(result, Ok(()));
                assert_eq!(calls, vec![(123, op)]);
            } else {
                assert_eq!(result, Err(STALE_PROCESS.into()));
                assert!(calls.is_empty());
            }
        }
    }
}

/// Priority classes: (value, name).
pub const PRIORITIES: &[(u32, &str)] = &[
    (0x100, "Realtime"),
    (0x80, "High"),
    (0x8000, "Above normal"),
    (0x20, "Normal"),
    (0x4000, "Below normal"),
    (0x40, "Low"),
];

pub fn priority_name(class: u32) -> &'static str {
    PRIORITIES.iter().find(|p| p.0 == class).map(|p| p.1).unwrap_or("—")
}

pub fn set_priority(key: ProcessKey, class: u32) -> ActionResult {
    perform(key, Operation::Priority(class))
}

/// Opens Explorer with the file selected.
pub fn open_location(path: &str) -> ActionResult {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{path}\""))
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The standard file "Properties" window.
pub fn file_properties(path: &str) -> ActionResult {
    let wpath = wide(path);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        lpVerb: w!("properties"),
        lpFile: PCWSTR(wpath.as_ptr()),
        nShow: SW_SHOW.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut sei) }.map_err(|e| err_text(&e))
}

pub fn open_url(url: &str) -> ActionResult {
    shell_open(url, None, "open")
}

fn shell_open(file: &str, args: Option<&str>, verb: &str) -> ActionResult {
    let f = wide(file);
    let v = wide(verb);
    let a = args.map(wide);
    let r = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(v.as_ptr()),
            PCWSTR(f.as_ptr()),
            a.as_ref().map(|a| PCWSTR(a.as_ptr())).unwrap_or(PCWSTR::null()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if r.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecute: code {}", r.0 as isize))
    }
}

/// Searches the web for the file name (opens the default browser).
pub fn search_web(query: &str) -> ActionResult {
    let enc: String = query
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    open_url(&format!("https://www.google.com/search?q={enc}"))
}

/// Restarts Radon as administrator (shows the UAC prompt).
pub fn restart_as_admin() -> ActionResult {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    shell_open(&exe.to_string_lossy(), Some("--elevated-restart"), "runas")
}

// ───────────────────── Replacing the standard Task Manager ─────────────────────

const IFEO_KEY: PCWSTR =
    w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe");

/// Current Debugger value of taskmgr.exe (when replacement is on, the path to the replacement).
pub fn taskmgr_replacement() -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            IFEO_KEY,
            w!("Debugger"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if r.is_ok() {
        let s = from_wide(&buf);
        (!s.trim().is_empty()).then_some(s)
    } else {
        None
    }
}

/// Turns opening Radon instead of taskmgr.exe on or off. Requires administrator rights.
pub fn set_taskmgr_replacement(enable: bool) -> ActionResult {
    unsafe {
        let mut key = HKEY::default();
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            IFEO_KEY,
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()
        .map_err(|e| err_text(&e))?;
        let r = if enable {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let v = wide(&format!("\"{}\"", exe.display()));
            let bytes = std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), v.len() * 2);
            RegSetValueExW(key, w!("Debugger"), None, REG_SZ, Some(bytes))
        } else {
            RegDeleteValueW(key, w!("Debugger"))
        };
        let _ = RegCloseKey(key);
        r.ok().map_err(|e| err_text(&e))
    }
}

/// Starts the real taskmgr.exe. If replacement is on, bypasses it:
/// a process created under a debugger is not redirected through IFEO.
pub fn open_real_taskmgr(elevated: bool) -> ActionResult {
    if taskmgr_replacement().is_none() {
        return shell_open("taskmgr.exe", None, "open");
    }
    if !elevated {
        return Err("Replacement is on: restart Radon as administrator to open the standard Task Manager".into());
    }
    unsafe {
        let mut sysdir = [0u16; 260];
        let n = windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut sysdir)) as usize;
        let path = format!("{}\\Taskmgr.exe", String::from_utf16_lossy(&sysdir[..n]));
        let mut cmd = wide(&format!("\"{path}\""));
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        CreateProcessW(
            None,
            Some(PWSTR(cmd.as_mut_ptr())),
            None,
            None,
            false,
            DEBUG_ONLY_THIS_PROCESS,
            None,
            None,
            &si,
            &mut pi,
        )
        .map_err(|e| err_text(&e))?;
        let _ = windows::Win32::System::Diagnostics::Debug::DebugSetProcessKillOnExit(false);
        let r = windows::Win32::System::Diagnostics::Debug::DebugActiveProcessStop(pi.dwProcessId);
        drop(Handle(pi.hThread));
        drop(Handle(pi.hProcess));
        r.map_err(|e| err_text(&e))
    }
}

/// Finds the window of another Radon instance and brings it to the front (for "single instance").
/// Looks for a window with exactly the title `title` owned by a process with the same exe name
/// as ours: an Explorer folder named "radon" has the same title, but it is not our window.
pub fn focus_window(title: &str) -> bool {
    use windows::Win32::Foundation::{LPARAM, TRUE};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::BOOL;

    struct Search {
        title: String,
        exe: String,
        me: u32,
        found: Option<HWND>,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let s = unsafe { &mut *(lp.0 as *mut Search) };
        let mut buf = [0u16; 64];
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
        if String::from_utf16_lossy(&buf[..n]) != s.title {
            return TRUE;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == s.me {
            return TRUE;
        }
        let exe = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)
            .ok()
            .and_then(|h| crate::procinfo::image_path(h.0))
            .map(|p| file_name_lower(&p));
        // No access to the process (an elevated instance): trust the title.
        if exe.is_none() || exe.as_deref() == Some(s.exe.as_str()) {
            s.found = Some(hwnd);
            return BOOL(0);
        }
        TRUE
    }

    let exe = std::env::current_exe()
        .map(|p| file_name_lower(&p.to_string_lossy()))
        .unwrap_or_default();
    let mut s = Search {
        title: title.to_string(),
        exe,
        me: std::process::id(),
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut s as *mut Search as isize));
        let Some(hwnd) = s.found else { return false };
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        SetForegroundWindow(hwnd).as_bool()
    }
}

fn file_name_lower(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_lowercase()
}
