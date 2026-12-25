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
