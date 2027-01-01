//! Saves notes on a background thread, one small transaction at a time.
//!
//! Every edit is written in a transaction that is forced to disk before it counts as saved, so a
//! crash or power cut loses at most the edits still in the queue (normally a few milliseconds'
//! worth) and never damages what was saved. The cost depends on the edit, not on the page.
//!
//! The same thread reads pages, so a page is always read after the edits made to it before.

pub(crate) mod pdf;
pub(crate) mod copy;
#[cfg(test)]
mod room_test;

use crate::backup;
use crate::image_asset::{Picture, MIME};
use crate::library::{LibraryPlan, PageOrder, SiblingGrowth, MAX_LIBRARY_ROW_BYTES, MAX_ORDERED_SIBLINGS};
use crate::lock::{how_to_rescue, preserve_set, try_lock, Lock};
use crate::model::*;
use crate::sqlite::{exact_name, file_name, Arg, Db, Error, Result};
use crate::wal;
use std::collections::HashMap;
use std::mem::{size_of, size_of_val};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

const APP_ID: i64 = 0x4E49_4E4B; // "NINK"
/// The format of a library, in its `user_version`. A program refuses a library with a higher one.
///
/// A newer program may add these without a new version, because this one keeps them as they are when it saves again:
/// - keys and values in a page style, which is in `node.style` and in the setting `page_style`;
/// - item kinds, item data that starts with another byte, and more data after an image of version 1;
/// - node kinds, settings with other names, and tables.
///
/// The number of an item, node or asset may also be named in a page style, like the items in `keep`, and in edits that
/// are not saved yet. So nothing new ever gets a number that was given out before: all come from `next_id`. This holds
/// for one kind of thing in one library. A backup that is opened, or a copy of the file, goes on with the same numbers.
///
/// Anything else needs a new version, with a step in `STEPS`. A new column would be emptied by INSERT OR REPLACE.
/// Above all, `item.asset` must be the only way in which anything uses an asset: on closing, every other asset is
/// deleted. So a PDF page or a picture in a page style needs a new version too.
pub(crate) const VERSION: i64 = 3;
/// What turns each version into the next one, starting with version 1.
pub(crate) const STEPS: [&str; VERSION as usize - 1] = [
    // 1 to 2: the tables are the same. But programs of version 1 throw away what they cannot read in a page style, so
    // they must not open a library in which something may be stored there that they do not know.
    ADDED,
    // 2 to 3: programs of version 2 give the numbers of deleted items to new ones, which would then be in the groups
    // of the old ones.
    NUMBERS,
];
/// `Error::code` when somebody has the library open already.
pub const ALREADY_OPEN: i32 = -10;
/// The library is from a newer version.
const NEWER: i32 = -3;
/// Not a stroke, so not something a draft can hold.
const NOT_A_STROKE: i32 = -11;
/// Items taller than this are looked up separately, so finding what is visible in a range of the page
/// only needs to look this far above it.
const TALL: f32 = 400.0;
const CHUNK: i64 = 2000;

const READ_DRAFTS: &str = "SELECT id,page,z,data FROM draft";
const READ_ITEMS: &str = "SELECT id,z,x0,y0,x1,y1,kind,data,asset FROM item";
const READ_ASSET: &str = "SELECT data FROM asset WHERE id=?";

const SHAPES: &str = "CREATE TABLE IF NOT EXISTS shape_part(stroke INTEGER PRIMARY KEY, form BLOB NOT NULL, ink BLOB NOT NULL)";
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

/// Added to version 1 later, so they may be missing there. Programs that do not know these tables ignore them. The same
/// goes for the table `file_name`, which daily_backup adds.
/// `origin` is empty in a library. In a backup it is the file name of the library it was made from.
const ADDED: &str = "
CREATE TABLE IF NOT EXISTS identity(id TEXT NOT NULL, origin BLOB);
INSERT INTO identity(id) SELECT lower(hex(randomblob(16))) WHERE NOT EXISTS (SELECT 1 FROM identity);
CREATE TABLE IF NOT EXISTS kept_draft(
  id INTEGER NOT NULL, page INTEGER NOT NULL, z INTEGER NOT NULL, data BLOB NOT NULL, why TEXT NOT NULL, kept INTEGER NOT NULL);
";

/// The counter. Each opening leaves one row: the first number that was never given out.
const NUMBERS: &str = "CREATE TABLE IF NOT EXISTS next_id(id INTEGER NOT NULL)";
/// Each opening takes this many numbers at once, so none has to be saved when it is used.
const NUMBERS_PER_OPENING: i64 = 1 << 32;
/// All numbers are below this, which is enough for a billion openings. Only damage can make a larger one, and none is
/// ever given out next to it.
const LAST_NUMBER: i64 = 1 << 62;

#[derive(Clone, Debug)]
pub enum Op {
    PutItem { page: Id, item: Arc<Item> },
    DeleteItem { id: Id },
    PutNode(Box<Node>),
    DeleteNode { id: Id },
    PutSetting { key: String, value: String },
    PutAsset { id: Id, mime: String, data: Arc<Vec<u8>> },
    /// The stroke being drawn right now, saved about once a second in case it is never finished. Anything but a
    /// stroke is refused.
    Draft { page: Id, item: Arc<Item> },
    /// Remove nodes and everything in them for good. Their images stay until the library is closed.
    Purge(Vec<Id>),
}

pub fn ops_of(edit: &[Change]) -> Vec<Op> {
    edit.iter().map(|c| op_of(c, false)).collect()
}

/// Price the inverse operation without moving either stack.
pub(crate) fn undo_ops_of(edit: &[Change]) -> Vec<Op> {
    edit.iter().rev().map(|c| op_of(c, true)).collect()
}

fn op_of(change: &Change, undo: bool) -> Op {
    match change {
        Change::Item { page, id, before, after } => match if undo { before } else { after } {
            Some(item) => Op::PutItem { page: *page, item: item.clone() },
            None => Op::DeleteItem { id: *id },
        },
        Change::Node { id, before, after } => match if undo { before } else { after } {
            Some(node) => Op::PutNode(node.clone()),
            None => Op::DeleteNode { id: *id },
        },
        Change::Setting { key, before, after } => Op::PutSetting { key: key.clone(), value: if undo { before } else { after }.clone() },
    }
}

enum Request {
    Save(Vec<Op>),
    ImageEdit { ops: Vec<Op>, reply: Sender<Result<bool>> },
    #[cfg(test)]
    NextImageFault(ImageFault),
    Picture { id: Id, remaining: usize, reply: Sender<Option<Arc<Picture>>> },
    AtomicInk { ops: Vec<Op>, required: Vec<Op>, reply: Sender<Result<bool>> },
    Open { page: Id, ticket: u64, top: f32, bottom: f32 },
    ReadPage { page: Id, reply: Sender<Result<Vec<Item>>> },
    ReadSheet(Box<Node>, Sender<Result<copy::Sheet>>),
    ReadContents(Sender<Result<Contents>>),
    ApplyLibrary { plan: Arc<LibraryPlan>, reply: Sender<LibraryWriteResult> },
    VerifyLibrary { proof: Arc<LibraryProof>, reply: Sender<LibraryWriteResult> },
    #[cfg(test)]
    ApplyLibraryWithUnreadableCommit { plan: Arc<LibraryPlan>, reply: Sender<LibraryWriteResult> },
    ConfirmInk { intents: Vec<Op>, reply: Sender<Result<Vec<Option<&'static str>>>> },
    Asset { id: Id, reply: Option<Sender<Option<Vec<u8>>>> },
    Flush(Sender<(bool, bool)>), // drained, no outstanding refusals
    TakeRefused(Sender<Vec<IndexedRefusal>>),
}

#[derive(Debug)]
pub enum Event {
    /// Part of a page being opened: first what is visible, then the rest.
    Items { ticket: u64, items: Vec<Item>, done: bool },
    Asset { id: Id, data: Option<Vec<u8>> },
    /// Edits could not be written. They are kept and retried until they can be.
    SaveFailed(String),
    /// So many edits can never be written, and why the last of them cannot. `Store::take_refused` returns them.
    Refused(usize, String),
    /// Writing works again.
    SaveRecovered,
    ReadFailed(String),
}

/// An edit that the database will never accept as it is. If it puts an image somewhere, the image's data is kept until
/// a later session is closed with everything saved, so it can still be repaired in the next one.
#[derive(Clone, Debug)]
pub struct Refused {
    pub op: Op,
    pub why: String,
}

// Only the editor needs stream positions: repeated writes to one item can be byte-identical
// but have different outcomes. Public Store callers still receive the same Ops and Refused values.
pub(crate) struct IndexedRefusal {
    pub index: u64,
    pub refusal: Refused,
}

pub(crate) struct StoppedWrites {
    pub waiting_start: u64,
    pub waiting: Vec<Op>,
    pub refused: Vec<IndexedRefusal>,
    pub why: String,
}

/// The edits that were not on disk when a library was closed.
#[derive(Clone, Debug, Default)]
pub struct Unsaved {
    /// In order. These could still be saved: open the library again and save them before anything else. Closing with
    /// everything saved removes images that only these edits use. The new `Contents` does not have them yet, so read the
    /// library again afterwards. Only the very library that they come from may get them, not a backup or a copy of it:
    /// there the same numbers may mean something else by now.
    pub waiting: Vec<Op>,
    pub refused: Vec<Refused>,
    pub why: String,
}

/// Everything except page contents, read at startup.
pub struct Contents {
    pub nodes: Vec<Node>,
    pub settings: HashMap<String, String>,
    /// Items, nodes and assets made from now on get numbers from here on.
    pub next_id: Id,
    /// A stroke that was being drawn when the app last stopped was put back.
    pub recovered_stroke: bool,
    /// Such a stroke was found but could not be put back, for this reason. It is kept in the table `kept_draft`.
    pub kept_draft: Option<String>,
    /// There was no library here before. Worth a warning if there should have been.
    pub created: bool,
    /// The library had an older format and was upgraded. This is a complete copy from before that, which older
    /// programs can open. Nothing ever deletes it.
    pub old_copy: Option<PathBuf>,
    /// Only on recovery from an interrupted checkpoint. The original main file
    /// is kept here with its `-wal` alongside. Ask the user to check recent edits.
    pub checkpoint_copy: Option<PathBuf>,
}

pub struct Store {
    pub(crate) desktop_backup: Option<backup::DesktopBackup>,
    tx: Option<Sender<Request>>,
    pub events: Receiver<Event>,
    thread: Option<std::thread::JoinHandle<StoppedWrites>>,
    /// See `Store::waiting`.
    waiting: Arc<[AtomicUsize; 2]>,
    ticket: u64,
    /// The file itself and not a link to it, so that a backup is of this library whatever happens to the link. On
    /// Windows it is the path that was given to `open`, for the reason given there.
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

/// The file that `path` leads to, whether or not it exists yet.
pub(crate) fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    match std::fs::canonicalize(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
            Ok(std::fs::canonicalize(dir)?.join(path.file_name().ok_or(e)?))
        }
        r => r,
    }
}

