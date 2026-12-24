//! Daily copies of a library, in the folder `backups` next to it.
//!
//! A backup only ever counts, or is deleted, if it says itself that it was made from this library: it has the
//! library's identity and file name in it. Everything else in the folder is left alone.
//!
//! What a run that died has left behind is judged by its content, whoever made it. See `finish_others`.

use crate::lock::{preserve_set, try_lock, Lock};
use crate::sqlite::{exact_name, Arg, Db, Error, Result};
use crate::store::{check_name, check_reads, identity, inspect, owner, real_path, unix_ms, VERSION};
use crate::wal::{self, MAGIC};
use std::fs::{self, File};
use std::io::{self, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

const KEEP: usize = 7;
/// SQLite's code for a database that is not in order.
const DAMAGED: i32 = 11;
/// Locked while a backup is made in this folder, and while one is opened. Never read or written.
pub const LOCK_FILE: &str = "nightink-backup.lock";
/// A daily backup is called this, 14 digits and ".db".
const DAILY: &str = "notes";
/// The same for a copy that a run made before it died, and that a later one has finished. It can have notes that are
/// nowhere else, for instance if the library was replaced by an older backup since. It never counts as today's backup,
/// and takes no place of one: the newest seven of these stay too.
const RECOVERED: &str = "recovered";

fn error(message: String) -> Error {
    Error { code: -9, message }
}

fn failed<'a>(what: &'a str, path: &'a Path) -> impl FnOnce(io::Error) -> Error + 'a {
    move |e| error(format!("could not {what} {path:?}: {e}"))
}

/// Copies the whole library, at most once a day, and keeps the newest seven good copies. None if today's is there
/// already. After any error the older backups are all still there.
///
/// Only a copy that has been read from start to end and found whole counts, so this takes a while for a large
/// library: once a day it reads about eight times the library's size, and any other time once. Call it on a
/// thread of its own.
pub fn daily_backup(library: &Path) -> std::result::Result<Option<PathBuf>, String> {
    backup(library).map_err(|e| e.to_string())
}

fn backup(requested: &Path) -> Result<Option<PathBuf>> {
    // Validate the spelling before canonicalizing; use the resolved path for the source, its sidecars and both locks.
    exact_name(requested)?;
    let library = &real_path(requested).map_err(failed("look up", requested))?;
    check_name(library)?;
    if is_reserved_stage(library) {
        return Err(unfinished_error(library));
    }
    // Match Store's order: the owning folder first, then the nested destination. Both locks are nonblocking.
    // Backing up a published name must not race a sweep or an upgrade using that name.
    let _owning = lock_named_source(library)?;
    if !inspect(library)? {
        return Err(error(format!("there is no library at {library:?}")));
    }
    let dir = make_folder(library)?;
    let _lock = lock(&dir)?;
    let db = Db::open_existing(library)?;
    let source = Source { id: identity(&db)?, name: name_of(library)? };
    source.write_name(&db)?;
    let old = source.all_made(&dir, DAILY)?;
    let age = |p: &PathBuf| p.metadata().ok()?.modified().ok()?.elapsed().ok();
    let recent = |p: &PathBuf| age(p).is_some_and(|a| a < Duration::from_secs(20 * 3600));
    if old.iter().any(|p| recent(p) && source.check(p).is_ok()) {
        return Ok(None);
    }

    // Not before it is needed, because it reads those files from start to end. But before the new copy: it makes room,
    // and whatever happens to the new one, these are safe.
    finish_others(&dir)?;
    source.tidy(&source.all_made(&dir, RECOVERED)?, 0);
    let new = make(&db, &dir, DAILY, Some(&source))?;
    step("sync folder")?;
    sync_folder(&dir)?;
    // Only now is the new one certain to stay.
    source.tidy(&old, 1);
    Ok(Some(new))
}

/// A complete and checked copy of a library that is about to be upgraded from `version`. Its name is not that of a
/// daily backup, so it is never counted as one and never deleted. Writes nothing in the library.
///
/// While the lock is held, nobody else opens the copy. The folder is the one next to the library, so if that is a
/// backup itself, this is another lock than the one from `lock_to_open`. Nothing ever waits for either.
pub(crate) fn before_upgrade(db: &Db, library: &Path, version: i64) -> Result<(PathBuf, Lock)> {
    let dir = make_folder(library)?;
    let lock = lock(&dir)?;
    finish_others(&dir)?;
    let new = make(db, &dir, &before_upgrade_from(version), None)?;
    if let Err(e) = step("sync folder").and_then(|_| sync_folder(&dir)) {
        // There will be no upgrade, and the next try makes another one.
        let _ = fs::remove_file(&new);
        return Err(e);
    }
    Ok((new, lock))
}

/// The library's file name, as it is stored in its backups.
fn name_of(library: &Path) -> Result<Vec<u8>> {
    let name = library.file_name().ok_or_else(|| error(format!("{library:?} does not name a file")))?;
    Ok(exact_name(name.as_ref())?.into_bytes())
}

/// The folder for the backups of a library.
fn make_folder(library: &Path) -> Result<PathBuf> {
    let dir = library.with_file_name("backups");
    if !dir.is_dir() {
        match fs::create_dir(&dir) {
            // Another run was just ahead.
            Err(e) if e.kind() == ErrorKind::AlreadyExists && dir.is_dir() => {}
            r => r.map_err(failed("make the folder", &dir))?,
        }
        sync_folder(&library.with_file_name("."))?;
    }
    Ok(dir)
}

/// The files in a folder. Looks at the entries themselves: a link is not followed.
fn files_in(dir: &Path) -> Result<Vec<PathBuf>> {
    let all = fs::read_dir(dir).map_err(failed("read the folder", dir))?;
    Ok(all.filter_map(|e| e.ok()).filter(|e| e.file_type().is_ok_and(|t| t.is_file())).map(|e| e.path()).collect())
}

/// The library that is being backed up.
struct Source {
    id: String,
    /// A copy of the library file has the same `id`. If it has another name it gets backups of its own.
    name: Vec<u8>,
}

impl Source {
    /// Keeps the name in the library itself. So every copy has it from the first moment, and can be given its place also
    /// if the run dies before it is marked as a backup.
    fn write_name(&self, db: &Db) -> Result<()> {
        db.transaction(|db| {
            const SCHEMA: &str = "CREATE TABLE file_name(name BLOB NOT NULL)";
            let unknown = || error("the library has unrecognized file_name metadata; it was not changed".into());
            let mut object = db.prepare("SELECT type, sql FROM sqlite_master WHERE name='file_name' COLLATE NOCASE")?;
            if !object.next()? {
                drop(object);
                db.exec(SCHEMA)?;
                return db.run("INSERT INTO file_name VALUES(?)", &[Arg::Blob(&self.name)]);
            }
            if object.text(0) != "table" || object.text(1) != SCHEMA || object.next()?
                || db.int("SELECT 1 FROM sqlite_master WHERE tbl_name='file_name' COLLATE NOCASE AND type IN ('trigger','index')", &[])?.is_some()
            {
                return Err(unknown());
            }
            let mut rows = db.prepare("SELECT typeof(name), name FROM file_name")?;
            if !rows.next()? {
                drop(rows);
                return db.run("INSERT INTO file_name VALUES(?)", &[Arg::Blob(&self.name)]);
            }
            if rows.text(0) != "blob" { return Err(unknown()); }
            let same = rows.blob(1) == self.name;
            if rows.next()? { return Err(unknown()); }
            drop(rows);
            if !same {
                db.run("UPDATE file_name SET name=?", &[Arg::Blob(&self.name)])?;
            }
            Ok(())
        })
    }

    /// Whether `file` is a backup of this library. Reads it without changing it.
    fn made(&self, file: &Path) -> Result<bool> {
        // A stage or published candidate must be independent and quiescent before SQLite opens it.
        if standalone(file).is_none() || !inspect(file)? {
            return Ok(false);
        }
        let db = Db::open_unchanged(file)?;
        let mut st = db.prepare("SELECT 1 FROM identity WHERE id=? AND origin=? AND (SELECT count(*) FROM identity)=1")?;
        st.bind(&[self.id.as_str().into(), self.name.as_slice().into()])?;
        st.next()
    }

    /// This library's backups with such names, the oldest first.
    fn all_made(&self, dir: &Path, prefix: &str) -> Result<Vec<PathBuf>> {
        let mut all = files_in(dir)?;
        all.retain(|p| has_stamp(p, prefix) && self.made(p).unwrap_or(false));
        all.sort();
        Ok(all)
    }

    /// An error unless `file` is a complete library that says it came from this one.
    fn check(&self, file: &Path) -> Result<()> {
        if !self.made(file)? {
            return Err(error("the new backup is not a copy of this library".into()));
        }
        check_whole(file)
    }

    /// Deletes the oldest of these, unless that would leave fewer than seven good ones. There are `good` others.
    fn tidy(&self, old: &[PathBuf], mut good: usize) {
        if old.len() + good <= KEEP {
            return;
        }
        for p in old.iter().rev() {
            if good < KEEP {
                good += self.check(p).is_ok() as usize;
            } else if self.made(p).unwrap_or(false) {
                // Asked again, because somebody may have opened it during the copy. Our lock prevents that now.
                let _ = fs::remove_file(p);
            }
        }
    }
}

/// Makes a copy with a name that starts with `prefix`, and checks it. After an error there is none. Its name is not
/// certain to stay until the folder is synced. Only while `dir` is locked.
///
/// `of` is the library if it is a daily backup. A copy from before an upgrade never counts as one, so it is not marked.
fn make(db: &Db, dir: &Path, prefix: &str, of: Option<&Source>) -> Result<PathBuf> {
    let check = |file: &Path| of.map_or_else(|| check_whole(file), |s| s.check(file));
    let unfinished = reserve(dir, db)?;
    let made = step("copy").and_then(|_| {
        require_standalone(&unfinished)?;
        db.copy_to(&unfinished)?;
        if of.is_some() {
            mark(&unfinished)?;
        }
        step("check")?;
        check(&unfinished)?;
        step("sync")?;
        sync(&unfinished)?;
        publish(dir, &unfinished, prefix, now(), &check)
    });
    if made.is_err() {
        remove_unfinished(&unfinished);
    }
    made
}

/// Marks a complete copy as a backup of the library that it comes from.
fn mark(copy: &Path) -> Result<()> {
    require_standalone(copy)?;
    let db = Db::open_existing(copy)?;
    // Without a journal, because after a crash nobody could tell what the file is worth without playing that back. This
    // changes one value, and before and after it the copy is just as complete.
    db.exec("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; UPDATE identity SET origin=(SELECT name FROM file_name)")
}

/// An error unless `file` is a library that can be opened, with every byte in order.
fn check_whole(file: &Path) -> Result<()> {
    require_standalone(file)?;
    if !inspect(file)? {
        return Err(error("it is empty".into()));
    }
    let db = Db::open_unchanged(file)?;
    let found = text(&db, "PRAGMA integrity_check")?;
    if found != "ok" {
        return Err(Error { code: DAMAGED, message: format!("the new backup is damaged: {found}") });
    }
    check_reads(&db)
}

fn sync(file: &Path) -> Result<()> {
    require_standalone(file)?;
    // Writable, because Windows refuses to sync a file that is only open for reading.
    File::options().write(true).open(file).and_then(|f| f.sync_all()).map_err(failed("sync", file))
}

/// Gives the finished file its final name, which is one that nothing has yet, and never replaces a file. `first` is the
/// number that is tried first.
fn publish(dir: &Path, unfinished: &Path, prefix: &str, first: i64, check: &dyn Fn(&Path) -> Result<()>) -> Result<PathBuf> {
    step("publish")?;
    require_standalone(unfinished)?;
    for stamp in first..first + 1000 {
        let to = dir.join(format!("{prefix}-{stamp:014}.db"));
        // SQLite would take one of these for a part of the new file.
        if !no_sidecars(&to) {
            continue;
        }
        // A plain rename could replace a file, so this gives it a second name and then takes the first away.
        match link(unfinished, &to) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            // Some disks have no such links (exFAT, or Android's). There it is copied once more.
            Err(_) => match File::create_new(&to) {
                Ok(f) => {
                    if let Err(e) = copy_again(unfinished, f, &to, check) {
                        if standalone(&to).is_some() { let _ = fs::remove_file(&to); }
                        return Err(e);
                    }
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(failed("make", &to)(e)),
            },
        }
        // The destination must survive before we retire the staging name. A crash between these operations can
        // leave two hard-linked names; no sweep will open that inode through either name.
        sync_folder(dir)?;
        if no_sidecars(unfinished) {
            let _ = fs::remove_file(unfinished);
        }
        return Ok(to);
    }
    Err(error(format!("found no free name for a backup in {dir:?}")))
}

/// Fills `f`, the new file `to`. After a crash in here it is incomplete, does not pass `check` and never counts.
fn copy_again(from: &Path, mut f: File, to: &Path, check: &dyn Fn(&Path) -> Result<()>) -> Result<()> {
    step("copy again")?;
    require_standalone(from)?;
    require_standalone(to)?;
    File::open(from).and_then(|mut from| io::copy(&mut from, &mut f)).map_err(failed("fill", to))?;
    f.sync_all().map_err(failed("sync", to))?;
    drop(f);
    step("check again")?;
    check(to)
}

/// A missing sidecar is different from any entry or a failed lookup. Do not raw-probe the SHM (SQLite can hold
/// process-owned locks there). Even an empty stage can have independent or committed data under a sidecar name.
fn no_sidecars(file: &Path) -> bool {
    ["-wal", "-shm", "-journal", "-editor"].into_iter().all(|end| {
        with_end(file, end).symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound)
    })
}

