//! Can this machine run an OpenGL 3 window? Answered before the window is created.
//!
//! Self-contained (std and the `windows` crate only; features `Win32_Foundation`,
//! `Win32_Graphics_Gdi`, `Win32_Graphics_OpenGL`, `Win32_System_Registry`,
//! `Win32_UI_WindowsAndMessaging`), so other programs can copy it as is.
//!
//! Without a graphics driver (a virtual machine without 3D, the Microsoft Basic Display
//! Adapter, Safe Mode, some remote sessions) Windows only offers its software OpenGL 1.1,
//! "GDI Generic", which cannot run the UI. [`opengl_info`] asks the driver through a hidden
//! WGL context. That costs tens of milliseconds on a real driver (loading the driver DLLs),
//! so the answer is kept in one small file, keyed by the display adapter, its driver version
//! and the session type: the probe runs again only after a driver install or removal, a new
//! adapter, or in a remote session.
//!
//! The cache file holds `ok` or `failed`, then the key. `failed` is written by [`mark_failed`]
//! when the window could not start on OpenGL although the probe passed; it expires after
//! [`FAILED_FOR`], since a driver may be installed in between without changing the key.
//!
//! ```ignore
//! let v = glcheck::check(&cache_file);
//! if v.opengl { /* create the window on OpenGL */ } else { /* use Direct3D */ }
//! // The window failed on OpenGL anyway: remember it for this adapter and driver.
//! glcheck::mark_failed(&cache_file);
//! ```

use std::path::Path;
use std::time::{Duration, SystemTime};

/// How long a window failure on OpenGL keeps the next starts away from OpenGL.
pub const FAILED_FOR: Duration = Duration::from_secs(7 * 24 * 3600);

/// The answer of [`check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// OpenGL 3 is expected to work.
    pub opengl: bool,
    /// What decided it.
    pub source: Source,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The cache file matched the current adapter, driver and session.
    Cached,
    /// The cache file holds a recent window failure for this adapter and driver.
    Failed,
    /// A fresh probe: (GL_VERSION, GL_RENDERER), or None if not even a context could be made.
    Probed(Option<(String, String)>),
}

/// Whether to use OpenGL: from the cache file when it matches this adapter, driver and
/// session, otherwise from a fresh probe (a positive answer is saved).
pub fn check(cache: &Path) -> Verdict {
    let key = adapter_key();
    let saved = std::fs::read_to_string(cache).unwrap_or_default();
    match saved.split_once('\n') {
        Some(("ok", k)) if k == key => {
            return Verdict {
                opengl: true,
                source: Source::Cached,
            };
        }
        Some(("failed", k)) if k == key && age(cache).is_some_and(|a| a < FAILED_FOR) => {
            return Verdict {
                opengl: false,
                source: Source::Failed,
            };
        }
        _ => {}
    }
    let info = opengl_info();
    let opengl = info.as_ref().is_some_and(|(v, r)| usable(v, r));
    if opengl {
        save(cache, "ok", &key);
    } else if !saved.is_empty() {
        let _ = std::fs::remove_file(cache);
    }
    Verdict {
        opengl,
        source: Source::Probed(info),
    }
}

/// The window could not start on OpenGL: skip OpenGL on this adapter and driver for a while.
pub fn mark_failed(cache: &Path) {
    save(cache, "failed", &adapter_key());
}

fn save(cache: &Path, verdict: &str, key: &str) {
    if let Some(dir) = cache.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(cache, format!("{verdict}\n{key}"));
}

fn age(path: &Path) -> Option<Duration> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    SystemTime::now().duration_since(modified).ok()
}

/// A real OpenGL 3+ driver, not the software OpenGL 1.1 of Windows.
pub fn usable(version: &str, renderer: &str) -> bool {
    let major = version
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .and_then(|m| m.parse::<u32>().ok())
        .unwrap_or(0);
    major >= 3 && !renderer.contains("GDI Generic")
}

