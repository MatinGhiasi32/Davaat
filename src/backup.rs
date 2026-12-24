//! Daily copies of a library, in the folder `backups` next to it.
//!
//! A backup only ever counts, or is deleted, if it says itself that it was made from this library: it has the
//! library's identity and file name in it. Everything else in the folder is left alone.

use crate::lock::{try_lock, Lock};
use crate::sqlite::{exact_name, Arg, Db, Error, Result};
use crate::store::{check_reads, identity, inspect, unix_ms};
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

const KEEP: usize = 7;
/// Locked while a backup is made in this folder, and while one is opened. Never read or written.
pub const LOCK_FILE: &str = "nightink-backup.lock";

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

fn backup(library: &Path) -> Result<Option<PathBuf>> {
    if !inspect(library)? {
        return Err(error(format!("there is no library at {library:?}")));
    }
    let db = Db::open_existing(library)?;
    let name = library.file_name().expect("inspect refuses a path without one");
    let source = Source { id: identity(&db)?, name: exact_name(name.as_ref())?.into_bytes() };

    let dir = library.with_file_name("backups");
    if !dir.is_dir() {
        match fs::create_dir(&dir) {
            // Another run was just ahead.
            Err(e) if e.kind() == ErrorKind::AlreadyExists && dir.is_dir() => {}
            r => r.map_err(failed("make the folder", &dir))?,
        }
        sync_folder(&library.with_file_name("."))?;
    }
    let _lock = lock(&dir)?;
    // No other run is busy here, so an unfinished file is what a run that died has left behind.
    files_in(&dir)?.iter().filter(|p| is_unfinished(p)).for_each(|p| drop(fs::remove_file(p)));
    let mut old = files_in(&dir)?;
    old.retain(|p| has_backup_name(p) && source.made(p).unwrap_or(false));
    old.sort();
    let age = |p: &PathBuf| p.metadata().ok()?.modified().ok()?.elapsed().ok();
    let recent = |p: &PathBuf| age(p).is_some_and(|a| a < Duration::from_secs(20 * 3600));
    if old.iter().any(|p| recent(p) && source.check(p).is_ok()) {
        return Ok(None);
    }

    let unfinished = reserve(&dir, &db)?;
    let made = source.copy(&db, &unfinished).and_then(|_| source.publish(&dir, &unfinished));
    if made.is_err() {
        let _ = fs::remove_file(&unfinished);
        let _ = fs::remove_file(with_end(&unfinished, "-journal"));
    }
    let new = made?;
    step("sync folder")?;
    sync_folder(&dir)?;
    // Only now is the new one certain to stay.
    let mut good = 1;
    for p in old.iter().rev().filter(|_| old.len() >= KEEP) {
        if good < KEEP {
            good += source.check(p).is_ok() as usize;
        } else if source.made(p).unwrap_or(false) {
            // Asked again, because somebody may have opened it during the copy. Our lock prevents that now.
            let _ = fs::remove_file(p);
        }
    }
    Ok(Some(new))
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
    /// Whether `file` is a backup of this library. Reads it without changing it.
    fn made(&self, file: &Path) -> Result<bool> {
        // With one of these next to it, somebody has it open or did not close it, and it may hold new notes.
        let in_use = ["-wal", "-journal"].iter().any(|end| with_end(file, end).symlink_metadata().is_ok());
        if in_use || !inspect(file)? {
            return Ok(false);
        }
        let db = Db::open_unchanged(file)?;
        let mut st = db.prepare("SELECT 1 FROM identity WHERE id=? AND origin=? AND (SELECT count(*) FROM identity)=1")?;
        st.bind(&[self.id.as_str().into(), self.name.as_slice().into()])?;
        st.next()
    }

    /// Fills the empty file `to` with a complete copy that is safely on the disk.
    fn copy(&self, db: &Db, to: &Path) -> Result<()> {
        step("copy")?;
        db.copy_to(to)?;
        let copy = Db::open_existing(to)?;
        copy.run("UPDATE identity SET origin=?", &[Arg::Blob(&self.name)])?;
        drop(copy);
        step("check")?;
        self.check(to)?;
        step("sync")?;
        // Writable, because Windows refuses to sync a file that is only open for reading.
        File::options().write(true).open(to).and_then(|f| f.sync_all()).map_err(failed("sync", to))
    }

    /// An error unless `file` is a complete library that says it came from this one.
    fn check(&self, file: &Path) -> Result<()> {
        if !self.made(file)? {
            return Err(error("the new backup is not a copy of this library".into()));
        }
        let db = Db::open_unchanged(file)?;
        let found = text(&db, "PRAGMA integrity_check")?;
        if found != "ok" {
            return Err(error(format!("the new backup is damaged: {found}")));
        }
        check_reads(&db)
    }

    /// Gives the finished file its final name, which is one that nothing has yet, and never replaces a file.
    fn publish(&self, dir: &Path, unfinished: &Path) -> Result<PathBuf> {
        step("publish")?;
        let first = unix_ms();
        for stamp in first..first + 1000 {
            let to = dir.join(format!("notes-{stamp:014}.db"));
            // A plain rename could replace a file, so this gives it a second name and then takes the first away.
            match link(unfinished, &to) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                // Some disks have no such links (exFAT, or Android's). There it is copied once more.
                Err(_) => match File::create_new(&to) {
                    Ok(f) => {
                        if let Err(e) = self.copy_again(unfinished, f, &to) {
                            let _ = fs::remove_file(&to);
                            return Err(e);
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(failed("make", &to)(e)),
                },
            }
            // If this fails the next run does it.
            let _ = fs::remove_file(unfinished);
            return Ok(to);
        }
        Err(error(format!("found no free name for a backup in {dir:?}")))
    }

    /// Fills `f`, the new file `to`. After a crash in here it is incomplete, does not pass `check` and never counts.
    fn copy_again(&self, from: &Path, mut f: File, to: &Path) -> Result<()> {
        step("copy again")?;
        File::open(from).and_then(|mut from| io::copy(&mut from, &mut f)).map_err(failed("fill", to))?;
        f.sync_all().map_err(failed("sync", to))?;
        drop(f);
        step("check again")?;
        self.check(to)
    }
}

/// First column of the first row.
fn text(db: &Db, sql: &str) -> Result<String> {
    let mut st = db.prepare(sql)?;
    Ok(if st.next()? { st.text(0) } else { String::new() })
}

/// Exactly "notes-", 14 digits and ".db".
fn has_backup_name(p: &Path) -> bool {
    let stamp = p.file_name().and_then(|n| n.to_str()?.strip_prefix("notes-")?.strip_suffix(".db"));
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

/// Makes a new empty file for this run.
fn reserve(dir: &Path, db: &Db) -> Result<PathBuf> {
    step("reserve")?;
    let path = dir.join(format!("nightink-unfinished-{}.part", text(db, "SELECT lower(hex(randomblob(16)))")?));
    File::create_new(&path).map_err(failed("make", &path))?;
    Ok(path)
}

/// While this lasts, nobody else makes a backup in this folder or opens one that is in it.
fn lock(dir: &Path) -> Result<Lock> {
    let busy = || error(format!("a backup is being made or opened in {dir:?}, try again in a moment"));
    try_lock(&dir.join(LOCK_FILE)).map_err(error)?.ok_or_else(busy)
}

/// To be held while a library is opened. `file` is its real path, not a link. Only a file with the name of a backup
/// is ever deleted, so any other needs no lock. An unfinished one can never be opened, only copied.
pub(crate) fn lock_to_open(file: &Path) -> Result<Option<Lock>> {
    if is_unfinished(file) {
        return Err(error(format!("{file:?} is an unfinished backup, which will be deleted; to open it, first copy it to another name, together with any -wal or -journal file of its own")));
    }
    if !has_backup_name(file) {
        return Ok(None);
    }
    let dir = file.parent().unwrap_or(file);
    let lock = lock(dir)?;
    #[cfg(unix)]
    remove_second_name(dir, file)?;
    Ok(Some(lock))
}

/// A run that died just before its end has left its backup `file` with an unfinished name too. This removes that name
/// if it is certainly one of the same file. Any other unfinished file may be the only copy of the newest notes, so
/// opening a backup never touches one. Only while `dir` is locked.
#[cfg(unix)]
fn remove_second_name(dir: &Path, file: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let id = |p: &Path| p.symlink_metadata().map(|m| (m.dev(), m.ino()));
    let this = id(file).map_err(failed("look at", file))?;
    let second = |p: &&PathBuf| is_unfinished(p) && p.extension().is_some_and(|e| e == "part") && id(p).is_ok_and(|i| i == this);
    files_in(dir)?.iter().filter(second).for_each(|p| drop(fs::remove_file(p)));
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
fn step(_name: &str) -> Result<()> {
    #[cfg(test)]
    tests::at(_name)?;
    Ok(())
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
        /// Something else that happens just before this step.
        static MEANWHILE: RefCell<Option<(&'static str, Box<dyn FnOnce()>)>> = const { RefCell::new(None) };
        /// As on a disk that has no hard links.
        pub static NO_LINKS: Cell<bool> = const { Cell::new(false) };
    }

    pub fn at(name: &str) -> Result<()> {
        if let Some((_, f)) = MEANWHILE.with_borrow_mut(|m| m.take_if(|m| m.0 == name)) {
            f();
        }
        match STOP.get() {
            Some((n, true)) if n == name => panic!("crashed on purpose at {name}"),
            Some((n, false)) if n == name => Err(error(format!("failed on purpose at {name}"))),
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

    #[test]
    fn only_one_run_at_a_time_and_only_our_own_leftovers() {
        let (t, path, mut names_left) = library("lock");
        let dir = t.0.join("backups");
        fs::write(dir.join(LOCK_FILE), "somebody's text").unwrap();
        let id = "a".repeat(32);
        let part = |id: &str| format!("nightink-unfinished-{id}.part");
        for n in [part(&id), part(&id) + "-journal"] {
            fs::write(dir.join(n), "left behind").unwrap();
        }
        let others = [part(&"A".repeat(32)), part("a"), part(&id) + "s", format!("unfinished-{id}.part"), part(&"b".repeat(32))];
        for (k, n) in others.iter().enumerate() {
            // The last one has our name, but is a folder.
            if k == 4 { fs::create_dir(dir.join(n)).unwrap() } else { fs::write(dir.join(n), "not ours").unwrap() }
        }
        let before = names(&t);
        let other = lock(&dir).unwrap();
        assert!(daily_backup(&path).unwrap_err().contains("try again"));
        assert_eq!(names(&t), before);
        drop(other);
        let new = daily_backup(&path).unwrap().unwrap();
        names_left.pop_first();
        names_left.extend(others.map(OsString::from).into_iter().chain([new.file_name().unwrap().to_owned()]));
        assert_eq!(names(&t), names_left);
        assert_eq!(fs::read(dir.join(LOCK_FILE)).unwrap(), b"somebody's text");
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
        MEANWHILE.set(Some(("check again", Box::new(move || damage_quietly(files_in(&d).unwrap().iter().filter(|p| has_backup_name(p)).max().unwrap())))));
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
            source.copy(&db, &unfinished).unwrap();
            // Every name for the next moments is taken.
            let now = unix_ms();
            let taken: Vec<_> = (now..now + 500).map(|k| dir.join(format!("notes-{k:014}.db"))).collect();
            taken.iter().for_each(|p| fs::write(p, "theirs").unwrap());
            NO_LINKS.set(no_links);
            let new = source.publish(&dir, &unfinished);
            NO_LINKS.set(false);
            assert!(!taken.contains(&new.unwrap()));
            assert!(taken.iter().all(|p| fs::read(p).unwrap() == b"theirs"));
            assert!(!unfinished.exists());
        }
    }

    #[test]
    fn a_file_that_was_replaced_after_the_first_look_gets_no_identity() {
        let t = temp("replaced");
        for (k, sql) in ["CREATE TABLE x(a)", "PRAGMA application_id=0x4E494E4B; PRAGMA user_version=2; CREATE TABLE x(a)", ""].into_iter().enumerate() {
            let path = t.0.join(k.to_string());
            Db::open(&path).unwrap().exec(sql).unwrap();
            let before = fs::read(&path).unwrap();
            assert!(identity(&Db::open_existing(&path).unwrap()).is_err());
            assert_eq!(fs::read(&path).unwrap(), before);
        }
    }
}
