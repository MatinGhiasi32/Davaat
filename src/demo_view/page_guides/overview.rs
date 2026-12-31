//! Keep the cuts, paper RGB and a weak identity on the event loop. A drawing worker can
//! borrow a single sheet, but cannot export an incomplete PDF or retain its plan
//! in a finished image. No new capture, item scan or storage access.
use super::{ExportPlan, GuideTicket, PageGuides};
use crate::export_layout::SheetLayout;
use crate::image_asset::Picture;
use crate::ink::Stroke;
use crate::model::Rect;
use std::sync::{Arc, Weak};

#[derive(Clone, Debug)]
pub struct SheetMap {
    plan: Weak<ExportPlan>,
    cuts: PageGuides,
    truncated: bool,
    first_top: f64,
    paper_rgb: [u8; 3],
}

impl GuideTicket {
    pub(crate) fn overview(&self) -> Option<Result<SheetMap, &'static str>> {
        Some(
            self.0
                .get()?
                .as_ref()
                .map(|p| SheetMap {
                    plan: Arc::downgrade(&p.plan),
                    cuts: p.guides.clone(),
                    truncated: p.truncated,
                    first_top: p.plan.sheets().next().unwrap().start_y_pt,
                    paper_rgb: p.plan.sheet_parts(0).1.paper,
                })
                .map_err(|why| *why),
        )
    }
}

impl SheetMap {
    /// A complete, single-page A4 plan has the same navigation semantics.
    pub fn from_plan(plan: &Arc<ExportPlan>) -> Option<Self> {
        let [page] = plan.pages() else { return None };
        Some(Self {
            plan: Arc::downgrade(plan),
            cuts: PageGuides::from_plan(plan, page.page_id)?,
            truncated: false,
            first_top: plan.sheets().next()?.start_y_pt,
            paper_rgb: plan.sheet_parts(0).1.paper,
        })
    }

    pub fn paper_rgb(&self) -> [u8; 3] {
        self.paper_rgb
    }
    pub fn same(&self, other: &Self) -> bool {
        self.plan.ptr_eq(&other.plan)
    }
    pub fn count(&self) -> usize {
        self.cuts.0.len()
    }
    pub fn truncated(&self) -> bool {
        self.truncated
    }
    pub fn top(&self, index: usize) -> Option<f64> {
        if index >= self.count() {
            return None;
        }
        Some(if index == 0 { self.first_top } else { self.cuts.0[index - 1].y_pt })
    }
    pub fn containing(&self, y: f64) -> usize {
        self.cuts.0.partition_point(|g| g.y_pt <= y).min(self.count() - 1)
    }
    pub fn read(&self, index: usize) -> Option<Sheet> {
        self.top(index)?;
        Some(Sheet { plan: self.plan.upgrade()?, index })
    }
}

pub struct Sheet {
    plan: Arc<ExportPlan>,
    index: usize,
}
impl Sheet {
    pub fn content_left(&self) -> Option<f64> {
        self.plan.content_left(self.index)
    }
    pub fn parts(&self) -> (&SheetLayout, impl Iterator<Item = &Stroke>) {
        let (layout, _, ink) = self.plan.sheet_parts(self.index);
        (layout, ink)
    }
    pub fn pictures(&self) -> impl Iterator<Item = (Rect, Option<&Picture>)> {
        self.plan.sheet_heading(self.index).map(|h| (h.rect, h.preview.as_deref())).into_iter()
            .chain(self.plan.sheet_images(self.index).map(|p| (p.rect, p.picture.as_deref())))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Input, Job};
    use super::*;
    use crate::export_layout::{plan, ExportDocument, ExportError, ExportMode, ExportPageInput, Limit, MAX_SHEETS};
    use crate::ink::Sample;
    use crate::model::{Id, Item, PageStyle};
    use crate::page::Page;

    fn mark(id: Id, y: f32, bottom: f32) -> Item {
        Item::ink(
            id,
            id,
            Stroke {
                color: [0; 3],
                width_pt: 2.,
                highlighter: false,
                samples: vec![Sample { x: 22., y, p: 0.5 }, Sample { x: 23., y: bottom, p: 0.5 }],
            },
        )
    }
    fn complete(page: &Page, style: PageStyle) -> GuideTicket {
        let t = GuideTicket::default();
        Job(Input::capture(page, Arc::new(style)).unwrap(), t.clone()).complete();
        t
    }

