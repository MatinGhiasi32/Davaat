//! Ephemeral pointer geometry. Page coordinates in, screen-sized brush out.
//! No editor, palette, image exporter, timer, or ink token can see these points.
use crate::demo_view::{ViewSample, Viewport};
use nightink::demo_presets::LaserStyle;
use std::collections::VecDeque;

const HOLD_MS: u64 = 2_500;
const FADE_MS: u64 = 500;
const MAX_AGE_MS: u64 = 10_000;
const CAPACITY: usize = 4096;
type Point = (f32, f32);

#[derive(Clone, Copy)]
struct Vertex { at: Point, begins: bool, when: u64 }

pub(crate) struct Laser {
    pub selected: bool,
    pub style: LaserStyle,
    // Serial numbers remain consecutive across wraparound of the ring buffer.
    points: VecDeque<Vertex>,
    next: u64,
    now: u64,
    animations: bool,
    lift: Option<u64>,
    down: bool,
    hover: Option<Point>,
}

fn strength(now: u64, start: u64, animations: bool) -> u8 {
    let age = now.saturating_sub(start);
    if age >= FADE_MS { 0 } else if !animations { 255 }
    else { (255 - 255 * age / FADE_MS) as u8 }
}

impl Laser {
    pub fn new(style: LaserStyle) -> Self {
        Self { selected: false, style, points: VecDeque::with_capacity(CAPACITY), next: 0,
            now: 0, animations: true, lift: None, down: false, hover: None }
    }
    pub fn clear(&mut self) {
        self.points.clear();
        self.lift = None;
        self.down = false;
        self.hover = None;
    }
    // Keep the original three-second last-lift timer and old-point limit.
    // Tray motion preferences never dim a laser trail before it expires.
    pub fn advance_desktop(&mut self, now: u64) { self.advance(now, false); }
    pub fn leave(&mut self) { self.clear(); self.selected = false; }
    pub fn visible(&self) -> bool { !self.points.is_empty() || self.head().is_some() }
    fn first(&self) -> u64 { self.next - self.points.len() as u64 }
    fn opacity(&self) -> u8 {
        self.lift.map_or(255, |t| strength(self.now, t + HOLD_MS, self.animations))
    }
    pub fn advance(&mut self, now: u64, animations: bool) {
        self.now = now;
        self.animations = animations;
        if self.opacity() == 0 { self.points.clear(); self.lift = None; }
        while self.points.front().is_some_and(|p| now >= p.when + MAX_AGE_MS + FADE_MS) {
            self.points.pop_front();
        }
    }
    fn head(&self) -> Option<Point> { self.hover }
    pub fn hover(&mut self, point: Option<Point>) {
        if !self.down { self.hover = point.filter(|_| self.selected); }
    }
    pub fn begin(&mut self, view: Viewport, point: ViewSample, dpi: f64) {
        self.lift = None;
        self.down = true;
        self.hover = None;
        self.trace(view, point, dpi);
    }
    pub fn trace(&mut self, view: Viewport, point: ViewSample, dpi: f64) {
        if self.down {
            if let Ok(b) = view.to_page(point.x, point.y) { self.push(view, b, dpi); }
        }
    }
    pub fn push(&mut self, view: Viewport, b: Point, dpi: f64) {
        if !self.down { return; }
        let begins = self.hover.replace(b).is_none() || self.points.is_empty();
        if !begins {
            let a = self.points.back().unwrap().at;
            if f64::from((a.0-b.0).hypot(a.1-b.1)) * view.scale() < dpi { return; }
        }
        if self.points.len() == CAPACITY { self.points.pop_front(); }
        self.points.push_back(Vertex { at: b, begins, when: self.now });
        self.next += 1;
    }
    pub fn end(&mut self) {
        if !self.down { return; }
        self.down = false;
        self.hover = None;
        self.lift = Some(self.now);
    }
}

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
pub(crate) mod paint {
    use super::*;
    use crate::demo_bitmap::Bitmap;
    use crate::demo_ui::Box2;
    use crate::view_navigation::{Preview, Span};
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    const TILE: i32 = 32;
    const AREA: usize = TILE as usize * TILE as usize;
    const PIXEL_LIMIT: usize = 750_000;
    type Key = (i32, i32);
    type Rgb = [u8; 3];

