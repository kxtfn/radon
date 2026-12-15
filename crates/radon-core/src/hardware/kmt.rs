//! Датчики видеокарты через ядро графики Windows (`D3DKMTQueryAdapterInfo`, WDDM 2.4+):
//! температура, вентилятор, мощность в процентах от предела, частоты ядра и памяти.
//! Так их получает стандартный диспетчер задач; библиотека производителя не нужна.

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_CLOSEADAPTER, D3DKMT_NODE_PERFDATA, D3DKMT_OPENADAPTERFROMLUID,
    D3DKMT_QUERYADAPTERINFO, D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo,
    KMTQAITYPE_ADAPTERPERFDATA, KMTQAITYPE_NODEPERFDATA, KMTQUERYADAPTERINFOTYPE,
};
use windows::Win32::Foundation::LUID;

#[derive(Clone, Copy, Debug, Default)]
pub struct KmtSample {
    /// °C
    pub temp: Option<f32>,
    /// Об/мин
    pub fan_rpm: Option<u32>,
    /// Потребление, % от предела мощности
    pub power_pct: Option<f32>,
    /// МГц
    pub clock: Option<u32>,
    pub mem_clock: Option<u32>,
}

pub struct KmtAdapter(u32);

impl KmtAdapter {
    pub fn open(luid: u64) -> Option<Self> {
        let mut o = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: LUID {
                LowPart: luid as u32,
                HighPart: (luid >> 32) as i32,
            },
            hAdapter: 0,
        };
        unsafe { D3DKMTOpenAdapterFromLuid(&mut o) }
            .is_ok()
            .then_some(Self(o.hAdapter))
    }

    fn query<T>(&self, ty: KMTQUERYADAPTERINFOTYPE, data: &mut T) -> bool {
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.0,
            Type: ty,
            pPrivateDriverData: (data as *mut T).cast(),
            PrivateDriverDataSize: std::mem::size_of::<T>() as u32,
        };
        unsafe { D3DKMTQueryAdapterInfo(&mut q) }.is_ok()
    }

    pub fn sample(&self) -> KmtSample {
        let mut s = KmtSample::default();
        let mut a = D3DKMT_ADAPTER_PERFDATA::default();
        if self.query(KMTQAITYPE_ADAPTERPERFDATA, &mut a) {
            // Температура — в десятых долях градуса, мощность — в десятых долях процента.
            s.temp = (a.Temperature > 0).then(|| a.Temperature as f32 / 10.0);
            s.fan_rpm = (a.FanRPM > 0).then_some(a.FanRPM);
            s.power_pct = (a.Power > 0).then(|| a.Power as f32 / 10.0);
            s.mem_clock = (a.MemoryFrequency > 0).then_some((a.MemoryFrequency / 1_000_000) as u32);
        }
        // Узел 0 — обычно движок 3D.
        let mut n = D3DKMT_NODE_PERFDATA::default();
        if self.query(KMTQAITYPE_NODEPERFDATA, &mut n) {
            s.clock = (n.Frequency > 0).then_some((n.Frequency / 1_000_000) as u32);
        }
        s
    }
}

impl Drop for KmtAdapter {
    fn drop(&mut self) {
        let c = D3DKMT_CLOSEADAPTER { hAdapter: self.0 };
        unsafe {
            let _ = D3DKMTCloseAdapter(&c);
        }
    }
}
