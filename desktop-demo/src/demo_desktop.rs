//! Reviewed CPU/basic-GDI window shell. Launch and ownership collection occur on another thread.
//! Windows runtime and typechecking are outside the source-only review.

use crate::defaults::PAGE;
use crate::demo_adapter::{DesktopPort, Snapshot, Visible};
use crate::demo_bitmap::{Bitmap, Renderer, MAX_DIMENSION, MAX_FRAME_BYTES};
use crate::demo_input;
use crate::demo_lifecycle::{pen_callback_loss, After, Before, Close, Device, ExitReason, History, Hold, Kind, Life, Loss, Missed, Notice, Owner, PaintProbe, PaintTag, PenDownVeto, PenFailure, PenRead, ReceiptAction, SentPenKind, DEMO_COORD_PT};
use crate::demo_view::Viewport;
use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, FillRect, GetStockObject, GetUpdateRect, InvalidateRect, SetDCBrushColor,
    StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DC_BRUSH, DIB_RGB_COLORS, GDI_ERROR,
    HBRUSH, HDC, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_ESCAPE, VK_Q,
    VK_S, VK_SHIFT, VK_Y, VK_Z,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const WAKE_ID: usize = 1;
const FRAME_MS: u32 = 34;
const FRAME_EVERY: Duration = Duration::from_millis(FRAME_MS as u64);
const DRIVE_EVERY: Duration = Duration::from_millis(100);
const MOUSE_LEFT_HELD: usize = 1;

