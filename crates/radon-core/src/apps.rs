//! Apps: programs with a visible top-level window.
//!
//! `EnumWindows` → visible windows with no owner, without `WS_EX_TOOLWINDOW`, not cloaked by DWM,
//! with a title → the window's PID. For UWP apps the frame window belongs to
//! ApplicationFrameHost.exe; the real PID comes from the child `Windows.UI.Core.CoreWindow`.
//! Windows of one process are grouped. One pass costs about a millisecond and runs
//! on a background thread, only while the Apps section is open.
//!
//! The pass also notes every process that owns any top-level window (visible or not) and the
//! hidden main windows of programs that live in the notification area: the UI uses them to
//! list background apps (Discord or Telegram minimized to the tray, Steam, ShareX).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, TRUE, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetShellWindow, GetWindow,
    GetWindowLongPtrW, GetWindowPlacement, GetWindowThreadProcessId, InternalGetWindowText, IsHungAppWindow, IsIconic,
    IsWindow, IsWindowVisible, PostMessageW, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow, WINDOWPLACEMENT,
    WM_CLOSE, WS_CAPTION, WS_DISABLED, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, WS_THICKFRAME,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::actions::ActionResult;
use crate::util::{err_text, from_wide, wide};

/// An app window.
#[derive(Clone, Debug)]
pub struct AppWindow {
    /// HWND as a number, so the struct can be sent between threads.
    pub hwnd: isize,
    /// Process that owns the window itself (ApplicationFrameHost.exe for UWP).
    /// Checked before every action: HWND values get reused.
    pub owner_pid: u32,
    pub title: String,
    /// "Not responding" (`IsHungAppWindow`)
    pub hung: bool,
    pub minimized: bool,
    /// Frame window of a UWP app
    pub uwp: bool,
}

/// A process with windows, in Z order (topmost first).
#[derive(Clone, Debug)]
pub struct AppProc {
    pub pid: u32,
    pub windows: Vec<AppWindow>,
}

#[derive(Clone, Debug, Default)]
pub struct AppList {
    /// Sorted by PID
    pub apps: Vec<AppProc>,
    /// Hidden main windows (unowned, titled, of a normal size), by PID: what "Switch to"
    /// shows again for an app that lives in the notification area. Sorted by PID.
    pub hidden: Vec<AppProc>,
    /// PIDs that own at least one top-level window, visible or not. Sorted.
    pub any_window: Vec<u32>,
    /// The shell process (desktop explorer.exe): programs it starts are not part of it
    pub shell_pid: u32,
    /// How long the pass took
    pub took: Duration,
}

impl AppList {
    pub fn get(&self, pid: u32) -> Option<&AppProc> {
        self.apps
            .binary_search_by_key(&pid, |a| a.pid)
            .ok()
            .map(|i| &self.apps[i])
    }

    /// Hidden main windows of the process (empty if there are none).
    pub fn hidden_of(&self, pid: u32) -> &[AppWindow] {
        self.hidden
            .binary_search_by_key(&pid, |a| a.pid)
            .map_or(&[], |i| &self.hidden[i].windows)
    }

    /// Whether the process owns any top-level window, visible or not.
    pub fn has_window(&self, pid: u32) -> bool {
        self.any_window.binary_search(&pid).is_ok()
    }
}

