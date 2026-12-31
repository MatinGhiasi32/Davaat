//! Explicit shape construction. The preview, stored ink and PDF use the same outlines.
use crate::demo_lifecycle::DEMO_COORD_PT;
#[cfg(test)]
use crate::demo_view::PAGE_WIDTH_PT;
use crate::ink::{Sample, Stroke};
use nightink::model::{ShapeForm, quantize};

// Persisted tool numbers. Append only.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Shape {
    Line,
    Dashed,
    Arrow,
    DoubleArrow,
    Elbow,
    ElbowArrow,
    Rectangle,
    Rounded,
    Ellipse,
    Triangle,
    RightTriangle,
    Diamond,
    Parallelogram,
    Trapezoid,
    Pentagon,
    Hexagon,
    Star,
    Axes,
    CornerAxes,
    Axes3D,
    NumberLine,
    Grid,
    LeftBrace,
    RightBrace,
    LeftBracket,
    RightBracket,
    Cube,
    Cylinder,
    Cone,
    Sphere,
}

type Point = (f64, f64);

// Move the pen along a straight edge in short spans for lasso coverage, even
// for a two-point line. Cap the work independently of page length and zoom.
fn edge(path: &mut Vec<Point>, to: Point) {
    let &(u, v) = path.last().unwrap();
    let (dx, dy) = (to.0 - u, to.1 - v);
    let spans = (dx.hypot(dy) / 8.).ceil().clamp(2., 32.) as usize;
    for i in 1..spans {
        let t = i as f64 / spans as f64;
        path.push((u + t * dx, v + t * dy));
    }
    path.push(to);
}

fn path(vertices: &[Point]) -> Vec<Point> {
    let mut points = vec![vertices[0]];
    for &p in &vertices[1..] { edge(&mut points, p); }
    points
}

// Angles in quarter turns, clockwise in page space. Include the extrema.
fn arc(center: Point, radii: Point, from: usize, turns: usize) -> Vec<Point> {
    let steps = (2. * radii.0.abs().max(radii.1.abs())).sqrt().ceil().clamp(8., 128.) as usize;
    (from * steps..=(from + turns) * steps).map(|i| {
        let (s, c) = (std::f64::consts::FRAC_PI_2 * i as f64 / steps as f64).sin_cos();
        (center.0 + radii.0 * c, center.1 + radii.1 * s)
    }).collect()
}

fn arrow_head(points: &mut Vec<Point>, from: Point, tip: Point, width: f64) {
    let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
    let length = dx.hypot(dy);
    if length == 0. { return; }
    let head = (5. * width).max(9.).min(length / 3.) / length;
    let (sin, cos) = 28_f64.to_radians().sin_cos();
    let wing = |side: f64| (tip.0 - head * (cos * dx - side * dy), tip.1 - head * (cos * dy + side * dx));
    edge(points, wing(-sin));
    edge(points, tip);
    edge(points, wing(sin));
}

fn arrow(a: Point, b: Point, width: f64, double: bool) -> Vec<Point> {
    let mut points = vec![a];
    if double {
        arrow_head(&mut points, b, a, width);
        edge(&mut points, a);
    }
    edge(&mut points, b);
    arrow_head(&mut points, a, b, width);
    points
}

impl Shape {
    #[cfg(test)]
    pub(crate) fn outline(self, draft: &Stroke, dip_per_pt: f64) -> Option<Stroke> {
        self.outline_in(draft, dip_per_pt, (0., 0.))
    }

    #[cfg(test)]
    fn outline_in(self, draft: &Stroke, dip_per_pt: f64, min: Point) -> Option<Stroke> {
        let mut strokes = self.strokes(draft, dip_per_pt, min)?;
        assert_eq!(strokes.len(), 1);
        strokes.pop()
    }

    pub(crate) fn compound(self) -> bool {
        matches!(self, Self::Dashed | Self::Axes | Self::CornerAxes | Self::Axes3D
            | Self::NumberLine | Self::Grid | Self::Cube | Self::Cylinder | Self::Cone | Self::Sphere)
    }

    #[cfg(test)]
    pub(crate) fn strokes(self, draft: &Stroke, dip_per_pt: f64, min: Point) -> Option<Vec<Stroke>> {
        Some(self.prepare(draft, dip_per_pt, min, PAGE_WIDTH_PT)?.render(min, PAGE_WIDTH_PT))
    }

