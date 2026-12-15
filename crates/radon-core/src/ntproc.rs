//! Список процессов одним вызовом `NtQuerySystemInformation(SystemProcessInformation)`.
//!
//! Структуры описаны вручную по phnt (Process Hacker): официальная версия в
//! Windows SDK прячет нужные поля (время запуска, родитель, ввод-вывод) в Reserved.

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};

const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

/// SYSTEM_PROCESS_INFORMATION для x64, 256 байт.
#[repr(C)]
#[derive(Clone, Copy)]
struct SpiRaw {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    read_operation_count: i64,
    write_operation_count: i64,
    other_operation_count: i64,
    read_transfer_count: i64,
    write_transfer_count: i64,
    other_transfer_count: i64,
}

/// SYSTEM_THREAD_INFORMATION для x64, 80 байт.
#[repr(C)]
#[derive(Clone, Copy)]
struct ThreadRaw {
    kernel_time: i64,
    user_time: i64,
    create_time: i64,
    wait_time: u32,
    start_address: usize,
    client_id: [usize; 2],
    priority: i32,
    base_priority: i32,
    context_switches: u32,
    thread_state: u32,
    wait_reason: u32,
}

const _: () = assert!(std::mem::size_of::<SpiRaw>() == 256);
const _: () = assert!(std::mem::size_of::<ThreadRaw>() == 80);

const THREAD_STATE_WAITING: u32 = 5;
const WAIT_REASON_SUSPENDED: u32 = 5;

/// Сырые данные одного процесса за один снимок.
#[derive(Clone, Debug)]
pub struct RawProc {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub create_time: i64,
    /// user + kernel, в 100-нс интервалах
    pub cpu_time: u64,
    pub private_ws: u64,
    pub ws: u64,
    pub peak_ws: u64,
    pub private_bytes: u64,
    pub page_faults: u32,
    pub threads: u32,
    pub handles: u32,
    pub session: u32,
    pub base_priority: i32,
    pub read_ops: u64,
    pub write_ops: u64,
    pub other_ops: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub other_bytes: u64,
    pub suspended: bool,
}

/// Переиспользуемый буфер, чтобы не выделять память на каждом тике.
#[derive(Default)]
pub struct ProcQuery {
    buf: Vec<u64>,
}

impl ProcQuery {
    pub fn query(&mut self) -> windows::core::Result<Vec<RawProc>> {
        if self.buf.is_empty() {
            self.buf = vec![0u64; 512 * 1024 / 8];
        }
        loop {
            let bytes = (self.buf.len() * 8) as u32;
            let mut needed = 0u32;
            let st = unsafe {
                NtQuerySystemInformation(
                    SystemProcessInformation,
                    self.buf.as_mut_ptr().cast(),
                    bytes,
                    &mut needed,
                )
            };
            if st.0 == STATUS_INFO_LENGTH_MISMATCH {
                let want = (needed as usize).max(bytes as usize) + 64 * 1024;
                self.buf = vec![0u64; want.div_ceil(8)];
                continue;
            }
            st.ok()?;
            return Ok(unsafe { parse(self.buf.as_ptr().cast(), needed as usize) });
        }
    }
}

unsafe fn parse(base: *const u8, len: usize) -> Vec<RawProc> {
    let mut out = Vec::with_capacity(320);
    let mut off = 0usize;
    loop {
        if off + std::mem::size_of::<SpiRaw>() > len {
            break;
        }
        let p = unsafe { std::ptr::read_unaligned(base.add(off).cast::<SpiRaw>()) };
        let pid = p.unique_process_id as u32;
        let name = if p.image_name.buffer.is_null() || p.image_name.length == 0 {
            match pid {
                0 => "System Idle Process".to_string(),
                _ => "System".to_string(),
            }
        } else {
            let s = unsafe {
                std::slice::from_raw_parts(p.image_name.buffer, (p.image_name.length / 2) as usize)
            };
            String::from_utf16_lossy(s)
        };

        // «Приостановлен» = все потоки ждут по причине Suspended.
        let mut suspended = p.number_of_threads > 0 && pid > 4;
        if suspended {
            let threads = unsafe { base.add(off + std::mem::size_of::<SpiRaw>()) };
            for i in 0..p.number_of_threads as usize {
                let t = unsafe {
                    std::ptr::read_unaligned(threads.add(i * std::mem::size_of::<ThreadRaw>()).cast::<ThreadRaw>())
                };
                if !(t.thread_state == THREAD_STATE_WAITING && t.wait_reason == WAIT_REASON_SUSPENDED) {
                    suspended = false;
                    break;
                }
            }
        }

        out.push(RawProc {
            pid,
            ppid: p.inherited_from_unique_process_id as u32,
            name,
            create_time: p.create_time,
            cpu_time: (p.user_time + p.kernel_time).max(0) as u64,
            private_ws: p.working_set_private_size.max(0) as u64,
            ws: p.working_set_size as u64,
            peak_ws: p.peak_working_set_size as u64,
            private_bytes: p.pagefile_usage as u64,
            page_faults: p.page_fault_count,
            threads: p.number_of_threads,
            handles: p.handle_count,
            session: p.session_id,
            base_priority: p.base_priority,
            read_ops: p.read_operation_count.max(0) as u64,
            write_ops: p.write_operation_count.max(0) as u64,
            other_ops: p.other_operation_count.max(0) as u64,
            read_bytes: p.read_transfer_count.max(0) as u64,
            write_bytes: p.write_transfer_count.max(0) as u64,
            other_bytes: p.other_transfer_count.max(0) as u64,
            suspended,
        });

        if p.next_entry_offset == 0 {
            break;
        }
        off += p.next_entry_offset as usize;
    }
    out
}
