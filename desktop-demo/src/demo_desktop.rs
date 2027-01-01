//! Reviewed CPU/basic-GDI window shell. Launch and ownership collection occur on another thread.
//! Windows runtime and typechecking are outside the source-only review.

use crate::defaults::PAGE;
use crate::demo_adapter::{DesktopPort, Snapshot, Visible};
use crate::demo_bitmap::{Bitmap, Error as BitmapError, GuideRows, Renderer, BASE_PAGE_SCALE, MAX_DIMENSION, MAX_FRAME_BYTES};
use crate::demo_input;
use crate::demo_ui::transition::Waiting;
use crate::demo_ui::{CutPointer, CutPull};
use crate::demo_ui::{browser::Browser, Act, Box2, Chrome, FindEnter, FormKind, Geometry, Metrics, Status};
use crate::demo_ui::{pages::Lists, painter::Cache};
use crate::demo_lifecycle::SelectionAction;
use crate::demo_lifecycle::{pen_callback_loss, After, Before, Close, Device, ExitReason, History, Kind, Life, Owner, PaintProbe, PaintTag, PenDownVeto, PenRead, ReceiptAction, SentPenKind, DEMO_COORD_PT};
use crate::demo_view::{ViewSample, Viewport};
use crate::guide_paint::{clip_covers_canvas, copy_late_rows, GuideKey, GuidePaint, PaintRect};
use crate::demo_ui::paint::{Damage, PanelPaint};
use crate::demo_ui::interaction;
use crate::view_navigation::{Limits, Navigation, Point, TouchPhase, Wheel, WHEEL_UNIT_PT};
use crate::demo_lifecycle::{CopyDowns, PaintHit, Surface};
use crate::demo_lifecycle::control_list::{action_status, ListReply};
use nightink::demo_bridge::{LibraryResult, TryError};
use nightink::library::{LibraryAction, LibraryKind, Placement};
use nightink::model::Look;
use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetDC, ReleaseDC, BeginPaint, CreateFontW, DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW,
    GetStockObject, GetUpdateRect, InvalidateRect, MonitorFromWindow, ScreenToClient, SelectObject,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS,
    SetBkMode, SetDCBrushColor, SetTextColor, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, TRANSPARENT,
    StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DC_BRUSH, DIB_RGB_COLORS, GDI_ERROR,
    HBRUSH, HDC, HGDIOBJ, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetCapture, GetFocus, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_ESCAPE, VK_Q,
    VK_S, VK_SHIFT, VK_Y, VK_Z,
};
use windows::Win32::UI::Input::Pointer::{GetPointerInfo, POINTER_INFO, POINTER_FLAG_CANCELED, POINTER_FLAG_UP};
use windows::Win32::UI::WindowsAndMessaging::*;

mod navigation;
mod keyboard;
use crate::demo_ui::format::Effect;
use crate::demo_ui::after_edit::Pending as AfterEdit;
use crate::demo_ui::heading::{self, Command as Heading};
use crate::demo_lifecycle::{Scope, Packet};
mod overview;
mod save_as;
mod import;
#[cfg(test)]
pub(crate) use import::decode_fixture;
mod panel;
mod repair;

const WAKE_ID: usize = 1;
const FRAME_MS: u32 = 34;
const FRAME_EVERY: Duration = Duration::from_millis(FRAME_MS as u64);
const DRIVE_EVERY: Duration = Duration::from_millis(100);
const MOUSE_LEFT_HELD: usize = 1;

fn rect(b: Box2) -> RECT { RECT { left: b.x, top: b.y, right: b.x + b.w, bottom: b.y + b.h } }

/// The ordinary ink decoder deliberately omits out-of-contact points. Controls additionally
/// require a verified Up position, never a guess from Down or the last sample. Re-read only
/// this already retrieved pointer and compare its full occurrence identity.
fn pen_control_up(hwnd: HWND, p: crate::demo_lifecycle::Packet) -> Option<ViewSample> {
    let Device::Pen { id, native_device } = p.device else { return None };
    if p.kind != Kind::Up { return None; }
    let mut info = POINTER_INFO::default();
    unsafe { GetPointerInfo(id, &mut info) }.ok()?;
    if info.pointerId != id || info.pointerType != PT_PEN || info.sourceDevice.0 as usize != native_device
        || info.hwndTarget != hwnd || info.dwTime != p.input_ms || info.frameId != p.frame
        || info.PerformanceCount != p.counter || info.pointerFlags.0 & POINTER_FLAG_UP.0 == 0
        || info.pointerFlags.0 & POINTER_FLAG_CANCELED.0 != 0 { return None; }
    let mut pt = POINT { x: info.ptPixelLocation.x, y: info.ptPixelLocation.y };
    if !unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() { return None; }
    Some(ViewSample { x: f64::from(pt.x), y: f64::from(pt.y), pressure: 0.5 })
}

