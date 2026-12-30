//! Test yourself is an exclusive, temporary reading mode, entered from Tools or Paper.
use super::*;
use browser::Browser;
use crate::demo_bitmap::study::Study;
use crate::demo_view::Viewport;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Command { Start, Hide(bool), Toggle(i32), CoverAll, Done }

const FIRST_HINT: &str = "Tap a line to see it";
const WIDE: i32 = 640;

impl Geometry {
    pub(super) fn study(m: Metrics, width: i32, height: i32) -> Option<Self> {
        let mut g = Self::with_list(m, width, height, true, false)?;
        // Keep the hint out of the hit strip, even at 320 x 180. Never move
        // the paper under the user's finger when the hint changes.
        let top = m.px(if width < m.px(WIDE) { 68 } else { 44 });
        g.band.h = top;
        g.canvas.y = top;
        g.canvas.h = height - top;
        g.panel.y = top;
        g.panel.h = height - top;
        Some(g)
    }
}

impl Chrome {
    pub(crate) fn disable_study(&mut self) {
        for cell in &mut self.cells {
            if cell.action == Some(Act::Study(Command::Start)) {
                cell.action = None;
                cell.role = Role::Disabled;
            }
        }
    }
}

impl Browser {
    pub(crate) fn studying(&self) -> bool { self.study.is_some() }

    pub(super) fn study_allows(&self, action: &Act) -> bool {
        !self.studying() || matches!(action, Act::Study(_) | Act::Acknowledge(_))
    }

    // A hint redraw stops navigation. Never let a blocked shortcut release
    // a held touch and make the next Esc look idle.
    pub(crate) fn study_shortcut_hint(&mut self, nav: &crate::view_navigation::Navigation) -> bool {
        !nav.blocks_loss_key() && self.study_blocked()
    }

    pub(crate) fn study_blocked(&mut self) -> bool {
        if !self.studying() || self.study_hint == "Tap Done first" { return false; }
        self.study_hint = "Tap Done first";
        true
    }

    pub(crate) fn change_study(&mut self, command: Command, paper: Look, export_idle: bool) -> bool {
        match command {
            Command::Start => {
                if self.studying() || self.overview.open || self.export_open || !export_idle || self.form.is_some()
                    || self.action_pending || self.shelf.backups.is_some() || self.reading_lists()
                    || self.trash || self.moving.is_some() || self.shelf.moving.is_some()
                { return false; }
                let Some(study) = Study::new(paper) else { return false };
                self.study_paper = self.paper_open;
                self.close_chooser();
                self.study = Some(study);
                self.study_hint = FIRST_HINT;
            }
            Command::Done => {
                if self.study.take().is_none() { return false; }
                self.paper_open = std::mem::take(&mut self.study_paper);
            }
            Command::Hide(right) => {
                let Some(study) = &mut self.study else { return false };
                if study.right == right { return false; }
                study.cover(right);
                self.study_hint = FIRST_HINT;
            }
            Command::CoverAll => {
                let Some(study) = &mut self.study else { return false };
                if !study.any_open() { return false; }
                study.cover(study.right);
                self.study_hint = FIRST_HINT;
            }
            Command::Toggle(line) => {
                let Some(study) = &mut self.study else { return false };
                study.toggle(line);
                self.study_hint = if study.any_open() { "Tap again to cover it" } else { FIRST_HINT };
            }
        }
        true
    }

    pub(super) fn study_scene(&self, g: Geometry, panel: Panel<'_>, study: &Study) -> Chrome {
        // A controls-only scene must clear the canvas, not borrow the last front.
        let mut out = Chrome { targets: Default::default(), section_line: None, geometry: g, cells: vec![], has_bitmap: panel.palette.is_some() };
        out.targets.scope = self.scope;
        out.targets.study = Some(study.right);
        if panel.lost != 0 {
            panel.context(&mut out, true, 0, &self.widths);
            return out;
        }
        let m = g.metrics;
        let small = g.band.w < m.px(480);
        let rect = |x, w| Box2 { x: m.px(x), y: 0, w: m.px(w), h: m.px(44) };
        let [done, left, right, cover] = if small {
            [rect(8, 56), rect(72, 68), rect(144, 80), rect(232, 80)]
        } else {
            [rect(8, 64), rect(84, 112), rect(200, 112), rect(324, 88)]
        };
        out.add(done, "Done", Role::Button, Some(Act::Study(Command::Done)));
        let labels = |side| match study.keywords_right {
            Some(keywords) if keywords == side => ("Keywords", "Hide keywords"),
            Some(_) => ("Notes", "Hide notes"),
            None if side => ("Right", "Hide right"),
            None => ("Left", "Hide left"),
        };
        for (bounds, side) in [(left, false), (right, true)] {
            let (brief, full) = labels(side);
            let c = out.add(bounds, if small { brief } else { full }, Role::Button, Some(Act::Study(Command::Hide(side))));
            // Use every pixel of the compact 68-DIP field for Keywords.
            c.art = Some(Art::PaperField);
            c.selected = study.right == side;
        }
        let enabled = study.any_open();
        out.add(cover, "Cover all", if enabled { Role::Button } else { Role::Disabled },
            enabled.then_some(Act::Study(Command::CoverAll)));
        let hint = if g.band.w < m.px(WIDE) {
            Box2 { y: m.px(44), h: g.band.h - m.px(44), ..g.band }
        } else { rect(420, 212) };
        let message = if small && self.study_hint == FIRST_HINT {
            format!("{} hidden. {FIRST_HINT}", labels(study.right).0)
        } else {
            self.study_hint.to_owned()
        };
        out.add(hint, message, Role::Quiet, None);
        out
    }

    // Like the pen editor's paper hit, this is a virtual control, never an ink
    // contact. Its index is local to this exact painted raster and viewport.
    fn study_for_hit(&self, scene: &Chrome) -> Option<&Study> {
        let study = self.study.as_ref()?;
        if !scene.has_bitmap || scene.targets.scope != self.scope || scene.targets.study != Some(study.right)
            || scene.cells.first().is_some_and(|c| c.role == Role::Loss) { return None; }
        Some(study)
    }

    // A Down queued across a sharp copy cannot name a line in the new view.
    // Refuse only the virtual hit: fixed buttons and page navigation are separate.
    pub(crate) fn study_line_hit(&self, scene: &Chrome, view: Viewport, p: ViewSample, crossed: bool) -> Option<usize> {
        if crossed { return None; }
        self.study_hit(scene, view, p)
    }

    pub(crate) fn study_hit(&self, scene: &Chrome, view: Viewport, mut p: ViewSample) -> Option<usize> {
        let study = self.study_for_hit(scene)?;
        if !scene.geometry.canvas.contains(p.x, p.y) { return None; }
        scene.geometry.to_canvas(&mut p);
        let offset = study.line(view, p.y) - study.line(view, 0.);
        scene.cells.len().checked_add(usize::try_from(offset).ok()?)
    }

    pub(super) fn study_reveal(&self, scene: &Chrome, view: Viewport, index: usize) -> Option<Act> {
        let study = self.study_for_hit(scene)?;
        let offset = i32::try_from(index.checked_sub(scene.cells.len())?).ok()?;
        let line = study.line(view, 0.).checked_add(offset)?;
        (line <= study.line(view, f64::from(scene.geometry.canvas.h - 1))).then_some(Act::Study(Command::Toggle(line)))
    }
}

#[cfg(test)]
mod tests;
