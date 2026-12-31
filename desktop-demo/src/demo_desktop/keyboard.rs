//! One UI-thread pane, never a keyboard hook or a synthetic input source.
use crate::demo_ui::{Box2, Geometry};

#[derive(Default)]
pub(super) struct Keyboard {
    #[cfg(windows)]
    pane: Option<native::Pane>,
    pub(super) bounds: Option<Box2>,
    pub(super) expected: bool,
    deadline: Option<u64>,
    requested: bool,
    slate: bool,
    owned: bool,
}

fn clipped(g: Geometry, [x, y, w, h]: [f32; 4]) -> Option<Box2> {
    if !(w > 0. && h > 0. && [x,y,w,h,x+w,y+h].iter().all(|n| n.is_finite())) { return None; }
    let c = g.canvas;
    let px = |v: f32| (f64::from(v) * f64::from(g.metrics.dpi()) / 96.).round() as i32;
    let left = px(x).max(c.x);
    let top = px(y).max(c.y);
    let right = px(x+w).min(c.x+c.w);
    let bottom = px(y+h).min(c.y+c.h);
    if right <= left || bottom <= top { return None; }
    Some(Box2 { x: left, y: top, w: right-left, h: bottom-top })
}
impl Keyboard {
    fn begin(&mut self, now: u64, slate: bool, already_visible: bool) -> bool {
        self.slate = slate;
        self.expected = slate;
        self.deadline = (slate && !already_visible).then(|| now.saturating_add(1000));
        self.requested = false;
        slate && !already_visible
    }
    fn observe(&mut self, now: u64, bounds: Option<Box2>) -> bool {
        if bounds.is_some() {
            self.deadline = None;
            self.owned |= self.requested;
            self.requested = false;
        } else if self.bounds.is_some() {
            // Manual dismissal is final for this activation, not an instruction to reopen.
            self.expected = false;
            self.owned = false;
        }
        self.bounds = bounds;
        if self.deadline.is_some_and(|t| now >= t) {
            self.deadline = None;
            self.requested = false;
            return true;
        }
        false
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use windows::core::{h, link, GUID, HRESULT, Interface};
    use windows::UI::ViewManagement::InputPane;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::{IInputPaneInterop, RO_INIT_SINGLETHREADED, RO_INIT_TYPE};
    use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CONVERTIBLESLATEMODE};
    use core::ffi::c_void;

    // Match windows 0.62.2 exactly, but keep the existing combase import, not an API-set DLL.
    link!("combase.dll" "system" fn RoInitialize(mode: RO_INIT_TYPE) -> HRESULT);
    link!("combase.dll" "system" fn RoUninitialize());
    link!("combase.dll" "system" fn RoGetActivationFactory(name: *mut c_void, iid: *const GUID, factory: *mut *mut c_void) -> HRESULT);
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) { unsafe { RoUninitialize() } }
    }
    // Field order releases the interface before balancing even S_FALSE initialization.
    pub(super) struct Pane(InputPane, Apartment);
    impl Pane {
        fn attach(hwnd: HWND) -> Option<Self> {
            unsafe {
                RoInitialize(RO_INIT_SINGLETHREADED).ok().ok()?;
                let apartment = Apartment;
                let mut raw = core::ptr::null_mut();
                let name = h!("Windows.UI.ViewManagement.InputPane");
                RoGetActivationFactory(core::mem::transmute_copy(name), &IInputPaneInterop::IID, &mut raw).ok().ok()?;
                if raw.is_null() { return None; }
                let factory = IInputPaneInterop::from_raw(raw);
                Some(Self(factory.GetForWindow::<InputPane>(hwnd).ok()?, apartment))
            }
        }
    }
    impl Keyboard {
        fn sample(&self, g: Geometry) -> Option<Box2> {
            let r = self.pane.as_ref()?.0.OccludedRect().ok()?;
            clipped(g, [r.X, r.Y, r.Width, r.Height])
        }
        pub(crate) fn posture_changed(&self) -> bool {
            self.slate != (unsafe { GetSystemMetrics(SM_CONVERTIBLESLATEMODE) } == 0)
        }
        pub(crate) fn activate(&mut self, hwnd: HWND, g: Geometry, now: u64) {
            if unsafe { GetFocus() } != hwnd { return; }
            let slate = unsafe { GetSystemMetrics(SM_CONVERTIBLESLATEMODE) } == 0;
            if self.pane.is_none() { self.pane = Pane::attach(hwnd); }
            let visible = self.sample(g);
            self.observe(now, visible);
            if self.begin(now, slate, visible.is_some()) && unsafe { GetFocus() } == hwnd {
                self.requested = self.pane.as_ref().is_some_and(|p| p.0.TryShow().unwrap_or(false));
            }
        }
        pub(crate) fn tick(&mut self, g: Geometry, now: u64) -> bool {
            self.observe(now, self.sample(g))
        }
        pub(crate) fn finish(&mut self) {
            if self.owned {
                if let Some(p) = &self.pane { let _ = p.0.TryHide(); }
            }
            self.deadline = None;
            self.requested = false;
            self.expected = false;
            self.owned = false;
            self.bounds = None;
        }
    }
}

#[test]
fn text395_pane_fallback_delay_dismissal_and_clipping() {
    let g = Geometry::new(crate::demo_ui::Metrics::new(192), 2880, 1800).unwrap();
    let mut k = Keyboard::default();
    assert!(!k.begin(0, false, false));
    assert!(!k.observe(3000, None));
    assert!(k.begin(4000, true, false));
    assert!(!k.observe(4999, None));
    assert!(k.observe(5000, None)); // no pane, failed or refused show
    assert!(!k.observe(5001, None));
    assert!(k.begin(6000, true, false));
    k.requested = true;
    let b = clipped(g, [0., 480., 1600., 700.]).unwrap();
    assert_eq!((b.x, b.y, b.w, b.h), (g.canvas.x, 960, g.canvas.w, 840));
    assert!(!k.observe(6400, Some(b)) && k.owned);
    assert!(!k.observe(6800, None) && !k.owned && !k.expected);
    assert!(!k.observe(8000, None));
    assert!(clipped(g, [0., f32::NAN, 1., 1.]).is_none());
    assert!(clipped(g, [0., 0., -1., 1.]).is_none());
}
