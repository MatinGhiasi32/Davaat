//! Saving, crash recovery and undo, against real files on disk.

use nightink::backup::{daily_backup, LOCK_FILE};
use nightink::ink::{Sample, Stroke};
use nightink::library::Library;
use nightink::model::*;
use nightink::sqlite::Db;
use nightink::store::*;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Small repeatable random numbers.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn f(&mut self, max: f32) -> f32 {
        self.below(1_000_000) as f32 / 1e6 * max
    }
}

/// A new folder for one test, used as the path of the library in it. When it goes out of scope, also because the
/// test failed, it removes that folder and nothing else. Make it before any Store in it, so it is dropped last.
struct Temp {
    dir: PathBuf,
    library: PathBuf,
}
impl std::ops::Deref for Temp {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.library
    }
}
impl AsRef<Path> for Temp {
    fn as_ref(&self) -> &Path {
        &self.library
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        // No panic here: during a failing test that would end the whole run and hide the failure.
        if let Err(e) = std::fs::remove_dir_all(&self.dir) {
            eprintln!("could not remove {:?}: {e}", self.dir);
        }
    }
}

fn temp(name: &str) -> Temp {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    // Absolute, because child programs only trust such a path and may change their current folder.
    let all = std::path::absolute(std::env::temp_dir()).unwrap();
    std::fs::create_dir_all(&all).unwrap();
    temp_in(&all, name, &NEXT)
}

fn temp_in(all: &Path, name: &str, next: &AtomicU32) -> Temp {
    loop {
        let dir = all.join(format!("nightink-test-{}-{}-{name}", std::process::id(), next.fetch_add(1, Ordering::Relaxed)));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Temp { library: dir.join("notes.db"), dir },
            // Left by an earlier process with the same number, so not ours to touch.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("could not make {dir:?}: {e}"),
        }
    }
}

const KEY_FILE: &str = "made-by-the-parent-test";

/// Runs one of the `child_` tests in a program of its own, with `t` as the only folder it may write in.
fn child(test: &str, t: &Temp) -> std::process::Command {
    let since = SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let key = format!("{test} {} {since}", std::process::id());
    std::fs::write(t.dir.join(KEY_FILE), &key).unwrap();
    let mut c = std::process::Command::new(std::env::current_exe().unwrap());
    c.args(["--exact", test, "--nocapture"]).env("NIGHTINK_CHILD", &t.dir).env("NIGHTINK_CHILD_KEY", key);
    c
}

/// A running child. Stops it and waits for it when it goes out of scope, also because the test failed. Make it
/// after the Temp it writes in, so it is dropped first.
struct Running(std::process::Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The folder that `child` gave to `test`. None, so that the test does nothing, unless the key in the folder
/// proves it: the variables alone could have been inherited from anywhere. A key works once.
fn given_folder(test: &str) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("NIGHTINK_CHILD")?);
    let key = std::env::var("NIGHTINK_CHILD_KEY").ok()?;
    let file = dir.join(KEY_FILE);
    let proven = dir.is_absolute() && key.starts_with(&format!("{test} ")) && std::fs::read_to_string(&file).ok()? == key;
    (proven && std::fs::remove_file(&file).is_ok()).then_some(dir)
}

fn ink(id: Id, r: &mut Rng, y: f32) -> Item {
    let n = 1 + r.below(60);
    let x = r.f(700.0);
    let samples = (0..n).map(|i| Sample { x: x + i as f32 * 0.8, y: y + r.f(12.0), p: r.f(1.0) }).collect();
    Item::ink(id, id, Stroke { samples, color: [r.below(256) as u8, 200, 10], width_pt: 1.0, highlighter: r.below(9) == 0 })
}

fn open(p: &Path) -> (Store, Library) {
    let (s, c) = Store::open(p, || {}).unwrap();
    (s, Library::new(c))
}

fn put(page: Id, i: &Item) -> Op {
    Op::PutItem { page, item: Arc::new(i.clone()) }
}

#[test]
fn opening_shows_the_visible_part_first_and_every_item_once() {
    let path = temp("open");
    let mut r = Rng(7);
    let mut want = BTreeMap::new();
    {
        let (s, mut l) = open(&path);
        let (page, e) = l.starter();
        s.save(ops_of(&e));
        for id in 1..=9000 {
            let mut i = ink(id, &mut r, id as f32 * 3.0);
            if id % 500 == 0 {
                // Taller than the look-back distance.
                i = i.transformed(Xform { sx: 1.0, sy: 90.0, dx: 0.0, dy: -89.0 * i.bounds.y0 });
            }
            s.save(vec![put(page, &i)]);
            want.insert(id, i);
        }
        s.save(vec![put(page + 100, &ink(99999, &mut r, 10.0))]);
        assert!(s.flush());
    }
    let (mut s, l) = open(&path);
    let page = l.page_in(1).unwrap();
    let (top, bottom) = (9000.0, 9700.0);
    let t = s.open_page(page, top, bottom);
    let mut got = BTreeMap::new();
    let mut first = true;
    loop {
        match s.events.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Items { ticket, items, done } => {
                assert_eq!(ticket, t);
                for i in items {
                    assert!(got.insert(i.id, i).is_none(), "item delivered twice");
                }
                if std::mem::take(&mut first) {
                    let view = Rect { x0: -1e9, x1: 1e9, y0: top, y1: bottom };
                    for w in want.values().filter(|w| w.bounds.intersects(&view)) {
                        assert!(got.contains_key(&w.id), "visible item {} missing from the first batch", w.id);
                    }
                }
                if done {
                    break;
                }
            }
            e => panic!("{e:?}"),
        }
    }
    assert_eq!(got, want);
}

#[test]
fn undo_and_redo_restore_the_file_exactly() {
    let path = temp("undo");
    let (s, mut l) = open(&path);
    let (page, e) = l.starter();
    l.apply(&e);
    s.save(ops_of(&e));
    let mut h = History::default();
    let mut items: BTreeMap<Id, Arc<Item>> = BTreeMap::new();
    let mut r = Rng(99);
    fn run(e: &[Change], items: &mut BTreeMap<Id, Arc<Item>>, l: &mut Library, s: &Store) {
        for c in e {
            if let Change::Item { id, before, after, .. } = c {
                assert_eq!(items.get(id), before.as_ref(), "undo history does not match the page");
                match after {
                    Some(i) => drop(items.insert(*id, i.clone())),
                    None => drop(items.remove(id)),
                }
            }
        }
        l.apply(e);
        s.save(ops_of(e));
    }
    let state = |s: &Store, l: &Library| {
        assert!(s.flush());
        let mut v = s.read_page(page).unwrap();
        v.sort_by_key(|i| i.id);
        let db = Db::open(&s.path).unwrap();
        let mut st = db.prepare("SELECT id,parent,name,pos,level,deleted,style FROM node ORDER BY id").unwrap();
        let mut nodes = vec![];
        while st.next().unwrap() {
            nodes.push(format!("{} {:?} {} {} {} {:?} {}", st.int(0), st.opt_int(1), st.text(2), st.real(3), st.int(4), st.opt_int(5), st.text(6)));
        }
        let mut set: Vec<_> = l.settings.clone().into_iter().filter(|(_, v)| !v.is_empty()).collect();
        set.sort();
        (v, nodes, set)
    };
    let mut states = vec![state(&s, &l)];
    for step in 0..300 {
        let ids: Vec<Id> = items.keys().copied().collect();
        let item = |id, before, after| Change::Item { page, id, before, after };
        let e: Edit = match r.below(10) {
            0..=3 => {
                let id = l.item_id();
                vec![item(id, None, Some(Arc::new(ink(id, &mut r, step as f32))))]
            }
            4 if !ids.is_empty() => {
                ids.iter().filter(|i| *i % 3 == 0).map(|i| item(*i, items.get(i).cloned(), None)).collect()
            }
            5 if !ids.is_empty() => ids.iter().filter(|i| *i % 2 == 0).map(|i| {
                let b = items[i].clone();
                item(*i, Some(b.clone()), Some(Arc::new(b.transformed(Xform { sx: 1.3, sy: 0.9, dx: 5.0, dy: -3.0 }))))
            }).collect(),
            6 => l.change(page, |n| { n.style.lines = Lines::Grid; n.style.spacing = 10.0 + step as f32; }),
            7 => l.change(page, |n| n.name = format!("صفحه {step}")),
            8 => l.set("pens", format!("pen,{:06X},0.5", step)),
            _ => {
                let sec = l.nodes[&page].parent;
                l.create(Kind::Page, sec, "p", r.below(5)).1
            }
        };
        if e.is_empty() {
            continue;
        }
        run(&e, &mut items, &mut l, &s);
        h.push(e);
        if step % 60 == 0 {
            states.push(state(&s, &l));
        }
    }
    let last = state(&s, &l);
    let mut undone = 0;
    while let Some(e) = h.undo() {
        run(&e, &mut items, &mut l, &s);
        undone += 1;
    }
    assert!(undone > 200);
    assert_eq!(state(&s, &l), states[0], "undoing everything returns to the start");
    while let Some(e) = h.redo() {
        run(&e, &mut items, &mut l, &s);
    }
    assert_eq!(state(&s, &l), last, "redoing everything returns to the end");
}

