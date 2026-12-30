//! Screen paper only. Retain the immutable geometry (not the PDF or any ink)
//! and a small set of visible badges through a writing burst.
use super::*;
use crate::demo_ui::cuts::colors;
use nightink::export_layout::SheetLayout;

#[derive(Debug)]
pub(super) struct Layer {
    plan: PageGuides,
    view: Viewport,
    px: f64,
    lines: Vec<(f64, bool)>, // centre, provisional last end
    labels: Vec<Label>,
}

impl PartialEq for Layer {
    fn eq(&self, other: &Self) -> bool {
        self.plan.same_plan(&other.plan) && self.view == other.view && self.px == other.px
    }
}
impl Eq for Layer {}

pub(super) fn same_source(old: &GuideRows, next: &GuideRows) -> bool {
    match (&old.cuts, &next.cuts) {
        (None, None) => true,
        (Some(a), Some(b)) => a.plan.same_plan(&b.plan) && a.px == b.px,
        _ => false,
    }
}

impl GuideRows {
    pub(crate) fn for_display(plan: Option<&PageGuides>, view: Viewport, height: u32, px: f64,
        on: bool, mode: nightink::export_layout::ExportMode,
    ) -> Self {
        if mode == nightink::export_layout::ExportMode::Continuous { return Self::default(); }
        match plan {
            Some(plan) if on => Self::page_cuts(plan, view, height, px),
            Some(plan) => Self::from_plan(plan, view, height),
            None => Self::default(),
        }
    }

    fn page_cuts(plan: &PageGuides, view: Viewport, height: u32, px: f64) -> Self {
        let cuts = Some(Arc::new(Layer::new(plan, view, height, px)));
        Self { cuts, ..Self::default() }
    }

    pub(crate) fn pending_cuts(shown: &crate::guide_paint::GuidePaint, old: Viewport,
        target: crate::demo_adapter::Visible, px: f64,
    ) -> Self {
        // Look up the painted view with the target's full scope (including activation).
        // Reproject its PDF geometry, never its pixels, and leave the new ticket pending.
        let prior = shown.shown_rows(crate::demo_adapter::Visible { viewport: old, ..target });
        prior.cuts.as_ref().map_or_else(Self::default, |layer| {
            Self::page_cuts(&layer.plan, target.viewport, target.height, px)
        })
    }

    pub(crate) fn showing_cuts(&self) -> bool { self.cuts.is_some() }
}

fn caption(sheet: &SheetLayout, above: Option<&SheetLayout>) -> String {
    let mut text = format!("Page {}", sheet.sheet_number);
    if sheet.scale < 1. {
        text += &format!(" · shrunk to {}%", (sheet.scale * 100.).round().clamp(1., 99.) as usize);
    } else if let Some(prev) = above {
        let used = (prev.end_y_pt - prev.source_top_pt) * prev.scale;
        let cm = (prev.height_pt - used) * 2.54 / 72.;
        if cm > 2. { text += &format!(" · {:.0} cm left empty above", cm); }
    }
    text
}

impl Layer {
    fn new(plan: &PageGuides, view: Viewport, height: u32, px: f64) -> Self {
        let mut lines = Vec::new();
        let mut labels = Vec::new();
        let sheets = plan.sheets();
        // Include a partially scrolled chip and the edge of a line. No item or
        // off-screen page walk while painting or changing the viewport.
        let first = sheets.partition_point(|s| view.guide_y(s.end_y_pt) + px < 0.);
        for (i, sheet) in sheets.iter().enumerate().skip(first) {
            let start = view.guide_y(sheet.start_y_pt);
            if start >= height as f64 + px { break; }
            let end = view.guide_y(sheet.end_y_pt);
            if end < height as f64 + px { lines.push((end, i + 1 == sheets.len())); }
            // Very close explicit breaks may have no room for a badge.
            if start + 28. * px > 0. && end - start >= 29. * px {
                let text = caption(sheet, i.checked_sub(1).map(|p| &sheets[p]));
                labels.push(Label { top: (start + 4. * px).round() as i32, scaled: sheet.scale < 1.,
                    short: format!("Page {}", sheet.sheet_number), text });
            }
        }
        Self { plan: plan.clone(), view, px, lines, labels }
    }

    pub(super) fn scaled(&self, view: Viewport, layout: Layout, ratio: f64, mut rows: GuideRows) -> GuideRows {
        rows.cuts = Some(Arc::new(Self::new(&self.plan, view, layout.h, self.px / ratio)));
        rows
    }