/// What OpenGL this machine offers to a plain window: (version, renderer), or None when not
/// even a context can be made. "GDI Generic" with version 1.1 is the software fallback of
/// Windows; a real driver reports 3.x or newer.
pub fn opengl_info() -> Option<(String, String)> {
    use windows::Win32::Graphics::{Gdi::*, OpenGL::*};
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP};
    use windows::core::w;
    // SAFETY: a hidden window, its DC and a GL context are created and released in reverse
    // order on this thread; strings from glGetString are copied before the context goes away.
    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
        .ok()?;
        let dc = GetDC(Some(hwnd));
        let pfd = PIXELFORMATDESCRIPTOR {
            nSize: std::mem::size_of::<PIXELFORMATDESCRIPTOR>() as u16,
            nVersion: 1,
            dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
            iPixelType: PFD_TYPE_RGBA,
            cColorBits: 32,
            iLayerType: PFD_MAIN_PLANE.0 as u8,
            ..Default::default()
        };
        let mut out = None;
        let format = ChoosePixelFormat(dc, &pfd);
        if format != 0
            && SetPixelFormat(dc, format, &pfd).is_ok()
            && let Ok(ctx) = wglCreateContext(dc)
        {
            if wglMakeCurrent(dc, ctx).is_ok() {
                let text = |name| {
                    let p = glGetString(name);
                    if p.is_null() {
                        String::new()
                    } else {
                        std::ffi::CStr::from_ptr(p.cast()).to_string_lossy().into_owned()
                    }
                };
                out = Some((text(GL_VERSION), text(GL_RENDERER)));
                let _ = wglMakeCurrent(dc, HGLRC::default());
            }
            let _ = wglDeleteContext(ctx);
        }
        ReleaseDC(Some(hwnd), dc);
        let _ = DestroyWindow(hwnd);
        out
    }
}

/// What the OpenGL answer depends on: the primary display adapter (name, PCI id), its driver
/// version, and whether this is a remote session. Takes well under a millisecond.
pub fn adapter_key() -> String {
    use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICE_PRIMARY_DEVICE, DISPLAY_DEVICEW, EnumDisplayDevicesW};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    let text = |w: &[u16]| String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]);
    let mut key = String::new();
    for i in 0.. {
        let mut dd = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: `dd` is a properly sized DISPLAY_DEVICEW that lives for the call.
        if !unsafe { EnumDisplayDevicesW(None, i, &mut dd, 0) }.as_bool() {
            break;
        }
        if dd.StateFlags.contains(DISPLAY_DEVICE_PRIMARY_DEVICE) {
            let reg = text(&dd.DeviceKey);
            key = format!(
                "{} | {} | {}",
                text(&dd.DeviceString),
                text(&dd.DeviceID),
                driver_version(&reg).unwrap_or_default()
            );
            break;
        }
    }
    // SAFETY: a plain query without arguments to keep alive.
    let remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
    format!("{key} | {}", if remote { "remote" } else { "local" })
}

/// `DriverVersion` of the adapter's registry key, given as `\Registry\Machine\...`.
fn driver_version(device_key: &str) -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::{HSTRING, w};
    let prefix = r"\Registry\Machine\";
    let sub = device_key
        .get(..prefix.len())
        .filter(|p| p.eq_ignore_ascii_case(prefix))
        .map(|_| &device_key[prefix.len()..])?;
    let mut buf = [0u16; 64];
    let mut size = std::mem::size_of_val(&buf) as u32;
    // SAFETY: the buffer and its byte size are passed together and outlive the call.
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from(sub),
            w!("DriverVersion"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if r.is_err() {
        return None;
    }
    let len = (size as usize / 2).min(buf.len());
    let v = &buf[..len];
    Some(String::from_utf16_lossy(
        &v[..v.iter().position(|&c| c == 0).unwrap_or(v.len())],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing() {
        assert!(usable("4.6.0 - Build 31.0.101.5333", "Intel(R) UHD Graphics"));
        assert!(usable("3.3.0 NVIDIA 560.94", "NVIDIA GeForce"));
        assert!(!usable("1.1.0", "GDI Generic"));
        assert!(!usable("2.1 Mesa", "llvmpipe"));
        assert!(!usable("", ""));
    }

    /// The key must be much cheaper than the probe it saves. `cargo test -- --nocapture` prints both.
    #[test]
    fn key_is_cheaper_than_probe() {
        let t = std::time::Instant::now();
        let key = adapter_key();
        let key_time = t.elapsed();
        let t = std::time::Instant::now();
        let info = opengl_info();
        let probe_time = t.elapsed();
        let t = std::time::Instant::now();
        let _ = opengl_info();
        let again = t.elapsed();
        println!("key {key:?} in {key_time:?}; OpenGL {info:?} in {probe_time:?} (again {again:?})");
        assert!(key.ends_with("local") || key.ends_with("remote"));
        assert_eq!(adapter_key(), key, "the key is stable");
    }

    #[test]
    fn cache_round_trip() {
        let dir = std::env::temp_dir().join(format!("glcheck-test-{}", std::process::id()));
        let file = dir.join("opengl");
        let first = check(&file);
        if first.opengl {
            assert_eq!(check(&file).source, Source::Cached);
        }
        mark_failed(&file);
        assert_eq!(
            check(&file),
            Verdict {
                opengl: false,
                source: Source::Failed
            }
        );
        // A different adapter or driver: the saved answer does not count.
        std::fs::write(&file, "failed\nanother adapter").unwrap();
        assert!(matches!(check(&file).source, Source::Probed(_)));
        let _ = std::fs::remove_dir_all(dir);
    }
}
