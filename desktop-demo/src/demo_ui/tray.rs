//! Draw tray decoration and motion. Neither position nor glow changes a hit.
use super::band::{Art, Icon, Tool};
use super::painter::{Surface, Rgb, CHROME, EDGE, TEXT};
use super::shapes::{luminance, mix};
use super::{Act, Box2, CellPaint, Chrome, Geometry, shapes::Picture};
use std::time::{Duration, Instant};

// `luminance` already includes the 0.05 contrast offset. Solve in display
// space, the same space mix() uses for the actual pixels.
fn light(color: Rgb) -> (Rgb, f32) {
    let solve = |a, b, goal| {
        let (mut lo, mut hi) = (0., 1.);
        for _ in 0..12 {
            let mid = (lo + hi) / 2.;
            if luminance(mix(a, b, mid)) < goal { lo = mid; } else { hi = mid; }
        }
        hi
    };
    let color = if luminance(color) < 0.23 { mix(color, TEXT, solve(color, TEXT, 0.23)) } else { color };
    (color, solve(CHROME, color, luminance(CHROME) * 1.6))
}

/// Minimum distance to the actual chisel, shoulders, neck, etc. Each row
/// contributes one horizontal interval. Stop searching at the current best.
pub(super) fn glow(bytes: &mut [u8], width: i32, spans: &[(i32, i32)], scale: f32, color: Rgb, amount: f32) {
    let (color, strength) = light(color);
    let radius = 7. * scale;
    let reach = radius.ceil() as i32;
    for (row, &(left, right)) in spans.iter().enumerate() {
        let y = row as i32;
        for x in (0..left).chain((right + 1).max(left)..width) {
            let mut best = (reach + 1).pow(2);
            for offset in 0..=reach {
                if offset * offset >= best { break; }
                for yy in [y - offset, y + offset] {
                    let Some(&(l, r)) = spans.get(yy as usize) else { continue };
                    if l <= r {
                        let dx = (l - x).max(x - r).max(0);
                        best = best.min(dx * dx + offset * offset);
                    }
                }
            }
            let distance = (best as f32).sqrt() - 0.5;
            if distance >= radius { continue; }
            let alpha = strength * amount * (1. - distance / radius).powi(2);
            let i = ((y * width + x) * 4) as usize;
            let [r, g, b] = mix([bytes[i + 2], bytes[i + 1], bytes[i]], color, alpha);
            bytes[i..i+3].copy_from_slice(&[b, g, r]);
        }
    }
}

impl Chrome {
    pub(super) fn single_tray_cell(&self, clip: Box2) -> bool {
        if clip.y != 0 || clip.h != self.geometry.band.h { return false; }
        let mut cells = self.cells_over(clip);
        cells.next().is_some_and(|c| c.rect == clip && item(self, c).is_some()) && cells.next().is_none()
    }

    pub(super) fn rail(&self, out: &mut impl Surface) -> Result<(), ()> {
        let m = self.geometry.metrics;
        let band = self.geometry.band;
        let cells = || self.cells.iter().filter(|c| c.rect.y == 0 && c.rect.h == band.h);
        let Some(eraser) = cells().find(|c| matches!(c.art, Some(Art::Tool(Tool::Eraser(_))))) else { return Ok(()) };
        let start = eraser.rect.x - m.px(4);
        let end = cells().filter(|c| c.role == super::Role::Pen || matches!(c.art, Some(Art::Tool(Tool::Pen(_) | Tool::Laser(_) | Tool::Eraser(_)))))
            .map(|c| c.rect.x + c.rect.w).max().unwrap() + m.px(4);
        out.fill(Box2 { x: start, w: end - start, h: m.px(2), ..band }, EDGE)?;
        for c in cells().filter(|c| matches!(c.art, Some(Art::Tool(Tool::Lasso(false)) | Art::Command(Icon::PageCuts)))) {
            let Some(left) = cells().map(|p| p.rect.x + p.rect.w).filter(|&x| x <= c.rect.x).max() else { continue };
            if c.rect.x - left < m.px(8) { continue; }
            let (w, h) = (m.px(1), m.px(32));
            out.fill(Box2 { x: (left + c.rect.x - w) / 2, y: (band.h - h) / 2, w, h }, EDGE)?;
        }
        Ok(())
    }
}

// Do not charge a SelectPen round trip or the first cold draw to the slide.
const MATCH_WINDOW: Duration = Duration::from_secs(1);
const FRAME: Duration = Duration::from_millis(12);
const SLIDE: Duration = Duration::from_millis(120);
// Keep the familiar easing, cutting its imperceptible tail (last 0.3%).
const CURVE: Duration = Duration::from_millis(140);
const BUDGET: Duration = Duration::from_millis(4);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Item { Pen(usize), Eraser, Laser }

