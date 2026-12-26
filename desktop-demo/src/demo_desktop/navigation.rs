//! Win32 presentation adapter for the portable navigation state machine.
use super::*;
use windows::Win32::Graphics::Gdi::UpdateWindow;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use crate::view_navigation::WakeWindow;
use std::sync::Arc;

thread_local! { static WINDOW: Arc<WakeWindow> = Arc::default(); }

pub(super) fn attach(hwnd: HWND, port: &impl crate::bridge_port::NavigationReplies) {
    WINDOW.with(|window| {
        window.attach(hwnd.0 as usize);
        let window = window.clone();
        port.set_navigation_wake(move || window.post(|handle| {
            // Pure scheduling hint. A full queue or a failed post falls back to the timer.
            let _ = unsafe { PostMessageW(Some(HWND(handle as _)), WM_NULL, WPARAM(0), LPARAM(0)) };
        }));
    });
}

pub(super) fn detach() { let _ = WINDOW.try_with(|window| window.detach()); }

fn queued(hwnd: HWND, first: u32, last: u32) -> bool {
    unsafe { PeekMessageW(&mut MSG::default(), Some(hwnd), first, last, PM_NOREMOVE) }.as_bool()
}

// Yield a wake or a follow-up submission to input. Once the normal pump has
// dispatched a message, only Down (not an endless stream of Moves) may veto paint.
pub(super) fn motion_queued(hwnd: HWND) -> bool {
    queued(hwnd, WM_POINTERUPDATE, WM_POINTERLEAVE) || queued(hwnd, WM_MOUSEFIRST, WM_MOUSELAST)
}

pub(super) fn pending_downs(hwnd: HWND) -> CopyDowns {
    let peek = |kind| {
        if CB.with(|cb| cb.destroyed.get()) { return None; }
        let mut msg = MSG::default();
        let found = unsafe { PeekMessageW(&mut msg, Some(hwnd), kind, kind, PM_NOREMOVE) }.as_bool();
        (found && msg.hwnd == hwnd && msg.message == kind).then_some(msg)
    };
    CopyDowns {
        pointer: peek(WM_POINTERDOWN).map(|msg| demo_input::pen_message(&msg)),
        mouse: peek(WM_LBUTTONDOWN).map(|msg| msg.time),
    }
}

fn down_queued(hwnd: HWND) -> bool {
    queued(hwnd, WM_POINTERDOWN, WM_POINTERDOWN) || queued(hwnd, WM_LBUTTONDOWN, WM_LBUTTONDOWN)
}

// Peeking can dispatch sent notifications. Leave them for the normal loss/rebuild path.
fn interrupted() -> bool {
    CB.with(|cb| cb.loss.get() || cb.rebuild.get() || cb.close.get() || cb.paint_failed.get()
        || cb.destroyed.get() || cb.touch_losses.get().iter().any(|&id| id != 0))
}

impl<P: DesktopPort> Shell<P> {
    pub(super) fn navigation_canvas(&self) -> Option<(Box2, Limits)> {
        let frame = CB.with(|cb| cb.front.get())?;
        if !frame.authoritative || frame.controls_only || frame.guide_key?.view.viewport != self.life.viewport()
            || self.life.shown() != Some(frame.tag.generation) || self.controls_only()
        { return None; }
        let canvas = frame.canvas;
        Some((canvas, Limits::new(canvas.w, canvas.h, self.normal_scale)))
    }

    pub(super) fn touch(&mut self, hwnd: HWND, msg: &MSG, probe: PaintProbe) {
        let mut event = demo_input::touch(hwnd, msg, self.normal_scale * 72.0 / 25.4 * 30.0);
        let point = ViewSample { x: event.point.x, y: event.point.y, pressure: 0.5 };
        let hit = match self.input_surface(hwnd, Some(point), probe) {
            Surface::Controls(hit) => hit,
            Surface::Canvas => None,
        };
        let focused = unsafe { GetFocus() } == hwnd;
        let signal = self.fold_sent_signals(hwnd);
        if signal.lost() || signal.close || signal.touch_losses.contains(&event.id)
            || signal.touch_losses.contains(&u32::MAX)
        { event.phase = TouchPhase::Cancel; }
        let geometry = self.navigation_canvas();
        let limits = geometry.map(|(_, l)| l).unwrap_or_else(|| Limits::new(1, 1, self.normal_scale));
        let page = focused && self.life.can_scroll_page() && !self.browser.action_pending
            && self.browser.form.is_none() && geometry.is_some_and(|(c, _)| c.contains(point.x, point.y));
        if let Some((canvas, _)) = geometry {
            event.point.x -= f64::from(canvas.x);
            event.point.y -= f64::from(canvas.y);
        }
        let bound = self.life.bound();
        if let Some(hit) = self.navigation.touch(event, self.life.viewport(), limits, page, hit, bound.is_some()) {
            self.touch_control_id = Some(event.id);
            self.life.stage_touch_control(hit);
        }
    }

    pub(super) fn stop_navigation(&mut self) {
        self.navigation.cancel();
        self.life.transport().cancel_navigation();
    }

