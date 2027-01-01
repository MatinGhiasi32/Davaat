//! Opaque top-down BGRX patches at final resolution, only for the tool band.
//! All design coordinates below are DIPs. Fractional coverage spans one physical pixel.
use super::band::{Art, Icon, Tool};
use super::painter::{Rgb, CHROME, DANGER, OFF, PRESS, RAISED, RIM, SOFT, TEXT};
use super::{Metrics, Shape};
use nightink::defaults::PAGE;
use nightink::model::PenKind;

pub(super) fn luminance(c: Rgb) -> f32 {
    let [r, g, b] = c.map(|v| {
        let x = f32::from(v) / 255.;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
}

pub(super) fn dim(color: Rgb) -> bool {
    low_contrast(color, PAGE)
}

pub(super) fn low_contrast(color: Rgb, paper: Rgb) -> bool {
    let (a, b) = (luminance(color), luminance(paper));
    a.max(b) < 2. * a.min(b)
}

pub(super) fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    if t <= 0. {
        return a;
    }
    if t >= 1. {
        return b;
    }
    std::array::from_fn(|i| (f32::from(a[i]) * (1. - t) + f32::from(b[i]) * t + 0.5) as u8)
}

// Signed distances are positive inside. Measure perpendicular to the curve so
// the line stays the same weight through the shoulder and around the point.
fn normal_distance(delta: f32, slope: f32) -> f32 {
    delta / (1. + slope * slope).sqrt()
}

// Distance inside two edges meeting at a rounded corner.
pub(super) fn corner(side: f32, bottom: f32, radius: f32) -> f32 {
    if side >= radius || bottom >= radius {
        side.min(bottom)
    } else {
        radius - (radius - side).hypot(radius - bottom)
    }
}

#[rustfmt::skip]
fn eraser_mark(point: Point, whole: bool) -> f32 {
    if whole {
        path_distance(point, &[(-6.5,1.1),(-5.2,-0.8),(-3.6,-1.8),(-2.,-1.3),(0.,0.3),
            (2.,1.6),(3.6,1.7),(5.2,0.5),(6.5,-1.2)])
    } else {
        let left = path_distance(point, &[(-6.8,1.1),(-5.4,-0.8),(-3.7,-1.8),(-2.2,-1.4)]);
        let right = path_distance(point, &[(2.2,1.7),(3.7,1.7),(5.4,0.6),(6.8,-1.2)]);
        left.min(right)
    }
}

type Point = (f32, f32);

// The command drawings use a 24-unit square. Curves are short polylines with
// round joins; Redo mirrors Undo. Stroke width stays 1.6 DIP after scaling.
#[rustfmt::skip]
fn icon(mark: Icon) -> &'static [&'static [Point]] {
    match mark {
        Icon::Undo | Icon::Redo => &[
            &[(9.,5.),(4.5,9.5),(9.,14.)],
            &[(4.5,9.5),(14.2,9.5),(16.4,9.9),(18.,11.),(19.1,12.5),(19.5,14.5),(19.1,16.5),(18.,18.),(16.4,19.1),(14.2,19.5),(10.,19.5)]],
        Icon::Picture => &[
            &[(4.,4.),(20.,4.),(22.,6.),(22.,18.),(20.,20.),(4.,20.),(2.,18.),(2.,6.),(4.,4.)],
            &[(2.,17.),(8.,11.),(14.,17.)], &[(12.,15.),(17.,10.),(22.,15.)],
            &[(14.,8.),(14.5,8.5),(14.,9.),(13.5,8.5),(14.,8.)]],
        Icon::Camera => &[
            &[(4.,7.),(7.,7.),(9.,4.),(15.,4.),(17.,7.),(20.,7.),(22.,9.),(22.,18.),(20.,20.),(4.,20.),(2.,18.),(2.,9.),(4.,7.)],
            &[(12.,9.),(15.,10.),(16.,13.),(15.,16.),(12.,17.),(9.,16.),(8.,13.),(9.,10.),(12.,9.)]],
        Icon::TextBox => &[
            &[(3.,4.),(21.,4.),(21.,20.),(3.,20.),(3.,4.)],
            &[(8.,8.5),(16.,8.5)], &[(12.,8.5),(12.,16.)]],
        Icon::AddPhoto => &[
            &[(12.,4.),(4.,4.),(2.,6.),(2.,18.),(4.,20.),(20.,20.),(22.,18.),(22.,13.)],
            &[(2.,17.),(8.,11.),(14.,17.)], &[(12.,15.),(15.,12.),(20.,17.)],
            &[(18.,2.),(18.,10.)], &[(14.,6.),(22.,6.)]],
        Icon::PageCuts => &[
            &[(4.,10.),(4.,2.),(15.,2.),(20.,7.),(20.,10.),(4.,10.)],
            &[(15.,2.),(15.,7.),(20.,7.)], &[(4.,14.),(20.,14.),(20.,22.),(4.,22.),(4.,14.)]],
        Icon::Ruler => &[
            &[(2.,16.),(16.,2.),(22.,8.),(8.,22.),(2.,16.)],
            &[(5.,13.),(7.,15.)], &[(8.,10.),(11.,13.)], &[(11.,7.),(13.,9.)], &[(14.,4.),(17.,7.)]],
        Icon::Paper => &[
            &[(6.5,3.5),(17.5,3.5),(19.,5.),(19.,19.),(17.5,20.5),(6.5,20.5),(5.,19.),(5.,5.),(6.5,3.5)],
            &[(8.,8.5),(16.,8.5)],&[(8.,12.),(16.,12.)],&[(8.,15.5),(16.,15.5)]],
        Icon::Paste => &[
            &[(8.5,5.),(6.5,5.),(5.,6.5),(5.,19.),(6.5,20.5),(17.5,20.5),(19.,19.),(19.,6.5),(17.5,5.),(15.5,5.)],
            &[(9.5,3.5),(14.5,3.5),(15.5,4.5),(15.5,6.),(14.5,7.),(9.5,7.),(8.5,6.),(8.5,4.5),(9.5,3.5)]],
        Icon::Delete => &[
            &[(4.5,6.5),(19.5,6.5)],&[(9.,6.3),(9.,4.8),(10.3,3.5),(13.7,3.5),(15.,4.8),(15.,6.3)],
            &[(6.3,6.5),(7.1,19.),(8.6,20.5),(15.4,20.5),(16.9,19.),(17.7,6.5)],&[(10.2,10.5),(10.2,16.5)],&[(13.8,10.5),(13.8,16.5)]],
        Icon::Hide => &[
            &[(14.,4.5),(19.5,4.5),(19.5,10.)],&[(19.5,4.5),(13.5,10.5)],&[(10.,19.5),(4.5,19.5),(4.5,14.)],&[(4.5,19.5),(10.5,13.5)]],
        Icon::Show => &[
            &[(19.5,10.),(14.,10.),(14.,4.5)],&[(14.,10.),(20.,4.)],&[(4.5,14.),(10.,14.),(10.,19.5)],&[(10.,14.),(4.,20.)]],
    }
}