#[test]
fn a_locked_or_full_disk_keeps_edits_until_they_can_be_saved() {
    let path = temp("locked");
    let (s, mut l) = open(&path);
    let (page, e) = l.starter();
    s.save(ops_of(&e));
    assert!(s.flush());
    let other = Db::open(&path).unwrap();
    other.exec("BEGIN IMMEDIATE").unwrap();
    let mut r = Rng(5);
    s.save(vec![put(page, &ink(1, &mut r, 1.0))]);
    assert!(matches!(s.events.recv_timeout(Duration::from_secs(8)), Ok(Event::SaveFailed(_))));
    s.save(vec![put(page, &ink(2, &mut r, 2.0))]);
    other.exec("ROLLBACK").unwrap();
    assert!(matches!(s.events.recv_timeout(Duration::from_secs(8)), Ok(Event::SaveRecovered)));
    assert!(s.flush());
    assert_eq!(s.read_page(page).unwrap().len(), 2);
}

/// Not a test by itself: the program that `killed_while_writing_loses_nothing_saved` starts and kills.
#[test]
fn child_writer() {
    let Some(dir) = given_folder("child_writer") else { return };
    let (s, mut l) = open(&dir.join("notes.db"));
    let (page, e) = l.starter();
    s.save(ops_of(&e));
    let mut r = Rng(std::process::id() as u64 + 1);
    let since = Instant::now();
    for id in 1.. {
        // It is killed within a few seconds. This is for when whatever should do that is gone.
        assert!(since.elapsed() < Duration::from_secs(60), "nobody stopped this writer");
        s.save(vec![Op::Draft { page, item: Arc::new(ink(1_000_000 + id, &mut r, 5.0)) }]);
        assert!(s.flush());
        println!("draft {}", 1_000_000 + id);
        s.save(vec![put(page, &ink(id, &mut r, id as f32))]);
        assert!(s.flush());
        println!("saved {id}");
    }
}

#[test]
fn killed_while_writing_loses_nothing_saved() {
    let runs: Vec<_> = (0..8u64)
        .map(|k| {
            std::thread::spawn(move || {
                let path = temp(&format!("kill{k}"));
                let started = child("child_writer", &path)
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                let mut child = Running(started);
                let out = child.0.stdout.take().unwrap();
                let reader = std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).collect::<Vec<_>>());
                std::thread::sleep(Duration::from_millis(700 + 137 * k));
                assert!(child.0.try_wait().unwrap().is_none(), "the writer stopped before it was killed");
                child.0.kill().unwrap();
                child.0.wait().unwrap();
                let lines = reader.join().unwrap();
                let num = |p: &str| lines.iter().rev().find_map(|l| l.split(p).nth(1)?.trim().parse::<i64>().ok()).unwrap_or(0);
                let (saved, draft) = (num("saved "), num("draft "));
                assert!(saved > 0, "the writer never got going");
                let (s, l) = open(&path);
                let page = l.page_in(1).unwrap();
                let ids: Vec<Id> = s.read_page(page).unwrap().iter().map(|i| i.id).collect();
                for id in 1..=saved {
                    assert!(ids.contains(&id), "stroke {id} of {saved} was reported saved but is gone");
                }
                // The stroke in progress came back too, unless the next draft had begun replacing it.
                assert!(ids.iter().any(|i| *i >= draft), "draft {draft} is gone");
                let db = Db::open(&path).unwrap();
                let mut st = db.prepare("PRAGMA integrity_check").unwrap();
                st.next().unwrap();
                assert_eq!(st.text(0), "ok");
                saved
            })
        })
        .collect();
    // Wait for all of them before failing for one, or this program ends while the others still clean up.
    let runs: Vec<_> = runs.into_iter().map(|t| t.join()).collect();
    let saved: Vec<i64> = runs.into_iter().map(|r| r.unwrap()).collect();
    println!("strokes saved before each kill: {saved:?}");
}

#[test]
fn a_write_cut_off_by_power_loss_keeps_all_earlier_edits() {
    let path = temp("power");
    let (s, mut l) = open(&path);
    let (page, e) = l.starter();
    s.save(ops_of(&e));
    let mut r = Rng(3);
    let wal = path.with_extension("db-wal");
    // How long the log was once each stroke had been reported saved.
    let mut marks = vec![];
    for id in 1..=60 {
        s.save(vec![put(page, &ink(id, &mut r, id as f32))]);
        assert!(s.flush());
        marks.push(std::fs::metadata(&wal).unwrap().len());
    }
    let (db_bytes, wal_bytes) = (std::fs::read(&path).unwrap(), std::fs::read(&wal).unwrap());
    for k in 0..40 {
        let cut = r.below(wal_bytes.len()) as u64;
        let copy = temp(&format!("power-{k}"));
        std::fs::write(&copy, &db_bytes).unwrap();
        let mut torn = wal_bytes[..cut as usize].to_vec();
        // A torn write can also leave junk after the cut.
        torn.extend((0..300).map(|_| r.next() as u8));
        std::fs::write(copy.with_extension("db-wal"), torn).unwrap();
        let expected = marks.iter().filter(|m| **m <= cut).count();
        let Ok((s, _)) = Store::open(&copy, || {}) else { panic!("could not open after a cut at {cut}") };
        let n = s.read_page(page).unwrap().len();
        assert!(n >= expected && n <= 60, "cut at {cut}: {n} strokes, expected at least {expected}");
    }
}

#[test]
fn purge_removes_contents_and_backup_is_complete() {
    let path = temp("purge");
    let (s, mut l) = open(&path);
    let (page, e) = l.starter();
    s.save(ops_of(&e));
    let img = Item::image(1, 1, 7, Rect { x0: 0.0, y0: 0.0, x1: 9.0, y1: 9.0 });
    s.save(vec![Op::PutAsset { id: 7, mime: "image/png".into(), data: Arc::new(vec![1, 2, 3]) }, put(page, &img)]);
    assert!(s.flush());
    assert_eq!(s.read_asset(7), Some(vec![1, 2, 3]));
    let b = daily_backup(&path).unwrap().expect("first backup");
    assert_eq!(daily_backup(&path).unwrap(), None, "only one a day");
    let (bs, _) = open(&b);
    assert_eq!(bs.read_page(page).unwrap(), vec![img]);
    s.save(vec![Op::Purge(vec![page])]);
    assert!(s.flush());
    assert_eq!(s.read_asset(7), None);
    assert!(s.read_page(page).unwrap().is_empty());
}

#[test]
fn a_file_that_is_not_ours_is_left_alone() {
    let path = temp("foreign");
    std::fs::write(&path, b"this is not a database, but it is somebody's file....").unwrap();
    assert!(Store::open(&path, || {}).is_err());
    assert!(std::fs::read(&path).unwrap().starts_with(b"this is not"));
}

#[test]
fn saving_cost_does_not_grow_with_the_page() {
    let path = temp("cost");
    let (s, mut l) = open(&path);
    let (page, e) = l.starter();
    s.save(ops_of(&e));
    let mut r = Rng(11);
    let timed = |s: &Store, r: &mut Rng, from: Id| {
        let mut t: Vec<f64> = (0..60).map(|k| {
            let i = ink(from + k, r, 50.0);
            let at = Instant::now();
            s.save(vec![put(page, &i)]);
            assert!(s.flush());
            at.elapsed().as_secs_f64() * 1000.0
        }).collect();
        t.sort_by(f64::total_cmp);
        t[30]
    };
    let empty = timed(&s, &mut r, 1);
    s.save((0..50_000).map(|k| put(page, &ink(1000 + k, &mut r, k as f32))).collect());
    assert!(s.flush());
    let full = timed(&s, &mut r, 100_000);
    println!("median save: {empty:.2} ms on an empty page, {full:.2} ms with 50,000 strokes");
    assert!(full < empty * 3.0 + 5.0);
}

