//! Each picture is part of the scene, including the draft colour. Painting a
//! retained scene never reads a newer form or the owner's current palette.
use super::super::{
    band::{Art, Tool},
    page_paint::{Drawing, Glyph, Mark},
    painter::*,
    shapes::{dim, luminance, mix, path_distance, Picture},
    Box2, CellPaint,
};
use super::{sample::Stroke, Part};
use nightink::model::{Pen, PenKind};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(in crate::demo_ui) enum Stamp {
    Disc { color: Rgb, active: bool, rim: bool, sliders: Option<Rgb>, small: bool, bg: Rgb },
    Line(Stroke),
    Grid,
    Sliders,
    Move(bool, Rgb),
    Step(bool, Rgb),
    Wave(Rgb, Rgb),
    Pair(Rgb, Rgb),
    Check(Rgb),
}
impl Stamp {
    pub(super) fn disc(color: Rgb, active: bool, custom: bool, small: bool, bg: Rgb) -> Self {
        let sliders = custom.then(|| if luminance(color) > 0.30 { CHROME } else { TEXT });
        Self::Disc { color, active, rim: dim(color), sliders, small, bg }
    }
    pub(in crate::demo_ui) fn pixel(self, x: f32, y: f32, s: f32) -> Rgb {
        let blend = |bg, fg, d: f32| mix(bg, fg, d * s + 0.5);
        let line = |points: &[(f32, f32)]| path_distance((x, y), points);
        let sliders = || {
            let rail = (x.abs() - 6.).max(0.).hypot(y.abs().min((y.abs() - 5.).abs()));
            let knob = |a: f32, b: f32| (x - a).hypot(((y - b).abs() - 1.6).max(0.));
            rail.min(knob(-2., -5.)).min(knob(3., 0.)).min(knob(-3., 5.))
        };
        match self {
            Self::Disc { color, active, rim, sliders: custom, small, bg } => {
                let d = x.hypot(y);
                let bg = if active { blend(bg, TEXT, 1. - (d - 17.5).abs()) } else { bg };
                let r = if small { 9. } else { 13.5 };
                let dot = if rim { blend(blend(bg, RIM, r - d), color, r - 1. - d) } else { blend(bg, color, r - d) };
                custom.map_or(dot, |ink| blend(dot, ink, 0.8 - sliders()))
            }
            Self::Grid => {
                let near = |x: f32| x.abs().min((x.abs() - 6.).abs());
                blend(CHROME, SOFT, 1.4 - near(x).hypot(near(y)))
            }
            Self::Sliders => blend(CHROME, SOFT, 0.8 - sliders()),
            Self::Line(stroke) => stroke.quick(x, y, s),
            Self::Move(right, ink) => {
                let p = (if right { -x } else { x }, y);
                let d = path_distance(p, &[(2., -6.), (2., 1.), (4., 6.), (6., 1.), (6., -6.)])
                    .min(path_distance(p, &[(2., 1.), (6., 1.)]))
                    .min(path_distance(p, &[(-4., -3.), (-7., 0.), (-4., 3.)]))
                    .min(path_distance(p, &[(-7., 0.), (-1., 0.)]));
                blend(CHROME, ink, 0.8 - d)
            }
            Self::Step(plus, ink) => {
                let mut d = line(&[(-5., 0.), (5., 0.)]);
                if plus {
                    d = d.min(line(&[(0., -5.), (0., 5.)]));
                }
                blend(RAISED, ink, 0.9 - d)
            }
            Self::Wave(ink, bg) => blend(
                bg,
                ink,
                0.85 - line(&[(-7., 2.), (-5., -2.), (-3., -3.), (-1., 2.), (1., 3.), (3., -1.), (5., -2.), (7., 0.)]),
            ),
            Self::Pair(ink, bg) => blend(
                bg,
                ink,
                0.8 - line(&[(-6., -6.), (-6., 0.), (-4., 5.), (-2., 0.), (-2., -6.)])
                    .min(line(&[(-6., 0.), (-2., 0.)]))
                    .min(line(&[(2., -6.), (2., 2.), (4., 6.), (6., 2.), (6., -6.)]))
                    .min(line(&[(2., 2.), (6., 2.)])),
            ),
            Self::Check(bg) => blend(bg, [255; 3], 0.9 - line(&[(-6., 0.), (-2., 4.), (6., -5.)])),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::demo_ui) enum Face {
    Exit { confirm: bool, fill: Rgb, full: bool, hint: bool },
    Hint,
    White,
    Switch(Part, Rgb),
    Other(bool),
    Current(PenKind, Rgb),
    Sample(Stroke),
    Step(bool),
    Width,
    Quick(Stroke),
    Disc(Rgb),
    Fine(Option<Rgb>),
    Leaf(bool),
    Delta,
    Channel(usize, u8),
    Hex(Rgb),
    Grid,
    Kind(PenKind, Rgb),
    Order(usize, bool),
}

impl<S: Surface> Drawing<'_, S> {
    fn stamp(&mut self, x: i32, y: i32, size: i32, stamp: Stamp) -> Result<(), ()> {
        let d = self.m.px(size);
        self.mark(Box2 { x: x - d / 2, y: y - d / 2, w: d, h: d }, Mark::Stamp(stamp))
    }
    fn mini(&mut self, x: i32, y: i32, kind: PenKind, color: Rgb, selected: bool, disabled: bool) -> Result<(), ()> {
        let size = self.m.px(44);
        let picture = Picture {
            art: Art::Tool(Tool::Pen(Pen { kind, color, width_mm: 0.35 })),
            metrics: self.m,
            w: size,
            h: size,
            selected,
            disabled,
            captions: false,
        };
        self.out.patch(Box2 { x, y, w: size, h: size }, self.cache.get(picture)?)
    }
    pub(in crate::demo_ui) fn preset(&mut self, cell: &CellPaint, face: Face, disabled: bool) -> Result<(), ()> {
        let r = cell.rect;
        let (x, y) = (r.x, r.y);
        let (cx, cy) = (x + r.w / 2, y + r.h / 2);
        let m = self.m;
        let selected = cell.selected;
        let fg = if disabled { OFF } else { TEXT };
        let soft = if disabled { OFF } else { SOFT };
        let text = &cell.text;
        match face {
            Face::Exit { confirm, fill, full, hint } => {
                let fill = if disabled { OFF } else { fill };
                let center = if full {
                    cx
                } else if confirm {
                    x + m.px(27)
                } else {
                    x + m.px(21)
                };
                if hint {
                    let w = m.px(if full { 110 } else { 44 });
                    let h = m.px(if full { 52 } else { 44 });
                    let ring = Box2 { x: center - w / 2, y: cy - h / 2, w, h };
                    self.rounded(ring, 10, TEXT, CHROME, false)?;
                    self.rounded(ring.inset(m.px(2), m.px(2)), 8, CHROME, TEXT, false)?;
                }
                if confirm {
                    let field =
                        if full { r } else { Box2 { x: x + m.px(6), y: y + m.px(2), w: m.px(42), h: m.px(40) } };
                    self.rounded(field, 8, fill, CHROME, false)?;
                }
                if full {
                    self.out.label(
                        r,
                        text,
                        if confirm { [255; 3] } else { fg },
                        14,
                        if confirm { 600 } else { 400 },
                        Align::Center,
                    )?;
                } else if confirm {
                    self.stamp(center, cy, 20, Stamp::Check(fill))?;
                } else {
                    self.icon(Glyph::Cross, center, cy, 18, fg, CHROME)?;
                }
            }
            Face::Hint => self.out.label(r, text, SOFT, 12, 400, Align::Center)?,
            Face::White => {
                self.rounded(r.inset(0, m.px(2)), 8, RAISED, CHROME, false)?;
                self.out.label(r, text, fg, 14, 400, Align::Center)?;
            }
            Face::Switch(part, color) => {
                if part == Part::Thickness {
                    self.rounded(Box2 { x, y: y + m.px(2), w: m.px(138), h: m.px(40) }, 8, RAISED, CHROME, false)?;
                }
                if selected {
                    self.rounded(r.inset(m.px(2), m.px(4)), 7, PRESS, RAISED, false)?;
                }
                let (ink, bg) = if selected { (fg, PRESS) } else { (soft, RAISED) };
                self.stamp(
                    cx,
                    cy,
                    20,
                    match part {
                        Part::Thickness => Stamp::Wave(ink, bg),
                        Part::Colour => Stamp::disc(color, false, false, true, bg),
                        Part::Tools => Stamp::Pair(ink, bg),
                    },
                )?;
            }
            Face::Other(next) => self.icon(if next { Glyph::Right } else { Glyph::Left }, cx, cy, 20, fg, CHROME)?,
            Face::Current(kind, color) => {
                self.mini(x + m.px(10), y, kind, color, false, disabled)?;
                self.out.label(Box2 { x: x + m.px(56), w: r.w - m.px(56), ..r }, text, fg, 14, 400, Align::Left)?;
            }
            Face::Sample(ink) => {
                self.out.patch(r, self.cache.1.pixels(ink, m, r)?)?;
                let d = m.px(8);
                for bottom in [true, false] {
                    let y = if bottom { y - d } else { y + r.h };
                    self.mark(
                        Box2 { x, y, w: d, h: d },
                        Mark::Corner { right: false, bottom, inside: CHROME, outside: ink.paper },
                    )?;
                }
            }
            Face::Step(plus) => {
                // The left cell starts the shared field; paint it before the
                // right button and value, not as overlapping hit targets.
                if !plus {
                    self.rounded(Box2 { w: m.px(216), ..r }, 8, RAISED, CHROME, false)?;
                }
                self.stamp(cx, cy, 18, Stamp::Step(plus, fg))?;
            }
            Face::Width => self.out.label(r, text, TEXT, 15, 600, Align::Center)?,
            Face::Quick(ink) => {
                if selected {
                    self.rounded(r.inset(m.px(1), 0), 8, PRESS, CHROME, false)?;
                }
                self.stamp(cx, cy, 36, Stamp::Line(ink))?;
            }
            Face::Disc(color) | Face::Fine(Some(color)) => {
                self.stamp(cx, cy, 38, Stamp::disc(color, selected, matches!(face, Face::Fine(_)), false, CHROME))?
            }
            Face::Fine(None) => self.stamp(cx, cy, 20, Stamp::Sliders)?,
            Face::Leaf(up) => self.icon(if up { Glyph::Up } else { Glyph::Down }, cx, cy, 20, soft, CHROME)?,
            Face::Grid => self.stamp(cx, cy + m.px(2), 22, Stamp::Grid)?,
            Face::Delta => self.out.label(r, &text.replace('-', "−"), fg, 14, 400, Align::Center)?,
            Face::Channel(channel, value) => {
                self.out.label(Box2 { h: m.px(36), ..r }, &value.to_string(), TEXT, 14, 600, Align::Center)?;
                let track = Box2 { x: x + m.px(4), y: y + m.px(31), w: m.px(32), h: m.px(3) };
                self.out.fill(track, PRESS)?;
                if value > 0 {
                    let color = [[224, 90, 90], [46, 160, 107], [91, 141, 239]][channel];
                    self.out
                        .fill(Box2 { w: ((track.w * i32::from(value) + 127) / 255).max(m.px(1)), ..track }, color)?;
                }
            }
            Face::Hex(color) => {
                self.stamp(x + m.px(22), cy + m.px(2), 38, Stamp::disc(color, false, false, false, CHROME))?;
                self.out.label(
                    Box2 { x: x + m.px(46), y: y + m.px(4), w: r.w - m.px(46), h: r.h - m.px(4) },
                    text,
                    SOFT,
                    14,
                    400,
                    Align::Left,
                )?;
            }
            Face::Kind(kind, color) => {
                self.out.fill(Box2 { y: y - m.px(1), h: m.px(1), ..r }, EDGE)?;
                self.mini(x + m.px(2), y, kind, color, selected, disabled)?;
                self.out.label(
                    Box2 { x: x + m.px(50), w: r.w - m.px(50), h: m.px(44), ..r },
                    text,
                    if selected { fg } else { soft },
                    14,
                    if selected { 600 } else { 400 },
                    Align::Left,
                )?;
            }
            Face::Order(j, words) => {
                let iy = if words { y + m.px(16) } else { cy };
                if j < 2 {
                    self.stamp(cx, iy, 20, Stamp::Move(j == 1, soft))?;
                } else {
                    self.icon(if j == 2 { Glyph::Plus } else { Glyph::Bin }, cx, iy, 20, soft, CHROME)?;
                }
                if words {
                    self.out.label(Box2 { y: y + m.px(26), h: m.px(20), ..r }, text, soft, 12, 400, Align::Center)?;
                }
            }
        }
        Ok(())
    }
}