fn distance((x, y): Point, (a, b): Point, (c, d): Point) -> f32 {
    let (x, y, u, v) = (x - a, y - b, c - a, d - b);
    let t = ((x * u + y * v) / (u * u + v * v)).clamp(0., 1.);
    (x - t * u).hypot(y - t * v)
}
pub(super) fn path_distance(p: Point, path: &[Point]) -> f32 {
    path.windows(2).map(|pair| distance(p, pair[0], pair[1])).fold(f32::INFINITY, f32::min)
}

fn room(x: f32, y: f32) -> f32 {
    let p = (x.abs(), y.abs());
    distance(p, (0., 8.), (9., 8.))
        .min(distance(p, (0., 0.), (0., 4.5)))
        .min(distance(p, (0., 4.5), (2.8, 1.7)))
}

fn lasso(x: f32, y: f32, rectangle: bool) -> f32 {
    if rectangle {
        let dashes = [
            [(-10., -8.), (-6., -8.)],
            [(-3., -8.), (1., -8.)],
            [(4., -8.), (8., -8.)],
            [(10., -6.), (10., -2.)],
            [(10., 1.), (10., 5.)],
        ];
        return dashes
            .iter()
            .map(|&[a, b]| distance((x, y), a, b).min(distance((-x, -y), a, b)))
            .fold(f32::INFINITY, f32::min);
    }
    // Left half and centre of nine equal dashes on the oval (radii 10.6 and 7.8).
    let dashes = [
        [(-1.6, 6.3), (-3.6, 5.9), (-5.5, 5.3)],
        [(-7.9, 3.8), (-9.2, 2.5), (-10., 1.1)],
        [(-10.6, -1.2), (-10.4, -2.8), (-9.9, -4.3)],
        [(-8.3, -6.3), (-6.8, -7.4), (-5.1, -8.3)],
        [(-2.1, -9.), (0., -9.2), (2.1, -9.)],
    ];
    let knot = (x.hypot(y - 8.6) - 2.).abs();
    dashes.iter().map(|path| path_distance((-x.abs(), y), path)).fold(knot, f32::min)
}

