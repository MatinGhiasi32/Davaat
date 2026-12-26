//! Win32 presentation adapter for the portable navigation state machine.
use super::*;
use windows::Win32::Graphics::Gdi::UpdateWindow;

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
    /// A fast gesture may have one newer target, but cannot starve the in-flight raster.
    pub(super) fn drive_navigation(&mut self, hwnd: HWND) {
        let Some(latest) = self.navigation.target else {
            if self.navigation.request.take().is_some() { self.life.transport().cancel_navigation(); }
            return;
        };
        let Some((canvas, _)) = self.navigation_canvas() else { self.stop_navigation(); return };
        let Some(generation) = self.life.navigation_generation() else { self.stop_navigation(); return };
        if self.last_frame.is_some_and(|t| t.elapsed() < FRAME_EVERY) { return; }
        let Some(scope) = self.life.scope() else { return };
        let target = *self.navigation.request.get_or_insert(latest);
        let visible = Visible { scope, generation, viewport: target, width: canvas.w as u32, height: canvas.h as u32 };
        let result = CB.with(|cb| {
            let Ok(mut bitmap) = cb.bitmap.try_borrow_mut() else { return Snapshot::Rejected };
            self.life.transport().images(true).clone_into(&mut bitmap.images);
            self.life.transport().try_navigation(visible, |strokes, guides| {
                let rows = guides.map_or_else(GuideRows::default, |g| GuideRows::from_plan(g, target, visible.height));
                bitmap.raster(visible.width, visible.height, target, strokes, None, &rows)
                    .map(|_| (rows, guides.is_none()))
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
        let mut queued = MSG::default();
        if unsafe { PeekMessageW(&mut queued, Some(hwnd), WM_POINTERDOWN, WM_POINTERDOWN, PM_NOREMOVE) }.as_bool()
        { return; }
        if CB.with(|cb| cb.loss.get() || cb.rebuild.get() || cb.close.get() || cb.paint_failed.get())
        { self.stop_navigation(); return; }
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