    #[derive(Clone, Copy, PartialEq)]
    pub(crate) struct Projection {
        pub view: Viewport,
        pub preview: Option<Preview>,
        pub dpi: f32,
        pub width: i32,
        pub height: i32,
    }
    impl Projection {
        fn point(self, (x, y): Point) -> Point {
            let axis = |v, origin, span: Option<Span>| {
                let px = (f64::from(v) - origin) * self.view.scale();
                span.map_or(px, |s| f64::from(s.dst) + (px - f64::from(s.src)) * f64::from(s.size) / f64::from(s.count)) as f32
            };
            (axis(x, self.view.scroll_x_pt(), self.preview.map(|p| p.x)),
             axis(y, self.view.scroll_y_pt(), self.preview.map(|p| p.y)))
        }
        fn base(self, bitmap: &Bitmap, x: i32, y: i32) -> [u8; 4] {
            let (x, y) = if let Some(p) = self.preview {
                let sample = |i, s: Span| s.src + ((i - s.dst) * 2 + 1) * s.count / (2 * s.size);
                if x < p.x.dst || x >= p.x.dst + p.x.size || y < p.y.dst || y >= p.y.dst + p.y.size {
                    let [r, g, b] = bitmap.paper_rgb;
                    return [b, g, r, 0];
                }
                (sample(x, p.x), sample(y, p.y))
            } else { (x, y) };
            let off = y as usize * bitmap.stride() + x as usize * 4;
            bitmap.bytes()[off..off+4].try_into().unwrap()
        }
    }

    #[derive(Clone, Copy)]
    pub(crate) struct Brush {
        radius: f32, reach: f32, edge: f32, color: Rgb, thread: Rgb, rim: Rgb,
    }
    impl Brush {
        pub fn new(style: LaserStyle, paper: Rgb, dpi: f32) -> Self {
            let color = style.color;
            let w = f32::from(style.width);
            let edge = crate::demo_ui::laser_edge(color, paper);
            Self { radius: w * dpi * 0.5, reach: (w * 1.2).max(4.) * dpi,
                edge: if edge.is_some() { dpi } else { 0. }, color,
                thread: color.map(|v| ((u16::from(v)*2 + 255*3 + 2)/5) as u8), rim: edge.unwrap_or(color) }
        }
        // A mask is a maximum, never a sum. Reserve codes above glow for solid colours.
        fn level(self, distance: f32) -> u8 {
            let d = distance - self.radius;
            if distance <= self.radius * 0.35 { 255 }
            else if d <= 0. { 254 }
            else if d <= self.edge { 253 }
            else if d >= self.reach { 0 }
            else { (255. * 0.45 * (1. - d / self.reach).powi(2) + 0.5) as u8 }
        }
        #[inline]
        fn blend(self, [b, g, r, x]: [u8; 4], level: u8, alpha: u8) -> [u8; 4] {
            if level == 0 || alpha == 0 { return [b, g, r, x]; }
            let [red, green, blue] = match level { 255 => self.thread, 253 => self.rim, _ => self.color };
            let a = if level >= 253 { u16::from(alpha) } else { u16::from(level) * u16::from(alpha) / 255 };
            let mix = |u, v| ((u16::from(u) * (255-a) + u16::from(v)*a + 127) / 255) as u8;
            [mix(b, blue), mix(g, green), mix(r, red), x]
        }
        pub fn sample(self, [r,g,b]: Rgb, distance: f32) -> Rgb {
            let [b,g,r,_] = self.blend([b,g,r,0], self.level(distance), 255);
            [r,g,b]
        }
    }