#[rustfmt::skip]
const WAVE: &[Point] = &[(-24.,3.),(-22.,-0.5),(-20.,-3.4),(-17.,-6.2),(-14.,-7.5),(-12.,-7.5),
    (-10.,-6.8),(-8.,-5.),(-6.,-1.6),(-5.3,1.),(-4.,3.),(-2.,4.),(0.,3.3),(2.,1.6),(5.,-2.),
    (8.,-4.8),(10.,-5.3),(12.,-4.),(15.,-0.7),(17.,0.6),(19.,0.7),(21.,0.),(24.,-3.)];
#[rustfmt::skip]
const BOW: &[Point] = &[(-24.,2.),(-20.,0.4),(-16.,-0.6),(-12.,-0.9),(-8.,-0.8),(-4.,-0.3),(0.,0.4),
    (4.,0.8),(8.,1.2),(12.,1.4),(16.,1.1),(20.,0.),(24.,-2.)];

fn rect_edge(x: f32, y: f32, w: f32, h: f32) -> f32 {
    let (a, b) = (x.abs() - w, y.abs() - h);
    if a > 0. && b > 0. { a.hypot(b) } else { a.max(b).abs() }
}

// Distances in a 22-DIP square, shared by the picker, tool band and pen
// sample. Simplify the dashes and graph ticks so they stay distinct at 1x.
#[rustfmt::skip]
fn shape_mark(shape: Option<Shape>, x: f32, y: f32) -> f32 {
    use Shape::*;
    let Some(shape) = shape else {
        return rect_edge(x + 5., y + 4., 5., 5.).min(((x - 6.).hypot(y - 5.5) - 5.).abs());
    };
    let p = (x, y);
    let line = |a,b| distance(p,a,b);
    let path = |v: &[Point]| path_distance(p,v);
    let oval = |x: f32, y: f32, w: f32, h: f32| {
        let (a,b) = (x / w, y / h);
        let r = a.hypot(b);
        if r < 0.1 { h } else { (r - 1.).abs() * r / (a / w).hypot(b / h) }
    };
    let axis = |x: f32, y: f32, start| {
        let pt = (x,y);
        distance(pt,(start,0.),(10.,0.)).min(path_distance(pt,&[(6.5,-3.),(10.,0.),(6.5,3.)]))
    };
    match shape {
        Line => line((-8.,8.),(8.,-8.)),
        Dashed => line((-9.,9.),(-5.,5.)).min(line((-2.,2.),(2.,-2.))).min(line((5.,-5.),(9.,-9.))),
        Arrow | DoubleArrow => {
            let head = |p| path_distance(p,&[(0.,-8.),(8.,-8.),(8.,0.)]);
            let d = line((-8.,8.),(8.,-8.)).min(head(p));
            if shape == DoubleArrow { d.min(head((-x,-y))) } else { d }
        }
        Elbow | ElbowArrow => {
            let d = path(&[(-9.,-8.),(6.,-8.),(6.,8.)]);
            if shape == ElbowArrow { d.min(path(&[(2.,4.),(6.,8.),(10.,4.)])) } else { d }
        }
        Rectangle => rect_edge(x, y, 10., 7.5),
        Rounded => corner(10. - x.abs(), 7.5 - y.abs(), 4.).abs(),
        Ellipse => oval(x,y,10.,7.5),
        Triangle => path_distance((x.abs(), y), &[(0.,-8.5),(9.5,7.5),(0.,7.5)]),
        RightTriangle => path(&[(-9.,-8.),(-9.,8.),(9.,8.),(-9.,-8.)]),
        Diamond => distance((x.abs(),y.abs()),(0.,9.5),(9.5,0.)),
        Parallelogram => path(&[(-5.,-7.),(10.,-7.),(5.,7.),(-10.,7.),(-5.,-7.)]),
        Trapezoid => path_distance((x.abs(),y), &[(0.,-7.),(5.,-7.),(10.,7.),(0.,7.)]),
        Pentagon => path_distance((x.abs(),y), &[(0.,-10.),(9.5,-3.),(6.,8.),(0.,8.)]),
        Hexagon => path_distance((x.abs(),y.abs()), &[(0.,8.),(5.,8.),(10.,0.)]),
        Star => path_distance((x.abs(),y), &[(0.,-10.),(3.,-3.5),(10.,-3.),(4.5,1.5),(6.5,9.),(0.,5.)]),
        Axes => axis(x,y,-10.).min(axis(-y,x,-10.)),
        CornerAxes => axis(x,y-7.,-7.).min(axis(-y,x+7.,-7.)),
        Axes3D => axis(x,y-2.,-2.).min(axis(-y,x+2.,-2.))
            .min(path(&[(-2.,2.),(-9.,9.),(-4.,9.)])).min(line((-9.,9.),(-9.,4.))),
        NumberLine => axis(x.abs(),y,0.).min(distance((x.abs(),y),(3.,-3.),(3.,3.)))
            .min(line((0.,-4.),(0.,4.))),
        Grid => {
            let grid = |x: f32, y| distance((x.abs(),y),(4.5,-9.),(4.5,9.)).min(distance((x,y),(0.,-9.),(0.,9.)));
            rect_edge(x,y,9.,9.).min(grid(x,y)).min(grid(y,x))
        }
        LeftBrace | RightBrace => {
            let u = if shape == LeftBrace { x } else { -x };
            path_distance((u,y.abs()), &[(-5.,0.),(-2.,0.8),(-0.5,2.),(0.,4.),(0.,7.),(1.,9.),(3.,10.),(5.,10.)])
        }
        LeftBracket | RightBracket => {
            let u = if shape == LeftBracket { x } else { -x };
            path_distance((u,y.abs()), &[(-4.,0.),(-4.,10.),(4.,10.)])
        }
        Cube => rect_edge(x + 2.5,y - 2.5,6.5,6.5)
            .min(path(&[(-9.,-4.),(-4.,-9.),(9.,-9.),(9.,4.),(4.,9.)])).min(line((4.,-4.),(9.,-9.))),
        Cylinder => oval(x,y+6.,8.,3.).min(distance((x.abs(),y),(8.,-6.),(8.,6.)))
            .min(oval(x,(y-6.).max(0.),8.,3.) + (6.-y).max(0.)),
        Cone => oval(x,y-6.,9.,3.).min(distance((x.abs(),y),(0.,-10.),(9.,6.))),
        Sphere => (x.hypot(y) - 9.5).abs().min(oval(x,y,9.5,3.)),
    }
}

