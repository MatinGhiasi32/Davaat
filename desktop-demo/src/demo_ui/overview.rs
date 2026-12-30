//! The chooser borrows Shapes' right column. Only the displayed buttons own
//! thumbnails. Never grant a jump from another frame's similarly numbered cut.
use super::page_paint::Drawing;
use super::painter::{Align, Surface, CHROME, EDGE, SOFT, TEXT};
use super::{browser::Browser, Act, Box2, Chrome, Geometry, Nav, Role};
use crate::demo_lifecycle::Scope;
use crate::demo_view::{SheetMap, Viewport};
use crate::view_navigation::Limits;
use std::time::{Duration, Instant};
mod raster;
pub(super) use raster::Patch;
use raster::{Batch, Job};

#[derive(Clone, Copy, PartialEq, Debug)]
struct Window {
    first: usize,
    end: usize,
    w: usize,
    h: usize,
}
struct Grid {
    window: Window,
    small: bool,
    top: i32,
    height: i32,
    capacity: usize,
    footer: i32,
}
impl Grid {
    fn new(g: Geometry, bottom: i32, count: usize, limited: bool, anchor: usize) -> Self {
        let (m, c) = (g.metrics, g.panel);
        let small = c.h < m.px(300);
        let footer = bottom - if limited { m.px(20) } else { 0 };
        // Leave the warning at the bottom intact, even in the shortest tall
        // form where the PDF limit notice and paging buttons are both needed.
        let top = if small {
            c.y + m.px(if g.strip { 44 } else { 4 })
        } else {
            (c.y + m.px(60)).min(footer - m.px(44) - m.px(147) - m.px(20))
        };
        let (width, height, capacity) = if small {
            (m.px(72), m.px(102).min(footer - top), 3)
        } else {
            let rows = |room: i32| ((room + m.px(8)) / m.px(175)).clamp(1, 8) as usize;
            let all = rows(footer - top) * 2;
            let slots = if count > all { rows(footer - top - m.px(44)) * 2 } else { all };
            (m.px(104), m.px(147), slots)
        };
        let first = anchor.min(count.saturating_sub(1)) / capacity * capacity;
        let edge = 2 * m.px(3);
        let window = Window {
            first,
            end: (first + capacity).min(count),
            w: (width - edge).max(0) as usize,
            h: (height - edge).max(0) as usize,
        };
        Self { window, small, top, height, capacity, footer }
    }
}

