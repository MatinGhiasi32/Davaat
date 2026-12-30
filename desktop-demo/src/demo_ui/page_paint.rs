//! The second row and column use flat fills plus small cached corners and icons.
//! No panel-sized raster or text buffer is part of the retained scene.
use super::band::Art;
use super::pages::Nav;
use super::painter::{Align, Cache, Rgb, Surface, CHROME, OFF, PRESS, RAISED, SOFT, TEXT, WARNING};
use super::shapes::{luminance, mix, path_distance, Picture};
use super::{Act, Box2, CellPaint, Geometry, Metrics, Role};
use nightink::defaults::PAGE;

const WARN_BG: Rgb = [74, 28, 26];
const WHITE: Rgb = [255; 3];

pub(super) fn colors(item: Rgb) -> (Rgb, Rgb) {
    // Item, open, quiet. Keep the approved palette exact, including rounding.
    const COLORS: [(u32, u32, u32); 8] = [
        (0x5B8DEF, 0x466DB8, 0x2E426B),
        (0x2EA06B, 0x247E55, 0x1B4B35),
        (0xD89B2B, 0x8F661C, 0x553E16),
        (0xC25BC9, 0xA34CA9, 0x603063),
        (0xE05A5A, 0xBA4B4B, 0x6C3030),
        (0x2FA7B5, 0x227A84, 0x1A494F),
        (0x8B7FE8, 0x6E64B7, 0x433D6A),
        (0x9A8C7C, 0x786D61, 0x49423C),
    ];
    let rgb = |v: u32| [(v >> 16) as u8, (v >> 8) as u8, v as u8];
    for (key, open, quiet) in COLORS {
        if item == rgb(key) {
            return (rgb(open), rgb(quiet));
        }
    }
    let open =
        (0..=100).rev().map(|n| mix([0; 3], item, n as f32 / 100.)).find(|&c| luminance(c) * 5. <= 1.05).unwrap();
    (open, mix(CHROME, open, 0.54))
}

