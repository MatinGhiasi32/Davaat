//! Win32 presentation adapter for the portable navigation state machine.
use super::*;
use windows::Win32::Graphics::Gdi::UpdateWindow;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use crate::view_navigation::{MotionFrame, Preview, WakeWindow};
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

pub(super) fn preview_visible() -> bool { CB.with(|cb| cb.motion.get().is_some()) }

// The projection is paint-only. Never resample a previous preview. Fill just the
// exposed paper and pass the overlapping rows directly from the sharp front DIB.
pub(super) fn paint_preview(hdc: HDC, brush: HBRUSH, area: RECT, canvas: Box2, bitmap: &Bitmap,
    mut info: BITMAPINFO, preview: Preview,
) -> Result<(), ()> {
    let Preview { x, y, .. } = preview;
    let left = canvas.x + x.dst;
    let top = canvas.y + y.dst;
    let right = left + x.size;
    let bottom = top + y.size;
    let full = rect(canvas);
    for edge in [
        RECT { bottom: top, ..full }, RECT { top: bottom, ..full },
        RECT { top, bottom, right: left, ..full }, RECT { top, bottom, left: right, ..full },
    ] {
        if edge.right > edge.left && edge.bottom > edge.top { solid(hdc, brush, &edge, bitmap.paper_rgb)?; }
    }
    if area.right <= left || area.bottom <= top || area.left >= right || area.top >= bottom { return Ok(()); }
    let stride = bitmap.stride();
    let bytes = &bitmap.bytes()[y.src as usize * stride..(y.src + y.count) as usize * stride];
    info.bmiHeader.biHeight = -y.count;
    info.bmiHeader.biSizeImage = bytes.len() as u32;
    let rows = unsafe {
        StretchDIBits(hdc, left, top, x.size, y.size, x.src, 0, x.count, y.count,
            Some(bytes.as_ptr().cast()), &info, DIB_RGB_COLORS, SRCCOPY)
    };
    if rows == GDI_ERROR || rows <= 0 { Err(()) } else { Ok(()) }
}

fn queued(hwnd: HWND, first: u32, last: u32) -> bool {
    unsafe { PeekMessageW(&mut MSG::default(), Some(hwnd), first, last, PM_NOREMOVE) }.as_bool()
}

// Yield a wake or a follow-up submission to input. Once the normal pump has
// dispatched a message only Down vetoes ordinary navigation. During inertia
// also yield to pen proximity, before stepping and again before adopting.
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
    CopyDowns::queued(
        peek(WM_POINTERDOWN).map(|msg| demo_input::pen_message(&msg)),
        peek(WM_LBUTTONDOWN).map(|msg| msg.time),
    )
}

pub(super) fn down_queued(hwnd: HWND) -> bool {
    queued(hwnd, WM_POINTERDOWN, WM_POINTERDOWN) || queued(hwnd, WM_LBUTTONDOWN, WM_LBUTTONDOWN)
}

fn navigation_input(hwnd: HWND, gliding: bool) -> bool {
    down_queued(hwnd) || gliding && queued(hwnd, WM_POINTERUPDATE, WM_POINTERLEAVE)
}

// Peeking can dispatch sent notifications. Leave them for the normal loss/rebuild path.
pub(super) fn interrupted() -> bool {
    CB.with(|cb| cb.lost() || cb.rebuild.get() || cb.close.get() || cb.paint_failed.get()
        || cb.destroyed.get() || cb.touch_losses.get().iter().any(|&id| id != 0))
}

impl<P: DesktopPort> Shell<P> {
    pub(super) fn navigation_canvas(&self) -> Option<(Box2, Limits)> {
        let frame = CB.with(|cb| cb.front.get())?;
        if !frame.authoritative || frame.controls_only || frame.guide_key?.view.viewport != self.life.viewport()
            || self.life.shown() != Some(frame.tag.generation) || self.controls_only()
        { return None; }
        let canvas = frame.canvas;
        let limits = Limits::new(canvas.w, canvas.h, self.normal_scale).with_shelf(canvas.x);
        Some((canvas, limits.with_content(self.life.scroll_min()).with_heading(self.life.heading_top()).for_start(self.navigation.start)))
    }

