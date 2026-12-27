//! Draw the same chrome in the desktop shell and the offline CPU preview.
use super::band::{Art, Icon};
use super::shapes::Picture;
use super::{Act, Box2, CellPaint, Chrome, Metrics, Role, Swatch};
use nightink::defaults::PAGE;
use std::collections::VecDeque;

pub(crate) type Rgb = [u8; 3];
pub(super) const CHROME: Rgb = [17, 16, 16];
pub(super) const TEXT: Rgb = [244, 241, 237];
pub(super) const SOFT: Rgb = [184, 178, 171];
pub(super) const OFF: Rgb = [106, 101, 96];
pub(super) const RAISED: Rgb = [41, 39, 38];
pub(super) const PRESS: Rgb = [58, 55, 53];
pub(super) const RIM: Rgb = [138, 133, 128];
pub(super) const DANGER: Rgb = [255, 156, 148];
pub(super) const EDGE: Rgb = [57, 54, 52];
pub(super) const WARNING: Rgb = [255, 201, 163];

// The shell owns the cache across paints. It is not part of scene equality.
#[derive(Default)]
pub(crate) struct Cache(VecDeque<(Picture, Vec<u8>)>);
impl Cache {
    pub(super) fn get(&mut self, picture: Picture) -> Result<&[u8], ()> {
        if let Some(i) = self.0.iter().position(|(key, _)| *key == picture) {
            return Ok(&self.0[i].1);
        }
        let pixels = picture.render()?;
        if self.0.len() == 64 {
            self.0.pop_front();
        }
        self.0.push_back((picture, pixels));
        Ok(&self.0.back().unwrap().1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Align {
    Left,
    Center,
    Right,
    Field { rtl: bool },
}
impl Align {
    pub(crate) fn rtl(self, text: &str) -> bool {
        match self {
            Self::Field { rtl } => rtl,
            _ => nightink::library::name_is_rtl(text),
        }
    }
}

/// A failed native measurement is not a long string. Abort this paint;
/// ellipsizing it or shrinking a field would prove a fabricated layout.
pub(crate) fn measured(ok: bool, width: i32) -> Result<i32, ()> {
    (ok && width >= 0).then_some(width).ok_or(())
}

/// The ellipsis belongs to the logical end. DT_RTLREADING places that end
/// on the left of a Persian label without changing the list alignment.
pub(crate) fn fit_name(text: &str, room: i32, mut width: impl FnMut(&str) -> Result<i32, ()>) -> Result<String, ()> {
    if width(text)? <= room {
        return Ok(text.into());
    }
    let mut bounds: Vec<_> = text.char_indices().map(|(i, _)| i).collect();
    let mut prefix = text.to_owned();
    while bounds.len() > 1 {
        let i = bounds.len() / 2;
        let mut candidate = text[..bounds[i]].to_owned();
        candidate.push('…');
        if width(&candidate)? <= room {
            bounds.drain(..i);
        } else {
            bounds.truncate(i);
        }
    }
    prefix.truncate(bounds.first().copied().unwrap_or(0));
    prefix.push('…');
    Ok(prefix)
}

pub(crate) trait Surface {
    /// 15 regular, the append-only name field. CPU test surfaces can supply
    /// stand-in advances; the shell uses the actual selected font.
    fn advance(&mut self, text: &str, m: Metrics) -> Result<i32, ()> {
        Ok(m.px(text.chars().count() as i32 * 8))
    }
    fn fill(&mut self, bounds: Box2, color: Rgb) -> Result<(), ()>;
    fn patch(&mut self, bounds: Box2, pixels: &[u8]) -> Result<(), ()>;
    fn label(&mut self, bounds: Box2, text: &str, color: Rgb, size: i32, weight: i32, align: Align) -> Result<(), ()>;
}

impl Box2 {
    pub(super) fn inset(self, x: i32, y: i32) -> Self {
        Self { x: self.x + x, y: self.y + y, w: self.w - 2 * x, h: self.h - 2 * y }
    }
}

impl Chrome {
    pub(crate) fn draw(&self, out: &mut impl Surface, cache: &mut Cache) -> Result<(), ()> {
        let g = self.geometry;
        let m = g.metrics;
        out.fill(Box2 { h: g.canvas.y, ..g.band }, CHROME)?;
        if g.canvas.x > 0 {
            out.fill(Box2 { x: 0, w: g.canvas.x, ..g.canvas }, CHROME)?;
        }
        if g.panel.w > 0 {
            out.fill(g.panel, CHROME)?;
        }
        if !g.strip {
            out.fill(Box2 { y: g.canvas.y - m.px(3), h: m.px(3), ..g.band }, self.section_line.unwrap_or(EDGE))?;
        }
        let loss = self.cells.first().is_some_and(|c| c.role == Role::Loss);
        let captions = self.cells.iter().any(|c| matches!(c.art, Some(Art::Slot(_))));
        for cell in &self.cells {
            let r = cell.rect;
            let disabled = cell.disabled(loss);
            if cell.divider_after {
                out.fill(
                    Box2 { x: g.panel.x + m.px(18), w: g.panel.w - m.px(36), y: r.y + r.h + m.px(2), h: m.px(1) },
                    EDGE,
                )?;
            }
            if let Some(nav) = &cell.nav {
                super::page_paint::draw(out, cache, g, cell, nav, disabled)?;
            } else if let Some(art) = &cell.art {
                let pic = Picture {
                    art: art.clone(),
                    metrics: m,
                    w: r.w,
                    h: r.h,
                    selected: cell.selected,
                    disabled,
                    captions,
                };
                out.patch(r, cache.get(pic)?)?;
                if captions && !cell.text.is_empty() && !matches!(art, Art::Tool(_)) {
                    let y = if matches!(art, Art::Slot(_)) { 38 } else { 40 };
                    let color = if disabled {
                        OFF
                    } else if matches!(art, Art::Command(Icon::Delete)) {
                        DANGER
                    } else {
                        SOFT
                    };
                    out.label(Box2 { y: m.px(y), h: m.px(20), ..r }, &cell.text, color, 12, 400, Align::Center)?;
                }
            } else if cell.role == Role::Loss {
                super::page_paint::loss(out, cache, g, cell)?;
            } else {
                if cell.role == Role::Name && cell.selected && !disabled {
                    out.fill(Box2 { x: g.panel.x, w: g.panel.w, ..r }, PAGE)?;
                }
                draw_cell(out, m, cell, disabled)?;
            }
        }
        Ok(())
    }
}

fn draw_cell(out: &mut impl Surface, m: Metrics, cell: &CellPaint, disabled: bool) -> Result<(), ()> {
    let r = cell.rect;
    let selected = cell.selected && !disabled;
    let name = matches!(cell.role, Role::Name | Role::DisabledName);
    let centered = !name && !matches!(cell.role, Role::Info | Role::Warning);
    let mut bounds = r.inset(
        m.px(if centered {
            2
        } else if name {
            10
        } else {
            6
        }),
        0,
    );
    if let Some(Swatch::Tile(color)) = cell.swatch.filter(|_| !disabled) {
        if selected {
            out.fill(r, TEXT)?;
        }
        let mut tile = r.inset(m.px(2), m.px(2));
        if cell.swatch_rim() {
            out.fill(tile, RIM)?;
            tile = tile.inset(m.px(1), m.px(1));
        }
        out.fill(tile, color)?;
        if cell.text.is_empty() {
            return Ok(());
        }
        let half = m.px(3 + 4 * cell.text.chars().count() as i32).min(r.w / 2 - m.px(2));
        bounds = r.inset(r.w / 2 - half, m.px(9));
        out.fill(bounds, CHROME)?;
    } else if selected && !name {
        out.fill(r, PRESS)?;
    } else if !disabled && matches!(cell.role, Role::Page | Role::Button) {
        out.fill(r.inset(m.px(1), 0), RAISED)?;
    }
    if cell.text.is_empty() {
        return Ok(());
    }
    let color = if disabled {
        OFF
    } else if matches!(cell.action, Some(Act::Delete | Act::DeleteInk)) {
        DANGER
    } else if cell.role == Role::Warning {
        WARNING
    } else if !selected && matches!(cell.role, Role::Info | Role::Name | Role::Quiet) {
        SOFT
    } else {
        TEXT
    };
    let weight = if selected || matches!(cell.role, Role::Page) { 600 } else { 400 };
    out.label(bounds, &cell.text, color, cell.role.size(), weight, if centered { Align::Center } else { Align::Left })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_ui::band::Tool;
    use nightink::defaults::PENS;
    use nightink::model::{Pen, PenKind};

    fn pixel(bytes: &[u8], w: i32, x: i32, y: i32) -> Rgb {
        let i = (4 * (y * w + x)) as usize;
        [bytes[i + 2], bytes[i + 1], bytes[i]]
    }

    #[test]
    fn tips_barrels_and_rims_use_the_selected_ink_at_native_size() {
        for dpi in [96, 144, 192, 288] {
            let m = Metrics::new(dpi);
            for i in [3, 7, 8, 9] {
                let marker = i == 9;
                let color = PENS[if marker { 1 } else { i }].color;
                let pen = Pen {
                    color,
                    width_mm: if marker { 4. } else { 0.35 },
                    kind: if marker { PenKind::Highlighter } else { PenKind::Pen },
                };
                assert_eq!(super::super::shapes::dim(color), i == 8);
                for selected in [true, false] {
                    let pic = Picture {
                        art: Art::Tool(Tool::Pen(pen.clone())),
                        metrics: m,
                        w: m.px(44),
                        h: m.px(68),
                        selected,
                        disabled: false,
                        captions: true,
                    };
                    let data = pic.render().unwrap();
                    assert_eq!(data.len(), (pic.w * pic.h * 4) as usize);
                    let center = |y| pixel(&data, pic.w, pic.w / 2, y);
                    let tip = m.px(if selected { 66 } else { 50 });
                    assert_ne!(center(0), CHROME);
                    assert_eq!(center(m.px(10)), color);
                    assert_eq!(center(tip - m.px(5)), color);
                    assert_eq!(center(tip + m.px(1)), CHROME);
                    if marker {
                        assert_eq!(pixel(&data, pic.w, m.px(18), tip - m.px(2)), color);
                        assert_eq!(pixel(&data, pic.w, m.px(26), tip - m.px(2)), CHROME);
                    }
                }
            }
        }
    }

    #[test]
    fn slot_is_opaque_and_preserves_marker_blend_and_line_width() {
        let m = Metrics::new(192);
        let mut cache = Cache::default();
        for marker in [false, true] {
            let pen = Pen {
                color: PENS[1].color,
                width_mm: if marker { 4. } else { 2. },
                kind: if marker { PenKind::Highlighter } else { PenKind::Pen },
            };
            let pic = Picture {
                art: Art::Slot(Tool::Pen(pen.clone())),
                metrics: m,
                w: m.px(84),
                h: m.px(68),
                selected: false,
                disabled: false,
                captions: true,
            };
            let pixels = cache.get(pic.clone()).unwrap();
            let sample = |y| pixel(pixels, pic.w, pic.w / 2, y);
            assert_eq!(sample(m.px(28)), if marker { [132, 127, 31] } else { pen.color });
            let span = (m.px(12)..m.px(42)).filter(|&y| sample(y) != RAISED).count() as i32;
            let expected = if marker { m.px(14) } else { m.px(8) };
            assert!((span - expected).abs() <= 2);
            let address = pixels.as_ptr();
            assert_eq!(cache.get(pic).unwrap().as_ptr(), address);
        }
        assert_eq!(cache.0.len(), 2);
    }
}

impl Chrome {
    /// A local choice on an unchanged, already proved page can replace just
    /// the differing arms of the chrome. A complex bounding rectangle could
    /// include the whole sheet, so each arm needs its own simple clip proof.
    pub(crate) fn repairs(
        &self,
        next: &Chrome,
        painted: Option<nightink::model::Rect>,
        current: Option<nightink::model::Rect>,
    ) -> Option<Vec<Box2>> {
        let g = self.geometry;
        // Selection is baked into the paper bitmap, not the controls.
        if painted != current || g != next.geometry || !self.has_bitmap || !next.has_bitmap {
            return None;
        }
        let header = Box2 { h: g.canvas.y, ..g.band };
        let shelf = Box2 { x: 0, w: g.canvas.x, ..g.canvas };
        let loss = |scene: &Chrome| scene.cells.first().is_some_and(|c| c.role == Role::Loss);
        let mut damage = vec![];
        for area in [header, shelf, g.panel] {
            if area.w == 0 {
                continue;
            }
            let inside = |c: &&CellPaint| area.contains(c.rect.x.into(), c.rect.y.into());
            let mut previous = self.cells.iter().filter(inside);
            let changed =
                next.cells.iter().filter(inside).any(|cell| previous.next().is_none_or(|old| !old.same_picture(cell)))
                    || previous.next().is_some();
            if loss(self) != loss(next) || area == header && self.section_line != next.section_line || changed {
                damage.push(area);
            }
        }
        // Even when every control pixel matches, changed commands need a
        // fresh receipt. PanelPaint::set retains the unchanged control arms.
        if damage.is_empty() && self != next {
            return None;
        }
        Some(damage)
    }
}

// A local batch leaves the same paper receipt in place. Every clip must
// finish before its commands enter the same history as a full repaint.
impl super::paint::PanelPaint {
    pub(crate) fn present_repairs(
        &self,
        scene: &Chrome,
        regions: &[Box2],
        mut copy: impl FnMut(Box2) -> bool,
        clock: impl FnOnce() -> u64,
    ) -> bool {
        let Some(tag) = self.get() else { return false };
        for &region in regions {
            if !copy(region) || self.get() != Some(tag) {
                self.clear();
                return false;
            }
        }
        if !regions.is_empty() {
            self.presented_commands(scene, clock);
        }
        true
    }
}