#[derive(Default)]
pub(crate) struct Overview {
    pub open: bool,
    scope: Option<Scope>,
    map: Option<SheetMap>,
    failed: bool,
    current: usize,
    anchor: usize,
    serial: u64,
    job: Option<(SheetMap, Job)>,
    batch: Option<Batch>,
    quiet: Option<Instant>,
    last_view: Option<Viewport>,
    landing: Option<Viewport>,
}
impl Overview {
    pub fn close(&mut self) {
        *self = Self { serial: self.serial, ..Self::default() };
    }
    pub fn moved(&mut self, view: Viewport, now: Instant) {
        if self.last_view.replace(view).is_some_and(|v| v != view) {
            self.pause(now);
        }
    }
    pub fn pause(&mut self, now: Instant) {
        if let Some((_, job)) = &self.job {
            job.cancel();
        }
        self.quiet = Some(now);
    }
    pub fn turn(&mut self, first: usize, serial: u64) {
        if self.open && self.serial == serial && self.map.as_ref().is_some_and(|m| first < m.count()) {
            self.anchor = first;
            self.batch = None;
            self.job = None;
        }
    }
    pub fn jump(
        &mut self,
        scope: Scope,
        current: Option<&SheetMap>,
        index: usize,
        serial: u64,
        g: Geometry,
        limits: Limits,
        view: Viewport,
    ) -> Option<Viewport> {
        if !self.open || self.serial != serial || self.scope != Some(scope) {
            return None;
        }
        // During the idle delay the old plan may already be gone. The displayed
        // cut is still valid on this activation; only a matching plan can adjust x.
        let shown = self.map.as_ref()?;
        let top = shown.top(index)?;
        let left = if current.is_some_and(|m| shown.same(m)) { shown.read(index)?.content_left() } else { None };
        let target = limits.sheet_jump(view, top, left);
        self.land_on(g, target);
        Some(target)
    }
    pub fn land_on(&mut self, g: Geometry, target: Viewport) {
        self.landing = (g.band.w < g.metrics.px(1000)).then_some(target);
    }
    // Do not change geometry while the ordinary sharp navigation request is in flight.
    pub fn landed(&mut self, view: Viewport) -> bool {
        if self.landing.take() == Some(view) {
            self.close();
            return true;
        }
        false
    }
    pub fn tick(
        &mut self,
        now: Instant,
        scope: Scope,
        input: Option<Result<SheetMap, &'static str>>,
        view: Viewport,
        g: Geometry,
        bottom: i32,
    ) -> bool {
        if !self.open || self.quiet.is_some_and(|t| now.duration_since(t) < Duration::from_secs(1)) {
            return false;
        }
        let Some(input) = input else { return false };
        let Ok(map) = input else {
            if self.failed {
                return false;
            }
            self.close();
            self.open = true;
            self.failed = true;
            return true;
        };
        let centre = view.scroll_y_pt() + f64::from(g.canvas.h) * 0.5 / view.scale();
        let current = map.containing(centre);
        let changed = self.scope != Some(scope) || self.map.as_ref().is_none_or(|old| !old.same(&map));
        let anchor = if changed || current != self.current { current } else { self.anchor };
        let window = Grid::new(g, bottom, map.count(), map.truncated(), anchor).window;
        if !changed && self.batch.as_ref().is_some_and(|b| b.window == window) {
            let moved = self.current != current;
            self.current = current;
            self.anchor = anchor;
            return moved;
        }
        // Metadata may appear before the first image. On subsequent edits keep
        // the old scene frozen until every visible replacement can swap together.
        let first = self.map.is_none();
        if first {
            self.install(scope, map.clone(), current, anchor, None);
        }
        if let Some((source, job)) = &mut self.job {
            let stale = !source.same(&map) || job.window != window;
            if stale {
                job.cancel();
            }
            if !job.finished() {
                return first;
            }
            let result = job.take();
            self.job = None;
            if let Some(batch) = result {
                self.install(scope, map, current, anchor, Some(batch));
                return true;
            }
        }
        if let Some(job) = Job::start(map.clone(), window) {
            self.job = Some((map, job));
            first
        } else {
            self.install(scope, map, current, anchor, Some(Batch::empty(window)));
            true
        }
    }
    fn install(&mut self, scope: Scope, map: SheetMap, current: usize, anchor: usize, batch: Option<Batch>) {
        if self.scope != Some(scope) || self.map.as_ref().is_none_or(|old| !old.same(&map)) {
            self.serial += 1;
        }
        self.failed = false;
        self.scope = Some(scope);
        self.map = Some(map);
        self.current = current;
        self.anchor = anchor;
        self.batch = batch;
    }

