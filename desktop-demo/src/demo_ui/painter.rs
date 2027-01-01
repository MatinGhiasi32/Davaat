//! Draw the same chrome in the desktop shell and the offline CPU preview.
use super::band::{Art, Icon};
use super::shapes::Picture;
use super::{Act, Box2, CellPaint, Chrome, Metrics, Role, Swatch};
use nightink::defaults::PAGE;
use std::collections::VecDeque;

pub(crate) type Rgb = [u8; 3];
pub(super) const CHROME: Rgb = [17, 16, 16];
pub(crate) const TEXT: Rgb = [244, 241, 237];
pub(super) const SOFT: Rgb = [184, 178, 171];
pub(super) const OFF: Rgb = [106, 101, 96];
pub(super) const RAISED: Rgb = [41, 39, 38];
pub(super) const PRESS: Rgb = [58, 55, 53];
pub(super) const RIM: Rgb = [138, 133, 128];
pub(super) const DANGER: Rgb = [255, 156, 148];
pub(super) const EDGE: Rgb = [57, 54, 52];
pub(super) const WARNING: Rgb = [255, 201, 163];

/// Native caption attributes in dark mode, caption, text order. Never leave
/// half of a custom theme applied when the system rejects one attribute.
pub(crate) fn caption_colours(contrast: bool, inactive: bool, default: u32, mut set: impl FnMut(usize, u32) -> bool) {
    let colorref = |[r, g, b]: Rgb| u32::from_le_bytes([r, g, b, 0]);
    let theme = [1, colorref(CHROME), colorref(if inactive { RIM } else { TEXT })];
    if !contrast && theme.into_iter().enumerate().all(|(i, value)| set(i, value)) { return; }
    for (i, value) in [0, default, default].into_iter().enumerate() { set(i, value); }
}