// ---- paths ---------------------------------------------------------------------------------------

/// Makes a library with one stroke in it.
fn write_one(path: &Path, id: Id) -> Item {
    let (s, mut l) = open(path);
    let (page, e) = l.starter();
    s.save(ops_of(&e));
    let i = ink(id, &mut Rng(id as u64 + 1), 5.0);
    s.save(vec![put(page, &i)]);
    assert!(s.flush());
    i
}

fn read_all(path: &Path) -> Vec<Item> {
    let (s, l) = open(path);
    s.read_page(l.page_in(1).expect("no page: not the library that was written")).unwrap()
}

fn names_in(dir: &Path) -> BTreeSet<OsString> {
    std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().file_name()).collect()
}

/// What is in the backups folder of the libraries in `dir`, apart from the lock file that is always there.
fn backups_in(dir: &Path) -> BTreeSet<OsString> {
    let mut names = names_in(&dir.join("backups"));
    names.remove(OsStr::new(LOCK_FILE));
    names
}

fn plus(path: &Path, end: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(end);
    p.into()
}

fn make_old(file: &Path) {
    let f = std::fs::File::options().write(true).open(file).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(48 * 3600)).unwrap();
}

/// Everything the app does with a library, in `folder`, which is new, under the name `file`.
fn all_uses_keep_to(folder: &Path, file: &OsStr) {
    let path = folder.join(file);
    let first = write_one(&path, 1);
    assert_eq!(names_in(folder), [file.to_owned()].into(), "exactly the file asked for");
    assert_eq!(read_all(&path), [first.clone()]);

    // A crash leaves the newest edits in the -wal file next to the library.
    let crashed = folder.join("crashed");
    std::fs::create_dir(&crashed).unwrap();
    let (copy, bare) = (crashed.join(file), crashed.join("bare.db"));
    let second = ink(2, &mut Rng(9), 50.0);
    {
        let (s, l) = open(&path);
        s.save(vec![put(l.page_in(1).unwrap(), &second)]);
        assert!(s.flush());
        std::fs::copy(&path, &copy).unwrap();
        std::fs::copy(&path, &bare).unwrap();
        std::fs::copy(plus(&path, "-wal"), plus(&copy, "-wal")).unwrap();
    }
    let both = vec![first.clone(), second];
    assert_eq!(read_all(&copy), both, "recovered from the -wal file");
    assert_eq!(read_all(&bare), [first], "and it was really needed");

    let backup = daily_backup(&path).unwrap().expect("first backup");
    assert_eq!(backup.parent(), Some(&*folder.join("backups")));
    assert_eq!(backups_in(folder), [backup.file_name().unwrap().to_owned()].into());
    assert_eq!(read_all(&backup), both);

    // The same name as the target of a copy, which must never replace what is there.
    let copies = folder.join("copies");
    std::fs::create_dir(&copies).unwrap();
    let target = copies.join(file);
    Db::open(&path).unwrap().copy_to(&target).unwrap();
    assert_eq!(names_in(&copies), [file.to_owned()].into());
    assert!(Db::open(&bare).unwrap().copy_to(&target).is_err());
    assert_eq!(read_all(&target), both);
}

#[test]
fn any_text_works_as_a_folder_and_file_name() {
    let t = temp("names");
    let mut names = vec![
        "یادداشت‌های من", "Crème brûlée", "Cre\u{300}me bru\u{302}le\u{301}e", "📝 ✏️", "two  spaces", "it's; DROP TABLE node --",
        "100%", "%41%00%2e", "a&b=c#d", "-wal",
    ];
    if cfg!(unix) {
        names.extend([" ", "\"quoted\" 'too'", "back\\slash", "a?mode=memory", "file:x", ":memory:", "line\nbreak"]);
    }
    for n in names {
        all_uses_keep_to(&t.dir.join(n), OsStr::new(&format!("{n}.db")));
    }
}

#[cfg(unix)]
#[test]
fn names_that_differ_only_in_bytes_that_are_not_text_stay_apart() {
    use std::os::unix::ffi::OsStrExt;
    let t = temp("bytes");
    // Turned into text carelessly, all three of these become the last one.
    let files = [&b"notes-\xff.db"[..], b"notes-\xfe.db", "notes-\u{FFFD}.db".as_bytes()].map(OsStr::from_bytes);
    assert!(files.iter().all(|f| f.to_string_lossy() == files[2].to_string_lossy()));
    for (k, f) in files.iter().enumerate() {
        all_uses_keep_to(&t.dir.join(format!("alone{k}")), f);
    }

    let together = t.dir.join("together");
    let wrote: Vec<Item> = files.iter().zip(1..).map(|(f, id)| write_one(&together.join(f), id)).collect();
    assert_eq!(names_in(&together), files.iter().map(|f| f.to_os_string()).collect());
    for (f, i) in files.iter().zip(&wrote) {
        assert_eq!(read_all(&together.join(f)), [i.clone()], "{f:?}");
    }

    // The same for folders, whose backups must not mix either.
    let folders = [&b"caf\xe9"[..], b"caf\xe8"].map(|f| t.dir.join(OsStr::from_bytes(f)));
    let wrote: Vec<Item> = folders.iter().zip(1..).map(|(f, id)| write_one(&f.join("notes.db"), id)).collect();
    for (f, i) in folders.iter().zip(&wrote) {
        let backup = daily_backup(&f.join("notes.db")).unwrap().expect("each folder gets its own");
        assert!(backup.starts_with(f));
        assert_eq!(read_all(&backup), [i.clone()]);
        assert_eq!(read_all(&f.join("notes.db")), [i.clone()]);
    }
}

/// SQLite gives some names another meaning when they stand alone, without a folder in front.
#[cfg(unix)]
#[test]
fn names_special_to_sqlite_are_ordinary_files() {
    // In a program of its own, because the current folder belongs to the whole program.
    let t = temp("special");
    let out = child("child_special_names", &t).output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && said.contains("all special names checked"), "{said}{}", String::from_utf8_lossy(&out.stderr));
}

/// Not a test by itself: `names_special_to_sqlite_are_ordinary_files` runs it.
#[cfg(unix)]
#[test]
fn child_special_names() {
    let Some(dir) = given_folder("child_special_names") else { return };
    std::env::set_current_dir(dir).unwrap();
    let files = [":memory:", "file:a.db", "file:b.db?mode=memory", "file::memory:?cache=shared", ":new", "notes.db"];
    let wrote: Vec<Item> = files.iter().zip(1..).map(|(f, id)| write_one(Path::new(f), id)).collect();
    assert_eq!(names_in(Path::new(".")), files.map(OsString::from).into());
    for (f, i) in files.iter().zip(&wrote) {
        assert_eq!(read_all(Path::new(f)), [i.clone()], "{f}");
        let copy = format!("{f}2");
        Db::open(Path::new(f)).unwrap().copy_to(Path::new(&copy)).unwrap();
        assert!(Path::new(&copy).is_file(), "{copy}");
        assert_eq!(read_all(Path::new(&copy)), [i.clone()], "{copy}");
    }
    let backup = daily_backup(Path::new(files[0])).unwrap().expect("first backup");
    assert_eq!(read_all(&backup), wrote[..1]);
    println!("all special names checked");
}

#[test]
fn paths_that_cannot_be_files_are_refused() {
    let t = temp("refused");
    let first = write_one(&t, 1);
    let db = Db::open(&t).unwrap();
    for (bad, why) in [(PathBuf::new(), "empty"), (t.dir.join("notes.db\0.db"), "zero byte")] {
        for e in [Store::open(&bad, || {}).err(), Db::open(&bad).err(), db.copy_to(&bad).err()] {
            let e = e.unwrap_or_else(|| panic!("{bad:?} was accepted"));
            assert!(e.message.contains(why), "{e}");
        }
    }
    drop(db);
    assert_eq!(names_in(&t.dir), ["notes.db".into()].into());
    assert_eq!(read_all(&t), [first]);
}

