//! Keep the A4 plan behind its exact frame ticket. Export can share this immutable snapshot
//! without another scan; the worker's input contains no draft, database, or window handle.

use super::Viewport;
mod overview;
pub use overview::SheetMap;
#[cfg(test)]
use crate::export_layout::plan;
use crate::export_layout::{
    DocumentBuilder, EndGuide, ExportMode, ExportPlan, MAX_ITEMS,
    MAX_SAMPLES_PER_STROKE, MAX_TOTAL_SAMPLES,
};
use crate::model::{Id, Item, PageHeading, PageStyle};
use crate::page::Page;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;

// A sparse HashMap may retain capacity after deletions; bounding len alone does not bound a scan.
const MAX_INDEX_CAPACITY: usize = 4 * MAX_ITEMS;
const MAX_STYLE_BYTES: usize = 256 * 1024;

/// Written-coordinate end lines of one complete logical page in A4 mode, including the final
/// sheet's current bottom. Keeping that final end is what gives a blank page its first guide.
#[derive(Clone, Debug)]
pub struct PageGuides(Arc<[EndGuide]>, Arc<[crate::export_layout::SheetLayout]>, Arc<crate::export_layout::CutMap>, bool);

impl PageGuides {
    pub fn title_left_out(&self) -> bool { self.3 }
    /// Extract existing A4 end guides for a logical page, without computing any new cuts.
    pub fn from_plan(output: &ExportPlan, page_id: Id) -> Option<Self> {
        if output.mode() != ExportMode::A4 {
            return None;
        }
        let page = output.pages().iter().find(|p| p.page_id == page_id)?;
        Some(Self(
            output.end_guides().get(page.sheet_range.clone())?.into(),
            output.sheets().skip(page.sheet_range.start).take(page.sheet_range.len()).cloned().collect(),
            Arc::new(output.cut_map(page.sheet_range.clone())),
            output.omitted(page.sheet_range.start),
        ))
    }

    /// Only lightweight geometry, not the document or any of its ink or images.
    /// A preview can keep this through a pen contact while a new plan is in flight.
    pub fn sheets(&self) -> &[crate::export_layout::SheetLayout] { &self.1 }

    pub fn cuts(&self) -> &crate::export_layout::CutMap { &self.2 }

    pub fn same_plan(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Sorted planner output; find only lines that fall inside this bitmap. A paint never scans
    /// offscreen sheets or the page's items. Use exactly the same projection as the raster.
    pub fn visible(&self, view: Viewport, height: u32) -> &[EndGuide] {
        let y = |guide: &EndGuide| view.guide_y(guide.y_pt);
        let first = self.0.partition_point(|g| y(g) < 0.0);
        let count = self.0[first..].partition_point(|g| y(g) < f64::from(height));
        &self.0[first..first + count]
    }
}

/// A frame may be painted immediately without guides, even if planning has not finished or the
/// planner declined the page. Unavailability never changes the frame's input/paint authority.
#[derive(Clone, Debug, Default)]
pub(crate) struct GuideTicket(Arc<OnceLock<Result<Planned, &'static str>>>);

#[derive(Debug)]
struct Planned {
    truncated: bool,
    guides: PageGuides,
    plan: Arc<ExportPlan>,
}

const TOO_LARGE: &str = "Page too large to export as PDF";
const UNAVAILABLE: &str = "Could not prepare PDF page";

impl GuideTicket {
    pub(crate) fn ready(&self) -> Option<&PageGuides> {
        let p = self.0.get()?.as_ref().ok()?;
        (!p.truncated).then_some(&p.guides)
    }

    fn planned(&self) -> Result<&Planned, &'static str> {
        let planned = self.0.get().ok_or("Preparing page; try Export PDF again")?;
        planned.as_ref().map_err(|why| *why)
    }

    // Only the A4 cuts can be truncated. Share the immutable input, never a partial plan.
    pub(crate) fn pdf_document(&self) -> Result<crate::export_layout::ExportDocument, &'static str> {
        Ok(self.planned()?.plan.document().clone())
    }