// The shell owns the cache across paints. It is not part of scene equality.
#[derive(Default)]
pub(crate) struct Cache(VecDeque<(Picture, Vec<u8>)>, pub(super) super::preset::Preview, super::tray::Motion);
impl Cache {
    pub(crate) fn tray(&mut self) -> &mut super::tray::Motion { &mut self.2 }
    pub(super) fn get(&mut self, picture: Picture) -> Result<&[u8], ()> {
        if let Some(i) = self.0.iter().position(|(key, _)| *key == picture) {
            return Ok(&self.0[i].1);
        }
        let mut pixels = picture.render()?;
        if let Art::Slot(super::band::Tool::Laser(style), paper) = picture.art {
            // Same brush (core, rim, glow) as the settings preview. Keep the
            // sample entirely inside the inset paper, not over the caption.
            let scale = picture.metrics.dpi() as f32 / 96.;
            let brush = crate::demo_lifecycle::laser::paint::Brush::new(style, paper, scale);
            for (i,pixel) in pixels.chunks_exact_mut(4).enumerate() {
                let x = ((i % picture.w as usize) as f32 + 0.5 - picture.w as f32/2.).abs() / scale;
                let y = ((i / picture.w as usize) as f32 + 0.5) / scale - 27.;
                if x < 33. && y.abs() <= 11. {
                    let [r,g,b] = brush.sample(paper,(x-24.).max(0.).hypot(y)*scale);
                    pixel[..3].copy_from_slice(&[b,g,r]);
                }
            }
        }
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
    fn clip(&self) -> Option<Box2> { None }
    /// 15 regular, the append-only name field. CPU test surfaces can supply
    /// stand-in advances; the shell uses the actual selected font.
    fn advance(&mut self, text: &str, m: Metrics) -> Result<i32, ()> {
        Ok(m.px(text.chars().count() as i32 * 8))
    }
    fn advance_at(&mut self, text: &str, m: Metrics, _size: i32) -> Result<i32, ()> { self.advance(text, m) }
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
    // A label or a disabled button still covers paper, even without a hit target.
    pub(crate) fn cells_over(&self, area: Box2) -> impl Iterator<Item = &CellPaint> {
        self.cells.iter().filter(move |cell| {
            let r = cell.rect;
            r.w > 0 && r.h > 0 && r.x < area.x + area.w && area.x < r.x + r.w
                && r.y < area.y + area.h && area.y < r.y + r.h
        })
    }

    /// Never expose the background, gap, rim or bare text before its last
    /// layer. Buffer only the damaged portion of each disjoint control arm.
    /// Ordinary canvas updates (including live ink) still go straight out.
    pub(crate) fn present_layers<T>(&self, clip: Box2,
        mut stage: impl FnMut(Box2) -> Result<T, ()>,
        mut draw: impl FnMut(Box2, bool, Option<&mut T>) -> Result<(), ()>,
        mut copy: impl FnMut(Box2, T) -> Result<(), ()>,
    ) -> Result<(), ()> {
        let g = self.geometry;
        let header = Box2 { h: g.panel.y, ..g.band };
        let heading = Box2 { x: 0, y: g.panel.y, w: g.panel.x, h: g.canvas.y - g.panel.y };
        let shelf = Box2 { x: 0, w: g.canvas.x, ..g.canvas };
        for part in [g.canvas, header, heading, shelf, g.panel] {
            let x = part.x.max(clip.x);
            let y = part.y.max(clip.y);
            let w = (part.x + part.w).min(clip.x + clip.w) - x;
            let h = (part.y + part.h).min(clip.y + clip.h) - y;
            if w <= 0 || h <= 0 { continue; }
            let r = Box2 { x, y, w, h };
            let paper = part == g.canvas;
            if paper && self.cells_over(r).next().is_none() {
                draw(r, true, None)?;
            } else {
                let mut layer = stage(r)?;
                draw(r, paper, Some(&mut layer))?;
                copy(r, layer)?;
            }
        }
        Ok(())
    }

    pub(crate) fn draw(&self, out: &mut impl Surface, cache: &mut Cache) -> Result<(), ()> {
        let g = self.geometry;
        let m = g.metrics;
        if cache.2.active() { cache.2.present(self, std::time::Instant::now()); }
        out.fill(Box2 { h: g.canvas.y, ..g.band }, CHROME)?;
        if g.canvas.x > 0 {
            out.fill(Box2 { x: 0, w: g.canvas.x, ..g.canvas }, CHROME)?;
        }
        if g.panel.w > 0 {
            out.fill(g.panel, CHROME)?;
        }
        if !g.strip {
            out.fill(Box2 { y: g.panel.y - m.px(3), h: m.px(3), ..g.band }, self.section_line.unwrap_or(EDGE))?;
        }
        let loss = self.cells.first().is_some_and(|c| c.role == Role::Loss);
        let captions = self.cells.iter().any(|c| matches!(c.art, Some(Art::Command(Icon::Undo))) && c.rect.w >= m.px(50));
        // A slide updates one exact opaque cell at a time. Avoid doing font
        // measurements, layout or cache work for the whole library on each tick.
        let patch = out.clip().filter(|&r| self.single_tray_cell(r));
        if patch.is_none() && self.has_bitmap && self.cells.iter().any(|c| c.role == Role::HeadingBand) {
            if let Some(patch) = &self.targets.heading_band { out.patch(patch.rect, &patch.pixels)?; }
        }
        for cell in &self.cells {
            if patch.is_some_and(|r| r != cell.rect) { continue; }
            if let (Some(list), Some(area)) = (cell.clip, out.clip()) {
                if area.x < list.x || area.y < list.y || area.x + area.w > list.x + list.w
                    || area.y + area.h > list.y + list.h { continue; }
            }
            if cell.role == Role::HeadingBand { continue; }
            if let Some(Art::Format(art)) = &cell.art {
                super::format::draw(out, cache, m, cell, art, cell.disabled(loss))?;
                continue;
            }
            if super::heading::draw_control(out, cache, m, cell, cell.disabled(loss))? { continue; }
            if cell.nav == Some(super::Nav::Message) && cell.rect.h >= m.px(36) {
                let (bounds, align) = if cell.floating_message(g) {
                    super::selection_menu::frame(out, m, cell.rect)?;
                    (cell.rect.inset(m.px(12), 0), Align::Center)
                } else { (cell.rect, Align::Right) };
                let ink = if cell.role == Role::Warning { WARNING } else { SOFT };
                message_label(out, m, bounds, &cell.text, ink, align)?;
                continue;
            }
            if cell.menu_cell() {
                super::selection_menu::draw(out, cache, m, cell)?;
                continue;
            }
            let r = cell.rect;
            let disabled = cell.disabled(loss);
            if cell.divider_after {
                out.fill(
                    Box2 { x: g.panel.x + m.px(18), w: g.panel.w - m.px(36), y: r.y + r.h + m.px(2), h: m.px(1) },
                    EDGE,
                )?;
            }
            // The switch's corner art survives a modal panel disabling both
            // actions and a passive workspace hold stripping their targets.
            if let Some(Art::Mark(super::page_paint::Mark::Corner { right: outer, inside: fill, .. })) = cell.art {
                let wide = r.w >= m.px(50);
                let radius = if wide { 18 } else { 16 };
                let h = m.px(2 * radius);
                let pill = Box2 { y: (r.h - h) / 2, h, ..r };
                // Each half owns its exact rectangle. The outer corners show
                // chrome, while the inner edge blends into the other half.
                out.fill(pill, fill)?;
                let mut d = super::page_paint::Drawing { out, cache, m };
                let arc = m.px(radius);
                for right in [false, true] {
                    let outside = if right == outer { CHROME } else { RAISED };
                    if outside == fill { continue; }
                    let x = if right { pill.x + pill.w - arc } else { pill.x };
                    for bottom in [false, true] {
                        let y = if bottom { pill.y + pill.h - arc } else { pill.y };
                        d.mark(Box2 { x, y, w: arc, h: arc }, super::page_paint::Mark::Corner {
                            right, bottom, inside: fill, outside,
                        })?;
                    }
                }
                let ink = if disabled { OFF } else if cell.selected { TEXT } else { SOFT };
                out.label(r, &cell.text, ink, if wide { 14 } else { 12 }, if cell.selected { 600 } else { 400 }, Align::Center)?;
            } else if let Some(nav) = &cell.nav {
                if *nav == super::Nav::Menu && cell.selected && !disabled { out.fill(r, PRESS)?; }
                super::page_paint::draw(out, cache, g, cell, nav, disabled)?;
            } else if let Some(art) = &cell.art {
                let captions = captions || r.y == 0 && r.h > m.px(44) && r.w >= m.px(72);
                use super::band::Tool;
                let draw_caption = captions && r.y == 0 && r.h > m.px(44) && matches!(art,
                    Art::Tool(Tool::Room | Tool::Lasso(_) | Tool::Shape(..)) | Art::Command(Icon::PageCuts));
                // Reuse the compact, uncaptioned artwork centred on the common
                // 26 DIP icon baseline. The full cell remains the touch target.
                let image = if draw_caption {
                    let top = if matches!(art, Art::Command(_)) { 4 } else { 5 };
                    Box2 { y: r.y + m.px(top), h: m.px(44), ..r }
                } else { r };
                let pic = Picture {
                    art: art.clone(),
                    metrics: m,
                    w: r.w,
                    h: image.h,
                    selected: cell.selected,
                    disabled,
                    captions: captions && !draw_caption,
                };
                if let Some(frame) = cache.2.pixels(r, &pic) { out.patch(r, frame)?; }
                else { out.patch(image, cache.get(pic)?)?; }
                if matches!(art, Art::ShapeTile(_)) { continue; }
                if draw_caption {
                    let text = if matches!(art, Art::Tool(Tool::Room)) { "Space" } else { &cell.text };
                    let color = if disabled { OFF } else if cell.selected { TEXT } else { SOFT };
                    out.label(Box2 { y: r.y + m.px(40), h: m.px(20), ..r },text,color,12,400,Align::Center)?;
                } else if matches!(art, Art::PaperField) {
                    out.label(r, &cell.text, if disabled { OFF } else { TEXT }, 14,
                        if cell.selected { 600 } else { 400 }, Align::Center)?;
                } else if matches!(art, Art::Write(..) | Art::PaperTile(..)) {
                    let y = if r.h >= m.px(64) { m.px(40) } else { r.h - m.px(21) };
                    let label = Box2 { y: r.y + y, h: m.px(18), ..r };
                    out.label(label, &cell.text, if disabled { OFF } else { TEXT }, 12,
                        if cell.selected { 600 } else { 400 }, Align::Center)?;
                } else if captions && !cell.text.is_empty() && !matches!(art, Art::Tool(_)) {
                    let y = if matches!(art, Art::Slot(..)) { 38 } else { 40 };
                    let color = if disabled {
                        OFF
                    } else if cell.selected {
                        TEXT
                    } else if matches!(art, Art::Command(Icon::Delete)) {
                        DANGER
                    } else {
                        SOFT
                    };
                    out.label(Box2 { y: m.px(y), h: m.px(20), ..r }, &cell.text, color, 12, 400, Align::Center)?;
                }
            } else if matches!(cell.role, Role::SetupTile(_) | Role::SetupButton) {
                setup_card(out, cache, m, cell, disabled)?;
            } else if matches!(cell.role, Role::ShapeHeading | Role::BuildLabel) {
                out.label(r, &cell.text, SOFT, 12, 400, Align::Left)?;
            } else if cell.role == Role::Loss {
                super::page_paint::loss(out, cache, g, cell)?;
            } else {
                if cell.role == Role::Name && cell.selected && !disabled {
                    out.fill(Box2 { x: g.panel.x, w: g.panel.w, ..r }, PAGE)?;
                }
                draw_cell(out, cache, m, cell, disabled)?;
            }
            if cell.swatch == Some(Swatch::ManualCut) && !disabled {
                // The same indicator follows the command into Tools. It is
                // independent of whether the preview itself is currently on.
                let bg = if cell.selected { PRESS } else if cell.art.is_some() { CHROME } else { RAISED };
                let y = if r.h == m.px(44) { 10 } else if captions { 14 } else { 20 };
                let w = m.px(5);
                let dot = Box2 { x: r.x + r.w - m.px(9) - w / 2, y: r.y + m.px(y) - w / 2, w, h: w };
                out.patch(dot, cache.get(Picture { art: Art::CutDot(bg), metrics: m, w, h: w,
                    selected: false, disabled: false, captions: false })?)?;
            }
        }
        if patch.is_none() {
            if let Some(thumb) = self.targets.page_thumb { out.fill(thumb, SOFT)?; }
        }
        self.rail(out)
    }
}

// A short client or a pager can leave less than a full sentence. Use the
// existing height for a second line rather than covering an adjacent command.
fn message_label(out: &mut impl Surface, m: Metrics, r: Box2, text: &str, ink: Rgb, align: Align) -> Result<(), ()> {
    if out.advance_at(text, m, 14)? > r.w {
        let prefix = fit_name(text, r.w, |s| out.advance_at(s, m, 14))?;
        if let Some(split) = prefix.rfind(' ') {
            let h = r.h / 2;
            out.label(Box2 { h, ..r }, &text[..split], ink, 14, 400, align)?;
            return out.label(Box2 { y: r.y + h, h: r.h - h, ..r }, &text[split + 1..], ink, 14, 400, align);
        }
    }
    out.label(r, text, ink, 14, 400, align)
}

fn draw_cell(out: &mut impl Surface, cache: &mut Cache, m: Metrics, cell: &CellPaint, disabled: bool) -> Result<(), ()> {
    let r = cell.rect;
    let selected = cell.selected && !disabled;
    if matches!(cell.role, Role::PaperHeading | Role::PaperTitle) {
        let (color, size, weight) = if cell.role == Role::PaperTitle { (TEXT, 15, 600) } else { (SOFT, 12, 400) };
        return out.label(r, &cell.text, color, size, weight, Align::Left);
    }
    if let Some(Swatch::Paper(color)) = cell.swatch {
        let mut drawing = super::page_paint::Drawing { out, cache, m };
        let mut tile = r;
        if selected {
            drawing.rounded(tile, 6, TEXT, CHROME, false)?;
            tile = tile.inset(m.px(2), m.px(2));
            drawing.rounded(tile, 5, CHROME, TEXT, false)?;
            tile = tile.inset(m.px(2), m.px(2));
        }
        drawing.rounded(tile, 6, RIM, CHROME, false)?;
        tile = tile.inset(m.px(1), m.px(1));
        drawing.rounded(tile, 5, if disabled { OFF } else { color.unwrap_or(RAISED) }, RIM, false)?;
        if color.is_none() && !disabled {
            let side = m.px(26);
            let bounds = Box2 { x: r.x + (r.w - side) / 2, y: r.y + (r.h - side) / 2, w: side, h: side };
            let wedges = [[236, 112, 105], [245, 196, 81], [119, 191, 131], [91, 196, 209], [105, 145, 234], [178, 126, 223]];
            let mut pixels = Vec::with_capacity((side * side * 4) as usize);
            for y in 0..side {
                for x in 0..side {
                    let dx = x as f32 + 0.5 - side as f32 / 2.;
                    let dy = y as f32 + 0.5 - side as f32 / 2.;
                    let sector = (dy.atan2(dx) / std::f32::consts::FRAC_PI_3).floor() as i32;
                    let [r, g, b] = super::shapes::mix(RAISED, wedges[sector.rem_euclid(6) as usize],
                        side as f32 / 2. + 0.5 - dx.hypot(dy));
                    pixels.extend_from_slice(&[b, g, r, 0]);
                }
            }
            out.patch(bounds, &pixels)?;
        }
        return Ok(());
    }
    let name = matches!(cell.role, Role::Name | Role::DisabledName);
    let centered = !name && !matches!(cell.role, Role::Info | Role::Warning)
        && !matches!(cell.action, Some(Act::Jump(super::Jump::FitWidth | super::Jump::Next)));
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
    } else if !disabled && matches!(cell.role, Role::Page | Role::Button) {
        let fill = if selected { PRESS } else { RAISED };
        super::page_paint::Drawing { out, cache, m }.rounded(r.inset(m.px(1), 0), 8, fill, CHROME, false)?;
    } else if selected && !name {
        out.fill(r, PRESS)?;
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
    let weight = if selected || matches!(cell.role, Role::Page)
        || matches!(cell.action, Some(Act::Study(super::study::Command::Done))) { 600 } else { 400 };
    let size = if matches!(cell.action, Some(Act::BrowseShapes(_))) { 12 } else { cell.role.size() };
    out.label(bounds, &cell.text, color, size, weight, if centered { Align::Center } else { Align::Left })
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

    fn tool_picture(tool: Tool, m: Metrics, height: i32, selected: bool) -> Picture {
        Picture {
            art: Art::Tool(tool),
            metrics: m,
            w: m.px(44),
            h: m.px(height),
            selected,
            disabled: false,
            captions: height == 68,
        }
    }

    #[test]
    fn tips_and_barrels_use_the_selected_ink_at_native_size() {
        for dpi in [96, 144, 192, 288] {
            let m = Metrics::new(dpi);
            for (i, color) in [
                (0, [255; 3]), (1, [255, 244, 33]), (2, [62, 120, 248]), (3, [0, 79, 139]),
                (4, [171, 0, 139]), (5, [254, 34, 196]), (6, [14, 216, 62]),
                (7, [231, 18, 37]), (8, [0; 3]), (9, [255, 244, 33]),
            ] {
                let marker = i == 9;
                let pen = Pen {
                    color: PENS[if marker { 1 } else { i }].color,
                    width_mm: if marker { 4. } else { 0.35 },
                    kind: if marker { PenKind::Highlighter } else { PenKind::Pen },
                };
                assert_eq!(super::super::shapes::dim(color), i == 8);
                for selected in [true, false] {
                    let pic = tool_picture(Tool::Pen(pen.clone()), m, 68, selected);
                    let data = pic.render().unwrap();
                    assert_eq!(data.len(), (pic.w * pic.h * 4) as usize);
                    let center = |y| pixel(&data, pic.w, pic.w / 2, y);
                    let tip = m.px(if selected { 62 } else { 48 });
                    assert_eq!(center(0), color);
                    assert_eq!(center(m.px(10)), color);
                    assert_eq!(center(tip - m.px(5)), color);
                    assert_eq!(center(tip + m.px(1)) != CHROME, selected);
                    if marker {
                        // At two DIP the new chisel shows its outline, not the fill.
                        let edge = pixel(&data, pic.w, m.px(18), tip - m.px(2));
                        assert!(edge != CHROME && edge != color);
                        assert_eq!(pixel(&data, pic.w, m.px(18), tip - m.px(4)), color);
                        assert_eq!(pixel(&data, pic.w, m.px(27), tip - m.px(4)) != CHROME, selected);
                        assert_eq!(pixel(&data, pic.w, m.px(27), tip - m.px(2)) != CHROME, selected);
                    }
                }
            }
        }
    }

    #[test]
    fn black_and_white_pens_have_a_sharp_continuous_outline_and_hollow_neck() {
        // Physical pixels; include the odd 55-pixel-wide cell at 125%.
        for (dpi, line, nib, edge) in [(96, 1, 9, 11), (120, 1, 11, 14), (144, 2, 13, 16), (192, 2, 17, 22)] {
            let m = Metrics::new(dpi);
            let mid = m.px(44) / 2;
            let tip = m.px(48);
            let cut = tip - m.px(23);
            for color in [[255; 3], [0; 3]] {
                let pen = Pen { color, width_mm: 0.35, kind: PenKind::Pen };
                let pic = tool_picture(Tool::Pen(pen), m, 68, false);
                let data = pic.render().unwrap();
                let at = |x, y| pixel(&data, pic.w, x, y);
                assert_eq!(at(edge - 1, 0), CHROME);
                for x in edge..edge + line {
                    assert_eq!(at(x, 0), TEXT);
                }
                assert_eq!(at(edge + line, 0), color);
                assert_eq!(at(mid, cut - line - 1), color);
                for y in cut - line..cut {
                    assert_eq!(at(mid, y), TEXT);
                }
                for y in cut..tip - nib - line {
                    assert_eq!(at(mid, y), CHROME);
                    // Sum fractional line coverage on one side. The curved edge
                    // projects slightly wider than its perpendicular weight.
                    let red: i32 = (0..mid).map(|x| i32::from(at(x, y)[0] - CHROME[0])).sum();
                    let width = red as f32 / f32::from(TEXT[0] - CHROME[0]);
                    assert!((width - line as f32).abs() < 0.4, "{dpi} dpi, row {y}: {width}");
                }
                for y in 1..tip {
                    // On the page-colour pen only the outline can connect rows.
                    assert!((0..mid).all(|x| at(x, y) == at(pic.w - 1 - x, y)));
                    assert!((1..mid).any(|x| at(x, y)[0] > 100 && (x - 1..=x + 1).any(|u| at(u, y - 1)[0] > 100)));
                }
            }
        }
    }

    #[test]
    fn hanging_tools_reach_the_tip_in_both_bands_and_show_the_eraser_mode() {
        for dpi in [96, 144, 192] {
            let m = Metrics::new(dpi);
            for (height, selected, level) in [(68, false, 48), (68, true, 62), (44, false, 32), (44, true, 40)] {
                let tip = m.px(level);
                let color = PENS[1].color;
                let pen = Pen { color, width_mm: 0.35, kind: PenKind::Pen };
                let marker = Pen { color, width_mm: 4., kind: PenKind::Highlighter };
                for tool in [Tool::Pen(pen), Tool::Pen(marker), Tool::Eraser(false), Tool::Eraser(true)] {
                    let pic = tool_picture(tool.clone(), m, height, selected);
                    let data = pic.render().unwrap();
                    let center = |y| pixel(&data, pic.w, pic.w / 2, y);
                    let last = (0..pic.h).rfind(|&y| (0..pic.w).any(|x| pixel(&data, pic.w, x, y)[0] > 80));
                    assert_eq!(last, Some(tip - 1));
                    if let Tool::Eraser(whole) = tool {
                        assert_eq!(center(0), [100, 97, 94]);
                        assert_eq!(center(tip - m.px(5)), [154, 78, 170]);
                        let marked = |x| (m.px(13)..m.px(20)).any(|h| pixel(&data, pic.w, m.px(x), tip - h) != CHROME);
                        assert!(marked(17) && marked(27));
                        assert_eq!(marked(22), whole);
                    } else {
                        assert_eq!(center(0), color);
                        assert_eq!(center(tip - m.px(5)), color);
                    }
                }
            }
        }
    }

    #[test]
    fn write_and_shape_slot_cache_the_pen_but_picker_and_command_stay_neutral() {
        use crate::shape_tool::Shape::Rectangle;
        let mut cache = Cache::default();
        for dpi in [96, 120, 192] {
            let m = Metrics::new(dpi);
            let mut shown = |art, width, height| {
                let pic = Picture { art, metrics: m, w: m.px(width), h: m.px(height),
                    selected: true, disabled: false, captions: height == 68 };
                cache.get(pic).unwrap().chunks_exact(4).map(|p| [p[2], p[1], p[0]]).collect::<Vec<_>>()
            };
            let picker = shown(Art::ShapeTile(Rectangle), 40, 44);
            let mut neutral = None;
            for (kind, color, expected) in [
                (PenKind::Pen, [0, 79, 139], [0, 79, 139]),
                (PenKind::Pen, [0, 79, 138], [0, 79, 138]),
                (PenKind::Pen, [117, 191, 255], [117, 191, 255]),
                (PenKind::Highlighter, [0, 79, 139], [0, 36, 63]),
                (PenKind::Highlighter, [112, 118, 128], [50, 53, 58]), // #707680 at 45% over paper
                (PenKind::Pen, [255; 3], [255; 3]),
                (PenKind::Pen, PAGE, PAGE),
            ] {
                let pen = Pen { kind, color, width_mm: 2. };
                let shape = Tool::Shape(Some(Rectangle), pen.clone());
                let command = shown(Art::Tool(shape.clone()), 40, 44);
                if let Some(previous) = &neutral { assert_eq!(previous, &command); }
                neutral = Some(command);
                let slot = shown(Art::Slot(shape, PAGE), 84, 68);
                if color == [112, 118, 128] {
                    let ordinary = shown(Art::Slot(Tool::Pen(pen.clone()), PAGE), 84, 68);
                    assert!(ordinary.contains(&expected));
                    assert!(ordinary.iter().all(|p| p[0] <= expected[0]), "unexpected ordinary marker rim");
                }
                let write = shown(Art::Write(Rectangle, pen, PAGE), 40, 44);
                assert_ne!(write, picker);
                for pixels in [&write, &slot] {
                    assert!(pixels.contains(&expected));
                    if color == PAGE || color == [112, 118, 128] {
                        assert!(pixels.iter().any(|p| p[0] > 100), "missing cue rim for {color:?} at {dpi}");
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
                color: PENS[if marker { 1 } else { 3 }].color,
                width_mm: if marker { 4. } else { 2. },
                kind: if marker { PenKind::Highlighter } else { PenKind::Pen },
            };
            let pic = Picture {
                art: Art::Slot(Tool::Pen(pen.clone()), PAGE),
                metrics: m,
                w: m.px(84),
                h: m.px(68),
                selected: false,
                disabled: false,
                captions: true,
            };
            let pixels = cache.get(pic.clone()).unwrap();
            let sample = |y| pixel(pixels, pic.w, pic.w / 2, y);
            assert_eq!(sample(m.px(28)), if marker { [115, 110, 15] } else { [0, 79, 139] });
            let span = (m.px(16)..m.px(39)).filter(|&y| sample(y) != PAGE).count() as i32;
            let expected = if marker { m.px(14) } else { m.px(8) };
            assert!((span - expected).abs() <= 2);
            let address = pixels.as_ptr();
            assert_eq!(cache.get(pic).unwrap().as_ptr(), address);
        }
        assert_eq!(cache.0.len(), 2);

        // A marker can match the paper exactly. Only its edge should stand out.
        let pen = Pen { kind: PenKind::Highlighter, color: RAISED, width_mm: 4. };
        assert_eq!(crate::demo_ui::preset::sample_ink(&pen, RAISED), (RAISED, true));
        let pic = Picture { art: Art::Slot(Tool::Pen(pen), RAISED), metrics: m, w: m.px(84), h: m.px(68),
            selected: false, disabled: false, captions: true };
        let bytes = cache.get(pic.clone()).unwrap();
        let center = |y| pixel(bytes, pic.w, pic.w / 2, y);
        assert_eq!(center(m.px(28)), RAISED);
        assert!((m.px(16)..m.px(40)).any(|y| center(y) == RIM));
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
        // A wider section name can shift the popup over the canvas. A field
        // or header clip alone cannot erase the old popup or prove its new hits.
        if painted != current || g != next.geometry || !self.has_bitmap || !next.has_bitmap
            || self.cells_over(g.canvas).ne(next.cells_over(g.canvas))
        {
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
            // Clearing a whole arm before drawing its rows flashes an empty shelf on
            // each keystroke. A fixed name field paints entirely inside its own box.
            // A clipped-name replacement may also enable or disable its Done button.
            let start = damage.len();
            let changed = next.cells.iter().filter(inside).any(|cell| {
                use super::{Nav, shelf::Tile};
                let Some(old) = previous.next() else { return true };
                if old.same_picture(cell) { return false; }
                // Within one slot only the lifted card moves. Include its old
                // position so the newly exposed label/gap is restored too.
                if old.nav == cell.nav && matches!(cell.nav, Some(Nav::Lifted(..) | Nav::LiftedTab(..))) {
                    let (a, b) = (old.rect, cell.rect);
                    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
                    damage.push(Box2 { x, y, w: (a.x + a.w).max(b.x + b.w) - x, h: (a.y + a.h).max(b.y + b.h) - y });
                    return false;
                }
                if old.rect == cell.rect && old.nav == cell.nav && !old.divider_after && !cell.divider_after
                    && matches!(cell.nav, Some(Nav::Shelf(Tile::Field(_) | Tile::Done(_))))
                {
                    damage.push(cell.rect);
                    return false;
                }
                true
            }) || previous.next().is_some();
            if loss(self) != loss(next) || area == header && self.section_line != next.section_line
                || area == g.panel && self.targets.page_thumb != next.targets.page_thumb || changed {
                damage.truncate(start);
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

/// The badge belongs to the canvas, not the toolbar or its command map.
pub(crate) fn room_colors(paper: Rgb) -> (Rgb, Rgb) {
    use super::shapes::{luminance, mix};
    if luminance(paper) > 0.25 { (mix(paper, CHROME, 0.08), CHROME) }
    else { (crate::demo_bitmap::ROOM_GROUND, TEXT) }
}

pub(crate) fn room_label(out: &mut impl Surface, cache: &mut Cache, g: super::Geometry, (y, lines): (i32, i32)) -> Result<(), ()> {
    let n = lines.unsigned_abs();
    let unit = if n == 1 { "line" } else { "lines" };
    let text = if lines < 0 { format!("up to {n} {unit} less") } else { format!("{n} {unit}") };
    let m = g.metrics;
    // Explicit Show can leave only 80 DIP of canvas in a snapped window.
    let (text, w) = {
        let width = out.advance_at(&text, m, 14)? + m.px(20);
        if width <= g.canvas.w { (text, width) } else {
            let short = if lines < 0 { format!("≤{n} less") } else { format!("{lines:+}") };
            let width = out.advance_at(&short, m, 14)? + m.px(20);
            if width > g.canvas.w { return Ok(()); }
            (short, width)
        }
    };
    let badge = Box2 { x: g.canvas.x + (g.canvas.w - w) / 2, y: g.canvas.y + y - m.px(12), w, h: m.px(24) };
    super::page_paint::Drawing { out, cache, m }.rounded(badge, 6, CHROME, crate::demo_bitmap::ROOM_GROUND, false)?;
    out.label(badge, &text, TEXT, 14, 600, Align::Center)
}

fn setup_card(out: &mut impl Surface, cache: &mut Cache, m: Metrics, cell: &CellPaint, disabled: bool) -> Result<(), ()> {
    use super::page_paint::Drawing;
    use nightink::demo_bridge::PageSetup;
    let mut d = Drawing { out, cache, m };
    let r = cell.rect;
    let ink = if disabled { OFF } else { TEXT };
    let soft = if disabled { OFF } else { SOFT };
    let Role::SetupTile(choice) = cell.role else {
        let caption = r.h > m.px(44) && r.w >= m.px(72);
        let bg = if cell.selected { PRESS } else { CHROME };
        if cell.selected {
            let (inset, radius) = if caption { (8, 8) } else { (2, 6) };
            d.rounded(r.inset(m.px(2), m.px(inset)), radius, bg, CHROME, false)?;
        }
        // Four arrows, also used in the Infinite tile.
        let cx = r.x + r.w / 2;
        let cy = r.y + if caption { m.px(24) } else { r.h / 2 };
        for (glyph, x, y) in [
            (super::page_paint::Glyph::Up, 0, -8), (super::page_paint::Glyph::Down, 0, 8),
            (super::page_paint::Glyph::Left, -8, 0), (super::page_paint::Glyph::Right, 8, 0),
        ] { d.icon(glyph, cx + m.px(x), cy + m.px(y), 12, ink, bg)?; }
        if caption { d.out.label(Box2 { y: r.y + m.px(40), h: m.px(20), ..r }, &cell.text, soft, 12, 400, Align::Center)?; }
        return Ok(());
    };
    let bg = if cell.selected { PRESS } else { RAISED };
    if cell.selected {
        d.rounded(r, 8, ink, CHROME, false)?;
        d.rounded(r.inset(m.px(2), m.px(2)), 6, bg, ink, false)?;
    } else { d.rounded(r, 8, bg, CHROME, false)?; }
    if r.w < m.px(200) {
        let title = match choice {
            PageSetup::Left if r.w < m.px(100) => "LTR",
            PageSetup::Right if r.w < m.px(100) => "RTL",
            _ => &cell.text,
        };
        return d.out.label(r, title, ink, 14, 600, Align::Center);
    }
    let cy = r.y + r.h / 2;
    let text = Box2 { x: r.x + m.px(74), y: cy - m.px(19), w: r.w - m.px(78), h: m.px(20) };
    d.out.label(text, &cell.text, ink, 15, 600, Align::Left)?;
    d.out.label(Box2 { y: cy, ..text }, cell.subtitle.as_deref().unwrap_or(""), soft, 12, 400, Align::Left)?;
    let cx = r.x + m.px(37);
    let h = m.px(48).min(r.h - m.px(8));
    let w = m.px(56);
    let sheet = Box2 { x: cx - w / 2, y: cy - h / 2, w, h };
    let infinite = choice == PageSetup::Infinite;
    let right = choice == PageSetup::Right;
    let paper = if infinite { bg } else { CHROME };
    if !infinite {
        d.rounded(sheet, 4, soft, bg, false)?;
        d.rounded(sheet.inset(m.px(1), m.px(1)), 3, paper, soft, false)?;
    }
    for y in [-12, 0, 12] {
        let line = Box2 { y: cy + m.px(y), h: m.px(1), ..sheet };
        d.out.fill(line.inset(m.px(if infinite { 0 } else { 4 }), 0), RIM)?;
    }
    use super::page_paint::Glyph;
    if infinite {
        for (glyph, x, y) in [(Glyph::Up, 0, -11), (Glyph::Down, 0, 11), (Glyph::Left, -16, 0), (Glyph::Right, 16, 0)] {
            d.icon(glyph, cx + m.px(x), cy + m.px(y), 16, ink, paper)?;
        }
    } else {
        let x = cx + m.px(if right { 17 } else { -17 });
        d.out.fill(Box2 { x, w: m.px(2), ..sheet }.inset(0, m.px(3)), [201, 140, 113])?;
        d.icon(if right { Glyph::Left } else { Glyph::Right }, cx, cy, 22, ink, paper)?;
    }
    Ok(())
}

#[test]
fn title39_native_colours_restore_all_defaults_on_contrast_or_failure() {
    for inactive in [false, true] {
        for contrast in [false, true] {
            for failure in [None, Some(0), Some(1), Some(2)] {
                let mut writes = vec![];
                caption_colours(contrast, inactive, u32::MAX, |i, value| {
                    writes.push((i, value));
                    Some(i) != failure
                });
                let defaults = [(0, 0), (1, u32::MAX), (2, u32::MAX)];
                if contrast { assert_eq!(writes, defaults); }
                else if failure.is_some() { assert!(writes.ends_with(&defaults)); }
                else { assert_eq!(writes, [(0, 1), (1, 0x00101011), (2, if inactive { 0x0080858a } else { 0x00edf1f4 })]); }
            }
        }
    }
}

#[test]
fn title39_frame_preserves_light_paper_and_long_warning_wraps() {
    #[derive(Default)]
    struct Probe { fills: Vec<(Box2, Rgb)>, labels: Vec<String> }
    impl Surface for Probe {
        fn fill(&mut self, r: Box2, color: Rgb) -> Result<(), ()> { self.fills.push((r, color)); Ok(()) }
        fn patch(&mut self, _: Box2, _: &[u8]) -> Result<(), ()> { unreachable!() }
        fn label(&mut self, _: Box2, text: &str, color: Rgb, size: i32, weight: i32, align: Align) -> Result<(), ()> {
            assert_eq!((color, size, weight, align), (WARNING, 14, 400, Align::Center));
            self.labels.push(text.to_owned());
            Ok(())
        }
    }
    for dpi in [96, 120, 192, 288] {
        let m = Metrics::new(dpi);
        let r = Box2 { x: 0, y: 0, w: m.px(304), h: m.px(36) };
        let mut probe = Probe::default();
        super::selection_menu::frame(&mut probe, m, r).unwrap();
        let pixel = |x: i32, y: i32| probe.fills.iter().rev().find(|(b, _)| b.contains(x.into(), y.into())).map(|(_, c)| *c);
        for x in [0, r.w - 1] {
            for y in [0, r.h - 1] { assert_eq!(pixel(x, y), None); }
            assert_eq!(pixel(x, r.h / 2), Some(EDGE));
        }
        assert_eq!(pixel(r.w / 2, 0), Some(EDGE));
        assert_eq!(pixel(r.w / 2, m.px(1)), Some(RAISED));
        let text = crate::demo_lifecycle::SAVE_UNCONFIRMED;
        message_label(&mut probe, m, r.inset(m.px(12), 0), text, WARNING, Align::Center).unwrap();
        assert_eq!(probe.labels.len(), 2);
        assert_eq!(probe.labels.join(" "), text);
    }
}
