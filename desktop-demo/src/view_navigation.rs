//! Portable page navigation. Coordinates are physical canvas pixels, not screen pixels.
//! No touch routed here can produce an ink packet; the panel gets only a qualified tap.

mod glide;
pub(crate) use glide::Glide;
mod writing;
mod jumps;
mod next_writing;
pub(crate) use jumps::JumpOrigin;

use crate::demo_lifecycle::{PaintHit, Scope, DEMO_COORD_PT};
use crate::ruler::{Drag, Ruler};
use std::time::{Duration, Instant};

// Start-to-start, not a sleep after the last paint. Allow a little jitter around a 60 Hz tick.
pub(crate) const NAV_MS: u32 = 15;

// Serialize the nonblocking post with window destruction, never with input or drawing.
#[derive(Default)]
pub(crate) struct WakeWindow(std::sync::Mutex<Option<usize>>);
impl WakeWindow {
    pub fn attach(&self, window: usize) { *self.0.lock().unwrap() = Some(window); }
    pub fn post(&self, send: impl FnOnce(usize)) {
        if let Ok(guard) = self.0.lock() {
            if let Some(window) = *guard { send(window); }
        }
    }
    pub fn detach(&self) {
        if let Ok(mut guard) = self.0.lock() { *guard = None; }
    }
}
use crate::demo_view::{Viewport, MAX_SCALE, MIN_SCALE, PAGE_WIDTH_PT};

const WHEEL_STEP: f64 = 120.0;
const WHEEL_ZOOM: f64 = 1.15;
pub(crate) const WHEEL_UNIT_PT: f64 = 0.6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Wheel { Vertical(i16), Horizontal(i16), Zoom(i16) }
impl Wheel {
    pub(crate) fn decode(horizontal: bool, wparam: usize) -> Option<Self> {
        let delta = (wparam >> 16) as i16;
        let ctrl = wparam & 0x0008 != 0; // MK_CONTROL is message-local.
        match (horizontal, ctrl) {
            (false, false) => Some(Self::Vertical(delta)),
            (false, true) => Some(Self::Zoom(delta)),
            (true, false) => Some(Self::Horizontal(delta)),
            (true, true) => None, // A diagonal Ctrl gesture zooms only once.
        }
    }
}

// A reclassified or resting palm never becomes a finger without a fresh Down.
const AFTER_PEN_MS: u32 = 250;
const MIN_SPAN_PX: f64 = 4.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Point { pub x: f64, pub y: f64 }
impl Point {
    fn distance(self, b: Self) -> f64 { (self.x - b.x).hypot(self.y - b.y) }
    fn midpoint(self, b: Self) -> Self { Self { x: (self.x + b.x) * 0.5, y: (self.y + b.y) * 0.5 } }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Jump {
    Top,
    Last,
    Normal,
    FitWidth,
    Return,
    Next,
}

/// Scroll in page points and zoom relative to the monitor, not physical pixels.
pub(crate) fn bookmark(view: Viewport, normal: f64) -> Viewport {
    Viewport::with_offset(view.scale() / normal, view.scroll_x_pt(), view.scroll_y_pt()).expect("bounded zoom")
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub width: f64,
    pub height: f64,
    pub normal: f64,
    pub slop: f64,
    shelf: f64,
    right: bool,
    infinite: bool,
    page_width: f64,
    has_writing: bool,
    min: (f64, f64),
    heading: Option<f64>,
}
impl Limits {
    pub(crate) fn new(width: i32, height: i32, normal: f64) -> Self {
        Self { width: f64::from(width), height: f64::from(height), normal,
            infinite: false, page_width: PAGE_WIDTH_PT, has_writing: false,
            heading: None, shelf: 0.0, right: false, min: (0., 0.), slop: (normal * 4.0).clamp(4.0, 20.0) }
    }

    pub(crate) fn with_shelf(mut self, width: i32) -> Self {
        self.shelf = f64::from(width);
        self
    }

    pub(crate) fn with_writing(mut self, has_writing: bool) -> Self {
        self.has_writing = has_writing;
        self
    }

    pub(crate) fn with_heading(mut self, top: Option<f64>) -> Self {
        self.heading = top;
        self
    }
    pub(crate) fn with_content(mut self, min: (f64, f64)) -> Self {
        self.min = min;
        self
    }

    // Shelf pixels crop the left edge of the page, not its logical origin.
    // Never persist that crop in a page bookmark or apply it a second time.
    pub(crate) fn uncovered(view: Viewport, left: i32) -> Viewport {
        let x = view.scroll_x_pt() - f64::from(left) / view.scale();
        Viewport::with_offset(view.scale(), x, view.scroll_y_pt()).expect("smaller scroll")
    }

    fn reflow_x(self, view: Viewport, left: i32, scale: f64) -> f64 {
        let x = Self::uncovered(view, left).scroll_x_pt();
        if self.infinite { x + self.shelf / scale }
        else if self.min == (0., 0.) { x.max(0.) + self.shelf / scale }
        else { (x + self.shelf / scale).max(self.min.0) }
    }

    pub(crate) fn reframe(self, view: Viewport, left: i32) -> Viewport {
        let x = self.reflow_x(view, left, view.scale());
        Viewport::with_offset(view.scale(), x, view.scroll_y_pt()).expect("bounded page width")
    }

    pub(crate) fn center(self) -> Point { Point { x: self.width * 0.5, y: self.height * 0.5 } }

    fn scale(self, scale: f64) -> f64 {
        scale.clamp((self.normal * 0.25).max(MIN_SCALE), (self.normal * 4.0).min(MAX_SCALE))
    }

    pub(crate) fn bound(self, scale: f64, x: f64, y: f64) -> Viewport {
        let scale = self.scale(scale);
        if self.infinite {
            let guard = self.page_width;
            let axis = |value: f64, pixels: f64| value.clamp(-guard, (guard - pixels / scale).max(0.));
            return Viewport::with_offset(scale, axis(x, self.width), axis(y, self.height)).expect("bounded infinite view");
        }
        let page_width = self.page_width.max((self.width + self.shelf) / self.normal);
        // On ordinary pages keep the shelf crop. On an extended page the
        // full left edge must be reachable in the *uncovered* canvas.
        let covered = self.shelf / scale;
        let min_x = if self.right || self.min != (0., 0.) { self.min.0 } else { covered };
        let max_x = (page_width - self.width / scale).max(covered);
        let max_y = (f64::from(DEMO_COORD_PT) - self.height / scale).max(0.0);
        Viewport::with_offset(scale, x.clamp(min_x, max_x), y.clamp(self.min.1.min(self.heading.unwrap_or(0.)), max_y)).expect("bounded view")
    }

    pub(crate) fn restore(self, saved: Viewport) -> Viewport {
        let scale = self.scale(saved.scale() * self.normal);
        self.bound(scale, saved.scroll_x_pt() + self.shelf / scale, saved.scroll_y_pt())
    }

    pub(crate) fn jump(self, view: Viewport, jump: Jump, last: Option<(f32, f32)>) -> Viewport {
        if matches!(jump, Jump::Normal) { return self.reset(view); }
        if let (Jump::Last, Some((x, y))) = (jump, last) {
            // Center the low point horizontally, leaving the bottom third for new writing.
            return self.bound(view.scale(), f64::from(x) - self.width * 0.5 / view.scale(),
                f64::from(y) - self.height * (2.0 / 3.0) / view.scale());
        }
        self.bound(view.scale(), self.min.0, self.min.1)
    }

    fn anchor(self, view: Viewport, before: Point, after: Point, scale: f64) -> Viewport {
        let scale = self.scale(scale);
        // Use f64 here (before conversion to the page's f32 ink sample representation).
        self.bound(scale,
            view.scroll_x_pt() + before.x / view.scale() - after.x / scale,
            view.scroll_y_pt() + before.y / view.scale() - after.y / scale)
    }

