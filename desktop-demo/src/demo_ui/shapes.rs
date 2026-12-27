//! Opaque top-down BGRX patches at final resolution, only for the tool band.
//! All design coordinates below are DIPs. Fractional coverage spans one physical pixel.
use super::band::{Art, Icon, Tool};
use super::painter::{Rgb, CHROME, DANGER, OFF, PRESS, RAISED, RIM, SOFT, TEXT};
use super::Metrics;
use nightink::defaults::PAGE;
use nightink::model::{Pen, PenKind};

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
    let (a, b) = (luminance(color), luminance(PAGE));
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

fn gradient(t: f32, stops: &[(f32, Rgb)]) -> Rgb {
    for pair in stops.windows(2) {
        let [(a, left), (b, right)] = [pair[0], pair[1]];
        if t <= b {
            return mix(left, right, (t - a) / (b - a));
        }
    }
    stops.last().unwrap().1
}

fn shadow(y: f32, color: Rgb) -> Rgb {
    let shade = [0.50, 0.38, 0.27, 0.18, 0.10, 0.05];
    mix(color, [0; 3], shade.get(y as usize).copied().unwrap_or(0.))
}

// Signed distance: positive inside. A one-DIP rim straddles the boundary.
fn edge(distance: f32, scale: f32, color: Rgb, rim: bool) -> Rgb {
    if rim {
        let base = mix(CHROME, RIM, (distance + 0.5) * scale + 0.5);
        mix(base, color, (distance - 0.5) * scale + 0.5)
    } else {
        mix(CHROME, color, distance * scale + 0.5)
    }
}

// x is distance from barrel axis, y height above the tip. k is 1.1 at full size.
fn pen_pixel(p: &Pen, x: f32, y: f32, top: f32, scale: f32, rim: bool) -> Rgb {
    let marker = p.kind == PenKind::Highlighter;
    let half = if marker { 14. } else { 11. };
    let t = (x / half + 1.) * 0.5;
    let bevel = 2.5 + 0.5 * x;
    let x = x.abs();
    let c = p.color;
    if y >= if marker { 27. } else { 24.5 } {
        let color = gradient(
            t,
            &[
                (0., mix(c, [0; 3], 0.66)),
                (0.14, c),
                (0.22, mix(c, [255; 3], 0.28)),
                (0.34, c),
                (0.72, c),
                (1., mix(c, [0; 3], 0.58)),
            ],
        );
        return edge(half - x, scale, shadow(top, color), rim);
    }
    if marker {
        if y < 9. {
            // Slanted chisel: the left edge reaches the tip first.
            return edge((5. - x).min(y - bevel), scale, c, rim);
        }
        let v = ((y - 13.) / 9.).clamp(0., 1.);
        let neck = 7. + 7. * v * v * (3. - 2. * v);
        let color = gradient(t, &[(0., [35, 33, 31]), (0.25, [107, 103, 99]), (0.6, [74, 70, 67]), (1., [29, 27, 26])]);
        return edge(neck - x, scale, color, false);
    }
    if y >= 21.9 {
        return edge(half - x, scale, [26, 24, 23], false);
    }
    if y >= 7.4 {
        let v = (y - 7.) / 16.;
        let cone = 3.6 + v * (7. + 4. * v * (1. - v));
        let color =
            gradient(t, &[(0., [111, 107, 103]), (0.3, [239, 236, 232]), (0.55, [201, 197, 192]), (1., [91, 87, 83])]);
        return edge(cone - x, scale, color, false);
    }
    let nib = (p.width_mm * 96. / 25.4).clamp(1.6, 5.) * 0.5;
    let side = nib + (3.7 - nib) * (y - 0.8).max(0.) / 6.6;
    let distance = (side - x).min(y - 0.7 * (x / nib).powi(2).min(1.));
    edge(if rim { distance.min(7.4 - y) } else { distance }, scale, c, rim)
}