#[must_use = "OwnerRequired keeps all unsaved custody; do not exit or drop it"]
pub enum RunExit<P: DesktopPort> {
    Clean(P, crate::pdf_export::PdfExport),
    OwnerRequired { detail: &'static str, custody: Owner<P> },
}

#[derive(Clone, Copy)]
struct Frame {
    tag: PaintTag, preview: bool, authoritative: bool, canvas: Box2, controls_only: bool,
    guide_key: Option<GuideKey>,
    outline: Option<nightink::model::Rect>,
}
#[derive(Clone, Copy, Default, PartialEq)]
enum Repair { #[default] Idle, Awaiting(Box2), Copied }
#[derive(Default)]
struct Callbacks {
    used: Cell<bool>,
    bitmap: RefCell<Renderer>,
    guides: GuidePaint,
    laser_damage: Cell<bool>,
    front: Cell<Option<Frame>>,
    motion: Cell<Option<crate::view_navigation::Preview>>,
    touch_losses: Cell<[u32; 4]>,
    waiting: RefCell<Option<Waiting>>, // Damage only. No front, receipt or command map.
    focus_lost: Cell<bool>,
    chrome: RefCell<Option<Chrome>>,
    pictures: RefCell<Cache>,
    animations: Cell<bool>,
    animation_settings: Cell<bool>,
    keyboard_settings: Cell<bool>,
    chrome_painted: PanelPaint,
    menu_press: Cell<Option<PaintHit>>,
    paint_fence: crate::paint_receipt::PaintFence,
    controls_full_paint: Cell<Option<PaintTag>>,
    painted: Cell<Option<PaintTag>>,
    painting: Cell<bool>,
    repair: Cell<Repair>,
    paint_failed: Cell<bool>,
    close: Cell<bool>,
    cancel_dialog: Cell<bool>,
    title_interrupted: Cell<bool>,
    caption: Cell<crate::demo_lifecycle::CaptionWrite>,
    caption_settings: Cell<bool>,
    caption_inactive: Cell<bool>,
    modal_gate: Cell<crate::pdf_export::modal::Gate>,
    loss: Cell<bool>,
    capture_lost: Cell<bool>,
    rebuild: Cell<bool>,
    font_changed: Cell<bool>,
    pen_display_epoch: Cell<u64>,
    destroyed: Cell<bool>,
    mouse_capture: Cell<bool>,
    pen: Cell<Option<u32>>,
    text_pen: Cell<Option<u32>>,
    text_pen_loss: Cell<Option<u32>>,
    text_prompt: Cell<Option<crate::demo_ui::text::DiscardPrompt>>,
    pen_down: Cell<Option<(HWND, PenDownVeto)>>,
}
impl Callbacks {
    fn lost(&self) -> bool { self.loss.get() || self.capture_lost.get() }
}
thread_local! { static CB: Callbacks = Callbacks::default(); }

#[derive(Default)]
struct Signals { close: bool, lost: bool, capture_lost: bool, rebuild: bool, paint_failed: bool, focus_lost: bool, touch_losses: [u32; 4] }
fn take_signals() -> Signals {
    CB.with(|cb| {
        let signals = Signals {
            close: cb.close.replace(false), lost: cb.loss.replace(false), capture_lost: cb.capture_lost.replace(false),
            rebuild: cb.rebuild.replace(false), paint_failed: cb.paint_failed.replace(false),
            focus_lost: cb.focus_lost.replace(false), touch_losses: cb.touch_losses.take(),
        };
        // Consuming a signal must not re-enable a late row copy.
        if signals.close || signals.lost() { cb.guides.defer(); }
        signals
    })
}
impl Signals {
    fn general_loss(&self) -> bool { self.lost || self.rebuild || self.paint_failed }
    fn lost(&self) -> bool { self.general_loss() || self.capture_lost }
}

enum End { Clean, Owner(ExitReason, &'static str) }
#[derive(Clone, Copy)]
struct EditorHold { down: Packet, key: GuideKey, title: bool, drag: bool }

#[derive(Default)]
struct Editors {
    pane: keyboard::Keyboard,
    // Never replay a hit or a pixel after an asynchronous editor handoff.
    after_save: Option<AfterEdit>,
    scroll_list: Option<(u32, f64)>,
    page_finger: Option<crate::demo_ui::page_scroll::Finger>,
    page_glide: crate::view_navigation::Glide,
    hold: Option<EditorHold>,
    finger: Option<(u32, GuideKey)>,
    empty: Option<crate::demo_ui::text::BoxIntent>,
    title_at_top: Option<Scope>,
    opening: Option<Scope>,
    origin: Option<(Scope, u64, nightink::model::PageHeading)>,
    saving: Option<heading::Save>,
    export: Option<bool>,
    finish: Option<bool>,
    close: bool,
    point: (f64,f64,u32),
    wake_pane: bool,
    step: Option<(PaintHit, Heading, u64, bool)>,
}
impl Editors {
    fn pen(&self) -> Option<u32> {
        match self.hold?.down.device { Device::Pen { id, .. } => Some(id), _ => None }
    }
    fn mouse(&self) -> bool { self.hold.is_some_and(|h| h.down.device == Device::Mouse) }
}
struct Shell<P: DesktopPort> {
    laser_layer: crate::demo_lifecycle::laser::paint::Layer,
    life: Life<P>,
    dirty: bool,
    scroll: f64, // legacy vertical escape when no exact canvas exists
    navigation: Navigation,
    row_hold: crate::demo_ui::hold::RowHold,
    pen_view: Option<(Geometry, Viewport)>,
    // Original crop for same-size return, plus a DPI-independent bookmark.
    study_place: Option<(Geometry, Viewport, Viewport)>,
    copy_downs: CopyDowns,
    touch_control_id: Option<u32>,
    normal_scale: f64,
    last_frame: Option<Instant>,
    last_drive: Option<Instant>,
    title: String,
    loss_title: crate::demo_lifecycle::LossTitle,
    frame_message: &'static str,
    geometry: Option<Geometry>,
    client_size: (i32, i32),
    page_dpi: Metrics,
    canvas_refusal: Option<&'static str>,
    capture_fault: bool,
    raster: u64,
    browser: Browser,
    cut_pull: Option<CutPull>,
    cut_veto: crate::demo_ui::CutVeto,
    cut_tick: Option<Instant>,
    text: crate::demo_ui::text::State,
    heading: heading::State,
    editors: Editors,
    pdf: crate::pdf_export::PdfExport,
    pdf_repair: bool,
    modal_disabled: bool,
    import: Option<import::Job>,
    imported: Option<crate::picture::Follow>,
    library_path: std::path::PathBuf,
    export_exclusions: [crate::pdf_export::DirectoryId; 2],
}

/// The private launcher has validated the local library and retains the actual Supervisor.
pub(crate) fn run<P: DesktopPort + crate::bridge_port::NavigationReplies>(
    port: P, timings: &mut Option<crate::view_navigation::NavTimings>, library: &crate::local_library::LocalLibrary,
) -> RunExit<P> {
    crate::demo_ui::text::gdi::install();
    let viewport = Viewport::new(BASE_PAGE_SCALE, 0.0).expect("fixed demo constants");
    let life = if let Some(scope) = port.scope() {
        Life::new(scope, viewport, port)
    } else {
        let Some(scope) = port.library_version().map(|v| v.scope).filter(|s| s.page.is_none()) else {
            return RunExit::OwnerRequired { detail: "Unsupported recovery opening", custody: Life::new_unadmitted(viewport, port).into_owner(ExitReason::LoopFailed) };
        };
        Life::new_recovery(scope.opening, scope.activation, viewport, port)
    };
    let mut text = crate::demo_ui::text::State::default();
    let mut heading = heading::State::default();
    let mut life = life;
    if let Some(saved) = life.transport().opening_typography() {
        let _ = text.restore_preferences(&mut heading.last_look, saved);
    }
    let mut shell = Shell {
        laser_layer: Default::default(),
        loss_title: Default::default(),
        cut_pull: None, cut_tick: None, cut_veto: Default::default(),
        text, heading, editors: Default::default(),
        life, dirty: true, scroll: 0.0, last_frame: None,
        last_drive: None, title: String::new(), frame_message: "", geometry: None, client_size: (0, 0), page_dpi: Metrics::new(96), canvas_refusal: None, capture_fault: false, raster: 0, browser: Browser::default(), pdf: Default::default(), pdf_repair: false, modal_disabled: false,
        import: None, imported: None,
        library_path: library.path().to_owned(),
        export_exclusions: library.export_exclusions,
        row_hold: Default::default(),
        navigation: Navigation::default(), pen_view: None, study_place: None, copy_downs: CopyDowns::default(), touch_control_id: None, normal_scale: BASE_PAGE_SCALE,
    };
    shell.navigation.timings = timings.take();
    if let Some(v) = shell.life.transport().library_version() {
        shell.navigation.open(v.start, v.resume);
    }
    let mut window = None;
    let result = catch_unwind(AssertUnwindSafe(|| {
        let hwnd = match open_window() {
            Ok(hwnd) => hwnd,
            Err(detail) => return End::Owner(ExitReason::LoopFailed, detail),
        };
        window = Some(hwnd);
        CB.with(|cb| cb.animations.set(crate::system_prefs::animations_on()));
        shell.sync_library(hwnd);
        shell.refresh(hwnd);
        shell.status(hwnd);
        let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
        shell.pump(hwnd)
    }));
    let cleanup = catch_unwind(AssertUnwindSafe(|| {
        if let Some(hwnd) = window {
            shell.import = None;
            shell.pdf.cancel_dialog();
            shell.restore_modal(hwnd);
            shell.release_capture(hwnd, true);
            // Do not touch the stale HWND if the window procedure already observed destruction.
            if !CB.with(|cb| cb.destroyed.get()) { let _ = unsafe { DestroyWindow(hwnd) }; }
        }
    }));
    let end = match (result, cleanup) {
        (Ok(end), Ok(())) => end,
        _ => End::Owner(ExitReason::LoopFailed, "Window lane unwound; custody must be checked"),
    };
    *timings = shell.navigation.timings.take();
    match end {
        End::Clean => match shell.life.take_clean() {
            Ok(port) => RunExit::Clean(port, shell.pdf),
            Err(life) => RunExit::OwnerRequired {
                detail: "Clean-close invariant not satisfied", custody: life.into_owner(ExitReason::LoopFailed),
            },
        },
        End::Owner(reason, detail) => RunExit::OwnerRequired { detail, custody: shell.life.into_owner(reason) },
    }
}

impl<P: DesktopPort> Shell<P> {
    fn pump(&mut self, hwnd: HWND) -> End where P: crate::bridge_port::NavigationReplies {
        navigation::attach(hwnd, self.life.transport());
        loop {
            let mut msg = MSG::default();
            let status = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
            if status < 0 { return End::Owner(ExitReason::LoopFailed, "GetMessageW failed"); }
            if CB.with(|cb| cb.destroyed.get()) {
                return End::Owner(ExitReason::WindowDestroyed, "Unexpected window destruction");
            }
            if status == 0 { return End::Owner(ExitReason::LoopFailed, "Unexpected quit message"); }
            // Wake hint only: never run input dispatch, control/pen bookkeeping, maintenance
            // or receipt retirement on this message. Only a queued navigation result can act.
            if msg.message == WM_NULL {
                if msg.hwnd == hwnd && self.navigation.target.is_some() && self.navigation.request.is_some()
                    && self.life.transport().poll_navigation() && !navigation::motion_queued(hwnd)
                { self.drive_navigation(hwnd); }
                continue;
            }
            // TLS-only provisional veto state must precede every post-retrieval native query.
            self.arm_pen_down(hwnd, &msg);
            // A disabled owner can still receive posted input, including a
            // second Close. Suppress it before any dispatch or shortcut handling.
            if msg.hwnd == hwnd && matches!(msg.message, WM_CLOSE | WM_SYSCOMMAND | WM_SYSKEYDOWN
                | WM_KEYDOWN | WM_CHAR | WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP
                | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_MOUSEMOVE | WM_MOUSEWHEEL | WM_MOUSEHWHEEL)
                && CB.with(|cb| cb.text_prompt.get().is_some_and(|p| p.blocks(msg.time, unsafe { GetTickCount64() })))
            {
                CB.with(|cb| cb.pen_down.set(None));
                continue;
            }
            if msg.hwnd == hwnd && matches!(msg.message, WM_POINTERDOWN | WM_LBUTTONDOWN | WM_RBUTTONDOWN
                | WM_KEYDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL) {
                self.browser.next_action();
            }
            let loss_escape = msg.hwnd == hwnd && msg.message == WM_KEYDOWN
                && msg.wParam.0 == usize::from(VK_ESCAPE.0) && self.life.loss_needs_ack();
            let occupied_escape = loss_escape && self.navigation.blocks_loss_key();
            if occupied_escape { self.loss_title.invalidate(); }
            let mut retrieved_route = None;
            let loss_key = if loss_escape && !occupied_escape {
                let title = self.loss_title;
                let queued = msg.time;
                let repeat = (msg.lParam.0 as usize) & (1usize << 30) != 0;
                let now = unsafe { GetTickCount64() };
                let focused = self.loss_title_focused(hwnd) && Self::caption_current();
                let blocked = CB.with(|cb| cb.modal_gate.get().blocks(queued, now));
                if !focused || blocked { self.loss_title.invalidate(); }
                retrieved_route = self.browser.loss_route(&mut self.life);
                if retrieved_route.is_some() {
                    self.life.loss_key_before(title, queued, now, repeat, focused, blocked)
                } else { None }
            } else { None };
            // Do not let a reentrant paint first show new guide pixels after a retrieved Down.
            if msg.hwnd == hwnd && matches!(msg.message, WM_POINTERDOWN | WM_LBUTTONDOWN) {
                CB.with(|cb| cb.guides.defer());
                // Mark the raw occurrence before preflight can withdraw the projection.
                // The normal single-use copy veto still distinguishes canvas from controls.
                if navigation::preview_visible() {
                    if msg.message == WM_POINTERDOWN { self.copy_downs.pointer = Some(demo_input::pen_message(&msg)); }
                    else { self.copy_downs.mouse = Some(msg.time); }
                }
            }
            self.touch_control_id = None;
            // Capture message-local promotion metadata before other user32 operations.
            let promoted = matches!(msg.message, WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_MOUSEMOVE | WM_MOUSEWHEEL | WM_MOUSEHWHEEL)
                && demo_input::promoted_mouse();
            if msg.hwnd == hwnd && (matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN | WM_CHAR)
                || !promoted && matches!(msg.message, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
                    | WM_XBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL)) {
                if self.navigation.gliding() { self.stop_navigation(); }
                self.cancel_page_glide();
            }
            let loss_state = |shell: &Self| (shell.life.lost_strokes(), shell.life.loss_id(),
                shell.life.settled_loss(), shell.life.loss_needs_ack().then(|| shell.browser.ok_run()),
                shell.life.loss_needs_ack() && (shell.life.loss_save_failed()
                    || matches!(shell.browser.status, Status::Uncertain)
                    || matches!(shell.browser.query_status, Status::Uncertain)),
                // LossId normally includes closing, but generation exhaustion leaves no id.
                shell.life.loss_needs_ack() && shell.life.close() != Close::Open);
            let lost = loss_state(self);
            let probe = self.probe_presentation(hwnd);
            if !probe.damaged && probe.front.is_some() {
                CB.with(|cb| {
                    if cb.chrome_painted.get() == probe.front {
                        if let Some(scene) = cb.chrome.borrow().as_ref() {
                            self.browser.note_band_drawn(scene);
                            if self.browser.receipt.is_some() {
                                self.browser.note_pdf_drawn(scene);
                                self.pdf.observed(&self.browser);
                            }
                        }
                    }
                });
            }
            let signal = self.text_signals();
            let tail = msg.hwnd == hwnd && match self.life.bound() {
                Some(Device::Pen { id, .. }) => matches!(msg.message, WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERLEAVE)
                    && demo_input::pointer_id(msg.wParam) == id,
                Some(Device::Mouse) => !promoted && matches!(msg.message, WM_MOUSEMOVE | WM_LBUTTONUP),
                None => false,
            };
            let before = Before { close: signal.close, lost: signal.general_loss(), presented: None };
            if self.life.pump_before_tail(before, signal.capture_lost, tail) {
                // The next input fold (or final probe, even on early return) must consume it.
                CB.with(|cb| cb.capture_lost.set(true));
            }
            // A retrieved Down can be older than a newly available paint receipt.
            if let Some(time) = CB.with(|cb| cb.paint_fence.take()) { self.life.retire_unrouted(time); }
            if let Some(time) = CB.with(|cb| cb.chrome_painted.take_editor_floor()) { self.life.retire_unrouted(time); }
            self.publish_pen_binding();
            self.geometry_signal(hwnd, &signal);
            self.withdraw_damaged_controls(hwnd, probe);
            retire_receipt(self.life.presentation_before(probe));
            let mut enter = None;
            let mut terminal = false;
            // Use the ordinary wake/dispatch clock. No laser timer or worker.
            if self.life.laser.visible() || self.life.laser.selected && matches!(msg.message, WM_POINTERDOWN | WM_LBUTTONDOWN) {
                self.life.laser.advance_desktop(unsafe { GetTickCount64() });
            }
            let selected = self.life.selection.is_some();
            let handled = occupied_escape || msg.hwnd == hwnd
                && self.input(hwnd, &msg, promoted, probe, &mut enter, &mut terminal);
            // Remove stale grips and the menu once. Subsequent laser packets
            // use just the normal optical layer, including across this repaint.
            self.dirty |= selected && self.life.pointing() && self.life.selection.is_none();
            CB.with(|cb| cb.pen_down.set(None)); // Never carry a raw candidate into dispatch/recheck.
            // Publish a newly admitted pen before dispatch or GetUpdateRect can deliver a sent
            // capture change or Up. Publication is TLS only; it cannot reenter user32.
            self.publish_pen_binding();
            if !handled {
                let _ = unsafe { TranslateMessage(&msg) };
                let _ = unsafe { DispatchMessageW(&msg) };
            }
            if self.copy_downs != CopyDowns::default() && !CB.with(|cb| cb.destroyed.get()) {
                self.copy_downs.retain(navigation::pending_downs(hwnd));
            }
            let final_probe = if (self.life.presentation_needs_recheck() || self.life.control_needs_recheck()) && !CB.with(|cb| cb.destroyed.get()) {
                self.probe_presentation(hwnd)
            } else { PaintProbe::default() };
            // Collect signals *after* the native probe, which may dispatch sent notifications.
            let signal = self.text_signals();
            self.life.during_dispatch_with_capture(signal.close, signal.general_loss(), signal.capture_lost);
            self.publish_pen_binding();
            self.geometry_signal(hwnd, &signal);
            self.withdraw_damaged_controls(hwnd, final_probe);
            retire_receipt(self.life.presentation_after(final_probe));
            let choice = self.life.finish_control((!final_probe.damaged).then_some(final_probe.front).flatten()
                .filter(|tag| CB.with(|cb| cb.chrome_painted.get() == Some(*tag))));
            let ok_event = choice.is_some_and(|h| h.ok.is_some() || h.lost != 0);
            // Keep a pen OK bound in TLS through the final native queries.
            if !ok_event { self.publish_pen_binding(); }
            let choice = choice.filter(|_| !CB.with(|cb| cb.destroyed.get()))
                .filter(|_| !terminal && loss_key.is_none() && (!ok_event || enter.is_none()
                    && matches!(msg.message, WM_POINTERUP | WM_LBUTTONUP)))
                .filter(|&hit| enter.is_none_or(|mark| mark.rechecked(self.find_enter(hwnd, final_probe, None), hit, None)))
                .and_then(|hit| self.stage_choice(hwnd, hit, msg.time));
            if ok_event { self.publish_pen_binding(); }
            if let Some(key) = loss_key {
                if ok_event || !terminal || choice.is_some() || enter.is_some() || CB.with(|cb| cb.destroyed.get()) {
                    self.loss_title.invalidate();
                } else {
                    // The last focus query can dispatch sent events. Its TLS vetoes must
                    // survive until the next pump, not be drained to permit this key.
                    let focused = self.loss_title_focused(hwnd);
                    let now = unsafe { GetTickCount64() };
                    let blocked = CB.with(|cb| cb.modal_gate.get().blocks(msg.time, now))
                        || !Self::caption_current() || self.navigation.blocks_loss_key();
                    let blocked = blocked || !self.browser.prepare_loss_key(&mut self.life, retrieved_route);
                    self.life.finish_loss_key(&mut self.loss_title, key, now, focused, blocked);
                }
            }
            if CB.with(|cb| cb.destroyed.get()) {
                // No new offer on this path. Transfer even a just-disposed complete lift with the port.
                self.life.end_dispatch(false, false);
                return End::Owner(ExitReason::WindowDestroyed, "Unexpected window destruction during dispatch");
            }
            let maintenance = self.last_drive.is_none_or(|t| t.elapsed() >= DRIVE_EVERY);
            self.life.pump_after(After { close: false, lost: false, maintenance });
            if self.browser.finish_pen_redraw(&self.life) {
                self.redraw_chrome(hwnd);
            } else if self.browser.pen_redraw {
                // Full: withdraw the native input front now, but keep the one
                // staged offer's proof until maintenance retries it. A genuine
                // resize or presentation loss still follows geometry_signal.
                self.stop_navigation();
                self.withdraw();
            }
            self.update_menu_press(hwnd);
            self.life.finish_shape();
            self.life.finish_eraser();
            let prior = self.life.viewport();
            self.life.finish_lasso(self.pt_per_dip());
            if CB.with(|cb| cb.font_changed.get()) && self.life.idle_for_library()
                && !self.heading.active() && !self.life.has_local_overlay() && !self.text.has_drag() {
                CB.with(|cb| cb.font_changed.set(false));
                self.text.font_environment_changed();
                self.life.resize_or_presentation_lost();
                self.dirty = true;
            }
            let text_now = if self.text.enabled() { unsafe { GetTickCount64() } } else { 0 };
            self.dirty |= self.text.drive_at(&mut self.life, self.geometry, text_now);
            if self.text.take_close() { CB.with(|cb| cb.close.set(true)); }
            if self.browser.finish_room(&mut self.life) { self.dirty = true; }
            if self.life.viewport() != prior {
                if let Some(generation) = self.life.desired() { CB.with(|cb| cb.paint_fence.arm(generation)); }
                self.dirty = true;
            }
            if self.life.take_clipboard_success() {
                self.text.forget_clip();
                if self.browser.status.text() == crate::demo_lifecycle::NOTHING_TO_PASTE {
                    self.browser.status = Status::default();
                    self.dirty = true;
                }
            }
            let drop_anchor = choice.as_ref().and_then(|(_, action, _)| self.row_hold.drop_anchor(&self.browser, action));
            // The existing timer also reaches this point with a stationary pointer.
            if self.row_hold.active() {
                let update = CB.with(|cb| self.row_hold.tick(&mut self.browser, cb.chrome.borrow().as_ref(),
                    self.life.bound_to_control(), |id| self.navigation.knows(id), unsafe { GetTickCount64() } as u32));
                // On an accepted drop, choose() will refresh from the owner.
                // Do not synchronously paint the old order between Up and
                // submission. Keep a normal refresh due even on refusal.
                let dropping = matches!(&choice, Some((_, Act::Page(LibraryAction::Move { .. }
                    | LibraryAction::DropPage { .. }), _)));
                if update && (dropping || !self.repair_rows(hwnd)) {
                    self.row_hold.cancel();
                    self.dirty = true;
                }
            }
            if let Some((hit, action, controls_only)) = choice {
                // Maintenance can retire the front or change owner readiness.
                if enter.is_none_or(|mark| mark.rechecked(self.find_enter(hwnd, final_probe, None), hit, Some(&action))) {
                    if !controls_only {
                        CB.with(|cb| {
                            if let Some(scene) = cb.chrome.borrow().as_ref() {
                                cb.pictures.borrow_mut().tray().tap(scene, &action, cb.animations.get(), Instant::now());
                            }
                        });
                    }
                    self.choose(hwnd, hit, action, controls_only);
                    if self.browser.action_pending && drop_anchor.is_some() { self.browser.page_anchor = drop_anchor; }
                }
            }
            self.drive_editors(hwnd);
            // The final control proof preceded pump_after. Resolve against the owner
            // *after* that pump, and again on each turn while a single intent waits.
            if CB.with(|cb| cb.cancel_dialog.take()) {
                self.import = None;
                self.pdf.cancel_dialog();
            }
            self.poll_picture(hwnd);
            // The existing WAKE_ID timer enters this path even without user
            // input. Never depend on WM_NULL (reserved for navigation).
            self.poll_save_as(hwnd);
            let previous_mode = self.pdf.mode;
            match self.pdf.advance(&mut self.life, &mut self.browser, self.geometry, crate::pdf_export::Destination::save) {
                crate::pdf_export::Change::Controls if previous_mode != self.pdf.mode => {
                    self.browser.cuts_mode_changed(self.pdf.mode);
                    self.dirty = true; // also remove / restore faint A4 ends
                    self.redraw_chrome(hwnd);
                }
                crate::pdf_export::Change::Controls => self.redraw_chrome(hwnd),
                crate::pdf_export::Change::Receipt => self.pdf_repair = true,
                crate::pdf_export::Change::None => {}
            }
            if !self.pdf.picking() && !self.choosing_picture() { self.restore_modal(hwnd); }
            let library_synced = self.sync_library(hwnd);
            // A ready owner frame supplies the pin. Reflow it before authorizing
            // any command or carrying a previous activation's band forward.
            if !self.controls_only() && self.editors.opening != self.life.scope() && self.life.transport().scroll_frame().is_some_and(|f| f.heading().is_some()) {
                self.dirty = true;
            }
            if library_synced && !self.controls_only() && !self.modal_disabled && !self.navigation.active()
                && !self.navigation.holding_control() && self.browser.shelf.backups.is_some()
                && self.text.permits_restore(&self.heading) && self.advance_backup(hwnd, probe)
                // Sending a page changes no controls. Keep the proved Cancel
                // front until the owner replies; never re-authorize an edit.
                && !self.browser.action_pending
            { self.redraw_chrome(hwnd); }
            if maintenance { self.last_drive = Some(Instant::now()); }
            self.release_capture(hwnd, false);
            if library_synced {
                if let Some(point) = self.life.take_paste_point() {
                    if let Some((_, limits)) = self.navigation_canvas() {
                        self.navigation.reveal_paste(limits, self.life.viewport(), point);
                    }
                }
                self.drive_cuts();
                if msg.message == WM_TIMER && msg.wParam.0 == WAKE_ID {
                    self.tick_page_glide(hwnd, probe, Instant::now());
                }
                self.drive_navigation(hwnd);
                self.finish_wheel_and_list(hwnd);
            } else { self.scroll = 0.0; }
            // The loss button changes pixels, not geometry. Never invalidate waiting lifts.
            self.dirty |= lost != loss_state(self) && CB.with(|cb| cb.front.get().is_some());
            // The same idle wake that drives the writer also ages its message. Do
            // not retire the page, the pen's reservation or the loss receipt here.
            if self.life.lost_strokes() == 0 && !self.message_hold() && !self.life.bound_to_control() {
                let text = self.text_warning();
                let mut messages = self.life.messages();
                if self.text.prompt() { messages.hint = Some("Type, or tap where the text should go."); }
                let changed = self.browser.update_messages(unsafe { GetTickCount64() }, false,
                    messages, text, self.pdf.title());
                if changed && (self.navigation.active() || self.navigation.holding_control()
                    || !self.repair_controls(hwnd, true)) { self.dirty = true; }
            }
            self.sync_frame(hwnd);
            if self.browser.overview.open { self.drive_overview(hwnd, maintenance); }
            // Like a bound pen, a held date arrow needs its original receipt
            // through repeat ticks. Publish the changed digits on release.
            let held_step = self.editors.step.is_some() && self.navigation.holding_control();
            let settled = !held_step && !self.browser.pen_redraw && self.navigation.target.is_none() && !navigation::preview_visible();
            if self.dirty && settled && !self.life.bound_to_control() {
                // A missing post-save base can be requested before the next raster slot.
                let due = self.last_frame.is_none_or(|t| t.elapsed() >= FRAME_EVERY)
                    || CB.with(|cb| cb.bitmap.borrow().new_pen_samples(&self.life));
                let size = self.geometry.map(|g| (g.canvas.w as u32, g.canvas.h as u32));
                if crate::bridge_port::pen_frame_due(&mut self.life, size, due) { self.refresh(hwnd); }
            } else if maintenance && !self.dirty && settled {
                self.refresh_late_guides(hwnd);
            }
            // A PDF result must never retire a page or a pen contact. Retry a
            // skipped repair after ordinary damage, writing or navigation settles.
            if self.pdf_repair && settled && !self.navigation.active() && !self.navigation.holding_control() {
                if self.repair_controls(hwnd, true) {
                    self.pdf_repair = false;
                } else if self.life.selection.is_some() && self.life.bound().is_none() {
                    // A selection prevents chrome-only repair. Refresh after the sharp copy.
                    self.dirty = true;
                    self.pdf_repair = false;
                }
            }
            // A steady stream of hover messages can keep the low-priority
            // timer out of the queue. These are wake opportunities, not input.
            if msg.hwnd == hwnd && match msg.message {
                WM_TIMER => msg.wParam.0 == WAKE_ID,
                WM_POINTERUPDATE => demo_input::pointer_flags(msg.wParam) & POINTER_MESSAGE_FLAG_INCONTACT == 0,
                WM_MOUSEMOVE => msg.wParam.0 & MOUSE_LEFT_HELD == 0,
                _ => false,
            } {
                self.tray_tick(hwnd);
            }
            // A refused *view* is not a failed owner. Give the usual save path
            // one fresh chance to obtain a real presented page on each close.
            let failed = self.life.loss_save_failed();
            if self.text.close_needs_frame(self.canvas_refusal.is_some(), failed) {
                self.life.resize_or_presentation_lost();
                self.withdraw_canvas_geometry(hwnd);
                self.dirty = true;
            }
            // A terminal owner can retire all canvas receipts permanently.
            // Only here, after dispatch and with no RefCell borrow, may we ask.
            if !self.modal_disabled && !CB.with(|cb| cb.destroyed.get()) {
                let heading_prompt = failed && self.heading.active() && self.editors.close;
                if heading_prompt || self.text.needs_prompt(failed) {
                    self.text.cancel_drag();
                    self.stop_navigation();
                    if navigation::preview_visible() { self.withdraw(); }
                    self.scroll = 0.;
                    self.row_hold.cancel();
                    self.life.cancel_touch_control();
                    if self.life.bound().is_some() { self.life.cancel_without_ack(); }
                    self.release_capture(hwnd, true);
                }
                let confirm = || {
                    if CB.with(|cb| cb.destroyed.get()) || unsafe { GetCapture() } == hwnd { return false; }
                    let mut prompt = CB.with(|cb| cb.text_prompt.get().unwrap_or_default());
                    if !prompt.begin() || CB.with(|cb| cb.destroyed.get()) { return false; }
                    CB.with(|cb| {
                        cb.close.set(false); // coalesce any Close delivered during release
                        cb.text_prompt.set(Some(prompt));
                    });
                    let (question, title) = if heading_prompt {
                        (w!("Discard the local title or date draft?\n\nSaving could not be confirmed. This does not undo changes already sent. Choose No to keep the draft here. After discarding, press Ctrl+Shift+Q for a nonclean handoff."),
                         w!("Davaat — Heading save unconfirmed"))
                    } else {
                        (w!("Discard the unsaved text draft?\n\nDavaat cannot retry here. This does not undo any changes already sent for saving. Choose No to keep the draft in this window."),
                         w!("Davaat — Text save unconfirmed"))
                    };
                    let answer = unsafe { MessageBoxW(Some(hwnd), question, title, MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2) };
                    let tick = unsafe { GetTickCount64() };
                    CB.with(|cb| {
                        let discard = prompt.finish(tick, answer == IDYES, cb.destroyed.get());
                        cb.text_prompt.set(Some(prompt));
                        discard
                    })
                };
                if heading_prompt {
                    self.editors.finish = None;
                    if self.heading.confirm_unavailable(failed, &mut self.editors.close, confirm) {
                        // Drop only private UI state. Keep the port, tickets and
                        // uncertainty; never queue a handoff behind a dialog.
                        self.editors.saving = None;
                        self.editors.origin = None;
                    }
                    self.dirty = true;
                } else {
                    self.dirty |= self.text.confirm_unavailable(failed, confirm);
                }
                if CB.with(|cb| cb.destroyed.get()) {
                    return End::Owner(ExitReason::WindowDestroyed, "Unexpected window destruction");
                }
            }
            // Close is evaluated only AFTER disposing of the retrieved event and observing losses.
            match self.life.close() {
                Close::Clean => {
                    if let Some(scope) = self.life.scope() {
                        let start = self.life.transport().library_version().map(|v| v.start).unwrap_or_default();
                        let view = self.study_place.map(|(_, _, saved)| saved).unwrap_or_else(||
                            self.navigation.place_after_edit(self.life.viewport(), self.page_dpi.page_scale(), start, self.life.has_writing()));
                        let view = if start.infinite() { view } else {
                            Viewport::with_offset(view.scale(),view.scroll_x_pt().max(0.),view.scroll_y_pt().max(0.)).unwrap_or(view)
                        };
                        self.life.transport().remember_on_close(scope, view);
                    }
                    if unsafe { DestroyWindow(hwnd) }.is_ok() { return End::Clean; }
                    return End::Owner(ExitReason::LoopFailed, "DestroyWindow failed after clean decision");
                }
                Close::OwnerHandoff => return End::Owner(ExitReason::RequestedHandoff, "Owner custody requested; not a clean close"),
                _ => {}
            }
            self.refresh_laser(hwnd);
            self.status(hwnd);
        }
    }

    fn advance_backup(&mut self, hwnd: HWND, probe: PaintProbe) -> bool {
        let focused = unsafe { GetFocus() } == hwnd;
        CB.with(|cb| {
            // Revalidate the accepted front after dispatch and library sync.
            // A missing receipt cannot send a page. Still drain backup reads.
            let interrupted = !focused || cb.destroyed.get() || cb.close.get() || cb.lost()
                || cb.focus_lost.get() || cb.rebuild.get() || cb.paint_failed.get();
            if interrupted { self.browser.pause_backup(); }
            let scene = cb.chrome.borrow();
            let front = cb.front.get().filter(|f| !interrupted && f.authoritative && !f.controls_only
                && cb.chrome_painted.permits(probe, f.tag, self.life.shown()));
            let accepted = front.and(scene.as_ref()).map(|s| (s, &cb.chrome_painted));
            self.browser.advance_backup(&mut self.life, accepted, Instant::now())
        })
    }

    fn sync_library(&mut self, hwnd: HWND) -> bool {
        // Never retire an active or waiting ink run for a list refresh.
        if interaction::busy(&mut self.life) || self.dragging_cut() { return true; }
        let next = self.life.transport().scope();
        let Some(version) = self.life.transport().library_version().cloned() else { return false };
        let changed_scope = next != self.life.scope();
        if changed_scope {
            self.cancel_cut();
            self.pen_view = None;
            self.text.end_insertion();
            self.text.panel.close();
            self.cancel_after_edit();
            if let Some((_, _, saved)) = self.study_place.take() { self.navigation.restore = Some(saved); }
            if !self.wait_for_scene(hwnd) { return false; }
            self.stop_navigation();
            self.editors.hold = None;
            self.editors.finger = None;
            self.editors.step = None;
            self.editors.title_at_top = None;
            CB.with(|cb| cb.bitmap.borrow_mut().clear_heading());
            self.scroll = 0.0; // A wheel from the preceding page cannot cross activation.
            let previous = (self.life.scope(), self.life.viewport());
            // A duplicate has identical content bounds. Its first frame has not arrived
            // yet, so restoring from a zero-origin viewport would clamp away overhangs.
            let duplicate = previous.0.filter(|_| self.browser.duplicating && version.start == self.navigation.start);
            let viewport = if duplicate.is_some() { previous.1 }
                else { Viewport::new(self.normal_scale, 0.0).expect("valid DPI scale") };
            let was_recovery = previous.0.is_none();
            let Some(scope) = next.filter(|&scope| self.life.change_scope(scope, viewport)) else {
                self.browser.status = Status::Warning("Page not ready. Please wait.");
                self.hide(hwnd);
                return false;
            };
            if let Some(source) = duplicate {
                self.navigation.duplicated(source, previous.1, self.page_dpi.page_scale());
            } else {
                self.navigation.switched(previous.0, previous.1, self.page_dpi.page_scale(), scope, version.start);
            }
            if let Some(geometry) = self.geometry { self.page_dpi = geometry.metrics; }
            self.canvas_refusal = None;
            if was_recovery {
                self.browser = Browser::default();
                self.geometry = None; // Fit the first writable page after controls-only recovery.
            }
        }
        self.dirty |= self.navigation.start != version.start;
        if changed_scope || version.revision != self.browser.revision {
            if next.is_some() && !self.life.set_pen(version.palette.active_pen().clone()) { self.hide(hwnd); return false; }
            self.browser.follow(version, changed_scope);
            if changed_scope && self.browser.new_page_pending {
                self.browser.reset_new_page_tools(&mut self.life);
            }
            self.redraw_chrome(hwnd);
        }
        // Painting a newly arrived list must not interrupt a bound gesture or
        // withdraw a waiting lift. The port retains the reply until it is safe.
        // An arriving read cannot withdraw a proved touch Down before its
        // matching Up. Mouse and pen already hold Life's control binding.
        if !self.browser.action_pending && (self.editors.hold.is_some() || self.navigation.holding_export() || self.navigation.active() || self.navigation.target.is_some()
            || navigation::preview_visible()) { return true; }
        if let Some(reply) = self.life.transport().take_library_reply() {
            if self.browser.querying_search {
                self.browser.receive_find(reply);
                self.redraw_chrome(hwnd);
                return true;
            }
            if std::mem::take(&mut self.browser.querying_lists) {
                match self.browser.lists.receive(reply) {
                    Ok(false) if !self.browser.pdf_visible() => return true,
                    Ok(false) => {} // A retired final read can also lift the PDF interlock.
                    Ok(true) => {
                        self.browser.measured = None;
                        if let Some(g) = self.geometry { self.browser.resume_page_scroll(g); }
                        self.browser.query_status = Status::default(); // Current rows, not a retired reply.
                    }
                    Err(LibraryResult::Snapshot(Err(error))) => self.browser.query_status = Status::library_error(&error),
                    Err(LibraryResult::Uncertain) => self.browser.query_status = Status::Uncertain,
                    Err(_) => self.browser.query_status = Status::Warning("List unavailable. Try again."),
                }
                self.redraw_chrome(hwnd);
                return true;
            }
            if self.editors.export.is_some() {
                // The normal list path still retires this ticket. Uncertainty
                // stays frozen; never resubmit a possibly committed setting.
                match &reply.result {
                    LibraryResult::Action(Ok(_)) => {},
                    LibraryResult::Uncertain => {},
                    _ => self.editor_refused(),
                }
                self.dirty = true;
            }
            self.browser.action_pending = false;
            let query = self.browser.query_for(self.controls_only());
            match self.browser.list.receive(query, self.browser.revision, reply) {
                ListReply::Refreshed => self.browser.query_status = Status::default(), // Never clear the action result.
                ListReply::Retired => {} // Drain only: it was requested for an older scene.
                ListReply::Failed(error) => self.browser.query_status = Status::library_error(&error),
                ListReply::Stale => self.browser.query_status = Status::Warning("List unavailable. Try again."),
                ListReply::Action(result) => {
                    let new_page = self.browser.new_page_pending;
                    self.browser.duplicating = false;
                    self.browser.finish_form_action(&result);
                    self.browser.finish_backup(&result, self.geometry.is_some_and(|g| g.band.w >= g.metrics.px(1000)));
                    let text = action_status(&result, new_page);
                    self.browser.status = match &result {
                        LibraryResult::Uncertain => Status::Uncertain,
                        LibraryResult::Action(Err(error)) => Status::library_error(error),
                        LibraryResult::Snapshot(_) => Status::Brief { title: text, panel: "List changed. Check again." },
                        LibraryResult::Action(Ok(receipt)) if !new_page || receipt.created == receipt.page => Status::Info(text),
                        _ => Status::Warning(text),
                    };
                }
            }
            self.redraw_chrome(hwnd);
        }
        true
    }

    // Spend only idle time on the slide. A posted invalidation left in the
    // queue could veto the next pen Down; finish each tiny repair here,
    // using the ordinary paint path and never changing a command or tag.
    fn tray_tick(&self, hwnd: HWND) {
        if self.life.bound().is_some() || self.editors.hold.is_some() || self.dragging_cut() || !self.text.can_navigate() || self.navigation.active()
            || self.navigation.holding_control() || self.modal_disabled { return; }
        CB.with(|cb| {
            if !cb.animation_settings.get() && !cb.pictures.borrow_mut().tray().due(Instant::now()) { return; }
            if navigation::down_queued(hwnd) || navigation::interrupted() { return; }
            if cb.animation_settings.take() {
                let enabled = crate::system_prefs::animations_on();
                cb.animations.set(enabled);
                if !enabled { cb.pictures.borrow_mut().tray().finish(); }
            }
            if self.dirty || cb.motion.get().is_some() || cb.paint_failed.get() || cb.painting.get()
                || cb.front.get().is_none_or(|f| f.controls_only || f.preview || !f.authoritative || cb.chrome_painted.get() != Some(f.tag))
                || unsafe { GetUpdateRect(hwnd, None, false) }.as_bool() { return; }
            let start = Instant::now();
            let regions = cb.pictures.borrow_mut().tray().tick(start);
            if regions.is_empty() { return; }
            for area in regions {
                if !invalidate_frame(hwnd, Some(area))
                    || !unsafe { windows::Win32::Graphics::Gdi::UpdateWindow(hwnd) }.as_bool()
                    || cb.paint_failed.get() || cb.destroyed.get() || cb.rebuild.get() { break; }
            }
            cb.pictures.borrow_mut().tray().after_frame(start.elapsed());
        });
    }

    fn redraw_chrome(&mut self, hwnd: HWND) {
        self.browser.sync_laser(&self.life);
        if self.browser.pen_redraw { return; }
        self.stop_navigation();
        // Opening, moving and closing the popup changes paper pixels too.
        // A normal key edit below can repair just the field on the same page.
        let popup = self.browser.editing_tab() || CB.with(|cb| cb.chrome.borrow().as_ref().is_some_and(|s| s.cells_over(s.geometry.canvas).next().is_some()));
        if !popup && self.repair_controls(hwnd, false) { return; }
        // Retiring a paint receipt is not a geometry loss. The actual
        // geometry comparison in refresh owns any required resize.
        self.life.retire_frame();
        self.withdraw_content(hwnd);
        self.dirty = true;
    }

    fn restore_modal(&mut self, hwnd: HWND) {
        if std::mem::take(&mut self.modal_disabled) && !CB.with(|cb| cb.destroyed.get()) {
            let _ = unsafe { EnableWindow(hwnd, true) }; // never SetFocus/SetForegroundWindow
        }
    }

    fn picker_layout(&self) -> Option<crate::pdf_export::PickerLayout> {
        CB.with(|cb| {
            // Do not drain signals: geometry_signal must still handle them.
            if cb.destroyed.get() || cb.close.get() || cb.cancel_dialog.get() { return None; }
            let scene = cb.chrome.try_borrow().ok()?;
            crate::pdf_export::PickerLayout::checked(
                self.geometry, scene.as_ref(), self.controls_only(),
                cb.front.get().is_some_and(|f| f.controls_only), cb.rebuild.get(), cb.paint_failed.get(),
            )
        })
    }

    fn poll_save_as(&mut self, hwnd: HWND) {
        use crate::pdf_export::modal::Event;
        match self.pdf.modal_event() {
            Some(Event::Ready) => {
                let focused = unsafe { GetFocus() } == hwnd && !self.navigation.active()
                    && !self.navigation.holding_control() && !CB.with(|cb| cb.lost() || cb.focus_lost.get());
                // GetFocus may deliver sent messages. Sample the live layout afterwards.
                let layout = self.picker_layout();
                if !self.pdf.ready_to_show(&mut self.life, &self.browser, layout, focused) {
                    self.pdf.reject_setup(&mut self.browser,true);
                    self.pdf_repair=true;
                    return;
                }
                self.stop_navigation();
                self.modal_disabled = true;
                let _ = unsafe { EnableWindow(hwnd,false) };
                // Disabling can itself dispatch resize or paint failure. Expected
                // focus/cancel-mode loss here is not a layout change.
                if !CB.with(|cb| cb.modal_gate.get().disabled()) || self.picker_layout() != layout
                    || !self.pdf.resume_dialog()
                {
                    self.restore_modal(hwnd);
                    self.pdf.reject_setup(&mut self.browser,false);
                    self.pdf_repair=true;
                }
            }
            Some(Event::Returned) => {
                self.restore_modal(hwnd);
                self.pdf_repair |= self.pdf.restored(&mut self.browser);
                self.pdf.resume_dialog(); // only now may GetResult and folder work begin
            }
            Some(Event::Disconnected) => self.restore_modal(hwnd),
            None => {}
        }
    }

    fn find_enter(&mut self, hwnd: HWND, probe: PaintProbe, when: Option<u32>) -> Option<FindEnter> {
        if self.controls_only() || probe.receipt.is_some() { return None; }
        let focused = unsafe { GetFocus() } == hwnd;
        CB.with(|cb| {
            let interrupted = cb.destroyed.get() || cb.close.get() || cb.lost() || cb.focus_lost.get()
                || cb.rebuild.get() || cb.paint_failed.get() || cb.painted.get().is_some();
            if !self.browser.find_ready(&mut self.life, focused, interrupted) { return None; }
            let frame = cb.front.get()?;
            if !frame.authoritative || frame.preview || frame.controls_only || cb.motion.get().is_some()
                || !cb.chrome_painted.permits(probe, frame.tag, self.life.shown()) { return None; }
            let chrome = cb.chrome.try_borrow().ok()?;
            let scene = chrome.as_ref()?;
            let mark = self.browser.marked_result(scene, frame.tag, self.life.transport().library_version()?)?;
            cb.chrome_painted.command_index(scene, mark.hit.index, when, || unsafe { GetTickCount64() })?;
            Some(mark)
        })
    }

    fn commit_ok(&mut self, hwnd: HWND, hit: PaintHit, queued: u32) {
        // No chrome borrow across a query. Fold sent loss/close after the final probe.
        let focused = self.loss_title_focused(hwnd);
        let probe = self.probe_presentation(hwnd);
        let signal = self.fold_sent_signals(hwnd);
        let now = unsafe { GetTickCount64() };
        if !focused || signal.lost() || signal.close || signal.focus_lost
            || signal.touch_losses.iter().any(|&v| v != 0) || !self.loss_signals_clear()
            || self.navigation.blocks_loss_key() || !self.browser.live_ok_version(&mut self.life)
        { return; }
        let controls = self.controls_only();
        let consumed = CB.with(|cb| {
            if cb.modal_gate.get().blocks(queued, now) || cb.motion.get().is_some()
                || !cb.front.get().is_some_and(|f| f.authoritative && !f.preview
                    && f.tag == hit.tag && f.controls_only == controls)
                || controls && (self.browser.list.proof().is_none() || probe.receipt.is_some())
            { return false; }
            let Ok(scene) = cb.chrome.try_borrow() else { return false };
            let Some(scene) = scene.as_ref() else { return false };
            self.browser.finish_ok(&mut self.life, scene, &cb.chrome_painted, probe, hit, queued, now)
        });
        if consumed { self.loss_title.invalidate(); }
    }

    fn stage_choice(&mut self, hwnd: HWND, hit: PaintHit, queued: u32) -> Option<(PaintHit, Act, bool)> {
        if hit.ok.is_some() || hit.lost != 0 {
            self.commit_ok(hwnd, hit, queued);
            return None;
        }
        let (action, controls_only) = CB.with(|cb| {
            let frame = cb.front.get().filter(|f| f.tag == hit.tag && f.authoritative)?;
            let chrome = cb.chrome.try_borrow().ok()?;
            let scene = chrome.as_ref()?;
            let action = if let Some(held) = self.row_hold.finish(&self.browser, scene, hit) {
                if frame.controls_only || !self.browser.can_change(&mut self.life) { return None; }
                held?
            } else {
                let wait = !frame.controls_only && (self.heading.active() || self.text.unsaved())
                    && self.editors.export.is_none() && !self.text.panel.is_open();
                let erasing = self.life.eraser.selected;
                let accepted = self.browser.stage_tap(scene, hit, &mut self.life, &mut self.editors.after_save,
                    wait.then(|| unsafe { GetTickCount64() }))?;
                self.dirty |= erasing != self.life.eraser.selected;
                accepted
            };
            Some((action, frame.controls_only))
        })?;
        if matches!(action, Act::Acknowledge(_)) { return None; }
        if self.editors.export.is_some() {
            self.editor_notice(if action == Act::TextBox { TEXT_FAILURE } else { "One moment…" });
            return None;
        }
        if self.text.panel.is_open() && !matches!(action, Act::Format(_)) {
            self.dirty |= self.text.panel.close();
            return None;
        }
        let show_tools = action == Act::TogglePanel && self.browser.strip
            && self.geometry.is_some_and(|g| g.band.w < g.metrics.px(496));
        if show_tools || matches!(action, Act::Format(_) | Act::Toolbar(_) | Act::Utilities | Act::PanelPage(_)) {
            return Some((hit, action, controls_only));
        }
        if let Act::History(h @ (History::Undo | History::Redo)) = action {
            if self.heading.title_look().is_some() {
                self.heading.key(if h == History::Undo { 90 } else { 89 }, true, false, 0);
                self.dirty = true;
                return None;
            }
            if self.insertion_history(h == History::Redo) { return None; }
        }
        self.text.end_insertion();
        if self.heading.active() && !matches!(action, Act::Heading(_) | Act::TextBox) {
            self.defer_page_action(hit.index, &action);
            if self.editors.saving.is_some() { return None; }
            self.editors.finish = Some(false);
            self.dirty = true;
            return None;
        }
        if action != Act::TextBox && self.editors.empty.take().is_some() { self.editor_notice(TEXT_FAILURE); }
        if self.text.enabled() && !matches!(action, Act::Text(_) | Act::TogglePanel | Act::ToggleList) {
            self.text.finish();
            self.dirty = true;
            if self.text.unsaved() { self.defer_page_action(hit.index, &action); return None; }
            if action == Act::TextBox { return None; }
        }
        if matches!(action, Act::History(_) | Act::PasteInk)
            && !self.allow_pen_action(hwnd, &action, controls_only) { return None; }
        // Use the accepted command once, never a second hit-test after closing.
        if let Act::History(direction) = action {
            self.cancel_cut();
            if !controls_only && self.life.history(direction) {
                self.browser.paper_submitted(direction);
            }
            return None;
        }
        if let Act::PasteInk = action {
            if !controls_only { self.paste(hwnd); }
            return None;
        }
        Some((hit, action, controls_only))
    }

    fn allow_pen_action(&mut self, hwnd: HWND, action: &Act, controls_only: bool) -> bool {
        if !self.browser.pen_open() { return true; }
        if controls_only { return false; }
        let Some(g) = self.geometry else { return false };
        let Some(version) = self.life.transport().library_version() else { return false };
        if version.revision != self.browser.revision { return false; }
        if self.browser.outside_pen(action, &version.palette, g) { return true; }
        self.redraw_chrome(hwnd);
        false
    }

    fn study(&mut self, hwnd: HWND, command: crate::demo_ui::study::Command) {
        use crate::demo_ui::study::Command;
        if !self.browser.can_change(&mut self.life) || self.life.selection.is_some() { return; }
        let paper = self.life.transport().paper();
        if !self.browser.change_study(command, paper, self.pdf.idle_for_study()) { return; }
        match command {
            Command::Start => self.study_place = self.geometry.map(|g| {
                let view = self.life.viewport();
                (g, view, self.navigation.place(view, self.page_dpi.page_scale(), paper.start))
            }),
            Command::Done => if let Some((g, view, saved)) = self.study_place.take() {
                self.pen_view = Some((g, view));
                self.navigation.restore = Some(saved);
            },
            _ => {}
        }
        self.life.laser.clear();
        // A chrome-only repair cannot replace covered content. Require the
        // same new full receipt even on a line reveal or a same-size exit.
        self.stop_navigation();
        self.scroll = 0.;
        self.life.retire_frame();
        if let Some(generation) = self.life.desired() { CB.with(|cb| cb.paint_fence.arm(generation)); }
        // The old display is safe only when this tap opens more paper.
        // Never hold a revealed answer across re-cover or a side switch.
        if matches!(command, Command::Toggle(line) if self.browser.study.as_ref().is_some_and(|s| s.open(line))) {
            self.withdraw();
        } else { self.hide(hwnd); }
        self.dirty = true;
    }

    fn remember_typography(&mut self) {
        let saved = self.text.preferences(&self.heading.last_look);
        self.life.transport().remember_typography_on_close(saved);
    }

    fn insertion_history(&mut self, redo: bool) -> bool {
        if self.heading.active() || self.browser.form.is_some() || self.life.selection.is_some() { return false; }
        if !self.text.insertion_history(redo, self.life.transport().paper().paper) { return false; }
        self.remember_typography();
        self.dirty = true;
        true
    }

    fn format_effect(&mut self, effect: Effect) {
        match effect {
            Effect::None => return,
            Effect::Keyboard => self.editors.wake_pane = true,
            Effect::Redraw => (),
            Effect::Apply(choice) => {
                let paper = self.life.transport().paper().paper;
                if self.text.choose_style(&mut self.heading, choice, paper) { self.remember_typography(); }
                else { self.editor_notice("Could not apply formatting."); }
            }
        }
        self.dirty = true;
    }

    fn defer_page_action(&mut self, index: usize, action: &Act) {
        if action.draw_tool() { return; } // Already handled at tap admission.
        let now = unsafe { GetTickCount64() };
        self.editors.after_save = CB.with(|cb| {
            let scene = cb.chrome.try_borrow().ok()?;
            AfterEdit::capture(&self.browser, &mut self.life, scene.as_ref()?, index, action, now)
        });
    }

    fn cancel_after_edit(&mut self) {
        if let Some(pending) = self.editors.after_save.take() {
            self.dirty |= pending.interrupt(&mut self.browser, &self.life, unsafe { GetTickCount64() }, true);
        }
    }

    // Re-resolve the exact same command on the freshly presented activation.
    // Never carry a chooser row, a file target or an export request through a save.
    fn resume_page_action(&mut self, hwnd: HWND, now: u64) {
        let Some(pending) = &self.editors.after_save else { return };
        if !pending.same_page(self.life.scope()) || self.text.warning() || self.editors.close
            || self.life.close() != Close::Open || self.life.lost_strokes() != 0 || self.life.loss_save_failed()
            || matches!(self.browser.status, Status::Uncertain) {
            self.cancel_after_edit();
            return;
        }
        if pending.expired(now) {
            if let Some(pending) = self.editors.after_save.take() {
                self.dirty |= pending.interrupt(&mut self.browser, &self.life, now, false);
            }
            return;
        }
        if self.heading.active() || self.text.enabled() || self.browser.reading_lists() || self.browser.action_pending
            || self.navigation.active() || self.navigation.holding_control() || self.life.bound().is_some() { return; }
        let probe = self.probe_presentation(hwnd);
        let Some(key) = self.editor_key(probe) else { return };
        let Some(pending) = self.editors.after_save.take() else { return };
        let now = unsafe { GetTickCount64() };
        let hit = CB.with(|cb| {
            let scene = cb.chrome.try_borrow().ok()?;
            pending.resolve(&self.browser, &mut self.life, scene.as_ref()?, key.tag, now)
        });
        if let Some(hit) = hit {
            if let Some((hit, current, false)) = self.stage_choice(hwnd, hit, now as u32) {
                if pending.matches(&current) { self.choose(hwnd, hit, pending.action, false); return; }
            } else if matches!(pending.action, Act::History(_)) { self.life.drive(); }
        }
        self.dirty |= pending.interrupt(&mut self.browser, &self.life, now, false);
    }

    fn choose(&mut self, hwnd: HWND, hit: PaintHit, action: Act, controls_only: bool) {
        if let Act::ResetCuts(all) = action {
            if !controls_only { self.reset_cut(all); }
            return;
        }
        self.cancel_cut();
        if let Act::Study(command) = action {
            if !controls_only && self.life.can_toggle_panel(hit.tag)
                && self.life.transport().library_version().is_some_and(|v| v.revision == self.browser.revision)
            { self.study(hwnd, command); }
            return;
        }
        if self.browser.studying() { return; }
        if hit.export {
            if self.editors.export.is_some() || self.editors.saving.is_some() { self.editor_notice("One moment…"); return; }
            if !controls_only {
                self.life.laser.clear();
                self.release_capture(hwnd, false);
                let old = self.browser.receipt.is_some();
                let mut launch = None;
                let format = action.export_format();
                self.pdf.request(&mut self.life, &mut self.browser, hit, action, |title| {
                    let (mut dialog, send, cancel) = crate::pdf_export::Dialog::new();
                    let setup = dialog.prepare();
                    let library = self.library_path.clone();
                    let excluded = self.export_exclusions;
                    launch = Some(move || save_as::open(setup, title, format, library, excluded, send, cancel));
                    Ok(dialog)
                });
                if let Some(launch) = launch {
                    self.stop_navigation();
                    if old { self.repair_controls(hwnd, true); }
                    launch();
                }
                self.pdf_repair = true;
            }
            return;
        }
        if self.browser.cancel_backup(&action) && !controls_only {
            if self.life.close() == Close::Open && !self.life.save_failed() && self.life.lost_strokes() == 0
                && !interaction::busy(&mut self.life) {
                self.browser.route(action, false, None);
                self.redraw_chrome(hwnd);
            }
            return;
        }
        if action == Act::TextBox {
            if !controls_only && self.allow_pen_action(hwnd, &action, false) {
                self.request_empty(hwnd);
            } else { self.editor_notice("Finish editing first."); }
            return;
        }
        if !self.browser.can_change(&mut self.life) || !self.allow_pen_action(hwnd, &action, controls_only) { return; }
        if let Act::Format(command) = action {
            if !controls_only && !self.editors.close && self.editors.saving.is_none() && self.life.lost_strokes() == 0
                && !self.text.warning() && self.browser.can_open_text() {
                let anchor = CB.with(|cb| cb.chrome.borrow().as_ref().and_then(|s| s.format_anchor(&command)));
                if !self.text.panel.is_open() {
                    self.browser.prepare_text();
                    self.text.begin_formatting();
                }
                let effect = self.text.panel.activate(command, anchor);
                self.format_effect(effect);
            }
            return;
        }
        if let Act::Heading(command) = action {
            if !controls_only {
                let repeated = self.editors.step.take().is_some_and(|(old, _, _, done)| old == hit && done);
                if !repeated { self.heading_command(hwnd, command); }
            }
            return;
        }
        if let Act::Text(command) = action {
            if !controls_only && self.text.enabled() {
                if command == crate::demo_ui::text::Command::Paste { self.paste_text(hwnd); }
                else { self.text.command(command, crate::clipboard_image::sequence()); }
                self.dirty = true;
            }
            return;
        }
        if !controls_only && action == Act::Backup(crate::demo_ui::backups::Command::Open) {
            self.browser.open_backups(&self.library_path);
            self.redraw_chrome(hwnd);
            return;
        }
        if self.browser.transferring() && !matches!(action, Act::Backup(_)) { return; }
        if !matches!(action, Act::Backup(_)) { self.browser.restore_message.clear(); }
        if action == Act::PageCuts {
            if !controls_only && self.life.can_toggle_panel(hit.tag) {
                self.browser.toggle_cuts(self.pdf.mode);
                self.dirty |= self.pdf.mode == nightink::export_layout::ExportMode::A4;
                self.redraw_chrome(hwnd);
            }
            return;
        }
        if matches!(action, Act::TogglePanel | Act::ToggleList) {
            if !controls_only && self.life.can_toggle_panel(hit.tag) {
                if matches!(action, Act::ToggleList) {
                    if let Some(g)=self.geometry { self.browser.toggle_list(g); }
                } else {
                    self.browser.toggle_strip();
                    if !self.browser.strip && (self.text.enabled() || self.heading.active()) {
                        if let Some(g) = self.geometry.filter(|g| g.band.w < g.metrics.px(496)) {
                            self.browser.route_at(g, Act::Utilities, false, None);
                        }
                    }
                }
                // Withdraw the old receipt now. Refresh compares the new geometry
                // with the last one and runs the normal resize path before paint.
                self.redraw_chrome(hwnd);
            }
            return;
        }
        if let Act::PanelPage(page) = action {
            self.browser.leave_receipt();
            self.browser.panel_page = page;
            self.redraw_chrome(hwnd);
            return;
        }
        let Some(version) = self.life.transport().library_version().cloned() else { return };
        let pageless = self.life.scope().is_none();
        let controls_create = if controls_only && pageless && version.scope.page.is_none() { self.browser.controls_create(None) }
            else if controls_only && self.canvas_refusal.is_some() {
                version.scope.page.and_then(|p| self.browser.controls_create(Some(p)))
            } else { None };
        if controls_only && !match &action {
            Act::Books | Act::Up | Act::Trash | Act::Prev | Act::Next | Act::Open(_) => true,
            Act::Restore(_) => pageless,
            Act::New => controls_create.is_some(),
            Act::Confirm | Act::Cancel => self.browser.form.as_ref().is_some_and(|f| matches!(f.kind,
                FormKind::New(kind, Some(parent)) if controls_create == Some((kind, parent)))),
            _ => false,
        } { return; }
        // A chooser is an overlay, not an acknowledgement of a save warning.
        if !self.browser.pen_open() && action != Act::EditPen
            && !matches!(self.browser.dismissal(), Some(Act::CloseShapes | Act::CloseExport | Act::ClosePaper | Act::CloseOverview))
        {
            self.browser.status = action.panel_status(self.browser.status);
        }
        let palette = &version.palette;
        let mut mutation = None;
        self.browser.laser_action(&mut self.life, &action);
        match action {
            Act::Laser | Act::EditLaser | Act::LaserPane(_) | Act::SetLaser(_) => {}
            Act::History(_) | Act::Acknowledge(_) | Act::PanelPage(_) | Act::TogglePanel | Act::ToggleList | Act::PasteInk => unreachable!("handled above"),
            Act::Picture(source) => {
                self.start_picture(hwnd, hit.tag, source);
                return;
            }
            Act::Sheet(index, serial) => {
                if self.life.can_scroll_page() && !self.browser.action_pending {
                    let Some((_, limits)) = self.navigation_canvas() else { return };
                    let Some(g) = self.geometry else { return };
                    let Some(scope) = self.life.transport().overview_scope(hit.tag.generation) else { return };
                    if self.life.scope() != Some(scope) { return; }
                    let Ok(map) = self.life.transport().overview(hit.tag.generation).transpose() else { return };
                    let view = self.life.viewport();
                    if let Some(target) = self.browser.overview.jump(scope, map.as_ref(), index, serial, g, limits, view) {
                        self.navigation.set_jump(target, view, limits.normal);
                    }
                }
                return;
            }
            Act::Jump(crate::view_navigation::Jump::Next) => {
                if !self.life.can_scroll_page() || self.browser.action_pending { return; }
                let Some((_, limits)) = self.navigation_canvas() else { return };
                let view = self.life.viewport();
                // The exact presented frame already owns the complete page snapshot.
                let page = self.life.transport().pdf_document(hit.tag.generation);
                match limits.next_writing(view, page) {
                    Ok(target) => {
                        // Like Overview, repair the controls once navigation settles.
                        self.pdf_repair |= self.browser.status.clear_writing_hint();
                        self.navigation.set_target(target, view);
                    }
                    Err(message) if matches!(self.browser.status, Status::Info(_)) => {
                        self.browser.status = Status::Info(message);
                        self.redraw_chrome(hwnd);
                    }
                    Err(_) => {} // A navigation hint must not replace a save warning.
                }
                return;
            }
            Act::Jump(jump) => {
                if self.life.can_scroll_page() && !self.browser.action_pending {
                    if let Some((_, limits)) = self.navigation_canvas() {
                        let Ok(last) = self.life.transport().last_writing(hit.tag.generation) else { return };
                        use crate::view_navigation::Jump;
                        let exact = self.life.viewport();
                        let target = match jump {
                            Jump::Next => unreachable!("handled above using the presented page"),
                            Jump::FitWidth => {
                                let Some(frame) = self.life.transport().scroll_frame() else { return };
                                self.navigation.set_target(limits.fit_width(exact, frame.width_span), exact);
                                return;
                            }
                            Jump::Normal => {
                                self.navigation.set_target(limits.reset(exact), exact);
                                return;
                            }
                            Jump::Return => {
                                if !self.browser.overview.open { return; }
                                let Some(saved) = self.browser.previous_view else { return };
                                let Some(g) = self.geometry else { return };
                                let target = limits.return_view(saved);
                                self.browser.overview.land_on(g, target);
                                target
                            }
                            Jump::Top | Jump::Last => {
                                let point = if jump == Jump::Top {
                                    self.life.transport().scroll_frame().and_then(|frame| frame.first_outside())
                                } else { last };
                                limits.page_jump(exact, jump, point, self.navigation.start)
                            }
                        };
                        self.navigation.set_jump(target, exact, limits.normal);
                    }
                }
                return;
            }
            Act::OpenExport | Act::SavePicture { .. } | Act::ExportTool(_) | Act::ExportRow(_) | Act::ExportCurrent(_) | Act::ExportPdf(_) | Act::SetPdfMode(_) =>
                unreachable!("handled as a proved PDF intent"),
            Act::Open(row) if row.kind == LibraryKind::Page && pageless => return,
            Act::Ruler => {
                let Some(g) = self.geometry else { return };
                self.life.toggle_ruler(g.canvas.w, g.canvas.h);
                self.dirty = true; // Require a new canvas, not just a chrome repair.
            }
            Act::PickShape(shape) => self.browser.pick_shape_at(&mut self.life, shape, self.geometry),
            Act::Shapes | Act::OpenShapes | Act::Eraser | Act::Lasso | Act::SelectRectangle | Act::InsertSpace =>
                self.browser.take_tool(&mut self.life, action),
            Act::SelectionMenu(command) => command.apply(&mut self.life, crate::clipboard_image::sequence),
            Act::SelectAllInk | Act::DuplicateInk
            | Act::CopyInk | Act::CutInk | Act::DeleteInk => action.edit_ink(&mut self.life, crate::clipboard_image::sequence),
            Act::Pen(slot) if self.life.selection.as_ref().is_some_and(|s|
                !s.has_picture || self.life.selected_ink != nightink::demo_bridge::SelectedInk::Pictures) => {
                if let Some(pen) = palette.presets().get(slot) {
                    self.life.selection_action(SelectionAction::Recolor(pen.color));
                }
            }
            Act::Pen(slot) => mutation = self.browser.return_to_pen(&mut self.life, palette, slot),
            Act::EditPen => {
                self.browser.leave_shapes(&mut self.life);
                self.browser.form(FormKind::Pen(version.palette), "");
                self.pen_view = self.geometry.filter(|g|
                    self.browser.geometry(g.metrics, g.client().w, g.client().h, false) != Some(*g)
                ).map(|g| (g, self.life.viewport()));
            }
            Act::Preset(edit) => if let Some(form) = self.browser.form.as_mut() { edit.apply(form); },
            other => if let Some(g)=self.geometry { mutation = self.browser.route_at(g,other,controls_only,controls_create); },
        }
        if let Some(action) = mutation {
            // A proved search-result press opens a section just like a tab.
            // Merely listing results or move destinations never gets here.
            let action = match action {
                LibraryAction::SelectSection { id, preferred } => LibraryAction::OpenSection { id, preferred, rename: None },
                other => other,
            };
            let duplicate = matches!(action, LibraryAction::Duplicate { id } if Some(id) == version.scope.page);
            let new_page = matches!(action, LibraryAction::Duplicate { .. } | LibraryAction::NewPage | LibraryAction::NewPageIn { .. } | LibraryAction::NewSubpage { .. });
            let new_section = self.browser.from_tab_plus(&action);
            let section = self.browser.destination(&action);
            let moved_to = self.browser.move_message(&action);
            let result = if controls_only {
                let Some(proof) = self.browser.list.proof() else { return };
                let drawn = match &action {
                    LibraryAction::Restore { id } => pageless && self.browser.trash && self.browser.list.snapshot()
                        .is_some_and(|s| s.rows.iter().any(|r| r.deleted.is_some() && r.id == *id)),
                    LibraryAction::SelectPage { id } => !pageless && !self.browser.trash && self.browser.list.snapshot()
                        .is_some_and(|s| s.page != Some(*id) && s.rows.iter().any(|r| r.kind == LibraryKind::Page && r.deleted.is_none() && r.id == *id)),
                    LibraryAction::Create { kind, parent: Some(parent), placement: Placement::End, .. } =>
                        controls_create == Some((*kind, *parent)),
                    _ => false,
                };
                if !drawn { return; }
                let result = self.life.transport().try_recovery_action(hit.tag, proof, action);
                self.browser.clear_list(self.browser.offset); // A new query and gesture even after refusal.
                result
            } else {
                self.life.transport().try_library_action(self.browser.revision, hit.tag.generation, action)
            };
            if result.is_err() {
                self.browser.page_anchor = None;
                self.browser.opening_match = None;
            }
            match result {
                Ok(()) => {
                    self.browser.retire_list(); // The owner consumes the proof even if revision stays the same.
                    self.browser.action_pending = true;
                    self.browser.new_page_pending = new_page;
                    self.browser.duplicating = duplicate;
                    self.browser.section_pending = section;
                    self.browser.creating_section = new_section;
                    self.browser.moved_to = moved_to;
                    self.browser.status = Status::Info("Saving…");
                }
                Err(TryError::Busy | TryError::Full) => self.browser.status = Status::Warning("Busy. Nothing changed."),
                Err(_) => self.browser.status = Status::Warning("Not ready. Nothing changed."),
            }
        }
        self.redraw_chrome(hwnd);
    }

    fn interrupt_loss_commands(&mut self) {
        self.loss_title.invalidate();
        self.life.interrupt_ok();
        self.navigation.interrupt_ok();
    }

    fn text_signals(&mut self) -> Signals {
        let mut signal = take_signals();
        if signal.lost() || signal.focus_lost || signal.close {
            self.dirty |= self.text.panel.close();
            self.cancel_after_edit();
            self.editors.scroll_list = None;
        }
        if signal.close && self.heading.active() {
            signal.close = false;
            self.editors.close = true;
            if self.editors.saving.is_none() && !self.life.loss_save_failed() { self.editors.finish = Some(false); }
        }
        signal.close = self.text.guard_close(signal.close);
        if let Some(id) = CB.with(|cb| cb.text_pen_loss.take()) {
            self.cut_veto.lost(Some(id));
            if self.editors.pen() == Some(id) { self.editors.hold = None; }
            if self.cut_pen() == Some(id) { self.cancel_cut(); }
            self.dirty |= self.text.cancel_pen(id);
        }
        if signal.lost() || signal.focus_lost || signal.close {
            self.editors.hold = None;
            self.editors.finger = None;
            self.editors.step = None;
            self.editors.title_at_top = None;
            if self.editors.empty.take().is_some() { self.editor_notice(TEXT_FAILURE); }
            self.dirty |= !self.text.can_navigate();
            self.text.cancel_drag();
        }
        signal
    }

    fn geometry_signal(&mut self, hwnd: HWND, signal: &Signals) {
        if signal.lost() || signal.focus_lost || signal.close || signal.rebuild || signal.paint_failed
            || self.cut_pull.as_ref().is_some_and(|p| !p.released && matches!(p.owner, CutPointer::Finger(id)
                if signal.touch_losses.contains(&id) || signal.touch_losses.contains(&u32::MAX)))
        { self.cancel_cut(); }
        if signal.lost() || signal.focus_lost || signal.close || signal.touch_losses.iter().any(|&id| id != 0)
            || CB.with(|cb| cb.title_interrupted.get())
        { self.interrupt_loss_commands(); }
        if signal.lost() || signal.focus_lost || signal.close || signal.rebuild || signal.paint_failed {
            self.cut_veto.lost(None);
            self.row_hold.cancel();
            self.cancel_page_glide();
        }
        if signal.lost() || signal.focus_lost { self.browser.pause_backup(); }
        if signal.focus_lost || signal.close || signal.rebuild || signal.paint_failed {
            self.life.laser.clear();
            if signal.focus_lost { self.navigation.focus_lost(); }
            self.stop_navigation();
        }
        for id in signal.touch_losses.into_iter().filter(|id| *id != 0) {
            if id == u32::MAX || self.editors.page_finger.is_some_and(|f| f.id == id) { self.cancel_page_glide(); }
            self.cut_veto.lost((id != u32::MAX).then_some(id));
            if id == u32::MAX { self.navigation.cancel(); } else { self.navigation.capture_lost(id); }
            if id == u32::MAX || self.touch_control_id == Some(id) { self.life.cancel_touch_control(); }
        }
        if signal.rebuild || signal.paint_failed {
            self.life.resize_or_presentation_lost();
            self.hide(hwnd);
            self.dirty = signal.rebuild; // No retry loop on GDI failure; explicit retry/resize.
            self.frame_message = if signal.paint_failed { "Could not display the page. Try resizing." } else { "" };
        }
    }

    fn fold_sent_signals(&mut self, hwnd: HWND) -> Signals {
        let signal = self.text_signals();
        self.life.during_dispatch_with_capture(signal.close, signal.general_loss(), signal.capture_lost);
        self.publish_pen_binding();
        self.geometry_signal(hwnd, &signal);
        signal
    }

    fn withdraw_damaged_controls(&mut self, hwnd: HWND, probe: PaintProbe) {
        if probe.damaged && CB.with(|cb| cb.front.get().is_some_and(|f| f.controls_only)) {
            self.life.resize_or_presentation_lost();
            self.hide(hwnd);
            self.dirty = true;
        }
    }

    fn input_surface(&mut self, hwnd: HWND, point: Option<ViewSample>, probe: PaintProbe, msg: &MSG,
                     pen: bool, crossed: bool) -> Surface {
        let controls_only = self.controls_only();
        let study = self.browser.studying();
        if !study && CB.with(|cb| cb.chrome_painted.study_visible()) { return Surface::Controls(None); }
        let Some(p) = point else { return if study || controls_only || self.browser.pen_open() || self.life.bound_to_control() { Surface::Controls(None) } else { Surface::Canvas } };
        if study && !self.life.study_tap(p) { return Surface::Controls(None); }
        let Some(geometry) = self.geometry else { return Surface::Controls(None) };
        if matches!(msg.message, WM_POINTERDOWN | WM_LBUTTONDOWN | WM_RBUTTONDOWN) {
            if self.editors.after_save.is_some() && !AfterEdit::allow_down(&mut self.editors.after_save,
                geometry.canvas.contains(p.x, p.y), &mut self.browser, &self.life, unsafe { GetTickCount64() }) {
                return Surface::Controls(None);
            }
        }
        if matches!(msg.message, WM_POINTERDOWN | WM_LBUTTONDOWN) && geometry.canvas.contains(p.x, p.y) {
            CB.with(|cb| cb.pictures.borrow_mut().tray().finish());
            if !self.text.panel.is_open() && !self.text.enabled() { self.text.end_insertion(); }
        }
        if self.life.editing_overlay() && !geometry.canvas.contains(p.x, p.y) { return Surface::Controls(None); }
        let captured = self.life.bound().is_some() && !self.life.bound_to_control();
        let pointer = matches!(msg.message, WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP)
            .then(|| demo_input::pointer_id(msg.wParam));
        let crossing = matches!(msg.message, WM_POINTERUPDATE | WM_POINTERUP | WM_MOUSEMOVE | WM_LBUTTONUP)
            && self.row_hold.crossing(pointer);
        if self.text.panel.is_open() && !captured {
            let inside = CB.with(|cb| cb.chrome.borrow().as_ref().and_then(Chrome::format_bounds)
                .is_some_and(|b| b.contains(p.x,p.y)));
            if !inside {
                if matches!(msg.message, WM_POINTERDOWN | WM_LBUTTONDOWN | WM_RBUTTONDOWN) {
                    self.dirty |= self.text.panel.close();
                }
                return Surface::Controls(None);
            }
        }
        let on_canvas_side = !self.text.panel.is_open() && !crossing && geometry.canvas_input(p.x, p.y, captured)
            && !CB.with(|cb| cb.chrome_painted.menu_input(p.x, p.y, captured, msg.time));
        let shelf = !controls_only && !captured && self.browser.page_closes_shelf(geometry);
        let tab = self.browser.editing_tab() && !controls_only && !captured;
        if on_canvas_side && !study && !controls_only && !shelf && !tab && self.browser.form.is_none() { return Surface::Canvas; }
        if on_canvas_side && !study && !shelf && !tab && !(pen && self.browser.pen_open()) || unsafe { GetFocus() } != hwnd
            || self.browser.action_pending && (on_canvas_side || !self.browser.transferring())
            || self.life.transport().library_version().map(|v| v.revision) != Some(self.browser.revision)
        { return Surface::Controls(None); }
        Surface::Controls(CB.with(|cb| {
            let frame = cb.front.get()?;
            if !frame.authoritative || frame.controls_only != controls_only || study && cb.motion.get().is_some()
                || (controls_only && (self.browser.list.proof().is_none() || probe.receipt.is_some()))
                || !cb.chrome_painted.permits(probe, frame.tag, self.life.shown()) { return None; }
            let scene = cb.chrome.try_borrow().ok()?;
            let scene = scene.as_ref()?;
            let down = matches!(msg.message, WM_POINTERDOWN | WM_LBUTTONDOWN).then_some(msg.time);
            if on_canvas_side && !tab {
                if self.browser.reading_lists() { return None; }
                if down.is_some_and(|time| !cb.chrome_painted.editor_ready(time, unsafe { GetTickCount64() })) { return None; }
                let index = if study {
                    self.browser.study_line_hit(scene, self.life.viewport(), p, crossed)?
                } else if shelf {
                    self.browser.shelf_paper(scene, p.x, p.y)?
                } else { scene.pen_paper(p.x, p.y)? };
                return Some(PaintHit { ok: None, restore: None, export: false, tag: frame.tag, index, lost: 0 });
            }
            let down = down.or_else(|| (msg.message == WM_RBUTTONDOWN).then_some(msg.time));
            if down.is_none() {
                if let Some(hit) = self.row_hold.track(&self.browser, scene, frame.tag, pointer, (p.x, p.y), msg.time) {
                    return hit;
                }
            }
            let index = cb.chrome_painted.command_hit(scene, p.x, p.y, down, || unsafe { GetTickCount64() });
            if down.is_some() && scene.hit(p.x,p.y).is_some_and(|i| scene.cells[i].action == Some(Act::TextBox))
                && (index.is_none() || self.browser.reading_lists() || !self.life.idle_for_library()) {
                self.editor_notice(TEXT_FAILURE);
            }
            let index = index?;
            let hit = self.browser.control_hit(scene, index, frame.tag)?;
            let hit = if hit.ok.is_some() {
                if !self.browser.live_ok_version(&mut self.life) { return None; }
                let stamped = cb.chrome_painted.published_ok(scene, hit, msg.time, unsafe { GetTickCount64() })?;
                if down.is_some() && !self.life.ok_current(stamped) { return None; }
                stamped
            } else { hit };
            if msg.message == WM_RBUTTONDOWN {
                return (!controls_only && self.row_hold.context(&self.browser, scene, hit, (p.x, p.y), msg.time)).then_some(hit);
            }
            if down.is_some() {
                self.editors.point = (p.x,p.y,msg.time);
                if let Some(Act::Heading(cmd @ Heading::Step(..))) = scene.cells[index].action.as_ref() {
                    self.editors.step = Some((hit, *cmd, unsafe { GetTickCount64() } + 480, false));
                }
                if scene.cells[index].menu_cell() { cb.menu_press.set(Some(hit)); }
                self.browser.backup_press(hit);
                if !controls_only && !crossed && self.life.bound().is_none() && !self.navigation.active() {
                    self.row_hold.begin(&self.browser, scene, hit, pointer, (p.x, p.y), msg.time);
                }
            }
            Some(hit)
        }))
    }

    // Press feedback changes only colour, never the control index or its receipt.
    fn update_menu_press(&self, hwnd: HWND) {
        let changed = CB.with(|cb| {
            let hit = cb.menu_press.get()?;
            let held = self.life.bound_to_control() || self.navigation.holding_control();
            if !held || cb.chrome_painted.get() != Some(hit.tag) { cb.menu_press.set(None); }
            if cb.chrome_painted.get() != Some(hit.tag) { return None; }
            cb.chrome.borrow_mut().as_mut()?.menu_press(hit.index, held)
        });
        if let Some(rect) = changed {
            if invalidate_frame(hwnd, Some(rect)) { let _ = unsafe { windows::Win32::Graphics::Gdi::UpdateWindow(hwnd) }; }
        }
    }

    // Only decoded, focused canvas contacts may reach the text tool. A menu
    // press still uses the normal painted control receipt, not this hit test.
    fn text_packet(&mut self, hwnd: HWND, p: crate::demo_lifecycle::Packet, surface: Surface, probe: PaintProbe) -> bool {
        if self.life.bound().is_some() || self.browser.studying() { return false; }
        if self.editors.saving.is_some() && matches!(surface, Surface::Canvas) { return true; }
        if p.kind == Kind::Down && self.text.owns(p.device) { self.text.cancel_drag(); }
        let held = self.text.owns(p.device);
        let modal = self.text.enabled() || self.heading.active();
        if !held && self.editors.hold.is_none() && !matches!(surface, Surface::Canvas) { return false; }
        let Some(g) = self.geometry else { return modal };
        if self.controls_only() || self.life.close() != Close::Open || unsafe { GetFocus() } != hwnd
            || p.device == Device::Mouse && !p.captured_mouse
            || CB.with(|cb| cb.lost() || cb.focus_lost.get() || cb.rebuild.get() || cb.text_pen_loss.get().is_some())
        { self.text.cancel_drag(); self.editors.hold = None; return modal; }
        if let Some(h) = self.editors.hold.take() {
            if p.device != h.down.device || p.kind == Kind::Down { return true; }
            let pos = p.point.or_else(|| {
                if p.kind != Kind::Up { return None; }
                let mut q = pen_control_up(hwnd,p)?;
                g.to_canvas(&mut q);
                Some(q)
            });
            if CB.with(|cb| cb.lost() || cb.focus_lost.get() || cb.text_pen_loss.get().is_some()) { return true; }
            let Some(q) = pos else { return true };
            if h.drag {
                if !self.life.continue_cut(p,h.down.counter) { return true; }
                if h.title && self.heading.active() {
                    self.heading.drag_title(q.x+f64::from(g.canvas.x),q.y+f64::from(g.canvas.y));
                    self.dirty = true;
                }
                if p.kind != Kind::Up { self.editors.hold = Some(h); }
                return true;
            }
            let Some(a) = h.down.point else { return true };
            if self.editor_key(probe) != Some(h.key) || !matches!(surface, Surface::Canvas) { return true; }
            if (q.x-a.x).hypot(q.y-a.y) > 6.*self.px_per_dip() {
                // The exact Down was held, not rejected. Start the unchanged
                // tool before the ordinary current Move/Up passes its own guards.
                return !self.life.start_editor_drag(h.down);
            }
            if p.kind == Kind::Up {
                if self.life.begin_cut(h.down) && self.life.continue_cut(p,h.down.counter) {
                    self.edit_tap(h.key,Point { x:a.x,y:a.y },p.queued_ms);
                }
            } else { self.editors.hold = Some(h); }
            return true;
        }
        if !held {
            if p.kind != Kind::Down || !p.verified_start || self.life.laser.selected && !modal { return modal; }
            let Some(q) = p.point else { return modal; };
            let Some(key) = self.editor_key(probe) else {
                // A list read or owner settlement can temporarily prevent editing
                // without moving the decoration. Do not start a tool on that row.
                let blocked = CB.with(|cb| cb.front.get().and_then(|f| f.guide_key).is_some_and(|k|
                    cb.chrome_painted.permits(probe,k.tag,self.life.shown()) && self.heading.hit(k.view,
                        q.x+f64::from(g.canvas.x),q.y+f64::from(g.canvas.y)).is_some()));
                if blocked { self.editor_notice("One moment…"); }
                return modal || blocked;
            };
            let x = q.x+f64::from(g.canvas.x);
            let y = q.y+f64::from(g.canvas.y);
            let cmd = self.heading.hit(key.view,x,y);
            // Never turn a blocked press on a proven heading into a dot or erase.
            if !self.life.editor_down(p) { return modal || cmd.is_some(); }
            let pt = Point { x:q.x,y:q.y };
            if self.text.prompt() || self.heading.active() {
                if !self.life.begin_cut(p) { return true; }
                self.edit_tap(key,pt,p.queued_ms);
                self.editors.hold = Some(EditorHold { down:p,key,title:cmd == Some(Heading::Title),drag:true });
                return true;
            }
            if !self.text.enabled() {
                let select = self.life.lasso.selected && !self.life.lasso.in_room() || p.buttons.barrel;
                let destructive = self.life.eraser.selected || self.life.lasso.selected || p.buttons.barrel || p.buttons.eraser;
                let box_hit = (p.device == Device::Mouse || select) && key.view.viewport.to_page(q.x,q.y).ok().is_some_and(|at|
                    self.life.transport().visible_frame(key.view).is_some_and(|f| crate::demo_ui::text::State::hits(f,at)));
                if cmd.is_none() && !box_hit { return false; }
                if self.life.ruler.as_ref().is_some_and(|r| r.drag_at((q.x,q.y)).is_some()) { return false; }
                let title = cmd == Some(Heading::Title);
                let drag = !destructive && cmd.is_some();
                if drag {
                    if !self.life.begin_cut(p) { return true; }
                    self.edit_tap(key,pt,p.queued_ms);
                }
                self.editors.hold = Some(EditorHold { down:p,key,title,drag });
                return true;
            }
            self.editors.wake_pane = true;
        }
        let view = self.life.viewport();
        let pt = self.pt_per_dip();
        let mut point = p.point;
        if point.is_none() && held && p.kind == Kind::Up {
            point = pen_control_up(hwnd, p);
            if let Some(q) = &mut point { g.to_canvas(q); }
        }
        // GetFocus and the final pen position query can deliver capture loss.
        // Never commit a move/resize on Up before the usual signal drain sees it.
        if held && CB.with(|cb| cb.lost() || cb.focus_lost.get()
            || cb.text_pen_loss.get().is_some_and(|id| self.text.pen_id() == Some(id)))
        {
            self.text.cancel_drag();
            self.dirty = true;
            return true;
        }
        let at = point.and_then(|q| view.to_page(q.x, q.y).ok());
        let Some(frame) = self.life.transport().scroll_frame() else { self.text.cancel_drag(); return true; };
        self.text.pointer_in(p.device, p.kind, at, p.queued_ms, pt, frame.paper, frame.edit_min(),
            &frame.text_boxes, &frame.images, frame.legacy_text);
        if p.kind == Kind::Down && self.text.owns(p.device) {
            self.stop_navigation();
            self.scroll = 0.;
        }
        self.life.retire_unrouted(p.queued_ms);
        self.dirty = true;
        true
    }

    fn paste_text(&mut self, hwnd: HWND) {
        use windows::Win32::Foundation::HGLOBAL;
        use windows::Win32::System::DataExchange::{OpenClipboard, CloseClipboard, GetClipboardData};
        use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
        let title = self.heading.typing();
        if !title && !self.text.accepts_paste() { return; }
        let seq = crate::clipboard_image::sequence();
        if !title && self.text.local(seq) { self.text.paste(seq, None); return; }
        let mut text = None;
        // Read only CF_UNICODETEXT. Never publish notes to the system clipboard.
        unsafe {
            if OpenClipboard(Some(hwnd)).is_err() {
                if title && GetFocus() == hwnd { self.heading.paste(seq,None); }
                return;
            }
            if let Ok(handle) = GetClipboardData(13) {
                let mem = HGLOBAL(handle.0);
                let len = GlobalSize(mem);
                if (2..=65536).contains(&len) {
                    let ptr = GlobalLock(mem);
                    if !ptr.is_null() {
                        let units = std::slice::from_raw_parts(ptr.cast::<u16>(), len / 2);
                        text = units.iter().position(|u| *u == 0).and_then(|n| String::from_utf16(&units[..n]).ok());
                        let _ = GlobalUnlock(mem);
                    }
                }
            }
            let _ = CloseClipboard();
        }
        // A delayed clipboard provider may have dispatched loss or close.
        // This method can also run after dispatch from the floating Paste command.
        // Observe, but do not consume, a close or loss due to a delayed provider.
        let focused = unsafe { GetFocus() } == hwnd;
        if focused && !CB.with(|cb| cb.lost() || cb.close.get() || cb.focus_lost.get() || cb.rebuild.get() || cb.destroyed.get()) {
            if title { self.heading.paste(seq, text.as_deref()); } else { self.text.paste(seq, text.as_deref()); }
        }
    }

    fn pen_exit(&mut self, hwnd: HWND, msg: &MSG, device: Option<Device>) -> bool {
        let Some(g) = self.geometry else { return false };
        let Some(q) = demo_input::screen_point(hwnd, msg.lParam.0) else { return false };
        self.life.pen_exit(demo_input::pointer_id(msg.wParam), msg.time, device, g, (q.x, q.y))
    }

    fn input(&mut self, hwnd: HWND, msg: &MSG, promoted: bool, probe: PaintProbe,
             enter: &mut Option<FindEnter>, terminal: &mut bool) -> bool {
        // No queued owner input from the modal interval can become a fresh
        // command, a touch tap, or an ink Down. A later real Down has no delay.
        if matches!(msg.message, WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN
            | WM_MOUSEMOVE | WM_MOUSEWHEEL | WM_MOUSEHWHEEL | WM_KEYDOWN | WM_CHAR)
            && CB.with(|cb| cb.modal_gate.get().blocks(msg.time, unsafe { GetTickCount64() }))
        { return true; }
        if let Some(pull) = &self.cut_pull {
            if msg.message == WM_KEYDOWN && msg.wParam.0 == usize::from(VK_ESCAPE.0) {
                self.cancel_cut(); return true;
            }
            if !pull.released && matches!(msg.message, WM_KEYDOWN | WM_CHAR | WM_MOUSEWHEEL | WM_MOUSEHWHEEL | WM_RBUTTONDOWN) {
                return true;
            }
            if pull.released && matches!(msg.message, WM_KEYDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL) { self.cancel_cut(); }
        }
        if self.row_hold.active() {
            if msg.message == WM_KEYDOWN && msg.wParam.0 == usize::from(VK_ESCAPE.0)
                || msg.message == WM_POINTERDOWN || !promoted && msg.message == WM_LBUTTONDOWN
            {
                self.row_hold.cancel();
                return true;
            }
            if msg.message == WM_POINTERLEAVE && self.row_hold.owns_pointer(demo_input::pointer_id(msg.wParam)) {
                self.row_hold.cancel();
                self.navigation.capture_lost(demo_input::pointer_id(msg.wParam));
            }
        }
        match msg.message {
            WM_POINTERENTER | WM_POINTERLEAVE => {
                let id = demo_input::pointer_id(msg.wParam);
                if msg.message == WM_POINTERLEAVE {
                    if self.editors.pen() == Some(id) { self.editors.hold = None; }
                    self.cut_veto.lost(Some(id));
                    self.life.laser.hover(None);
                    self.dirty |= self.text.cancel_pen(id);
                    if self.cut_pen() == Some(id) { self.cancel_cut(); }
                    self.navigation.pen_left(id, msg.time);
                    let optical = self.life.pointing();
                    if self.pen_exit(hwnd, msg, None) { self.dirty |= !optical; }
                    else if optical { self.life.laser_departed(id, msg.time); }
                } else if demo_input::pointer_type(msg.wParam) == Some(PT_PEN) {
                    self.cancel_page_glide();
                    self.navigation.pen_near(id, msg.time);
                    self.life.transport().cancel_navigation();
                }
                true
            }
            WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP => {
                let crossed = msg.message == WM_POINTERDOWN && self.copy_downs.take_pointer(demo_input::pen_message(msg));
                let id = demo_input::pointer_id(msg.wParam);
                let source = demo_input::pointer_type(msg.wParam);
                if msg.message == WM_POINTERDOWN { self.cut_veto.lost(Some(id)); }
                if source == Some(PT_TOUCH) {
                    // A brake is not a new control, page tap or editor gesture.
                    if msg.message == WM_POINTERDOWN && (self.navigation.gliding() || self.editors.page_glide.active()) {
                        self.stop_navigation();
                        return true;
                    }
                    let owner = CutPointer::Finger(id);
                    if self.cut_held(owner) {
                        let event = demo_input::touch(hwnd, msg, self.normal_scale * 72. / 25.4 * 30.);
                        if !event.finger || !matches!(event.phase, TouchPhase::Move | TouchPhase::Up)
                            || unsafe { GetFocus() } != hwnd { self.cancel_cut(); }
                        else if let (Some(g), Some(pull)) = (self.geometry, &mut self.cut_pull) {
                            pull.update(Some(event.point.y - f64::from(g.canvas.y)), matches!(event.phase, TouchPhase::Up));
                            self.dirty = true;
                        }
                        return true;
                    }
                    if self.cut_pull.as_ref().is_some_and(|p| !p.released) { return true; }
                    // Promote only an admitted page finger. Navigation first
                    // applies its normal palm, pen proximity and tap vetoes.
                    let promote = self.browser.page_cuts && msg.message == WM_POINTERDOWN && !crossed
                        && !self.navigation.active() && !self.navigation.holding_control();
                    self.touch(hwnd, msg, probe, crossed);
                    if promote && self.navigation.active() && self.navigation.knows(id) {
                        let event = demo_input::touch(hwnd, msg, self.normal_scale * 72. / 25.4 * 30.);
                        if let Some(g) = self.geometry {
                            let mut point = ViewSample { x: event.point.x, y: event.point.y, pressure: 0.5 };
                            g.to_canvas(&mut point);
                            if event.finger && matches!(event.phase, TouchPhase::Down)
                                && self.grab_cut(owner, point, probe, None, true) { self.navigation.cancel(); }
                        }
                    }
                    return true;
                }
                if msg.message == WM_POINTERDOWN && self.cut_pull.as_ref().is_some_and(|p| !p.released) { self.cancel_cut(); }
                if source.is_none() && self.cut_held(CutPointer::Finger(id)) { self.cancel_cut(); return true; }
                if source.is_none() && self.navigation.knows(id) {
                    self.navigation.capture_lost(id);
                    return true;
                }
                if source == Some(PT_PEN) {
                    let flags = demo_input::pointer_flags(msg.wParam);
                    if msg.message == WM_POINTERDOWN || flags & (POINTER_MESSAGE_FLAG_INRANGE | POINTER_MESSAGE_FLAG_INCONTACT) != 0 {
                        self.cancel_page_glide();
                        self.navigation.pen_near(id, msg.time);
                        self.life.transport().cancel_navigation();
                    } else { self.navigation.pen_left(id, msg.time); }
                }
                let envelope = demo_input::pen_message(msg);
                let bound = matches!(self.life.bound(), Some(Device::Pen { id, .. }) if id == envelope.id);
                let can_start = envelope.kind == Kind::Down && unsafe { GetFocus() } == hwnd && self.capture_available(hwnd);
                let pen_epoch = CB.with(|cb| cb.pen_display_epoch.get());
                let basis = self.life.pen_precision(envelope.id);
                let mut history_offsets = None;
                let (mut outcome, count, mut history, pen_geometry) = demo_input::pen(hwnd, msg, can_start, source,
                    basis, pen_epoch, &mut history_offsets, |p| self.life.wants_pen_history(p));
                let optical = self.life.pointing();
                // A hover is a cursor position only, never a page input packet.
                if self.life.laser.selected && self.life.bound().is_none() && !self.dragging_cut() {
                    let hover = match outcome {
                        PenRead::Decoded(p) if p.kind == Kind::Move && p.point.is_none()
                            && p.buttons == crate::tool::PenButtons::default()
                            && demo_input::pointer_flags(msg.wParam) & POINTER_MESSAGE_FLAG_INRANGE != 0
                            && !self.controls_only() && self.browser.allow_laser_head() && unsafe { GetFocus() } == hwnd => {
                            self.geometry.and_then(|g| {
                                let q = demo_input::screen_point(hwnd, msg.lParam.0)?;
                                if !g.canvas.contains(q.x, q.y) { return None; }
                                self.life.viewport().to_page(q.x-f64::from(g.canvas.x), q.y-f64::from(g.canvas.y)).ok()
                            })
                        }
                        _ => None,
                    };
                    self.life.laser.hover(hover);
                }
                // Up normally has no in-contact position. A cancelled/unreadable
                // tail can also be the first event outside. Use the message position
                // only as a boundary, never to supply ink or operate a control.
                if bound && envelope.kind != Kind::Down
                    && matches!(outcome, PenRead::Failed(_) | PenRead::Decoded(crate::demo_lifecycle::Packet { point: None, .. }))
                    && self.pen_exit(hwnd, msg, match outcome { PenRead::Decoded(p) => Some(p.device), _ => None })
                {
                    self.dirty |= !optical;
                    return true;
                }
                let mut surface = if self.browser.studying() { Surface::Controls(None) } else { Surface::Canvas };
                let mut edges = crate::demo_lifecycle::PenEdges::default();
                if let PenRead::Decoded(ref mut p) = outcome {
                    let point = if self.life.bound_to_control() && p.kind == Kind::Up && p.point.is_none() {
                        pen_control_up(hwnd, *p)
                    } else { p.point };
                    let canvas_route = !self.life.bound_to_control() && !self.browser.studying();
                    if canvas_route {
                        if let Some(g) = self.geometry { edges = self.life.map_canvas(g, p, &mut history); }
                    }
                    surface = edges.surface(|| self.input_surface(hwnd, point, probe, msg, true, crossed));
                    if canvas_route && self.geometry.is_some() && matches!(surface, Surface::Canvas) && !crossed
                        && self.life.wants_pen_precision(*p)
                    {
                        edges.precise_start = pen_geometry.as_ref().and_then(|q| demo_input::precise_start(*p, pen_epoch, q.raw));
                    }
                    if canvas_route && self.life.bound() == Some(p.device) && matches!(surface, Surface::Controls(_)) {
                        self.life.during_dispatch(false, true);
                    }
                }
                // For an observed crossing, finish the verified prefix before the
                // final probe folds any loss sent during decode. A bad optional
                // batch still cannot complete a contact; the veto remains live.
                if !edges.may_exit() { self.fold_sent_signals(hwnd); }
                // The initial and decode-time candidate signals coalesce until this one take.
                let candidate = CB.with(|cb| cb.pen_down.take()).map_or_else(PenDownVeto::default, |(_, veto)| veto);
                if crossed && matches!(outcome, PenRead::Decoded(_)) && self.life.veto_copy_start(msg.time, surface) {
                    return true;
                }
                if let PenRead::Decoded(p) = outcome {
                    if self.cut_veto.route(&mut self.life, p.device, p.kind, p.point.is_some(), p.queued_ms) { return true; }
                    if self.cut_pen() == Some(envelope.id) && !self.cut_held(CutPointer::Tool(p.device)) {
                        self.cancel_cut(); return true;
                    }
                    if self.editors.hold.is_none() && self.cut_packet(hwnd, p, surface, probe, !crossed && !candidate.blocks(envelope)) { return true; }
                } else {
                    if let PenRead::Failed(why) = outcome {
                        // A cancelled envelope may outlive its native detail record.
                        let why = if demo_input::pointer_flags(msg.wParam) & POINTER_MESSAGE_FLAG_CANCELED != 0 {
                            crate::demo_lifecycle::PenFailure::Cancelled
                        } else { why };
                        if self.cut_veto.pen_failure(&mut self.life, envelope, why) { return true; }
                    } else { self.cut_veto.lost(Some(envelope.id)); }
                    if self.cut_pen() == Some(envelope.id) { self.cancel_cut(); return true; }
                }
                if self.life.bound().is_none() {
                    match outcome {
                        PenRead::Decoded(p) if !candidate.blocks(envelope) && !crossed && self.text_packet(hwnd, p, surface, probe) => return true,
                        PenRead::Decoded(_) if candidate.blocks(envelope) && (self.text.enabled() || self.heading.active()) => return true,
                        PenRead::Failed(_) if self.text.enabled() || self.editors.pen() == Some(envelope.id) => {
                            self.editors.hold = None;
                            self.dirty |= self.text.cancel_pen(envelope.id); return true;
                        }
                        _ => {}
                    }
                }
                // Raw client/canvas pixels are the only hit and exit evidence.
                // The correction survives their integer translation without a
                // second client transform or a new geometry/hit-test route.
                if CB.with(|cb| cb.pen_display_epoch.get()) == pen_epoch {
                    if self.geometry.is_some() && matches!(surface, Surface::Canvas) {
                        edges.precise_tail = pen_geometry.and_then(|q| q.tail);
                        edges.precise_history = history_offsets.as_ref();
                    }
                } else {
                    edges.precise_start = None;
                    // Keep the entire ordinary batch, including any raw exit.
                }
                self.life.pen_batch_on(envelope, outcome, candidate, surface, count, &history, edges);
                if !optical && !self.life.pointing() {
                    self.dirty |= bound && !matches!(surface, Surface::Controls(_))
                        || !matches!(surface, Surface::Controls(_)) && matches!(outcome, PenRead::Decoded(_)) && envelope.kind == Kind::Down;
                }
                true
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                if self.text.panel.is_open() {
                    if !promoted && msg.message == WM_MOUSEWHEEL {
                        if let Some(Wheel::Vertical(d)) = Wheel::decode(false, msg.wParam.0) {
                            self.dirty |= self.text.panel.scroll(-i32::from(d).signum() * 3);
                        }
                    }
                    return true;
                }
                if let Some(p) = demo_input::screen_point(hwnd, msg.lParam.0) {
                    if self.page_list_at(p.x, p.y) {
                        if !promoted && msg.message == WM_MOUSEWHEEL && self.can_scroll_page_list(hwnd, probe)
                            && !self.row_hold.active() && self.editors.page_finger.is_none()
                        {
                            self.editors.page_glide.clear();
                            let delta = (msg.wParam.0 >> 16) as i16;
                            if let Some(g) = self.geometry {
                                if delta != 0 && self.browser.wheel_pages(g, delta) {
                                    self.repaint_page_scroll(hwnd);
                                }
                            }
                        }
                        return true; // Never let this wheel reach the paper, even at a list end.
                    }
                }
                if self.heading.active() && !promoted { self.editors.finish = Some(false); }
                if promoted || !self.text.can_navigate() || !self.life.can_scroll_page() || self.browser.action_pending || self.browser.form.is_some() || self.browser.editing_tab() {
                    return true;
                }
                let horizontal = msg.message == WM_MOUSEHWHEEL;
                let Some(wheel) = Wheel::decode(horizontal, msg.wParam.0) else { return true; };
                if let Wheel::Vertical(delta) = wheel {
                    if self.text.wheel(delta) { self.dirty = true; return true; }
                }
                if let Some((canvas, limits)) = self.navigation_canvas() {
                    let at = if matches!(wheel, Wheel::Zoom(_)) || self.life.ruler.is_some() && self.text.ruler_usable(false) {
                        demo_input::screen_point(hwnd, msg.lParam.0).filter(|p| canvas.contains(p.x, p.y))
                            .map(|p| Point { x: p.x - f64::from(canvas.x), y: p.y - f64::from(canvas.y) })
                    } else { None };
                    if let (Wheel::Vertical(delta), Some(p), Some(ruler)) = (wheel, at, &mut self.life.ruler) {
                        if self.text.ruler_usable(self.browser.studying()) && ruler.wheel((p.x, p.y), delta) {
                            self.dirty = true;
                            return true;
                        }
                    }
                    self.navigation.wheel(self.life.viewport(), limits, wheel, at);
                } else if let Wheel::Vertical(delta) = wheel {
                    let limit = f64::from(DEMO_COORD_PT);
                    self.scroll = (self.scroll - f64::from(delta) * WHEEL_UNIT_PT).clamp(-limit, limit);
                }
                true
            }
            WM_RBUTTONDOWN => {
                if promoted || self.life.bound().is_some() || self.navigation.active() || self.row_hold.active() { return false; }
                let packet = demo_input::mouse(msg, Kind::Down, true, false);
                if !packet.point.is_some_and(|p| self.geometry.is_some_and(|g| !g.canvas.contains(p.x, p.y))) { return false; }
                let Surface::Controls(Some(hit)) = self.input_surface(hwnd, packet.point, probe, msg, false, false)
                    else { return false };
                self.life.stage_touch_control(hit);
                true
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE => {
                let crossed = msg.message == WM_LBUTTONDOWN && self.copy_downs.take_mouse(msg.time);
                if promoted { return true; }
                let down = msg.message == WM_LBUTTONDOWN;
                let held = msg.message != WM_MOUSEMOVE || msg.wParam.0 & MOUSE_LEFT_HELD != 0;
                let kind = if down { Kind::Down } else if msg.message == WM_LBUTTONUP { Kind::Up } else { Kind::Move };
                if self.cut_veto.route(&mut self.life, Device::Mouse, kind, held, msg.time) { return true; }
                if down {
                    if self.cut_pull.as_ref().is_some_and(|p| !p.released) { return true; }
                    self.stop_navigation();
                }
                let focused_down = down && unsafe { GetFocus() } == hwnd;
                let capture_surface = if focused_down {
                    let packet = demo_input::mouse(msg, Kind::Down, true, false);
                    self.input_surface(hwnd, packet.point, probe, msg, false, crossed)
                } else { Surface::Controls(None) };
                if crossed && self.life.veto_copy_start(msg.time, capture_surface) { return true; }
                if focused_down && self.life.idle_for_capture(capture_surface) && self.capture_available(hwnd) {
                    let prior = unsafe { GetCapture() };
                    if prior.0.is_null() || prior == hwnd {
                        CB.with(|cb| cb.mouse_capture.set(true));
                        let _ = unsafe { SetCapture(hwnd) };
                    }
                }
                let bound = self.life.bound() == Some(Device::Mouse);
                let captured = CB.with(|cb| cb.mouse_capture.get()) && unsafe { GetCapture() } == hwnd;
                if down || bound || self.editors.mouse() || self.text.owns(Device::Mouse) || self.cut_held(CutPointer::Tool(Device::Mouse)) {
                    let mut packet = demo_input::mouse(msg, kind, focused_down, captured && held);
                    let point = packet.point;
                    let control = self.life.bound_to_control();
                    let optical = self.life.pointing();
                    let canvas_route = !control && !self.browser.studying();
                    let edges = self.geometry.filter(|_| canvas_route)
                        .map(|g| self.life.map_canvas(g, &mut packet, &mut [])).unwrap_or_default();
                    if !edges.outside {
                        if !down && bound && (!captured || !held) { self.life.during_dispatch(false, true); }
                        self.fold_sent_signals(hwnd);
                    }
                    let surface = edges.surface(|| self.input_surface(hwnd, point, probe, msg, false, crossed));
                    if canvas_route && bound && matches!(surface, Surface::Controls(_)) {
                        self.life.during_dispatch(false, true);
                    }
                    if !edges.outside { self.fold_sent_signals(hwnd); }
                    if self.editors.hold.is_none() && self.cut_packet(hwnd, packet, surface, probe, !crossed) { return true; }
                    if self.text_packet(hwnd, packet, surface, probe) { return true; }
                    self.life.packet_at(packet, surface, edges);
                    self.dirty |= !optical && !self.life.pointing() && !control && (bound || matches!(surface, Surface::Canvas));
                } else if kind == Kind::Up {
                    // Loss may have cleared the binding during preflight. Dispose of the UP,
                    // but do not forget its queued time (also the mouse's native clock).
                    self.life.retire_unrouted(msg.time);
                }
                true
            }
            WM_CHAR if self.text.panel.is_open() => {
                if unsafe { GetFocus() } == hwnd && self.life.close() == Close::Open && !self.life.loss_save_failed() {
                    self.dirty |= self.text.panel.unit(msg.wParam.0 as u16);
                }
                true
            }
            WM_CHAR if self.heading.active() => {
                if unsafe { GetFocus() } == hwnd && self.life.close() == Close::Open && !self.life.loss_save_failed()
                    && self.editors.saving.is_none() && self.editors.finish.is_none() {
                    self.heading.unit(msg.wParam.0 as u16);
                    self.dirty = true;
                }
                true
            }
            WM_CHAR if self.text.enabled() => {
                if unsafe { GetFocus() } == hwnd && self.life.close() == Close::Open && !self.life.loss_save_failed() {
                    self.dirty |= self.text.unit_at(msg.wParam.0 as u16, unsafe { GetTickCount64() });
                }
                true
            }
            WM_CHAR if self.browser.studying() => true,
            WM_CHAR if self.browser.shelf.search.is_some() && self.browser.form.is_none() => {
                if !self.controls_only() && self.life.close() == Close::Open && self.life.lost_strokes() == 0
                    && self.browser.can_change(&mut self.life) && unsafe { GetFocus() } == hwnd
                    && self.browser.shelf.search.as_mut().is_some_and(|s| s.edit(msg.wParam.0 as u16))
                { self.redraw_chrome(hwnd); }
                true
            }
            WM_CHAR if self.browser.form.is_some() && self.life.close() == Close::Open && self.browser.can_change(&mut self.life) => {
                let focused = unsafe { GetFocus() } == hwnd;
                if self.browser.form.as_mut().is_some_and(|f| f.edit_name(msg.wParam.0 as u16, focused)) {
                    self.browser.status = Status::default();
                    if !self.browser.editing_tab() || !self.repair_controls(hwnd, false) { self.redraw_chrome(hwnd); }
                }
                true
            }
            WM_KEYDOWN => self.key(hwnd, msg, probe, enter, terminal),
            WM_TIMER if msg.wParam.0 == WAKE_ID => true,
            _ => false,
        }
    }

    fn key(&mut self, hwnd: HWND, msg: &MSG, probe: PaintProbe,
             enter: &mut Option<FindEnter>, terminal: &mut bool) -> bool {
        let key = msg.wParam.0;
        let repeat = (msg.lParam.0 as usize) & (1usize << 30) != 0;
        let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL.0)) } < 0;
        let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
        self.fold_sent_signals(hwnd);
        self.cancel_after_edit();
        let handoff = ctrl && shift && key == usize::from(VK_Q.0);
        if self.text.panel.is_open() && !self.life.loss_needs_ack() {
            if unsafe { GetFocus() } != hwnd || self.life.close() != Close::Open { return true; }
            if let Some(effect) = self.text.panel.key(key, ctrl) {
                self.format_effect(effect);
                return true;
            }
            return ctrl; // printable keys go only to the panel's WM_CHAR branch
        }
        if ctrl && matches!(key, 89 | 90) && !self.life.loss_needs_ack() && self.life.close() == Close::Open
            && unsafe { GetFocus() } == hwnd && self.insertion_history(key == 89 || shift) { return true; }
        if self.heading.active() && !self.life.loss_needs_ack() {
            if unsafe { GetFocus() } != hwnd || self.life.close() != Close::Open { return true; }
            if self.life.loss_save_failed() && (handoff || key == usize::from(VK_ESCAPE.0)) {
                if !repeat { self.editors.close = true; }
                return true;
            }
            if self.editors.saving.is_some() { return true; }
            self.dirty = true;
            match key {
                27 => {
                    self.heading.cancel(); self.editors.close = false; self.editors.finish = None;
                    if self.editors.empty.take().is_some() { self.editor_notice(TEXT_FAILURE); }
                }
                13 => self.editors.finish = Some(false),
                9 if !self.heading.date_open() => self.editors.finish = Some(true),
                86 if ctrl => self.paste_text(hwnd),
                _ => return self.heading.key(key, ctrl, shift, crate::clipboard_image::sequence()),
            }
            return true;
        }
        if self.text.enabled() && !self.life.loss_needs_ack() && self.life.close() == Close::Open
            && !handoff && unsafe { GetFocus() } == hwnd
        {
            if ctrl && key == 86 && self.text.accepts_paste() { self.paste_text(hwnd); self.dirty = true; return true; }
            let consumed = self.text.key(key, ctrl, shift, crate::clipboard_image::sequence());
            self.dirty |= consumed;
            return consumed; // printable keys still require TranslateMessage -> WM_CHAR
        }
        if key == usize::from(VK_ESCAPE.0) && self.life.loss_needs_ack() && self.navigation.blocks_loss_key() {
            self.loss_title.invalidate();
            return true;
        }
        if handoff {
            if !repeat {
                let _ = self.text.request_handoff(&mut self.life);
                self.dirty |= self.text.warning();
            }
            return true;
        }
        // A loss Esc belongs to the title route, never to Study Done.
        if key != usize::from(VK_ESCAPE.0) || !self.life.loss_needs_ack() {
            if self.browser.studying() {
                if key == usize::from(VK_ESCAPE.0) && !repeat {
                    // GetFocus may deliver sent messages. Its TLS vetoes must still be
                    // pending when we combine them with this dispatch's earlier drains.
                    let focused = self.loss_title_focused(hwnd);
                    if self.life.study_escape_ready(focused, self.navigation.blocks_loss_key()) {
                        self.study(hwnd, crate::demo_ui::study::Command::Done);
                    }
                } else if ctrl && !repeat && key != usize::from(VK_CONTROL.0)
                    && self.browser.can_change(&mut self.life) && self.browser.study_shortcut_hint(&self.navigation)
                { self.redraw_chrome(hwnd); }
                return true;
            }
            if CB.with(|cb| cb.chrome_painted.study_visible()) { return true; }
        }
        if key == usize::from(VK_ESCAPE.0) {
            if !repeat && self.browser.route_escape(&mut self.life, terminal) {
                self.loss_title.invalidate();
                self.redraw_chrome(hwnd);
            }
            return true;
        }
        if self.browser.editing_tab() && key == 0x0d {
            // Stage only a displayed name confirmation. Enter must never
            // confirm deletion, bypass the command fence or submit twice.
            if !repeat && !ctrl && !self.controls_only() && self.life.close() == Close::Open
                && self.life.lost_strokes() == 0 && self.life.idle_for_library() && self.browser.can_change(&mut self.life)
                && unsafe { GetFocus() } == hwnd
            {
                let hit = CB.with(|cb| {
                    let frame = cb.front.get()?;
                    if !frame.authoritative || frame.controls_only || frame.preview || cb.lost() || cb.focus_lost.get()
                        || !cb.chrome_painted.permits(probe, frame.tag, self.life.shown()) { return None; }
                    let scene = cb.chrome.try_borrow().ok()?;
                    let scene = scene.as_ref()?;
                    let index = self.browser.tab_enter(scene)?;
                    cb.chrome_painted.command_index(scene, index, Some(msg.time), || unsafe { GetTickCount64() })?;
                    self.browser.control_hit(scene, index, frame.tag)
                });
                if let Some(hit) = hit { self.life.stage_touch_control(hit); }
            }
            return true;
        }
        if self.browser.editing_tab() && self.browser.form.is_none() { return true; }
        if ctrl && !shift && key == usize::from(b'F') {
            // Never replace a draft or interrupt an ink contact. In particular,
            // Ctrl+F inside Rename is not a request to discard that name.
            if !repeat && !self.controls_only() && !self.navigation.active() {
                let focused = unsafe { GetFocus() } == hwnd;
                let interrupted = CB.with(|cb| cb.destroyed.get() || cb.close.get() || cb.lost()
                    || cb.focus_lost.get() || cb.rebuild.get() || cb.paint_failed.get());
                if !self.browser.find_ready(&mut self.life, focused, interrupted) { return true; }
                self.browser.open_find();
                self.redraw_chrome(hwnd);
            }
            return true;
        }
        if !ctrl && self.browser.shelf.search.is_some() && self.browser.form.is_none()
            && matches!(key, 0x0d | 0x26 | 0x28) // Enter, Up, Down
        {
            if self.controls_only() || self.life.close() != Close::Open || self.life.lost_strokes() != 0
                || !self.browser.can_change(&mut self.life) || unsafe { GetFocus() } != hwnd { return true; }
            if key != 0x0d {
                if let Some(s) = &mut self.browser.shelf.search { s.step(key == 0x28); }
                self.redraw_chrome(hwnd);
            } else if !repeat {
                // No dispatch here. The exact marked row must survive the same
                // final probe, signal drain and single-use gate as a touch tap.
                if let Some(mark) = self.find_enter(hwnd, probe, Some(msg.time)) {
                    self.life.stage_touch_control(mark.hit);
                    *enter = Some(mark);
                }
            }
            return true;
        }
        let shortcut = interaction::pen_shortcut(key, shift);
        let editing = self.browser.pen_open();
        if ctrl && shortcut.is_some() && !CB.with(|cb|
            cb.chrome_painted.shortcut_ready(editing, msg.time, unsafe { GetTickCount64() }))
        { return true; }
        if editing {
            let Some(action) = shortcut else { return false };
            if !ctrl || repeat || self.controls_only() || self.life.close() != Close::Open || self.life.lost_strokes() != 0
                || unsafe { GetFocus() } != hwnd || !self.life.idle_for_library() || !self.browser.can_change(&mut self.life)
            { return true; }
            if matches!(action, Act::CopyInk | Act::CutInk) && self.life.selection.is_none() { return true; }
            if self.allow_pen_action(hwnd, &action, false) {
                match action {
                    Act::History(h) => { let _ = self.life.history(h); }
                    Act::PasteInk => self.paste(hwnd),
                    _ if self.life.selection.is_some() && self.life.idle_for_library() =>
                        action.edit_ink(&mut self.life, crate::clipboard_image::sequence),
                    _ => {}
                }
                self.redraw_chrome(hwnd);
            }
            return true;
        }
        if self.browser.form.is_some() {
            if key == usize::from(b'A') && ctrl && self.browser.can_change(&mut self.life) && unsafe { GetFocus() } == hwnd {
                let tab = self.browser.editing_tab();
                if let Some(form) = self.browser.form.as_mut().filter(|f|!matches!(f.kind,FormKind::Delete(_))) {
                    if tab { form.marked = true; } else { form.text.clear(); }
                }
                self.browser.status = Status::default();
                self.redraw_chrome(hwnd); return true;
            }
            // Ordinary keyboard text only; no clipboard, modal dialog, or nested pump.
            return false;
        }
        if !ctrl { return false; }
        if key == usize::from(b'0') {
            if !repeat && self.life.can_scroll_page() && !self.browser.action_pending {
                if let Some((_, limits)) = self.navigation_canvas() {
                    let exact = self.life.viewport();
                    self.navigation.set_target(limits.reset(exact), exact);
                }
            }
            return true;
        }
        if self.controls_only() {
            if key == usize::from(VK_S.0) {
                if !repeat && self.life.close() == Close::Open && self.browser.can_change(&mut self.life) && !self.browser.list.awaiting_reply() {
                    self.browser.clear_list(self.browser.offset);
                    self.browser.status = Status::default();
                    self.canvas_refusal = None;
                    self.redraw_chrome(hwnd);
                }
                return true;
            }
            return key == usize::from(VK_Z.0) || key == usize::from(VK_Y.0);
        }
        if key == usize::from(VK_S.0) {
            if !repeat {
                self.last_drive = None; // Drain accepted work irrespective of the next offer.
                self.dirty = true;
            }
            return true;
        }
        if !shift && (key == usize::from(b'C') || key == usize::from(b'X')) {
            if !repeat && self.life.selection.is_some() && self.life.idle_for_library()
                && !self.browser.action_pending && self.navigation.target.is_none() && unsafe { GetFocus() } == hwnd
            {
                let seq = crate::clipboard_image::sequence();
                self.life.selection_action(if key == usize::from(b'X') { SelectionAction::Cut(seq) } else { SelectionAction::Remember(seq) });
            }
            return true;
        }
        if key == usize::from(b'V') && !shift {
            if !repeat { self.paste(hwnd); }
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

    fn paste(&mut self, hwnd: HWND) {
        if !self.life.idle_for_edit() || self.life.accepted().next().is_some()
            || self.browser.action_pending || self.navigation.target.is_some() || unsafe { GetFocus() } != hwnd
        { return; }
        let seq = crate::clipboard_image::sequence();
        if self.text.local(seq) {
            // A busy owner must never turn a text paste into an older ink cut.
            if !self.browser.can_open_text() || !self.life.idle_for_library() { return; }
            if let (Some(g), Some(scope)) = (self.geometry, self.life.scope()) {
                let start = self.life.transport().paper().start;
                let right = start.right();
                let x = if right { g.canvas.w - g.metrics.px(20) } else { g.metrics.px(20) };
                let y = g.metrics.px(96).min(g.canvas.h / 3);
                if let Ok(at) = self.life.viewport().to_page(x.into(), y.into()) {
                    if self.text.paste_box(scope, seq, at, right, start.item_bounds(self.life.edit_min())) {
                        self.browser.laser_action(&mut self.life, &Act::TextBox);
                        self.browser.prepare_text();
                        self.life.selection = None;
                        self.dirty = true;
                    }
                }
            }
            return;
        }
        let generation = self.life.desired();
        // Preserve the typed empty/refused distinction before the lifecycle returns a message.
        let mut empty = false;
        let Some(picture) = self.life.paste_or_read_picture(crate::clipboard_image::sequence(), || {
            let picture = crate::clipboard_image::read(hwnd)?;
            empty = picture.is_none();
            Ok(picture)
        }) else { return; };
        let focused = unsafe { GetFocus() } == hwnd;
        self.fold_sent_signals(hwnd);
        if focused && generation == self.life.desired() && self.life.idle_for_edit() {
            match picture {
                Ok(picture) => { self.life.paste(picture); }
                Err(why) => { self.browser.status = Status::paste_error(why, empty); self.redraw_chrome(hwnd); }
            }
        }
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

    fn publish_pen_binding(&self) {
        CB.with(|cb| {
            cb.pen.set(self.life.callback_pen_id());
            cb.text_pen.set(self.text.pen_id().or_else(|| self.editors.pen()).or_else(|| self.cut_pen()).or_else(|| self.cut_veto.pen_id()));
        });
    }

    fn release_capture(&mut self, hwnd: HWND, all: bool) {
        let bound = if all { None } else { self.life.bound() };
        if all { CB.with(|cb| { cb.pen.set(None); cb.pen_down.set(None); cb.text_pen.set(None); }); } else { self.publish_pen_binding(); }
        if bound != Some(Device::Mouse) && (all || !self.text.owns(Device::Mouse) && !self.editors.mouse() && !self.cut_held(CutPointer::Tool(Device::Mouse))) && CB.with(|cb| cb.mouse_capture.replace(false))
            && !CB.with(|cb| cb.destroyed.get()) && unsafe { GetCapture() } == hwnd
        {
            if unsafe { ReleaseCapture() }.is_err() {
                self.capture_fault = true;
                self.frame_message = "Mouse capture release failed";
            }
        }
        // Pen capture is implicit OS capture; we never acquired an application pen capture handle.
    }

    fn finish_wheel_and_list(&mut self, hwnd: HWND) {
        if self.browser.studying() { self.scroll = 0.; return; }
        let normal = !self.controls_only() && self.browser.normal() && self.geometry.is_some_and(|g|
            Geometry::fits_lists(g.metrics, g.client().w, g.client().h));
        let finding = !self.controls_only() && self.browser.shelf.search.is_some();
        if normal && (!self.browser.shelf.bin || self.browser.list.snapshot().is_some()) || self.browser.querying_lists
            || finding || self.browser.querying_search {
            let delta = std::mem::take(&mut self.scroll);
            if !self.browser.action_pending && self.browser.form.is_none() && self.life.scroll_page(delta) {
                self.browser.retire_list();
                self.withdraw_canvas_geometry(hwnd);
                self.dirty = true;
                return;
            }
            // Exactly one request in the same mailbox as actions and recovery.
            if !self.browser.reading_lists() && !self.browser.action_pending
                && self.life.close() == Close::Open && self.life.bound().is_none() && self.life.pending().is_none()
                && self.life.accepted().next().is_none() && !self.navigation.active()
                && self.navigation.target.is_none() && !navigation::preview_visible() {
                let life = &mut self.life;
                if finding && self.browser.send_find(|revision, text, window|
                    life.transport().try_find(revision, text, window)) { return; }
                if !normal { return; }
                self.browser.querying_lists = self.browser.lists.send_next(|revision, query|
                    life.transport().try_library_query(revision, query)).unwrap_or(false);
            }
            return;
        }
        let query = self.browser.query_for(self.controls_only());
        if self.browser.list.finish_dispatch(&mut self.life, &mut self.scroll, query, self.browser.revision,
            self.browser.form.is_some(), self.browser.action_pending)
        {
            // The shared dispatch policy already retired the list and the old paint generation.
            self.withdraw_canvas_geometry(hwnd);
            self.dirty = true;
        }
    }

    fn withdraw_canvas_geometry(&mut self, hwnd: HWND) {
        self.canvas_refusal = None;
        self.browser.query_status = Status::default();
        self.hide(hwnd);
        self.frame_message = "";
    }

    fn probe_presentation(&self, hwnd: HWND) -> PaintProbe {
        let initial = CB.with(|cb| (cb.painted.get(), cb.front.get().map(|f| f.tag), cb.chrome_painted.get()));
        if initial.0.is_none() && initial.2.is_none() { return PaintProbe::default(); }
        let damaged = unsafe { GetUpdateRect(hwnd, None, false) }.as_bool();
        CB.with(|cb| {
            let receipt = cb.painted.get();
            // A reentrant paint may have replaced the observed receipt during the query.
            let front = cb.front.get().map(|frame| frame.tag);
            if (receipt, front, cb.chrome_painted.get()) != initial { return PaintProbe::default(); }
            PaintProbe { receipt, front, damaged }
        })
    }

    fn controls_only(&self) -> bool { self.life.scope().is_none() || self.canvas_refusal.is_some() }

    // A scope switch or internal relayout needs a new full paint. Never use
    // this path for external geometry loss, failed frames or recovery.
    fn wait_for_scene(&mut self, hwnd: HWND) -> bool {
        let scope = self.life.transport().library_version().map(|v| v.scope);
        let Some((g, scope)) = self.geometry.zip(scope).filter(|_| !self.controls_only()
            && self.life.close() == Close::Open && self.life.lost_strokes() == 0) else {
            self.hide(hwnd);
            return true;
        };
        self.withdraw();
        let clear = CB.with(|cb| Waiting::withdraw(
            &mut cb.chrome.borrow_mut(), &mut cb.waiting.borrow_mut(), &cb.chrome_painted, g, scope,
        ));
        // Clear previous-page pixels and highlights promptly. Same-page
        // relayout keeps its old, intact display without another repaint.
        if clear && !invalidate_frame(hwnd, None) {
            self.frame_failure(hwnd, "Cannot refresh the page.");
            return false;
        }
        true
    }

    fn withdraw_content(&self, hwnd: HWND) {
        let keep = CB.with(|cb| cb.chrome.borrow().as_ref().is_some_and(|scene|
            scene.retain_bitmap(self.controls_only(), self.geometry))
            || cb.waiting.borrow().is_some() && !self.controls_only() && self.life.lost_strokes() == 0
                && !self.browser.status.panel().1 && !self.browser.query_status.panel().1);
        if keep { self.withdraw(); } else { self.hide(hwnd); }
    }

    // Keep only display data for Windows damage while waiting on the same page. The
    // front, guide staging and both input receipts are retired before returning.
    fn withdraw(&self) {
        CB.with(|cb| {
            cb.guides.withdraw();
            cb.painted.set(None); cb.chrome_painted.withdraw(); cb.controls_full_paint.set(None);
            cb.motion.set(None);
            cb.front.set(None);
        });
    }

    fn hide(&self, hwnd: HWND) {
        self.withdraw();
        let had_pixels = CB.with(|cb| {
            cb.chrome_painted.clear();
            let held = cb.waiting.take();
            cb.chrome.take().is_some() || held.is_some()
        });
        // Clear even if the front was already withdrawn. Never spin on a failed empty paint.
        if had_pixels { let _ = unsafe { InvalidateRect(Some(hwnd), None, false) }; }
    }

    fn px_per_dip(&self) -> f64 { self.normal_scale / crate::demo_bitmap::BASE_PAGE_SCALE }
    fn pt_per_dip(&self) -> f32 { (self.px_per_dip() / self.life.viewport().scale()) as f32 }

    fn sync_frame(&mut self, hwnd: HWND) {
        if navigation::preview_visible() && self.life.withdraw_failed_snapshot() {
            self.stop_navigation(); self.hide(hwnd); self.frame_message = "Editor unavailable"; return;
        }
        let Some(front) = CB.with(|cb| cb.front.get()) else { return };
        let overlay = self.life.has_local_overlay() || self.life.transport().has_unverified_ink();
        // The exact base has authorized a queued lift. Refresh when it enters transport.
        self.dirty |= !front.preview && overlay && self.life.transport().owner_needs_settlement();
        if Some(front.tag.generation) != self.life.desired() || (front.preview && !overlay && !self.text.has_checkpoint()) {
            if Some(front.tag.generation) == self.life.desired() { self.life.retire_frame(); }
            self.stop_navigation();
            self.withdraw_content(hwnd);
            self.dirty = true;
            self.frame_message = "";
        }
    }

    fn refresh(&mut self, hwnd: HWND) {
        self.browser.sync_laser(&self.life);
        self.last_frame = Some(Instant::now());
        self.dirty = false;
        let mut client = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
            self.frame_failure(hwnd, "Cannot check the window size.");
            return;
        }
        let dpi = window_metrics(hwnd);
        self.normal_scale = dpi.page_scale();
        let width = client.right - client.left;
        let height = client.bottom - client.top;
        let auto = self.geometry.is_none_or(|old| old.metrics != dpi || self.client_size.0 != width);
        self.browser.fit_client(dpi, width, height, auto, self.controls_only());
        if !self.controls_only() { self.text.reserve_canvas(&mut self.browser, dpi, width); }
        let meta = self.life.transport().scroll_frame().and_then(|f| f.heading()).cloned();
        let separate = !self.controls_only() && meta.as_ref().is_some_and(|m| m.top_pt.is_none());
        let Some(geometry) = self.browser.geometry(dpi,width,height,self.controls_only()).and_then(|g| g.with_heading_band(separate)) else {
            self.geometry = None;
            self.frame_failure(hwnd, "Make the window larger.");
            return;
        };
        self.client_size = (width, client.bottom - client.top);
        let returning = if self.browser.pen_open() { None } else { self.pen_view.take() };
        let resized = self.geometry.replace(geometry).is_some_and(|old| old != geometry);
        if resized {
            self.life.resize_or_presentation_lost();
            self.browser.retire_list_for_geometry();
            if !self.wait_for_scene(hwnd) { return; }
            self.canvas_refusal = None;
            self.frame_message = "";
        }
        // Refresh runs after geometry loss has cancelled a live contact. For recovery (no active
        // page) or closing, retry applying the base DPI when the lifecycle next allows a view.
        let start = self.life.transport().library_version().map(|v| v.start).unwrap_or_default();
        let opening = self.life.scope() != self.editors.opening && meta.is_some();
        if self.life.scope().is_some() && (opening || resized || self.page_dpi != dpi || self.navigation.restore.is_some()
            || self.navigation.view_left != geometry.canvas.x || self.navigation.start != start
            || self.navigation.canvas_width != f64::from(geometry.canvas.w))
        {
            let old = self.life.viewport();
            let scale = dpi.rescale_page(self.page_dpi, old.scale());
            let limits = Limits::new(geometry.canvas.w, geometry.canvas.h, self.normal_scale)
                .with_shelf(geometry.canvas.x).with_content(self.life.scroll_min()).with_heading(self.life.heading_top()).with_writing(self.life.has_writing());
            // A temporary right-edge crop is not a new bookmark. Restore the
            // exact pan (even past a short right-starting sheet) at like size.
            let viewport = returning.filter(|(g, _)| *g == geometry && start == self.navigation.start)
                .map_or_else(|| self.navigation.reflow(limits, old, scale, start), |(_, view)| view);
            let viewport = if opening && viewport.scroll_y_pt() == 0. && self.life.heading_top().is_some() {
                limits.for_start(start).page_jump(viewport,crate::view_navigation::Jump::Top,None,start)
            } else { viewport };
            if self.life.apply_layout(viewport, geometry.canvas.w as u32, geometry.canvas.h as u32) {
                if opening { self.editors.opening = self.life.scope(); }
                self.life.pixels_per_dip = f64::from(dpi.dpi()) / 96.;
                self.page_dpi = dpi;
                if let Some(message) = self.navigation.applied(limits, start) {
                    self.browser.status = Status::Info(message);
                }
            } else if self.navigation.view_left != geometry.canvas.x {
                self.dirty = true;
                return;
            }
        }
        let (width, height) = (geometry.canvas.w as u32, geometry.canvas.h as u32);
        if width > MAX_DIMENSION || height > MAX_DIMENSION
            || u64::from(width) * u64::from(height) > (MAX_FRAME_BYTES / 4) as u64
        { self.frame_failure(hwnd, "Make the window smaller."); return; }
        let canvas = geometry.canvas;
        if let Some(why) = self.canvas_refusal {
            self.paint_controls(hwnd, geometry, Some(why));
            return;
        }
        let Some(scope) = self.life.scope() else {
            self.paint_controls(hwnd, geometry, None);
            return;
        };
        if self.browser.measured != Some(dpi) {
            let Ok(widths) = panel::measure(hwnd,dpi,&Lists::from_owner(&self.browser.lists),self.browser.position.as_ref()) else {
                self.frame_failure(hwnd, "Cannot measure labels. Try resizing.");
                return;
            };
            self.browser.widths = widths;
            self.browser.measured = Some(dpi);
        }
        let Some(generation) = self.life.desired() else { return };
        let Some(palette) = self.life.transport().library_version().map(|v| v.palette.clone()) else { return };
        let paper = self.life.transport().paper();
        let query = Visible { scope, generation, viewport: self.life.viewport(), width, height };
        crate::picture::Follow::select(&mut self.imported, &mut self.life, query);
        let a4 = self.pdf.mode == nightink::export_layout::ExportMode::A4;
        if self.browser.page_cuts && !self.browser.studying() && self.life.bound().is_none()
            && self.life.pending().is_none() && !self.life.has_local_overlay() && !self.life.transport().has_unverified_ink() {
            let result = self.life.transport().visible_frame(query).and_then(|frame| frame.overview());
            let failed = matches!(&result, Some(Err(_))) || matches!(&result, Some(Ok(map)) if map.truncated());
            self.browser.cuts_ready(result.is_some(), failed);
        }
        let left_out = self.life.transport().page_guides(query).is_some_and(|g| g.title_left_out());
        if let Some(page) = &meta { self.browser.heading_export(page.export,left_out); }
        let study = self.browser.study.as_ref();
        let cuts = self.browser.page_cuts && study.is_none();
        let outline = if study.is_some() { None } else { self.life.selection_box(self.pt_per_dip()) };
        let room = self.life.room_preview(query, paper, self.pt_per_dip());
        let editing = self.life.editing_overlay();
        let erased = self.life.erase_preview(query);
        let px = self.px_per_dip();
        if self.text.ruler_usable(false) {
            if let Some(r) = &mut self.life.ruler { r.fit(width.into(), height.into(), px); }
        }
        let busy = self.life.bound().is_some() || self.life.pending().is_some() || self.life.close() != Close::Open;
        let pen = self.life.live_pen();
        let mut tail = None;
        let mut text_preview = false;
        let result = CB.with(|cb| {
            let Ok(mut bitmap) = cb.bitmap.try_borrow_mut() else { return Snapshot::Rejected };
            bitmap.ruler = self.life.ruler.filter(|_| self.text.ruler_usable(study.is_some()));
            let shown = if a4 { cb.guides.shown_rows(query) } else { GuideRows::default() };
            let compound = self.life.compound_drag();
            self.life.snapshot(|port, preview, following| {
                bitmap.paper = paper;
                bitmap.px_per_dip = px;
                port.images(false).clone_into(&mut bitmap.images);
                if let Some(frame) = port.visible_frame(query) {
                    self.heading.prepare(query,geometry,frame,cuts,&mut bitmap);
                } else if let Some(frame) = port.scroll_frame().filter(|f| f.tag.spec.viewport == query.viewport) {
                    self.heading.prepare(query,geometry,frame,cuts,&mut bitmap);
                } else { bitmap.clear_heading(); }
                let transient = preview.is_some() || editing;
                let frozen = busy || transient || port.has_unverified_ink();
                let ready = if frozen { None } else { port.page_guides(query) };
                // Keep the last painted paper fixed under an active contact. During planning,
                // only the same scope and viewport may retain an older, explicitly pending layer.
                let drag = self.cut_pull.as_ref().filter(|p| cuts && !frozen && p.scope == query.scope
                    && ready.is_some_and(|g| g.same_plan(&p.plan)));
                let rows = if let Some((p,d)) = drag.and_then(|p| p.preview(query.viewport).map(|d| (p,d))) {
                    GuideRows::drag_cuts(&p.plan, query.viewport, height, px, d)
                } else if frozen || cuts && ready.is_none() && shown.showing_cuts() {
                    shown.clone()
                } else {
                    GuideRows::for_display(ready, query.viewport, height, px, cuts, self.pdf.mode)
                };
                let awaiting = a4 && (ready.is_none() && (cuts || rows.is_empty()) || self.browser.finding_cuts());
                let exact = port.try_snapshot(query, |actual, strokes| {
                    query.exact(actual, strokes, |current| {
                        // Only the exact path may produce an authoritative text frame.
                        self.text.visible_overlay(&mut bitmap, query.viewport, height);
                        if let Some(study) = study {
                            study.prepare(&mut bitmap, width, height, query.viewport, current, &rows)?;
                            bitmap.publish_prepared();
                            return Ok((true, false, false, rows, awaiting));
                        }
                        if let Some(pull) = room {
                            bitmap.render_room(width, height, query.viewport, current, &rows, pull, px)?;
                            return Ok((false, true, false, rows, awaiting));
                        }
                        // This is the ordinary A/B raster, once: the guides are background rows.
                        let (overlay, rest) = crate::demo_lifecycle::exact_overlays(preview, following);
                        // Never cover paper, rules or pictures. An over-limit preview falls
                        // back to the untouched page, not a refusal of the committed frame.
                        let drawn = erased.as_ref().is_some_and(|ink| {
                            let strokes: Vec<_> = ink.iter().map(|i| i.stroke()).collect();
                            bitmap.render_with_preview(width, height, query.viewport, &strokes, None, &[], &rows).is_ok()
                        });
                        if !transient && matches!(outline, Some((_, false))) {
                            bitmap.raster_selected(width, height, query.viewport, current, &rows)?;
                            bitmap.publish_prepared();
                        } else if compound {
                            // A compound draft fits as a whole or falls back to the untouched
                            // page, never the first stroke alone as for queued handwriting.
                            let all: Vec<_> = current.iter().copied().chain(overlay).chain(rest.iter().copied()).collect();
                            if bitmap.render_with_preview(width, height, query.viewport, &all, None, &[], &rows).is_err() {
                                bitmap.render_with_preview(width, height, query.viewport, current, None, &[], &rows)?;
                            }
                        } else if !drawn && outline.is_none() && !editing && (pen.is_some() || !transient && overlay.is_none()) {
                            tail = bitmap.render_pen(query, pen, false, current, overlay, rest, &rows)?;
                        } else if !drawn {
                            bitmap.render_with_preview(width, height, query.viewport, current, overlay, rest, &rows)?;
                        }
                        Ok((!transient, transient, false, rows, awaiting))
                    })
                });
                if study.is_some() || !matches!(exact, Snapshot::Pending) { return exact; }
                if preview.is_none() && !editing && following.is_empty() {
                    if let Some(result) = self.text.checkpoint_preview(port, query, &mut bitmap, |bitmap, ink| {
                        bitmap.render_with_preview(width, height, query.viewport, ink, None, &[], &shown)
                    }) {
                        text_preview = true;
                        return Snapshot::Ready(Some(result.map(|_| (false, true, true, shown, false))));
                    }
                }
                match port.try_unverified(query, preview, |base, overlay| {
                    if pen.is_some() && outline.is_none() && !editing {
                        tail = bitmap.render_pen(query, pen, true, base, Some(overlay), following, &shown)?;
                        Ok(())
                    } else {
                        bitmap.render_with_preview(width, height, query.viewport, base, Some(overlay), following, &shown)
                    }
                })
                {
                    Some(result) => Snapshot::Ready(Some(result.map(|_| (false, true, true, shown, false)))),
                    None => Snapshot::Pending,
                }
            })
        });
        match result {
            Snapshot::Pending | Snapshot::Ready(None) => { self.dirty = true; self.frame_message = ""; }
            Snapshot::Rejected if self.life.withdraw_failed_snapshot() => {
                self.stop_navigation();
                self.release_capture(hwnd, false);
                self.hide(hwnd);
                self.frame_message = "Editor unavailable";
            }
            Snapshot::Rejected => self.refuse_canvas(hwnd, geometry, "Page cannot be displayed safely"),
            Snapshot::Ready(Some(Err(BitmapError::WorkLimit | BitmapError::SampleLimit))) =>
                self.refuse_canvas(hwnd, geometry, "Too much ink to show this page."),
            Snapshot::Ready(Some(Err(_))) => self.refuse_canvas(hwnd, geometry, "Could not display the page."),
            Snapshot::Ready(Some(Ok((authoritative, preview, waiting_fresh, rows, awaiting)))) => {
                let Some(raster) = self.raster.checked_add(1) else {
                    self.frame_failure(hwnd, "Cannot refresh the page.");
                    return;
                };
                self.raster = raster;
                // A non-ink overlay keeps the exact underlying Down proof for this bound gesture.
                // The overlay itself never creates a paint receipt.
                if !self.life.editing_overlay() { self.life.transport().revoke_presentation(); }
                // A held text write wakes on the next key or receipt, not every raster slot.
                self.dirty |= waiting_fresh && !(text_preview && self.text.saving());
                // Display hint only. The PDF gate rechecks the exact settled frame.
                let unsaved = self.life.pending().is_some() || self.life.accepted().next().is_some();
                self.browser.paper_hints = self.life.transport().visible_frame(query)
                    .map(|frame| frame.paper_hints).unwrap_or_default();
                // Only an accepted page change or settled edit may change
                // this indicator, never a partial preview under the pen.
                if authoritative && !unsaved && self.life.bound().is_none() {
                    self.browser.has_manual_cuts = self.life.transport().scroll_frame()
                        .is_some_and(|frame| frame.paper_hints.has_manual_cuts);
                }
                self.browser.picture_available = authoritative && !self.life.save_failed() && !unsaved
                    && !self.life.has_local_overlay() && !self.life.transport().has_unverified_ink()
                    && self.life.transport().scroll_frame().is_some_and(crate::bridge_port::picture_content);
                let damage = CB.with(|cb| {
                    if !waiting_fresh { self.life.paint_selection(&mut cb.bitmap.borrow_mut(), query, outline, px); }
                    cb.painted.set(None);
                    let previous = cb.chrome.take();
                    cb.controls_full_paint.set(None);
                    let waiting = Waiting::take_for_frame(&mut cb.waiting.borrow_mut(), &cb.paint_fence, generation);
                    let mut scene = self.browser.scene_with_shape(geometry, self.pdf.mode, Some(&palette), paper, self.life.eraser,
                        self.life.lasso, self.life.shape, self.life.selection.as_ref().map(|s| s.ids.as_slice()), self.life.lost_strokes(), None);
                    scene.mark_ruler(self.life.ruler.is_some());
                    if paper.paper_guides().divider_x_pt.is_some()
                        && (!authoritative || busy || self.life.save_failed() || self.life.transport().has_unverified_ink())
                    { scene.disable_study(); }
                    self.browser.stabilize(&mut scene, previous.as_ref().or_else(|| waiting.as_ref().map(|w| &w.0)));
                    self.browser.bind_loss(&mut scene, &self.life);
                    if authoritative { scene.selection_menu(&self.life, &palette, outline); }
                    if (authoritative || text_preview) && self.life.lost_strokes() == 0 {
                        self.text.page_controls(&mut scene, query.viewport, &palette);
                        self.heading.controls(&mut scene,self.editors.pane.bounds,self.editors.pane.expected);
                    }
                    if let Some(pull) = self.cut_pull.as_ref().filter(|p| authoritative && cuts && p.scope == scope && !busy) {
                        scene.cut_menu(pull, query.viewport, paper.start.right());
                    }
                    if self.life.lost_strokes() == 0 { self.text.decorate(&mut scene, &self.heading, paper); }
                    else { self.text.panel.close(); }
                    // Floating controls are painted on top of the bitmap.
                    if scene.cells_over(canvas).any(|c| !c.floating_message(geometry)) { tail = None; }
                    *cb.chrome.borrow_mut() = Some(scene);
                    let tag = PaintTag { generation, raster };
                    if authoritative { self.life.stage_ruler(tag); }
                    let guide_key = authoritative.then_some(GuideKey { view: query, tag });
                    if let Some(key) = guide_key { cb.guides.stage(key, rows, awaiting); }
                    else { cb.guides.withdraw(); }
                    cb.front.set(Some(Frame { tag, preview, authoritative, canvas, controls_only: false, guide_key,
                        outline: outline.map(|(r, _)| r) }));
                    cb.chrome_painted.set(previous.as_ref().zip(cb.chrome.borrow().as_ref()))
                });
                // Limit only preview damage on an unchanged panel. Other pending
                // damage remains in the Windows update region. No receipt is minted.
                let damage = match (damage, tail) {
                    (Some(_), Some(d)) if preview => Some(Box2 { x: canvas.x + d.x, y: canvas.y + d.y, ..d }),
                    _ => damage,
                };
                if !invalidate_frame(hwnd, damage) {
                    self.frame_failure(hwnd, "Cannot refresh the page.");
                } else if preview && pen.is_some() {
                    // WM_PAINT normally waits behind queued input. All borrows
                    // are released; use the same guarded paint callback immediately.
                    let _ = unsafe { windows::Win32::Graphics::Gdi::UpdateWindow(hwnd) };
                }
            }
        }
    }

    /// One tiny synchronous background-row presentation, never a WM_PAINT request. This does
    /// not invalidate or regenerate the already-proved canvas and never touches an input receipt.
    fn refresh_late_guides(&mut self, hwnd: HWND) {
        if !self.life.idle_for_edit() || self.life.has_local_overlay() || self.life.accepted().next().is_some()
            || self.life.transport().has_unverified_ink() { return; }
        let Some(frame) = CB.with(|cb| cb.front.get()) else { return };
        let Some(key) = frame.guide_key else { return };
        if !frame.authoritative || frame.preview || frame.controls_only
            || self.life.scope() != Some(key.view.scope) || self.life.desired() != Some(key.tag.generation)
            || self.life.viewport() != key.view.viewport
            || !CB.with(|cb| cb.guides.awaiting(key) && cb.chrome_painted.get() == Some(key.tag)) { return; }
        if self.browser.page_cuts && !self.browser.studying() {
            // Labels belong *under* ink, so the one-row late patch is not applicable.
            // Schedule one ordinary frame only once the exact ticket settles, even on error.
            if !self.navigation.active() && !self.navigation.holding_control()
                && self.life.transport().visible_frame(key.view).and_then(|f| f.overview()).is_some() {
                self.dirty = true;
            }
            return;
        }
        let Some(plan) = self.life.transport().page_guides(key.view).cloned() else { return };
        // Genuine damage stays with WM_PAINT. We neither create it nor bypass its input gates.
        if unsafe { GetUpdateRect(hwnd, None, false) }.as_bool() { return; }
        let still_exact = |cb: &Callbacks| cb.front.get().and_then(|f| f.guide_key) == Some(key)
            && cb.chrome_painted.get() == Some(key.tag) && !cb.destroyed.get()
            && !cb.lost() && !cb.rebuild.get() && !cb.close.get() && !cb.paint_failed.get();
        let rows = GuideRows::from_plan(&plan, key.view.viewport, key.view.height);
        let patch = CB.with(|cb| {
            if !still_exact(cb) || !cb.guides.begin_late(key, true) { return None; }
            cb.bitmap.try_borrow().ok()?.front()?.late_guide_patch(&rows)
        });
        // The floating controls are not part of the underlying page bitmap.
        let popup = CB.with(|cb| cb.chrome.borrow().as_ref().and_then(|scene| {
            scene.cells_over(frame.canvas).map(|c| (c.rect.y, c.rect.y + c.rect.h))
                .reduce(|(a, b), (y, end)| (a.min(y), b.max(end)))
        }));
        let mut copied = GuideRows::default();
        if let Some(patch) = patch.filter(|p| p.rows().next().is_some()) {
            // No RefCell borrow crosses the native boundary. A sent message or genuine reentrant
            // paint may veto the optional copy, without interfering with ordinary painting.
            let continuing = || CB.with(|cb| still_exact(cb) && cb.guides.continuing(key));
            if continuing() {
                let hdc = unsafe { GetDC(Some(hwnd)) };
                if !hdc.0.is_null() {
                    if canvas_clip_covered(hdc, frame.canvas) {
                        let rows = patch.rows().filter(|(y, _)| popup.is_none_or(|(top, bottom)| {
                            let y = frame.canvas.y + *y as i32;
                            y < top || y >= bottom
                        }));
                        copied = copy_late_rows(rows, continuing,
                            |y, bytes| present_guide_row(hdc, frame.canvas, y, bytes));
                    }
                    if unsafe { ReleaseDC(Some(hwnd), hdc) } != 1 { copied = GuideRows::default(); }
                }
            }
        }
        CB.with(|cb| {
            let Ok(mut bitmap) = cb.bitmap.try_borrow_mut() else { cb.guides.defer();
                cb.guides.finish_late(key, GuideRows::default()); return };
            if !still_exact(cb) { cb.guides.defer(); }
            if cb.guides.finish_late(key, copied.clone()) {
                bitmap.commit_late_guides(&copied);
                if !copied.is_empty() { cb.laser_damage.set(true); }
            }
        });
    }

    // Display patches only, never a new page receipt. No renderer request, page
    // mutation, or write to the bitmap used by previews, copies and exports.
    fn refresh_laser(&mut self, hwnd: HWND) {
        use crate::demo_lifecycle::laser::paint::Projection;
        if !self.life.laser.visible() && self.laser_layer.empty() { return; }
        let Some(frame) = CB.with(|cb| cb.front.get()).filter(|f| !f.controls_only) else {
            // No page is presented. A replacement gets a full paint.
            self.laser_layer = Default::default();
            return;
        };
        // No pointing over ink in progress. Cleanup may use that same
        // finished preview, never an old snapshot of the writing underneath.
        if frame.preview && self.life.laser.visible() { return; }
        let canvas = frame.canvas;
        let preview = CB.with(|cb| cb.motion.get());
        let view = frame.guide_key.map_or_else(|| self.life.viewport(), |k| k.view.viewport);
        let pose = Projection { view, preview, dpi: self.px_per_dip() as f32,
            width: canvas.w, height: canvas.h };
        let Some(paper) = CB.with(|cb| cb.bitmap.borrow().front().map(|b| b.paper_rgb)) else { return };
        let ink_first = self.life.bound().is_some() && !self.life.pointing() && !self.life.bound_to_control();
        if ink_first && navigation::motion_queued(hwnd) { return; }
        self.laser_layer.sync(&self.life.laser, pose, paper);
        if CB.with(|cb| cb.laser_damage.take()) { self.laser_layer.refresh(); }
        if !self.laser_layer.pending() || unsafe { GetUpdateRect(hwnd, None, false) }.as_bool() { return; }
        let current = || CB.with(|cb| cb.front.get().is_some_and(|f| f.tag == frame.tag)
            && cb.motion.get() == preview && !cb.destroyed.get() && !cb.rebuild.get() && !cb.paint_failed.get());
        if !current() { return; }
        let hdc = unsafe { GetDC(Some(hwnd)) };
        if hdc.0.is_null() {
            self.laser_layer = Default::default();
            self.life.laser.clear();
            let _ = invalidate_frame(hwnd, Some(canvas));
            return;
        }
        let mut failed = false;
        self.laser_layer.draw(&self.life.laser, ink_first, |r, bytes| CB.with(|cb| {
            current() && cb.bitmap.borrow().front().is_some_and(|b| pose.read(b, r, bytes))
        }), |r, bytes| {
            if !current() { return false; }
            let client = Box2 { x: canvas.x + r.x, y: canvas.y + r.y, ..r };
            // Never obscure a floating control. A fresh canvas paint re-arms
            // these tiles when the control leaves.
            if CB.with(|cb| cb.chrome.borrow().as_ref().is_some_and(|scene| scene.cells_over(client).next().is_some())) {
                return true;
            }
            failed = copy_pixels(hdc, client, bytes, false).is_err();
            !failed
        });
        if unsafe { ReleaseDC(Some(hwnd), hdc) } != 1 || failed {
            // Fall back once to the normal WM_PAINT copy. Never keep trying
            // to present an optional pointer over a failed display.
            self.laser_layer = Default::default();
            self.life.laser.clear();
            if current() { let _ = invalidate_frame(hwnd, Some(canvas)); }
        }
    }

    fn refuse_canvas(&mut self, hwnd: HWND, geometry: Geometry, why: &'static str) {
        if self.browser.studying() {
            // No current focus proof here; Esc may belong to a loss instead.
            self.frame_failure(hwnd, "Cannot show this view. Try resizing.");
            return;
        }
        // The extra exposed area may exceed the page budget. Give it back
        // before trying any fallback that would move or rescale the page.
        if !self.text.needs_strip(geometry.metrics, geometry.client().w) && self.life.can_scroll_page()
            && !self.life.transport().has_unverified_ink() && self.browser.shrink_canvas(geometry) {
            self.redraw_chrome(hwnd);
            return;
        }
        // A wider client or different monitor may expose more strokes than the last
        // zoomed slice. Try the normal opening view before declaring a page unavailable.
        let normal = interaction::normal_view(geometry, self.normal_scale);
        if self.life.viewport() != normal && self.life.can_scroll_page() && self.life.set_viewport(normal) {
            self.hide(hwnd);
            self.dirty = true;
            return;
        }
        self.life.resize_or_presentation_lost();
        self.release_capture(hwnd, false);
        self.hide(hwnd);
        self.scroll = 0.0;
        // Even a same-revision action can consume the owner's last proof. Enter fallback with
        // a fresh list request, never with the cached rows from the preceding canvas scene.
        self.browser.clear_list(self.browser.offset);
        self.browser.moving = None;
        self.canvas_refusal = Some(why);
        if geometry.panel.w == 0 {
            // The controls-only list must have real client space before it is painted.
            self.browser.strip = false;
            self.browser.listed = Some(true);
            self.geometry = None;
            self.dirty = true;
        } else { self.paint_controls(hwnd, geometry, Some(why)); }
    }

    fn paint_controls(&mut self, hwnd: HWND, geometry: Geometry, unavailable: Option<&'static str>) {
        let Some(generation) = self.life.desired() else { return };
        let Some(raster) = self.raster.checked_add(1) else {
            self.frame_failure(hwnd, "Cannot refresh the page.");
            return;
        };
        let tag = PaintTag { generation, raster };
        self.life.transport().revoke_presentation();
        let authoritative = !self.browser.action_pending && !self.browser.list.awaiting_reply()
            && self.browser.list.proof().is_some_and(|proof| self.life.transport().stage_recovery_presentation(tag, proof));
        self.raster = raster;
        CB.with(|cb| {
            cb.painted.set(None);
            cb.chrome_painted.set(None);
            cb.waiting.take();
            let mut scene = self.browser.scene_with_shape(geometry, self.pdf.mode, None, Look::default(),
                self.life.eraser, self.life.lasso, None, None, self.life.lost_strokes(), unavailable);
            self.browser.bind_loss(&mut scene, &self.life);
            *cb.chrome.borrow_mut() = Some(scene);
            cb.controls_full_paint.set(authoritative.then_some(tag));
            cb.guides.withdraw();
            cb.front.set(Some(Frame { tag, preview: false, authoritative, canvas: geometry.canvas, controls_only: true, guide_key: None, outline: None }));
        });
        if !unsafe { InvalidateRect(Some(hwnd), None, false) }.as_bool() { self.frame_failure(hwnd, "Cannot invalidate library controls"); }
    }

    fn frame_failure(&mut self, hwnd: HWND, why: &'static str) {
        self.browser.pause_backup();
        self.stop_navigation();
        self.life.resize_or_presentation_lost();
        self.release_capture(hwnd, false);
        // Renderer still owns its last good bitmap; never show an old input mapping or cancelled draft.
        self.hide(hwnd);
        self.frame_message = why;
    }

    fn loss_signals_clear(&self) -> bool {
        !self.modal_disabled && CB.with(|cb| {
            !cb.destroyed.get() && !cb.close.get() && !cb.lost() && !cb.focus_lost.get()
                && !cb.rebuild.get() && !cb.paint_failed.get() && !cb.title_interrupted.get()
                && !cb.modal_gate.get().disabled() && !cb.cancel_dialog.get()
                && cb.touch_losses.get().iter().all(|&id| id == 0)
        })
    }

    // Query before reading TLS: the call can deliver sent messages. No paint dependency.
    fn loss_title_focused(&self, hwnd: HWND) -> bool {
        let focused = unsafe { GetFocus() } == hwnd;
        focused && self.loss_signals_clear()
    }

    fn caption_current() -> bool { CB.with(|cb| cb.caption.get().current()) }

    fn write_caption(&mut self, hwnd: HWND, wide: &[u16]) -> bool {
        CB.with(|cb| cb.caption.set(crate::demo_lifecycle::CaptionWrite::begin(
            hwnd.0 as usize, &mut self.loss_title)));
        let ok = unsafe { SetWindowTextW(hwnd, PCWSTR(wide.as_ptr())) }.is_ok();
        CB.with(|cb| {
            let end = cb.caption.get().ended(ok);
            cb.caption.set(end);
            end.current()
        })
    }

    fn message_hold(&self) -> bool {
        self.dragging_cut() || self.life.message_hold(self.text.pen_id())
    }

    fn text_warning(&self) -> Option<&'static str> {
        if self.heading.active() && self.life.loss_save_failed() {
            return Some("Heading save unconfirmed. Ctrl+Shift+Q for options.");
        }
        crate::demo_lifecycle::Messages::text_warning(self.text.unsaved(), self.life.loss_save_failed(),
            self.controls_only(), self.text.warning())
    }

