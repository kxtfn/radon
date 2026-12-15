//! Opening devices and `DeviceIoControl` with an 8-byte-aligned buffer.

use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;

use crate::util::{Handle, wide};

/// Open a device. `access` = 0 means no read or write access: that is enough for queries
/// about disk and volume properties, and administrator rights are not needed.
pub fn open(path: &str, access: u32) -> Option<Handle> {
    let w = wide(path);
    unsafe {
        CreateFileW(
            windows::core::PCWSTR(w.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .ok()
    .map(Handle)
}

/// Query a device; the reply is the first `n` bytes of the `out` buffer.
pub fn ioctl<T>(h: &Handle, code: u32, input: &T, out: &mut [u64]) -> Option<usize> {
    let mut got = 0u32;
    unsafe {
        DeviceIoControl(
            h.0,
            code,
            Some((input as *const T).cast()),
            std::mem::size_of::<T>() as u32,
            Some(out.as_mut_ptr().cast()),
            (out.len() * 8) as u32,
            Some(&mut got),
            None,
        )
    }
    .ok()
    .map(|_| got as usize)
}

/// Query with a reply of exactly size `O` (the battery driver rejects a buffer of any other size).
pub fn ioctl_exact<I, O: Default>(h: &Handle, code: u32, input: &I) -> Option<O> {
    let mut out = O::default();
    let mut got = 0u32;
    unsafe {
        DeviceIoControl(
            h.0,
            code,
            Some((input as *const I).cast()),
            std::mem::size_of::<I>() as u32,
            Some((&mut out as *mut O).cast()),
            std::mem::size_of::<O>() as u32,
            Some(&mut got),
            None,
        )
    }
    .ok()
    .filter(|_| got as usize == std::mem::size_of::<O>())
    .map(|_| out)
}

/// Query with no input data.
pub fn ioctl_out(h: &Handle, code: u32, out: &mut [u64]) -> Option<usize> {
    let mut got = 0u32;
    unsafe {
        DeviceIoControl(
            h.0,
            code,
            None,
            0,
            Some(out.as_mut_ptr().cast()),
            (out.len() * 8) as u32,
            Some(&mut got),
            None,
        )
    }
    .ok()
    .map(|_| got as usize)
}

/// Reply bytes.
pub fn bytes(buf: &[u64], n: usize) -> &[u8] {
    let n = n.min(buf.len() * 8);
    unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), n) }
}

pub fn u32_at(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()))
}

pub fn u64_at(b: &[u8], o: usize) -> u64 {
    b.get(o..o + 8).map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap()))
}

/// NUL-terminated ASCII string starting at offset `o` (0 means no string).
pub fn cstr_at(b: &[u8], o: usize) -> String {
    if o == 0 || o >= b.len() {
        return String::new();
    }
    let end = b[o..].iter().position(|&c| c == 0).map_or(b.len(), |p| o + p);
    String::from_utf8_lossy(&b[o..end]).trim().to_string()
}