#[test]
fn a_failed_backup_leaves_the_old_one() {
    let t = temp("keep");
    let first = write_one(&t, 1);
    let old = daily_backup(&t).unwrap().unwrap();
    let kept = std::fs::read(&old).unwrap();
    {
        let (s, l) = open(&t);
        s.save((2..3000).map(|id| put(l.page_in(1).unwrap(), &ink(id, &mut Rng(id as u64), 1.0))).collect());
    }
    // One cannot be read at all. The other starts well, and SQLite only finds the damage while copying.
    let mut half = std::fs::read(&t).unwrap();
    let n = half.len();
    half[n / 2..n * 3 / 4].fill(0xff);
    std::fs::write(&t, &half).unwrap();
    let begun = t.dir.join("begun.db");
    assert!(Db::open(&t).unwrap().copy_to(&begun).is_err());
    assert!(begun.exists(), "the copy got as far as making its file");
    for damaged in [vec![7; 9000], half] {
        make_old(&old);
        std::fs::write(&t, damaged).unwrap();
        assert!(daily_backup(&t).is_err(), "the library is damaged");
        assert_eq!(backups_in(&t.dir), [old.file_name().unwrap().to_owned()].into(), "and no half-made one");
        assert!(std::fs::read(&old).unwrap() == kept);
    }

    std::fs::remove_file(&t).unwrap();
    let second = write_one(&t, 2);
    make_old(&old);
    let new = daily_backup(&t).unwrap().expect("works again");
    assert_ne!(new, old);
    assert!(std::fs::read(&old).unwrap() == kept);
    assert_eq!(read_all(&old), [first]);
    assert_eq!(read_all(&new), [second]);
}

/// Two more old backups than are kept, all of them really made from the library `t`.
fn nine_old_backups(t: &Path) -> Vec<PathBuf> {
    let first = daily_backup(t).unwrap().unwrap();
    let all: Vec<PathBuf> = (11..=19).map(|k| first.with_file_name(format!("notes-{k:014}.db"))).collect();
    for f in &all {
        std::fs::copy(&first, f).unwrap();
        make_old(f);
    }
    std::fs::remove_file(first).unwrap();
    all
}

fn file_names<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> BTreeSet<OsString> {
    paths.into_iter().map(|p| p.file_name().unwrap().to_owned()).collect()
}

#[test]
fn only_our_own_old_backups_are_deleted() {
    let t = temp("rotate");
    let first = write_one(&t, 1);
    let ours = nine_old_backups(&t);
    let dir = t.dir.join("backups");
    // Real copies under names that no backup gets, and files with a right name that are something else. Some are
    // newer than any backup, and all were made just now.
    let mut others: Vec<PathBuf> = ["notes-from mum.db", "notes-1.db", "notes-000000000000001.db", "notes-00000000000001.txt"].map(|n| dir.join(n)).into();
    #[cfg(unix)]
    others.push(dir.join(<OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"notes-0000000000000\xff.db")));
    for f in &others {
        std::fs::copy(&ours[0], f).unwrap();
    }
    let names = ["1", "2", "3", "4", "5"].map(|k| [dir.join(format!("notes-0000000000000{k}.db")), dir.join(format!("notes-9999999999999{k}.db"))]);
    let foreign = t.dir.join("foreign.db");
    Db::open(&foreign).unwrap().exec("CREATE TABLE x(a)").unwrap();
    // From before backups said where they came from.
    let unmarked = t.dir.join("unmarked.db");
    old_library(&unmarked);
    // One that has been opened since, and so may have got new notes.
    let opened = t.dir.join("opened.db");
    std::fs::copy(&ours[0], &opened).unwrap();
    drop(open(&opened));
    let text = t.dir.join("text");
    std::fs::write(&text, "x").unwrap();
    for (from, to) in [&foreign, &unmarked, &opened, &text, &t.library].into_iter().zip(&names) {
        for f in to {
            std::fs::copy(from, f).unwrap();
            others.push(f.clone());
        }
    }
    // Our own, but somebody is using it or did not close it.
    for (n, end) in [("notes-00000000000006.db", "-wal"), ("notes-00000000000007.db", "-journal")] {
        std::fs::copy(&ours[0], dir.join(n)).unwrap();
        std::fs::write(plus(&dir.join(n), end), "x").unwrap();
        others.extend([dir.join(n), plus(&dir.join(n), end)]);
    }
    let bytes: Vec<_> = others.iter().map(|f| std::fs::read(f).unwrap()).collect();
    let new = daily_backup(&t).unwrap().expect("what is not ours does not count as today's backup");
    assert_eq!(read_all(&new), [first]);
    assert_eq!(backups_in(&t.dir), file_names(ours[3..].iter().chain(&others).chain([&new])));
    assert!(others.iter().map(|f| std::fs::read(f).unwrap()).eq(bytes), "and is not changed");
}

#[test]
fn only_real_files_count_as_backups() {
    let t = temp("kinds");
    let first = write_one(&t, 1);
    let ours = nine_old_backups(&t);
    let dir = t.dir.join("backups");
    let mut others = vec![];
    // Both the oldest and the newest name, each made just now.
    for n in ["notes-00000000000001.db", "notes-99999999999998.db"] {
        others.push(dir.join(n));
        std::fs::create_dir(dir.join(n)).unwrap();
    }
    #[cfg(unix)]
    {
        // Links to what would count if it were in the folder itself.
        let elsewhere = t.dir.join("elsewhere.db");
        std::fs::copy(&ours[0], &elsewhere).unwrap();
        for n in ["notes-00000000000002.db", "notes-99999999999999.db"] {
            others.push(dir.join(n));
            std::os::unix::fs::symlink(&elsewhere, dir.join(n)).unwrap();
        }
    }
    let new = daily_backup(&t).unwrap().expect("a folder or a link is not today's backup");
    assert_eq!(backups_in(&t.dir), file_names(ours[3..].iter().chain(&others).chain([&new])));
    assert_eq!(read_all(&new), [first]);
}

/// SQLite tidies up a path as text, and can so arrive at a file that the path does not name.
#[test]
fn a_path_that_does_not_name_a_file_never_reaches_one_nearby() {
    let outer = temp("folded");
    // One level down, so that going up stays inside this test's folder.
    let dir = outer.dir.join("in");
    let t = dir.join("notes.db");
    let first = write_one(&t, 1);
    let source = dir.join("source.db");
    write_one(&source, 2);
    std::fs::write(dir.join("somefile"), "x").unwrap();
    // SQLite is willing to fill an empty file.
    std::fs::write(dir.join("empty.db"), "").unwrap();
    let (names, bytes) = (names_in(&dir), std::fs::read(&t).unwrap());
    let from = Db::open(&source).unwrap();

    let mut wrong: Vec<String> = vec!["".into(), "/".into(), "/.".into(), "/..".into()];
    for f in ["notes.db", "empty.db"] {
        wrong.extend(["/", "//", "/.", "/./", "/..", "/x/.."].map(|end| format!("/{f}{end}")));
        // Windows itself tidies up these two, so there they do name the file.
        if cfg!(unix) {
            wrong.extend(["somefile/..", "somefile/.", "missing/..", "somefile/../missing/.."].map(|d| format!("/{d}/{f}")));
        }
    }
    let mut accepted = vec![];
    for w in &wrong {
        let p = plus(&dir, w);
        let tries = [
            ("Store::open", Store::open(&p, || {}).is_ok()),
            ("Db::open", Db::open(&p).is_ok()),
            ("copy_to", from.copy_to(&p).is_ok()),
            ("daily_backup", daily_backup(&p).is_ok()),
        ];
        accepted.extend(tries.iter().filter(|t| t.1).map(|t| format!("{} {w:?}", t.0)));
        if names_in(&dir) != names {
            accepted.push(format!("new files after {w:?}"));
            names_in(&dir).difference(&names).for_each(|n| drop(std::fs::remove_dir_all(dir.join(n))));
        }
    }
    assert!(accepted.is_empty(), "{accepted:#?}");
    assert_eq!(names_in(&outer.dir), ["in".into()].into());
    assert!(std::fs::read(&t).unwrap() == bytes);
    assert_eq!(std::fs::read(dir.join("empty.db")).unwrap(), b"");
    drop(from);

    // Not "already done today" either.
    daily_backup(&t).unwrap().unwrap();
    assert!(daily_backup(&plus(&t, "/")).is_err());
    assert_eq!(read_all(&t), [first]);
}

