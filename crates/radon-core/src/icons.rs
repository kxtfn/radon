//! File icons: HICON → RGBA. Extracted in the background and only for visible rows.

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits,
    HBITMAP,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO, PrivateExtractIconsW};
use windows::core::PCWSTR;

use crate::util::wide;

pub struct IconRgba {
    pub width: u32,
    pub height: u32,
    /// RGBA, not premultiplied
    pub rgba: Vec<u8>,
}

/// Icon of an exe/dll at the given size (in pixels). If the file has no icon of its own,
/// the standard Windows application icon.
pub fn file_icon(path: &str, size: u32) -> Option<IconRgba> {
    let mut name = [0u16; 260];
    let w = wide(path);
    if w.len() > name.len() {
        return default_exe_icon();
    }
    name[..w.len()].copy_from_slice(&w);
    let mut icons = [HICON::default()];
    let n = unsafe { PrivateExtractIconsW(&name, 0, size as i32, size as i32, Some(&mut icons), None, 0) };
    if n == 0 || n == u32::MAX || icons[0].is_invalid() {
        return default_exe_icon();
    }
    let r = unsafe { hicon_to_rgba(icons[0]) };
    unsafe {
        let _ = DestroyIcon(icons[0]);
    }
    r.or_else(default_exe_icon)
}

/// The standard "application" icon (for processes without a path or an icon of their own).
pub fn default_exe_icon() -> Option<IconRgba> {
    let ext = wide(".exe");
    let mut fi = SHFILEINFOW::default();
    unsafe {
        let ok = SHGetFileInfoW(
            PCWSTR(ext.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut fi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_SMALLICON | SHGFI_USEFILEATTRIBUTES,
        );
        if ok == 0 || fi.hIcon.is_invalid() {
            return None;
        }
        let r = hicon_to_rgba(fi.hIcon);
        let _ = DestroyIcon(fi.hIcon);
        r
    }
}

unsafe fn hicon_to_rgba(icon: HICON) -> Option<IconRgba> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(icon, &mut ii).ok()?;
        let result = (|| {
            let dc = CreateCompatibleDC(None);
            let color = read_bitmap(dc, ii.hbmColor);
            let mask = read_bitmap(dc, ii.hbmMask);
            let _ = DeleteDC(dc);
            let (w, h, mut px) = color?;
            // BGRA → RGBA
            for p in px.as_chunks_mut::<4>().0 {
                p.swap(0, 2);
            }
            // Old icons without an alpha channel: take transparency from the mask.
            if px.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
                if let Some((mw, _, m)) = mask {
                    if mw == w {
                        for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                            // In the mask, white = transparent.
                            p[3] = if m.get(i * 4).copied().unwrap_or(255) == 0 {
                                255
                            } else {
                                0
                            };
                        }
                    }
                } else {
                    for p in px.as_chunks_mut::<4>().0 {
                        p[3] = 255;
                    }
                }
            }
            Some(IconRgba {
                width: w,
                height: h,
                rgba: px,
            })
        })();
        if !ii.hbmColor.is_invalid() {
            let _ = DeleteObject(ii.hbmColor.into());
        }
        if !ii.hbmMask.is_invalid() {
            let _ = DeleteObject(ii.hbmMask.into());
        }
        result
    }
}

/// Reads a bitmap as 32-bit top-down BGRA.
unsafe fn read_bitmap(dc: windows::Win32::Graphics::Gdi::HDC, bmp: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    if bmp.is_invalid() {
        return None;
    }
    unsafe {
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        // The first call fills in the dimensions.
        if GetDIBits(dc, bmp, 0, 0, None, &mut bi, DIB_RGB_COLORS) == 0 {
            return None;
        }
        let w = bi.bmiHeader.biWidth.unsigned_abs();
        let h = bi.bmiHeader.biHeight.unsigned_abs();
        if w == 0 || h == 0 || w > 256 || h > 256 {
            return None;
        }
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB.0;
        bi.bmiHeader.biHeight = -(h as i32);
        bi.bmiHeader.biSizeImage = 0;
        let mut px = vec![0u8; (w * h * 4) as usize];
        if GetDIBits(dc, bmp, 0, h, Some(px.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS) == 0 {
            return None;
        }
        Some((w, h, px))
    }
}