/// An error if NightInk or SQLite gives such a name to files of its own. As a library, the file would block another
/// library, or SQLite would take it for a part of one and overwrite or delete it. Upper and lower case count as the
/// same, as they do on Windows. `file` is the real path.
pub(crate) fn check_name(file: &Path) -> Result<()> {
    let mut name = file.file_name().unwrap_or_default().as_encoded_bytes().to_ascii_lowercase();
    // Windows leaves these out at the end of a name.
    while cfg!(windows) && matches!(name.last(), Some(b'.' | b' ')) {
        name.pop();
    }
    let part = ["-wal", "-shm", "-journal"].into_iter().find(|end| name.ends_with(end.as_bytes()));
    if part.is_none() && name != backup::LOCK_FILE.as_bytes() && !name.ends_with(b"-editor") {
        return Ok(());
    }
    // Without its "-wal" a library loses its newest notes, so this must not send anybody the wrong way. SQLite can tell a
    // library from the "-wal" or "-journal" of another one. It must not even look at a "-shm", because that would drop
    // the locks of the library that uses it, or at a file that could be one under a second name.
    let library = || part != Some("-shm") && wal::plain(file).is_ok_and(|m| m.is_some()) && matches!(inspect(file), Ok(true) | Err(Error { code: NEWER, .. }));
    let advice = match part {
        _ if std::fs::symlink_metadata(file).map_or_else(|e| e.kind() == std::io::ErrorKind::NotFound, |m| m.is_file() && m.len() == 0) => "Choose another name".into(),
        Some(end) if !library() => {
            let name = file.file_name().unwrap_or_default().as_encoded_bytes();
            let base = &name[..name.len() - end.len()];
            // SAFETY: this is a slice of this platform's OsStr bytes on an ASCII suffix boundary.
            let base = file.with_file_name(unsafe { std::ffi::OsStr::from_encoded_bytes_unchecked(base) });
            let primary = if name.len() == end.len() { String::new() } else { preserve_set(&base) };
            format!("It is not certain what this file is: a library or a part of other notes. Preserve both possible \
                sets together without overwriting anything. {primary} {}", preserve_set(file))
        }
        _ => how_to_rescue(file),
    };
    Err(Error { code: -7, message: format!("{file:?} cannot be opened as a library, because Davaat or its database uses such names for other files. {advice}") })
}

/// For as long as this lasts, `file` can have no other editor. Two would give out the same ids and overwrite each
/// other's notes. `file` is the real path, so that it does not matter through which links somebody came. This is for
/// disks of this computer. It does not promise anything for a network folder, or for one that is synced with other
/// computers.
fn lock_editor(file: &Path, lock: &Path) -> Result<Lock> {
    let failed = |message| Error { code: -7, message };
    let busy = || Error { code: ALREADY_OPEN, message: format!("{file:?} is already open in Davaat") };
    try_lock(lock).map_err(failed)?.ok_or_else(busy)
}

fn check_owner(app: i64, version: i64) -> Result<()> {
    if app != APP_ID {
        return Err(Error { code: -2, message: "this file is not a Davaat library".into() });
    }
    if version < 1 {
        // Every program has always written both numbers in one transaction, so nothing is known about such a file.
        return Err(Error { code: -2, message: "this file says that it is a Davaat library, but not in which version of the format".into() });
    }
    if version > VERSION {
        return Err(Error { code: NEWER, message: "these notes were saved by a newer version of Davaat".into() });
    }
    Ok(())
}

enum Inspected { Empty, Library, Interrupted(u64, PathBuf) }

enum Inspection<'a> {
    Unchanged,
    BeforeLock,
    Locked { used: &'a Path, _editor: &'a Lock },
}

// A checkpoint can have written page one (including the new page count) but not the
// new last page. Immutable SQLite then sees a truncated database, without its WAL.
// This is not a general retry for corrupt files. Require the exact committed page
// in BOTH places to exclude a different owner or version. Two libraries can still
// have identical first pages, so keep both inputs before the first writable open.
fn interrupted_checkpoint(path: &Path, len: u64, wal: &Path, journal: &Path, phase: Inspection<'_>, error: Error) -> Result<Inspected> {
    let Some(page) = wal::checkpoint_page(wal).map_err(|_| error.clone())? else { return Err(error) };
    let size = page.len() as u64;
    let stored = u16::from_be_bytes([page[16], page[17]]);
    let word = |at: usize| u32::from_be_bytes(page[at..at + 4].try_into().unwrap());
    if !page.starts_with(wal::MAGIC) || page[18..20] != [2, 2] || word(24) != word(92)
        || size != (if stored == 1 { 65536 } else { stored as u64 })
        || len % size != 0 || len >= size * u64::from(word(28))
        || !matches!(wal::plain(journal), Ok(None)) || !crate::sqlite::starts_with(path, &page)?
    {
        return Err(error);
    }
    let expected = (word(68) as i32 as i64, word(60) as i32 as i64);
    check_owner(expected.0, expected.1)?;
    // Before creating an editor lock we can only identify a candidate. Repeat every
    // check under the lock before allowing even a rebuild of the shared memory index.
    let used = match phase {
        Inspection::BeforeLock => return Ok(Inspected::Library),
        Inspection::Locked { used, .. } => used,
        Inspection::Unchanged => return Err(error),
    };
    let db = Db::checkpoint_reader(used)?;
    if owner(&db)? != expected || db.int("PRAGMA page_count", &[])? != Some(i64::from(word(28))) {
        return Err(error);
    }
    let mut st = db.prepare("PRAGMA integrity_check")?;
    if !st.next()? || st.text(0) != "ok" || st.next()? { return Err(error); }
    check_reads(&db)?;
    // No inspection connection may be open when raw file handles close on Unix.
    drop(st);
    drop(db);
    let copy = backup::keep_checkpoint(path, wal)?;
    Ok(Inspected::Interrupted(size * u64::from(word(28)), copy))
}

fn checkpoint_refusal(mut e: Error) -> Error {
    e.message = format!("Your notes may still be intact, but Davaat could not verify them after an interrupted save. \
        Keep all the files together. Do not delete, move or replace any file, especially the -wal file. ({})", e.message);
    e
}

// These assurances apply to one failed step, not to an open that already recovered a WAL.
const UNCHANGED: &str = ". Davaat has changed nothing in them";
const UNCHANGED_BY_THIS: &str = ", but they are unchanged by this";

fn checkpoint_open_error(mut e: Error, library: &Path, copy: &Path, finished: bool) -> Error {
    let name = copy.file_name().unwrap_or_default().to_string_lossy();
    let what = if finished {
        "Davaat recovered these notes after an interrupted save, but could not open them yet."
    } else {
        "A save was interrupted. Davaat could not confirm recovery. Keep all the files together."
    };
    // File errors quote paths with Debug. Keep the backup names, not the user's folder.
    let mut folder = format!("{:?}", library.with_file_name(""));
    folder.pop(); // Closing quote, leaving the opening quote and directory prefix.
    let reason = e.message.replace(&format!("{library:?}"), "the library").replace(&folder, "\"")
        .replace(UNCHANGED, "").replace(UNCHANGED_BY_THIS, "");
    e.message = format!("{what} When your notes open again, please check the last thing you wrote. \
        The original files are kept in the backups folder: {name} and {name}-wal.\n\n{reason}");
    e
}

/// Whether there is a library at `path`: false if there is no file or an empty one, and an error if it is not a
/// library that this version can use. Changes nothing, whatever is there.
pub(crate) fn inspect(path: &Path) -> Result<bool> {
    inspect_for(path, Inspection::Unchanged).map(|state| matches!(state, Inspected::Library))
}

fn inspect_for(path: &Path, phase: Inspection<'_>) -> Result<Inspected> {
    file_name(path)?;
    let failed = |p: &Path, e: std::io::Error| Error { code: -7, message: format!("cannot look at {p:?}: {e}") };
    let main = wal::plain(path).map_err(|e| Error { code: -7, message: format!("cannot look at {path:?}: {e}. {}", preserve_set(path)) })?;
    let [wal, journal, shm] = ["-wal", "-journal", "-shm"].map(|end| {
        let mut p = path.as_os_str().to_owned();
        p.push(end);
        PathBuf::from(p)
    });
    // A library called "travel-journal" would be lost when "travel" is opened.
    for p in [&wal, &journal] {
        if wal::is_database(p).map_err(|e| failed(p, e))? {
            return Err(Error { code: -7, message: format!("opening {path:?} would destroy {p:?}, which SQLite would take for a part of it. {}", how_to_rescue(p)) });
        }
    }
    let wal_meta = wal::plain(&wal).map_err(|e| failed(&wal, e))?;
    let wal_size = wal_meta.as_ref().map_or(0, |m| m.len());
    // Metadata only: opening the SHM with std::fs would drop this process's SQLite locks. Without a real WAL
    // to go with it, an SHM-named file is suspect. A single-link impostor next to a WAL cannot be identified
    // by metadata alone; the live library must be kept in an app-owned, otherwise clean folder.
    if wal::plain(&shm).map_err(|e| failed(&shm, e))?.is_some() && wal_meta.is_none() {
        return Err(Error { code: -7, message: format!("cannot safely use {shm:?} without its WAL. {}", preserve_set(path)) });
    }
    if main.as_ref().is_none_or(|m| m.len() == 0) {
        if wal_size > 0 || wal::plain(&journal).map_err(|e| failed(&journal, e))?.is_some() {
            return Err(Error { code: -7, message: format!("{path:?} is missing or empty, but {wal:?} or {journal:?} may still hold notes from it. {}", preserve_set(path)) });
        }
        return Ok(Inspected::Empty);
    }
    // Both the file and its -wal must be ours. If one was replaced, SQLite would mix the two.
    let owner = |db: Db| {
        let (app, version) = owner(&db)?;
        Ok((app, version, (app, version) == (0, 0) && db.int("SELECT count(*) FROM sqlite_master", &[])? == Some(0)))
    };
    let (app, version, blank) = match Db::open_unchanged(path).and_then(owner) {
        Err(e) if e.code == 11 && wal_size > 0 => {
            if matches!(phase, Inspection::Unchanged) { return Err(checkpoint_refusal(e)); }
            return interrupted_checkpoint(path, main.unwrap().len(), &wal, &journal, phase, e).map_err(checkpoint_refusal);
        }
        // Not a database at all.
        Err(e) if e.code & 0xff == 26 => (0, 0, false),
        r => r?,
    };
    if let Some(h) = wal::header(&wal).map_err(|e| failed(&wal, e))? {
        let number = |at: usize| i32::from_be_bytes(h[at..at + 4].try_into().unwrap()) as i64;
        check_owner(number(68), number(60))?;
        if app == APP_ID && check_owner(app, version).is_ok() && number(60) < version {
            // No program does this. The file was replaced, by a backup for instance, and this belongs to the old one.
            return Err(Error {
                code: -7,
                message: format!(
                    "{wal:?} is from an older format than {path:?} and may hold notes that are nowhere else. {}", preserve_set(path)
                ),
            });
        }
        if blank {
            // A new library of which everything is still in the -wal. Nothing in the file can be lost.
            return Ok(Inspected::Library);
        }
    }
    check_owner(app, version).map(|_| Inspected::Library)
}

pub(crate) fn owner(db: &Db) -> Result<(i64, i64)> {
    Ok((db.int("PRAGMA application_id", &[])?.unwrap_or(0), db.int("PRAGMA user_version", &[])?.unwrap_or(0)))
}

