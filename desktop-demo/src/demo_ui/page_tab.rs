//! The toolbar choice is a view setting only. It never selects a tool or a page.
use super::band::{Art, Icon};
use super::*;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    Draw,
    Page,
}

// Add one (label, action, icon, minimum width) row per button in this order:
// Page setup (544), Picture (480), Camera (480), Text box (480). Add its Icon
// to band.rs and shapes.rs. Below that width the same action moves to Tools.
// Export is separate: it stays anchored beside Hide, not after this group.
fn buttons() -> impl IntoIterator<Item = (&'static str, Act, Icon, i32)> {
    [
        ("Background & lines", Act::Paper, Icon::Paper, 480),
        ("Page cuts", Act::PageCuts, Icon::PageCuts, 544),
    ]
}

impl Panel<'_> {
    pub(super) fn page_buttons(&self, out: &mut Chrome, left: i32, export: Box2) {
        let g = out.geometry;
        let m = g.metrics;
        let captions = g.band.h > m.px(44) && g.band.w >= m.px(720);
        let wide = g.band.w >= m.px(976);
        let mut x = left;
        for (label, action, icon, minimum) in buttons() {
            if g.band.w < m.px(minimum) { continue; }
            let first = action == Act::Paper;
            let width = match (captions, wide, first) {
                (false, _, _) => 44,
                (true, true, true) => 128,
                (true, true, false) => 88,
                (true, false, true) => 80,
                (true, false, false) => 72,
            };
            let rect = Box2 { x: m.px(x), w: m.px(x + width) - m.px(x), ..g.band };
            let name = if first && captions && !wide { "Background" } else { label };
            let enabled = self.position.is_some();
            let cell = out.add(rect, name, if enabled { Role::Button } else { Role::Disabled }, enabled.then_some(action));
            cell.art = Some(Art::Command(icon));
            x += width;
        }
        let enabled = self.position.is_some() && !self.ink_selected;
        out.nav(export, "Export", Nav::Export, enabled.then_some(Act::OpenExport), false);
    }

    pub(super) fn page_overflow(&self, g: Geometry, rows: &mut Vec<Row>, tools: bool) {
        if g.band.w < g.metrics.px(480) { rows.push(Row::info("Page")); }
        for (label, action, _, minimum) in buttons() {
            if g.band.w >= g.metrics.px(minimum) { continue; }
            let mut row = Row::new(44);
            row.put(8, 232, label, Some(action));
            rows.push(row);
        }
        if g.band.w < g.metrics.px(480) {
            let mut row = Row::new(44);
            row.put(8, 232, "Export", (!self.ink_selected).then_some(Act::OpenExport));
            rows.push(row);
            // Only Tools can resolve a displayed collection to a verified
            // destination. The compact browser can instead manage its rows.
            if let Some(p) = self.position.filter(|_| tools) {
                for (name, item) in [("Export section", &p.section), ("Export notebook", &p.notebook)] {
                    if item.1.is_empty() { continue; }
                    let mut row = Row::new(44);
                    row.put(8, 232, format!("{name}: {}", item.1), (!self.ink_selected).then_some(Act::ExportPdf(Some(item.0))));
                    rows.push(row);
                }
            }
        }
    }
}