#[test]
fn paths_through_other_folders_go_where_the_file_system_says() {
    let t = temp("through");
    let first = write_one(&t, 1);
    std::fs::create_dir_all(t.dir.join("real/deep")).unwrap();
    assert_eq!(read_all(&t.dir.join("real/deep/../../notes.db")), [first.clone()]);
    assert_eq!(read_all(&t.dir.join("real/./../notes.db")), [first.clone()]);
    #[cfg(unix)]
    {
        // Up from a link is up from where it leads.
        std::os::unix::fs::symlink("real/deep", t.dir.join("link")).unwrap();
        let second = write_one(&t.dir.join("link/../notes.db"), 2);
        assert_eq!(read_all(&t.dir.join("real/notes.db")), [second.clone()]);
        let backup = daily_backup(&t.dir.join("link/../notes.db")).unwrap().unwrap();
        assert_eq!(read_all(&t.dir.join("real/backups").join(backup.file_name().unwrap())), [second]);
    }
    assert_eq!(read_all(&t), [first]);
}

/// Where a link leads is for the file system to say. SQLite follows it as text, past what is not there.
#[cfg(unix)]
#[test]
fn a_link_is_used_only_if_it_leads_to_a_file() {
    use std::os::unix::fs::symlink;
    let t = temp("links");
    let first = write_one(&t, 1);
    std::fs::create_dir(t.dir.join("folder")).unwrap();
    let empty = t.dir.join("empty.db");
    let bytes = std::fs::read(&t).unwrap();
    let from = Db::open(&t.dir.join("source.db")).unwrap();
    from.exec("CREATE TABLE x(a)").unwrap();
    let link = t.dir.join("alias");
    let mut wrong = vec![];
    for to in [
        "missing/../notes.db", "missing/../empty.db", "notes.db/", "empty.db/", "notes.db/.", "empty.db/.",
        "source.db/../notes.db", "source.db/../empty.db", "folder", "nowhere.db", "alias",
    ] {
        // One at a time and from a fresh start, so that each shows what it does itself.
        for (how, attempt) in [
            ("Store::open", &(|| Store::open(&link, || {}).is_ok()) as &dyn Fn() -> bool),
            ("Db::open", &|| Db::open(&link).is_ok_and(|db| db.exec("CREATE TABLE stray(a)").is_ok())),
            ("copy_to", &|| from.copy_to(&link).is_ok()),
            ("daily_backup", &|| daily_backup(&link).is_ok()),
        ] {
            std::fs::write(&t, &bytes).unwrap();
            std::fs::write(&empty, "").unwrap();
            symlink(to, &link).unwrap();
            let names = names_in(&t.dir);
            if attempt() {
                wrong.push(format!("{how} accepted a link to {to:?}"));
            }
            if std::fs::read(&t).unwrap() != bytes || std::fs::read(&empty).unwrap() != b"" {
                wrong.push(format!("{how} changed a neighbour through a link to {to:?}"));
            }
            for new in names_in(&t.dir).difference(&names) {
                wrong.push(format!("{how} made {new:?} through a link to {to:?}"));
                let new = t.dir.join(new);
                let _ = std::fs::remove_file(&new).or_else(|_| std::fs::remove_dir_all(&new));
            }
            std::fs::remove_file(&link).unwrap();
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // A link that does lead to a file is that file.
    for to in ["notes.db", "folder/../notes.db", "./notes.db"] {
        symlink(to, &link).unwrap();
        assert_eq!(read_all(&link), [first.clone()], "{to}");
        std::fs::remove_file(&link).unwrap();
    }
}

#[test]
fn a_path_that_cannot_be_looked_up_is_reported() {
    let t = temp("lookup");
    let long = t.dir.join("x".repeat(300));
    let e = Db::open(&long).err().unwrap();
    assert!(e.message.contains("cannot be looked up"), "{e}");
    assert_eq!(names_in(&t.dir), [].into());
}

#[test]
fn a_folder_that_cannot_be_made_is_reported() {
    let t = temp("folder");
    std::fs::write(t.dir.join("somefile"), "x").unwrap();
    let e = Store::open(&t.dir.join("somefile/new/notes.db"), || {}).err().unwrap();
    assert!(e.message.contains("could not make the folder"), "{e}");
    assert_eq!(names_in(&t.dir), ["somefile".into()].into());
}

/// SQLite would turn the name into UTF-16 and back, which changes a name that is not valid UTF-8.
#[test]
fn a_database_not_stored_as_utf8_is_not_copied() {
    for encoding in ["UTF-16le", "UTF-16be"] {
        let t = temp(encoding);
        let db = Db::open(&t).unwrap();
        db.exec(&format!("PRAGMA encoding='{encoding}'; CREATE TABLE x(a); INSERT INTO x VALUES('a')")).unwrap();
        let sibling = t.dir.join("copy-\u{FFFD}.db");
        let mut targets = vec![t.dir.join("copy.db")];
        #[cfg(unix)]
        targets.push(t.dir.join(<OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"copy-\xff.db")));
        for target in &targets {
            let r = db.copy_to(target);
            assert_eq!(names_in(&t.dir), ["notes.db".into()].into(), "copy_to {target:?} gave {r:?}");
            assert!(r.unwrap_err().message.contains("UTF-8"));
        }
        // An empty file is one that SQLite would fill.
        std::fs::write(&sibling, "").unwrap();
        for target in &targets {
            assert!(db.copy_to(target).is_err());
        }
        assert_eq!(std::fs::read(&sibling).unwrap(), b"");
        assert_eq!(names_in(&t.dir).len(), 2);
    }
}

#[test]
fn a_failing_test_removes_its_own_folder_and_no_other() {
    let t = temp("outer");
    let out = child("child_that_fails", &t).output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(101), "the failure still counts: {said}");
    assert!(said.contains("failed on purpose"), "{said}");
    let left: Vec<PathBuf> = std::fs::read_dir(&t.dir).unwrap().map(|f| f.unwrap().path()).collect();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(std::fs::read(left[0].join("notes.db")).unwrap(), b"somebody else's");
}

/// Not a test by itself: `a_failing_test_removes_its_own_folder_and_no_other` runs it.
#[test]
fn child_that_fails() {
    let Some(dir) = given_folder("child_that_fails") else { return };
    // The very folder that temp_in tries first is already there.
    let taken = dir.join(format!("nightink-test-{}-0-same", std::process::id()));
    std::fs::create_dir(&taken).unwrap();
    std::fs::write(taken.join("notes.db"), "somebody else's").unwrap();
    let t = temp_in(&dir, "same", &AtomicU32::new(0));
    assert_ne!(t.dir, taken);
    write_one(&t, 1);
    let _open = open(&t);
    panic!("failed on purpose");
}

/// The variables of `child` without a folder that proves them, as if left over from something else.
#[test]
fn inherited_variables_make_no_test_write() {
    let t = temp("inherited");
    for test in ["child_writer", "child_special_names", "child_that_fails"] {
        let key = format!("{test} 1 1");
        for (dir, has_key) in [(t.dir.as_path(), None), (Path::new("."), Some(&key)), (&t.dir, Some(&format!("other {key}")))] {
            if let Some(k) = has_key {
                std::fs::write(t.dir.join(KEY_FILE), k).unwrap();
            }
            let before = names_in(&t.dir);
            let started = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test])
                .envs([("NIGHTINK_AGAIN", "1"), ("NIGHTINK_CHILD_KEY", &key)])
                .env("NIGHTINK_CHILD", dir)
                .current_dir(&t.dir)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let mut child = Running(started);
            // child_writer would go on writing if it took this for real.
            let since = Instant::now();
            while child.0.try_wait().unwrap().is_none() && since.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.0.kill();
            assert!(child.0.wait().unwrap().success(), "{test} did something");
            assert_eq!(names_in(&t.dir), before, "{test}");
            let _ = std::fs::remove_file(t.dir.join(KEY_FILE));
        }
    }
}

// ---- opening, closing and backing up ---------------------------------------------------------------

