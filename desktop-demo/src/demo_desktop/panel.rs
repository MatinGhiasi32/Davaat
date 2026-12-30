//! The chrome is composed by demo_ui. This adapter does only text, opaque fills
//! and native-sized top-down BGRX copies into the painting DC.
use super::*;
use crate::demo_ui::pages::{Lists, Widths};
use crate::demo_ui::painter::{self, Align, Rgb};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{GetTextExtentPoint32W, RectVisible, DT_RIGHT, DT_RTLREADING};

fn extent(hdc: HDC, text: &str) -> Result<i32, ()> {
    if text.is_empty() {
        return Ok(0);
    }
    let wide: Vec<_> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    let ok = unsafe { GetTextExtentPoint32W(hdc, &wide, &mut size) }.as_bool();
    painter::measured(ok, size.cx)
}

/// The shell caches these advances until the next list or DPI change. Never
/// acquire a measurement DC from a callback, or for an individual ink sample.
pub(super) fn measure(
    hwnd: HWND,
    m: Metrics,
    lists: &Lists<'_>,
    position: Option<&nightink::library::PagePosition>,
) -> Result<Widths, ()> {
    let hdc = unsafe { GetDC(Some(hwnd)) };
    if hdc.0.is_null() {
        return Err(());
    }
    let result = (|| {
        let mut widths = {
            let _font = SelectedFont::new(hdc, m.px(15), 600)?;
            Widths::measure(lists, |text| extent(hdc, text))?
        };
        if let Some(p) = position {
            let _font = SelectedFont::new(hdc, m.px(14), 400)?;
            widths.path = [extent(hdc, &p.notebook.1)?, extent(hdc, &p.section.1)?];
        }
        Ok(widths)
    })();
    if unsafe { ReleaseDC(Some(hwnd), hdc) } != 1 {
        return Err(());
    }
    result
}

struct Native {
    hdc: HDC,
    brush: HBRUSH,
    font: Option<SelectedFont>,
    metrics: Metrics,
    area: RECT,
    covered: bool,
}
impl Native {
    fn touches(&self, b: Box2) -> bool {
        let a = self.area;
        b.x < a.right && b.y < a.bottom && b.x + b.w > a.left && b.y + b.h > a.top
    }
}
impl painter::Surface for Native {
    fn advance(&mut self, text: &str, m: Metrics) -> Result<i32, ()> {
        self.advance_at(text, m, 15)
    }
    fn advance_at(&mut self, text: &str, m: Metrics, size: i32) -> Result<i32, ()> {
        let height = m.px(size);
        if self.font.as_ref().is_none_or(|f| (f.height, f.weight) != (height, 400)) {
            drop(self.font.take());
            self.font = Some(SelectedFont::new(self.hdc, height, 400)?);
        }
        extent(self.hdc, text)
    }
    fn fill(&mut self, bounds: Box2, color: Rgb) -> Result<(), ()> {
        if !self.touches(bounds) {
            return Ok(());
        }
        solid(self.hdc, self.brush, &rect(bounds), color)
    }
    fn patch(&mut self, bounds: Box2, pixels: &[u8]) -> Result<(), ()> {
        let r = rect(bounds);
        let a = self.area;
        if !self.touches(bounds) {
            return Ok(());
        }
        // A patch may lie entirely inside a hole of a complex update region.
        // A complex clip never establishes a new whole-client receipt.
        if !self.covered && !unsafe { RectVisible(self.hdc, &r) }.as_bool() {
            return Ok(());
        }
        copy_pixels(self.hdc, bounds, pixels, self.covered && a.top <= r.top && a.bottom >= r.bottom)
    }
    fn label(&mut self, bounds: Box2, text: &str, color: Rgb, size: i32, weight: i32, align: Align) -> Result<(), ()> {
        if text.is_empty() || !self.touches(bounds) {
            return Ok(());
        }
        let height = self.metrics.px(size);
        if self.font.as_ref().is_none_or(|f| (f.height, f.weight) != (height, weight)) {
            drop(self.font.take());
            self.font = Some(SelectedFont::new(self.hdc, height, weight)?);
        }
        let mut flags = DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
        if align.rtl(text) {
            flags |= DT_RTLREADING;
        }
        match align {
            Align::Center => flags |= DT_CENTER,
            Align::Right | Align::Field { rtl: true } => flags |= DT_RIGHT,
            Align::Left | Align::Field { rtl: false } => (),
        }
        let fitted = painter::fit_name(text, bounds.w, |s| extent(self.hdc, s))?;
        let mut wide: Vec<_> = fitted.encode_utf16().collect();
        let mut r = rect(bounds);
        if unsafe { SetTextColor(self.hdc, rgb(color)) }.0 == u32::MAX
            || unsafe { DrawTextW(self.hdc, &mut wide, &mut r, flags) } == 0
        {
            return Err(());
        }
        Ok(())
    }
}

pub(super) fn draw(
    hdc: HDC,
    brush: HBRUSH,
    area: RECT,
    covered: bool,
    chrome: &Chrome,
    cache: &mut painter::Cache,
) -> Result<(), ()> {
    if unsafe { SetBkMode(hdc, TRANSPARENT) } == 0 {
        return Err(());
    }
    let mut native = Native { hdc, brush, font: None, metrics: chrome.geometry.metrics, area, covered };
    chrome.draw(&mut native, cache)
}

pub(super) fn room(hdc: HDC, brush: HBRUSH, area: RECT, covered: bool, chrome: &Chrome,
    cache: &mut painter::Cache, label: (i32, i32),
) -> Result<(), ()> {
    if unsafe { SetBkMode(hdc, TRANSPARENT) } == 0 { return Err(()); }
    let mut native = Native { hdc, brush, font: None, metrics: chrome.geometry.metrics, area, covered };
    painter::room_label(&mut native, cache, chrome.geometry, label)
}
