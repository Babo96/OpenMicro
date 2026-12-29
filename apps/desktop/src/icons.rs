//! Tiny vector icon set drawn with the egui painter (1.5px stroke on a 16px grid).
//!
//! Drawing icons ourselves keeps them crisp at any DPI and avoids depending on
//! emoji glyph coverage in the bundled fonts.

use eframe::egui::{vec2, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Camera,
    Library,
    Layers,
    Measure,
    History,
    Freeze,
    Play,
    Snap,
    Record,
    Reset,
    Plus,
    Minus,
    Fit,
    Lock,
    Eye,
    Cursor,
    Callout,
    Highlight,
    Caliper,
    Contrast,
    Settings,
    PanelLeft,
    PanelRight,
    PanelBottom,
    PopOut,
    ChevronDown,
    Check,
    Close,
    Info,
    Warning,
    Text,
    Arrow,
    Pin,
    Trace,
    AutoTrace,
    Undo,
    Redo,
}

/// Paint `icon` centred in `rect` using a 16×16 design grid.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32, stroke_width: f32) {
    let s = rect.width().min(rect.height());
    if s <= 1.5 {
        return;
    }
    let origin = rect.center() - vec2(s * 0.5, s * 0.5);
    let u = s / 16.0;
    let pt = |x: f32, y: f32| -> Pos2 { origin + vec2(x * u, y * u) };
    let st = Stroke::new(stroke_width, color);

    let line = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([pt(a.0, a.1), pt(b.0, b.1)], st);
    };
    let poly = |pts: &[(f32, f32)]| {
        let v: Vec<Pos2> = pts.iter().map(|&(x, y)| pt(x, y)).collect();
        painter.add(Shape::line(v, st));
    };
    let circle = |cx: f32, cy: f32, r: f32| painter.circle_stroke(pt(cx, cy), r * u, st);
    let dot = |cx: f32, cy: f32, r: f32| painter.circle_filled(pt(cx, cy), r * u, color);
    let radius = |r: f32| CornerRadius::same((r * u).round().clamp(0.0, 255.0) as u8);
    let rrect = |x0: f32, y0: f32, x1: f32, y1: f32, r: f32| {
        painter.rect_stroke(
            Rect::from_min_max(pt(x0, y0), pt(x1, y1)),
            radius(r),
            st,
            StrokeKind::Inside,
        );
    };
    let fill_rrect = |x0: f32, y0: f32, x1: f32, y1: f32, r: f32| {
        painter.rect_filled(Rect::from_min_max(pt(x0, y0), pt(x1, y1)), radius(r), color);
    };
    let fill_poly = |pts: &[(f32, f32)]| {
        let v: Vec<Pos2> = pts.iter().map(|&(x, y)| pt(x, y)).collect();
        painter.add(Shape::convex_polygon(v, color, Stroke::NONE));
    };
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32, steps: usize| {
        let pts: Vec<(f32, f32)> = (0..=steps)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / steps as f32;
                (cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        poly(&pts);
    };

    match icon {
        Icon::Camera => {
            rrect(1.6, 4.6, 14.4, 12.8, 2.0);
            poly(&[(5.4, 4.6), (6.7, 2.8), (9.3, 2.8), (10.6, 4.6)]);
            circle(8.0, 8.7, 2.5);
            dot(8.0, 8.7, 0.9);
        }
        Icon::Library => {
            dot(3.2, 4.0, 0.9);
            line((6.0, 4.0), (13.0, 4.0));
            dot(3.2, 8.0, 0.9);
            line((6.0, 8.0), (13.0, 8.0));
            dot(3.2, 12.0, 0.9);
            line((6.0, 12.0), (11.0, 12.0));
        }
        Icon::Layers => {
            poly(&[(8.0, 2.2), (13.6, 5.2), (8.0, 8.2), (2.4, 5.2), (8.0, 2.2)]);
            poly(&[(2.8, 8.2), (8.0, 10.9), (13.2, 8.2)]);
            poly(&[(2.8, 11.1), (8.0, 13.8), (13.2, 11.1)]);
        }
        Icon::Measure => {
            line((2.6, 5.0), (2.6, 11.0));
            line((13.4, 5.0), (13.4, 11.0));
            line((2.6, 8.0), (13.4, 8.0));
            line((6.5, 6.5), (6.5, 9.5));
            line((9.5, 6.5), (9.5, 9.5));
        }
        Icon::History => {
            circle(8.0, 8.0, 5.5);
            poly(&[(8.0, 8.0), (8.0, 4.7)]);
            poly(&[(8.0, 8.0), (10.6, 9.5)]);
        }
        Icon::Freeze => {
            fill_rrect(4.5, 3.2, 7.0, 12.8, 1.0);
            fill_rrect(9.0, 3.2, 11.5, 12.8, 1.0);
        }
        Icon::Play => {
            fill_poly(&[(5.2, 3.4), (12.6, 8.0), (5.2, 12.6)]);
        }
        Icon::Snap => {
            circle(8.0, 8.0, 5.4);
            circle(8.0, 8.0, 2.4);
            dot(8.0, 8.0, 1.0);
            line((8.0, 1.2), (8.0, 2.8));
            line((8.0, 13.2), (8.0, 14.8));
            line((1.2, 8.0), (2.8, 8.0));
            line((13.2, 8.0), (14.8, 8.0));
        }
        Icon::Record => {
            dot(8.0, 8.0, 4.4);
        }
        Icon::Reset => {
            let a0 = -70f32.to_radians();
            let a1 = 200f32.to_radians();
            arc(8.0, 8.0, 4.8, a0, a1, 20);
            // Arrow head at the start of the arc, pointing "backwards" (rotate-left).
            let tip = pt(8.0 + 4.8 * a0.cos(), 8.0 + 4.8 * a0.sin());
            let dir = vec2(-a0.sin(), a0.cos()); // opposite of clockwise travel at a0
            let back = -dir;
            let side = vec2(-back.y, back.x);
            let w1 = tip + (-back * 0.95 + side) * u;
            let w2 = tip + (-back * 0.95 - side) * u;
            painter.line_segment([tip, w1], st);
            painter.line_segment([tip, w2], st);
        }
        Icon::Plus => {
            line((8.0, 3.5), (8.0, 12.5));
            line((3.5, 8.0), (12.5, 8.0));
        }
        Icon::Minus => {
            line((3.5, 8.0), (12.5, 8.0));
        }
        Icon::Fit => {
            poly(&[(2.6, 6.2), (2.6, 2.6), (6.2, 2.6)]);
            poly(&[(9.8, 2.6), (13.4, 2.6), (13.4, 6.2)]);
            poly(&[(13.4, 9.8), (13.4, 13.4), (9.8, 13.4)]);
            poly(&[(6.2, 13.4), (2.6, 13.4), (2.6, 9.8)]);
        }
        Icon::Lock => {
            rrect(3.4, 7.2, 12.6, 13.4, 1.8);
            arc(8.0, 5.5, 2.6, std::f32::consts::PI, std::f32::consts::TAU, 10);
            poly(&[(5.4, 7.2), (5.4, 5.5)]);
            poly(&[(10.6, 5.5), (10.6, 7.2)]);
            dot(8.0, 10.2, 1.1);
        }
        Icon::Eye => {
            let n = 12;
            let upper: Vec<(f32, f32)> = (0..=n)
                .map(|i| {
                    let t = i as f32 / n as f32;
                    (2.0 + 12.0 * t, 8.0 - 4.3 * (std::f32::consts::PI * t).sin())
                })
                .collect();
            let lower: Vec<(f32, f32)> = (0..=n)
                .map(|i| {
                    let t = i as f32 / n as f32;
                    (14.0 - 12.0 * t, 8.0 + 4.3 * (std::f32::consts::PI * t).sin())
                })
                .collect();
            poly(&upper);
            poly(&lower);
            circle(8.0, 8.0, 2.0);
            dot(8.0, 8.0, 0.9);
        }
        Icon::Cursor => {
            poly(&[
                (4.2, 2.6),
                (4.2, 12.4),
                (6.7, 10.1),
                (8.7, 13.7),
                (10.4, 12.9),
                (8.4, 9.4),
                (11.6, 9.4),
                (4.2, 2.6),
            ]);
        }
        Icon::Callout => {
            rrect(1.8, 2.8, 11.6, 10.6, 2.0);
            poly(&[(4.4, 10.6), (4.4, 13.8), (7.8, 10.6)]);
            line((4.6, 6.0), (8.8, 6.0));
            line((4.6, 8.0), (7.4, 8.0));
        }
        Icon::Highlight => {
            rrect(2.4, 4.0, 13.6, 12.0, 1.6);
            line((5.4, 12.0), (8.9, 4.2));
            line((8.8, 12.0), (12.0, 4.8));
        }
        Icon::Caliper => {
            line((2.4, 4.2), (2.4, 11.8));
            line((13.6, 4.2), (13.6, 11.8));
            line((2.4, 8.0), (13.6, 8.0));
            poly(&[(5.4, 5.8), (2.4, 8.0), (5.4, 10.2)]);
            poly(&[(10.6, 5.8), (13.6, 8.0), (10.6, 10.2)]);
        }
        Icon::Contrast => {
            circle(8.0, 8.0, 5.4);
            let mut pts: Vec<(f32, f32)> = vec![(8.0, 2.6)];
            for i in 0..=12 {
                let a = -std::f32::consts::FRAC_PI_2
                    + std::f32::consts::PI * i as f32 / 12.0;
                pts.push((8.0 + 5.4 * a.cos(), 8.0 + 5.4 * a.sin()));
            }
            pts.push((8.0, 13.4));
            fill_poly(&pts);
        }
        Icon::Settings => {
            // Gear: outer ring + eight teeth + centre hole.
            circle(8.0, 8.0, 4.2);
            circle(8.0, 8.0, 1.7);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                line(
                    (8.0 + 4.2 * a.cos(), 8.0 + 4.2 * a.sin()),
                    (8.0 + 6.5 * a.cos(), 8.0 + 6.5 * a.sin()),
                );
            }
        }
        Icon::PanelLeft => {
            rrect(1.8, 2.8, 14.2, 13.2, 1.8);
            line((5.8, 2.8), (5.8, 13.2));
            fill_rrect(2.3, 3.3, 5.5, 12.7, 0.5);
        }
        Icon::PanelRight => {
            rrect(1.8, 2.8, 14.2, 13.2, 1.8);
            line((10.2, 2.8), (10.2, 13.2));
            fill_rrect(10.5, 3.3, 13.7, 12.7, 0.5);
        }
        Icon::PanelBottom => {
            rrect(1.8, 2.8, 14.2, 13.2, 1.8);
            line((1.8, 9.6), (14.2, 9.6));
            fill_rrect(2.3, 9.9, 13.7, 12.7, 0.5);
        }
        Icon::PopOut => {
            // Presentation window: frame with an arrow leaving the top-right.
            rrect(1.8, 4.2, 11.0, 13.2, 1.8);
            line((7.8, 8.2), (13.8, 2.2));
            poly(&[(9.6, 2.2), (13.8, 2.2), (13.8, 6.4)]);
        }
        Icon::ChevronDown => {
            poly(&[(4.4, 6.0), (8.0, 9.6), (11.6, 6.0)]);
        }
        Icon::Check => {
            poly(&[(3.4, 8.6), (6.7, 11.6), (12.6, 4.6)]);
        }
        Icon::Close => {
            line((4.2, 4.2), (11.8, 11.8));
            line((11.8, 4.2), (4.2, 11.8));
        }
        Icon::Info => {
            circle(8.0, 8.0, 5.6);
            dot(8.0, 4.9, 0.9);
            line((8.0, 7.2), (8.0, 11.4));
        }
        Icon::Warning => {
            poly(&[(8.0, 2.6), (14.2, 13.0), (1.8, 13.0), (8.0, 2.6)]);
            line((8.0, 6.2), (8.0, 9.4));
            dot(8.0, 11.2, 0.85);
        }
        Icon::Text => {
            line((3.4, 3.6), (12.6, 3.6));
            line((8.0, 3.6), (8.0, 12.4));
            line((5.8, 12.6), (10.2, 12.6));
        }
        Icon::Arrow => {
            line((3.0, 13.0), (12.2, 3.8));
            poly(&[(6.8, 3.6), (12.6, 3.4), (12.4, 9.2)]);
        }
        Icon::Pin => {
            circle(8.0, 6.0, 3.2);
            dot(8.0, 6.0, 1.2);
            line((8.0, 9.2), (8.0, 14.0));
            poly(&[(5.2, 14.0), (10.8, 14.0)]);
        }
        Icon::Trace => {
            poly(&[(2.4, 11.4), (6.0, 6.0), (9.6, 9.6), (13.6, 4.0)]);
            dot(2.4, 11.4, 1.3);
            dot(13.6, 4.0, 1.3);
        }
        Icon::AutoTrace => {
            // Straight-segment trace with corner nodes plus an auto spark.
            poly(&[(2.2, 11.8), (6.4, 11.8), (9.6, 5.2), (13.8, 5.2)]);
            dot(2.2, 11.8, 1.2);
            dot(6.4, 11.8, 1.2);
            dot(9.6, 5.2, 1.2);
            dot(13.8, 5.2, 1.2);
            line((3.4, 2.0), (3.4, 6.0));
            line((1.4, 4.0), (5.4, 4.0));
        }
        Icon::Undo => {
            poly(&[(5.0, 5.0), (2.2, 7.8), (5.0, 10.6)]);
            poly(&[(2.2, 7.8), (9.6, 7.8)]);
            arc(9.6, 10.4, 2.6, -std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2, 8);
            poly(&[(9.6, 13.0), (6.4, 13.0)]);
        }
        Icon::Redo => {
            poly(&[(11.0, 5.0), (13.8, 7.8), (11.0, 10.6)]);
            poly(&[(13.8, 7.8), (6.4, 7.8)]);
            arc(6.4, 10.4, 2.6, std::f32::consts::FRAC_PI_2, 3.0 * std::f32::consts::FRAC_PI_2, 8);
            poly(&[(6.4, 13.0), (9.6, 13.0)]);
        }
    }
}
