//! Reads pen and touch input from WM_POINTER messages at the digitizer's full rate and precision.

use crate::tool::PenButtons;
use std::collections::HashMap;
use windows::Win32::Foundation::{HANDLE, HWND, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::Pointer::*;
use windows::Win32::UI::WindowsAndMessaging::{PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED, PT_PEN, PT_TOUCH};

#[derive(Clone, Copy, Debug)]
pub struct PenPoint {
    /// Client-area pixels, with fractions.
    pub x: f32,
    pub y: f32,
    pub pressure: f32,
    pub tilt: (i32, i32),
    pub buttons: PenButtons,
    /// The flags exactly as Windows reported them, for diagnosing.
    pub raw_buttons: u32,
    pub in_contact: bool,
    pub in_range: bool,
    pub canceled: bool,
    /// When the system received the sample, in performance-counter ticks.
    pub time: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct TouchPoint {
    pub x: f32,
    pub y: f32,
    pub w_px: f32,
    pub h_px: f32,
    pub confident: bool,
    pub canceled: bool,
    pub time: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Pen,
    Touch,
    Other,
}

pub fn id_of(w: WPARAM) -> u32 {
    (w.0 & 0xffff) as u32
}

pub fn kind_of(id: u32) -> Kind {
    let mut t = Default::default();
    match unsafe { GetPointerType(id, &mut t) } {
        Ok(()) if t == PT_PEN => Kind::Pen,
        Ok(()) if t == PT_TOUCH => Kind::Touch,
        _ => Kind::Other,
    }
}

/// Per-device mapping from digitizer units (0.01 mm) to screen pixels.
#[derive(Default)]
pub struct Digitizers {
    rects: HashMap<isize, (RECT, RECT)>,
}

impl Digitizers {
    /// Sub-pixel screen position. The digitizer resolves far finer than a pixel, and rounding to
    /// whole pixels makes slow handwriting look jagged.
    fn precise(&mut self, info: &POINTER_INFO) -> (f32, f32) {
        let px = info.ptPixelLocationRaw;
        let key = info.sourceDevice.0 as isize;
        let (dev, disp) = *self.rects.entry(key).or_insert_with(|| {
            let (mut a, mut b) = (RECT::default(), RECT::default());
            if key != 0 {
                let _ = unsafe { GetPointerDeviceRects(HANDLE(key as *mut _), &mut a, &mut b) };
            }
            (a, b)
        });
        let (dw, dh) = ((dev.right - dev.left) as f32, (dev.bottom - dev.top) as f32);
        if dw > 0.0 && dh > 0.0 {
            let h = info.ptHimetricLocationRaw;
            let x = disp.left as f32 + (h.x - dev.left) as f32 * (disp.right - disp.left) as f32 / dw;
            let y = disp.top as f32 + (h.y - dev.top) as f32 * (disp.bottom - disp.top) as f32 / dh;
            // If the two disagree the mapping is wrong for this device (rotated or remapped).
            if (x - px.x as f32).abs() < 2.5 && (y - px.y as f32).abs() < 2.5 {
                return (x, y);
            }
        }
        (px.x as f32, px.y as f32)
    }

    /// Call when the display changes.
    pub fn forget(&mut self) {
        self.rects.clear();
    }

    /// All pen samples since the last message, oldest first.
    pub fn pen(&mut self, hwnd: HWND, id: u32) -> Vec<PenPoint> {
        let origin = client_origin(hwnd);
        let mut n = 0u32;
        let _ = unsafe { GetPointerPenInfoHistory(id, &mut n, None) };
        let mut buf = vec![POINTER_PEN_INFO::default(); n.clamp(1, 1024) as usize];
        n = buf.len() as u32;
        if unsafe { GetPointerPenInfoHistory(id, &mut n, Some(buf.as_mut_ptr())) }.is_err() {
            buf.truncate(1);
            n = 1;
            if unsafe { GetPointerPenInfo(id, &mut buf[0]) }.is_err() {
                return vec![];
            }
        }
        buf.truncate((n as usize).min(buf.len()));
        buf.iter()
            .rev()
            .map(|i| {
                let info = &i.pointerInfo;
                let (x, y) = self.precise(info);
                let has = |f: POINTER_FLAGS| info.pointerFlags.0 & f.0 != 0;
                PenPoint {
                    x: x - origin.x as f32,
                    y: y - origin.y as f32,
                    // A pen that reports no pressure draws at its nominal width.
                    pressure: if i.penMask & 1 != 0 { i.pressure as f32 / 1024.0 } else { 0.5 },
                    tilt: (i.tiltX, i.tiltY),
                    buttons: PenButtons {
                        barrel: i.penFlags & PEN_FLAG_BARREL != 0,
                        eraser: i.penFlags & (PEN_FLAG_ERASER | PEN_FLAG_INVERTED) != 0,
                    },
                    raw_buttons: i.penFlags,
                    in_contact: has(POINTER_FLAG_INCONTACT),
                    in_range: has(POINTER_FLAG_INRANGE),
                    canceled: has(POINTER_FLAG_CANCELED),
                    time: info.PerformanceCount as i64,
                }
            })
            .collect()
    }

    pub fn touch(&mut self, hwnd: HWND, id: u32) -> Option<TouchPoint> {
        let origin = client_origin(hwnd);
        let mut i = POINTER_TOUCH_INFO::default();
        unsafe { GetPointerTouchInfo(id, &mut i) }.ok()?;
        let (x, y) = self.precise(&i.pointerInfo);
        let r = i.rcContact;
        Some(TouchPoint {
            x: x - origin.x as f32,
            y: y - origin.y as f32,
            w_px: (r.right - r.left) as f32,
            h_px: (r.bottom - r.top) as f32,
            confident: i.pointerInfo.pointerFlags.0 & POINTER_FLAG_CONFIDENCE.0 != 0,
            canceled: i.pointerInfo.pointerFlags.0 & POINTER_FLAG_CANCELED.0 != 0,
            time: i.pointerInfo.PerformanceCount as i64,
        })
    }
}

fn client_origin(hwnd: HWND) -> POINT {
    let mut p = POINT::default();
    let _ = unsafe { ClientToScreen(hwnd, &mut p) };
    p
}