    #[derive(Clone, Copy)]
    struct Segment { a: Point, b: Point }
    impl Segment {
        fn project(laser: &Laser, i: usize, pose: Projection) -> Self {
            let p = laser.points[i];
            let b = pose.point(p.at);
            let a = if i == 0 || p.begins { b } else { pose.point(laser.points[i-1].at) };
            Self { a, b }
        }
        fn dot(p: Point) -> Self { Self { a: p, b: p } }
        fn tiles(self, pose: Projection, radius: f32, mut visit: impl FnMut(Key)) {
            let ((x0, y0), (x1, y1)) = (self.a, self.b);
            let floor = |v: f32| v.max(0.) as i32 / TILE * TILE;
            let mut y = floor(y0.min(y1) - radius);
            while y < pose.height && y as f32 <= y0.max(y1) + radius {
                // Intersect with this row before walking columns, even on a deep zoom.
                let x_at = |h: f32| x0 + (x1 - x0) * ((h - y0)/(y1 - y0)).clamp(0., 1.);
                let (l,r) = if y0 == y1 { (x0, x1) } else { (x_at(y as f32-radius), x_at((y+TILE) as f32+radius)) };
                let mut x = floor(l.min(r) - radius);
                while x < pose.width && x as f32 <= l.max(r) + radius { visit((x,y)); x += TILE; }
                y += TILE;
            }
        }
        fn stamp(self, (left, top): Key, brush: Brush, alpha: u8, mask: &mut [u16; AREA]) {
            let ((ax, ay), (bx, by)) = (self.a, self.b);
            let (dx, dy) = (bx-ax, by-ay);
            let inv = 1. / (dx*dx + dy*dy).max(f32::EPSILON);
            let r = brush.radius + brush.reach;
            let range = |a: f32, b: f32, origin: i32| {
                ((a.min(b)-r).max(0.) as i32).max(origin)..((a.max(b)+r).ceil() as i32).min(origin+TILE)
            };
            for y in range(ay, by, top) {
                let v = y as f32 + 0.5 - ay;
                for x in range(ax, bx, left) {
                    let u = x as f32 + 0.5 - ax;
                    let t = ((u*dx + v*dy)*inv).clamp(0., 1.);
                    let d2 = (u - t*dx).powi(2) + (v - t*dy).powi(2);
                    if d2 >= r*r { continue; }
                    let level = brush.level(d2.sqrt());
                    let m = &mut mask[((y-top)*TILE+x-left) as usize];
                    let [old, opacity] = m.to_be_bytes();
                    if u16::from(level) * u16::from(alpha) > u16::from(old) * u16::from(opacity) {
                        *m = u16::from_be_bytes([level, alpha]);
                    }
                }
            }
        }
    }

    struct Tile {
        ids: VecDeque<u64>,
        mask: Box<[u16; AREA]>,
        queued: bool,
        // Number of IDs already stamped. A dense tile can span several
        // slices without redoing the same prefix each time.
        stamped: usize,
    }
    impl Tile {
        fn new() -> Self { Self { ids: VecDeque::new(), mask: Box::new([0; AREA]), queued: false, stamped: 0 } }
        fn enqueue(&mut self, key: Key, queue: &mut VecDeque<Key>) {
            if !self.queued { queue.push_back(key); self.queued = true; }
        }
    }

