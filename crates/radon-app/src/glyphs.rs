//! UI icons from the mockup: 1.5 px lines on a 16×16 grid, drawn as vectors.
//! No images or icon fonts: nothing is loaded from disk.

use eframe::egui::{self, Color32, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glyph {
    Apps,
    Processes,
    Services,
    Startup,
    Health,
    Search,
    Columns,
    Refresh,
    Pause,
    Play,
    Gear,
    Shield,
    ChevronRight,
    ChevronDown,
    SortDown,
    SortUp,
    /// End: a cross
    Close,
    /// End the tree: a cross over branches
    CloseTree,
    Folder,
    Info,
    Copy,
    Web,
    Check,
}

/// Draws an icon in the `rect` square (scaled from the 16×16 grid).
pub fn paint(p: &Painter, rect: Rect, g: Glyph, color: Color32) {
    let s = rect.width() / 16.0;
    let o = rect.min;
    let at = |x: f32, y: f32| pos2(o.x + x * s, o.y + y * s);
    let st = |w: f32| Stroke::new(w * s, color);
    let line = |pts: &[(f32, f32)], w: f32| {
        p.add(Shape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), st(w)));
    };
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32, w: f32| {
        let n = (((a1 - a0).abs() / 10.0).ceil() as usize).max(4);
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| {
                let a = (a0 + (a1 - a0) * i as f32 / n as f32).to_radians();
                at(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        p.add(Shape::line(pts, st(w)));
    };
    let rect_stroke = |x0: f32, y0: f32, x1: f32, y1: f32, w: f32| {
        p.rect_stroke(
            Rect::from_min_max(at(x0, y0), at(x1, y1)),
            1.0 * s,
            st(w),
            egui::StrokeKind::Middle,
        );
    };
    match g {
        Glyph::Apps => {
            rect_stroke(1.75, 2.75, 14.25, 13.25, 1.5);
            line(&[(1.75, 5.75), (14.25, 5.75)], 1.5);
        }
        Glyph::Processes => {
            line(&[(1.5, 3.5), (8.5, 3.5)], 1.5);
            line(&[(3.0, 5.5), (3.0, 12.5), (5.5, 12.5)], 1.5);
            line(&[(3.0, 8.5), (5.5, 8.5)], 1.5);
            line(&[(7.5, 8.5), (14.5, 8.5)], 1.5);
            line(&[(7.5, 12.5), (14.5, 12.5)], 1.5);
        }
        Glyph::Services | Glyph::Gear => {
            // Teeth: 8 short thick arcs around a circle of r=5.
            for k in 0..8 {
                let c = k as f32 * 45.0;
                arc(8.0, 8.0, 5.0, c - 11.25, c + 11.25, 2.6);
            }
            arc(8.0, 8.0, 4.0, 0.0, 360.0, 1.5);
            arc(8.0, 8.0, 1.5, 0.0, 360.0, 1.5);
        }
        Glyph::Startup => {
            // Speedometer: an arc on top, a needle and a pivot.
            arc(8.0, 9.385, 6.0, 154.0, 386.0, 1.5);
            line(&[(8.0, 9.6), (10.8, 5.2)], 1.5);
            p.circle_filled(at(8.0, 9.8), 1.1 * s, color);
        }
        Glyph::Health => {
            line(
                &[
                    (1.5, 8.5),
                    (5.0, 8.5),
                    (6.5, 4.5),
                    (9.5, 12.0),
                    (11.0, 8.5),
                    (14.5, 8.5),
                ],
                1.5,
            );
        }
        Glyph::Search => {
            arc(7.0, 7.0, 4.25, 0.0, 360.0, 1.5);
            line(&[(10.2, 10.2), (14.0, 14.0)], 1.5);
        }
        Glyph::Columns => {
            rect_stroke(1.75, 2.75, 14.25, 13.25, 1.5);
            line(&[(6.0, 2.75), (6.0, 13.25)], 1.5);
            line(&[(10.0, 2.75), (10.0, 13.25)], 1.5);
        }
        Glyph::Refresh => {
            arc(8.0, 8.0, 5.0, 0.0, 313.0, 1.5);
            line(&[(13.2, 2.2), (13.2, 5.1), (10.3, 5.1)], 1.5);
        }
        Glyph::Close => {
            line(&[(4.0, 4.0), (12.0, 12.0)], 1.6);
            line(&[(12.0, 4.0), (4.0, 12.0)], 1.6);
        }
        Glyph::CloseTree => {
            line(&[(1.5, 3.5), (7.0, 3.5)], 1.5);
            line(&[(3.0, 5.5), (3.0, 12.5), (5.5, 12.5)], 1.5);
            line(&[(3.0, 8.5), (5.5, 8.5)], 1.5);
            line(&[(9.0, 7.5), (14.5, 13.0)], 1.6);
            line(&[(14.5, 7.5), (9.0, 13.0)], 1.6);
        }
        Glyph::Folder => {
            line(
                &[
                    (1.75, 4.0),
                    (1.75, 13.25),
                    (14.25, 13.25),
                    (14.25, 5.5),
                    (7.5, 5.5),
                    (6.0, 3.0),
                    (1.75, 3.0),
                    (1.75, 4.0),
                ],
                1.5,
            );
        }
        Glyph::Info => {
            arc(8.0, 8.0, 6.25, 0.0, 360.0, 1.5);
            line(&[(8.0, 7.0), (8.0, 11.5)], 1.6);
            p.circle_filled(at(8.0, 4.8), 0.9 * s, color);
        }
        Glyph::Copy => {
            rect_stroke(5.25, 5.25, 13.75, 14.25, 1.5);
            line(&[(10.75, 2.0), (2.25, 2.0), (2.25, 10.75)], 1.5);
        }
        Glyph::Web => {
            arc(8.0, 8.0, 6.25, 0.0, 360.0, 1.5);
            line(&[(1.75, 8.0), (14.25, 8.0)], 1.2);
            p.add(Shape::ellipse_stroke(at(8.0, 8.0), vec2(2.8 * s, 6.25 * s), st(1.2)));
        }
        Glyph::Check => {
            line(&[(3.0, 8.5), (6.5, 12.0), (13.0, 4.5)], 1.8);
        }
        Glyph::Pause => {
            line(&[(5.5, 3.5), (5.5, 12.5)], 2.0);
            line(&[(10.5, 3.5), (10.5, 12.5)], 2.0);
        }
        Glyph::Play => {
            p.add(Shape::convex_polygon(
                vec![at(5.0, 3.5), at(12.5, 8.0), at(5.0, 12.5)],
                Color32::TRANSPARENT,
                st(1.5),
            ));
        }
        Glyph::Shield => {
            let pts = [
                (8.0, 1.75),
                (13.5, 3.5),
                (13.5, 7.5),
                (12.7, 10.4),
                (10.7, 12.8),
                (8.0, 14.4),
                (5.3, 12.8),
                (3.3, 10.4),
                (2.5, 7.5),
                (2.5, 3.5),
                (8.0, 1.75),
            ];
            line(&pts, 1.5);
        }
        Glyph::ChevronRight => line(&[(6.0, 4.0), (10.0, 8.0), (6.0, 12.0)], 1.5),
        Glyph::ChevronDown => line(&[(4.0, 6.0), (8.0, 10.0), (12.0, 6.0)], 1.5),
        Glyph::SortDown => {
            p.add(Shape::convex_polygon(
                vec![at(4.0, 6.0), at(12.0, 6.0), at(8.0, 11.0)],
                color,
                Stroke::NONE,
            ));
        }
        Glyph::SortUp => {
            p.add(Shape::convex_polygon(
                vec![at(4.0, 10.0), at(12.0, 10.0), at(8.0, 5.0)],
                color,
                Stroke::NONE,
            ));
        }
    }
}

/// An icon as a widget: takes `size`×`size`.
pub fn show(ui: &mut egui::Ui, g: Glyph, size: f32, color: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
    paint(ui.painter(), rect, g, color);
    resp
}

/// The "Cell" logo in the `rect` square: frame and "Rn" in `fg`, the number 86 in `accent`.
pub fn logo(p: &Painter, rect: Rect, fg: Color32, accent: Color32) {
    use crate::logo::{Only, Prim, Role};
    let px = rect.width() * p.ctx().pixels_per_point();
    let (items, grid) = crate::logo::grid_for(px.round() as u32);
    let s = rect.width() / grid;
    let at = |x: f32, y: f32| pos2(rect.min.x + x * s, rect.min.y + y * s);
    for it in items.iter().filter(|i| i.only != Only::Icon) {
        let c = if it.role == Role::Accent { accent } else { fg };
        match it.prim {
            Prim::Rect { x, y, w, h, r } => {
                p.rect_filled(Rect::from_min_max(at(x, y), at(x + w, y + h)), r * s, c);
            }
            Prim::Frame { x, y, w, h, r, sw } => {
                p.rect_stroke(
                    Rect::from_min_max(at(x, y), at(x + w, y + h)),
                    r * s,
                    Stroke::new(sw * s, c),
                    egui::StrokeKind::Inside,
                );
            }
            Prim::Ring { cx, cy, r, sw, a0, a1 } => {
                let n = 16;
                let pts: Vec<Pos2> = (0..=n)
                    .map(|i| {
                        let a = (a0 + (a1 - a0) * i as f32 / n as f32).to_radians();
                        at(cx + r * a.cos(), cy + r * a.sin())
                    })
                    .collect();
                p.add(Shape::line(pts, Stroke::new(sw * s, c)));
            }
            Prim::Quad(q) => {
                p.add(Shape::convex_polygon(
                    q.iter().map(|&(x, y)| at(x, y)).collect(),
                    c,
                    Stroke::NONE,
                ));
            }
        }
    }
}
