//! Small Win32 helpers: UTF-16 strings, handles, time.

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, SYSTEMTIME};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_ACCESS_RIGHTS};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::core::PCWSTR;

/// Rust string → UTF-16 with a terminating null.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 buffer (up to the first null) → String.
pub fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// String from a null-terminated UTF-16 pointer.
///
/// # Safety
/// `p` must be null or point to a null-terminated string.
pub unsafe fn from_pcwstr(p: PCWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { String::from_utf16_lossy(p.as_wide()) }
}

/// A handle that closes itself.
pub struct Handle(pub HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub fn open_process(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> windows::core::Result<Handle> {
    unsafe { OpenProcess(access, false, pid).map(Handle) }
}

/// FILETIME (100 ns units since 1601) → local time.
pub fn filetime_to_local(ft: i64) -> Option<SYSTEMTIME> {
    if ft <= 0 {
        return None;
    }
    let f = FILETIME {
        dwLowDateTime: ft as u32,
        dwHighDateTime: (ft >> 32) as u32,
    };
    unsafe {
        let mut utc = SYSTEMTIME::default();
        FileTimeToSystemTime(&f, &mut utc).ok()?;
        let mut local = SYSTEMTIME::default();
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
        Some(local)
    }
}

/// «15.12.2026 14:03:22»
pub fn format_local_time(ft: i64) -> String {
    match filetime_to_local(ft) {
        Some(t) => format!(
            "{:02}.{:02}.{} {:02}:{:02}:{:02}",
            t.wDay, t.wMonth, t.wYear, t.wHour, t.wMinute, t.wSecond
        ),
        None => "—".into(),
    }
}

/// Current time as FILETIME.
pub fn now_filetime() -> i64 {
    use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    let ft = unsafe { GetSystemTimeAsFileTime() };
    ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64
}

pub fn ft_to_u64(ft: &FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// Windows error text without the trailing newline.
pub fn err_text(e: &windows::core::Error) -> String {
    let m = e.message();
    let m = m.trim();
    if m.is_empty() {
        format!("code 0x{:08X}", e.code().0)
    } else {
        m.to_string()
    }
}
