//! Подробности о выбранном процессе. Собираются только по запросу,
//! в отдельном потоке, чтобы не тормозить интерфейс.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use windows::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
};
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetGuiResources, GetPriorityClass, PROCESS_BASIC_INFORMATION,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};

use crate::fileinfo::{self, SigInfo, VersionInfo};
use crate::util::{Handle, err_text, from_wide, open_process};

#[derive(Clone, Debug)]
pub struct Module {
    pub name: String,
    pub path: String,
    pub size: u32,
    pub company: Option<String>,
    pub description: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ProcDetails {
    pub pid: u32,
    pub create_time: i64,
    pub path: Option<String>,
    pub cmdline: Result<String, String>,
    pub cwd: Result<String, String>,
    pub version: Option<Arc<VersionInfo>>,
    pub signature: Option<SigInfo>,
    pub priority_class: Option<u32>,
    pub gdi_objects: Option<u32>,
    pub user_objects: Option<u32>,
    pub modules: Result<Vec<Module>, String>,
}

pub struct DetailsRequest {
    pub pid: u32,
    pub create_time: i64,
    pub path: Option<String>,
}

/// Фоновый поток подробностей. Если запросы приходят быстрее, чем обрабатываются,
/// выполняется только последний (пользователь листает список стрелками).
pub struct DetailsWorker {
    tx: Sender<DetailsRequest>,
    pub rx: Receiver<ProcDetails>,
}

impl DetailsWorker {
    pub fn spawn(notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, req_rx) = channel::<DetailsRequest>();
        let (res_tx, rx) = channel();
        std::thread::Builder::new()
            .name("radon-details".into())
            .spawn(move || {
                while let Ok(mut req) = req_rx.recv() {
                    while let Ok(newer) = req_rx.try_recv() {
                        req = newer;
                    }
                    let d = std::panic::catch_unwind(|| gather(&req));
                    if let Ok(d) = d {
                        if res_tx.send(d).is_err() {
                            break;
                        }
                        notify();
                    }
                }
            })
            .expect("поток подробностей");
        Self { tx, rx }
    }

    pub fn request(&self, req: DetailsRequest) {
        let _ = self.tx.send(req);
    }
}

pub fn gather(req: &DetailsRequest) -> ProcDetails {
    let pid = req.pid;
    let limited = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION);
    let path = req.path.clone();

    let cmdline = match &limited {
        Ok(h) => command_line(h).map_err(|e| e.to_string()),
        Err(e) => Err(err_text(e)),
    };
    let cwd = match open_process(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ) {
        Ok(h) => current_dir(&h),
        Err(e) => Err(err_text(&e)),
    };
    let (priority_class, gdi, user) = match &limited {
        Ok(h) => unsafe {
            let pc = GetPriorityClass(h.0);
            (
                (pc != 0).then_some(pc),
                Some(GetGuiResources(h.0, GR_GDIOBJECTS)),
                Some(GetGuiResources(h.0, GR_USEROBJECTS)),
            )
        },
        Err(_) => (None, None, None),
    };

    ProcDetails {
        pid,
        create_time: req.create_time,
        version: path.as_deref().and_then(fileinfo::version_info_cached),
        signature: path.as_deref().map(fileinfo::signature_cached),
        modules: modules(pid),
        path,
        cmdline,
        cwd,
        priority_class,
        gdi_objects: gdi,
        user_objects: user,
    }
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: usize,
}

/// Командная строка через ProcessCommandLineInformation (Windows 8.1+).
/// Достаточно права PROCESS_QUERY_LIMITED_INFORMATION.
fn command_line(h: &Handle) -> Result<String, String> {
    let mut buf = vec![0u64; 512];
    for _ in 0..3 {
        let mut ret = 0u32;
        let st = unsafe {
            NtQueryInformationProcess(
                h.0,
                ProcessCommandLineInformation,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                &mut ret,
            )
        };
        if st.is_ok() {
            let us = unsafe { &*(buf.as_ptr() as *const UnicodeString) };
            if us.buffer == 0 || us.length == 0 {
                return Ok(String::new());
            }
            let s = unsafe { std::slice::from_raw_parts(us.buffer as *const u16, us.length as usize / 2) };
            return Ok(String::from_utf16_lossy(s));
        }
        if ret as usize > buf.len() * 8 {
            buf = vec![0u64; (ret as usize).div_ceil(8) + 1];
            continue;
        }
        return Err(err_text(&windows::core::Error::from_hresult(st.to_hresult())));
    }
    Err("слишком длинная командная строка".into())
}

/// Рабочая папка: читается из PEB → RTL_USER_PROCESS_PARAMETERS.CurrentDirectory.
fn current_dir(h: &Handle) -> Result<String, String> {
    unsafe {
        let mut pbi = PROCESS_BASIC_INFORMATION::default();
        let mut ret = 0u32;
        NtQueryInformationProcess(
            h.0,
            ProcessBasicInformation,
            (&mut pbi as *mut PROCESS_BASIC_INFORMATION).cast(),
            std::mem::size_of::<PROCESS_BASIC_INFORMATION>() as u32,
            &mut ret,
        )
        .ok()
        .map_err(|e| err_text(&e))?;
        let peb = pbi.PebBaseAddress as usize;
        if peb == 0 {
            return Err("нет PEB".into());
        }
        let params: usize = read(h, peb + 0x20)?;
        let us: UnicodeString = read(h, params + 0x38)?;
        if us.length == 0 || us.buffer == 0 {
            return Ok(String::new());
        }
        let mut s = vec![0u16; us.length as usize / 2];
        ReadProcessMemory(
            h.0,
            us.buffer as *const _,
            s.as_mut_ptr().cast(),
            us.length as usize,
            None,
        )
        .map_err(|e| err_text(&e))?;
        Ok(String::from_utf16_lossy(&s))
    }
}

unsafe fn read<T>(h: &Handle, addr: usize) -> Result<T, String> {
    let mut v = std::mem::MaybeUninit::<T>::uninit();
    unsafe {
        ReadProcessMemory(
            h.0,
            addr as *const _,
            v.as_mut_ptr().cast(),
            std::mem::size_of::<T>(),
            None,
        )
        .map_err(|e| err_text(&e))?;
        Ok(v.assume_init())
    }
}

fn modules(pid: u32) -> Result<Vec<Module>, String> {
    if pid == 0 || pid == 4 {
        return Err("Это не обычный процесс: у ядра нет модулей пользовательского режима".into());
    }
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid).map_err(|e| err_text(&e))?;
        let snap = Handle(snap);
        let mut me = MODULEENTRY32W {
            dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        let mut out = Vec::new();
        if Module32FirstW(snap.0, &mut me).is_ok() {
            loop {
                let path = from_wide(&me.szExePath);
                let v = fileinfo::version_info_cached(&path);
                out.push(Module {
                    name: from_wide(&me.szModule),
                    company: v.as_ref().and_then(|v| v.company.clone()),
                    description: v.as_ref().and_then(|v| v.description.clone()),
                    path,
                    size: me.modBaseSize,
                });
                if Module32NextW(snap.0, &mut me).is_err() {
                    break;
                }
            }
        }
        out.sort_by_key(|a| a.name.to_lowercase());
        Ok(out)
    }
}