/// For a test that might wait for ever: runs it in a program of its own, which can be stopped. Only when that has
/// ended is the folder removed.
fn alone(test: &str, seconds: u64) {
    let t = temp(test);
    let mut running = Running(child(test, &t).stdout(std::process::Stdio::null()).spawn().unwrap());
    let since = Instant::now();
    let status = loop {
        if let Some(s) = running.0.try_wait().unwrap() {
            break s;
        }
        assert!(since.elapsed() < Duration::from_secs(seconds), "{test} is still busy after {seconds} s");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "{test} failed, see above");
    assert!(!t.dir.join(KEY_FILE).exists(), "{test} did nothing");
}

/// What version 1 of the format looked like at first, with one page and one stroke.
const FIRST_FORMAT: &str = "
PRAGMA journal_mode=WAL;
BEGIN;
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
PRAGMA application_id=0x4E494E4B;
PRAGMA user_version=1;
INSERT INTO setting VALUES('from','the first format');
COMMIT;
";

fn old_library(path: &Path) -> Db {
    let db = Db::open(path).unwrap();
    db.exec(FIRST_FORMAT).unwrap();
    db
}

/// Copies a library as a crash would leave it: with the newest changes in the -wal file.
fn copy_live(from: &Path, to: &Path) {
    std::fs::copy(from, to).unwrap();
    std::fs::copy(plus(from, "-wal"), plus(to, "-wal")).unwrap();
}

fn id_of(path: &Path) -> String {
    let db = Db::open(path).unwrap();
    let mut st = db.prepare("SELECT id FROM identity").unwrap();
    assert!(st.next().unwrap());
    let id = st.text(0);
    assert!(!st.next().unwrap(), "just one");
    id
}

fn contents_of(dir: &Path) -> BTreeMap<OsString, Vec<u8>> {
    names_in(dir).into_iter().map(|n| (n.clone(), std::fs::read(dir.join(n)).unwrap())).collect()
}

#[test]
fn files_that_are_not_ours_or_newer_stay_exactly_as_they_are() {
    let t = temp("foreign");
    let make = t.dir.join("make.db");
    let cases: [(&str, &str, bool); 8] = [
        ("another program's", "CREATE TABLE x(a); INSERT INTO x VALUES(1)", false),
        ("another program's, in WAL mode", "PRAGMA journal_mode=WAL; CREATE TABLE x(a)", false),
        ("another program's, with changes in the -wal file", "PRAGMA journal_mode=WAL; CREATE TABLE x(a)", true),
        ("another program's that says so", "PRAGMA application_id=7; CREATE TABLE x(a)", false),
        ("another program's without tables", "PRAGMA user_version=0; PRAGMA application_id=0; CREATE TABLE x(a); DROP TABLE x", false),
        ("newer", "ours; PRAGMA user_version=2; CREATE TABLE later(a)", false),
        ("newer, but only the -wal file says so", "ours; PRAGMA wal_checkpoint(TRUNCATE); PRAGMA user_version=2; CREATE TABLE later(a)", true),
        ("ours no longer, but only the -wal file says so", "ours; PRAGMA wal_checkpoint(TRUNCATE); PRAGMA application_id=7", true),
    ];
    for (k, (what, sql, live)) in cases.into_iter().enumerate() {
        let dir = t.dir.join(k.to_string());
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("notes.db");
        let db = match sql.strip_prefix("ours; ") {
            Some(sql) => {
                let db = old_library(&make);
                db.exec(sql).unwrap();
                db
            }
            None => {
                let db = Db::open(&make).unwrap();
                db.exec(sql).unwrap();
                db
            }
        };
        if live {
            copy_live(&make, &path);
        }
        drop(db);
        if !live {
            std::fs::copy(&make, &path).unwrap();
        }
        std::fs::remove_file(&make).unwrap();
        let before = contents_of(&dir);
        let e = Store::open(&path, || {}).err().unwrap_or_else(|| panic!("opened {what}"));
        assert!(e.message.contains(if what.starts_with("newer") { "newer version" } else { "not a NightInk library" }), "{what}: {e}");
        assert!(contents_of(&dir) == before, "{what}: Store::open changed something");
        assert!(daily_backup(&path).is_err(), "{what}");
        assert!(contents_of(&dir) == before, "{what}: daily_backup changed something");
    }
}

/// A file that was replaced while the -wal of the one before it stayed. SQLite would mix the two.
#[test]
fn a_wal_file_that_does_not_belong_to_its_file_is_not_used() {
    let t = temp("mixed");
    let wal_of = |name: &str, sql: &str| {
        let p = t.dir.join(name);
        let db = Db::open(&p).unwrap();
        db.exec(sql).unwrap();
        std::fs::read(plus(&p, "-wal")).unwrap()
    };
    let theirs = "CREATE TABLE x(a); INSERT INTO x VALUES('theirs')";
    let in_wal_mode = &format!("PRAGMA journal_mode=WAL; {theirs}");
    let newer = &format!("{FIRST_FORMAT} PRAGMA user_version=2; {theirs}");
    let ours = wal_of("a", FIRST_FORMAT);
    // Notes that were added after the header had reached the file.
    let ours_later = wal_of("b", &format!("{FIRST_FORMAT} PRAGMA wal_checkpoint(TRUNCATE); INSERT INTO setting VALUES('k','v')"));
    let from = |wal: &[u8]| {
        std::fs::write(t.dir.join("w"), wal).unwrap();
        nightink::wal::header(&t.dir.join("w")).unwrap().map(|h| h[68..72].to_vec())
    };
    assert_eq!((from(&ours), from(&ours_later)), (Some(b"NINK".to_vec()), None));
    let cases = [
        ("theirs, our -wal", theirs, &ours),
        ("theirs in WAL mode, our -wal", in_wal_mode, &ours),
        ("theirs, our -wal without a header", theirs, &ours_later),
        ("theirs, empty but with their number, our -wal", "PRAGMA application_id=7", &ours),
        ("newer, our -wal", newer, &ours),
        ("newer, our -wal without a header", newer, &ours_later),
        ("ours, their -wal", FIRST_FORMAT, &wal_of("c", in_wal_mode)),
        ("ours, newer -wal", FIRST_FORMAT, &wal_of("d", newer)),
    ];
    for (k, (what, sql, wal)) in cases.into_iter().enumerate() {
        let dir = t.dir.join(format!("case{k}"));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("notes.db");
        Db::open(&path).unwrap().exec(sql).unwrap();
        std::fs::write(plus(&path, "-wal"), wal).unwrap();
        let before = contents_of(&dir);
        let e = Store::open(&path, || {}).err().unwrap_or_else(|| panic!("opened {what}"));
        assert!(e.message.contains(if what.contains("newer") { "newer version" } else { "not a NightInk library" }), "{what}: {e}");
        assert!(daily_backup(&path).is_err(), "{what}");
        assert!(contents_of(&dir) == before, "{what}: something changed");
    }
}

/// Compares with SQLite itself, for a -wal file cut off at many places.
#[test]
fn the_wal_file_is_read_as_sqlite_reads_it() {
    for (page_size, restart) in [(512, false), (4096, false), (4096, true), (65536, false)] {
        let t = temp("wal");
        let db = Db::open(&t).unwrap();
        db.exec(&format!("PRAGMA page_size={page_size}; PRAGMA journal_mode=WAL; PRAGMA user_version=1000; PRAGMA wal_checkpoint(TRUNCATE)")).unwrap();
        for v in 1..=12 {
            // Some transactions change the header and some do not, and some take several pages.
            db.exec(&format!("BEGIN; CREATE TABLE t{v}(a); INSERT INTO t{v} VALUES(zeroblob({})); PRAGMA user_version={v}; COMMIT; INSERT INTO t1 VALUES(1)", v * 300)).unwrap();
        }
        if restart {
            // SQLite writes from the start of the file again and leaves the old rest behind.
            db.exec("PRAGMA wal_checkpoint(RESTART)").unwrap();
            (20..26).for_each(|v| db.exec(&format!("PRAGMA user_version={v}")).unwrap());
        }
        let whole = std::fs::read(plus(&t, "-wal")).unwrap();
        let copy = t.dir.join("copy.db");
        let mut r = Rng(page_size as u64);
        let mut seen = BTreeSet::new();
        for k in 0..60 {
            let mut wal = whole[..if k == 0 { whole.len() } else { r.below(whole.len()) }].to_vec();
            if k % 3 == 1 {
                wal.extend((0..900).map(|_| r.next() as u8));
            } else if k % 3 == 2 && wal.len() > 100 {
                let at = r.below(wal.len());
                wal[at] ^= 1;
            }
            let _ = std::fs::remove_file(plus(&copy, "-shm"));
            std::fs::copy(&t, &copy).unwrap();
            std::fs::write(plus(&copy, "-wal"), &wal).unwrap();
            let version = |h: &[u8]| u32::from_be_bytes(h[60..64].try_into().unwrap()) as i64;
            let ours = nightink::wal::header(&plus(&copy, "-wal")).unwrap().map_or_else(|| version(&std::fs::read(&copy).unwrap()), |h| version(&h));
            let theirs = Db::open(&copy).unwrap().int("PRAGMA user_version", &[]).unwrap().unwrap();
            assert_eq!(ours, theirs, "page size {page_size}, case {k}, {} bytes", wal.len());
            seen.insert(ours);
        }
        assert!(seen.len() > 3, "{seen:?}");
    }
}

