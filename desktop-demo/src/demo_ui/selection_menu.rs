//! A selection is still owned by Life. The menu contributes ordinary, receipt-bound
//! command cells to the end of the scene; neither it nor its draft enters the bitmap.
use super::page_paint::Drawing;
use super::painter::*;
use super::preset::{rgb, PEN_COLORS};
use super::{Act, Box2, CellPaint, Chrome, Geometry, Metrics, PenPalette, Role, Swatch};
use crate::demo_adapter::DesktopPort;
use crate::demo_lifecycle::{Life, Port, SelectionAction};
use crate::demo_view::Viewport;
use crate::shape_tool::{Drawing as ShapeDrawing, Shape};
use super::band::Art;
use super::shape_picker::GROUPS;
use nightink::demo_bridge::SelectedInk;
use nightink::model::Rect;

#[derive(Default, Clone, Copy)]
pub(crate) struct State {
    picker: Picker,
    page: usize,
}

#[derive(Default, Clone, Copy, PartialEq)]
pub(crate) enum Picker {
    #[default]
    Main,
    Custom,
    ShapeTypes,
    Fine(Rgb),
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Command {
    Show(Picker),
    Back,
    More(usize),
    Step(usize, i8),
    Apply(Rgb),
    Cut,
    ChangeType(Shape),
    Width(bool),
    Dash,
}

impl Command {
    pub(crate) fn apply(self, life: &mut Life<impl DesktopPort>, sequence: impl FnOnce() -> u32) {
        if life.selection.is_none() { return; }
        match self {
            Self::Back => {
                let picker = if matches!(life.selection_menu.picker, Picker::Fine(_)) { Picker::Custom } else { Picker::Main };
                life.selection_menu = State { picker, page: 0 };
            }
            Self::Show(picker) => life.selection_menu = State { picker, page: 0 },
            Self::More(page) => life.selection_menu.page = page,
            Self::Step(k, delta) => if let Picker::Fine(c) = &mut life.selection_menu.picker {
                c[k] = c[k].saturating_add_signed(delta);
            },
            Self::Apply(color) => life.selection_action(SelectionAction::MenuColor(color)),
            Self::Cut => life.selection_action(SelectionAction::MenuCut(sequence())),
            Self::ChangeType(_) | Self::Width(_) | Self::Dash => {
                let Some(mut drawing) = life.selected_drawing() else { return };
                match self {
                    Self::ChangeType(kind) if group(drawing.kind).contains(&kind) => {
                        life.selection_menu = State::default();
                        if kind == drawing.kind { return; }
                        drawing.set_kind(kind);
                    }
                    Self::Width(wider) => drawing.step_width(wider),
                    Self::Dash => drawing.toggle_dash(),
                    _ => return,
                }
                life.adjust_shape(drawing);
            }
        }
    }
}

fn group(kind: Shape) -> &'static [Shape] {
    GROUPS.iter().find(|(_, kinds)| kinds.contains(&kind)).map_or(&[], |(_, kinds)| *kinds)
}

struct Button {
    text: String,
    action: Option<Act>,
    color: Option<Rgb>,
}
fn button(text: &str, action: Act) -> Button {
    Button { text: text.into(), action: Some(action), color: None }
}
fn command(text: &str, cmd: Command) -> Button { button(text, Act::SelectionMenu(cmd)) }
fn swatch(color: Rgb) -> Button {
    Button { color: Some(color), ..command("", Command::Apply(color)) }
}