    pub(crate) fn pdf_plan(&self) -> Result<Arc<ExportPlan>, &'static str> {
        let p = self.planned()?;
        if p.truncated { return Err(TOO_LARGE); }
        Ok(p.plan.clone())
    }
}

struct Input {
    id: Id,
    heading: Option<PageHeading>,
    style: Arc<PageStyle>,
    items: Vec<Arc<Item>>,
    pictures: std::collections::HashMap<Id, Arc<crate::image_asset::Picture>>,
}

impl Input {
    fn capture(page: &Page, style: Arc<PageStyle>) -> Option<Self> {
        if page.items.len() > MAX_ITEMS || page.items.capacity() > MAX_INDEX_CAPACITY {
            return None;
        }
        let mut items = Vec::new();
        items.try_reserve_exact(page.items.len()).ok()?;
        // Preflight lengths before any deep copy or retaining an unsupported body's payload.
        let mut samples = 0;
        for item in page.items.values() {
            let count = match &item.body {
                crate::model::Body::Ink(s) => s.samples.len(),
                crate::model::Body::Unknown {kind: crate::page_edit::text::KIND, asset: None, data} => data.len().div_ceil(12),
                crate::model::Body::Image { asset, more, .. } if more.is_empty() && page.pictures.contains_key(asset) => 0,
                _ => return None,
            };
            if count > MAX_SAMPLES_PER_STROKE || count > MAX_TOTAL_SAMPLES - samples {
                return None;
            }
            samples += count;
            items.push(item.clone());
        }
        Some(Self {
            id: page.id,
            heading: None,
            style,
            items,
            pictures: page.pictures.clone(),
        })
    }

    fn compute(self) -> Result<Planned, &'static str> {
        use crate::export_layout::ExportError;
        let describe = |e| match e {
            ExportError::Limit(_) | ExportError::Allocation => TOO_LARGE,
            _ => "Page contains invalid or unsupported content",
        };
        // The current C planner accepts contiguous Items. The bounded deep copy, validation and
        // planning all happen off both the event and owner lanes. Use original IDs for keep hints.
        let mut items = Vec::new();
        items
            .try_reserve_exact(self.items.len())
            .map_err(|_| TOO_LARGE)?;
        items.extend(self.items.iter().map(|item| item.as_ref().clone()));
        let doc = DocumentBuilder::build(|doc| {
            doc.push_page(self.id, &self.style, &items, Some(&self.pictures))?
                .with_heading(self.heading.clone(), true)?.finish()
        }).map_err(describe)?;
        let (output, truncated) = crate::export_layout::plan_checked(&doc, ExportMode::A4, true).map_err(describe)?;
        Ok(Planned {
            truncated,
            guides: PageGuides::from_plan(&output, self.id).ok_or(UNAVAILABLE)?,
            plan: Arc::new(output),
        })
    }
}

struct Job(Input, GuideTicket);
impl Job {
    fn complete(self) {
        let Self(input, ticket) = self;
        let _ = ticket.0.set(input.compute());
    }
}

#[derive(Default)]
struct Slot {
    waiting: Option<Job>,
    closed: bool,
}

type Mailbox = Arc<(Mutex<Slot>, Condvar)>;

#[derive(Default)]
pub(crate) struct GuidePlanner {
    // Same page incarnation/content and encoded style share work across scroll/resize. The Arc
    // marker survives while in this cache, so reload or an undo cannot reuse a stale identity.
    last: Option<(Arc<()>, Arc<PageStyle>, Option<PageHeading>, u64, GuideTicket)>,
    mailbox: Option<Mailbox>,
    spawn_refused: bool,
}

pub(crate) struct GuideRequest {
    heading: Option<PageHeading>,
    stamp: Arc<()>,
    style: Arc<PageStyle>,
    ticket: GuideTicket,
}

impl GuidePlanner {
    /// Ticket creation does not scan or copy any items. The bridge sends the ordinary frame
    /// first, then captures through `start` on the same owner turn. Neither waits for a plan.
    #[cfg(test)]
    fn prepare(&mut self, page: &Page, style: &PageStyle) -> (GuideTicket, Option<GuideRequest>) {
        self.prepare_heading(page, style, None)
    }