fn item(scene: &Chrome, cell: &CellPaint) -> Option<Item> {
    if cell.rect.y != 0 { return None; }
    match &cell.art {
        Some(Art::Tool(Tool::Laser(_))) => Some(Item::Laser),
        Some(Art::Tool(Tool::Eraser(_))) => Some(Item::Eraser),
        Some(Art::Tool(Tool::Pen(_))) => match cell.action {
            Some(Act::Pen(i)) => Some(Item::Pen(i)),
            Some(Act::EditPen) => scene.targets.pen.map(Item::Pen),
            _ => None,
        },
        _ => None,
    }
}

struct Tap {
    geometry: Geometry,
    before: Vec<(Item, f32)>,
    target: Option<Item>,
    at: Instant,
}

// One mask per moving tool, not one per frame. The first row is the
// straight barrel at both heights. Repeat it above the translated body.
struct Sprite {
    picture: Picture,
    unlit: Vec<u8>,
    lit: Vec<u8>,
    pixels: Vec<u8>,
    level: f32,
}

impl Sprite {
    fn new(picture: &Picture) -> Result<Self, ()> {
        let mut unlit = Vec::new();
        let lit = picture.render_mask(Some(&mut unlit))?;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(lit.len()).map_err(|_| ())?;
        pixels.resize(lit.len(), 0);
        Ok(Self { picture: picture.clone(), unlit, lit, pixels, level: -1. })
    }

    fn at(&mut self, level: f32) -> &[u8] {
        if self.level != level {
            self.level = level;
            let stride = self.picture.w as usize * 4;
            let top = (self.picture.tip(level) - self.picture.tip(0.)) as usize * stride;
            let alpha = (level * 256.).round() as u32;
            for ((dst, &a), &b) in self.pixels[top..].iter_mut().zip(&self.unlit).zip(&self.lit) {
                *dst = if a == b { a } else { ((u32::from(a) * (256 - alpha) + u32::from(b) * alpha + 128) >> 8) as u8 };
            }
            for y in (0..top).step_by(stride) {
                self.pixels.copy_within(top..top+stride, y);
            }
        }
        &self.pixels
    }
}

struct Moving {
    id: Item,
    rect: Box2,
    from: f32,
    to: f32,
    level: f32,
    sprite: Option<Sprite>,
}

/// Pure decoration in the picture cache, never a scene or hit-map revision.
/// A proved tap captures the last *painted* levels. Only the matching new
/// scene can consume it (SelectPen may arrive later from the library owner).
#[derive(Default)]
pub(crate) struct Motion {
    tap: Option<Tap>,
    start: Option<(Geometry, Instant)>,
    last_tick: Option<Instant>,
    moving: Vec<Moving>,
}

impl Motion {
    pub(crate) fn tap(&mut self, scene: &Chrome, action: &Act, enabled: bool, now: Instant) {
        self.tap = None;
        if !enabled || !scene.has_bitmap { self.finish(); return; }
        let target = match action {
            // The laser releases a temporary barrel selection on return to a pen.
            Act::Pen(i) if scene.targets.ink.is_none() || scene.cells.iter().any(|c|
                c.selected && item(scene, c) == Some(Item::Laser)) => Some(Item::Pen(*i)),
            Act::Eraser => Some(Item::Eraser),
            Act::Laser => Some(Item::Laser),
            Act::Lasso | Act::SelectRectangle | Act::InsertSpace => None,
            _ => return,
        };
        let mut before = Vec::new();
        let mut active = None;
        for c in &scene.cells {
            let Some(id) = item(scene, c) else { continue };
            if c.selected { active = Some(id); }
            let prior = self.moving.iter().find(|p| p.id == id && self.start.is_some());
            let level = prior.map_or(if c.selected { 1. } else { 0. }, |p| p.level);
            before.push((id, level));
        }
        if active != target && !before.is_empty() {
            self.tap = Some(Tap { geometry: scene.geometry, before, target, at: now });
        }
    }

    pub(super) fn present(&mut self, scene: &Chrome, now: Instant) {
        if self.tap.is_none() && self.moving.is_empty() { return; }
        if !scene.has_bitmap || !scene.cells.iter().any(|c| item(scene, c) == Some(Item::Eraser)) {
            *self = Self::default();
            return;
        }
        if self.start.is_some_and(|(g, _)| g != scene.geometry) || self.moving.iter().any(|p|
            !scene.cells.iter().any(|c| c.rect == p.rect && item(scene, c) == Some(p.id) && c.selected == (p.to == 1.))) {
            self.moving.clear();
            self.start = None;
        }
        let Some(tap) = &self.tap else { return };
        if tap.geometry != scene.geometry || now.duration_since(tap.at) >= MATCH_WINDOW {
            self.tap = None;
            return;
        }
        let selected = scene.cells.iter().filter(|c| c.selected).find_map(|c| item(scene, c));
        if selected != tap.target { return; }
        self.moving.clear();
        for c in &scene.cells {
            let Some(id) = item(scene, c) else { continue };
            // Newly revealed items arrive at rest or fully down. Never
            // interpolate by cell index: the viewport can move on this tap.
            let Some(&(_, from)) = tap.before.iter().find(|(old, _)| *old == id) else { continue };
            let to = if c.selected { 1. } else { 0. };
            if from != to {
                self.moving.push(Moving { id, rect: c.rect, from, to, level: from, sprite: None });
            }
        }
        self.start = (!self.moving.is_empty()).then_some((scene.geometry, now));
        self.last_tick = None;
        self.tap = None;
    }