    pub(crate) fn prepare(self, draft: &Stroke, dip_per_pt: f64, min: Point, max_x: f64) -> Option<Drawing> {
        // Both writing directions use these same page coordinates. Allow for the
        // brush radius and rounding on the stored grid, even at the bottom of a page.
        let inset = f64::from(draft.width_pt) * 0.5 + 0.0625;
        let x = |v: f64| v.clamp(min.0 + inset, max_x - inset);
        let y = |v: f64| v.clamp(min.1 + inset, f64::from(DEMO_COORD_PT) - inset);
        let a = draft.samples.first()?;
        let b = draft.samples.last()?;
        let mut start = (x(a.x.into()), y(a.y.into()));
        let mut end = (x(b.x.into()), y(b.y.into()));
        let (dx, dy) = (end.0 - start.0, end.1 - start.1);
        if dx.abs().max(dy.abs()) * dip_per_pt < 6. { return None; }
        let linear = matches!(self, Self::Line | Self::Dashed | Self::Arrow | Self::DoubleArrow | Self::NumberLine);
        if !linear && (dx == 0. || dy == 0.) { return None; }
        let square = matches!(self, Self::Rectangle | Self::Rounded | Self::Ellipse | Self::Triangle
            | Self::RightTriangle | Self::Diamond | Self::Pentagon | Self::Hexagon | Self::Star
            | Self::Axes | Self::CornerAxes | Self::Axes3D | Self::Grid | Self::Cube | Self::Sphere);
        if linear || square {
            // Always test the raw drag, never the previous preview. In the first
            // octant the lock bands are [0, 3] and [42, 45] degrees.
            let (ax, ay) = (dx.abs(), dy.abs());
            let length = dx.hypot(dy);
            let slope = 3_f64.to_radians().tan();
            if linear && ay <= ax * slope {
                end = (x(start.0 + length.copysign(dx)), start.1);
            } else if linear && ax <= ay * slope {
                end = (start.0, y(start.1 + length.copysign(dy)));
            } else if (ax - ay).abs() <= (ax + ay) * slope {
                // Same test in the diagonal's frame (rise = difference, run = sum).
                // Anchor on the stored grid. At an edge shorten both components
                // together rather than bending the diagonal or moving its tail.
                let mut anchor = Sample { x: start.0 as f32, y: start.1 as f32, p: 0.5 };
                quantize(&mut anchor);
                start = (anchor.x.into(), anchor.y.into());
                let step = length * std::f64::consts::FRAC_1_SQRT_2;
                let u = x(start.0 + step.copysign(dx)) - start.0;
                let v = y(start.1 + step.copysign(dy)) - start.1;
                let step = u.abs().min(v.abs());
                end = (start.0 + step.copysign(dx), start.1 + step.copysign(dy));
            }
        }
        let form = ShapeForm {
            kind: self as u8, dashed: self == Shape::Dashed, control: self.control(),
            start: (start.0 as f32, start.1 as f32), end: (end.0 as f32, end.1 as f32),
        };
        Drawing::from_ink(form, draft)
    }

    fn control(self) -> (f32, f32) {
        use Shape::*;
        match self {
            Elbow | ElbowArrow => (1., 0.),
            Rounded => (0.2, 0.),
            Parallelogram => (0.24, 0.),
            Trapezoid => (0.22, 0.),
            Cube => (0.26, 0.),
            Axes3D => (0.36, 0.64),
            _ => (0.5, 0.5),
        }
    }