fn rubber(x: f32, y: f32, top: f32, scale: f32, whole: bool) -> Rgb {
    if y >= 16. {
        let sleeve = gradient(
            (x + 13.) / 26.,
            &[
                (0., [94, 90, 86]),
                (0.2, [142, 137, 131]),
                (0.34, [123, 118, 113]),
                (0.75, [107, 102, 98]),
                (1., [63, 60, 57]),
            ],
        );
        let color = if (21. ..24.).contains(&y) { [233, 229, 224] } else { shadow(top, sleeve) };
        return edge(13. - x.abs(), scale, color, false);
    }
    let mut color = gradient(
        (x + 12.) / 24.,
        &[
            (0., [184, 109, 126]),
            (0.22, [246, 186, 198]),
            (0.4, [237, 160, 176]),
            (0.75, [229, 148, 165]),
            (1., [168, 95, 112]),
        ],
    );
    if whole {
        let d = (x.abs() - 8.).max(0.).hypot(y - 7.);
        color = mix(color, [126, 51, 70], (1. - d) * scale + 0.5);
    }
    let corner = (x.abs() - 7.).max(0.).hypot((5. - y).max(0.));
    edge(5. - corner, scale, color, false)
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
        Icon::Paper => &[
            &[(6.5,3.5),(17.5,3.5),(19.,5.),(19.,19.),(17.5,20.5),(6.5,20.5),(5.,19.),(5.,5.),(6.5,3.5)],
            &[(8.,8.5),(16.,8.5)],&[(8.,12.),(16.,12.)],&[(8.,15.5),(16.,15.5)]],
        Icon::Paste => &[
            &[(8.5,5.),(6.5,5.),(5.,6.5),(5.,19.),(6.5,20.5),(17.5,20.5),(19.,19.),(19.,6.5),(17.5,5.),(15.5,5.)],
            &[(9.5,3.5),(14.5,3.5),(15.5,4.5),(15.5,6.),(14.5,7.),(9.5,7.),(8.5,6.),(8.5,4.5),(9.5,3.5)]],
        Icon::Copy => &[
            &[(9.5,8.),(18.,8.),(19.5,9.5),(19.5,19.),(18.,20.5),(9.5,20.5),(8.,19.),(8.,9.5),(9.5,8.)],
            &[(5.5,16.),(4.5,15.),(4.5,5.),(6.,3.5),(14.5,3.5),(15.7,4.6)]],
        Icon::Cut => &[
            &[(17.5,3.5),(8.6,16.3)], &[(6.5,3.5),(15.4,16.3)],
            &[(9.3,18.2),(8.6,20.2),(6.7,21.),(4.8,20.2),(4.,18.2),(4.8,16.3),(6.7,15.5),(8.6,16.3),(9.3,18.2)],
            &[(20.,18.2),(19.2,20.2),(17.3,21.),(15.4,20.2),(14.7,18.2),(15.4,16.3),(17.3,15.5),(19.2,16.3),(20.,18.2)]],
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

fn lasso(x: f32, y: f32, rectangle: bool) -> f32 {
    let paths: &[&[Point]] = if rectangle {
        &[
            &[(-10., -8.), (-6., -8.)],
            &[(-3., -8.), (1., -8.)],
            &[(4., -8.), (8., -8.)],
            &[(10., -6.), (10., -2.)],
            &[(10., 2.), (10., 6.)],
        ]
    } else {
        &[
            &[(-3., 7.), (-6.5, 6.)],
            &[(-9.5, 3.8), (-11., 0.4)],
            &[(-10.7, -3.), (-9.7, -5.), (-8.4, -6.5)],
            &[(-5.5, -8.5), (-2., -9.8)],
            &[(1.5, -10.), (5., -9.1)],
            &[(8., -7.5), (10.5, -4.5)],
            &[(11., -1.), (10.3, 2.4)],
            &[(8., 5.), (4.7, 6.5)],
            &[
                (1., 7.2),
                (-1.5, 7.8),
                (-2.6, 9.2),
                (-2.3, 10.8),
                (-1., 11.5),
                (1., 11.2),
                (2., 9.5),
                (1.3, 8.),
                (-1., 7.),
            ],
        ]
    };
    paths
        .iter()
        .map(|path| {
            let d = path_distance((x, y), path);
            if rectangle {
                d.min(path_distance((-x, -y), path))
            } else {
                d
            }
        })
        .fold(f32::INFINITY, f32::min)
}

#[rustfmt::skip]
const WAVE: &[Point] = &[(-24.,3.),(-22.,-0.5),(-20.,-3.4),(-17.,-6.2),(-14.,-7.5),(-12.,-7.5),
    (-10.,-6.8),(-8.,-5.),(-6.,-1.6),(-5.3,1.),(-4.,3.),(-2.,4.),(0.,3.3),(2.,1.6),(5.,-2.),
    (8.,-4.8),(10.,-5.3),(12.,-4.),(15.,-0.7),(17.,0.6),(19.,0.7),(21.,0.),(24.,-3.)];
#[rustfmt::skip]
const BOW: &[Point] = &[(-24.,2.),(-20.,0.4),(-16.,-0.6),(-12.,-0.9),(-8.,-0.8),(-4.,-0.3),(0.,0.4),
    (4.,0.8),(8.,1.2),(12.,1.4),(16.,1.1),(20.,0.),(24.,-2.)];

fn slot_pixel(tool: &Tool, x: f32, y: f32, s: f32, rim: bool) -> Rgb {
    let d = (x.abs() - 34.).max(0.).hypot(((y - 34.).abs() - 18.).max(0.));
    let bg = mix(CHROME, RAISED, (8. - d) * s + 0.5);
    if x.abs() > 33. || !(16. ..40.).contains(&y) {
        return bg;
    }
    match tool {
        Tool::Eraser(whole) => {
            let end = if *whole { 26. - x.abs() } else { (26. - x.abs()).min(x.abs() - 9.) };
            mix(bg, if *whole { OFF } else { SOFT }, (1.2 - (y - 28.).abs()).min(end) * s + 0.5)
        }
        Tool::Lasso(rect) => mix(bg, SOFT, (0.85 - lasso(x / 0.85, (y - 27.) / 0.85, *rect)) * 0.85 * s + 0.5),
        Tool::Pen(p) => {
            let width = (p.width_mm * 96. / 25.4).min(14.);
            let d = width / 2. - path_distance((x, y - 28.), if width > 5. { BOW } else { WAVE });
            let color = super::preset::sample_color(p);
            let bg = if rim { mix(bg, RIM, (d + 1.) * s + 0.5) } else { bg };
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
        if !(1..=512).contains(&self.w) || !(1..=512).contains(&self.h) {
            return Err(());
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact((self.w * self.h * 4) as usize).map_err(|_| ())?;
        let s = self.metrics.dpi() as f32 / 96.;
        let slim = self.h == self.metrics.px(44);
        let (k, rest, down) = if slim { (0.95, 32., 42.) } else { (1.1, 50., 66.) };
        let tip = if self.selected { down } else { rest };
        let rim = match &self.art {
            Art::Tool(Tool::Pen(p)) | Art::Slot(Tool::Pen(p)) => dim(p.color),
            _ => false,
        };
        let pixel = |x: f32, y: f32| match &self.art {
            Art::Mark(mark) => mark.pixel(x, y, self.w as f32 / s, self.h as f32 / s, s),
            Art::Command(mark) => {
                let cy = if self.captions {
                    26.
                } else if slim {
                    22.
                } else {
                    32.
                };
                if x.abs() > 11. || (y - cy).abs() > 11. {
                    return CHROME;
                }
                let x = if *mark == Icon::Redo { -x } else { x };
                let pt = (12. + x * 24. / 22., 12. + (y - cy) * 24. / 22.);
                let d = icon(*mark).iter().map(|p| path_distance(pt, p)).fold(f32::INFINITY, f32::min);
                mix(CHROME, if *mark == Icon::Delete { DANGER } else { TEXT }, (0.8 - d * 22. / 24.) * s + 0.5)
            }
            Art::Tool(Tool::Lasso(rect)) => {
                let cy = if slim { 21. } else { 32. };
                let d = (x.abs() - self.w as f32 / (2. * s) + 10.)
                    .max(0.)
                    .hypot(((y - cy - 1.).abs() - if slim { 10. } else { 15. }).max(0.));
                let bg = if self.selected { mix(CHROME, PRESS, (8. - d) * s + 0.5) } else { CHROME };
                if x.abs() > 13. || (y - cy).abs() > 13. {
                    return bg;
                }
                mix(bg, if self.selected { TEXT } else { SOFT }, (0.85 - lasso(x, y - cy, *rect)) * s + 0.5)
            }
            Art::Tool(Tool::Pen(p)) => pen_pixel(p, x / k, (tip - y) / k, if slim { 6. } else { y / k }, s * k, rim),
            Art::Tool(Tool::Eraser(whole)) => rubber(x / k, (tip - y) / k, y / k, s * k, *whole),
            Art::Slot(tool) => slot_pixel(tool, x, y, s, rim),
        };
        for y in 0..self.h {
            for x in 0..self.w {
                let mut color = pixel((x as f32 + 0.5 - self.w as f32 * 0.5) / s, (y as f32 + 0.5) / s);
                if self.disabled {
                    color = mix(CHROME, color, 0.4);
                }
                let [r, g, b] = color;
                bytes.extend_from_slice(&[b, g, r, 0]);
            }
        }
        Ok(bytes)
    }
}