    pub(super) fn page_list_at(&self, x: f64, y: f64) -> bool {
        CB.with(|cb| cb.chrome.borrow().as_ref().is_some_and(|s|
            self.geometry == Some(s.geometry) && s.page_scroll_bounds().is_some_and(|r| r.contains(x, y))
                && !s.tab_popup().is_some_and(|r| r.contains(x, y))))
    }

    pub(super) fn can_scroll_page_list(&mut self, hwnd: HWND, probe: PaintProbe) -> bool {
        self.text.can_navigate() && !self.text.panel.is_open() && unsafe { GetFocus() } == hwnd
            && self.life.bound().is_none() && !self.life.editing_overlay() && !self.browser.action_pending
            && !self.browser.editing_tab() && self.browser.form.is_none() && !self.navigation.active()
            && self.life.transport().library_version().is_some_and(|v| v.revision == self.browser.revision)
            && CB.with(|cb| cb.front.get().is_some_and(|f| f.authoritative && !f.controls_only && !f.preview
                && !cb.destroyed.get() && cb.chrome_painted.permits(probe, f.tag, self.life.shown())))
    }

    pub(super) fn repaint_page_scroll(&mut self, hwnd: HWND) {
        if !self.repair_rows(hwnd) { self.dirty = true; }
    }

    pub(super) fn cancel_page_glide(&mut self) {
        self.browser.cancel_page_motion();
        self.editors.page_finger = None;
        self.editors.page_glide.clear();
    }

    pub(super) fn tick_page_glide(&mut self, hwnd: HWND, probe: PaintProbe, now: Instant) {
        if !self.editors.page_glide.active() || navigation_input(hwnd, true) || interrupted() { return; }
        if !self.can_scroll_page_list(hwnd, probe)
            || !CB.with(|cb| cb.chrome.borrow().as_ref().is_some_and(|s| s.page_scroll_bounds().is_some()))
        {
            self.cancel_page_glide();
            return;
        }
        let Some((_, dy)) = self.editors.page_glide.step(now) else { return };
        let Some(g) = self.geometry else { self.cancel_page_glide(); return };
        let pixels = -dy * self.px_per_dip();
        if pixels == 0. { return; }
        if self.browser.drag_pages(g, pixels) { self.repaint_page_scroll(hwnd); }
        if !self.browser.page_scroll_can_continue(g, pixels) { self.editors.page_glide.clear(); }
    }

