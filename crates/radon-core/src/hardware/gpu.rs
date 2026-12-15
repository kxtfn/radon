//! Видеокарты: названия и память из DXGI, загрузка движков и занятая видеопамять из PDH
//! (подходит для любого производителя). Температура и частоты — из ядра графики Windows
//! (`D3DKMTQueryAdapterInfo`, как в стандартном диспетчере задач). NVML (библиотека NVIDIA)
//! загружается, только если драйвер NVIDIA не отдал температуру через WDDM: сама библиотека
//! занимает около 14 МБ и не освобождает их даже после выгрузки.
//!
//! Дискретная видеокарта ноутбука в простое полностью выключается, и запрос датчиков может
//! её разбудить. Поэтому датчики дискретной карты читаются только тогда, когда она и так
//! работает (есть нагрузка или занятая видеопамять).

use std::collections::HashMap;

use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1};
use windows::core::Interface;

use super::kmt::KmtAdapter;
use super::nvml::Nvml;
use super::pdh::{Counter, Query};
use crate::util::from_wide;

/// Типы движков, для которых рисуются графики.
pub const ENGINES: [&str; 4] = ["3D", "Copy", "VideoDecode", "VideoEncode"];

const VENDOR_NVIDIA: u32 = 0x10DE;
const VENDOR_MICROSOFT: u32 = 0x1414;
const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;
/// Видеокарта с собственной памятью от 256 МБ считается дискретной (у встроенных — 0–128 МБ).
const DISCRETE_VRAM: u64 = 256 << 20;

#[derive(Clone, Debug, Default)]
pub struct GpuInfo {
    pub name: String,
    pub vendor: u32,
    /// LUID адаптера: по нему сопоставляются экземпляры счётчиков PDH
    pub luid: u64,
    /// Выделенная видеопамять, байт
    pub dedicated: u64,
    /// Общая (системная) память, доступная видеокарте, байт
    pub shared: u64,
    /// Версия драйвера, как её показывает Windows («31.0.15.3667»)
    pub driver: Option<String>,
}

impl GpuInfo {
    pub fn is_nvidia(&self) -> bool {
        self.vendor == VENDOR_NVIDIA
    }

    /// Версия драйвера NVIDIA в привычном виде: 31.0.15.3667 → «536.67».
    pub fn nvidia_driver(&self) -> Option<String> {
        if !self.is_nvidia() {
            return None;
        }
        let d = self.driver.as_ref()?;
        let parts: Vec<u32> = d.split('.').filter_map(|p| p.parse().ok()).collect();
        if parts.len() != 4 {
            return None;
        }
        let v = (parts[2] % 10) * 10000 + parts[3];
        Some(format!("{}.{:02}", v / 100, v % 100))
    }
}

#[derive(Clone, Debug, Default)]
pub struct GpuSample {
    /// Загрузка движков из [`ENGINES`], %
    pub engines: [f32; 4],
    /// Общая загрузка — максимум по всем движкам, %
    pub total: f32,
    pub dedicated_used: Option<u64>,
    pub shared_used: Option<u64>,
    /// °C
    pub temp: Option<f32>,
    /// Частота ядра и памяти, МГц
    pub clock: Option<u32>,
    pub mem_clock: Option<u32>,
    /// Вентилятор: об/мин или % (NVML)
    pub fan_rpm: Option<u32>,
    pub fan_pct: Option<u32>,
    /// Потребление: Вт (NVML) или % от предела мощности (WDDM)
    pub power_w: Option<f32>,
    pub power_pct: Option<f32>,
    /// Дискретная видеокарта простаивает: датчики не читались, чтобы её не будить
    pub asleep: bool,
}

/// Аппаратные видеокарты через DXGI (без программного «Microsoft Basic Render Driver»).
pub fn adapters() -> Vec<GpuInfo> {
    let mut out = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return out;
    };
    for i in 0..16 {
        let Ok(a) = (unsafe { factory.EnumAdapters1(i) }) else {
            break;
        };
        let Ok(d) = (unsafe { a.GetDesc1() }) else { continue };
        if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE != 0 || d.VendorId == VENDOR_MICROSOFT {
            continue;
        }
        let luid = ((d.AdapterLuid.HighPart as u32 as u64) << 32) | d.AdapterLuid.LowPart as u64;
        if out.iter().any(|g: &GpuInfo| g.luid == luid) {
            continue;
        }
        let driver = unsafe { a.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok().map(|v| {
            let v = v as u64;
            format!(
                "{}.{}.{}.{}",
                v >> 48,
                (v >> 32) & 0xFFFF,
                (v >> 16) & 0xFFFF,
                v & 0xFFFF
            )
        });
        out.push(GpuInfo {
            name: from_wide(&d.Description).trim().to_string(),
            vendor: d.VendorId,
            luid,
            dedicated: d.DedicatedVideoMemory as u64,
            shared: d.SharedSystemMemory as u64,
            driver,
        });
    }
    out
}

enum NvState {
    NotTried,
    Failed,
    Loaded(Nvml),
}

pub(crate) struct GpuSampler {
    engine: Option<Counter>,
    dedicated: Option<Counter>,
    shared: Option<Counter>,
    /// (видеокарта, номер движка) → (тип из ENGINES или -1, сумма по процессам)
    acc: HashMap<(usize, u32), (i8, f64)>,
    /// Открываются при первом чтении датчиков; None внутри — не удалось
    kmt: Vec<Option<Option<KmtAdapter>>>,
    nvml: NvState,
}

