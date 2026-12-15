//! Службы. На этапе 1 — только «какие службы работают в каком процессе».

use std::collections::HashMap;

use windows::Win32::System::Services::{
    CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW,
    SC_ENUM_PROCESS_INFO, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_ACTIVE, SERVICE_WIN32,
};

use windows::core::PCWSTR;

use crate::util::from_pcwstr;

#[derive(Clone, Debug)]
pub struct SvcRef {
    /// Внутреннее имя (wuauserv)
    pub name: String,
    /// Отображаемое имя (Центр обновления Windows)
    pub display: String,
}

/// PID → запущенные в нём службы.
pub fn running_by_pid() -> HashMap<u32, Vec<SvcRef>> {
    let mut map: HashMap<u32, Vec<SvcRef>> = HashMap::new();
    unsafe {
        let Ok(scm) = OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE) else {
            return map;
        };
        let mut buf: Vec<u64> = vec![0; 64 * 1024 / 8];
        let mut resume = 0u32;
        loop {
            let mut needed = 0u32;
            let mut count = 0u32;
            let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 8);
            let r = EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_ACTIVE,
                Some(bytes),
                &mut needed,
                &mut count,
                Some(&mut resume),
                None,
            );
            let items = std::slice::from_raw_parts(buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(), count as usize);
            for s in items {
                let pid = s.ServiceStatusProcess.dwProcessId;
                if pid == 0 {
                    continue;
                }
                map.entry(pid).or_default().push(SvcRef {
                    name: from_pcwstr(PCWSTR(s.lpServiceName.0)),
                    display: from_pcwstr(PCWSTR(s.lpDisplayName.0)),
                });
            }
            match r {
                Ok(()) => break,
                Err(_) if needed > 0 => {
                    // ERROR_MORE_DATA: увеличиваем буфер и продолжаем с resume.
                    let want = (needed as usize).div_ceil(8) + 1024;
                    if want > buf.len() {
                        buf = vec![0; want];
                    }
                }
                Err(_) => break,
            }
        }
        let _ = CloseServiceHandle(scm);
    }
    for v in map.values_mut() {
        v.sort_by_key(|a| a.display.to_lowercase());
    }
    map
}