    pub(super) fn column(&self, out: &mut Chrome, rtl: bool, can_return: bool) {
        let g = out.geometry;
        let (m, c) = (g.metrics, g.panel);
        let count = self.map.as_ref().map_or(0, SheetMap::count);
        let limited = self.failed || self.map.as_ref().is_some_and(SheetMap::truncated);
        let grid = Grid::new(g, out.chooser_bottom(), count, limited, self.anchor);
        let window = grid.window;
        let (y, h) = if !grid.small {
            (c.y + (grid.top - c.y - m.px(44)).clamp(0, m.px(8)), m.px(44))
        } else if g.strip {
            (c.y, m.px(40))
        } else {
            (g.band.h, c.y - g.band.h)
        };
        let header = Box2 { x: c.x + m.px(8), y, w: m.px(if grid.small { 76 } else { 56 }), h };
        out.add(header, "Back", Role::Quiet, Some(Act::CloseOverview));
        if !grid.small && count > 0 {
            let label = if count == 1 { "1 sheet".into() } else { format!("{count} sheets") };
            out.nav(Box2 { x: c.x + m.px(68), w: m.px(80), ..header }, label, Nav::SheetCount, None, false);
        }
        let (x, width) = if grid.small { (88, 52) } else { (152, 80) };
        let button = Box2 { x: c.x + m.px(x), w: m.px(width), ..header };
        let role = if can_return { Role::Quiet } else { Role::Disabled };
        out.add(button, "Return", role, can_return.then_some(Act::Jump(super::Jump::Return)));
        if limited {
            let text = if self.failed { "Overview cannot be shown" } else { "More cannot be shown" };
            out.add(Box2 { y: grid.footer, h: m.px(20), ..c }, text, Role::Quiet, None);
        }
        if count > grid.capacity {
            let prev = window.first.checked_sub(grid.capacity);
            let next = (window.end < count).then_some(window.end);
            for (i, (text, first, arrow)) in
                [("Earlier sheets", prev, Nav::Up), ("More sheets", next, Nav::Down)].into_iter().enumerate()
            {
                let act = first.map(|n| Act::TurnSheets(n, self.serial));
                if grid.small {
                    let r = Box2 { x: c.x + m.px(144 + 44 * i as i32), w: m.px(40), ..header };
                    out.add(r, "", Role::Quiet, act).nav = Some(arrow);
                } else {
                    let r = Box2 {
                        x: c.x + m.px(4 + 116 * i as i32),
                        y: grid.footer - m.px(44),
                        w: m.px(116),
                        h: m.px(44),
                    };
                    out.add(r, text, if act.is_some() { Role::Quiet } else { Role::Disabled }, act);
                }
            }
        }
        let Some(map) = &self.map else { return };
        let cols = if grid.small { 3 } else { 2 };
        for index in window.first..window.end {
            let i = index - window.first;
            let col = if rtl { cols - 1 - i % cols } else { i % cols } as i32;
            let (left, pitch, width) = if grid.small { (8, 76, 72) } else { (12, 112, 104) };
            let r = Box2 {
                x: c.x + m.px(left + col * pitch),
                y: grid.top + m.px((i / cols) as i32 * 175),
                w: m.px(width),
                h: grid.height + if grid.small { 0 } else { m.px(20) },
            };
            let cell = out.add(r, (index + 1).to_string(), Role::Quiet, Some(Act::Sheet(index, self.serial)));
            cell.selected = index == self.current;
            cell.nav = Some(Nav::Sheet { small: grid.small, right: col > 0, paper: map.paper_rgb() });
            cell.preview = self.batch.as_ref().filter(|b| b.window == window).and_then(|b| b.tile(index));
        }
    }
}

impl Browser {
    pub(crate) fn sheet_landed(&mut self, view: Viewport) -> bool {
        if !self.overview.landed(view) {
            return false;
        }
        // Unlike Back, a narrow jump reveals the paper, not the underlying Tools.
        self.shelf.tools = false;
        self.listed = Some(false);
        self.close_shelf();
        true
    }
}

impl<S: Surface> Drawing<'_, S> {
    pub(super) fn sheet(&mut self, cell: &super::CellPaint, small: bool, right: bool, paper: [u8; 3]) -> Result<(), ()> {
        let px = |n| self.m.px(n);
        let r = cell.rect;
        let page = Box2 { h: if small { r.h } else { px(147) }, ..r };
        let (border, edge, fg, weight) = if cell.selected { (2, TEXT, TEXT, 600) } else { (1, EDGE, SOFT, 400) };
        self.rounded(page, 3, edge, CHROME, false)?;
        let pad = self.m.px(border);
        self.rounded(page.inset(pad, pad), 3 - border, paper, edge, false)?;
        let pad = self.m.px(3);
        if let Some(image) = &cell.preview {
            self.out.patch(page.inset(pad, pad), image.bytes())?;
        }
        let label = if small {
            let w = self.m.px(36);
            let badge = Box2 {
                x: if right { r.x + r.w - pad - w } else { r.x + pad },
                y: r.y + r.h - pad - self.m.px(18),
                w,
                h: self.m.px(18),
            };
            self.out.fill(badge, CHROME)?;
            badge
        } else {
            Box2 { y: r.y + page.h, h: r.h - page.h, ..r }
        };
        self.out.label(label, &cell.text, fg, 12, weight, Align::Center)
    }
}

#[cfg(test)]
mod tests;