#[must_use = "OwnerRequired keeps all unsaved custody; do not exit or drop it"]
pub enum RunExit<P: DesktopPort> {
    Clean(P),
    OwnerRequired { detail: &'static str, custody: Owner<P> },
}

#[derive(Clone, Copy)]
struct Frame { tag: PaintTag, preview: bool, authoritative: bool }
#[derive(Default)]
struct Callbacks {
    used: Cell<bool>,
    bitmap: RefCell<Renderer>,
    front: Cell<Option<Frame>>,
    painted: Cell<Option<PaintTag>>,
    painting: Cell<bool>,
    paint_failed: Cell<bool>,
    close: Cell<bool>,
    loss: Cell<bool>,
    rebuild: Cell<bool>,
    destroyed: Cell<bool>,
    mouse_capture: Cell<bool>,
    pen: Cell<Option<u32>>,
    pen_down: Cell<Option<(HWND, PenDownVeto)>>,
}
thread_local! { static CB: Callbacks = Callbacks::default(); }

#[derive(Default)]
struct Signals { close: bool, lost: bool, rebuild: bool, paint_failed: bool }
fn take_signals() -> Signals {
    CB.with(|cb| Signals {
        close: cb.close.replace(false), lost: cb.loss.replace(false),
        rebuild: cb.rebuild.replace(false), paint_failed: cb.paint_failed.replace(false),
    })
}
impl Signals {
    fn lost(&self) -> bool { self.lost || self.rebuild || self.paint_failed }
}

enum End { Clean, Owner(ExitReason, &'static str) }
struct Shell<P: DesktopPort> {
    life: Life<P>,
    dirty: bool,
    scroll: f64,
    last_frame: Option<Instant>,
    last_drive: Option<Instant>,
    title: String,
    frame_message: &'static str,
    capture_fault: bool,
    raster: u64,
}

/// The private launcher has validated the local library and retains the actual Supervisor.
pub(crate) fn run<P: DesktopPort>(port: P) -> RunExit<P> {
    let viewport = Viewport::new(96.0 / 72.0, 0.0).expect("fixed demo constants");
    let mut shell = Shell {
        life: Life::new(port.scope(), viewport, port), dirty: true, scroll: 0.0, last_frame: None,
        last_drive: None, title: String::new(), frame_message: "Waiting for displayed frame", capture_fault: false, raster: 0,
    };
    let mut window = None;
    let result = catch_unwind(AssertUnwindSafe(|| {
        let hwnd = match open_window() {
            Ok(hwnd) => hwnd,
            Err(detail) => return End::Owner(ExitReason::LoopFailed, detail),
        };
        window = Some(hwnd);
        shell.refresh(hwnd);
        shell.status(hwnd);
        let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
        shell.pump(hwnd)
    }));
    let cleanup = catch_unwind(AssertUnwindSafe(|| {
        if let Some(hwnd) = window {
            shell.release_capture(hwnd, true);
            // Do not touch the stale HWND if the window procedure already observed destruction.
            if !CB.with(|cb| cb.destroyed.get()) { let _ = unsafe { DestroyWindow(hwnd) }; }
        }
    }));
    let end = match (result, cleanup) {
        (Ok(end), Ok(())) => end,
        _ => End::Owner(ExitReason::LoopFailed, "Window lane unwound; custody must be checked"),
    };
    match end {
        End::Clean => match shell.life.take_clean() {
            Ok(port) => RunExit::Clean(port),
            Err(life) => RunExit::OwnerRequired {
                detail: "Clean-close invariant not satisfied", custody: life.into_owner(ExitReason::LoopFailed),
            },
        },
        End::Owner(reason, detail) => RunExit::OwnerRequired { detail, custody: shell.life.into_owner(reason) },
    }
}

impl<P: DesktopPort> Shell<P> {
    fn pump(&mut self, hwnd: HWND) -> End {
        loop {
            let mut msg = MSG::default();
            let status = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
            if status < 0 { return End::Owner(ExitReason::LoopFailed, "GetMessageW failed"); }
            if CB.with(|cb| cb.destroyed.get()) {
                return End::Owner(ExitReason::WindowDestroyed, "Unexpected window destruction");
            }
            if status == 0 { return End::Owner(ExitReason::LoopFailed, "Unexpected quit message"); }
            // TLS-only provisional veto state must precede every post-retrieval native query.
            self.arm_pen_down(hwnd, &msg);
            // Capture message-local promotion metadata before other user32 operations.
            let promoted = matches!(msg.message, WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_MOUSEWHEEL)
                && demo_input::promoted_mouse();
            let probe = self.probe_presentation(hwnd);
            let signal = take_signals();
            self.life.pump_before(Before { close: signal.close, lost: signal.lost(), presented: None });
            self.publish_pen_binding();
            self.geometry_signal(hwnd, &signal);
            retire_receipt(self.life.presentation_before(probe));
            let handled = msg.hwnd == hwnd && self.input(hwnd, &msg, promoted);
            CB.with(|cb| cb.pen_down.set(None)); // Never carry a raw candidate into dispatch/recheck.
            // Publish a newly admitted pen before dispatch or GetUpdateRect can deliver a sent
            // capture change or Up. Publication is TLS only; it cannot reenter user32.
            self.publish_pen_binding();
            if !handled {
                let _ = unsafe { TranslateMessage(&msg) };
                let _ = unsafe { DispatchMessageW(&msg) };
            }
            let final_probe = if self.life.presentation_needs_recheck() && !CB.with(|cb| cb.destroyed.get()) {
                self.probe_presentation(hwnd)
            } else { PaintProbe::default() };
            // Collect signals *after* the native probe, which may dispatch sent notifications.
            let signal = take_signals();
            self.life.during_dispatch(signal.close, signal.lost());
            self.publish_pen_binding();
            self.geometry_signal(hwnd, &signal);
            retire_receipt(self.life.presentation_after(final_probe));
            self.publish_pen_binding();
            if CB.with(|cb| cb.destroyed.get()) {
                // No new offer on this path. Transfer even a just-disposed complete lift with the port.
                self.life.end_dispatch(false, false);
                return End::Owner(ExitReason::WindowDestroyed, "Unexpected window destruction during dispatch");
            }
            let maintenance = self.last_drive.is_none_or(|t| t.elapsed() >= DRIVE_EVERY);
            self.life.pump_after(After { close: false, lost: false, maintenance });
            if maintenance { self.last_drive = Some(Instant::now()); }
            self.release_capture(hwnd, false);
            self.apply_scroll();
            self.sync_frame(hwnd);
            if self.dirty && self.last_frame.is_none_or(|t| t.elapsed() >= FRAME_EVERY) { self.refresh(hwnd); }
            // Close is evaluated only AFTER disposing of the retrieved event and observing losses.
            match self.life.close() {
                Close::Clean => {
                    if unsafe { DestroyWindow(hwnd) }.is_ok() { return End::Clean; }
                    return End::Owner(ExitReason::LoopFailed, "DestroyWindow failed after clean decision");
                }
                Close::OwnerHandoff => return End::Owner(ExitReason::RequestedHandoff, "Owner custody requested; not a clean close"),
                _ => {}
            }
            self.status(hwnd);
        }
    }

    fn geometry_signal(&mut self, hwnd: HWND, signal: &Signals) {
        if signal.rebuild || signal.paint_failed {
            self.life.resize_or_presentation_lost();
            self.hide(hwnd);
            self.dirty = signal.rebuild; // No retry loop on GDI failure; explicit retry/resize.
            self.frame_message = if signal.paint_failed { "Presentation failed; resize or Ctrl+S to retry" } else { "Waiting for resized frame" };
        }
    }

    fn fold_sent_signals(&mut self, hwnd: HWND) {
        let signal = take_signals();
        self.life.during_dispatch(signal.close, signal.lost());
        self.publish_pen_binding();
        self.geometry_signal(hwnd, &signal);
    }

    fn input(&mut self, hwnd: HWND, msg: &MSG, promoted: bool) -> bool {
        match msg.message {
            WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP => {
                let envelope = demo_input::pen_message(msg);
                let bound = matches!(self.life.bound(), Some(Device::Pen { id, .. }) if id == envelope.id);
                let can_start = envelope.kind == Kind::Down && unsafe { GetFocus() } == hwnd && self.capture_available(hwnd);
                let outcome = demo_input::pen(hwnd, msg, can_start);
                self.fold_sent_signals(hwnd);
                // The initial and decode-time candidate signals coalesce until this one take.
                let candidate = CB.with(|cb| cb.pen_down.take()).map_or_else(PenDownVeto::default, |(_, veto)| veto);
                self.life.pen_retrieved_candidate(envelope, outcome, candidate);
                self.dirty |= bound || matches!(outcome, PenRead::Decoded(_)) && envelope.kind == Kind::Down;
                true
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_MOUSEWHEEL => {
                if promoted { return true; }
                if msg.message == WM_MOUSEWHEEL {
                    if self.life.close() == Close::Open {
                        let delta = (msg.wParam.0 >> 16) as u16 as i16;
                        let limit = f64::from(DEMO_COORD_PT);
                        self.scroll = (self.scroll - f64::from(delta) * 0.6).clamp(-limit, limit);
                    }
                    return true;
                }
                let down = msg.message == WM_LBUTTONDOWN;
                let focused_down = down && unsafe { GetFocus() } == hwnd;
                if focused_down && self.life.idle_for_edit() && self.capture_available(hwnd) {
                    let prior = unsafe { GetCapture() };
                    if prior.0.is_null() || prior == hwnd {
                        CB.with(|cb| cb.mouse_capture.set(true));
                        let _ = unsafe { SetCapture(hwnd) };
                    }
                }
                let bound = self.life.bound() == Some(Device::Mouse);
                let captured = CB.with(|cb| cb.mouse_capture.get()) && unsafe { GetCapture() } == hwnd;
                if !down && bound && (!captured
                    || (msg.message == WM_MOUSEMOVE && msg.wParam.0 & MOUSE_LEFT_HELD == 0))
                { self.life.during_dispatch(false, true); }
                self.fold_sent_signals(hwnd);
                let kind = if down { Kind::Down } else if msg.message == WM_LBUTTONUP { Kind::Up } else { Kind::Move };
                if down || bound {
                    self.life.packet(demo_input::mouse(msg, kind, focused_down, captured));
                    self.dirty = true;
                } else if kind == Kind::Up {
                    // Loss may have cleared the binding during preflight. Dispose of the UP,
                    // but do not forget its queued time (also the mouse's native clock).
                    self.life.retire_unrouted(msg.time);
                }
                true
            }
            WM_KEYDOWN => self.key(hwnd, msg),
            WM_TIMER if msg.wParam.0 == WAKE_ID => true,
            _ => false,
        }
    }

    fn key(&mut self, hwnd: HWND, msg: &MSG) -> bool {
        let key = msg.wParam.0;
        let repeat = (msg.lParam.0 as usize) & (1usize << 30) != 0;
        if key == usize::from(VK_ESCAPE.0) {
            if !repeat { self.life.acknowledge_cancel(); }
            return true;
        }
        let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL.0)) } < 0;
        let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
        self.fold_sent_signals(hwnd);
        if !ctrl { return false; }
        if key == usize::from(VK_S.0) {
            if !repeat {
                self.last_drive = None; // Drain accepted work irrespective of the next offer.
                self.dirty = true;
            }
            return true;
        }
        if key == usize::from(VK_Q.0) && shift {
            if !repeat { let _ = self.life.request_handoff(); } // Life blocks until finish/cancel.
            return true;
        }
        if key == usize::from(VK_Z.0) || key == usize::from(VK_Y.0) {
            if !repeat && unsafe { GetFocus() } == hwnd {
                self.fold_sent_signals(hwnd);
                let action = if key == usize::from(VK_Z.0) { History::Undo } else { History::Redo };
                let _ = self.life.history(action);
            }
            return true;
        }
        false
    }

