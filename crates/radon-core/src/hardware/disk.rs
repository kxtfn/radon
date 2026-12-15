//! Диски: модель, тип (SSD/HDD, шина) и размер — `IOCTL_STORAGE_QUERY_PROPERTY` и
//! `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX` без прав администратора; тома и их занятость;
//! чтение, запись и активность — PDH `\PhysicalDisk(*)`.

use std::sync::Arc;

use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};

use super::dev;
use super::pdh::{Counter, Query};
use crate::util::{from_wide, wide};

const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
const STORAGE_DEVICE_PROPERTY: u32 = 0;
const STORAGE_DEVICE_SEEK_PENALTY_PROPERTY: u32 = 7;
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    Nvme,
    Sata,
    Ata,
    Usb,
    Sd,
    Raid,
    Scsi,
    Virtual,
    Other,
}

#[derive(Clone, Debug)]
pub struct DiskInfo {
    /// Номер диска (`PhysicalDriveN`, «Диск N»)
    pub index: u32,
    pub model: String,
    pub bus: Bus,
    /// Some(true) — SSD, Some(false) — HDD, None — неизвестно
    pub ssd: Option<bool>,
    /// Байт
    pub size: u64,
    pub removable: bool,
}

#[derive(Clone, Debug)]
pub struct Volume {
    pub letter: char,
    pub label: String,
    pub fs: String,
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Debug, Default)]
pub struct DiskSample {
    /// Байт/с
    pub read: u64,
    pub write: u64,
    /// Активность, %
    pub active: f32,
    pub volumes: Arc<Vec<Volume>>,
}

#[repr(C)]
struct PropertyQuery {
    property_id: u32,
    query_type: u32,
    additional: [u8; 4],
}

pub fn disks() -> Vec<DiskInfo> {
    let mut out = Vec::new();
    let mut buf = vec![0u64; 160];
    for index in 0..32u32 {
        let Some(h) = dev::open(&format!("\\\\.\\PhysicalDrive{index}"), 0) else {
            continue;
        };
        let q = PropertyQuery {
            property_id: STORAGE_DEVICE_PROPERTY,
            query_type: 0,
            additional: [0; 4],
        };
        let (mut model, mut bus, mut removable) = (String::new(), Bus::Other, false);
        if let Some(n) = dev::ioctl(&h, IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut buf) {
            let b = dev::bytes(&buf, n);
            removable = b.get(10).copied().unwrap_or(0) != 0;
            let vendor = dev::cstr_at(b, dev::u32_at(b, 12) as usize);
            let product = dev::cstr_at(b, dev::u32_at(b, 16) as usize);
            model = if vendor.is_empty() || product.to_lowercase().starts_with(&vendor.to_lowercase()) {
                product
            } else {
                format!("{vendor} {product}")
            };
            bus = match dev::u32_at(b, 28) {
                17 => Bus::Nvme,
                11 => Bus::Sata,
                3 | 2 => Bus::Ata,
                7 => Bus::Usb,
                12 | 13 => Bus::Sd,
                8 | 16 => Bus::Raid,
                1 | 10 => Bus::Scsi,
                14 | 15 => Bus::Virtual,
                _ => Bus::Other,
            };
        }
        let q = PropertyQuery {
            property_id: STORAGE_DEVICE_SEEK_PENALTY_PROPERTY,
            ..q
        };
        let ssd = dev::ioctl(&h, IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut buf)
            .filter(|n| *n >= 9)
            .map(|n| dev::bytes(&buf, n)[8] == 0);
        // DISK_GEOMETRY (24 байта), затем размер диска.
        let size = dev::ioctl_out(&h, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &mut buf)
            .filter(|n| *n >= 32)
            .map_or(0, |n| dev::u64_at(dev::bytes(&buf, n), 24));
        out.push(DiskInfo {
            index,
            model,
            bus,
            // У NVMe поиск дорожек не бывает, даже если устройство не ответило на запрос.
            ssd: ssd.or((bus == Bus::Nvme).then_some(true)),
            size,
            removable,
        });
    }
    out
}

