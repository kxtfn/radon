//! Battery: charge level and power mode (`GetSystemPowerStatus`), wear and charge/discharge power
//! (`IOCTL_BATTERY_QUERY_INFORMATION` / `IOCTL_BATTERY_QUERY_STATUS`). No WMI.

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW,
};
use windows::Win32::System::Power::{
    BATTERY_INFORMATION, BATTERY_QUERY_INFORMATION, BATTERY_QUERY_INFORMATION_LEVEL, BATTERY_STATUS,
    BATTERY_WAIT_STATUS, BatteryDeviceName, BatteryInformation, BatteryManufactureName, GetSystemPowerStatus,
    IOCTL_BATTERY_QUERY_INFORMATION, IOCTL_BATTERY_QUERY_STATUS, IOCTL_BATTERY_QUERY_TAG, SYSTEM_POWER_STATUS,
};
use windows::core::{GUID, PCWSTR};

use super::dev;
use crate::util::{Handle, from_wide};

const GUID_DEVICE_BATTERY: GUID = GUID::from_u128(0x72631e54_78a4_11d0_bcf7_00aa00b7b32a);
const GENERIC_READ_WRITE: u32 = 0xC000_0000;
const BATTERY_CAPACITY_RELATIVE: u32 = 0x4000_0000;
const BATTERY_CHARGING: u32 = 4;
const BATTERY_UNKNOWN: u32 = 0xFFFF_FFFF;
const BATTERY_UNKNOWN_RATE: i32 = i32::MIN;

#[derive(Clone, Debug, Default)]
pub struct BatteryInfo {
    pub name: String,
    pub manufacturer: String,
    /// "Li-ion", "Li-polymer"...
    pub chemistry: String,
    /// Design capacity, mWh
    pub designed: Option<u32>,
    /// Current full-charge capacity, mWh
    pub full: Option<u32>,
    pub cycles: Option<u32>,
}

impl BatteryInfo {
    /// Wear, %: how much lower the full capacity is than the design capacity.
    pub fn wear(&self) -> Option<f32> {
        let (d, f) = (self.designed? as f32, self.full? as f32);
        (d > 0.0).then(|| ((1.0 - f / d) * 100.0).max(0.0))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BatterySample {
    /// Charge level, %
    pub percent: Option<u8>,
    /// Running on mains power
    pub ac: Option<bool>,
    pub charging: bool,
    /// Remaining battery run time, s
    pub secs_left: Option<u32>,
    /// Charge (+) or discharge (-) power, mW
    pub rate: Option<i32>,
}

pub(crate) struct BatteryDev {
    h: Handle,
    tag: u32,
}

/// Whether the system has a battery at all.
fn present() -> bool {
    let mut st = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut st) }.is_ok() && st.BatteryFlag != 128 && st.BatteryFlag != 255
}

/// Open the first battery and read its constant properties.
pub(crate) fn open() -> Option<(BatteryInfo, Option<BatteryDev>)> {
    if !present() {
        return None;
    }
    let dev = device_path()
        .and_then(|p| dev::open(&p, GENERIC_READ_WRITE))
        .and_then(|h| {
            dev::ioctl_exact::<u32, u32>(&h, IOCTL_BATTERY_QUERY_TAG, &0)
                .filter(|t| *t != 0)
                .map(|tag| BatteryDev { h, tag })
        });
    let mut info = BatteryInfo::default();
    if let Some(d) = &dev {
        if let Some(bi) = dev::ioctl_exact::<_, BATTERY_INFORMATION>(
            &d.h,
            IOCTL_BATTERY_QUERY_INFORMATION,
            &d.query(BatteryInformation),
        ) {
            if bi.Capabilities & BATTERY_CAPACITY_RELATIVE == 0 {
                let known = |v: u32| (v != 0 && v != BATTERY_UNKNOWN).then_some(v);
                info.designed = known(bi.DesignedCapacity);
                info.full = known(bi.FullChargedCapacity);
            }
            info.cycles = (bi.CycleCount > 0).then_some(bi.CycleCount);
            let chem = String::from_utf8_lossy(&bi.Chemistry)
                .trim_matches(['\0', ' '])
                .to_string();
            info.chemistry = match chem.to_ascii_uppercase().as_str() {
                "LION" | "LI-I" | "LI I" => "Li-ion".into(),
                "LIP" | "LIPO" => "Li-polymer".into(),
                "NIMH" => "NiMH".into(),
                "PBAC" => "Lead acid".into(),
                _ => chem,
            };
        }
        // The driver returns strings of any length up to the buffer size.
        let text = |level| {
            let mut buf = [0u64; 64];
            dev::ioctl(&d.h, IOCTL_BATTERY_QUERY_INFORMATION, &d.query(level), &mut buf)
                .map(|n| {
                    let w = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u16>(), n / 2) };
                    from_wide(w).trim().to_string()
                })
                .unwrap_or_default()
        };
        info.name = text(BatteryDeviceName);
        info.manufacturer = text(BatteryManufactureName);
    }
    Some((info, dev))
}

impl BatteryDev {
    fn query(&self, level: BATTERY_QUERY_INFORMATION_LEVEL) -> BATTERY_QUERY_INFORMATION {
        BATTERY_QUERY_INFORMATION {
            BatteryTag: self.tag,
            InformationLevel: level,
            AtRate: 0,
        }
    }
}

pub(crate) fn sample(dev: Option<&BatteryDev>) -> BatterySample {
    let mut s = BatterySample::default();
    let mut st = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut st) }.is_ok() {
        s.percent = (st.BatteryLifePercent <= 100).then_some(st.BatteryLifePercent);
        s.ac = match st.ACLineStatus {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        };
        s.charging = st.BatteryFlag & 8 != 0;
        s.secs_left = (st.BatteryLifeTime != u32::MAX).then_some(st.BatteryLifeTime);
    }
    if let Some(d) = dev {
        let w = BATTERY_WAIT_STATUS {
            BatteryTag: d.tag,
            ..Default::default()
        };
        if let Some(bs) = dev::ioctl_exact::<_, BATTERY_STATUS>(&d.h, IOCTL_BATTERY_QUERY_STATUS, &w) {
            if bs.Rate != BATTERY_UNKNOWN_RATE {
                s.rate = Some(bs.Rate);
            }
            s.charging |= bs.PowerState & BATTERY_CHARGING != 0;
        }
    }
    s
}

/// Device path of the first battery (`\\?\ACPI#PNP0C0A#...`).
fn device_path() -> Option<String> {
    unsafe {
        let mut len = 0u32;
        if CM_Get_Device_Interface_List_SizeW(
            &mut len,
            &GUID_DEVICE_BATTERY,
            PCWSTR::null(),
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
        .0 != 0
            || len <= 1
        {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        if CM_Get_Device_Interface_ListW(
            &GUID_DEVICE_BATTERY,
            PCWSTR::null(),
            &mut buf,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
        .0 != 0
        {
            return None;
        }
        let first = from_wide(&buf);
        (!first.is_empty()).then_some(first)
    }
}
