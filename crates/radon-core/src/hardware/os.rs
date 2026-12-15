//! Версия Windows и имя компьютера (реестр, `GetComputerNameExW`).

use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::SystemInformation::{ComputerNamePhysicalDnsHostname, GetComputerNameExW};
use windows::core::PWSTR;

use super::reg;
use crate::util::from_wide;

const KEY: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";

#[derive(Clone, Debug, Default)]
pub struct OsInfo {
    /// «Windows 11 Pro»
    pub product: String,
    /// «23H2»
    pub version: String,
    /// «22631.4602»
    pub build: String,
    pub computer: String,
    /// Дата установки, FILETIME
    pub installed: Option<i64>,
}

pub fn info() -> OsInfo {
    let build_no: u32 = reg::string(HKEY_LOCAL_MACHINE, KEY, "CurrentBuildNumber")
        .or_else(|| reg::string(HKEY_LOCAL_MACHINE, KEY, "CurrentBuild"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut product = reg::string(HKEY_LOCAL_MACHINE, KEY, "ProductName").unwrap_or_else(|| "Windows".into());
    // В реестре Windows 11 по-прежнему записана как «Windows 10».
    if build_no >= 22000 && product.starts_with("Windows 10") {
        product = product.replacen("Windows 10", "Windows 11", 1);
    }
    let version = reg::string(HKEY_LOCAL_MACHINE, KEY, "DisplayVersion")
        .or_else(|| reg::string(HKEY_LOCAL_MACHINE, KEY, "ReleaseId"))
        .unwrap_or_default();
    let build = match reg::dword(HKEY_LOCAL_MACHINE, KEY, "UBR") {
        Some(ubr) => format!("{build_no}.{ubr}"),
        None => build_no.to_string(),
    };
    // InstallDate — секунды с 1970 года; FILETIME — сотни наносекунд с 1601 года.
    let installed = reg::dword(HKEY_LOCAL_MACHINE, KEY, "InstallDate")
        .filter(|s| *s > 0)
        .map(|s| (s as i64 + 11_644_473_600) * 10_000_000);
    OsInfo {
        product,
        version,
        build,
        computer: computer_name(),
        installed,
    }
}

fn computer_name() -> String {
    let mut buf = [0u16; 256];
    let mut n = buf.len() as u32;
    match unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, Some(PWSTR(buf.as_mut_ptr())), &mut n) } {
        Ok(()) => from_wide(&buf),
        Err(_) => std::env::var("COMPUTERNAME").unwrap_or_default(),
    }
}
