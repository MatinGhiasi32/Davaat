//! Fractional geometry for ordinary desktop pen packets, not input evidence.
use super::{Device, Packet, MAX_PEN_HISTORY};
use crate::demo_view::ViewSample;

#[derive(Clone, Copy)]
pub(crate) struct Rect {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}

/// The two matching Windows raw coordinates, plus the ordinary screen pixel used
/// for the already decoded (ScreenToClient-translated) packet and all hit tests.
#[derive(Clone, Copy)]
pub(crate) struct RawPosition {
    pub(crate) himetric: [i32; 2],
    pub(crate) raw_pixel: [i32; 2],
    pub(crate) pixel: [i32; 2],
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Offset([f64; 2]);
impl Offset {
    pub(crate) fn apply(self, p: ViewSample) -> ViewSample {
        ViewSample { x: p.x + self.0[0], y: p.y + self.0[1], ..p }
    }
}

/// One exact pen occurrence and one display configuration. Nothing is cached on
/// a handle across contacts; the next eligible Down takes a fresh snapshot.
#[derive(Clone, Copy)]
pub(crate) struct Basis {
    device: Device,
    epoch: u64,
    device_min: [f64; 2],
    screen_min: [f64; 2],
    px_per_unit: [f64; 2],
}
impl Basis {
    pub(crate) fn new(device: Device, epoch: u64, digitizer: Rect, display: Rect) -> Option<Self> {
        if !matches!(device, Device::Pen { native_device, .. } if native_device != 0) { return None; }
        let origin = |r: Rect| [f64::from(r.left), f64::from(r.top)];
        let extent = |r: Rect| [f64::from(r.right) - f64::from(r.left), f64::from(r.bottom) - f64::from(r.top)];
        let size = extent(digitizer);
        let pixels = extent(display);
        if size.into_iter().chain(pixels).any(|n| n <= 0.) { return None; }
        Some(Self { device, epoch, device_min: origin(digitizer), screen_min: origin(display),
            px_per_unit: [pixels[0] / size[0], pixels[1] / size[1]] })
    }

    pub(crate) fn offset(self, device: Device, epoch: u64, raw: RawPosition) -> Option<Offset> {
        if self.device != device || self.epoch != epoch { return None; }
        let mut delta = [0.; 2];
        for (i, d) in delta.iter_mut().enumerate() {
            let screen = self.screen_min[i] + (f64::from(raw.himetric[i]) - self.device_min[i]) * self.px_per_unit[i];
            // Fail closed on rotation, remapping, uncorroborated raw position or
            // an unusually large raw/ordinary difference. Allow integer truncation
            // as well as nearest-pixel rounding, but never a multi-pixel raw error.
            if (screen - f64::from(raw.raw_pixel[i])).abs() > 1. { return None; }
            *d = screen - f64::from(raw.pixel[i]);
            if d.abs() >= 2.5 { return None; }
        }
        Some(Offset(delta))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Start {
    pub(crate) basis: Basis,
    pub(crate) offset: Offset,
}

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Pixel,
    Precise { basis: Basis, last_offset: Offset },
}

/// Corrections for one bounded newest-first optional batch. Ordinary packets
/// stay intact for canvas edges, time checks and pixel fallback.
pub(crate) struct HistoryOffsets {
    values: [Offset; MAX_PEN_HISTORY],
    len: Option<usize>,
}
impl HistoryOffsets {
    pub(crate) fn new() -> Self { Self { values: [Offset::default(); MAX_PEN_HISTORY], len: Some(0) } }

    /// A geometry failure stays local to the corrections, never the raw batch.
    pub(crate) fn record(&mut self, basis: Basis, epoch: u64, packet: Packet, raw: RawPosition,
        current: Packet, live: Offset) -> Packet {
        if let Some(i) = self.len.take() {
            let delta = basis.offset(packet.device, epoch, raw);
            if let (Some(delta), Some(slot)) = (delta, self.values.get_mut(i)) {
                // Exact ordinary and refined head, still not a sample to append.
                if i != 0 || (packet == current && delta == live) {
                    *slot = delta;
                    self.len = Some(i + 1);
                }
            }
        }
        packet
    }

    pub(crate) fn complete(&self, count: usize) -> bool { self.len == Some(count) }

    pub(super) fn refine(&self, i: usize, point: ViewSample) -> ViewSample {
        debug_assert!(self.len.is_some_and(|len| i < len));
        self.values[i].apply(point)
    }
}