fn standalone(file: &Path) -> Option<fs::Metadata> {
    if !no_sidecars(file) { return None; }
    wal::plain(file).ok().flatten()
}

fn require_standalone(file: &Path) -> Result<()> {
    standalone(file).map(|_| ()).ok_or_else(|| error(format!("cannot safely use {file:?} as a standalone backup")))
}

/// Cleanup never deletes a sidecar. In particular a failed removal cannot detach its journal from the stage.
fn remove_unfinished(file: &Path) {
    if standalone(file).is_some() {
        let _ = fs::remove_file(file);
    }
}

/// Only touch independent, unambiguous snapshots, under the folder lock. Keep every unexpected sidecar set intact,
/// including a VACUUM journal: its existence prevents us from deciding from just the main file what is committed.
fn finish_others(dir: &Path) -> Result<()> {
    for p in files_in(dir)?.iter().filter(|p| is_unfinished(p) && p.extension().is_some_and(|e| e == "part")) {
        let Some(m) = standalone(p) else { continue };
        if m.len() == 0 {
            remove_unfinished(p);
        } else {
            match check_whole(p) {
                Ok(()) => drop(finish(dir, p)),
                Err(e) if never_complete(p, e.code & 0xff == DAMAGED).unwrap_or(false) => remove_unfinished(p),
                Err(_) => {}
            }
        }
    }
    Ok(())
}

/// Publish a complete snapshot before retiring its original. Mark only a disposable copy, never the sole survivor.
fn finish(dir: &Path, unfinished: &Path) -> Result<()> {
    require_standalone(unfinished)?;
    let time = unfinished.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    let first = time.map_or(now(), |t| now().min(t.as_millis() as i64));
    let db = Db::open_unchanged(unfinished)?;
    let (_, version) = owner(&db)?;
    let marked = db.int("SELECT 1 FROM sqlite_master WHERE type='table' AND name='identity'", &[])?.is_some()
        && db.int("SELECT 1 FROM identity WHERE origin IS NOT NULL", &[])?.is_some();
    let can_be_marked = db.int("SELECT 1 FROM sqlite_master WHERE type='table' AND name='file_name'", &[])?.is_some();
    let prefix = if marked || version == VERSION { RECOVERED.into() } else { before_upgrade_from(version) };
    let rewrite = !marked && can_be_marked && version == VERSION;
    let copy = if rewrite { Some(reserve(dir, &db)?) } else { None };
    drop(db);
    let result = (|| {
        let ready = copy.as_deref().unwrap_or(unfinished);
        if copy.is_some() {
            require_standalone(unfinished)?;
            require_standalone(ready)?;
            fs::copy(unfinished, ready).map_err(failed("copy", unfinished))?;
            mark(ready)?;
            check_whole(ready)?;
        }
        // A peer can replace the stage only if it is independently valid, has no sidecars and is durable.
        for p in files_in(dir)?.iter().filter(|p| is_published(p)) {
            if same_bytes(p, ready).unwrap_or(false) && check_whole(p).is_ok() {
                sync(p)?;
                sync_folder(dir)?;
                remove_unfinished(ready);
                return Ok(());
            }
        }
        sync(ready)?;
        publish(dir, ready, &prefix, first, &check_whole)?;
        Ok(())
    })();
    if let Some(copy) = copy {
        remove_unfinished(&copy);
        if result.is_ok() { remove_unfinished(unfinished); }
    }
    result
}

fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    let (Some(am), Some(bm)) = (standalone(a), standalone(b)) else { return Ok(false) };
    if am.len() != bm.len() { return Ok(false); }
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut x, mut y) = (vec![], vec![]);
    loop {
        (x.clear(), y.clear());
        a.by_ref().take(1 << 16).read_to_end(&mut x)?;
        b.by_ref().take(1 << 16).read_to_end(&mut y)?;
        if x != y || x.is_empty() {
            return Ok(x == y);
        }
    }
}

/// Whether a copy was certainly never finished: SQLite writes its first page only at the end, and that says how many
/// pages there are. After a power cut there can also be holes. They count only if SQLite has found it `damaged`, since
/// a page of zeros can be a part of an image. For unfinished files only, which nobody can have open.
fn never_complete(file: &Path, damaged: bool) -> io::Result<bool> {
    let Some(m) = standalone(file) else { return Ok(false) };
    let len = m.len();
    let mut f = BufReader::new(File::open(file)?);
    let mut page = vec![];
    f.by_ref().take(100).read_to_end(&mut page)?;
    page.resize(100, 0);
    if page.iter().all(|b| *b == 0) {
        return Ok(true);
    }
    let number = |at: usize| u32::from_be_bytes(page[at..at + 4].try_into().unwrap()) as u64;
    let size = if page[16..18] == [0, 1] { 65536 } else { number(16) >> 16 };
    if !page.starts_with(MAGIC) || size < 512 {
        return Ok(false);
    }
    // The number of pages is only right if both of these are from the same change.
    if number(24) == number(92) && len < size * number(28) {
        return Ok(true);
    }
    f.read_exact(&mut vec![0; size as usize - 100])?;
    for at in (size..len).step_by(size as usize).filter(|_| damaged) {
        page.clear();
        f.by_ref().take(size).read_to_end(&mut page)?;
        // SQLite never uses the page at 1 GiB.
        if at != 1 << 30 && page.iter().all(|b| *b == 0) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// First column of the first row.
fn text(db: &Db, sql: &str) -> Result<String> {
    let mut st = db.prepare(sql)?;
    Ok(if st.next()? { st.text(0) } else { String::new() })
}

/// Exactly `prefix`, "-", 14 digits and ".db".
fn has_stamp(p: &Path, prefix: &str) -> bool {
    let stamp = p.file_name().and_then(|n| n.to_str()?.strip_prefix(prefix)?.strip_prefix('-')?.strip_suffix(".db"));
    stamp.is_some_and(|s| s.len() == 14 && s.bytes().all(|b| b.is_ascii_digit()))
}

/// Exactly "nightink-unfinished-", 32 hexadecimal digits and ".part", or SQLite's journal for such a file. Nothing
/// but `reserve` gives such names.
fn is_unfinished(p: &Path) -> bool {
    let id = p.file_name().and_then(|n| {
        let n = n.to_str()?;
        n.strip_suffix("-journal").unwrap_or(n).strip_prefix("nightink-unfinished-")?.strip_suffix(".part")
    });
    id.is_some_and(|s| s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// A case alias on Windows must not bypass refusal. The sweep still considers only the exact generated spelling.
fn is_reserved_stage(file: &Path) -> bool {
    if cfg!(windows) {
        return file.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            is_unfinished(Path::new(&n.trim_end_matches(['.', ' ']).to_ascii_lowercase()))
        });
    }
    is_unfinished(file)
}

/// Makes a new empty file for this run.
fn reserve(dir: &Path, db: &Db) -> Result<PathBuf> {
    step("reserve")?;
    let path = dir.join(format!("nightink-unfinished-{}.part", text(db, "SELECT lower(hex(randomblob(16)))")?));
    if !no_sidecars(&path) {
        return Err(error(format!("a sidecar is in the way of the new backup {path:?}")));
    }
    File::create_new(&path).map_err(failed("make", &path))?;
    Ok(path)
}

/// While this lasts, nobody else makes a backup in this folder or opens one that is in it.
fn lock(dir: &Path) -> Result<Lock> {
    let busy = || error(format!("a backup is being made or opened in {dir:?}, try again in a moment"));
    try_lock(&dir.join(LOCK_FILE)).map_err(error)?.ok_or_else(busy)
}

fn before_upgrade_from(version: i64) -> String {
    format!("before-upgrade-from-{version}")
}

/// The name that `before_upgrade` gives: the version, 14 digits and ".db".
fn is_from_before_upgrade(p: &Path) -> bool {
    let numbers = p.file_name().and_then(|n| n.to_str()?.strip_prefix("before-upgrade-from-")?.strip_suffix(".db")?.split_once('-'));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    numbers.is_some_and(|(version, stamp)| digits(version) && digits(stamp) && stamp.len() == 14)
}

fn is_published(file: &Path) -> bool {
    has_stamp(file, DAILY) || has_stamp(file, RECOVERED) || is_from_before_upgrade(file)
}

fn unfinished_error(file: &Path) -> Error {
    error(format!("{file:?} is an unfinished backup. A later backup or upgrade may publish a complete independent copy; \
        an unmarked older copy can be named before-upgrade-from-<version>-…. Ambiguous files and their sidecars are left \
        untouched, and a recent daily backup can delay the sweep. {}", preserve_set(file)))
}

fn lock_named_source(file: &Path) -> Result<Option<Lock>> {
    if !is_published(file) { return Ok(None); }
    let there = || match file.symlink_metadata() {
        Ok(m) if m.is_file() && m.len() > 0 => Ok(()),
        _ => Err(error(format!("there is no backup at {file:?}, and a new library cannot have the name of one"))),
    };
    there()?;
    let held = lock(file.parent().unwrap_or(file))?;
    there()?;
    Ok(Some(held))
}

/// Guard a published name before any inspection. A safely identifiable two-name publication can be resolved using
/// metadata only; an unexpected alias or a pair with any sidecars is left untouched and will be refused by inspect.
pub(crate) fn lock_to_open(file: &Path) -> Result<Option<Lock>> {
    if is_reserved_stage(file) { return Err(unfinished_error(file)); }
    let held = lock_named_source(file)?;
    #[cfg(unix)]
    if held.is_some() { remove_second_name(file.parent().unwrap_or(file), file)?; }
    Ok(held)
}

#[cfg(unix)]
fn remove_second_name(dir: &Path, file: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let this = file.symlink_metadata().map_err(failed("look at", file))?;
    if !this.is_file() || this.nlink() != 2 || !no_sidecars(file) { return Ok(()); }
    for p in files_in(dir)?.iter().filter(|p| is_unfinished(p) && p.extension().is_some_and(|e| e == "part")) {
        if no_sidecars(p) && p.symlink_metadata().is_ok_and(|m| m.is_file() && (m.dev(), m.ino(), m.nlink()) == (this.dev(), this.ino(), 2)) {
            sync_folder(dir)?;
            let _ = fs::remove_file(p);
            break;
        }
    }
    Ok(())
}

fn with_end(path: &Path, end: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(end);
    p.into()
}

fn link(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    if tests::NO_LINKS.get() {
        return Err(ErrorKind::Unsupported.into());
    }
    fs::hard_link(from, to)
}

/// Makes the names in a folder survive a power cut. Windows has no such call for a folder; NTFS keeps a journal.
fn sync_folder(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(dir).and_then(|f| f.sync_all()).map_err(failed("sync the folder", dir))?;
    let _ = dir;
    Ok(())
}

/// Does nothing, except in the unit tests, which use it to fail or to crash at this point.
pub(crate) fn step(_name: &str) -> Result<()> {
    #[cfg(test)]
    tests::at(_name)?;
    Ok(())
}

fn now() -> i64 {
    #[cfg(test)]
    if let Some(t) = tests::NOW.get() {
        return t;
    }
    unix_ms()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::time::SystemTime;

    /// All steps, and whether they are on a disk without hard links.
    const STEPS: [(&str, bool); 8] =
        [("reserve", false), ("copy", false), ("check", false), ("sync", false), ("publish", false), ("copy again", true), ("check again", true), ("sync folder", false)];

    thread_local! {
        /// The step to stop at, and whether to crash there or to fail.
        static STOP: Cell<Option<(&'static str, bool)>> = const { Cell::new(None) };
        /// The code of the error it fails with.
        static CODE: Cell<i32> = const { Cell::new(-9) };
        /// Something else that happens just before this step.
        static MEANWHILE: RefCell<Option<(&'static str, Box<dyn FnOnce()>)>> = const { RefCell::new(None) };
        /// As on a disk that has no hard links.
        pub static NO_LINKS: Cell<bool> = const { Cell::new(false) };
        /// The time for the names of copies, if it is not the real one.
        pub static NOW: Cell<Option<i64>> = const { Cell::new(None) };
    }

    pub fn at(name: &str) -> Result<()> {
        if let Some((_, f)) = MEANWHILE.with_borrow_mut(|m| m.take_if(|m| m.0 == name)) {
            f();
        }
        match STOP.get() {
            Some((n, true)) if n == name => panic!("crashed on purpose at {name}"),
            Some((n, false)) if n == name => Err(Error { code: CODE.get(), message: format!("failed on purpose at {name}") }),
            _ => Ok(()),
        }
    }

    /// A folder for one test. Removes it, also when the test fails.
    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            if let Err(e) = fs::remove_dir_all(&self.0) {
                eprintln!("could not remove {:?}: {e}", self.0);
            }
        }
    }

    fn temp(name: &str) -> Temp {
        let all = std::path::absolute(std::env::temp_dir()).unwrap();
        fs::create_dir_all(&all).unwrap();
        for k in 0.. {
            let dir = all.join(format!("nightink-unit-{}-{k}-{name}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Temp(dir),
                // Not made by this test, so not its to remove.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => panic!("could not make {dir:?}: {e}"),
            }
        }
        unreachable!()
    }

    /// A folder with a library in it, and six old backups of that library plus one more.
    fn library(name: &str) -> (Temp, PathBuf, BTreeSet<OsString>) {
        let t = temp(name);
        let path = t.0.join("notes.db");
        assert!(Store::open(&path, || {}).unwrap().0.close().is_ok());
        let first = daily_backup(&path).unwrap().unwrap();
        for k in 1..=6 {
            fs::copy(&first, first.with_file_name(format!("notes-{k:014}.db"))).unwrap();
        }
        make_old(&t.0.join("backups"));
        let old = names(&t);
        assert_eq!(old.len(), 7);
        (t, path, old)
    }

    fn make_old(dir: &Path) {
        for f in fs::read_dir(dir).unwrap() {
            let f = File::options().write(true).open(f.unwrap().path()).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(48 * 3600)).unwrap();
        }
    }

    fn names(t: &Temp) -> BTreeSet<OsString> {
        let mut n: BTreeSet<_> = fs::read_dir(t.0.join("backups")).unwrap().map(|f| f.unwrap().file_name()).collect();
        assert!(n.remove(&OsString::from(LOCK_FILE)));
        n
    }

    /// After whatever went wrong, the next run works, replaces the oldest and leaves nothing unfinished.
    fn works_again(t: &Temp, path: &Path, before: &BTreeSet<OsString>) {
        make_old(&t.0.join("backups"));
        let new = daily_backup(path).unwrap().expect("a new backup");
        let mut want: Vec<OsString> = before.iter().cloned().chain([new.file_name().unwrap().to_owned()]).collect();
        want.sort();
        assert_eq!(names(t), want.split_off(want.len() - KEEP).into_iter().collect());
        assert_eq!(daily_backup(path).unwrap(), None);
    }

    #[test]
    fn old_backups_survive_a_failure_at_every_step() {
        for (name, no_links) in STEPS {
            NO_LINKS.set(no_links);
            let (t, path, old) = library(&format!("fail-{}", name.replace(' ', "-")));
            STOP.set(Some((name, false)));
            let e = daily_backup(&path);
            STOP.set(None);
            NO_LINKS.set(false);
            assert!(e.unwrap_err().contains("failed on purpose"), "{name}");
            let now = names(&t);
            assert!(now.is_superset(&old), "{name}: {now:?}");
            // At the last step the new one has its name already. It is complete, so it stays.
            assert_eq!(now.len(), old.len() + (name == "sync folder") as usize, "{name}: {now:?}");
            works_again(&t, &path, &now);
        }
    }

    #[test]
    fn old_backups_survive_a_crash_at_every_step_and_leftovers_go() {
        for (name, no_links) in STEPS {
            NO_LINKS.set(no_links);
            let (t, path, old) = library(&format!("crash-{}", name.replace(' ', "-")));
            STOP.set(Some((name, true)));
            let r = std::panic::catch_unwind(|| daily_backup(&path));
            STOP.set(None);
            NO_LINKS.set(false);
            assert!(r.is_err(), "{name}");
            let now = names(&t);
            assert!(now.is_superset(&old), "{name}: {now:?}");
            let left: Vec<_> = now.iter().filter(|n| is_unfinished(Path::new(n))).collect();
            assert_eq!(left.len(), !["reserve", "sync folder"].contains(&name) as usize, "{name}: {now:?}");
            let mut kept: BTreeSet<_> = now.iter().filter(|n| !left.contains(n)).cloned().collect();
            if name == "copy again" {
                // Its name is taken, but it is empty. That is no backup, so it does not count and is left alone.
                let empty = kept.pop_last().unwrap();
                assert_eq!(kept, old);
                assert_eq!(fs::read(t.0.join("backups").join(&empty)).unwrap(), b"");
                assert!(daily_backup(&path).unwrap().is_some(), "nor does it count as today's");
                assert!(names(&t).contains(&empty));
                continue;
            }
            works_again(&t, &path, &kept);
        }
    }

    /// Runs `f`, which crashes at this step.
    fn crash<T>(step: &'static str, f: impl FnOnce() -> T) {
        STOP.set(Some((step, true)));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        STOP.set(None);
        assert!(r.is_err(), "{step}");
    }

    /// The unfinished files next to a library, without journals.
    fn unfinished(library: &Path) -> Vec<PathBuf> {
        let all = files_in(&library.with_file_name("backups")).unwrap();
        all.into_iter().filter(|p| is_unfinished(p) && p.extension() == Some("part".as_ref())).collect()
    }

    /// SQLite's journal for a file that had so many pages before the change that is going on.
    fn journal(pages: u8) -> Vec<u8> {
        let mut j = vec![0; 512];
        j[..8].copy_from_slice(&[0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]);
        j[19] = pages;
        j
    }

    fn write(library: &Path, value: &str) {
        let (s, _) = Store::open(library, || {}).unwrap();
        s.save(vec![crate::store::Op::PutSetting { key: "mine".into(), value: value.into() }]);
        s.close().unwrap();
    }

    /// The finished copies next to a library that have this in them.
    fn copies_with(library: &Path, value: &str) -> Vec<PathBuf> {
        let mut all = files_in(&library.with_file_name("backups")).unwrap();
        all.retain(|p| !is_unfinished(p) && p.extension() == Some("db".as_ref()) && Db::open_unchanged(p).and_then(|db| text(&db, "SELECT value FROM setting WHERE key='mine'")).is_ok_and(|v| v == value));
        all
    }

    fn replace(library: &Path, by: &Path) {
        fs::remove_file(library).unwrap();
        fs::copy(by, library).unwrap();
    }

    /// Where a run can die with a complete copy that has no name yet, and whether that is on a disk without hard links.
    /// (At the last one it has a name too, so there it is an ordinary backup already.)
    const COMPLETE: [(&str, bool); 5] = [("check", false), ("sync", false), ("publish", false), ("copy again", true), ("check again", true)];

    #[test]
    fn only_one_run_at_a_time_and_unfinished_files_are_judged_by_their_content() {
        let (t, path, mut names_left) = library("lock");
        let dir = t.0.join("backups");
        let whole = fs::read(dir.join(names_left.first().unwrap())).unwrap();
        let with = |f: &dyn Fn(&mut Vec<u8>)| {
            let mut b = whole.clone();
            f(&mut b);
            b
        };
        let part = |k: usize| format!("nightink-unfinished-{k:032x}.part");
        let never_complete = [
            vec![],
            with(&|b| b.truncate(whole.len() - 4096)),
            with(&|b| b.truncate(5000)),
            with(&|b| b[..4096].fill(0)),
            with(&|b| b[8192..12288].fill(0)),
        ];
        for (k, bytes) in never_complete.iter().enumerate() {
            fs::write(dir.join(part(k)), bytes).unwrap();
            // These are demonstrably incomplete independent stages, not parts of a journal set.
        }
        // Nobody can tell what these are. The last two are only called something similar.
        let newer = t.0.join("newer");
        fs::write(&newer, &whole).unwrap();
        Db::open(&newer).unwrap().exec("PRAGMA user_version=99").unwrap();
        let uncertain = [
            (part(10), b"not ours".to_vec()),
            (part(11), with(&|b| b[8192..12288].fill(0xff))),
            (part(12), fs::read(&newer).unwrap()),
            (part(13), with(&|b| b.truncate(5000))),
            (part(13) + "-journal", journal(3)),
            (part(14), vec![]),
            (part(14) + "-journal", journal(0)),
            (part(10) + "s", vec![]),
            (format!("unfinished-{:032}.part", 1), vec![]),
        ];
        for (n, bytes) in &uncertain {
            fs::write(dir.join(n), bytes).unwrap();
        }
        fs::create_dir(dir.join(part(15))).unwrap();
        let before = names(&t);
        let other = lock(&dir).unwrap();
        assert!(daily_backup(&path).unwrap_err().contains("try again"));
        drop(other);
        fs::write(dir.join(LOCK_FILE), "somebody's text").unwrap();
        assert!(daily_backup(&path).unwrap_err().contains("in the way"));
        assert_eq!(fs::read(dir.join(LOCK_FILE)).unwrap(), b"somebody's text");
        fs::write(dir.join(LOCK_FILE), "").unwrap();
        assert_eq!(names(&t), before);
        let new = daily_backup(&path).unwrap().unwrap();
        names_left.pop_first();
        names_left.extend(uncertain.iter().map(|u| OsString::from(&u.0)).chain([part(15).into(), new.file_name().unwrap().to_owned()]));
        assert_eq!(names(&t), names_left);
        assert!(uncertain.iter().all(|(n, bytes)| fs::read(dir.join(n)).unwrap() == *bytes));
    }

    #[test]
    fn byte_identical_published_peer_with_sidecars_is_not_a_duplicate() {
        let t = temp("peer-sidecars");
        let library = t.0.join("notes.db");
        write(&library, "unique");
        let peer = daily_backup(&library).unwrap().unwrap();
        let dir = peer.parent().unwrap();
        let stage = dir.join(format!("nightink-unfinished-{:032x}.part", 29));
        let original = fs::read(&peer).unwrap();
        fs::copy(&peer, &stage).unwrap();
        let sidecars = ["-wal", "-shm", "-journal"].map(|s| with_end(&peer, s));
        for p in &sidecars { fs::write(p, b"independent or ambiguous").unwrap(); }
        finish_others(dir).unwrap();
        assert!(!stage.exists());
        let found: Vec<_> = files_in(dir).unwrap().into_iter().filter(|p| has_stamp(p, RECOVERED)).collect();
        assert_eq!(found.len(), 1);
        assert_eq!(fs::read(&found[0]).unwrap(), original);
        assert_eq!(fs::read(&peer).unwrap(), original);
        assert!(sidecars.iter().all(|p| fs::read(p).unwrap() == b"independent or ambiguous"));
    }

    /// The crash came when the copy was complete. Then an older backup took the library's place, which has the same
    /// identity and name.
    #[test]
    fn a_complete_copy_that_a_crash_left_is_never_lost() {
        for (k, ((step, no_links), fails)) in COMPLETE[..4].iter().flat_map(|c| [(*c, None), (*c, Some("reserve")), (*c, Some("publish")), (*c, Some("sync folder"))]).enumerate() {
            let t = temp(&format!("unique{k}"));
            let (path, dir) = (t.0.join("notes.db"), t.0.join("backups"));
            write(&path, "yesterday");
            let yesterday = daily_backup(&path).unwrap().unwrap();
            make_old(&dir);
            write(&path, "unique");
            NO_LINKS.set(no_links);
            crash(step, || daily_backup(&path));
            assert_eq!(unfinished(&path).len(), 1);
            if k % 2 == 0 {
                // The copy is complete, but the origin mark has not been written. It is independent, so recovery
                // can mark a *new* copy and publish that without modifying the only surviving stage.
                let left = &unfinished(&path)[0];
                Db::open(left).unwrap().exec("UPDATE identity SET origin=NULL").unwrap();
                let bytes = fs::read(left).unwrap();
                STOP.set(Some(("publish", false)));
                assert!(finish(&dir, left).is_err());
                STOP.set(None);
                assert_eq!(fs::read(left).unwrap(), bytes);
            }
            replace(&path, &yesterday);
            write(&path, "restored");
            if let Some(at) = fails {
                STOP.set(Some((at, false)));
                assert!(daily_backup(&path).unwrap_err().contains("on purpose"), "{step}, {at}");
                STOP.set(None);
                assert_eq!(copies_with(&path, "unique").len() + unfinished(&path).len(), 1, "{step}, {at}");
            }
            // It never counts as the backup of today, and none is put off.
            if fails != Some("sync folder") {
                let new = daily_backup(&path).unwrap().expect("a backup of today");
                assert_eq!(copies_with(&path, "restored"), [new], "{step}, {fails:?}");
            }
            NO_LINKS.set(false);
            assert_eq!(daily_backup(&path).unwrap(), None);
            assert!(unfinished(&path).is_empty());
            // It stays, whatever happens on the next days, and can be opened.
            for _ in 0..9 {
                make_old(&dir);
                daily_backup(&path).unwrap().unwrap();
            }
            let found = copies_with(&path, "unique");
            assert!(found.len() == 1 && has_stamp(&found[0], RECOVERED), "{step}, {fails:?}: {found:?}");
            // Without hard links, one that was cut off has a name as well.
            assert_eq!(files_in(&dir).unwrap().iter().filter(|p| has_stamp(p, DAILY) && p.metadata().unwrap().len() > 0).count(), KEEP);
            assert_eq!(Store::open(&found[0], || {}).unwrap().1.settings["mine"], "unique");
        }
    }

    /// The same before an upgrade. Libraries of the first format have no identity, and may have no notebook either.
    #[test]
    fn a_complete_copy_from_before_an_upgrade_is_never_lost() {
        for (k, (step, no_links)) in COMPLETE.into_iter().chain([("sync folder", false), ("upgrade", false)]).enumerate() {
            for notebook in [false, true] {
                for fails in [None, Some("reserve"), Some("publish")] {
                    let t = temp(&format!("unique-first{k}"));
                    let (_, path) = first_format(&t);
                    let set = |value: &str| Db::open(&path).unwrap().exec(&format!("UPDATE setting SET value='{value}' WHERE key='mine'")).unwrap();
                    if notebook {
                        Db::open(&path).unwrap().exec("INSERT INTO node VALUES(1,NULL,0,'n',0,0,'',1000,0,NULL,'')").unwrap();
                    }
                    let older = t.0.join("older");
                    set("older");
                    fs::copy(&path, &older).unwrap();
                    set("unique");
                    NO_LINKS.set(no_links);
                    crash(step, || Store::open(&path, || {}));
                    for end in ["-wal", "-shm"] {
                        let _ = fs::remove_file(with_end(&path, end));
                    }
                    replace(&path, &older);
                    if let Some(at) = fails {
                        STOP.set(Some((at, false)));
                        assert!(Store::open(&path, || {}).is_err());
                        STOP.set(None);
                        assert_eq!(copies_with(&path, "unique").len() + unfinished(&path).len(), 1, "{step}, {at}");
                    }
                    let (s, c) = Store::open(&path, || {}).unwrap();
                    NO_LINKS.set(false);
                    s.close().unwrap();
                    assert_eq!(copies_with(&path, "older"), [c.old_copy.unwrap()]);
                    for _ in 0..9 {
                        make_old(&t.0.join("in/backups"));
                        daily_backup(&path).unwrap().unwrap();
                    }
                    assert!(unfinished(&path).is_empty());
                    let found = copies_with(&path, "unique");
                    assert!(found.len() == 1 && is_from_before_upgrade(&found[0]), "{step}, {fails:?}: {found:?}");
                    assert_eq!(version(&found[0]), 1);
                }
            }
        }
    }

    #[test]
    fn copies_of_other_libraries_are_finished_too() {
        for (k, (step, no_links)) in COMPLETE.into_iter().enumerate() {
            let t = temp(&format!("others{k}"));
            let (a, b) = (t.0.join("notes.db"), t.0.join("other.db"));
            write(&a, "mine");
            write(&b, "other");
            NO_LINKS.set(no_links);
            crash(step, || daily_backup(&a));
            NO_LINKS.set(false);
            // The library is lost, and a new one has its name.
            fs::remove_file(&a).unwrap();
            write(&a, "new");
            daily_backup(&b).unwrap().unwrap();
            assert!(unfinished(&a).is_empty());
            for _ in 0..9 {
                make_old(&t.0.join("backups"));
                daily_backup(&a).unwrap().unwrap();
                daily_backup(&b).unwrap().unwrap();
            }
            let found = copies_with(&a, "mine");
            assert!(found.len() == 1 && has_stamp(&found[0], if step == "check again" { DAILY } else { RECOVERED }), "{step}: {found:?}");
        }
    }

    #[test]
    fn many_crashes_do_not_fill_the_disk() {
        let (t, path, old) = library("many");
        let dir = t.0.join("backups");
        // The same notes each time: one copy is enough, and here a finished one is there already.
        for (step, _) in COMPLETE.into_iter().chain(STEPS) {
            make_old(&dir);
            if !["copy again", "check again", "sync folder"].contains(&step) {
                crash(step, || daily_backup(&path));
                assert!(names(&t).is_superset(&old) && names(&t).len() <= old.len() + 1, "{step}: {:?}", names(&t));
            }
        }
        // Others each time.
        for k in 0..KEEP + 4 {
            write(&path, &k.to_string());
            crash("sync", || daily_backup(&path));
        }
        daily_backup(&path).unwrap().unwrap();
        assert!(unfinished(&path).is_empty());
        let all = names(&t);
        let count = |prefix| all.iter().filter(|n| has_stamp(Path::new(n), prefix)).count();
        assert_eq!((count(DAILY), count(RECOVERED), all.len()), (KEEP, KEEP, 2 * KEEP), "{all:?}");
        assert!(copies_with(&path, "0").is_empty() && !copies_with(&path, "4").is_empty());
        // And upgrades that never get as far as giving their copy a name.
        let (_, path) = first_format(&t);
        for step in ["check", "sync", "publish", "check", "sync"] {
            crash(step, || Store::open(&path, || {}));
            assert!(copies(&t.0.join("in")).len() <= 2, "{step}: {:?}", copies(&t.0.join("in")));
        }
    }

    #[test]
    fn a_backup_opened_during_the_copy_is_not_deleted() {
        for (k, name) in ["locked", "behind"].into_iter().enumerate() {
            let (t, path, old) = library(name);
            let oldest = t.0.join("backups").join(old.first().unwrap());
            let o = oldest.clone();
            let edit = || vec![crate::store::Op::PutSetting { key: "mine".into(), value: "new".into() }];
            // By now the run has chosen which backups are old.
            let meanwhile = move || {
                if k == 0 {
                    let e = Store::open(&o, || {}).err().expect("it could be deleted while it is being opened");
                    assert!(e.message.contains("try again"), "{e}");
                } else {
                    // As if the lock did not work, which some network disks have.
                    Db::open(&o).unwrap().exec("UPDATE identity SET origin=NULL; INSERT INTO setting VALUES('mine','new')").unwrap();
                }
            };
            MEANWHILE.set(Some(("copy", Box::new(meanwhile))));
            daily_backup(&path).unwrap().unwrap();
            assert_eq!(oldest.exists(), k == 1);
            // After the run it can be opened, and then it is never deleted.
            let next = t.0.join("backups").join(old.iter().nth(1).unwrap());
            let (s, _) = Store::open(&next, || {}).unwrap();
            s.save(edit());
            s.close().unwrap();
            for _ in 0..3 {
                make_old(&t.0.join("backups"));
                daily_backup(&path).unwrap().unwrap();
            }
            assert_eq!(Store::open(&next, || {}).unwrap().1.settings["mine"], "new");
        }
    }

    #[test]
    fn a_damaged_backup_does_not_count() {
        let (t, path, old) = library("damaged");
        let dir = t.0.join("backups");
        let paths: Vec<_> = old.iter().map(|n| dir.join(n)).collect();
        // All seven are ours by their identity. The two newest are damaged where only a full check looks, and one of
        // them is from today.
        for p in &paths[5..] {
            damage_quietly(p);
        }
        fs::copy(&paths[6], dir.join("today")).unwrap();
        fs::rename(dir.join("today"), &paths[6]).unwrap();
        let new = daily_backup(&path).unwrap().expect("a damaged one is not today's backup");
        assert!(paths.iter().chain([&new]).all(|p| p.exists()), "six good ones are not too many");
        make_old(&dir);
        daily_backup(&path).unwrap().unwrap();
        assert!(paths[0].exists());
        make_old(&dir);
        daily_backup(&path).unwrap().unwrap();
        assert_eq!(paths.iter().map(|p| p.exists()).collect::<Vec<_>>(), [false, true, true, true, true, true, true]);
    }

    /// Changes one number in an index that nothing reads when a library is opened.
    fn damage_quietly(file: &Path) {
        let index = Db::open_unchanged(file).unwrap().int("SELECT rootpage FROM sqlite_master WHERE name='item_asset'", &[]).unwrap().unwrap();
        let mut bytes = fs::read(file).unwrap();
        bytes[(index as usize - 1) * 4096 + 4] += 9; // The number of entries.
        fs::write(file, bytes).unwrap();
    }

    #[test]
    fn a_damaged_or_strange_copy_does_not_pass_the_check() {
        let (t, path, old) = library("check");
        let db = Db::open_existing(&path).unwrap();
        let source = Source { id: identity(&db).unwrap(), name: b"./notes.db".to_vec() };
        let good = t.0.join("backups").join(old.last().unwrap());
        source.check(&good).unwrap();
        let copy = t.0.join("copy.db");
        let bytes = fs::read(&good).unwrap();
        let mut hole = bytes.clone();
        hole[4096..8192].fill(0xff);
        fs::write(&copy, &bytes).unwrap();
        damage_quietly(&copy);
        let quiet = fs::read(&copy).unwrap();
        for bad in [&bytes[..bytes.len() / 2], &hole, &quiet, b"", b"no database"] {
            fs::write(&copy, bad).unwrap();
            assert!(source.check(&copy).is_err());
        }
        for sql in ["INSERT INTO identity SELECT * FROM identity", "ALTER TABLE item DROP COLUMN z", "DROP TABLE kept_draft"] {
            fs::write(&copy, &bytes).unwrap();
            Db::open(&copy).unwrap().exec(sql).unwrap();
            assert!(source.check(&copy).is_err(), "{sql}");
        }
        for sql in ["INSERT INTO identity(id) VALUES('x')", "UPDATE identity SET id='short'"] {
            db.exec("SAVEPOINT s").unwrap();
            db.exec(sql).unwrap();
            db.exec("RELEASE s").unwrap();
            assert!(daily_backup(&path).unwrap_err().contains("identity is damaged"), "{sql}");
            db.exec("DELETE FROM identity WHERE id='x'").unwrap();
        }
        assert!(source.check(&path).is_err(), "the library itself is not a backup");
        for (id, name) in [("other", &b"./notes.db"[..]), (&source.id, b"./other.db")] {
            assert!(!Source { id: id.into(), name: name.into() }.made(&good).unwrap());
        }
        assert_eq!(fs::read(&good).unwrap(), bytes, "looking changes nothing");
    }

    #[test]
    fn without_hard_links_it_is_copied_and_nothing_is_replaced() {
        let (t, path, old) = library("no-links");
        NO_LINKS.set(true);
        let new = daily_backup(&path);
        let again = daily_backup(&path);
        NO_LINKS.set(false);
        let new = new.unwrap().unwrap();
        assert_eq!(again.unwrap(), None);
        let mut want: BTreeSet<_> = old.into_iter().skip(1).collect();
        want.insert(new.file_name().unwrap().to_owned());
        assert_eq!(names(&t), want);

        // The second copy goes wrong. It has the highest name.
        let dir = t.0.join("backups");
        make_old(&dir);
        let d = dir.clone();
        MEANWHILE.set(Some(("check again", Box::new(move || damage_quietly(files_in(&d).unwrap().iter().filter(|p| has_stamp(p, DAILY)).max().unwrap())))));
        NO_LINKS.set(true);
        let bad = daily_backup(&path);
        NO_LINKS.set(false);
        assert!(bad.unwrap_err().contains("damaged"));
        assert_eq!(names(&t), want);
    }

    #[test]
    fn publishing_never_replaces_a_file() {
        let (t, path, _) = library("taken");
        let db = Db::open_existing(&path).unwrap();
        let source = Source { id: identity(&db).unwrap(), name: b"./notes.db".to_vec() };
        for no_links in [false, true] {
            let dir = t.0.join(format!("taken-{no_links}"));
            fs::create_dir(&dir).unwrap();
            let unfinished = reserve(&dir, &db).unwrap();
            db.copy_to(&unfinished).unwrap();
            mark(&unfinished).unwrap();
            // Every name for the next moments is taken.
            let now = unix_ms();
            let taken: Vec<_> = (now..now + 500).map(|k| dir.join(format!("notes-{k:014}.db"))).collect();
            taken.iter().for_each(|p| fs::write(p, "theirs").unwrap());
            NO_LINKS.set(no_links);
            let new = publish(&dir, &unfinished, DAILY, unix_ms(), &|p| source.check(p));
            NO_LINKS.set(false);
            let new = new.unwrap();
            source.check(&new).unwrap();
            assert!(!taken.contains(&new));
            assert!(taken.iter().all(|p| fs::read(p).unwrap() == b"theirs"));
            assert!(!unfinished.exists());
        }
    }

    #[test]
    fn a_file_that_was_replaced_after_the_first_look_gets_no_identity() {
        let t = temp("replaced");
        for (k, sql) in ["CREATE TABLE x(a)", "PRAGMA application_id=0x4E494E4B; PRAGMA user_version=99; CREATE TABLE x(a)", ""].into_iter().enumerate() {
            let path = t.0.join(k.to_string());
            Db::open(&path).unwrap().exec(sql).unwrap();
            let before = fs::read(&path).unwrap();
            assert!(identity(&Db::open_existing(&path).unwrap()).is_err());
            assert_eq!(fs::read(&path).unwrap(), before);
        }
    }

    /// Copies a folder as it is at this moment, as if the program had been killed.
    fn copy_folder(from: &Path, to: &Path) {
        fs::create_dir(to).unwrap();
        for e in fs::read_dir(from).unwrap().map(|e| e.unwrap()) {
            let to = to.join(e.file_name());
            if e.path().is_dir() { copy_folder(&e.path(), &to) } else { assert!(fs::copy(e.path(), to).is_ok()) }
        }
    }

    fn version(p: &Path) -> i64 {
        Db::open_existing(p).unwrap().int("PRAGMA user_version", &[]).unwrap().unwrap()
    }
    fn mine(p: &Path) -> String {
        text(&Db::open_existing(p).unwrap(), "SELECT value FROM setting WHERE key='mine'").unwrap()
    }
    fn schema(p: &Path) -> String {
        text(&Db::open_existing(p).unwrap(), "SELECT group_concat(sql) FROM sqlite_master").unwrap()
    }
    /// What there is in the folder for backups, apart from the lock.
    fn copies(dir: &Path) -> Vec<PathBuf> {
        let all = files_in(&dir.join("backups")).unwrap_or_default();
        all.into_iter().filter(|p| p.file_name() != Some(LOCK_FILE.as_ref())).collect()
    }
    /// A folder with a library as the very first programs made it, before there were identities.
    fn first_format(t: &Temp) -> (PathBuf, PathBuf) {
        let dir = t.0.join("in");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("notes.db");
        let (s, _) = Store::open(&path, || {}).unwrap();
        s.save(vec![crate::store::Op::PutSetting { key: "mine".into(), value: "kept".into() }]);
        s.close().unwrap();
        Db::open(&path).unwrap().exec("DROP TABLE identity; DROP TABLE kept_draft; DROP TABLE next_id; PRAGMA user_version=1").unwrap();
        (dir, path)
    }

    #[test]
    fn an_upgrade_that_fails_or_crashes_leaves_the_old_library() {
        let stages = STEPS.into_iter().chain([("upgrade", false), ("upgraded", false)]);
        for (k, ((stage, no_links), crash)) in stages.flat_map(|s| [(s, false), (s, true)]).enumerate() {
            let t = temp(&format!("upgrade{k}"));
            let (killed, untouched) = (t.0.join("killed"), t.0.join("untouched"));
            let (dir, path) = first_format(&t);
            let before = schema(&path);

            NO_LINKS.set(no_links);
            let (from, to) = (dir.clone(), killed.clone());
            MEANWHILE.set(Some((stage, Box::new(move || copy_folder(&from, &to)))));
            STOP.set(Some((stage, crash)));
            let r = std::panic::catch_unwind(|| Store::open(&path, || {}).map(|_| ()));
            STOP.set(None);
            match r {
                Ok(r) => {
                    let e = r.unwrap_err().message;
                    assert!(!crash && e.contains("changed nothing in them") && e.contains(stage), "{stage}: {e}");
                    assert!(copies(&dir).is_empty(), "{stage}: {:?}", copies(&dir));
                }
                Err(_) => assert!(crash, "{stage}"),
            }
            // One is opened without looking at it first, because looking makes SQLite tidy up.
            copy_folder(&killed, &untouched);
            // As it is now, and as it would be if the program had been killed there.
            for (p, look) in [(path, true), (killed.join("notes.db"), true), (untouched.join("notes.db"), false)] {
                if look {
                    assert_eq!((version(&p), mine(&p), schema(&p)), (1, "kept".into(), before.clone()), "{stage}, crash: {crash}");
                }
                let (s, c) = Store::open(&p, || {}).unwrap();
                assert_eq!(c.settings["mine"], "kept");
                let copy = c.old_copy.unwrap();
                s.close().unwrap();
                assert_eq!((version(&p), version(&copy), mine(&copy)), (3, 1, "kept".into()), "{stage}");
                assert!(Store::open(&p, || {}).unwrap().1.old_copy.is_none(), "only once");
            }
            NO_LINKS.set(false);
        }
    }

    /// Nothing is lost, and the message says so, also what to do and where the copy is.
    #[test]
    fn when_no_numbers_can_be_saved_the_message_helps() {
        let t = temp("no-numbers");
        let (dir, path) = first_format(&t);
        for old in [true, false] {
            STOP.set(Some(("numbers", false)));
            CODE.set(13);
            let e = Store::open(&path, || {}).err().unwrap();
            (STOP.take(), CODE.set(-9));
            assert_eq!((version(&path), mine(&path), e.code), (3, "kept".into(), 13));
            assert!(["unchanged", "free some space", "try again"].iter().all(|what| e.message.contains(what)), "{e}");
            let copies = copies(&dir);
            assert_eq!(copies.len(), 1);
            assert_eq!(e.message.contains(&format!("{:?}", copies[0])), old, "{e}");
        }
        let (s, c) = Store::open(&path, || {}).unwrap();
        assert!(c.old_copy.is_none() && c.settings["mine"] == "kept" && c.next_id == 1);
        s.close().unwrap();
    }

    /// In the same transaction as the number, so that no crash can leave a version 2 without them.
    #[test]
    fn the_step_to_version_2_adds_what_the_first_programs_did_not_have() {
        let t = temp("step2");
        let (_, path) = first_format(&t);
        let db = Db::open(&path).unwrap();
        crate::store::upgrade(&db, &crate::store::STEPS[..1], |_| Ok((t.0.join("copy"), ()))).unwrap().unwrap();
        let mut st = db.prepare("SELECT (SELECT user_version FROM pragma_user_version), (SELECT length(id) FROM identity), (SELECT count(*) FROM kept_draft)").unwrap();
        assert!(st.next().unwrap());
        assert_eq!((st.int(0), st.int(1), st.int(2)), (2, 32, 0));
    }

    #[test]
    fn after_an_error_of_the_disk_the_copy_stays_and_is_named() {
        // IOERR_FSYNC, CORRUPT and NOTADB. After these it is not certain what is on the disk.
        for (k, code) in [1034, 11, 26].into_iter().enumerate() {
            let t = temp(&format!("disk{k}"));
            let (dir, path) = first_format(&t);
            CODE.set(code);
            STOP.set(Some(("upgraded", false)));
            let r = Store::open(&path, || {});
            STOP.set(None);
            CODE.set(-9);
            let e = r.err().unwrap();
            let left = copies(&dir);
            assert_eq!((e.code, left.len()), (code, 1));
            assert!(e.message.contains(left[0].to_str().unwrap()) && e.message.contains("keep it"), "{e}");
            assert_eq!((version(&left[0]), mine(&left[0])), (1, "kept".into()));
            assert_eq!((version(&path), mine(&path)), (1, "kept".into()));
            assert!(Store::open(&path, || {}).unwrap().1.old_copy.is_some());
        }
    }

    /// As a program from before the editor lock could do.
    #[test]
    fn notes_saved_while_the_copy_was_made_stop_the_upgrade() {
        for (k, stage) in ["check", "sync folder"].into_iter().enumerate() {
            let t = temp(&format!("meanwhile{k}"));
            let (dir, path) = first_format(&t);
            let other = Db::open(&path).unwrap();
            MEANWHILE.set(Some((stage, Box::new(move || other.exec("UPDATE setting SET value='newer' WHERE key='mine'").unwrap()))));
            let e = Store::open(&path, || {}).err().expect("the copy does not have the newest notes").message;
            assert!(e.contains("another program"), "{e}");
            assert_eq!((version(&path), mine(&path)), (1, "newer".into()));
            assert!(copies(&dir).is_empty());
            let copy = Store::open(&path, || {}).unwrap().1.old_copy.unwrap();
            assert_eq!((version(&copy), mine(&copy)), (1, "newer".into()));
        }
    }

    #[test]
    fn the_copy_cannot_be_opened_before_the_upgrade_has_ended() {
        for (k, (stage, no_links)) in [("copy again", true), ("check again", true), ("sync folder", false), ("upgraded", false)].into_iter().enumerate() {
            let t = temp(&format!("busy{k}"));
            let (dir, path) = first_format(&t);
            let opened = std::rc::Rc::new(Cell::new(None));
            let (d, o) = (dir.clone(), opened.clone());
            let open = move || {
                let copy = copies(&d).into_iter().find(|p| !is_unfinished(p)).unwrap();
                o.set(Some(Store::open(&copy, || {}).map(|_| ()).map_err(|e| e.message)));
            };
            NO_LINKS.set(no_links);
            MEANWHILE.set(Some((stage, Box::new(open))));
            let r = Store::open(&path, || {}).map(|(_, c)| c.old_copy.unwrap());
            NO_LINKS.set(false);
            let e = opened.take().unwrap().expect_err(stage);
            assert!(e.contains("try again") || e.contains("no backup"), "{stage}: {e}");
            // Afterwards it can. That is another library in the same folder, and nothing waits for a lock of its own.
            let copy = r.unwrap();
            assert_eq!(version(&copy), 1);
            let second = Store::open(&copy, || {}).unwrap().1.old_copy.unwrap();
            assert_eq!(second.parent().unwrap(), dir.join("backups").join("backups"));
        }
    }

    #[test]
    fn a_copy_never_gets_a_name_next_to_an_old_journal() {
        let t = temp("journals");
        let (dir, path) = first_format(&t);
        fs::create_dir(dir.join("backups")).unwrap();
        let name = |stamp: i64, end: &str| dir.join(format!("backups/before-upgrade-from-1-{stamp:014}.db{end}"));
        // The names that are tried first.
        fs::write(name(5000, "-wal"), "left behind").unwrap();
        fs::write(name(5001, "-journal"), "left behind").unwrap();
        NOW.set(Some(5000));
        let copy = Store::open(&path, || {}).unwrap().1.old_copy.unwrap();
        NOW.set(None);
        assert_eq!(copy, name(5002, ""));
        assert_eq!(mine(&copy), "kept");
    }

    #[test]
    fn upgrades_take_every_step_in_order_or_none() {
        use crate::store::upgrade;
        let t = temp("steps");
        let good = ["CREATE TABLE a(x); INSERT INTO a VALUES(1)", "ALTER TABLE a ADD COLUMN y; UPDATE a SET y=x+1", "CREATE TABLE b AS SELECT y+1 AS z FROM a"];
        let bad = [good[0], good[1], "CREATE TABLE b(z); INSERT INTO nowhere VALUES(1)"];
        for from in 1..=4 {
            let db = Db::open(&t.0.join(format!("{from}.db"))).unwrap();
            for done in &good[..from as usize - 1] {
                db.exec(done).unwrap();
            }
            db.exec(&format!("PRAGMA application_id=0x4E494E4B; PRAGMA user_version={from}")).unwrap();
            let tables = || text(&db, "SELECT group_concat(sql) FROM sqlite_master").unwrap();
            let version = || db.int("PRAGMA user_version", &[]).unwrap();
            let before = tables();
            let copy = t.0.join("copy");
            if from < 4 {
                let e = upgrade(&db, &good, |_| Err::<(PathBuf, ()), _>(error("no room".into()))).unwrap_err();
                assert!(e.message.contains("no room") && e.message.contains("no copy"), "{e}");
                assert!(upgrade(&db, &bad, |_| { fs::write(&copy, "").unwrap(); Ok((copy.clone(), ())) }).is_err());
                assert!(!copy.exists(), "a copy that is not needed");
                assert_eq!((version(), tables()), (Some(from), before));
                // Somebody else changes it while it is being copied. Then the copy may be the only one of its kind.
                let changed = |_| {
                    fs::write(&copy, "").unwrap();
                    db.exec("PRAGMA user_version=77").map(|_| (copy.clone(), ()))
                };
                assert!(upgrade(&db, &good, changed).unwrap_err().message.contains("another program"));
                assert!(copy.exists() && version() == Some(77));
                db.exec(&format!("PRAGMA user_version={from}")).unwrap();
                assert_eq!(upgrade(&db, &good, |v| { assert_eq!(v, from); Ok((copy.clone(), ())) }).unwrap(), Some(copy));
                assert_eq!(db.int("SELECT z FROM b", &[]).unwrap(), Some(3));
            }
            assert_eq!(version(), Some(4));
            assert!(upgrade::<()>(&db, &good, |_| panic!("nothing to do")).unwrap().is_none());
        }
    }
}