    pub(crate) fn prepare_heading(
        &mut self,
        page: &Page,
        style: &PageStyle,
        heading: Option<&PageHeading>,
    ) -> (GuideTicket, Option<GuideRequest>) {
        let font_epoch = crate::page_edit::text::font_epoch();
        if let Some((stamp, old_style, old_heading, old_fonts, ticket)) = &self.last {
            if Arc::ptr_eq(stamp, &page.guide_stamp) && old_style.as_ref() == style && old_heading.as_ref() == heading && *old_fonts == font_epoch {
                return (ticket.clone(), None);
            }
        }
        let ticket = GuideTicket::default();
        if style.encoded_text().len() > MAX_STYLE_BYTES || self.spawn_refused {
            self.last = None;
            let _ = ticket.0.set(Err(if self.spawn_refused {
                UNAVAILABLE
            } else {
                TOO_LARGE
            }));
            return (ticket, None);
        }
        let stamp = page.guide_stamp.clone();
        let style = Arc::new(style.clone());
        self.last = Some((stamp.clone(), style.clone(), heading.cloned(), font_epoch, ticket.clone()));
        (
            ticket.clone(),
            Some(GuideRequest {
                heading: heading.cloned(),
                stamp,
                style,
                ticket,
            }),
        )
    }

    pub(crate) fn start(&mut self, page: &Page, request: GuideRequest) {
        let GuideRequest {
            heading,
            stamp,
            style,
            ticket,
        } = request;
        if !Arc::ptr_eq(&stamp, &page.guide_stamp) {
            return;
        }
        if let Some(mut input) = Input::capture(page, style) {
            input.heading = heading;
            self.submit(Job(input, ticket));
        } else {
            let _ = ticket
                .0
                .set(Err("Page too large or contains unsupported items"));
        }
    }

    #[cfg(test)]
    fn for_page(&mut self, page: &Page, style: &PageStyle) -> GuideTicket {
        let (ticket, request) = self.prepare(page, style);
        if let Some(request) = request {
            self.start(page, request);
        }
        ticket
    }

    fn submit(&mut self, job: Job) {
        let mailbox = match &self.mailbox {
            Some(mailbox) => mailbox,
            None => {
                let mailbox: Mailbox = Arc::default();
                let read = mailbox.clone();
                if thread::Builder::new()
                    .name("nightink-page-guides".into())
                    .spawn(move || drive(&read))
                    .is_err()
                {
                    self.spawn_refused = true;
                    let _ = job.1 .0.set(Err(UNAVAILABLE));
                    return;
                }
                self.mailbox.insert(mailbox)
            }
        };
        let (slot, wake) = mailbox.as_ref();
        if let Ok(mut slot) = slot.lock() {
            // Single latest pending snapshot plus one running. Neither the old job's destruction
            // nor the worker's planning takes place under this lock.
            let old = slot.waiting.replace(job);
            drop(slot);
            wake.notify_one();
            drop(old);
        }
    }
}

impl Drop for GuidePlanner {
    fn drop(&mut self) {
        if let Some(mailbox) = &self.mailbox {
            let (slot, wake) = mailbox.as_ref();
            if let Ok(mut slot) = slot.lock() {
                slot.closed = true;
                let pending = slot.waiting.take();
                drop(slot);
                wake.notify_one();
                drop(pending);
            }
        }
        // Do not join the optional worker in the bridge's close/recovery path. It owns only the
        // bounded immutable input for at most its current computation, then sees closed and exits.
    }
}

fn drive(mailbox: &Mailbox) {
    let (slot, wake) = mailbox.as_ref();
    loop {
        let Ok(slot) = slot.lock() else { return };
        let Ok(mut ready) = wake.wait_while(slot, |s| s.waiting.is_none() && !s.closed) else {
            return;
        };
        let Some(job) = ready.waiting.take() else {
            return;
        };
        drop(ready);
        job.complete();
    }
}