// Split rows, never shrink a target. Narrow columns can leave as little as 80 DIP.
fn rows(pens: &PenPalette, ink: SelectedInk, picker: Picker, columns: usize, words: usize, shape: Option<ShapeDrawing>) -> Vec<Vec<Button>> {
    use Command::*;
    use Picker::*;
    let mut rows = Vec::new();
    let mut add = |buttons: Vec<Button>, n: usize| {
        let mut buttons = buttons.into_iter();
        while buttons.len() > 0 { rows.push(buttons.by_ref().take(n).collect()); }
    };
    match picker {
        Main => {
            if ink != SelectedInk::Pictures {
                let mut colors = Vec::new();
                for pen in pens.presets() {
                    if !colors.contains(&pen.color) { colors.push(pen.color); }
                    if colors.len() == 13 { break; }
                }
                let mut cells: Vec<_> = colors.into_iter().map(swatch).collect();
                cells.push(command("Custom", Show(Custom)));
                add(cells, columns);
            }
            if let Some(drawing) = shape {
                let mm = format!("{:.2}", drawing.width_pt * 25.4 / 72.);
                let label = format!("{} mm", mm.trim_end_matches('0').trim_end_matches('.'));
                add(vec![command(drawing.kind.label(), Show(ShapeTypes)), command("−", Width(false)),
                    Button { text: label, color: None, action: None }, command("+", Width(true)),
                    command(if columns >= 6 { "Dashed" } else { "Dash" }, Dash)], columns);
            }
            add(vec![
                button("Copy", Act::CopyInk),
                command("Cut", Cut),
                button("Duplicate", Act::DuplicateInk),
                button("Delete", Act::DeleteInk),
            ], words);
        }
        ShapeTypes => {
            add(vec![command("Back", Back)], 1);
            if let Some(drawing) = shape {
                add(group(drawing.kind).iter().map(|&kind| command(kind.label(), ChangeType(kind))).collect(), columns);
            }
        }
        Custom => {
            add(vec![command("Back", Back)], 1);
            add(PEN_COLORS.into_iter().map(|n| swatch(rgb(n))).collect(), columns);
            let start = match ink { SelectedInk::Solid(c) => c, _ => pens.active_pen().color };
            add(vec![command("Fine colour", Show(Fine(start)))], 1);
        }
        Fine(color) => {
            add(vec![command("Back", Back), Button { text: String::new(), color: Some(color), action: None },
                command("Done", Apply(color))], columns);
            for (k, name) in ["R", "G", "B"].into_iter().enumerate() {
                let label = Button { text: format!("{name} {}", color[k]), color: None, action: None };
                let step = |delta| command(&format!("{delta:+}"), Step(k, delta));
                if columns >= 5 {
                    add(vec![step(-16), step(-1), label, step(1), step(16)], 5);
                } else {
                    add(vec![label], 1);
                    add(vec![step(-16), step(-1), step(1), step(16)], columns);
                }
            }
        }
    }
    rows
}

/// The page's origin can move to either side. Both page coordinates and the
/// outline are already in writing space; only translate and zoom, never mirror.
fn position(g: Geometry, view: Viewport, outline: Rect, w: i32, h: i32) -> Option<Box2> {
    let (c, m) = (g.canvas, g.metrics);
    let x = |v| c.x + ((f64::from(v) - view.scroll_x_pt()) * view.scale()).round() as i32;
    let y = |v| c.y + ((f64::from(v) - view.scroll_y_pt()) * view.scale()).round() as i32;
    let (l, r, t, b) = (x(outline.x0), x(outline.x1), y(outline.y0), y(outline.y1));
    if l >= c.x + c.w || t >= c.y + c.h || r < c.x || b < c.y { return None; }
    let mx = m.px(8).min((c.w - w) / 2);
    let my = m.px(8).min((c.h - h) / 2);
    let (left, right) = (c.x + mx, c.x + c.w - w - mx);
    let (top, bottom) = (c.y + my, c.y + c.h - h - my);
    let cx = ((l + r - w) / 2).clamp(left, right);
    let cy = ((t + b - h) / 2).clamp(top, bottom);
    let gap = m.px(12);
    let (x, y) = if t - gap - h >= top { (cx, t - gap - h) }
        else if b + m.px(20) <= bottom { (cx, b + m.px(20)) }
        else if r + gap <= right { (r + gap, cy) }
        else if l - gap - w >= left { (l - gap - w, cy) }
        // If only the preferred gap doesn't fit, still leave the selection clear.
        else if t - h >= top { (cx, top) }
        else if b <= bottom { (cx, bottom) }
        else if r <= right { (right, cy) }
        else if l - w >= left { (left, cy) }
        else { (c.x + (c.w - w) / 2, (c.y + gap).min(bottom)) };
    Some(Box2 { x, y, w, h })
}

impl Chrome {
    pub(crate) fn menu_rect(&self) -> Option<Box2> {
        self.cells.iter().rev().take_while(|c| c.menu_cell()).find(|c| c.role == Role::SelectionFrame).map(|c| c.rect)
    }

