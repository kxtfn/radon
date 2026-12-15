//! Приложения: программы с видимым окном верхнего уровня.
//!
//! `EnumWindows` → видимые окна без владельца, без `WS_EX_TOOLWINDOW`, не скрытые DWM
//! (cloaked), с заголовком → PID окна. У UWP-приложений окно-рамка принадлежит
//! ApplicationFrameHost.exe, а настоящий PID берётся из дочернего `Windows.UI.Core.CoreWindow`.
//! Окна одного процесса объединяются. Один проход стоит около миллисекунды и делается
//! в фоновом потоке, только пока раздел «Приложения» открыт.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, TRUE, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetShellWindow, GetWindow, GetWindowLongPtrW,
    GetWindowThreadProcessId, InternalGetWindowText, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible,
    PostMessageW, SW_RESTORE, SetForegroundWindow, ShowWindow, WM_CLOSE, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::actions::ActionResult;
use crate::util::{err_text, from_wide, wide};

/// Окно приложения.
#[derive(Clone, Debug)]
pub struct AppWindow {
    /// HWND как число: так структуру можно передавать между потоками.
    pub hwnd: isize,
    /// Процесс, которому принадлежит само окно (у UWP — ApplicationFrameHost.exe).
    /// Перед действием проверяем, что HWND всё ещё его: номера окон переиспользуются.
    pub owner_pid: u32,
    pub title: String,
    /// «Не отвечает» (`IsHungAppWindow`)
    pub hung: bool,
    pub minimized: bool,
    /// Окно-рамка UWP-приложения
    pub uwp: bool,
}

/// Процесс с окнами. Окна идут в порядке Z (первое — верхнее).
#[derive(Clone, Debug)]
pub struct AppProc {
    pub pid: u32,
    pub windows: Vec<AppWindow>,
}

#[derive(Clone, Debug, Default)]
pub struct AppList {
    /// По возрастанию PID
    pub apps: Vec<AppProc>,
    /// Процесс оболочки (explorer.exe рабочего стола): его дочерние программы — не его часть
    pub shell_pid: u32,
    /// Сколько занял проход
    pub took: Duration,
}

impl AppList {
    pub fn get(&self, pid: u32) -> Option<&AppProc> {
        self.apps
            .binary_search_by_key(&pid, |a| a.pid)
            .ok()
            .map(|i| &self.apps[i])
    }
}

/// Классы окон оболочки, которые видимы, но приложениями не являются.
const SHELL_CLASSES: &[&str] = &["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];

/// Один проход по окнам верхнего уровня.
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
    let wins = all.into_iter().filter_map(window).collect();
    let mut shell_pid = 0u32;
    unsafe {
        let shell = GetShellWindow();
        if !shell.is_invalid() {
            GetWindowThreadProcessId(shell, Some(&mut shell_pid));
        }
    }
    AppList {
        apps: group(wins),
        shell_pid,
        took: start.elapsed(),
    }
}

/// Окно приложения или None; возвращает и PID программы, к которой окно относится.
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
        // Скрытые DWM окна: приостановленные UWP-приложения, окна других рабочих столов.
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4).is_ok() && cloaked != 0 {
            return None;
        }
        let class = class_name(hwnd);
        if SHELL_CLASSES.contains(&class.as_str()) {
            return None;
        }
        let mut buf = [0u16; 512];
        // InternalGetWindowText не посылает WM_GETTEXT: не ждём ни зависшее окно, ни свой
        // поток интерфейса (он в это время может ждать нашего ответа).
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

/// Окно самого UWP-приложения: обычно дочернее у рамки; у свёрнутого приложения
/// Windows отцепляет его от рамки, и тогда ищем окно верхнего уровня с тем же заголовком.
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

/// Объединить окна по PID программы. Порядок окон внутри процесса сохраняется.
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

/// Вывести окно на передний план (свёрнутое — развернуть).
pub fn switch_to(w: &AppWindow) -> ActionResult {
    let h = hwnd_of(w)?;
    unsafe {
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

/// Вежливо закрыть окно: программа сама решит, спросить ли о сохранении.
pub fn close(w: &AppWindow) -> ActionResult {
    let h = hwnd_of(w)?;
    unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) }.map_err(|e| err_text(&e))
}

/// Фоновый поток перечисления окон. Проход делается по запросу интерфейса
/// (раз в тик сборщика, пока раздел открыт); без запросов поток спит.
///
/// Интерфейс ждёт ответ несколько миллисекунд в том же кадре ([`AppsWorker::fetch`]):
/// так новый список рисуется вместе с новым снимком, без лишнего кадра. Если проход
/// затянулся (например, завис чей-то оконный механизм), кадр не ждёт: ответ придёт позже
/// и сам попросит перерисовку.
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
                    // Несколько запросов подряд — один проход.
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

    /// Последний готовый список. С `refresh` — заказать новый проход и подождать его до `wait`.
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

    /// Только чтение: перечисление окон должно укладываться в несколько миллисекунд.
    #[test]
    fn enumerate_is_cheap() {
        let l = enumerate();
        let l2 = enumerate();
        println!(
            "apps: {}, windows: {}, took {:?} / {:?}",
            l.apps.len(),
            l.apps.iter().map(|a| a.windows.len()).sum::<usize>(),
            l.took,
            l2.took
        );
        assert!(l2.took < Duration::from_millis(100));
        for a in &l2.apps {
            assert!(a.windows.iter().all(|w| !w.title.trim().is_empty()));
        }
    }

    /// Запускает свой свёрнутый notepad.exe (без перехвата фокуса), находит его окно и закрывает.
    /// Открывает окно на рабочем столе, поэтому только вручную: `cargo test -- --ignored`.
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
            // Вежливое закрытие: у пустого «Блокнота» нечего сохранять, он закрывается сам.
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