    pub(super) fn pixels(&mut self, rect: Box2, picture: &Picture) -> Option<&[u8]> {
        self.start?;
        let p = self.moving.iter_mut().find(|p| p.rect == rect)?;
        if p.sprite.as_ref().is_none_or(|s| s.picture != *picture) {
            // Allocation of an optional animation mask must never decide
            // whether the underlying static button can be presented.
            let Ok(sprite) = Sprite::new(picture) else { self.start = None; return None };
            p.sprite = Some(sprite);
        }
        Some(p.sprite.as_mut()?.at(p.level))
    }

    pub(crate) fn active(&self) -> bool { self.tap.is_some() || !self.moving.is_empty() }

    // No rendering or invalidation on input. Keep the final repair due for
    // the next free turn; no frame is generated while a contact owns input.
    pub(crate) fn finish(&mut self) {
        self.tap = None;
        self.start = None;
    }

    // A hover stream can starve WM_TIMER. Accept either source, but never
    // render at the pointer sample rate or make a waiting tap poll the window.
    pub(crate) fn due(&self, now: Instant) -> bool {
        if self.moving.is_empty() {
            return self.tap.as_ref().is_some_and(|t| now.duration_since(t.at) >= MATCH_WINDOW);
        }
        self.start.is_none_or(|(_, start)| now.duration_since(self.last_tick.unwrap_or(start)) >= FRAME)
    }

    pub(crate) fn tick(&mut self, now: Instant) -> Vec<Box2> {
        if !self.due(now) { return Vec::new(); }
        if let Some((_, start)) = &mut self.start {
            // present() runs *before* building masks and copying the new header.
            // Even a slow initial repair must leave a visible first increment.
            if self.last_tick.is_none() && now.duration_since(*start) > Duration::from_millis(16) {
                *start = now - Duration::from_millis(16);
            }
            self.last_tick = Some(now);
        }
        self.step(now, false)
    }

    pub(crate) fn after_frame(&mut self, elapsed: Duration) {
        if elapsed > BUDGET { self.finish(); }
    }

    pub(crate) fn step(&mut self, now: Instant, busy: bool) -> Vec<Box2> {
        if busy { return Vec::new(); }
        if self.tap.as_ref().is_some_and(|t| now.duration_since(t.at) >= MATCH_WINDOW) { self.tap = None; }
        let damage = self.moving.iter().map(|p| p.rect).collect();
        let elapsed = self.start.map_or(SLIDE, |(_, t)| now.duration_since(t));
        if elapsed >= SLIDE {
            self.moving.clear();
            self.start = None;
        } else {
            let t = elapsed.as_secs_f32() / CURVE.as_secs_f32();
            let eased = 1. - (1. - t).powi(3);
            for p in &mut self.moving {
                p.level = p.from + (p.to - p.from) * eased;
            }
        }
        damage
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_ui::{tests::{fixture, normal, validate}, painter::{Align, PRESS},
        History, Lasso, Metrics, PagePosition, PenKind, PenPalette, Role, Shape, Tab};
    use nightink::defaults::PENS;
    use nightink::demo_presets::LaserStyle;
    use nightink::model::Pen;

    fn scene(tool: Item, width: i32, height: i32, dpi: u32) -> Chrome {
        let m = Metrics::new(dpi);
        let g = Geometry::new(m, m.px(width), m.px(height)).unwrap();
        let mut s = fixture();
        let mut pens = PenPalette::default().presets().to_vec();
        pens[8].kind = PenKind::Highlighter;
        let index = if let Item::Pen(i) = tool { i } else { 0 };
        s.pens = PenPalette::new(pens, index).unwrap();
        let mut p = normal(&s);
        let pos = PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
            index: 0, total: 1, previous: None, next: None };
        p.position = Some(&pos);
        p.eraser.selected = tool == Item::Eraser;
        p.laser_selected = tool == Item::Laser;
        let mut c = p.scene(g, 0);
        c.targets.pen = Some(index);
        validate(&c);
        c
    }

    #[derive(Default)]
    struct Lines(Vec<Box2>);
    impl Surface for Lines {
        fn fill(&mut self, r: Box2, color: Rgb) -> Result<(), ()> {
            assert_eq!(color, EDGE);
            self.0.push(r);
            Ok(())
        }
        fn patch(&mut self, _: Box2, _: &[u8]) -> Result<(), ()> { unreachable!() }
        fn label(&mut self, _: Box2, _: &str, _: Rgb, _: i32, _: i32, _: Align) -> Result<(), ()> { unreachable!() }
    }

