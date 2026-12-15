//! Process info that does not change during its lifetime:
//! path, user, bitness, elevation, publisher.
//! Queried once when the process appears, then cached.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, LookupAccountSidW, PSID, SID_NAME_USE,
    TOKEN_ELEVATION, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenIntegrityLevel, TokenUser,
};
use windows::Win32::System::SystemInformation::IMAGE_FILE_MACHINE;
use windows::Win32::System::Threading::{
    IsWow64Process2, OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

use crate::fileinfo::{self, VersionInfo};
use crate::util::{Handle, from_wide, open_process};

#[derive(Clone, Debug, Default)]
pub struct StaticInfo {
    pub path: Option<String>,
    /// Short account name ("evil", "SYSTEM")
    pub user: Option<String>,
    /// Full name ("DESKTOP-1\evil")
    pub user_full: Option<String>,
    /// Runs as LocalSystem, LocalService or NetworkService (by SID, so it works on any
    /// Windows language, where the names are translated).
    pub system_account: bool,
    pub is_32bit: Option<bool>,
    pub elevated: Option<bool>,
    pub integrity: Option<&'static str>,
    pub version: Option<Arc<VersionInfo>>,
    /// Whether the process could be opened at all
    pub access: bool,
}

impl StaticInfo {
    pub fn company(&self) -> Option<&str> {
        self.version.as_ref().and_then(|v| v.company.as_deref())
    }
    pub fn description(&self) -> Option<&str> {
        self.version.as_ref().and_then(|v| v.description.as_deref())
    }
}

pub fn resolve(pid: u32) -> StaticInfo {
    let mut info = StaticInfo::default();
    if pid == 0 || pid == 4 {
        info.user = Some(system_account_name());
        info.system_account = true;
        info.integrity = Some("System");
        return info;
    }
    let Ok(h) = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return info;
    };
    info.access = true;
    info.path = image_path(h.0);
    info.is_32bit = is_wow64(h.0);
    if let Some(p) = &info.path {
        info.version = fileinfo::version_info_cached(p);
    }
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(h.0, TOKEN_QUERY, &mut tok).is_ok() {
            let tok = Handle(tok);
            if let Some((short, full, system)) = token_user(tok.0) {
                info.user = Some(short);
                info.user_full = Some(full);
                info.system_account = system;
            }
            info.elevated = token_elevated(tok.0);
            info.integrity = token_integrity(tok.0);
        }
    }
    info
}

pub fn image_path(h: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).ok()?;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn is_wow64(h: HANDLE) -> Option<bool> {
    let mut process_machine = IMAGE_FILE_MACHINE(0);
    unsafe {
        IsWow64Process2(h, &mut process_machine, None).ok()?;
    }
    // IMAGE_FILE_MACHINE_UNKNOWN = the process is not under WOW64, i.e. native 64-bit.
    Some(process_machine.0 != 0)
}

/// Returns a buffer with the GetTokenInformation result.
unsafe fn token_info(tok: HANDLE, class: windows::Win32::Security::TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
    let mut needed = 0u32;
    unsafe {
        let _ = GetTokenInformation(tok, class, None, 0, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        GetTokenInformation(tok, class, Some(buf.as_mut_ptr().cast()), needed, &mut needed).ok()?;
        Some(buf)
    }
}

unsafe fn token_user(tok: HANDLE) -> Option<(String, String, bool)> {
    use windows::Win32::Security::{IsWellKnownSid, WinLocalServiceSid, WinLocalSystemSid, WinNetworkServiceSid};
    let buf = unsafe { token_info(tok, TokenUser)? };
    let tu = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let sid = tu.User.Sid;
    let system = [WinLocalSystemSid, WinLocalServiceSid, WinNetworkServiceSid]
        .into_iter()
        .any(|w| unsafe { IsWellKnownSid(sid, w) }.as_bool());
    let (short, full) = sid_name(sid)?;
    Some((short, full, system))
}

unsafe fn token_elevated(tok: HANDLE) -> Option<bool> {
    let buf = unsafe { token_info(tok, TokenElevation)? };
    let te = unsafe { &*(buf.as_ptr() as *const TOKEN_ELEVATION) };
    Some(te.TokenIsElevated != 0)
}

unsafe fn token_integrity(tok: HANDLE) -> Option<&'static str> {
    let buf = unsafe { token_info(tok, TokenIntegrityLevel)? };
    let tml = unsafe { &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
    let sid = tml.Label.Sid;
    let level = unsafe {
        let count = *GetSidSubAuthorityCount(sid);
        *GetSidSubAuthority(sid, (count as u32).saturating_sub(1))
    };
    Some(match level {
        0..0x1000 => "Untrusted",
        0x1000..0x2000 => "Low",
        0x2000..0x3000 => "Medium",
        0x3000..0x4000 => "High",
        0x4000..0x5000 => "System",
        _ => "Protected",
    })
}

type SidCache = Mutex<HashMap<String, (String, String)>>;

fn sid_cache() -> &'static SidCache {
    static C: OnceLock<SidCache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// SID → (short name, DOMAIN\name). Cached: LookupAccountSid can be slow.
pub fn sid_name(sid: PSID) -> Option<(String, String)> {
    let key = unsafe {
        let mut s = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut s).ok()?;
        let k = s.to_string().unwrap_or_default();
        let _ = LocalFree(Some(HLOCAL(s.0.cast())));
        k
    };
    if let Some(v) = sid_cache().lock().unwrap().get(&key) {
        return Some(v.clone());
    }
    let mut name = vec![0u16; 256];
    let mut domain = vec![0u16; 256];
    let mut nl = name.len() as u32;
    let mut dl = domain.len() as u32;
    let mut use_ = SID_NAME_USE(0);
    let r = unsafe {
        LookupAccountSidW(
            None,
            sid,
            Some(PWSTR(name.as_mut_ptr())),
            &mut nl,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut dl,
            &mut use_,
        )
    };
    let v = if r.is_ok() {
        let n = from_wide(&name);
        let d = from_wide(&domain);
        let full = if d.is_empty() { n.clone() } else { format!("{d}\\{n}") };
        (n, full)
    } else {
        (key.clone(), key.clone())
    };
    sid_cache().lock().unwrap().insert(key, v.clone());
    Some(v)
}

/// Localized name of the LocalSystem account ("СИСТЕМА" on Russian Windows).
pub fn system_account_name() -> String {
    static N: OnceLock<String> = OnceLock::new();
    N.get_or_init(|| {
        use windows::Win32::Security::{CreateWellKnownSid, WinLocalSystemSid};
        let mut buf = [0u8; 68];
        let mut size = buf.len() as u32;
        unsafe {
            if CreateWellKnownSid(WinLocalSystemSid, None, Some(PSID(buf.as_mut_ptr().cast())), &mut size).is_ok()
                && let Some((n, _)) = sid_name(PSID(buf.as_mut_ptr().cast()))
            {
                return n;
            }
        }
        "SYSTEM".into()
    })
    .clone()
}

/// Whether Radon itself is running as administrator.
pub fn current_process_elevated() -> bool {
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let tok = Handle(tok);
        token_elevated(tok.0).unwrap_or(false)
    }
}
