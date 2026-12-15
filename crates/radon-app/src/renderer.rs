//! Opening the window on any Windows machine.
//!
//! OpenGL is the light default. Where it is missing (a virtual machine without 3D, the
//! Microsoft Basic Display Adapter before a driver is installed, Safe Mode, some remote
//! sessions), Radon runs on Direct3D 12, which falls back to WARP, the software device built
//! into every Windows 10 and 11. The OpenGL check before the window (see [`crate::glcheck`])
//! catches most of these; if the window still fails on OpenGL, Radon starts again on
//! Direct3D in a new process (a process can create its window system only once). If even
//! Direct3D fails, a system message box explains why instead of Radon silently not starting.
//!
//! `RADON_RENDERER=gl|d3d|warp` forces a renderer. Test switches: `RADON_TEST_NO_GL=1` plays a
//! window failure on OpenGL (`=probe` plays a machine whose probe finds no OpenGL 3),
//! `RADON_TEST_NO_D3D=1` makes Direct3D find no adapter (the message box is then only logged).

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui_wgpu::WgpuSetup;

use crate::i18n::l;
use crate::lf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Renderer {
    OpenGl,
    Direct3D,
    /// Direct3D 12 on the WARP software device only (testing and broken drivers).
    Warp,
}

/// Forces a renderer; also set by the parent process when it restarts Radon after OpenGL failed.
const ENV: &str = "RADON_RENDERER";
/// Set on the restarted process: the id of the process whose window failed on OpenGL.
const PARENT: &str = "RADON_PARENT";

/// What the window runs on: the device name and whether it renders in software.
/// The label is built when shown, so it follows the language setting.
static IN_USE: OnceLock<(String, bool)> = OnceLock::new();

/// Process start, for the startup timings written to the log.
static STARTED: OnceLock<Instant> = OnceLock::new();

pub fn since_start() -> u128 {
    STARTED.get().map_or(0, |t| t.elapsed().as_millis())
}

/// The window is drawn by the CPU (WARP): every frame is expensive.
pub fn software() -> bool {
    IN_USE.get().is_some_and(|(_, soft)| *soft)
}

/// "OpenGL" or "Direct3D 12 · <adapter> (software)" in the current language.
pub fn graphics() -> Option<String> {
    let (name, soft) = IN_USE.get()?;
    Some(if *soft {
        format!("{name}{}", l(" (software)", " (программно)"))
    } else {
        name.clone()
    })
}

/// What the environment asks for, read once at start.
pub struct Start {
    forced: Option<Renderer>,
    parent: Option<u32>,
}

impl Start {
    /// Reads and clears the renderer variables, so programs started from Radon
    /// (Run new task, Open file location) do not inherit them.
    pub fn from_env() -> Self {
        let _ = STARTED.set(Instant::now());
        let forced = match std::env::var(ENV).as_deref() {
            Ok("d3d") => Some(Renderer::Direct3D),
            Ok("warp") => Some(Renderer::Warp),
            Ok("gl") => Some(Renderer::OpenGl),
            _ => None,
        };
        let parent = std::env::var(PARENT).ok().and_then(|v| v.parse().ok());
        // SAFETY: called first thing in main, before any other thread exists.
        unsafe {
            std::env::remove_var(ENV);
            std::env::remove_var(PARENT);
        }
        Self { forced, parent }
    }

    /// Started again by a process whose window failed on OpenGL.
    pub fn is_restart(&self) -> bool {
        self.parent.is_some()
    }

    /// The restarted process waits for its parent to exit, so the single-instance mutex is free
    /// and the start is not handed back to a window that is about to close.
    pub fn wait_for_parent(&self) {
        if let (Some(pid), Ok(exe)) = (self.parent, std::env::current_exe()) {
            let t = Instant::now();
            wait_for_process(pid, &exe, Duration::from_secs(5));
            log(&format!(
                "restarted on Direct3D, waited {} ms for the parent",
                t.elapsed().as_millis()
            ));
        }
    }

