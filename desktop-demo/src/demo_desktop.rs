//! Reviewed CPU/basic-GDI window shell. Launch and ownership collection occur on another thread.
//! Windows runtime and typechecking are outside the source-only review.

use crate::defaults::PAGE;
use crate::demo_adapter::{DesktopPort, Snapshot, Visible};
use crate::demo_bitmap::{Bitmap, Error as BitmapError, GuideRows, Renderer, BASE_PAGE_SCALE, MAX_DIMENSION, MAX_FRAME_BYTES};
use crate::demo_input;
use crate::demo_ui::{Act, Box2, CellPaint, Chrome, Form, FormKind, Geometry, Metrics, Panel, Role, Status, Swatch, ROWS};
use crate::demo_lifecycle::{Eraser, Lasso, SelectionAction};
use crate::demo_lifecycle::{pen_callback_loss, After, Before, Close, Device, ExitReason, History, Kind, Life, Owner, PaintProbe, PaintTag, PenDownVeto, PenRead, ReceiptAction, SentPenKind, DEMO_COORD_PT};
use crate::demo_view::{ViewSample, Viewport};
use crate::guide_paint::{clip_covers_canvas, copy_late_rows, GuideKey, GuidePaint, PaintRect};
use crate::demo_ui::paint::{Damage, PanelPaint};
use crate::view_navigation::{bookmark, Limits, Navigation, Point, TouchPhase};
use crate::demo_lifecycle::{CopyDowns, PaintHit, Surface};
use crate::demo_lifecycle::control_list::{action_status, ControlList, ListReply};
use nightink::demo_bridge::{LibraryResult, TryError};
use nightink::demo_presets::PenPalette;
use nightink::export_layout::ExportMode;
use nightink::library::{LibraryAction, LibraryKind, LibraryQuery, LibraryRow, Placement, MAX_LIBRARY_NAME_BYTES};
use nightink::model::{Id, Look};
use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetDC, ReleaseDC, BeginPaint, CreateFontW, DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW,
    GetStockObject, GetUpdateRect, InvalidateRect, MonitorFromWindow, ScreenToClient, SelectObject,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, FW_NORMAL,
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
    GetCapture, GetFocus, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_ESCAPE, VK_Q,
    VK_S, VK_SHIFT, VK_Y, VK_Z,
};
use windows::Win32::UI::Input::Pointer::{GetPointerInfo, POINTER_INFO, POINTER_FLAG_CANCELED, POINTER_FLAG_UP};
use windows::Win32::UI::WindowsAndMessaging::*;

mod navigation;

const WAKE_ID: usize = 1;
const FRAME_MS: u32 = 34;
const FRAME_EVERY: Duration = Duration::from_millis(FRAME_MS as u64);
const DRIVE_EVERY: Duration = Duration::from_millis(100);
const MOUSE_LEFT_HELD: usize = 1;

fn rect(b: Box2) -> RECT { RECT { left: b.x, top: b.y, right: b.x + b.w, bottom: b.y + b.h } }

