//! Saves notes on a background thread, one small transaction at a time.
//!
//! Every edit is written in a transaction that is forced to disk before it counts as saved, so a
//! crash or power cut loses at most the edits still in the queue (normally a few milliseconds'
//! worth) and never damages what was saved. The cost depends on the edit, not on the page.
//!
//! The same thread reads pages, so a page is always read after the edits made to it before.

use crate::model::*;
use crate::sqlite::{exact_name, file_name, Arg, Db, Error, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

const APP_ID: i64 = 0x4E49_4E4B; // "NINK"
const VERSION: i64 = 1;
/// Items taller than this are looked up separately, so finding what is visible in a range of the page
/// only needs to look this far above it.
const TALL: f32 = 400.0;
const CHUNK: i64 = 2000;

const SCHEMA: &str = "
CREATE TABLE node(
  id INTEGER PRIMARY KEY, parent INTEGER, kind INTEGER NOT NULL, name TEXT NOT NULL, pos REAL NOT NULL,
  level INTEGER NOT NULL DEFAULT 0, color TEXT NOT NULL, created INTEGER NOT NULL, modified INTEGER NOT NULL,
  deleted INTEGER, style TEXT NOT NULL DEFAULT '');
CREATE TABLE item(
  id INTEGER PRIMARY KEY, page INTEGER NOT NULL, kind INTEGER NOT NULL, z INTEGER NOT NULL,
  x0 REAL NOT NULL, y0 REAL NOT NULL, x1 REAL NOT NULL, y1 REAL NOT NULL,
  tall INTEGER NOT NULL, asset INTEGER, modified INTEGER NOT NULL, data BLOB NOT NULL);
CREATE INDEX item_place ON item(page, tall, y0, id);
CREATE INDEX item_asset ON item(asset) WHERE asset IS NOT NULL;
CREATE TABLE asset(id INTEGER PRIMARY KEY, mime TEXT NOT NULL, data BLOB NOT NULL);
CREATE TABLE setting(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE draft(id INTEGER PRIMARY KEY, page INTEGER NOT NULL, z INTEGER NOT NULL, data BLOB NOT NULL);
";

#[derive(Clone, Debug)]
pub enum Op {
    PutItem { page: Id, item: Arc<Item> },
    DeleteItem { id: Id },
    PutNode(Box<Node>),
    DeleteNode { id: Id },
    PutSetting { key: String, value: String },
    PutAsset { id: Id, mime: String, data: Arc<Vec<u8>> },
    /// The stroke being drawn right now, saved about once a second in case it is never finished.
    Draft { page: Id, item: Arc<Item> },
    /// Remove nodes and everything in them for good.
    Purge(Vec<Id>),
}

pub fn ops_of(edit: &[Change]) -> Vec<Op> {
    edit.iter()
        .map(|c| match c {
            Change::Item { page, after: Some(i), .. } => Op::PutItem { page: *page, item: i.clone() },
            Change::Item { id, after: None, .. } => Op::DeleteItem { id: *id },
            Change::Node { after: Some(n), .. } => Op::PutNode(n.clone()),
            Change::Node { id, after: None, .. } => Op::DeleteNode { id: *id },
            Change::Setting { key, after, .. } => Op::PutSetting { key: key.clone(), value: after.clone() },
        })
        .collect()
}

enum Request {
    Save(Vec<Op>),
    Open { page: Id, ticket: u64, top: f32, bottom: f32 },
    ReadPage { page: Id, reply: Sender<Result<Vec<Item>>> },
    Asset { id: Id, reply: Option<Sender<Option<Vec<u8>>>> },
    Flush(Sender<bool>),
}

#[derive(Debug)]
pub enum Event {
    /// Part of a page being opened: first what is visible, then the rest.
    Items { ticket: u64, items: Vec<Item>, done: bool },
    Asset { id: Id, data: Option<Vec<u8>> },
    /// Edits could not be written. They are kept and retried until they can be.
    SaveFailed(String),
    /// Writing works again.
    SaveRecovered,
    ReadFailed(String),
}

/// Everything except page contents, read at startup.
pub struct Contents {
    pub nodes: Vec<Node>,
    pub settings: HashMap<String, String>,
    pub next_node: Id,
    pub next_item: Id,
    pub next_asset: Id,
    /// A stroke that was being drawn when the app last stopped was put back.
    pub recovered_stroke: bool,
}

pub struct Store {
    tx: Option<Sender<Request>>,
    pub events: Receiver<Event>,
    thread: Option<std::thread::JoinHandle<()>>,
    ticket: u64,
    pub path: PathBuf,
}

fn make_folder_of(path: &Path) -> Result<()> {
    let Some(dir) = path.parent().filter(|d| !d.is_dir()) else { return Ok(()) };
    let failed = |why: String| Error { code: -6, message: format!("could not make the folder {dir:?}: {why}") };
    // Making "missing" only to leave it again would turn a wrong path into a right one.
    if dir.ancestors().any(|a| a.ends_with("..") && !a.is_dir()) {
        return Err(failed("it goes up from a folder that is not there".into()));
    }
    std::fs::create_dir_all(dir).map_err(|e| failed(e.to_string()))
}

fn setup(db: &Db) -> Result<()> {
    // FULL makes every commit wait until the data is really on the disk.
    db.exec("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=OFF; PRAGMA cache_size=-16000; PRAGMA wal_autocheckpoint=2000;")?;
    let (app, version) = (db.int("PRAGMA application_id", &[])?.unwrap_or(0), db.int("PRAGMA user_version", &[])?.unwrap_or(0));
    let tables = db.int("SELECT count(*) FROM sqlite_master", &[])?.unwrap_or(0);
    if version == 0 && tables == 0 {
        return db.transaction(|db| db.exec(&format!("{SCHEMA} PRAGMA application_id={APP_ID}; PRAGMA user_version={VERSION};")));
    }
    if app != APP_ID {
        return Err(Error { code: -2, message: "this file is not a NightInk library".into() });
    }
    if version > VERSION {
        return Err(Error { code: -3, message: "these notes were saved by a newer version of NightInk".into() });
    }
    Ok(())
}

fn read_contents(db: &Db) -> Result<Contents> {
    let mut nodes = vec![];
    let mut st = db.prepare("SELECT id,parent,kind,name,pos,level,color,created,deleted,style FROM node")?;
    while st.next()? {
        nodes.push(Node {
            id: st.int(0),
            parent: st.opt_int(1),
            kind: match st.int(2) {
                1 => Kind::Notebook,
                2 => Kind::Section,
                _ => Kind::Page,
            },
            name: st.text(3),
            pos: st.real(4),
            level: st.int(5),
            color: unhex(&st.text(6)).unwrap_or([0x80; 3]),
            created: st.int(7),
            deleted: st.opt_int(8),
            style: PageStyle::decode(&st.text(9)),
        });
    }
    let mut settings = HashMap::new();
    let mut st = db.prepare("SELECT key,value FROM setting")?;
    while st.next()? {
        settings.insert(st.text(0), st.text(1));
    }
    let next = |table: &str| db.int(&format!("SELECT max(id) FROM {table}"), &[]).map(|v| v.unwrap_or(0) + 1);
    Ok(Contents { nodes, settings, next_node: next("node")?, next_item: next("item")?, next_asset: next("asset")?, recovered_stroke: false })
}

/// Turns the stroke that was in progress when the app died into a normal one.
fn recover_draft(db: &Db) -> Result<bool> {
    let mut found = None;
    let mut st = db.prepare("SELECT id,page,z,data FROM draft")?;
    if st.next()? {
        let (id, page, z) = (st.int(0), st.int(1), st.int(2));
        found = Some((id, page, z, decode_ink(st.blob(3))));
    }
    drop(st);
    let Some((id, page, z, stroke)) = found else { return Ok(false) };
    db.transaction(|db| {
        let exists = db.int("SELECT 1 FROM item WHERE id=?", &[id.into()])?.is_some();
        let live = db.int("SELECT 1 FROM node WHERE id=?", &[page.into()])?.is_some();
        let restore = !exists && live && stroke.is_some();
        if let (true, Some(s)) = (restore, stroke) {
            put_item(db, page, &Item::ink(id, z, s))?;
        }
        db.exec("DELETE FROM draft")?;
        Ok(restore)
    })
}

fn now() -> i64 {
    unix_ms()
}

pub fn unix_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn put_item(db: &Db, page: Id, i: &Item) -> Result<()> {
    let (kind, data) = encode_body(&i.body);
    let asset = if let Body::Image { asset, .. } = i.body { Some(asset) } else { None };
    let b = i.bounds;
    db.run(
        "INSERT OR REPLACE INTO item(id,page,kind,z,x0,y0,x1,y1,tall,asset,modified,data) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
        &[
            i.id.into(), page.into(), kind.into(), i.z.into(),
            (b.x0 as f64).into(), (b.y0 as f64).into(), (b.x1 as f64).into(), (b.y1 as f64).into(),
            ((b.h() > TALL) as i64).into(), asset.into(), now().into(), data.as_slice().into(),
        ],
    )
}

fn save_one(db: &Db, op: &Op) -> Result<()> {
    match op {
        Op::PutItem { page, item } => {
            put_item(db, *page, item)?;
            db.run("DELETE FROM draft WHERE id=?", &[item.id.into()])
        }
        Op::DeleteItem { id } => db.run("DELETE FROM item WHERE id=?", &[(*id).into()]),
        Op::PutNode(n) => db.run(
            "INSERT OR REPLACE INTO node(id,parent,kind,name,pos,level,color,created,modified,deleted,style) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            &[
                n.id.into(), n.parent.into(), (n.kind as i64).into(), n.name.as_str().into(), n.pos.into(), n.level.into(),
                hex(n.color).as_str().into(), n.created.into(), now().into(), n.deleted.into(), n.style.encode().as_str().into(),
            ],
        ),
        Op::DeleteNode { id } => db.run("DELETE FROM node WHERE id=?", &[(*id).into()]),
        Op::PutSetting { key, value } => {
            db.run("INSERT OR REPLACE INTO setting(key,value) VALUES(?,?)", &[key.as_str().into(), value.as_str().into()])
        }
        Op::PutAsset { id, mime, data } => {
            db.run("INSERT OR REPLACE INTO asset(id,mime,data) VALUES(?,?,?)", &[(*id).into(), mime.as_str().into(), data.as_slice().into()])
        }
        Op::Draft { page, item } => {
            let Some(s) = item.stroke() else { return Ok(()) };
            db.exec("DELETE FROM draft")?;
            db.run("INSERT INTO draft(id,page,z,data) VALUES(?,?,?,?)", &[item.id.into(), (*page).into(), item.z.into(), encode_ink(s).as_slice().into()])
        }
        Op::Purge(ids) => {
            for id in ids {
                db.run("DELETE FROM item WHERE page=?", &[(*id).into()])?;
                db.run("DELETE FROM node WHERE id=?", &[(*id).into()])?;
            }
            drop_unused_assets(db)
        }
    }
}

fn drop_unused_assets(db: &Db) -> Result<()> {
    db.exec("DELETE FROM asset WHERE NOT EXISTS (SELECT 1 FROM item WHERE item.asset=asset.id)")
}

fn read_items(db: &Db, filter: &str, args: &[Arg]) -> Result<Vec<Item>> {
    let mut st = db.prepare(&format!("SELECT id,z,x0,y0,x1,y1,kind,data FROM item WHERE {filter}"))?;
    st.bind(args)?;
    let mut out = vec![];
    while st.next()? {
        out.push(Item {
            id: st.int(0),
            z: st.int(1),
            bounds: Rect { x0: st.real(2) as f32, y0: st.real(3) as f32, x1: st.real(4) as f32, y1: st.real(5) as f32 },
            body: decode_body(st.int(6), st.blob(7)),
        });
    }
    Ok(out)
}

/// A page being read piece by piece: down from what is visible, then up.
struct Opening {
    page: Id,
    ticket: u64,
    step: u8,
    below: (f64, Id),
    above: (f64, Id),
}

fn open_visible(db: &Db, page: Id, top: f32, bottom: f32) -> Result<Vec<Item>> {
    let mut v = read_items(db, "page=? AND tall=1", &[page.into()])?;
    v.extend(read_items(db, "page=? AND tall=0 AND y0>=? AND y0<=?", &[page.into(), ((top - TALL) as f64).into(), (bottom as f64).into()])?);
    Ok(v)
}

fn open_more(db: &Db, o: &mut Opening) -> Result<(Vec<Item>, bool)> {
    let (cond, order, from) = if o.step == 0 { (">", "ASC", o.below) } else { ("<", "DESC", o.above) };
    let sql = format!("page=? AND tall=0 AND (y0,id) {cond} (?,?) ORDER BY y0 {order}, id {order} LIMIT {CHUNK}");
    // Read positions from the table rather than from the items: they are stored at higher precision.
    let mut st = db.prepare(&format!("SELECT y0,id FROM item WHERE {sql}"))?;
    st.bind(&[o.page.into(), from.0.into(), from.1.into()])?;
    let mut last = None;
    while st.next()? {
        last = Some((st.real(0), st.int(1)));
    }
    let items = read_items(db, &sql, &[o.page.into(), from.0.into(), from.1.into()])?;
    match last {
        Some(l) if o.step == 0 => o.below = l,
        Some(l) => o.above = l,
        None => {}
    }
    if (items.len() as i64) < CHUNK {
        o.step += 1;
    }
    Ok((items, o.step >= 2))
}

impl Store {
    /// `wake` is called from the background thread whenever there is a new event to collect.
    pub fn open(path: &Path, wake: impl Fn() + Send + 'static) -> Result<(Store, Contents)> {
        exact_name(path)?;
        make_folder_of(path)?;
        let db = Db::open(path)?;
        setup(&db)?;
        let recovered = recover_draft(&db)?;
        drop_unused_assets(&db)?;
        let mut contents = read_contents(&db)?;
        contents.recovered_stroke = recovered;
        let (tx, rx) = channel();
        let (etx, events) = channel();
        let thread = std::thread::Builder::new()
            .name("notes-saver".into())
            .spawn(move || worker(db, rx, etx, wake))
            .map_err(|e| Error { code: -4, message: e.to_string() })?;
        Ok((Store { tx: Some(tx), events, thread: Some(thread), ticket: 0, path: path.into() }, contents))
    }

    fn send(&self, r: Request) {
        if let Some(tx) = &self.tx {
            tx.send(r).expect("the saving thread stopped");
        }
    }
    pub fn save(&self, ops: Vec<Op>) {
        if !ops.is_empty() {
            self.send(Request::Save(ops));
        }
    }
    /// Starts reading a page. Items arrive as events carrying the returned ticket.
    pub fn open_page(&mut self, page: Id, top: f32, bottom: f32) -> u64 {
        self.ticket += 1;
        self.send(Request::Open { page, ticket: self.ticket, top, bottom });
        self.ticket
    }
    pub fn read_page(&self, page: Id) -> Result<Vec<Item>> {
        let (reply, r) = channel();
        self.send(Request::ReadPage { page, reply });
        r.recv().unwrap_or_else(|_| Err(Error { code: -5, message: "the saving thread stopped".into() }))
    }
    pub fn request_asset(&self, id: Id) {
        self.send(Request::Asset { id, reply: None });
    }
    pub fn read_asset(&self, id: Id) -> Option<Vec<u8>> {
        let (reply, r) = channel();
        self.send(Request::Asset { id, reply: Some(reply) });
        r.recv().ok().flatten()
    }
    /// Waits until everything so far is on disk. False if it could not be written.
    pub fn flush(&self) -> bool {
        let (tx, rx) = channel();
        self.send(Request::Flush(tx));
        rx.recv().unwrap_or(false)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn worker(db: Db, rx: Receiver<Request>, tx: Sender<Event>, wake: impl Fn()) {
    let emit = |e| {
        if tx.send(e).is_ok() {
            wake();
        }
    };
    let mut unsaved: Vec<Op> = vec![];
    let mut failing = false;
    let mut last_try = Instant::now();
    let mut opening: Option<Opening> = None;
    let mut held: Option<Request> = None;
    let write = |ops: &[Op]| db.transaction(|db| ops.iter().try_for_each(|o| save_one(db, o)));
    loop {
        let next = match held.take() {
            Some(r) => Ok(r),
            None if opening.is_some() => rx.try_recv().map_err(|e| match e {
                TryRecvError::Empty => RecvTimeoutError::Timeout,
                TryRecvError::Disconnected => RecvTimeoutError::Disconnected,
            }),
            None if !unsaved.is_empty() => rx.recv_timeout(Duration::from_millis(500)),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let closing = matches!(next, Err(RecvTimeoutError::Disconnected));
        let mut flush = None;
        let mut save_now = closing;
        match next {
            Ok(Request::Save(ops)) => {
                unsaved.extend(ops);
                // Edits already waiting go into the same transaction.
                while unsaved.len() < 5000 {
                    match rx.try_recv() {
                        Ok(Request::Save(ops)) => unsaved.extend(ops),
                        Ok(other) => {
                            held = Some(other);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                save_now = !failing;
            }
            Ok(Request::Open { page, ticket, top, bottom }) => match open_visible(&db, page, top, bottom) {
                Ok(items) => {
                    emit(Event::Items { ticket, items, done: false });
                    opening = Some(Opening { page, ticket, step: 0, below: (bottom as f64, i64::MAX), above: ((top - TALL) as f64, i64::MIN) });
                }
                Err(e) => emit(Event::ReadFailed(e.to_string())),
            },
            Ok(Request::ReadPage { page, reply }) => {
                let _ = reply.send(read_items(&db, "page=? ORDER BY z,id", &[page.into()]));
            }
            Ok(Request::Asset { id, reply }) => {
                let data = (|| {
                    let mut st = db.prepare("SELECT data FROM asset WHERE id=?")?;
                    st.bind(&[id.into()])?;
                    Ok::<_, Error>(if st.next()? { Some(st.blob(0).to_vec()) } else { None })
                })().ok().flatten();
                match reply {
                    Some(r) => drop(r.send(data)),
                    None => emit(Event::Asset { id, data }),
                }
            }
            Ok(Request::Flush(r)) => {
                flush = Some(r);
                save_now = true;
            }
            Err(_) => {}
        }
        if !unsaved.is_empty() && (save_now || last_try.elapsed() > Duration::from_millis(500)) {
            last_try = Instant::now();
            match write(&unsaved) {
                Ok(()) => {
                    unsaved.clear();
                    if std::mem::take(&mut failing) {
                        emit(Event::SaveRecovered);
                    }
                }
                // One edit the database will never accept must not block the ones behind it.
                Err(e) if e.code & 0xff == 19 => {
                    let bad = unsaved.drain(..).filter(|o| write(std::slice::from_ref(o)).is_err()).count();
                    emit(Event::SaveFailed(format!("{bad} edits were refused: {e}")));
                }
                Err(e) => {
                    if !std::mem::replace(&mut failing, true) {
                        emit(Event::SaveFailed(e.to_string()));
                    }
                }
            }
        }
        if let Some(r) = flush {
            let _ = r.send(unsaved.is_empty());
        }
        if closing {
            return;
        }
        if held.is_none() {
            if let Some(o) = &mut opening {
                match open_more(&db, o) {
                    Ok((items, done)) => {
                        emit(Event::Items { ticket: o.ticket, items, done });
                        if done {
                            opening = None;
                        }
                    }
                    Err(e) => {
                        opening = None;
                        emit(Event::ReadFailed(e.to_string()));
                    }
                }
            }
        }
    }
}

/// Whether `daily_backup` could have made this file, by its name: exactly "notes-", 14 digits and ".db".
/// Old backups get deleted, so anything else in the folder must not be mistaken for one.
fn is_backup(p: &Path) -> bool {
    let stamp = p.file_name().and_then(|n| n.to_str()?.strip_prefix("notes-")?.strip_suffix(".db"));
    stamp.is_some_and(|s| s.len() == 14 && s.bytes().all(|b| b.is_ascii_digit()))
}

/// Copies the whole library to `backups`, at most once a day, keeping the newest seven. SQLite reads
/// every page while copying, so this also notices a damaged file while good copies still exist.
pub fn daily_backup(library: &Path) -> std::result::Result<Option<PathBuf>, String> {
    file_name(library).map_err(|e| e.to_string())?;
    let dir = library.with_file_name("backups");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut old: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        // The type of the entry itself: a link is not followed.
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| is_backup(p))
        .collect();
    old.sort();
    let age = |p: &PathBuf| p.metadata().ok()?.modified().ok()?.elapsed().ok();
    if old.last().and_then(age).is_some_and(|a| a < Duration::from_secs(20 * 3600)) {
        return Ok(None);
    }
    let target = dir.join(format!("notes-{:014}.db", unix_ms()));
    let part = target.with_extension("part");
    let copy = || -> Result<()> {
        Db::open(library)?.copy_to(&part)
    };
    if let Err(e) = copy() {
        let _ = std::fs::remove_file(&part);
        return Err(e.to_string());
    }
    std::fs::rename(&part, &target).map_err(|e| e.to_string())?;
    old.push(target.clone());
    while old.len() > 7 {
        let _ = std::fs::remove_file(old.remove(0));
    }
    Ok(Some(target))
}
