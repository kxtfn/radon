//! NVML (библиотека драйвера NVIDIA): температура, частоты и мощность видеокарты.
//! Загружается динамически (`nvml.dll` из System32 или папки NVSMI) — без новых зависимостей
//! и без ошибки, если драйвера NVIDIA нет. Используется только как запасной путь (см. `gpu.rs`):
//! после загрузки процесс занимает примерно на 14 МБ больше, и выгрузка их не возвращает.

use std::ffi::{CStr, c_char, c_void};

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{PCSTR, w};

type Device = *mut c_void;
type Ret = i32;

type FnInit = unsafe extern "C" fn() -> Ret;
type FnCount = unsafe extern "C" fn(*mut u32) -> Ret;
type FnHandle = unsafe extern "C" fn(u32, *mut Device) -> Ret;
type FnName = unsafe extern "C" fn(Device, *mut c_char, u32) -> Ret;
type FnU32Arg = unsafe extern "C" fn(Device, u32, *mut u32) -> Ret;
type FnU32 = unsafe extern "C" fn(Device, *mut u32) -> Ret;

const NVML_TEMPERATURE_GPU: u32 = 0;
const NVML_CLOCK_GRAPHICS: u32 = 0;
const NVML_CLOCK_MEM: u32 = 2;

pub struct Nvml {
    lib: HMODULE,
    shutdown: FnInit,
    temperature: FnU32Arg,
    power: FnU32,
    clock: FnU32Arg,
    fan: Option<FnU32>,
    pub devices: Vec<(String, Device)>,
}

// Используется только в потоке сбора.
unsafe impl Send for Nvml {}

#[derive(Clone, Copy, Debug, Default)]
pub struct NvSample {
    /// °C
    pub temp: Option<u32>,
    /// Вт
    pub power: Option<f32>,
    /// МГц
    pub clock: Option<u32>,
    pub mem_clock: Option<u32>,
    /// %
    pub fan: Option<u32>,
}

macro_rules! sym {
    ($lib:expr, $name:literal, $t:ty) => {
        match unsafe { GetProcAddress($lib, PCSTR(concat!($name, "\0").as_ptr())) } {
            Some(f) => unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $t>(f) },
            None => {
                unsafe {
                    let _ = FreeLibrary($lib);
                }
                return None;
            }
        }
    };
}

impl Nvml {
    pub fn load() -> Option<Self> {
        let lib = unsafe {
            LoadLibraryW(w!("nvml.dll"))
                .or_else(|_| LoadLibraryW(w!("C:\\Program Files\\NVIDIA Corporation\\NVSMI\\nvml.dll")))
                .ok()?
        };
        let init = sym!(lib, "nvmlInit_v2", FnInit);
        let shutdown = sym!(lib, "nvmlShutdown", FnInit);
        let count = sym!(lib, "nvmlDeviceGetCount_v2", FnCount);
        let handle = sym!(lib, "nvmlDeviceGetHandleByIndex_v2", FnHandle);
        let name = sym!(lib, "nvmlDeviceGetName", FnName);
        let temperature = sym!(lib, "nvmlDeviceGetTemperature", FnU32Arg);
        let power = sym!(lib, "nvmlDeviceGetPowerUsage", FnU32);
        let clock = sym!(lib, "nvmlDeviceGetClockInfo", FnU32Arg);
        let fan = unsafe { GetProcAddress(lib, PCSTR(c"nvmlDeviceGetFanSpeed".as_ptr().cast())) }
            .map(|f| unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, FnU32>(f) });
        if unsafe { init() } != 0 {
            unsafe {
                let _ = FreeLibrary(lib);
            }
            return None;
        }
        let mut n = 0u32;
        unsafe {
            count(&mut n);
        }
        let mut devices = Vec::new();
        for i in 0..n.min(16) {
            let mut d: Device = std::ptr::null_mut();
            if unsafe { handle(i, &mut d) } != 0 {
                continue;
            }
            let mut buf = [0 as c_char; 96];
            let nm = if unsafe { name(d, buf.as_mut_ptr(), buf.len() as u32) } == 0 {
                unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned()
            } else {
                String::new()
            };
            devices.push((nm, d));
        }
        Some(Self {
            lib,
            shutdown,
            temperature,
            power,
            clock,
            fan,
            devices,
        })
    }

    pub fn sample(&mut self, d: Device) -> NvSample {
        let u32_arg = |f: FnU32Arg, arg: u32| {
            let mut v = 0u32;
            (unsafe { f(d, arg, &mut v) } == 0).then_some(v)
        };
        let u32_get = |f: FnU32| {
            let mut v = 0u32;
            (unsafe { f(d, &mut v) } == 0).then_some(v)
        };
        let fan = match self.fan {
            Some(f) => {
                let v = u32_get(f);
                if v.is_none() {
                    // У ноутбуков вентилятор видеокарты обычно не виден драйверу — больше не спрашиваем.
                    self.fan = None;
                }
                v
            }
            None => None,
        };
        NvSample {
            temp: u32_arg(self.temperature, NVML_TEMPERATURE_GPU),
            power: u32_get(self.power).map(|mw| mw as f32 / 1000.0),
            clock: u32_arg(self.clock, NVML_CLOCK_GRAPHICS),
            mem_clock: u32_arg(self.clock, NVML_CLOCK_MEM),
            fan,
        }
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
            let _ = FreeLibrary(self.lib);
        }
    }
}
