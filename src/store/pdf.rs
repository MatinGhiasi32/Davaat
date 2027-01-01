//! A live WAL reader, not another editor. Pin the saved state in owner-command order,
//! then do all enumeration and decoding on the PDF worker, one page at a time.
use super::{read_item, read_picture, stacking_order};
use crate::export_layout::{
    plan, DocumentBuilder, ExportError, ExportMode, ExportPlan, Limit, MAX_ITEMS,
    MAX_LOGICAL_PAGES, MAX_SAMPLES_PER_STROKE, MAX_STYLE_PER_PAGE, MAX_TOTAL_SAMPLES,
};
use crate::image_asset::{PAGE_IMAGES, PAGE_PIXELS};
use crate::library::LibraryKind;
use crate::model::{Body, Id, Item, Kind, PageHeading, PageMinute, PageStyle};
use crate::sqlite::{Db, Result as SqlResult};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// A menu row is more specific than a toolbar collection. In particular a
/// page ID is never an instruction to export its parent or the open frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PdfTarget {
    Collection(Id),
    Row { id: Id, kind: LibraryKind, parent: Id, revision: u64 },
}

pub(crate) struct Snapshot {
    db: Db,
    root: Id,
    kind: Kind,
    title: String,
}

impl Snapshot {
    pub(crate) fn open(path: &Path, target: PdfTarget) -> Result<Self, &'static str> {
        let root = match target { PdfTarget::Collection(id) | PdfTarget::Row { id, .. } => id };
        let failed = |_| "Could not read the library for PDF";
        let db = Db::open_reader(path).map_err(failed)?;
        // BEGIN alone does not establish a snapshot. The indexed lookup below does.
        db.exec("PRAGMA busy_timeout=0; BEGIN").map_err(failed)?;
        let mut row = db.prepare(
            "SELECT kind,substr(name,1,56),parent FROM node n WHERE id=? AND deleted IS NULL AND
             ((kind=? AND parent IS NULL) OR (kind=? AND EXISTS
                (SELECT 1 FROM node b WHERE b.id=n.parent AND b.kind=? AND b.deleted IS NULL AND b.parent IS NULL))
              OR (kind=? AND EXISTS
                (SELECT 1 FROM node s JOIN node b ON b.id=s.parent
                 WHERE s.id=n.parent AND s.kind=? AND s.deleted IS NULL
                   AND b.kind=? AND b.deleted IS NULL AND b.parent IS NULL)))",
        ).map_err(failed)?;
        row.bind(&[root.into(), Kind::Notebook.code().into(), Kind::Section.code().into(),
                   Kind::Notebook.code().into(), Kind::Page.code().into(), Kind::Section.code().into(),
                   Kind::Notebook.code().into()]).map_err(failed)?;
        if !row.next().map_err(failed)? {
            return Err("Select the item again");
        }
        let kind = Kind::from_code(row.int(0));
        let valid = match target {
            PdfTarget::Collection(_) => matches!(kind, Kind::Notebook | Kind::Section),
            PdfTarget::Row { kind: expected, parent, .. } => row.opt_int(2) == Some(parent)
                && matches!((expected, kind), (LibraryKind::Section, Kind::Section) | (LibraryKind::Page, Kind::Page)),
        };
        if !valid { return Err("Select the item again"); }
        let title = row.text(1);
        drop(row);
        Ok(Self { db, root, kind, title })
    }

    fn page_ids(&self) -> SqlResult<Vec<Id>> {
        if self.kind == Kind::Page { return Ok(vec![self.root]); }
        // Library::bounded_snapshot orders siblings by (pos,id); indented pages are
        // siblings in this exact order, not another parent-child relationship.
        let mut rows = self.db.prepare(
            "SELECT p.id FROM node s JOIN node p ON p.parent=s.id
             WHERE s.kind=? AND s.deleted IS NULL AND p.kind=? AND p.deleted IS NULL
               AND ((s.parent=?) OR (s.id=?))
             ORDER BY s.pos,s.id,p.pos,p.id LIMIT ?",
        )?;
        rows.bind(&[
            Kind::Section.code().into(), Kind::Page.code().into(),
            (self.kind == Kind::Notebook).then_some(self.root).into(),
            (self.kind == Kind::Section).then_some(self.root).into(),
            ((MAX_LOGICAL_PAGES + 1) as i64).into(),
        ])?;
        let mut ids = Vec::new();
        while rows.next()? {
            ids.push(rows.int(0));
        }
        Ok(ids)
    }

    fn read_page(&self, id: Id, export: bool) -> Result<(PageStyle, Vec<Item>, Option<PageHeading>, Option<f32>), ExportError> {
        let invalid = ExportError::InvalidPage { page_id: id };
        let mut style = self.db.prepare(
            "SELECT style,substr(CAST(name AS BLOB),1,?),created FROM node WHERE id=? AND length(CAST(style AS BLOB))<=?",
        ).map_err(|_| invalid)?;
        let limit = crate::library::MAX_LIBRARY_NAME_BYTES;
        style.bind(&[((limit + 4) as i64).into(), id.into(), (MAX_STYLE_PER_PAGE as i64).into()]).map_err(|_| invalid)?;
        // The id is known to exist in this same transaction.
        if !style.next().map_err(|_| invalid)? { return Err(ExportError::Limit(Limit::StyleBytes)); }
        let paper = PageStyle::decode(&style.text(0));
        let mut heading = if export {
            // Prefix only, including enough bytes to finish the last scalar.
            let created_ms = style.int(2);
            let raw = String::from_utf8_lossy(style.blob(1));
            let name = &raw[..raw.floor_char_boundary(limit.min(raw.len()))];
            let (created, created_utc) = PageMinute::local_or_utc(created_ms, PageMinute::local(&self.db, created_ms));
            Some(PageHeading { title_look: paper.title_look(), name: name.into(), clipped: name.len() != raw.len(), created_ms,
                created, created_utc, date: paper.page_date(), top_pt: None, export })
        } else { None };
        drop(style);

        // Bound raw data as well as decoded samples, including opaque trailing bytes.
        // A v1 image reference is 25 bytes; ink uses a <=19-byte header and three
        // <=10-byte varints per sample. The planner itself sorts by stacking order.
        let max_body = 19 + 30 * MAX_SAMPLES_PER_STROKE;
        let mut remaining = 25 * MAX_ITEMS + 30 * MAX_TOTAL_SAMPLES;
        let mut rows = self.db.prepare(
            "SELECT id,z,x0,y0,x1,y1,kind,CASE WHEN length(CAST(data AS BLOB))<=? THEN data END,asset
             FROM item WHERE page=?",
        ).map_err(|_| invalid)?;
        rows.bind(&[(max_body as i64).into(), id.into()]).map_err(|_| invalid)?;
        let mut items = Vec::new();
        let mut samples = 0;
        let mut images = 0;
        while rows.next().map_err(|_| invalid)? {
            if items.len() == MAX_ITEMS { return Err(ExportError::Limit(Limit::Items)); }
            remaining = remaining.checked_sub(rows.blob(7).len()).ok_or(invalid)?;
            let item = read_item(&mut rows);
            if let Some(stroke) = item.stroke() {
                if stroke.samples.len() > MAX_SAMPLES_PER_STROKE {
                    return Err(ExportError::Limit(Limit::SamplesPerStroke));
                }
                samples += stroke.samples.len();
                if samples > MAX_TOTAL_SAMPLES { return Err(ExportError::Limit(Limit::TotalSamples)); }
            } else if crate::page_edit::text::Document::read(&item).is_some() {
                // No asset: the planner rasterizes this pinned item on the CPU.
            } else if let Body::Image { asset, .. } = item.body {
                images += 1;
                if images > PAGE_IMAGES || rows.opt_int(8) != Some(asset) { return Err(invalid); }
            } else {
                return Err(invalid);
            }
            items.push(item);
        }
        // No heading glyphs or timestamps are needed when the option is off.
        // Reconstruct just the pin from the same snapshot if there is negative writing.
        let top_pt = if items.iter().any(|i| i.bounds.y0 < 0.) {
            crate::export_layout::pin_heading_top(paper.look().start, items.iter())
        } else { None };
        if let Some(h) = &mut heading { h.top_pt = top_pt; }
        Ok((paper, stacking_order(items), heading, top_pt))
    }

    pub(crate) fn plan(self, mode: ExportMode) -> Result<(String, CollectionPlan), String> {
        let ids = self.page_ids().map_err(|_| "Could not list pages for PDF")?;
        if ids.is_empty() {
            return Err(if self.kind == Kind::Section { "This section has no pages" }
                       else { "This notebook has no pages" }.into());
        }
        if ids.len() > MAX_LOGICAL_PAGES {
            return Err(message(self.kind, ExportError::Limit(Limit::LogicalPages)));
        }
        // The root lookup has already pinned this WAL snapshot. Do not mix
        // current UI preferences with the pages from this transaction.
        let export = self.db.int("SELECT typeof(value)='text' AND value='1' FROM setting WHERE key=?",
            &[crate::library::EXPORT_TITLE_DATE.into()]).map_err(|_| "Could not read the library for PDF")? == Some(1);
        // A text-budget retry rereads the same pinned transaction one page at a
        // time. No retained copy of the collection or partial plan is needed.
        let doc = DocumentBuilder::build(|mut doc| {
            for (index, &id) in ids.iter().enumerate() {
                let describe = |error| match error {
                    ExportError::Limit(_) | ExportError::Allocation => message(self.kind, error),
                    _ => format!("Page {} could not be read or drawn", index + 1),
                };
                let (style, items, heading, top_pt) = self.read_page(id, export).map_err(describe)?;
                doc = doc.push_page(id, &style, &items, None)
                    .and_then(|b| b.with_heading(heading, false))
                    .and_then(|b| b.with_paper_heading(top_pt)).map_err(describe)?;
            }
            doc.finish().map_err(ExportError::pdf_message)
        })?;
        let layout = plan(&doc, mode).map_err(|error| message(self.kind, error))?;
        // Only collections with pictures need this same snapshot through encoding.
        let pictures = (0..layout.sheets().len()).any(|i| layout.sheet_images(i).len() != 0);
        let db = pictures.then_some(self.db);
        Ok((self.title, CollectionPlan { layout, db, kind: self.kind }))
    }
}