/// Turns a library of an older version into one of this version, all in one transaction. First makes a copy of the old
/// one, and writes nothing without that. Returns where the copy is, or None if there was nothing to do. `copy` also
/// returns what protects the copy until this has ended.
///
/// Programs from before the editor lock (commit 3665607) must be closed. What they save during the copy is noticed
/// here, but one that goes on writing after the upgrade would not know the new format.
pub(crate) fn upgrade<L>(db: &Db, steps: &[&str], copy: impl FnOnce(i64) -> Result<(PathBuf, L)>) -> Result<Option<PathBuf>> {
    // The first number changes when anybody else commits something.
    let state = |db: &Db| Ok::<_, Error>((db.int("PRAGMA data_version", &[])?, owner(db)?));
    let before = state(db)?;
    let (app, version) = before.1;
    let newest = steps.len() as i64 + 1;
    if app != APP_ID || !(1..newest).contains(&version) {
        return Ok(None);
    }
    let failed = |what: String, e: Error| Error {
        code: e.code,
        message: format!("these notes are in the format of an older Davaat, and {what} ({})", e.message),
    };
    let (copy, _lock) = copy(version).map_err(|e| {
        let what = format!("they were not upgraded, because no copy of them could be made first{UNCHANGED}. \
                    Make sure that the disk has room for another copy, and that the folder \"backups\" next to them can \
                    be written. If you move or copy them to another place or a shorter path, take the file with the same \
                    name and \"-wal\" at the end along, if there is one");
        failed(what, e)
    })?;
    let upgraded = db.transaction(|db| {
        backup::step("upgrade")?;
        if state(db)? != before {
            return Err(Error { code: -8, message: "another program has changed them meanwhile; close it and try again".into() });
        }
        for (from, sql) in (1..).zip(steps).skip(version as usize - 1) {
            db.exec(&format!("{sql}; PRAGMA user_version={}", from + 1))?;
        }
        backup::step("upgraded")
    });
    let Err(e) = upgraded else { return Ok(Some(copy)) };
    // Without this, every try would leave one more copy. But it goes only if the old library is certainly all there:
    // not after IOERR, CORRUPT or NOTADB, and only if a new transaction can begin and finds every page in order.
    let all_there = |db: &Db| {
        let mut st = db.prepare("PRAGMA quick_check")?;
        Ok(owner(db)? == before.1 && st.next()? && st.text(0) == "ok")
    };
    if !matches!(e.code & 0xff, 10 | 11 | 26) && db.transaction(all_there).unwrap_or(false) {
        let _ = std::fs::remove_file(copy);
        return Err(failed(format!("upgrading them failed{UNCHANGED}. Try again"), e));
    }
    Err(failed(format!("upgrading them failed. A complete copy from before that is in {copy:?}; keep it. Try again"), e))
}

/// Whether there is a counter that can be read.
fn number_counter(db: &Db) -> Result<Option<Id>> {
    let mut columns = db.prepare("PRAGMA table_xinfo('next_id')")?;
    let mut has_id = false;
    while columns.next()? {
        has_id |= columns.text(1).eq_ignore_ascii_case("id");
    }
    if !has_id { return Ok(None); }
    // The durable marker can be above the last legal *start*, all the way through LAST_NUMBER. Do not wind back.
    // As with earlier counters, take a plausible high-water mark even if an odd shape stored it as text.
    db.int("SELECT max(n) FROM (SELECT CAST(id AS INTEGER) AS n FROM next_id) WHERE n BETWEEN 1 AND ?", &[LAST_NUMBER.into()])
}

/// The first of the numbers for this opening. None of them is in use, named by something, or below a counter that can
/// be true. Normally that is just the counter. If the counter or a row is damaged, or there is no counter yet, it is
/// the start of the longest stretch without any number that is still there.
fn free_numbers(db: &Db) -> Result<Id> {
    let from = number_counter(db)?.unwrap_or(1);
    if from > LAST_NUMBER - NUMBERS_PER_OPENING {
        return Err(Error { code: -8, message: "these notes have exhausted the numbers for new notes; no new range can be reserved safely".into() });
    }
    let mut used = vec![];
    let without = without_kept_draft(db)?;
    // Also what a row names although it is gone itself: a new image must not appear in an old place.
    for (table, id) in [("node", "id"), ("node", "parent"), ("item", "id"), ("item", "page"), ("item", "asset"), ("asset", "id"), ("draft", "id"), ("draft", "page"), ("kept_draft", "id"), ("kept_draft", "page")] {
        if without && table == "kept_draft" {
            continue;
        }
        let mut st = db.prepare(&format!("SELECT {id} FROM {table} WHERE {id}>=? AND {id}<?"))?;
        st.bind(&[from.into(), LAST_NUMBER.into()])?;
        while st.next()? {
            used.push(st.int(0));
        }
    }
    let mut st = db.prepare("SELECT style FROM node WHERE instr(style,'keep=')")?;
    while st.next()? {
        used.extend(PageStyle::kept_ids(&st.text(0)).filter(|id| (from..LAST_NUMBER).contains(id)));
    }
    longest_gap(from, LAST_NUMBER, used).filter(|(_, many)| *many >= NUMBERS_PER_OPENING).map(|g| g.0).ok_or_else(|| Error {
        code: -8,
        message: format!("too many of the numbers in these notes are damaged, so that nothing new can be added safely{UNCHANGED}"),
    })
}

/// Whether this is a library of the first format, as it was before there was this table. Opening one adds it, but a copy
/// from before an upgrade is left as it was.
fn without_kept_draft(db: &Db) -> Result<bool> {
    Ok(owner(db)?.1 == 1 && db.int("SELECT 1 FROM sqlite_master WHERE name='kept_draft'", &[])?.is_none())
}

/// The start and the length of the longest stretch in `from..to` without any of `used`, which are all in there.
fn longest_gap(from: Id, to: Id, mut used: Vec<Id>) -> Option<(Id, i64)> {
    used.push(to);
    used.sort_unstable();
    let mut start = from;
    let gaps = used.into_iter().map(|id| {
        let gap = (start, id - start);
        start = id + 1;
        gap
    });
    gaps.max_by_key(|g| g.1)
}

/// Takes the numbers for this opening, and returns the first.
fn take_numbers(db: &Db) -> Result<Id> {
    backup::step("numbers")?;
    let first = free_numbers(db)?;
    let next = first + NUMBERS_PER_OPENING;
    // Always a new table: one of an odd shape could refuse the number, or keep it as something that does not count.
    // Trying that out first is no way, because some errors end the whole transaction.
    for kind in ["view", "index", "table"] {
        if db.int("SELECT 1 FROM sqlite_master WHERE name='next_id' COLLATE NOCASE AND type=?", &[kind.into()])?.is_some() {
            db.exec(&format!("DROP {kind} next_id"))?;
        }
    }
    db.exec(&format!("{NUMBERS}; INSERT INTO next_id VALUES({next})"))?;
    // The next opening starts there, so nothing is given out before it is certain to be found.
    if db.int("SELECT id FROM next_id WHERE typeof(id)='integer'", &[])? != Some(next) {
        return Err(Error { code: -8, message: "the numbers for new notes could not be saved".into() });
    }
    Ok(first)
}

/// Makes the tables in a new library, and adds what is missing. Whether it is new, and the first number for something
/// new.
fn setup(db: &Db) -> Result<(bool, Id)> {
    // All or nothing, so a crash leaves either no library or a whole one.
    let (new, next_id) = db.transaction(|db| {
        let (app, version) = owner(db)?;
        let tables = db.int("SELECT count(*) FROM sqlite_master", &[])?.unwrap_or(0);
        let new = (app, version, tables) == (0, 0, 0);
        if new {
            db.exec(&format!("{SCHEMA} PRAGMA application_id={APP_ID}; PRAGMA user_version={VERSION};"))?;
        } else {
            check_owner(app, version)?;
        }
        db.exec(ADDED)?;
        db.exec(SHAPES)?;
        // A backup that is opened may get new notes, so from now on it is a library and is never cleaned up.
        db.exec("UPDATE identity SET origin=NULL WHERE origin IS NOT NULL")?;
        Ok((new, take_numbers(db)?))
    })?;
    db.exec("PRAGMA journal_mode=WAL")?;
    Ok((new, next_id))
}

/// Adds what somebody can do about it, and where the copy is if there was an upgrade just before.
fn not_opened(mut e: Error, old_copy: &Option<PathBuf>) -> Error {
    // FULL, IOERR, READONLY and CANTOPEN.
    if matches!(e.code & 0xff, 13 | 10 | 8 | 14) && e.code > 0 {
        e.message = format!("the notes cannot be opened now{UNCHANGED_BY_THIS}. If the disk is full, free some space. Then try again ({})", e.message);
    }
    if let Some(copy) = old_copy {
        e.message += &format!(". They were upgraded from an older format just before. A complete copy from before that is in {copy:?}; keep it");
    }
    e
}

/// What tells this library from all others: 32 random digits. A copy of the file has the same.
pub(crate) fn identity(db: &Db) -> Result<String> {
    db.transaction(|db| {
        // Again, because the file may have been replaced after `inspect`.
        let (app, version) = owner(db)?;
        check_owner(app, version)?;
        db.exec(ADDED)?;
        read_identity(db)
    })
}

/// Store setup has provisioned this already. A live backup reader must never take a write lock.
pub(crate) fn read_identity(db: &Db) -> Result<String> {
    let (app, version) = owner(db)?;
    check_owner(app, version)?;
    let mut st = db.prepare("SELECT id FROM identity")?;
    let id = if st.next()? { st.text(0) } else { String::new() };
    if id.len() != 32 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) || st.next()? {
        return Err(Error { code: -8, message: "the library's identity is damaged".into() });
    }
    Ok(id)
}

/// Whether everything that opening a library reads can be read. Together with SQLite's own check, which looks at
/// every byte, this tells a usable copy from one that is not.
///
/// An exhausted library must still be backed up. No new IDs are allocated or reserved by a backup.
pub(crate) fn check_reads(db: &Db) -> Result<()> {
    read_contents(db)?;
    if number_counter(db)?.is_none_or(|n| n <= LAST_NUMBER - NUMBERS_PER_OPENING) {
        free_numbers(db)?;
    }
    let kept = if without_kept_draft(db)? { None } else { Some("SELECT id,page,z,data,why,kept FROM kept_draft") };
    for sql in [READ_DRAFTS, READ_ITEMS, READ_ASSET].into_iter().chain(kept) {
        db.prepare(sql)?;
    }
    Ok(())
}

