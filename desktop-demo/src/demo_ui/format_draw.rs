//! CPU paint only: format cells are already laid out and carry their own hit geometry.
use super::{Box2, CellPaint, Kind, Metrics, Paint, Swatch};
use crate::demo_ui::page_paint::Drawing;
use crate::demo_ui::painter::{
    fit_name, Align, Cache, Rgb, Surface, CHROME, EDGE, OFF, PRESS, RAISED, RIM, SOFT, TEXT,
};
use crate::demo_ui::{selection_menu, shapes};

pub(super) fn sample_rect(row: Box2, m: Metrics) -> Box2 {
    let w = m.px(100).min((row.w - m.px(28)).max(1));
    Box2 {
        x: row.x + row.w - m.px(14) - w,
        w,
        ..row.inset(0, m.px(4))
    }
}

fn contrast_below_three(a: Rgb, b: Rgb) -> bool {
    let (a, b) = (shapes::luminance(a), shapes::luminance(b));
    a.max(b) < 3. * a.min(b)
}

fn color(cell: &CellPaint) -> Option<Rgb> {
    match cell.swatch {
        Some(Swatch::Tile(c)) => Some(c),
        _ => None,
    }
}

fn centred(r: Box2, side: i32) -> Box2 {
    Box2 {
        x: r.x + (r.w - side) / 2,
        y: r.y + (r.h - side) / 2,
        w: side,
        h: side,
    }
}

fn disc(
    out: &mut impl Surface,
    m: Metrics,
    at: Box2,
    diameter: i32,
    fill: Rgb,
    bg: Rgb,
    outline: Option<Rgb>,
    selected: bool,
) -> Result<(), ()> {
    // Composite the selection ring and its dark gap in one patch: a second
    // square blit for the disc would cut four holes in the ring.
    let b = centred(at, m.px(if selected { 32 } else { diameter }));
    let r = b.w as f32 / 2.;
    let mut pixels = Vec::with_capacity((b.w * b.h * 4) as usize);
    for y in 0..b.h {
        for x in 0..b.w {
            let distance = (x as f32 + 0.5 - r).hypot(y as f32 + 0.5 - r);
            let edge = r + 0.5 - distance;
            let (base, edge) = if selected {
                let ring = shapes::mix(bg, TEXT, edge);
                let gap = shapes::mix(ring, bg, edge - m.px(1) as f32);
                (gap, edge - m.px(4) as f32)
            } else {
                (bg, edge)
            };
            let c = if let Some(rim) = outline {
                let border = shapes::mix(base, rim, edge);
                shapes::mix(border, fill, edge - m.px(1) as f32)
            } else {
                shapes::mix(base, fill, edge)
            };
            pixels.extend_from_slice(&[c[2], c[1], c[0], 0]);
        }
    }
    out.patch(b, &pixels)
}

fn magnifier(out: &mut impl Surface, m: Metrics, r: Box2) -> Result<(), ()> {
    let side = m.px(18);
    let b = Box2 {
        x: r.x + m.px(14),
        y: r.y + (r.h - side) / 2,
        w: side,
        h: side,
    };
    let scale = m.dpi() as f32 / 96.;
    let mut pixels = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let x = (x as f32 + 0.5) / scale;
            let y = (y as f32 + 0.5) / scale;
            let ring = ((x - 6.5).hypot(y - 7.) - 5.).abs();
            let t = (((x - 10.) + (y - 10.5)) / 8.).clamp(0., 1.);
            let handle = (x - (10. + t * 4.)).hypot(y - (10.5 + t * 4.));
            let c = shapes::mix(RAISED, SOFT, (0.8 - ring.min(handle)) * scale + 0.5);
            pixels.extend_from_slice(&[c[2], c[1], c[0], 0]);
        }
    }
    out.patch(b, &pixels)
}

fn chevron(out: &mut impl Surface, m: Metrics, r: Box2) -> Result<(), ()> {
    let b = Box2 {
        x: r.x + r.w - m.px(24),
        y: r.y + r.h / 2 - m.px(6),
        w: m.px(8),
        h: m.px(12),
    };
    let scale = m.dpi() as f32 / 96.;
    let mut pixels = Vec::with_capacity((b.w * b.h * 4) as usize);
    for y in 0..b.h {
        let y = (y as f32 + 0.5) / scale - 6.;
        for x in 0..b.w {
            let x = (x as f32 + 0.5) / scale;
            let t = ((x - 2. + 4. - y.abs()) / 8.).clamp(0., 1.);
            let distance = (x - (2. + 4. * t)).hypot(y.abs() - (4. - 4. * t));
            let c = shapes::mix(RAISED, SOFT, (0.75 - distance) * scale + 0.5);
            pixels.extend_from_slice(&[c[2], c[1], c[0], 0]);
        }
    }
    out.patch(b, &pixels)
}

fn label(
    out: &mut impl Surface,
    m: Metrics,
    r: Box2,
    text: &str,
    ink: Rgb,
    size: i32,
    align: Align,
) -> Result<(), ()> {
    if r.w <= 0 || text.is_empty() {
        return Ok(());
    }
    let text = fit_name(text, r.w, |s| out.advance_at(s, m, size))?;
    out.label(r, &text, ink, size, 400, align)
}