    fn status(&mut self, hwnd: HWND) {
        if !Self::caption_current() {
            self.title.clear();
            self.loss_title.invalidate();
        }
        let interrupted = CB.with(|cb| cb.title_interrupted.replace(false));
        if interrupted { self.interrupt_loss_commands(); }
        if self.message_hold() {
            self.loss_title.invalidate();
            return;
        }
        if CB.with(|cb| cb.caption_settings.take()) { colour_caption(hwnd); }
        // No current OK paint proof here. Advertise only the independent caption route;
        // a menu, occupied gesture or unsafe restore must not leave an armed prompt.
        let escape = !interrupted && !self.navigation.blocks_loss_key() && self.life.settled_loss().is_some()
            && self.browser.loss_route(&mut self.life).is_some() && self.loss_title_focused(hwnd);
        let readiness = if self.capture_fault { "Mouse input blocked." }
            else if let Some(why) = self.canvas_refusal { why }
            else if self.life.is_current() { "" } else { self.frame_message };
        let (library, advice) = self.browser.library_caption(escape);
        let (title, target) = self.life.warning_caption(readiness, library, self.text_warning(), advice);
        let now = if target.is_some() { unsafe { GetTickCount64() } } else { 0 };
        if !self.loss_title.prepare(self.title != title, target, now) { return; }
        if CB.with(|cb| cb.destroyed.get()) { return; }
        let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
        let ok = self.write_caption(hwnd, &wide);
        if ok { self.title = title; }
        if let Some(id) = target {
            let after = if ok && self.loss_title_focused(hwnd) { self.life.settled_loss() } else { None };
            self.loss_title.published(id, ok, after, unsafe { GetTickCount64() });
        }
        if !Self::caption_current() {
            self.title.clear();
            self.loss_title.invalidate();
        }
    }
}

fn retire_receipt(action: ReceiptAction) {
    if let ReceiptAction::Retire(tag) = action {
        CB.with(|cb| { if cb.painted.get() == Some(tag) { cb.painted.set(None); } });
    }
}

const INITIAL_WIDTH: i32 = 1136;

fn colour_caption(hwnd: HWND) {
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_COLOR_DEFAULT};
    let attrs = [DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR];
    let inactive = CB.with(|cb| cb.caption_inactive.get());
    crate::demo_ui::painter::caption_colours(crate::system_prefs::high_contrast(), inactive, DWMWA_COLOR_DEFAULT,
        |i, value| unsafe {
            // All three attributes take four bytes (BOOL or COLORREF).
            DwmSetWindowAttribute(hwnd, attrs[i], std::ptr::addr_of!(value).cast(), size_of::<u32>() as u32).is_ok()
        });
}

fn open_window() -> Result<HWND, &'static str> {
    if CB.with(|cb| cb.used.replace(true)) { return Err("One demo window per thread"); }
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .map_err(|_| "DPI context unavailable")?;
    let module = unsafe { GetModuleHandleW(PCWSTR::null()) }.map_err(|_| "Module handle unavailable")?;
    let instance = HINSTANCE(module.0);
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.map_err(|_| "Cursor unavailable")?;
    let class = w!("NightInk.CpuDemo.2");
    // MAKEINTRESOURCEW(1): shared class icon, also used for the caption and task switcher.
    // Source-only builds without the release resource still get the system default.
    let icon = unsafe { LoadIconW(Some(instance), PCWSTR(1usize as *const u16)) }.unwrap_or_default();
    let kind = WNDCLASSW {
        hIcon: icon,
        lpfnWndProc: Some(window_proc), hInstance: instance, hCursor: cursor, lpszClassName: class,
        ..Default::default()
    };
    if unsafe { RegisterClassW(&kind) } == 0 { return Err("RegisterClassW failed"); }
    let hwnd = unsafe {
        CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("Davaat"), WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT, CW_USEDEFAULT, INITIAL_WIDTH, 780, None, None, Some(instance), None)
    }.map_err(|_| "CreateWindowExW failed")?;
    colour_caption(hwnd);
    fit_initial_window(hwnd);
    if unsafe { SetTimer(Some(hwnd), WAKE_ID, crate::view_navigation::NAV_MS, None) } == 0 {
        let _ = unsafe { DestroyWindow(hwnd) };
        return Err("SetTimer failed");
    }
    Ok(hwnd)
}

