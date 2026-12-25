//! Bounded native-clock evidence, independent of the routed contact and the screen. No clock I/O.
use crate::demo_lifecycle::{Device, Packet};

pub(crate) const HALF: u32 = 1 << 31;
const DEVICES: usize = 9; // Mouse and up to eight pen handles; no ambiguous eviction mid-session.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key { Mouse, Pen(usize) }
impl From<Device> for Key {
    fn from(device: Device) -> Self {
        match device { Device::Mouse => Self::Mouse, Device::Pen { native_device, .. } => Self::Pen(native_device) }
    }
}

#[derive(Clone, Copy)]
struct Mark {
    key: Key,
    last_device: Device, // For exact routing/queue retirement, not proof of a live occurrence.
    input_ms: u32,
    counter_floor: u64, // Retained physical-device guard, never a new occurrence's count proof.
    require_counter: bool,
}

pub(crate) struct Admission { slot: usize, mark: Mark }
pub(crate) struct Epochs { marks: [Option<Mark>; DEVICES] }
impl Default for Epochs {
    fn default() -> Self { Self { marks: [None; DEVICES] } }
}

pub(crate) fn older(a: u32, b: u32) -> bool { a.wrapping_sub(b) >= HALF }
pub(crate) fn strictly_after(a: u32, b: u32) -> bool { a != b && !older(a, b) }

impl Epochs {
    fn index(&self, key: Key) -> Option<usize> {
        self.marks.iter().position(|m| m.is_some_and(|m| m.key == key))
    }

    /// The caller already proved a newer queue timestamp than its global fence. A native ms reset
    /// needs independently strict native-counter progress on the same handle. After that recovery,
    /// counterless packets cannot enter this device epoch; old ms alone is no longer evidence.
    /// Ordinary u32 wrap is forward under the half-range comparison and needs no reset exception.
    /// The caller installs a pen candidate only if the Down actually begins a contact.
    pub(crate) fn prepare_start(&self, p: Packet) -> Option<Admission> {
        let key = p.device.into();
        let slot = self.index(key).or_else(|| match key {
            Key::Mouse => Some(0),
            Key::Pen(_) => self.marks[1..].iter().position(Option::is_none).map(|i| i + 1),
        })?;
        let old = self.marks[slot];
        let mut require_counter = false;
        if let Some(old) = old {
            let counter_pair = old.counter_floor != 0 && p.counter != 0;
            let counter_new = counter_pair && p.counter > old.counter_floor;
            if (old.require_counter || counter_pair) && !counter_new { return None; }
            let clock_reset = older(p.input_ms, old.input_ms);
            if clock_reset && (key == Key::Mouse || !counter_new) { return None; }
            if !strictly_after(p.input_ms, old.input_ms) && !counter_new { return None; }
            require_counter = old.require_counter || clock_reset;
        }
        let counter_floor = if p.counter == 0 { old.map_or(0, |m| m.counter_floor) } else { p.counter };
        let mark = Mark { key, last_device: p.device, input_ms: p.input_ms, counter_floor, require_counter };
        Some(Admission { slot, mark })
    }

    pub(crate) fn admit(&mut self, a: Admission) { self.marks[a.slot] = Some(a.mark); }

    /// An orphan terminal supplies at most its retrieved queue time. A different ID on a known
    /// handle cannot move that fence via this route; a new handle or last seen ID can retire it.
    pub(crate) fn permits_orphan_queue(&self, p: Packet) -> bool {
        self.index(p.device.into()).and_then(|i| self.marks[i]).is_none_or(|m| m.last_device == p.device)
    }

    /// A zero count is absent input, not a replacement floor. An established reset domain
    /// requires a count on every tail. Apply the retained physical guard before occurrence proof.
    fn comparable(&self, p: Packet) -> Option<(usize, Mark)> {
        let slot = self.index(p.device.into())?;
        let mark = self.marks[slot]?;
        if mark.last_device != p.device || older(p.input_ms, mark.input_ms)
            || (mark.require_counter && p.counter == 0)
            || (p.counter != 0 && p.counter < mark.counter_floor)
        { return None; }
        Some((slot, mark))
    }

    /// A terminal needs newer native evidence. Only a count from the admitted Down or an accepted
    /// Move in this occurrence can supply the baseline; the device floor is not that baseline.
    pub(crate) fn permits_pen(&self, p: Packet, occurrence_counter: u64) -> bool {
        let Some((_, mark)) = self.comparable(p) else { return false };
        let newer_count = occurrence_counter != 0 && p.counter > occurrence_counter;
        p.kind != crate::demo_lifecycle::Kind::Up || newer_count
            || (!mark.require_counter && strictly_after(p.input_ms, mark.input_ms))
    }

    /// A pen caller must still have the exact positively admitted binding and accept this packet.
    /// A mouse caller may also retire a comparable queue timestamp as its native time.
    pub(crate) fn record_tail(&mut self, p: Packet) -> bool {
        let Some((slot, mut mark)) = self.comparable(p) else { return false };
        mark.input_ms = p.input_ms;
        if p.counter != 0 { mark.counter_floor = p.counter; }
        self.marks[slot] = Some(mark);
        true
    }
}