#[cfg(test)]
mod tests {
    use crate::export_layout::{ExportDocument, ExportPageInput};
    use super::*;
    use crate::ink::{Sample, Stroke};
    use crate::model::{encode_body, Body};
    use std::hint::black_box;
    use std::time::{Duration, Instant};

    #[test]
    fn heading395_stale_jobs_do_not_cross_rename_override_reset_pin_or_toggle() {
        let page = Page::new(1);
        let mut planner = GuidePlanner::default();
        let mailbox: Mailbox = Arc::default();
        planner.mailbox = Some(mailbox.clone());
        let style = PageStyle::default();
        let mut h = PageHeading { title_look: Default::default(), name: "One".into(), clipped: false, created_ms: 0, created: None, created_utc: false,
            date: None, top_pt: Some(-75.), export: false };
        let mut pending = Vec::new();
        for step in 0..6 {
            match step {
                1 => h.name = "Two".into(),
                2 => h.date = PageStyle::decode("date=2026-02-01T10:15").page_date(),
                3 => h.date = None,
                4 => h.top_pt = None,
                5 => h.export = true,
                _ => {}
            }
            let (ticket, request) = planner.prepare_heading(&page, &style, Some(&h));
            planner.start(&page, request.unwrap());
            let (same, request) = planner.prepare_heading(&page, &style, Some(&h));
            assert!(request.is_none() && Arc::ptr_eq(&ticket.0, &same.0));
            pending.push((ticket, mailbox.0.lock().unwrap().waiting.take().unwrap()));
        }
        let (latest, current) = pending.pop().unwrap();
        for (old, job) in pending {
            job.complete();
            assert_eq!(old.ready().unwrap().sheets()[0].start_y_pt, 0.);
            assert!(latest.ready().is_none());
        }
        current.complete();
        assert_eq!(latest.ready().unwrap().sheets()[0].start_y_pt, -75.);
        let map = latest.overview().unwrap().unwrap();
        assert_eq!(map.top(0), Some(-75.));
        assert_eq!(map.read(0).unwrap().pictures().count(), 1);
        assert_eq!(latest.pdf_document().unwrap().item_bounds().unwrap().count(), 0);
    }

    fn ink(id: Id, ys: &[f32]) -> Item {
        let stroke = Stroke {
            color: [230, 210, 180],
            width_pt: 2.0,
            highlighter: false,
            samples: ys
                .iter()
                .enumerate()
                .map(|(i, &y)| Sample {
                    x: 42.0 + i as f32,
                    y,
                    p: 0.75,
                })
                .collect(),
        };
        Item::ink(id, id, stroke)
    }