    pub(super) fn paint(&self, target: &mut Band<'_>) {
        let px = self.px;
        let (line, _, _) = colors(target.paper.paper, false);
        let dash = (8. * px).round().max(1.) as usize;
        let step = (14. * px).round().max(2.) as usize;
        for &(center, last) in &self.lines {
            let half = (0.75 * px).max(0.5);
            let range = pixels(center - half, center + half, target.layout.h);
            for y in range.start.max(target.rows.start)..range.end.min(target.rows.end) {
                let offset = (y - target.rows.start) * target.layout.stride;
                let row = target.bytes[offset..offset + target.layout.stride].as_chunks_mut::<4>().0;
                if last {
                    for d in row.chunks_mut(step) { let n = dash.min(d.len()); d[..n].fill(bgrx(line)); }
                } else { row.fill(bgrx(line)); }
            }
        }
        for label in &self.labels { label.paint(target, px); }
    }
}

#[derive(Debug)]
struct Label { top: i32, scaled: bool, short: String, text: String }

impl Label {
    fn paint(&self, target: &mut Band<'_>, px: f64) {
        let h = (24. * px).round() as i32;
        let rows = self.top.max(target.rows.start as i32)..(self.top + h).min(target.rows.end as i32);
        if rows.is_empty() { return; }
        let margin = (12. * px).round() as usize;
        let available = (target.layout.w as usize).saturating_sub(2 * margin);
        let size = |text: &str| ((text.chars().count() as f64 * 7. + 16.) * px).round() as usize;
        let text = if size(&self.text) <= available { &self.text } else { &self.short };
        let w = size(text);
        let width = target.layout.w as usize;
        if w > width || w == 0 { return; }
        // A snapped window with its list open can leave only 80 DIP of canvas.
        let margin = margin.min((width - w) / 2);
        let left = if target.paper.start.right() { margin } else { width - margin - w };
        let (_, fg, bg) = colors(target.paper.paper, self.scaled);
        let radius = (6. * px).round() as usize;
        for y in rows {
            let offset = (y as usize - target.rows.start) * target.layout.stride + 4 * left;
            let row = target.bytes[offset..offset + w * 4].as_chunks_mut::<4>().0;
            let dy = (y - self.top) as usize;
            let corner = radius.saturating_sub(dy.min(h as usize - dy - 1));
            let trim = radius - (radius * radius - corner * corner).isqrt();
            row[trim..w - trim].fill(bgrx(bg));
            let v = ((dy as f64 + 0.5) / px - 7.) * 0.8;
            if !(0.0..8.).contains(&v) { continue; }
            for (i, ch) in text.chars().enumerate() {
                let bits = glyph(ch)[v as usize];
                if bits == 0 { continue; }
                let x = 8. + i as f64 * 7.;
                for bit in 0..5 {
                    if bits & (16 >> bit) != 0 {
                        let start = x + bit as f64 * 1.2;
                        let a = (start * px).round() as usize;
                        let b = ((start + 1.3) * px).round() as usize;
                        row[a..b].fill(bgrx(fg));
                    }
                }
            }
        }
    }
}