    pub(super) fn touch(&mut self, hwnd: HWND, msg: &MSG, probe: PaintProbe, crossed: bool) {
        if !self.text.can_navigate() { return; }
        let mut event = demo_input::touch(hwnd, msg, self.normal_scale * 72.0 / 25.4 * 30.0);
        let point = ViewSample { x: event.point.x, y: event.point.y, pressure: 0.5 };
        let list_down = matches!(event.phase, TouchPhase::Down) && self.page_list_at(point.x, point.y);
        if matches!(event.phase, TouchPhase::Down) { self.cancel_page_glide(); }
        let formatting = self.text.panel.is_open();
        let surface = self.input_surface(hwnd, Some(point), probe, msg, false, crossed);
        let hit = match surface {
            Surface::Controls(hit) => hit,
            Surface::Canvas => None,
        };
        // Start is a Study button even on the ordinary Tools/Paper scene.
        let study_button = matches!(event.phase, TouchPhase::Down) && hit.is_some_and(|h| h.ok.is_none()
            && (self.browser.studying() || CB.with(|cb| cb.chrome.try_borrow().is_ok_and(|scene|
                scene.as_ref().and_then(|s| s.cells.get(h.index)).is_some_and(|c| matches!(c.action, Some(Act::Study(_))))))));
        let focused = unsafe { GetFocus() } == hwnd;
        let signal = self.fold_sent_signals(hwnd);
        if signal.lost() || signal.close || signal.touch_losses.contains(&event.id)
            || signal.touch_losses.contains(&u32::MAX)
        { event.phase = TouchPhase::Cancel; }
        self.navigation.check_ok_touch(&mut event, hit, focused, &self.life);
        let geometry = self.navigation_canvas();
        let mut limits = geometry.map(|(_, l)| l).unwrap_or_else(|| Limits::new(1, 1, self.normal_scale));
        if self.browser.studying() { limits.slop = 8. * self.px_per_dip(); }
        let dip = self.px_per_dip();
        let at = (point.x, point.y);
        let at_dip = (0., point.y / dip); // horizontal speed cannot launch a list flick
        let list_contact = focused && !formatting && event.finger && self.life.bound().is_none()
            && !self.browser.action_pending && self.browser.form.is_none() && !self.browser.editing_tab()
            && !matches!(event.phase, TouchPhase::Cancel);
        if let Some(mut f) = self.editors.page_finger.filter(|f| f.id == event.id) {
            if !list_contact {
                self.cancel_page_glide();
            } else if matches!(event.phase, TouchPhase::Move | TouchPhase::Up) {
                self.editors.page_glide.sample(msg.time, at_dip);
                let hold_slop = self.geometry.map_or(8. * dip, |g| f64::from(g.metrics.px(8)));
                let pixels = f.update(at, msg.time, limits.slop, hold_slop);
                if f.scrolling() {
                    self.row_hold.cancel();
                    self.navigation.cancel();
                    if let (Some(d), Some(g)) = (pixels, self.geometry) {
                        if d != 0. && self.browser.drag_pages(g, d) { self.repaint_page_scroll(hwnd); }
                    }
                    if matches!(event.phase, TouchPhase::Up) {
                        self.editors.page_finger = None;
                        self.editors.page_glide.release(msg.time, Instant::now());
                    } else { self.editors.page_finger = Some(f); }
                    return;
                }
                if matches!(event.phase, TouchPhase::Up) { self.cancel_page_glide(); }
                else { self.editors.page_finger = Some(f); }
            }
        }
        limits.slop = self.row_hold.touch_slop(event.id, at, limits.slop);
        if self.text.panel.is_open() && focused && event.finger && self.life.bound().is_none() {
            let step = 44. * self.px_per_dip();
            match event.phase {
                TouchPhase::Down => self.editors.scroll_list = hit.and_then(|_| CB.with(|cb| {
                    cb.chrome.borrow().as_ref()?.format_scroll_bounds()?.contains(point.x, point.y)
                        .then_some((event.id, point.y))
                })),
                TouchPhase::Move => if let Some((id, y)) = &mut self.editors.scroll_list {
                    let rows = ((*y - point.y) / step) as i32;
                    if *id == event.id && rows != 0 {
                        *y -= f64::from(rows) * step;
                        self.navigation.cancel();
                        self.dirty |= self.text.panel.scroll(rows);
                    }
                },
                _ => self.editors.scroll_list = None,
            }
        } else { self.editors.scroll_list = None; }
        let page = !formatting && focused && self.life.can_scroll_page() && !self.browser.action_pending
            && !self.browser.editing_tab() && !self.row_hold.crossing(Some(event.id))
            && !CB.with(|cb| cb.chrome_painted.menu_input(point.x, point.y, false, msg.time))
            && (!matches!(event.phase, TouchPhase::Down) || CB.with(|cb| cb.chrome_painted.editor_ready(msg.time, unsafe { GetTickCount64() })))
            && self.browser.form.is_none() && geometry.is_some_and(|(c, _)| c.contains(point.x, point.y));
        if let Some((canvas, _)) = geometry {
            event.point.x -= f64::from(canvas.x);
            event.point.y -= f64::from(canvas.y);
        }
        if matches!(event.phase, TouchPhase::Down) {
            self.editors.finger = if page && matches!(surface,Surface::Canvas) && !crossed && hit.is_none() && !self.life.laser.selected && !self.navigation.active() {
                self.editor_key(probe).map(|key| (event.id,key))
            } else { None };
        }
        let bound = self.life.bound();
        let viewport = self.life.viewport();
        let prior = self.life.ruler;
        let ruler = self.life.ruler.as_mut().filter(|_| self.text.ruler_usable(self.browser.studying()));
        let hit = self.navigation.touch_with_ruler(event, viewport, limits, page, hit, bound.is_some(), study_button, ruler);
        if list_down && list_contact && !crossed && !self.navigation.active()
            && self.navigation.accepts_finger(event.time) && self.can_scroll_page_list(hwnd, probe) {
            self.editors.page_finger = Some(crate::demo_ui::page_scroll::Finger::new(event.id, at,
                msg.time, self.row_hold.owns_pointer(event.id)));
            self.editors.page_glide.sample(msg.time, at_dip);
        }
        self.dirty |= prior != self.life.ruler;
        if let Some((id,p,t)) = self.navigation.take_canvas_tap() {
            if let Some((owner,key)) = self.editors.finger.take() {
                if id == owner && self.editor_key(probe) == Some(key) && focused { self.edit_tap(key,p,t); }
            }
        } else if self.navigation.target.is_some() && self.heading.active() {
            self.editors.finish = Some(false);
        }
        if let Some(hit) = hit {
            self.touch_control_id = Some(event.id);
            self.life.stage_touch_control(hit);
        }
    }

