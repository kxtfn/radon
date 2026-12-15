//! Встраивает иконку приложения (логотип «Ячейка») в radon.exe.
//! Иконка рисуется тем же кодом, что и в окне (src/logo.rs), и собирается в .ico.
//! Для GNU-toolchain нужен windres (есть в MSYS2/MinGW); если его нет — exe соберётся без иконки.

#[path = "src/logo.rs"]
#[allow(dead_code)]
mod logo;

use std::path::PathBuf;
use std::process::Command;

const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

fn main() {
    println!("cargo:rerun-if-changed=src/logo.rs");
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico = out.join("radon.ico");
    std::fs::write(&ico, build_ico()).expect("radon.ico");
    let rc = out.join("radon.rc");
    let ico_path = ico.to_string_lossy().replace('\\', "/");
    std::fs::write(&rc, format!("1 ICON \"{ico_path}\"\n{}", version_info())).expect("radon.rc");

    if target.ends_with("-gnu") || target.ends_with("-gnullvm") {
        let obj = out.join("radon-icon.o");
        let ok = ["windres", "x86_64-w64-mingw32-windres"].iter().any(|tool| {
            Command::new(tool)
                .args(["--input-format=rc", "--output-format=coff", "-i"])
                .arg(&rc)
                .arg("-o")
                .arg(&obj)
                .status()
                .is_ok_and(|s| s.success())
        });
        if ok {
            println!("cargo:rustc-link-arg-bins={}", obj.display());
        } else {
            println!("cargo:warning=windres не найден: radon.exe соберётся без иконки (окно иконку всё равно покажет)");
        }
    } else {
        let res = out.join("radon.res");
        let ok = Command::new("rc.exe")
            .arg("/nologo")
            .arg("/fo")
            .arg(&res)
            .arg(&rc)
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            println!("cargo:rustc-link-arg-bins={}", res.display());
        } else {
            println!("cargo:warning=rc.exe не найден: radon.exe соберётся без иконки");
        }
    }
}

/// .ico с изображениями в формате BMP (32 бита, с альфой) — без сжатия, но и без зависимостей.
fn build_ico() -> Vec<u8> {
    let images: Vec<(u32, Vec<u8>)> = SIZES.iter().map(|&s| (s, dib(s, &logo::rasterize(s)))).collect();
    let mut f = Vec::new();
    f.extend_from_slice(&[0, 0, 1, 0]);
    f.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (s, data) in &images {
        let b = if *s >= 256 { 0 } else { *s as u8 };
        f.extend_from_slice(&[b, b, 0, 0]);
        f.extend_from_slice(&1u16.to_le_bytes());
        f.extend_from_slice(&32u16.to_le_bytes());
        f.extend_from_slice(&(data.len() as u32).to_le_bytes());
        f.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in &images {
        f.extend_from_slice(data);
    }
    f
}

/// BITMAPINFOHEADER + BGRA снизу вверх + маска AND (вся прозрачность — в альфе).
fn dib(size: u32, rgba: &[u8]) -> Vec<u8> {
    let mut d = Vec::new();
    d.extend_from_slice(&40u32.to_le_bytes());
    d.extend_from_slice(&(size as i32).to_le_bytes());
    d.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    d.extend_from_slice(&1u16.to_le_bytes());
    d.extend_from_slice(&32u16.to_le_bytes());
    d.extend_from_slice(&[0u8; 24]);
    for y in (0..size).rev() {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            d.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    let row = size.div_ceil(32) * 4;
    d.extend(std::iter::repeat_n(0u8, (row * size) as usize));
    d
}

/// Version information: Windows (Task Manager, Explorer, Radon itself) shows the
/// FileDescription "Radon" instead of the file name radon.exe.
fn version_info() -> String {
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut n = ver.split('.').map(|x| x.parse::<u16>().unwrap_or(0)).chain(std::iter::repeat(0));
    let (a, b, c) = (n.next().unwrap(), n.next().unwrap(), n.next().unwrap());
    format!(
        r#"1 VERSIONINFO
FILEVERSION {a},{b},{c},0
PRODUCTVERSION {a},{b},{c},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Radon"
      VALUE "FileDescription", "Radon"
      VALUE "FileVersion", "{ver}"
      VALUE "InternalName", "radon"
      VALUE "OriginalFilename", "radon.exe"
      VALUE "ProductName", "Radon"
      VALUE "ProductVersion", "{ver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
}
