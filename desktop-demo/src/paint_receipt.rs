//! Evidence for one presented raster; pure policy inputs, not GDI calls.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaintTag { pub generation: u64, pub raster: u64 }

#[derive(Clone, Copy, Debug, Default)]
pub struct PaintProbe {
    pub receipt: Option<PaintTag>,
    pub front: Option<PaintTag>,
    pub damaged: bool,
}

impl PaintProbe {
    pub(crate) fn matches(self, tag: PaintTag, wanted: Option<u64>) -> bool {
        !self.damaged && self.receipt == Some(tag) && self.front == Some(tag)
            && wanted == Some(tag.generation)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiptAction {
    Keep, // No exact consume/drop authorization; try again on a later retrieved message.
    Retire(PaintTag), // Used or obsolete. Clear only if the platform still holds this exact tag.
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Provisional {
    pub tag: PaintTag,
    pub previously_shown: Option<u64>,
}

/// Fence a queued Down through the first successful paint after Paste or a held scene.
/// A retry or later resize can supersede the requested generation, never an old front.
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
#[derive(Default)]
pub(crate) struct PaintFence {
    waiting: std::cell::Cell<Option<u64>>,
    painted_at: std::cell::Cell<Option<u32>>,
}

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
impl PaintFence {
    pub(crate) fn arm(&self, generation: u64) { self.waiting.set(Some(generation)); }
    pub(crate) fn painted(&self, tag: PaintTag, clock: impl FnOnce() -> u32) {
        if self.waiting.get().is_some_and(|generation| tag.generation >= generation) {
            self.waiting.set(None);
            self.painted_at.set(Some(clock()));
        }
    }
    pub(crate) fn take(&self) -> Option<u32> { self.painted_at.take() }
}