/// Shell window classes that are visible but are not apps.
const SHELL_CLASSES: &[&str] = &["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];

/// Helper window classes that are never a program's main window, even with a title.
const HELPER_CLASSES: &[&str] = &[
    "IME",
    "MSCTFIME UI",
    "GDI+ Hook Window Class",
    "tooltips_class32",
    "OleMainThreadWndClass",
    "CicMarshalWndClass",
    "ConsoleWindowClass",
    "PseudoConsoleWindow",
];

/// One pass over the top-level windows.
pub fn enumerate() -> AppList {
    let start = Instant::now();
    unsafe extern "system" fn collect(hwnd: HWND, lp: LPARAM) -> BOOL {
        let v = unsafe { &mut *(lp.0 as *mut Vec<HWND>) };
        v.push(hwnd);
        TRUE
    }
    let mut all: Vec<HWND> = Vec::with_capacity(512);
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut Vec<HWND> as isize));
    }
    let mut wins = Vec::new();
    let mut hidden = Vec::new();
    let mut any_window = Vec::with_capacity(all.len());
    for hwnd in all {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == 0 {
            continue;
        }
        any_window.push(pid);
        if let Some(w) = window(hwnd) {
            wins.push(w);
        } else if let Some(w) = hidden_window(hwnd, pid) {
            hidden.push((pid, w));
        }
    }
    any_window.sort_unstable();
    any_window.dedup();
    let mut shell_pid = 0u32;
    unsafe {
        let shell = GetShellWindow();
        if !shell.is_invalid() {
            GetWindowThreadProcessId(shell, Some(&mut shell_pid));
        }
    }
    AppList {
        apps: group(wins),
        hidden: group(hidden),
        any_window,
        shell_pid,
        took: start.elapsed(),
    }
}

/// A hidden main window: invisible, unowned, enabled, not a tool window or a helper class, with
/// a title and a normal (restored) size of at least 200×120, that either asks for a taskbar button
/// (`WS_EX_APPWINDOW`) or has its own frame. Helper windows created with the bare default
/// `WS_OVERLAPPEDWINDOW` style (message sinks, GPU driver windows) are left out.
/// Only read here; shown on "Switch to".
fn hidden_window(hwnd: HWND, owner_pid: u32) -> Option<AppWindow> {
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        if GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return None;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return None;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        if style & WS_DISABLED.0 != 0 {
            return None;
        }
        let framed = style & WS_CAPTION.0 == WS_CAPTION.0
            && style & WS_THICKFRAME.0 != 0
            && style & 0x00FF_0000 != WS_OVERLAPPEDWINDOW.0;
        if ex & WS_EX_APPWINDOW.0 == 0 && !framed {
            return None;
        }
        let mut wp = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        GetWindowPlacement(hwnd, &mut wp).ok()?;
        let r = wp.rcNormalPosition;
        if r.right - r.left < 200 || r.bottom - r.top < 120 {
            return None;
        }
        let class = class_name(hwnd);
        if SHELL_CLASSES.contains(&class.as_str()) || HELPER_CLASSES.contains(&class.as_str()) {
            return None;
        }
        let mut buf = [0u16; 512];
        let n = InternalGetWindowText(hwnd, &mut buf).max(0) as usize;
        let title = String::from_utf16_lossy(&buf[..n]);
        if title.trim().is_empty() {
            return None;
        }
        Some(AppWindow {
            hwnd: hwnd.0 as isize,
            owner_pid,
            title,
            hung: IsHungAppWindow(hwnd).as_bool(),
            minimized: IsIconic(hwnd).as_bool(),
            uwp: false,
        })
    }
}

/// The app window, or None; also returns the PID of the program the window belongs to.
fn window(hwnd: HWND) -> Option<(u32, AppWindow)> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        if GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return None;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return None;
        }
        // Windows cloaked by DWM: suspended UWP apps, windows on other virtual desktops.
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4).is_ok() && cloaked != 0 {
            return None;
        }
        let class = class_name(hwnd);
        if SHELL_CLASSES.contains(&class.as_str()) {
            return None;
        }
        let mut buf = [0u16; 512];
        // InternalGetWindowText does not send WM_GETTEXT, so we never wait on a hung window
        // or on our own UI thread (which may be waiting for this answer).
        let n = InternalGetWindowText(hwnd, &mut buf).max(0) as usize;
        let title = String::from_utf16_lossy(&buf[..n]);
        if title.trim().is_empty() {
            return None;
        }
        let mut owner_pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut owner_pid));
        if owner_pid == 0 {
            return None;
        }
        let mut pid = owner_pid;
        let mut hung = IsHungAppWindow(hwnd).as_bool();
        let uwp = class == "ApplicationFrameWindow";
        if uwp && let Some(core) = uwp_core_window(hwnd, &title) {
            let mut p = 0u32;
            GetWindowThreadProcessId(core, Some(&mut p));
            if p != 0 {
                pid = p;
            }
            hung |= IsHungAppWindow(core).as_bool();
        }
        Some((
            pid,
            AppWindow {
                hwnd: hwnd.0 as isize,
                owner_pid,
                title,
                hung,
                minimized: IsIconic(hwnd).as_bool(),
                uwp,
            },
        ))
    }
}