    fn paths(self, start: Point, end: Point, width: f64, (u,v): Point) -> Vec<Vec<Point>> {
        use Shape::*;
        let (dx, dy) = (end.0 - start.0, end.1 - start.1);
        let length = dx.hypot(dy);
        let at = |t: f64| (start.0 + dx * t, start.1 + dy * t);
        // A reversed drag flips triangles. Graphs, braces and solids keep
        // their chosen orientation whichever corner we start at.
        let box_at = |u: f64, v: f64| (start.0.min(end.0) + u * dx.abs(), start.1.min(end.1) + v * dy.abs());
        let polygon = |vertices: &[Point]| {
            let mut points: Vec<_> = vertices.iter().map(|(u,v)| (start.0 + dx * u, start.1 + dy * v)).collect();
            points.push(points[0]);
            path(&points)
        };
        let single = match self {
            Line => path(&[start, end]),
            Dashed => {
                // Equal dashes, including the first and last. Widen the gaps
                // for a thick nib, and bound the stroke count for a huge drag.
                let count = (length / (width * 6.).max(14.)).round().clamp(2., 96.) as usize;
                let stride = 1. / (count as f64 - 0.4);
                return (0..count).map(|i| path(&[at(i as f64 * stride), at((i as f64 + 0.6) * stride)])).collect();
            }
            Arrow | DoubleArrow => arrow(start, end, width, self == DoubleArrow),
            Elbow | ElbowArrow => {
                let corner = (start.0 + u*dx, start.1 + v*dy);
                let mut points = path(&[start, corner, end]);
                if self == ElbowArrow { arrow_head(&mut points, corner, end, width); }
                points
            }
            Rectangle => polygon(&[(0.,0.), (1.,0.), (1.,1.), (0.,1.)]),
            Rounded => {
                let (w, h) = (dx.abs(), dy.abs());
                let r = u * w.min(h);
                let (x, y) = box_at(0., 0.);
                let mut points = vec![(x + r, y)];
                for (i, center) in [(x + w - r, y + r), (x + w - r, y + h - r),
                    (x + r, y + h - r), (x + r, y + r)].into_iter().enumerate()
                {
                    let corner = arc(center, (r, r), (i + 3) % 4, 1);
                    edge(&mut points, corner[0]);
                    points.extend_from_slice(&corner[1..]);
                }
                points
            }
            Ellipse => arc(at(0.5), (dx / 2., dy / 2.), 0, 4),
            Triangle => polygon(&[(u,0.), (0.,1.), (1.,1.)]),
            RightTriangle => polygon(&[(0.,0.), (0.,1.), (1.,1.)]),
            Diamond => polygon(&[(0.5,0.), (1.,0.5), (0.5,1.), (0.,0.5)]),
            Parallelogram => polygon(&[(u,0.), (1.,0.), (1.-u,1.), (0.,1.)]),
            Trapezoid => polygon(&[(u,0.), (1.-u,0.), (1.,1.), (0.,1.)]),
            Pentagon => polygon(&[(0.5,0.), (1.,0.382), (0.809,1.), (0.191,1.), (0.,0.382)]),
            Hexagon => polygon(&[(0.25,0.), (0.75,0.), (1.,0.5), (0.75,1.), (0.25,1.), (0.,0.5)]),
            Star => polygon(&[(0.5,0.), (0.618,0.382), (1.,0.382), (0.691,0.618), (0.809,1.),
                (0.5,0.764), (0.191,1.), (0.309,0.618), (0.,0.382), (0.382,0.382)]),
            Axes => return vec![
                arrow(box_at(0.,v), box_at(1.,v), width, false),
                arrow(box_at(u,1.), box_at(u,0.), width, false),
            ],
            CornerAxes => return vec![
                arrow(box_at(0.,1.), box_at(1.,1.), width, false),
                arrow(box_at(0.,1.), box_at(0.,0.), width, false),
            ],
            Axes3D => {
                let origin = box_at(u,v);
                return [(1.,v), (u,0.), (0.,1.)].map(|(u,v)| arrow(origin, box_at(u,v), width, false)).into();
            }
            NumberLine => {
                let mut points = vec![arrow(start, end, width, true)];
                let tick = (width * 2.).max(4.).min(length / 15.) / length;
                for i in 1..10 {
                    let (x,y) = at(i as f64 / 10.);
                    points.push(path(&[(x - dy * tick, y + dx * tick), (x + dy * tick, y - dx * tick)]));
                }
                return points;
            }
            Grid => {
                let mut lines = Vec::with_capacity(10);
                for i in 0..=4 {
                    let t = i as f64 / 4.;
                    lines.push(path(&[box_at(t,0.), box_at(t,1.)]));
                    lines.push(path(&[box_at(0.,t), box_at(1.,t)]));
                }
                return lines;
            }
            LeftBrace | RightBrace => {
                let dx = if self == LeftBrace { dx.abs() } else { -dx.abs() };
                let start = box_at(if self == LeftBrace { 0. } else { 1. }, 0.);
                let dy = dy.abs();
                let mut points = Vec::new();
                for (x,y,rx,ry,q) in [(1.,v/4.,-0.5,v/4.,3), (0.,v*0.75,0.5,v/4.,0),
                    (0.,v+(1.-v)/4.,0.5,(1.-v)/4.,3), (1.,1.-(1.-v)/4.,-0.5,(1.-v)/4.,0)]
                {
                    let corner = arc((start.0 + dx * x, start.1 + dy * y), (rx * dx, ry * dy), q, 1);
                    if points.is_empty() { points.push(corner[0]); }
                    else if q == 0 { edge(&mut points, corner[0]); }
                    points.extend_from_slice(&corner[1..]);
                }
                points
            }
            LeftBracket | RightBracket => {
                let x = if self == LeftBracket { 0. } else { 1. };
                path(&[box_at(1.-x,0.), box_at(x,0.), box_at(x,1.), box_at(1.-x,1.)])
            }
            Cube => {
                let p = box_at;
                return vec![
                    path(&[p(0.,u), p(1.-u,u), p(1.-u,1.), p(0.,1.), p(0.,u)]),
                    path(&[p(0.,u), p(u,0.), p(1.,0.), p(1.,1.-u), p(1.-u,1.)]),
                    path(&[p(1.-u,u), p(1.,0.)]),
                ];
            }
            Cone => return vec![
                path(&[box_at(0.,0.86), box_at(0.5,0.), box_at(1.,0.86)]),
                arc(box_at(0.5,0.86), (dx.abs() / 2., dy.abs() * 0.14), 0, 4),
            ],
            Sphere => return vec![
                arc(at(0.5), (dx / 2., dy / 2.), 0, 4),
                arc(at(0.5), (dx / 2., dy * 0.14), 0, 4),
            ],
            Cylinder => {
                let radii = (dx.abs() / 2., dy.abs() * 0.14);
                let rim = arc(box_at(0.5,0.14), radii, 0, 4);
                let base = arc(box_at(0.5,0.86), radii, 0, 2);
                let mut sides = path(&[box_at(1.,0.14), base[0]]);
                sides.extend_from_slice(&base[1..]);
                edge(&mut sides, box_at(0.,0.14));
                return vec![rim, sides];
            }
        };
        vec![single]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Shape::*;
    use crate::demo_lifecycle::valid_stroke;
    use nightink::model::ink_bounds;

    const CLASSIC: [Shape; 5] = [Line, Arrow, Rectangle, Ellipse, Triangle];

    fn draft((x, y): (f32, f32), b: (f32, f32)) -> Stroke {
        Stroke { color: [3, 5, 7], width_pt: 2., highlighter: true,
            samples: vec![Sample { x, y, p: 0.1 }, Sample { x: b.0, y: b.1, p: 0.93 }] }
    }

    #[test]
    fn reversed_drag_keeps_line_direction_and_exact_closed_outlines() {
        let d = draft((110., 80.), (10., 20.));
        for shape in CLASSIC {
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
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn taps_and_flat_boxes_are_empty_even_zoomed_out() {
        for shape in CLASSIC {
            assert!(shape.outline(&draft((1., 1.), (1., 1.)), 64.).is_none());
            assert!(shape.outline(&draft((10., 10.), (40., 40.)), 0.05).is_none());
            let flat = shape.outline(&draft((5., 30.), (100., 30.)), 1.);
            assert_eq!(flat.is_some(), matches!(shape, Line | Arrow));
        }
    }

    #[test]
    fn signed_line_and_arrow_lock_then_release_above_the_page() {
        for shape in [Line, Arrow] {
            for rise in [-6., -5., 5., 6.] {
                let raw = draft((-7800., -4000.), (-7700., -4000. + rise));
                let s = shape.outline_in(&raw, 1., (-7825., -4025.)).unwrap();
                let tip = s.samples.iter().max_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
                assert_eq!(tip.y, if rise.abs() < 6. { -4000. } else { -4000. + rise });
                assert!(tip.x < 0. && valid_stroke(&s));
            }
        }
    }

    #[test]
    fn signed_shapes_stay_under_the_tip() {
        let d = draft((-7800., -28.), (-7700., 60.));
        let line = Line.outline_in(&d, 1., (-7825., -53.)).unwrap();
        assert_eq!((line.samples[0].x, line.samples[0].y), (-7800., -28.));
        let end = line.samples.last().unwrap();
        assert_eq!((end.x, end.y), (-7700., 60.));
        assert!(line.samples.iter().all(|p| (-7800. ..= -7700.).contains(&p.x) && (-28. ..=60.).contains(&p.y)));
    }

    #[test]
    fn edge_drags_respect_full_brush_bounds_and_sample_limit() {
        for shape in CLASSIC {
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

    #[test]
    fn lock_preserves_length_and_sign_on_both_sides_of_all_eight_rays() {
        let a = (502.125, 502.375);
        for shape in [Line, Arrow] {
            for octant in 0..8 {
                let angle = f64::from(octant * 45);
                for delta in [-3.001, -2.999, 0., 2.999, 3.001] {
                    let endpoint = |degrees: f64| {
                        let (s, c) = degrees.to_radians().sin_cos();
                        (a.0 + (200. * c) as f32, a.1 + (200. * s) as f32)
                    };
                    let b = endpoint(angle + delta);
                    let expected = if delta.abs() < 3. { endpoint(angle) } else { b };
                    let stroke = shape.outline(&draft(a, b), 1.).unwrap();
                    let points = &stroke.samples;
                    assert_eq!((points[0].x, points[0].y), a);
                    // The arrow retraces its tip before its second wing.
                    let tip = points.iter().max_by(|p, q| {
                        let distance = |p: &Sample| (p.x - a.0).hypot(p.y - a.1);
                        distance(p).total_cmp(&distance(q))
                    }).unwrap();
                    assert!((tip.x - expected.0).hypot(tip.y - expected.1) < 0.003);
                    assert!(((tip.x - a.0).hypot(tip.y - a.1) - 200.).abs() < 0.003);
                }
            }
        }
    }

    #[test]
    fn lock_uses_raw_tap_threshold_and_limits_diagonal_at_page_edge() {
        for shape in [Line, Arrow] {
            assert!(shape.outline(&draft((20., 20.), (14.01, 20.3)), 1.).is_none());
            let short = shape.outline(&draft((20., 20.), (14., 20.3)), 1.).unwrap();
            assert_eq!(short.samples[2].y, 20.);
            let edge = shape.outline(&draft((101.0625, 20.), (0., 128.)), 1.).unwrap();
            assert!(edge.samples.iter().any(|p| (p.x, p.y) == (1.0625, 120.)));
            assert!(valid_stroke(&edge));
        }
        let near = draft((20., 20.), (120., 22.));
        for shape in [Rectangle, Ellipse, Triangle] {
            let outline = shape.outline(&near, 1.).unwrap();
            assert!(outline.samples.iter().any(|p| p.y == 22.));
        }
    }

    #[test]
    fn shape_geometry_in_every_quadrant_and_at_the_page_limits() {
        let cases = [
            (Line,1), (Dashed,8), (Arrow,1), (DoubleArrow,1), (Elbow,1), (ElbowArrow,1),
            (Rectangle,1), (Rounded,1), (Ellipse,1), (Triangle,1), (RightTriangle,1),
            (Diamond,1), (Parallelogram,1), (Trapezoid,1), (Pentagon,1), (Hexagon,1), (Star,1),
            (Axes,2), (CornerAxes,2), (Axes3D,3), (NumberLine,10), (Grid,10),
            (LeftBrace,1), (RightBrace,1), (LeftBracket,1), (RightBracket,1),
            (Cube,3), (Cylinder,2), (Cone,2), (Sphere,2),
        ];
        for (shape, count) in cases {
            for b in [(20.,20.), (25.99,24.), (19.,14.1)] {
                assert!(shape.strokes(&draft((20.,20.), b), 1., (0.,0.)).is_none());
            }
            for dx in [-100.,100.] {
                for dy in [-60.,60.] {
                    let d = draft((150.,90.), (150.+dx,90.+dy));
                    let ink = shape.strokes(&d, 1., (0.,0.)).unwrap();
                    assert_eq!(ink.len(), count, "{shape:?}");
                    assert_eq!(shape.compound(), count > 1);
                    for s in &ink {
                        assert!(valid_stroke(s));
                        assert_eq!((s.color,s.width_pt,s.highlighter), (d.color,2.,true));
                        assert!(s.samples.iter().all(|p| p.p == 0.5));
                        assert!(s.samples.windows(2).any(|p| p[0] != p[1]));
                    }
                    let points: Vec<_> = ink.iter().flat_map(|s| s.samples.iter())
                        .map(|p| ((p.x - 150.) / dx, (p.y - 90.) / dy)).collect();
                    if !matches!(shape, NumberLine | ElbowArrow | CornerAxes) {
                        for axis in [0,1] {
                            let range = points.iter().map(|&(x,y)| [x,y][axis]);
                            assert_eq!(range.clone().fold(1.,f32::min), 0., "{shape:?}");
                            assert_eq!(range.fold(0.,f32::max), 1., "{shape:?}");
                        }
                    }
                    let first = &ink[0].samples;
                    if matches!(shape, Rectangle | Rounded | Ellipse | Triangle | RightTriangle | Diamond
                        | Parallelogram | Trapezoid | Pentagon | Hexagon | Star | Cube | Cylinder | Sphere)
                    { assert_eq!(first.first(), first.last(), "{shape:?}"); }
                    match shape {
                        Elbow | ElbowArrow => assert!(points.contains(&(1.,0.))),
                        RightTriangle => assert!(points.contains(&(0.,1.))),
                        Rounded => assert!(!points.contains(&(0.,0.))),
                        Diamond => assert!(points.iter().all(|&(x,y)| ((x-0.5).abs()+(y-0.5).abs()-0.5).abs() < 0.001)),
                        Dashed => assert!(ink.windows(2).all(|s| (s[1].samples[0].x - s[0].samples.last().unwrap().x) / dx > 0.03)),
                        NumberLine => assert!(ink[1..].iter().all(|s| {
                            let (a,b) = (s.samples[0], s.samples.last().unwrap());
                            ((a.x-b.x)*dx + (a.y-b.y)*dy).abs() < 0.5
                        })),
                        Grid => assert!(points.iter().all(|&(x,y)| (x*4.).fract()==0. || (y*4.).fract()==0.)),
                        LeftBrace | RightBrace | LeftBracket | RightBracket => {
                            let opens_right = matches!(shape, LeftBrace | LeftBracket);
                            assert_eq!(first[0].x > 150. + dx / 2., opens_right);
                            assert!(first.iter().any(|p| p.y == 90. + dy / 2. && (p.x > 150. + dx / 2.) != opens_right));
                        }
                        _ => {}
                    }
                }
            }
            let big = draft((-7800.,-50.), (4000.,1_000_004.));
            let ink = shape.strokes(&big, 1., (-7825.,-55.)).unwrap();
            assert!(ink.iter().map(|s| s.samples.len()).sum::<usize>() <= crate::demo_view::MAX_DRAFT_SAMPLES);
            for s in ink {
                let r = ink_bounds(&s);
                assert!(valid_stroke(&s) && r.x0 >= -7825. && r.y0 >= -55.
                    && r.x1 <= PAGE_WIDTH_PT as f32 && r.y1 <= DEMO_COORD_PT);
            }
        }
    }

    #[test]
    fn natural_square_and_linear_snaps_release_from_the_raw_drag() {
        for shape in [Rectangle, Rounded, Ellipse, RightTriangle, Diamond, Star, Grid, Cube, Sphere] {
            for dy in [96.,85.] {
                let s = shape.strokes(&draft((120.,120.), (20.,120.+dy)), 1., (0.,0.)).unwrap();
                let area = s.iter().fold(nightink::model::Rect::EMPTY, |r,s| r.union(&ink_bounds(s)));
                assert_eq!((area.w()-area.h()).abs() < 0.01, dy == 96., "{shape:?}");
            }
        }
        for shape in [Dashed, DoubleArrow, NumberLine] {
            for dy in [5.,6.] {
                let s = shape.strokes(&draft((20.,20.), (120.,20.+dy)), 1., (0.,0.)).unwrap();
                let end = s.iter().flat_map(|s| s.samples.iter()).max_by(|a,b| a.x.total_cmp(&b.x)).unwrap();
                assert_eq!(end.y, if dy == 5. { 20. } else { 26. });
            }
        }
    }
}

// Keep disjoint dashes as separate strokes even on curves. Slice by distance,
// not by sample count, preserving all vertices inside each painted interval.
fn dashes(path: Vec<Point>, width: f64) -> Vec<Vec<Point>> {
    let mut at = vec![0.];
    for p in path.windows(2) {
        at.push(at.last().unwrap() + (p[1].0 - p[0].0).hypot(p[1].1 - p[0].1));
    }
    let length = *at.last().unwrap();
    if length <= 3. * width { return vec![path]; }
    let count = (length / (width * 6.).max(14.)).round().clamp(2., 96.) as usize;
    let stride = length / (count as f64 - 0.4);
    let point = |s: f64| {
        let i = at.partition_point(|&d| d <= s);
        if i >= path.len() { return path[path.len() - 1]; }
        let t = (s - at[i-1]) / (at[i] - at[i-1]);
        let (x,y) = path[i-1];
        (x + (path[i].0 - x)*t, y + (path[i].1 - y)*t)
    };
    (0..count).map(|i| {
        let a = i as f64 * stride;
        let b = a + 0.6 * stride;
        let mut dash = vec![point(a)];
        dash.extend_from_slice(&path[at.partition_point(|&d| d <= a)..at.partition_point(|&d| d < b)]);
        dash.push(point(b));
        dash
    }).collect()
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Drawing {
    pub kind: Shape,
    pub form: ShapeForm,
    pub width_pt: f32,
    color: [u8; 3],
    highlighter: bool,
}

type Pt = (f32, f32);
#[derive(Clone, Copy, Debug, PartialEq)]
enum Grip { Corner(bool, bool), Bend, Axis(bool, bool) }
#[derive(Clone, Copy, Debug)]
pub(crate) struct Handle { pub at: Pt, grip: Grip }
impl Handle {
    pub fn diamond(self) -> bool { self.grip == Grip::Bend }
}

impl Drawing {
    pub fn from_ink(mut form: ShapeForm, ink: &Stroke) -> Option<Self> {
        use Shape::*;
        let kind = [Line, Dashed, Arrow, DoubleArrow, Elbow, ElbowArrow, Rectangle, Rounded,
            Ellipse, Triangle, RightTriangle, Diamond, Parallelogram, Trapezoid, Pentagon,
            Hexagon, Star, Axes, CornerAxes, Axes3D, NumberLine, Grid, LeftBrace, RightBrace,
            LeftBracket, RightBracket, Cube, Cylinder, Cone, Sphere]
            .into_iter().find(|&s| s as u8 == form.kind)?;
        // Unlike a triangle, these have a fixed orientation regardless of drag direction.
        if matches!(kind, Axes | Axes3D | CornerAxes | LeftBrace | RightBrace | LeftBracket | RightBracket | Cube | Rounded) {
            let b = nightink::model::Rect::new(form.start, form.end);
            form.start = (b.x0, b.y0);
            form.end = (b.x1, b.y1);
        }
        if form.start == form.end { return None; }
        Some(Self { kind, form, width_pt: ink.width_pt, color: ink.color, highlighter: ink.highlighter })
    }

    pub fn set_kind(&mut self, kind: Shape) {
        use Shape::*;
        self.kind = kind;
        self.form.kind = kind as u8;
        self.form.control = kind.control();
        if matches!(kind, Line | Dashed) { self.form.dashed = kind == Dashed; }
        // Give a flat number line or arrow a visible second dimension on conversion.
        if !matches!(kind, Line | Dashed | Arrow | DoubleArrow | NumberLine) {
            let a = self.form.start;
            let b = &mut self.form.end;
            if b.0 == a.0 { b.0 += 0.4 * (b.1-a.1).abs(); }
            if b.1 == a.1 { b.1 += 0.4 * (b.0-a.0).abs(); }
        }
    }

    pub fn step_width(&mut self, wider: bool) {
        // Fine steps for pens; larger, still reversible steps for markers.
        let mm = self.width_pt * 25.4 / 72.;
        let delta = if mm < 1. || !wider && mm <= 1. { 0.05 } else if mm < 5. || !wider && mm <= 5. { 0.25 } else { 1. };
        let next = if wider { mm + delta } else { mm - delta };
        self.width_pt = crate::ink::mm_to_pt(next.clamp(nightink::demo_presets::MIN_WIDTH_MM, nightink::demo_presets::MAX_WIDTH_MM));
    }

    pub fn toggle_dash(&mut self) {
        self.form.dashed = !self.form.dashed;
        if matches!(self.kind, Shape::Line | Shape::Dashed) {
            self.set_kind(if self.form.dashed { Shape::Dashed } else { Shape::Line });
        }
    }

    pub fn fit(&mut self, min: Point, max_x: f64) {
        let r = self.width_pt * 0.5 + 0.0625;
        for p in [&mut self.form.start, &mut self.form.end] {
            p.0 = p.0.clamp(min.0 as f32 + r, max_x as f32 - r);
            p.1 = p.1.clamp(min.1 as f32 + r, DEMO_COORD_PT - r);
        }
    }

    pub fn render(self, min: Point, max_x: f64) -> Vec<Stroke> {
        let pt = |p: Pt| (p.0 as f64, p.1 as f64);
        let width = f64::from(self.width_pt);
        let r = width * 0.5 + 0.0625;
        let f = self.form;
        if f.start == f.end { return vec![]; }
        let mut paths = self.kind.paths(pt(f.start), pt(f.end), width, pt(f.control));
        if f.dashed && self.kind != Shape::Dashed {
            paths = paths.into_iter().flat_map(|p| dashes(p, width)).collect();
        }
        paths.into_iter().map(|path| {
            let samples = path.into_iter().map(|(x,y)| {
                let mut p = Sample { x: x.clamp(min.0 + r, max_x - r) as f32,
                    y: y.clamp(min.1 + r, f64::from(DEMO_COORD_PT) - r) as f32, p: 0.5 };
                quantize(&mut p);
                p
            }).collect();
            Stroke { samples, width_pt: self.width_pt, color: self.color, highlighter: self.highlighter }
        }).collect()
    }

    pub fn handles(self, dip: f32) -> Vec<Handle> {
        use Shape::*;
        use Grip::*;
        let ShapeForm { start: a, end: b, control: (u,v), .. } = self.form;
        let (w,h) = (b.0-a.0,b.1-a.1);
        let (x,y) = (a.0 + w*u, a.1 + h*v);
        let mut handles = Vec::new();
        let mut add = |at, grip| handles.push(Handle { at, grip });
        let small = w.abs().max(h.abs()) < 60.*dip;
        let brace = matches!(self.kind, LeftBrace | RightBrace | LeftBracket | RightBracket);
        if small {
            let d = 8.*dip / w.hypot(h).max(0.001);
            add((a.0-d*w,a.1-d*h), Corner(false,false));
            add((b.0+d*w,b.1+d*h), Corner(true,true));
        } else if brace {
            let left = matches!(self.kind, LeftBrace | LeftBracket);
            let end = if left { b.0 } else { a.0 };
            add((end, a.1), Corner(left,false));
            add((end, b.1), Corner(left,true));
            if matches!(self.kind, LeftBrace | RightBrace) { add((if left { a.0 } else { b.0 }, y), Bend); }
        } else if self.kind == CornerAxes {
            add(a, Corner(false,false));
            add(b, Corner(true,true));
            add((a.0,b.1), Bend);
        } else if matches!(self.kind, Axes | Axes3D) {
            add((b.0,y), Axis(true,true));
            add((x,a.1), Axis(false,false));
            if self.kind == Axes {
                add((a.0,y), Axis(true,false));
                add((x,b.1), Axis(false,true));
            } else { add((a.0,b.1), Corner(false,true)); }
            add((x,y), Bend);
        } else {
            add(a, Corner(false,false));
            add(b, Corner(true,true));
            match self.kind {
                Line | Dashed | Arrow | DoubleArrow | NumberLine => {}
                Elbow | ElbowArrow => add((x,y), Bend),
                _ => {
                    add((b.0,a.1), Corner(true,false));
                    add((a.0,b.1), Corner(false,true));
                    match self.kind {
                        Rounded => add((a.0 + u*w.min(h),a.1), Bend),
                        Triangle | Trapezoid | Parallelogram => add((x,a.1), Bend),
                        Cube => add((a.0+(1.-u)*w,a.1+u*h), Bend),
                        _ => {}
                    }
                }
            }
        }
        handles
    }

    // Return Some(unchanged) on a handle tap, reserving None for ordinary movement or lasso.
    pub fn drag(mut self, down: Pt, up: Pt, dip: f32, min: Point, max_x: f64) -> Option<Self> {
        use Shape::*;
        let a = self.form.start;
        let b = self.form.end;
        let (w,h) = (b.0-a.0,b.1-a.1);
        let distance = |p: Pt| (p.0-down.0).hypot(p.1-down.1);
        if w.abs().max(h.abs()) < 60.*dip && distance(((a.0+b.0)*0.5, (a.1+b.1)*0.5)) < 8.*dip { return None; }
        let handle = self.handles(dip).into_iter().min_by(|a,b| distance(a.at).total_cmp(&distance(b.at)))?;
        if distance(handle.at) > 22.*dip { return None; }
        if distance(up) < 2.*dip { return Some(self); }
        let (dx,dy) = (up.0-down.0,up.1-down.1);
        let (x,y) = (handle.at.0+dx, handle.at.1+dy);
        let old = self;
        let f = &mut self.form;
        let frac = |p: f32, a: f32, w: f32| if w == 0. { 0.5 } else { ((p-a)/w).clamp(0.05,0.95) };
        let linear = matches!(self.kind, Line | Dashed | Arrow | DoubleArrow | NumberLine);
        match handle.grip {
            Grip::Corner(right,bottom) => {
                if right { f.end.0 += dx; } else { f.start.0 += dx; }
                if bottom { f.end.1 += dy; } else { f.start.1 += dy; }
                if linear {
                    let (p,q) = if right { (&mut f.end,a) } else { (&mut f.start,b) };
                    let (dx,dy) = (p.0-q.0,p.1-q.1);
                    let angle = dy.atan2(dx).to_degrees();
                    let snap = (angle/15.).round()*15.;
                    if (snap-angle).abs() <= 2. {
                        let (s,c) = snap.to_radians().sin_cos();
                        *p = (q.0+c*dx.hypot(dy), q.1+s*dx.hypot(dy));
                    }
                }
            }
            Grip::Axis(horizontal,far) => {
                let p = if far { &mut f.end } else { &mut f.start };
                if horizontal { p.0 = x; } else { p.1 = y; }
                // The origin stays fixed when extending one of the axes.
                let (u,v) = f.control;
                f.control = (frac(a.0+u*w,f.start.0,f.end.0-f.start.0), frac(a.1+v*h,f.start.1,f.end.1-f.start.1));
            }
            Grip::Bend => match self.kind {
                LeftBrace | RightBrace => {
                    if self.kind == LeftBrace { f.start.0 = x; } else { f.end.0 = x; }
                    f.control.1 = frac(y,a.1,h);
                }
                CornerAxes => { f.start.0 = x; f.end.1 = y; }
                Cube => f.control.0 = ((w*(b.0-x) + h*(y-a.1))/(w*w+h*h)).clamp(0.05,0.8),
                Rounded => f.control.0 = frac(x,a.0,w.min(h)).min(0.5),
                Triangle | Trapezoid | Parallelogram => {
                    f.control.0 = frac(x,a.0,w).min(if self.kind == Trapezoid { 0.47 } else { 0.95 });
                }
                _ => f.control = (frac(x,a.0,w), frac(y,a.1,h)),
            }
        }
        self.fit(min, max_x);
        let (w,h) = (self.form.end.0-self.form.start.0,self.form.end.1-self.form.start.1);
        if w.hypot(h) < 2.*dip || (!linear && (w.abs().min(h.abs()) < dip
            || w.signum() != (b.0-a.0).signum() || h.signum() != (b.1-a.1).signum())) { return Some(old); }
        Some(self)
    }
}

#[cfg(test)]
mod adjustment_tests {
    use super::*;
    use Shape::*;

    fn shape(kind: Shape, a: Pt, b: Pt) -> Drawing {
        let s = Stroke { color: [3,5,7], highlighter: true, width_pt: 2.,
            samples: [a,b].into_iter().map(|(x,y)| Sample { x,y,p: 0.5 }).collect() };
        kind.prepare(&s, 1., (-700.,-700.), PAGE_WIDTH_PT).unwrap()
    }

    #[test]
    fn editable_shape_handles_follow_each_construction_and_respect_small_shapes() {
        for (kind, ends, bend) in [
            (Line,2,false), (Arrow,2,false), (DoubleArrow,2,false), (Dashed,2,false),
            (Elbow,2,true), (ElbowArrow,2,true), (Rectangle,4,false), (Rounded,4,true),
            (Ellipse,4,false), (Triangle,4,true), (RightTriangle,4,false), (Diamond,4,false),
            (Parallelogram,4,true), (Trapezoid,4,true), (Pentagon,4,false), (Hexagon,4,false),
            (Star,4,false), (Axes,4,true), (CornerAxes,2,true), (Axes3D,3,true), (NumberLine,2,false),
            (Grid,4,false), (LeftBrace,2,true), (RightBrace,2,true), (LeftBracket,2,false),
            (RightBracket,2,false), (Cube,4,true), (Cylinder,4,false), (Cone,4,false), (Sphere,4,false),
        ] {
            let d = shape(kind, (-250.,-80.),(-45.,55.));
            let handles = d.handles(1.);
            assert_eq!(handles.iter().filter(|h| !h.diamond()).count(),ends);
            assert_eq!(handles.iter().filter(|h| h.diamond()).count(),usize::from(bend));
            let small = d.handles(4.);
            assert_eq!(small.len(),2);
            assert!(small.iter().all(|h| !h.diamond()));
            let min = (-700.,-700.);
            for handle in handles {
                let a = handle.at;
                let b = (a.0 + 8., a.1 + 16.);
                assert_eq!(d.drag(a,a,1.,min,PAGE_WIDTH_PT),Some(d));
                let changed = d.drag(a,b,1.,min,PAGE_WIDTH_PT).unwrap();
                assert_ne!(d.render(min,PAGE_WIDTH_PT),changed.render(min,PAGE_WIDTH_PT),"{kind:?} {handle:?}");
            }
            let mut styled = d;
            styled.toggle_dash();
            styled.step_width(true);
            assert!(styled.width_pt > d.width_pt && styled.form.dashed != d.form.dashed);
            let ink = styled.render(min,PAGE_WIDTH_PT);
            assert!(ink.iter().all(|s| crate::demo_lifecycle::valid_stroke(s) && s.highlighter && s.color == [3,5,7]));
            assert!(ink.iter().map(|s| s.samples.len()).sum::<usize>() <= crate::demo_view::MAX_DRAFT_SAMPLES);
            assert_eq!(Drawing::from_ink(styled.form,&ink[0]),Some(styled));
        }
    }

    #[test]
    fn editable_shape_keeps_opposite_corner_and_snaps_line_ends_without_moving_tail() {
        let min = (0.,0.);
        let d = shape(Rectangle, (20.,20.), (240.,160.));
        let next = d.drag((240.,20.), (250.,65.),1.,min,PAGE_WIDTH_PT).unwrap();
        assert_eq!((next.form.start,next.form.end), ((20.,65.),(250.,160.)));
        let mut d = shape(Arrow, (20.,20.), (220.,20.));
        d.set_kind(DoubleArrow);
        for angle in [14.,16.,18.,29.,31.,44.,46.] {
            let (s,c) = f32::to_radians(angle).sin_cos();
            let next = d.drag((220.,20.), (20.+c*200.,20.+s*200.),1.,min,PAGE_WIDTH_PT).unwrap();
            assert_eq!(next.form.start,(20.,20.));
            let angle_now = (next.form.end.1-20.).atan2(next.form.end.0-20.).to_degrees();
            let expected = if angle == 18. { 18. } else { (angle/15.).round()*15. };
            assert!((angle_now-expected).abs() < 0.01);
        }
        assert_eq!(d.drag((120.,20.),(140.,30.),1.,min,PAGE_WIDTH_PT),None);
        let tiny = shape(Arrow,(20.,20.),(32.,20.));
        assert_eq!(tiny.handles(1.)[0].at,(12.,20.));
        assert!(tiny.drag((26.,20.),(46.,40.),1.,min,PAGE_WIDTH_PT).is_none());
    }
}