/// Тома с буквами: (номер диска, том).
fn volumes() -> Vec<(u32, Volume)> {
    let mut out = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    let mut buf = vec![0u64; 8];
    for i in 0..26u8 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i) as char;
        let root = wide(&format!("{letter}:\\"));
        let kind = unsafe { GetDriveTypeW(windows::core::PCWSTR(root.as_ptr())) };
        if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
            continue;
        }
        // VOLUME_DISK_EXTENTS: число частей, затем DiskNumber первой части.
        let Some(disk) = dev::open(&format!("\\\\.\\{letter}:"), 0)
            .and_then(|h| dev::ioctl_out(&h, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &mut buf))
            .filter(|n| *n >= 12)
            .map(|n| dev::u32_at(dev::bytes(&buf, n), 8))
        else {
            continue;
        };
        let (mut label, mut fs) = ([0u16; 128], [0u16; 32]);
        let (mut total, mut free) = (0u64, 0u64);
        unsafe {
            let r = windows::core::PCWSTR(root.as_ptr());
            if GetDiskFreeSpaceExW(r, None, Some(&mut total), Some(&mut free)).is_err() {
                continue;
            }
            let _ = GetVolumeInformationW(r, Some(&mut label), None, None, None, Some(&mut fs));
        }
        out.push((
            disk,
            Volume {
                letter,
                label: from_wide(&label),
                fs: from_wide(&fs),
                total,
                free,
            },
        ));
    }
    out
}

pub(crate) struct DiskSampler {
    read: Option<Counter>,
    write: Option<Counter>,
    idle: Option<Counter>,
    /// Тома по дискам; обновляются раз в несколько замеров
    vols: Vec<Arc<Vec<Volume>>>,
    ticks: u32,
}

impl DiskSampler {
    pub fn new(q: &mut Query, disks: &[DiskInfo]) -> Self {
        let any = !disks.is_empty();
        Self {
            read: any.then(|| q.add("\\PhysicalDisk(*)\\Disk Read Bytes/sec")).flatten(),
            write: any.then(|| q.add("\\PhysicalDisk(*)\\Disk Write Bytes/sec")).flatten(),
            idle: any.then(|| q.add("\\PhysicalDisk(*)\\% Idle Time")).flatten(),
            vols: Vec::new(),
            ticks: 0,
        }
    }

    pub fn sample(&mut self, q: &mut Query, disks: &[DiskInfo]) -> Vec<DiskSample> {
        if self.ticks.is_multiple_of(10) || self.vols.len() != disks.len() {
            let all = volumes();
            self.vols = disks
                .iter()
                .map(|d| {
                    Arc::new(
                        all.iter()
                            .filter(|(n, _)| *n == d.index)
                            .map(|(_, v)| v.clone())
                            .collect(),
                    )
                })
                .collect();
        }
        self.ticks = self.ticks.wrapping_add(1);

        let mut out: Vec<DiskSample> = self
            .vols
            .iter()
            .map(|v| DiskSample {
                volumes: v.clone(),
                ..Default::default()
            })
            .collect();
        // Экземпляр «0 C: D:» — номер диска и его тома.
        let index = |name: &str| {
            let n: u32 = name.split(' ').next()?.parse().ok()?;
            disks.iter().position(|d| d.index == n)
        };
        q.each(self.read, |name, v| {
            if let Some(i) = index(name) {
                out[i].read = v as u64;
            }
        });
        q.each(self.write, |name, v| {
            if let Some(i) = index(name) {
                out[i].write = v as u64;
            }
        });
        q.each(self.idle, |name, v| {
            if let Some(i) = index(name) {
                out[i].active = (100.0 - v).clamp(0.0, 100.0) as f32;
            }
        });
        out
    }
}