/// The UWP app's own window: usually a child of the frame. When the app is minimized,
/// Windows detaches it, so we look for a top-level window with the same title.
fn uwp_core_window(frame: HWND, title: &str) -> Option<HWND> {
    const CORE: PCWSTR = w!("Windows.UI.Core.CoreWindow");
    unsafe {
        if let Ok(h) = FindWindowExW(Some(frame), None, CORE, PCWSTR::null())
            && !h.is_invalid()
        {
            return Some(h);
        }
        let t = wide(title);
        FindWindowExW(None, None, CORE, PCWSTR(t.as_ptr()))
            .ok()
            .filter(|h| !h.is_invalid())
    }
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) }.max(0) as usize;
    from_wide(&buf[..n])
}

/// Groups windows by program PID, keeping each process's window order.
pub fn group(wins: Vec<(u32, AppWindow)>) -> Vec<AppProc> {
    let mut out: Vec<AppProc> = Vec::new();
    for (pid, w) in wins {
        match out.iter_mut().find(|a| a.pid == pid) {
            Some(a) => a.windows.push(w),
            None => out.push(AppProc { pid, windows: vec![w] }),
        }
    }
    out.sort_by_key(|a| a.pid);
    out
}

fn hwnd_of(w: &AppWindow) -> Result<HWND, String> {
    let h = HWND(w.hwnd as *mut core::ffi::c_void);
    let mut pid = 0u32;
    let alive = unsafe { IsWindow(Some(h)).as_bool() && GetWindowThreadProcessId(h, Some(&mut pid)) != 0 };
    if alive && pid == w.owner_pid {
        Ok(h)
    } else {
        Err("The window has already closed".into())
    }
}

/// Brings the window to the front: shows it if it is hidden (an app in the notification
/// area) and restores it if minimized. Only on an explicit user action.
pub fn switch_to(w: &AppWindow) -> ActionResult {
    let h = hwnd_of(w)?;
    unsafe {
        if !IsWindowVisible(h).as_bool() {
            let _ = ShowWindow(h, SW_SHOW);
        }
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        if SetForegroundWindow(h).as_bool() {
            Ok(())
        } else {
            Err("Windows did not allow switching to the window".into())
        }
    }
}

/// Closes the window politely: the program decides whether to ask about saving.
pub fn close(w: &AppWindow) -> ActionResult {
    let h = hwnd_of(w)?;
    unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) }.map_err(|e| err_text(&e))
}

/// Background thread that enumerates windows. A pass runs when the UI asks
/// (once per collector tick while the section is open); otherwise the thread sleeps.
///
/// The UI waits a few milliseconds for the answer in the same frame ([`AppsWorker::fetch`]),
/// so the new list is drawn together with the new snapshot, without an extra frame. If a pass
/// takes longer (say, some window's message loop hangs), the frame does not wait: the answer
/// arrives later and requests a repaint itself.
pub struct AppsWorker {
    tx: Sender<()>,
    rx: Receiver<Arc<AppList>>,
    waiting: Arc<AtomicBool>,
}

