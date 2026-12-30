//! Explicit shape tool. The outline itself is the ordinary ink we preview and submit;
//! no shape metadata, recognition, or second edit for the tip of an arrow.
use crate::demo_lifecycle::DEMO_COORD_PT;
use crate::demo_view::PAGE_WIDTH_PT;
use crate::ink::{Sample, Stroke};
use nightink::model::quantize;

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

    pub(crate) fn strokes(self, draft: &Stroke, dip_per_pt: f64, min: Point) -> Option<Vec<Stroke>> {
        // Both writing directions use these same page coordinates. Allow for the
        // brush radius and rounding on the stored grid, even at the bottom of a page.
        let inset = f64::from(draft.width_pt) * 0.5 + 0.0625;
        let x = |v: f64| v.clamp(min.0 + inset, PAGE_WIDTH_PT - inset);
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
        let paths = self.paths(start, end, draft.width_pt.into());
        debug_assert_eq!(self.compound(), paths.len() > 1);
        let mut strokes = Vec::with_capacity(paths.len());
        for path in paths {
            let samples = path.into_iter().map(|(u, v)| {
                let mut p = Sample { x: x(u) as f32, y: y(v) as f32, p: 0.5 };
                quantize(&mut p);
                p
            }).collect();
            strokes.push(Stroke { samples, color: draft.color, width_pt: draft.width_pt, highlighter: draft.highlighter });
        }
        Some(strokes)
    }

    fn paths(self, start: Point, end: Point, width: f64) -> Vec<Vec<Point>> {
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
                let corner = (end.0, start.1);
                let mut points = path(&[start, corner, end]);
                if self == ElbowArrow { arrow_head(&mut points, corner, end, width); }
                points
            }
            Rectangle => polygon(&[(0.,0.), (1.,0.), (1.,1.), (0.,1.)]),
            Rounded => {
                let (w, h) = (dx.abs(), dy.abs());
                let r = 0.2 * w.min(h);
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
            Triangle => polygon(&[(0.5,0.), (0.,1.), (1.,1.)]),
            RightTriangle => polygon(&[(0.,0.), (0.,1.), (1.,1.)]),
            Diamond => polygon(&[(0.5,0.), (1.,0.5), (0.5,1.), (0.,0.5)]),
            Parallelogram => polygon(&[(0.24,0.), (1.,0.), (0.76,1.), (0.,1.)]),
            Trapezoid => polygon(&[(0.22,0.), (0.78,0.), (1.,1.), (0.,1.)]),
            Pentagon => polygon(&[(0.5,0.), (1.,0.382), (0.809,1.), (0.191,1.), (0.,0.382)]),
            Hexagon => polygon(&[(0.25,0.), (0.75,0.), (1.,0.5), (0.75,1.), (0.25,1.), (0.,0.5)]),
            Star => polygon(&[(0.5,0.), (0.618,0.382), (1.,0.382), (0.691,0.618), (0.809,1.),
                (0.5,0.764), (0.191,1.), (0.309,0.618), (0.,0.382), (0.382,0.382)]),
            Axes => return vec![
                arrow(box_at(0.,0.5), box_at(1.,0.5), width, false),
                arrow(box_at(0.5,1.), box_at(0.5,0.), width, false),
            ],
            CornerAxes => return vec![
                arrow(box_at(0.,1.), box_at(1.,1.), width, false),
                arrow(box_at(0.,1.), box_at(0.,0.), width, false),
            ],
            Axes3D => {
                let origin = box_at(0.36,0.64);
                return [(1.,0.64), (0.36,0.), (0.,1.)].map(|(u,v)| arrow(origin, box_at(u,v), width, false)).into();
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
                for (x,y,rx,ry,q) in [(1.,0.125,-0.5,0.125,3), (0.,0.375,0.5,0.125,0),
                    (0.,0.625,0.5,0.125,3), (1.,0.875,-0.5,0.125,0)]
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
                    path(&[p(0.,0.26), p(0.74,0.26), p(0.74,1.), p(0.,1.), p(0.,0.26)]),
                    path(&[p(0.,0.26), p(0.26,0.), p(1.,0.), p(1.,0.74), p(0.74,1.)]),
                    path(&[p(0.74,0.26), p(1.,0.)]),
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
