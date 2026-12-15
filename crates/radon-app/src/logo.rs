//! Логотип «Ячейка»: клетка таблицы Менделеева — рамка, символ «Rn», в углу номер 86.
//!
//! Одна геометрия на всё: рисование в окне (векторно, `glyphs::logo`) и растеризация
//! для иконки окна и exe (`rasterize`). Файл подключается и из build.rs, поэтому не зависит от egui.
//!
//! Две сетки: 32×32 для размеров больше 24 px и упрощённая 16×16 (без номера) для маленьких.

#[derive(Clone, Copy)]
pub enum Prim {
    /// Залитый прямоугольник со скруглением `r`.
    Rect { x: f32, y: f32, w: f32, h: f32, r: f32 },
    /// Рамка толщиной `sw`, внешний край — прямоугольник (x, y, w, h) со скруглением `r`.
    Frame {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        sw: f32,
    },
    /// Дуга кольца: центр, радиус средней линии, толщина, углы в градусах (экранные, y вниз).
    Ring {
        cx: f32,
        cy: f32,
        r: f32,
        sw: f32,
        a0: f32,
        a1: f32,
    },
    /// Выпуклый четырёхугольник.
    Quad([(f32, f32); 4]),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Role {
    /// Основной цвет (рамка и буквы)
    Ink,
    /// Акцент (номер 86)
    Accent,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Only {
    Both,
    /// Только у иконки (подложка)
    Icon,
    /// Только у знака в интерфейсе (рамка клетки)
    Bare,
}

#[derive(Clone, Copy)]
pub struct Item {
    pub prim: Prim,
    pub role: Role,
    pub only: Only,
}

const fn item(prim: Prim, role: Role, only: Only) -> Item {
    Item { prim, role, only }
}

use Only::{Bare, Both, Icon};
use Prim::{Frame, Quad, Rect, Ring};
use Role::{Accent, Ink};

/// Сетка 32×32.
pub const G32: &[Item] = &[
    item(
        Rect {
            x: 1.0,
            y: 1.0,
            w: 30.0,
            h: 30.0,
            r: 3.0,
        },
        Ink,
        Icon,
    ),
    item(
        Frame {
            x: 1.0,
            y: 1.0,
            w: 30.0,
            h: 30.0,
            r: 3.0,
            sw: 2.0,
        },
        Ink,
        Bare,
    ),
    // «8»: контур 3×5 и перемычка
    item(
        Frame {
            x: 5.0,
            y: 5.0,
            w: 3.0,
            h: 5.0,
            r: 0.0,
            sw: 1.0,
        },
        Accent,
        Both,
    ),
    item(
        Rect {
            x: 6.0,
            y: 7.0,
            w: 1.0,
            h: 1.0,
            r: 0.0,
        },
        Accent,
        Both,
    ),
    // «6»: петля 3×3, стойка и верх
    item(
        Frame {
            x: 9.0,
            y: 7.0,
            w: 3.0,
            h: 3.0,
            r: 0.0,
            sw: 1.0,
        },
        Accent,
        Both,
    ),
    item(
        Rect {
            x: 9.0,
            y: 5.0,
            w: 1.0,
            h: 2.0,
            r: 0.0,
        },
        Accent,
        Both,
    ),
    item(
        Rect {
            x: 9.0,
            y: 5.0,
            w: 3.0,
            h: 1.0,
            r: 0.0,
        },
        Accent,
        Both,
    ),
    // «R»: стойка, две перекладины, чаша и ножка
    item(
        Rect {
            x: 5.0,
            y: 14.0,
            w: 3.0,
            h: 13.0,
            r: 0.0,
        },
        Ink,
        Both,
    ),
    item(
        Rect {
            x: 5.0,
            y: 14.0,
            w: 7.0,
            h: 3.0,
            r: 0.0,
        },
        Ink,
        Both,
    ),
    item(
        Rect {
            x: 5.0,
            y: 19.0,
            w: 7.0,
            h: 3.0,
            r: 0.0,
        },
        Ink,
        Both,
    ),
    item(
        Ring {
            cx: 12.0,
            cy: 18.0,
            r: 2.5,
            sw: 3.0,
            a0: -90.0,
            a1: 90.0,
        },
        Ink,
        Both,
    ),
    item(
        Quad([(9.13, 20.5), (12.73, 20.5), (16.5, 27.0), (12.9, 27.0)]),
        Ink,
        Both,
    ),
    // «n»: две стойки и арка
    item(
        Rect {
            x: 18.0,
            y: 18.0,
            w: 3.0,
            h: 9.0,
            r: 0.0,
        },
        Ink,
        Both,
    ),
    item(
        Rect {
            x: 24.0,
            y: 22.5,
            w: 3.0,
            h: 4.5,
            r: 0.0,
        },
        Ink,
        Both,
    ),
    item(
        Ring {
            cx: 22.5,
            cy: 22.5,
            r: 3.0,
            sw: 3.0,
            a0: 180.0,
            a1: 360.0,
        },
        Ink,
        Both,
    ),
];

/// Сетка 16×16 (без номера).
pub const G16: &[Item] = &[
    item(
        Rect {
            x: 0.0,
            y: 0.0,
            w: 16.0,
            h: 16.0,
            r: 2.0,
        },
        Ink,
        Icon,
    ),
    item(
        Frame {
            x: 0.0,
            y: 0.0,
            w: 16.0,
            h: 16.0,
            r: 2.0,
            sw: 1.0,
        },
        Ink,
        Bare,
    ),
    item(
        Rect {
            x: 2.0,
            y: 3.0,
            w: 2.0,
            h: 10.0,
            r: 0.0,
        },
        Ink,
        Both,
    ),
    item(
        Rect {
            x: 2.0,
            y: 3.0,
            w: 3.5,
            h: 2.0,
            r: 0.0,
        },
        Ink,
        Both,
    ),
    item(
        Rect {
            x: 2.0,
            y: 6.0,
            w: 3.5,
            h: 2.0,
            r: 0.0,
        },
        Ink,
        Both,
    ),
    item(
        Ring {
            cx: 5.5,
            cy: 5.5,
            r: 1.5,
            sw: 2.0,
            a0: -90.0,
            a1: 90.0,
        },
        Ink,
        Both,
    ),
    item(Quad([(3.94, 7.0), (6.04, 7.0), (8.2, 13.0), (6.1, 13.0)]), Ink, Both),
    item(
        Rect {
            x: 9.0,
            y: 7.0,
            w: 2.0,
            h: 6.0,
            r: 0.0,
        },
        Ink,
        Both,
    ),
    item(
        Rect {
            x: 12.0,
            y: 9.5,
            w: 2.0,
            h: 3.5,
            r: 0.0,
        },
        Ink,
        Both,
    ),
    item(
        Ring {
            cx: 11.5,
            cy: 9.5,
            r: 1.5,
            sw: 2.0,
            a0: 180.0,
            a1: 360.0,
        },
        Ink,
        Both,
    ),
];

/// Сетка под размер в пикселях: до 24 px включительно — упрощённая.
pub fn grid_for(px: u32) -> (&'static [Item], f32) {
    if px <= 24 { (G16, 16.0) } else { (G32, 32.0) }
}

/// Цвета иконки приложения: клетка, залитая тёмно-бирюзовым, белые знаки —
/// как выбранная строка в таблице процессов. Читается на светлой и тёмной панели задач.
pub const ICON_TILE: [u8; 3] = [0x17, 0x66, 0x6E];
pub const ICON_INK: [u8; 3] = [0xFF, 0xFF, 0xFF];

// ───────────────────────────── Попадание точки ─────────────────────────────

fn in_rounded(x: f32, y: f32, rx: f32, ry: f32, w: f32, h: f32, r: f32) -> bool {
    if x < rx || y < ry || x > rx + w || y > ry + h {
        return false;
    }
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let cx = x.clamp(rx + r, rx + w - r);
    let cy = y.clamp(ry + r, ry + h - r);
    (x - cx).powi(2) + (y - cy).powi(2) <= r * r + 1e-6
}

pub fn contains(p: &Prim, x: f32, y: f32) -> bool {
    match *p {
        Prim::Rect { x: rx, y: ry, w, h, r } => in_rounded(x, y, rx, ry, w, h, r),
        Prim::Frame {
            x: rx,
            y: ry,
            w,
            h,
            r,
            sw,
        } => {
            in_rounded(x, y, rx, ry, w, h, r)
                && !in_rounded(x, y, rx + sw, ry + sw, w - 2.0 * sw, h - 2.0 * sw, (r - sw).max(0.0))
        }
        Prim::Ring { cx, cy, r, sw, a0, a1 } => {
            let (dx, dy) = (x - cx, y - cy);
            let d = (dx * dx + dy * dy).sqrt();
            if (d - r).abs() > sw / 2.0 {
                return false;
            }
            let mut a = dy.atan2(dx).to_degrees();
            while a < a0 {
                a += 360.0;
            }
            while a > a0 + 360.0 {
                a -= 360.0;
            }
            a <= a1
        }
        Prim::Quad(q) => {
            // Выпуклый четырёхугольник: точка по одну сторону от всех рёбер.
            let mut sign = 0.0f32;
            for i in 0..4 {
                let (x0, y0) = q[i];
                let (x1, y1) = q[(i + 1) % 4];
                let c = (x1 - x0) * (y - y0) - (y1 - y0) * (x - x0);
                if c.abs() < 1e-6 {
                    continue;
                }
                if sign == 0.0 {
                    sign = c.signum();
                } else if c.signum() != sign {
                    return false;
                }
            }
            true
        }
    }
}

/// Растеризация иконки приложения в RGBA (не premultiplied), сглаживание 4×4 выборки на пиксель.
pub fn rasterize(size: u32) -> Vec<u8> {
    let (items, grid) = grid_for(size);
    let items: Vec<&Item> = items.iter().filter(|i| i.only != Only::Bare).collect();
    let n = 4;
    let mut out = vec![0u8; (size * size * 4) as usize];
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0f32; 4];
            for sy in 0..n {
                for sx in 0..n {
                    let u = (px as f32 + (sx as f32 + 0.5) / n as f32) / size as f32 * grid;
                    let v = (py as f32 + (sy as f32 + 0.5) / n as f32) / size as f32 * grid;
                    // Верхний (последний в списке) примитив перекрывает нижние.
                    let hit = items.iter().rev().find(|i| contains(&i.prim, u, v));
                    if let Some(i) = hit {
                        let c = if i.only == Only::Icon { ICON_TILE } else { ICON_INK };
                        acc[0] += c[0] as f32;
                        acc[1] += c[1] as f32;
                        acc[2] += c[2] as f32;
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