    fn wait(ticket: &GuideTicket) -> &PageGuides {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(guides) = ticket.ready() {
                return guides;
            }
            assert!(Instant::now() < deadline, "guide worker did not publish");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn guide_ends_are_exact_a4_coordinates_and_retreat_from_handwriting() {
        let items = vec![
            ink(31, &[705.0]),
            ink(32, &[824.0, 856.0]),
            ink(33, &[1520.0]),
        ];
        let style = PageStyle::decode("size=letter;breaks=850;keep=32+32");
        let doc = ExportDocument::try_new(&[ExportPageInput {
            page_id: 17,
            style: &style,
            items: &items,
        }])
        .unwrap();
        let a4 = plan(&doc, ExportMode::A4).unwrap();
        let continuous = plan(&doc, ExportMode::Continuous).unwrap();
        assert!(PageGuides::from_plan(&continuous, 17).is_none());
        assert!(PageGuides::from_plan(&a4, 18).is_none());
        let mut page = Page::new(17);
        page.load(items.clone());
        let guides = Input::capture(&page, Arc::new(style))
            .unwrap()
            .compute()
            .unwrap()
            .guides;
        assert_eq!(&*guides.0, a4.end_guides());
        assert_eq!(
            guides.0.iter().map(|g| g.y_pt).collect::<Vec<_>>(),
            a4.sheets().map(|s| s.end_y_pt).collect::<Vec<_>>()
        );
        assert!(f64::from(items[0].bounds.y1) < guides.0[0].y_pt);
        assert!(guides.0[0].y_pt < f64::from(items[1].bounds.y0));
        assert!(guides.0[0].y_pt < 841.89); // do not run the ruler through the handwritten line
        assert_eq!(
            guides.visible(Viewport::new(1.0, 800.0).unwrap(), 90),
            &guides.0[..1]
        );
    }

    #[test]
    fn optional_ticket_can_leave_the_owner_before_any_snapshot_capture() {
        let mut planner = GuidePlanner::default();
        let mut page = Page::new(1);
        let (ticket, request) = planner.prepare(&page, &PageStyle::default());
        assert!(planner.mailbox.is_none() && ticket.ready().is_none());
        assert!(ticket.pdf_plan().is_err() && ticket.pdf_document().is_err());
        // If a future caller splits owner turns, an intervening item edit still cannot publish
        // geometry from that different page version into the original exact-frame ticket.
        page.load(vec![ink(2, &[820.0, 860.0])]);
        planner.start(&page, request.unwrap());
        assert!(planner.mailbox.is_none() && ticket.ready().is_none());
        let fresh = planner.for_page(&page, &PageStyle::default());
        assert!(wait(&fresh).0[0].y_pt < 820.0);
        assert!(ticket.ready().is_none());
        assert!(ticket.pdf_plan().is_err() && ticket.pdf_document().is_err());
    }

    #[test]
    fn oversized_band_and_multi_sheet_page_keep_local_written_y_cuts() {
        let style = PageStyle::default();
        let tall = vec![ink(31, &[32.0, 2048.0])];
        let rows = vec![ink(41, &[155.0]), ink(42, &[910.0]), ink(43, &[1880.0])];
        let a = ExportPageInput {
            page_id: 17,
            style: &style,
            items: &tall,
        };
        let b = ExportPageInput {
            page_id: 19,
            style: &style,
            items: &rows,
        };
        let combined = plan(&ExportDocument::try_new(&[a, b]).unwrap(), ExportMode::A4).unwrap();
        let sheets: Vec<_> = combined.sheets().collect();
        assert_eq!(combined.pages()[0].sheet_range, 0..1);
        assert!(combined.pages()[1].sheet_range.len() >= 3);
        assert!(sheets[0].scale < 1.0);
        assert!(
            sheets[0].end_y_pt > 2048.0,
            "written coordinates, not scaled PDF points"
        );
        for (page_id, items) in [(17, tall), (19, rows)] {
            let mut page = Page::new(page_id);
            page.load(items);
            let live = Input::capture(&page, Arc::new(style.clone()))
                .unwrap()
                .compute()
                .unwrap()
                .guides;
            let in_export = PageGuides::from_plan(&combined, page_id).unwrap();
            let exported: Vec<_> = sheets
                .iter()
                .filter(|s| s.page_id == page_id)
                .map(|s| s.end_y_pt)
                .collect();
            assert_eq!(
                in_export.0.iter().map(|g| g.y_pt).collect::<Vec<_>>(),
                exported
            );
            assert_eq!(live.0.iter().map(|g| g.y_pt).collect::<Vec<_>>(), exported);
            for cut in exported {
                let viewport = Viewport::new(1.7, cut - 5.0).unwrap();
                assert_eq!(live.visible(viewport, 18)[0].y_pt, cut);
                assert_eq!(viewport.guide_y(cut).floor(), 8.0);
            }
        }
    }

    #[test]
    fn old_a1_job_finishing_after_b_and_a2_cannot_populate_a2_ticket() {
        let mailbox: Mailbox = Arc::default();
        let mut planner = GuidePlanner::default();
        planner.mailbox = Some(mailbox.clone());
        let style = PageStyle::default();
        let a1 = planner.for_page(&Page::new(1), &style);
        let in_flight = mailbox.0.lock().unwrap().waiting.take().unwrap();
        let b = planner.for_page(&Page::new(2), &style);
        let mut revisited = Page::new(1);
        revisited.load(vec![ink(6, &[820.0, 860.0])]);
        let a2 = planner.for_page(&revisited, &style);
        in_flight.complete();
        assert_eq!(a1.ready().unwrap().0[0].y_pt, 841.89);
        assert!(b.ready().is_none() && a2.ready().is_none());
        let latest = mailbox.0.lock().unwrap().waiting.take().unwrap();
        latest.complete();
        assert!(a2.ready().unwrap().0[0].y_pt < 820.0);
        assert_eq!(a1.ready().unwrap().0[0].y_pt, 841.89);
    }

    #[test]
    fn ticket_reuses_unchanged_content_and_never_switches_a_stale_snapshot() {
        let mut worker = GuidePlanner::default();
        let mut page = Page::new(1);
        let style = PageStyle::default();
        let first = worker.for_page(&page, &style);
        let again = worker.for_page(&page, &style);
        assert!(Arc::ptr_eq(&first.0, &again.0));
        assert_eq!(wait(&first).0[0].y_pt, 841.89);

        let mut second_style = style.clone();
        second_style.set_lines(crate::model::Lines::Blank);
        let changed_style = worker.for_page(&page, &second_style);
        assert!(!Arc::ptr_eq(&first.0, &changed_style.0));
        assert_eq!(wait(&changed_style).0[0].y_pt, 841.89);

        let item = Arc::new(ink(11, &[824.0, 856.0]));
        let edit = page.change(item.id, Some(item));
        page.apply(&[edit]);
        let moved = worker.for_page(&page, &style);
        assert!(!Arc::ptr_eq(&first.0, &moved.0));
        assert!(wait(&moved).0[0].y_pt < 824.0);
        assert_eq!(wait(&first).0[0].y_pt, 841.89);
        page.apply(&[page.change(11, None)]);
        let undone = worker.for_page(&page, &style);
        assert!(!Arc::ptr_eq(&moved.0, &undone.0));
        assert_eq!(wait(&undone).0[0].y_pt, 841.89);
        // A different Page for the same ID is not a cache hit (reload / revisit).
        let revisited = worker.for_page(&Page::new(1), &style);
        assert!(!Arc::ptr_eq(&undone.0, &revisited.0));
    }

    #[test]
    fn page_cuts_match_export_before_and_after_a_wide_edit() {
        let style = PageStyle::default();
        let mut page = Page::new(1);
        let mut worker = GuidePlanner::default();
        let mut items = vec![ink(1, &[830., 850.]), ink(2, &[2600.])];
        page.load(items.clone());
        let check = |ticket: &GuideTicket, items: &[Item]| {
            let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items }]).unwrap();
            let pdf = plan(&doc, ExportMode::A4).unwrap();
            let guides = wait(ticket);
            assert!(guides.sheets().iter().eq(pdf.sheets()));
            assert_eq!(&*guides.0, pdf.end_guides());
            assert!(ticket.pdf_plan().unwrap().sheets().eq(pdf.sheets()));
        };
        let before = worker.for_page(&page, &style);
        check(&before, &items);
        let wide = Item::ink(3, 3, Stroke { color: [0; 3], width_pt: 2., highlighter: false,
            samples: vec![Sample { x: 10., y: 120., p: 0.6 }, Sample { x: 955., y: 130., p: 0.6 }] });
        page.apply(&[page.change(3, Some(Arc::new(wide.clone())))]);
        items.push(wide);
        let after = worker.for_page(&page, &style);
        check(&after, &items);
        assert!(wait(&after).sheets()[0].scale < 1.);
        assert_ne!(wait(&before).0[0].y_pt, wait(&after).0[0].y_pt);
    }

    #[test]
    fn room_and_undo_replace_overview_tickets_and_keep_the_same_cuts_as_pdf() {
        use crate::page_edit::{PageEdit, Room};
        let mut planner = GuidePlanner::default();
        let mut page = Page::new(1);
        page.loaded = true;
        page.load(vec![ink(1, &[830.])]);
        let style = PageStyle::decode("lines=dotted;spacing=24");
        let first = planner.for_page(&page, &style);
        assert_eq!(wait(&first).0.len(), 1);
        let before = first.overview().unwrap().unwrap();
        let pull = Room::pull(*style.look(), 800., 824., 1.);
        let (edit, _, _) = PageEdit::Room(pull).plan(&mut page, &[], || unreachable!()).unwrap();
        let changed = planner.for_page(&page, &style);
        let ends = wait(&changed);
        let moved = changed.overview().unwrap().unwrap();
        assert!(!before.same(&moved));
        assert_eq!((before.count(), moved.count()), (1, 2));
        assert_eq!(moved.top(1), Some(ends.0[0].y_pt));
        assert_eq!(&*ends.0, changed.pdf_plan().unwrap().end_guides());
        assert_eq!(moved.read(1).unwrap().parts().1.count(), 1);
        page.apply(&[edit[0].reversed()]);
        let restored = planner.for_page(&page, &style);
        assert_eq!(&*wait(&restored).0, &*wait(&first).0);
        let undone = restored.overview().unwrap().unwrap();
        assert_eq!(undone.count(), 1);
        assert!(!undone.same(&moved) && !undone.same(&before));
    }

    #[test]
    fn one_waiting_job_is_replaced_and_close_discards_it() {
        let mailbox: Mailbox = Arc::default();
        let mut planner = GuidePlanner::default();
        planner.mailbox = Some(mailbox.clone());
        let style = PageStyle::default();
        // Hold the worker out of this mailbox deterministically; the producer must never queue
        // a second waiting snapshot or keep an older one in preference to a later exact frame.
        let a = planner.for_page(&Page::new(1), &style);
        let b = planner.for_page(&Page::new(2), &style);
        let c = planner.for_page(&Page::new(3), &style);
        {
            let slot = mailbox.0.lock().unwrap();
            let Job(input, ticket) = slot.waiting.as_ref().unwrap();
            assert_eq!(input.id, 3);
            assert!(Arc::ptr_eq(&ticket.0, &c.0));
            assert!(!Arc::ptr_eq(&ticket.0, &a.0) && !Arc::ptr_eq(&ticket.0, &b.0));
        }
        drop(planner);
        let slot = mailbox.0.lock().unwrap();
        assert!(slot.closed && slot.waiting.is_none());
    }

    #[test]
    fn full_pdf_keeps_the_last_sheet_picture_above_the_old_sample_limit() {
        let mut page = Page::new(1);
        let mut items = Vec::new();
        for id in 1..=17 {
            let y = 50. + (id - 1) as f32 * 840.;
            let samples = (0..MAX_SAMPLES_PER_STROKE).map(|i| Sample {
                x: 50. + i as f32 / 64., y, p: 0.5,
            }).collect();
            items.push(Item::ink(id, id, Stroke { samples, width_pt: 2., color: [210; 3], highlighter: false }));
        }
        let mut dib = vec![0u8; 40];
        dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
        dib.extend([1, 2, 3, 0]);
        page.pictures.insert(18, crate::image_asset::parse_dib(&dib).unwrap().into());
        items.push(Item::image(18, 18, 18, crate::model::Rect::new((25., 13480.), (200., 13520.))));
        page.load(items);
        let plan = Input::capture(&page, Arc::new(PageStyle::default())).unwrap().compute().unwrap().plan;
        assert_eq!(plan.sheets().len(), 17);
        assert_eq!(plan.sheet_images(16).len(), 1);
        let pdf = crate::export_pdf::encode_pdf(&plan).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert_eq!(text.matches("/Type /Page ").count(), 17);
        let streams = crate::export_pdf::tests::streams(&pdf);
        let draws = streams.iter().map(|s| String::from_utf8_lossy(s).matches("/I0 Do").count());
        assert_eq!(draws.sum::<usize>(), 1);
        assert!(text.ends_with("%%EOF\n"));
    }

    #[test]
    fn capped_or_unsupported_source_is_not_partially_planned() {
        let mut worker = GuidePlanner::default();
        let mut page = Page::new(1);
        let style = PageStyle::default();
        let ys = vec![10.0; MAX_SAMPLES_PER_STROKE];
        let full = (MAX_TOTAL_SAMPLES / MAX_SAMPLES_PER_STROKE) as Id;
        page.load((1..=full).map(|id| ink(id, &ys)).collect());
        assert!(Input::capture(&page, Arc::new(style.clone())).is_some());
        page.load(vec![ink(full + 1, &[10.0])]);
        assert!(Input::capture(&page, Arc::new(style.clone())).is_none());
        let ticket = worker.for_page(&page, &style);
        assert!(ticket.ready().is_none() && worker.mailbox.is_none());
        assert!(ticket.pdf_plan().unwrap_err().contains("too large"));
        assert!(ticket.pdf_document().unwrap_err().contains("too large"));
        assert!(Arc::ptr_eq(&ticket.0, &worker.for_page(&page, &style).0));
        // Len = 0 does not imply a cheap HashMap scan.
        let mut sparse = Page::new(2);
        sparse.items.reserve(MAX_INDEX_CAPACITY + 1);
        assert!(Input::capture(&sparse, Arc::new(style.clone())).is_none());
        let oversized = PageStyle::decode(&format!("unknown={}", "x".repeat(MAX_STYLE_BYTES)));
        assert!(worker.for_page(&Page::new(1), &oversized).ready().is_none());
        let mut invalid = Page::new(3);
        let mut unknown = ink(1, &[10.0]);
        unknown.body = Body::Unknown {
            kind: 99,
            asset: None,
            data: Vec::new(),
        };
        invalid.load(vec![unknown]);
        assert!(Input::capture(&invalid, Arc::new(style)).is_none());
    }

    #[test]
    fn extracting_display_guides_does_not_change_style_ink_or_export_plan() {
        let mut page = Page::new(4);
        let items = vec![ink(5, &[824.0, 856.0])];
        page.load(items.clone());
        let style = PageStyle::default();
        let stored_style = style.encode();
        let store_bytes = encode_body(&page.items[&5].body);
        let doc = ExportDocument::try_new(&[ExportPageInput {
            page_id: 4,
            style: &style,
            items: &items,
        }])
        .unwrap();
        let export = plan(&doc, ExportMode::A4).unwrap();
        let without: Vec<_> = export.sheets().cloned().collect();
        let mut worker = GuidePlanner::default();
        let ticket = worker.for_page(&page, &style);
        assert!(!wait(&ticket).0.is_empty());
        assert_eq!(wait(&ticket).0.as_ref(), export.end_guides());
        assert_eq!(page.items.len(), 1);
        assert_eq!(encode_body(&page.items[&5].body), store_bytes);
        assert_eq!(style.encode(), stored_style);
        assert_eq!(export.sheets().cloned().collect::<Vec<_>>(), without);
    }

    #[test]
    #[ignore = "manual latency measurement; work limits are tested separately"]
    fn measure_long_page_guides() {
        let mut page = Page::new(1);
        page.load(
            (0..MAX_ITEMS)
                .map(|i| {
                    // Keep the former 786,432 pt height: twice as many items, not
                    // twice as many sheets (the independent sheet limit is 1,024).
                    let y = 12.0 * i as f32 + 5.0;
                    ink((i + 1) as Id, &[y; 8])
                })
                .collect(),
        );
        let style = Arc::new(PageStyle::default());
        let mut captures = Vec::new();
        let mut plans = Vec::new();
        let mut guides = 0;
        for _ in 0..15 {
            let start = Instant::now();
            let input = black_box(Input::capture(&page, style.clone()).unwrap());
            captures.push(start.elapsed());
            let start = Instant::now();
            guides = black_box(input.compute().unwrap()).guides.0.len();
            plans.push(start.elapsed());
        }
        let mut worker = GuidePlanner::default();
        let ticket = worker.for_page(&page, &style);
        let _ = wait(&ticket);
        let start = Instant::now();
        for _ in 0..100_000 {
            let _ = black_box(worker.for_page(&page, &style));
        }
        let cache = start.elapsed() / 100_000;
        captures.sort();
        plans.sort();
        println!("{} items, {} samples, {} A4 ends: capture median {:?}, max {:?}; plan median {:?}, max {:?}; cache {:?}/hit",
            MAX_ITEMS, MAX_ITEMS * 8, guides, captures[7], captures[14], plans[7], plans[14], cache);
    }
}