fn message(kind: Kind, error: ExportError) -> String {
    let text = error.pdf_message();
    if kind == Kind::Page { return text; }
    match error {
        ExportError::Limit(Limit::LogicalPages | Limit::TotalSamples | Limit::Items | Limit::Sheets
            | Limit::StyleBytes | Limit::BreakHints | Limit::KeepMembers | Limit::PdfObjects | Limit::PdfBytes)
        | ExportError::Allocation => {
            let unit = if kind == Kind::Notebook { "sections" } else { "pages" };
            format!("{text}; export {unit} separately")
        }
        _ => text,
    }
}

/// Private read transaction; never shared with an open-page plan or the event thread.
pub struct CollectionPlan {
    layout: ExportPlan,
    db: Option<Db>,
    kind: Kind,
}

impl CollectionPlan {
    pub fn title_left_out(&self) -> bool { self.layout.title_left_out() }
    pub fn pages(&self) -> &[crate::export_layout::LogicalPage] { self.layout.pages() }
    pub fn sheets(&self) -> impl ExactSizeIterator<Item = &crate::export_layout::SheetLayout> {
        self.layout.sheets()
    }

    pub fn encode_pdf(self) -> Result<Vec<u8>, String> {
        let mut page = None;
        let mut pictures = HashMap::new();
        let mut remaining = PAGE_PIXELS;
        crate::export_pdf::encode_with_pictures(&self.layout, |id, asset| {
            // Sheets are emitted in logical page order. Copies can reuse pixels on
            // this page, but never keep the preceding page alive while decoding.
            if page != Some(id) {
                pictures.clear();
                remaining = PAGE_PIXELS;
                page = Some(id);
            }
            if let Some(picture) = pictures.get(&asset) { return Some(Arc::clone(picture)); }
            let picture = read_picture(self.db.as_ref()?, asset, remaining)?;
            remaining -= picture.pixels().len();
            pictures.insert(asset, picture.clone());
            Some(picture)
        }).map_err(|error| {
            if let ExportError::InvalidPage { page_id } = error {
                if let Some(index) = self.pages().iter().position(|p| p.page_id == page_id) {
                    return format!("Page {} could not be read or drawn", index + 1);
                }
            }
            message(self.kind, error)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ink::{Sample, Stroke};

    #[test]
    fn heading398_collection_without_title_reconstructs_fresh_screen_pin() {
        let db = Db::open_memory().unwrap();
        db.exec(super::super::SCHEMA).unwrap();
        let raw = "canvas=infinite;lines=checklist;rule_offset=13";
        db.run("INSERT INTO node VALUES(3,2,3,'Notes',0,0,'',0,0,NULL,?)", &[raw.into()]).unwrap();
        let items: Vec<_> = [(100., -36.), (650., -150.)].into_iter().enumerate().map(|(i, (x, y))| {
            let id = (i + 1) as Id;
            let item = Item::ink(id, id, Stroke { samples: vec![Sample { x, y, p: 0.5 }],
                width_pt: 2., color: [20, 40, 50], highlighter: false });
            let b = item.bounds;
            let data = crate::model::encode_ink(item.stroke().unwrap());
            db.run("INSERT INTO item VALUES(?,3,1,?,?,?,?,?,0,NULL,0,?)", &[id.into(), id.into(),
                f64::from(b.x0).into(), f64::from(b.y0).into(), f64::from(b.x1).into(), f64::from(b.y1).into(), data.as_slice().into()]).unwrap();
            item
        }).collect();
        let mut opened = crate::page::Page::new(3);
        opened.load(items.clone());
        let style = PageStyle::decode(raw);
        let mut head = PageHeading { title_look: Default::default(), name: "Notes".into(), clipped: false, created_ms: 0,
            created: None, created_utc: false, date: None, top_pt: None, export: false };
        head.pin(style.look().start, &opened);
        assert!(head.top_pt.is_some_and(|t| t < -75.));
        let direct = DocumentBuilder::default().push_page(3, &style, &items, None).unwrap()
            .with_heading(Some(head.clone()), true).unwrap().finish().unwrap();
        let (_, collection) = Snapshot { db, root: 3, kind: Kind::Page, title: "Notes".into() }
            .plan(ExportMode::Continuous).unwrap();
        assert_eq!(collection.layout.sheet_paper_heading_top(0), head.top_pt);
        assert!(collection.layout.sheet_heading(0).is_none());
        let expected = crate::export_pdf::encode_pdf(&plan(&direct, ExportMode::Continuous).unwrap()).unwrap();
        assert_eq!(collection.encode_pdf().unwrap(), expected);
    }
}
