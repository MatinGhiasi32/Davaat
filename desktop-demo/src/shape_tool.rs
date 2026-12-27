//! Explicit shape tool. The outline itself is the ordinary ink we preview and submit;
//! no shape metadata, recognition, or second edit for the tip of an arrow.
use crate::demo_lifecycle::DEMO_COORD_PT;
use crate::demo_view::PAGE_WIDTH_PT;
use crate::ink::{Sample, Stroke};
use nightink::model::quantize;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Shape { Line, Arrow, Rectangle, Ellipse, Triangle }

impl Shape {
    pub(crate) fn outline(self, draft: &Stroke, dip_per_pt: f64) -> Option<Stroke> {
        // Both writing directions use these same page coordinates. Allow for the
        // brush radius and rounding on the stored grid, even at the bottom of a page.
        let inset = f64::from(draft.width_pt) * 0.5 + 0.0625;
        let x = |v: f64| v.clamp(inset, PAGE_WIDTH_PT - inset);
        let y = |v: f64| v.clamp(inset, f64::from(DEMO_COORD_PT) - inset);
        let a = draft.samples.first()?;
        let b = draft.samples.last()?;
        let start = (x(a.x.into()), y(a.y.into()));
        let end = (x(b.x.into()), y(b.y.into()));
        let (dx, dy) = (end.0 - start.0, end.1 - start.1);
        let length = dx.hypot(dy);
        if dx.abs().max(dy.abs()) * dip_per_pt < 6. { return None; }
        if !matches!(self, Self::Line | Self::Arrow) && (dx == 0. || dy == 0.) { return None; }

        let mut samples = Vec::new();
        let mut point = |(u, v)| {
            let mut p = Sample { x: x(u) as f32, y: y(v) as f32, p: 0.5 };
            quantize(&mut p);
            samples.push(p);
        };
        // Lasso coverage uses segment midpoints. Split long edges into short
        // spans so a small loop can't accidentally claim an entire line.
        let mut path = |vertices: &[(f64, f64)]| {
            point(vertices[0]);
            for edge in vertices.windows(2) {
                let (u, v) = edge[0];
                let (du, dv) = (edge[1].0 - u, edge[1].1 - v);
                let spans = (du.hypot(dv) / 8.).ceil().clamp(2., 32.) as usize;
                for i in 1..=spans {
                    let t = i as f64 / spans as f64;
                    point((u + t * du, v + t * dv));
                }
            }
        };
        match self {
            Self::Line => path(&[start, end]),
            Self::Arrow => {
                let head = (5. * f64::from(draft.width_pt)).max(9.).min(length / 3.) / length;
                let (sin, cos) = 28_f64.to_radians().sin_cos();
                let wing = |side: f64| (end.0 - head * (cos * dx - side * dy), end.1 - head * (cos * dy + side * dx));
                // Retrace one wing inside this same stroke (one blend, one Undo).
                path(&[start, end, wing(-sin), end, wing(sin)]);
            }
            Self::Rectangle => path(&[start, (end.0, start.1), end, (start.0, end.1), start]),
            Self::Triangle => {
                let bottom = end.1;
                let top = ((start.0 + end.0) / 2., start.1);
                path(&[top, (start.0, bottom), (end.0, bottom), top]);
            }
            Self::Ellipse => {
                // More spans on larger ovals. Include all four extrema and close
                // the loop, with a hard cap independent of the drag distance.
                let quarters = dx.abs().max(dy.abs()).sqrt().ceil().clamp(8., 128.) as usize;
                let count = 4 * quarters;
                for i in 0..=count {
                    let angle = std::f64::consts::TAU * i as f64 / count as f64;
                    point((start.0 + dx * (1. + angle.cos()) / 2., start.1 + dy * (1. + angle.sin()) / 2.));
                }
            }
        }
        Some(Stroke { samples, color: draft.color, width_pt: draft.width_pt, highlighter: draft.highlighter })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Shape::*;
    use crate::demo_lifecycle::valid_stroke;
    use nightink::model::ink_bounds;

    const ALL: [Shape; 5] = [Line, Arrow, Rectangle, Ellipse, Triangle];

    fn draft((x, y): (f32, f32), b: (f32, f32)) -> Stroke {
        Stroke { color: [3, 5, 7], width_pt: 2., highlighter: true,
            samples: vec![Sample { x, y, p: 0.1 }, Sample { x: b.0, y: b.1, p: 0.93 }] }
    }

    #[test]
    fn reversed_drag_keeps_line_direction_and_exact_closed_outlines() {
        let d = draft((110., 80.), (10., 20.));
        for shape in ALL {
            let s = shape.outline(&d, 1.).unwrap();
            assert_eq!((s.color, s.width_pt, s.highlighter), (d.color, d.width_pt, true));
            assert!(s.samples.iter().all(|p| p.p == 0.5));
            let xy: Vec<_> = s.samples.iter().map(|p| (p.x, p.y)).collect();
            if matches!(shape, Line | Arrow) {
                assert_eq!(xy[0], (110., 80.));
                assert!(xy.contains(&(10., 20.)));
            } else {
                assert_eq!(xy.first(), xy.last());
            }
            match shape {
                Line => assert!(xy.iter().all(|(x, y)| (0.6 * (x - 10.) + 20. - y).abs() < 0.005)),
                Arrow => {
                    let side = |&(x, y): &(f32, f32)| 0.6 * (x - 10.) + 20. - y;
                    assert!(xy.iter().any(|q| side(q) > 3.) && xy.iter().any(|q| side(q) < -3.));
                }
                Rectangle => assert!(xy.iter().all(|&(x, y)| x == 10. || x == 110. || y == 80. || y == 20.)),
                Ellipse => assert!(xy.iter().all(|&(x, y)| (((x - 60.) / 50.).hypot((y - 50.) / 30.) - 1.).abs() < 0.001)),
                Triangle => assert!(xy.contains(&(60., 80.)) && xy.contains(&(10., 20.)) && xy.contains(&(110., 20.))),
            }
        }
    }

    #[test]
    fn taps_and_flat_boxes_are_empty_even_zoomed_out() {
        for shape in ALL {
            assert!(shape.outline(&draft((1., 1.), (1., 1.)), 64.).is_none());
            assert!(shape.outline(&draft((10., 10.), (40., 40.)), 0.05).is_none());
            let flat = shape.outline(&draft((5., 30.), (100., 30.)), 1.);
            assert_eq!(flat.is_some(), matches!(shape, Line | Arrow));
        }
    }

    #[test]
    fn edge_drags_respect_full_brush_bounds_and_sample_limit() {
        for shape in ALL {
            for (a, b) in [((-8., -6.), (4000., 1_000_004.)), ((3072., 4.), (3072., 850.)), ((52., 0.), (0., 0.))] {
                let mut d = draft(a, b);
                d.width_pt = 13.991;
                if !matches!(shape, Line | Arrow) && (a.0 == b.0 || b.1 == a.1) { continue; }
                let s = shape.outline(&d, 1.).unwrap();
                let r = ink_bounds(&s);
                assert!(valid_stroke(&s));
                assert!(r.x0 >= 0. && r.y0 >= 0. && r.x1 <= PAGE_WIDTH_PT as f32 && r.y1 <= DEMO_COORD_PT);
            }
        }
    }
}