    pub(crate) fn menu_press(&mut self, index: usize, down: bool) -> Option<Box2> {
        let cell = self.cells.get_mut(index)?;
        let role = if down { Role::SelectionPressed } else { Role::SelectionButton };
        if !cell.menu_cell() || cell.action.is_none() || cell.role == role { return None; }
        cell.role = role;
        Some(cell.rect)
    }

    pub(crate) fn hide_selection_menu(&mut self) {
        while self.cells.last().is_some_and(CellPaint::menu_cell) { self.cells.pop(); }
    }

    pub(crate) fn selection_menu(&mut self, life: &Life<impl Port>, pens: &PenPalette, outline: Option<(Rect, bool)>) {
        self.hide_selection_menu();
        let Some((outline, false)) = outline else { return };
        if self.targets.ink.as_ref().is_none_or(|ids| ids.is_empty()) || life.selection.is_none()
            || self.targets.form.is_some() || !self.has_bitmap || life.editing_overlay() || life.lost_strokes() != 0
        { return; }
        self.layout_with_shape(life.viewport(), outline, pens, life.selected_ink, life.selection_menu, life.selected_drawing());
    }

    #[cfg(test)]
    fn layout_menu(&mut self, view: Viewport, outline: Rect, pens: &PenPalette, ink: SelectedInk, state: State) {
        self.layout_with_shape(view, outline, pens, ink, state, None);
    }

    fn layout_with_shape(&mut self, view: Viewport, outline: Rect, pens: &PenPalette, ink: SelectedInk, state: State,
        shape: Option<ShapeDrawing>) {
        let (c, m) = (self.geometry.canvas, self.geometry.metrics);
        let step = m.px(44);
        let pad = m.px(6).min((c.h - 2 * step) / 2).max(0);
        let w = m.px(if c.w >= m.px(336) { 320 } else { 276 }).min(c.w - 2 * m.px(8));
        let inner = w - 2 * pad;
        if inner < step || c.h < 2 * (step + pad) { return; }
        let columns = (inner / step) as usize;
        let words = (inner / m.px(64)).clamp(1, 4) as usize;
        let rows = rows(pens, ink, state.picker, columns, words, shape);
        let room = (c.h - 2 * (m.px(8) + pad)) / step;
        let limit = room.max(2) as usize;
        let paged = rows.len() > limit;
        let take = if paged { limit - 1 } else { rows.len() };
        let pages = rows.len().div_ceil(take);
        let page = state.page.min(pages - 1);
        let mut shown: Vec<_> = rows.into_iter().skip(page * take).take(take).collect();
        if paged {
            let next = (page + 1) % pages;
            shown.push(vec![command(if next == 0 { "First" } else { "More" }, Command::More(next))]);
        }
        let h = step * shown.len() as i32 + 2 * pad;
        let Some(frame) = position(self.geometry, view, outline, w, h) else { return };
        self.add(frame, "", Role::SelectionFrame, None);
        for (i, row) in shown.into_iter().enumerate() {
            let y = frame.y + pad + i as i32 * step;
            let colors = row.iter().all(|b| b.color.is_some() || matches!(b.action, Some(Act::SelectionMenu(Command::Show(Picker::Custom)))));
            let count = row.len() as i32;
            let options = count == 5 && matches!(row[0].action, Some(Act::SelectionMenu(Command::Show(Picker::ShapeTypes))));
            let edge = |j: i32| frame.x + pad + if colors { j * step }
                else if options && columns >= 6 {
                    // Seven cells wide: 2 for type, 3 for width, 2 for Dash.
                    // On six cells use an icon alone for the type.
                    if j == 0 { 0 } else if j == count { inner } else { inner - (6-j)*step }
                } else { j * inner / count };
            for (j, b) in row.into_iter().enumerate() {
                let x = edge(j as i32);
                let rect = Box2 { x, y, w: edge(j as i32 + 1) - x, h: step };
                let cell = self.add(rect, b.text, Role::SelectionButton, b.action);
                if let (Some(d), Some(Act::SelectionMenu(action))) = (shape, cell.action.as_ref()) {
                    match *action {
                        Command::Show(Picker::ShapeTypes) => cell.art = Some(Art::ShapeTile(d.kind)),
                        Command::ChangeType(kind) => {
                            cell.art = Some(Art::ShapeTile(kind));
                            cell.selected = kind == d.kind;
                        }
                        Command::Dash => cell.selected = d.form.dashed,
                        _ => {}
                    }
                }
                cell.swatch = b.color.map(Swatch::Tile);
                cell.selected |= b.color.is_some_and(|c| ink == SelectedInk::Solid(c) && cell.action.is_some());
            }
        }
    }
}