// A small semibold CPU alphabet for these fixed captions. The native toolbar
// font can only be drawn over the finished page, obscuring pen strokes.
fn glyph(ch: char) -> [u8; 8] {
    match ch {
        'P' => [30,17,17,30,16,16,16,0], 'a' => [0,0,14,1,15,17,15,0],
        'g' => [0,0,15,17,17,15,1,14], 'e' => [0,0,14,17,31,16,14,0],
        '0' => [14,17,19,21,25,17,14,0], '1' => [4,12,4,4,4,4,14,0],
        '2' => [14,17,1,2,4,8,31,0], '3' => [30,1,1,14,1,1,30,0],
        '4' => [2,6,10,18,31,2,2,0], '5' => [31,16,16,30,1,1,30,0],
        '6' => [14,16,16,30,17,17,14,0], '7' => [31,1,2,4,8,8,8,0],
        '8' => [14,17,17,14,17,17,14,0], '9' => [14,17,17,15,1,1,14,0],
        '·' => [0,0,0,4,4,0,0,0], '%' => [25,26,2,4,8,11,19,0],
        's' => [0,0,15,16,14,1,30,0], 'h' => [16,16,30,17,17,17,17,0],
        'r' => [0,0,22,25,16,16,16,0], 'u' => [0,0,17,17,17,17,15,0],
        'n' => [0,0,30,17,17,17,17,0], 'k' => [16,16,18,20,24,20,18,0],
        't' => [0,8,30,8,8,9,6,0], 'o' => [0,0,14,17,17,17,14,0],
        'c' => [0,0,14,17,16,17,14,0], 'm' => [0,0,26,21,21,21,21,0],
        'l' => [12,4,4,4,4,4,14,0], 'f' => [6,8,30,8,8,8,8,0],
        'p' => [0,0,30,17,17,30,16,16], 'y' => [0,0,17,17,17,15,1,14],
        'b' => [16,16,30,17,17,17,30,0], 'v' => [0,0,17,17,17,10,4,0],
        _ => [0; 8],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput, ExportPlan};
    use nightink::model::{Item, PageStyle, WritingStart};

    fn pdf(items: &[Item], style: &PageStyle) -> ExportPlan {
        let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style, items }]).unwrap();
        plan(&doc, ExportMode::A4).unwrap()
    }
    fn stroke(x: f32, top: f32, end: f32) -> Stroke {
        Stroke { color: [197, 50, 34], width_pt: 4., highlighter: false,
            samples: vec![Sample { x: 25., y: top, p: 0.9 }, Sample { x, y: end, p: 0.9 }] }
    }

    #[test]
    fn page_cuts_follow_the_exporter_including_early_break_and_wide_edit() {
        let mut items = vec![Item::ink(1, 1, stroke(95., 730., 869.))];
        let style = PageStyle::default();
        for wide in [false, true] {
            if wide { items.push(Item::ink(2, 2, stroke(950., 20., 30.))); }
            let pdf = pdf(&items, &style);
            let plan = PageGuides::from_plan(&pdf, 1).unwrap();
            let view = Viewport::new(1.25, 0.).unwrap();
            let display = GuideRows::for_display(Some(&plan), view, 3000, 1.5, true, ExportMode::A4);
            assert!(display.showing_cuts());
            let layer = display.cuts.as_ref().unwrap();
            assert_eq!(layer.lines.len(), pdf.sheets().len());
            for (i, sheet) in pdf.sheets().enumerate() {
                assert_eq!(layer.lines[i], (view.guide_y(sheet.end_y_pt), i + 1 == pdf.sheets().len()));
                assert_eq!(layer.labels[i].short, format!("Page {}", sheet.sheet_number));
                assert_eq!(layer.labels[i].top, (view.guide_y(sheet.start_y_pt) + 6.).round() as i32);
            }
            if wide {
                let percent = (pdf.sheets().next().unwrap().scale * 100.).round();
                assert_eq!(layer.labels[0].text, format!("Page 1 · shrunk to {percent}%"));
                assert!(layer.labels[0].scaled);
            } else {
                assert_eq!(layer.labels[1].text, "Page 2 · 4 cm left empty above");
            }
            let off = GuideRows::for_display(Some(&plan), view, 3000, 1.5, false, ExportMode::A4);
            assert_eq!(off, GuideRows::from_plan(&plan, view, 3000));
            let long = GuideRows::for_display(Some(&plan), view, 3000, 1.5, true, ExportMode::Continuous);
            assert_eq!(long, GuideRows::default());
        }
    }

    #[test]
    fn page_cuts_and_ruler_follow_fit_scroll_return_and_page_change_without_cached_pixels() {
        use crate::view_navigation::Limits;
        let limits = Limits::new(640, 480, 1.);
        let view = Viewport::new(1., 0.).unwrap();
        let fitted = limits.fit_width(view, Some((0., 1200.)));
        assert_ne!(view.scale(), fitted.scale());
        let mut nav = crate::view_navigation::Navigation::default();
        nav.set_jump(fitted, view, 1.);
        let saved = nav.settled(fitted).unwrap();
        let plan = pdf(&[], &PageStyle::decode("breaks=100"));
        let guides = PageGuides::from_plan(&plan, 1).unwrap();
        let mut r = Renderer::default();
        r.ruler = Some(Ruler::new(640., 480., 1.));
        let rows = |v| GuideRows::for_display(Some(&guides), v, 480, 1., true, ExportMode::A4);
        r.render_with_rows(640, 480, view, &[], None, &rows(view)).unwrap();
        let mut previous = view;
        for next in [fitted, Viewport::new(fitted.scale(), 30.).unwrap(), limits.return_view(saved)] {
            r.raster_navigation(640, 480, previous, next, &[], &rows(next)).unwrap();
            r.publish_prepared();
            let mut fresh = Renderer::default();
            fresh.ruler = r.ruler;
            fresh.render_with_rows(640, 480, next, &[], None, &rows(next)).unwrap();
            assert!(r.front().unwrap().bytes() == fresh.front().unwrap().bytes());
            previous = next;
        }
        r.ruler = None;
        r.raster_navigation(640, 480, previous, view, &[], &GuideRows::default()).unwrap();
        r.publish_prepared();
        let mut clean = Renderer::default();
        clean.render(640, 480, view, &[], None).unwrap();
        assert!(r.front().unwrap().bytes() == clean.front().unwrap().bytes());
    }

    #[test]
    fn page_cuts_pending_navigation_reprojects_only_the_same_activation() {
        use crate::demo_adapter::Visible;
        use crate::demo_lifecycle::{PaintTag, Scope};
        use crate::guide_paint::{GuideKey, GuidePaint};
        let exported = pdf(&[Item::ink(1, 1, stroke(95., 730., 869.))], &PageStyle::default());
        let plan = PageGuides::from_plan(&exported, 1).unwrap();
        let old = Viewport::new(1., 0.).unwrap();
        let scope = Scope { session: 1, library: 2, page: 1, activation: 3 };
        let view = Visible { scope, generation: 4, viewport: old, width: 400, height: 300 };
        let key = GuideKey { view, tag: PaintTag { generation: 4, raster: 8 } };
        let shown = GuidePaint::default();
        let rows = GuideRows::page_cuts(&plan, old, view.height, 1.);
        assert!(rows.cuts.as_ref().unwrap().lines.is_empty());
        shown.stage(key, rows, true);
        shown.painted(key);
        let viewport = Viewport::with_offset(2., 35., 650.).unwrap();
        let target = Visible { viewport, generation: 5, ..view };
        let pending = GuideRows::pending_cuts(&shown, old, target, 1.);
        let y = viewport.guide_y(exported.sheets().next().unwrap().end_y_pt);
        assert_eq!(pending.cuts.unwrap().lines, vec![(y, false)]);
        assert!(shown.awaiting(key));
        for scope in [Scope { page: 2, ..scope }, Scope { activation: 4, ..scope }] {
            let other = Visible { scope, ..target };
            assert_eq!(GuideRows::pending_cuts(&shown, old, other, 1.), GuideRows::default());
        }
    }

    #[test]
    fn page_cuts_solid_then_dashed_under_ink_with_mirrored_chips_and_no_cache_leak() {
        let style = PageStyle::decode("breaks=100");
        let exported = pdf(&[Item::ink(1, 1, stroke(55., 125., 130.))], &style);
        let cuts = PageGuides::from_plan(&exported, 1).unwrap();
        let view = Viewport::new(1., 0.).unwrap();
        let rows = GuideRows::for_display(Some(&cuts), view, 960, 1., true, ExportMode::A4);
        let mut renderer = Renderer::default();
        let at = |r: &Renderer, x: usize, y: usize| {
            let b = r.front().unwrap();
            let i = b.stride() * y + x * 4;
            <[u8; 4]>::try_from(&b.bytes()[i..i + 4]).unwrap()
        };
        for rtl in [true, false] {
            renderer.paper.start = if rtl { WritingStart::RIGHT } else { WritingStart::LEFT };
            let (line, _, chip) = colors(renderer.paper.paper, false);
            renderer.render_with_rows(360, 960, view, &[], None, &rows).unwrap();
            let (edge, opposite) = if rtl { (14, 345) } else { (345, 14) };
            assert_eq!(at(&renderer, edge, 16), bgrx(chip));
            assert_ne!(at(&renderer, opposite, 16), bgrx(chip));
            assert_eq!(at(&renderer, edge, 116), bgrx(chip));
            for x in [0, 10, 359] { assert_eq!(at(&renderer, x, 100), bgrx(line)); }
            assert_eq!(at(&renderer, 2, 941), bgrx(line));
            assert_ne!(at(&renderer, 10, 941), bgrx(line));
            let pen = stroke(325., 100., 100.);
            renderer.render_with_rows(360, 960, view, &[], Some(&pen), &rows).unwrap();
            assert_eq!(at(&renderer, 95, 100), bgrx(pen.color));
            renderer.render_with_rows(360, 960, view, &[], None, &rows).unwrap();
            let next = Viewport::new(1., 10.).unwrap();
            renderer.raster_navigation(360, 960, view, next, &[], &GuideRows::default()).unwrap();
            renderer.publish_prepared();
            assert_ne!(at(&renderer, 2, 90), bgrx(line));
            renderer.render_with_rows(80, 960, view, &[], None, &rows).unwrap();
            assert_eq!(at(&renderer, 12, 16), bgrx(chip));
        }
    }
}