    pub fn choose(&self) -> Renderer {
        if let Some(r) = self.forced {
            return r;
        }
        let t = Instant::now();
        if std::env::var("RADON_TEST_NO_GL").is_ok_and(|v| v == "probe") {
            log("no OpenGL 3 (RADON_TEST_NO_GL=probe): starting on Direct3D");
            return Renderer::Direct3D;
        }
        let Some(cache) = gl_cache() else {
            return Renderer::OpenGl;
        };
        let v = crate::glcheck::check(&cache);
        match v.source {
            crate::glcheck::Source::Cached => {}
            crate::glcheck::Source::Failed => {
                log("OpenGL failed here recently: starting on Direct3D");
            }
            crate::glcheck::Source::Probed(info) => {
                log(&format!(
                    "OpenGL probe: {info:?}, usable: {}, {} ms",
                    v.opengl,
                    t.elapsed().as_millis()
                ));
            }
        }
        if v.opengl { Renderer::OpenGl } else { Renderer::Direct3D }
    }
}

fn data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|p| !p.is_empty())
        .map(|p| PathBuf::from(p).join("Radon"))
}

/// The OpenGL verdict for this adapter and driver (see [`crate::glcheck`]).
fn gl_cache() -> Option<PathBuf> {
    Some(data_dir()?.join("opengl"))
}

pub fn options(renderer: Renderer, viewport: eframe::egui::ViewportBuilder) -> eframe::NativeOptions {
    let mut o = eframe::NativeOptions {
        viewport,
        // No vsync: the Intel OpenGL driver busy-waits for the screen refresh and burns
        // ~40 ms of CPU per frame. We cap the frame rate ourselves (see RadonApp::logic).
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: false,
            ..Default::default()
        },
        ..Default::default()
    };
    if renderer == Renderer::OpenGl {
        o.renderer = eframe::Renderer::Glow;
        return o;
    }
    let software = renderer == Renderer::Warp;
    let no_d3d = std::env::var_os("RADON_TEST_NO_D3D").is_some();
    o.renderer = eframe::Renderer::Wgpu;
    // Vsync (Fifo on DXGI) measured cheapest here: idle 0.6% of a core like OpenGL, and at the
    // 60 fps cap of RadonApp::logic 12% against 13% for Mailbox and 18% for Immediate.
    o.wgpu_options.surface.present_mode = wgpu::PresentMode::AutoVsync;
    if let WgpuSetup::CreateNew(setup) = &mut o.wgpu_options.wgpu_setup {
        let base = setup.device_descriptor.clone();
        setup.device_descriptor = Arc::new(move |adapter| {
            let mut d = base(adapter);
            // wgpu's defaults reserve memory for games: 64-256 MB allocator blocks and a
            // shader-visible heap of a million descriptors. Small blocks and 65536 descriptors
            // (egui needs one per texture) cut private memory from ~380 MB to ~145 MB.
            d.memory_hints = wgpu::MemoryHints::MemoryUsage;
            d.required_limits.max_non_sampler_bindings = 65_536;
            d
        });
        setup.instance_descriptor.backends = wgpu::Backends::DX12;
        setup.power_preference = wgpu::PowerPreference::LowPower;
        // A real GPU when there is one, otherwise the WARP software device.
        setup.native_adapter_selector = Some(Arc::new(move |adapters, _surface| {
            if no_d3d {
                return Err("no Direct3D 12 adapter (RADON_TEST_NO_D3D)".to_string());
            }
            adapters
                .iter()
                .find(|a| (a.get_info().device_type == wgpu::DeviceType::Cpu) == software)
                .or_else(|| adapters.first())
                .cloned()
                .ok_or_else(|| "no Direct3D 12 adapter, not even WARP".to_string())
        }));
    }
    o
}

