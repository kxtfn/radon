//! Сведения о файле: VERSIONINFO (описание, компания, версия) и цифровая подпись.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Foundation::{GENERIC_READ, HANDLE, HWND};
use windows::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2, CryptCATAdminEnumCatalogFromHash,
    CryptCATAdminReleaseCatalogContext, CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows::Win32::Security::Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
    WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
    WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetFileVersionInfoSizeW, GetFileVersionInfoW, OPEN_EXISTING, VerQueryValueW,
};
use windows::core::{GUID, PCWSTR, w};

use crate::util::{Handle, from_wide, wide};

#[derive(Clone, Debug, Default)]
pub struct VersionInfo {
    pub description: Option<String>,
    pub company: Option<String>,
    pub product: Option<String>,
    pub version: Option<String>,
    pub original_name: Option<String>,
    pub copyright: Option<String>,
}

type VerCache = Mutex<HashMap<String, Option<Arc<VersionInfo>>>>;

fn ver_cache() -> &'static VerCache {
    static C: OnceLock<VerCache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// VERSIONINFO с кэшем по пути (ключ без учёта регистра).
pub fn version_info_cached(path: &str) -> Option<Arc<VersionInfo>> {
    let key = path.to_lowercase();
    if let Some(v) = ver_cache().lock().unwrap().get(&key) {
        return v.clone();
    }
    let v = version_info(path).map(Arc::new);
    ver_cache().lock().unwrap().insert(key, v.clone());
    v
}

pub fn version_info(path: &str) -> Option<VersionInfo> {
    let wpath = wide(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(wpath.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(wpath.as_ptr()), None, size, buf.as_mut_ptr().cast()).ok()?;

        // Список пар (язык, кодовая страница).
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        let mut langs: Vec<(u16, u16)> = Vec::new();
        if VerQueryValueW(
            buf.as_ptr().cast(),
            w!("\\VarFileInfo\\Translation"),
            &mut ptr,
            &mut len,
        )
        .as_bool()
            && !ptr.is_null()
        {
            let n = len as usize / 4;
            let pairs = std::slice::from_raw_parts(ptr as *const u16, n * 2);
            for i in 0..n {
                langs.push((pairs[i * 2], pairs[i * 2 + 1]));
            }
        }
        // Запасные варианты, если таблица переводов пустая или неверная.
        langs.extend([(0x0419, 0x04B0), (0x0409, 0x04B0), (0x0409, 0x04E4), (0x0000, 0x04B0)]);

        let query = |field: &str| -> Option<String> {
            for (lang, cp) in &langs {
                let q = wide(&format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\{field}"));
                let mut p = std::ptr::null_mut();
                let mut l = 0u32;
                if VerQueryValueW(buf.as_ptr().cast(), PCWSTR(q.as_ptr()), &mut p, &mut l).as_bool()
                    && !p.is_null()
                    && l > 0
                {
                    let s = from_wide(std::slice::from_raw_parts(p as *const u16, l as usize));
                    let s = s.trim().to_string();
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
            None
        };

        Some(VersionInfo {
            description: query("FileDescription"),
            company: query("CompanyName"),
            product: query("ProductName"),
            version: query("FileVersion").or_else(|| query("ProductVersion")),
            original_name: query("OriginalFilename"),
            copyright: query("LegalCopyright"),
        })
    }
}

// ───────────────────────────── Подпись ─────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SigStatus {
    /// Подпись действительна
    Valid,
    /// Файл не подписан (ни встроенной подписью, ни каталогом)
    Unsigned,
    /// Подпись есть, но не прошла проверку (код ошибки и текст)
    Invalid(String),
    /// Файл не удалось открыть
    NoAccess,
}

#[derive(Clone, Debug)]
pub struct SigInfo {
    pub status: SigStatus,
    pub signer: Option<String>,
    /// true — подпись через каталог Windows (.cat), как у большинства системных файлов
    pub catalog: bool,
}

const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100_u32 as i32;
const TRUST_E_SUBJECT_FORM_UNKNOWN: i32 = 0x800B_0003_u32 as i32;
const TRUST_E_PROVIDER_UNKNOWN: i32 = 0x800B_0001_u32 as i32;
const DRIVER_ACTION_VERIFY: GUID = GUID::from_u128(0xf750e6c3_38ee_11d1_85e5_00c04fc295ee);

type SigCache = Mutex<HashMap<String, SigInfo>>;

fn sig_cache() -> &'static SigCache {
    static C: OnceLock<SigCache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// Проверка подписи с кэшем по пути. Только локальная проверка: без обращения в сеть.
pub fn signature_cached(path: &str) -> SigInfo {
    let key = path.to_lowercase();
    if let Some(v) = sig_cache().lock().unwrap().get(&key) {
        return v.clone();
    }
    let v = signature(path);
    sig_cache().lock().unwrap().insert(key, v.clone());
    v
}

pub fn signature(path: &str) -> SigInfo {
    let wpath = wide(path);
    let file = unsafe {
        CreateFileW(
            PCWSTR(wpath.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    };
    let Ok(file) = file else {
        return SigInfo {
            status: SigStatus::NoAccess,
            signer: None,
            catalog: false,
        };
    };
    let file = Handle(file);

    // 1. Встроенная подпись (Authenticode в самом файле).
    let mut fi = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wpath.as_ptr()),
        hFile: file.0,
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = trust_data(WTD_CHOICE_FILE, WINTRUST_DATA_0 { pFile: &mut fi });
    let (code, signer) = unsafe { verify(&mut data) };
    if code != TRUST_E_NOSIGNATURE && code != TRUST_E_SUBJECT_FORM_UNKNOWN && code != TRUST_E_PROVIDER_UNKNOWN {
        return SigInfo {
            status: status_from(code),
            signer,
            catalog: false,
        };
    }

    // 2. Подпись через каталог (.cat) — так подписаны почти все файлы Windows.
    match unsafe { verify_catalog(&wpath, file.0) } {
        Some((code, signer)) => SigInfo {
            status: status_from(code),
            signer,
            catalog: true,
        },
        None => SigInfo {
            status: SigStatus::Unsigned,
            signer: None,
            catalog: false,
        },
    }
}

fn status_from(code: i32) -> SigStatus {
    if code == 0 {
        SigStatus::Valid
    } else if code == TRUST_E_NOSIGNATURE {
        SigStatus::Unsigned
    } else {
        let e = windows::core::Error::from_hresult(windows::core::HRESULT(code));
        SigStatus::Invalid(crate::util::err_text(&e))
    }
}

fn trust_data(
    choice: windows::Win32::Security::WinTrust::WINTRUST_DATA_UNION_CHOICE,
    u: WINTRUST_DATA_0,
) -> WINTRUST_DATA {
    WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: choice,
        Anonymous: u,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    }
}

/// WinVerifyTrust + имя подписавшего. Всегда закрывает состояние.
unsafe fn verify(data: &mut WINTRUST_DATA) -> (i32, Option<String>) {
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let code = unsafe {
        WinVerifyTrust(
            HWND(std::ptr::null_mut()),
            &mut action,
            (data as *mut WINTRUST_DATA).cast(),
        )
    };
    let mut signer = None;
    if !data.hWVTStateData.is_invalid() && !data.hWVTStateData.0.is_null() {
        unsafe {
            let prov = WTHelperProvDataFromStateData(data.hWVTStateData);
            if !prov.is_null() {
                let sgnr = WTHelperGetProvSignerFromChain(prov, 0, false, 0);
                if !sgnr.is_null() && (*sgnr).csCertChain > 0 && !(*sgnr).pasCertChain.is_null() {
                    let cert = (*(*sgnr).pasCertChain).pCert;
                    if !cert.is_null() {
                        let mut buf = [0u16; 256];
                        let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut buf));
                        if n > 1 {
                            signer = Some(from_wide(&buf));
                        }
                    }
                }
            }
        }
    }
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe {
        WinVerifyTrust(
            HWND(std::ptr::null_mut()),
            &mut action,
            (data as *mut WINTRUST_DATA).cast(),
        );
    }
    (code, signer)
}