    /// Keep the exact, writable bitmap on screen while the owner prepares the next one.
    pub(super) fn drive_navigation(&mut self, hwnd: HWND) {
        let pending = self.navigation.request.is_some();
        self.advance_navigation(hwnd);
        // If a slow frame finished with a newer target and no input waiting, submit
        // that one now instead of waiting for a timer. No loop or nested message pump.
        if pending && self.navigation.request.is_none() && self.navigation.target.is_some()
            && !motion_queued(hwnd)
        { self.advance_navigation(hwnd); }
    }

    fn advance_navigation(&mut self, hwnd: HWND) {
        let Some(latest) = self.navigation.target else {
            if self.navigation.request.take().is_some() { self.life.transport().cancel_navigation(); }
            return;
        };
        let Some((canvas, _)) = self.navigation_canvas() else { self.stop_navigation(); return };
        let Some(generation) = self.life.navigation_generation() else { self.stop_navigation(); return };
        let Some(scope) = self.life.scope() else { return };
        if down_queued(hwnd) || interrupted() { return; }
        let Some(target) = self.navigation.next_frame(Instant::now()) else { return };
        let visible = Visible { scope, generation, viewport: target, width: canvas.w as u32, height: canvas.h as u32 };
        let old = self.life.viewport();
        let result = CB.with(|cb| {
            let Ok(mut bitmap) = cb.bitmap.try_borrow_mut() else { return Snapshot::Rejected };
            self.life.transport().images(true).clone_into(&mut bitmap.images);
            self.life.transport().try_navigation(visible, |strokes, guides| {
                let rows = guides.map_or_else(GuideRows::default, |g| GuideRows::from_plan(g, target, visible.height));
                // While a guide plan is outstanding, rebuild its conservative row mask
                // from this exact candidate set (edge strokes can enter or leave it).
                if guides.is_some() {
                    bitmap.raster_navigation(visible.width, visible.height, old, target, strokes, &rows)
                } else {
                    bitmap.raster(visible.width, visible.height, target, strokes, None, &rows)
                }.map(|_| (rows, guides.is_none()))
            })
        });
        let (rows, awaiting) = match result {
            Snapshot::Pending => return,
            Snapshot::Rejected | Snapshot::Ready(Err(_)) => {
                // Generic rejections include stale requests. Only a current raster can prove a limit.
                self.life.navigation_limited = target == latest && matches!(result,
                    Snapshot::Ready(Err(BitmapError::WorkLimit | BitmapError::SampleLimit)));
                self.life.transport().cancel_navigation();
                self.navigation.settled(target);
                return;
            }
            Snapshot::Ready(Ok(ready)) => ready,
        };
        // A pen Down may have queued during a dense raster. Leave it in the queue, with
        // the original view still on screen. The normal retrieval path will cancel navigation.
        if down_queued(hwnd) || interrupted() { return; }
        let Some(raster) = self.raster.checked_add(1) else {
            self.frame_failure(hwnd, "Paint raster sequence exhausted");
            return;
        };
        self.navigation.settled(target);
        if !self.life.transport().adopt_navigation(visible) { return; }
        if !self.life.set_viewport(target) || self.life.desired() != Some(generation) {
            self.frame_failure(hwnd, "Navigation view could not be installed");
            return;
        }
        self.last_frame = Some(Instant::now());
        self.raster = raster;
        let tag = PaintTag { generation, raster };
        let key = GuideKey { view: visible, tag };
        let damage = CB.with(|cb| {
            cb.bitmap.borrow_mut().publish_prepared();
            if let Some((r, _)) = self.life.selection_box(self.pt_per_dip()) {
                cb.bitmap.borrow_mut().selection_box(target, r, self.px_per_dip());
            }
            cb.guides.stage(key, rows, awaiting);
            cb.painted.set(None);
            cb.front.set(Some(Frame { tag, preview: false, authoritative: true, canvas,
                controls_only: false, guide_key: Some(key) }));
            cb.chrome_painted.navigation(canvas)
        });
        // Synchronous paint only, never a nested input pump. New ink needs the full
        // receipt before the next queued message, not just a successful CPU raster.
        let invalidated = invalidate_frame(hwnd, damage);
        let mut painted = invalidated && unsafe { UpdateWindow(hwnd) }.as_bool();
        // If this raster requested a full repair, settle it before probing the navigation.
        if painted && CB.with(|cb| !cb.paint_failed.get() && cb.chrome_painted.retry_pending(tag)) {
            painted = unsafe { UpdateWindow(hwnd) }.as_bool();
        }
        // The pre-adoption peek cannot see a Down that arrived during UpdateWindow.
        // Observe the queue before the final probe/fold: peeking can dispatch sent signals.
        self.copy_downs = pending_downs(hwnd);
        let probe = self.probe_presentation(hwnd);
        let signal = self.fold_sent_signals(hwnd);
        if painted && !signal.lost() && !signal.close && self.life.settle_navigation_paint(tag, probe) {
            retire_receipt(ReceiptAction::Retire(tag));
            self.dirty = false;
            self.frame_message = "";
        } else if !signal.lost() && !signal.close {
            self.frame_failure(hwnd, "Navigation paint unverified; resize or Ctrl+S to retry");
        } else if !signal.rebuild && !signal.paint_failed && !signal.close {
            self.life.resize_or_presentation_lost();
            self.hide(hwnd);
            self.dirty = true;
        }
    }
}