    pub(super) fn stop_navigation(&mut self) {
        self.cancel_page_glide();
        self.navigation.cancel();
        self.life.transport().cancel_navigation();
    }

    fn show_preview(&mut self, hwnd: HWND, canvas: Box2, preview: Preview) {
        CB.with(|cb| {
            cb.painted.set(None);
            cb.motion.set(Some(preview));
            if let Some(scene) = cb.chrome.borrow_mut().as_mut() { scene.hide_selection_menu(); }
        });
        let copy = Instant::now();
        let painted = invalidate_frame(hwnd, Some(canvas)) && unsafe { UpdateWindow(hwnd) }.as_bool();
        let elapsed = copy.elapsed();
        let signal = self.fold_sent_signals(hwnd);
        if signal.lost() || signal.close { return; }
        if !painted {
            self.frame_failure(hwnd, "Navigation preview failed; resize or Ctrl+S to retry");
            return;
        }
        // Every Down is guarded while this projection is visible. The final
        // sharp copy catches any Down queued during the transition back out.
        self.record_navigation(u64::from(preview.zoom), Duration::ZERO, Duration::ZERO, elapsed);
    }

    fn record_navigation(&mut self, kind: u64, wait: Duration, raster: Duration, copy: Duration) {
        if let Some(log) = self.navigation.timings.as_mut() {
            let strokes = CB.with(|cb| cb.bitmap.borrow().front().map_or(0, |b| b.stroke_count));
            log.record(kind, wait, raster, copy, strokes);
        }
    }

    /// Keep the verified front immutable. On cancellation, rejection or a drag
    /// back to the origin, re-prove that exact copy before allowing ink again.
    pub(super) fn drive_navigation(&mut self, hwnd: HWND) {
        if self.navigation.gliding() {
            // Peek without removal. The normal input pump (or its next wake)
            // resumes by elapsed time on a non-pen message, never in a loop.
            if navigation_input(hwnd, true) || interrupted() { return; }
            if let Some((_, limits)) = self.navigation_canvas().filter(|_| self.life.can_scroll_page()
                && !self.browser.action_pending && self.browser.form.is_none() && !self.browser.editing_tab()
                && !self.text.panel.is_open() && !self.heading.active()) {
                self.navigation.tick_glide(Instant::now(), self.life.viewport(), limits);
            } else { self.stop_navigation(); }
        }
        let pending = self.navigation.request.is_some();
        self.advance_navigation(hwnd);
        // If a slow frame finished with a newer target and no input waiting, submit
        // that one now instead of waiting for a timer. No loop or nested message pump.
        if pending && self.navigation.request.is_none() && self.navigation.target.is_some()
            && !motion_queued(hwnd)
        { self.advance_navigation(hwnd); }
        if self.navigation.target.is_none() && preview_visible() && self.life.navigation_generation().is_some()
            && !down_queued(hwnd) && !interrupted()
        {
            if let Some(frame) = CB.with(|cb| cb.front.get()) {
                self.copy_sharp(hwnd, frame.tag, frame.canvas, None);
            }
        }
    }

