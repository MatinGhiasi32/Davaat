//! The preview is never real ink. Rasterize the union of round-ended segments
//! once, so crossings do not darken, and keep only the current preview.
use super::super::{
    painter::{Rgb, RIM},
    shapes::{mix, path_distance},
    Box2, Metrics,
};
use super::sample_ink;
use nightink::model::{Pen, PenKind};

type Point = (f32, f32);

#[derive(Clone, Copy, PartialEq, Debug)]
pub(in crate::demo_ui) struct Stroke {
    pub color: Rgb,
    pub paper: Rgb,
    pub width: f32,
    pub marker: bool,
    pub rim: bool,
}
impl Stroke {
    pub(super) fn new(pen: &Pen, paper: Rgb) -> Self {
        let (color, rim) = sample_ink(pen, paper);
        Self {
            color,
            paper,
            width: pen.width_mm * 96. / 25.4,
            marker: pen.kind == PenKind::Highlighter,
            rim,
        }
    }
    fn shade(self, distance: f32, scale: f32) -> Rgb {
        let bg = self.paper;
        let coverage = distance * scale + 0.5;
        let base = if self.rim { mix(bg, RIM, coverage + scale) } else { bg };
        mix(base, self.color, coverage.min(self.width * scale))
    }
    pub(super) fn quick(self, x: f32, y: f32, scale: f32) -> Rgb {
        let d = if self.marker {
            1.5 - (x.abs() - 10.5).max(0.).hypot((y.abs() - self.width / 2. + 1.5).max(0.))
        } else {
            const WAVE: &[Point] = &[
                (-12., 5.),
                (-10., 1.),
                (-8., -2.5),
                (-6., -4.8),
                (-4., -5.3),
                (-2., -4.),
                (0., 0.),
                (2., 4.),
                (4., 5.3),
                (6., 4.8),
                (8., 2.5),
                (10., -1.),
                (12., -5.),
            ];
            self.width / 2. - path_distance((x, y), WAVE)
        };
        self.shade(d, scale)
    }
}

fn path(width: f32, h: f32) -> Vec<Point> {
    let y = h / 2.;
    if width > h - 24. && width > 5. {
        let r = width / 2.;
        return vec![(28. + r, 12. + r), (240., 12. + r)];
    }
    let steps = if width > 5. { 16 } else { 96 };
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            if width > 5. {
                let u = 1. - t;
                let bezier = |a, b, c, d| u * u * u * a + 3. * u * t * (u * b + t * c) + t * t * t * d;
                return (bezier(44., 90., 150., 196.), y + bezier(4., -12., 14., -4.));
            }
            if h < 70. {
                return (40. + 160. * t, y + (t * 3. * std::f32::consts::PI + 2.6).sin() * (h * 0.25).min(10.));
            }
            let (sin, cos) = (t * 4.4 * std::f32::consts::TAU).sin_cos();
            let size = (h - 26.).min(66.) * (1. - 0.55 * t);
            (
                30. + 180. * (0.04 + 0.92 * t) + size * (0.30 * sin + 0.14 * cos),
                y + 2. - size * 0.5 * cos * (1. - (t - 0.93).max(0.) * 9.),
            )
        })
        .collect()
}

#[derive(Default)]
pub(in crate::demo_ui) struct Preview {
    key: Option<(Stroke, Metrics, i32, i32)>,
    bytes: Vec<u8>,
}
impl Preview {
    pub(super) fn pixels(&mut self, ink: Stroke, m: Metrics, b: Box2) -> Result<&[u8], ()> {
        let (w, h) = (b.w, b.h);
        if !(1..=2048).contains(&w) || !(1..=1024).contains(&h) {
            return Err(());
        }
        let key = Some((ink, m, w, h));
        if self.key == key {
            return Ok(&self.bytes);
        }
        let s = m.dpi() as f32 / 96.;
        let r = ink.width / 2.;
        let margin = r + 1. + 1. / s;
        let mut distances = Vec::new();
        distances.try_reserve_exact((w * h) as usize).map_err(|_| ())?;
        distances.resize((w * h) as usize, f32::INFINITY);
        for pair in path(ink.width, h as f32 / s).windows(2) {
            let [(a, b), (c, d)] = [pair[0], pair[1]];
            let span = |u: f32, v: f32, limit| {
                (((u.min(v) - margin) * s).floor() as i32).max(0)..(((u.max(v) + margin) * s).ceil() as i32).min(limit)
            };
            for y in span(b, d, h) {
                for x in span(a, c, w) {
                    let p = ((x as f32 + 0.5) / s, (y as f32 + 0.5) / s);
                    let nearest = &mut distances[(y * w + x) as usize];
                    *nearest = nearest.min(path_distance(p, pair));
                }
            }
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact((w * h * 4) as usize).map_err(|_| ())?;
        for distance in distances {
            let [red, green, blue] = ink.shade(r - distance, s);
            bytes.extend_from_slice(&[blue, green, red, 0]);
        }
        self.key = key;
        self.bytes = bytes;
        Ok(&self.bytes)
    }
}
