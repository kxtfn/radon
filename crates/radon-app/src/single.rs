//! Одна копия программы. Повторный запуск (например, ещё одно Ctrl+Shift+Esc)
//! выводит на передний план уже открытое окно.

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
use windows::core::w;

use radon_core::util::Handle;

/// Возвращает дескриптор мьютекса (держать до выхода) или None, если копия уже запущена.
/// `wait` — запуск после «Перезапустить от администратора»: ждём, пока старая копия закроется.
pub fn acquire(wait: bool) -> Option<Handle> {
    unsafe {
        let h = CreateMutexW(None, true, w!("Local\\Radon.TaskManager.SingleInstance"));
        let err = GetLastError();
        match h {
            Ok(h) if err != ERROR_ALREADY_EXISTS => Some(Handle(h)),
            Ok(h) if wait => {
                let r = WaitForSingleObject(h, 10_000);
                (r == WAIT_OBJECT_0 || r == WAIT_ABANDONED).then(|| Handle(h))
            }
            Ok(h) => {
                drop(Handle(h));
                radon_core::actions::focus_window(crate::app::TITLE);
                None
            }
            // Мьютекс создан копией с другими правами (например, от администратора).
            Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => {
                if wait {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    return acquire(false);
                }
                radon_core::actions::focus_window(crate::app::TITLE);
                None
            }
            Err(_) => None,
        }
    }
}