#[derive(Default)]
struct Browser {
    chain: Vec<(Id, String)>,
    trash: bool,
    offset: usize,
    panel_page: usize,
    strip: bool,
    prefer_strip: bool, // Only an explicit Show/Hide changes the user's choice.
    revision: u64,
    list: ControlList,
    action_pending: bool,
    new_page_pending: bool,
    position: Option<nightink::library::PagePosition>,
    selected: Option<LibraryRow>,
    moving: Option<LibraryRow>,
    form: Option<Form>,
    status: Status,
    query_status: Status,
}
impl Browser {
    fn parent(&self) -> Option<Id> { self.chain.last().map(|row| row.0) }
    fn kind(&self) -> LibraryKind {
        match self.chain.len() { 0 => LibraryKind::Notebook, 1 => LibraryKind::Section, _ => LibraryKind::Page }
    }
    fn query(&self) -> LibraryQuery {
        if self.trash { LibraryQuery::Trash { offset: self.offset, limit: ROWS } }
        else { LibraryQuery::Children { parent: self.parent(), offset: self.offset, limit: ROWS } }
    }
    fn clear_list(&mut self, offset: usize) {
        self.offset = offset;
        self.retire_list();
        self.selected = None;
        self.form = None;
    }
    fn retire_list(&mut self) {
        self.list.retire();
        self.query_status = Status::default();
    }
    fn moving_here(&self) -> bool { !self.trash && self.moving.as_ref().is_some_and(|r| r.kind == self.kind()) }
    fn form(&mut self, kind: FormKind, text: &str) {
        self.panel_page = 0;
        self.form = Some(Form { kind, text: text.encode_utf16().take(MAX_LIBRARY_NAME_BYTES).collect() });
    }
    fn controls_create(&self, current: Option<Id>) -> Option<(LibraryKind, Id)> {
        self.list.controls_create(self.query(), self.kind(), current)
    }
    fn scene(&self, geometry: Geometry, pdf_mode: ExportMode, palette: Option<&PenPalette>, paper: Look, eraser: Eraser, lasso: Lasso, ink_selected: bool, lost: usize, unavailable: Option<&'static str>) -> Chrome {
        let controls_only = palette.is_none();
        let controls_create = if controls_only && unavailable.is_none() { self.controls_create(None) }
            else if controls_only { self.list.snapshot().and_then(|s| s.page).and_then(|p| self.controls_create(Some(p))) }
            else { None };
        let can_create = if controls_only { controls_create.is_some() } else { !self.trash && self.moving.is_none() };
        let names = self.chain.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>().join(" / ");
        let title = if self.trash { "Recycle bin".into() } else if names.is_empty() { "Notebooks".into() } else {
            format!("{}: {names}", if self.chain.len() == 1 { "Sections" } else { "Pages" })
        };
        let form = self.form.as_ref().filter(|f| !controls_only || matches!(f.kind,
            FormKind::New(kind, Some(parent)) if controls_create == Some((kind, parent))));
        let showing_open = !controls_only && !self.trash && self.moving.is_none()
            && self.position.as_ref().is_some_and(|p| self.parent() == Some(p.section.0));
        let status = if self.status.text().is_empty() { self.query_status } else { self.status };
        let (text, warning) = status.panel();
        Panel {
            position: self.position.as_ref(),
            eraser, lasso, ink_selected, lost,
            pdf_mode, title: if showing_open { String::new() } else { title }, snapshot: self.list.snapshot(), palette, paper, unavailable, status: text, form,
            trash: self.trash, can_create, prior_items: self.offset != 0, moving: self.moving.is_some(),
            moving_here: self.moving_here(), selected: self.selected.as_ref(),
        }.scene_with_warning(geometry, self.panel_page, warning)
    }
}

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
}
#[derive(Default)]
struct Callbacks {
    used: Cell<bool>,
    bitmap: RefCell<Renderer>,
    guides: GuidePaint,
    front: Cell<Option<Frame>>,
    motion: Cell<Option<crate::view_navigation::Preview>>,
    touch_losses: Cell<[u32; 4]>,
    focus_lost: Cell<bool>,
    chrome: RefCell<Option<Chrome>>,
    chrome_painted: PanelPaint,
    controls_full_paint: Cell<Option<PaintTag>>,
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
struct Signals { close: bool, lost: bool, rebuild: bool, paint_failed: bool, focus_lost: bool, touch_losses: [u32; 4] }
fn take_signals() -> Signals {
    CB.with(|cb| {
        let signals = Signals {
            close: cb.close.replace(false), lost: cb.loss.replace(false),
            rebuild: cb.rebuild.replace(false), paint_failed: cb.paint_failed.replace(false),
            focus_lost: cb.focus_lost.replace(false), touch_losses: cb.touch_losses.take(),
        };
        // Consuming a signal must not re-enable a late row copy.
        if signals.close || signals.lost() { cb.guides.defer(); }
        signals
    })
}
impl Signals {
    fn lost(&self) -> bool { self.lost || self.rebuild || self.paint_failed }
}

enum End { Clean, Owner(ExitReason, &'static str) }
struct Shell<P: DesktopPort> {
    life: Life<P>,
    dirty: bool,
    scroll: f64, // legacy vertical escape when no exact canvas exists
    navigation: Navigation,
    copy_downs: CopyDowns,
    touch_control_id: Option<u32>,
    normal_scale: f64,
    last_frame: Option<Instant>,
    last_drive: Option<Instant>,
    title: String,
    frame_message: &'static str,
    geometry: Option<Geometry>,
    client_size: (i32, i32),
    page_dpi: Metrics,
    canvas_refusal: Option<&'static str>,
    capture_fault: bool,
    raster: u64,
    browser: Browser,
    pdf: crate::pdf_export::PdfExport,
}

/// The private launcher has validated the local library and retains the actual Supervisor.
pub(crate) fn run<P: DesktopPort + crate::bridge_port::NavigationReplies>(
    port: P, timings: &mut Option<crate::view_navigation::NavTimings>,
) -> RunExit<P> {
    let viewport = Viewport::new(BASE_PAGE_SCALE, 0.0).expect("fixed demo constants");
    let life = if let Some(scope) = port.scope() {
        Life::new(scope, viewport, port)
    } else {
        let Some(scope) = port.library_version().map(|v| v.scope).filter(|s| s.page.is_none()) else {
            return RunExit::OwnerRequired { detail: "Unsupported recovery opening", custody: Life::new_unadmitted(viewport, port).into_owner(ExitReason::LoopFailed) };
        };
        Life::new_recovery(scope.opening, scope.activation, viewport, port)
    };
    let mut shell = Shell {
        life, dirty: true, scroll: 0.0, last_frame: None,
        last_drive: None, title: String::new(), frame_message: "", geometry: None, client_size: (0, 0), page_dpi: Metrics::new(96), canvas_refusal: None, capture_fault: false, raster: 0, browser: Browser::default(), pdf: Default::default(),
        navigation: Navigation::default(), copy_downs: CopyDowns::default(), touch_control_id: None, normal_scale: BASE_PAGE_SCALE,
    };
    shell.navigation.timings = timings.take();
    shell.navigation.restore = shell.life.transport().library_version().and_then(|v| v.resume);
    let mut window = None;
    let result = catch_unwind(AssertUnwindSafe(|| {
        let hwnd = match open_window() {
            Ok(hwnd) => hwnd,
            Err(detail) => return End::Owner(ExitReason::LoopFailed, detail),
        };
        window = Some(hwnd);
        shell.sync_library(hwnd);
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
            let promoted = matches!(msg.message, WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_MOUSEWHEEL)
                && demo_input::promoted_mouse();
            let lost = self.life.lost_strokes();
            let probe = self.probe_presentation(hwnd);
            let signal = take_signals();
            self.life.pump_before(Before { close: signal.close, lost: signal.lost(), presented: None });
            self.publish_pen_binding();
            self.geometry_signal(hwnd, &signal);
            self.withdraw_damaged_controls(hwnd, probe);
            retire_receipt(self.life.presentation_before(probe));
            let handled = msg.hwnd == hwnd && self.input(hwnd, &msg, promoted, probe);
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
            let signal = take_signals();
            self.life.during_dispatch(signal.close, signal.lost());
            self.publish_pen_binding();
            self.geometry_signal(hwnd, &signal);
            self.withdraw_damaged_controls(hwnd, final_probe);
            retire_receipt(self.life.presentation_after(final_probe));
            let choice = self.life.finish_control((!final_probe.damaged).then_some(final_probe.front).flatten()
                .filter(|tag| CB.with(|cb| cb.chrome_painted.get() == Some(*tag))));
            self.publish_pen_binding();
            let choice = choice.filter(|_| !CB.with(|cb| cb.destroyed.get())).and_then(|hit| self.stage_choice(hwnd, hit));
            if CB.with(|cb| cb.destroyed.get()) {
                // No new offer on this path. Transfer even a just-disposed complete lift with the port.
                self.life.end_dispatch(false, false);
                return End::Owner(ExitReason::WindowDestroyed, "Unexpected window destruction during dispatch");
            }
            let maintenance = self.last_drive.is_none_or(|t| t.elapsed() >= DRIVE_EVERY);
            self.life.pump_after(After { close: false, lost: false, maintenance });
            self.life.finish_eraser();
            self.life.finish_lasso(self.pt_per_dip());
            if self.life.take_clipboard_success() && self.browser.status.text() == crate::demo_lifecycle::NOTHING_TO_PASTE {
                self.browser.status = Status::default();
                self.dirty = true;
            }
            if let Some((hit, action, controls_only)) = choice { self.choose(hwnd, hit, action, controls_only); }
            let library_synced = self.sync_library(hwnd);
            if maintenance { self.last_drive = Some(Instant::now()); }
            self.release_capture(hwnd, false);
            if library_synced {
                self.drive_navigation(hwnd);
                self.finish_wheel_and_list(hwnd);
            } else { self.scroll = 0.0; }
            // The loss button changes pixels, not geometry. Never invalidate waiting lifts.
            self.dirty |= lost != self.life.lost_strokes() && CB.with(|cb| cb.front.get().is_some());
            self.sync_frame(hwnd);
            let settled = self.navigation.target.is_none() && !navigation::preview_visible();
            if self.dirty && settled && !self.life.bound_to_control() {
                // A missing post-save base can be requested before the next raster slot.
                let due = self.last_frame.is_none_or(|t| t.elapsed() >= FRAME_EVERY);
                let size = self.geometry.map(|g| (g.canvas.w as u32, g.canvas.h as u32));
                if crate::bridge_port::pen_frame_due(&mut self.life, size, due) { self.refresh(hwnd); }
            } else if maintenance && !self.dirty && settled {
                self.refresh_late_guides(hwnd);
            }
            // Close is evaluated only AFTER disposing of the retrieved event and observing losses.
            match self.life.close() {
                Close::Clean => {
                    if let Some(scope) = self.life.scope() {
                        let view = self.navigation.restore.unwrap_or_else(|| bookmark(self.life.viewport(), self.page_dpi.page_scale()));
                        self.life.transport().remember_on_close(scope, view);
                    }
                    if unsafe { DestroyWindow(hwnd) }.is_ok() { return End::Clean; }
                    return End::Owner(ExitReason::LoopFailed, "DestroyWindow failed after clean decision");
                }
                Close::OwnerHandoff => return End::Owner(ExitReason::RequestedHandoff, "Owner custody requested; not a clean close"),
                _ => {}
            }
            self.status(hwnd);
        }
    }

    fn sync_library(&mut self, hwnd: HWND) -> bool {
        let next = self.life.transport().scope();
        let Some(version) = self.life.transport().library_version().cloned() else { return false };
        let changed_scope = next != self.life.scope();
        if changed_scope {
            self.hide(hwnd); // Even a withdrawn frame may still have pixels from the previous page.
            self.stop_navigation();
            self.scroll = 0.0; // A wheel from the preceding page cannot cross activation.
            let viewport = Viewport::new(self.normal_scale, 0.0).expect("valid DPI scale");
            let previous = (self.life.scope(), self.life.viewport());
            let was_recovery = previous.0.is_none();
            let Some(scope) = next.filter(|&scope| self.life.change_scope(scope, viewport)) else {
                self.browser.status = Status::Warning("Page not ready. Please wait.");
                self.hide(hwnd);
                return false;
            };
            self.navigation.switched(previous.0, previous.1, self.page_dpi.page_scale(), scope);
            if let Some(geometry) = self.geometry { self.page_dpi = geometry.metrics; }
            self.canvas_refusal = None;
            if was_recovery {
                self.browser = Browser::default();
                self.geometry = None; // Fit the first writable page after controls-only recovery.
            }
        }
        if changed_scope || version.revision != self.browser.revision {
            if next.is_some() && !self.life.set_pen(version.palette.active_pen().clone()) { self.hide(hwnd); return false; }
            let follow = changed_scope || self.browser.revision == 0 || self.browser.new_page_pending;
            self.browser.revision = version.revision;
            self.browser.position = version.position;
            if let Some(p) = self.browser.position.as_ref().filter(|_| follow) {
                let (chain, offset) = crate::demo_ui::page_list(p);
                self.browser.chain = chain;
                self.browser.trash = false;
                self.browser.panel_page = crate::demo_ui::FOLLOW_PAGE;
                self.browser.clear_list(offset);
            } else { self.browser.clear_list(0); }
            if changed_scope && self.browser.new_page_pending {
                self.life.eraser.selected = false;
                self.life.lasso.selected = false;
            }
            self.browser.moving = None;
            self.redraw_chrome(hwnd);
        }
        if let Some(reply) = self.life.transport().take_library_reply() {
            self.browser.action_pending = false;
            let new_page = std::mem::take(&mut self.browser.new_page_pending);
            let query = self.browser.query();
            match self.browser.list.receive(query, self.browser.revision, reply) {
                ListReply::Refreshed => self.browser.query_status = Status::default(), // Never clear the action result.
                ListReply::Retired => {} // Drain only: it was requested for an older scene.
                ListReply::Failed(error) => self.browser.query_status = Status::library_error(&error),
                ListReply::Stale => self.browser.query_status = Status::Warning("List unavailable. Try again."),
                ListReply::Action(result) => {
                    if matches!(result, LibraryResult::Action(Ok(_))) { self.browser.form = None; }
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

    fn redraw_chrome(&mut self, hwnd: HWND) {
        self.stop_navigation();
        self.life.invalidate();
        self.withdraw_content(hwnd);
        self.dirty = true;
    }

    fn stage_choice(&mut self, hwnd: HWND, hit: PaintHit) -> Option<(PaintHit, Act, bool)> {
        let (action, controls_only) = CB.with(|cb| {
            let frame = cb.front.get().filter(|f| f.tag == hit.tag && f.authoritative)?;
            let action = cb.chrome.try_borrow().ok()?.as_ref()?.cells.get(hit.index)?.action.clone()?;
            Some((action, frame.controls_only))
        })?;
        if let Act::Acknowledge(count) = action {
            if count == hit.lost { self.life.acknowledge_loss(count); }
            return None;
        }
        // Like Ctrl+Z/Y, stage before pump_after for a prompt offer, without a panel redraw.
        if let Act::History(direction) = action {
            if !controls_only { let _ = self.life.history(direction); }
            return None;
        }
        if let Act::PasteInk = action {
            if !controls_only { self.paste(hwnd); }
            return None;
        }
        Some((hit, action, controls_only))
    }

    fn choose(&mut self, hwnd: HWND, hit: PaintHit, action: Act, controls_only: bool) {
        if let Act::TogglePanel = action {
            if self.life.can_toggle_panel(hit.tag) {
                self.browser.strip = !self.browser.strip;
                self.browser.prefer_strip = self.browser.strip;
                // Withdraw the old receipt now. Refresh compares the new geometry
                // with the last one and runs the normal resize path before paint.
                self.redraw_chrome(hwnd);
            }
            return;
        }
        if let Act::PanelPage(page) = action {
            self.browser.panel_page = page;
            self.redraw_chrome(hwnd);
            return;
        }
        let Some(version) = self.life.transport().library_version().cloned() else { return };
        let palette = version.palette;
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
        self.browser.status = action.panel_status(self.browser.status);
        let mut mutation = None;
        match action {
            Act::History(_) | Act::Acknowledge(_) | Act::PanelPage(_) | Act::TogglePanel | Act::PasteInk => unreachable!("handled above"),
            Act::Jump(jump) => {
                if self.life.can_scroll_page() && !self.browser.action_pending {
                    if let Some((_, limits)) = self.navigation_canvas() {
                        let Ok(last) = self.life.transport().last_writing(hit.tag.generation) else { return };
                        let exact = self.life.viewport();
                        self.navigation.set_target(limits.jump(exact, jump, last), exact);
                    }
                }
                return;
            }
            Act::SetPdfMode(mode) => self.pdf.mode = mode,
            Act::ExportPdf(root) => {
                // No chrome redraw: exporting must not invalidate the next pen contact.
                self.pdf.start(&mut self.life, hit.tag.generation, root);
                return;
            }
            Act::Books => { self.browser.chain.clear(); self.browser.trash = false; self.browser.clear_list(0); self.browser.panel_page = 0; }
            Act::Up => { self.browser.chain.pop(); self.browser.trash = false; self.browser.clear_list(0); self.browser.panel_page = 0; }
            Act::Trash => { self.browser.trash = true; self.browser.clear_list(0); self.browser.panel_page = 0; }
            Act::Prev => self.browser.clear_list(self.browser.offset.saturating_sub(ROWS)),
            Act::Next => if let Some(offset) = self.browser.list.snapshot().and_then(|s| s.next_offset) { self.browser.clear_list(offset); },
            Act::Page(action) => mutation = Some(action),
            Act::Open(row) if row.kind == LibraryKind::Page => {
                if pageless { return; }
                mutation = Some(LibraryAction::SelectPage { id: row.id });
            },
            Act::Open(row) if self.browser.chain.len() < 2 => { self.browser.chain.push((row.id,row.name)); self.browser.clear_list(0); self.browser.panel_page = 0; }
            Act::Open(_) => return,
            Act::Pick(row) => { self.browser.selected = Some(row); self.browser.status = Status::Info("Choose an action for this item"); }
            Act::New => {
                let (kind, parent) = if let Some((kind, parent)) = controls_create { (kind, Some(parent)) }
                    else { (self.browser.kind(), self.browser.parent()) };
                self.browser.form(FormKind::New(kind, parent), "");
            },
            Act::Rename => if let Some(row) = self.browser.selected.clone() {
                self.browser.form(FormKind::Rename(row.id), if row.name_truncated { "" } else { &row.name });
            },
            Act::Delete => if let Some(row) = self.browser.selected.as_ref() { self.browser.form(FormKind::Delete(row.id), ""); },
            Act::Restore(id) => mutation = Some(if controls_only { LibraryAction::Restore { id } }
                else { LibraryAction::RestoreGroup { id } }),
            Act::Indent => if let Some(row) = &self.browser.selected { mutation = Some(LibraryAction::Indent { id: row.id }); },
            Act::Outdent => if let Some(row) = &self.browser.selected { mutation = Some(LibraryAction::Outdent { id: row.id }); },
            Act::Move => { self.browser.moving = self.browser.selected.take(); self.browser.status = Status::Info("Browse to a destination, then choose Before or End"); }
            Act::Place(placement) => if let Some(row) = self.browser.moving.as_ref() {
                mutation = Some(LibraryAction::Move { id: row.id, parent: self.browser.parent(), placement });
            },
            Act::Cancel => { if self.browser.form.take().is_none() { self.browser.moving = None; } self.browser.status = Status::Info("Cancelled"); }
            Act::Eraser => {
                self.life.selection = None;
                self.life.lasso.selected = false;
                self.life.eraser.select();
            }
            Act::Lasso => self.life.select_lasso(),
            Act::CopyInk => self.life.selection_action(SelectionAction::Copy(crate::clipboard_image::sequence())),
            Act::CutInk => self.life.selection_action(SelectionAction::Cut(crate::clipboard_image::sequence())),
            Act::DeleteInk => self.life.selection_action(SelectionAction::Delete),
            Act::Pen(slot) if self.life.selection.is_some() => {
                if let Some(pen) = palette.presets().get(slot) {
                    self.life.selection_action(SelectionAction::Recolor(pen.color));
                }
            }
            Act::Pen(slot) => {
                self.life.lasso.selected = false;
                self.life.eraser.selected = false;
                mutation = Some(LibraryAction::SelectPen { slot });
            }
            Act::EditPen => self.browser.form(FormKind::Pen(palette), ""),
            Act::Preset(edit) => if let Some(form) = self.browser.form.as_mut() { edit.apply(form); },
            Act::Confirm => if let Some(form) = self.browser.form.as_ref() {
                match form.confirm() {
                    Ok(action) => mutation = Some(action),
                    Err(message) => self.browser.status = Status::Warning(message),
                }
            },
        }
        if let Some(action) = mutation {
            let new_page = matches!(action, LibraryAction::NewPage);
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
            match result {
                Ok(()) => {
                    self.browser.retire_list(); // The owner consumes the proof even if revision stays the same.
                    self.browser.action_pending = true;
                    self.browser.new_page_pending = new_page;
                    self.browser.status = Status::Info("Saving…");
                }
                Err(TryError::Busy | TryError::Full) => self.browser.status = Status::Warning("Busy. Nothing changed."),
                Err(_) => self.browser.status = Status::Warning("Not ready. Nothing changed."),
            }
        }
        self.redraw_chrome(hwnd);
    }

    fn geometry_signal(&mut self, hwnd: HWND, signal: &Signals) {
        if signal.focus_lost || signal.close || signal.rebuild || signal.paint_failed {
            if signal.focus_lost { self.navigation.focus_lost(); }
            self.stop_navigation();
        }
        for id in signal.touch_losses.into_iter().filter(|id| *id != 0) {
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
        let signal = take_signals();
        self.life.during_dispatch(signal.close, signal.lost());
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

    fn input_surface(&mut self, hwnd: HWND, point: Option<ViewSample>, probe: PaintProbe) -> Surface {
        let controls_only = self.controls_only();
        let Some(p) = point else { return if controls_only || self.life.bound_to_control() { Surface::Controls(None) } else { Surface::Canvas } };
        let Some(geometry) = self.geometry else { return Surface::Controls(None) };
        if self.life.editing_overlay() && !geometry.canvas.contains(p.x, p.y) { return Surface::Controls(None); }
        // A captured stroke may leave the client across a canvas edge. Test
        // that edge, not the sidebar position; never clamp the actual sample.
        let (x, y) = if self.life.bound().is_some() && !self.life.bound_to_control() {
            (p.x.clamp(0., f64::from(self.client_size.0 - 1)), p.y.clamp(0., f64::from(self.client_size.1 - 1)))
        } else { (p.x, p.y) };
        let on_canvas_side = geometry.canvas.contains(x, y);
        if on_canvas_side && !controls_only && self.browser.form.is_none() { return Surface::Canvas; }
        if on_canvas_side || self.browser.action_pending || self.browser.list.awaiting_reply() || unsafe { GetFocus() } != hwnd
            || self.life.transport().library_version().map(|v| v.revision) != Some(self.browser.revision)
        { return Surface::Controls(None); }
        Surface::Controls(CB.with(|cb| {
            let frame = cb.front.get()?;
            if !frame.authoritative || frame.controls_only != controls_only
                || (controls_only && (self.browser.list.proof().is_none() || probe.receipt.is_some()))
                || !cb.chrome_painted.permits(probe, frame.tag, self.life.shown()) { return None; }
            let scene = cb.chrome.try_borrow().ok()?;
            let scene = scene.as_ref()?;
            let index = scene.hit(p.x, p.y)?;
            let lost = match scene.cells[index].action { Some(Act::Acknowledge(n)) => n, _ => 0 };
            Some(PaintHit { tag: frame.tag, index, lost })
        }))
    }

    fn input(&mut self, hwnd: HWND, msg: &MSG, promoted: bool, probe: PaintProbe) -> bool {
        match msg.message {
            WM_POINTERENTER | WM_POINTERLEAVE => {
                let id = demo_input::pointer_id(msg.wParam);
                if msg.message == WM_POINTERLEAVE {
                    self.navigation.pen_left(id, msg.time);
                } else if demo_input::pointer_type(msg.wParam) == Some(PT_PEN) {
                    self.navigation.pen_near(id, msg.time);
                    self.life.transport().cancel_navigation();
                }
                true
            }
            WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP => {
                let crossed = msg.message == WM_POINTERDOWN && self.copy_downs.take_pointer(demo_input::pen_message(msg));
                let id = demo_input::pointer_id(msg.wParam);
                let source = demo_input::pointer_type(msg.wParam);
                if source == Some(PT_TOUCH) {
                    self.touch(hwnd, msg, probe);
                    return true;
                }
                if source.is_none() && self.navigation.knows(id) {
                    self.navigation.capture_lost(id);
                    return true;
                }
                if source == Some(PT_PEN) {
                    let flags = demo_input::pointer_flags(msg.wParam);
                    if msg.message == WM_POINTERDOWN || flags & (POINTER_MESSAGE_FLAG_INRANGE | POINTER_MESSAGE_FLAG_INCONTACT) != 0 {
                        self.navigation.pen_near(id, msg.time);
                        self.life.transport().cancel_navigation();
                    } else { self.navigation.pen_left(id, msg.time); }
                }
                let envelope = demo_input::pen_message(msg);
                let bound = matches!(self.life.bound(), Some(Device::Pen { id, .. }) if id == envelope.id);
                let can_start = envelope.kind == Kind::Down && unsafe { GetFocus() } == hwnd && self.capture_available(hwnd);
                let (mut outcome, mut history) = demo_input::pen(hwnd, msg, can_start, source, |p| self.life.wants_pen_history(p));
                let mut surface = Surface::Canvas;
                if let PenRead::Decoded(ref mut p) = outcome {
                    let point = if self.life.bound_to_control() && p.kind == Kind::Up && p.point.is_none() {
                        pen_control_up(hwnd, *p)
                    } else { p.point };
                    surface = self.input_surface(hwnd, point, probe);
                    if !self.life.bound_to_control() {
                        if matches!(surface, Surface::Controls(_)) && bound { self.life.during_dispatch(false, true); }
                        if let (Some(geometry), Some(q)) = (self.geometry, &mut p.point) {
                            geometry.to_canvas(q);
                            for point in history.iter_mut().filter_map(|h| h.point.as_mut()) { geometry.to_canvas(point); }
                        }
                    }
                }
                self.fold_sent_signals(hwnd);
                // The initial and decode-time candidate signals coalesce until this one take.
                let candidate = CB.with(|cb| cb.pen_down.take()).map_or_else(PenDownVeto::default, |(_, veto)| veto);
                if crossed && matches!(outcome, PenRead::Decoded(_)) && self.life.veto_copy_start(msg.time, surface) {
                    return true;
                }
                self.life.pen_batch(envelope, outcome, candidate, surface, &history);
                self.dirty |= bound && !matches!(surface, Surface::Controls(_))
                    || !matches!(surface, Surface::Controls(_)) && matches!(outcome, PenRead::Decoded(_)) && envelope.kind == Kind::Down;
                true
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_MOUSEWHEEL => {
                let crossed = msg.message == WM_LBUTTONDOWN && self.copy_downs.take_mouse(msg.time);
                if promoted { return true; }
                if msg.message == WM_MOUSEWHEEL {
                    if self.life.can_scroll_page() && !self.browser.action_pending && self.browser.form.is_none() {
                        let delta = (msg.wParam.0 >> 16) as u16 as i16;
                        let ctrl = msg.wParam.0 & 0x0008 != 0; // MK_CONTROL is message-local.
                        if let Some((canvas, limits)) = self.navigation_canvas() {
                            let anchor = if ctrl {
                                demo_input::screen_point(hwnd, msg.lParam.0).filter(|p| canvas.contains(p.x, p.y))
                                    .map(|p| Point { x: p.x - f64::from(canvas.x), y: p.y - f64::from(canvas.y) })
                            } else { None };
                            if !ctrl || anchor.is_some() {
                                let exact = self.life.viewport();
                                let wanted = self.navigation.target.unwrap_or(exact);
                                self.navigation.set_motion(limits.wheel(wanted, delta, anchor), exact);
                            }
                        } else if !ctrl {
                            let limit = f64::from(DEMO_COORD_PT);
                            self.scroll = (self.scroll - f64::from(delta) * 0.6).clamp(-limit, limit);
                        }
                    }
                    return true;
                }
                let down = msg.message == WM_LBUTTONDOWN;
                if down { self.stop_navigation(); }
                let focused_down = down && unsafe { GetFocus() } == hwnd;
                let capture_surface = if focused_down {
                    let packet = demo_input::mouse(msg, Kind::Down, true, false);
                    self.input_surface(hwnd, packet.point, probe)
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
                if !down && bound && (!captured
                    || (msg.message == WM_MOUSEMOVE && msg.wParam.0 & MOUSE_LEFT_HELD == 0))
                { self.life.during_dispatch(false, true); }
                self.fold_sent_signals(hwnd);
                let kind = if down { Kind::Down } else if msg.message == WM_LBUTTONUP { Kind::Up } else { Kind::Move };
                if down || bound {
                    let mut packet = demo_input::mouse(msg, kind, focused_down, captured);
                    let surface = self.input_surface(hwnd, packet.point, probe);
                    let control = self.life.bound_to_control();
                    if !control {
                        if matches!(surface, Surface::Controls(_)) && bound { self.life.during_dispatch(false, true); }
                        if let (Some(geometry), Some(p)) = (self.geometry, &mut packet.point) { geometry.to_canvas(p); }
                    }
                    self.fold_sent_signals(hwnd);
                    self.life.packet_on(packet, surface);
                    self.dirty |= !control && (bound || matches!(surface, Surface::Canvas));
                } else if kind == Kind::Up {
                    // Loss may have cleared the binding during preflight. Dispose of the UP,
                    // but do not forget its queued time (also the mouse's native clock).
                    self.life.retire_unrouted(msg.time);
                }
                true
            }
            WM_CHAR if self.browser.form.is_some() && self.life.close() == Close::Open && !self.browser.action_pending => {
                let unit = msg.wParam.0 as u16;
                if let Some(form) = self.browser.form.as_mut().filter(|f| matches!(f.kind, FormKind::New(..) | FormKind::Rename(_))) {
                    if unit == 8 {
                        if form.text.pop().is_some_and(|u| (0xdc00..=0xdfff).contains(&u))
                            && form.text.last().is_some_and(|u| (0xd800..=0xdbff).contains(u)) { form.text.pop(); }
                    } else if unit >= 0x20 && unit != 0x7f && form.text.len() < MAX_LIBRARY_NAME_BYTES { form.text.push(unit); }
                    self.browser.status = Status::default();
                    self.redraw_chrome(hwnd);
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
        let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL.0)) } < 0;
        let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
        self.fold_sent_signals(hwnd);
        if ctrl && shift && key == usize::from(VK_Q.0) {
            if !repeat { let _ = self.life.request_handoff(); }
            return true;
        }
        if self.browser.form.is_some() {
            if key == usize::from(VK_ESCAPE.0) && !repeat { self.browser.form = None; self.browser.status = Status::default(); self.redraw_chrome(hwnd); return true; }
            if key == usize::from(b'A') && ctrl {
                if let Some(form) = &mut self.browser.form { form.text.clear(); }
                self.browser.status = Status::default();
                self.redraw_chrome(hwnd); return true;
            }
            // Ordinary keyboard text only; no clipboard, modal dialog, or nested pump.
            return false;
        }
        if key == usize::from(VK_ESCAPE.0) {
            if !repeat {
                let selected = self.life.selection.is_some() || self.life.lasso.selected;
                self.life.acknowledge_cancel();
                if selected { self.redraw_chrome(hwnd); }
            }
            return true;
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
                if !repeat && self.life.close() == Close::Open && !self.browser.action_pending && !self.browser.list.awaiting_reply() {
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

    fn finish_wheel_and_list(&mut self, hwnd: HWND) {
        let query = self.browser.query();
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

    fn withdraw_content(&self, hwnd: HWND) {
        let keep = CB.with(|cb| cb.chrome.borrow().as_ref().is_some_and(|scene|
            scene.retain_bitmap(self.controls_only(), self.geometry)));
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
        let had_pixels = CB.with(|cb| { cb.chrome_painted.clear(); cb.chrome.take().is_some() });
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
        if Some(front.tag.generation) != self.life.desired() || (front.preview && !overlay) {
            if Some(front.tag.generation) == self.life.desired() { self.life.retire_frame(); }
            self.stop_navigation();
            self.withdraw_content(hwnd);
            self.dirty = true;
            self.frame_message = "";
        }
    }

    fn refresh(&mut self, hwnd: HWND) {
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
        if self.geometry.is_none_or(|old| old.metrics != dpi || self.client_size.0 != width) {
            // Leave an open form or recovery controls visible. Otherwise Show can borrow
            // canvas space until the next width or DPI change, even on a narrow client.
            self.browser.strip = self.life.scope().is_some() && self.browser.form.is_none()
                && dpi.strip_for(width, self.browser.prefer_strip);
        }
        let Some(geometry) = Geometry::layout(dpi, width, client.bottom - client.top, self.browser.strip) else {
            self.geometry = None;
            self.frame_failure(hwnd, "Make the window larger.");
            return;
        };
        self.client_size = (width, client.bottom - client.top);
        let resized = self.geometry.replace(geometry).is_some_and(|old| old != geometry);
        if resized {
            self.life.resize_or_presentation_lost();
            self.browser.retire_list();
            self.withdraw_canvas_geometry(hwnd);
        }
        // Refresh runs after geometry loss has cancelled a live contact. For recovery (no active
        // page) or closing, retry applying the base DPI when the lifecycle next allows a view.
        if (resized || self.page_dpi != dpi || self.navigation.restore.is_some()) && self.life.scope().is_some() {
            let old = self.life.viewport();
            let scale = dpi.rescale_page(self.page_dpi, old.scale());
            let limits = Limits::new(geometry.canvas.w, geometry.canvas.h, self.normal_scale);
            let viewport = match self.navigation.restore {
                Some(saved) => limits.restore(saved),
                None => limits.bound(scale, old.scroll_x_pt(), old.scroll_y_pt()),
            };
            if self.life.set_viewport(viewport) { self.page_dpi = dpi; self.navigation.restore = None; }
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
        let Some(generation) = self.life.desired() else { return };
        let Some(palette) = self.life.transport().library_version().map(|v| v.palette.clone()) else { return };
        let paper = self.life.transport().paper();
        let query = Visible { scope, generation, viewport: self.life.viewport(), width, height };
        let outline = self.life.selection_box(self.pt_per_dip());
        let erasing = self.life.eraser_path().is_some();
        let erased = self.life.erase_preview(query);
        let px = self.px_per_dip();
        let busy = self.life.bound().is_some() || self.life.pending().is_some() || self.life.close() != Close::Open;
        let result = CB.with(|cb| {
            let Ok(mut bitmap) = cb.bitmap.try_borrow_mut() else { return Snapshot::Rejected };
            let shown = cb.guides.shown_rows(query);
            self.life.snapshot(|port, preview, following| {
                bitmap.paper = paper;
                port.images(false).clone_into(&mut bitmap.images);
                let transient = preview.is_some() || erasing;
                let frozen = busy || transient || port.has_unverified_ink();
                let ready = if frozen { None } else { port.page_guides(query) };
                let rows = if frozen {
                    shown.clone()
                } else {
                    ready.map_or_else(GuideRows::default, |g| GuideRows::from_plan(g, query.viewport, height))
                };
                let awaiting = ready.is_none() && rows.is_empty();
                let exact = port.try_snapshot(query, |actual, strokes| {
                    query.exact(actual, strokes, |current| {
                        // This is the ordinary A/B raster, once: the guides are background rows.
                        let overlay = if matches!(outline, Some((_, true))) { None } else { preview };
                        let (overlay, rest) = crate::demo_lifecycle::exact_overlays(overlay, following);
                        // Never cover paper, rules or pictures. An over-limit preview falls
                        // back to the untouched page, not a refusal of the committed frame.
                        let drawn = erased.as_ref().is_some_and(|ink| {
                            let strokes: Vec<_> = ink.iter().map(|i| i.stroke()).collect();
                            bitmap.render_with_preview(width, height, query.viewport, &strokes, None, &[], &rows).is_ok()
                        });
                        if !drawn { bitmap.render_with_preview(width, height, query.viewport, current, overlay, rest, &rows)?; }
                        if let Some((r, _)) = outline { bitmap.selection_box(query.viewport, r, px); }
                        Ok((!transient, transient, false, rows, awaiting))
                    })
                });
                if !matches!(exact, Snapshot::Pending) { return exact; }
                match port.try_unverified(query, preview, |base, overlay| bitmap.render_with_preview(
                    width, height, query.viewport, base, Some(overlay), following, &shown))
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
                self.dirty |= waiting_fresh; // ask for an exact committed frame as saving finishes
                let damage = CB.with(|cb| {
                    cb.painted.set(None);
                    let previous = cb.chrome.take();
                    cb.controls_full_paint.set(None);
                    *cb.chrome.borrow_mut() = Some(self.browser.scene(geometry, self.pdf.mode, Some(&palette), paper, self.life.eraser,
                        self.life.lasso, self.life.selection.is_some(), self.life.lost_strokes(), None));
                    let tag = PaintTag { generation, raster };
                    let guide_key = authoritative.then_some(GuideKey { view: query, tag });
                    if let Some(key) = guide_key { cb.guides.stage(key, rows, awaiting); }
                    else { cb.guides.withdraw(); }
                    cb.front.set(Some(Frame { tag, preview, authoritative, canvas, controls_only: false, guide_key }));
                    cb.chrome_painted.set(previous.as_ref().zip(cb.chrome.borrow().as_ref()))
                });
                if !invalidate_frame(hwnd, damage) {
                    self.frame_failure(hwnd, "Cannot refresh the page.");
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
        let Some(plan) = self.life.transport().page_guides(key.view).cloned() else { return };
        // Genuine damage stays with WM_PAINT. We neither create it nor bypass its input gates.
        if unsafe { GetUpdateRect(hwnd, None, false) }.as_bool() { return; }
        let still_exact = |cb: &Callbacks| cb.front.get().and_then(|f| f.guide_key) == Some(key)
            && cb.chrome_painted.get() == Some(key.tag) && !cb.destroyed.get()
            && !cb.loss.get() && !cb.rebuild.get() && !cb.close.get() && !cb.paint_failed.get();
        let rows = GuideRows::from_plan(&plan, key.view.viewport, key.view.height);
        let patch = CB.with(|cb| {
            if !still_exact(cb) || !cb.guides.begin_late(key, true) { return None; }
            cb.bitmap.try_borrow().ok()?.front()?.late_guide_patch(&rows)
        });
        let mut copied = GuideRows::default();
        if let Some(patch) = patch.filter(|p| p.rows().next().is_some()) {
            // No RefCell borrow crosses the native boundary. A sent message or genuine reentrant
            // paint may veto the optional copy, without interfering with ordinary painting.
            let continuing = || CB.with(|cb| still_exact(cb) && cb.guides.continuing(key));
            if continuing() {
                let hdc = unsafe { GetDC(Some(hwnd)) };
                if !hdc.0.is_null() {
                    if canvas_clip_covered(hdc, frame.canvas) {
                        copied = copy_late_rows(patch.rows(), continuing,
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
            }
        });
    }

    fn refuse_canvas(&mut self, hwnd: HWND, geometry: Geometry, why: &'static str) {
        // The extra exposed area may exceed the page budget. Give it back
        // before trying any fallback that would move or rescale the page.
        if geometry.strip && self.life.can_scroll_page() && !self.life.transport().has_unverified_ink() {
            self.browser.strip = false;
            self.redraw_chrome(hwnd);
            return;
        }
        // A wider client or different monitor may expose more strokes than the last
        // zoomed slice. Try the normal opening view before declaring a page unavailable.
        let normal = Viewport::new(self.normal_scale, 0.0).expect("valid DPI scale");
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
        self.paint_controls(hwnd, geometry, Some(why));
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
            *cb.chrome.borrow_mut() = Some(self.browser.scene(geometry, self.pdf.mode, None, Look::default(), self.life.eraser, self.life.lasso, false, self.life.lost_strokes(), unavailable));
            cb.controls_full_paint.set(authoritative.then_some(tag));
            cb.guides.withdraw();
            cb.front.set(Some(Frame { tag, preview: false, authoritative, canvas: geometry.canvas, controls_only: true, guide_key: None }));
        });
        if !unsafe { InvalidateRect(Some(hwnd), None, false) }.as_bool() { self.frame_failure(hwnd, "Cannot invalidate library controls"); }
    }

    fn frame_failure(&mut self, hwnd: HWND, why: &'static str) {
        self.stop_navigation();
        self.life.resize_or_presentation_lost();
        self.release_capture(hwnd, false);
        // Renderer still owns its last good bitmap; never show an old input mapping or cancelled draft.
        self.hide(hwnd);
        self.frame_message = why;
    }

    fn status(&mut self, hwnd: HWND) {
        let readiness = if self.capture_fault { "Mouse input blocked." }
            else if let Some(why) = self.canvas_refusal { why }
            else if self.life.is_current() { "" } else { self.frame_message };
        let library = if self.browser.action_pending { "" } else {
            self.browser.list.title_status(self.browser.status.text(), self.browser.query_status.text(), self.browser.strip)
        };
        let title = self.life.window_title(readiness, library, self.pdf.status());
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
        CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("NightInk"), WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT, CW_USEDEFAULT, 1040, 780, None, None, Some(instance), None)
    }.map_err(|_| "CreateWindowExW failed")?;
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
    let w = metrics.px(1040).min(work.right - work.left);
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
            navigation::detach();
            let _ = CB.try_with(|cb| cb.destroyed.set(true));
            unsafe { PostQuitMessage(0) };
        }
        WM_KILLFOCUS | WM_CANCELMODE | WM_MOVE => { let _ = CB.try_with(|cb| { cb.loss.set(true); cb.focus_lost.set(true); }); },
        WM_ACTIVATEAPP if wparam.0 == 0 => { let _ = CB.try_with(|cb| { cb.loss.set(true); cb.focus_lost.set(true); }); },
        WM_CAPTURECHANGED => {
            let _ = CB.try_with(|cb| { if cb.mouse_capture.get() { cb.loss.set(true); } });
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
        WM_SIZE => { let _ = CB.try_with(|cb| cb.rebuild.set(true)); },
        WM_DPICHANGED => {
            // Signal loss before SetWindowPos, which can synchronously dispatch size/paint.
            let _ = CB.try_with(|cb| cb.rebuild.set(true));
            if lparam.0 != 0 {
                let proposed = unsafe { *(lparam.0 as *const RECT) };
                let _ = unsafe { SetWindowPos(hwnd, None, proposed.left, proposed.top,
                    proposed.right - proposed.left, proposed.bottom - proposed.top, SWP_NOZORDER | SWP_NOACTIVATE) };
            }
        },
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
        let ended = unsafe { EndPaint(hwnd, &ps) }.as_bool();
        cb.painting.set(false);
        let (Ok(damage), true) = (painted, ended) else {
            cb.painted.set(None); cb.chrome_painted.clear(); cb.paint_failed.set(true);
            return;
        };
        if controls.is_some_and(|frame| armed != Some(frame.tag)) { cb.rebuild.set(true); return; }
        let authoritative = cb.front.get().filter(|f| f.authoritative && cb.motion.get().is_none());
        if let Some(tag) = cb.chrome_painted.painted(damage, authoritative.map(|f| f.tag)) {
            if let Some(key) = authoritative.and_then(|f| f.guide_key) { cb.guides.painted(key); }
            cb.painted.set(Some(tag));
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
    let Some(scene) = scene.as_ref() else {
        solid(hdc, brush, &area, PAGE)?;
        return Ok(Damage::default());
    };
    let canvas = scene.geometry.canvas;
    let bounds = rect(canvas);
    if area.right > bounds.left && area.left < bounds.right && area.bottom > bounds.top && area.top < bounds.bottom {
        if !scene.has_bitmap {
            solid(hdc, brush, &bounds, PAGE)?;
        } else {
            let owner = cb.bitmap.try_borrow().map_err(|_| ())?;
            present(hdc, brush, area, owner.front().ok_or(())?, canvas, cb.motion.get())?;
        }
    }
    // rcPaint alone can bound a complex region with holes.
    let covered = canvas_clip_covered(hdc, Box2 { x: area.left, y: area.top,
        w: area.right - area.left, h: area.bottom - area.top });
    let damage = Damage::new(PaintRect { left: area.left, top: area.top, right: area.right, bottom: area.bottom }, canvas, covered);
    if damage.panel { draw_chrome(hdc, brush, scene)?; }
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

const BINDING: [u8; 3] = [22, 25, 27];
const BUTTON: [u8; 3] = [36, 41, 44];
const HAIRLINE: [u8; 3] = [52, 59, 62];
const SELECTED: [u8; 3] = [32, 59, 54];
const MINT: [u8; 3] = [166, 226, 208];
const PRIMARY: [u8; 3] = [233, 233, 229];
const SECONDARY: [u8; 3] = [179, 186, 189];
const MUTED: [u8; 3] = [129, 137, 140];
const WARNING: [u8; 3] = [255, 218, 209];
const CORAL: [u8; 3] = [255, 154, 133];
const REGULAR: i32 = FW_NORMAL.0 as i32;
const SEMIBOLD: i32 = 600;

fn inset(r: RECT, by: i32) -> RECT {
    RECT { left: r.left + by, right: r.right - by, top: r.top + by, bottom: r.bottom - by }
}

// Return the caption's clip so no label can run onto a user-selected colour.
fn draw_swatch(hdc: HDC, brush: HBRUSH, m: Metrics, cell: &CellPaint, swatch: Swatch) -> Result<RECT, ()> {
    let r = rect(cell.rect);
    let centre = (r.left + r.right) / 2;
    match swatch {
        Swatch::Line(color) => {
            let mut sample = RECT { left: centre - m.px(12), right: centre + m.px(12),
                top: r.top + m.px(27), bottom: r.top + m.px(33) };
            if cell.swatch_rim() {
                solid(hdc, brush, &sample, MUTED)?;
                sample = inset(sample, m.px(1));
            }
            solid(hdc, brush, &sample, color)?;
            Ok(RECT { left: r.left + m.px(4), right: r.right - m.px(4), bottom: r.top + m.px(30), ..r })
        }
        Swatch::Tile(color) => {
            if cell.selected {
                solid(hdc, brush, &r, MINT)?;
                solid(hdc, brush, &inset(r, m.px(1)), BINDING)?;
            }
            let mut tile = inset(r, m.px(2));
            if cell.swatch_rim() {
                solid(hdc, brush, &tile, MUTED)?;
                tile = inset(tile, m.px(1));
            }
            solid(hdc, brush, &tile, color)?;
            if cell.text.is_empty() { return Ok(r); }
            // Tile captions are short slot numbers, checks or the editor's slot counter.
            let half = m.px(4 + 5 * cell.text.chars().count() as i32).min(cell.rect.w / 2 - m.px(2));
            let plaque = RECT { left: centre - half, right: centre + half,
                top: r.top + m.px(9), bottom: r.bottom - m.px(9) };
            solid(hdc, brush, &plaque, BINDING)?;
            Ok(plaque)
        }
    }
}

fn draw_chrome(hdc: HDC, brush: HBRUSH, chrome: &Chrome) -> Result<(), ()> {
    let g = chrome.geometry;
    let m = g.metrics;
    let panel = rect(g.panel);
    solid(hdc, brush, &panel, BINDING)?;
    solid(hdc, brush, &RECT { left: panel.right - m.px(1), ..panel }, HAIRLINE)?;
    if unsafe { SetBkMode(hdc, TRANSPARENT) } == 0 { return Err(()); }
    let mut font: Option<SelectedFont> = None;
    let mut label = |text: &str, mut bounds: RECT, color, size, weight, centred: bool, ellipsis: bool| {
        let height = m.px(size);
        if font.as_ref().is_none_or(|f| (f.height, f.weight) != (height, weight)) {
            // Restore the original font before selecting a replacement, including on failure.
            drop(font.take());
            font = Some(SelectedFont::new(hdc, height, weight)?);
        }
        let mut flags = DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER;
        if centred { flags |= DT_CENTER; }
        if ellipsis { flags |= DT_END_ELLIPSIS; }
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        if unsafe { SetTextColor(hdc, rgb(color)) }.0 == u32::MAX ||
            unsafe { DrawTextW(hdc, &mut wide, &mut bounds, flags) } == 0
        { return Err(()); }
        Ok(())
    };
    let loss = chrome.cells.first().is_some_and(|c| c.role == Role::Loss);
    for cell in &chrome.cells {
        let r = rect(cell.rect);
        if cell.divider_after {
            solid(hdc, brush, &RECT { left: g.panel_x(8), right: g.panel_x(416),
                top: r.bottom + m.px(2), bottom: r.bottom + m.px(3) }, HAIRLINE)?;
        }
        if cell.role == Role::Loss {
            // Two visual regions, one acknowledgement occurrence and one count.
            let split = r.right - m.px(if g.strip { 44 } else { 60 });
            solid(hdc, brush, &r, [69, 31, 29])?;
            solid(hdc, brush, &RECT { right: r.left + m.px(3), ..r }, CORAL)?;
            let ok = RECT { left: split, ..r };
            solid(hdc, brush, &ok, CORAL)?;
            label(&cell.text, RECT { left: r.left + m.px(12), right: split, ..r }, WARNING, 14, SEMIBOLD, false, false)?;
            label("OK", ok, PAGE, 15, SEMIBOLD, true, false)?;
            continue;
        }
        let disabled = cell.disabled(loss);
        let active = cell.selected && !disabled;
        if active && cell.role != Role::Tile {
            solid(hdc, brush, &r, SELECTED)?;
            solid(hdc, brush, &RECT { left: r.left, right: r.left + m.px(3),
                top: r.top + m.px(8), bottom: r.bottom - m.px(8) }, MINT)?;
        } else if !disabled && matches!(cell.role, Role::Page | Role::Button) {
            solid(hdc, brush, &r, BUTTON)?;
        }
        let centred = !matches!(cell.role, Role::Name | Role::DisabledName | Role::Heading | Role::Info | Role::Warning);
        let pad = m.px(if centred { 4 } else { 8 });
        let bounds = if let Some(swatch) = cell.swatch.filter(|_| !disabled) {
            draw_swatch(hdc, brush, m, cell, swatch)?
        } else {
            let bottom = if cell.role == Role::Pen { r.top + m.px(30) } else { r.bottom };
            RECT { left: r.left + pad, right: r.right - pad, bottom, ..r }
        };
        if cell.text.is_empty() { continue; }
        let colour = match cell.role {
            _ if disabled => MUTED,
            Role::Tile => PRIMARY,
            Role::Heading => MINT,
            _ if active => MINT,
            Role::Quiet | Role::Info => SECONDARY,
            Role::Warning => WARNING,
            _ => PRIMARY,
        };
        let weight = if active || matches!(cell.role, Role::Heading | Role::Page | Role::Warning) { SEMIBOLD } else { REGULAR };
        label(&cell.text, bounds, colour, cell.role.size(), weight, centred, cell.role != Role::Warning)?;
    }
    Ok(())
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
    motion: Option<crate::view_navigation::Preview>,
) -> Result<(), ()> {
    let w = i32::try_from(bitmap.width()).map_err(|_| ())?;
    let h = i32::try_from(bitmap.height()).map_err(|_| ())?;
    if area.left >= canvas.x + w || area.top >= canvas.y + h || area.right <= canvas.x || area.bottom <= canvas.y { return Err(()); }
    if (w,h) != (canvas.w,canvas.h) { return Err(()); }

    let image = u32::try_from(bitmap.bytes().len()).map_err(|_| ())?;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1,
            biBitCount: 32, biCompression: BI_RGB.0, biSizeImage: image, ..Default::default()
        },
        ..Default::default()
    };
    if let Some(preview) = motion {
        return navigation::paint_preview(hdc, brush, area, canvas, bitmap, info, preview);
    }
    let rows = unsafe {
        StretchDIBits(hdc, canvas.x, canvas.y, canvas.w, canvas.h, 0, 0, w, h, Some(bitmap.bytes().as_ptr().cast()), &info, DIB_RGB_COLORS, SRCCOPY)
    };
    let full_height = area.top <= canvas.y && area.bottom >= canvas.y + h;
    if rows == GDI_ERROR || rows <= 0 || (full_height && rows != h) { Err(()) } else { Ok(()) }
}
