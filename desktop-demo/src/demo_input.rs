//! Source-only translation for already retrieved ordinary input. No device opens/injection.
use crate::demo_lifecycle::{read_pen_history, Device, Kind, Packet, PenFailure, PenMessage, PenRead};
use crate::demo_lifecycle::precise_pen::{Basis, HistoryOffsets, Offset, RawPosition, Rect, Start};
use crate::demo_view::ViewSample;
use crate::tool::PenButtons;
use crate::view_navigation::{Point, Touch, TouchPhase};
use windows::Win32::Foundation::{HANDLE, HWND, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::Pointer::{
    GetPointerDeviceRects, GetPointerPenInfo, GetPointerPenInfoHistory, GetPointerTouchInfo, GetPointerType, POINTER_FLAG_CANCELED,
    POINTER_FLAG_CAPTURECHANGED, POINTER_FLAG_NEW, POINTER_FLAG_UPDATE,
    POINTER_FLAG_CONFIDENCE, POINTER_FLAG_DOWN,
    POINTER_FLAG_INCONTACT, POINTER_FLAG_UP, POINTER_INFO, POINTER_PEN_INFO, POINTER_TOUCH_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetMessageExtraInfo, MSG, PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED,
    PEN_MASK_PRESSURE, POINTER_INPUT_TYPE, POINTER_MESSAGE_FLAG_CANCELED, POINTER_MESSAGE_FLAG_INCONTACT,
    PT_MOUSE, PT_PEN,
    PT_TOUCH, PT_TOUCHPAD, TOUCH_MASK_CONTACTAREA,
    WM_POINTERDOWN, WM_POINTERUP,
};

pub fn pointer_id(wparam: WPARAM) -> u32 { (wparam.0 & 0xffff) as u32 }
pub fn promoted_mouse() -> bool {
    (unsafe { GetMessageExtraInfo() }.0 as u32) & 0xffff_ff00 == 0xff51_5700
}

pub fn mouse(msg: &MSG, kind: Kind, verified_focus: bool, captured: bool) -> Packet {
    let x = msg.lParam.0 as u16 as i16;
    let y = (msg.lParam.0 >> 16) as u16 as i16;
    Packet {
        device: Device::Mouse, kind, queued_ms: msg.time, input_ms: msg.time, frame: 0, counter: 0,
        point: Some(ViewSample { x: f64::from(x), y: f64::from(y), pressure: 0.5 }),
        buttons: PenButtons { barrel: false, eraser: false }, verified_start: verified_focus, captured_mouse: captured,
    }
}

pub fn pen_message(msg: &MSG) -> PenMessage {
    let kind = match msg.message { WM_POINTERDOWN => Kind::Down, WM_POINTERUP => Kind::Up, _ => Kind::Move };
    PenMessage { id: pointer_id(msg.wParam), kind, queued_ms: msg.time }
}

pub fn pointer_type(wparam: WPARAM) -> Option<POINTER_INPUT_TYPE> {
    let mut kind = POINTER_INPUT_TYPE::default();
    let id = pointer_id(wparam);
    (id != 0 && unsafe { GetPointerType(id, &mut kind) }.is_ok()).then_some(kind)
}

pub fn pointer_flags(wparam: WPARAM) -> u32 { (wparam.0 >> 16) as u16 as u32 }

pub fn screen_point(hwnd: HWND, packed: isize) -> Option<Point> {
    let mut p = POINT { x: i32::from(packed as i16), y: i32::from((packed >> 16) as i16) };
    unsafe { ScreenToClient(hwnd, &mut p) }.as_bool().then_some(Point { x: f64::from(p.x), y: f64::from(p.y) })
}

/// The touch route consumes only real pointer packets retrieved for this HWND. Failed or
/// cancelled evidence can retire a finger but never start one or synthesize a click.
pub fn touch(hwnd: HWND, msg: &MSG, palm_px: f64) -> Touch {
    let id = pointer_id(msg.wParam);
    let cancel = Touch { id, phase: TouchPhase::Cancel, point: Point::default(), finger: false, time: msg.time };
    let mut touch = POINTER_TOUCH_INFO::default();
    if pointer_flags(msg.wParam) & POINTER_MESSAGE_FLAG_CANCELED != 0
        || unsafe { GetPointerTouchInfo(id, &mut touch) }.is_err() { return cancel; }
    let info = touch.pointerInfo;
    let flags = info.pointerFlags.0;
    let down = msg.message == WM_POINTERDOWN;
    let up = msg.message == WM_POINTERUP;
    if info.pointerId != id || info.pointerType != PT_TOUCH || info.hwndTarget != hwnd
        || info.sourceDevice.0.is_null() || flags & POINTER_FLAG_CANCELED.0 != 0
        || down != (flags & POINTER_FLAG_DOWN.0 != 0) || up != (flags & POINTER_FLAG_UP.0 != 0)
        || (!up && flags & POINTER_FLAG_INCONTACT.0 == 0)
    { return cancel; }
    let mut p = info.ptPixelLocation;
    if !unsafe { ScreenToClient(hwnd, &mut p) }.as_bool() { return cancel; }
    let r = touch.rcContact;
    let large = touch.touchMask & TOUCH_MASK_CONTACTAREA != 0
        && (f64::from(r.right) - f64::from(r.left)).max(f64::from(r.bottom) - f64::from(r.top)) > palm_px;
    Touch {
        id, time: msg.time, phase: if down { TouchPhase::Down } else if up { TouchPhase::Up } else { TouchPhase::Move },
        point: Point { x: f64::from(p.x), y: f64::from(p.y) },
        finger: !large && (up || flags & POINTER_FLAG_CONFIDENCE.0 != 0),
    }
}

fn raw_position(info: POINTER_INFO) -> RawPosition {
    let xy = |p: POINT| [p.x, p.y];
    RawPosition { himetric: xy(info.ptHimetricLocationRaw), raw_pixel: xy(info.ptPixelLocationRaw), pixel: xy(info.ptPixelLocation) }
}

/// Query only on an otherwise eligible pen Down, using the decoded source handle.
/// Do not keep a handle or a failed/stale rectangle beyond this contact.
pub(crate) fn precise_start(p: Packet, epoch: u64, raw: RawPosition) -> Option<Start> {
    let Device::Pen { native_device, .. } = p.device else { return None };
    if native_device == 0 { return None; }
    let (mut device, mut display) = (RECT::default(), RECT::default());
    unsafe { GetPointerDeviceRects(HANDLE(native_device as *mut _), &mut device, &mut display) }.ok()?;
    let rect = |r: RECT| Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
    let basis = Basis::new(p.device, epoch, rect(device), rect(display))?;
    Some(Start { basis, offset: basis.offset(p.device, epoch, raw)? })
}

pub(crate) struct PenGeometry {
    pub(crate) raw: RawPosition,
    pub(crate) tail: Option<Offset>,
}

/// Obtain the ordinary packet first. Only an active drawing move can request
/// additional geometry, and it cannot change the original read result. Preserve
/// reported count even when history is skipped or decoding/precision fails.
pub(crate) fn pen(hwnd: HWND, msg: &MSG, verified_focus: bool, kind: Option<POINTER_INPUT_TYPE>,
    basis: Option<Basis>, epoch: u64, history_offsets: &mut Option<HistoryOffsets>,
    wants_history: impl FnOnce(Packet) -> bool)
    -> (PenRead, u32, Vec<Packet>, Option<PenGeometry>) {
    let mut pen = POINTER_PEN_INFO::default();
    let outcome = read_pen(hwnd, msg, verified_focus, kind, &mut pen);
    let PenRead::Decoded(p) = outcome else { return (outcome, 0, Vec::new(), None) };
    let info = pen.pointerInfo;
    let geometry = (p.point.is_some() && (p.verified_start || basis.is_some())).then(|| {
        let raw = raw_position(info);
        PenGeometry { raw, tail: basis.and_then(|b| b.offset(p.device, epoch, raw)) }
    });
    let tail = geometry.as_ref().and_then(|q| q.tail);
    if info.historyCount <= 1 || !wants_history(p) || pointer_flags(msg.wParam) & POINTER_MESSAGE_FLAG_INCONTACT == 0
        || pen.penMask & PEN_MASK_PRESSURE == 0
        || pen.penFlags != 0 || info.pointerFlags.0 & POINTER_FLAG_UPDATE.0 == 0
        || info.pointerFlags.0 & (POINTER_FLAG_CAPTURECHANGED.0 | POINTER_FLAG_NEW.0) != 0
        || info.ButtonChangeType.0 != 0
    { return (outcome, info.historyCount, Vec::new(), geometry); }
    let history = read_pen_history(info.historyCount, |entries: &mut [POINTER_PEN_INFO]| {
        let mut count = entries.len() as u32;
        unsafe { GetPointerPenInfoHistory(info.pointerId, &mut count, Some(entries.as_mut_ptr())) }.ok()?;
        Some(count)
    }, |entry| {
        // Same contact flags (including pointer buttons), no transition, real pressure.
        if entry.pointerInfo.pointerFlags != info.pointerFlags || entry.pointerInfo.ButtonChangeType.0 != 0
            || entry.penFlags != pen.penFlags || entry.penMask & PEN_MASK_PRESSURE == 0 { return None; }
        let PenRead::Decoded(q) = decode_pen(hwnd, msg, false, entry) else { return None };
        Some(if let (Some(basis), Some(tail)) = (basis, tail) {
            history_offsets.get_or_insert_with(HistoryOffsets::new).record(basis, epoch, q, raw_position(entry.pointerInfo), p, tail)
        } else { q })
    });
    if history.is_empty() { *history_offsets = None; }
    (outcome, info.historyCount, history, geometry)
}

/// Keep conclusive non-pen and failed evidence distinct. No guessed source/ticks/geometry.
fn read_pen(hwnd: HWND, msg: &MSG, verified_focus: bool, kind: Option<POINTER_INPUT_TYPE>, pen: &mut POINTER_PEN_INFO) -> PenRead {
    let id = pointer_id(msg.wParam);
    let Some(kind) = kind else { return PenRead::Failed(PenFailure::TypeUnverified) };
    if kind == PT_MOUSE || kind == PT_TOUCH || kind == PT_TOUCHPAD { return PenRead::KnownNonPen; }
    if kind != PT_PEN { return PenRead::Failed(PenFailure::TypeUnverified); }
    if unsafe { GetPointerPenInfo(id, pen) }.is_err() { return PenRead::Failed(PenFailure::DetailsUnavailable); }
    decode_pen(hwnd, msg, verified_focus, *pen)
}

fn decode_pen(hwnd: HWND, msg: &MSG, verified_focus: bool, pen: POINTER_PEN_INFO) -> PenRead {
    let id = pointer_id(msg.wParam);
    let info = pen.pointerInfo;
    if info.pointerId != id || info.pointerType != PT_PEN || info.hwndTarget != hwnd
        || info.sourceDevice.0.is_null()
    { return PenRead::Failed(PenFailure::Identity); }
    let flags = info.pointerFlags.0;
    let down = flags & POINTER_FLAG_DOWN.0 != 0;
    let up = flags & POINTER_FLAG_UP.0 != 0;
    let message_flags = pointer_flags(msg.wParam);
    if flags & POINTER_FLAG_CANCELED.0 != 0 || message_flags & POINTER_MESSAGE_FLAG_CANCELED != 0 {
        return PenRead::Failed(PenFailure::Cancelled);
    }
    if down != (msg.message == WM_POINTERDOWN) || up != (msg.message == WM_POINTERUP) {
        return PenRead::Failed(PenFailure::Identity);
    }
    let point = if flags & POINTER_FLAG_INCONTACT.0 != 0 {
        let mut pt = info.ptPixelLocation;
        if !unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() { return PenRead::Failed(PenFailure::ClientMapping); }
        let pressure = if pen.penMask & PEN_MASK_PRESSURE == 0 { 0.5 }
            else if pen.pressure <= 1024 { pen.pressure as f32 / 1024.0 }
            else { return PenRead::Failed(PenFailure::Pressure); };
        Some(ViewSample { x: f64::from(pt.x), y: f64::from(pt.y), pressure })
    } else { None };
    PenRead::Decoded(Packet {
        device: Device::Pen { id, native_device: info.sourceDevice.0 as usize },
        kind: if down { Kind::Down } else if up { Kind::Up } else { Kind::Move },
        queued_ms: msg.time, input_ms: info.dwTime, frame: info.frameId, counter: info.PerformanceCount,
        point, verified_start: down && verified_focus && point.is_some(), captured_mouse: false,
        buttons: PenButtons {
            barrel: pen.penFlags & PEN_FLAG_BARREL != 0,
            eraser: pen.penFlags & (PEN_FLAG_INVERTED | PEN_FLAG_ERASER) != 0,
        },
    })
}