fn window_metrics(hwnd: HWND) -> Metrics { Metrics::new(unsafe { GetDpiForWindow(hwnd) }) }

fn fit_initial_window(hwnd: HWND) {
    // The creation monitor is known only after CreateWindowExW. Resize the still-hidden window
    // in physical pixels and keep it within that monitor's working area.
    let metrics = window_metrics(hwnd);
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let mut current = RECT::default();
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() || unsafe { GetWindowRect(hwnd, &mut current) }.is_err() { return; }
    let work = info.rcWork;
    let w = metrics.px(INITIAL_WIDTH).min(work.right - work.left);
    let h = metrics.px(780).min(work.bottom - work.top);
    if w <= 0 || h <= 0 { return; }
    let x = current.left.clamp(work.left, work.right - w);
    let y = current.top.clamp(work.top, work.bottom - h);
    let _ = unsafe { SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE) };
}

fn record_pen_boundary(hwnd: HWND, wparam: WPARAM, kind: SentPenKind) {
    let id = demo_input::pointer_id(wparam);
    let _ = CB.try_with(|cb| {
        // Independent, sticky paths: a sent signal may match the existing binding, the retrieved
        // candidate, or both. The candidate must never masquerade as an admitted binding.
        if matches!(kind, SentPenKind::CaptureChanged | SentPenKind::Up) && cb.text_pen.get() == Some(id) {
            cb.text_pen_loss.set(Some(id));
        }
        if pen_callback_loss(cb.pen.get(), id) {
            if matches!(kind, SentPenKind::CaptureChanged) { cb.capture_lost.set(true); }
            else { cb.loss.set(true); }
        }
        if let Some((candidate_window, mut veto)) = cb.pen_down.get() {
            veto.observe(candidate_window == hwnd, kind, id);
            cb.pen_down.set(Some((candidate_window, veto)));
        }
    });
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Preserve default focus/activation. Apply the caption on the owner loop,
    // after any pen contact has finished, never inside this callback.
    if matches!(msg, WM_ACTIVATE | WM_SETTINGCHANGE) {
        let _ = CB.try_with(|cb| {
            if msg == WM_ACTIVATE { cb.caption_inactive.set(wparam.0 as u32 & 0xffff == WA_INACTIVE); }
            cb.caption_settings.set(true);
        });
    }
    match msg {
        WM_SETTINGCHANGE => {
            let _ = CB.try_with(|cb| { cb.animation_settings.set(true); cb.keyboard_settings.set(true); });
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_SETTEXT => {
            let _ = CB.try_with(|cb| cb.caption.set(cb.caption.get().observed(hwnd.0 as usize)));
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_PAINT => paint(hwnd),
        WM_ERASEBKGND => return LRESULT(1),
        WM_ENABLE => {
            let _ = CB.try_with(|cb| {
                cb.title_interrupted.set(true);
                let mut gate = cb.modal_gate.get();
                gate.enabled(wparam.0 != 0, unsafe { GetTickCount64() });
                cb.modal_gate.set(gate);
            });
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_CLOSE => { let _ = CB.try_with(|cb| {
            if !cb.text_prompt.get().is_some_and(|p| p.open) { cb.close.set(true); }
        }); },
        // Preserve the existing shutdown veto. Never leave a modal picker
        // waiting for an owner which is trying to close.
        WM_QUERYENDSESSION => { let _ = CB.try_with(|cb| {
            cb.title_interrupted.set(true);
            cb.cancel_dialog.set(true);
        }); },
        WM_DESTROY => {
            navigation::detach();
            let _ = CB.try_with(|cb| cb.destroyed.set(true));
            unsafe { PostQuitMessage(0) };
        }
        WM_KILLFOCUS | WM_CANCELMODE | WM_MOVE => { let _ = CB.try_with(|cb| {
            if msg == WM_MOVE { cb.pen_display_epoch.set(cb.pen_display_epoch.get().wrapping_add(1)); }
            cb.loss.set(true); cb.focus_lost.set(true);
        }); },
        WM_ACTIVATEAPP if wparam.0 == 0 => { let _ = CB.try_with(|cb| { cb.loss.set(true); cb.focus_lost.set(true); }); },
        WM_CAPTURECHANGED => {
            let _ = CB.try_with(|cb| { if cb.mouse_capture.get() { cb.capture_lost.set(true); } });
        }
        WM_GETMINMAXINFO if lparam.0 != 0 => {
            let dpi = window_metrics(hwnd);
            let (w, h) = dpi.min_client();
            let mut bounds = RECT { left: 0, top: 0, right: w, bottom: h };
            // Client minimum plus the nonclient caption/borders at the same DPI.
            let _ = unsafe { AdjustWindowRectExForDpi(&mut bounds, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0), dpi.dpi()) };
            let sizes = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            sizes.ptMinTrackSize.x = sizes.ptMinTrackSize.x.max(bounds.right - bounds.left);
            sizes.ptMinTrackSize.y = sizes.ptMinTrackSize.y.max(bounds.bottom - bounds.top);
        },
        WM_FONTCHANGE => {
            nightink::page_edit::text::fonts_changed();
            let _ = CB.try_with(|cb| cb.font_changed.set(true));
        },
        WM_SIZE => { let _ = CB.try_with(|cb| cb.rebuild.set(true)); },
        WM_DISPLAYCHANGE => {
            let _ = CB.try_with(|cb| cb.pen_display_epoch.set(cb.pen_display_epoch.get().wrapping_add(1)));
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        },
        WM_DPICHANGED => {
            // Signal loss before SetWindowPos, which can synchronously dispatch size/paint.
            let _ = CB.try_with(|cb| {
                cb.pen_display_epoch.set(cb.pen_display_epoch.get().wrapping_add(1));
                cb.rebuild.set(true);
            });
            if lparam.0 != 0 {
                let proposed = unsafe { *(lparam.0 as *const RECT) };
                let _ = unsafe { SetWindowPos(hwnd, None, proposed.left, proposed.top,
                    proposed.right - proposed.left, proposed.bottom - proposed.top, SWP_NOZORDER | SWP_NOACTIVATE) };
            }
        },
        WM_POINTERLEAVE => {
            let id = demo_input::pointer_id(wparam);
            let _ = CB.try_with(|cb| {
                if cb.text_pen.get() == Some(id) { cb.text_pen_loss.set(Some(id)); }
            });
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_POINTERCAPTURECHANGED => {
            record_pen_boundary(hwnd, wparam, SentPenKind::CaptureChanged);
            let id = demo_input::pointer_id(wparam);
            let _ = CB.try_with(|cb| {
                let mut losses = cb.touch_losses.get();
                if !losses.contains(&id) {
                    if let Some(slot) = losses.iter_mut().find(|slot| **slot == 0) { *slot = id; }
                    else { losses[0] = u32::MAX; } // conservative overflow, never an unbounded queue
                    cb.touch_losses.set(losses);
                }
            });
        }
        // A sent/nested event is not a queued sample. Keep existing bound loss, and let an
        // exact candidate Up/capture change separately veto admission before any binding exists.
        WM_POINTERDOWN => { let _ = CB.try_with(|cb| { cb.guides.defer(); cb.loss.set(true); }); },
        WM_POINTERUPDATE => record_pen_boundary(hwnd, wparam, SentPenKind::Update),
        WM_POINTERUP => record_pen_boundary(hwnd, wparam, SentPenKind::Up),
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE => {
            let _ = CB.try_with(|cb| {
                // Sent messages do not have the pump's trustworthy per-packet promotion context.
                if msg == WM_LBUTTONDOWN { cb.guides.defer(); }
                if msg == WM_LBUTTONDOWN || cb.mouse_capture.get() { cb.loss.set(true); }
            });
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

fn invalidate_frame(hwnd: HWND, canvas: Option<Box2>) -> bool {
    let area = canvas.map(rect);
    unsafe { InvalidateRect(Some(hwnd), area.as_ref().map(std::ptr::from_ref), false) }.as_bool()
}

fn paint(hwnd: HWND) {
    let _ = CB.try_with(|cb| {
        cb.guides.defer(); // Any reentrant normal draw wins over an optional late row batch.
        if cb.painting.replace(true) { return; }
        // Controls-only scenes mint proof only on their initial whole-window invalidate.
        // A later repaint (including reentrant damage) retires the old hit map, even if its
        // damage rectangle happens to bound the entire client. The pump makes a new raster.
        let controls = cb.front.get().filter(|frame| frame.controls_only && frame.authoritative);
        let armed = cb.controls_full_paint.take();
        if controls.is_some() {
            cb.painted.set(None);
            cb.chrome_painted.clear();
        }
        let mut ps = PAINTSTRUCT::default();
        let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
        let painted = if hdc.0.is_null() { Err(()) } else {
            catch_unwind(AssertUnwindSafe(|| paint_pixels(cb, hdc, ps.rcPaint))).unwrap_or(Err(()))
        };
        let repair = matches!(cb.repair.get(), Repair::Awaiting(b) if !hdc.0.is_null()
            && ps.rcPaint == rect(b) && canvas_clip_covered(hdc,b));
        let ended = unsafe { EndPaint(hwnd, &ps) }.as_bool();
        cb.painting.set(false);
        let (Ok(damage), true) = (painted, ended) else {
            cb.painted.set(None); cb.chrome_painted.clear(); cb.paint_failed.set(true);
            return;
        };
        if damage.canvas { cb.laser_damage.set(true); }
        if cb.repair.get() != Repair::Idle {
            // Do not admit a second callback as a full paint mid-batch.
            if repair && damage.panel && !damage.canvas { cb.repair.set(Repair::Copied); }
            else { cb.chrome_painted.clear(); }
            return;
        }
        if controls.is_some_and(|frame| armed != Some(frame.tag)) { cb.rebuild.set(true); return; }
        if cb.waiting.borrow().is_some() { return; } // Damage repair is not evidence for the next scene.
        let authoritative = cb.front.get().filter(|f| f.authoritative && cb.motion.get().is_none());
        if let Some(tag) = cb.chrome_painted.painted(damage, authoritative.map(|f| f.tag)) {
            // Includes synchronous UpdateWindow paints with no retrieved WM_PAINT.
            if let Some(scene) = cb.chrome.borrow().as_ref() {
                cb.chrome_painted.presented_commands(scene, || unsafe { GetTickCount64() });
            }
            if let Some(key) = authoritative.and_then(|f| f.guide_key) { cb.guides.painted(key); }
            cb.painted.set(Some(tag));
            if controls.is_none() {
                cb.paint_fence.painted(tag, || unsafe { windows::Win32::System::SystemInformation::GetTickCount() });
            }
        } else if controls.is_some() {
            cb.paint_failed.set(true);
        } else if authoritative.is_some_and(|f| cb.chrome_painted.request_retry(f.tag)) {
            if !invalidate_frame(hwnd, None) { cb.paint_failed.set(true); }
        }
    });
}

fn paint_pixels(cb: &Callbacks, hdc: HDC, area: RECT) -> Result<Damage, ()> {
    if area.right <= area.left || area.bottom <= area.top { return Ok(Damage::default()); }
    let stock = unsafe { GetStockObject(DC_BRUSH) };
    if stock.0.is_null() { return Err(()); }
    let brush = HBRUSH(stock.0);
    let scene = cb.chrome.try_borrow().map_err(|_| ())?;
    let waiting = cb.waiting.try_borrow().map_err(|_| ())?;
    let Some(scene) = scene.as_ref().or_else(|| waiting.as_ref().map(|w| &w.0)) else {
        solid(hdc, brush, &area, PAGE)?;
        return Ok(Damage::default());
    };
    let canvas = scene.geometry.canvas;
    // Bounding edges alone cannot prove a complete copy in a complex clip.
    let clip = Box2 { x: area.left, y: area.top, w: area.right - area.left, h: area.bottom - area.top };
    let covered = canvas_clip_covered(hdc, clip);
    let damage = Damage::new(PaintRect { left: area.left, top: area.top, right: area.right, bottom: area.bottom }, scene.geometry, covered);
    scene.present_layers(clip, panel::Layer::new, |r, paper, layer| {
        let area = rect(r);
        let layered = layer.is_some();
        let hdc = layer.map_or(hdc, |layer| layer.dc);
        // The memory DC covers its entire patch. Only the actual paint DC's
        // clip (above) and a successful final copy count for the receipt.
        let covered = layered || covered;
        if paper && (covered || unsafe { windows::Win32::Graphics::Gdi::RectVisible(hdc, &area) }.as_bool()) {
            if !scene.has_bitmap {
                solid(hdc, brush, &rect(canvas), PAGE)?;
            } else {
                let owner = cb.bitmap.try_borrow().map_err(|_| ())?;
                let frame = owner.front().ok_or(())?;
                present(hdc, brush, area, frame, canvas, cb.motion.get(), covered)?;
                if let Some(label) = frame.room_label.filter(|_| cb.motion.get().is_none()) {
                    let mut cache = cb.pictures.try_borrow_mut().map_err(|_| ())?;
                    panel::room(hdc, brush, area, covered, scene, &mut cache, label)?;
                }
            }
        }
        if layered {
            let mut cache = cb.pictures.try_borrow_mut().map_err(|_| ())?;
            // Ordinary repairs can include cold masks and an entire header.
            // Only tray_tick times the optional, isolated animation work.
            panel::draw(hdc, brush, area, covered, scene, &mut cache)?;
            for cell in &scene.cells {
                let Some(Act::Text(crate::demo_ui::text::Command::Font(name))) = &cell.action else { continue };
                let r = cell.rect;
                if !unsafe { windows::Win32::Graphics::Gdi::RectVisible(hdc, &rect(r)) }.as_bool() { continue; }
                if let Some(buf) = nightink::page_edit::text::font_patch(name, r.w as usize, r.h as usize,
                    crate::demo_ui::painter::TEXT, [41, 39, 38]) {
                    copy_pixels(hdc, r, &buf, covered && area.top <= r.y && area.bottom >= r.y + r.h)?;
                }
            }
        }
        Ok(())
    }, |r, layer| layer.copy(hdc, r, covered))?;
    Ok(damage)
}

fn rgb([r,g,b]: [u8;3]) -> COLORREF { COLORREF(u32::from_le_bytes([r,g,b,0])) }
fn solid(hdc: HDC, brush: HBRUSH, rect: &RECT, color: [u8;3]) -> Result<(), ()> {
    if unsafe { SetDCBrushColor(hdc, rgb(color)) }.0 == u32::MAX || unsafe { FillRect(hdc, rect, brush) } == 0 {
        Err(())
    } else { Ok(()) }
}
struct SelectedFont { hdc: HDC, previous: HGDIOBJ, font: HGDIOBJ, height: i32, weight: i32 }
impl SelectedFont {
    fn new(hdc: HDC, height: i32, weight: i32) -> Result<Self, ()> {
        let font = HGDIOBJ(unsafe { CreateFontW(-height, 0, 0, 0, weight, 0, 0, 0,
            DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY,
            u32::from(DEFAULT_PITCH.0), w!("Segoe UI")) }.0);
        if font.0.is_null() { return Err(()); }
        let previous = unsafe { SelectObject(hdc, font) };
        if previous.0.is_null() {
            let _ = unsafe { DeleteObject(font) };
            return Err(());
        }
        Ok(Self { hdc, previous, font, height, weight })
    }
}
impl Drop for SelectedFont {
    fn drop(&mut self) {
        let _ = unsafe { SelectObject(self.hdc, self.previous) };
        let _ = unsafe { DeleteObject(self.font) };
    }
}

// The late client DC must affirmatively cover the canvas; a complex bound can hide holes.
// These brief row writes use the same client coordinates as ordinary present().
fn canvas_clip_covered(hdc: HDC, canvas: Box2) -> bool {
    let mut bounds = RECT::default();
    let kind = unsafe { windows::Win32::Graphics::Gdi::GetClipBox(hdc, &mut bounds) };
    let bounds_of = |r: RECT| PaintRect { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
    clip_covers_canvas(kind == windows::Win32::Graphics::Gdi::SIMPLEREGION,
        bounds_of(bounds), bounds_of(rect(canvas)))
}

fn present_guide_row(hdc: HDC, canvas: Box2, row: usize, bytes: &[u8]) -> i32 {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: canvas.w, biHeight: -1,
            biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, biSizeImage: bytes.len() as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe { StretchDIBits(hdc, canvas.x, canvas.y + row as i32, canvas.w, 1, 0, 0, canvas.w, 1,
        Some(bytes.as_ptr().cast()), &info, DIB_RGB_COLORS, SRCCOPY) }
}

fn present(hdc: HDC, brush: HBRUSH, area: RECT, bitmap: &Bitmap, canvas: Box2,
    motion: Option<crate::view_navigation::Preview>, covered: bool,
) -> Result<(), ()> {
    let w = i32::try_from(bitmap.width()).map_err(|_| ())?;
    let h = i32::try_from(bitmap.height()).map_err(|_| ())?;
    if area.left >= canvas.x + w || area.top >= canvas.y + h || area.right <= canvas.x || area.bottom <= canvas.y { return Err(()); }
    if (w,h) != (canvas.w,canvas.h) { return Err(()); }

    if let Some(preview) = motion {
        if !preview.fits(canvas.w, canvas.h) { return Err(()); }
        let info = bitmap_info(canvas, bitmap.bytes())?;
        return navigation::paint_preview(hdc, brush, area, canvas, bitmap, info, preview);
    }
    // Give GDI only the damaged top-down scanlines; its existing clip still
    // limits columns and any disjoint rectangles in the update region.
    let top = area.top.max(canvas.y);
    let bottom = area.bottom.min(canvas.y + h);
    let start = (top - canvas.y) as usize * bitmap.stride();
    let end = (bottom - canvas.y) as usize * bitmap.stride();
    copy_pixels(hdc, Box2 { y: top, h: bottom - top, ..canvas }, &bitmap.bytes()[start..end],
        covered && top == canvas.y && bottom == canvas.y + h)
}

// Both the page and the cached chrome patches are opaque 32-bit top-down BGRX.
fn bitmap_info(bounds: Box2, pixels: &[u8]) -> Result<BITMAPINFO, ()> {
    let (w,h) = (bounds.w,bounds.h);
    if w <= 0 || h <= 0 || i64::from(w)*i64::from(h)*4 != pixels.len() as i64 { return Err(()); }
    let image = u32::try_from(pixels.len()).map_err(|_| ())?;
    Ok(BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1,
            biBitCount: 32, biCompression: BI_RGB.0, biSizeImage: image, ..Default::default()
        },
        ..Default::default()
    })
}

fn copy_pixels(hdc: HDC, bounds: Box2, pixels: &[u8], full_height: bool) -> Result<(), ()> {
    let info = bitmap_info(bounds, pixels)?;
    let Box2 {x,y,w,h} = bounds;
    let rows = unsafe {
        StretchDIBits(hdc, x,y,w,h, 0,0,w,h, Some(pixels.as_ptr().cast()), &info, DIB_RGB_COLORS, SRCCOPY)
    };
    if rows == GDI_ERROR || rows <= 0 || (full_height && rows != h) { Err(()) } else { Ok(()) }
}

impl<P: DesktopPort> Shell<P> {
    // A pill owns its contact outside Life's ink and control bindings.
    fn dragging_cut(&self) -> bool {
        self.cut_pull.as_ref().is_some_and(|p| !p.released)
    }

    fn cut_held(&self, owner: CutPointer) -> bool {
        self.cut_pull.as_ref().is_some_and(|p| !p.released && p.owner == owner)
    }

    fn cut_pen(&self) -> Option<u32> {
        let pull = self.cut_pull.as_ref().filter(|p| !p.released)?;
        match pull.owner { CutPointer::Tool(Device::Pen { id, .. }) => Some(id), _ => None }
    }

    fn cancel_cut(&mut self) {
        self.dirty |= self.cut_pull.take().is_some();
        self.cut_tick = None;
    }

    // Eat a rejected grab on an old pill rather than draw or erase there.
    fn grab_cut(&mut self, owner: CutPointer, point: ViewSample, probe: PaintProbe,
        packet: Option<crate::demo_lifecycle::Packet>, verified: bool) -> bool {
        if !self.browser.page_cuts || self.browser.studying() || self.heading.active() || self.text.enabled() || self.life.bound().is_some() {
            return false;
        }
        let (Some(g), Some(scope), Some(generation)) = (self.geometry, self.life.scope(), self.life.desired())
            else { return false; };
        if self.controls_only() || self.pdf.mode != nightink::export_layout::ExportMode::A4 { return false; }
        let view = Visible { scope, generation, viewport: self.life.viewport(),
            width: g.canvas.w as u32, height: g.canvas.h as u32 };
        let front = CB.with(|cb| cb.front.get());
        if !crate::demo_ui::CutVeto::matches_frame(front.map(|f| (f.canvas, f.guide_key)), g, view, || CB.with(|cb| {
            if cb.motion.get().is_some() { return None; }
            let live = cb.chrome.borrow();
            let held = cb.waiting.borrow();
            live.as_ref().or_else(|| held.as_ref().map(|w| &w.0)).filter(|c| c.has_bitmap).map(|c| c.geometry)
        })) { return false; }
        let Some((frame, key)) = front.and_then(|f| f.guide_key.map(|k| (f, k))) else {
            // Preview and same-page withdrawal keep the last displayed rows,
            // not a paint receipt. Never use a staged plan or guess a viewport.
            return CB.with(|cb| self.cut_veto.retained(owner, point, &cb.guides, view, cb.bitmap.borrow().paper.start.right()));
        };
        let rows = CB.with(|cb| cb.guides.shown_rows(key.view));
        let paper = self.life.transport().paper();
        let Some((plan, index)) = rows.cut_at(key.view.width as usize, paper.start.right(), point.x, point.y) else {
            if self.cut_pull.as_ref().is_some_and(CutPull::menu) { self.cancel_cut(); return true; }
            return false;
        };
        if !verified || !frame.authoritative || frame.preview || frame.controls_only || self.browser.action_pending
            || !CB.with(|cb| cb.chrome_painted.permits(probe, key.tag, self.life.shown()))
            || !self.life.idle_for_library()
            || self.life.selection.is_some() || self.life.transport().has_unverified_ink()
            || !self.life.transport().page_guides(key.view).is_some_and(|g| g.same_plan(&plan))
            || packet.is_some_and(|p| !self.life.begin_cut(p))
        { return true; }
        // Touch bypasses begin_cut. Retire only the overlay, not the
        // chosen tool: the next ordinary contact still points.
        if packet.is_none() { self.life.laser.clear(); }
        let mut pull = CutPull::new(owner, key.view.scope, plan, index, key.view.viewport, point.y, self.px_per_dip());
        pull.counter = packet.map_or(0, |p| p.counter);
        self.cut_pull = Some(pull);
        self.cut_tick = Some(Instant::now());
        self.scroll = 0.;
        true
    }

    fn cut_packet(&mut self, hwnd: HWND, p: crate::demo_lifecycle::Packet, surface: Surface,
        probe: PaintProbe, verified: bool) -> bool {
        let owner = CutPointer::Tool(p.device);
        if p.kind == Kind::Down && matches!(surface, Surface::Canvas) {
            return p.point.is_some_and(|q| self.grab_cut(owner, q, probe, Some(p), verified));
        }
        if !self.cut_held(owner) { return false; }
        let mut point = p.point;
        if point.is_none() && p.kind == Kind::Up {
            point = pen_control_up(hwnd, p);
            if let (Some(q), Some(g)) = (&mut point, self.geometry) { g.to_canvas(q); }
        }
        if !verified || point.is_none() || !self.life.continue_cut(p, self.cut_pull.as_ref().unwrap().counter)
            || unsafe { GetFocus() } != hwnd || CB.with(|cb| cb.lost() || cb.focus_lost.get()
                || cb.text_pen_loss.get().is_some_and(|id| self.cut_pen() == Some(id)))
        { self.cancel_cut(); return true; }
        if let Some(pull) = &mut self.cut_pull {
            if p.counter != 0 { pull.counter = p.counter; }
            pull.update(point.map(|q| q.y), p.kind == Kind::Up);
            self.dirty = true;
        }
        true
    }

    fn current_cut(&mut self) -> bool {
        let Some(pull) = &self.cut_pull else { return false; };
        let Some(key) = CB.with(|cb| cb.front.get()).and_then(|frame| frame.guide_key) else { return false; };
        self.life.scope() == Some(pull.scope) && key.view.scope == pull.scope && key.view.viewport == self.life.viewport()
            && self.life.shown() == Some(key.tag.generation) && self.life.idle_for_library()
            && self.life.transport().page_guides(key.view).is_some_and(|g| g.same_plan(&pull.plan))
    }

    fn reset_cut(&mut self, all: bool) {
        if !self.current_cut() { self.cancel_cut(); return; }
        if let Some(pull) = self.cut_pull.take().filter(CutPull::menu) {
            let map = pull.plan.cuts();
            let change = if all { map.clear() } else { map.change(pull.index, None) };
            if let Some(edit) = change { self.life.submit_cut(edit); }
            self.dirty = true;
        }
    }

    // Only after dispatch and capture-loss checks. Auto-scroll goes through
    // normal bounded wheel scrolling; lift waits for its new projection.
    fn drive_cuts(&mut self) {
        let Some(pull) = &self.cut_pull else { return; };
        if !self.browser.page_cuts || self.browser.studying() || self.life.close() != Close::Open
            || self.life.save_failed() || self.controls_only() || self.life.scope() != Some(pull.scope)
        { self.cancel_cut(); return; }
        if pull.menu() { return; }
        if !pull.released {
            let now = Instant::now();
            let elapsed = now.duration_since(self.cut_tick.unwrap_or(now));
            if elapsed >= FRAME_EVERY && self.life.is_current() {
                self.cut_tick = Some(now);
                if let Some(g) = self.geometry {
                    self.scroll += pull.scroll(f64::from(g.canvas.h), elapsed.as_secs_f64()) / self.life.viewport().scale();
                }
            }
            return;
        }
        if !self.life.is_current() || self.life.transport().owner_needs_settlement() { return; }
        if self.current_cut() {
            if let Some(edit) = self.cut_pull.as_ref().and_then(|p| p.finish(self.life.viewport())) {
                self.life.submit_cut(edit);
            }
        }
        self.cancel_cut();
    }
}

const TEXT_FAILURE: &str = "Text box could not open. Try again.";
impl<P: DesktopPort> Shell<P> {
    fn editor_notice(&mut self, message: &'static str) {
        if !matches!(self.browser.status, Status::Uncertain) {
            self.browser.status = Status::Warning(message);
        }
        self.dirty = true;
    }

    // A paint notification is a one-shot transfer to the owner. Command
    // admission after that transfer uses the retained, completely painted tag.
    fn editor_key(&mut self, probe: PaintProbe) -> Option<GuideKey> {
        let g = self.geometry?;
        if self.controls_only() || self.browser.studying() || !self.browser.can_open_text()
            || self.navigation.target.is_some() || self.life.close() != Close::Open { return None; }
        CB.with(|cb| {
            let front = cb.front.get()?;
            let key = front.guide_key?;
            let exact = front.authoritative && !front.preview && !front.controls_only && front.tag == key.tag
                && front.canvas == g.canvas && key.view.width == g.canvas.w as u32 && key.view.height == g.canvas.h as u32
                && cb.motion.get().is_none() && !cb.lost() && !cb.focus_lost.get() && !cb.close.get() && !cb.rebuild.get()
                && !cb.destroyed.get() && !cb.paint_failed.get() && cb.chrome.borrow().as_ref().is_some_and(|s| s.geometry == g && s.has_bitmap);
            crate::demo_ui::text::text_basis(&mut self.life, &cb.chrome_painted, probe, key, exact).map(|_| key)
        })
    }
    fn request_empty(&mut self, hwnd: HWND) {
        let Some(scope) = self.life.scope() else { return };
        if let Some(f) = &self.browser.form {
            if matches!(f.kind, FormKind::Delete(_)) || f.text.is_empty() && matches!(f.kind, FormKind::New(..) | FormKind::TabSection(_)) {
                self.browser.leave_form();
            } else { self.editor_notice("Finish editing first."); return; }
        }
        if self.text.enabled() || self.editors.close || self.editors.saving.is_some() || self.browser.transferring() {
            self.editor_notice(TEXT_FAILURE); return;
        }
        if self.heading.active() { self.editors.finish = Some(false); }
        self.editors.empty = Some(crate::demo_ui::text::BoxIntent::new(scope, unsafe { GetTickCount64() }));
        if !self.try_empty(hwnd) { self.editor_notice("One moment…"); }
    }
    fn try_empty(&mut self, hwnd: HWND) -> bool {
        let Some(intent) = self.editors.empty else { return true };
        let ready = intent.ready(self.life.scope(), unsafe { GetTickCount64() }, &self.heading,
            self.editors.finish.is_some() || self.editors.saving.is_some());
        if ready.is_err() || unsafe { GetFocus() } != hwnd || self.editors.close || self.browser.transferring()
            || self.life.close() != Close::Open || self.text.enabled() {
            self.editors.empty = None;
            self.editor_notice(TEXT_FAILURE); return true;
        }
        if ready == Ok(false) || !self.browser.can_open_text() || self.browser.reading_lists() || self.life.bound().is_some()
            || self.navigation.active() || self.navigation.holding_control() || self.editors.hold.is_some() { return false; }
        let probe = self.probe_presentation(hwnd);
        let Some(key) = self.editor_key(probe) else { return false; };
        let Some(g) = self.geometry else { return false };
        let Some(frame) = self.life.transport().visible_frame(key.view) else { return false };
        let avoid = frame.heading().and_then(|h| h.area(frame.paper.start, 510.));
        self.editors.empty = None;
        match self.text.open_empty(key.view, frame, g, avoid) {
            Ok(()) => {
                self.browser.laser_action(&mut self.life, &Act::TextBox);
                self.browser.prepare_text();
                self.life.selection = None;
                self.editors.wake_pane = true;
                self.dirty = true;
            }
            Err(why) => self.editor_notice(why),
        }
        true
    }
    fn edit_tap(&mut self, key: GuideKey, point: Point, time: u32) {
        let Some(g) = self.geometry else { return };
        let (x,y) = (point.x + f64::from(g.canvas.x), point.y + f64::from(g.canvas.y));
        let Ok(at) = key.view.viewport.to_page(point.x,point.y) else { return };
        let pt = self.pt_per_dip();
        if !self.text.enabled() {
            let target = self.heading.hit(key.view,x,y);
            if self.heading.active() && (self.heading.date_open() || target != Some(Heading::Title)) {
                self.editors.finish = Some(false); return;
            }
            if let Some(cmd) = target {
                self.activate_heading(key,cmd,x,y,time);
                return;
            }
        }
        let Some(frame) = self.life.transport().visible_frame(key.view) else { return };
        if !self.text.enabled() && !crate::demo_ui::text::State::hits(frame,at) { return; }
        match self.text.tap(key.view.scope,frame,at,time,pt) {
            Ok(()) => {
                self.browser.prepare_text();
                self.life.selection = None;
                self.editors.wake_pane = true;
                self.dirty = true;
            }
            Err(why) => self.editor_notice(why),
        }
    }
    fn activate_heading(&mut self, key: GuideKey, cmd: Heading, x: f64, y: f64, time: u32) {
        let Some(frame) = self.life.transport().visible_frame(key.view) else { return; };
        let Some(page) = frame.heading() else { return; };
        if !self.heading.active() {
            if cmd == Heading::Title && page.clipped {
                self.browser.replace_clipped_title(frame.tag.scope.page);
                self.dirty = true;
                return;
            }
            if cmd == Heading::Title && key.view.viewport.scale() < self.normal_scale * 0.75 {
                self.editors.title_at_top = Some(key.view.scope);
                return;
            }
            self.editors.origin = Some((key.view.scope, self.browser.revision, page.clone()));
        }
        self.text.end_insertion();
        self.heading.activate(cmd,frame,x,y,time);
        self.life.selection = None;
        self.editors.wake_pane |= matches!(cmd, Heading::Title | Heading::Value(_));
        self.dirty = true;
    }
    fn heading_command(&mut self, hwnd: HWND, cmd: Heading) {
        if self.editors.saving.is_some() || self.editors.export.is_some() || self.text.enabled() { return; }
        let probe = self.probe_presentation(hwnd);
        let Some(key) = self.editor_key(probe) else { self.editor_notice("One moment…"); return };
        let (x,y,time) = self.editors.point;
        match cmd {
            Heading::Done => self.editors.finish = Some(false),
            Heading::Export(next) => {
                if self.heading.active() || self.browser.reading_lists() || !self.pdf.can_change_heading()
                    || self.life.transport().visible_frame(key.view).and_then(|f| f.heading()).is_none_or(|h| h.export == next)
                    || !self.send_heading_library(key,LibraryAction::SetTitleDateExport(next)) {
                    self.editor_notice("Export setting not saved. Try again.");
                } else { self.editors.export = Some(next); }
            }
            _ => self.activate_heading(key,cmd,x,y,time),
        }
    }
    fn send_heading_library(&mut self, key: GuideKey, action: LibraryAction) -> bool {
        let rev = self.browser.revision;
        if self.life.transport().library_version().is_none_or(|v| v.revision != rev)
            || self.life.scope() != Some(key.view.scope) || self.browser.reading_lists()
            || self.life.transport().try_library_action(rev, key.view.generation, action).is_err() { return false; }
        self.browser.retire_list();
        self.browser.action_pending = true;
        self.browser.status = Status::Info("Saving…");
        self.life.retire_frame();
        self.dirty = true;
        true
    }
    fn editor_refused(&mut self) {
        self.cancel_after_edit();
        self.editors.close = false;
        self.editors.export = None;
        self.editors.saving = None;
        self.heading.settled(false);
        self.dirty = true;
    }
    fn finish_heading(&mut self, key: GuideKey, next: bool) {
        self.dirty = true;
        let save = match self.heading.finish(next) {
            Ok(Some(save)) => save,
            Ok(None) => return,
            Err(msg) => { self.cancel_after_edit(); self.editors.close = false; self.editor_notice(msg); return; }
        };
        let Some((scope, revision, before)) = &self.editors.origin else { self.editor_refused(); return; };
        let Some(frame) = self.life.transport().visible_frame(key.view) else { self.editor_refused(); return; };
        if *scope != key.view.scope || *revision != self.browser.revision || frame.heading() != Some(before) {
            self.editor_refused(); return;
        }
        let queued = match &save {
            heading::Save::Title(change) => self.life.submit_title(change.clone()),
            heading::Save::Date { before, after } => self.browser.submit_date(&mut self.life, *before, *after),
        };
        if queued { self.editors.saving = Some(save); } else { self.editor_refused(); }
    }
    fn drive_editors(&mut self, hwnd: HWND) {
        let now = unsafe { GetTickCount64() };
        if let Some((hit,cmd,deadline,_)) = self.editors.step {
            if !self.life.bound_to_control() && !self.navigation.holding_control() || unsafe { GetFocus() } != hwnd
                || !CB.with(|cb| cb.chrome_painted.get() == Some(hit.tag) && !cb.lost() && !cb.focus_lost.get()
                    && !cb.rebuild.get() && !cb.close.get() && !cb.paint_failed.get()) { self.editors.step = None; }
            else if now >= deadline && self.heading.date_open() {
                self.heading.activate_prepared(cmd,0.,0.,now as u32);
                self.editors.step = Some((hit,cmd,now+110,true));
                self.dirty = true;
            }
        }
        if let Some(scope) = self.editors.title_at_top {
            if self.life.scope() != Some(scope) { self.editors.title_at_top = None; }
            else if self.navigation.target.is_none() {
                let probe = self.probe_presentation(hwnd);
                if let Some(key) = self.editor_key(probe) {
                    if key.view.viewport.scale() < self.normal_scale * 0.75 {
                        if let Some((_,limits)) = self.navigation_canvas() {
                            let v = limits.bound(self.normal_scale, 0., 0.);
                            let target = limits.page_jump(v,crate::view_navigation::Jump::Top,None,self.navigation.start);
                            self.navigation.set_target(target,key.view.viewport);
                        }
                    } else {
                        self.editors.title_at_top = None;
                        self.activate_heading(key,Heading::Title,0.,0.,now as u32);
                    }
                }
            }
        }
        // Scroll/outside notifications can arrive during an asynchronous save.
        // They are not another request to finish the frozen visit.
        if self.editors.saving.is_some() { self.editors.finish = None; }
        if !self.life.loss_save_failed() && !self.browser.action_pending && !matches!(self.browser.status, Status::Uncertain)
            && (self.editors.finish.is_some() || self.editors.saving.is_some() || self.editors.export.is_some()) {
            let probe = self.probe_presentation(hwnd);
            if let Some(key) = self.editor_key(probe) {
                if let Some(next) = self.editors.finish.take() {
                    if !self.heading.date_open() && self.browser.reading_lists() { self.editors.finish = Some(next); }
                    else { self.finish_heading(key,next); }
                } else if let Some(page) = self.life.transport().visible_frame(key.view).and_then(|f| f.heading()).cloned() {
                    if let Some(save) = self.editors.saving.take() {
                        let ok = self.editors.origin.as_ref().is_some_and(|o| o.0 == key.view.scope) && match save {
                            heading::Save::Title(change) => page.name == change.after_name && !page.clipped && page.title_look == change.after_look,
                            heading::Save::Date { after, .. } => page.date == after,
                        };
                        let last = self.heading.last_look.clone();
                        self.heading.settled(ok);
                        if ok && last != self.heading.last_look { self.remember_typography(); }
                        if !ok { self.cancel_after_edit(); }
                        if ok { self.editors.origin = Some((key.view.scope,self.browser.revision,page)); }
                        else { self.editors.close = false; }
                        self.dirty = true;
                    } else if self.editors.export.take().is_some_and(|next| next != page.export) {
                        self.editor_notice("Export setting not saved. Try again.");
                    }
                }
            }
        }
        self.try_empty(hwnd);
        self.resume_page_action(hwnd, now);
        if !self.heading.active() && self.editors.close {
            self.editors.close = false;
            CB.with(|cb| cb.close.set(true));
        }
        let changed = CB.with(|cb| cb.keyboard_settings.take());
        let pane = &mut self.editors.pane;
        let old = (pane.bounds,pane.expected);
        let mut hint = false;
        if self.text.editing() || self.heading.typing() || self.text.panel.is_open() {
            if let Some(g) = self.geometry {
                if std::mem::take(&mut self.editors.wake_pane) || changed && (self.text.editing() || self.heading.typing()) && pane.posture_changed() { pane.activate(hwnd,g,now); }
                hint = pane.tick(g,now);
            }
        } else { self.editors.wake_pane = false; pane.finish(); }
        self.text.occlusion(pane.bounds,pane.expected);
        self.dirty |= old != (pane.bounds,pane.expected);
        if hint { self.editor_notice("Keyboard did not open. Use the keyboard button on the taskbar."); }
    }
}