#[test]
fn libraries_of_the_first_format_still_open_and_get_an_identity() {
    let t = temp("first-format");
    let (closed, crashed) = (t.dir.join("closed.db"), t.dir.join("crashed.db"));
    let db = old_library(&closed);
    copy_live(&closed, &crashed);
    assert_eq!(std::fs::read(&crashed).unwrap()[60..72], [0; 12], "only the -wal says whose it is");
    drop(db);
    for path in [&closed, &crashed] {
        let (s, c) = Store::open(path, || {}).unwrap();
        assert_eq!((c.created, c.settings["from"].as_str()), (false, "the first format"));
        s.close().unwrap();
        let id = id_of(path);
        assert_eq!(id.len(), 32);
        drop(open(path));
        assert_eq!(id_of(path), id, "it keeps the identity");
    }
    assert_ne!(id_of(&closed), id_of(&crashed));
    // Backed up before it was ever opened by a version that knows identities.
    let path = t.dir.join("sub.db");
    drop(old_library(&path));
    assert_eq!(id_of(&daily_backup(&path).unwrap().unwrap()), id_of(&path));
}

#[test]
fn a_new_library_says_that_it_is_new() {
    let t = temp("new");
    let created = |p: &Path| Store::open(p, || {}).unwrap().1.created;
    assert!(created(&t));
    assert!(!created(&t));
    let empty = t.dir.join("empty.db");
    std::fs::write(&empty, "").unwrap();
    assert!(created(&empty));
    // The library is gone, but its newest notes are not.
    for main in [None, Some("")] {
        let gone = t.dir.join("gone.db");
        if let Some(m) = main {
            std::fs::write(&gone, m).unwrap();
        }
        std::fs::write(plus(&gone, "-wal"), "precious").unwrap();
        let names = names_in(&t.dir);
        let e = Store::open(&gone, || {}).err().unwrap();
        assert!(e.message.contains("may still hold notes"), "{e}");
        assert!(daily_backup(&gone).is_err());
        assert_eq!(names_in(&t.dir), names);
        assert_eq!(std::fs::read(plus(&gone, "-wal")).unwrap(), b"precious");
    }
}

#[test]
fn a_missing_library_is_not_backed_up_and_costs_no_backup() {
    let t = temp("missing");
    let e = daily_backup(&t).unwrap_err();
    assert!(e.contains("no library"), "{e}");
    assert_eq!(names_in(&t.dir), [].into());
    std::fs::write(&t, "").unwrap();
    assert!(daily_backup(&t).is_err());
    assert_eq!(names_in(&t.dir), ["notes.db".into()].into());
    assert_eq!(std::fs::read(&t).unwrap(), b"");
    std::fs::remove_file(&t).unwrap();

    let first = write_one(&t, 1);
    let old = nine_old_backups(&t);
    std::fs::remove_file(&t).unwrap();
    assert!(daily_backup(&t).is_err());
    assert_eq!(backups_in(&t.dir), file_names(&old));
    assert!(!t.exists());
    // A new one under the same name is another library. However long it is used, it leaves the old one's alone.
    write_one(&t, 2);
    for _ in 0..9 {
        let new = daily_backup(&t).unwrap().expect("the old library's do not count");
        make_old(&new);
    }
    assert_eq!(backups_in(&t.dir).len(), old.len() + 7);
    assert_eq!(read_all(&old[0]), [first]);
}

#[test]
fn libraries_in_one_folder_have_their_own_backups() {
    let t = temp("neighbours");
    let (a, b, copy) = (t.library.clone(), t.dir.join("other.db"), t.dir.join("copy.db"));
    let first = write_one(&a, 1);
    let second = write_one(&b, 2);
    let from_a = nine_old_backups(&a);
    let new_a = daily_backup(&a).unwrap().unwrap();
    let new_b = daily_backup(&b).unwrap().expect("the other library's do not count");
    assert_eq!((read_all(&new_a), read_all(&new_b)), (vec![first.clone()], vec![second]));
    assert_eq!(backups_in(&t.dir), file_names(from_a[3..].iter().chain([&new_a, &new_b])));

    // A copy of the file is the same library in every way but its name. It counts as another one.
    std::fs::copy(&a, &copy).unwrap();
    assert_eq!(id_of(&a), id_of(&copy));
    let new_copy = daily_backup(&copy).unwrap().expect("the original's do not count");
    assert_eq!(read_all(&new_copy), [first]);
    assert!(from_a[3].exists());
    for l in [&b, &copy] {
        make_old(&new_b);
        make_old(&new_copy);
        daily_backup(l).unwrap().unwrap();
    }
    assert!(from_a[3..].iter().chain([&new_b, &new_copy]).all(|p| p.exists()));
}

#[test]
fn a_backup_that_is_open_is_never_deleted() {
    let t = temp("in-use");
    write_one(&t, 1);
    let old = nine_old_backups(&t);
    let (s, mut l) = open(&old[0]);
    let (page, _) = (l.page_in(1).unwrap(), l.item_id());
    let added = ink(5, &mut Rng(5), 9.0);
    s.save(vec![put(page, &added)]);
    assert!(s.flush());
    make_old(&old[0]);
    daily_backup(&t).unwrap().unwrap();
    assert!(!old[1].exists(), "others do go");
    s.close().unwrap();
    make_old(&old[0]);
    for _ in 0..3 {
        make_old(&daily_backup(&t).unwrap().map_or(old[0].clone(), |p| p));
    }
    assert!(read_all(&old[0]).contains(&added), "nor after it was closed");
}

#[test]
fn backups_at_the_same_moment_make_only_one() {
    let Some(dir) = given_folder("backups_at_the_same_moment_make_only_one") else {
        return alone("backups_at_the_same_moment_make_only_one", 60);
    };
    let path = dir.join("notes.db");
    let first = write_one(&path, 1);
    let runs: Vec<_> = (0..6).map(|_| path.clone()).map(|p| std::thread::spawn(move || daily_backup(&p))).collect();
    let runs: Vec<_> = runs.into_iter().map(|r| r.join().unwrap()).collect();
    let made: Vec<PathBuf> = runs
        .into_iter()
        .filter_map(|r| r.unwrap_or_else(|e| { assert!(e.contains("try again") || e.contains("locked"), "{e}"); None }))
        .collect();
    assert_eq!(made.len(), 1);
    assert_eq!(backups_in(&dir), file_names(&made));
    assert_eq!(read_all(&made[0]), [first]);
}

#[test]
fn closing_hands_back_what_could_not_be_saved() {
    let Some(dir) = given_folder("closing_hands_back_what_could_not_be_saved") else {
        return alone("closing_hands_back_what_could_not_be_saved", 60);
    };
    let t = dir.join("notes.db");
    let (s, mut l) = open(&t);
    let (page, e) = l.starter();
    s.save(ops_of(&e));
    let one = ink(1, &mut Rng(1), 1.0);
    s.save(vec![put(page, &one)]);
    s.close().unwrap();
    assert_eq!(read_all(&t), [one.clone()], "closing saves without a flush");

    let other = Db::open(&t).unwrap();
    let (s, _) = open(&t);
    other.exec("BEGIN IMMEDIATE").unwrap();
    let more: Vec<Item> = (2..=4).map(|id| ink(id, &mut Rng(id as u64), 1.0)).collect();
    more.iter().for_each(|i| s.save(vec![put(page, i)]));
    let left = s.close().unwrap_err();
    assert!(left.refused.is_empty() && left.why.contains("locked"), "{}", left.why);
    let ids: Vec<Id> = left.waiting.iter().map(|o| if let Op::PutItem { item, .. } = o { item.id } else { panic!("{o:?}") }).collect();
    assert_eq!(ids, [2, 3, 4]);
    // Just dropping it does not hang either.
    let (s, _) = {
        other.exec("ROLLBACK").unwrap();
        open(&t)
    };
    other.exec("BEGIN IMMEDIATE").unwrap();
    s.save(vec![put(page, &more[0])]);
    drop(s);
    other.exec("ROLLBACK").unwrap();
    // What was handed back can be saved later.
    let (s, _) = open(&t);
    s.save(left.waiting);
    s.close().unwrap();
    assert_eq!(read_all(&t), [vec![one], more].concat());
}