    fn capture_available(&mut self, hwnd: HWND) -> bool {
        if self.capture_fault && unsafe { GetCapture() } != hwnd { self.capture_fault = false; }
        !self.capture_fault
    }

    fn arm_pen_down(&self, hwnd: HWND, msg: &MSG) {
        let candidate = if msg.hwnd == hwnd && msg.message == WM_POINTERDOWN {
            Some((hwnd, PenDownVeto::for_retrieval(demo_input::pen_message(msg), true)))
        } else { None };
        CB.with(|cb| cb.pen_down.set(candidate));
    }

    fn publish_pen_binding(&self) { CB.with(|cb| cb.pen.set(self.life.callback_pen_id())); }

    fn release_capture(&mut self, hwnd: HWND, all: bool) {
        let bound = if all { None } else { self.life.bound() };
        if all { CB.with(|cb| { cb.pen.set(None); cb.pen_down.set(None); }); } else { self.publish_pen_binding(); }
        if bound != Some(Device::Mouse) && CB.with(|cb| cb.mouse_capture.replace(false))
            && !CB.with(|cb| cb.destroyed.get()) && unsafe { GetCapture() } == hwnd
        {
            if unsafe { ReleaseCapture() }.is_err() {
                self.capture_fault = true;
                self.frame_message = "Mouse capture release failed";
            }
        }
        // Pen capture is implicit OS capture; we never acquired an application pen capture handle.
    }