    fn advance_navigation(&mut self, hwnd: HWND) {
        let Some(latest) = self.navigation.target else {
            if self.navigation.request.take().is_some() { self.life.transport().cancel_navigation(); }
            return;
        };
        let Some((canvas, _)) = self.navigation_canvas() else { self.stop_navigation(); return };
        let Some(generation) = self.life.navigation_generation() else { self.stop_navigation(); return };
        let Some(scope) = self.life.scope() else { return };
        if navigation_input(hwnd, self.navigation.gliding()) || interrupted() { return; }
        let old = self.life.viewport();
        let now = Instant::now();
        let shown = CB.with(|cb| cb.motion.get());
        match self.navigation.motion_frame(now, old, canvas.w, canvas.h, shown) {
            MotionFrame::Wait => return,
            // Projecting the last bitmap would pan and stretch the screen-fixed ruler.
            MotionFrame::Preview(preview) if self.life.ruler.is_none() || !self.text.ruler_usable(self.browser.studying()) =>
                return self.show_preview(hwnd, canvas, preview),
            MotionFrame::Preview(_) | MotionFrame::Sharp => {}
        }
        let Some(target) = self.navigation.next_frame(now) else { return };
        let visible = Visible { scope, generation, viewport: target, width: canvas.w as u32, height: canvas.h as u32 };
        let selected = self.life.selection.is_some();
        let result = CB.with(|cb| {
            let Ok(mut bitmap) = cb.bitmap.try_borrow_mut() else { return Snapshot::Rejected };
            bitmap.ruler = self.life.ruler.filter(|_| self.text.ruler_usable(self.browser.studying()));
            self.life.transport().images(true).clone_into(&mut bitmap.images);
            if let (Some(g),Some(frame)) = (self.geometry,self.life.transport().scroll_frame()) {
                self.heading.prepare(visible,g,frame,self.browser.page_cuts,&mut bitmap);
            } else { bitmap.clear_heading(); }
            self.life.transport().try_navigation(visible, |strokes, guides| {
                let wait = self.navigation.request_age();
                let raster = Instant::now();
                self.text.visible_overlay(&mut bitmap, target, visible.height);
                let cuts = self.browser.page_cuts && !self.browser.studying();
                let a4 = self.pdf.mode == nightink::export_layout::ExportMode::A4;
                let rows = if a4 && cuts && guides.is_none() {
                    GuideRows::pending_cuts(&cb.guides, old, visible, bitmap.px_per_dip)
                } else {
                    GuideRows::for_display(guides, target, visible.height, bitmap.px_per_dip, cuts, self.pdf.mode)
                };
                let awaiting = a4 && (guides.is_none() || self.browser.finding_cuts());
                // While a guide plan is outstanding, rebuild its conservative row mask
                // from this exact candidate set (edge strokes can enter or leave it).
                if let Some(study) = &self.browser.study {
                    study.prepare(&mut bitmap, visible.width, visible.height, target, strokes, &rows)
                } else if selected {
                    bitmap.raster_selected(visible.width, visible.height, target, strokes, &rows)
                } else if guides.is_some() {
                    bitmap.raster_navigation(visible.width, visible.height, old, target, strokes, &rows)
                } else {
                    bitmap.raster(visible.width, visible.height, target, strokes, None, &rows)
                }.map(|_| (rows, awaiting, wait, raster.elapsed()))
            })
        });
        let (rows, awaiting, wait, raster_time) = match result {
            Snapshot::Pending => return,
            Snapshot::Rejected | Snapshot::Ready(Err(_)) => {
                // Generic rejections include stale requests. Only a current raster can prove a limit.
                self.life.navigation_limited = target == latest && matches!(result,
                    Snapshot::Ready(Err(BitmapError::WorkLimit | BitmapError::SampleLimit)));
                self.life.transport().cancel_navigation();
                if self.navigation.gliding() { self.navigation.cancel(); }
                else { self.navigation.settled(target); }
                return;
            }
            Snapshot::Ready(Ok(ready)) => ready,
        };
        // A pen Down may have queued during a dense raster. Leave it in the queue, with
        // the previous pixels still on screen. A projected frame continues to veto starts.
        if navigation_input(hwnd, self.navigation.gliding()) || interrupted() { return; }
        let Some(raster) = self.raster.checked_add(1) else {
            self.frame_failure(hwnd, "Paint raster sequence exhausted");
            return;
        };
        let jump_from = self.navigation.settled(target);
        if !self.life.transport().adopt_navigation(visible) { return; }
        if !self.life.set_viewport(target) || self.life.desired() != Some(generation) {
            self.frame_failure(hwnd, "Navigation view could not be installed");
            return;
        }
        if let Some(place) = jump_from {
            self.browser.previous_view = Some(place);
            self.pdf_repair |= self.browser.overview.open;
        }
        self.last_frame = Some(Instant::now());
        self.raster = raster;
        let tag = PaintTag { generation, raster };
        let key = GuideKey { view: visible, tag };
        CB.with(|cb| {
            cb.bitmap.borrow_mut().publish_prepared();
            let selection = if self.browser.studying() { None } else { self.life.selection_box(self.pt_per_dip()) };
            self.life.paint_selection(&mut cb.bitmap.borrow_mut(), visible, selection, self.px_per_dip());
            let outline = selection.map(|(r, _)| r);
            cb.guides.stage(key, rows, awaiting);
            cb.front.set(Some(Frame { tag, preview: false, authoritative: true, canvas,
                controls_only: false, guide_key: Some(key), outline }));
        });
        self.copy_sharp(hwnd, tag, canvas, Some((wait, raster_time)));
    }