#[test]
fn a_refused_edit_costs_no_other_and_flush_never_hides_it() {
    let t = temp("refused-edit");
    let (s, mut l) = open(&t);
    let (page, e) = l.starter();
    s.save(ops_of(&e));
    assert!(s.flush());
    // Settings cannot be saved for now, for a reason that goes away again.
    let other = Db::open(&t).unwrap();
    other.exec("CREATE TRIGGER stop BEFORE INSERT ON setting BEGIN INSERT INTO not_there VALUES(1); END").unwrap();
    let good = |id| put(page, &ink(id, &mut Rng(id as u64), 1.0));
    let bad = |id| {
        let mut i = ink(id, &mut Rng(id as u64), 1.0);
        i.bounds.x0 = f32::NAN;
        put(page, &i)
    };
    let set = |v: &str| Op::PutSetting { key: "k".into(), value: v.into() };
    // The order matters: the last value must win, and item 1 must be gone in the end.
    s.save(vec![good(1), bad(2), good(3), set("a"), good(4), bad(5), set("b"), Op::DeleteItem { id: 1 }]);
    assert!(!s.flush());
    let events: Vec<Event> = s.events.try_iter().collect();
    assert!(matches!(&events[..], [Event::Refused(1, _), Event::SaveFailed(_)]), "{events:?}");
    let ids = || s.read_page(page).unwrap().iter().map(|i| i.id).collect::<Vec<_>>();
    assert_eq!(ids(), [1], "nothing after the obstacle is saved before it");
    assert!(!s.flush());

    other.exec("CREATE TABLE not_there(a)").unwrap();
    assert!(!s.flush(), "two edits were refused, and nobody has asked for them");
    assert_eq!(ids(), [3, 4]);
    assert_eq!(other.prepare("SELECT value FROM setting WHERE key='k'").map(|mut st| { st.next().unwrap(); st.text(0) }).unwrap(), "b");
    let refused = s.take_refused();
    assert!(refused.iter().all(|r| r.why.contains("NOT NULL")));
    let ids: Vec<Id> = refused.iter().map(|r| if let Op::PutItem { item, .. } = &r.op { item.id } else { 0 }).collect();
    assert_eq!(ids, [2, 5]);
    assert!(s.flush());
    assert!(s.take_refused().is_empty());
    // A constraint error from a trigger is not the fault of the data, so the edit can still be saved.
    other.exec("CREATE TRIGGER no BEFORE INSERT ON setting BEGIN SELECT RAISE(ABORT,'not now'); END").unwrap();
    assert_eq!(s.waiting(), (0, 0));
    s.save(vec![good(8), set("c"), good(7)]);
    assert!(!s.flush());
    let (edits, bytes) = s.waiting();
    assert!(edits == 3 && bytes > 3 * size_of::<Op>(), "{bytes}");
    s.save(vec![Op::PutAsset { id: 9, mime: String::new(), data: Arc::new(vec![0; 1_000_000]) }]);
    assert!(s.waiting().0 == 4 && (1_000_000..1_010_000).contains(&(s.waiting().1 - bytes)));
    other.exec("DROP TRIGGER no").unwrap();
    assert!(s.flush());
    assert_eq!(s.waiting(), (0, 0));
    // One that nobody asks for comes back on closing.
    s.save(vec![bad(6)]);
    let left = s.close().unwrap_err();
    assert_eq!((left.waiting.len(), left.refused.len()), (0, 1));
}

#[test]
fn a_draft_that_cannot_be_restored_is_kept() {
    let t = temp("drafts");
    let one = write_one(&t, 1);
    let page = open(&t).1.page_in(1).unwrap();
    let data = encode_ink(one.stroke().unwrap());
    for (n, (id, on, bytes, why)) in [(50, page, &b"\xffwhat is this"[..], "damaged"), (51, 777, &data, "no longer exists")].into_iter().enumerate() {
        let db = Db::open(&t).unwrap();
        db.run("INSERT INTO draft VALUES(?,?,?,?)", &[id.into(), on.into(), 9.into(), bytes.into()]).unwrap();
        let (s, c) = Store::open(&t, || {}).unwrap();
        assert!(!c.recovered_stroke && c.kept_draft.as_ref().is_some_and(|w| w.contains(why)), "{:?}", c.kept_draft);
        // It is not in the way of a new one, which is restored as always.
        let new = ink(100 + id, &mut Rng(id as u64), 5.0);
        s.save(vec![Op::Draft { page, item: Arc::new(new.clone()) }]);
        assert!(s.flush());
        drop(s);
        let (_s, c) = Store::open(&t, || {}).unwrap();
        assert!(c.recovered_stroke && c.kept_draft.is_none(), "reported and restored once");
        let mut st = db.prepare("SELECT id,page,z,data FROM kept_draft ORDER BY rowid").unwrap();
        (0..=n).for_each(|_| assert!(st.next().unwrap()));
        assert_eq!((st.int(0), st.int(1), st.int(2), st.blob(3)), (id, on, 9, bytes));
        assert!(!st.next().unwrap());
    }
    let (_s, c) = Store::open(&t, || {}).unwrap();
    assert!(!c.recovered_stroke && c.kept_draft.is_none());
    assert_eq!(read_all(&t).iter().map(|i| i.id).collect::<Vec<_>>(), [1, 150, 151]);
}

#[test]
fn a_draft_is_only_dropped_if_the_same_stroke_is_there() {
    let t = temp("draft-clash");
    let one = write_one(&t, 1);
    let db = Db::open(&t).unwrap();
    let page = open(&t).1.page_in(1).unwrap();
    let section = db.int("SELECT parent FROM node WHERE id=?", &[page.into()]).unwrap().unwrap();
    let (same, other) = (encode_ink(one.stroke().unwrap()), encode_ink(ink(9, &mut Rng(9), 1.0).stroke().unwrap()));
    let cases = [
        (1, page, &same, None),
        (1, page, &other, Some("something else")),
        (1, section, &same, Some("something else")),
        (60, section, &other, Some("no longer exists")),
    ];
    let mut kept = 0;
    for (id, on, data, why) in cases {
        db.run("INSERT INTO draft VALUES(?,?,9,?)", &[id.into(), on.into(), data.as_slice().into()]).unwrap();
        let (_s, c) = Store::open(&t, || {}).unwrap();
        assert!(!c.recovered_stroke);
        assert_eq!(c.kept_draft.is_some(), why.is_some());
        assert!(why.is_none_or(|w| c.kept_draft.unwrap().contains(w)));
        kept += why.is_some() as i64;
        assert_eq!(db.int("SELECT count(*) FROM kept_draft", &[]).unwrap(), Some(kept));
        assert_eq!(db.int("SELECT count(*) FROM draft", &[]).unwrap(), Some(0));
    }
    assert_eq!(read_all(&t), [one]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_path_too_long_for_sqlite_is_called_that() {
    let t = temp("long");
    let deep = (0..6).fold(t.dir.clone(), |p, _| p.join("x".repeat(100))).join("notes.db");
    let e = Store::open(&deep, || {}).err().unwrap();
    assert!(e.message.contains("too long for SQLite"), "{e}");
    // The library still fits, but its backups do not.
    let room = 495 - t.dir.as_os_str().len();
    let edge = t.dir.join("y".repeat(room / 2)).join("y".repeat(room - room / 2 - 2)).join("n.db");
    write_one(&edge, 1);
    let e = daily_backup(&edge).unwrap_err();
    assert!(e.contains("too long for SQLite"), "{e}");
    assert_eq!(backups_in(edge.parent().unwrap()), [].into());
}