    fn apply_scroll(&mut self) {
        if self.life.bound().is_some() || self.life.close() != Close::Open || self.scroll == 0.0 { return; }
        let old = self.life.viewport();
        let max_scroll = f64::from(DEMO_COORD_PT) - f64::from(MAX_DIMENSION) / old.scale();
        let y = (old.scroll_y_pt() + std::mem::take(&mut self.scroll)).clamp(0.0, max_scroll);
        if y != old.scroll_y_pt() {
            if let Ok(view) = Viewport::new(old.scale(), y) { self.dirty |= self.life.set_viewport(view); }
        }
    }

    fn probe_presentation(&self, hwnd: HWND) -> PaintProbe {
        let initial = CB.with(|cb| cb.painted.get());
        if initial.is_none() { return PaintProbe::default(); }
        let damaged = unsafe { GetUpdateRect(hwnd, None, false) }.as_bool();
        CB.with(|cb| {
            let receipt = cb.painted.get();
            // A reentrant paint may have replaced the observed receipt during the query.
            if receipt != initial { return PaintProbe::default(); }
            PaintProbe { receipt, front: cb.front.get().map(|frame| frame.tag), damaged }
        })
    }

    fn hide(&self, hwnd: HWND) {
        let had_frame = CB.with(|cb| { cb.painted.set(None); cb.front.take().is_some() });
        // Clear a withdrawn image once. A failed paint on an already empty window must not
        // invalidate itself again and spin a persistent GDI failure.
        if had_frame { let _ = unsafe { InvalidateRect(Some(hwnd), None, false) }; }
    }

    fn sync_frame(&mut self, hwnd: HWND) {
        let Some(front) = CB.with(|cb| cb.front.get()) else { return };
        let overlay = self.life.has_local_overlay() || self.life.transport().has_unverified_ink();
        if Some(front.tag.generation) != self.life.desired() || (front.preview && !overlay) {
            if Some(front.tag.generation) == self.life.desired() { self.life.invalidate(); }
            self.hide(hwnd);
            self.dirty = true;
            self.frame_message = "Waiting for displayed frame";
        }
    }