pub(in crate::demo_ui) fn draw(
    out: &mut impl Surface,
    cache: &mut Cache,
    m: Metrics,
    c: &CellPaint,
    art: &Paint,
    disabled: bool,
) -> Result<(), ()> {
    let r = c.rect;
    if out.clip().is_some_and(|b| {
        r.x >= b.x + b.w || b.x >= r.x + r.w || r.y >= b.y + b.h || b.y >= r.y + r.h
    }) {
        return Ok(());
    }
    let ink = if disabled { OFF } else { TEXT };
    match art {
        Paint::Toolbar(kind) => {
            let captions = !c.text.is_empty() && r.h > m.px(44);
            let bg = if c.selected && !disabled {
                PRESS
            } else {
                CHROME
            };
            if bg == PRESS {
                let y = if r.h >= m.px(68) { m.px(8) } else { m.px(2) };
                Drawing { out, cache, m }.rounded(r.inset(m.px(2), y), 8, bg, CHROME, false)?;
            }
            let icon = if captions {
                Box2 { h: m.px(52), ..r }
            } else {
                r
            };
            if let Some(rgb) = color(c).filter(|_| *kind == Kind::Color) {
                let rgb = if disabled { OFF } else { rgb };
                disc(
                    out,
                    m,
                    icon,
                    18,
                    rgb,
                    bg,
                    (!disabled && contrast_below_three(rgb, bg)).then_some(RIM),
                    false,
                )?;
            } else {
                let value = if *kind == Kind::Combined {
                    "Aa"
                } else {
                    c.subtitle.as_deref().unwrap_or("–")
                };
                label(
                    out,
                    m,
                    icon.inset(m.px(6), 0),
                    value,
                    ink,
                    15,
                    Align::Center,
                )?;
            }
            if captions {
                let cap = Box2 {
                    y: r.y + m.px(40),
                    h: m.px(20),
                    ..r
                };
                out.label(
                    cap,
                    &c.text,
                    if disabled {
                        OFF
                    } else if c.selected && *kind == Kind::Combined {
                        TEXT
                    } else {
                        SOFT
                    },
                    12,
                    400,
                    Align::Center,
                )?;
            }
        }
        Paint::Frame(_) => selection_menu::frame(out, m, r)?,
        Paint::Line if r.y == 0 => out.fill(Box2 { y: m.px(18), h: m.px(32), ..r }, EDGE)?,
        Paint::Line => out.fill(r, EDGE)?,
        Paint::Thumb => Drawing { out, cache, m }.rounded(r, 1, RIM, RAISED, false)?,
        Paint::Search => {
            magnifier(out, m, r)?;
            let x = r.x + m.px(40);
            let labelled = Box2 {
                x: x + m.px(6),
                w: r.x + r.w - x - m.px(18),
                ..r
            };
            let hint = c.text.is_empty();
            let text = if hint { "Search" } else { &c.text };
            label(
                out,
                m,
                labelled,
                text,
                if hint { SOFT } else { ink },
                14,
                Align::Left,
            )?;
            let caret = if hint {
                x
            } else {
                (labelled.x + out.advance_at(text, m, 14)?).min(r.x + r.w - m.px(10))
            };
            out.fill(
                Box2 {
                    x: caret,
                    y: r.y + m.px(13),
                    w: m.px(1),
                    h: m.px(18),
                },
                ink,
            )?;
        }
        Paint::FontRow(patch) => {
            if c.selected && !disabled {
                Drawing { out, cache, m }.rounded(
                    Box2 {
                        w: r.w - m.px(6),
                        ..r.inset(0, m.px(2))
                    },
                    6,
                    PRESS,
                    RAISED,
                    false,
                )?;
            }
            let sample = sample_rect(r, m);
            let name = Box2 {
                x: r.x + m.px(10),
                w: sample.x - r.x - m.px(18),
                ..r
            };
            label(
                out,
                m,
                name,
                &c.text,
                if disabled {
                    OFF
                } else if patch.is_none() {
                    SOFT
                } else {
                    TEXT
                },
                14,
                Align::Left,
            )?;
            if let Some(patch) = patch.as_ref().filter(|_| !disabled) {
                out.patch(sample, &patch.0)?;
            }
        }
        Paint::Swatch => {
            if let Some(rgb) = color(c) {
                let rgb = if disabled { OFF } else { rgb };
                disc(
                    out,
                    m,
                    r,
                    24,
                    rgb,
                    RAISED,
                    contrast_below_three(rgb, RAISED).then_some(RIM),
                    c.selected && !disabled,
                )?;
            }
        }
        Paint::Row | Paint::GroupRow | Paint::Middle => {
            let middle = matches!(art, Paint::Middle);
            if c.selected && !disabled {
                Drawing { out, cache, m }.rounded(
                    r.inset(m.px(4), m.px(2)),
                    6,
                    PRESS,
                    RAISED,
                    false,
                )?;
            }
            let b = r.inset(
                m.px(if middle {
                    8
                } else if matches!(art, Paint::GroupRow) {
                    16
                } else {
                    14
                }),
                0,
            );
            label(
                out,
                m,
                b,
                &c.text,
                if disabled {
                    OFF
                } else if matches!(art, Paint::GroupRow) || c.action.is_none() {
                    SOFT
                } else {
                    TEXT
                },
                14,
                if middle { Align::Center } else { Align::Left },
            )?;
            if matches!(art, Paint::GroupRow) {
                chevron(out, m, r)?;
                if let Some(rgb) = color(c) {
                    let swatch = Box2 {
                        x: r.x + r.w - m.px(58),
                        w: m.px(26),
                        ..r
                    };
                    disc(
                        out,
                        m,
                        swatch,
                        18,
                        rgb,
                        RAISED,
                        contrast_below_three(rgb, RAISED).then_some(RIM),
                        false,
                    )?;
                } else {
                    let v = Box2 {
                        x: r.x + m.px(64),
                        w: r.w - m.px(100),
                        ..r
                    };
                    label(
                        out,
                        m,
                        v,
                        c.subtitle.as_deref().unwrap_or("–"),
                        ink,
                        14,
                        Align::Right,
                    )?;
                }
            }
        }
    }
    Ok(())
}