impl AppsWorker {
    pub fn spawn(notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, req_rx) = channel::<()>();
        let (res_tx, rx) = channel();
        let waiting = Arc::new(AtomicBool::new(false));
        let waiting2 = waiting.clone();
        std::thread::Builder::new()
            .name("radon-apps".into())
            .spawn(move || {
                while req_rx.recv().is_ok() {
                    // Several queued requests make one pass.
                    while req_rx.try_recv().is_ok() {}
                    let list = std::panic::catch_unwind(enumerate).unwrap_or_default();
                    let sync = waiting2.load(Ordering::SeqCst);
                    if res_tx.send(Arc::new(list)).is_err() {
                        return;
                    }
                    if !sync {
                        notify();
                    }
                }
            })
            .expect("apps thread");
        Self { tx, rx, waiting }
    }

    /// The latest finished list. With `refresh`, requests a new pass and waits up to `wait` for it.
    pub fn fetch(&self, refresh: bool, wait: Duration) -> Option<Arc<AppList>> {
        let mut last = self.rx.try_iter().last();
        if refresh {
            self.waiting.store(true, Ordering::SeqCst);
            if self.tx.send(()).is_ok()
                && let Ok(l) = self.rx.recv_timeout(wait)
            {
                last = Some(l);
            }
            self.waiting.store(false, Ordering::SeqCst);
            if let Some(l) = self.rx.try_iter().last() {
                last = Some(l);
            }
        }
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(title: &str) -> AppWindow {
        AppWindow {
            hwnd: 0,
            owner_pid: 0,
            title: title.into(),
            hung: false,
            minimized: false,
            uwp: false,
        }
    }

    #[test]
    fn groups_windows_by_pid() {
        let g = group(vec![(30, win("a")), (10, win("b")), (30, win("c"))]);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].pid, 10);
        assert_eq!(g[1].pid, 30);
        let titles: Vec<&str> = g[1].windows.iter().map(|w| w.title.as_str()).collect();
        assert_eq!(titles, ["a", "c"]);
    }

    /// Read-only: enumerating windows must take only a few milliseconds.
    #[test]
    fn enumerate_is_cheap() {
        let l = enumerate();
        let l2 = enumerate();
        println!(
            "apps: {}, windows: {}, hidden main windows: {}, processes with windows: {}, took {:?} / {:?}",
            l.apps.len(),
            l.apps.iter().map(|a| a.windows.len()).sum::<usize>(),
            l.hidden.iter().map(|a| a.windows.len()).sum::<usize>(),
            l.any_window.len(),
            l.took,
            l2.took
        );
        assert!(l2.took < Duration::from_millis(100));
        assert!(l2.any_window.windows(2).all(|w| w[0] < w[1]));
        for a in &l2.apps {
            assert!(a.windows.iter().all(|w| !w.title.trim().is_empty()));
            assert!(a.windows.iter().all(|w| l2.has_window(w.owner_pid)));
        }
        for a in &l2.hidden {
            assert!(a.windows.iter().all(|w| !w.title.trim().is_empty()));
            assert!(l2.has_window(a.pid));
        }
    }

    /// Starts its own minimized notepad.exe (without stealing focus), finds its window and closes it.
    /// Opens a window on the desktop, so it is manual only: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn finds_own_notepad() {
        use windows::Win32::System::Threading::{
            CreateProcessW, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW,
            TerminateProcess,
        };
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWMINNOACTIVE;
        use windows::core::PWSTR;

        let mut cmd = wide("notepad.exe");
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: SW_SHOWMINNOACTIVE.0 as u16,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        unsafe {
            CreateProcessW(
                None,
                Some(PWSTR(cmd.as_mut_ptr())),
                None,
                None,
                false,
                PROCESS_CREATION_FLAGS(0),
                None,
                None,
                &si,
                &mut pi,
            )
            .expect("start notepad");
        }
        let pid = pi.dwProcessId;
        let _h = crate::util::Handle(pi.hProcess);
        let _t = crate::util::Handle(pi.hThread);
        let mut found = None;
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(a) = enumerate().get(pid) {
                found = Some(a.clone());
                break;
            }
        }
        let r = std::panic::catch_unwind(|| {
            let a = found.expect("notepad window not found");
            assert_eq!(a.windows.len(), 1);
            let w = &a.windows[0];
            assert!(!w.uwp && !w.hung);
            assert_eq!(w.owner_pid, pid);
            assert!(w.minimized);
            println!("notepad {pid}: {:?}", w.title);
            // Polite close: an empty Notepad has nothing to save, so it closes by itself.
            close(w).expect("WM_CLOSE");
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(100));
                if enumerate().get(pid).is_none() {
                    return;
                }
            }
            panic!("notepad did not close");
        });
        unsafe {
            let _ = TerminateProcess(pi.hProcess, 0);
        }
        if let Err(e) = r {
            std::panic::resume_unwind(e);
        }
    }
}