    fn refresh(&mut self, hwnd: HWND) {
        self.last_frame = Some(Instant::now());
        self.dirty = false;
        let mut client = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
            self.frame_failure(hwnd, "Cannot read client size");
            return;
        }
        let size = |a: i32, b: i32| b.checked_sub(a).and_then(|n| u32::try_from(n).ok());
        let (Some(width), Some(height)) = (size(client.left, client.right), size(client.top, client.bottom)) else {
            self.frame_failure(hwnd, "Invalid client size");
            return;
        };
        if width == 0 || height == 0 { self.frame_failure(hwnd, "Waiting for nonempty client area"); return; }
        if width > MAX_DIMENSION || height > MAX_DIMENSION
            || u64::from(width) * u64::from(height) > (MAX_FRAME_BYTES / 4) as u64
        { self.frame_failure(hwnd, "Bitmap size limit; make the window smaller"); return; }
        let Some(generation) = self.life.desired() else { return };
        let query = Visible { scope: self.life.scope(), generation, viewport: self.life.viewport(), width, height };
        let result = CB.with(|cb| {
            let Ok(mut bitmap) = cb.bitmap.try_borrow_mut() else { return Snapshot::Rejected };
            self.life.snapshot(|port, preview| {
                let exact = port.try_snapshot(query, |actual, strokes| {
                    query.exact(actual, strokes, |current| bitmap.render(width, height, query.viewport, current, preview))
                        .map(|r| r.map(|_| (preview.is_none(), preview.is_some(), false)))
                });
                if !matches!(exact, Snapshot::Pending) { return exact; }
                match port.try_unverified(query, preview, |base, overlay| bitmap.render(width, height, query.viewport, base, Some(overlay))) {
                    Some(result) => Snapshot::Ready(Some(result.map(|_| (false, true, true)))),
                    None => Snapshot::Pending,
                }
            })
        });
        match result {
            Snapshot::Pending | Snapshot::Ready(None) => { self.dirty = true; self.frame_message = "Waiting for current page/frame"; }
            Snapshot::Rejected => self.frame_failure(hwnd, "Visible snapshot refused"),
            Snapshot::Ready(Some(Err(_))) => self.frame_failure(hwnd, "Bitmap draw or allocation failed"),
            Snapshot::Ready(Some(Ok((authoritative, preview, waiting_fresh)))) => {
                let Some(raster) = self.raster.checked_add(1) else {
                    self.frame_failure(hwnd, "Paint raster sequence exhausted");
                    return;
                };
                self.raster = raster;
                // Pixels of a new raster, including a display-only lift, revoke older paint proof.
                self.life.transport().revoke_presentation();
                self.dirty |= waiting_fresh; // ask for an exact committed frame as saving finishes
                CB.with(|cb| {
                    cb.painted.set(None);
                    cb.front.set(Some(Frame { tag: PaintTag { generation, raster }, preview, authoritative }));
                });
                if !unsafe { InvalidateRect(Some(hwnd), None, false) }.as_bool() {
                    self.frame_failure(hwnd, "Cannot invalidate frame");
                }
            }
        }
    }

    fn frame_failure(&mut self, hwnd: HWND, why: &'static str) {
        self.life.resize_or_presentation_lost();
        self.release_capture(hwnd, false);
        // Renderer still owns its last good bitmap; never show an old input mapping or cancelled draft.
        self.hide(hwnd);
        self.frame_message = why;
    }

