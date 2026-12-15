//! Single instance. Starting again (for example, another Ctrl+Shift+Esc)
//! brings the already open window to the front.

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
use windows::core::w;

use radon_core::util::Handle;

/// Returns the mutex handle (hold it until exit), or None if an instance is already running.
/// `wait`: started after "Restart as administrator", so wait for the old instance to close.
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
            // The mutex was created by an instance with different rights (for example, as administrator).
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