impl GpuSampler {
    pub fn new(q: &mut Query, gpus: &[GpuInfo]) -> Self {
        let any = !gpus.is_empty();
        Self {
            engine: any.then(|| q.add("\\GPU Engine(*)\\Utilization Percentage")).flatten(),
            dedicated: any.then(|| q.add("\\GPU Adapter Memory(*)\\Dedicated Usage")).flatten(),
            shared: any.then(|| q.add("\\GPU Adapter Memory(*)\\Shared Usage")).flatten(),
            acc: HashMap::new(),
            kmt: (0..gpus.len()).map(|_| None).collect(),
            nvml: NvState::NotTried,
        }
    }

    pub fn sample(&mut self, q: &mut Query, gpus: &[GpuInfo]) -> Vec<GpuSample> {
        let mut out = vec![GpuSample::default(); gpus.len()];
        if gpus.is_empty() {
            return out;
        }
        let index = |name: &str| parse_luid(name).and_then(|l| gpus.iter().position(|g| g.luid == l));

        self.acc.clear();
        let acc = &mut self.acc;
        q.each(self.engine, |name, v| {
            let Some(i) = index(name) else { return };
            let Some(eng) = parse_engine(name) else { return };
            let ty = name
                .rsplit_once("engtype_")
                .and_then(|(_, t)| ENGINES.iter().position(|e| *e == t))
                .map_or(-1, |p| p as i8);
            acc.entry((i, eng)).or_insert((ty, 0.0)).1 += v;
        });
        for (&(i, _), &(ty, v)) in &self.acc {
            let v = v.clamp(0.0, 100.0) as f32;
            let g = &mut out[i];
            g.total = g.total.max(v);
            if ty >= 0 {
                g.engines[ty as usize] = g.engines[ty as usize].max(v);
            }
        }
        q.each(self.dedicated, |name, v| {
            if let Some(i) = index(name) {
                *out[i].dedicated_used.get_or_insert(0) += v as u64;
            }
        });
        q.each(self.shared, |name, v| {
            if let Some(i) = index(name) {
                *out[i].shared_used.get_or_insert(0) += v as u64;
            }
        });

        let mut nv_order = 0;
        for (i, gi) in gpus.iter().enumerate() {
            let g = &mut out[i];
            let k = nv_order;
            if gi.is_nvidia() {
                nv_order += 1;
            }
            if gi.dedicated >= DISCRETE_VRAM && g.total <= 0.0 && g.dedicated_used.unwrap_or(0) == 0 {
                g.asleep = true;
                continue;
            }
            if let Some(kmt) = self.kmt[i].get_or_insert_with(|| KmtAdapter::open(gi.luid)) {
                let s = kmt.sample();
                g.temp = s.temp;
                g.clock = s.clock;
                g.mem_clock = s.mem_clock;
                g.fan_rpm = s.fan_rpm;
                g.power_pct = s.power_pct;
            }
            if !gi.is_nvidia() || g.temp.is_some() {
                continue;
            }
            // Запасной путь для старых драйверов NVIDIA.
            if let NvState::NotTried = self.nvml {
                self.nvml = Nvml::load().map_or(NvState::Failed, NvState::Loaded);
            }
            let NvState::Loaded(nv) = &mut self.nvml else { continue };
            // Сопоставление по названию; если не вышло — по порядку среди карт NVIDIA.
            let dev = nv
                .devices
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(&gi.name))
                .or_else(|| nv.devices.get(k))
                .map(|d| d.1);
            if let Some(d) = dev {
                let s = nv.sample(d);
                g.temp = s.temp.map(|t| t as f32);
                g.clock = s.clock.or(g.clock);
                g.mem_clock = s.mem_clock.or(g.mem_clock);
                g.fan_pct = s.fan;
                g.power_w = s.power;
            }
        }
        out
    }
}

/// `…luid_0x00000000_0x0000D1B5_…` → 0x00000000_0000D1B5.
fn parse_luid(name: &str) -> Option<u64> {
    let rest = &name[name.find("luid_0x")? + 7..];
    let hi = u32::from_str_radix(rest.get(..8)?, 16).ok()?;
    let lo = u32::from_str_radix(rest.get(8..)?.strip_prefix("_0x")?.get(..8)?, 16).ok()?;
    Some(((hi as u64) << 32) | lo as u64)
}

/// `…_eng_3_engtype_3D` → 3.
fn parse_engine(name: &str) -> Option<u32> {
    let rest = &name[name.find("_eng_")? + 5..];
    rest.split('_').next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_instance_names() {
        let n = "pid_1234_luid_0x00000000_0x0000D1B5_phys_0_eng_3_engtype_VideoDecode";
        assert_eq!(parse_luid(n), Some(0xD1B5));
        assert_eq!(parse_engine(n), Some(3));
        assert_eq!(parse_luid("luid_0x00000001_0x00012878_phys_0"), Some(0x1_0001_2878));
        assert_eq!(parse_luid("garbage"), None);
    }

    #[test]
    fn nvidia_driver_version() {
        let g = GpuInfo {
            vendor: VENDOR_NVIDIA,
            driver: Some("31.0.15.3667".into()),
            ..Default::default()
        };
        assert_eq!(g.nvidia_driver().as_deref(), Some("536.67"));
    }
}