    pub(crate) fn wheel(self, view: Viewport, delta: i16, at: Option<Point>) -> Viewport {
        if let Some(at) = at {
            self.anchor(view, at, at, view.scale() * WHEEL_ZOOM.powf(f64::from(delta) / WHEEL_STEP))
        } else {
            self.bound(view.scale(), view.scroll_x_pt(), view.scroll_y_pt() - f64::from(delta) * WHEEL_UNIT_PT)
        }
    }

    pub(crate) fn reset(self, view: Viewport) -> Viewport {
        self.anchor(view, self.center(), self.center(), self.normal)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum TouchPhase { Down, Move, Up, Cancel }
#[derive(Clone, Copy, Debug)]
pub(crate) struct Touch {
    pub id: u32,
    pub phase: TouchPhase,
    pub point: Point,
    pub finger: bool,
    pub time: u32,
}
#[derive(Clone, Copy)]
struct Finger { id: u32, at: Point, from: Point, page_hit: Option<PaintHit>, down: u32, last: u32 }
impl Finger {
    fn continues_tap(&mut self, event: Touch) -> bool {
        use crate::input_epoch::older;
        if matches!(event.phase, TouchPhase::Down) || older(event.time, self.down) || older(event.time, self.last) {
            return false;
        }
        self.last = event.time;
        true
    }
}
#[derive(Clone, Copy)]
struct Tap { finger: Finger, hit: PaintHit, study: bool }

// A moving frame is only a projection of the last verified bitmap. Crop the
// source as well as the destination: even a large zoom never spills into the
// panel, reads beyond the DIB, or allocates another full-screen pixel buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub src: i32,
    pub count: i32,
    pub dst: i32,
    pub size: i32,
}

impl Span {
    fn project(length: i32, shift: f64, zoom: f64) -> Self {
        let n = f64::from(length);
        let edge = |v: f64| v.round().clamp(0., n) as i32;
        let src = edge(-shift / zoom);
        let dst = edge(shift);
        Self { src, count: edge((n - shift) / zoom) - src, dst, size: edge(shift + n * zoom) - dst }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Preview { pub x: Span, pub y: Span, pub zoom: bool }

impl Preview {
    // Both the sharp source and the destination (including the four exposed
    // paper strips) are canvas-local. No client-sized stretch is permitted.
    pub(crate) fn fits(self, width:i32, height:i32) -> bool {
        let fits = |span:Span, n:i32| span.src>=0 && span.dst>=0 && span.count>0 && span.size>0
            && span.src<=n-span.count && span.dst<=n-span.size;
        fits(self.x,width) && fits(self.y,height)
    }
    fn project(old: Viewport, next: Viewport, w: i32, h: i32) -> Option<Self> {
        let ratio = next.scale() / old.scale();
        let x = Span::project(w, (old.scroll_x_pt() - next.scroll_x_pt()) * next.scale(), ratio);
        let y = Span::project(h, (old.scroll_y_pt() - next.scroll_y_pt()) * next.scale(), ratio);
        // Refresh exposed edges during long pans or substantial zoom-outs.
        // Zooming in normally needs no new ink until the fingers stop.
        let fraction = if ratio == 1. { 8 } else { 3 };
        (x.count > 0 && y.count > 0 && (w - x.size) * fraction <= w && (h - y.size) * fraction <= h)
            .then_some(Self { x, y, zoom: ratio != 1. })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MotionFrame { Wait, Preview(Preview), Sharp }

// Numbers only, printed after a clean exit. Columns: kind (0 pan, 1 zoom,
// 2 sharp, 3 restore), interval/wait/raster/copy in microseconds, stroke count.
// Intervals are between completed window copies, not display scan-out times.
#[derive(Default)]
pub(crate) struct NavTimings {
    last: Option<Instant>,
    samples: Vec<[u64; 6]>,
}

impl NavTimings {
    pub fn record(&mut self, kind: u64, wait: Duration, raster: Duration, copy: Duration, count: usize) {
        if self.samples.len() >= 900 { return; }
        let now = Instant::now();
        let interval = self.last.replace(now).map_or(Duration::ZERO, |last| now - last);
        let us = |d: Duration| d.as_micros() as u64;
        self.samples.push([kind, us(interval), us(wait), us(raster), us(copy), count as u64]);
    }

    pub fn write(&self, mut out: impl std::io::Write) -> std::io::Result<()> {
        for [kind, interval, wait, raster, copy, count] in &self.samples {
            writeln!(out, "{kind} {interval} {wait} {raster} {copy} {count}")?;
        }
        Ok(())
    }
}

/// One latest target and at most one owner request; neither can replace the exact base until
/// the target raster succeeds. Cancel/loss/pen arrival discards the unpainted tail of a gesture.
#[derive(Default)]
pub(crate) struct Navigation {
    pages: std::collections::HashMap<u64, Viewport>,
    pub restore: Option<Viewport>,
    pub start: nightink::model::WritingStart,
    pub canvas_width: f64,
    pub view_left: i32,
    fingers: [Option<Finger>; 2],
    ruler_drag: Option<Drag>,
    tap: Option<Tap>,
    canvas_start: Option<u32>,
    canvas_tap: Option<(u32, Point, u32)>,
    // Vetoed Study buttons still occupy their contacts. Keep only IDs, never
    // a reusable hit or a page finger that could join a pan or pinch.
    study_holds: std::collections::BTreeSet<u32>,
    moved: bool,
    flick_id: Option<u32>,
    glide: Glide,
    coasting: bool,
    subpixel: (f64, f64),
    pen: Option<u32>,
    last_pen: Option<u32>,
    pub target: Option<Viewport>,
    pub request: Option<Viewport>,
    jump_from: Option<JumpOrigin>,
    started: Option<Instant>,
    motion: Option<Instant>,
    last_copy: Option<Instant>,
    pub timings: Option<NavTimings>,
}

impl Navigation {
    /// A fresh duplicate keeps the applied canvas, including its shelf and signed pan.
    pub(crate) fn duplicated(&mut self, source: Scope, view: Viewport, normal: f64) {
        self.pages.insert(source.page, self.place(view, normal, self.start));
    }

    /// Called only after change_scope succeeds. Activation changes, page ID does not.
    pub(crate) fn switched(&mut self, old: Option<Scope>, view: Viewport, normal: f64, next: Scope,
        start: nightink::model::WritingStart,
    ) {
        if let Some(old) = old { self.pages.insert(old.page, self.place(view, normal, self.start)); }
        let saved = self.pages.remove(&next.page);
        self.open(start, saved);
    }

    pub(crate) fn holding_control(&self) -> bool { self.tap.is_some() || !self.study_holds.is_empty() }
    pub(crate) fn blocks_loss_key(&self) -> bool { self.active() || self.holding_control() }
    pub(crate) fn interrupt_ok(&mut self) {
        if self.tap.is_some_and(|t| t.hit.ok.is_some()) { self.tap = None; }
    }
    pub(crate) fn check_ok_touch(&mut self, event: &mut Touch, hit: Option<PaintHit>, focused: bool,
        life: &crate::demo_lifecycle::Life<impl crate::demo_adapter::DesktopPort>) {
        if hit.is_some_and(|h| h.ok.is_some() && (!focused || !life.ok_current(h))) {
            self.interrupt_ok();
            event.phase = TouchPhase::Cancel;
        }
    }
    pub(crate) fn holding_export(&self) -> bool { self.tap.is_some_and(|tap| tap.hit.export) }
    pub(crate) fn active(&self) -> bool { self.fingers[0].is_some() || self.fingers[1].is_some() }
    pub(crate) fn accepts_finger(&self, time: u32) -> bool {
        self.pen.is_none() && !self.last_pen.is_some_and(|last| time.wrapping_sub(last) < AFTER_PEN_MS)
    }
    pub(crate) fn pen_near(&mut self, id: u32, time: u32) {
        self.pen = Some(id);
        self.last_pen = Some(time);
        // A resting hand can start on a control before the pen enters range.
        self.cancel();
    }
    pub(crate) fn pen_left(&mut self, id: u32, time: u32) {
        if self.pen == Some(id) {
            self.pen = None;
            self.last_pen = Some(time);
        }
    }
    pub(crate) fn focus_lost(&mut self) {
        self.cancel();
        self.pen = None; // A Leave is not guaranteed after leaving the foreground.
    }
    pub(crate) fn cancel(&mut self) {
        self.tap = None;
        self.study_holds.clear();
        self.cancel_page();
    }
    pub(crate) fn take_canvas_tap(&mut self) -> Option<(u32, Point, u32)> { self.canvas_tap.take() }
    pub(crate) fn gliding(&self) -> bool { self.coasting }
    pub(crate) fn tick_glide(&mut self, now: Instant, exact: Viewport, limits: Limits) {
        let Some((dx, dy)) = self.glide.step(now) else { return };
        let view = self.target.unwrap_or(exact);
        // Whole physical pixel steps preserve the strip renderer's row phase;
        // carry the remainder so slow tails and skipped frames lose no distance.
        let dip = limits.normal * 0.75;
        let (x, y) = (dx * dip + self.subpixel.0, dy * dip + self.subpixel.1);
        self.subpixel = (x - x.round(), y - y.round());
        if x.round() != 0. || y.round() != 0. {
            let next = limits.bound(view.scale(), view.scroll_x_pt() - x.round() / view.scale(),
                view.scroll_y_pt() - y.round() / view.scale());
            if next == view { self.glide.clear(); }
            self.target = (next != exact).then_some(next);
        }
        if !self.glide.active() && self.target.is_none() { self.coasting = false; }
    }
    fn cancel_page(&mut self) {
        self.flick_id = None;
        self.coasting = false;
        self.glide.clear();
        self.canvas_start = None;
        self.canvas_tap = None;
        self.fingers = [None; 2];
        self.ruler_drag = None;
        self.moved = false;
        self.motion = None;
        self.jump_from = None;
        self.target = None;
        self.request = None;
    }
    pub(crate) fn capture_lost(&mut self, id: u32) {
        self.canvas_tap = None;
        if self.canvas_start == Some(id) { self.canvas_start = None; }
        self.study_holds.remove(&id);
        if self.fingers.iter().flatten().any(|f| f.id == id) { self.cancel_page(); }
        if self.tap.is_some_and(|t| t.finger.id == id) { self.tap = None; }
    }
    pub(crate) fn knows(&self, id: u32) -> bool {
        self.fingers.iter().flatten().any(|f| f.id == id) || self.tap.is_some_and(|t| t.finger.id == id)
            || self.study_holds.contains(&id)
    }
    pub(crate) fn set_target(&mut self, view: Viewport, exact: Viewport) {
        if self.coasting { self.cancel_page(); }
        self.motion = None;
        self.jump_from = None;
        self.target = (view != exact).then_some(view);
    }
    pub(crate) fn set_motion(&mut self, view: Viewport, exact: Viewport) {
        if self.target == Some(view) { return; }
        self.set_target(view, exact);
        self.motion = self.target.map(|_| Instant::now());
    }

    pub(crate) fn wheel(&mut self, exact: Viewport, limits: Limits, wheel: Wheel, at: Option<Point>) {
        if self.coasting { self.cancel_page(); }
        let view = self.target.unwrap_or(exact);
        let next = match (wheel, at) {
            (Wheel::Vertical(delta), _) => limits.wheel(view, delta, None),
            (Wheel::Zoom(delta), Some(at)) => limits.wheel(view, delta, Some(at)),
            // Positive WM_MOUSEHWHEEL means right. Keep sub-notch deltas in page points.
            (Wheel::Horizontal(delta), _) => limits.bound(view.scale(),
                view.scroll_x_pt() + f64::from(delta) * WHEEL_UNIT_PT, view.scroll_y_pt()),
            _ => return,
        };
        self.set_motion(next, exact);
    }

    pub(crate) fn motion_frame(&mut self, now: Instant, old: Viewport, w: i32, h: i32, shown: Option<Preview>) -> MotionFrame {
        let (Some(target), Some(moved)) = (self.target, self.motion) else { return MotionFrame::Sharp };
        // Finish a sharp request before showing any successor: no jump backwards
        // when a late reply replaces a more recent preview. Finger Up clears motion.
        if self.request.is_some() || now.duration_since(moved) >= Duration::from_millis(48) {
            return MotionFrame::Sharp;
        }
        let Some(next) = Preview::project(old, target, w, h) else { return MotionFrame::Sharp };
        // Input drives these copies, not the 15 ms fallback timer. Collapse the two
        // halves of a pinch and leave a little jitter around a 120 Hz period.
        if shown == Some(next) || (shown.is_some() && self.last_copy.is_some_and(|t| now.duration_since(t) < Duration::from_millis(7))) {
            return MotionFrame::Wait;
        }
        self.last_copy = Some(now);
        MotionFrame::Preview(next)
    }

    pub(crate) fn request_age(&self) -> Duration { self.started.map_or(Duration::ZERO, |t| t.elapsed()) }

    /// Apply the rate limit once, at submission. A reply is never gated a second time.
    /// Finish the one outstanding frame even under continuous motion. Coalesce only
    /// its successor: replacing the in-flight request can outrun every owner reply.
    pub(crate) fn next_frame(&mut self, now: Instant) -> Option<Viewport> {
        let target = self.target?;
        if self.request.is_none() {
            if self.started.is_some_and(|t| now.duration_since(t) < Duration::from_millis(NAV_MS.into())) {
                return None;
            }
            self.started = Some(now);
            self.request = Some(target);
        }
        self.request
    }

    /// Never replace a newer movement with an earlier reply. An over-limit candidate
    /// simply leaves the last displayed view (and its ink permission) alone.
    pub(crate) fn settled(&mut self, requested: Viewport) -> Option<JumpOrigin> {
        self.request = None;
        if self.target != Some(requested) { return None; }
        self.target = None;
        if !self.glide.active() { self.coasting = false; }
        self.jump_from.take()
    }

    #[cfg(test)]
    pub(crate) fn touch(
        &mut self, event: Touch, exact: Viewport, limits: Limits, page: bool, hit: Option<PaintHit>,
        pen_contact: bool,
    ) -> Option<PaintHit> {
        self.touch_on(event, exact, limits, page, hit, pen_contact, false)
    }

    #[cfg(test)]
    pub(crate) fn touch_on(
        &mut self, event: Touch, exact: Viewport, limits: Limits, page: bool, hit: Option<PaintHit>,
        pen_contact: bool, study_button: bool,
    ) -> Option<PaintHit> {
        self.touch_with_ruler(event, exact, limits, page, hit, pen_contact, study_button, None)
    }

    pub(crate) fn touch_with_ruler(
        &mut self, event: Touch, exact: Viewport, limits: Limits, page: bool, hit: Option<PaintHit>,
        pen_contact: bool, study_button: bool, mut ruler: Option<&mut Ruler>,
    ) -> Option<PaintHit> {
        self.canvas_tap = None;
        let Touch { id, phase, point, finger, time } = event;
        let dip = limits.normal * 0.75;
        let at = (point.x / dip, point.y / dip);
        if matches!(phase, TouchPhase::Down) {
            if self.coasting { self.cancel_page(); return None; }
            // Any additional contact vetoes inertia, even after it lifts.
            self.flick_id = None;
            self.glide.clear();
        }
        if matches!(phase, TouchPhase::Down) || self.canvas_start == Some(id) && (!page || hit.is_some()) {
            self.canvas_start = None;
        }
        let slot = self.fingers.iter().position(|f| f.is_some_and(|f| f.id == id));
        if pen_contact { self.cancel(); return None; }
        if !self.accepts_finger(time) { self.cancel(); return None; }
        if matches!(phase, TouchPhase::Cancel) || !finger {
            self.capture_lost(id);
            return None;
        }
        if self.study_holds.contains(&id) {
            if matches!(phase, TouchPhase::Up) { self.study_holds.remove(&id); }
            return None;
        }
        if self.tap.is_some_and(|tap| tap.finger.id == id) {
            let mut tap = self.tap.unwrap();
            if tap.finger.from.distance(point) > limits.slop || hit != Some(tap.hit)
                || tap.study && !tap.finger.continues_tap(event)
                || tap.hit.ok.is_some() && (matches!(phase, TouchPhase::Down)
                    || time.wrapping_sub(tap.finger.down) >= 1u32 << 31) {
                if tap.study && !matches!(phase, TouchPhase::Up) { self.study_holds.insert(id); }
                self.tap = None;
            } else if matches!(phase, TouchPhase::Up) {
                self.tap = None;
                return Some(tap.hit);
            } else { self.tap = Some(tap); }
            return None;
        }
        if let Some(slot) = slot {
            // Veto only the reveal; retain the finger and all pan/pinch geometry.
            let f = self.fingers[slot].as_mut().unwrap();
            if self.canvas_start == Some(id) && !f.continues_tap(event) { self.canvas_start = None; }
            if f.page_hit.is_some() && !f.continues_tap(event) { f.page_hit = None; }
        }
        match (phase, slot) {
            (TouchPhase::Down, None) => {
                let other_tap = self.holding_control();
                if let Some(old) = self.tap.take().filter(|tap| tap.study) {
                    self.study_holds.insert(old.finger.id);
                }
                for finger in self.fingers.iter_mut().flatten() { finger.page_hit = None; }
                // A covered line is a tap candidate, not a control that steals
                // a pan. Any move, second finger or frame change can veto it.
                let page_hit = if page && !other_tap && !self.active() { hit } else { None };
                let f = Finger { id, at: point, from: point, page_hit, down: time, last: time };
                if page {
                    if let Some(slot) = self.fingers.iter().position(Option::is_none) {
                        // Only two starts *on* the ruler turn it. A mixed pair
                        // belongs to the page, just like a pinch entirely off it.
                        // A page tap that dismisses the shelf must not also move or reset the ruler.
                        let drag = ruler.as_ref().filter(|_| hit.is_none()).and_then(|r| r.drag_at((point.x, point.y)));
                        self.ruler_drag = if self.active() {
                            self.ruler_drag.and(drag).map(|_| Drag::Turn)
                        } else { drag };
                        if !other_tap && !self.active() && hit.is_none() && self.ruler_drag.is_none() {
                            self.canvas_start = Some(id);
                        }
                        if !other_tap && !self.active() && self.ruler_drag.is_none() {
                            self.flick_id = Some(id);
                            self.glide.sample(time, at);
                        }
                        self.fingers[slot] = Some(f);
                        if self.fingers.iter().all(Option::is_some) { self.moved = true; }
                    }
                } else if !other_tap && !self.active() {
                    self.tap = hit.map(|hit| Tap { finger: f, hit, study: study_button });
                } else if study_button {
                    self.study_holds.insert(id);
                }
            }
            (TouchPhase::Up, Some(slot)) => {
                // No transform on membership changes. Rebase on the survivor's latest point.
                let f = self.fingers[slot].take().unwrap();
                let tap = !self.moved && page && f.page_hit == hit && f.from.distance(point) < limits.slop;
                if let Some(drag) = self.ruler_drag {
                    if tap && drag == Drag::Angle {
                        if let Some(r) = ruler { r.reset(); }
                    }
                    self.ruler_drag = self.active().then_some(Drag::Slide);
                }
                if !self.active() {
                    if self.moved && self.flick_id == Some(id) {
                        self.glide.sample(time, at);
                        self.glide.release(time, Instant::now());
                        self.coasting = self.glide.active();
                        self.subpixel = (0., 0.);
                    }
                    self.flick_id = None;
                    self.moved = false;
                    // A displaced preview cannot authorize pen Down. Coast on
                    // verified sharp views, never by advancing a projection.
                    self.motion = None;
                }
                if self.canvas_start == Some(id) {
                    self.canvas_start = None;
                    if tap && hit.is_none() { self.canvas_tap = Some((id, f.from, time)); }
                }
                if tap { return hit; }
            }
            (TouchPhase::Move, Some(slot)) => {
                let f = self.fingers[slot].unwrap();
                let other = self.fingers[1 - slot];
                if self.flick_id == Some(id) { self.glide.sample(time, at); }
                if !self.moved && f.from.distance(point) < limits.slop {
                    if !page || f.page_hit != hit { self.fingers[slot] = Some(Finger { page_hit: None, ..f }); }
                    return None;
                }
                self.fingers[slot] = Some(Finger { at: point, ..f });
                self.moved = true;
                if let (Some(drag), Some(r)) = (self.ruler_drag, ruler.as_deref_mut()) {
                    r.drag(drag, (f.at.x, f.at.y), (point.x, point.y), other.map(|o| (o.at.x, o.at.y)));
                    return None;
                }
                let view = self.target.unwrap_or(exact);
                let (before, after, scale) = if let Some(other) = other {
                    let old = f.at.distance(other.at);
                    let new = point.distance(other.at);
                    let ratio = if old >= MIN_SPAN_PX && new >= MIN_SPAN_PX { new / old } else { 1.0 };
                    (f.at.midpoint(other.at), point.midpoint(other.at), view.scale() * ratio)
                } else { (f.at, point, view.scale()) };
                self.set_motion(limits.anchor(view, before, after, scale), exact);
            }
            _ => {} // A third, cancelled or palm Down never joins via an Update.
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_lifecycle::PaintTag;
    use TouchPhase::*;

    #[test]
    fn pan_and_pinch_copy_only_inside_the_verified_page() {
        use crate::demo_ui::{Geometry,Metrics,Box2,paint::{Damage,PanelPaint}};
        use crate::guide_paint::PaintRect;
        let old=Viewport::with_offset(2.,80.,120.).unwrap();
        let g=Geometry::new(Metrics::new(192),2880,1760).unwrap();
        let c=g.canvas;
        let damage=|b:Box2| Damage::new(PaintRect{left:b.x,top:b.y,right:b.x+b.w,bottom:b.y+b.h},g,true);
        let panel=PanelPaint::default();
        let tag=PaintTag{generation:3,raster:6};
        assert_eq!(panel.painted(damage(g.client()),Some(tag)),Some(tag));
        for (scale,x,y) in [(2.,92.,114.),(2.,68.,127.),(3.,120.,150.),(1.5,80.,120.)] {
            let next=Viewport::with_offset(scale,x,y).unwrap();
            let p=Preview::project(old,next,c.w,c.h).unwrap();
            assert!(p.fits(c.w,c.h));
            let dst=Box2{x:c.x+p.x.dst,y:c.y+p.y.dst,w:p.x.size,h:p.y.size};
            assert!(dst.y>=g.band.h+g.metrics.px(40) && dst.x+dst.w<=g.panel.x);
            let copy=damage(dst);
            assert!(copy.canvas && !copy.panel);
            let moving=damage(c);
            assert!(!moving.panel && moving.canvas);
            assert_eq!(panel.painted(moving,None),None); // projected ink never qualifies
            let sharp=panel.navigation(c).unwrap();
            assert_eq!(sharp,c);
            assert!(!damage(sharp).panel);
            assert_eq!(panel.painted(damage(sharp),Some(tag)),Some(tag));
        }
        // Missing any edge of the final sharp copy cannot re-authorize the controls.
        for (dx,dy,dw,dh) in [(1,0,1,0),(0,1,0,1),(0,0,1,0),(0,0,0,1)] {
            panel.withdraw();
            let partial=Box2{x:c.x+dx,y:c.y+dy,w:c.w-dw,h:c.h-dh};
            assert_eq!(panel.painted(damage(partial),Some(tag)),None);
            assert_eq!(panel.get(),None);
        }
    }

    #[test]
    fn project_exact_overlap_for_diagonal_pan_and_centered_pinch() {
        let old = Viewport::with_offset(2., 80., 120.).unwrap();
        let pan = Viewport::with_offset(2., 92., 114.).unwrap();
        let p = Preview::project(old, pan, 800, 600).unwrap();
        assert_eq!(p.x, Span { src: 24, count: 776, dst: 0, size: 776 });
        assert_eq!(p.y, Span { src: 0, count: 588, dst: 12, size: 588 });
        let pinch = Viewport::with_offset(4., 180., 195.).unwrap();
        let z = Preview::project(old, pinch, 800, 600).unwrap();
        assert_eq!(z.x, Span { src: 200, count: 400, dst: 0, size: 800 });
        assert_eq!(z.y, Span { src: 150, count: 300, dst: 0, size: 600 });
        let out = Preview::project(old, Viewport::with_offset(1.5, 80., 120.).unwrap(), 800, 600).unwrap();
        assert_eq!(out.x, Span { src: 0, count: 800, dst: 0, size: 600 });
        assert_eq!(out.y, Span { src: 0, count: 600, dst: 0, size: 450 });
        assert!(Preview::project(old, Viewport::new(1., 0.).unwrap(), 800, 600).is_none());
        assert!(Preview::project(old, Viewport::with_offset(2., 80., 170.).unwrap(), 800, 600).is_none());
    }

    #[test]
    fn motion_is_local_until_lift_pause_or_exposed_edge_and_never_outruns_a_sharp_request() {
        let old = Viewport::with_offset(2., 100., 120.).unwrap();
        let mut n = Navigation::default();
        page(&mut n, event(1, Down, 200., 200.));
        page(&mut n, event(1, Move, 190., 180.));
        let start = n.motion.unwrap();
        assert_eq!(n.request_age(), Duration::ZERO);
        let MotionFrame::Preview(first) = n.motion_frame(start, old, 900, 600, None) else { panic!() };
        assert!(n.request.is_none());
        page(&mut n, event(1, Move, 180., 170.));
        let next = n.motion.unwrap();
        n.last_copy = Some(next);
        assert_eq!(n.motion_frame(next, old, 900, 600, Some(first)), MotionFrame::Wait);
        let at = |ms| next + Duration::from_millis(ms);
        let MotionFrame::Preview(second) = n.motion_frame(at(8), old, 900, 600, Some(first)) else { panic!() };
        assert_eq!(second.x.src, 20);
        assert_eq!(second.y.src, 30);
        assert_eq!(n.motion_frame(at(24), old, 900, 600, Some(second)), MotionFrame::Wait);
        assert_eq!(n.motion_frame(at(48), old, 900, 600, Some(second)), MotionFrame::Sharp);
        page(&mut n, event(1, Up, 180., 170.));
        assert_eq!(n.motion_frame(at(9), old, 900, 600, Some(second)), MotionFrame::Sharp);
        let request = n.next_frame(at(9)).unwrap();
        n.set_motion(Viewport::with_offset(2., 105., 122.).unwrap(), old);
        assert_eq!(n.motion_frame(at(19), old, 900, 600, Some(second)), MotionFrame::Sharp);
        assert_eq!(n.next_frame(at(19)), Some(request));
    }

    #[test]
    fn timings_are_bounded_numeric_rows_without_page_or_position() {
        let mut nav = Navigation::default();
        assert!(nav.timings.is_none());
        let log = nav.timings.insert(NavTimings::default());
        for _ in 0..1000 {
            log.record(2, Duration::from_micros(100), Duration::from_millis(5), Duration::from_micros(452), 82);
        }
        let mut out = vec![];
        log.write(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 900);
        assert_eq!(text.lines().next(), Some("2 0 100 5000 452 82"));
        assert!(text.bytes().all(|b| b.is_ascii_digit() || b == b' ' || b == b'\n'));
    }

    #[test]
    fn navigation_fake_clock_counts_ticks_and_stops_on_exact_target() {
        // A move 1 ms after each paint, then no input while waiting for it. Fixed 1 ms
        // owner and 4 ms CPU costs. Simulate 31 frames; compare 30 steady intervals.
        fn run(old: bool, post: bool) -> (u64, u64, u64) {
            let start = Instant::now();
            let timer = if old { 34 } else { u64::from(NAV_MS) };
            let mut n = Navigation::default();
            let mut exact = Viewport::new(1., 0.).unwrap();
            let (mut frames, mut ticks, mut now, mut movement) = (0, 0, 0u64, 0);
            let (mut first, mut last, mut ready) = (0, 0, None);
            while frames < 31 {
                assert!(now < 5000);
                let tick = now > 0 && now % timer == 0;
                if tick { ticks += 1; }
                if now == movement { n.set_target(Viewport::new(1., exact.scroll_y_pt() + 1.).unwrap(), exact); }
                if tick || now == movement || (post && ready == Some(now)) {
                    let target = if old {
                        n.target.filter(|_| frames == 0 || now - last >= 34)
                    } else { n.next_frame(start + Duration::from_millis(now)) };
                    if let Some(target) = target {
                        if ready.is_some_and(|t| now >= t) {
                            now += 4;
                            exact = target;
                            n.settled(target);
                            ready = None;
                            last = now;
                            if frames == 0 { first = now; ticks = 0; }
                            frames += 1;
                            movement = now + 1;
                        } else { ready.get_or_insert(now + 1); }
                    }
                }
                now += 1;
            }
            assert_eq!(exact.scroll_y_pt(), 31.);
            for i in 1..100 { assert!(n.next_frame(start + Duration::from_millis(now + i * timer)).is_none()); }
            (ticks, last - first, first)
        }
        let old = run(true, false);
        let new = run(false, true);
        let fallback = run(false, false);
        eprintln!("fake clock (ticks/30 intervals, elapsed ms, first paint ms): old={old:?}, wake={new:?}, timer fallback={fallback:?}");
        assert_eq!(old, (90, 3060, 38));
        assert_eq!(new, (30, 450, 5));
        assert_eq!(fallback, (30, 450, 19));
    }

    #[test]
    fn continuous_navigation_never_starves_and_finishes_at_latest_target() {
        // 1 s of movement, a one-slot owner, 4 ms of CPU paint, then drain the tail.
        // A move during paint is handled before starting another frame. No frame queue.
        for period in [4u64, 8] {
            for round_trip in [1u64, 10, 20] {
                let start = Instant::now();
                let mut n = Navigation::default();
                let mut exact = Viewport::new(1., 0.).unwrap();
                let (mut movement, mut pending, mut painting) = (None, None, None);
                let (mut frames, mut last, mut longest) = (0, 0, 0);
                for ms in 0..=1150 {
                    if ms <= 1000 && ms % period == 0 {
                        movement = Some(Viewport::new(1., ms as f64 + 1.).unwrap());
                    }
                    let mut drive = ms % u64::from(NAV_MS) == 0;
                    if let Some((view, done)) = painting {
                        if ms < done { continue; }
                        painting = None;
                        n.settled(view);
                        exact = view;
                        frames += 1;
                        longest = longest.max(ms - last);
                        last = ms;
                        drive = true; // try the newest target immediately after painting
                    }
                    if let Some(target) = movement.take() {
                        n.set_target(target, exact);
                        drive = true;
                    }
                    if !drive && !pending.is_some_and(|(_, ready)| ms >= ready) { continue; }
                    let Some(wanted) = n.next_frame(start + Duration::from_millis(ms)) else { continue };
                    if let Some((sent, ready)) = pending {
                        if ms < ready { continue; }
                        pending = None;
                        if sent == wanted {
                            painting = Some((sent, ms + 4));
                            continue;
                        }
                    }
                    pending = Some((wanted, ms + round_trip));
                }
                eprintln!("movement={period}ms owner={round_trip}ms frames={frames} max_gap={longest}ms final={} at {last}ms", exact.scroll_y_pt());
                assert!(frames >= 40 && longest <= 32, "navigation starved: {period}ms input, {round_trip}ms owner");
                assert_eq!(exact, Viewport::new(1., 1001.).unwrap());
                assert!(last <= 1060 && n.target.is_none() && n.request.is_none());
            }
        }
    }

    #[test]
    fn navigation_newest_target_survives_until_display_or_cancellation() {
        let mut n = Navigation::default();
        let now = Instant::now();
        let exact = Viewport::new(1., 0.).unwrap();
        let a = Viewport::new(1., 1.).unwrap();
        let b = Viewport::new(2., 4.).unwrap();
        n.set_target(a, exact);
        assert_eq!(n.next_frame(now), Some(a));
        n.set_target(Viewport::new(1.5, 2.).unwrap(), exact);
        n.set_target(b, exact);
        assert_eq!(n.next_frame(now), Some(a));
        n.settled(a);
        assert_eq!(n.next_frame(now), None);
        assert_eq!(n.next_frame(now + Duration::from_millis(NAV_MS.into())), Some(b));
        n.cancel();
        assert_eq!(n.next_frame(now + Duration::from_secs(1)), None);
    }

    #[test]
    fn navigation_window_wake_cannot_post_after_detach() {
        let window = WakeWindow::default();
        window.attach(8);
        let mut posted = vec![];
        window.post(|id| posted.push(id));
        window.detach();
        window.post(|_| panic!("posted to a destroyed window"));
        assert_eq!(posted, [8]);
    }

    fn event(id: u32, phase: TouchPhase, x: f64, y: f64) -> Touch {
        Touch { id, phase, point: Point { x, y }, finger: true, time: 1000 }
    }
    fn page(nav: &mut Navigation, touch: Touch) {
        let exact = Viewport::with_offset(2.0, 100.0, 120.0).unwrap();
        let hit = nav.touch(touch, exact, Limits::new(900, 600, 2.0), true, None, false);
        assert_eq!(hit, None);
    }

    #[test]
    fn glide399_pinch_veto_brake_and_page_limit() {
        let limits = Limits::new(500, 300, 2.);
        let view = Viewport::new(2., 120.).unwrap();
        let drag = |pinch| {
            let mut n = Navigation::default();
            let mut send = |id, phase, y, time| {
                n.touch(Touch { time, ..event(id, phase, 80., y) }, view, limits, true, None, false);
            };
            send(1, Down, 40., 100);
            if pinch { send(2, Down, 120., 105); send(2, Up, 120., 110); }
            send(1, Move, 145., 140);
            send(1, Up, 145., 145);
            n
        };
        assert!(!drag(true).gliding());
        let mut n = drag(false);
        assert!(n.gliding());
        page(&mut n, event(2, Down, 30., 30.));
        page(&mut n, event(2, Up, 30., 30.));
        assert!(!n.gliding() && n.take_canvas_tap().is_none() && n.target.is_none());
        let mut n = drag(false);
        n.tick_glide(Instant::now() + Duration::from_secs(2), view, limits);
        let top = n.target.unwrap();
        assert_eq!(top.scroll_y_pt(), 0.);
        n.settled(top);
        assert!(!n.gliding());
    }

    #[test]
    fn text395_finger_tap_only_on_clean_solo_lift() {
        for mode in 0..7 {
            let mut n = Navigation::default();
            page(&mut n, event(1, Down, 40., 80.));
            match mode {
                1 => page(&mut n, event(1, Move, 70., 80.)),
                2 => page(&mut n, event(2, Down, 70., 80.)),
                3 => n.capture_lost(1),
                4 => n.pen_near(4, 998),
                5 => page(&mut n, Touch { finger:false, ..event(1, Move, 40.,80.) }),
                6 => n.focus_lost(),
                _ => {}
            }
            page(&mut n, event(1, Up, 41., 80.));
            assert_eq!(n.take_canvas_tap().is_some(), mode == 0);
            assert!(n.take_canvas_tap().is_none());
        }
    }
    #[test]
    fn signed_limits_do_not_change_opening_or_ordinary_page_limits() {
        use nightink::model::WritingStart;
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            for normal in [4. / 3., 8. / 3.] {
                for shelf in [0, 280] {
                    let plain = Limits::new(900, 600, normal).with_shelf(shelf).for_start(start);
                    let limits = plain.with_content((-7825., -53.));
                    let mut nav = Navigation::default();
                    nav.open(start, None);
                    let base = Viewport::new(normal, 0.).unwrap();
                    assert_eq!(nav.reflow(plain, base, normal, start), nav.reflow(limits, base, normal, start));
                    for zoom in [0.25, 0.5, 1., 2., 4.] {
                        let scale = normal * zoom;
                        let min = if start.right() { 0. } else { f64::from(shelf) / scale };
                        assert_eq!(plain.with_content((0., 0.)).bound(scale, -9000., -500.),
                            Viewport::with_offset(scale, min, 0.).unwrap());
                        assert_eq!(plain.bound(scale, 1e6, 1e6), limits.bound(scale, 1e6, 1e6));
                        let view = limits.bound(scale, -9000., -500.);
                        assert_eq!(view, Viewport::with_offset(scale, -7825., -53.).unwrap());
                        let first = limits.page_jump(base, Jump::Top, Some((-7800., -28.)), start);
                        let x = if start.right() { start.edge() - limits.width / normal } else { 0. };
                        assert_eq!(first, limits.bound(normal, x, -53.));
                        let top = limits.page_jump(first, Jump::Top, Some((-7800., -28.)), start);
                        assert_eq!(top, limits.bound(normal, -9000., -500.));
                        assert_eq!(limits.page_jump(view, Jump::Last, Some((-7800., -28.)), start), view);
                        let nonzero = limits.bound(scale, -7600., -10.);
                        nav.wheel(nonzero, limits, Wheel::Horizontal(-500), None);
                        nav.wheel(nonzero, limits, Wheel::Vertical(120), None);
                        assert_eq!(nav.target, Some(view));
                        nav.cancel();
                    }
                }
            }
        }
    }

    #[test]
    fn signed_shelf_reflow_and_top_reach_off_axis_marks_without_a_blank_corner() {
        use nightink::model::{PageStyle, WritingStart};
        let plain = Limits::new(1200, 900, 1.);
        let closed = plain.with_content((-7825., -53.));
        let shelf = Limits::new(920, 900, 1.).with_shelf(280).with_content(closed.min);
        let short = PageStyle::decode("dir=rtl;edge=180").look().start;
        for start in [WritingStart::LEFT, WritingStart::RIGHT, short] {
            let mut nav = Navigation::default();
            nav.open(start, None);
            let base = Viewport::new(1., 0.).unwrap();
            assert_eq!(nav.reflow(plain, base, 1., start), nav.reflow(closed, base, 1., start));
            nav.applied(closed, start);
            let mark = (-7800., 43000.);
            let jump = |l: Limits, v| l.for_start(start).page_jump(v, Jump::Top, Some(mark), start);
            let first = jump(closed, base);
            assert_eq!(first.scroll_y_pt(), -53.);
            let top = jump(closed, first);
            let (x, y) = top.to_view(mark.0, mark.1).unwrap();
            assert_eq!((x, y), (25., 450.));
            let open = nav.reflow(shelf, top, 1., start);
            nav.applied(shelf, start);
            assert_eq!(nav.reflow(closed, open, 1., start), top);
            let first = jump(shelf, open);
            assert_eq!(first.scroll_y_pt(), -53.);
            assert_eq!(jump(shelf, first), top);
            // A mere left overhang far down must not hijack a return to the top.
            let left = closed.with_content((-26., 0.)).for_start(start);
            let tip = Some((-1., 43000.));
            let start_view = left.page_jump(open, Jump::Top, tip, start);
            assert_eq!(start_view, left.page_jump(base, Jump::Top, None, start));
            assert_eq!(start_view.scroll_y_pt(), 0.);
            let found = left.page_jump(start_view, Jump::Top, tip, start);
            assert_eq!(found.to_view(-1., 43000.).unwrap(), (25., 450.));
        }
    }

    #[test]
    fn finger_pan_and_zoom_cross_zero_but_never_move_an_active_pen() {
        let limits = Limits::new(900, 600, 1.).with_content((-7825., -53.));
        let exact = Viewport::new(1., 0.).unwrap();
        let mut nav = Navigation::default();
        for down in [true, false] {
            nav.touch(event(1, Down, 40., 20.), exact, limits, true, None, down);
            nav.touch(event(1, Move, 140., 40.), exact, limits, true, None, down);
            if down { assert!(nav.target.is_none()); }
        }
        let pan = nav.target.unwrap();
        assert_eq!(pan, Viewport::with_offset(1., -100., -20.).unwrap());
        let zoom = limits.wheel(pan, 120, Some(Point { x: 80., y: 10. }));
        assert_eq!(zoom.to_page(80., 10.), pan.to_page(80., 10.));
        nav.pen_near(7, 1002);
        assert!(nav.target.is_none() && !nav.active());
    }

    #[test]
    fn drag_and_pinch_keep_the_midpoint_and_continue_on_either_survivor() {
        for (lift, keep, x) in [(1, 2, 460.0), (2, 1, 160.0)] {
            let mut n = Navigation::default();
            page(&mut n, event(1, Down, 200.0, 200.0));
            page(&mut n, event(1, Move, 199.0, 201.0));
            assert!(n.target.is_none());
            page(&mut n, event(1, Move, 160.0, 140.0));
            let pan = n.target.unwrap();
            assert_eq!(pan, Viewport::with_offset(2.0, 120.0, 150.0).unwrap());
            n.request = Some(pan);
            page(&mut n, event(2, Down, 360.0, 140.0));
            page(&mut n, event(2, Move, 460.0, 140.0));
            let pinch = n.target.unwrap();
            assert_eq!(pinch.scale(), 3.0);
            assert_eq!(pan.to_page(260.0, 140.0), pinch.to_page(310.0, 140.0));
            n.settled(pan); // Earlier reply must not swallow a new target.
            page(&mut n, event(lift, Up, 0.0, 0.0));
            assert_eq!(n.target, Some(pinch));
            page(&mut n, event(keep, Move, x - 30.0, 80.0));
            let drag = n.target.unwrap();
            assert_eq!(drag.to_page(x - 30.0, 80.0), pinch.to_page(x, 140.0));
            page(&mut n, event(keep, Up, 0.0, 0.0));
            assert!(!n.active());
            n.settled(drag);
            assert!(n.target.is_none());
        }
    }

    #[test]
    fn pen_arrival_palm_capture_and_cancel_discard_unpainted_motion() {
        let mut n = Navigation::default();
        page(&mut n, Touch { finger: false, ..event(1, Down, 100.0, 100.0) });
        page(&mut n, event(1, Move, 50.0, 50.0));
        assert!(!n.active());
        for reason in 0..4 {
            page(&mut n, event(2, Down, 100.0, 100.0));
            page(&mut n, event(2, Move, 50.0, 50.0));
            n.request = n.target;
            assert!(n.request.is_some());
            match reason {
                0 => page(&mut n, event(2, Cancel, 50.0, 50.0)),
                1 => n.capture_lost(2),
                2 => n.focus_lost(),
                _ => n.pen_near(7, 1000),
            }
            page(&mut n, event(2, Move, 20.0, 20.0));
            assert!(!n.knows(2) && n.target.is_none() && n.request.is_none());
        }
        page(&mut n, event(3, Down, 80.0, 70.0));
        assert!(!n.active());
        n.pen_left(7, 1000);
        page(&mut n, event(4, Down, 80.0, 70.0));
        assert!(!n.active());
        page(&mut n, Touch { time: 1400, ..event(5, Down, 80.0, 70.0) });
        assert!(n.active());
    }

    #[test]
    fn hovering_pen_and_grace_period_block_controls_on_both_edges() {
        for (x,y) in [(1350., 280.), (86., 22.)] {
            let mut n = Navigation::default();
            let hit = PaintHit { ok: None, restore: None, export: false, tag: PaintTag { generation: 1, raster: 2 }, index: 1, lost: 0 };
            let send = |n: &mut Navigation, phase, time, contact| n.touch(
                Touch { time, ..event(5, phase, x, y) }, Viewport::new(2.,0.).unwrap(),
                Limits::new(1200,772,2.), false, Some(hit), contact);
            send(&mut n, Down, 950, false);
            n.pen_near(7, 1000);
            assert!(!n.knows(5));
            assert_eq!(send(&mut n, Up, 1010, false), None);
            send(&mut n, Down, 1020, false);
            assert!(!n.knows(5));
            assert_eq!(send(&mut n, Up, 1030, false), None);
            n.pen_left(7, 1100);
            send(&mut n, Down, 1110, false);
            let later = 1100 + AFTER_PEN_MS;
            assert_eq!(send(&mut n, Up, later, false), None);
            send(&mut n, Down, later+1, true);
            assert_eq!(send(&mut n, Up, later+2, false), None);
            send(&mut n, Down, later+3, false);
            assert_eq!(send(&mut n, Up, later+4, false), Some(hit));
        }
    }

    #[test]
    fn loss_touch_cannot_install_after_fold_or_survive_interruption() {
        for mode in ["fold", "focus", "later", "reissue"] {
            let mut life = crate::pump_tests::closing_loss();
            let tag = PaintTag { generation: life.desired().unwrap(), raster: 7 };
            life.show(tag.generation);
            let (b, scene, pp, hit) = crate::demo_ui::paint::ok_fixture(&life, tag);
            let mut nav = Navigation::default();
            let limits = Limits::new(640, 400, 1.);
            let mut down = Touch { time: 300, ..event(5, Down, 8., 80.) };
            life.pump_before(Default::default());
            assert!(life.ok_current(hit));
            if mode == "fold" { life.interrupt_ok(); } // different-id loss or transient disable
            nav.check_ok_touch(&mut down, Some(hit), mode != "focus", &life);
            assert!(nav.touch(down, life.viewport(), limits, false, Some(hit), false).is_none());
            assert_eq!(nav.blocks_loss_key(), matches!(mode, "later" | "reissue"));
            if mode == "later" { life.interrupt_ok(); nav.interrupt_ok(); }
            life.pump_after(Default::default());
            if mode == "reissue" {
                pp.withdraw();
                let r = scene.geometry.client();
                let damage = crate::demo_ui::paint::Damage::new(crate::guide_paint::PaintRect {
                    left: 0, top: 0, right: r.w, bottom: r.h }, scene.geometry, true);
                assert_eq!(pp.painted(damage, Some(tag)), Some(tag));
                pp.presented_commands(&scene, || 500);
            }
            let up_hit = pp.published_ok(&scene, b.control_hit(&scene, 0, tag).unwrap(), 701, 705).unwrap();
            life.pump_before(Default::default());
            let mut up = Touch { time: 701, ..event(5, Up, 8., 80.) };
            nav.check_ok_touch(&mut up, Some(up_hit), true, &life);
            assert!(nav.touch(up, life.viewport(), limits, false, Some(up_hit), false).is_none());
            assert!(!nav.blocks_loss_key());
            life.pump_after(Default::default());
            assert!(life.loss_needs_ack());
            nav.touch(event(6, Down, 50., 100.), life.viewport(), limits, true, None, false);
            assert!(nav.blocks_loss_key());
        }
    }

    #[test]
    fn only_a_short_tap_on_the_same_painted_button_acts() {
        let mut n = Navigation::default();
        let hit = PaintHit { ok: None, restore: None, export: false, tag: PaintTag { generation: 1, raster: 2 }, index: 1, lost: 0 };
        let mut send = |phase, x, hit, contact| n.touch(event(5, phase, x, 20.0),
            Viewport::new(2.0, 0.0).unwrap(), Limits::new(900, 600, 2.0), false, Some(hit), contact);
        assert_eq!(send(Down, 10.0, hit, false), None);
        assert_eq!(send(Up, 12.0, hit, false), Some(hit));
        send(Down, 10.0, hit, false);
        assert_eq!(send(Up, 40.0, hit, false), None);
        send(Down, 10.0, hit, false);
        assert_eq!(send(Up, 10.0, PaintHit { index: 2, ..hit }, false), None);
        send(Down, 10.0, hit, true);
        assert_eq!(send(Up, 10.0, hit, false), None);
        assert!(!n.active() && n.target.is_none());
    }

    #[test]
    fn view_jumps_keep_zoom_and_leave_room_except_at_the_pan_limit() {
        let limits = Limits::new(900, 600, 1.5);
        let here = limits.bound(3.0, 1000.0, 3000.0);
        let top = Viewport::new(3.0, 0.0).unwrap();
        assert_eq!(limits.jump(here, Jump::Top, Some((900., 800.))), top);
        assert_eq!(limits.jump(here, Jump::Last, None), top);
        assert_eq!(limits.jump(here, Jump::Last, Some((40., 20.))), top);
        let long = limits.jump(here, Jump::Last, Some((2500., 950_000.)));
        assert_eq!(long.to_page(450., 400.).unwrap(), (2500., 950_000.));
        assert_eq!(limits.jump(long, Jump::Normal, None), limits.reset(long));
        let end = limits.jump(here, Jump::Last, Some((3000., DEMO_COORD_PT)));
        assert_eq!(end.scroll_y_pt(), f64::from(DEMO_COORD_PT) - 200.);
        let larger = Limits::new(1800, 1200, 1.5);
        assert_eq!(larger.restore(bookmark(end, 1.5)), larger.bound(3., 3000., 1_000_000.));
    }

    #[test]
    fn horizontal_wheel_keeps_sub_notches_and_both_axes_of_a_diagonal() {
        let limits = Limits::new(1200, 800, 2.).with_shelf(280);
        let exact = limits.bound(limits.normal, 0., 0.);
        assert_eq!(exact.scroll_x_pt(), 140.);
        let mut nav = Navigation::default();
        let mut step = |horizontal, delta: i16| {
            let packed = usize::from(delta as u16) << 16;
            if let Some(wheel) = Wheel::decode(horizontal, packed) {
                nav.wheel(exact, limits, wheel, None);
            }
            nav.target.unwrap_or(exact)
        };
        assert_eq!(step(true, -120), exact); // Left edge is the shelf crop.
        assert_eq!(step(true, 1), limits.bound(2., 140.6, 0.));
        assert_eq!(step(false, -120), limits.bound(2., 140.6, 72.));
        assert_eq!(step(true, -1), limits.bound(2., 140., 72.));
        let right = PAGE_WIDTH_PT - limits.width / limits.normal;
        assert_eq!(step(true, i16::MAX), limits.bound(2., right, 72.));
        assert_eq!(step(true, 1).scroll_x_pt(), right);
        assert_eq!(step(true, -120), limits.bound(2., right - 72., 72.));
        assert_eq!(step(true, i16::MIN), limits.bound(2., 140., 72.));
        assert_eq!(step(false, 120), exact);
    }

    #[test]
    fn horizontal_wheel_needs_no_anchor_and_ctrl_zoom_stays_vertical() {
        let limits = Limits::new(1200, 800, 2.);
        let exact = limits.bound(2., 200., 300.);
        let mut nav = Navigation::default();
        let ctrl = (120 << 16) | 0x0008;
        assert_eq!(Wheel::decode(true, ctrl), None);
        let zoom = Wheel::decode(false, ctrl).unwrap();
        nav.wheel(exact, limits, zoom, None);
        assert_eq!(nav.target, None);
        nav.wheel(exact, limits, Wheel::decode(true, 120 << 16).unwrap(), None);
        assert_eq!(nav.target, Some(limits.bound(2., 272., 300.)));
        nav.cancel();
        let at = Some(limits.center());
        nav.wheel(exact, limits, zoom, at);
        assert_eq!(nav.target, Some(limits.wheel(exact, 120, at)));
    }

    #[test]
    fn wheel_zoom_and_reset_are_dpi_relative_and_bounded() {
        for dpi in [96, 120, 144, 192, 240] {
            let normal = crate::demo_ui::Metrics::new(dpi).page_scale();
            let l = Limits::new(800, 600, normal);
            let v = l.bound(normal, 100.0, 200.0);
            let at = Point { x: 510.0, y: 333.0 };
            let zoom = l.wheel(v, 120, Some(at));
            assert_eq!(v.to_page(at.x, at.y), zoom.to_page(at.x, at.y));
            assert_eq!(l.wheel(v, i16::MAX, Some(at)).scale(), normal * 4.0);
            assert_eq!(l.wheel(v, i16::MIN, Some(at)).scale(), normal * 0.25);
            assert_eq!(l.reset(zoom).scale(), normal);
            assert_eq!(l.wheel(v, 120, None).scroll_y_pt(), 128.0);
        }
    }
}

#[test]
fn shelf_crops_without_panning_zooming_or_changing_a_bookmark() {
    for normal in [4. / 3., 2., 8. / 3., 4.] {
        let left = (280. * normal * 0.75) as i32;
        for zoom in [0.25, 1., 1.8, 4.] {
            let start = Limits::new(1200, 772, normal).bound(normal * zoom, 800., 400.);
            let limits = Limits::new(1200 - left, 772, normal).with_shelf(left);
            let cropped = limits.reframe(start, 0);
            assert_eq!(cropped.scale(), start.scale());
            assert_eq!(cropped.scroll_y_pt(), start.scroll_y_pt());
            let point = |v: Viewport, x| v.scroll_x_pt() + x / v.scale();
            assert!((point(start, 923.) - point(cropped, 923. - f64::from(left))).abs() < 1e-9);
            let back = Limits::uncovered(cropped, left);
            assert!((back.scroll_x_pt() - start.scroll_x_pt()).abs() < 1e-9);
            let restored = limits.restore(bookmark(back, normal));
            assert!((restored.scroll_x_pt() - cropped.scroll_x_pt()).abs() < 1e-9);
            assert!((limits.wheel(cropped, 120, None).scroll_x_pt() - cropped.scroll_x_pt()).abs() < 1e-9);
        }
    }
}
