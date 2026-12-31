//! The single item-copy path for a live page and for a verified immutable snapshot.
//! Keep the exact ink bytes, image extensions and SQLite geometry. Re-encoding a
//! decoded Stroke would quantize it a second time. No upserts on this path.
use super::*;
use crate::image_asset::{PAGE_IMAGES, PAGE_PIXELS};
use crate::library::{Library, LibraryError};

pub(crate) const TOO_MUCH: &str = "Too much at once. Choose fewer pages.";
const DAMAGED: &str = "Cannot read all the writing or pictures.";
const LIMIT: usize = 192 << 20;

#[derive(Clone, Debug, PartialEq)]
struct Row {
    id: Id,
    kind: i64,
    z: i64,
    bounds: [f64; 4],
    tall: i64,
    asset: Option<Id>,
    modified: i64,
    data: Arc<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub(crate) struct Sheet {
    pub node: Node,
    items: Vec<Row>,
    pictures: Vec<(Id, Arc<Vec<u8>>)>,
}

#[derive(Default)]
pub(crate) struct Budget {
    bytes: usize,
    rows: usize,
}
impl Budget {
    fn add(&mut self, n: i64) -> Result<()> {
        self.rows += 1;
        let n = usize::try_from(n).map_err(|_| library_db_error(DAMAGED))?;
        if n > LIMIT - self.bytes || self.rows > 250_000 {
            return Err(library_db_error(TOO_MUCH));
        }
        self.bytes += n;
        Ok(())
    }
}

impl Sheet {
    pub(crate) fn read(db: &Db, node: Node, budget: &mut Budget) -> Result<Self> {
        let damaged = || library_db_error(DAMAGED);
        if !read_raw_node(db, node.id)?.is_some_and(|r| r.matches(&node))
            || node.kind != Kind::Page
            || node.deleted.is_some()
            || db
                .int("SELECT 1 FROM draft WHERE page=?", &[node.id.into()])?
                .is_some()
        {
            return Err(damaged());
        }
        let mut items = Vec::new();
        let mut pictures = Vec::new();
        let mut pixels = PAGE_PIXELS;
        let mut placements = 0;
        // Rowid order keeps ties in stacking order when allocating fresh IDs.
        let mut st=db.prepare("SELECT id,kind,z,x0,y0,x1,y1,tall,asset,modified,length(data),data,
            typeof(data)='blob' AND typeof(kind)='integer' AND typeof(z)='integer'
            AND typeof(x0)='real' AND typeof(x1)='real' AND typeof(y0)='real' AND typeof(y1)='real'
            AND typeof(tall)='integer' AND (asset IS NULL OR typeof(asset)='integer') AND typeof(modified)='integer'
            FROM item WHERE page=? ORDER BY id")?;
        st.bind(&[node.id.into()])?;
        while st.next()? {
            let size = st.int(10);
            budget.add(size)?;
            if size > 2 << 20 {
                return Err(library_db_error(TOO_MUCH));
            }
            let bounds = [st.real(3), st.real(4), st.real(5), st.real(6)];
            if st.int(12) != 1
                || st.int(0) <= 0
                || !bounds.iter().all(|v| (*v as f32).is_finite())
                || bounds[0] > bounds[2]
                || bounds[1] > bounds[3]
                || !matches!(st.int(7), 0 | 1)
            {
                return Err(damaged());
            }
            // The editor indexes read_item's f32 box, not the raw f64 columns.
            // Validate that same box, but retain the raw bounds and body for the copy.
            let [x0, y0, x1, y1] = bounds.map(|v| v as f32);
            let index = Rect { x0, y0, x1, y1 };
            let covers = |r: Rect| !r.is_empty() && [r.x0, r.y0, r.x1, r.y1].into_iter().all(f32::is_finite)
                && index.contains(&r);
            let kind = st.int(1);
            let asset = st.opt_int(8);
            let (id, z) = (st.int(0), st.int(2));
            let data = st.blob(11);
            match decode_body(kind, asset, data) {
                Body::Ink(s)
                    if asset.is_none()
                        && !s.samples.is_empty()
                        && s.width_pt <= crate::editor::MAX_WIDTH
                        && s.samples.iter().all(|q| {
                            q.x.abs() <= crate::editor::MAX_COORD
                                && q.y.abs() <= crate::editor::MAX_COORD
                        }) && covers(ink_bounds(&s)) => {}
                Body::Image {
                    asset: id, rect, ..
                } if id > 0
                    && asset == Some(id)
                    && rect.w() > 0.
                    && rect.h() > 0.
                    && rect.w().is_finite()
                    && rect.h().is_finite()
                    && [rect.x0, rect.y0, rect.x1, rect.y1].into_iter().all(|v| v.abs() <= crate::editor::MAX_COORD)
                    && covers(rect) =>
                {
                    placements += 1;
                    if placements > PAGE_IMAGES {
                        return Err(library_db_error(TOO_MUCH));
                    }
                    if !pictures.iter().any(|(i, _)| *i == id) {
                        let mut q=db.prepare("SELECT length(data),data FROM asset WHERE id=? AND mime=? AND typeof(data)='blob' AND length(data)<=64000018")?;
                        q.bind(&[id.into(), MIME.into()])?;
                        if !q.next()? {
                            return Err(damaged());
                        }
                        budget.add(q.int(0))?;
                        let bytes = q.blob(1);
                        pixels -= Picture::decode(bytes, pixels)
                            .ok_or_else(damaged)?
                            .pixels()
                            .len();
                        pictures.push((id, Arc::new(bytes.to_vec())));
                    }
                }
                // Self-contained text has no asset or item references. Keep the
                // raw bytes like ink. Never guess what a future tail references.
                body @ Body::Unknown {kind: crate::page_edit::text::KIND, asset: None, ..} => {
                    let item = Item { id, z, bounds: index, body, shape: None };
                    if !crate::page_edit::text::Document::read(&item).is_some_and(|doc| doc.self_contained()) {
                        return Err(damaged());
                    }
                }
                // Opaque future records can contain IDs. Never publish a partial page.
                _ => return Err(damaged()),
            }
            let data = Arc::new(data.to_vec());
            items.push(Row {
                id,
                kind,
                z,
                bounds,
                tall: st.int(7),
                asset,
                modified: st.int(9),
                data,
            });
        }
        Ok(Self {
            node,
            items,
            pictures,
        })
    }

    pub(crate) fn item_count(&self) -> usize {
        self.items.len()
    }
    pub(crate) fn estimate(&self) -> u64 {
        32_768
            + self
                .items
                .iter()
                .map(|r| 512 + r.data.len() as u64)
                .sum::<u64>()
            + self
                .pictures
                .iter()
                .map(|(_, b)| 8192 + b.len() as u64)
                .sum::<u64>()
    }
    pub(crate) fn allocate(
        &mut self,
        lib: &mut Library,
        node: Node,
    ) -> std::result::Result<(), LibraryError> {
        self.node = node;
        let mut assets = HashMap::new();
        for (old, _) in &mut self.pictures {
            let id = lib.asset_id();
            assets.insert(*old, id);
            *old = id;
        }
        let mut ids = HashMap::new();
        for row in &mut self.items {
            let id = lib.item_id();
            ids.insert(row.id, id);
            row.id = id;
            if let Some(old) = row.asset {
                let new = assets[&old];
                row.asset = Some(new);
                Arc::make_mut(&mut row.data)[1..9].copy_from_slice(&new.to_le_bytes());
            }
        }
        let style = &mut self.node.style;
        let groups: Vec<_> = style
            .groups()
            .iter()
            .map(|g| g.iter().filter_map(|i| ids.get(i).copied()).collect())
            .collect();
        if !style.set_groups(&groups) || style.encoded_text().len() > MAX_LIBRARY_ROW_BYTES {
            return Err(LibraryError::Budget);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct Copies {
    pub source: Option<String>,
    pub sheets: Vec<Sheet>,
}
impl Copies {
    pub(super) fn write(&self, db: &Db) -> Result<usize> {
        let mut asset = db.prepare("INSERT INTO asset(id,mime,data) VALUES(?,?,?)")?;
        let mut item=db.prepare("INSERT INTO item(id,page,kind,z,x0,y0,x1,y1,tall,asset,modified,data) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)")?;
        let mut added = 0;
        for s in &self.sheets {
            for (id, data) in &s.pictures {
                asset.run(&[(*id).into(), MIME.into(), data.as_slice().into()])?;
            }
            for row in &s.items {
                let [x, y, a, b] = row.bounds;
                item.run(&[
                    row.id.into(),
                    s.node.id.into(),
                    row.kind.into(),
                    row.z.into(),
                    x.into(),
                    y.into(),
                    a.into(),
                    b.into(),
                    row.tall.into(),
                    row.asset.into(),
                    row.modified.into(),
                    row.data.as_slice().into(),
                ])?;
            }
            added += s.items.len() + s.pictures.len();
        }
        Ok(added)
    }
    // Prove both images, including all references, after a possibly ambiguous COMMIT.
    pub(super) fn matches(&self, db: &Db, after: bool) -> Result<bool> {
        if let Some(id) = &self.source {
            if read_identity(db)? != *id {
                return Ok(false);
            }
        }
        let mut items=db.prepare("SELECT id,kind,z,x0,y0,x1,y1,tall,asset,modified,data FROM item WHERE page=? ORDER BY id")?;
        let mut asset = db.prepare("SELECT mime,data FROM asset WHERE id=?")?;
        for s in &self.sheets {
            items.bind(&[s.node.id.into()])?;
            if after {
                for r in &s.items {
                    if !items.next()?
                        || items.int(0) != r.id
                        || items.int(1) != r.kind
                        || items.int(2) != r.z
                        || [items.real(3), items.real(4), items.real(5), items.real(6)] != r.bounds
                        || items.int(7) != r.tall
                        || items.opt_int(8) != r.asset
                        || items.int(9) != r.modified
                        || items.blob(10) != r.data.as_slice()
                    {
                        return Ok(false);
                    }
                }
            }
            if items.next()? {
                return Ok(false);
            }
            for (id, data) in &s.pictures {
                asset.bind(&[(*id).into()])?;
                if asset.next()? != after
                    || after && (asset.text(0) != MIME || asset.blob(1) != data.as_slice())
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

impl Store {
    pub(crate) fn sheet(&self, node: Node) -> Result<Sheet> {
        let (reply, r) = channel();
        self.send(Request::ReadSheet(Box::new(node), reply));
        r.recv()
            .unwrap_or_else(|_| Err(library_db_error("Cannot read the page.")))
    }
}

pub(crate) fn source_node(db: &Db, id: Id) -> Result<Node> {
    let bad = || library_db_error(DAMAGED);
    let raw = read_raw_node(db, id)?.ok_or_else(bad)?;
    if raw.deleted.is_some() || id <= 0 {
        return Err(bad());
    }
    Ok(Node {
        id,
        parent: raw.parent,
        kind: Kind::from_code(raw.kind),
        name: String::from_utf8(raw.name).map_err(|_| bad())?,
        pos: raw.pos,
        level: raw.level,
        color: unhex(std::str::from_utf8(&raw.color).map_err(|_| bad())?).ok_or_else(bad)?,
        created: raw.created,
        deleted: None,
        style: PageStyle::decode(std::str::from_utf8(&raw.style).map_err(|_| bad())?),
    })
}