pub(super) const STAR_GOLD: Rgb = [0xe0, 0xb3, 0x41];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Glyph {
    Find,
    Star(bool),
    Duplicate,
    Up,
    Down,
    Right,
    List,
    Plus,
    Dots,
    Export,
    Check,
    Failed,
    Warn,
    Left,
    Pen,
    Move,
    Indent,
    Outdent,
    Bin,
    Page,
    Cross,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mark {
    Stamp(super::preset::Stamp),
    Icon(Glyph, Rgb, Rgb),
    Corner { right: bool, bottom: bool, inside: Rgb, outside: Rgb },
    Foot { right: bool, tab: Rgb, neighbor: Rgb },
    Rim { right: bool, bottom: bool, ink: Rgb, fill: Rgb, width: f32 },
}
impl Mark {
    pub(super) fn pixel(self, x: f32, y: f32, w: f32, h: f32, s: f32) -> Rgb {
        let blend = |a, b, d| mix(a, b, d * s + 0.5);
        match self {
            Mark::Stamp(mark) => mark.pixel(x, y - h / 2., s),
            Mark::Corner { right, bottom, inside, outside } => {
                let a = if right { x + w / 2. } else { w / 2. - x };
                let b = if bottom { y } else { h - y };
                blend(outside, inside, w - a.hypot(b))
            }
            Mark::Rim { right, bottom, ink, fill, width } => {
                let a = if right { x + w / 2. } else { w / 2. - x };
                let b = if bottom { y } else { h - y };
                let d = w - a.hypot(b);
                blend(blend(PAGE, ink, d), fill, d - width)
            }
            Mark::Foot { right, tab, neighbor } => {
                let a = if right { w / 2. - x } else { x + w / 2. };
                blend(if a < w - 4. { neighbor } else { CHROME }, tab, a.hypot(y) - w)
            }
            Mark::Icon(g, ink, bg) => {
                let y = y - h / 2.;
                if matches!(g, Glyph::Dots) {
                    let dx = x.abs().min((x.abs() - 6.).abs());
                    return blend(bg, ink, 1.7 - dx.hypot(y));
                }
                let p = (12. + x * 24. / w, 12. + y * 24. / h);
                let paths: &[&[(f32, f32)]] = match g {
                    Glyph::Star(filled) => {
                        const STAR: &[(f32, f32)] = &[
                            (12.,3.6), (14.6,9.2), (20.7,9.9), (16.2,14.1), (17.4,20.1),
                            (12.,17.1), (6.6,20.1), (7.8,14.1), (3.3,9.9), (9.4,9.2), (12.,3.6),
                        ];
                        // Even/odd crossing. The same rounded edge as other glyphs.
                        if filled && STAR.windows(2).filter(|edge| {
                            let [(x, y), (a, b)] = [edge[0], edge[1]];
                            (y > p.1) != (b > p.1) && p.0 < x + (p.1 - y) * (a - x) / (b - y)
                        }).count() % 2 == 1 { return ink; }
                        &[STAR]
                    }
                    Glyph::Find => {
                        let lens = ((p.0 - 10.5).hypot(p.1 - 10.5) - 6.).abs();
                        let handle = path_distance(p, &[(15., 15.), (20., 20.)]);
                        return blend(bg, ink, 0.8 - lens.min(handle) * w / 24.);
                    }
                    Glyph::Up => &[&[(6., 15.), (12., 9.), (18., 15.)]],
                    Glyph::Down => &[&[(6., 9.), (12., 15.), (18., 9.)]],
                    Glyph::Right => &[&[(9., 6.), (15., 12.), (9., 18.)]],
                    Glyph::List => &[&[(4.5, 6.), (19.5, 6.)], &[(9., 12.), (19.5, 12.)], &[(9., 18.), (19.5, 18.)]],
                    Glyph::Plus => &[&[(12., 5.), (12., 19.)], &[(5., 12.), (19., 12.)]],
                    Glyph::Left => &[&[(15., 6.), (9., 12.), (15., 18.)]],
                    Glyph::Pen => {
                        &[&[(5., 19.), (6., 15.), (17., 4.), (20., 7.), (9., 18.), (5., 19.)], &[(14., 7.), (17., 10.)]]
                    }
                    // 20-DIP export stamp expressed on the shared 24-unit grid.
                    Glyph::Export => &[
                        &[(3.6, 13.2), (3.6, 20.4), (20.4, 20.4), (20.4, 13.2)],
                        &[(12., 15.6), (12., 3.)],
                        &[(6.6, 8.4), (12., 3.), (17.4, 8.4)],
                    ],
                    Glyph::Duplicate => &[
                        &[(8., 8.), (19., 8.), (19., 20.), (8., 20.), (8., 8.)],
                        &[(5., 16.), (5., 4.), (15., 4.)],
                    ],
                    Glyph::Move => &[
                        &[(12., 3.5), (12., 20.5)],
                        &[(7.5, 8.), (12., 3.5), (16.5, 8.)],
                        &[(7.5, 16.), (12., 20.5), (16.5, 16.)],
                    ],
                    Glyph::Indent => &[
                        &[(5., 5.), (19., 5.)],
                        &[(12., 12.), (19., 12.)],
                        &[(12., 19.), (19., 19.)],
                        &[(5., 9.), (5., 15.), (9., 15.)],
                        &[(7., 13.), (9., 15.), (7., 17.)],
                    ],
                    Glyph::Outdent => &[
                        &[(5., 5.), (19., 5.)],
                        &[(12., 12.), (19., 12.)],
                        &[(12., 19.), (19., 19.)],
                        &[(9., 15.), (5., 15.), (5., 9.)],
                        &[(2., 12.), (5., 9.), (8., 12.)],
                    ],
                    Glyph::Bin => &[
                        &[(4., 7.), (20., 7.)],
                        &[(9., 7.), (9., 4.), (15., 4.), (15., 7.)],
                        &[(6., 7.), (7., 20.), (17., 20.), (18., 7.)],
                        &[(10., 10.), (10., 17.)],
                        &[(14., 10.), (14., 17.)],
                    ],
                    Glyph::Page => &[
                        &[(5., 4.), (19., 4.), (19., 20.), (5., 20.), (5., 4.)],
                        &[(8., 8.), (16., 8.)],
                        &[(8., 12.), (16., 12.)],
                        &[(8., 16.), (16., 16.)],
                    ],
                    Glyph::Cross => &[&[(6., 6.), (18., 18.)], &[(6., 18.), (18., 6.)]],
                    Glyph::Check => &[&[(4., 12.), (9., 17.), (20., 6.)]],
                    Glyph::Failed => &[&[(12., 4.), (12., 14.)], &[(12., 18.), (12., 18.1)]],
                    Glyph::Warn => &[
                        &[(12., 4.), (21., 19.5), (3., 19.5), (12., 4.)],
                        &[(12., 10.), (12., 14.5)],
                        &[(12., 17.), (12., 17.1)],
                    ],
                    Glyph::Dots => unreachable!(),
                };
                let d = paths.iter().map(|path| path_distance(p, path)).fold(f32::INFINITY, f32::min);
                blend(bg, ink, 0.8 - d * w / 24.)
            }
        }
    }
}

pub(super) struct Drawing<'a, S> {
    pub(super) out: &'a mut S,
    pub(super) cache: &'a mut Cache,
    pub(super) m: Metrics,
}
impl<S: Surface> Drawing<'_, S> {
    pub(super) fn mark(&mut self, b: Box2, mark: Mark) -> Result<(), ()> {
        let picture = Picture {
            art: Art::Mark(mark),
            metrics: self.m,
            w: b.w,
            h: b.h,
            selected: false,
            disabled: false,
            captions: false,
        };
        self.out.patch(b, self.cache.get(picture)?)
    }
    pub(super) fn icon(&mut self, g: Glyph, x: i32, y: i32, dip: i32, ink: Rgb, bg: Rgb) -> Result<(), ()> {
        let d = self.m.px(dip);
        self.mark(Box2 { x: x - d / 2, y: y - d / 2, w: d, h: d }, Mark::Icon(g, ink, bg))
    }
    pub(super) fn rounded(&mut self, b: Box2, radius: i32, fill: Rgb, bg: Rgb, top_only: bool) -> Result<(), ()> {
        self.out.fill(b, fill)?;
        let d = self.m.px(radius);
        for right in [false, true] {
            for bottom in [false, true] {
                if bottom && top_only {
                    continue;
                }
                let x = if right { b.x + b.w - d } else { b.x };
                let y = if bottom { b.y + b.h - d } else { b.y };
                self.mark(Box2 { x, y, w: d, h: d }, Mark::Corner { right, bottom, inside: fill, outside: bg })?;
            }
        }
        Ok(())
    }
}

