//! Source-only translation for already retrieved ordinary input. No device opens/injection.
use crate::demo_lifecycle::{Device, Kind, Packet, PenFailure, PenMessage, PenRead};
use crate::demo_view::ViewSample;
use crate::tool::PenButtons;
use windows::Win32::Foundation::{HWND, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::Pointer::{
    GetPointerPenInfo, GetPointerType, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
    POINTER_FLAG_INCONTACT, POINTER_FLAG_UP, POINTER_PEN_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetMessageExtraInfo, MSG, PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED,
    PEN_MASK_PRESSURE, POINTER_INPUT_TYPE, POINTER_MESSAGE_FLAG_CANCELED, PT_MOUSE, PT_PEN,
    PT_TOUCH, PT_TOUCHPAD,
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

/// Keep conclusive non-pen and failed evidence distinct. No guessed source/ticks/geometry.
pub fn pen(hwnd: HWND, msg: &MSG, verified_focus: bool) -> PenRead {
    let id = pointer_id(msg.wParam);
    if id == 0 { return PenRead::Failed(PenFailure::TypeUnverified); }
    let mut kind = POINTER_INPUT_TYPE::default();
    if unsafe { GetPointerType(id, &mut kind) }.is_err() { return PenRead::Failed(PenFailure::TypeUnverified); }
    if kind == PT_MOUSE || kind == PT_TOUCH || kind == PT_TOUCHPAD { return PenRead::KnownNonPen; }
    if kind != PT_PEN { return PenRead::Failed(PenFailure::TypeUnverified); }
    let mut pen = POINTER_PEN_INFO::default();
    if unsafe { GetPointerPenInfo(id, &mut pen) }.is_err() { return PenRead::Failed(PenFailure::DetailsUnavailable); }
    let info = pen.pointerInfo;
    if info.pointerId != id || info.pointerType != PT_PEN || info.hwndTarget != hwnd
        || info.sourceDevice.0.is_null()
    { return PenRead::Failed(PenFailure::Identity); }
    let flags = info.pointerFlags.0;
    let down = flags & POINTER_FLAG_DOWN.0 != 0;
    let up = flags & POINTER_FLAG_UP.0 != 0;
    let message_flags = (msg.wParam.0 >> 16) as u16 as u32;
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