    fn status(&mut self, hwnd: HWND) {
        let event = match self.life.notice() {
            Notice::NotReady => "", // Actual readiness and prior missed entry are shown separately.
            Notice::Cancelled => "Contact cancelled",
            Notice::Busy => "Busy — wait for edit acknowledgement",
            Notice::Invalid => "Invalid or permanently refused edit",
            Notice::Unsupported => "Unsupported tool — no ink offered",
            Notice::Closing => "No new strokes while closing",
            Notice::HandoffBlocked => "Handoff blocked: finish the stroke or press Esc to cancel/acknowledge, then retry",
            _ => "",
        };
        let close = match self.life.close() {
            Close::AwaitingContact => "Finish current contact or Esc to cancel",
            Close::ConfirmCancellation => "Close waiting: press Esc to acknowledge cancelled stroke",
            Close::RetainingEdits => "Close blocked — save unconfirmed; Ctrl+Shift+Q requests handoff",
            _ => "",
        };
        let pending = match self.life.pending().map(|p| p.hold) {
            Some(Hold::Rejected) => "Edit refused; request is still in window memory",
            Some(Hold::Uncertain) => "Adoption uncertain; window still has the request, no replay",
            Some(Hold::Retryable | Hold::InFlight) => "Edit request waiting for editor; not yet verified",
            None => "",
        };
        let warning = self.life.transport().save_warning();
        let save = warning.unwrap_or_else(|| if self.life.save_failed() { "Save failed — completed edits are not all accounted for" }
            else if self.life.accepted().next().is_some() { "Accepted edits not yet durable" }
            else { "No outstanding accepted edits" });
        let capture = if self.capture_fault { "Input blocked: capture did not release" } else { "" };
        let missed = match self.life.missed() {
            Some(Missed::FrameNotReady) => "Previous contact missed while frame was not ready; start fresh",
            Some(Missed::EditorBusy) => "Previous contact missed while an edit was waiting; start fresh",
            Some(Missed::Closing) => "Contact not started during close",
            Some(Missed::CaptureUnverified) => "Contact missed: capture or boundary unverified; start fresh",
            Some(Missed::ClockUnverified) => "Contact missed: timestamps ambiguous; start fresh",
            Some(Missed::PenUnreadable(why)) => match why {
                PenFailure::TypeUnverified => "Contact missed: pointer type unverified; start fresh",
                PenFailure::DetailsUnavailable => "Pen contact missed: native details unavailable; start fresh",
                PenFailure::ClientMapping => "Pen contact missed: client mapping unavailable; start fresh",
                _ => "Pen contact missed: native evidence invalid; start fresh",
            },
            None => "",
        };
        let loss = match self.life.loss_reason() {
            Some(Loss::PenEvidence) => "Stroke cancelled: pen evidence incomplete or out of order — Esc to acknowledge",
            Some(Loss::Contact) => "Cancelled stroke — Esc to acknowledge",
            None => "",
        };
        let readiness = if self.life.is_current() { "" }
            else if self.frame_message.is_empty() { "Input not ready — waiting for current frame" }
            else { self.frame_message };
        let title = format!("NightInk CPU demo | {save} | {pending} | {close} | {event} {capture} {readiness} | {missed} {loss}");
        if self.title != title {
            let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
            if unsafe { SetWindowTextW(hwnd, PCWSTR(wide.as_ptr())) }.is_ok() { self.title = title; }
        }
    }
}

fn retire_receipt(action: ReceiptAction) {
    if let ReceiptAction::Retire(tag) = action {
        CB.with(|cb| { if cb.painted.get() == Some(tag) { cb.painted.set(None); } });
    }
}

fn open_window() -> Result<HWND, &'static str> {
    if CB.with(|cb| cb.used.replace(true)) { return Err("One demo window per thread"); }
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .map_err(|_| "DPI context unavailable")?;
    let module = unsafe { GetModuleHandleW(PCWSTR::null()) }.map_err(|_| "Module handle unavailable")?;
    let instance = HINSTANCE(module.0);
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.map_err(|_| "Cursor unavailable")?;
    let class = w!("NightInk.CpuDemo.2");
    let kind = WNDCLASSW {
        lpfnWndProc: Some(window_proc), hInstance: instance, hCursor: cursor, lpszClassName: class,
        ..Default::default()
    };
    if unsafe { RegisterClassW(&kind) } == 0 { return Err("RegisterClassW failed"); }
    let hwnd = unsafe {
        CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("NightInk CPU demo"), WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT, CW_USEDEFAULT, 1040, 780, None, None, Some(instance), None)
    }.map_err(|_| "CreateWindowExW failed")?;
    if unsafe { SetTimer(Some(hwnd), WAKE_ID, FRAME_MS, None) } == 0 {
        let _ = unsafe { DestroyWindow(hwnd) };
        return Err("SetTimer failed");
    }
    Ok(hwnd)
}