pub(crate) fn read_contents(db: &Db) -> Result<Contents> {
    let mut nodes = vec![];
    let mut st = db.prepare("SELECT id,parent,kind,name,pos,level,color,created,deleted,style FROM node")?;
    while st.next()? {
        nodes.push(Node {
            id: st.int(0),
            parent: st.opt_int(1),
            kind: Kind::from_code(st.int(2)),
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
    Ok(Contents { nodes, settings, next_id: 0, recovered_stroke: false, kept_draft: None, created: false, old_copy: None, checkpoint_copy: None })
}

/// Turns the stroke that was in progress when the app died into a normal one. One that cannot be put back is moved
/// out of the way, where it can never be lost or restored twice. Returns whether a stroke was put back, and why
/// one was not.
fn recover_draft(db: &Db) -> Result<(bool, Option<String>)> {
    db.transaction(|db| {
        let mut drafts = vec![];
        let mut st = db.prepare(READ_DRAFTS)?;
        while st.next()? {
            drafts.push((st.int(0), st.int(1), st.int(2), st.blob(3).to_vec()));
        }
        let (mut restored, mut kept) = (false, None);
        for (id, page, z, data) in drafts {
            let saved = db.int("SELECT page=? AND kind=? AND data=? FROM item WHERE id=?", &[page.into(), KIND_INK.into(), data.as_slice().into(), id.into()])?;
            let on_page = db.int("SELECT 1 FROM node WHERE id=? AND kind=?", &[page.into(), Kind::Page.code().into()])?.is_some();
            let why = match (saved, decode_ink(&data)) {
                (Some(1), _) => continue, // Exactly this stroke is on its page already.
                (Some(_), _) => "something else was saved under its number",
                (None, None) => "it is damaged, or was saved by a newer version",
                (None, Some(_)) if !on_page => "its page no longer exists",
                (None, Some(s)) => {
                    put_item(db, page, &Item::ink(id, z, s))?;
                    restored = true;
                    continue;
                }
            };
            let args = [id.into(), page.into(), z.into(), data.as_slice().into(), why.into(), now().into()];
            db.run("INSERT INTO kept_draft(id,page,z,data,why,kept) VALUES(?,?,?,?,?,?)", &args)?;
            kept = Some(why.to_string());
        }
        db.exec("DELETE FROM draft")?;
        Ok((restored, kept))
    })
}

fn now() -> i64 {
    unix_ms()
}

pub fn unix_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

// V1 ink rejects even a single trailing byte. Leave it byte-for-byte alone.
// A separate table (per VERSION) binds each construction to *exactly* its
// ordinary encoded stroke. Build 36 knows nothing about this table. Its edits
// cannot silently resurrect the old geometry: the byte comparison fails.
fn encode_part(part: &ShapePart) -> Vec<u8> {
    let f = part.form;
    let mut bytes = vec![1, f.kind, u8::from(f.dashed)];
    bytes.extend(part.group.to_le_bytes());
    bytes.extend(part.count.to_le_bytes());
    for (x,y) in [f.start, f.end, f.control] {
        bytes.extend(x.to_le_bytes());
        bytes.extend(y.to_le_bytes());
    }
    bytes
}

fn decode_part(bytes: &[u8]) -> Option<Box<ShapePart>> {
    if bytes.len() != 37 || bytes[0] != 1 || bytes[2] > 1 { return None; }
    let group = Id::from_le_bytes(bytes[3..11].try_into().ok()?);
    let count = u16::from_le_bytes(bytes[11..13].try_into().ok()?);
    let mut fields = bytes[13..].chunks_exact(4).map(|p| f32::from_le_bytes(p.try_into().unwrap()));
    let form = ShapeForm { kind: bytes[1], dashed: bytes[2] != 0,
        start: (fields.next()?, fields.next()?), end: (fields.next()?, fields.next()?),
        control: (fields.next()?, fields.next()?) };
    if group <= 0 || count == 0 || usize::from(count) > crate::editor::MAX_ATOMIC_ITEMS
        || ![form.start, form.end].iter().all(|&(x,y)| x.abs() <= crate::editor::MAX_COORD && y.abs() <= crate::editor::MAX_COORD)
        || ![form.control.0, form.control.1].iter().all(|v| (0.0..=1.0).contains(v)) { return None; }
    Some(Box::new(ShapePart { group, count, form }))
}

fn put_item(db: &Db, page: Id, i: &Item) -> Result<()> {
    let (kind, data) = encode_body(&i.body);
    let asset = match i.body {
        Body::Ink(_) => None,
        Body::Image { asset, .. } => Some(asset),
        Body::Unknown { asset, .. } => asset,
    };
    if let Some(part) = &i.shape {
        let form = encode_part(part);
        db.run("INSERT OR REPLACE INTO shape_part(stroke,form,ink) VALUES(?,?,?)",
            &[i.id.into(), form.as_slice().into(), data.as_slice().into()])?;
    }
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

/// Confirm the editor's last intent for each affected ink ID in one committed read snapshot.
/// Never load or decode an unexpected blob. A missing row, a different row, and exact ink behind
/// an inaccessible hierarchy are distinct outcomes. Never modify a possible legacy draft here.
fn confirm_ink_intents(db: &Db, intents: &[Op]) -> Result<Vec<Option<&'static str>>> {
    db.exec("BEGIN")?;
    let checked = intents.iter().map(|op| check_item_intent(db, op)).collect::<Result<Vec<_>>>();
    match checked.and_then(|out| db.exec("COMMIT").map(|_| out)) {
        Ok(out) => Ok(out),
        Err(err) => { let _ = db.exec("ROLLBACK"); Err(err) }
    }
}

fn check_item_intent(db: &Db, op: &Op) -> Result<Option<&'static str>> {
    // Insert space can move page cuts in the same item transaction; a title
    // write commits its name and style together. Verify both on readback.
    if let Op::PutNode(n) = op {
        let found = db.int("SELECT 1 FROM node WHERE id=? AND kind=? AND deleted IS NULL AND name=? AND style=?",
            &[n.id.into(), Kind::Page.code().into(), n.name.as_str().into(), n.style.encode().as_str().into()])?.is_some();
        return Ok((!found).then_some("the stored page metadata differs"));
    }
    let id = match op {
        Op::PutItem { item, .. } if matches!(item.body, Body::Ink(_) | Body::Image { .. })
            || crate::page_edit::text::Document::read(item).is_some() => item.id,
        Op::DeleteItem { id } => *id,
        _ => return Err(Error { code: -8, message: "not an item intent".into() }),
    };
    // Even if this draft would be moved aside by legacy recovery, absence is not yet proven.
    // A valid same-ID draft can become an ordinary item at reopen after a successful delete.
    if db.int("SELECT 1 FROM draft WHERE id=?", &[id.into()])?.is_some() {
        return Ok(Some("a same-ID draft remains and may be recovered on reopen"));
    }
    let Op::PutItem { page, item } = op else {
        return Ok(db.int("SELECT 1 FROM item WHERE id=?", &[id.into()])?.map(|_| "the item still exists after deletion"));
    };
    let (kind, data) = encode_body(&item.body);
    let asset = if let Body::Image { asset, .. } = item.body { Some(asset) } else { None };
    let b = item.bounds;
    match db.int(
        "SELECT page=? AND z=? AND kind=? AND x0=? AND y0=? AND x1=? AND y1=? \
         AND tall=? AND asset IS ? AND data=? FROM item WHERE id=?",
        &[
            (*page).into(), item.z.into(), kind.into(),
            (b.x0 as f64).into(), (b.y0 as f64).into(), (b.x1 as f64).into(), (b.y1 as f64).into(),
            ((b.h() > TALL) as i64).into(), asset.into(), data.as_slice().into(), id.into(),
        ],
    )? {
        None => return Ok(Some("the expected ink row is missing")),
        Some(1) => {}
        Some(_) => return Ok(Some("the stored row differs from the intended ink")),
    }
    if let Some(part) = &item.shape {
        if db.int("SELECT 1 FROM shape_part WHERE stroke=? AND form=? AND ink=?",
            &[id.into(), encode_part(part).as_slice().into(), data.as_slice().into()])?.is_none() {
            return Ok(Some("the shape differs from its stored ink"));
        }
    }
    // Mirror the portable editor's supported_page + alive policy, not just the leaf kind.
    let reachable = db.int(
        "SELECT 1 FROM node AS p JOIN node AS s ON s.id=p.parent JOIN node AS n ON n.id=s.parent \
         WHERE p.id=? AND p.kind=? AND s.kind=? AND n.kind=? AND n.parent IS NULL \
         AND p.deleted IS NULL AND s.deleted IS NULL AND n.deleted IS NULL",
        &[(*page).into(), Kind::Page.code().into(), Kind::Section.code().into(), Kind::Notebook.code().into()],
    )?.is_some();
    Ok((!reachable).then_some("the exact ink is stored on an inaccessible page"))
}

/// false = definitely not committed. A lost commit/readback must not be replayed.
fn save_atomic_ink(db: &Db, ops: &[Op], required: &[Op]) -> Result<bool> {
    if db.exec("BEGIN IMMEDIATE").is_err() { return Ok(false); }
    let write = || -> Result<()> {
        for op in required {
            if let Some(why) = check_item_intent(db, op)? { return Err(library_db_error(why)); }
        }
        for op in ops { save_one(db, op)?; }
        for op in ops {
            if let Some(why) = check_item_intent(db, op)? { return Err(library_db_error(why)); }
        }
        db.exec("COMMIT")
    };
    if write().is_err() {
        db.exec("ROLLBACK")?;
        return Ok(false);
    }
    if confirm_ink_intents(db, ops)?.iter().any(Option::is_some) {
        return Err(library_db_error("could not verify the committed ink edit"));
    }
    Ok(true)
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageFault { LostReply, LostCommit, Drift, ReadFailure }

/// Same disposition as atomic ink: false only before writing or after a proved rollback.
/// Keep the picture row count check, including the asset on an initial paste.
fn save_image_edit(db: &Db, mut ops: Vec<Op>, #[cfg(test)] fault: Option<ImageFault>) -> Result<bool> {
    if db.exec("BEGIN IMMEDIATE").is_err() { return Ok(false); }
    let mut write = || -> Result<()> {
        let changes = || db.int("SELECT total_changes()", &[])?.ok_or_else(|| library_db_error("missing write count"));
        let before = changes()?;
        for op in &ops { save_one(db, op)?; }
        // A mixed picture/shape transform writes one construction row per
        // shaped stroke as well as its item. Both are verified below.
        let forms = ops.iter().filter(|op| matches!(op, Op::PutItem { item, .. } if item.shape.is_some())).count();
        if changes()? - before != (ops.len() + forms) as i64 { return Err(library_db_error("unexpected picture edits")); }
        // Both the staged and the committed snapshot must match every ink and picture row.
        ops.retain(|op| matches!(op, Op::DeleteItem { .. } | Op::PutItem { .. } | Op::PutNode(_)));
        for op in &ops {
            if let Some(why) = check_item_intent(db, op)? { return Err(library_db_error(why)); }
        }
        // Simulate a commit that took effect without a usable acknowledgement:
        // the normal COMMIT and subsequent ROLLBACK will both fail.
        #[cfg(test)]
        if fault == Some(ImageFault::LostCommit) { db.exec("COMMIT")?; }
        db.exec("COMMIT")
    };
    if write().is_err() {
        db.exec("ROLLBACK")?;
        return Ok(false);
    }
    #[cfg(test)]
    match fault {
        Some(ImageFault::Drift) => db.exec("UPDATE item SET z=z+1 WHERE asset IS NOT NULL")?,
        Some(ImageFault::ReadFailure) => db.exec("BEGIN")?, // the proof cannot start its snapshot
        _ => {}
    }
    if confirm_ink_intents(db, &ops)?.iter().any(Option::is_some) {
        return Err(library_db_error("could not verify the committed picture edit"));
    }
    Ok(true)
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
                n.id.into(), n.parent.into(), n.kind.code().into(), n.name.as_str().into(), n.pos.into(), n.level.into(),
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
            let Some(s) = item.stroke() else {
                return Err(Error { code: NOT_A_STROKE, message: "only a stroke can be a draft".into() });
            };
            db.exec("DELETE FROM draft")?;
            db.run("INSERT INTO draft(id,page,z,data) VALUES(?,?,?,?)", &[item.id.into(), (*page).into(), item.z.into(), encode_ink(s).as_slice().into()])
        }
        Op::Purge(ids) => {
            for id in ids {
                db.run("DELETE FROM item WHERE page=?", &[(*id).into()])?;
                db.run("DELETE FROM node WHERE id=?", &[(*id).into()])?;
            }
            Ok(())
        }
    }
}

/// The writer can acknowledge a rejection only before writing, or after an independently
/// checked rollback. The editor owns the original plan until one of these dispositions arrives.
pub(crate) enum LibraryWriteResult {
    Committed(Option<Vec<Item>>),
    NotCommitted { busy: bool, why: String },
    Uncertain { proof: Option<Arc<LibraryProof>>, why: String },
}

/// Exact scoped witness from the original connection; it is not replayable.
pub(crate) struct LibraryProof {
    copies: Option<Arc<copy::Copies>>,
    rows: Vec<NodeWitness>,
    settings: Vec<SettingWitness>,
    before_page: Option<Id>,
    page: Option<Id>,
    preload: bool,
    fallback: bool,
    growth: Option<SiblingGrowth>,
    page_orders: Vec<PageOrder>,
    stage: ProofStage,
}

#[derive(Clone, Copy)]
enum ProofStage { Committed, CommitUnknown, NoCommit }

struct NodeWitness { id: Id, before: Option<RawNode>, after: Option<RawNode> }
struct SettingWitness { key: String, before: Option<Vec<u8>>, after: Vec<u8> }

/// SQLite storage, not a decoded Node: opaque/case-sensitive bytes and untouched timestamps
/// participate in readback, and are not rewritten to the model's normalized representation.
#[derive(Clone, PartialEq)]
struct RawNode {
    parent: Option<Id>, kind: i64, name: Vec<u8>, pos: f64, level: i64, color: Vec<u8>,
    created: i64, modified: i64, deleted: Option<i64>, style: Vec<u8>,
}

fn library_db_error(message: &'static str) -> Error { Error { code: -18, message: message.into() } }

fn read_raw_node(db: &Db, id: Id) -> Result<Option<RawNode>> {
    let mut q = db.prepare("SELECT parent,kind,CAST(name AS BLOB),pos,level,CAST(color AS BLOB),created,modified,deleted,CAST(style AS BLOB),
        (parent IS NULL OR typeof(parent)='integer') AND typeof(kind)='integer' AND typeof(name)='text'
        AND typeof(pos) IN ('integer','real') AND typeof(level)='integer' AND typeof(color)='text' AND typeof(created)='integer'
        AND typeof(modified)='integer' AND (deleted IS NULL OR typeof(deleted)='integer') AND typeof(style)='text'
        AND length(CAST(name AS BLOB))<=? AND length(CAST(color AS BLOB))<=? AND length(CAST(style AS BLOB))<=?
        FROM node WHERE id=?")?;
    let max = MAX_LIBRARY_ROW_BYTES as i64;
    q.bind(&[max.into(), max.into(), max.into(), id.into()])?;
    if !q.next()? { return Ok(None); }
    if q.int(10) != 1 || !q.real(3).is_finite() { return Err(library_db_error("node storage is unsupported or exceeds the action readback budget")); }
    Ok(Some(RawNode { parent: q.opt_int(0), kind: q.int(1), name: q.blob(2).to_vec(), pos: q.real(3), level: q.int(4),
        color: q.blob(5).to_vec(), created: q.int(6), modified: q.int(7), deleted: q.opt_int(8), style: q.blob(9).to_vec() }))
}

fn read_raw_setting(db: &Db, key: &str) -> Result<Option<Vec<u8>>> {
    let mut q = db.prepare("SELECT CAST(value AS BLOB),typeof(value)='text' AND length(CAST(value AS BLOB))<=? FROM setting WHERE key=?")?;
    q.bind(&[(MAX_LIBRARY_ROW_BYTES as i64).into(), key.into()])?;
    if !q.next()? { return Ok(None); }
    if q.int(1) != 1 { return Err(library_db_error("setting storage is unsupported or exceeds the action readback budget")); }
    Ok(Some(q.blob(0).to_vec()))
}

impl RawNode {
    fn matches(&self, n: &Node) -> bool {
        self.parent == n.parent && self.kind == n.kind.code() && String::from_utf8_lossy(&self.name) == n.name
            && self.pos == n.pos && self.level == n.level
            && unhex(&String::from_utf8_lossy(&self.color)).unwrap_or([0x80; 3]) == n.color
            && self.created == n.created && self.deleted == n.deleted && PageStyle::decode(&String::from_utf8_lossy(&self.style)) == n.style
    }

    fn new(n: &Node, modified: i64) -> Self {
        Self { parent: n.parent, kind: n.kind.code(), name: n.name.as_bytes().to_vec(), pos: n.pos, level: n.level,
            color: hex(n.color).into_bytes(), created: n.created, modified, deleted: n.deleted, style: n.style.encode().into_bytes() }
    }
}

fn prepared_library_proof(db: &Db, plan: &LibraryPlan) -> Result<LibraryProof> {
    let mut rows = vec![];
    let modified = now();
    for c in &plan.edit {
        let Change::Node { id, before, after: Some(after) } = c else { return Err(library_db_error("invalid library action write")); };
        let stored = read_raw_node(db, *id)?;
        let expected = match (stored.as_ref(), before.as_ref()) {
            (None, None) => RawNode::new(after, modified),
            (Some(raw), Some(old)) if raw.matches(old) => {
                // Patch only fields this action is allowed to change. In particular, never put
                // a legacy (possibly noncanonical or future) style through the encoder again.
                let mut next = raw.clone();
                next.parent = after.parent;
                next.pos = after.pos;
                next.level = after.level;
                next.deleted = after.deleted;
                if old.name != after.name { next.name = after.name.as_bytes().to_vec(); }
                if old.color != after.color {
                    next.color = hex(after.color).into_bytes();
                } else {
                    next.modified = modified;
                }
                next
            }
            _ => return Err(library_db_error("stored node does not match the editor's action precondition")),
        };
        rows.push(NodeWitness { id: *id, before: stored, after: Some(expected) });
    }
    for n in &plan.guards {
        let before = read_raw_node(db, n.id)?.filter(|r| r.matches(n))
            .ok_or_else(|| library_db_error("stored hierarchy does not match the editor's action precondition"))?;
        rows.push(NodeWitness { id: n.id, before: Some(before.clone()), after: Some(before) });
    }
    let settings = plan.settings.iter().map(|w| {
        let before = read_raw_setting(db, &w.key)?;
        if before.as_deref() != w.before.as_ref().map(|t| t.as_bytes()) {
            return Err(library_db_error("stored setting does not match the editor's action precondition"));
        }
        Ok(SettingWitness { key: w.key.clone(), before, after: w.after.as_bytes().to_vec() })
    }).collect::<Result<_>>()?;
    // An in-memory None is not authority that the disk is page-less. Check it on the writer
    // before allowing even a recovery step that leaves the opening page-less.
    verify_library_page(db, plan.before_page, false, None)?;
    if let Some(growth) = plan.growth {
        if !library_growth_matches(db, growth, false)? {
            return Err(library_db_error("stored sibling group disagrees with the action precondition"));
        }
    }
    if !library_page_orders_match(db, &plan.page_orders, false)? {
        return Err(library_db_error("stored page order or levels disagree with the action precondition"));
    }
    if let Some(copies) = &plan.copies {
        if !copies.matches(db, false)? { return Err(library_db_error("the copy destination is not empty or the library changed")); }
    }
    Ok(LibraryProof { copies: plan.copies.clone(), rows, settings, before_page: plan.before_page, page: plan.receipt.page,
        preload: plan.preload, fallback: plan.fallback, growth: plan.growth,
        page_orders: plan.page_orders.clone(), stage: ProofStage::NoCommit })
}

fn apply_library_writes(db: &Db, plan: &LibraryPlan, proof: &LibraryProof) -> Result<()> {
    for (c, row) in plan.edit.iter().zip(&proof.rows) {
        let Change::Node { before, after: Some(n), .. } = c else { return Err(library_db_error("invalid library action write")); };
        let modified = row.after.as_ref().expect("prepared node write").modified;
        if let Some(old) = before {
            // Color edits are independent of naming and ordering. The raw
            // witness rejects any combined change before commit.
            if old.color != n.color {
                db.run("UPDATE node SET color=? WHERE id=?", &[hex(n.color).as_str().into(), n.id.into()])?;
                continue;
            }
            db.run("UPDATE node SET parent=?,pos=?,level=?,deleted=?,modified=?,name=CASE WHEN ? THEN ? ELSE name END WHERE id=?", &[
                n.parent.into(), n.pos.into(), n.level.into(), n.deleted.into(), modified.into(), i64::from(old.name != n.name).into(), n.name.as_str().into(), n.id.into(),
            ])?;
        } else {
            db.run("INSERT INTO node(id,parent,kind,name,pos,level,color,created,modified,deleted,style) VALUES(?,?,?,?,?,?,?,?,?,?,?)", &[
                n.id.into(), n.parent.into(), n.kind.code().into(), n.name.as_str().into(), n.pos.into(), n.level.into(),
                hex(n.color).as_str().into(), n.created.into(), modified.into(), n.deleted.into(), n.style.encode().as_str().into(),
            ])?;
        }
    }
    for w in &plan.settings {
        if w.before.as_ref() == Some(&w.after) { continue; }
        db.run("INSERT INTO setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", &[w.key.as_str().into(), w.after.as_str().into()])?;
    }
    Ok(())
}

fn library_images_match(db: &Db, proof: &LibraryProof, committed: bool) -> Result<bool> {
    for row in &proof.rows {
        let wanted = if committed { &row.after } else { &row.before };
        if &read_raw_node(db, row.id)? != wanted { return Ok(false); }
    }
    for w in &proof.settings {
        let wanted = if committed { Some(w.after.as_slice()) } else { w.before.as_deref() };
        if read_raw_setting(db, &w.key)?.as_deref() != wanted { return Ok(false); }
    }
    if let Some(growth) = proof.growth {
        if !library_growth_matches(db, growth, committed)? { return Ok(false); }
    }
    if let Some(copies) = &proof.copies { if !copies.matches(db, committed)? { return Ok(false); } }
    library_page_orders_match(db, &proof.page_orders, committed)
}

fn library_page_orders_match(db: &Db, orders: &[PageOrder], committed: bool) -> Result<bool> {
    for order in orders {
        let want = if committed { &order.after } else { &order.before };
        let mut q = db.prepare("SELECT id,level FROM node WHERE parent IS ? AND kind=? AND deleted IS NULL
            AND id>0 AND abs(pos)<=1.7976931348623157e308 ORDER BY pos,id LIMIT ?")?;
        q.bind(&[order.section.into(), Kind::Page.code().into(), (want.len() as i64 + 1).into()])?;
        for &slot in want {
            if !q.next()? || (q.int(0), q.int(1)) != slot { return Ok(false); }
        }
        if q.next()? { return Ok(false); }
    }
    Ok(true)
}

fn library_growth_matches(db: &Db, growth: SiblingGrowth, committed: bool) -> Result<bool> {
    let want = if committed { growth.after } else { growth.before };
    let have = db.int("SELECT count(*) FROM (SELECT id FROM node WHERE parent IS ? AND kind=? AND deleted IS NULL
        AND id>0 AND abs(pos)<=1.7976931348623157e308 LIMIT ?)",
        &[growth.parent.into(), growth.kind.code().into(), (MAX_ORDERED_SIBLINGS as i64 + 1).into()])?;
    Ok(have == Some(want as i64))
}

const PAGE_PATH: &str = "FROM node p JOIN node s ON s.id=p.parent JOIN node b ON b.id=s.parent";
const LIVING_PAGE: &str = "WHERE (p.kind,s.kind,b.kind)=(3,2,1) AND b.parent IS NULL AND p.deleted IS NULL AND s.deleted IS NULL AND b.deleted IS NULL
    AND min(p.id,s.id,b.id)>0 AND abs(p.pos)<=1.7976931348623157e308 AND abs(s.pos)<=1.7976931348623157e308
    AND abs(b.pos)<=1.7976931348623157e308";

// Soft deletion retains the old path, including its exact order keys. Prove the
// neighbour from the writer's rows, not just the existence of the proposed page.
fn deletion_fallback(db: &Db, old: Id) -> Result<Option<Id>> {
    let paths = format!("SELECT b.pos,b.id,s.pos,s.id,p.pos,p.id {PAGE_PATH}");
    let mut origin = db.prepare(&format!("{paths} WHERE p.id=?"))?;
    origin.bind(&[old.into()])?;
    if !origin.next()? { return Err(library_db_error("the deleted page's path is missing")); }
    let mut choice = crate::library::fallback::Choice::new(Some([
        (origin.real(0), origin.int(1)), (origin.real(2), origin.int(3)), (origin.real(4), origin.int(5)),
    ]));
    let mut q = db.prepare(&format!("{paths} {LIVING_PAGE}"))?;
    while q.next()? {
        choice.consider([(q.real(0), q.int(1)), (q.real(2), q.int(3)), (q.real(4), q.int(5))]);
    }
    Ok(choice.page())
}

fn verify_library_page(db: &Db, expected: Option<Id>, ordered: bool, from: Option<Id>) -> Result<()> {
    let selected = match (expected, ordered, from) {
        (Some(id), false, _) => db.int(&format!("SELECT p.id {PAGE_PATH} {LIVING_PAGE} AND p.id=?"), &[id.into()])?,
        (Some(_), true, Some(old)) => deletion_fallback(db, old)?,
        (Some(_), true, None) => db.int(&format!("SELECT p.id {PAGE_PATH} {LIVING_PAGE} ORDER BY b.pos,b.id,s.pos,s.id,p.pos,p.id LIMIT 1"), &[])?,
        (None, _, _) => db.int(&format!("SELECT p.id {PAGE_PATH} {LIVING_PAGE} LIMIT 1"), &[])?,
    };
    if selected != expected { return Err(library_db_error("the active page or its ordered fallback could not be verified")); }
    Ok(())
}

fn preload_library_page(db: &Db, proof: &LibraryProof) -> Result<Option<Vec<Item>>> {
    verify_library_page(db, proof.page, proof.fallback, proof.before_page)?;
    if !proof.preload { return Ok(None); }
    let page = proof.page.ok_or_else(|| library_db_error("a missing page cannot be preloaded"))?;
    read_full_page(db, page).map(Some)
}

/// Startup, selection, and recovery use the same complete item decoder. Never clip a valid
/// page (including opaque items) to a switch-only budget.
fn read_full_page(db: &Db, page: Id) -> Result<Vec<Item>> {
    // Sort decoded items, not whole ink blobs in SQLite's temporary ORDER BY tree.
    Ok(stacking_order(read_items(db, "page=?", &[page.into()])?))
}

fn stacking_order(mut items: Vec<Item>) -> Vec<Item> {
    items.sort_unstable_by_key(|i| (i.z, i.id));
    items
}

fn library_refusal(e: Error) -> LibraryWriteResult {
    LibraryWriteResult::NotCommitted { busy: matches!(e.code & 0xff, 5 | 6), why: e.to_string() }
}

/// Start a *new* read transaction. In particular, reading our own uncommitted changes is not
/// proof after an ambiguous COMMIT or a failed ROLLBACK. No writes or retries happen here.
fn read_library_proof(db: &Db, proof: Arc<LibraryProof>) -> LibraryWriteResult {
    let checked = (|| {
        db.exec("BEGIN")?;
        let result: Result<Option<LibraryWriteResult>> = (|| {
            if !matches!(proof.stage, ProofStage::NoCommit) && library_images_match(db, &proof, true)? {
                return Ok(Some(LibraryWriteResult::Committed(preload_library_page(db, &proof)?)));
            }
            if !matches!(proof.stage, ProofStage::Committed) && library_images_match(db, &proof, false)? {
                verify_library_page(db, proof.before_page, false, None)?;
                return Ok(Some(LibraryWriteResult::NotCommitted { busy: false, why: "the original action did not commit".into() }));
            }
            Ok(None)
        })();
        db.exec("ROLLBACK")?; // End the read snapshot; never commit a write during proof.
        result
    })();
    match checked {
        Ok(Some(outcome)) => outcome,
        other => LibraryWriteResult::Uncertain { proof: Some(proof), why: match other {
            Err(e) => format!("could not verify the library action: {e}"),
            _ => "stored library state does not match a permitted exact outcome".into(),
        } },
    }
}

fn apply_library_atomic(db: &Db, plan: &LibraryPlan) -> LibraryWriteResult {
    apply_library_atomic_with(db, plan, |_, _| Ok(()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AtomicBoundary { Prepared, Written, Validated, Committed }

fn apply_library_atomic_with(db: &Db, plan: &LibraryPlan, mut checkpoint: impl FnMut(&Db, AtomicBoundary) -> Result<()>) -> LibraryWriteResult {
    if let Err(e) = db.exec("BEGIN IMMEDIATE") { return library_refusal(e); }
    let mut proof = match prepared_library_proof(db, plan) {
        Ok(proof) => proof,
        Err(e) => return if db.exec("ROLLBACK").is_ok() { library_refusal(e) } else {
            LibraryWriteResult::Uncertain { proof: None, why: format!("could not close the library action transaction: {e}") }
        },
    };
    let written = (|| {
        checkpoint(db, AtomicBoundary::Prepared)?;
        let changes = |db: &Db| db.int("SELECT total_changes()", &[])?.ok_or_else(|| library_db_error("missing action write count"));
        let before = changes(db)?;
        apply_library_writes(db, plan, &proof)?;
        let added = proof.copies.as_ref().map(|c| c.write(db)).transpose()?.unwrap_or(0);
        let expected = added + plan.edit.len() + plan.settings.iter().filter(|w| w.before.as_ref() != Some(&w.after)).count();
        if changes(db)?.checked_sub(before) != Some(expected as i64) {
            return Err(library_db_error("the action did not write exactly its intended rows"));
        }
        checkpoint(db, AtomicBoundary::Written)?;
        if !library_images_match(db, &proof, true)? {
            return Err(library_db_error("the library action's staged contents do not match its write"));
        }
        // Preload before COMMIT to avoid removing the current page if its replacement cannot
        // be opened. The returned items still come from the separate post-COMMIT snapshot.
        let _ = preload_library_page(db, &proof)?;
        checkpoint(db, AtomicBoundary::Validated)
    })();
    if let Err(e) = written {
        if db.exec("ROLLBACK").is_ok() { return library_refusal(e); }
        return read_library_proof(db, Arc::new(proof));
    }
    if let Err(e) = db.exec("COMMIT") {
        if db.exec("ROLLBACK").is_ok() { return library_refusal(e); }
        proof.stage = if plan.receipt.changed { ProofStage::CommitUnknown } else { ProofStage::NoCommit };
        return read_library_proof(db, Arc::new(proof));
    }
    proof.stage = ProofStage::Committed;
    if let Err(e) = checkpoint(db, AtomicBoundary::Committed) {
        return LibraryWriteResult::Uncertain { proof: Some(Arc::new(proof)), why: e.to_string() };
    }
    read_library_proof(db, Arc::new(proof))
}

/// Only when a library is closed after a session in which every edit was saved. Before that, undo or redo could still
/// bring back an item that needs its image. So could an edit that was not saved, or was refused, even after opening
/// the library again. After a crash it waits for the next time.
fn drop_unused_assets(db: &Db) -> Result<()> {
    db.exec("DELETE FROM shape_part WHERE NOT EXISTS (SELECT 1 FROM item WHERE item.id=stroke AND item.data=ink)")?;
    db.exec("DELETE FROM asset WHERE NOT EXISTS (SELECT 1 FROM item WHERE item.asset=asset.id)")
}

fn read_items(db: &Db, filter: &str, args: &[Arg]) -> Result<Vec<Item>> {
    let mut st = db.prepare(&format!("SELECT id,z,x0,y0,x1,y1,kind,data,asset,
        (SELECT form FROM shape_part WHERE stroke=item.id AND length(form)=37 AND ink=item.data)
        FROM item WHERE {filter}"))?;
    st.bind(args)?;
    let mut out = vec![];
    while st.next()? {
        let mut item = read_item(&mut st);
        if item.stroke().is_some() { item.shape = decode_part(st.blob(9)); }
        out.push(item);
    }
    Ok(out)
}

fn read_picture(db: &Db, id: Id, remaining: usize) -> Option<Arc<Picture>> {
    // Limit the SQLite read too, not only the decoded pixel allocation.
    let mut st = db.prepare("SELECT data FROM asset WHERE id=? AND mime=? AND length(data)<=64000018").ok()?;
    st.bind(&[id.into(), MIME.into()]).ok()?;
    if !st.next().ok()? { return None; }
    Picture::decode(st.blob(0), remaining).map(Arc::new)
}

fn read_item(st: &mut crate::sqlite::Stmt<'_>) -> Item {
    Item {
        id: st.int(0),
        z: st.int(1),
        bounds: Rect { x0: st.real(2) as f32, y0: st.real(3) as f32, x1: st.real(4) as f32, y1: st.real(5) as f32 },
        shape: None,
        body: decode_body(st.int(6), st.opt_int(8), st.blob(7)),
    }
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
    /// `wake` is called from the background thread whenever there is a new event to collect. It must only pass that
    /// on and return at once: saving waits for it, and calling this Store from it could wait for ever.
    ///
    /// Fails with `ALREADY_OPEN` while there is another Store for the same file, in this program or another on this
    /// computer. Next to the library is an empty file for that, with "-editor" after its name. It means nothing by
    /// itself and stays. Not noticed are other names of the file (hard links) on Windows, other computers that use
    /// the same network folder, and copies that a sync service keeps.
    ///
    /// A library cannot have a name that NightInk or SQLite uses for other files. For one that has such a name already,
    /// the error says how to rename it.
    ///
    /// A library of an older format is copied and upgraded first, which takes as long as making and checking a backup.
    /// See `Contents::old_copy`.
    pub fn open(path: &Path, wake: impl Fn() + Send + 'static) -> Result<(Store, Contents)> {
        Self::open_with_backup(path, wake, None)
    }

    pub(crate) fn open_with_backup(path: &Path, wake: impl Fn() + Send + 'static, desktop: Option<backup::DesktopBackup>) -> Result<(Store, Contents)> {
        exact_name(path)?;
        make_folder_of(path)?;
        file_name(path)?;
        let file = real_path(path).map_err(|e| Error { code: -7, message: format!("cannot look up {path:?}: {e}") })?;
        // From here on only the path that gets locked, so that a link which is switched meanwhile changes nothing.
        // Except on Windows: there `file` looks like \\?\C:\notes.db, and whether its SQLite takes that, also as a
        // file: address, has never been tried. It gets `path` as before, and could follow such a link elsewhere.
        let used = if cfg!(windows) { path } else { &file };
        check_name(&file)?;
        // Backup names are protected by their owning folder lock before any inspection.
        let backup = backup::lock_to_open(&file)?;
        let mut editor = file.clone().into_os_string();
        editor.push("-editor");
        let editor = PathBuf::from(editor);
        if !editor.exists() {
            // First, so that nothing is made next to a file that is not ours. If the lock file is there, somebody may
            // be writing, and then only the lock can tell.
            inspect_for(&file, Inspection::BeforeLock)?;
        }
        let editor = lock_editor(&file, &editor)?;
        let inspected = inspect_for(&file, Inspection::Locked { used, _editor: &editor })?;
        let open = |db: Db| {
            // FULL makes every commit wait until the data is really on the disk.
            db.exec("PRAGMA synchronous=FULL; PRAGMA foreign_keys=OFF; PRAGMA cache_size=-16000; PRAGMA wal_autocheckpoint=2000;")?;
            let old_copy = upgrade(&db, &STEPS, |version| backup::before_upgrade(&db, used, version, desktop))?;
            let read = || {
                let (created, next_id) = setup(&db)?;
                drop(backup);
                let (recovered_stroke, kept_draft) = recover_draft(&db)?;
                Ok(Contents { recovered_stroke, kept_draft, created, next_id, ..read_contents(&db)? })
            };
            let contents = read().map_err(|e| not_opened(e, &old_copy))?;
            let contents = Contents { old_copy, ..contents };
            let (tx, rx) = channel();
            let (etx, events) = channel();
            let waiting = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
            let count = waiting.clone();
            let thread = std::thread::Builder::new()
                .name("notes-saver".into())
                .spawn(move || {
                    let left = worker(db, rx, etx, wake, &count);
                    // Not before the worker has closed the database.
                    drop(editor);
                    left
                })
                .map_err(|e| Error { code: -4, message: e.to_string() })?;
            Ok((Store { desktop_backup: desktop, tx: Some(tx), events, thread: Some(thread), waiting, ticket: 0, path: used.into() }, contents))
        };
        match inspected {
            Inspected::Empty => open(Db::open(used)?),
            Inspected::Library => open(Db::open_existing(used)?),
            Inspected::Interrupted(bytes, copy) => {
                // FULL can consume the WAL even when opening fails. A retry may see no recovery at all.
                let db = Db::finish_checkpoint(used, bytes);
                let finished = db.is_ok();
                let (store, mut contents) = db.and_then(open)
                    .map_err(|e| checkpoint_open_error(e, used, &copy, finished))?;
                contents.checkpoint_copy = Some(copy);
                Ok((store, contents))
            }
        }
    }

    fn send(&self, r: Request) {
        if let Some(tx) = &self.tx {
            tx.send(r).expect("the saving thread stopped");
        }
    }
    pub fn save(&self, ops: Vec<Op>) {
        if !ops.is_empty() {
            self.waiting[0].fetch_add(ops.len(), Relaxed);
            self.waiting[1].fetch_add(ops.iter().map(estimated_op_bytes).sum(), Relaxed);
            self.send(Request::Save(ops));
        }
    }
    /// How many edits are not on disk yet, and roughly how many bytes of memory they take. They are never dropped to
    /// save memory, so if saving keeps failing the app should warn while there is still room. Answers at once.
    ///
    /// Edits that were refused for good are not counted here, although they are not on disk either: see
    /// `Event::Refused` and `take_refused`.
    pub fn waiting(&self) -> (usize, usize) {
        (self.waiting[0].load(Relaxed), self.waiting[1].load(Relaxed))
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
    /// Reload a recovered editor's model without resolving or reopening its path.
    pub(crate) fn read_live_contents(&self) -> Result<Contents> {
        let (reply, r) = channel();
        self.send(Request::ReadContents(reply));
        r.recv().unwrap_or_else(|_| Err(Error { code: -5, message: "the saving thread stopped".into() }))
    }
    pub(crate) fn apply_library(&self, plan: Arc<LibraryPlan>) -> LibraryWriteResult {
        self.library_request(|reply| Request::ApplyLibrary { plan, reply })
    }

    pub(crate) fn verify_library(&self, proof: Arc<LibraryProof>) -> LibraryWriteResult {
        self.library_request(|reply| Request::VerifyLibrary { proof, reply })
    }

    #[cfg(test)]
    pub(crate) fn apply_library_with_unreadable_commit(&self, plan: Arc<LibraryPlan>) -> LibraryWriteResult {
        self.library_request(|reply| Request::ApplyLibraryWithUnreadableCommit { plan, reply })
    }

    fn library_request(&self, request: impl FnOnce(Sender<LibraryWriteResult>) -> Request) -> LibraryWriteResult {
        let (reply, result) = channel();
        self.send(request(reply));
        result.recv().unwrap_or_else(|_| LibraryWriteResult::Uncertain {
            proof: None, why: "the saving thread stopped without an action disposition".into(),
        })
    }

    /// Never feed one gesture to save_in_order: its refusal recovery splits batches.
    pub(crate) fn atomic_ink(&self, ops: Vec<Op>, required: Vec<Op>) -> Result<bool> {
        let (reply, r) = channel();
        self.send(Request::AtomicInk { ops, required, reply });
        r.recv().unwrap_or_else(|_| Err(library_db_error("the saving thread stopped")))
    }

    /// After a drained barrier and collection of refusals, check only the non-refused final
    /// ink intents. The single editor owns all submissions between these ordered requests.
    pub(crate) fn confirm_ink(&self, intents: Vec<Op>) -> Result<Vec<Option<&'static str>>> {
        let (reply, r) = channel();
        self.send(Request::ConfirmInk { intents, reply });
        r.recv().unwrap_or_else(|_| Err(Error { code: -5, message: "the saving thread stopped".into() }))
    }
    #[cfg(test)]
    pub(crate) fn next_image_fault(&self, fault: ImageFault) { self.send(Request::NextImageFault(fault)); }

    pub(crate) fn image_edit(&self, ops: Vec<Op>) -> Result<bool> {
        let (reply, result) = channel();
        self.send(Request::ImageEdit { ops, reply });
        result.recv().unwrap_or_else(|_| Err(library_db_error("image save interrupted")))
    }

    pub(crate) fn picture(&self, id: Id, remaining: usize) -> Option<Arc<Picture>> {
        let (reply, result) = channel();
        self.send(Request::Picture { id, remaining, reply });
        result.recv().ok().flatten()
    }

    pub fn request_asset(&self, id: Id) {
        self.send(Request::Asset { id, reply: None });
    }
    pub fn read_asset(&self, id: Id) -> Option<Vec<u8>> {
        let (reply, r) = channel();
        self.send(Request::Asset { id, reply: Some(reply) });
        r.recv().ok().flatten()
    }
    /// The edits that the database refused for good. They are handed over once, and then no longer count.
    pub fn take_refused(&self) -> Vec<Refused> {
        self.take_indexed_refused().into_iter().map(|r| r.refusal).collect()
    }
    pub(crate) fn take_indexed_refused(&self) -> Vec<IndexedRefusal> {
        let (tx, rx) = channel();
        self.send(Request::TakeRefused(tx));
        rx.recv().unwrap_or_default()
    }
    /// Tries once more to write everything and stops. An error has the edits that are not on disk. Just dropping
    /// a Store also tries, but cannot tell.
    ///
    /// Can take a while: when another program has the library locked, every try to save takes SQLite's 3 s, and
    /// there may be several, for this and for each `flush` still in the queue. It always ends, because nothing is
    /// tried again without end.
    pub fn close(self) -> std::result::Result<(), Unsaved> {
        match self.close_with_positions() {
            Some(u) if u.waiting.is_empty() && u.refused.is_empty() => Ok(()),
            Some(u) => Err(Unsaved { waiting: u.waiting, refused: u.refused.into_iter().map(|r| r.refusal).collect(), why: u.why }),
            None => Err(Unsaved { why: "the saving thread had stopped, so the last edits may be lost".into(), ..Default::default() }),
        }
    }
    pub(crate) fn close_with_positions(mut self) -> Option<StoppedWrites> {
        self.stop()?.ok()
    }
    fn stop(&mut self) -> Option<std::thread::Result<StoppedWrites>> {
        self.tx = None;
        self.thread.take().map(|t| t.join())
    }
    /// Waits until everything so far is on disk. False if some of it is not, because it could not be written yet
    /// or because it was refused and nobody has called `take_refused`.
    pub fn flush(&self) -> bool {
        self.save_barrier() == Some((true, true))
    }
    pub(crate) fn save_barrier(&self) -> Option<(bool, bool)> {
        let (tx, rx) = channel();
        self.send(Request::Flush(tx));
        rx.recv().ok()
    }

}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Whether SQLite's extended code says that the data itself is not acceptable, so that trying again cannot help:
/// TOOBIG, MISMATCH, and of the broken constraints CHECK, NOTNULL and DATATYPE. The others, like UNIQUE or a
/// trigger's, depend on what else is in the library. The same goes for a draft that is not a stroke.
fn is_final(code: i32) -> bool {
    matches!(code, 18 | 20 | 275 | 1299 | 3091 | NOT_A_STROKE)
}

/// Estimated bytes per operation, shared by Store's waiting counters and Editor admission.
pub(crate) fn estimated_op_bytes(op: &Op) -> usize {
    let more = match op {
        Op::PutItem { item, .. } | Op::Draft { item, .. } => size_of::<Item>().saturating_add(match &item.body {
            Body::Ink(s) => size_of_val(&s.samples[..]) + item.shape.as_deref().map_or(0, size_of_val),
            Body::Unknown { data, .. } => data.len(),
            Body::Image { more, .. } => more.len(),
        }),
        Op::PutNode(n) => size_of::<Node>().saturating_add(n.name.len()).saturating_add(n.style.encode().len()),
        Op::PutSetting { key, value } => key.len().saturating_add(value.len()),
        Op::PutAsset { mime, data, .. } => mime.len().saturating_add(data.len()),
        Op::Purge(ids) => size_of_val(&ids[..]),
        Op::DeleteItem { .. } | Op::DeleteNode { .. } => 0,
    };
    size_of::<Op>().saturating_add(more)
}

/// Writes the edits in order, all together if possible. If the database refuses one, it is set aside and the others
/// are still written. Stops at any other error. Returns how many edits at the front are dealt with.
fn save_in_order(db: &Db, ops: &[Op], start: u64, refused: &mut Vec<IndexedRefusal>) -> (usize, Result<()>) {
    match db.transaction(|db| ops.iter().try_for_each(|o| save_one(db, o))) {
        Ok(()) => (ops.len(), Ok(())),
        Err(e) if !is_final(e.code) => (0, Err(e)),
        Err(e) if ops.len() == 1 => {
            refused.push(IndexedRefusal { index: start, refusal: Refused { op: ops[0].clone(), why: e.to_string() } });
            (1, Ok(()))
        }
        Err(_) => {
            let (a, b) = ops.split_at(ops.len() / 2);
            match save_in_order(db, a, start, refused) {
                (n, Ok(())) => {
                    let (m, r) = save_in_order(db, b, start + n as u64, refused);
                    (n + m, r)
                }
                stopped => stopped,
            }
        }
    }
}

fn worker(db: Db, rx: Receiver<Request>, tx: Sender<Event>, wake: impl Fn(), waiting: &[AtomicUsize; 2]) -> StoppedWrites {
    let emit = |e| {
        if tx.send(e).is_ok() {
            wake();
        }
    };
    let mut unsaved: Vec<Op> = vec![];
    let mut refused: Vec<IndexedRefusal> = vec![];
    let mut first_waiting = 0u64;
    let mut any_refused = false;
    #[cfg(test)]
    let mut next_image_fault = None;
    let mut why = String::new();
    let mut failing = false;
    let mut last_try = Instant::now();
    let mut opening: Option<Opening> = None;
    let mut held: Option<Request> = None;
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
                let _ = reply.send(read_full_page(&db, page));
            }
            Ok(Request::ReadSheet(node, reply)) => { let _ = reply.send(copy::Sheet::read(&db, *node, &mut copy::Budget::default())); }
            Ok(Request::ReadContents(reply)) => { let _ = reply.send(read_contents(&db)); }
            Ok(Request::ApplyLibrary { plan, reply }) => {
                let outcome = if unsaved.is_empty() && refused.is_empty() { apply_library_atomic(&db, &plan) }
                    else { LibraryWriteResult::NotCommitted { busy: true, why: "the earlier Store writes have not drained".into() } };
                let _ = reply.send(outcome);
            }
            #[cfg(test)]
            Ok(Request::ApplyLibraryWithUnreadableCommit { plan, reply }) => {
                assert!(unsaved.is_empty() && refused.is_empty());
                let outcome = apply_library_atomic_with(&db, &plan, |_, at| {
                    if at == AtomicBoundary::Committed { Err(library_db_error("synthetic readback fault")) } else { Ok(()) }
                });
                let _ = reply.send(outcome);
            }
            Ok(Request::VerifyLibrary { proof, reply }) => {
                let outcome = if unsaved.is_empty() && refused.is_empty() { read_library_proof(&db, proof) }
                    else { LibraryWriteResult::Uncertain { proof: Some(proof), why: "the writer is not at its action proof boundary".into() } };
                let _ = reply.send(outcome);
            }
            Ok(Request::AtomicInk { ops, required, reply }) => {
                let result = if unsaved.is_empty() && refused.is_empty() { save_atomic_ink(&db, &ops, &required) } else { Ok(false) };
                let _ = reply.send(result);
            }
            Ok(Request::ConfirmInk { intents, reply }) => {
                let verified = if unsaved.is_empty() && refused.is_empty() { confirm_ink_intents(&db, &intents) }
                    else { Err(Error { code: -8, message: "ink proof requires a drained saver and collected refusals".into() }) };
                let _ = reply.send(verified);
            }
            Ok(Request::Picture { id, remaining, reply }) => {
                let _ = reply.send(read_picture(&db, id, remaining));
            }
            #[cfg(test)]
            Ok(Request::NextImageFault(fault)) => next_image_fault = Some(fault),
            Ok(Request::ImageEdit { ops, reply }) => {
                // Unlike the streaming saver, never split a failed paste into individual ops.
                #[cfg(test)]
                let fault = next_image_fault.take();
                let result = if unsaved.is_empty() && refused.is_empty() {
                    save_image_edit(&db, ops, #[cfg(test)] fault)
                } else { Ok(false) };
                // Do not collect unreferenced assets on close after an uncertain edit.
                any_refused |= result.is_err();
                #[cfg(test)]
                if fault == Some(ImageFault::LostReply) {
                    assert!(matches!(result, Ok(true)));
                    any_refused = true;
                    continue;
                }
                any_refused |= reply.send(result).is_err();
            }
            Ok(Request::Asset { id, reply }) => {
                let data = (|| {
                    let mut st = db.prepare(READ_ASSET)?;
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
            Ok(Request::TakeRefused(r)) => drop(r.send(std::mem::take(&mut refused))),
            Err(_) => {}
        }
        if !unsaved.is_empty() && (save_now || last_try.elapsed() > Duration::from_millis(500)) {
            let before = refused.len();
            let (done, result) = save_in_order(&db, &unsaved, first_waiting, &mut refused);
            first_waiting += done as u64;
            waiting[1].fetch_sub(unsaved.drain(..done).map(|o| estimated_op_bytes(&o)).sum(), Relaxed);
            waiting[0].fetch_sub(done, Relaxed);
            // Counted from the end: with a locked library, trying alone takes seconds.
            last_try = Instant::now();
            if refused.len() > before {
                any_refused = true;
                why = refused.last().map(|r| r.refusal.why.clone()).unwrap_or_default();
                emit(Event::Refused(refused.len() - before, why.clone()));
            }
            match result {
                Ok(()) => {
                    if std::mem::take(&mut failing) {
                        emit(Event::SaveRecovered);
                    }
                }
                Err(e) => {
                    why = e.to_string();
                    if !std::mem::replace(&mut failing, true) {
                        emit(Event::SaveFailed(why.clone()));
                    }
                }
            }
        }
        if let Some(r) = flush {
            let _ = r.send((unsaved.is_empty(), refused.is_empty()));
        }
        if closing {
            if unsaved.is_empty() && !any_refused {
                // If it fails, the next time does it.
                let _ = drop_unused_assets(&db);
            }
            return StoppedWrites { waiting_start: first_waiting, waiting: unsaved, refused, why };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn atomic_two_row_fixture(perform: impl FnOnce(&Db, &LibraryPlan)) {
        use crate::library::{Library, LibraryAction};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
        }
        let t = loop {
            let p = std::env::temp_dir().join(format!("nightink-atomic-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
            match std::fs::create_dir(&p) {
                Ok(()) => break Fixture(p),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("synthetic action fixture: {e}"),
            }
        };
        let db = Db::open(&t.0.join("notes.db")).unwrap();
        db.exec(SCHEMA).unwrap();
        db.exec(SHAPES).unwrap();
        db.exec("INSERT INTO node VALUES
            (1,NULL,1,'Book',0,0,'AABBCC',1,1,NULL,''), (2,1,2,'Section',0,0,'AABBCC',1,1,NULL,''),
            (3,2,3,'First',0,0,'AABBCC',1,1,NULL,''), (4,2,3,'Next',1,0,'AABBCC',1,1,NULL,'')").unwrap();
        let mut library = Library::new(read_contents(&db).unwrap());
        let plan = library.plan(LibraryAction::SoftDelete { id: 3 }, Some(3), true).unwrap();
        perform(&db, &plan);
    }

    #[test]
    fn library_action_each_precommit_boundary_rolls_back_both_rows() {
        for fault in [AtomicBoundary::Prepared, AtomicBoundary::Written, AtomicBoundary::Validated] {
            atomic_two_row_fixture(|db, plan| {
                let result = apply_library_atomic_with(db, plan, |_, at| {
                    if at == fault { Err(library_db_error("synthetic action boundary failure")) } else { Ok(()) }
                });
                assert!(matches!(result, LibraryWriteResult::NotCommitted { busy: false, .. }));
                assert_eq!(db.int("SELECT deleted FROM node WHERE id=3", &[]).unwrap(), None);
                assert_eq!(db.int("SELECT count(*) FROM setting", &[]).unwrap(), Some(0));
            });
        }
    }

    #[test]
    fn library_action_commit_refusal_rolls_back_and_proof_detects_postcommit_drift() {
        atomic_two_row_fixture(|db, plan| {
            db.exec("PRAGMA foreign_keys=ON; DROP TABLE setting; CREATE TABLE allowed(value TEXT PRIMARY KEY);
                CREATE TABLE setting(key TEXT PRIMARY KEY,value TEXT NOT NULL REFERENCES allowed DEFERRABLE INITIALLY DEFERRED) WITHOUT ROWID").unwrap();
            let mut saw_staged = false;
            let result = apply_library_atomic_with(db, plan, |db, at| {
                if at == AtomicBoundary::Validated {
                    saw_staged = true;
                    assert!(db.int("SELECT deleted FROM node WHERE id=3", &[])?.is_some());
                    assert_eq!(db.int("SELECT count(*) FROM setting", &[])?, Some(1));
                }
                Ok(())
            });
            assert!(saw_staged);
            assert!(matches!(result, LibraryWriteResult::NotCommitted { busy: false, .. }));
            assert_eq!(db.int("SELECT deleted FROM node WHERE id=3", &[]).unwrap(), None);
            assert_eq!(db.int("SELECT count(*) FROM setting", &[]).unwrap(), Some(0));
        });
        atomic_two_row_fixture(|db, plan| {
            let result = apply_library_atomic_with(db, plan, |db, at| {
                if at == AtomicBoundary::Committed {
                    db.exec("UPDATE setting SET value='externally altered'")?;
                }
                Ok(())
            });
            let LibraryWriteResult::Uncertain { proof: Some(proof), .. } = result else { panic!("a wrong committed image was accepted"); };
            assert!(db.int("SELECT deleted FROM node WHERE id=3", &[]).unwrap().is_some());
            assert!(matches!(read_library_proof(db, proof.clone()), LibraryWriteResult::Uncertain { .. }));
            // Returning even the original before-image cannot negate a known successful COMMIT.
            db.exec("UPDATE node SET deleted=NULL,modified=1 WHERE id=3; DELETE FROM setting").unwrap();
            assert!(matches!(read_library_proof(db, proof), LibraryWriteResult::Uncertain { .. }));
            assert_eq!(db.int("SELECT count(*) FROM setting", &[]).unwrap(), Some(0));
        });
    }

    #[test]
    fn pageless_action_requires_absence_in_the_staged_and_committed_images() {
        use crate::library::{Library, LibraryAction, LibraryKind, Placement};
        for fault in [AtomicBoundary::Written, AtomicBoundary::Committed] {
            atomic_two_row_fixture(|db, _| {
                db.exec("UPDATE node SET deleted=123 WHERE kind=3").unwrap();
                let mut contents = read_contents(db).unwrap();
                contents.next_id = 20;
                let mut model = Library::new(contents);
                let plan = model.plan(LibraryAction::Create { kind: LibraryKind::Notebook, parent: None,
                    name: "Explicit, empty notebook".into(), placement: Placement::End }, None, false).unwrap();
                assert_eq!(plan.receipt.page, None);
                assert!(plan.settings.is_empty());
                let outcome = apply_library_atomic_with(db, &plan, |db, at| {
                    if at == fault { db.exec("UPDATE node SET deleted=NULL WHERE id=4")?; }
                    Ok(())
                });
                let v = |sql| db.int(sql, &[]).unwrap().unwrap();
                if fault == AtomicBoundary::Written {
                    assert!(matches!(outcome, LibraryWriteResult::NotCommitted { busy: false, .. }));
                    assert_eq!(v("SELECT count(*) FROM node WHERE id=20"), 0);
                    assert_eq!(v("SELECT deleted IS NULL FROM node WHERE id=4"), 0);
                } else {
                    let LibraryWriteResult::Uncertain { proof: Some(witness), .. } = outcome else { panic!("a stale None was acknowledged"); };
                    assert!(matches!(read_library_proof(db, witness), LibraryWriteResult::Uncertain { .. }));
                    assert_eq!(v("SELECT count(*) FROM node WHERE id=20"), 1);
                    assert_eq!(v("SELECT deleted IS NULL FROM node WHERE id=4"), 1);
                }
                assert_eq!(v("SELECT count(*) FROM setting"), 0);
            });
        }
    }

    #[test]
    fn shape_build36_reads_plain_v1_ink_and_invalidates_only_edited_parts() {
        use crate::ink::{Sample, Stroke};
        atomic_two_row_fixture(|db, _| {
            let form = ShapeForm { kind: 0, dashed: false, start: (20.,10.), end: (60.,10.), control: (0.5,0.5) };
            let s = Stroke { color: [3,5,7], highlighter: false, width_pt: 2.,
                samples: vec![Sample { x: 20., y: 10., p: 0.5 }, Sample { x: 60., y: 10., p: 0.5 }] };
            let item = Item::ink(90, 1, s.clone()).with_form(Some(form));
            put_item(db, 4, &item).unwrap();
            // Exactly the Build 36 SELECT and strict decoder: no new kind, flag,
            // suffix, or hidden stroke. The decoder still rejects trailing data.
            let mut rows = db.prepare(READ_ITEMS).unwrap();
            assert!(rows.next().unwrap());
            let mut bytes = rows.blob(7).to_vec();
            assert_eq!(rows.int(6), 1);
            assert_eq!(bytes, encode_ink(&s));
            assert_eq!(decode_ink(&bytes), Some(s.clone()));
            bytes.push(0);
            assert!(decode_ink(&bytes).is_none());
            let old = read_item(&mut rows);
            assert!(old.shape.is_none());
            assert_eq!(old.stroke(), Some(&s));
            assert!(!rows.next().unwrap());
            drop(rows);
            assert_eq!(read_full_page(db, 4).unwrap(), [item]);
            // Build 36's ordinary ink write does not touch the additional table.
            let moved = old.transformed(Xform::shift(4.,5.));
            put_item(db, 4, &moved).unwrap();
            assert_eq!(db.int("SELECT count(*) FROM shape_part", &[]).unwrap(), Some(1));
            assert_eq!(read_full_page(db, 4).unwrap(), [moved]);
            // Matching geometry without a descriptor (old pages) is never recognized.
            let plain = Item::ink(91,2,s);
            put_item(db, 4, &plain).unwrap();
            assert_eq!(read_full_page(db, 4).unwrap()[1], plain);
        });
    }

    #[test]
    fn full_page_reader_keeps_exact_bytes_even_for_text_with_nul() {
        atomic_two_row_fixture(|db, _| {
            db.exec("INSERT INTO item VALUES(90,4,99,1,0,0,10,10,0,NULL,1,CAST(X'6100C3A962' AS TEXT)),
                (91,4,98,2,0,0,10,10,0,NULL,1,X'FF00')").unwrap();
            // Legacy TEXT length sees only 'a'; the SQLite blob reader returns 5 bytes.
            assert_eq!(db.int("SELECT length(data) FROM item WHERE id=90", &[]).unwrap(), Some(1));
            let items = read_full_page(db, 4).unwrap();
            assert_eq!(items.len(), 2);
            assert!(matches!(&items[0].body, Body::Unknown { data, .. } if data == b"a\0\xC3\xA9b"));
            assert!(matches!(&items[1].body, Body::Unknown { data, .. } if data == b"\xFF\0"));
        });
    }

    #[test]
    fn the_longest_gap_is_found() {
        let gap = |used: &[Id]| longest_gap(10, 100, used.to_vec()).unwrap();
        assert_eq!(gap(&[]), (10, 90));
        assert_eq!(gap(&[12, 10, 12, 11]), (13, 87));
        assert_eq!(gap(&[99, 20]), (21, 78));
        assert_eq!(gap(&[99, 98, 30, 11]), (31, 67));
        let all: Vec<Id> = (10..100).collect();
        assert_eq!(gap(&all).1, 0);
        assert_eq!(gap(&all[1..]), (10, 1));
    }
}