#[test]
fn shape_marks_are_distinct_at_one_pixel_per_dip() {
    let mut marks = std::collections::BTreeSet::new();
    for &(_, group) in &super::shape_picker::GROUPS {
        for &shape in group {
            let mut glyph = Vec::new();
            for y in -12..12 {
                for x in -12..12 {
                    let d = shape_mark(Some(shape), x as f32 + 0.5, y as f32 + 0.5);
                    assert!(d.is_finite() && d >= 0.);
                    glyph.push(d < 0.8);
                }
            }
            assert!(glyph.iter().filter(|&&b| b).count() >= 16, "empty mark for {shape:?}");
            assert!(marks.insert(glyph), "duplicate mark for {shape:?}");
        }
    }
}

fn slot_pixel(tool: &Tool, paper: Rgb, x: f32, y: f32, s: f32, color: Rgb, rim: bool) -> Rgb {
    let d = (x.abs() - 34.).max(0.).hypot(((y - 34.).abs() - 18.).max(0.));
    let bg = mix(CHROME, RAISED, (8. - d) * s + 0.5);
    // Only the sample sits on paper. Keep the caption on its dark button.
    let bg = if matches!(tool, Tool::Pen(_) | Tool::Shape(..) | Tool::Laser(_)) {
        let d = corner(36. - x.abs(), 12. - (y - 27.).abs(), 5.);
        mix(bg, paper, d * s + 0.5)
    } else { bg };
    if x.abs() > 33. || !(16. ..40.).contains(&y) {
        return bg;
    }
    match tool {
        Tool::Laser(style) => {
            let d = f32::from(style.width) * 0.5 - (y - 27.).abs();
            let bg = if low_contrast(style.color, paper) { mix(bg, RIM, (d + 1.) * s + 0.5) } else { bg };
            mix(bg, style.color, d * s + 0.5)
        }
        Tool::Eraser(whole) => {
            let end = if *whole { 26. - x.abs() } else { (26. - x.abs()).min(x.abs() - 9.) };
            mix(bg, if *whole { OFF } else { SOFT }, (1.2 - (y - 28.).abs()).min(end) * s + 0.5)
        }
        Tool::Room => mix(bg, TEXT, (0.8 - room(x, y - 27.)) * s + 0.5),
        Tool::Lasso(rect) => mix(bg, SOFT, (0.8 - lasso(x / 0.85, (y - 27.) / 0.85, *rect)) * 0.85 * s + 0.5),
        Tool::Shape(shape, p) => {
            let width = (p.width_mm * 96. / 25.4).clamp(1.2, 4.);
            let d = width / 2. - shape_mark(*shape, x / 1.3, (y - 28.) / 1.2) * 1.2;
            let bg = if rim { mix(bg, RIM, (d + 1.) * s + 0.5) } else { bg };
            mix(bg, color, d * s + 0.5)
        }
        Tool::Pen(p) => {
            let width = (p.width_mm * 96. / 25.4).min(14.);
            let d = width / 2. - path_distance((x, y - 28.), if width > 5. { BOW } else { WAVE });
            let bg = if rim || color == bg { mix(bg, RIM, (d + 1.) * s + 0.5) } else { bg };
            mix(bg, color, d * s + 0.5)
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Picture {
    pub art: Art,
    pub metrics: Metrics,
    pub w: i32,
    pub h: i32,
    pub selected: bool,
    pub disabled: bool,
    pub captions: bool,
}
impl Picture {
    pub fn render(&self) -> Result<Vec<u8>, ()> {
        self.render_mask(None)
    }

    pub(super) fn tip(&self, level: f32) -> i32 {
        let (rest, travel) = if self.h == self.metrics.px(44) { (32., 8.) } else { (48., 14.) };
        ((rest + travel * level) * self.metrics.dpi() as f32 / 96.).round() as i32
    }

    // A moving item captures both layers at the raised position, so even
    // the glow beyond the selected tip fits in the mask before translation.
    pub(super) fn render_mask(&self, unlit: Option<&mut Vec<u8>>) -> Result<Vec<u8>, ()> {
        let max_width = if matches!(self.art, Art::LaserSample(..)) { 1024 } else { 512 };
        if !(1..=max_width).contains(&self.w) || !(1..=512).contains(&self.h) {
            return Err(());
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact((self.w * self.h * 4) as usize).map_err(|_| ())?;
        let s = self.metrics.dpi() as f32 / 96.;
        let slim = self.h == self.metrics.px(44);
        let k = if slim { 0.9 } else { 1. };
        let tip = self.tip(if self.selected && unlit.is_none() { 1. } else { 0. }) as f32 / s;
        // Snap the upright edges and levels once. An odd cell has a pixel on its axis.
        let offset = (self.w % 2) as f32 * 0.5;
        let across = |v: f32| ((v * k * s - offset).round() + offset) / s;
        let up = |v: f32| (v * k * s).round() / s;
        let line = s.round().max(1.) / s;
        // Outer half widths of barrel and point; levels of neck and cross line.
        let barrel = |v: f32| ((v * s - offset).round() + offset) / s;
        let pen = (barrel(11.), 3.5 * k, up(8.5), up(23.));
        let marker = (barrel(13.), across(6.5), up(11.), up(25.));
        let eraser = (barrel(12.), across(9.), up(10.), up(24.));
        let shoulder = up(34.);
        let write = matches!(&self.art, Art::Write(..));
        let (ink, rim) = match &self.art {
            Art::Tool(Tool::Pen(p)) => (p.color, false),
            Art::Slot(Tool::Pen(p) | Tool::Shape(_, p), paper) => {
                let (color, rim) = super::preset::sample_ink(p, *paper);
                // A marker can become dim only after blending. Protect the shape cue, not the pen preview.
                let marker_shape = p.kind == PenKind::Highlighter && matches!(&self.art, Art::Slot(Tool::Shape(..), _));
                (color, rim || (marker_shape && low_contrast(color, *paper)))
            }
            Art::Write(_, p, paper) => {
                let (color, rim) = super::preset::sample_ink(p, *paper);
                (color, rim || low_contrast(color, *paper))
            }
            _ => (TEXT, false),
        };
        // Every hanging tool is a single span on each scanline, including
        // the hollow neck. Reuse that silhouette for the external glow.
        let inside = std::cell::Cell::new(false);
        let outlined = |d: f32, color| {
            inside.set(d >= 0.);
            let edge = mix(CHROME, TEXT, d * s + 0.5);
            mix(edge, color, (d - line) * s + 0.5)
        };
        // The split between body and nib and both cross-line edges fall between rows.
        let body = |d, y, cut: f32, barrel, neck| {
            let fill = if y >= cut + line {
                barrel
            } else if y >= cut {
                TEXT
            } else {
                neck
            };
            outlined(d, fill)
        };
        let laser = if let Art::LaserSample(style, paper) = self.art {
            Some(crate::demo_lifecycle::laser::paint::Brush::new(style, paper, s))
        } else { None };
        let pixel = |x: f32, y: f32| match &self.art {
            Art::LaserSample(_, paper) => {
                let distance = (x.abs() - 82.).max(0.).hypot(y - 28.);
                laser.as_ref().unwrap().sample(*paper, distance * s)
            }
            Art::LaserDot(color, width) => {
                let d = corner(self.w as f32 / (2. * s) - x.abs(), 22. - (y - 22.).abs(), 8.);
                let bg = mix(CHROME, if self.selected { PRESS } else { RAISED }, d * s + 0.5);
                let r = f32::from(*width) * 0.5 - x.hypot(y - 22.);
                let bg = if self.selected { mix(bg, TEXT, (1. - (r + 4.).abs()) * s + 0.5) } else { bg };
                mix(bg, *color, r * s + 0.5)
            }
            Art::Mark(mark) => mark.pixel(x, y, self.w as f32 / s, self.h as f32 / s, s),
            Art::PaperTile(..) | Art::PaperField => self.paper_pixel(x, y, s),
            Art::Format(_) => unreachable!("format controls are drawn in format::draw"),
            Art::CutDot(bg) => {
                let radius = self.w as f32 * 0.5;
                mix(*bg, TEXT, radius + 0.5 - (x * s).hypot(y * s - radius))
            }
            Art::Command(mark) => {
                if *mark == Icon::Picture && x * s + self.w as f32 * 0.5 < self.metrics.px(1) as f32
                    && (y - self.h as f32 / (2. * s)).abs() < 16. { return super::painter::EDGE; }
                let cy = if self.captions && *mark == Icon::PageCuts {
                    20.
                } else if self.captions {
                    26.
                } else if slim {
                    22.
                } else {
                    32.
                };
                let bg = if self.selected && matches!(*mark, Icon::Paper | Icon::PageCuts | Icon::Ruler | Icon::TextBox) {
                    let (center, half) = if self.captions { (34., 26.) } else { (cy, 18.) };
                    let d = corner(self.w as f32 / (2. * s) - 2. - x.abs(), half - (y - center).abs(), 8.);
                    mix(CHROME, PRESS, d * s + 0.5)
                } else { CHROME };
                if x.abs() > 11. || (y - cy).abs() > 11. { return bg; }
                let x = if *mark == Icon::Redo { -x } else { x };
                let pt = (12. + x * 24. / 22., 12. + (y - cy) * 24. / 22.);
                let d = icon(*mark).iter().map(|p| path_distance(pt, p)).fold(f32::INFINITY, f32::min);
                mix(bg, if *mark == Icon::Delete { DANGER } else { TEXT }, (0.8 - d * 22. / 24.) * s + 0.5)
            }
            Art::ShapeTile(shape) | Art::Write(shape, ..) => {
                let half = self.h as f32 / (2. * s);
                let d = corner(self.w as f32 / (2. * s) - x.abs(), half - (y - half).abs(), 8.);
                let bg = mix(CHROME, if self.selected { PRESS } else { RAISED }, d * s + 0.5);
                // Leave the caption clear when a warning needs the last line.
                let (cy, zoom) = if !write { (half, 1.25) }
                    else if slim { (12.5, 0.95) }
                    else if half < 22. { (half - 9., 0.9) } else if half < 27. { (half - 8., 1.) }
                    else if half < 30. { (21., 1.2) } else { (25., 1.2) };
                let bg = if let Art::Write(_, _, paper) = &self.art {
                    let d = corner(16. - x.abs(), 11. - (y - cy).abs(), 4.);
                    mix(bg, *paper, d * s + 0.5)
                } else { bg };
                if x.abs().max((y - cy).abs()) > 14. * zoom { return bg; }
                let icon = shape_mark(Some(*shape), x / zoom, (y - cy) / zoom);
                let d = if write { 1.1 - icon * zoom } else { (0.8 - icon) * zoom };
                let bg = if rim { mix(bg, RIM, (d + 1.3) * s + 0.5) } else { bg };
                mix(bg, ink, d * s + 0.5)
            }
            Art::Tool(tool @ (Tool::Lasso(_) | Tool::Room | Tool::Shape(..))) => {
                let cy = if slim { 21. } else { 32. };
                let captioned_room = self.captions && matches!(tool, Tool::Room);
                let dy = if captioned_room { (y - 36.).abs() - 19. }
                    else { (y - cy - 1.).abs() - if slim { 10. } else { 15. } };
                let d = (x.abs() - self.w as f32 / (2. * s) + 10.).max(0.).hypot(dy.max(0.));
                let bg = if self.selected { mix(CHROME, PRESS, (8. - d) * s + 0.5) } else { CHROME };
                // Make room for the wide band's two-line caption.
                let cy = if captioned_room { 20. } else { cy };
                if x.abs() > 13. || (y - cy).abs() > 13. {
                    return bg;
                }
                let d = match tool {
                    Tool::Room => room(x, y - cy),
                    Tool::Lasso(rect) => lasso(x, y - cy, *rect),
                    Tool::Shape(Some(Shape::Rectangle), _) => rect_edge(x, y - cy, across(10.), up(7.5)),
                    Tool::Shape(shape, _) => shape_mark(*shape, x / k, (y - cy) / k) * k,
                    _ => unreachable!(),
                };
                let radius = if matches!(tool, Tool::Lasso(true)) { 0.75 } else { 0.8 };
                mix(bg, TEXT, (radius - d) * s + 0.5)
            }
            Art::Tool(Tool::Pen(p)) => {
                let chisel = p.kind == PenKind::Highlighter;
                let (half, top, nib, cut) = if chisel { marker } else { pen };
                let y = tip - y;
                let side = x.abs();
                if side >= half + 0.5 / s || y < 0. {
                    return CHROME;
                }
                if y < nib {
                    if chisel {
                        let slope = 5.2 / (2. * top);
                        // Align the *rounded* bottom of the chisel with the tip.
                        let lift = 1.2 * (1. + slope - (1. + slope * slope).sqrt());
                        let floor = normal_distance(y + lift - (x + top) * slope, slope);
                        return outlined(corner(top - side, floor, 1.2), ink);
                    }
                    // Rounded bullet, independent of the width shown in the slot.
                    let u = side / top;
                    let v = u * u;
                    let floor = nib * v * (0.55 + 0.45 * v);
                    let slope = nib / top * u * (1.1 + 1.8 * v);
                    return outlined(normal_distance(y - floor, slope), ink);
                }
                let (width, slope) = if chisel {
                    let span = cut - 1. - nib;
                    let v = ((y - nib) / span).clamp(0., 1.);
                    let gap = half - top - 1.;
                    (top + 1. + gap * v * v * (3. - 2. * v), 6. * gap * v * (1. - v) / span)
                } else {
                    let span = shoulder - nib;
                    let v = ((shoulder - y) / span).max(0.);
                    let gap = half - 4.5 * k;
                    (half - gap * v * v, 2. * gap * v / span)
                };
                body(normal_distance(width - side, slope).min(y - nib), y, cut, ink, CHROME)
            }
            Art::Tool(Tool::Laser(style)) => {
                let y = tip - y;
                if y < 0. { return CHROME; }
                if y < 5. {
                    let d = 3. - x.hypot(y - 3.);
                    inside.set(d >= 0.);
                    return mix(CHROME, style.color, d * s + 0.5);
                }
                if y < 10. {
                    let nozzle = outlined(corner(barrel(4.5) - x.abs(), y - 5., 1.), PRESS);
                    return mix(nozzle, style.color, (3. - x.hypot(y - 3.)) * s + 0.5);
                }
                let fill = if (22. ..26.).contains(&y) { style.color } else { PRESS };
                outlined(corner(barrel(8.) - x.abs(), y - 10., 2.), fill)
            }
            Art::Tool(Tool::Eraser(whole)) => {
                let (half, top, nib, cut) = eraser;
                let y = tip - y;
                if y < nib {
                    return outlined(corner(top - x.abs(), y, 4.), [154, 78, 170]);
                }
                let dy = (nib + cut + line) * 0.5 - y;
                let neck = if x.abs() <= 9. && dy.abs() <= 4. {
                    let d = eraser_mark((x, dy), *whole);
                    mix(CHROME, TEXT, (0.8 - d) * s + 0.5)
                } else {
                    CHROME
                };
                body(corner(half - x.abs(), y - nib, 2.), y, cut, [100, 97, 94], neck)
            }
            Art::Slot(tool, paper) => slot_pixel(tool, *paper, x, y, s, ink, rim),
        };
        let halo = match &self.art {
            Art::Tool(Tool::Pen(p)) => Some(p.color),
            Art::Tool(Tool::Eraser(_)) => Some(TEXT),
            Art::Tool(Tool::Laser(style)) => Some(style.color),
            _ => None,
        }.filter(|_| self.selected || unlit.is_some());
        let mut spans = Vec::new();
        for y in 0..self.h {
            let mut span = (self.w, -1);
            for x in 0..self.w {
                inside.set(false);
                let mut color = pixel((x as f32 + 0.5 - self.w as f32 * 0.5) / s, (y as f32 + 0.5) / s);
                if inside.get() { span = (span.0.min(x), x); }
                if self.disabled {
                    color = mix(CHROME, color, 0.4);
                }
                let [r, g, b] = color;
                bytes.extend_from_slice(&[b, g, r, 0]);
            }
            if halo.is_some() { spans.push(span); }
        }
        if let Some(layer) = unlit {
            layer.try_reserve_exact(bytes.len()).map_err(|_| ())?;
            layer.extend_from_slice(&bytes);
        }
        if let Some(color) = halo {
            super::tray::glow(&mut bytes, self.w, &spans, s, color, if self.disabled { 0.4 } else { 1. });
        }
        Ok(bytes)
    }
}

#[test]
fn picture_commands_distinct_and_divider_fits_at_both_heights() {
    for (width, height) in [(44,44), (44,64), (72,64), (88,64)] {
        let draw = |icon| Picture {
            art: Art::Command(icon), metrics: Metrics::new(96), w: width, h: height,
            selected: false, disabled: false, captions: width >= 72,
        }.render().unwrap();
        let [gallery, camera, add] = [Icon::Picture, Icon::Camera, Icon::AddPhoto].map(draw);
        assert!(gallery != camera && add != camera && gallery != add);
        let [r,g,b] = super::painter::EDGE;
        assert_eq!(gallery.chunks_exact(4*width as usize).filter(|row| row[..3] == [b,g,r]).count(),32);
        for pixels in [gallery, camera, add] {
            assert!(pixels.chunks_exact(4).filter(|p| p[0] > 170).count() > 40);
        }
    }
}
