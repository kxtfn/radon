//! The "Cell" logo: a periodic table cell with a frame, the symbol "Rn" and the number 86 in the corner.
//!
//! One geometry for everything: drawing in the window (vector, `glyphs::logo`) and rasterizing
//! for the window and exe icon (`rasterize`). The file is also included from build.rs, so it does not depend on egui.
//!
//! Two grids: 32×32 for sizes above 24 px and a simplified 16×16 (no number) for small ones.

#[derive(Clone, Copy)]
pub enum Prim {
    /// Filled rectangle with corner radius `r`.
    Rect { x: f32, y: f32, w: f32, h: f32, r: f32 },
    /// Frame of width `sw`; the outer edge is the rectangle (x, y, w, h) with corner radius `r`.
    Frame {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        sw: f32,
    },
    /// Ring arc: center, radius of the center line, width, angles in degrees (screen space, y down).
    Ring {
        cx: f32,
        cy: f32,
        r: f32,
        sw: f32,
        a0: f32,
        a1: f32,
    },
    /// Convex quadrilateral.
    Quad([(f32, f32); 4]),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Role {
    /// Main color (frame and letters)
    Ink,
    /// Accent (the number 86)
    Accent,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Only {
    Both,
    /// Icon only (the backing plate)
    Icon,
    /// UI mark only (the cell frame)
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

/// 32×32 grid.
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
    // "8": a 3×5 outline and a crossbar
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
    // "6": a 3×3 loop, a stem and a top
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
    // "R": stem, two bars, bowl and leg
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
    // "n": two stems and an arch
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

/// 16×16 grid (no number).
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

/// Grid for a size in pixels: up to and including 24 px, the simplified one.
pub fn grid_for(px: u32) -> (&'static [Item], f32) {
    if px <= 24 { (G16, 16.0) } else { (G32, 32.0) }
}

/// Application icon colors: a cell filled with dark teal and white marks,
/// like the selected row in the process table. Readable on both light and dark taskbars.
pub const ICON_TILE: [u8; 3] = [0x17, 0x66, 0x6E];
pub const ICON_INK: [u8; 3] = [0xFF, 0xFF, 0xFF];

// ───────────────────────────── Point hit testing ─────────────────────────────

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
            // Convex quadrilateral: the point is on the same side of all edges.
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

/// Rasterizes the application icon to RGBA (not premultiplied), with 4×4 supersampling per pixel.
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
                    // The top (last in the list) primitive covers the ones below.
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

#[cfg(test)]
mod dump {
    /// `cargo test -p radon-app dump_logo -- --ignored`: writes the 256 px logo as raw RGBA
    /// to `RADON_LOGO_RAW` (for the README image).
    #[test]
    #[ignore]
    fn dump_logo() {
        let path = std::env::var("RADON_LOGO_RAW").expect("RADON_LOGO_RAW");
        std::fs::write(path, super::rasterize(256)).unwrap();
    }
}