unsafe fn verify_catalog(wpath: &[u16], file: HANDLE) -> Option<(i32, Option<String>)> {
    // SHA-256 — современные каталоги; SHA-1 (None) — старые.
    for alg in [Some(w!("SHA256")), None] {
        if let Some(r) = unsafe { verify_catalog_with(wpath, file, alg) } {
            return Some(r);
        }
    }
    None
}

unsafe fn verify_catalog_with(wpath: &[u16], file: HANDLE, alg: Option<PCWSTR>) -> Option<(i32, Option<String>)> {
    unsafe {
        let mut admin = 0isize;
        CryptCATAdminAcquireContext2(
            &mut admin,
            Some(&DRIVER_ACTION_VERIFY),
            alg.unwrap_or(PCWSTR::null()),
            None,
            None,
        )
        .ok()?;
        let result = (|| {
            let mut size = 0u32;
            let _ = CryptCATAdminCalcHashFromFileHandle2(admin, file, &mut size, None, None);
            if size == 0 {
                return None;
            }
            let mut hash = vec![0u8; size as usize];
            CryptCATAdminCalcHashFromFileHandle2(admin, file, &mut size, Some(hash.as_mut_ptr()), None).ok()?;
            let cat = CryptCATAdminEnumCatalogFromHash(admin, &hash, None, None);
            if cat == 0 {
                return None;
            }
            let mut ci = CATALOG_INFO {
                cbStruct: std::mem::size_of::<CATALOG_INFO>() as u32,
                ..Default::default()
            };
            let ok = CryptCATCatalogInfoFromContext(cat, &mut ci, 0).is_ok();
            let out = if ok {
                let tag: String = hash.iter().map(|b| format!("{b:02X}")).collect();
                let wtag = wide(&tag);
                let mut wci = WINTRUST_CATALOG_INFO {
                    cbStruct: std::mem::size_of::<WINTRUST_CATALOG_INFO>() as u32,
                    dwCatalogVersion: 0,
                    pcwszCatalogFilePath: PCWSTR(ci.wszCatalogFile.as_ptr()),
                    pcwszMemberTag: PCWSTR(wtag.as_ptr()),
                    pcwszMemberFilePath: PCWSTR(wpath.as_ptr()),
                    hMemberFile: file,
                    pbCalculatedFileHash: hash.as_mut_ptr(),
                    cbCalculatedFileHash: size,
                    pcCatalogContext: std::ptr::null_mut(),
                    hCatAdmin: admin,
                };
                let mut data = trust_data(WTD_CHOICE_CATALOG, WINTRUST_DATA_0 { pCatalog: &mut wci });
                Some(verify(&mut data))
            } else {
                None
            };
            let _ = CryptCATAdminReleaseCatalogContext(admin, cat, 0);
            out
        })();
        let _ = CryptCATAdminReleaseContext(admin, 0);
        result
    }
}