    #[test]
    fn every_cut_matches_export_even_with_retreat_empty_gaps_scaled_blocks_and_hints() {
        for items in
            [vec![], vec![mark(1, 110., 140.), mark(2, 824., 865.), mark(3, 2400., 3500.), mark(4, 7000., 7001.)]]
        {
            let style = PageStyle::decode("size=letter;breaks=250,850;paper=112A5D");
            let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 7, style: &style, items: &items }]).unwrap();
            let pdf = plan(&doc, ExportMode::A4).unwrap();
            let mut page = Page::new(7);
            page.load(items);
            let ticket = complete(&page, style);
            let map = ticket.overview().unwrap().unwrap();
            assert_eq!(map.paper_rgb(), [17, 42, 93]);
            assert_eq!(map.count(), pdf.sheets().len());
            assert!(!map.truncated());
            for (i, s) in pdf.sheets().enumerate() {
                assert_eq!(map.top(i), Some(s.start_y_pt));
                assert_eq!(map.containing(s.start_y_pt), i);
                assert_eq!(map.read(i).unwrap().parts().0, s);
                assert_eq!(map.containing(s.end_y_pt), (i + 1).min(map.count() - 1));
            }
            assert!(map.top(map.count()).is_none());
            drop(ticket);
            assert!(map.read(0).is_none(), "navigation must not hold an obsolete plan alive");
        }
    }

    #[test]
    fn navigation_alone_can_use_the_prefix_beyond_pdf_limit() {
        let items = vec![mark(1, 40., 43.), mark(2, 960000., 960001.)];
        let style = PageStyle::default();
        let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items: &items }]).unwrap();
        assert_eq!(plan(&doc, ExportMode::A4).unwrap_err(), ExportError::Limit(Limit::Sheets));
        let mut page = Page::new(1);
        page.load(items);
        let ticket = complete(&page, style);
        let map = ticket.overview().unwrap().unwrap();
        assert!(map.truncated());
        assert_eq!(map.count(), MAX_SHEETS);
        assert_eq!(map.read(0).unwrap().parts().1.count(), 1);
        assert_eq!(map.read(MAX_SHEETS - 1).unwrap().parts().1.count(), 0);
        assert!(map.read(MAX_SHEETS).is_none());
        assert!(ticket.pdf_plan().is_err() && ticket.ready().is_none());
    }

    #[test]
    fn long_pdf_keeps_ink_and_picture_beyond_the_navigation_prefix() {
        let mut page = Page::new(1);
        let mut dib = vec![0u8; 40];
        dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
        dib.extend([3, 2, 1, 0]);
        page.pictures.insert(3, crate::image_asset::parse_dib(&dib).unwrap().into());
        page.load(vec![
            mark(1, 40., 43.),
            mark(2, 960_000., 960_001.),
            Item::image(3, 3, 3, Rect::new((20., 970_000.), (80., 970_100.))),
        ]);
        let ticket = complete(&page, PageStyle::decode("lines=blank"));
        let map = ticket.overview().unwrap().unwrap();
        assert!(map.truncated() && map.count() == MAX_SHEETS);
        assert!(ticket.ready().is_none() && ticket.pdf_plan().is_err());
        let doc = ticket.pdf_document().unwrap();
        assert_eq!(plan(&doc, ExportMode::A4).unwrap_err(), ExportError::Limit(Limit::Sheets));
        drop(ticket);
        drop(page);
        assert!(map.read(0).is_none(), "the document must not retain the navigation plan");

        let long = plan(&doc, ExportMode::Continuous).unwrap();
        assert_eq!(long.sheets().len(), 1);
        let (sheet, _, mut ink) = long.sheet_parts(0);
        assert_eq!(ink.next().unwrap().samples[0].y, 40.);
        assert_eq!(ink.next().unwrap().samples[1].y, 960_001.);
        assert!(ink.next().is_none());
        assert_eq!(sheet.end_y_pt, 970_136.5);
        assert_eq!(sheet.height_pt, 14_400.);
        assert!((3.0..=14_400.).contains(&sheet.width_pt));
        let unit = sheet.scale.recip();
        assert!((1.0..=75_000.).contains(&unit));
        assert!((sheet.height_pt * unit - sheet.end_y_pt).abs() < 1e-6);

        let pdf = crate::export_pdf::encode_pdf(&long).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.starts_with("%PDF-1.6") && text.contains("/Count 1 "));
        assert!(text.contains(&format!("/MediaBox [0 0 {:.9} 14400.000000000] /UserUnit {unit:.9} ", sheet.width_pt)));
        let streams = crate::export_pdf::tests::streams(&pdf);
        assert_eq!(streams.len(), 2);
        assert_eq!(streams[1], [1, 2, 3]);
        let content = std::str::from_utf8(&streams[0]).unwrap();
        assert!(content.contains(" cm /I0 Do Q"));
        // Rightmost point on the last pressure disc, in the encoded PDF's up-facing Y axis.
        let (x, y) = sheet.to_sheet_pt(24., 960_001.);
        assert!(content.contains(&format!("{x:.6} {:.6} m\n", sheet.height_pt - y)));
    }

    #[test]
    fn long_pdf_still_refuses_ink_that_collapses_at_reader_precision() {
        let mut page = Page::new(1);
        let tiny = Item::ink(1, 1, Stroke {
            color: [0; 3], width_pt: crate::export_layout::MIN_WIDTH_PT, highlighter: false,
            samples: vec![Sample { x: 22., y: 100., p: 0.5 }],
        });
        // Total height 960,000 pt: at scale 0.015 both ends of the tiny dot round to
        // 14,398.5 in binary32. Never widen or silently omit that mark to allow export.
        page.load(vec![tiny, mark(2, 959_962., 959_962.5)]);
        let ticket = complete(&page, PageStyle::decode("lines=blank"));
        assert!(ticket.overview().unwrap().unwrap().truncated());
        let long = plan(&ticket.pdf_document().unwrap(), ExportMode::Continuous).unwrap();
        assert_eq!(crate::export_pdf::encode_pdf(&long).unwrap_err(), ExportError::Limit(Limit::InkGeometry));
    }

    #[test]
    fn only_a_single_overflowing_page_may_offer_a_navigation_prefix() {
        let style = PageStyle::default();
        let last = (MAX_SHEETS as f32 - 0.5) * 841.89;
        let mut page = Page::new(1);
        page.load(vec![mark(1, last, last + 1.)]);
        let ticket = complete(&page, style.clone());
        let map = ticket.overview().unwrap().unwrap();
        assert_eq!(map.count(), MAX_SHEETS);
        assert!(!map.truncated());
        assert_eq!(ticket.pdf_plan().unwrap().sheets().len(), MAX_SHEETS);
        assert!(ticket.ready().is_some());

        let mut dib = vec![0u8; 44];
        dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
        page.pictures.insert(2, crate::image_asset::parse_dib(&dib).unwrap().into());
        // Keep the picture inside A4 width so it tests the unscaled sheet limit.
        page.load(vec![Item::image(2, 2, 2, Rect::new((20., 970000.), (60., 970100.)))]);
        let ticket = complete(&page, style.clone());
        let map = ticket.overview().unwrap().unwrap();
        assert!(map.truncated());
        let sheet = map.read(MAX_SHEETS - 1).unwrap();
        assert_eq!(sheet.parts().1.count(), 1);
        assert_eq!(sheet.pictures().count(), 0);
        assert!(ticket.ready().is_none() && ticket.pdf_plan().is_err());

        let overflow = [mark(3, 960000., 960001.)];
        let doc = ExportDocument::try_new(&[
            ExportPageInput { page_id: 1, style: &style, items: &overflow },
            ExportPageInput { page_id: 2, style: &style, items: &[] },
        ]).unwrap();
        assert_eq!(crate::export_layout::plan_checked(&doc, ExportMode::A4, true).unwrap_err(),
            ExportError::Limit(Limit::Sheets));
    }

    #[test]
    fn committed_picture_pixels_are_shared_and_invalid_geometry_fails_closed() {
        let mut page = Page::new(1);
        let mut dib = vec![0u8; 40];
        dib[0] = 40;
        dib[4] = 1;
        dib[8] = 1;
        dib[12] = 1;
        dib[14] = 32;
        dib.extend([1, 2, 3, 0]);
        page.pictures.insert(2, crate::image_asset::parse_dib(&dib).unwrap().into());
        page.load(vec![Item::image(2, 2, 2, Rect::new((20., 20.), (100., 120.)))]);
        let ticket = complete(&page, PageStyle::default());
        let sheet = ticket.overview().unwrap().unwrap().read(0).unwrap();
        assert_eq!(sheet.content_left(), Some(20.));
        let (_, image) = sheet.pictures().next().unwrap();
        assert!(std::ptr::eq(image.unwrap(), page.pictures[&2].as_ref()));
        let mut damaged = mark(4, 10., 11.);
        if let crate::model::Body::Ink(s) = &mut damaged.body {
            s.samples[0].p = f32::NAN;
        }
        page.load(vec![damaged]);
        let ticket = complete(&page, PageStyle::default());
        assert!(ticket.overview().unwrap().is_err());
        assert!(ticket.pdf_plan().is_err());
        assert!(ticket.pdf_document().is_err());
    }
}