    #[test]
    fn tray39_width_steps_anchors_rail_and_active_laser() {
        for dpi in [192, 96, 120, 144, 288] {
            let m = Metrics::new(dpi);
            for (w, n, x, pitch, shapes) in [(1440,10,464,44,1160), (1136,10,380,44,904), (1025,10,380,40,837),
                (720,5,368,40,580), (480,2,324,40,0), (1064,10,380,40,832), (1352,10,464,44,1072)] {
                let c = scene(Item::Pen(9), w, 880, dpi);
                let band = || c.cells.iter().filter(|v| v.rect.y == 0);
                let pens: Vec<_> = band().filter(|v| v.role == Role::Pen).collect();
                assert_eq!(pens.len(), n);
                assert_eq!(pens[0].rect.x, m.px(x));
                assert!(pens.iter().all(|p| p.rect.w == m.px(pitch)));
                assert!(pens.last().unwrap().action == Some(Act::EditPen));
                let find = |a: Act| band().find(|c| c.action == Some(a.clone())).map(|c| c.rect);
                assert_eq!(find(Act::Shapes).map(|r| r.x), (shapes != 0).then(|| m.px(shapes)));
                assert_eq!(find(Act::Ruler).is_some(), w >= 1064);
                assert_eq!(find(Act::Laser).is_some(), w >= 900);
                assert_eq!(find(Act::PageCuts).is_some(), w >= 700);
                let last = find(Act::Laser).unwrap_or(pens.last().unwrap().rect);
                if w == 1025 { assert_eq!(last.x + last.w + m.px(8 + 188), m.px(1020)); }
                if w == 1440 {
                    assert_eq!(last.x, m.px(920));
                    assert_eq!(find(Act::History(History::Undo)).unwrap().x, m.px(136));
                    assert_eq!(find(Act::PageCuts).unwrap().x, m.px(1272));
                }
                let mut lines = Lines::default();
                c.rail(&mut lines).unwrap();
                let rail = lines.0[0];
                assert_eq!(rail.x, find(Act::Eraser).unwrap().x - m.px(4));
                assert_eq!(rail.x + rail.w, last.x + last.w + m.px(4));
                assert_eq!(rail.h, m.px(2));
                assert_eq!(lines.0.len(), if w >= 900 { 3 } else { 1 });
                assert!(lines.0[1..].iter().all(|r| (r.w, r.h) == (m.px(1), m.px(32))));
                let laser = scene(Item::Laser, w, 880, dpi);
                let tile = laser.cells.iter().find(|v| v.selected && item(&laser, v) == Some(Item::Laser)).unwrap();
                assert!(tile.action == Some(Act::EditLaser));
                assert_eq!(tile.rect.w, m.px(pitch));
                assert_eq!(laser.cells.iter().filter(|v| v.role == Role::Pen).count(), n - usize::from(w < 900));
                if w >= 1352 {
                    let slot = laser.cells.iter().find(|v| matches!(v.art, Some(Art::Slot(Tool::Laser(_), _)))).unwrap();
                    assert_eq!(slot.text, "Laser");
                    assert!(slot.action == Some(Act::EditLaser));
                    assert_eq!(slot.rect.x, m.px(972));
                }
            }
        }
    }

    #[test]
    fn tray39_maximised_owner_screen_and_twelve_preset_readout_boundary() {
        let m = Metrics::new(192);
        for (physical, n, readout) in [(2879,10,true), (2880,12,true), (2879,12,false), (2880,13,false)] {
            let mut s = fixture();
            let mut pens = PenPalette::default().presets().to_vec();
            pens.resize(n, pens.last().unwrap().clone());
            s.pens = PenPalette::new(pens, n - 1).unwrap();
            let c = normal(&s).scene(Geometry::new(m,physical,m.px(880)).unwrap(),0);
            validate(&c);
            let slots = c.cells.iter().filter(|v| v.role == Role::Pen).collect::<Vec<_>>();
            assert_eq!(slots.len(),n);
            assert_eq!(slots[0].rect.x,928);
            assert!(slots.iter().all(|v| v.rect.w == 88));
            assert_eq!(c.cells.iter().any(|v| matches!(v.art, Some(Art::Slot(..)))),readout);
            assert_eq!(c.cells.iter().find(|v| v.action == Some(Act::Shapes)).unwrap().rect.x,physical - 560);
        }
    }

