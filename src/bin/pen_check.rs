//! Drives the pen prototype with simulated pen and touch input (Windows' own injection API) and
//! checks what it did. A real pen can still differ, so this does not replace trying one.
//! It never starts or closes the prototype: that window belongs to the person who opened it.
//! Being a windowed program keeps Windows from opening a console, so redirect the output to read it.
#![windows_subsystem = "windows"]

use nightink::optin;
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows::core::{w, Result, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Input::Pointer::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const TIP: u32 = 0;
const SIDE: u32 = PEN_FLAG_BARREL;
const BACK: u32 = PEN_FLAG_ERASER | PEN_FLAG_INVERTED;

fn ask(hwnd: HWND, what: usize) -> f64 {
    unsafe { SendMessageW(hwnd, WM_APP + 1, Some(WPARAM(what)), None).0 as f64 }
}

struct Rig {
    hwnd: HWND,
    pen: HSYNTHETICPOINTERDEVICE,
    touch: HSYNTHETICPOINTERDEVICE,
    origin: POINT,
    failed: u32,
}

impl Rig {
    fn ask(&self, what: usize) -> f64 {
        ask(self.hwnd, what)
    }
    fn at(&self, x: f32, y: f32) -> POINT {
        POINT { x: self.origin.x + x as i32, y: self.origin.y + y as i32 }
    }
    /// Stops keeping the window above all others, and leaves it open.
    fn release(&self) {
        let _ = unsafe { SetWindowPos(self.hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    }
    /// Never inject into anyone else's window.
    fn ours(&self, p: POINT) {
        let top = unsafe { GetAncestor(WindowFromPoint(p), GA_ROOT) };
        if top != self.hwnd {
            println!("STOPPED: another window is in the way");
            self.release();
            std::process::exit(2);
        }
    }
    fn pen(&self, x: f32, y: f32, pressure: f32, buttons: u32, flags: POINTER_FLAGS) {
        let p = self.at(x, y);
        self.ours(p);
        let mut i = POINTER_TYPE_INFO { r#type: PT_PEN, ..Default::default() };
        i.Anonymous.penInfo = POINTER_PEN_INFO {
            pointerInfo: POINTER_INFO { pointerType: PT_PEN, ptPixelLocation: p, pointerFlags: flags, ..Default::default() },
            penFlags: buttons,
            penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
            pressure: (pressure * 1024.0) as u32,
            tiltX: 20,
            tiltY: 10,
            ..Default::default()
        };
        if let Err(e) = unsafe { InjectSyntheticPointerInput(self.pen, &[i]) } {
            println!("  pen injection failed: {e}");
        }
    }
    fn hover(&self, x: f32, y: f32, buttons: u32) {
        let b = if buttons == BACK { PEN_FLAG_INVERTED } else { buttons };
        self.pen(x, y, 0.0, b, POINTER_FLAG_INRANGE | POINTER_FLAG_UPDATE);
        sleep(Duration::from_millis(12));
    }
    fn leave(&self, x: f32, y: f32) {
        self.pen(x, y, 0.0, 0, POINTER_FLAG_UPDATE);
        sleep(Duration::from_millis(650));
    }
    /// `f(t)` gives x, y, pressure and buttons for t in 0..=1.
    fn drag(&self, ms: u64, f: impl Fn(f32) -> (f32, f32, f32, u32)) {
        let start = Instant::now();
        let n = (ms / 4).max(2);
        for i in 0..=n {
            let (x, y, p, b) = f(i as f32 / n as f32);
            if i == 0 {
                self.hover(x, y, b);
            }
            let state = if i == 0 { POINTER_FLAG_DOWN } else { POINTER_FLAG_UPDATE };
            self.pen(x, y, p, b, POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | state);
            sleep(Duration::from_millis(4 * (i + 1)).saturating_sub(start.elapsed()));
        }
        let (x, y, _, b) = f(1.0);
        self.pen(x, y, 0.0, if b == BACK { PEN_FLAG_INVERTED } else { b }, POINTER_FLAG_INRANGE | POINTER_FLAG_UP);
        sleep(Duration::from_millis(60));
    }
    fn touch(&self, pts: &[(f32, f32)], size: i32, flags: POINTER_FLAGS) {
        let all: Vec<_> = pts.iter().enumerate().map(|(k, &(x, y))| {
            let p = self.at(x, y);
            self.ours(p);
            let mut i = POINTER_TYPE_INFO { r#type: PT_TOUCH, ..Default::default() };
            i.Anonymous.touchInfo = POINTER_TOUCH_INFO {
                pointerInfo: POINTER_INFO { pointerType: PT_TOUCH, pointerId: k as u32, ptPixelLocation: p, pointerFlags: flags, ..Default::default() },
                touchMask: TOUCH_MASK_CONTACTAREA,
                rcContact: RECT { left: p.x - size / 2, top: p.y - size / 2, right: p.x + size / 2, bottom: p.y + size / 2 },
                ..Default::default()
            };
            i
        }).collect();
        if let Err(e) = unsafe { InjectSyntheticPointerInput(self.touch, &all) } {
            println!("  touch injection failed: {e}");
        }
        sleep(Duration::from_millis(8));
    }
    fn fingers(&self, size: i32, steps: usize, f: impl Fn(f32) -> Vec<(f32, f32)>) {
        let on = POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_CONFIDENCE;
        self.touch(&f(0.0), size, on | POINTER_FLAG_DOWN);
        for i in 1..=steps {
            self.touch(&f(i as f32 / steps as f32), size, on | POINTER_FLAG_UPDATE);
        }
        self.touch(&f(1.0), size, POINTER_FLAG_UP);
        sleep(Duration::from_millis(60));
    }
    fn check(&mut self, what: &str, ok: bool, detail: String) {
        println!("{} {what} [{detail}]", if ok { "ok  " } else { "FAIL" });
        self.failed += !ok as u32;
    }
    fn view(&self) -> (f64, f64, f64) {
        (self.ask(2), self.ask(3), self.ask(4))
    }
}

fn idle_ms() -> u32 {
    let mut i = LASTINPUTINFO { cbSize: 8, dwTime: 0 };
    unsafe { let _ = GetLastInputInfo(&mut i); GetTickCount().wrapping_sub(i.dwTime) }
}

fn main() -> Result<()> {
    optin::or_exit(optin::input_injection(std::env::args_os().skip(1)));
    if idle_ms() < 20_000 {
        println!("STOPPED: someone is using the computer");
        std::process::exit(2);
    }
    unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); };
    let mut hwnd = HWND::default();
    for _ in 0..100 {
        sleep(Duration::from_millis(50));
        if let Ok(h) = unsafe { FindWindowW(w!("NightInkPenPrototype"), None) } {
            hwnd = h;
            break;
        }
    }
    if hwnd.is_invalid() || ask(hwnd, optin::IDENTITY_QUERY) != optin::IDENTITY as f64 {
        println!("STOPPED: no prototype with the current safety gates is open");
        std::process::exit(2);
    }
    if ask(hwnd, 0) != 0.0 {
        println!("STOPPED: the prototype already has strokes on its page");
        std::process::exit(2);
    }
    let mut origin = POINT::default();
    let (pen, touch) = unsafe {
        SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE)?;
        sleep(Duration::from_millis(500));
        let _: BOOL = ClientToScreen(hwnd, &mut origin);
        (
            CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE)?,
            CreateSyntheticPointerDevice(PT_TOUCH, 5, POINTER_FEEDBACK_NONE)?,
        )
    };
    let mut r = Rig { hwnd, pen, touch, origin, failed: 0 };

    let start = r.view();
    r.drag(500, |t| (300.0 + 600.0 * t, 500.0 + 40.0 * (t * 20.0).sin(), 0.05 + 0.9 * t, TIP));
    let (max, min) = (r.ask(6), r.ask(7));
    r.check("the tip draws one stroke", r.ask(0) == 1.0, format!("{} strokes, {} points", r.ask(0), r.ask(16)));
    r.check("pressure changes the width", max > min * 3.0, format!("radius {min}..{max} thousandths of a pt"));

    // Pen still hovering while a palm-like and a finger-like touch land.
    r.hover(900.0, 500.0, TIP);
    r.fingers(80, 15, |t| vec![(1400.0, 1000.0 - 300.0 * t)]);
    r.check("touch does nothing while the pen is near", r.view() == start && r.ask(0) == 1.0, format!("{:?}", r.view()));
    r.leave(900.0, 500.0);

    r.fingers(80, 15, |t| vec![(1400.0, 1000.0 - 300.0 * t)]);
    let scrolled = r.view();
    r.check("one finger scrolls and never draws", scrolled.1 > start.1 && scrolled.2 == start.2 && r.ask(0) == 1.0, format!("{scrolled:?}"));
    r.fingers(80, 15, |t| vec![(1200.0 - 150.0 * t, 700.0), (1400.0 + 150.0 * t, 700.0)]);
    let zoomed = r.view();
    r.check("two fingers zoom", zoomed.2 > start.2 * 1.5 && r.ask(0) == 1.0, format!("{zoomed:?}"));
    r.fingers(80, 15, |t| vec![(1050.0 + 150.0 * t, 700.0), (1550.0 - 150.0 * t, 700.0)]);
    r.fingers(80, 15, |t| vec![(1400.0, 700.0 + 300.0 * t)]);
    let v = r.view();
    r.fingers(420, 15, |t| vec![(1400.0, 1000.0 - 300.0 * t)]);
    r.check("a palm-sized touch does nothing", r.view() == v, format!("{:?}", r.view()));

    // Fresh strokes to lasso and erase at known places.
    let before = r.ask(0);
    r.drag(150, |t| (300.0 + 200.0 * t, 900.0, 0.5, TIP));
    r.drag(150, |t| (1000.0 + 200.0 * t, 900.0, 0.5, TIP));
    let round = |t: f32| { let a = t * std::f32::consts::TAU; (400.0 + 200.0 * a.cos(), 900.0 + 120.0 * a.sin()) };
    r.drag(400, |t| { let p = round(t); (p.0, p.1, 0.4, SIDE) });
    r.check("side button lassoes instead of drawing", r.ask(0) == before + 2.0 && r.ask(1) == 1.0, format!("{} strokes, {} selected", r.ask(0), r.ask(1)));
    r.drag(400, |t| { let p = round((t * 1.25).min(1.0)); (p.0, p.1, 0.4, if t < 0.8 { SIDE } else { TIP }) });
    r.check("releasing the button mid-drag ends the lasso cleanly", r.ask(0) == before + 2.0 && r.ask(1) == 1.0 && r.ask(9) == 2.0, format!("{} strokes, {} selected, {} lassos", r.ask(0), r.ask(1), r.ask(9)));
    r.drag(100, |t| (300.0 + 100.0 * t, 1100.0, 0.5, TIP));
    r.check("next stroke is back to the pen", r.ask(0) == before + 3.0, format!("{} strokes", r.ask(0)));
    r.drag(60, |t| (1100.0, 800.0 + 200.0 * t, 0.3, BACK));
    if r.ask(18) as u32 & BACK == 0 {
        // Windows 11 build 26300 drops these flags from injected pens, so only a real pen can show this.
        println!("SKIP the eraser end erases [Windows does not pass the eraser flag from simulated pens]");
    } else {
        r.check("the eraser end erases", r.ask(8) == 1.0, format!("{} erased", r.ask(8)));
    }

    // Timing: eight seconds of continuous writing.
    for k in 0..4 {
        r.drag(2000, |t| (300.0 + 1500.0 * t, 650.0 + k as f32 * 60.0 + 30.0 * (t * 150.0).sin(), 0.5, TIP));
    }
    println!("ink trail available: {}  antialiasing: {}x", r.ask(10), r.ask(17));
    println!("screen {:.1} Hz | input->sent {:.2} ms, p95 {:.2} | input->shown {:.2} ms, p95 {:.2}",
        r.ask(11) / 100.0, r.ask(12) / 1000.0, r.ask(13) / 1000.0, r.ask(14) / 1000.0, r.ask(15) / 1000.0);
    r.leave(1800.0, 830.0);
    r.release();
    println!("{} failed", r.failed);
    std::process::exit((r.failed > 0) as i32);
}