pub(super) fn draw(
    out: &mut impl Surface,
    cache: &mut Cache,
    g: Geometry,
    cell: &CellPaint,
    nav: &Nav,
    disabled: bool,
) -> Result<(), ()> {
    let m = g.metrics;
    let mut d = Drawing { out, cache, m };
    let r = cell.rect;
    let x = r.x;
    let y = r.y;
    let cx = x + r.w / 2;
    let cy = y + r.h / 2;
    let active = cell.selected;
    let text = &cell.text;
    let fg = if disabled { OFF } else { TEXT };
    let soft = if disabled { OFF } else { SOFT };
    match *nav {
        Nav::Preset(part) => d.preset(cell, part, disabled)?,
        Nav::Shelf(tile) => {
            if matches!(tile, super::shelf::Tile::Delete(_)) {
                d.out.fill(Box2 { h: m.px(1), ..r.inset(m.px(12), 0) }, super::painter::EDGE)?;
            }
            d.shelf(g, cell, tile, disabled)?;
        }
        Nav::Receipt(phase, format) => d.receipt(cell, phase, format)?,
        Nav::SavePicture => {
            d.rounded(r, 8, RAISED, CHROME, false)?;
            d.out.label(r, text, fg, 14, 400, Align::Center)?;
        }
        Nav::Export | Nav::PdfBadge(_) => {
            let (glyph, fg) = match *nav {
                Nav::PdfBadge(phase) => (phase.glyph(), if matches!(phase, crate::pdf_export::Phase::Failed { .. }) { WARNING } else { fg }),
                _ => (Glyph::Export, fg),
            };
            let fill = if active { PRESS } else { RAISED };
            let short = r.h == m.px(44);
            let w = m.px(if short { 60 } else if r.w >= m.px(52) { 52 } else { 42 }).min(r.w);
            let h = m.px(if short { 32 } else { 52 });
            let field = Box2 { x: x + (r.w - w) / 2, y: y + (r.h - h) / 2, w, h };
            d.rounded(field, 8, fill, CHROME, false)?;
            if r.w < m.px(50) && matches!(nav, Nav::Export) {
                d.icon(glyph, cx, y + r.h / 2, 20, fg, fill)?;
            } else if short {
                d.out.label(r, text, fg, 14, 600, Align::Center)?;
            } else {
                d.icon(glyph, cx, y + m.px(26), 20, fg, fill)?;
                d.out.label(Box2 { y: y + m.px(40), h: m.px(20), ..r }, text, fg, 12, 600, Align::Center)?;
            }
        }
        Nav::ExportChoice { chip } => {
            let name = cell.subtitle.as_deref().ok_or(())?;
            let fill = if active { PRESS } else { RAISED };
            d.rounded(r, 8, fill, CHROME, false)?;
            let label = r.inset(m.px(12), 0);
            // Only the caption shares its line with the section colour.
            // Round the shared baseline edge once. A compact warning can
            // also reduce a card to its 40-DIP hit target.
            let split = cy + m.px(1);
            let top = (cy - m.px(21)).max(r.y);
            let mut title = Box2 { y: top, h: split - top, ..label };
            if let Some(item) = chip {
                // Match the shelf's section tab: rounded top, square foot.
                let w = m.px(20);
                let chip = Box2 { x: label.x + label.w - w, y: cy - m.px(18), w, h: m.px(16) };
                d.rounded(chip, 5, if disabled { OFF } else { colors(item).0 }, fill, true)?;
                title.w -= w + m.px(8);
            }
            d.out.label(title, text, fg, 14, 600, Align::Left)?;
            let name_line = Box2 { y: split, h: m.px(20).min(r.y + r.h - split), ..label };
            d.out.label(name_line, name, soft, 14, 400, Align::Left)?;
        }
        Nav::Menu => {
            let back = matches!(cell.action, Some(Act::ReturnToPages));
            let ink = if disabled {
                OFF
            } else if matches!(cell.action, Some(Act::Delete | Act::DeleteInk)) {
                super::painter::DANGER
            } else if back {
                TEXT
            } else {
                SOFT
            };
            d.out.label(r.inset(m.px(18), 0), text, ink, 15, if back { 600 } else { 400 }, Align::Left)?;
        }
        Nav::Book(color) => {
            let bg = if active { RAISED } else { CHROME };
            if active {
                d.rounded(
                    Box2 { x: x + m.px(6), y: y + m.px(3), w: r.w - m.px(6), h: m.px(32) },
                    8,
                    bg,
                    CHROME,
                    false,
                )?;
            }
            d.cover(Box2 { x: x + m.px(16), y: y + m.px(8), w: m.px(17), h: m.px(21) }, color, bg)?;
            d.icon(if active { Glyph::Up } else { Glyph::Down }, x + r.w - m.px(16), y + m.px(21), 14, soft, bg)?;
            d.out.label(Box2 { x: x + m.px(42), w: r.w - m.px(72), ..r }, text, fg, 15, 600, Align::Left)?;
        }
        Nav::Tab { color, left, right, .. } => {
            let (open, quiet) = colors(color);
            let quiet_ink = |c| if disabled { mix(CHROME, c, 0.4) } else { c };
            let top = y + m.px(if active { 3 } else { 7 });
            let bottom = g.canvas.y - m.px(3);
            let body = Box2 { y: top, h: bottom - top, ..r };
            d.rounded(body, if active { 9 } else { 8 }, if active { open } else { quiet_ink(quiet) }, CHROME, true)?;
            if active {
                let a = m.px(7);
                for (right, xx, neighbor) in [(false, x - a, left), (true, x + r.w, right)] {
                    d.mark(
                        Box2 { x: xx, y: bottom - a, w: a, h: a },
                        Mark::Foot { right, tab: open, neighbor: quiet_ink(neighbor) },
                    )?;
                }
            }
            d.out.label(
                body.inset(m.px(14), 0),
                text,
                if active {
                    WHITE
                } else if disabled {
                    OFF
                } else {
                    [228, 223, 217]
                },
                15,
                if active { 600 } else { 400 },
                Align::Center,
            )?;
        }
        Nav::Plus => d.icon(Glyph::Plus, cx, y + m.px(21), 18, soft, CHROME)?,
        Nav::Overflow => d.icon(Glyph::Dots, cx, y + m.px(22), 20, soft, CHROME)?,
        Nav::Up | Nav::Down => d.icon(
            if matches!(nav, Nav::Up) { Glyph::Up } else { Glyph::Down },
            cx,
            cy,
            20,
            if cell.action.is_none() { OFF } else { fg },
            CHROME,
        )?,
        Nav::Count => d.out.label(r, text, if active {fg} else {soft}, 14, if active {600} else {400}, Align::Center)?,
        Nav::SheetCount => d.out.label(r, text, soft, 12, 400, Align::Center)?,
        Nav::Sheet { small, right, paper } => d.sheet(cell, small, right, paper)?,
        Nav::List => {
            if active {
                d.rounded(Box2 { y: y + m.px(2), h: m.px(33), ..r }, 8, RAISED, CHROME, false)?;
            }
            d.icon(Glyph::List, cx, y + m.px(19), 20, fg, if active { RAISED } else { CHROME })?;
        }
        Nav::Message => {
            d.out.label(r, text, if cell.role == Role::Warning { WARNING } else { SOFT }, 14, 400, Align::Right)?
        }
        Nav::RowGap(_) => {
            let edge = super::painter::EDGE;
            d.rounded(r, 6, edge, CHROME, false)?;
            d.rounded(r.inset(m.px(1), m.px(1)), 5, CHROME, edge, false)?;
        }
        Nav::Lifted(_, count) => {
            d.rounded(r, 6, super::painter::RIM, CHROME, false)?;
            d.rounded(r.inset(m.px(1), m.px(1)), 5, PRESS, super::painter::RIM, false)?;
            let mut label = r.inset(m.px(12), 0);
            if count > 0 {
                let n = m.px(48);
                d.out.label(Box2 { x: label.x + label.w - n, w: n, ..label }, &format!("+{count}"), SOFT, 14, 600, Align::Right)?;
                label.w -= n;
            }
            d.out.label(label, text, TEXT, 15, 600, Align::Left)?;
        }
        Nav::LiftedTab(_, color) => {
            let edge = (m.px(3) + 1) / 2;
            d.rounded(r, 6, TEXT, CHROME, false)?;
            d.rounded(r.inset(edge, edge), 5, colors(color).0, TEXT, false)?;
            d.out.label(r.inset(m.px(10), 0), text, TEXT, 15, 600, Align::Center)?;
        }
        Nav::DropInto(_) => {
            let edge = m.px(2);
            for x in [r.x, r.x + r.w - edge] { d.out.fill(Box2 { x, w: edge, ..r }, TEXT)?; }
            for y in [r.y, r.y + r.h - edge] { d.out.fill(Box2 { y, h: edge, ..r }, TEXT)?; }
        }
        Nav::RowMenu => {
            d.rounded(r, 6, super::painter::EDGE, PAGE, false)?;
            d.rounded(r.inset(m.px(1), m.px(1)), 5, RAISED, super::painter::EDGE, false)?;
        }
        Nav::New => {
            let wide = r.w > m.px(110);
            let inset = m.px(if wide { 34 } else { 30 });
            d.rounded(r, 8, RAISED, CHROME, false)?;
            d.icon(Glyph::Plus, x + m.px(if wide { 18 } else { 16 }), cy, 18, fg, RAISED)?;
            d.out.label(Box2 { x: x + inset, w: r.w - inset - m.px(2), ..r }, text, fg, 14, 600, Align::Left)?;
        }
        Nav::Fold { folded, raised } => {
            let ink = if raised { fg } else { soft };
            let bg = if raised { PAGE } else { CHROME };
            if folded {
                d.out.label(Box2 { x: x - m.px(8), w: m.px(24), ..r }, text, ink, 12, 400, Align::Right)?;
                d.icon(Glyph::Right, x + m.px(26), cy, 14, ink, bg)?;
            } else {
                d.icon(Glyph::Down, x + m.px(22), cy, 14, ink, bg)?;
            }
        }
        Nav::Page { indent, flag, starred } => {
            if active {
                let full = Box2 { w: g.panel.w, ..r };
                d.out.fill(full, PAGE)?;
                let a = m.px(8);
                for (yy, bottom) in [(y - a, true), (y + r.h, false)] {
                    if yy + a <= g.client().h {
                        d.mark(
                            Box2 { x, y: yy, w: a, h: a },
                            Mark::Corner { right: false, bottom, inside: CHROME, outside: PAGE },
                        )?;
                    }
                }
                d.out.fill(Box2 { x: x + full.w - m.px(4), w: m.px(4), ..r }, if disabled { OFF } else { flag })?;
            }
            let pad = m.px(18 + 18 * indent);
            if indent != 0 {
                let branch = if disabled { super::painter::EDGE } else { OFF };
                let stroke = (m.px(12) + 5) / 10;
                let a = x + pad - m.px(10);
                d.out.fill(Box2 { x: a, y: y + m.px(14), w: stroke, h: m.px(10) }, branch)?;
                d.out.fill(Box2 { x: a, y: y + m.px(24) - stroke, w: m.px(6), h: stroke }, branch)?;
            }
            let mut right = if matches!(cell.action, Some(Act::Put(..))) { 18 } else { 6 };
            if starred {
                right += 18;
                d.icon(Glyph::Star(true), x + r.w - m.px(6), cy, 12, STAR_GOLD, if active { PAGE } else { CHROME })?;
            }
            d.out.label(
                Box2 { x: x + pad, w: r.w - pad - m.px(right), ..r },
                text,
                if active { fg } else { soft },
                15,
                if active { 600 } else { 400 },
                Align::Left,
            )?;
        }
        Nav::Dots => d.icon(Glyph::Dots, cx, cy, 20, if active { fg } else { soft }, PAGE)?,
        Nav::Earlier | Nav::Later => {
            let earlier = matches!(nav, Nav::Earlier);
            let color = if cell.action.is_none() { WARNING } else { soft };
            if cell.action.is_some() {
                d.icon(if earlier { Glyph::Up } else { Glyph::Down }, x + m.px(26), cy, 18, color, CHROME)?;
            }
            let pad = m.px(if x == 0 { 48 } else if cell.action.is_some() { 44 } else { 18 });
            d.out.label(Box2 { x: x + pad, w: r.w - pad - m.px(8), ..r }, text, color, 14, 400, Align::Left)?;
        }
        Nav::Empty => d.out.label(r, text, SOFT, 15, 400, Align::Left)?,
        Nav::Chain { chip: None } => d.out.label(r, text, TEXT, 14, 400, Align::Left)?,
        Nav::Chain { chip: Some(c) } | Nav::EmptySection(c) => {
            let empty = matches!(nav, Nav::EmptySection(_));
            let chip = Box2 { x, y: cy - m.px(7), w: m.px(20), h: m.px(14) };
            d.rounded(chip, 4, colors(c).0, CHROME, !empty)?;
            let pad = m.px(28);
            let label = Box2 { x: x + pad, w: r.w - pad, ..r };
            if empty {
                d.out.label(label, text, TEXT, 15, 600, Align::Left)?;
            } else {
                d.out.label(label, text, SOFT, 14, 400, Align::Left)?;
            }
        }
        Nav::Separator => d.icon(Glyph::Right, cx, cy, 14, OFF, CHROME)?,
    }
    // The feet and section line still identify the paper. Mark the drop
    // destination just once, even when it is hidden behind the dots.
    if matches!(nav, Nav::Tab { destination: true, .. }) || *nav == Nav::Overflow && active {
        let bottom = g.canvas.y - m.px(3);
        d.out.fill(Box2 { x: cx - m.px(14), y: bottom - m.px(4), w: m.px(28), h: m.px(2) }, TEXT)?;
    }
    Ok(())
}

