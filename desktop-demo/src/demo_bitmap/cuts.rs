//! Screen paper only. Retain the immutable geometry (not the PDF or any ink)
//! and a small set of visible badges through a writing burst.
use super::*;
use crate::demo_ui::{cuts::colors, cut_colors, CutPreview};
use nightink::export_layout::SheetLayout;

#[derive(Debug)]
pub(super) struct Layer {
    plan: PageGuides,
    view: Viewport,
    px: f64,
    lines: Vec<(f64, bool)>, // centre, provisional last end
    labels: Vec<Label>,
    manual: Vec<bool>,
    drag: Option<CutPreview>,
}

impl PartialEq for Layer {
    fn eq(&self, other: &Self) -> bool {
        self.plan.same_plan(&other.plan) && self.view == other.view && self.px == other.px && self.drag == other.drag
    }
}
impl Eq for Layer {}

pub(super) fn same_source(old: &GuideRows, next: &GuideRows) -> bool {
    match (&old.cuts, &next.cuts) {
        (None, None) => true,
        (Some(a), Some(b)) => a.plan.same_plan(&b.plan) && a.px == b.px && a.drag == b.drag,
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
        let cuts = Some(Arc::new(Layer::new(plan, view, height, px, None)));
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

    pub(crate) fn drag_cuts(plan: &PageGuides, view: Viewport, height: u32, px: f64, drag: CutPreview) -> Self {
        let cuts = Some(Arc::new(Layer::new(plan, view, height, px, Some(drag))));
        Self { cuts, ..Self::default() }
    }

    // Only the pill, never its line. Paint and hit-test share the exact same
    // compact label and mirrored geometry, even in a narrow split view.
    pub(crate) fn cut_at(&self, width: usize, right: bool, x: f64, y: f64) -> Option<(PageGuides, usize)> {
        let layer = self.cuts.as_ref()?;
        let px = layer.px;
        let hit = layer.labels.iter().filter_map(|label| {
            let index = label.index?;
            let (left, w, _) = label.fit(width, right, px)?;
            let dy = (y - (f64::from(label.top) + 16. * px)).abs();
            (dy <= 22. * px && x >= left as f64 && x < (left + w) as f64).then_some((index,dy))
        }).min_by(|a,b| a.1.total_cmp(&b.1))?;
        Some((layer.plan.clone(), hit.0))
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
    fn new(plan: &PageGuides, view: Viewport, height: u32, px: f64, drag: Option<CutPreview>) -> Self {
        let mut layer = Self { plan: plan.clone(), view, px, lines: vec![], manual: vec![], labels: vec![], drag: drag.clone() };
        let sheets = plan.sheets();
        if let Some(first) = sheets.first() {
            let top = view.guide_y(first.start_y_pt) + 4. * px;
            if top > -32. * px && top < height as f64 {
                layer.labels.push(Label { top: top.round() as i32, index: None, manual: false,
                    scaled: first.scale < 1., short: "Page 1".into(), text: caption(first, None) });
            }
        }
        let mut add = |y: f64, last: bool, manual: bool, i: usize, preview: Option<&CutPreview>| {
            let center = view.guide_y(y);
            if center < -16. * px || center > height as f64 + 16. * px { return; }
            layer.lines.push((center, last));
            layer.manual.push(manual);
            // At overview zoom keep every line, but never stack pen targets.
            // Prefer a live pull, then a chosen cut over an automatic label.
            let top = (center - 16. * px).round() as i32;
            if let Some(prev) = layer.labels.last().filter(|l| f64::from(top - l.top) < 44. * px) {
                if prev.index.is_some() && preview.is_none() && (prev.manual || !manual && !last) { return; }
                layer.labels.pop();
            }
            let short = format!("Page {}", i + 2);
            let text = if let Some(d) = preview { d.text.clone() }
                else if manual { format!("{short} · your cut") }
                else if last { "Drag up to cut".into() }
                else { caption(&sheets[i+1], Some(&sheets[i])) };
            layer.labels.push(Label { top, index: Some(i), manual,
                scaled: sheets.get(i+1).is_some_and(|s| s.scale < 1.), short, text });
        };
        let first = sheets.partition_point(|s| view.guide_y(s.end_y_pt) + 16. * px < 0.);
        let limit = drag.as_ref().map_or(sheets.len(), |d| d.index);
        for (i,sheet) in sheets.iter().enumerate().take(limit).skip(first) {
            if view.guide_y(sheet.end_y_pt) > height as f64 + 16. * px { break; }
            let manual = plan.cuts().stops[i].stored.is_some();
            add(sheet.end_y_pt, !manual && i + 1 == sheets.len(), manual, i, None);
        }
        if let Some(d) = &drag {
            let auto = plan.cuts().stops[d.index].automatic;
            let y = d.chosen.map(f64::from).unwrap_or(auto);
            add(y, d.chosen.is_none(), d.chosen.is_some(), d.index, Some(d));
            if d.chosen.is_some() {
                let center = view.guide_y(auto);
                if center > -px && center < height as f64 + px {
                    layer.lines.push((center,true));
                    layer.manual.push(false);
                }
            }
        }
        layer
    }

    pub(super) fn scaled(&self, view: Viewport, layout: Layout, ratio: f64, mut rows: GuideRows) -> GuideRows {
        rows.cuts = Some(Arc::new(Self::new(&self.plan, view, layout.h, self.px / ratio, self.drag.clone())));
        rows
    }

    pub(super) fn paint(&self, target: &mut Band<'_>) {
        let px = self.px;
        let (normal, _, _) = colors(target.paper.paper, false);
        let (chosen, _, _) = cut_colors(target.paper.paper);
        let dash = (8. * px).round().max(1.) as usize;
        let step = (14. * px).round().max(2.) as usize;
        for (&(center, last), &manual) in self.lines.iter().zip(&self.manual) {
            let line = if manual { chosen } else { normal };
            let half = (if manual { px } else if last { 0.5 * px } else { 0.75 * px }).max(0.5);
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
struct Label { top: i32, index: Option<usize>, manual: bool, scaled: bool, short: String, text: String }

impl Label {
    fn fit(&self, width: usize, right: bool, px: f64) -> Option<(usize, usize, &str)> {
        let margin = (12. * px).round() as usize;
        let available = width.saturating_sub(2 * margin);
        let pad = if self.index.is_none() { 16. } else { 34. };
        let size = |text: &str| ((text.chars().count() as f64 * 7. + pad).max(44.) * px).round() as usize;
        let text = if size(&self.text) <= available { &self.text } else { &self.short };
        let text = if size(text) > width { "" } else { text };
        let w = size(text);
        if w > width || w == 0 { return None; }
        let margin = margin.min((width - w) / 2);
        Some((if right { margin } else { width - margin - w }, w, text))
    }

    fn paint(&self, target: &mut Band<'_>, px: f64) {
        let h = (32. * px).round() as i32;
        let rows = self.top.max(target.rows.start as i32)..(self.top + h).min(target.rows.end as i32);
        if rows.is_empty() { return; }
        let Some((left,w,text)) = self.fit(target.layout.w as usize, target.paper.start.right(), px) else { return };
        let (chosen, lettering, rim) = cut_colors(target.paper.paper);
        let (_, fg, bg) = colors(target.paper.paper, self.scaled);
        let (fg,bg) = if self.manual { (lettering, chosen) } else { (fg,bg) };
        let radius = (8. * px).round() as usize;
        let border = if self.manual { 0 } else { px.round().max(1.) as usize };
        for y in rows {
            let offset = (y as usize - target.rows.start) * target.layout.stride + 4 * left;
            let row = target.bytes[offset..offset + w * 4].as_chunks_mut::<4>().0;
            let dy = (y - self.top) as usize;
            let depth = dy.min(h as usize - dy - 1);
            let corner = radius.saturating_sub(depth);
            let trim = radius - (radius * radius - corner * corner).isqrt();
            row[trim..w - trim].fill(bgrx(rim));
            if depth >= border && 2 * (trim + border) <= w {
                row[trim + border..w - trim - border].fill(bgrx(bg));
            }
            let v = (dy as f64 + 0.5) / px;
            if self.index.is_some() && (9.0..23.0).contains(&v) {
                for x in [9.,14.] {
                    row[(x * px).round() as usize..((x + 2.) * px).round() as usize].fill(bgrx(fg));
                }
            }
            let v = (v - 11.) * 0.8;
            if !(0.0..8.).contains(&v) { continue; }
            for (i, ch) in text.chars().enumerate() {
                let bits = glyph(ch)[v as usize];
                if bits == 0 { continue; }
                let x = if self.index.is_some() { 24. } else { 8. } + i as f64 * 7.;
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
        'A' => [14,17,17,31,17,17,17,0], 'D' => [30,17,17,17,17,17,30,0],
        'i' => [4,0,12,4,4,4,14,0],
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
                assert_eq!(layer.labels[i].top, (view.guide_y(sheet.start_y_pt) + if i == 0 { 6. } else { -24. }).round() as i32);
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
            let (manual, _, _) = cut_colors(renderer.paper.paper);
            renderer.render_with_rows(360, 960, view, &[], None, &rows).unwrap();
            let (edge, opposite) = if rtl { (14, 345) } else { (345, 14) };
            assert_eq!(at(&renderer, edge, 16), bgrx(chip));
            assert_ne!(at(&renderer, opposite, 16), bgrx(chip));
            assert_eq!(at(&renderer, edge, 100), bgrx(manual));
            for x in [0, 10, 359] { assert_eq!(at(&renderer, x, 100), bgrx(manual)); }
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

#[cfg(test)]
#[test]
fn page_cuts_pill_only_drag_snap_escape_and_edge_scroll() {
    use crate::demo_ui::{CutPointer, CutPull};
    use crate::demo_lifecycle::{Device, Scope};
    use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
    use nightink::model::{Item,PageStyle};
    let style = PageStyle::decode("breaks=300,1100");
    let items = [Item::ink(1,1,Stroke { color: [128,40,47], width_pt: 3., highlighter: false,
        samples: vec![Sample { x: 65., y: 207., p: 0.6 }, Sample { x: 280., y: 259., p: 0.9 }] }),
        Item::ink(2,2,Stroke { color: [128,40,47], width_pt: 3., highlighter: false,
        samples: vec![Sample { x: 190., y: 1410., p: 0.6 }] })];
    let before = items.clone();
    let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items: &items }]).unwrap();
    let plan = plan(&doc, ExportMode::A4).unwrap();
    let guides = PageGuides::from_plan(&plan, 1).unwrap();
    let scope = Scope { session: 1, library: 2, page: 1, activation: 3 };
    let small = GuideRows::page_cuts(&guides, Viewport::new(0.04,0.).unwrap(), 800, 1.);
    let small = small.cuts.unwrap();
    assert_eq!(small.lines.len(), guides.sheets().len());
    assert!(small.labels.windows(2).all(|p| p[1].top - p[0].top >= 44));
    for px in [1.,2.] {
        let view = Viewport::new(px,0.).unwrap();
        let rows = GuideRows::page_cuts(&guides, view, 4000, px);
        assert_eq!(rows.cuts.as_ref().unwrap().labels[1].text, "Page 2 · your cut");
        assert_eq!(rows.cuts.as_ref().unwrap().labels.last().unwrap().text, "Drag up to cut");
        for rtl in [true,false] {
            let x = if rtl { 24. } else { 696. };
            let at = |x,y| rows.cut_at((720. * px) as usize,rtl,x*px,y*px);
            assert!(at(x,16.).is_none());
            assert!(at(x,277.).is_none());
            assert!(at(x,278.).is_some());
            assert!(at(x,322.).is_some());
            assert!(at(360.,300.).is_none());
            for owner in [CutPointer::Tool(Device::Mouse),CutPointer::Tool(Device::Pen { id: 2, native_device: 4 }), CutPointer::Finger(9)] {
                let (g,index) = at(x,300.).unwrap();
                let mut pull = CutPull::new(owner,scope,g,index,view,300.*px,px);
                assert!(pull.preview(view).is_none());
                pull.update(Some(224.*px),false);
                let d = pull.preview(view).unwrap();
                assert!(d.chosen.unwrap() < 207.);
                let live = GuideRows::drag_cuts(&guides,view,4000,px,d);
                let layer = live.cuts.unwrap();
                assert_eq!(layer.lines.len(),2);
                assert_eq!(layer.lines[1],(841.89*px,true));
                assert!(pull.finish(view).is_none()); // Escape drops the pull, no edit yet
                pull.update(Some(40.*px),false);
                assert_eq!(pull.scroll(900.*px,0.05),-24.*px);
                assert_eq!(pull.preview(view).unwrap().text,"3 cm minimum");
                pull.update(Some(882.*px),false);
                assert_eq!(pull.scroll(900.*px,0.05),24.*px);
                assert_eq!(pull.preview(view).unwrap().text,"A4 is full");
                pull.update(Some((841.89 - 7.)*px),true);
                assert_eq!(pull.preview(view).unwrap().chosen,None);
                assert!(pull.finish(view).is_some());
            }
        }
    }
    assert_eq!(items,before);
}

// Use the very same fitted label, including the shrunken-sheet caption.
pub(crate) fn first_pill(plan: Option<&PageGuides>, view: Viewport, width: u32,
    height: u32, right: bool, px: f64) -> Option<crate::demo_ui::Box2> {
    let sheet = plan?.sheets().first()?;
    let y = (view.guide_y(sheet.start_y_pt) + 4. * px).round() as i32;
    let h = (32. * px).round() as i32;
    if y + h <= 0 || y >= height as i32 { return None; }
    let label = Label { top: y, index: None, manual: false, scaled: sheet.scale < 1.,
        short: "Page 1".into(), text: caption(sheet, None) };
    let (x, w, _) = label.fit(width as usize, right, px)?;
    Some(crate::demo_ui::Box2 { x: x as i32, y, w: w as i32, h })
}