    /// Display only. The caller supplies the finished bitmap read-only and copies
    /// small opaque patches through the same CPU path as the late page guides.
    #[derive(Default)]
    pub(crate) struct Layer {
        tiles: BTreeMap<Key, Tile>,
        queue: VecDeque<Key>,
        basis: Option<(Projection, LaserStyle, Rgb)>,
        head: Option<Point>,
        next: u64,
        first: u64,
        alpha: u8,
        next_frame: u64,
        coarse: bool,
    }
    impl Layer {
        pub fn empty(&self) -> bool { self.tiles.is_empty() }
        pub fn pending(&self) -> bool { !self.queue.is_empty() }
        pub fn refresh(&mut self) {
            for (&key, tile) in &mut self.tiles { tile.enqueue(key, &mut self.queue); }
        }
        pub fn sync(&mut self, laser: &Laser, pose: Projection, paper: Rgb) {
            let basis = (pose, laser.style, paper);
            let changed = self.basis != Some(basis);
            if changed {
                self.basis = Some(basis);
                self.next = laser.first();
                self.head = None;
                for (&key, tile) in &mut self.tiles {
                    tile.ids.clear();
                    tile.stamped = 0;
                    tile.enqueue(key, &mut self.queue);
                }
            }
            let first = laser.first();
            let brush = Brush::new(laser.style, paper, pose.dpi);
            let new_head = laser.head().map(|p| pose.point(p));
            if self.head != new_head {
                for p in [self.head, new_head].into_iter().flatten() {
                    Segment::dot(p).tiles(pose, brush.radius * 1.6 + brush.reach, |key| {
                        self.tiles.entry(key).or_insert_with(Tile::new).enqueue(key, &mut self.queue);
                    });
                }
                self.head = new_head;
            }
            let alpha = laser.opacity();
            let fade = laser.now >= self.next_frame;
            if changed || first != self.first || fade || alpha == 0 || alpha == 255 && self.alpha != 255 {
                let alpha = if self.coarse && alpha != 255 { (u16::from(alpha).div_ceil(64) * 64).min(255) as u8 } else { alpha };
                let aged = laser.animations && laser.points.front().is_some_and(|p| laser.now >= p.when + MAX_AGE_MS);
                if first != self.first || aged || self.alpha != alpha {
                    for (&key, tile) in &mut self.tiles {
                        // The first survivor is now a dot, not a segment back
                        // to an expired point. Retire that old connection too.
                        let removed = first != self.first && tile.ids.front().is_some_and(|&id| id <= first);
                        while tile.ids.front().is_some_and(|&id| id < first) { tile.ids.pop_front(); }
                        let fading = aged && !tile.queued && tile.ids.front().is_some_and(|id|
                            laser.now >= laser.points[(*id-first) as usize].when + MAX_AGE_MS);
                        if removed || fading { tile.stamped = 0; }
                        if removed || fading || alpha != self.alpha { tile.enqueue(key, &mut self.queue); }
                    }
                }
                self.alpha = alpha;
                self.first = first;
                self.next_frame = laser.now + if self.coarse { FADE_MS / 4 } else { 33 };
            }
            for id in self.next.max(first)..laser.next {
                let seg = Segment::project(laser, (id-first) as usize, pose);
                seg.tiles(pose, brush.radius + brush.reach, |key| {
                    let tile = self.tiles.entry(key).or_insert_with(Tile::new);
                    tile.ids.push_back(id);
                    tile.enqueue(key, &mut self.queue);
                });
            }
            self.next = laser.next;
            if self.tiles.len()*AREA > PIXEL_LIMIT { self.coarse = true; }
        }