impl CellPaint {
    pub(crate) fn menu_cell(&self) -> bool {
        matches!(self.role, Role::SelectionFrame | Role::SelectionButton | Role::SelectionPressed)
    }
}

/// Keep the paper visible outside the arcs. Opaque CHROME corner patches
/// look like little black squares on light paper. Paint only the covered spans.
pub(super) fn frame(out: &mut impl Surface, m: Metrics, r: Box2) -> Result<(), ()> {
    let edge = m.px(1);
    for (bounds, radius, color) in [(r, m.px(8), EDGE), (r.inset(edge, edge), m.px(8) - edge, RAISED)] {
        let radius = radius.min(bounds.w / 2).min(bounds.h / 2);
        if bounds.h > radius * 2 { out.fill(bounds.inset(0, radius), color)?; }
        for row in 0..radius {
            let dy = (radius - row) as f32 - 0.5;
            let inset = radius - ((radius * radius) as f32 - dy * dy).sqrt().round() as i32;
            for y in [bounds.y + row, bounds.y + bounds.h - row - 1] {
                out.fill(Box2 { y, h: 1, ..bounds.inset(inset, 0) }, color)?;
            }
        }
    }
    Ok(())
}

pub(super) fn draw(out: &mut impl Surface, cache: &mut Cache, m: Metrics, cell: &CellPaint) -> Result<(), ()> {
    let r = cell.rect;
    if cell.role == Role::SelectionFrame { return frame(out, m, r); }
    let mut d = Drawing { out, cache, m };
    let pressed = cell.role == Role::SelectionPressed;
    if let Some(art @ Art::ShapeTile(_)) = &cell.art {
        let popup = matches!(cell.action, Some(Act::SelectionMenu(Command::Show(Picker::ShapeTypes))));
        let icon = Box2 { w: r.w.min(m.px(44)), ..r };
        let icon = Box2 { x: r.x + (r.w - icon.w) / 2 - if popup && r.w >= m.px(64) { m.px(8) } else { 0 }, ..icon };
        let pic = super::shapes::Picture { art: art.clone(), metrics: m, w: icon.w, h: icon.h,
            selected: pressed || cell.selected, disabled: false, captions: false };
        d.out.patch(icon, d.cache.get(pic)?)?;
        if popup && r.w >= m.px(64) {
            d.out.label(Box2 { x: icon.x + icon.w, w: m.px(16), ..r }, "▾", TEXT, 12, 400, Align::Center)?;
        }
        return Ok(());
    }
    let bg = if pressed || cell.selected && matches!(cell.action, Some(Act::SelectionMenu(Command::Dash))) { PRESS } else { RAISED };
    if bg != RAISED { d.rounded(r, 6, bg, RAISED, false)?; }
    if matches!(cell.action, Some(Act::CopyInk | Act::CutInk | Act::DeleteInk | Act::DuplicateInk | Act::SelectionMenu(Command::Cut))) {
        d.out.fill(Box2 { h: m.px(1), ..r }, EDGE)?;
    }
    if let Some(Swatch::Tile(color)) = cell.swatch {
        return disc(d.out, m, r, bg, Some(color), cell.selected);
    }
    if matches!(cell.action, Some(Act::SelectionMenu(Command::Show(Picker::Custom)))) {
        return disc(d.out, m, r, bg, None, false);
    }
    let color = if matches!(cell.action, Some(Act::DeleteInk)) { DANGER } else { TEXT };
    let size = if r.w < m.px(68) { 12 } else { 14 };
    d.out.label(r, &cell.text, color, size, 400, Align::Center)
}