fn record_pen_boundary(hwnd: HWND, wparam: WPARAM, kind: SentPenKind) {
    let id = demo_input::pointer_id(wparam);
    let _ = CB.try_with(|cb| {
        // Independent, sticky paths: a sent signal may match the existing binding, the retrieved
        // candidate, or both. The candidate must never masquerade as an admitted binding.
        if pen_callback_loss(cb.pen.get(), id) { cb.loss.set(true); }
        if let Some((candidate_window, mut veto)) = cb.pen_down.get() {
            veto.observe(candidate_window == hwnd, kind, id);
            cb.pen_down.set(Some((candidate_window, veto)));
        }
    });
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => paint(hwnd),
        WM_ERASEBKGND => return LRESULT(1),
        WM_CLOSE => { let _ = CB.try_with(|cb| cb.close.set(true)); },
        WM_QUERYENDSESSION => {}, // The OS may force exit; this veto is not a durability guarantee.
        WM_DESTROY => {
            let _ = CB.try_with(|cb| cb.destroyed.set(true));
            unsafe { PostQuitMessage(0) };
        }
        WM_KILLFOCUS | WM_CANCELMODE | WM_MOVE => { let _ = CB.try_with(|cb| cb.loss.set(true)); },
        WM_ACTIVATEAPP if wparam.0 == 0 => { let _ = CB.try_with(|cb| cb.loss.set(true)); },
        WM_CAPTURECHANGED => {
            let _ = CB.try_with(|cb| { if cb.mouse_capture.get() { cb.loss.set(true); } });
        }
        WM_POINTERCAPTURECHANGED => record_pen_boundary(hwnd, wparam, SentPenKind::CaptureChanged),
        WM_SIZE | WM_DPICHANGED => { let _ = CB.try_with(|cb| cb.rebuild.set(true)); },
        // A sent/nested event is not a queued sample. Keep existing bound loss, and let an
        // exact candidate Up/capture change separately veto admission before any binding exists.
        WM_POINTERDOWN => { let _ = CB.try_with(|cb| cb.loss.set(true)); },
        WM_POINTERUPDATE => record_pen_boundary(hwnd, wparam, SentPenKind::Update),
        WM_POINTERUP => record_pen_boundary(hwnd, wparam, SentPenKind::Up),
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE => {
            let _ = CB.try_with(|cb| {
                // Sent messages do not have the pump's trustworthy per-packet promotion context.
                if msg == WM_LBUTTONDOWN || cb.mouse_capture.get() { cb.loss.set(true); }
            });
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

fn paint(hwnd: HWND) {
    let _ = CB.try_with(|cb| {
        if cb.painting.replace(true) { return; }
        let mut ps = PAINTSTRUCT::default();
        let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
        let painted = if hdc.0.is_null() { Err(()) } else { paint_pixels(cb, hdc, ps.rcPaint) };
        let ended = unsafe { EndPaint(hwnd, &ps) }.as_bool();
        cb.painting.set(false);
        match (painted, ended) {
            (Ok(Some(tag)), true) => cb.painted.set(Some(tag)),
            (Ok(None), true) => {},
            _ => { cb.painted.set(None); cb.paint_failed.set(true); }
        }
    });
}

fn paint_pixels(cb: &Callbacks, hdc: HDC, area: RECT) -> Result<Option<PaintTag>, ()> {
    if area.right <= area.left || area.bottom <= area.top { return Ok(None); }
    let [r, g, b] = PAGE;
    let paper = COLORREF(u32::from_le_bytes([r, g, b, 0]));
    let stock = unsafe { GetStockObject(DC_BRUSH) };
    if stock.0.is_null() || unsafe { SetDCBrushColor(hdc, paper) }.0 == u32::MAX
        || unsafe { FillRect(hdc, &area, HBRUSH(stock.0)) } == 0 { return Err(()); }
    let Some(frame) = cb.front.get() else { return Ok(None) };
    let owner = cb.bitmap.try_borrow().map_err(|_| ())?;
    let bitmap = owner.front().ok_or(())?;
    present(hdc, area, bitmap).map(|copied| (copied && frame.authoritative).then_some(frame.tag))
}

fn present(hdc: HDC, area: RECT, bitmap: &Bitmap) -> Result<bool, ()> {
    let w = i32::try_from(bitmap.width()).map_err(|_| ())?;
    let h = i32::try_from(bitmap.height()).map_err(|_| ())?;
    let image = u32::try_from(bitmap.bytes().len()).map_err(|_| ())?;
    if area.left >= w || area.top >= h || area.right <= 0 || area.bottom <= 0 { return Ok(false); }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1,
            biBitCount: 32, biCompression: BI_RGB.0, biSizeImage: image, ..Default::default()
        },
        ..Default::default()
    };
    let rows = unsafe {
        StretchDIBits(hdc, 0, 0, w, h, 0, 0, w, h, Some(bitmap.bytes().as_ptr().cast()), &info, DIB_RGB_COLORS, SRCCOPY)
    };
    if rows == GDI_ERROR || rows <= 0 { Err(()) } else { Ok(true) }
}