pub(super) fn loss(out: &mut impl Surface, cache: &mut Cache, g: Geometry, cell: &CellPaint) -> Result<(), ()> {
    let m = g.metrics;
    let mut d = Drawing { out, cache, m };
    let r = Box2 { h: cell.rect.h - if g.strip { 0 } else { m.px(3) }, ..cell.rect };
    let cy = r.y + r.h / 2;
    d.out.fill(r, WARN_BG)?;
    d.out.fill(Box2 { w: m.px(4), ..r }, [224, 101, 92])?;
    let ok = if let (Some(mode), Some(Act::Acknowledge(count))) = (cell.subtitle.as_deref(), &cell.action) {
        // Two separate lines, never an ellipsized suffix on the loss message.
        // The cue uses warning chrome, independent of the selected ink colour.
        d.icon(Glyph::Warn, r.x + m.px(18), cy, 20, WHITE, WARN_BG)?;
        let first = Box2 { x: r.x + m.px(34), w: r.w - m.px(94), h: cy - r.y, ..r };
        let second = Box2 { y: cy, h: r.y + r.h - cy, ..first };
        if *count >= 10_000 {
            // Even the largest usize fits: 20 digits plus " strokes".
            d.out.label(first, &format!("{count} strokes"), WHITE, 12, 600, Align::Left)?;
            d.out.label(second, &format!("Not saved · {mode}"), WARNING, 12, 600, Align::Left)?;
        } else {
            d.out.label(first, &cell.text, WHITE, 14, 600, Align::Left)?;
            d.out.label(second, mode, WARNING, 14, 600, Align::Left)?;
        }
        Box2 { x: r.x + r.w - m.px(56), y: cy - m.px(16), w: m.px(48), h: m.px(32) }
    } else {
        d.icon(Glyph::Warn, r.x + m.px(26), cy, 22, WHITE, WARN_BG)?;
        d.out.label(Box2 { x: r.x + m.px(48), w: r.w - m.px(138), ..r }, &cell.text, WHITE, 15, 600, Align::Left)?;
        Box2 { x: r.x + r.w - m.px(84), y: cy - m.px(16), w: m.px(72), h: m.px(32) }
    };
    // Keep the text bounds and reserved button slot stable while the target is unavailable.
    if cell.hide_loss_ok { return Ok(()); }
    d.rounded(ok, 8, [126, 49, 42], WARN_BG, false)?;
    d.out.label(ok, "OK", WHITE, 14, 600, Align::Center)
}