    fn copy_sharp(&mut self, hwnd: HWND, tag: PaintTag, canvas: Box2, fresh: Option<(Duration, Duration)>) {
        // The private draft may have changed during a projected pan. A cancelled
        // projection must rebuild the original view, not re-prove old text pixels.
        if fresh.is_none() && self.text.enabled() {
            self.withdraw();
            self.dirty = true;
            return;
        }
        let damage = CB.with(|cb| {
            cb.motion.set(None);
            if self.life.selection.is_some() && !self.browser.studying() {
                let outline = self.life.selection_box(self.pt_per_dip());
                let palette = self.life.transport().library_version().map(|v| v.palette.clone());
                if let (Some(scene), Some(pens)) = (cb.chrome.borrow_mut().as_mut(), palette) {
                    scene.selection_menu(&self.life, &pens, outline);
                }
            }
            if self.text.enabled() && self.life.lost_strokes() == 0 {
                let palette = self.life.transport().library_version().map(|v| v.palette.clone());
                if let (Some(scene), Some(pens)) = (cb.chrome.borrow_mut().as_mut(), palette) {
                    if self.text.warning() { self.text.sharp_menu(scene, self.life.viewport(), &pens); }
                    else {
                        scene.hide_selection_menu();
                        self.text.page_controls(scene, self.life.viewport(), &pens);
                    }
                }
            }
            cb.painted.set(None);
            cb.chrome_painted.navigation(canvas)
        });
        let copy = Instant::now();
        // Synchronous paint only, never a nested input pump. New ink needs the full
        // receipt before the next queued message, not just a successful CPU raster.
        let invalidated = invalidate_frame(hwnd, damage);
        let mut painted = invalidated && unsafe { UpdateWindow(hwnd) }.as_bool();
        // If this raster requested a full repair, settle it before probing the navigation.
        if painted && CB.with(|cb| !cb.paint_failed.get() && cb.chrome_painted.retry_pending(tag)) {
            painted = unsafe { UpdateWindow(hwnd) }.as_bool();
        }
        let elapsed = copy.elapsed();
        // The pre-adoption peek cannot see a Down that arrived during UpdateWindow.
        // Observe the queue before the final probe/fold: peeking can dispatch sent signals.
        self.copy_downs = pending_downs(hwnd);
        let probe = self.probe_presentation(hwnd);
        let signal = self.fold_sent_signals(hwnd);
        if painted && !signal.lost() && !signal.close && self.life.settle_navigation_paint(tag, probe) {
            retire_receipt(ReceiptAction::Retire(tag));
            if let Some((wait, raster)) = fresh {
                self.dirty = false;
                self.frame_message = "";
                self.record_navigation(2, wait, raster, elapsed);
            } else {
                self.record_navigation(3, Duration::ZERO, Duration::ZERO, elapsed);
            }
        } else if !signal.lost() && !signal.close {
            self.frame_failure(hwnd, "Navigation paint unverified; resize or Ctrl+S to retry");
        } else if !signal.rebuild && !signal.paint_failed && !signal.close {
            self.life.resize_or_presentation_lost();
            self.hide(hwnd);
            self.dirty = true;
        }
    }
}