        /// The copy is charged to the same deadline as composition. No bitmap
        /// borrow crosses the caller's native copy/dispatch boundary.
        pub fn draw(&mut self, laser: &Laser, ink_first: bool,
            mut read: impl FnMut(Box2, &mut [u8]) -> bool,
            mut copy: impl FnMut(Box2, &[u8]) -> bool,
        ) -> usize {
            let Some((pose, style, paper)) = self.basis else { return 0 };
            let brush = Brush::new(style, paper, pose.dpi);
            let start = Instant::now();
            let budget = Duration::from_millis(if ink_first { 2 } else { 4 });
            let mut pixels = 0;
            let mut bytes = [0; AREA*4];
            'tiles: while let Some(&key @ (x,y)) = self.queue.front() {
                if pixels + AREA > PIXEL_LIMIT || start.elapsed() >= budget { self.coarse = true; break; }
                let rect = Box2 { x, y, w: TILE.min(pose.width-x), h: TILE.min(pose.height-y) };
                if rect.w <= 0 || rect.h <= 0 { self.tiles.remove(&key); self.queue.pop_front(); continue; }
                let tile = self.tiles.get_mut(&key).unwrap();
                if tile.stamped == 0 { tile.mask.fill(0); }
                while tile.stamped < tile.ids.len() {
                    let id = tile.ids[tile.stamped];
                    let i = (id - self.first) as usize;
                    let alpha = strength(laser.now, laser.points[i].when + MAX_AGE_MS, laser.animations);
                    Segment::project(laser, i, pose).stamp(key, brush, alpha, &mut tile.mask);
                    tile.stamped += 1;
                    if tile.stamped % 8 == 0 && start.elapsed() >= budget {
                        self.coarse = true;
                        break 'tiles;
                    }
                }
                let mut mask = *tile.mask;
                let head = self.head.filter(|&(u,v)| {
                    let r = brush.radius*1.6 + brush.reach;
                    u+r >= x as f32 && u-r <= (x+TILE) as f32 && v+r >= y as f32 && v-r <= (y+TILE) as f32
                });
                let slice = &mut bytes[..(rect.w*rect.h*4) as usize];
                if !read(rect, slice) { break; }
                if !tile.ids.is_empty() || head.is_some() {
                    if self.alpha != 255 {
                        for cell in &mut mask { *cell = (*cell & 0xff00) | ((*cell & 255)*u16::from(self.alpha)/255); }
                    }
                    if let Some(p) = head {
                        Segment::dot(p).stamp(key, Brush { radius: brush.radius*1.6, ..brush }, 255, &mut mask);
                    }
                    for (row, line) in slice.chunks_exact_mut(rect.w as usize*4).zip(mask.chunks_exact(TILE as usize)) {
                        for (pixel, &m) in row.as_chunks_mut::<4>().0.iter_mut().zip(line) {
                            let [level, alpha] = m.to_be_bytes();
                            *pixel = brush.blend(*pixel, level, alpha);
                        }
                    }
                }
                pixels += (rect.w*rect.h) as usize;
                if !copy(rect, slice) { break; }
                tile.queued = false;
                if tile.ids.is_empty() && head.is_none() { self.tiles.remove(&key); }
                self.queue.pop_front();
            }
            if self.empty() { self.coarse = false; }
            pixels
        }
    }

    impl Projection {
        pub fn read(self, bitmap: &Bitmap, rect: Box2, bytes: &mut [u8]) -> bool {
            if bitmap.width() as i32 != self.width || bitmap.height() as i32 != self.height { return false; }
            for (j, row) in bytes.chunks_exact_mut(rect.w as usize*4).enumerate() {
                let y = rect.y + j as i32;
                if self.preview.is_none() {
                    let start = y as usize * bitmap.stride() + rect.x as usize * 4;
                    row.copy_from_slice(&bitmap.bytes()[start..start+row.len()]);
                } else {
                    for (i,pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        *pixel = self.base(bitmap, rect.x + i as i32, y);
                    }
                }
            }
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paint::{Layer, Projection};
    use crate::demo_bitmap::{Bitmap, Renderer};

    fn p(x: f64, y: f64) -> ViewSample { ViewSample { x, y, pressure: 0.1 } }
    fn view() -> Viewport { Viewport::new(1., 0.).unwrap() }
    fn pointer() -> Laser {
        let mut l = Laser::new(Default::default());
        l.selected = true;
        l
    }

    #[test]
    fn laser_groups_at_last_lift_fade_linearly_revive_and_expire() {
        let mut l = pointer();
        l.hover(Some((6., 9.)));
        assert!(l.visible() && l.points.is_empty());
        l.hover(None);
        assert!(!l.visible());
        l.begin(view(), p(1., 1.), 1.);
        l.advance(600, true);
        l.end();
        assert!(l.head().is_none());
        for (t, value) in [(3100, 255), (3225, 192), (3350, 128), (3475, 64), (3599, 1)] {
            l.advance(t, true);
            assert_eq!(l.opacity(), value);
        }
        l.begin(view(), p(10.,10.), 1.);
        assert_eq!(l.opacity(), 255);
        assert_eq!(l.points.len(), 2);
        assert!(l.points[1].begins); // no connecting stroke
        l.advance(5000, true);
        l.end();
        l.advance(7999, true);
        assert!(l.visible());
        l.advance(8000, true);
        assert!(l.selected && !l.visible());
        l.begin(view(), p(5.,6.), 1.);
        assert_eq!(l.points.len(), 1);
        l.end();
        l.advance(10999, false);
        assert_eq!(l.opacity(), 255);
        l.advance(11000, false);
        assert!(!l.visible());
    }

    #[test]
    fn laser_age_is_independent_of_contact_and_ring_uses_one_reservation() {
        let mut l = pointer();
        let capacity = l.points.capacity();
        l.begin(view(), p(0.,0.), 2.);
        l.trace(view(), p(1.9,0.), 2.);
        assert_eq!(l.points.len(), 1);
        l.advance(9000, true);
        l.trace(view(), p(3.,0.), 2.);
        l.advance(10250, true);
        assert_eq!(strength(l.now, l.points[0].when+MAX_AGE_MS, true), 128);
        assert_eq!(l.opacity(), 255);
        l.advance(10500, true);
        assert!(l.down && l.points.len() == 1);
        for i in 0..5000 { l.trace(view(), p(5., (i*2) as f64), 2.); }
        assert_eq!(l.points.len(), CAPACITY);
        assert_eq!(l.points.capacity(), capacity);
        assert_eq!(l.points[0].at.1, 1808.);
        l.advance(22000, true);
        assert!(l.points.is_empty() && l.head().is_some());
        l.end();
        assert!(!l.visible());
    }

    fn render(l: &Laser, layer: &mut Layer, b: &Bitmap, pose: Projection, display: &mut [u8]) -> usize {
        layer.sync(l, pose, b.paper_rgb);
        let mut total = 0;
        let mut frames = 0;
        while layer.pending() {
            frames += 1;
            assert!(frames < 1000, "drawing must make progress");
            let pixels = layer.draw(l, false, |r, bytes| pose.read(b,r,bytes), |r, bytes| {
                assert!(r.w <= 32 && r.h <= 32 && r.x%32 == 0 && r.y%32 == 0);
                for (j, row) in bytes.chunks_exact(r.w as usize*4).enumerate() {
                    let start = (r.y as usize+j)*b.stride()+r.x as usize*4;
                    display[start..start+row.len()].copy_from_slice(row);
                }
                true
            });
            assert!(pixels <= 750_000);
            total += pixels;
        }
        total
    }

    #[test]
    fn laser_desktop_holds_full_strength_three_seconds_then_restores_in_one_step() {
        let mut renderer = Renderer::default();
        renderer.render(259, 141, view(), &[], None).unwrap();
        let b = renderer.front().unwrap();
        let mut display = b.bytes().to_vec();
        let pose = Projection { view: view(), preview: None, dpi: 1., width: 259, height: 141 };
        let mut l = pointer();
        let style = l.style;
        let mut layer = Layer::default();
        l.advance_desktop(10);
        l.begin(view(), p(20., 60.), 1.);
        l.trace(view(), p(200., 60.), 1.);
        l.advance_desktop(100);
        l.end();
        render(&l, &mut layer, b, pose, &mut display);
        assert_ne!(display, b.bytes());
        let bright = display.clone();
        for elapsed in [1, 2499, 2500, 2625, 2750, 2875, 2999] {
            l.advance_desktop(100 + elapsed);
            assert!(l.visible() && l.opacity() == 255);
            render(&l, &mut layer, b, pose, &mut display);
            assert_eq!(display, bright, "the trail dimmed at {elapsed} ms");
        }
        l.advance_desktop(3100);
        assert!(l.selected && !l.visible() && l.style == style);
        render(&l, &mut layer, b, pose, &mut display);
        assert!(layer.empty() && !layer.pending());
        assert_eq!(display, b.bytes());
        l.hover(Some((50., 50.)));
        l.advance_desktop(3101);
        assert_eq!(l.head(), Some((50., 50.)));
    }

    #[test]
    fn laser_cpu_mask_restores_page_crossings_and_hover_do_not_accumulate() {
        let mut renderer = Renderer::default();
        renderer.render(259, 141, view(), &[], None).unwrap();
        let b = renderer.front().unwrap();
        let original = b.bytes().to_vec();
        let mut display = original.clone();
        let pose = Projection { view: view(), preview: None, dpi: 1., width: 259, height: 141 };
        let pixel = |img: &[u8], x: usize, y: usize| { let n = y*b.stride()+x*4; [img[n+2],img[n+1],img[n]] };
        let mut l = pointer();
        let mut layer = Layer::default();
        l.begin(view(), p(20.5, 60.5), 1.);
        assert!(render(&l,&mut layer,b,pose,&mut display) <= 4*1024);
        assert_eq!(pixel(&display,20,64), l.style.color); // touching head
        l.trace(view(), p(200.5, 60.5), 1.);
        l.end();
        render(&l,&mut layer,b,pose,&mut display);
        assert_eq!(pixel(&display,70,60), [255,171,166]);
        assert_eq!(pixel(&display,70,62), l.style.color);
        assert_ne!(pixel(&display,70,64), l.style.color);
        assert_ne!(pixel(&display,70,64), pixel(&original,70,64));
        assert_eq!(pixel(&display,70,69), pixel(&original,70,69));
        let once = display.clone();
        l.begin(view(), p(200.5,60.5), 1.);
        l.trace(view(), ViewSample { pressure: 1., ..p(20.5,60.5) }, 1.);
        l.end();
        render(&l,&mut layer,b,pose,&mut display);
        assert_eq!(display, once);
        assert_eq!(render(&l,&mut layer,b,pose,&mut display), 0);
        display.copy_from_slice(b.bytes()); // ordinary damage and repair
        layer.refresh();
        render(&l,&mut layer,b,pose,&mut display);
        assert_eq!(display, once);
        l.hover(Some((257.,138.)));
        assert!(render(&l,&mut layer,b,pose,&mut display) <= 4*1024);
        l.hover(None);
        render(&l,&mut layer,b,pose,&mut display);
        assert_eq!(display, once);
        l.advance(2750, true);
        render(&l,&mut layer,b,pose,&mut display);
        assert_ne!(display, once);
        assert_ne!(display, original);
        l.advance(3000, true);
        render(&l,&mut layer,b,pose,&mut display);
        assert!(layer.empty());
        assert_eq!(display, original);
        assert_eq!(b.bytes(), original);
    }

    #[test]
    fn laser_screen_width_and_page_anchor_through_scroll_zoom_and_live_projection() {
        use crate::view_navigation::{Preview, Span};
        let mut renderer = Renderer::default();
        renderer.render(256, 200, view(), &[], None).unwrap();
        let b = renderer.front().unwrap();
        let mut display = b.bytes().to_vec();
        let mut l = pointer();
        let mut layer = Layer::default();
        l.begin(view(), p(20.,40.), 1.);
        l.trace(view(), p(90.,40.), 1.);
        l.end();
        let original = Projection { view: view(), preview: None, dpi: 2., width: 256, height: 200 };
        let zoom = Projection { view: Viewport::with_offset(2., 10., 4.).unwrap(), ..original };
        let preview = Projection { preview: Some(Preview { x: Span { src: 10, count: 128, dst: 0, size: 256 },
            y: Span { src: 4, count: 100, dst: 0, size: 200 }, zoom: true }), ..original };
        for (pose, cy) in [(original,40), (preview,72), (zoom,72)] {
            for width in LaserStyle::WIDTHS {
                l.style.width = width;
                render(&l,&mut layer,b,pose,&mut display);
                let thread = [166,171,255];
                let rows = (0..200).filter(|y| {
                    let n = y*b.stride() + 70*4;
                    display[n..n+3] == [32,45,255] || display[n..n+3] == thread
                }).collect::<Vec<_>>();
                assert_eq!(rows, (cy-usize::from(width)..cy+usize::from(width)).collect::<Vec<_>>());
            }
        }
        assert_eq!(l.points[0].at, (20.,40.));
        l.advance(3000, true);
        render(&l,&mut layer,b,zoom,&mut display);
        assert!(layer.empty());
    }

    #[test]
    fn laser_custom_edge_presets_and_large_cleanup_are_bounded() {
        for (paper, rim) in [([255;3], [17,16,16]), ([0;3], [244,241,237])] {
            let brush = paint::Brush::new(LaserStyle { color: paper, width: 5 }, paper, 1.);
            assert_eq!(brush.sample(paper, 3.), rim);
            assert_eq!(brush.sample(paper, 10.), paper);
        }
        let mut renderer = Renderer::default();
        renderer.render(1216, 1216, view(), &[], None).unwrap();
        let b = renderer.front().unwrap();
        let mut display = b.bytes().to_vec();
        let mut layer = Layer::default();
        let mut l = pointer();
        l.style.width = 12;
        let pose = Projection { view: view(), preview: None, dpi: 2., width: 1216, height: 1216 };
        for y in (16..1216).step_by(56) {
            l.begin(view(), p(0., y as f64), 2.);
            l.trace(view(), p(1215., y as f64), 2.);
            l.end();
        }
        assert!(render(&l,&mut layer,b,pose,&mut display) > 750_000);
        l.advance(3000,true);
        assert!(render(&l,&mut layer,b,pose,&mut display) > 750_000);
        assert_eq!(display, b.bytes());
        assert!(layer.empty());
    }

    #[test]
    fn laser_old_marks_fade_under_a_live_contact_without_dimming_new_ones() {
        let mut renderer = Renderer::default();
        renderer.render(144, 96, view(), &[], None).unwrap();
        let b = renderer.front().unwrap();
        let mut display = b.bytes().to_vec();
        let mut layer = Layer::default();
        let mut l = pointer();
        let pose = Projection { view: view(), preview: None, dpi: 1., width: 144, height: 96 };
        l.begin(view(), p(20.,40.), 1.);
        l.end();
        l.advance(2200,true);
        l.begin(view(), p(95.,40.), 1.);
        render(&l,&mut layer,b,pose,&mut display);
        let full = display.clone();
        l.advance(10250,true);
        render(&l,&mut layer,b,pose,&mut display);
        let point = |x: usize| (40*b.stride()+x*4)..(40*b.stride()+x*4+4);
        assert_ne!(display[point(20)], full[point(20)]);
        assert_ne!(display[point(20)], b.bytes()[point(20)]);
        assert_eq!(display[point(95)], full[point(95)]);
        l.advance(10500,true);
        render(&l,&mut layer,b,pose,&mut display);
        assert_eq!(display[point(20)], b.bytes()[point(20)]);
        assert_eq!(display[point(95)], full[point(95)]);
        l.clear();
        render(&l,&mut layer,b,pose,&mut display);
        assert!(layer.empty() && display == b.bytes());
    }
    #[test]
    fn laser_six_hundred_dip_circle_at_200_percent_splits_fades_and_restores() {
        let mut renderer = Renderer::default();
        renderer.render(1408, 1408, view(), &[], None).unwrap();
        let b = renderer.front().unwrap();
        let pose = Projection { view: view(), preview: None, dpi: 2., width: 1408, height: 1408 };
        let mut layer = Layer::default();
        for width in [5, 12] {
            let mut l = pointer();
            l.style.width = width;
            for i in 0..=640 {
                let a = std::f64::consts::TAU * f64::from(i) / 640.;
                let q = p(704. + a.cos()*600., 704. + a.sin()*600.);
                if i == 0 { l.begin(view(), q, 2.); } else { l.trace(view(), q, 2.); }
            }
            l.end();
            for now in [0,2750,3000] {
                l.advance(now,true);
                layer.sync(&l,pose,b.paper_rgb);
                let (mut calls,mut pixels) = (0,0);
                while layer.pending() {
                    let n = layer.draw(&l,false, |r,bytes| pose.read(b,r,bytes), |_,_| true);
                    assert!(n <= 750_000);
                    pixels += n;
                    calls += 1;
                    assert!(calls < 1000);
                }
                assert!((1..1408*1408).contains(&pixels));
                println!("laser {width} DIP, t={now}: {pixels} pixels in {calls} CPU slices");
            }
            assert!(layer.empty());
        }
    }

}
