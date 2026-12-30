//! The empty Find shares the ordinary rows, paint proof and opening path.
//! Keep the owner reply until the next search; only its projection is sized here.
use super::*;

impl Search {
    pub(in crate::demo_ui) fn showing_shortcuts(&self) -> bool {
        self.results.as_ref().is_some_and(|r| r.starred_total.is_some())
    }

    pub(in crate::demo_ui) fn back_to_shortcuts(&mut self) -> bool {
        if !self.all_stars { return false; }
        *self = Self { active: self.active, ..Self::default() };
        true
    }

    // Remember only the visible order after publication, not during speculative
    // layout. Up from the first recent reaches the last visible star.
    pub(in crate::demo_ui) fn note_shortcuts(&mut self, scene: &Chrome) {
        // The pump may report the same painted scene many times per stroke.
        if self.projected == Some(scene.geometry) || !self.showing_shortcuts() { return; }
        if !scene.cells.iter().any(|c| matches!(c.nav, Some(Nav::Shelf(Tile::FindField))) && c.text.trim().is_empty()) {
            return;
        }
        let hits = &self.results.as_ref().unwrap().hits;
        self.visible.clear();
        for cell in &scene.cells {
            let Some(Act::Found(id)) = cell.action else { continue };
            if let Some(i) = hits.iter().position(|h| h.row.id == id) {
                self.visible.push(i);
                if cell.selected { self.mark = i; }
            }
        }
        if !self.visible.is_empty() { self.projected = Some(scene.geometry); }
    }

    pub(super) fn project(&self, out: &mut Chrome, area: Box2, compact: bool, results: &NameResults, total: usize) {
        let m = out.geometry.metrics;
        let tiny = area.h < m.px(200);
        let heading = if tiny { 0 } else { m.px(if compact { 24 } else { 28 }) };
        let h = m.px(if compact { 48 } else { 56 });
        let split = total.min(44);
        let visits = &results.hits[split..];
        // The previous page always owns the first Recent slot. It may also
        // be a star outside the owner's bounded 44-star preview.
        let previous = visits.first().filter(|h| h.row.starred).map(|h| h.row.id);
        let recent: Vec<_> = visits.iter().enumerate().filter_map(|(i, hit)|
            (i == 0 || !hit.row.starred).then_some(hit)).take(8).collect();
        let available: Vec<_> = results.hits[..split].iter().filter(|h| Some(h.row.id) != previous).collect();
        let remaining = total.saturating_sub(usize::from(previous.is_some()));
        let groups = i32::from(remaining > 0) + i32::from(!recent.is_empty());
        let fit = ((area.h - heading * groups).max(0) / h) as usize;
        let slots = if recent.is_empty() { fit } else if tiny { 0 } else { fit / 2 };
        let all = slots > 0 && remaining > slots.min(available.len());
        let stars = &available[..available.len().min(slots.saturating_sub(usize::from(all)))];
        let recent = &recent[..recent.len().min(fit.saturating_sub(stars.len() + usize::from(all)))];
        let marked = self.current().filter(|id| {
            stars.iter().chain(recent.iter()).any(|h| h.row.id == *id)
        }).or_else(|| recent.first().map(|h| h.row.id)).or_else(|| stars.first().map(|h| h.row.id));
        let mut y = area.y;
        if !stars.is_empty() || all {
            if heading > 0 {
                out.tile(Box2 { y, h: heading, ..area }, "Starred", Tile::FindHeading, None, false);
                y += heading;
            }
            for hit in stars {
                self.result_row(out, Box2 { y, h, ..area }, hit, Some(hit.row.id) == marked, true);
                y += h;
            }
            if all {
                out.nav(Box2 { y, h: m.px(44), ..area }, format!("All {total} starred"), Nav::Later, Some(Act::AllStars), false);
                y += m.px(44);
            }
        }
        if !recent.is_empty() && heading > 0 {
            out.tile(Box2 { y, h: heading, ..area }, "Recent", Tile::FindHeading, None, false);
            y += heading;
        }
        for hit in recent {
            self.result_row(out, Box2 { y, h, ..area }, hit, Some(hit.row.id) == marked, hit.row.starred);
            y += h;
        }
    }
}
