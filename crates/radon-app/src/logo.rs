//! Логотип «Распад»: разомкнутое кольцо атома, ядро в центре и вылетающая частица акцентного цвета.
//!
//! Одна геометрия на всё: рисование в окне (векторно) и растеризация для иконки окна и exe.
//! Файл подключается и из build.rs, поэтому не зависит от egui.

/// Геометрия в своей сетке: (размер сетки, центр кольца, радиус, толщина, радиус ядра, центр и радиус частицы).
/// Для маленьких размеров — отдельная версия с более толстыми линиями (как в макете для 16 px).
pub struct Shape {
    pub grid: f32,
    pub cx: f32,
    pub cy: f32,
    pub r: f32,
    pub width: f32,
    pub nucleus: f32,
    pub px: f32,
    pub py: f32,
    pub pr: f32,
}

/// Кольцо разомкнуто между углами −70° и −20° (вверху справа, экранные координаты, y вниз).
pub const GAP: (f32, f32) = (-70.0, -20.0);

pub const BIG: Shape = Shape {
    grid: 32.0,
    cx: 14.5,
    cy: 17.5,
    r: 9.0,
    width: 3.5,
    nucleus: 2.75,
    px: 25.1,
    py: 6.9,
    pr: 3.0,
};
pub const SMALL: Shape = Shape {
    grid: 16.0,
    cx: 7.0,
    cy: 9.0,
    r: 4.5,
    width: 2.0,
    nucleus: 1.4,
    px: 12.6,
    py: 3.4,
    pr: 1.9,
};

pub fn shape_for(px: u32) -> &'static Shape {
    if px <= 20 { &SMALL } else { &BIG }
}

/// Цвета логотипа: кольцо и ядро, частица, подложка (если нужна плитка).
#[derive(Clone, Copy)]
pub struct Colors {
    pub fg: [u8; 3],
    pub accent: [u8; 3],
    pub tile: Option<[u8; 3]>,
}

/// Иконка приложения: светлое кольцо на тёмной плитке — читается и на светлой, и на тёмной панели задач.
pub const APP_ICON: Colors = Colors {
    fg: [0xE3, 0xE5, 0xE8],
    accent: [0x4F, 0x9C, 0xF9],
    tile: Some([0x1B, 0x1E, 0x22]),
};

fn in_ring(s: &Shape, x: f32, y: f32) -> bool {
    let (dx, dy) = (x - s.cx, y - s.cy);
    let d = (dx * dx + dy * dy).sqrt();
    if (d - s.r).abs() > s.width / 2.0 {
        return false;
    }
    let a = dy.atan2(dx).to_degrees();
    !(a > GAP.0 && a < GAP.1)
}

fn in_circle(cx: f32, cy: f32, r: f32, x: f32, y: f32) -> bool {
    (x - cx).powi(2) + (y - cy).powi(2) <= r * r
}

/// Растеризация в RGBA (не premultiplied), сглаживание 4×4 выборки на пиксель.
pub fn rasterize(size: u32, c: Colors) -> Vec<u8> {
    let s = shape_for(size);
    // На плитке знак чуть меньше, чтобы не касался краёв.
    let (scale, off) = if c.tile.is_some() { (0.86, 0.07) } else { (1.0, 0.0) };
    let n = 4;
    let mut out = vec![0u8; (size * size * 4) as usize];
    let radius = size as f32 * 0.2;
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0f32; 4]; // premultiplied
            for sy in 0..n {
                for sx in 0..n {
                    let fx = px as f32 + (sx as f32 + 0.5) / n as f32;
                    let fy = py as f32 + (sy as f32 + 0.5) / n as f32;
                    // Координаты в сетке логотипа.
                    let u = (fx / size as f32 - off) / scale * s.grid;
                    let v = (fy / size as f32 - off) / scale * s.grid;
                    let color = if in_circle(s.px, s.py, s.pr, u, v) {
                        Some(c.accent)
                    } else if in_ring(s, u, v) || in_circle(s.cx, s.cy, s.nucleus, u, v) {
                        Some(c.fg)
                    } else if let Some(t) = c.tile {
                        in_rounded(fx, fy, size as f32, radius).then_some(t)
                    } else {
                        None
                    };
                    if let Some(col) = color {
                        acc[0] += col[0] as f32;
                        acc[1] += col[1] as f32;
                        acc[2] += col[2] as f32;
                        acc[3] += 1.0;
                    }
                }
            }
            let i = ((py * size + px) * 4) as usize;
            if acc[3] > 0.0 {
                out[i] = (acc[0] / acc[3]).round() as u8;
                out[i + 1] = (acc[1] / acc[3]).round() as u8;
                out[i + 2] = (acc[2] / acc[3]).round() as u8;
                out[i + 3] = (acc[3] / (n * n) as f32 * 255.0).round() as u8;
            }
        }
    }
    out
}

fn in_rounded(x: f32, y: f32, size: f32, r: f32) -> bool {
    let cx = x.clamp(r, size - r);
    let cy = y.clamp(r, size - r);
    (x - cx).powi(2) + (y - cy).powi(2) <= r * r
}