/// Records which device the window got, from the creation context.
pub fn record(cc: &eframe::CreationContext<'_>) {
    let (name, soft) = match &cc.wgpu_render_state {
        Some(rs) => {
            let info = rs.adapter.get_info();
            (
                format!("Direct3D 12 · {}", info.name),
                info.device_type == wgpu::DeviceType::Cpu,
            )
        }
        // The GPU OpenGL actually runs on: on a laptop with two GPUs Windows gives Radon the
        // power-saving one unless the user picked another in Settings → Display → Graphics.
        None => match &cc.gl {
            Some(gl) => {
                use eframe::glow::HasContext;
                let gpu = unsafe { gl.get_parameter_string(eframe::glow::RENDERER) };
                let gpu = gpu.trim();
                let soft = gpu.contains("GDI Generic") || gpu.contains("llvmpipe");
                if gpu.is_empty() {
                    ("OpenGL".to_string(), false)
                } else {
                    (format!("OpenGL · {gpu}"), soft)
                }
            }
            None => ("OpenGL".to_string(), false),
        },
    };
    // Slow starts (software rendering, slow disks) are worth knowing about.
    if since_start() > 3000 || cc.wgpu_render_state.is_some() {
        log(&format!(
            "window ready after {} ms on {name}{}",
            since_start(),
            if soft { " (software)" } else { "" }
        ));
    }
    let _ = IN_USE.set((name, soft));
}

/// The window failed on OpenGL: remember it and start a new process on Direct3D with the same
/// arguments (Windows starts the Task Manager replacement as `radon.exe taskmgr.exe /args`).
/// Returns false if the restart itself failed.
pub fn restart_on_direct3d() -> bool {
    if let Some(cache) = gl_cache() {
        crate::glcheck::mark_failed(&cache);
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env(ENV, "d3d")
        .env(PARENT, std::process::id().to_string())
        .spawn()
        .is_ok()
}

/// Appends a line to %LOCALAPPDATA%\Radon\radon.log (not next to the exe: that may be
/// Program Files). Returns the log path.
pub fn log(line: &str) -> Option<PathBuf> {
    let path = data_dir()?.join("radon.log");
    std::fs::create_dir_all(path.parent()?).ok()?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok()?;
    let stamp = radon_core::util::format_local_time(radon_core::util::now_filetime());
    writeln!(f, "[{stamp}] {line}").ok()?;
    Some(path)
}

/// Panics are written to the log.
pub fn install_panic_log() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log(&format!("panic: {info}"));
        default(info);
    }));
}

/// The window could not be created at all: explain why in a system message box.
pub fn fail(renderer: Renderer, error: &str) {
    let log_path = log(&format!("start failed on {renderer:?}: {error}"));
    let text = format!(
        "{}\n\n{}\n\n{}{}",
        l(
            "Radon could not open its window: neither OpenGL 3 nor Direct3D 12 (including the WARP software device) is available.",
            "Radon не смог открыть окно: недоступны ни OpenGL 3, ни Direct3D 12 (включая программное устройство WARP).",
        ),
        l(
            "Install or update the graphics driver. In a virtual machine, turn on 3D acceleration or install the guest additions.",
            "Установите или обновите драйвер видеокарты. В виртуальной машине включите 3D-ускорение или установите дополнения гостевой ОС.",
        ),
        lf!("Technical details: {}", "Технические подробности: {}", error),
        log_path
            .map(|p| lf!("\nLog: {}", "\nЖурнал: {}", p.display()))
            .unwrap_or_default(),
    );
    if std::env::var_os("RADON_TEST_NO_D3D").is_some() {
        // Tests check the text in the log instead of leaving a box on the screen.
        log(&format!("message box (not shown in the test): {text}"));
        return;
    }
    error_box("Radon", &text);
}

/// A plain system message box with an error icon: works without any GPU or UI toolkit.
fn error_box(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW};
    use windows::core::HSTRING;
    // SAFETY: both strings are NUL terminated and outlive the synchronous call; no owner window.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

/// Waits up to `timeout` for process `pid` to exit, but only if it runs `exe`: the id may
/// already belong to an unrelated process.
fn wait_for_process(pid: u32, exe: &std::path::Path, timeout: Duration) {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        QueryFullProcessImageNameW, WaitForSingleObject,
    };
    // SAFETY: the buffer is sized and written by the call; the handle is closed once.
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return;
        };
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let same = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len)
            .is_ok()
            && std::ffi::OsString::from_wide(&buf[..len as usize]).eq_ignore_ascii_case(exe.as_os_str());
        if same {
            WaitForSingleObject(h, timeout.as_millis().min(u32::MAX as u128) as u32);
        }
        let _ = CloseHandle(h);
    }
}
