//! Panel pixels may outlive a generation. Input authority never does.
use super::{Box2, Chrome};
use crate::demo_lifecycle::{PaintProbe, PaintTag};
use crate::guide_paint::PaintRect;
use std::cell::Cell;

#[derive(Default)]
pub(crate) struct PanelPaint {
    complete: Cell<bool>, // The retained scene, including geometry and actions, is on screen.
    tag: Cell<Option<PaintTag>>,
    retried: Cell<Option<PaintTag>>,
}

impl PanelPaint {
    pub fn get(&self) -> Option<PaintTag> { self.tag.get() }
    pub fn permits(&self, probe: PaintProbe, tag: PaintTag, shown: Option<u64>) -> bool {
        !probe.damaged && probe.front == Some(tag) && self.get() == Some(tag) && shown == Some(tag.generation)
    }
    pub fn withdraw(&self) { self.tag.set(None); }
    pub fn clear(&self) { self.withdraw(); self.complete.set(false); }

    /// Compare the previous and incoming scenes. Missing either (including recovery)
    /// drops all evidence. Return None for whole-client damage, never reuse mere staging.
    pub fn set(&self, scenes: Option<(&Chrome, &Chrome)>) -> Option<Box2> {
        let Some((old, new)) = scenes else { self.clear(); return None; };
        if old != new { self.clear(); }
        self.navigation(new.geometry.canvas)
    }

    /// Navigation changes only the bitmap; it uses the very same scene.
    pub fn navigation(&self, canvas: Box2) -> Option<Box2> {
        self.withdraw();
        self.complete.get().then_some(canvas)
    }

    // A complex clip (e.g. panel damage plus a new canvas) proves no full copy.
    // Retry once per raster, never for a later repair of an already proved frame.
    pub fn request_retry(&self, tag: PaintTag) -> bool {
        self.get() != Some(tag) && self.retried.replace(Some(tag)) != Some(tag)
    }
    pub fn retry_pending(&self, tag: PaintTag) -> bool {
        self.get() != Some(tag) && self.retried.get() == Some(tag)
    }

    /// Only after successful drawing AND EndPaint. Repairing a damaged subset of the
    /// identical scene may preserve an existing proof, but cannot create one.
    pub fn painted(&self, damage: Damage, authoritative: Option<PaintTag>) -> Option<PaintTag> {
        if damage.whole_panel { self.complete.set(true); }
        if !damage.whole_canvas || !self.complete.get() { return None; }
        let tag = authoritative?;
        self.tag.set(Some(tag));
        Some(tag)
    }
}

#[derive(Default)]
pub(crate) struct Damage {
    pub panel: bool,
    whole_panel: bool,
    whole_canvas: bool,
}

impl Damage {
    pub fn new(area: PaintRect, canvas: Box2, covered: bool) -> Self {
        let full_height = covered && area.top <= 0 && area.bottom >= canvas.h;
        Self {
            panel: area.left < canvas.x,
            whole_panel: full_height && area.left <= 0 && area.right >= canvas.x,
            whole_canvas: full_height && area.left <= canvas.x && area.right >= canvas.x + canvas.w,
        }
    }
}