    #[test]
    fn tray39_visible_presets_are_stably_grouped_without_reordering_targets() {
        let mut s = fixture();
        let mut pens = PenPalette::default().presets().to_vec();
        pens[1].kind = PenKind::Highlighter;
        s.pens = PenPalette::new(pens.clone(), 1).unwrap();
        let mut p = normal(&s);
        p.ink_selected = true;
        let c = p.scene(Geometry::new(Metrics::new(96), 1440, 880).unwrap(), 0);
        let indices = c.cells.iter().filter_map(|cell| match cell.action {
            Some(Act::Pen(i)) if cell.rect.y == 0 => {
                assert_eq!(cell.art, Some(Art::Tool(Tool::Pen(pens[i].clone()))));
                assert!(matches!(cell.intent, Some(super::super::Intent::Recolour(j, rgb)) if j == i && rgb == pens[i].color));
                Some(i)
            }
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(indices, [0,2,3,4,5,6,7,8,1,9]);
        assert_eq!(s.pens.presets(), pens);
    }

    #[test]
    fn tray39_compact_fallbacks_and_44_high_band() {
        for width in [320, 479, 480, 639, 640, 699, 700, 720, 899, 900, 1025, 1063, 1064, 1440] {
            let m = Metrics::new(192);
            let g = Geometry::new(m, m.px(width), m.px(250)).unwrap();
            let mut s = fixture();
            s.pens = PenPalette::default();
            let pos = PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
                index: 0, total: 1, previous: None, next: None };
            let mut found = [false; 6];
            super::super::tests::actions(|i| {
                let mut p = normal(&s);
                p.position = Some(&pos);
                p.selected = None;
                let c = p.utility_scene(g, i, false, &Default::default(), Some(23), true);
                assert!(!c.cells.iter().any(|c| matches!(c.art, Some(Art::Slot(..)))));
                for r in c.cells.iter().filter(|v| v.rect.y >= g.canvas.y) {
                    for (n, a) in [Act::Laser, Act::Ruler, Act::PasteInk, Act::PageCuts, Act::OpenShapes, Act::InsertSpace].into_iter().enumerate() {
                        if r.action == Some(a) {
                            if n == 0 { assert_eq!(r.text, "Laser pointer"); }
                            assert!(r.rect.h >= m.px(44));
                            found[n] = true;
                        }
                    }
                }
                c
            });
            assert_eq!(found, [width < 900, width < 1064, width < 900, width < 700, width < 640, width < 640]);
            let c = scene(Item::Laser, width, 250, 192);
            let laser = c.cells.iter().find(|v| v.selected && item(&c, v) == Some(Item::Laser)).unwrap();
            if width < 900 {
                let other = scene(Item::Pen(0), width, 250, 192);
                assert_eq!(laser.rect, other.cells.iter().rfind(|v| v.role == Role::Pen).unwrap().rect);
            }
        }
    }

    fn picture(tool: Tool, height: i32, selected: bool) -> Picture {
        Picture { art: Art::Tool(tool), w: 80, h: height * 2, metrics: Metrics::new(192),
            selected, disabled: false, captions: false }
    }
    fn pixel(bytes: &[u8], w: i32, x: i32, y: i32) -> Rgb {
        let i = (4 * (y*w+x)) as usize;
        [bytes[i+2],bytes[i+1],bytes[i]]
    }
    fn pen(kind: PenKind, color: Rgb) -> Tool { Tool::Pen(Pen { kind, color, width_mm: 0.35 }) }

    #[test]
    fn tray39_glow_strength_colour_and_external_limits_at_both_heights() {
        let red = LaserStyle::default();
        for (c, a) in [(PENS[0].color, 0.18), (PENS[1].color, 0.18), (PENS[2].color, 0.36), (PENS[7].color, 0.43),
            ([0;3], 0.39), (TEXT, 0.18), (red.color, 0.38), ([232,89,12], 0.35), ([18,161,80], 0.33),
            ([47,123,255], 0.36), ([155,92,255], 0.36), ([240,36,154], 0.38)] {
            let (g, strength) = light(c);
            assert!(luminance(g) >= 0.23 && (strength - a).abs() <= 0.02);
            assert!((luminance(mix(CHROME,g,strength)) / luminance(CHROME) - 1.6).abs() < 0.025);
        }
        for (height, tip, rest) in [(68,62,48), (44,40,32)] {
            for (tool, half, color) in [(pen(PenKind::Pen, [0;3]),11,[0;3]),
                (pen(PenKind::Highlighter, PENS[1].color),13,PENS[1].color), (Tool::Eraser(false),12,TEXT),
                (Tool::Eraser(true),12,TEXT), (Tool::Laser(red),8,red.color)] {
                let p = picture(tool, height, true);
                let lit = p.render().unwrap();
                let dark = Picture { selected: false, ..p.clone() }.render().unwrap();
                assert_eq!(lit.len(), (p.w*p.h*4) as usize);
                let (g, a) = light(color);
                let edge = p.w / 2 + half * 2;
                for x in edge..p.w {
                    let d = (x - edge) as f32 * 0.5 + 0.25;
                    let expected = mix(CHROME, g, a * (1. - d / 7.).max(0.).powi(2));
                    assert_eq!(pixel(&lit,p.w,x,6), expected);
                    assert_eq!(pixel(&dark,p.w,x,6), CHROME);
                }
                if matches!(p.art, Art::Tool(Tool::Laser(_))) {
                    for (image, end) in [(&lit,tip), (&dark,rest)] {
                        for up in [1,3,5,23,25] { assert_eq!(pixel(image,80,40,2*(end-up)), red.color); }
                        assert_eq!(pixel(image,80,40,2*(end-18)), PRESS);
                        assert!(pixel(image,80,40,2*end-1)[0] >= 240); // antialiased disc
                        assert!(pixel(image,80,40,2*end)[0] < 140);
                    }
                }
                if matches!(&p.art, Art::Tool(Tool::Pen(p)) if p.kind == PenKind::Highlighter) {
                    // The slanted nib, not its bounding box, casts the halo.
                    assert!(pixel(&lit,80,30,2*tip)[0] > pixel(&lit,80,50,2*tip)[0]);
                    assert_eq!(pixel(&lit,80,72,2*(tip-6)), CHROME);
                }
            }
        }
    }

    #[test]
    fn tray39_cut_dot_is_five_dip_and_uses_the_active_background() {
        for bg in [PRESS, CHROME, super::super::painter::RAISED] {
            let mut p = picture(Tool::Eraser(false),68,false);
            p.art = Art::CutDot(bg);
            p.w = p.metrics.px(5);
            p.h = p.w;
            let bytes = p.render().unwrap();
            assert_eq!(pixel(&bytes,p.w,5,5),TEXT);
            for corner in [(0,0),(0,9),(9,0),(9,9)] {
                assert_eq!(pixel(&bytes,p.w,corner.0,corner.1),bg);
            }
        }
    }

    #[test]
    fn tray39_caption_fill_includes_both_icon_and_label() {
        let mut p = picture(Tool::Eraser(false), 68, true);
        p.captions = true;
        for icon in [Icon::Paper, Icon::PageCuts, Icon::Ruler, Icon::TextBox] {
            p.art = Art::Command(icon);
            let data = p.render().unwrap();
            for y in (0..18).chain(98..136) {
                assert_eq!(pixel(&data,80,40,y) == PRESS, (16..120).contains(&y), "{icon:?}, {y}");
            }
            assert_eq!(pixel(&data,80,3,75), CHROME);
            assert_eq!(pixel(&data,80,4,75), PRESS);
        }
    }

    fn ms(n: u64) -> Duration { Duration::from_millis(n) }
    fn pick(i: Item) -> Act {
        match i { Item::Pen(n) => Act::Pen(n), Item::Laser => Act::Laser, Item::Eraser => Act::Eraser }
    }

    #[test]
    fn tray39_all_twelve_switches_and_same_kind_changes() {
        let kinds = [Item::Pen(1),Item::Pen(9),Item::Eraser,Item::Laser];
        let switches = kinds.into_iter().flat_map(|a| kinds.into_iter().filter(move |&b| b != a).map(move |b| (a,b)))
            .chain([(Item::Pen(0), Item::Pen(2)), (Item::Pen(8), Item::Pen(9))]);
        let now = Instant::now();
        for (a,b) in switches {
            for h in [880,250] {
                let before = scene(a,1440,h,96);
                let after = scene(b,1440,h,96);
                let mut motion = Motion::default();
                motion.tap(&before, &pick(b), true, now);
                motion.present(&after, now);
                assert_eq!(motion.moving.len(), 2, "{a:?} to {b:?}");
                let damage = motion.step(now + ms(70), false);
                assert_eq!(damage.len(), 2);
                for id in [a,b] {
                    let cell = after.cells.iter().find(|c| item(&after,c) == Some(id)).unwrap();
                    let r = cell.rect;
                    assert!(damage.contains(&r));
                    assert_eq!(cell.selected, id == b);
                    let pic = Picture { art: cell.art.clone().unwrap(), w: r.w, h:r.h, metrics: after.geometry.metrics,
                        selected: cell.selected, disabled:false, captions: h > 300 };
                    let frame = motion.pixels(r, &pic).unwrap();
                    let level = if id == a { 0.125 } else { 0.875 };
                    let tip = if r.h == 44 { if id == a { 33 } else { 39 } }
                        else if id == a { 50 } else { 60 };
                    // The last physical row of a solid tool is brighter than
                    // the outer halo; the two move together, in opposite directions.
                    let last = (0..r.h).rfind(|&y| (0..r.w).any(|x| pixel(frame, r.w, x, y)[0] > 115));
                    assert_eq!(last,Some(tip - 1),"{id:?} to {b:?} in {h}");
                    assert_eq!(motion.moving.iter().find(|p| p.id == id).unwrap().level, level);
                }
                assert_eq!(motion.step(now + SLIDE, false), damage);
                assert!(!motion.active());
                let down = after.cells.iter().filter(|c| c.selected).filter_map(|c| item(&after,c)).collect::<Vec<_>>();
                assert_eq!(down, vec![b]);
                assert!(motion.moving.is_empty()); // no frame can cover the clean static patch
            }
        }
    }

    #[test]
    fn tray39_painted_animation_leaves_only_static_pixels() {
        #[derive(Default)]
        struct Patches(Vec<(Box2, Vec<u8>)>);
        impl Surface for Patches {
            fn fill(&mut self, _: Box2, _: Rgb) -> Result<(), ()> { Ok(()) }
            fn patch(&mut self, r: Box2, data: &[u8]) -> Result<(), ()> {
                if r.y == 0 { self.0.push((r, data.to_vec())); }
                Ok(())
            }
            fn label(&mut self, _: Box2, _: &str, _: Rgb, _: i32, _: i32, _: Align) -> Result<(), ()> { Ok(()) }
        }
        let draw = |scene: &Chrome, cache: &mut super::super::painter::Cache| {
            let mut out = Patches::default();
            scene.draw(&mut out, cache).unwrap();
            out.0
        };
        for height in [880,250] {
            let before = scene(Item::Pen(9),1440,height,192);
            let after = scene(Item::Laser,1440,height,192);
            let mut cache = super::super::painter::Cache::default();
            let original = draw(&before,&mut cache);
            let expected = draw(&after,&mut Default::default());
            let now = Instant::now();
            cache.tray().tap(&before,&Act::Laser,true,now);
            cache.tray().present(&after,now);
            let first = draw(&after,&mut cache);
            let mut cost = Duration::ZERO;
            for i in 1..=4 {
                let damage = cache.tray().step(now + ms(25 * i),false);
                let start = Instant::now();
                let partial = draw(&after,&mut cache);
                cost += start.elapsed();
                let changed = partial.iter().zip(&first).filter(|(a,b)| a != b).map(|(a,_)| a.0).collect::<Vec<_>>();
                assert_eq!(changed,damage);
                for r in damage {
                    assert!(original.iter().find(|(rect,_)| *rect == r) == first.iter().find(|(rect,_)| *rect == r));
                }
            }
            eprintln!("tray39 CPU synthetic, debug, h={height}, 4 intermediate draws: {cost:?}");
            cache.tray().step(now + SLIDE,false);
            assert!(draw(&after,&mut cache) == expected);
        }
    }

    #[test]
    fn tray396_delayed_selection_and_cold_paint_still_show_intermediate_tips_on_hover() {
        struct Clip { rect: Box2, bytes: Vec<u8> }
        impl Surface for Clip {
            fn clip(&self) -> Option<Box2> { Some(self.rect) }
            fn fill(&mut self, _: Box2, _: Rgb) -> Result<(), ()> { Ok(()) }
            fn patch(&mut self, r: Box2, data: &[u8]) -> Result<(), ()> {
                assert_eq!(r, self.rect);
                assert!(self.bytes.is_empty());
                self.bytes.extend_from_slice(data);
                Ok(())
            }
            fn label(&mut self, _: Box2, _: &str, _: Rgb, _: i32, _: i32, _: Align) -> Result<(), ()> {
                panic!("a tool-only repair laid out unrelated text")
            }
        }
        for (old, new) in [(Item::Pen(1), Item::Pen(9)), (Item::Pen(9), Item::Eraser),
                           (Item::Eraser, Item::Laser), (Item::Laser, Item::Pen(1))] {
            let before = scene(old, 1440, 880, 192);
            let after = scene(new, 1440, 880, 192);
            let mut cache = super::super::painter::Cache::default();
            let rect = after.cells.iter().find(|c| item(&after, c) == Some(new)).unwrap().rect;
            let hit = || after.hit((rect.x + rect.w/2).into(), (rect.h/2).into()).unwrap();
            let target = hit();
            assert!(after.cells[target].selected);
            let draw = |cache: &mut super::super::painter::Cache| {
                let mut out = Clip { rect, bytes: Vec::new() };
                after.draw(&mut out, cache).unwrap();
                assert_eq!(hit(), target);
                out.bytes
            };
            let start = Instant::now();
            cache.tray().tap(&before, &pick(new), true, start);
            cache.tray().present(&before, start + ms(150)); // owner has not confirmed the selection
            assert!(cache.tray().tick(start + ms(190)).is_empty());
            cache.tray().present(&after, start + ms(200));
            let tip = |frame: &[u8]| (0..rect.h).rfind(|&y|
                (0..rect.w).any(|x| pixel(frame, rect.w, x, y)[0] > 115)).unwrap();
            let raised = tip(&draw(&mut cache));
            let expected = draw(&mut Default::default());
            let down = tip(&expected);
            let mut tips = Vec::new();
            // Delayed first wake, followed by frequent hover instead of timers.
            for i in 0..=30 {
                let damage = cache.tray().tick(start + ms(400 + i * 4));
                if damage.is_empty() { continue; }
                assert!(damage.len() == 2 && damage.contains(&rect));
                let y = tip(&draw(&mut cache));
                assert!(raised < y && y <= down && tips.last().is_none_or(|&prev| prev <= y));
                tips.push(y);
                cache.tray().after_frame(ms(1));
            }
            assert!(!cache.tray().active());
            assert!((7..=10).contains(&tips.len()));
            tips.dedup();
            assert!(tips.len() >= 5, "{new:?}: {tips:?}");
            assert_eq!(draw(&mut cache), expected);
        }
    }

    #[test]
    fn tray396_expiry_reduced_motion_and_ink_interruptions_do_not_restart() {
        let old = scene(Item::Pen(1), 1440, 880, 96);
        let new = scene(Item::Eraser, 1440, 880, 96);
        let mut motion = Motion::default();
        let t = Instant::now();
        motion.tap(&old, &Act::Eraser, false, t);
        motion.present(&new, t);
        assert!(!motion.due(t + ms(20)));
        motion.tap(&old, &Act::Eraser, true, t);
        motion.present(&new, t + MATCH_WINDOW);
        assert!(!motion.active());
        motion.tap(&old, &Act::Eraser, true, t);
        motion.present(&new, t);
        assert_eq!(motion.tick(t + ms(15)).len(), 2);
        motion.finish(); // actual canvas Down, not hover
        assert!(motion.step(t + ms(16), true).is_empty());
        assert!(motion.due(t + ms(17)));
        assert_eq!(motion.tick(t + ms(17)).len(), 2);
        assert!(!motion.active());
    }

    #[test]
    fn tray39_interruptions_and_busy_frames_never_queue_or_move_a_hit() {
        let now = Instant::now();
        let old = scene(Item::Pen(1),1440,880,192);
        let new = scene(Item::Eraser,1440,880,192);
        let third = scene(Item::Laser,1440,880,192);
        let mut motion = Motion::default();
        motion.present(&old, now);
        assert!(!motion.active());
        motion.tap(&old, &Act::Eraser, false, now);
        motion.present(&new, now);
        assert!(!motion.active());
        motion.tap(&old, &Act::Eraser, true, now);
        motion.present(&new, now);
        assert_eq!(motion.step(now + ms(70),false).len(), 2);
        assert!(motion.step(now + ms(120),true).is_empty());
        motion.tap(&new, &Act::Laser, true, now + ms(120));
        motion.present(&third, now + ms(120));
        let level = |m: &Motion, id| m.moving.iter().find(|p| p.id == id).unwrap().level;
        assert_eq!(level(&motion, Item::Pen(1)), 0.125);
        assert_eq!(level(&motion, Item::Eraser), 0.875);
        assert_eq!(level(&motion, Item::Laser), 0.);
        motion.after_frame(ms(4));
        assert_eq!(motion.step(now + ms(125),false).len(), 3);
        motion.after_frame(ms(5));
        assert_eq!(motion.step(now + ms(126),false).len(), 3);
        assert!(!motion.active());
        motion.tap(&old, &Act::Eraser, true, now);
        motion.present(&scene(Item::Eraser,1136,880,192), now);
        assert!(!motion.active()); // resize
        motion.tap(&old, &Act::Eraser, true, now);
        let snap = fixture();
        let mut page = normal(&snap);
        page.toolbar = Tab::Page;
        motion.present(&page.scene(old.geometry, 0), now);
        assert!(!motion.active());
        motion.present(&new, now); // pen tail, not a tapped tool
        assert!(!motion.active());
        motion.tap(&old, &Act::Eraser, true, now);
        motion.present(&new, now);
        motion.finish(); // pen near the page
        assert_eq!(motion.step(now + ms(5),false).len(), 2);
        assert!(!motion.active());
    }

    #[test]
    fn tray39_revealed_tools_start_down_and_visible_old_tool_rises() {
        let now = Instant::now();
        let old = scene(Item::Pen(1),720,880,192);
        for id in [Item::Laser, Item::Pen(5)] {
            let new = scene(id,720,880,192);
            let mut motion = Motion::default();
            motion.tap(&old, &pick(id), true, now);
            motion.present(&new, now);
            assert_eq!(motion.moving.len(), 1);
            assert_eq!(motion.moving[0].id, Item::Pen(1));
            assert_eq!(motion.moving[0].to, 0.);
            assert!(new.cells.iter().any(|c| item(&new,c) == Some(id) && c.selected));
        }
    }

    #[test]
    fn tray39_shapes_keep_the_pen_and_selection_modes_raise_it() {
        let now = Instant::now();
        let mut s = fixture();
        s.pens = PenPalette::default();
        let old = scene(Item::Pen(0),1440,880,192);
        let mut p = normal(&s);
        p.shape = Some(Shape::Triangle);
        let shapes = p.scene(old.geometry, 0);
        let mut motion = Motion::default();
        motion.tap(&old, &Act::Shapes, true, now);
        motion.present(&shapes, now);
        assert!(!motion.active());
        assert!(shapes.cells.iter().any(|c| c.selected && item(&shapes,c) == Some(Item::Pen(0))));
        for action in [Act::Lasso, Act::SelectRectangle, Act::InsertSpace] {
            let mut p = normal(&s);
            p.lasso = Lasso { selected:true, rectangle: action == Act::SelectRectangle, room: action == Act::InsertSpace };
            let selection = p.scene(old.geometry, 0);
            motion.tap(&old, &action, true, now);
            motion.present(&selection, now);
            assert_eq!(motion.moving.len(), 1);
            assert_eq!(motion.moving[0].to, 0.);
            assert!(!selection.cells.iter().any(|c| c.selected && item(&selection,c).is_some()));
            motion.step(now + SLIDE, false);
            motion.tap(&selection,&Act::Pen(0),true,now);
            motion.present(&old,now);
            assert_eq!(motion.moving.len(),1);
            assert_eq!(motion.moving[0].to,1.);
            motion.step(now + SLIDE,false);
        }
    }
}