// Paint each disc and its concentric rings in one opaque patch. Stacking
// rectangular corner patches would overwrite the outer circle at the diagonals.
fn disc(out: &mut impl Surface, m: Metrics, r: Box2, bg: Rgb, color: Option<Rgb>, active: bool) -> Result<(), ()> {
    use super::shapes::mix;
    let colors = [0xE71225, 0xFFBA31, 0xFFF421, 0x0ED83E, 0x3E78F8, 0xAB008B];
    let size = m.px(if active { 36 } else { 30 });
    let scale = m.dpi() as f32 / 96.;
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    let center = size as f32 * 0.5;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 + 0.5 - center;
            let dy = y as f32 + 0.5 - center;
            let d = dx.hypot(dy);
            let mut base = bg;
            if active { base = mix(base, TEXT, scale + 0.5 - (d - 16. * scale).abs()); }
            let fill = if let Some(c) = color {
                base = mix(base, RIM, 14. * scale - d + 0.5);
                c
            } else {
                let index = (dy.atan2(dx) * 3. / std::f32::consts::PI + 3.) as usize % 6;
                rgb(colors[index])
            };
            let [r, g, b] = mix(base, fill, 13. * scale - d + 0.5);
            pixels.extend([b, g, r, 0]);
        }
    }
    out.patch(Box2 { x: r.x + (r.w - size) / 2, y: r.y + (r.h - size) / 2, w: size, h: size }, &pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_ui::paint::PanelPaint;

    #[test]
    fn cpu_disc_has_raw_rgb_two_rings_and_clean_corners_on_light_or_dark_paper() {
        #[derive(Default)]
        struct Pixels(Vec<u8>);
        impl Surface for Pixels {
            fn fill(&mut self, _: Box2, _: Rgb) -> Result<(), ()> { unreachable!() }
            fn label(&mut self, _: Box2, _: &str, _: Rgb, _: i32, _: i32, _: Align) -> Result<(), ()> { unreachable!() }
            fn patch(&mut self, r: Box2, data: &[u8]) -> Result<(), ()> {
                assert_eq!(r.w, r.h);
                assert_eq!(data.len(), (r.w * r.h * 4) as usize);
                self.0 = data.to_owned();
                Ok(())
            }
        }
        let mut pixels = Pixels::default();
        let r = Box2 { x: 0, y: 0, w: 88, h: 88 };
        let m = Metrics::new(192);
        let color = [0, 79, 139];
        disc(&mut pixels, m, r, RAISED, Some(color), true).unwrap();
        let at = |x: usize, y: usize| {
            let i: usize = ((36 + y) * 72 + 36 + x) * 4;
            [pixels.0[i + 2], pixels.0[i + 1], pixels.0[i]]
        };
        assert_eq!(at(0, 0), color);
        assert_eq!(at(24, 0), color);
        assert_eq!(at(26, 0), RIM);
        assert_eq!(at(28, 0), RAISED);
        assert_eq!(at(31, 0), TEXT);
        assert_eq!(at(28, 28), RAISED);
        disc(&mut pixels, m, r, PRESS, None, false).unwrap();
        for [r, g, b] in [0xE71225, 0xFFBA31, 0xFFF421, 0x0ED83E, 0x3E78F8, 0xAB008B].map(rgb) {
            assert!(pixels.0.chunks_exact(4).any(|p| p == [b, g, r, 0]));
        }
    }

    fn empty(g: Geometry) -> Chrome {
        Chrome { targets: Default::default(), section_line: None, geometry: g, cells: vec![], has_bitmap: true }
    }

    fn inside(outer: Box2, r: Box2) -> bool {
        r.x >= outer.x && r.y >= outer.y && r.x + r.w <= outer.x + outer.w && r.y + r.h <= outer.y + outer.h
    }

    #[test]
    fn above_below_sides_and_full_page_fallback_include_the_shelf_and_signed_zoom() {
        let m = Metrics::new(96);
        let mut g = Geometry::with_list(m, 1300, 800, false, false).unwrap();
        g.canvas.x = 280;
        g.canvas.w = 1020;
        let v = Viewport::with_offset(2., -400., -100.).unwrap();
        let relative = |a, b| {
            let p = position(g, v, Rect::new(a, b), 320, 144)?;
            assert!(inside(g.canvas.inset(8, 8), p));
            Some((p.x - g.canvas.x, p.y - g.canvas.y))
        };
        assert_eq!(relative((-200., 40.), (-100., 80.)), Some((340, 124)));
        assert_eq!(relative((-200., -80.), (-100., -50.)), Some((340, 120)));
        assert_eq!(relative((-370., -100.), (-300., 200.)), Some((212, 228)));
        assert_eq!(relative((0., -100.), (90., 200.)), Some((468, 228)));
        assert_eq!(relative((-450., -120.), (180., 330.)), Some((350, 12)));
        assert_eq!(relative((-510., -120.), (-480., -100.)), None);
        assert_eq!(relative((-300., 300.), (40., 330.)), None);
    }

    #[test]
    fn preset_order_ring_picture_only_and_custom_grid() {
        let m = Metrics::new(96);
        let g = Geometry::layout(m, 1100, 880, false).unwrap();
        let pens = PenPalette::default();
        let color = pens.presets()[3].color;
        let mut scene = empty(g);
        let outline = Rect::new((210., 380.), (370., 520.));
        for (ink, picker, count, marked) in [
            (SelectedInk::Pictures, Picker::Main, 0, 0),
            (SelectedInk::Mixed, Picker::Main, 9, 0),
            (SelectedInk::Solid(color), Picker::Main, 9, 1),
            (SelectedInk::Solid(color), Picker::Custom, 24, 1),
        ] {
            scene.layout_menu(Viewport::new(1., 0.).unwrap(), outline, &pens, ink, State { picker, page: 0 });
            let frame = scene.menu_rect().unwrap();
            assert_eq!(frame.w, 320);
            let chips: Vec<_> = scene.cells.iter().filter_map(|cell| match cell.swatch { Some(Swatch::Tile(c)) => Some(c), _ => None }).collect();
            assert_eq!(chips.len(), count);
            assert_eq!(scene.cells.iter().filter(|cell| cell.selected).count(), marked);
            if count == 0 { assert_eq!(scene.cells.len(), 5); }
            if count == 9 { assert!(chips.iter().zip(pens.presets()).all(|(c, p)| *c == p.color)); }
            if count == 24 { assert_eq!(chips, PEN_COLORS.map(rgb)); }
            for (i, cell) in scene.cells.iter().enumerate().skip(1) {
                let r = cell.rect;
                assert!(inside(frame, r));
                assert_eq!(scene.hit((r.x+1).into(), (r.y+1).into()), Some(i));
                if cell.swatch.is_some() { assert_eq!((r.w, r.h), (44, 44)); }
                if cell.text == "Copy" { assert_eq!((r.w, r.h), (77, 44)); }
            }
            scene.check_menu_layer_and_close();
            assert!(scene.cells.is_empty());
        }
    }

    #[test]
    fn shape_options_insert_one_row_and_only_offer_the_selected_group() {
        use crate::ink::{Sample, Stroke};
        let s = Stroke { color: [3;3], width_pt: 2., highlighter: false,
            samples: vec![Sample { x: 20., y: 30., p: 0.5 }, Sample { x: 220., y: 160., p: 0.5 }] };
        let pens = PenPalette::default();
        for (width, strip) in [(320,true),(1200,true)] {
            let g = Geometry::layout(Metrics::new(96), width, 730, strip).unwrap();
            for (_, kinds) in GROUPS {
                let shape = kinds[0].prepare(&s, 1., (0.,0.), crate::demo_view::PAGE_WIDTH_PT).unwrap();
                let mut scene = empty(g);
                let view = Viewport::new(1.,0.).unwrap();
                let b = Rect::new((30.,40.),(110.,180.));
                scene.layout_with_shape(view, b, &pens, SelectedInk::Mixed, State::default(), Some(shape));
                let row = scene.cells.iter().find(|c| matches!(c.action, Some(Act::SelectionMenu(Command::Dash)))).unwrap().rect.y;
                assert_eq!(scene.cells.iter().filter(|c| c.rect.y == row).count(), 5);
                assert!(scene.cells.iter().filter(|c| c.action.is_some()).all(|c| c.rect.w >= 44 && c.rect.h >= 44));
                scene.check_menu_layer_and_close();
                scene.layout_with_shape(view, b, &pens, SelectedInk::Mixed, State { picker: Picker::ShapeTypes, page: 0 }, Some(shape));
                let shown: Vec<_> = scene.cells.iter().filter_map(|c| match c.action {
                    Some(Act::SelectionMenu(Command::ChangeType(kind))) => Some(kind), _ => None,
                }).collect();
                assert_eq!(shown, kinds);
                scene.check_menu_layer_and_close();
            }
        }
    }

    #[test]
    fn narrow_picker_and_actions_are_all_reachable_with_full_size_targets() {
        let mut pens = vec![PenPalette::default().active_pen().clone(); 16];
        for (i, p) in pens.iter_mut().enumerate() { p.color = [i as u8; 3]; }
        let pens = PenPalette::new(pens, 15).unwrap();
        for dpi in [96, 120, 144, 192, 288] {
            let m = Metrics::new(dpi);
            for (w, h, strip) in [(320, 180, false), (320, 232, false), (320, 232, true), (480, 530, false), (320, 700, true), (1440, 800, false)] {
                let g = Geometry::layout(m, m.px(w), m.px(h), strip).unwrap();
                for picker in [Picker::Main, Picker::Custom, Picker::Fine([0, 77, 255])] {
                    let mut state = State { picker, page: 0 };
                    let mut actions = Vec::new();
                    for _ in 0..32 {
                        let mut scene = empty(g);
                        scene.layout_menu(Viewport::new(1., 0.).unwrap(), Rect::new((10., 10.), (25., 35.)), &pens, SelectedInk::Mixed, state);
                        let frame = scene.menu_rect().unwrap();
                        assert!(inside(g.canvas, frame));
                        if w == 320 && strip { assert_eq!(frame.w, m.px(276)); }
                        let mut next = 0;
                        for (i, c) in scene.cells.iter().enumerate().skip(1) {
                            let r = c.rect;
                            assert!(inside(frame, r) && r.w >= m.px(44) && r.h >= m.px(44));
                            let Some(a) = &c.action else { continue };
                            assert_eq!(scene.hit((r.x+1).into(), (r.y+1).into()), Some(i));
                            if let Act::SelectionMenu(Command::More(page)) = a { next = *page; }
                            else { actions.push(a.clone()); }
                        }
                        if next == 0 { break; }
                        state.page = next;
                    }
                    match picker {
                        Picker::Main => {
                            assert_eq!(actions.len(), 13 + 1 + 4);
                            assert!(actions.ends_with(&[Act::CopyInk, Act::SelectionMenu(Command::Cut), Act::DuplicateInk, Act::DeleteInk]));
                        }
                        Picker::Custom => assert_eq!(actions.len(), 26),
                        Picker::Fine(_) => assert_eq!(actions.len(), 14),
                        Picker::ShapeTypes => unreachable!(),
                    }
                }
            }
        }
    }

    #[test]
    fn whole_panel_blocks_ink_and_changed_ids_and_retired_pixels_are_guarded() {
        let g = Geometry::layout(Metrics::new(96), 780, 720, true).unwrap();
        let mut scene = empty(g);
        scene.targets.ink = Some(vec![1].into());
        scene.layout_menu(Viewport::new(1., 0.).unwrap(), Rect::new((70., 80.), (170., 120.)), &PenPalette::default(), SelectedInk::Mixed, State::default());
        let frame = scene.menu_rect().unwrap();
        let proof = PanelPaint::default();
        proof.presented_commands(&scene, || 500);
        let x = f64::from(frame.x + 1);
        let y = f64::from(frame.y + 1);
        assert!(proof.menu_input(x, y, false, 501) && scene.hit(x, y).is_none());
        assert!(!proof.menu_input(x, y, true, 501)); // already dragging on paper
        assert!(!proof.menu_input(x - 2., y, false, 501));
        assert_eq!(proof.command_index(&scene, 1, Some(701), || 710), Some(1));
        scene.targets.ink = Some(vec![2].into());
        proof.presented_commands(&scene, || 720);
        assert_eq!(proof.command_index(&scene, 1, Some(810), || 950), None);
        assert_eq!(proof.command_index(&scene, 1, Some(930), || 950), Some(1));
        assert!(scene.menu_press(1, true).is_some());
        assert_eq!(scene.cells[1].role, Role::SelectionPressed);
        assert!(scene.menu_press(1, false).is_some());
        scene.hide_selection_menu();
        proof.presented_commands(&scene, || 1000);
        assert!(proof.menu_input(x, y, false, 1199));
        assert!(!proof.menu_input(x, y, false, 1200));
    }
}
