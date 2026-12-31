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
                i = i.transformed(Xform { sx: 1.0, sy: 90.0, dx: 0.0, dy: f64::from(-89.0 * i.bounds.y0) });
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
            6 => l.change(page, |n| { n.style.set_lines(Lines::Grid); n.style.set_spacing(10.0 + step as f32); }),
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

// A checkpoint writes the most recent committed version of each dirty page, in page-number order.
// A process can die after page 1 announces a larger database but before that many pages exist.
fn checkpoint_cut(source: &Path, which: &str) -> Temp {
    let t = temp("checkpoint");
    let mut main = std::fs::read(source).unwrap();
    let wal = std::fs::read(plus(source, "-wal")).unwrap();
    let word = |bytes: &[u8]| u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
    let size = word(&wal[8..]);
    let mut pages = BTreeMap::new();
    let mut committed = 0;
    for frame in wal[32..].chunks_exact(size + 24) {
        if frame[8..16] != wal[16..24] { break; }
        pages.insert(word(frame), &frame[24..]);
        committed = word(&frame[4..]);
    }
    assert!(committed * size > main.len() && committed == word(&pages[&1][28..]));
    let old_len = main.len();
    for (number, page) in pages {
        let copy = match which {
            "first" => number == 1,
            "except first" => number != 1,
            "except last" => number != committed,
            "half" => number <= (committed + old_len / size) / 2,
            _ => panic!(),
        };
        if copy {
            main.resize(main.len().max(number * size), 0);
            main[(number - 1) * size..number * size].copy_from_slice(page);
        }
    }
    if which == "first" { assert_eq!(main.len(), old_len); }
    assert_eq!(main.len() < word(&main[28..]) * size, which != "except first");
    std::fs::write(&t, main).unwrap();
    std::fs::write(plus(&t, "-wal"), wal).unwrap();
    std::fs::copy(plus(source, "-shm"), plus(&t, "-shm")).unwrap();
    t
}

fn assert_integrity(t: &Path) {
    let db = Db::open_existing(t).unwrap();
    let mut check = db.prepare("PRAGMA integrity_check").unwrap();
    assert!(check.next().unwrap());
    assert_eq!(check.text(0), "ok");
    assert!(!check.next().unwrap());
}

// Quiescent, but the writer has not closed: the next launch must work even if
// the previous recovery was followed immediately by a second process death.
fn checkpoint_snapshot(path: &Path) -> Temp {
    let t = temp("second-kill");
    for suffix in ["", "-wal", "-shm", "-editor"] {
        let source = plus(path, suffix);
        if source.exists() { std::fs::copy(source, plus(&t, suffix)).unwrap(); }
    }
    t
}

fn assert_twice(t: &Temp, page: Id, ids: BTreeSet<Id>) {
    for _ in 0..2 {
        let (s, _) = open(t);
        assert_eq!(s.read_page(page).unwrap().iter().map(|i| i.id).collect::<BTreeSet<_>>(), ids);
        s.close().unwrap();
        assert_integrity(t);
    }
}

fn second_kill(more: bool) {
    let source = temp("source");
    let (s, mut l) = open(&source);
    let (page, initial) = l.starter();
    s.save(ops_of(&initial));
    assert!(s.flush());
    let mut r = Rng(249);
    s.save((1..=140).map(|id| put(page, &ink(id, &mut r, id as f32))).collect());
    assert!(s.flush());
    let t = checkpoint_cut(&source, "first");
    s.close().unwrap();
    let (s, _) = open(&t);
    if more {
        s.save((141..=280).map(|id| put(page, &ink(id, &mut r, id as f32))).collect());
        assert!(s.flush());
    }
    let crashed = checkpoint_snapshot(&t);
    s.close().unwrap();
    assert_twice(&crashed, page, (1..=if more { 280 } else { 140 }).collect());
    assert!(checkpoint_pairs(&crashed).is_empty());
}

#[test]
fn checkpoint_cut_then_killed_on_open() { second_kill(false); }

#[test]
fn checkpoint_cut_then_killed_after_more_saves() { second_kill(true); }

#[test]
fn checkpoint_cut_then_killed_after_upgrade() {
    let source = temp("old");
    let db = Db::open(&source).unwrap();
    db.exec(VERSION_1).unwrap();
    let t = checkpoint_cut(&source, "first");
    drop(db);
    let (s, c) = Store::open(&t, || {}).unwrap();
    assert!(c.old_copy.is_some());
    let crashed = checkpoint_snapshot(&t);
    s.close().unwrap();
    assert_twice(&crashed, 3, [1, 2, 3, 5].into());
    assert!(checkpoint_pairs(&crashed).is_empty());
}

#[test]
fn checkpoint_cut_then_killed_during_full_checkpoint() {
    let source = temp("old");
    let db = Db::open(&source).unwrap();
    db.exec(VERSION_1).unwrap();
    let first = checkpoint_cut(&source, "first");
    let half = checkpoint_cut(&source, "half");
    drop(db);
    // The pair is durable, then the recovery checkpoint itself gets only halfway.
    let dir = half.dir.join("backups");
    std::fs::create_dir(&dir).unwrap();
    let prior = dir.join("recovered-00000000000001.db");
    copy_live(&first, &prior);
    let found = pair_bytes(&half);
    assert_twice(&half, 3, [1, 2, 3, 5].into());
    assert!(pair_bytes(&prior) == pair_bytes(&first));
    assert!(checkpoint_pairs(&half).values().any(|pair| pair == &found));
}

// A rollback can leave complete but uncommitted frames. A small commit can
// overwrite only the start of those frames, breaking the checksum chain after it.
fn rollback_cuts(later_stroke: bool) {
    let source = temp("rollback");
    let db = Db::open(&source).unwrap();
    db.exec(VERSION_1).unwrap();
    db.exec("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA cache_size=3;
        INSERT INTO asset VALUES(2,'image/png',zeroblob(25000));
        BEGIN; INSERT INTO asset VALUES(3,'image/png',zeroblob(250000)); ROLLBACK").unwrap();
    if later_stroke {
        db.exec("INSERT INTO item SELECT 6,page,kind,6,x0,y0,x1,y1,tall,asset,modified,data FROM item WHERE id=1").unwrap();
    }
    let (mut main, wal) = pair_bytes(&source);
    let size = u32::from_be_bytes(wal[8..12].try_into().unwrap()) as usize;
    let tail = wal[32..].chunks_exact(size + 24).rev().take_while(|f| f[4..8] == [0; 4]).count();
    assert!(tail > 1);
    db.exec("PRAGMA wal_checkpoint(FULL)").unwrap();
    let (finished, after) = pair_bytes(&source);
    assert!(wal == after && main.len() < finished.len());
    drop(db);
    let mut ids = BTreeSet::from([1, 2, 3, 5]);
    if later_stroke { ids.insert(6); }
    let mut bad = vec![];
    let mut cuts = 0;
    for (i, page) in finished.chunks_exact(size).enumerate() {
        let at = i * size;
        if main.get(at..at + size) == Some(page) { continue; }
        main.resize(main.len().max(at + size), 0);
        main[at..at + size].copy_from_slice(page);
        cuts += 1;
        let t = temp("cut");
        std::fs::write(&t, &main).unwrap();
        std::fs::write(plus(&t, "-wal"), &wal).unwrap();
        match Store::open(&t, || {}) {
            Ok((s, _)) => {
                assert_eq!(s.read_page(3).unwrap().iter().map(|i| i.id).collect::<BTreeSet<_>>(), ids);
                s.close().unwrap();
                assert_integrity(&t);
            }
            Err(e) => bad.push((i + 1, e.code)),
        }
    }
    assert!(cuts > 2);
    assert!(bad.is_empty(), "{tail} tail frames, {cuts} cuts, refused: {bad:?}");
}

#[test]
fn checkpoint_cut_after_rollback() { rollback_cuts(false); }

#[test]
fn checkpoint_cut_after_rollback_and_new_stroke() { rollback_cuts(true); }

#[test]
fn child_checkpoint_writer() {
    let Some(dir) = given_folder("child_checkpoint_writer") else { return };
    let db = Db::open_existing(&dir.join("notes.db")).unwrap();
    db.exec("BEGIN IMMEDIATE").unwrap();
    println!("writer locked");
    std::thread::sleep(Duration::from_secs(30));
}

#[cfg(target_os = "linux")]
#[test]
fn checkpoint_cut_reports_recovery_when_upgrade_then_refuses_for_low_space() {
    use nightink::backup::{DesktopBackup, HEADLESS};
    use nightink::demo_bridge::{launch_pinned, OpenIssue, OwnerExit, Update};

    let source = temp("old");
    let db = Db::open(&source).unwrap();
    db.exec(VERSION_1).unwrap();
    db.exec("DELETE FROM draft; PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    for n in 0..40 { db.exec(&format!("INSERT OR REPLACE INTO setting VALUES('cycle',{n})")).unwrap(); }
    let old = pair_bytes(&source).1;
    db.exec("PRAGMA wal_checkpoint(RESTART); INSERT INTO asset VALUES(2,'image/png',zeroblob(65808));
        BEGIN; INSERT INTO item SELECT 6,page,kind,6,x0,y0,x1,y1,tall,asset,modified,data FROM item WHERE id=1;
        INSERT INTO setting VALUES('late','saved'); COMMIT").unwrap();
    let t = checkpoint_cut(&source, "first");
    drop(db);
    let (main, mut wal) = pair_bytes(&t);
    // As in the current-format case, a stale sector can hide the newest commit.
    let at = 82432;
    assert_eq!(wal[at + 8..at + 16], wal[16..24]);
    assert_ne!(wal[at + 4..at + 8], [0; 4]);
    wal[at..at + 512].copy_from_slice(&old[at..at + 512]);
    std::fs::write(plus(&t, "-wal"), &wal).unwrap();
    std::fs::create_dir(t.dir.join("backups")).unwrap();
    let refuse = || {
        let low = DesktopBackup { available_bytes: |_| Some(55 * 1024 * 1024), ..HEADLESS };
        let (mut bridge, owner) = launch_pinned(t.to_path_buf(), 0, low).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let error = loop {
            match bridge.poll() {
                Update::Idle if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(1)),
                Update::Open(Err(OpenIssue::File(e))) => break e,
                other => panic!("expected a refusal: {other:?}"),
            }
        };
        let OwnerExit::OpenFailed(OpenIssue::File(reason)) = owner.join().unwrap() else { panic!("owner did not refuse") };
        assert_eq!(reason.message, error.message);
        assert!(reason.message.contains("too little space"), "{reason}");
        reason.message
    };
    let refusal = refuse();
    let pairs = checkpoint_pairs(&t);
    assert_eq!(pairs.len(), 1);
    let (path, pair) = pairs.first_key_value().unwrap();
    let name = path.file_name().unwrap().to_str().unwrap();
    assert!(pair == &(main, wal));
    // FULL already completed. The next attempt is just an ordinary upgrade.
    let ordinary = refuse();
    assert!(ordinary.contains("Davaat has changed nothing in them.") && !ordinary.contains(name), "{ordinary}");
    let (s, c) = Store::open(&t, || {}).unwrap();
    assert!(c.old_copy.is_some() && c.checkpoint_copy.is_none());
    assert!(!c.settings.contains_key("late") && s.read_page(3).unwrap().iter().all(|i| i.id != 6));
    s.close().unwrap();
    assert!(pair_bytes(path) == *pair);
    assert!(refusal.starts_with("Davaat recovered") && refusal.contains("check the last thing you wrote"), "{refusal}");
    assert!(refusal.contains(&format!("{name} and {name}-wal")) && !refusal.contains("changed nothing"), "{refusal}");
    assert!(!refusal.contains(t.dir.to_str().unwrap()));
    assert_eq!(refusal.split_once("\n\n").unwrap().1, ordinary.replace(". Davaat has changed nothing in them", ""));
}

#[test]
fn checkpoint_cut_busy_keeps_the_pair_and_allows_a_retry() {
    let source = temp("old");
    let db = Db::open(&source).unwrap();
    db.exec(VERSION_1).unwrap();
    let t = checkpoint_cut(&source, "first");
    drop(db);
    let before = pair_bytes(&t);
    let started = child("child_checkpoint_writer", &t).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut writer = Running(started);
    let out = BufReader::new(writer.0.stdout.take().unwrap());
    assert!(out.lines().map_while(Result::ok).any(|line| line.contains("writer locked")));
    let e = Store::open(&t, || {}).err().expect("the checkpoint is busy");
    assert!(e.message.contains("checkpoint could not finish"), "{e}");
    // Even when reporting busy, FULL may advance the checkpoint. It must not
    // have appended a setup/upgrade transaction or changed the kept pair.
    let (main, log) = pair_bytes(&t);
    assert!(log == before.1 && main[..100] == before.0[..100]);
    let size = u32::from_be_bytes(log[8..12].try_into().unwrap()) as usize;
    for (i, page) in main.chunks_exact(size).enumerate() {
        let saved = log[32..].chunks_exact(size + 24).rev().find(|f| {
            u32::from_be_bytes(f[..4].try_into().unwrap()) as usize == i + 1
        });
        assert!(saved.is_some_and(|f| &f[24..] == page) || before.0.get(i * size..(i + 1) * size) == Some(page));
    }
    let first = checkpoint_pairs(&t);
    assert_eq!(first.len(), 1);
    let (name, kept) = first.first_key_value().unwrap();
    assert!(kept == &before);
    let base = name.file_name().unwrap().to_str().unwrap();
    assert!(e.message.contains(&format!("{base} and {base}-wal")), "{e}");
    assert!(e.message.contains("interrupted") && e.message.contains("check the last thing you wrote"), "{e}");
    assert!(!e.message.contains("Davaat recovered") && !e.message.contains(t.dir.to_str().unwrap()));
    drop(writer);
    assert_twice(&t, 3, [1, 2, 3, 5].into());
    assert!(pair_bytes(name) == before);
}

fn checkpoint_pairs(t: &Temp) -> BTreeMap<PathBuf, (Vec<u8>, Vec<u8>)> {
    let dir = t.dir.join("backups");
    if !dir.exists() { return BTreeMap::new(); }
    std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| {
        p.file_name().unwrap().to_string_lossy().starts_with("recovered-") && p.extension().is_some_and(|s| s == "db")
            && plus(p, "-wal").is_file()
    }).map(|p| (p.clone(), pair_bytes(&p))).collect()
}

fn pair_bytes(path: &Path) -> (Vec<u8>, Vec<u8>) {
    (std::fs::read(path).unwrap(), std::fs::read(plus(path, "-wal")).unwrap())
}

#[test]
fn checkpoint_cut_keeps_both_inputs_even_when_a_different_wal_fits() {
    fn make(y: f32) -> (Temp, Id, Item) {
        let source = temp("source");
        let (s, mut l) = open(&source);
        let (page, initial) = l.starter();
        s.save(ops_of(&initial));
        assert!(s.flush());
        let mut r = Rng(249);
        let first = ink(1, &mut r, y);
        let mut ops = vec![put(page, &first)];
        ops.extend((2..=140).map(|id| put(page, &ink(id, &mut r, id as f32))));
        s.save(ops);
        assert!(s.flush());
        let t = checkpoint_cut(&source, "except last");
        s.close().unwrap();
        (t, page, first)
    }
    let (a, page, first_a) = make(1.0);
    let (b, _, first_b) = make(2.0);
    let (main_a, wal_a) = pair_bytes(&a);
    let (main_b, wal_b) = pair_bytes(&b);
    assert_ne!(first_a, first_b);
    assert!(main_a != main_b && main_a[..4096] == main_b[..4096]);
    std::fs::remove_file(plus(&a, "-shm")).unwrap();
    std::fs::write(plus(&a, "-wal"), &wal_b).unwrap();
    let (store, _) = open(&a);
    assert!(store.read_page(page).unwrap().contains(&first_b));
    store.close().unwrap();
    let first = checkpoint_pairs(&a);
    assert_eq!(first.len(), 1);
    let (name, kept) = first.first_key_value().unwrap();
    assert!(kept.0 == main_a && kept.1 == wal_b);
    // A second interruption at the same path must not replace the first pair.
    std::fs::write(&a, &main_a).unwrap();
    std::fs::write(plus(&a, "-wal"), &wal_a).unwrap();
    let (store, _) = open(&a);
    assert!(store.read_page(page).unwrap().contains(&first_a));
    store.close().unwrap();
    let mut both = checkpoint_pairs(&a);
    assert_eq!(both.len(), 2);
    assert!(both.remove(name).as_ref() == Some(kept));
    assert!(both.into_values().next().unwrap() == (main_a, wal_a));
}

#[test]
fn checkpoint_cut_requires_backup_slots_before_writing() {
    let source = temp("old");
    let db = Db::open(&source).unwrap();
    db.exec(VERSION_1).unwrap();
    let t = checkpoint_cut(&source, "first");
    let before = pair_bytes(&t);
    let dir = t.dir.join("backups");
    std::fs::create_dir(&dir).unwrap();
    for i in 0..127 { std::fs::File::create_new(dir.join(format!("recovered-{i:014}.db"))).unwrap(); }
    let names_before = names_in(&dir);
    let e = Store::open(&t, || {}).err().expect("no space for a safe pair");
    assert!(e.message.contains("especially the -wal file"));
    assert!(pair_bytes(&t) == before);
    assert_eq!(names_in(&dir), names_before);
    assert!(e.message.contains("backups folder is full") && e.message.contains("still there"));
    for i in 0..10 { std::fs::remove_file(dir.join(format!("recovered-{i:014}.db"))).unwrap(); }
    assert_twice(&t, 3, [1, 2, 3, 5].into());
}

#[test]
fn checkpoint_cut_keeps_saved_strokes_and_draft() {
    let source = temp("source");
    let (s, mut l) = open(&source);
    let (page, initial) = l.starter();
    s.save(ops_of(&initial));
    assert!(s.flush());
    let mut r = Rng(249);
    let mut ops: Vec<_> = (1..=140).map(|id| put(page, &ink(id, &mut r, id as f32))).collect();
    ops.push(Op::Draft { page, item: Arc::new(ink(141, &mut r, 5.0)) });
    s.save(ops);
    assert!(s.flush());
    for which in ["except first", "first", "half", "except last"] {
        let t = checkpoint_cut(&source, which);
        let found = pair_bytes(&t);
        if which == "half" { std::fs::remove_file(plus(&t, "-shm")).unwrap(); }
        if which != "first" { std::fs::write(plus(&t, "-editor"), []).unwrap(); }
        for first in [true, false] {
            let (store, c) = Store::open(&t, || {}).unwrap_or_else(|e| panic!("{which}: {e}"));
            assert_eq!(c.recovered_stroke, first);
            assert_eq!(c.checkpoint_copy.is_some(), first && which != "except first");
            let ids: BTreeSet<_> = store.read_page(page).unwrap().iter().map(|item| item.id).collect();
            assert_eq!(ids, (1..=141).collect());
            store.close().unwrap();
            assert_integrity(&t);
            let pairs = checkpoint_pairs(&t);
            if which == "except first" {
                assert!(pairs.is_empty(), "normal opening makes no copy");
            } else {
                assert_eq!(pairs.len(), 1);
                assert!(pairs.values().next().unwrap() == &found);
            }
        }
    }
}

#[test]
fn checkpoint_cut_of_version_one_is_backed_up_before_upgrade() {
    let source = temp("old");
    let db = Db::open(&source).unwrap();
    db.exec(VERSION_1).unwrap();
    let t = checkpoint_cut(&source, "first");
    let found = pair_bytes(&t);
    let (s, c) = Store::open(&t, || {}).unwrap();
    assert!(checkpoint_pairs(&t).values().any(|pair| pair == &found));
    assert!(pair_bytes(c.checkpoint_copy.as_ref().unwrap()) == found);
    let copy = c.old_copy.unwrap();
    assert_eq!(Db::open_unchanged(&copy).unwrap().int("PRAGMA user_version", &[]).unwrap(), Some(1));
    assert!(c.recovered_stroke);
    s.close().unwrap();
    assert_integrity(&t);
    let (s, c) = Store::open(&t, || {}).unwrap();
    assert!(!c.recovered_stroke && c.old_copy.is_none());
    assert_eq!(s.read_page(3).unwrap().iter().map(|i| i.id).collect::<BTreeSet<_>>(), [1, 2, 3, 5].into());
}

// Use a fresh copy each time: even an unsuccessful recovery must leave both inputs intact.
fn refused_checkpoint(main: &[u8], wal: &[u8]) -> bool {
    let t = temp("erased");
    std::fs::write(&t, main).unwrap();
    std::fs::write(plus(&t, "-wal"), wal).unwrap();
    match Store::open(&t, || {}) {
        Ok((s, _)) => { s.close().unwrap(); false }
        Err(e) => {
            assert!(e.message.contains("-wal"), "{e}");
            let after = pair_bytes(&t);
            assert!(after.0 == main && after.1 == wal);
            true
        }
    }
}

// A lost write can leave a genuine old sector where the newest commit should be.
// This looks like a recycled tail, even to SQLite. Never report a silent normal open.
#[test]
fn checkpoint_cut_reports_the_exact_pair_even_with_a_stale_last_sector() {
    let source = temp("stale");
    let (s, mut library) = open(&source);
    let (page, initial) = library.starter();
    s.save(ops_of(&initial));
    assert!(s.flush());
    let log = plus(&source, "-wal");
    let stride = 4096 + 24;
    // Reach Store's 2,000-frame auto-checkpoint, then save into the recycled WAL.
    for n in 0..2000 {
        if std::fs::metadata(&log).unwrap().len() as usize >= 32 + 2000 * stride { break; }
        s.save(vec![Op::PutSetting { key: "cycle".into(), value: n.to_string() }]);
        assert!(s.flush());
    }
    let old = std::fs::read(&log).unwrap();
    let mut r = Rng(246);
    s.save((1..=90).map(|id| put(page, &ink(id, &mut r, id as f32))).collect());
    assert!(s.flush());
    for id in 91..=94 {
        s.save(vec![put(page, &ink(id, &mut r, id as f32)), Op::PutSetting { key: "cycle".into(), value: format!("stroke{id}") }]);
        assert!(s.flush());
    }
    let t = checkpoint_cut(&source, "first");
    let (main, mut wal) = pair_bytes(&t);
    s.close().unwrap();
    let (s, c) = Store::open(&t, || {}).unwrap();
    assert_eq!(s.read_page(page).unwrap().len(), 94);
    assert_eq!(c.settings["cycle"], "stroke94");
    s.close().unwrap();

    let at = 82432;
    assert_ne!(old[16..24], wal[16..24]);
    assert_eq!(wal[at + 8..at + 16], wal[16..24]);
    assert_ne!(wal[at + 4..at + 8], [0; 4]);
    assert_eq!(wal[at + stride + 8..at + stride + 16], old[16..24]);
    wal[at..at + 512].copy_from_slice(&old[at..at + 512]);
    let damaged = temp("lost-write");
    std::fs::write(&damaged, &main).unwrap();
    std::fs::write(plus(&damaged, "-wal"), &wal).unwrap();
    let (s, c) = Store::open(&damaged, || {}).unwrap();
    assert_eq!(s.read_page(page).unwrap().len(), 93);
    assert_eq!(c.settings["cycle"], "stroke93");
    let copy = c.checkpoint_copy.expect("warn even though SQLite accepts the older prefix");
    s.close().unwrap();
    assert!(checkpoint_pairs(&damaged).get(&copy) == Some(&(main, wal)));
    let (s, c) = Store::open(&damaged, || {}).unwrap();
    assert!(c.checkpoint_copy.is_none());
    s.close().unwrap();
}

#[test]
fn checkpoint_cut_erased_sector_must_not_lose_stroke_144() {
    let source = temp("strokes");
    let (s, mut l) = open(&source);
    let (page, initial) = l.starter();
    s.save(ops_of(&initial));
    assert!(s.flush());
    let mut r = Rng(246);
    s.save((1..=140).map(|id| put(page, &ink(id, &mut r, id as f32))).collect());
    assert!(s.flush());
    for id in 141..=143 {
        s.save(vec![put(page, &ink(id, &mut r, id as f32))]);
        assert!(s.flush());
    }
    let at = std::fs::metadata(plus(&source, "-wal")).unwrap().len() as usize;
    assert_eq!(at, 82432);
    s.save(vec![put(page, &ink(144, &mut r, 144.0)), Op::PutSetting { key: "late".into(), value: "saved".into() }]);
    assert!(s.flush());
    let t = checkpoint_cut(&source, "first");
    let (main, mut wal) = pair_bytes(&t);
    s.close().unwrap();
    let (s, c) = Store::open(&t, || {}).unwrap();
    assert_eq!(s.read_page(page).unwrap().len(), 144);
    assert_eq!(c.settings["late"], "saved");
    s.close().unwrap();
    wal[at..at + 512].fill(0);
    assert!(refused_checkpoint(&main, &wal));
}

#[test]
fn checkpoint_cut_erased_frames_before_recycled_tails() {
    let stride = 4096 + 24;
    let mut opened = vec![];
    for generations in [0, 1, 3] {
        for position in 0..3 {
            let source = temp("recycled");
            let db = Db::open(&source).unwrap();
            db.exec(&format!("PRAGMA page_size=4096; {VERSION_1} PRAGMA wal_checkpoint(TRUNCATE)")).unwrap();
            // Successively shorter generations; in the one generation case leave just one stale frame.
            for k in 0..generations {
                let count = if generations == 1 { 24 - position } else { 60 - 13 * k };
                for n in 0..count { db.exec(&format!("INSERT OR REPLACE INTO setting VALUES('cycle',{n})")).unwrap(); }
                db.exec("PRAGMA wal_checkpoint(RESTART)").unwrap();
            }
            // Align each frame of the last, non-growing commit in turn to a sector boundary.
            let bytes = 74000 - 4096 * position;
            db.exec(&format!("INSERT INTO asset VALUES(2,'image/png',zeroblob({bytes}));
                BEGIN; INSERT INTO item SELECT 6,page,kind,6,x0,y0,x1,y1,tall,asset,modified,data FROM item WHERE id=1;
                INSERT INTO setting VALUES('late','saved'); COMMIT")).unwrap();
            let t = checkpoint_cut(&source, "first");
            let (main, wal) = pair_bytes(&t);
            let frames: Vec<_> = wal[32..].chunks_exact(stride).collect();
            let end = frames.iter().take_while(|f| f[8..16] == wal[16..24]).count();
            assert_eq!(end, 23 - position);
            assert_eq!(frames[end..].iter().map(|f| &f[8..16]).collect::<BTreeSet<_>>().len(), generations);
            if generations == 1 { assert_eq!(frames.len(), end + 1); }
            assert_ne!(frames[end - 4][4..8], [0; 4]);
            assert!(frames[end - 3..end - 1].iter().all(|f| f[4..8] == [0; 4]));
            let (s, c) = Store::open(&t, || {}).unwrap();
            assert_eq!(s.read_page(3).unwrap().iter().map(|i| i.id).collect::<BTreeSet<_>>(), [1, 2, 3, 5, 6].into());
            assert_eq!(c.settings["late"], "saved");
            s.close().unwrap();
            let at = 32 + (end - 3 + position) * stride;
            assert_eq!(at % 512, 0);
            for range in [at..at + 512, at + 8..at + 24] {
                let mut damaged = wal.clone();
                damaged[range.clone()].fill(0);
                if !refused_checkpoint(&main, &damaged) { opened.push((generations, position, range)); }
            }
            if generations == 3 && position == 0 {
                // Even two linked stale frames cannot explain a current commit beyond them.
                let mut damaged = wal.clone();
                let old = 32 + end * stride;
                damaged.copy_within(old..old + 2 * stride, at);
                if !refused_checkpoint(&main, &damaged) { opened.push((generations, position, at..at + 2 * stride)); }
            }
        }
    }
    assert!(opened.is_empty(), "opened with damage: {opened:?}");
}

#[test]
fn checkpoint_cut_first_rollback_leaves_random_salts() {
    for reopen in [false, true] {
        let mut source = temp("spill");
        // Last close: start a new WAL.
        Db::open(&source).unwrap().exec(&format!("PRAGMA page_size=4096; {VERSION_1}")).unwrap();
        let mut db = Db::open(&source).unwrap();
        db.exec("PRAGMA cache_size=3; BEGIN; INSERT INTO asset VALUES(2,'image/png',zeroblob(500000)); ROLLBACK").unwrap();
        let spill = pair_bytes(&source).1;
        if reopen {
            let copy = checkpoint_snapshot(&source);
            drop(db);
            source = copy;
            db = Db::open(&source).unwrap();
        }
        db.exec("INSERT INTO asset VALUES(2,'image/png',zeroblob(74000)); INSERT INTO setting VALUES('late','first')").unwrap();
        for (sequence, expected) in [(0u32, "first"), (1, "second")] {
            if sequence == 1 {
                db.exec("PRAGMA wal_checkpoint(RESTART); INSERT INTO asset VALUES(3,'image/png',zeroblob(25000));
                    UPDATE setting SET value='second' WHERE key='late'").unwrap();
            }
            let t = checkpoint_cut(&source, "first");
            let (main, wal) = pair_bytes(&t);
            assert_eq!(wal[12..16], sequence.to_be_bytes());
            assert_ne!(wal[16..24], spill[16..24]);
            let frames: Vec<_> = wal[32..].chunks_exact(4096 + 24).collect();
            assert_eq!(frames.last().unwrap()[8..16], spill[16..24]);
            if sequence == 0 {
                // A lone unrelated frame or a broken link cannot establish a stale chain.
                let end = frames.iter().take_while(|f| f[8..16] == wal[16..24]).count();
                let next = 32 + (end + 1) * (4096 + 24);
                assert!(refused_checkpoint(&main, &wal[..next]));
                let mut broken = wal.clone();
                broken[next + 16] ^= 1;
                assert!(refused_checkpoint(&main, &broken));
            }
            let (s, c) = Store::open(&t, || {}).unwrap();
            assert_eq!(c.settings["late"], expected);
            assert_eq!(s.read_page(3).unwrap().iter().map(|i| i.id).collect::<BTreeSet<_>>(), [1, 2, 3, 5].into());
            s.close().unwrap();
            assert_integrity(&t);
        }
    }
}

#[test]
fn checkpoint_cut_refuses_mismatched_newer_foreign_and_broken_sets() {
    let source = temp("source");
    let db = Db::open(&source).unwrap();
    db.exec(VERSION_1).unwrap();
    db.exec("PRAGMA wal_checkpoint(TRUNCATE); INSERT INTO asset VALUES(2,'image/png',zeroblob(100000))").unwrap();
    let node = db.int("SELECT rootpage FROM sqlite_master WHERE name='node'", &[]).unwrap().unwrap() as usize;
    // A later commit without page one: damage to it must not admit an earlier, apparently valid prefix.
    db.exec("INSERT INTO setting VALUES('later','saved')").unwrap();
    for bad in ["foreign main", "newer main", "damaged WAL", "damaged middle", "damaged marker", "damaged salt", "damaged tail", "damaged main", "journal", "newer", "foreign"] {
        match bad {
            "newer" => db.exec("PRAGMA user_version=99").unwrap(),
            "foreign" => db.exec("PRAGMA application_id=7").unwrap(),
            _ => {}
        }
        let t = checkpoint_cut(&source, "first");
        let mut main = std::fs::read(&t).unwrap();
        let log = plus(&t, "-wal");
        let mut wal = std::fs::read(&log).unwrap();
        let size = u32::from_be_bytes(wal[8..12].try_into().unwrap()) as usize;
        match bad {
            "foreign main" => main[68..72].copy_from_slice(&7u32.to_be_bytes()),
            "newer main" => main[60..64].copy_from_slice(&99u32.to_be_bytes()),
            "damaged main" => main[(node - 1) * size] = 0,
            "damaged WAL" => *wal.last_mut().unwrap() ^= 1,
            "damaged middle" => wal[32 + (size + 24) * 3 + 50] ^= 1,
            "damaged marker" => { let at = wal.len() - size - 20; wal[at..at + 4].fill(0); }
            "damaged salt" => { let at = wal.len() - size - 16; wal[at] ^= 1; }
            "damaged tail" => { wal.pop(); }
            "journal" => std::fs::write(plus(&t, "-journal"), b"unknown").unwrap(),
            _ => {}
        }
        std::fs::write(&t, &main).unwrap();
        std::fs::write(&log, &wal).unwrap();
        if bad == "damaged main" { std::fs::write(plus(&t, "-editor"), []).unwrap(); }
        let before = contents_of(&t.dir);
        let e = Store::open(&t, || {}).err().unwrap_or_else(|| panic!("opened {bad}"));
        assert_eq!(std::fs::read(&t).unwrap(), main, "{bad}");
        assert_eq!(std::fs::read(&log).unwrap(), wal, "{bad}");
        if bad != "damaged main" { assert!(before == contents_of(&t.dir), "changed {bad}"); }
        if bad.starts_with("damaged") { assert!(e.message.contains("-wal"), "{bad}: {e}"); }
    }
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
    assert!(s.read_page(page).unwrap().is_empty());
    // The image goes when the library is closed, because until then undo could need it.
    s.close().unwrap();
    assert_eq!(open(&path).0.read_asset(7), None);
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

/// These libraries and the lock files next to them.
fn with_locks(names: impl IntoIterator<Item = OsString>) -> BTreeSet<OsString> {
    names.into_iter().flat_map(|n| [plus(Path::new(&n), "-editor").into(), n]).collect()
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
    assert_eq!(names_in(folder), with_locks([file.to_owned()]), "exactly the file asked for");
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
    assert_eq!(names_in(&together), with_locks(files.iter().map(|f| f.to_os_string())));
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
    assert_eq!(names_in(Path::new(".")), with_locks(files.map(OsString::from)));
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
    assert_eq!(names_in(&t.dir), with_locks(["notes.db".into()]));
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
    assert_eq!(backups_in(&t.dir), file_names(ours[3..].iter().chain(&others).chain([&new, &plus(&new, "-editor")])));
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
        ("newer", "ours; PRAGMA user_version=99; CREATE TABLE later(a)", false),
        ("newer, but only the -wal file says so", "ours; PRAGMA wal_checkpoint(TRUNCATE); PRAGMA user_version=99; CREATE TABLE later(a)", true),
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
        assert!(e.message.contains(if what.starts_with("newer") { "newer version" } else { "not a Davaat library" }), "{what}: {e}");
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
    let newer = &format!("{FIRST_FORMAT} PRAGMA user_version=99; {theirs}");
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
        assert!(e.message.contains(if what.contains("newer") { "newer version" } else { "not a Davaat library" }), "{what}: {e}");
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
    assert_eq!(backups_in(&t.dir), file_names(from_a[3..].iter().chain([&new_a, &new_b, &plus(&new_a, "-editor"), &plus(&new_b, "-editor")])));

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
    let (s, c) = Store::open(&t, || {}).unwrap();
    assert!(!c.recovered_stroke && c.kept_draft.is_none());
    drop(s);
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

// ---- one editor at a time ------------------------------------------------------------------------

/// Why a second Store on the library that `first` has open is refused. If it is not, shows what that costs.
fn refused(first: &(Store, Library), path: &Path) -> String {
    let (s, l) = first;
    let (s2, c) = match Store::open(path, || {}) {
        Err(e) => return e.message,
        Ok(second) => second,
    };
    let (page, id) = (l.page_in(1).unwrap(), Library::new(c).item_id());
    s.save(vec![put(page, &ink(id, &mut Rng(1), 1.0))]);
    assert!(s.flush());
    let mine = s.read_page(page).unwrap();
    s2.save(vec![put(page, &ink(id, &mut Rng(2), 2.0))]);
    assert!(s2.flush());
    panic!("{path:?} was opened twice, and a stroke was overwritten: {}", s.read_page(page).unwrap() != mine);
}

#[test]
fn a_library_has_one_editor_at_a_time() {
    let Some(dir) = given_folder("a_library_has_one_editor_at_a_time") else { return alone("a_library_has_one_editor_at_a_time", 60) };
    let t = dir.join("notes.db");
    write_one(&t, 1);
    std::fs::create_dir(dir.join("folder")).unwrap();
    let mut paths = vec![t.clone(), dir.join("folder/../notes.db")];
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("notes.db", dir.join("alias.db")).unwrap();
        symlink(&dir, dir.join("folder/up")).unwrap();
        paths.extend(["alias.db", "folder/up/notes.db", "folder/up/alias.db"].map(|p| dir.join(p)));
    }
    let names = names_in(&dir);
    // Whichever path came first.
    for first in &paths {
        let first = open(first);
        for p in &paths {
            let e = refused(&first, p);
            assert!(e.contains("already open"), "{p:?}: {e}");
        }
        // The one that has it goes on as before, and it can be backed up.
        let (s, l) = first;
        s.save(vec![put(l.page_in(1).unwrap(), &ink(2, &mut Rng(2), 2.0))]);
        assert!(s.flush());
        for b in [daily_backup(&t).unwrap()].into_iter().flatten() {
            assert_eq!(read_all(&b).len(), 2);
        }
        // Just dropping it, without closing, is enough to open it again.
        drop(s);
    }
    assert!(names.is_subset(&names_in(&dir)));
    assert_eq!(read_all(&t).len(), 2);
    // Another library in the same folder is not concerned.
    let _one = open(&t);
    write_one(&dir.join("other.db"), 1);
}

/// SQLite keeps the newest notes next to the name it was given, so with two names it would lose or mix them.
#[cfg(unix)]
#[test]
fn a_library_with_two_names_is_refused() {
    let Some(dir) = given_folder("a_library_with_two_names_is_refused") else { return alone("a_library_with_two_names_is_refused", 60) };
    let t = dir.join("notes.db");
    let first = write_one(&t, 1);
    let other = dir.join("folder/other.db");
    std::fs::create_dir(dir.join("folder")).unwrap();
    let one = open(&t);
    std::fs::hard_link(&t, &other).unwrap();
    let e = refused(&one, &other);
    assert!(e.contains("more than one name"), "{e}");
    assert_eq!(names_in(&dir.join("folder")), ["other.db".into()].into());
    drop(one);
    assert!(Store::open(&t, || {}).is_err());
    std::fs::remove_file(&other).unwrap();
    assert_eq!(read_all(&t), [first]);
}

/// A run that died just before its end leaves its finished backup with two names. That one must open. One that died a
/// little earlier leaves a complete copy, maybe the only new one, under a name that opening must not touch.
#[cfg(unix)]
#[test]
fn opening_a_backup_removes_only_its_own_second_name() {
    let t = temp("two-names");
    let first = write_one(&t, 1);
    let backup = daily_backup(&t).unwrap().unwrap();
    let unfinished = |digit: &str, end: &str| backup.with_file_name(format!("nightink-unfinished-{}.part{end}", digit.repeat(32)));
    let (second, second_journal) = (unfinished("a", ""), unfinished("a", "-journal"));
    let others = [second_journal, unfinished("b", ""), unfinished("b", "-journal"), unfinished("c", "")];
    std::fs::copy(&backup, &others[1]).unwrap();
    for f in [&others[0], &others[2]] {
        std::fs::write(f, "a journal").unwrap();
    }
    // A link is not a second name of the file it leads to.
    std::os::unix::fs::symlink(&backup, &others[3]).unwrap();
    let bytes = || others.each_ref().map(|f| std::fs::read(f).ok());
    let before = bytes();
    let elsewhere = t.dir.join("elsewhere.db");
    std::fs::hard_link(&backup, &second).unwrap();
    // The pair is not ours to change if the stage has any sidecars, or the inode has a third name.
    std::fs::hard_link(&backup, &elsewhere).unwrap();
    for _ in 0..2 {
        assert!(Store::open(&backup, || {}).err().unwrap().message.contains("more than one name"));
        assert!(second.exists());
        assert_eq!(bytes(), before);
        if elsewhere.exists() { std::fs::remove_file(&elsewhere).unwrap(); }
    }
    // This test created the unrelated journal; only after taking it away is the pair unambiguous.
    std::fs::remove_file(&others[0]).unwrap();
    assert_eq!(read_all(&backup), [first]);
    assert!(!second.exists());
    assert!(others[3].is_symlink());
    assert_eq!(bytes()[1..3], before[1..3]);
}

/// A link that is switched while it is being opened. What is edited must be what is locked.
#[cfg(unix)]
#[test]
fn a_link_switched_during_opening_locks_what_is_edited() {
    let Some(dir) = given_folder("a_link_switched_during_opening_locks_what_is_edited") else {
        return alone("a_link_switched_during_opening_locks_what_is_edited", 120);
    };
    let files = ["a.db", "b.db"];
    for f in files {
        open(&dir.join(f)).0.save(vec![Op::PutSetting { key: "me".into(), value: f.into() }]);
    }
    let (link, next) = (dir.join("link.db"), dir.join("next"));
    let switch = |to: &str| {
        std::os::unix::fs::symlink(to, &next).unwrap();
        std::fs::rename(&next, &link).unwrap();
    };
    switch(files[0]);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let refused = AtomicU32::new(0);
    let wrong: Vec<String> = std::thread::scope(|s| {
        s.spawn(|| (0..).take_while(|_| !stop.load(Ordering::Relaxed)).for_each(|k: usize| switch(files[k % 2])));
        // No panic in here: the other thread would go on for ever.
        let one = |_| {
            let (_s, c) = loop {
                match Store::open(&link, || {}) {
                    Ok(o) => break o,
                    // Seen once in this test. A program that only replaced a link and looked it up was told about once
                    // in 40,000 times that it leads to a folder. Refusing is safe then, but it must stay rare.
                    Err(e) if e.message.ends_with("a link to something that is not a file") && refused.fetch_add(1, Ordering::Relaxed) < 5 => {}
                    Err(e) => return Some(e.message),
                }
            };
            let taken = |f: &&str| Store::open(&dir.join(f), || {}).is_err_and(|e| e.code == ALREADY_OPEN);
            let locked: Vec<&str> = files.into_iter().filter(taken).collect();
            let edited = c.settings.get("me").cloned().unwrap_or_default();
            (locked != [edited.as_str()]).then(|| format!("edited {edited}, locked {locked:?}"))
        };
        let wrong = (0..200).filter_map(one).collect();
        stop.store(true, Ordering::Relaxed);
        wrong
    });
    assert!(wrong.is_empty(), "{} of 200, such as: {}", wrong.len(), wrong[0]);
}

/// On Unix, opening and closing the file of a database that is in use, other than through SQLite, drops its locks.
#[cfg(target_os = "linux")]
#[test]
fn a_refused_editor_does_not_cost_the_first_its_locks() {
    let Some(dir) = given_folder("a_refused_editor_does_not_cost_the_first_its_locks") else { return alone("a_refused_editor_does_not_cost_the_first_its_locks", 60) };
    let t = dir.join("notes.db");
    write_one(&t, 1);
    let _first = open(&t);
    let locks = || (locks_on(&t), locks_on(&plus(&t, "-shm")));
    let before = locks();
    assert!(before.0 > 0 && before.1 > 0, "an open library is always locked");
    assert!(Store::open(&t, || {}).is_err());
    assert_eq!(locks(), before);
    // SQLite's own files, taken for a library by mistake.
    for end in ["-shm", "-wal"] {
        let e = Store::open(&plus(&t, end), || {}).err().unwrap().message;
        assert_eq!(locks(), before, "{end}");
        assert!(e.contains("not certain"), "{e}");
    }
}

/// How many of the locks that SQLite uses there are on a file.
#[cfg(target_os = "linux")]
fn locks_on(file: &Path) -> usize {
    let file = format!(":{} ", std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(file).unwrap()));
    std::fs::read_to_string("/proc/locks").unwrap().lines().filter(|l| l.contains("POSIX") && l.contains(&file)).count()
}

#[test]
fn a_file_in_place_of_the_lock_is_left_alone() {
    let t = temp("in-the-way");
    let first = write_one(&t, 1);
    let lock = plus(&t, "-editor");
    std::fs::write(&lock, "somebody's text").unwrap();
    let e = Store::open(&t, || {}).err().unwrap().message;
    assert!(e.contains("in the way"), "{e}");
    assert_eq!(std::fs::read(&lock).unwrap(), b"somebody's text");
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    assert!(Store::open(&t, || {}).is_err());
    std::fs::remove_dir(&lock).unwrap();
    assert_eq!(read_all(&t), [first]);
}

/// The lock for the backups can be an open library as well, made by an older program or by hand.
#[cfg(target_os = "linux")]
#[test]
fn a_library_in_place_of_the_backup_lock_keeps_its_locks() {
    let t = temp("lock-library");
    let first = write_one(&t, 1);
    let backup = daily_backup(&t).unwrap().unwrap();
    let old = t.dir.join("old.db");
    drop(old_library(&old));
    let lock = backup.with_file_name(LOCK_FILE);
    std::fs::remove_file(&lock).unwrap();
    let db = Db::open(&lock).unwrap();
    db.exec("PRAGMA journal_mode=WAL; CREATE TABLE x(a)").unwrap();
    // Not `contents_of`: reading the file in here would drop its locks too.
    let look = || (locks_on(&lock), std::fs::metadata(&lock).unwrap().len(), names_in(&t.dir.join("backups")));
    let before = look();
    assert!(before.0 > 0, "an open database is always locked");
    // Everything that uses this lock: a backup, opening one, and an upgrade.
    for e in [daily_backup(&t).err(), Store::open(&backup, || {}).err().map(|e| e.message), Store::open(&old, || {}).err().map(|e| e.message)] {
        assert_eq!(look(), before, "{e:?}");
        let e = e.expect("used as a lock");
        assert!(e.contains("in the way") && e.contains(LOCK_FILE) && e.contains("-wal"), "{e}");
    }
    // As the message says.
    drop(db);
    std::fs::rename(&lock, t.dir.join("moved.db")).unwrap();
    assert_eq!(read_all(&backup), [first]);
    assert!(Store::open(&old, || {}).unwrap().1.old_copy.is_some());
}

#[test]
fn of_many_editors_starting_together_one_wins() {
    let Some(dir) = given_folder("of_many_editors_starting_together_one_wins") else { return alone("of_many_editors_starting_together_one_wins", 60) };
    for round in 0..20 {
        // New ones too: nobody may use a library that another is still making.
        let path = dir.join(format!("{}.db", round / 2));
        let ready = std::sync::Barrier::new(6);
        let opened: Vec<_> = std::thread::scope(|s| {
            let runs: Vec<_> = (0..6).map(|_| s.spawn(|| { ready.wait(); Store::open(&path, || {}) })).collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        let errors: Vec<_> = opened.iter().filter_map(|r| r.as_ref().err()).collect();
        assert_eq!(errors.len(), 5, "round {round}: {errors:?}");
        assert!(errors.iter().all(|e| e.message.contains("already open")), "round {round}: {errors:?}");
    }
}

/// Not a test by itself: the other program of `an_editor_in_another_program_counts_until_it_is_gone`.
#[test]
fn child_editor() {
    let Some(dir) = given_folder("child_editor") else { return };
    let (s, l) = open(&dir.join("notes.db"));
    s.save(vec![put(l.page_in(1).unwrap(), &ink(2, &mut Rng(2), 2.0))]);
    assert!(s.flush());
    println!("it is open");
    std::thread::sleep(Duration::from_secs(60));
    panic!("nobody stopped this editor");
}

#[test]
fn an_editor_in_another_program_counts_until_it_is_gone() {
    let t = temp("two-programs");
    write_one(&t, 1);
    let mut other = Running(child("child_editor", &t).stdout(std::process::Stdio::piped()).spawn().unwrap());
    let lines = BufReader::new(other.0.stdout.take().unwrap()).lines().map_while(|l| l.ok());
    let (tx, ready) = std::sync::mpsc::channel();
    std::thread::spawn(move || lines.filter(|l| l.contains("it is open")).for_each(|_| { let _ = tx.send(()); }));
    assert!(ready.recv_timeout(Duration::from_secs(30)).is_ok(), "the other program did not open it");
    // If this waited for the lock, it would get it when the other program gives up, after a minute.
    let e = Store::open(&t, || {}).err().expect("opened in two programs").message;
    assert!(e.contains("already open"), "{e}");
    assert_eq!(read_all(&daily_backup(&t).unwrap().unwrap()).len(), 2, "a backup can be made meanwhile");
    // Killed, so it cannot tidy up anything.
    drop(other);
    assert_eq!(read_all(&t).len(), 2);
}

// ---- images --------------------------------------------------------------------------------------

fn image(id: Id, asset: Id) -> (Op, Item) {
    let data = Arc::new(vec![asset as u8; 3]);
    (Op::PutAsset { id: asset, mime: "image/png".into(), data }, Item::image(id, id, asset, Rect { x0: 0.0, y0: 0.0, x1: 9.0, y1: 9.0 }))
}

#[test]
fn undo_and_redo_of_an_image_bring_back_its_data_too() {
    let t = temp("image-undo");
    let (s, mut l) = open(&t);
    let (page, e) = l.starter();
    l.apply(&e);
    s.save(ops_of(&e));
    let (other, e) = l.create(Kind::Page, l.nodes[&page].parent, "other", 1);
    l.apply(&e);
    s.save(ops_of(&e));
    let (mut p, mut h) = (nightink::page::Page::new(page), History::default());
    let edit = |e: Edit, p: &mut nightink::page::Page| {
        p.apply(&e);
        s.save(ops_of(&e));
    };
    for (id, asset) in [(1, 7), (2, 8)] {
        let (data, item) = image(id, asset);
        s.save(vec![data]);
        let e = vec![p.change(id, Some(Arc::new(item)))];
        h.push(e.clone());
        edit(e, &mut p);
    }
    let e = vec![p.change(1, None)];
    h.push(e.clone());
    edit(e, &mut p);
    // Something else is deleted for good meanwhile.
    s.save(vec![Op::Purge(vec![other])]);
    let there = || { assert!(s.flush()); [7, 8].map(|a| s.read_asset(a)) };
    let both = [7u8, 8].map(|a| Some(vec![a; 3]));
    edit(h.undo().unwrap(), &mut p);
    assert_eq!(there(), both, "undid a deletion");
    edit(h.undo().unwrap(), &mut p);
    s.save(vec![Op::Purge(vec![other])]);
    edit(h.redo().unwrap(), &mut p);
    assert_eq!(there(), both, "redid an insertion");
    edit(h.redo().unwrap(), &mut p);
    assert_eq!(s.read_page(page).unwrap().len(), 1);
    // When it has been closed nothing can bring image 7 back, so its data goes. The other one is in use.
    s.close().unwrap();
    let (s, _) = open(&t);
    assert_eq!([7, 8].map(|a| s.read_asset(a)), [None, both[1].clone()]);
}

#[test]
fn an_image_that_could_not_be_saved_can_be_saved_after_opening_again() {
    let t = temp("image-later");
    write_one(&t, 1);
    let (s, l) = open(&t);
    let page = l.page_in(1).unwrap();
    let (data, item) = image(2, 7);
    s.save(vec![data]);
    assert!(s.flush());
    let db = Db::open(&t).unwrap();
    db.exec("CREATE TRIGGER no BEFORE INSERT ON item BEGIN SELECT RAISE(ABORT,'not now'); END").unwrap();
    s.save(vec![put(page, &item)]);
    let left = s.close().unwrap_err().waiting;
    assert_eq!(left.len(), 1);
    db.exec("DROP TRIGGER no").unwrap();
    let (s, _) = open(&t);
    s.save(left);
    assert!(s.flush());
    s.close().unwrap();
    assert_eq!(open(&t).0.read_asset(7), Some(vec![7; 3]));
    assert!(read_all(&t).contains(&item));
}

#[test]
fn an_image_that_was_refused_can_be_repaired_after_opening_again() {
    let t = temp("image-repair");
    write_one(&t, 1);
    for (id, ask) in [(2, true), (3, false)] {
        let (s, l) = open(&t);
        let page = l.page_in(1).unwrap();
        let (data, good) = image(id, 7 + id);
        s.save(vec![data, image(9, 70 + id).0]);
        assert!(s.flush());
        let mut bad = good.clone();
        bad.bounds.x0 = f32::NAN;
        s.save(vec![put(page, &bad)]);
        assert!(!s.flush());
        // Whether the app asks for it at once or gets it on closing.
        let refused = if ask {
            let r = s.take_refused();
            assert!(s.flush());
            s.close().unwrap();
            r
        } else {
            s.close().unwrap_err().refused
        };
        let [Refused { op: Op::PutItem { page, item }, .. }] = &refused[..] else { panic!("{refused:?}") };
        let mut repaired = Item::clone(item);
        repaired.bounds.x0 = good.bounds.x0;
        let (s, _) = open(&t);
        s.save(vec![put(*page, &repaired)]);
        assert!(s.flush());
        s.close().unwrap();
        let (s, _) = open(&t);
        assert!(s.read_page(*page).unwrap().contains(&good));
        assert_eq!(s.read_asset(7 + id), Some(vec![7 + id as u8; 3]), "asked: {ask}");
        assert_eq!(s.read_asset(70 + id), None, "the next session tidies up again");
    }
}

#[test]
fn what_a_newer_version_wrote_keeps_its_image() {
    let t = temp("newer-item");
    write_one(&t, 1);
    let db = Db::open(&t).unwrap();
    // A kind that does not exist yet, and an image in a format that does not exist yet.
    db.exec(
        "INSERT INTO asset VALUES(7,'image/new','seven'),(8,'image/new','eight'),(9,'image/new','unused');
         INSERT INTO item SELECT 2,page,77,2,0,0,9,9,0,7,0,'future' FROM item WHERE id=1;
         INSERT INTO item SELECT 3,page,2,3,0,0,9,9,0,8,0,x'0201' FROM item WHERE id=1;",
    )
    .unwrap();
    let there = |s: &Store| [7, 8, 9].map(|a| s.read_asset(a).map(|d| String::from_utf8(d).unwrap()));
    let links = || [2, 3].map(|id: Id| db.int("SELECT asset FROM item WHERE id=?", &[id.into()]).unwrap());
    let (s, l) = open(&t);
    let mut p = nightink::page::Page::new(l.page_in(1).unwrap());
    p.load(s.read_page(p.id).unwrap());
    // Moved, deleted, and the deletion undone.
    let mut h = History::default();
    let moved: Edit = [2, 3].map(|id| p.change(id, Some(Arc::new(p.items[&id].transformed(Xform::shift(5.0, 5.0)))))).into();
    p.apply(&moved);
    let gone: Edit = [2, 3].map(|id| p.change(id, None)).into();
    p.apply(&gone);
    h.push(gone.clone());
    s.save(ops_of(&moved));
    assert!(s.flush());
    assert_eq!(links(), [Some(7), Some(8)], "moved");
    s.save(ops_of(&gone));
    s.save(ops_of(&h.undo().unwrap()));
    s.close().unwrap();
    for _ in 0..2 {
        let (s, _) = open(&t);
        assert_eq!(there(&s), [Some("seven".into()), Some("eight".into()), None]);
        s.close().unwrap();
    }
    assert_eq!(links(), [Some(7), Some(8)]);
    let mut st = db.prepare("SELECT kind,data,x0 FROM item WHERE id>1 ORDER BY id").unwrap();
    for (kind, data) in [(77, &b"future"[..]), (2, &[2, 1])] {
        assert!(st.next().unwrap());
        assert_eq!((st.int(0), st.real(2)), (kind, 5.0));
        assert_eq!(st.blob(1), data);
    }
}

// ---- smaller things ------------------------------------------------------------------------------

#[test]
fn an_unfinished_backup_is_not_opened_as_a_library() {
    let t = temp("unfinished");
    let first = write_one(&t, 1);
    let backup = daily_backup(&t).unwrap().unwrap();
    let unfinished = backup.with_file_name(format!("nightink-unfinished-{}.part", "0123456789abcdef".repeat(2)));
    std::fs::copy(&backup, &unfinished).unwrap();
    let mut paths = vec![unfinished.clone()];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&unfinished, t.dir.join("alias.db")).unwrap();
        paths.push(t.dir.join("alias.db"));
    }
    let before = contents_of(&t.dir.join("backups"));
    for p in paths {
        let e = Store::open(&p, || {}).err().expect("the next backup would delete it").message;
        assert!(e.contains("unfinished backup"), "{e}");
        assert!(contents_of(&t.dir.join("backups")) == before);
    }
    // As the message says, a copy under another name can be opened. Names that are only similar are fine too.
    for name in ["rescued.db", "nightink-unfinished-1.part"] {
        std::fs::copy(&unfinished, t.dir.join(name)).unwrap();
        assert_eq!(read_all(&t.dir.join(name)), [first.clone()]);
    }
}

#[test]
fn a_draft_that_is_not_a_stroke_is_refused_and_not_forgotten() {
    let t = temp("draft-image");
    write_one(&t, 1);
    let (s, l) = open(&t);
    let page = l.page_in(1).unwrap();
    let stroke = ink(2, &mut Rng(2), 2.0);
    let draft = |i: &Item| Op::Draft { page, item: Arc::new(i.clone()) };
    s.save(vec![draft(&stroke), draft(&image(3, 7).1), Op::PutSetting { key: "k".into(), value: "v".into() }]);
    assert!(!s.flush(), "it was not saved");
    assert!(s.events.try_iter().any(|e| matches!(e, Event::Refused(1, _))));
    let refused = s.take_refused();
    assert!(matches!(&refused[..], [Refused { op: Op::Draft { item, .. }, .. }] if item.id == 3), "{refused:?}");
    assert!(refused[0].why.contains("only a stroke"), "{}", refused[0].why);
    assert!(s.flush());
    s.close().unwrap();
    // The others were saved, and the draft before it is still there.
    let (_s, c) = Store::open(&t, || {}).unwrap();
    assert!(c.recovered_stroke && c.settings["k"] == "v");
}

// ---- format versions -----------------------------------------------------------------------------

/// A library that the last program of format version 1 wrote: two pages with a style of their own, ink, an image, an
/// unfinished stroke and settings.
const VERSION_1: &str = include_str!("version1.sql");

fn version_1(path: &Path) {
    Db::open(path).unwrap().exec(VERSION_1).unwrap();
}

/// What a query finds, as text.
fn rows(path: &Path, sql: &str) -> Vec<String> {
    let db = Db::open_existing(path).unwrap();
    let mut st = db.prepare(sql).unwrap();
    let mut v = vec![];
    while st.next().unwrap() {
        v.push(st.text(0));
    }
    v
}

const ALL_ITEMS: &str = "SELECT id||' '||page||' '||kind||' '||z||' '||x0||' '||y0||' '||x1||' '||y1||' '||tall||' '||ifnull(asset,'-')||' '||hex(data) FROM item ORDER BY id";
const ALL_NODES: &str = "SELECT id||' '||ifnull(parent,'-')||' '||kind||' '||name||' '||pos||' '||color||' '||style FROM node ORDER BY id";
const ALL_SETTINGS: &str = "SELECT key||' '||value FROM setting ORDER BY key";
const THE_REST: &str = "SELECT 'draft '||id||hex(data) FROM draft UNION ALL SELECT 'asset '||id||mime||hex(data) FROM asset";

#[test]
fn a_library_of_version_1_is_upgraded_and_a_copy_stays() {
    upgrade_from(1);
}

/// Its tables are the same.
#[test]
fn a_library_of_version_2_is_upgraded_too() {
    upgrade_from(2);
}

fn upgrade_from(old: i64) {
    let t = temp("version-1");
    version_1(&t);
    Db::open(&t).unwrap().exec(&format!("PRAGMA user_version={old}")).unwrap();
    let old = old.to_string();
    let version = |p: &Path| rows(p, "PRAGMA user_version");
    let all = |p: &Path| [ALL_ITEMS, ALL_NODES, ALL_SETTINGS, THE_REST].map(|q| rows(p, q));
    let before = all(&t);
    assert_eq!((version(&t), before.each_ref().map(|r| r.len())), (vec![old.clone()], [4, 4, 2, 2]));
    // Neither a backup of today, nor seven of them, are in place of the copy.
    let daily = daily_backup(&t).unwrap().unwrap();
    assert_eq!(version(&t), [old.clone()], "a backup does not upgrade anything");

    let (s, c) = Store::open(&t, || {}).unwrap();
    assert!(c.checkpoint_copy.is_none(), "an ordinary upgrade is not recovery");
    let copy = c.old_copy.clone().expect("a copy of the old library");
    assert!(c.recovered_stroke && !c.created);
    let l = Library::new(c);
    let look = Look { lines: Lines::Grid, spacing: 14.17, margin: false, paper: [1, 2, 3], ..Default::default() };
    assert_eq!([l.nodes[&3].style.look(), l.nodes[&4].style.look(), l.default_style().look()], [&look; 3]);
    let legacy = "paper=201F1E;lines=ruled;spacing=33.12;line=133B57;margin=1;margin_color=910000";
    assert_eq!(l.nodes[&1].style.encode(), legacy);
    assert_eq!(l.nodes[&1].style.look().paper, [32, 31, 30]);
    let style = &l.nodes[&3].style;
    assert_eq!((style.size(), style.breaks(), style.groups()), (Size::A4, vec![], vec![]));
    assert_eq!(l.nodes[&3].name, "it's a page; یادداشت");
    let ids = |p| s.read_page(p).unwrap().iter().map(|i| i.id).collect::<Vec<_>>();
    assert_eq!((ids(3), ids(4)), (vec![1, 2, 3, 5], vec![4]));
    assert_eq!(s.read_asset(1), Some(b"picture".to_vec()));
    s.close().unwrap();
    assert_eq!(version(&t), ["3"]);
    let after = all(&t);
    assert_eq!((&after[0][..4], &after[1..3]), (&before[0][..], &before[1..3]), "what was there is exactly as it was");

    // The copy is the old library, for old programs, and complete with the stroke that was not finished.
    assert_eq!((version(&copy), all(&copy)), (vec![old.clone()], before.clone()));
    assert_eq!(rows(&copy, "PRAGMA integrity_check"), ["ok"]);
    let bytes = std::fs::read(&copy).unwrap();
    make_old(&copy);
    make_old(&daily);
    for _ in 0..9 {
        make_old(&daily_backup(&t).unwrap().expect("the copy does not count as a daily backup"));
    }
    assert_eq!(backups_in(&t.dir).len(), 8);
    assert!(std::fs::read(&copy).unwrap() == bytes);
    assert!(Store::open(&t, || {}).unwrap().1.old_copy.is_none(), "only once");
    // Going back: this program would upgrade it again, after another copy.
    let back = t.dir.join("back.db");
    std::fs::copy(&copy, &back).unwrap();
    let c = Store::open(&back, || {}).unwrap().1;
    assert!(c.recovered_stroke && c.old_copy.is_some_and(|c| c != copy));
}

#[test]
fn without_a_copy_there_is_no_upgrade() {
    let t = temp("no-copy");
    version_1(&t);
    // In the very first form of version 1, so that nothing may be added to it either.
    let db = Db::open(&t).unwrap();
    db.exec("DROP TABLE identity; DROP TABLE kept_draft").unwrap();
    drop(db);
    const TABLES: &str = "SELECT type||name||ifnull(sql,'') FROM sqlite_master ORDER BY name";
    let before = [TABLES, ALL_ITEMS, ALL_NODES, ALL_SETTINGS, THE_REST].map(|q| rows(&t, q));
    std::fs::write(t.dir.join("backups"), "a file where the folder should be").unwrap();
    for _ in 0..2 {
        let e = Store::open(&t, || {}).err().unwrap().message;
        assert!(e.contains("no copy") && e.contains("changed nothing") && e.contains("room") && e.contains("-wal"), "{e}");
        assert_eq!(rows(&t, "PRAGMA user_version"), ["1"]);
        assert_eq!([TABLES, ALL_ITEMS, ALL_NODES, ALL_SETTINGS, THE_REST].map(|q| rows(&t, q)), before);
    }
    std::fs::remove_file(t.dir.join("backups")).unwrap();
    let (s, c) = Store::open(&t, || {}).unwrap();
    let copy = c.old_copy.unwrap();
    s.close().unwrap();
    assert_eq!(rows(&t, "PRAGMA user_version"), ["3"]);
    assert_eq!(id_of(&t).len(), 32);
    // Before-upgrade copies preserve the old library, including the absence of the optional tables.
    assert_eq!(rows(&copy, "PRAGMA user_version"), ["1"]);
    assert_eq!([TABLES, ALL_ITEMS, ALL_NODES, ALL_SETTINGS, THE_REST].map(|q| rows(&copy, q)), before);
    assert_eq!(rows(&copy, "PRAGMA integrity_check"), ["ok"]);
}

/// Somebody puts a newer copy in the place of a library that had crashed, and the -wal file of that is still there.
#[test]
fn an_older_wal_file_is_never_mixed_into_a_newer_library() {
    let t = temp("older-wal");
    write_one(&t, 1);
    let crashed = t.dir.join("crashed.db");
    let db = Db::open(&crashed).unwrap();
    db.exec(VERSION_1).unwrap();
    let wal = plus(&t, "-wal");
    std::fs::copy(plus(&crashed, "-wal"), &wal).unwrap();
    drop(db);
    std::fs::remove_file(plus(&t, "-editor")).unwrap();
    let before = contents_of(&t.dir);
    for lock_file in [false, true] {
        if lock_file {
            std::fs::write(plus(&t, "-editor"), "").unwrap();
        }
        let e = Store::open(&t, || {}).err().expect("two libraries were mixed").message;
        assert!(e.contains("-wal") && e.contains("new empty folder") && e.contains("do not delete"), "{e}");
        assert!(daily_backup(&t).is_err());
        let mut now = contents_of(&t.dir);
        assert_eq!(now.remove(plus(Path::new("notes.db"), "-editor").as_os_str()).is_some(), lock_file);
        assert!(now == before);
    }
    // What the message says helps, in this order.
    let e = Store::open(&t, || {}).err().unwrap().message;
    let at = ["close every Davaat", "full named set together", "Keep the originals", "Do not open the main file alone"].map(|what| e.find(what).expect(what));
    assert!(at.is_sorted(), "{e}");
    std::fs::create_dir(t.dir.join("away")).unwrap();
    copy_live(&t, &t.dir.join("away/both.db"));
    std::fs::rename(&wal, t.dir.join("away/notes.db-wal")).unwrap();
    assert_eq!(read_all(&t).len(), 1);
}

#[test]
fn an_upgrade_that_is_still_in_the_wal_file_survives_a_crash() {
    let t = temp("upgrade-wal");
    // The library crashed in version 1, with its newest notes only in the -wal file.
    let live = t.dir.join("live.db");
    let db = Db::open(&live).unwrap();
    db.exec(VERSION_1).unwrap();
    db.exec("PRAGMA wal_checkpoint(TRUNCATE); INSERT INTO setting VALUES('late','x')").unwrap();
    copy_live(&live, &t);
    drop(db);
    let version_in = |file: &[u8]| i32::from_be_bytes(file[60..64].try_into().unwrap());
    let late = "SELECT value FROM setting WHERE key='late'";
    let alone = t.dir.join("alone.db");
    std::fs::copy(&t, &alone).unwrap();
    assert!(rows(&alone, late).is_empty(), "it is really only in the -wal file");

    let (s, c) = Store::open(&t, || {}).unwrap();
    assert_eq!(rows(&c.old_copy.unwrap(), late), ["x"]);
    // Killed now. Nothing has looked at this copy when it is opened.
    let killed = t.dir.join("killed.db");
    copy_live(&t, &killed);
    assert_eq!(version_in(&std::fs::read(&killed).unwrap()), 1);
    assert_eq!(nightink::wal::header(&plus(&killed, "-wal")).unwrap().map(|h| version_in(&h)), Some(3));
    drop(s);
    let (s, c) = Store::open(&killed, || {}).unwrap();
    assert!(c.old_copy.is_none() && c.settings["late"] == "x");
    assert_eq!(s.read_page(3).unwrap().len(), 4);
    s.close().unwrap();
    assert_eq!(rows(&killed, "PRAGMA user_version"), ["3"]);
}

/// The number and our name have always been written together, so nothing is known about a file like this.
#[test]
fn a_library_without_a_version_is_left_alone() {
    let t = temp("version-0");
    version_1(&t);
    for version in [0, -1] {
        Db::open(&t).unwrap().exec(&format!("PRAGMA user_version={version}")).unwrap();
        let before = contents_of(&t.dir);
        let e = Store::open(&t, || {}).err().unwrap().message;
        assert!(e.contains("not in which version"), "{e}");
        assert!(daily_backup(&t).is_err());
        assert!(contents_of(&t.dir) == before);
    }
}

#[test]
fn what_a_newer_version_wrote_in_a_page_survives() {
    let t = temp("newer-style");
    let (s, mut l) = open(&t);
    let (page, e) = l.starter();
    s.save(ops_of(&e));
    s.close().unwrap();
    let newer = "paper=0A0B0C;lines=grid;lines=dots;dot_size=3;spacing=12mm;line=133B57;margin=left;margin_color=910000;later;x=a=b";
    let db = Db::open(&t).unwrap();
    db.run("UPDATE node SET style=? WHERE id=?", &[newer.into(), page.into()]).unwrap();
    db.run("INSERT INTO setting VALUES('page_style',?)", &[newer.into()]).unwrap();
    let style = || rows(&t, "SELECT style FROM node WHERE kind=3 ORDER BY id");
    let setting = || rows(&t, "SELECT value FROM setting WHERE key='page_style'").remove(0);
    // Saves an edit, and opens the library again.
    let run = |e: Edit| {
        assert!(!e.is_empty());
        let (s, _) = open(&t);
        s.save(ops_of(&e));
        s.close().unwrap();
        open(&t).1
    };

    // An edit that has nothing to do with it.
    let e = open(&t).1.change(page, |n| n.name = "renamed".into());
    let mut l = run(e);
    assert_eq!(style()[0], newer);
    // Each edit of the page, and the same of the setting: made, undone, redone and undone.
    let grid = newer.replace("lines=grid;lines=dots", "lines=grid");
    let edits: [(&dyn Fn(&mut PageStyle), String); 5] = [
        (&|s| s.set_paper([1, 2, 3]), newer.replace("0A0B0C", "010203")),
        (&|s| s.set_lines(Lines::Grid), grid.clone()),
        (&|s| s.set_lines(Lines::Ruled), grid.replace("lines=grid", "lines=ruled")),
        // What is chosen is shown already, because this version cannot read what is there.
        (&|s| s.set_spacing(Look::default().spacing), newer.replace("12mm", "33.12")),
        (&|s| s.set_margin(true), newer.replace("left", "1")),
    ];
    for (f, want) in edits {
        let mut h = History::default();
        let mut both = l.change(page, |n| f(&mut n.style));
        let mut new = l.default_style();
        f(&mut new);
        both.extend(l.set("page_style", new.encode()));
        assert_eq!(both.len(), 2, "{want}");
        h.push(both.clone());
        l = run(both);
        for again in [true, false] {
            assert_eq!((&style()[0], &setting()), (&want, &want));
            l = run(h.undo().unwrap());
            assert_eq!((style()[0].as_str(), setting().as_str()), (newer, newer));
            if again {
                l = run(h.redo().unwrap());
            }
        }
    }
    // One value and then the default, in one session.
    let first = l.change(page, |n| n.style.set_lines(Lines::Grid));
    l.apply(&first);
    let second = l.change(page, |n| n.style.set_lines(Lines::Ruled));
    let mut l = run([first, second].concat());
    assert_eq!(style()[0], grid.replace("lines=grid", "lines=ruled"));

    // Inherit known formatting but not the background or unknown page-specific keys.
    let section = l.nodes[&page].parent;
    let book = l.nodes[&section.unwrap()].parent;
    let (after, mut e) = l.create(Kind::Page, section, "after", 1);
    let (empty, e2) = l.create(Kind::Section, book, "empty", 1);
    e.extend(e2);
    let (first, e3) = l.create(Kind::Page, Some(empty), "first", 0);
    e.extend(e3);
    let reopened = run(e);
    assert_eq!(reopened.nodes[&after].style.look().paper, [32, 31, 30]);
    assert_eq!(reopened.nodes[&first].style.look().paper, [32, 31, 30]);
    assert_eq!(style()[0], grid.replace("lines=grid", "lines=ruled"));
    assert_eq!(setting(), newer);
    let known = "paper=201F1E;lines=ruled;spacing=12mm;line=133B57;margin=left;margin_color=910000";
    assert_eq!(style()[1..], [known.to_string(), known.replace("lines=ruled", "lines=grid;lines=dots")]);
}

#[test]
fn kinds_and_data_of_a_newer_version_survive() {
    let t = temp("newer-data");
    write_one(&t, 1);
    let page = open(&t).1.page_in(1).unwrap();
    let db = Db::open(&t).unwrap();
    // An image with more after what version 1 knows, and a stroke with a second flag.
    let (data, img) = image(2, 7);
    let mut long = encode_body(&img.body).1;
    long.extend(b"rotated");
    let mut flagged = encode_ink(ink(3, &mut Rng(3), 3.0).stroke().unwrap());
    flagged[1] |= 2;
    for (id, kind, data, asset) in [(2, KIND_IMAGE, &long, Some(7)), (3, KIND_INK, &flagged, None)] {
        db.run("INSERT INTO item SELECT ?,page,?,z,0,0,9,9,0,?,0,? FROM item WHERE id=1", &[id.into(), kind.into(), asset.into(), data.as_slice().into()]).unwrap();
    }
    db.run("INSERT INTO node SELECT 50,parent,7,'a whiteboard',pos-1,0,color,0,0,NULL,style FROM node WHERE id=?", &[page.into()]).unwrap();
    let (s, l) = open(&t);
    s.save(vec![data]);
    let items = s.read_page(page).unwrap();
    let e: Edit = [2, 3].map(|id| {
        let i = Arc::new(items.iter().find(|i| i.id == id).unwrap().clone());
        Change::Item { page, id, before: Some(i.clone()), after: Some(Arc::new(i.transformed(Xform::shift(5.0, 0.0)))) }
    }).into();
    s.save(ops_of(&e));
    let e = l.change(50, |n| n.name = "renamed".into());
    s.save(ops_of(&e));
    assert!(s.flush());
    let mut st = db.prepare("SELECT data FROM item WHERE id>1 ORDER BY id").unwrap();
    assert!(st.next().unwrap());
    assert!(st.blob(0).ends_with(b"rotated") && st.blob(0).len() == long.len(), "{:?}", st.blob(0));
    assert_ne!(st.blob(0), long, "it was moved");
    assert!(st.next().unwrap());
    assert_eq!(st.blob(0)[1], flagged[1]);
    assert_eq!(rows(&t, "SELECT kind||name FROM node WHERE id=50"), ["7renamed"]);
    drop(st);
    s.close().unwrap();
    let (s, l) = open(&t);
    assert_eq!(s.read_asset(7), Some(vec![7; 3]));
    assert!(s.read_page(page).unwrap().iter().any(|i| matches!(&i.body, Body::Image { rect, .. } if rect.x0 == 5.0)), "still shown");
    assert_eq!(l.page_in(1), Some(page), "what is no page is not opened as one");
}

// ---- names and links -----------------------------------------------------------------------------

#[test]
fn a_new_library_cannot_have_the_name_of_a_backup() {
    let t = temp("backup-name");
    for (k, main) in [None, Some("")].into_iter().enumerate() {
        for name in ["notes", "before-upgrade-from-1"] {
            let path = t.dir.join(format!("{name}-{k:014}.db"));
            if let Some(m) = main {
                std::fs::write(&path, m).unwrap();
            }
            let before = names_in(&t.dir);
            let e = Store::open(&path, || {}).err().expect("an empty library in place of a backup").message;
            assert!(e.contains("no backup"), "{e}");
            assert_eq!(names_in(&t.dir), before);
        }
    }
}

/// NightInk or SQLite gives these names to files of its own.
fn taken_names() -> Vec<OsString> {
    let mut names = [LOCK_FILE, "NightInk-Backup.LOCK", "notes.db-editor", "other.db-Editor", "-editor", "travel-wal", "travel-SHM", "travel-journal"].map(OsString::from).to_vec();
    #[cfg(unix)]
    names.push(std::os::unix::ffi::OsStringExt::from_vec(b"\xff-editor".to_vec()));
    names
}

/// Opens `path`, also through a link, which must fail and change nothing. Says why.
fn refused_as_taken(path: &Path) -> String {
    let dir = path.parent().unwrap();
    let look = || std::fs::read_dir(dir).unwrap().map(|e| e.unwrap()).filter(|e| e.path().is_file()).map(|e| (e.file_name(), std::fs::read(e.path()).unwrap())).collect::<BTreeMap<_, _>>();
    let before = look();
    let e = Store::open(path, || {}).err().unwrap_or_else(|| panic!("{path:?} was opened")).message;
    assert!(look() == before, "{path:?} or a file next to it was changed");
    #[cfg(unix)]
    if path.exists() {
        let links = temp("links");
        std::os::unix::fs::symlink(path, links.dir.join("notes.db")).unwrap();
        assert_eq!(Store::open(&links, || {}).err().expect("opened through a link").message, e);
        assert!(look() == before && names_in(&links.dir).len() == 1);
    }
    e
}

#[test]
fn a_library_cannot_have_a_name_that_is_used_for_something_else() {
    let t = temp("taken");
    let first = write_one(&t, 1);
    for name in taken_names() {
        let path = t.dir.join(&name);
        // Not there, empty, or empty because it is the lock of the library next to it.
        for empty in [false, true] {
            if empty {
                std::fs::write(&path, "").unwrap();
            }
            let e = refused_as_taken(&path);
            assert!(e.contains("another name") && e.contains(&format!("{name:?}").trim_matches('"')), "{e}");
        }
    }
    assert_eq!(read_all(&t), [first]);
    // Only the end counts, or the whole name.
    for name in ["notes-editor.db", "my editor", "wal", "travel_journal", "nightink-backup.lock.db", "my nightink-backup.lock"] {
        write_one(&t.dir.join(name), 1);
    }
}

/// Not a test by itself: `crashed_library` runs it and kills it.
#[test]
fn child_that_is_killed() {
    let Some(dir) = given_folder("child_that_is_killed") else { return };
    let t = dir.join("notes.db");
    write_one(&t, 1);
    let (s, l) = open(&t);
    s.save(vec![put(l.page_in(1).unwrap(), &ink(2, &mut Rng(2), 2.0))]);
    assert!(s.flush());
    println!("\nsaved");
    std::thread::sleep(Duration::from_secs(60));
}

/// A folder with a library as a killed program leaves it, with its newest notes in the -wal file. Copying one that is in
/// use would drop the locks of the test itself.
fn crashed_library(name: &str) -> (Temp, Vec<Item>) {
    let t = temp(name);
    let mut run = Running(child("child_that_is_killed", &t).stdout(std::process::Stdio::piped()).spawn().unwrap());
    let mut said = BufReader::new(run.0.stdout.take().unwrap()).lines();
    assert!(said.any(|l| l.unwrap() == "saved"));
    drop(run);
    let seen = t.dir.join("seen.db");
    copy_live(&t, &seen);
    let notes = read_all(&seen);
    assert_eq!(notes.len(), 2);
    assert!(plus(&t, "-shm").exists());
    (t, notes)
}

/// Made by an older program, or by hand. Doing what the message says brings back everything, also what is only in the
/// -wal file, and changes nothing else.
#[test]
fn a_library_that_has_such_a_name_already_can_be_rescued() {
    let (t, notes) = crashed_library("taken-already");
    for (k, name) in taken_names().into_iter().enumerate() {
        // Also from a newer NightInk, which can open it after that.
        for newer in [false, true] {
            let path = t.dir.join(format!("{k}-{newer}")).join(&name);
            std::fs::create_dir(path.parent().unwrap()).unwrap();
            copy_live(&t, &path);
            if newer {
                let db = Db::open(&path).unwrap();
                db.exec("PRAGMA user_version=99").unwrap();
                drop(db);
                std::fs::write(plus(&path, "-wal"), "").unwrap();
            }
            let e = refused_as_taken(&path);
            if name.to_string_lossy().ends_with("-SHM") {
                // Nothing may look into such a file, so nobody can know.
                assert!(e.contains("not certain") && e.contains("\"travel\""), "{e}");
            } else {
                let sides = ["-wal", "-journal"].map(|end| format!("{:?}", plus(Path::new(&name), end)));
                assert!(e.contains("new empty folder") && sides.iter().all(|s| e.contains(s)) && e.contains("Keep the originals") && !e.contains("not certain"), "{e}");
            }
            if !newer {
                let before = contents_of(path.parent().unwrap());
                let copy = t.dir.join(format!("{k}-rescued")).join("notes.db");
                std::fs::create_dir(copy.parent().unwrap()).unwrap();
                copy_live(&path, &copy);
                assert_eq!(read_all(&copy), notes);
                assert!(contents_of(path.parent().unwrap()) == before);
            }
        }
    }
    // A journal is needed too, after a crash in a library that does not use a -wal file.
    let e = refused_as_taken(&t.dir.join("0-false").join(LOCK_FILE));
    assert!(e.contains("-journal") && e.contains("uncertain sidecar") && e.contains("Keep the originals"), "{e}");
}

/// SQLite would delete the second of these as soon as somebody opens, makes or backs up the first.
#[test]
fn a_library_is_not_opened_next_to_one_that_this_would_destroy() {
    let (t, notes) = crashed_library("neighbours");
    let whole = t.dir.join("whole.db");
    Db::open(&t.dir.join("seen.db")).unwrap().copy_to(&whole).unwrap();
    for end in ["-wal", "-journal", "-shm"] {
        let dir = t.dir.join(format!("next{end}"));
        std::fs::create_dir(&dir).unwrap();
        let (travel, other) = (dir.join("travel"), dir.join(format!("travel{end}")));
        std::fs::copy(&whole, &other).unwrap();
        for new in [true, false] {
            if !new {
                std::fs::copy(&whole, &travel).unwrap();
            }
            let before = contents_of(&dir);
            for e in [Store::open(&travel, || {}).err().map(|e| e.message), daily_backup(&travel).err()] {
                let e = e.expect("opened");
                assert!(e.contains("new empty folder") && e.contains("Do not open the main file alone"), "{e}");
                if end == "-shm" {
                    assert!(e.contains("without its WAL"), "{e}");
                } else {
                    assert!(e.contains("would destroy") && e.contains(&format!("travel{end}-wal")), "{e}");
                }
                assert!(contents_of(&dir) == before, "{end}, new: {new}");
            }
        }
        std::fs::rename(&other, dir.join("moved.db")).unwrap();
        for f in ["travel", "moved.db"] {
            assert_eq!(read_all(&dir.join(f)), notes);
        }
    }
}

/// The message must not send anybody to the other library when that could cost this one, or the newest notes.
#[test]
fn an_uncertain_file_is_not_explained_wrongly() {
    let (t, _) = crashed_library("uncertain");
    let dir = t.dir.join("in");
    std::fs::create_dir(&dir).unwrap();
    let mut names: Vec<OsString> = vec!["notes.db".into()];
    #[cfg(unix)]
    names.push(std::os::unix::ffi::OsStringExt::from_vec(b"\xffnotes".to_vec()));
    let careful = |path: &Path| {
        let e = refused_as_taken(path);
        assert!(e.contains("not certain") && e.contains("close every Davaat") && e.contains("full named set together") && e.contains("new empty folder") && e.contains("Keep the originals"), "{e}");
        assert!(!["Open those", "open the notes", "open the other", "rename it"].iter().any(|w| e.contains(w)), "{e}");
    };
    for name in names {
        let copy = dir.join(name);
        copy_live(&t, &copy);
        std::fs::copy(plus(&t, "-shm"), plus(&copy, "-shm")).unwrap();
        // Real parts of a library, also when the library itself is gone.
        for gone in [false, true] {
            if gone {
                std::fs::rename(&copy, dir.join("elsewhere")).unwrap();
            }
            for end in ["-wal", "-shm"] {
                careful(&plus(&copy, end));
            }
            std::fs::write(plus(&copy, "-journal"), "what remains of a journal").unwrap();
            careful(&plus(&copy, "-journal"));
            std::fs::remove_file(plus(&copy, "-journal")).unwrap();
        }
        // Two real libraries.
        std::fs::rename(dir.join("elsewhere"), &copy).unwrap();
        std::fs::copy(&t, plus(&copy, "-shm")).unwrap();
        careful(&plus(&copy, "-shm"));
    }
}

/// A -wal, -journal or lock file that is really something else.
#[cfg(target_os = "linux")]
#[test]
fn a_link_in_place_of_a_side_file_costs_no_library_its_locks() {
    // Alone, because reading a pipe can take for ever.
    let Some(dir) = given_folder("a_link_in_place_of_a_side_file_costs_no_library_its_locks") else { return alone("a_link_in_place_of_a_side_file_costs_no_library_its_locks", 30) };
    let live = dir.join("live.db");
    write_one(&live, 1);
    let _live = open(&live);
    let locks = || (locks_on(&live), locks_on(&plus(&live, "-shm")));
    let before = locks();
    assert!(before.0 > 0 && before.1 > 0);
    let t = dir.join("notes.db");
    let first = write_one(&t, 1);
    let backup = daily_backup(&t).unwrap().unwrap();
    let make = |kind: &str, target: &Path, link: &Path| match kind {
        "symbolic" => std::os::unix::fs::symlink(target, link).unwrap(),
        "hard" => std::fs::hard_link(target, link).unwrap(),
        "folder" => std::fs::create_dir(link).unwrap(),
        _ => assert!(std::process::Command::new("mkfifo").arg(link).status().unwrap().success()),
    };
    for (kind, target) in [("symbolic", live.clone()), ("hard", live.clone()), ("symbolic", plus(&live, "-shm")), ("hard", plus(&live, "-shm")), ("pipe", live.clone()), ("folder", live.clone())] {
        for library in [&t, &dir.join("new.db")] {
            for end in ["-wal", "-journal"] {
                let side = plus(library, end);
                make(kind, &target, &side);
                for e in [Store::open(library, || {}).err().map(|e| e.message), daily_backup(library).err()] {
                    assert_eq!(locks(), before, "{kind} {end}: {e:?}");
                    let e = e.unwrap_or_else(|| panic!("{kind} {end} was used"));
                    assert!(e.contains("cannot look at") && e.contains(end), "{e}");
                }
                // Nor is it looked at when it is itself taken for a library.
                assert!(Store::open(&side, || {}).is_err());
                assert_eq!(locks(), before, "{kind} {end}");
                if kind == "folder" { std::fs::remove_dir(side) } else { std::fs::remove_file(side) }.unwrap();
            }
        }
        // The same for what is next to an unfinished backup.
        let part = backup.with_file_name(format!("nightink-unfinished-{}.part", "0".repeat(32)));
        std::fs::copy(&backup, &part).unwrap();
        make(kind, &target, &plus(&part, "-journal"));
        make_old(&backup);
        for f in std::fs::read_dir(dir.join("backups")).unwrap().map(|f| f.unwrap().path()).filter(|f| f.extension() == Some("db".as_ref())) {
            make_old(&f);
        }
        daily_backup(&t).unwrap().unwrap();
        assert_eq!(locks(), before, "{kind} journal");
        assert!(part.exists());
        std::fs::remove_file(&part).unwrap();
        if kind == "folder" { std::fs::remove_dir(plus(&part, "-journal")) } else { std::fs::remove_file(plus(&part, "-journal")) }.unwrap();
    }
    assert_eq!(read_all(&t), [first]);
}

/// No raw probe (including a size-matched comparison operand) may open an alias of a live main or SHM.
#[cfg(target_os = "linux")]
#[test]
fn a_sweep_never_costs_a_live_main_or_shm_its_locks() {
    const TEST: &str = "a_sweep_never_costs_a_live_main_or_shm_its_locks";
    let Some(dir) = given_folder(TEST) else { return alone(TEST, 30) };
    let source = dir.join("notes.db");
    write_one(&source, 1);
    let backup = daily_backup(&source).unwrap().unwrap();
    let folder = backup.parent().unwrap();
    let live = dir.join("live.db");
    std::fs::copy(&backup, &live).unwrap();
    let (active, _) = Store::open(&live, || {}).unwrap();
    let shm = plus(&live, "-shm");
    let locks = || [locks_on(&live), locks_on(&shm)];
    let before = locks();
    assert!(before.iter().all(|n| *n > 0), "expected real POSIX main and SHM locks: {before:?}");
    let part = folder.join(format!("nightink-unfinished-{:032x}.part", 11));
    let peer = folder.join("notes-00000000000199.db");
    for (victim, name) in [(&shm, &part), (&live, &part), (&live, &peer), (&shm, &peer)] {
        // Age only actual standalone daily snapshots, before any aliases are created.
        for entry in std::fs::read_dir(folder).unwrap() {
            let p = entry.unwrap().path();
            if p.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b"notes-")) { make_old(&p); }
        }
        std::fs::hard_link(victim, name).unwrap();
        if name == &peer {
            // Same length, so a tentative duplicate comparison would reach its raw opens.
            std::fs::copy(&backup, &part).unwrap();
            let f = std::fs::File::options().write(true).open(&part).unwrap();
            f.set_len(victim.metadata().unwrap().len()).unwrap();
            drop(f);
            if victim == &live { assert_eq!(Db::open_unchanged(&part).unwrap().int("PRAGMA user_version", &[]).unwrap(), Some(3)); }
        }
        assert_eq!(locks(), before, "fixture setup touched a live inode");
        assert!(daily_backup(&source).unwrap().is_some());
        assert_eq!(locks(), before, "{victim:?} through {name:?}");
        assert!(name.exists(), "untrusted alias was modified or removed");
        std::fs::remove_file(name).unwrap();
        if name == &peer && part.exists() { std::fs::remove_file(&part).unwrap(); }
    }
    active.close().unwrap();
}

/// The child exits without SQLite destructors, leaving genuine transaction evidence, never a system crash.
#[test]
fn child_storage_sidecar_fixture() {
    let Some(dir) = given_folder("child_storage_sidecar_fixture") else { return };
    let path = dir.join("notes.db");
    let db = Db::open(&path).unwrap();
    if dir.join("rollback-mode").exists() {
        db.exec("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA cache_size=3; \
            BEGIN IMMEDIATE; UPDATE setting SET value='3' WHERE key='value'; UPDATE spill SET data=randomblob(3600);").unwrap();
    } else {
        db.exec("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; \
            UPDATE setting SET value='2' WHERE key='value';").unwrap();
    }
    std::process::exit(0);
}

fn fixture_value(file: &Path, main_only: bool) -> String {
    let db = if main_only { Db::open_unchanged(file) } else { Db::open_existing(file) }.unwrap();
    let mut st = db.prepare("SELECT value FROM setting WHERE key='value'").unwrap();
    assert!(st.next().unwrap());
    st.text(0)
}

fn seed_fixture(file: &Path) {
    write_one(file, 1);
    Db::open_existing(file).unwrap().exec("INSERT INTO setting VALUES('value','1')").unwrap();
}

fn make_sidecar_fixture(t: &Temp) {
    let out = child("child_storage_sidecar_fixture", t).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(unix)]
#[test]
fn daily_backup_refuses_a_wal_library_alias_and_direct_stage_without_changes() {
    let t = temp("source-alias-wal");
    seed_fixture(&t);
    make_sidecar_fixture(&t);
    assert_eq!(fixture_value(&t, true), "1");
    let side = plus(&t, "-wal");
    assert!(side.metadata().unwrap().len() > 0);
    let a = t.dir.join("alias.db");
    let stage = t.dir.join(format!("nightink-unfinished-{:032x}.part", 12));
    std::fs::hard_link(&*t, &a).unwrap();
    std::fs::copy(&*t, &stage).unwrap();
    let before = contents_of(&t.dir);
    assert!(daily_backup(&a).unwrap_err().contains("hard links"));
    let e = daily_backup(&stage).unwrap_err();
    assert!(e.contains("unfinished backup") && e.contains("full named set") && e.contains("VACUUM journal"), "{e}");
    assert_eq!(contents_of(&t.dir), before);
    let rescued = t.dir.join("validated.db");
    copy_live(&t, &rescued);
    assert_eq!(fixture_value(&rescued, false), "2");
}

#[test]
fn daily_backup_obeys_the_published_sources_owning_folder_lock() {
    let t = temp("nested-backup-lock");
    seed_fixture(&t);
    let backup = daily_backup(&t).unwrap().unwrap();
    let parent = backup.parent().unwrap();
    let held = std::fs::File::options().read(true).write(true).open(parent.join(LOCK_FILE)).unwrap();
    held.try_lock().unwrap();
    let before = contents_of(parent);
    let e = daily_backup(&backup).unwrap_err();
    assert!(e.contains("try again"), "{e}");
    assert_eq!(contents_of(parent), before);
    assert!(!parent.join("backups").exists());
    held.unlock().unwrap();
    let nested = daily_backup(&backup).unwrap().unwrap();
    assert_eq!(fixture_value(&nested, true), "1");
}

#[test]
fn sweeping_leaves_committed_wal_and_an_independent_journal_intact() {
    let t = temp("stage-wal");
    seed_fixture(&t);
    let source = t.dir.join("source.db");
    seed_fixture(&source);
    let backup = daily_backup(&source).unwrap().unwrap();
    // Use a marked snapshot so the stage would otherwise definitely be a candidate for recovered publication.
    std::fs::copy(&backup, &*t).unwrap();
    make_sidecar_fixture(&t);
    let dir = backup.parent().unwrap();
    let stage = dir.join(format!("nightink-unfinished-{:032x}.part", 13));
    copy_live(&t, &stage);
    std::fs::copy(plus(&t, "-shm"), plus(&stage, "-shm")).unwrap();
    let empty = dir.join(format!("nightink-unfinished-{:032x}.part", 14));
    std::fs::write(&empty, []).unwrap();
    std::fs::copy(&backup, plus(&empty, "-journal")).unwrap();
    let set = [&stage, &plus(&stage, "-wal"), &plus(&stage, "-shm"), &empty, &plus(&empty, "-journal")];
    let before = set.map(|p| std::fs::read(p).unwrap());
    assert_eq!(fixture_value(&stage, true), "1");
    make_old(&backup);
    assert!(daily_backup(&source).unwrap().is_some());
    assert_eq!(set.map(|p| std::fs::read(p).unwrap()), before);
    assert!(!names_in(dir).iter().any(|n| n.as_encoded_bytes().starts_with(b"recovered-")));
    let rescued = t.dir.join("validated.db");
    copy_live(&stage, &rescued);
    assert_eq!(fixture_value(&rescued, false), "2");
    assert_eq!(fixture_value(&plus(&empty, "-journal"), true), "1");
}

#[test]
fn advice_preserves_the_hot_rollback_set_not_just_the_uncommitted_main() {
    let t = temp("hot-stage-rollback");
    seed_fixture(&t);
    Db::open_existing(&t).unwrap().exec("PRAGMA journal_mode=DELETE; CREATE TABLE spill(data BLOB); \
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<32) \
        INSERT INTO spill SELECT randomblob(3600) FROM n;").unwrap();
    std::fs::write(t.dir.join("rollback-mode"), []).unwrap();
    make_sidecar_fixture(&t);
    let journal = plus(&t, "-journal");
    assert!(std::fs::read(&journal).unwrap().starts_with(&[0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]));
    assert_eq!(fixture_value(&t, true), "3", "the uncommitted value reached the main file");
    let source = t.dir.join("source.db");
    seed_fixture(&source);
    let backup = daily_backup(&source).unwrap().unwrap();
    let stage = backup.with_file_name(format!("nightink-unfinished-{:032x}.part", 15));
    std::fs::copy(&*t, &stage).unwrap();
    std::fs::copy(&journal, plus(&stage, "-journal")).unwrap();
    let files = [&stage, &plus(&stage, "-journal")];
    let before = files.map(|p| std::fs::read(p).unwrap());
    let e = Store::open(&stage, || {}).err().unwrap().message;
    for needed in ["close every Davaat", "full named set together", "matching names", "Keep the originals", "Do not open the main file alone", "uncertain"] {
        assert!(e.contains(needed), "{e}");
    }
    make_old(&backup);
    daily_backup(&source).unwrap().unwrap();
    assert_eq!(files.map(|p| std::fs::read(p).unwrap()), before);
    // In this fixture we know the journal belongs to this main file; test recovery only on a throwaway copy.
    let validated = t.dir.join("validated.db");
    std::fs::copy(&stage, &validated).unwrap();
    std::fs::copy(plus(&stage, "-journal"), plus(&validated, "-journal")).unwrap();
    assert_eq!(fixture_value(&validated, false), "1");
    assert_eq!(files.map(|p| std::fs::read(p).unwrap()), before);
}

#[test]
fn daily_backup_does_not_replace_unknown_file_name_metadata() {
    for sql in ["CREATE TABLE file_name(extension BLOB); INSERT INTO file_name VALUES(x'ABCD');",
        "CREATE VIEW file_name AS SELECT 'unknown' AS name;",
        "CREATE TABLE file_name(name BLOB NOT NULL); INSERT INTO file_name VALUES('not a blob');",
        "CREATE TABLE file_name(name BLOB NOT NULL); INSERT INTO file_name VALUES(x'01'),(x'02');",
        "CREATE TABLE file_name(name BLOB NOT NULL); CREATE TRIGGER ext AFTER UPDATE ON file_name BEGIN DELETE FROM item; END;"]
    {
        let t = temp("unknown-file-name");
        seed_fixture(&t);
        Db::open_existing(&t).unwrap().exec(sql).unwrap();
        let set = [&*t, &plus(&t, "-wal"), &plus(&t, "-shm"), &plus(&t, "-journal")];
        let before = set.map(|p| std::fs::read(p).ok());
        let e = daily_backup(&t).unwrap_err();
        assert!(e.contains("unrecognized file_name metadata"), "{sql}: {e}");
        assert_eq!(set.map(|p| std::fs::read(p).ok()), before, "{sql}");
        assert!(backups_in(&t.dir).is_empty());
    }
}

#[test]
fn reserving_the_last_id_block_never_wraps_the_marker() {
    const LIMIT: Id = 1 << 62;
    const LAST_START: Id = LIMIT - (1 << 32);
    let t = temp("last-id-block");
    seed_fixture(&t);
    assert_eq!(rows(&t, "SELECT id FROM next_id"), [(1u64 + (1 << 32)).to_string()]);
    Db::open_existing(&t).unwrap().exec(&format!("UPDATE next_id SET id={LAST_START}")).unwrap();
    let (s, c) = Store::open(&t, || {}).unwrap();
    assert_eq!(c.next_id, LAST_START);
    assert_eq!(Library::new(c).item_id(), LAST_START);
    s.close().unwrap();
    for marker in [LIMIT, LAST_START + 1] {
        Db::open_existing(&t).unwrap().exec(&format!("UPDATE next_id SET id={marker}")).unwrap();
        let before = std::fs::read(&*t).unwrap();
        for _ in 0..2 {
            assert!(Store::open(&t, || {}).err().unwrap().message.contains("exhausted"));
            assert_eq!(std::fs::read(&*t).unwrap(), before);
            assert_eq!(rows(&t, "SELECT id FROM next_id"), [marker.to_string()]);
        }
    }
    let backup = daily_backup(&t).unwrap().unwrap();
    assert_eq!(rows(&backup, "SELECT id FROM next_id"), [(LAST_START + 1).to_string()]);
    assert_eq!(fixture_value(&backup, true), "1");
}

/// A failed look is not the same as no file. A name that is too long fails at once, before anything else can.
#[cfg(target_os = "linux")]
#[test]
fn a_look_that_fails_is_reported() {
    let t = temp("look");
    let path = t.dir.join("n".repeat(250));
    let e = Store::open(&path, || {}).err().unwrap().message;
    assert!(e.contains("cannot look at") && e.contains("-journal"), "{e}");
    assert!(names_in(&t.dir).is_empty());
}

#[test]
fn a_backup_does_not_go_around_the_rule_for_names() {
    let (t, _) = crashed_library("backup-name-rule");
    for (k, name) in taken_names().into_iter().enumerate() {
        let path = t.dir.join(k.to_string()).join(name);
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        copy_live(&t, &path);
        let mut paths = vec![path.clone()];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&path, t.dir.join(format!("link{k}"))).unwrap();
            paths.push(t.dir.join(format!("link{k}")));
        }
        let before = contents_of(path.parent().unwrap());
        for p in paths {
            let e = daily_backup(&p).expect_err("a backup of it");
            assert!(e.contains("uses such names"), "{e}");
            assert!(contents_of(path.parent().unwrap()) == before);
        }
    }
}

/// Not a test by itself: `a_backup_killed_at_any_moment_preserves_ambiguous_sets` kills it.
#[test]
fn child_backup() {
    let Some(dir) = given_folder("child_backup") else { return };
    println!("\nstarted");
    daily_backup(&dir.join("notes.db")).unwrap();
}

#[test]
fn a_backup_killed_at_any_moment_preserves_ambiguous_sets() {
    let t = temp("killed-backup");
    write_one(&t, 1);
    let save = |k: i64| {
        let (s, _) = open(&t);
        // Large enough that the copy takes a while.
        s.save(vec![Op::PutAsset { id: 1000, mime: String::new(), data: Arc::new((0..8_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect()) }, put(3, &Item::image(1000, 1, 1000, Rect { x0: 0.0, y0: 0.0, x1: 1.0, y1: 1.0 }))]);
        s.save(vec![Op::PutSetting { key: "round".into(), value: k.to_string() }]);
        s.close().unwrap();
    };
    save(0);
    let kinds = |k: usize| {
        // The first runs are killed before there is a folder.
        let names = if t.dir.join("backups").exists() { names_in(&t.dir.join("backups")) } else { BTreeSet::new() };
        let n = |start: &str, end: &str| names.iter().filter(|n| n.to_str().is_some_and(|n| n.starts_with(start) && n.ends_with(end))).count();
        let found = (n("notes-", ".db"), n("recovered-", ".db"), n("nightink-unfinished-", ".part"));
        assert!(found.1 <= 7, "{k}: {names:?}");
        found
    };
    let mut left = 0;
    for k in 0..40 {
        save(k);
        for f in std::fs::read_dir(t.dir.join("backups")).into_iter().flatten().map(|f| f.unwrap().path()) {
            make_old(&f);
        }
        let mut run = Running(child("child_backup", &t).stdout(std::process::Stdio::piped()).spawn().unwrap());
        let mut said = BufReader::new(run.0.stdout.take().unwrap()).lines();
        assert!(said.any(|l| l.unwrap() == "started"));
        std::thread::sleep(Duration::from_millis(2 * k as u64));
        drop(run);
        left += kinds(k as usize).2;
    }
    assert!(left > 3, "it was hardly ever killed in time");
    for f in std::fs::read_dir(t.dir.join("backups")).unwrap().map(|f| f.unwrap().path()) {
        make_old(&f);
    }
    let new = daily_backup(&t).unwrap().unwrap();
    let dir = t.dir.join("backups");
    let left_names = names_in(&dir);
    for n in left_names.iter().filter(|n| n.as_encoded_bytes().ends_with(b".part")) {
        let p = dir.join(n);
        // A final sweep handles clean stages, not an ambiguous journal (including interrupted VACUUM).
        #[cfg(unix)]
        let two_names = std::os::unix::fs::MetadataExt::nlink(&p.symlink_metadata().unwrap()) > 1;
        #[cfg(not(unix))]
        let two_names = true; // std does not expose a link count on Windows.
        assert!(plus(&p, "-journal").exists() || two_names, "unexpected clean stage {p:?}");
    }
    // All that have a name are complete.
    let all: Vec<PathBuf> = std::fs::read_dir(t.dir.join("backups")).unwrap().map(|f| f.unwrap().path()).filter(|p| p.extension() == Some("db".as_ref())).collect();
    assert!(all.contains(&new));
    for p in all {
        assert_eq!(rows(&p, "PRAGMA integrity_check"), ["ok"]);
        assert_eq!(rows(&p, "SELECT count(*)||' '||(SELECT count(*) FROM identity WHERE origin IS NOT NULL) FROM item"), ["2 1"], "{p:?}");
    }
    for n in left_names.iter().filter_map(|n| n.to_str()?.strip_suffix("-journal")) {
        assert!(dir.join(n).exists(), "orphaned rollback journal {n}");
    }
}

#[cfg(unix)]
#[test]
fn a_store_knows_where_its_library_really_is() {
    let t = temp("real-path");
    let first = write_one(&t, 1);
    write_one(&t.dir.join("other.db"), 2);
    let link = t.dir.join("link.db");
    std::os::unix::fs::symlink("notes.db", &link).unwrap();
    let (s, _) = open(&link);
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("other.db", &link).unwrap();
    assert_eq!(read_all(&daily_backup(&s.path).unwrap().unwrap()), [first]);
}

// ---- numbers -------------------------------------------------------------------------------------

/// A number may still be named somewhere: in a group on a page, or in an edit that could not be saved. So nothing new
/// may ever get it.
#[test]
fn a_number_is_never_given_out_twice() {
    let t = temp("numbers");
    let (s, mut l) = open(&t);
    let (page, e) = l.starter();
    l.apply(&e);
    s.save(ops_of(&e));
    let mut given = BTreeSet::new();
    let mut take = |l: &mut Library, how: &str| {
        let (node, _) = l.create(Kind::Page, None, "", 0);
        let new = [("item", l.item_id()), ("node", node), ("asset", l.asset_id())];
        assert!(new.iter().all(|n| given.insert(*n)), "{how}: {new:?} again");
        new.map(|n| n.1)
    };
    // Deleted, then closed.
    let [id, ..] = take(&mut l, "new");
    s.save(vec![put(page, &ink(id, &mut Rng(1), 1.0))]);
    s.save(vec![Op::DeleteItem { id }]);
    s.close().unwrap();
    // Refused, or never saved at all.
    let (s, mut l) = open(&t);
    let [id, ..] = take(&mut l, "after deleting");
    let mut bad = ink(id, &mut Rng(2), 1.0);
    bad.bounds.x0 = f32::NAN;
    s.save(vec![put(page, &bad)]);
    assert_eq!(s.close().unwrap_err().refused.len(), 1);
    // Not saved yet, and saved after opening again.
    let (s, mut l) = open(&t);
    let [id, node, asset] = take(&mut l, "after a refusal");
    let db = Db::open(&t).unwrap();
    db.exec("CREATE TRIGGER no BEFORE INSERT ON node BEGIN SELECT RAISE(ABORT,'not now'); END").unwrap();
    let mut n = l.nodes[&page].clone();
    (n.id, n.name) = (node, "late".into());
    s.save(vec![Op::PutNode(Box::new(n)), Op::PutAsset { id: asset, mime: String::new(), data: Arc::new(vec![1]) }, put(node, &Item::image(id, 1, asset, Rect { x0: 0.0, y0: 0.0, x1: 1.0, y1: 1.0 }))]);
    let left = s.close().unwrap_err().waiting;
    assert_eq!(left.len(), 3);
    db.exec("DROP TRIGGER no").unwrap();
    let (s, mut l) = open(&t);
    s.save(left);
    let [new, ..] = take(&mut l, "after opening with unsaved edits");
    s.save(vec![put(page, &ink(new, &mut Rng(3), 1.0)), Op::Purge(vec![node])]);
    assert!(s.flush());
    // Killed, with a stroke that was being drawn and one that nobody ever saved.
    let [draft, ..] = take(&mut l, "later");
    s.save(vec![Op::Draft { page, item: Arc::new(ink(draft, &mut Rng(4), 1.0)) }]);
    assert!(s.flush());
    take(&mut l, "never saved");
    let killed = t.dir.join("killed.db");
    copy_live(&t, &killed);
    drop((s, l));
    for round in 0..3 {
        take(&mut open(&killed).1, &format!("after a crash, {round}"));
    }
}

#[test]
fn an_upgrade_finds_every_number_in_use() {
    for used in [
        "INSERT INTO node SELECT 1000,parent,kind,name,pos,level,color,created,modified,deleted,style FROM node WHERE id=3",
        "UPDATE item SET id=1000 WHERE id=1",
        "INSERT INTO asset VALUES(1000,'',x'00')",
        "UPDATE draft SET id=1000",
        "INSERT INTO kept_draft VALUES(1000,3,1,x'00','',0)",
    ] {
        let t = temp("in-use");
        version_1(&t);
        let db = Db::open(&t).unwrap();
        db.exec(used).unwrap();
        assert_eq!(db.int("SELECT changes()", &[]).unwrap(), Some(1), "{used}");
        drop(db);
        let (_s, mut l) = open(&t);
        assert_eq!([l.item_id(), l.asset_id(), l.create(Kind::Page, None, "", 0).0], [1001; 3], "{used}");
    }
}

// ---- paper, breaks and groups ----------------------------------------------------------------------

#[test]
fn paper_breaks_and_groups_are_edits_like_any_other() {
    for old in 0..3 {
        let t = temp("sheets");
        if old > 0 {
            version_1(&t);
            Db::open(&t).unwrap().exec(&format!("PRAGMA user_version={old}")).unwrap();
        } else {
            let (s, mut l) = open(&t);
            s.save(ops_of(&l.starter().1));
            s.close().unwrap();
        }
        // With something from a newer version next to it.
        let was = "later=1;paper=0A0B0C;lines=dots;spacing=20;line=133B57;margin=1;margin_color=910000;x";
        open(&t).0.close().unwrap();
        Db::open(&t).unwrap().run("UPDATE node SET style=? WHERE id=3", &[was.into()]).unwrap();
        let edits: [(fn(&mut PageStyle) -> bool, &str); 3] = [
            (|s| s.set_size(Size::Custom(612.0, 792.5)), ";size=612x792.5"),
            (|s| s.set_breaks(&[1500.25, 700.0]), ";breaks=700,1500.25"),
            (|s| s.set_groups(&[vec![3, 1], vec![1 << 33, 7, 3]]), ";keep=1+3,3+7+8589934592"),
        ];
        let stored = |p: &Path| rows(p, "SELECT style FROM node WHERE id=3").remove(0);
        // Saves it, and returns what is there after a crash and after closing.
        let run = |e: Edit| {
            let (s, _) = open(&t);
            s.save(ops_of(&e));
            assert!(s.flush());
            let killed = t.dir.join("killed.db");
            copy_live(&t, &killed);
            let there = open(&killed).1.nodes[&3].style.encode();
            s.close().unwrap();
            assert_eq!(stored(&t), there);
            let l = open(&t).1;
            assert_eq!(l.nodes[&3].style.encode(), there);
            (l, there)
        };
        let (mut l, mut h, mut texts) = (open(&t).1, History::default(), vec![was.to_string()]);
        for (f, adds) in edits {
            let e = l.change(3, |n| assert!(f(&mut n.style)));
            assert_eq!(e.len(), 1);
            h.push(e.clone());
            texts.push(format!("{}{adds}", texts.last().unwrap()));
            let there;
            (l, there) = run(e);
            assert_eq!(&there, texts.last().unwrap());
            assert!(l.change(3, |n| assert!(f(&mut n.style))).is_empty(), "the same again is no edit");
        }
        let style = &l.nodes[&3].style;
        assert_eq!((style.size(), style.breaks()), (Size::Custom(612.0, 792.5), vec![700.0, 1500.25]));
        assert_eq!(style.groups(), [vec![1, 3], vec![3, 7, 1 << 33]]);
        for text in texts[..3].iter().rev() {
            assert_eq!(&run(h.undo().unwrap()).1, text);
        }
        assert!(!h.can_undo());
        for text in &texts[1..] {
            assert_eq!(&run(h.redo().unwrap()).1, text);
        }
        // Taking all away again leaves what was there before.
        let (l, _) = run(l.change(3, |n| assert!(n.style.set_breaks(&[]) && n.style.set_groups(&[]))));
        assert_eq!(l.nodes[&3].style.encode(), texts[1]);

        // Refused, handed back, and saved after all.
        let e = l.change(3, |n| {
            n.style.set_breaks(&[5.0]);
            n.pos = f64::NAN;
        });
        let (s, _) = open(&t);
        s.save(ops_of(&e));
        let mut left = s.close().unwrap_err();
        assert_eq!((left.refused.len(), stored(&t)), (1, texts[1].clone()));
        let Op::PutNode(mut n) = left.refused.remove(0).op else { panic!() };
        n.pos = 1.0;
        let (s, _) = open(&t);
        s.save(vec![Op::PutNode(n)]);
        s.close().unwrap();
        assert_eq!(open(&t).1.nodes[&3].style.breaks(), [5.0]);
    }
}

#[test]
fn a_group_never_gets_an_item_that_the_user_did_not_choose() {
    let t = temp("groups");
    let (s, mut l) = open(&t);
    let (page, e) = l.starter();
    l.apply(&e);
    s.save(ops_of(&e));
    let items = [1, 2, 3].map(|n| Arc::new(ink(l.item_id(), &mut Rng(n), n as f32)));
    let ids = items.each_ref().map(|i| i.id);
    s.save(items.iter().map(|i| Op::PutItem { page, item: i.clone() }).collect());
    let e = l.change(page, |n| assert!(n.style.set_groups(&[ids.to_vec()])));
    l.apply(&e);
    s.save(ops_of(&e));
    // Deleting does not change the group, so undoing it brings the item back into it.
    let mut h = History::default();
    let gone = |i: &Arc<Item>| vec![Change::Item { page, id: i.id, before: Some(i.clone()), after: None }];
    h.push(gone(&items[2]));
    s.save(ops_of(&gone(&items[2])));
    s.save(ops_of(&h.undo().unwrap()));
    assert!(s.read_page(page).unwrap().iter().any(|i| i.id == ids[2]));
    s.save(ops_of(&h.redo().unwrap()));
    // Another page, with a group of its own, is removed for good.
    let (other, e) = l.create(Kind::Page, l.nodes[&page].parent, "", 1);
    l.apply(&e);
    let lost = ink(l.item_id(), &mut Rng(4), 1.0);
    s.save(ops_of(&e));
    s.save(vec![put(other, &lost)]);
    let e = l.change(other, |n| assert!(n.style.set_groups(&[vec![ids[0], lost.id]])));
    assert_eq!(e.len(), 1);
    s.save(ops_of(&e));
    s.save(vec![Op::Purge(vec![other])]);
    s.close().unwrap();
    for round in 0..3 {
        let (s, mut l) = open(&t);
        assert_eq!(l.nodes[&page].style.groups(), [ids.to_vec()]);
        let there: Vec<Id> = s.read_page(page).unwrap().iter().map(|i| i.id).collect();
        assert_eq!(there.iter().filter(|id| ids.contains(id)).count(), 2, "{round}");
        let new = ink(l.item_id(), &mut Rng(5), 1.0);
        assert!(!ids.contains(&new.id) && new.id != lost.id);
        s.save(vec![put(page, &new)]);
        s.close().unwrap();
    }
}

#[test]
fn bad_paper_breaks_and_groups_do_no_harm() {
    let t = temp("bad-sheets");
    version_1(&t);
    open(&t).0.close().unwrap();
    let many = |s: &str| vec![s; 300_000].join(",");
    let bad = format!(
        "size=NaNxinf;size=;size;breaks=NaN,-5,0,,inf,1e39,x,12,{};keep=a+b,+,,-1+0,9223372036854775808+4,1+x+2,{};paper=010203;lines=grid",
        many("7"),
        many("3+4"),
    );
    Db::open(&t).unwrap().run("UPDATE node SET style=? WHERE id=3", &[bad.as_str().into()]).unwrap();
    let (s, l) = open(&t);
    let style = &l.nodes[&3].style;
    assert_eq!((style.size(), style.breaks(), style.look().paper, style.look().lines), (Size::A4, vec![7.0, 12.0], [1, 2, 3], Lines::Grid));
    let groups = style.groups();
    assert_eq!(groups[..2], [[1, 2], [3, 4]]);
    assert!(groups.concat().len() <= 10_000);
    assert_eq!(s.read_page(3).unwrap().len(), 4);
    // Another edit of the page keeps it all. Choosing again replaces it.
    s.save(ops_of(&l.change(3, |n| n.name = "other".into())));
    s.close().unwrap();
    let l = open(&t).1;
    assert!(l.nodes[&3].style.encode().starts_with(&bad));
    let e = l.change(3, |n| assert!(n.style.set_size(Size::A4) && n.style.set_breaks(&[8.0]) && n.style.set_groups(&[])));
    let (s, _) = open(&t);
    s.save(ops_of(&e));
    s.close().unwrap();
    assert!(rows(&t, "SELECT style FROM node WHERE id=3")[0].starts_with("size=a4;breaks=8;paper=010203;lines=grid;"));
}

/// Whatever is left of the counter, an opening never gives out what a row or a group has, and never gives up.
#[test]
fn a_damaged_counter_brings_no_number_back() {
    const LIMIT: Id = 1 << 62;
    const TAKEN: Id = 1 << 32;
    let top = LIMIT - TAKEN;
    let row = |id: Id| format!("INSERT INTO item SELECT {id},page,kind,z,x0,y0,x1,y1,tall,asset,modified,data FROM item WHERE id=1");
    let mut damages = vec![
        "SELECT 1".to_string(),
        "DROP TABLE next_id".into(),
        "DROP TABLE next_id; CREATE TABLE next_id(other)".into(),
        "DELETE FROM next_id".into(),
        "INSERT INTO next_id VALUES(2)".into(),
        // Something has a number whose own row is gone.
        "DELETE FROM next_id; UPDATE item SET asset=900 WHERE id=2".into(),
        "DELETE FROM next_id; INSERT INTO node SELECT 901,902,kind,name,pos,level,color,created,modified,deleted,style FROM node WHERE id=2".into(),
        "DELETE FROM next_id; UPDATE item SET page=903 WHERE id=2".into(),
        row(LIMIT - 1),
        row(top),
        row(top - 1),
        row(i64::MAX),
        format!("DELETE FROM next_id; {}; {}; {}", row(LIMIT - 1), row(LIMIT / 2), row(i64::MAX)),
        format!("UPDATE node SET style=replace(style,'keep=1+4','keep=1+4,7+{}')", LIMIT - 1),
        format!("DELETE FROM next_id; UPDATE node SET style=replace(style,'keep=1+4','keep=1+4,{}+x')", 1i64 << 40),
    ];
    // Tables of another shape, which have the right number, but would not take or not keep the next one.
    let shapes = ["id TEXT", "id REAL", "id INTEGER, other", "other, id", "id INTEGER, other NOT NULL DEFAULT 1", "id INTEGER CHECK(id<9000000000)"];
    damages.extend(shapes.map(|s| format!("ALTER TABLE next_id RENAME TO was; CREATE TABLE next_id({s}); INSERT INTO next_id(id) SELECT id FROM was; DROP TABLE was")));
    damages.extend(["INSERT ON next_id BEGIN SELECT RAISE(IGNORE); END", "DELETE ON next_id BEGIN SELECT RAISE(ABORT,'no'); END"].map(|s| format!("CREATE TRIGGER odd BEFORE {s}")));
    damages.extend(["VIEW next_id AS SELECT 7 AS id", "INDEX next_id ON item(z)"].map(|s| format!("DROP TABLE next_id; CREATE {s}")));
    damages.extend(["-5", "0", "1", "4", "'x'"].map(|v| format!("UPDATE next_id SET id={v}")));
    damages.push(format!("UPDATE next_id SET id={}", i64::MAX));
    for damage in &damages {
        let t = temp("counter");
        let (s, mut l) = open(&t);
        let (page, e) = l.starter();
        l.apply(&e);
        s.save(ops_of(&e));
        let ids = [1, 2, 3, 4].map(|n| {
            let i = ink(l.item_id(), &mut Rng(n), n as f32);
            s.save(vec![put(page, &i)]);
            i.id
        });
        assert_eq!(ids, [1, 2, 3, 4]);
        s.save(ops_of(&l.change(page, |n| assert!(n.style.set_groups(&[vec![1, 4]])))));
        s.save(vec![Op::DeleteItem { id: 4 }]);
        s.close().unwrap();
        Db::open(&t).unwrap().exec(damage).unwrap();
        // Opening can repair this, so a backup of it is worth as much as any other.
        let backup = daily_backup(&t).unwrap().expect(damage);
        assert!(daily_backup(&t).unwrap().is_none(), "{damage}: the backup does not count");
        let mut given = BTreeSet::new();
        for (round, file) in [&*t, &t, &t, &backup].into_iter().enumerate() {
            let now = |sql: &str| -> BTreeSet<Id> { rows(file, sql).iter().map(|id| id.parse().unwrap()).collect() };
            let mut used = now("SELECT id FROM item UNION SELECT id FROM node UNION SELECT id FROM asset UNION SELECT asset FROM item WHERE asset>0 UNION SELECT page FROM item UNION SELECT parent FROM node WHERE parent>0");
            used.extend(in_groups(file));
            assert!(used.contains(&4));
            // What it says is used, if it can be true.
            let counter = Db::open(file).unwrap().int("SELECT max(CAST(id AS INTEGER)) FROM next_id", &[]).ok().flatten();
            let items = rows(file, "SELECT id FROM item").len();
            let (s, c) = Store::open(file, || {}).unwrap_or_else(|e| panic!("{damage}: {e}"));
            let from = c.next_id;
            assert!(from > 0 && from <= top, "{damage}: {from}");
            assert!(used.range(from..from + TAKEN).next().is_none(), "{damage}: {from} and {used:?}");
            assert!(counter.is_none_or(|c| c > LIMIT || from >= c), "{damage}: {from} after {counter:?}");
            assert_eq!(rows(file, "SELECT typeof(id)||id FROM next_id"), [format!("integer{}", from + TAKEN)], "{damage}");
            let new = Library::new(c).item_id();
            // One is given out and never saved, so that only a repaired counter knows of it.
            let saved = round != 1;
            s.save(if saved { vec![put(page, &ink(new, &mut Rng(9), 1.0))] } else { vec![] });
            s.close().unwrap();
            assert_eq!(rows(file, "SELECT id FROM item").len(), items + saved as usize, "{damage}: replaced something");
            assert!(file == &backup || given.insert(new), "{damage}: {new} again");
        }
    }
    // Nothing at all to go by.
    let t = temp("counter-empty");
    open(&t).0.close().unwrap();
    Db::open(&t).unwrap().exec("UPDATE next_id SET id=-5").unwrap();
    assert_eq!(open(&t).1.item_id(), 1);
}

/// All that is named in the groups of all pages.
fn in_groups(file: &Path) -> Vec<Id> {
    rows(file, "SELECT style FROM node").iter().flat_map(|s| s.split(';')).filter_map(|p| p.strip_prefix("keep=")).flat_map(|v| v.split([',', '+'])).filter_map(|id| id.parse().ok()).collect()
}

#[test]
fn library_action_keeps_the_v4_schema_original_ids_and_opaque_bytes() {
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::library::{LibraryAction as A, LibraryQuery as Q, Placement as P};
    let t = temp("library-action-v4");
    let (store, _) = Store::open(&t, || {}).unwrap();
    store.close().unwrap();
    let db = Db::open_existing(&t).unwrap();
    db.exec("INSERT INTO node VALUES
       (10,NULL,1,'Book',2.0,0,'AABBCC',101,111,NULL,'case=unchanged'),
       (11,10,2,'Section',4.0,0,'AB12EF',102,112,NULL,''),
       (12,11,3,'Original',4.0,0,'AbcDEF',103,113,NULL,CAST(X'20637265617465203D2031200A6E657765723D00FF' AS TEXT)),
       (13,11,3,'Next',8.0,0,'111122',104,114,NULL,''),
       (14,11,991,'Opaque kind',12.0,0,'EFABCD',105,115,NULL,'unknown-kind-data'),
       (15,14,3,'Invalid ancestry',0.0,0,'AABBCC',106,116,NULL,'opaque-child');
       INSERT INTO setting VALUES('unrelated',CAST(X'00FF756E6B6E6F776E' AS TEXT));
       INSERT INTO asset VALUES(720,'image/unknown',X'00F0EEDD');
       INSERT INTO item VALUES(721,12,99,2,-0.5,0.125,2.25,3000.75,1,720,605,X'76A99100F00F');").unwrap();
    let original_ink = ink(722, &mut Rng(8), 13.0);
    db.run("INSERT INTO item VALUES(722,12,1,1,0,0,150,150,0,NULL,606,?)", &[encode_ink(original_ink.stroke().unwrap()).as_slice().into()]).unwrap();
    let schema = || {
        let mut s = db.prepare("SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY type,name").unwrap();
        let mut definitions = vec![];
        while s.next().unwrap() { definitions.push((s.text(0), s.text(1), s.text(2), s.text(3))); }
        (db.int("PRAGMA application_id", &[]).unwrap(), db.int("PRAGMA user_version", &[]).unwrap(), definitions)
    };
    let exact = || {
        let values = |sql: &str| {
            let mut s = db.prepare(sql).unwrap();
            let mut v = vec![];
            while s.next().unwrap() { v.push(s.text(0)); }
            v
        };
        let mut s = db.prepare("SELECT id,page,kind,z,x0,y0,x1,y1,tall,asset,modified,data,typeof(data) FROM item ORDER BY id").unwrap();
        let mut items = vec![];
        while s.next().unwrap() {
            let bounds = [s.real(4).to_bits(), s.real(5).to_bits(), s.real(6).to_bits(), s.real(7).to_bits()];
            items.push((s.int(0), s.int(1), s.int(2), s.int(3), bounds, s.int(8), s.opt_int(9), s.int(10),
                s.text(12), s.blob(11).to_vec()));
        }
        (items, [values("SELECT printf('%d,%s,%d,%d,%s',id,hex(color),created,level,hex(style)) FROM node ORDER BY id"),
                 values("SELECT printf('%d,%s,%s',id,hex(mime),hex(data)) FROM asset"),
                 values("SELECT hex(value) FROM setting WHERE key='unrelated'")])
    };
    let original_schema = schema();
    assert_eq!((original_schema.0, original_schema.1), (Some(0x4E49_4E4B), Some(3)));
    let original = exact();
    let mut editor = Editor::open(&t, 0).unwrap();
    assert!(!editor.opened().created && !editor.opened().starter_created && editor.opened().old_copy.is_none());
    assert_eq!(editor.page_id(), Some(12));
    assert_eq!(editor.ink().iter().map(|x| x.id).collect::<Vec<_>>(), [722]);
    assert_eq!(editor.undisplayable_items(), [721]);
    assert_eq!(editor.undisplayable_nodes(), [14, 15]);
    assert_eq!(editor.library_snapshot(Q::Children { parent: Some(11), offset: 0, limit: 3 }).unwrap().rows.iter().map(|x| x.id).collect::<Vec<_>>(), [12, 13]);
    editor.apply_library_action(A::Rename { id: 12, name: "Renamed safely".into() }, 1).unwrap();
    editor.apply_library_action(A::Move { id: 12, parent: Some(11), placement: P::End }, 2).unwrap();
    assert_eq!(editor.apply_library_action(A::SoftDelete { id: 12 }, 3).unwrap().page, Some(13));
    editor.apply_library_action(A::Restore { id: 12 }, 4).unwrap();
    assert_eq!(exact(), original);
    assert_eq!(schema(), original_schema);
    assert!(matches!(editor.close(5), CloseOutcome::Closed(r) if r.clean()));
    let mut reopened = Editor::open(&t, 6).unwrap();
    assert_eq!(reopened.page_id(), Some(13));
    reopened.select_page(12, 7).unwrap();
    assert_eq!(reopened.ink()[0].id, 722);
    assert_eq!(reopened.undisplayable_items(), [721]);
    assert_eq!(exact(), original);
    assert_eq!(schema(), original_schema);
    assert!(matches!(reopened.close(8), CloseOutcome::Closed(r) if r.clean()));
}

#[test]
fn desktop_launch_keeps_daily_copies_inside_verified_library_custody() {
    // The Windows shell is not executed by the offline suite. Pin the calls in the actual
    // launch path as well as running the production worker against SQLite in the desktop suite.
    let source = include_str!("../desktop-demo/src/launcher.rs");
    let mut launch = source.split_once("fn run_checked(").unwrap().1.split_once("fn collect_quit(").unwrap().0;
    for required in [
        "local_library::validate(request)", "demo_bridge::launch_pinned(",
        "RecoveryNotice::start(mode, &opened, show_dialog, console_notice)", "BridgePort::opened(bridge)",
        "let daily = daily::Daily::start(library.path(), Arc::clone(&library));", "demo_desktop::run(",
        "let collected = supervisor.join().ok();", "if recovery.clean()",
        "daily.finish_after_save(|| notice(", "recovery_notice.finish_after_save(show_dialog)", "return ExitCode::SUCCESS;", "drop(daily);", "retain(",
    ] {
        launch = launch.split_once(required).unwrap_or_else(|| panic!("missing or misplaced: {required}")).1;
    }
}

#[cfg(target_os = "linux")]
#[test]
fn pinned_daily_reads_committed_wal_even_with_a_writer_and_never_edits_the_library() {
    use nightink::backup::{daily_backup_pinned, DAILY_INTERVAL};
    let t = temp("pinned-daily");
    std::fs::create_dir(t.dir.join("backups")).unwrap();
    let (store, mut library) = open(&t);
    let (page, initial) = library.starter();
    let items = [ink(11, &mut Rng(712), 1.0), ink(12, &mut Rng(92), 2.0)];
    store.save(ops_of(&initial));
    store.save(items.iter().map(|i| put(page, i)).collect());
    assert!(store.flush());
    let writer = Db::open(&t).unwrap();
    writer.exec("BEGIN IMMEDIATE; DELETE FROM item").unwrap();
    let first = daily_backup_pinned(&t, nightink::backup::HEADLESS).unwrap();
    writer.exec("ROLLBACK").unwrap();
    assert_eq!(writer.int("SELECT count(*) FROM sqlite_master WHERE name='file_name'", &[]).unwrap(), Some(0));
    let dir = t.dir.join("backups");
    let only = || {
        std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "db")).collect::<Vec<_>>()
    };
    assert_eq!(only().len(), 1);
    assert_eq!(daily_backup_pinned(&t, nightink::backup::HEADLESS).unwrap(), first);
    assert_eq!(only().len(), 1);
    drop(writer);
    store.close().unwrap();
    let before = std::fs::read(&t).unwrap();
    // A wall-clock rollback leaves the old file in the future. It cannot suppress the check.
    let old = only().pop().unwrap();
    std::fs::File::options().write(true).open(&old).unwrap().set_modified(SystemTime::now() + DAILY_INTERVAL).unwrap();
    daily_backup_pinned(&t, nightink::backup::HEADLESS).unwrap();
    assert_eq!(only().len(), 2);
    for path in only() { make_old(&path); }
    daily_backup_pinned(&t, nightink::backup::HEADLESS).unwrap();
    assert_eq!(only().len(), 3);
    assert!(std::fs::read(&t).unwrap() == before);
    for path in only() {
        let copy = t.dir.join("restored.db");
        std::fs::copy(path, &copy).unwrap();
        assert_eq!(read_all(&copy), items);
        std::fs::remove_file(copy).unwrap();
    }
    assert_eq!(read_all(&t), items);
}

#[cfg(target_os = "linux")]
#[test]
fn child_private_snapshot() {
    use nightink::backup::{daily_backup_pinned, DesktopBackup, HEADLESS};
    let Some(dir) = given_folder("child_private_snapshot") else { return };
    // Real kernel rename, with a deterministic parent kill immediately before or after it.
    let platform = DesktopBackup {
        publish_new: |from, to| {
            if std::env::var("NIGHTINK_PRIVATE_CUT").unwrap() == "after" {
                (HEADLESS.publish_new)(from, to)?;
            }
            println!("\ncut");
            std::thread::park_timeout(Duration::from_secs(15));
            panic!("expected the fixture parent to kill this process");
        },
        ..HEADLESS
    };
    println!("\nstarted");
    daily_backup_pinned(&dir.join("notes.db"), platform).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn private_process_kills_never_expose_partial_or_linked_final_names() {
    use nightink::backup::{daily_backup_pinned, HEADLESS};
    use std::os::unix::fs::MetadataExt;
    for cut in ["writing", "before", "after"] {
        let t = temp("private-kill");
        let dir = t.dir.join("backups");
        std::fs::create_dir(&dir).unwrap();
        let first = write_one(&t, 1);
        let payload = vec![63; 16 << 20];
        let (store, library) = open(&t);
        let image = Item::image(700, 700, 700, Rect { x0: 0.0, y0: 0.0, x1: 1.0, y1: 1.0 });
        store.save(vec![Op::PutAsset { id: 700, mime: String::new(), data: Arc::new(payload.clone()) },
                        put(library.page_in(1).unwrap(), &image)]);
        store.close().unwrap();
        let mut run = Running(child("child_private_snapshot", &t).env("NIGHTINK_PRIVATE_CUT", cut)
            .stdout(std::process::Stdio::piped()).spawn().unwrap());
        let mut lines = BufReader::new(run.0.stdout.take().unwrap()).lines();
        assert!(lines.any(|l| l.unwrap() == "started"));
        if cut == "writing" {
            let start = Instant::now();
            loop {
                let mut entries = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap());
                if entries.any(|e| e.path().extension().is_some_and(|x| x == "part")
                    && (1..payload.len() as u64).contains(&e.metadata().unwrap().len())) { break; }
                assert!(start.elapsed() < Duration::from_secs(8), "missed in-progress SQLite output");
                std::thread::yield_now();
            }
        } else {
            assert!(lines.any(|l| l.unwrap() == "cut"));
        }
        drop(run);
        let names = backups_in(&t.dir);
        let finals = names.iter().filter(|n| Path::new(n).extension().is_some_and(|x| x == "db")).count();
        assert_eq!(finals, usize::from(cut == "after"), "{cut}: {names:?}");
        for name in &names { assert_eq!(dir.join(name).symlink_metadata().unwrap().nlink(), 1); }
        assert_eq!(read_all(&t), [first.clone(), image.clone()]);
        daily_backup_pinned(&t, HEADLESS).unwrap();
        let after = backups_in(&t.dir);
        let daily: Vec<_> = after.iter().filter(|n| n.as_encoded_bytes().starts_with(b"notes-")).collect();
        assert_eq!(daily.len(), 1);
        if cut == "after" { assert_eq!(names, after); }
        if cut == "before" {
            let rescued: Vec<_> = after.iter().filter(|n| n.as_encoded_bytes().starts_with(b"recovered-")).collect();
            assert_eq!(rescued.len(), 1, "the interrupted snapshot is not the new daily copy");
            let path = t.dir.join("rescued.db");
            std::fs::copy(dir.join(rescued[0]), &path).unwrap();
            assert_eq!(read_all(&path), [first.clone(), image.clone()]);
            let (store, _) = open(&path);
            assert!(store.read_asset(700).unwrap() == payload);
        }
        for part in after.iter().map(|n| dir.join(n)).filter(|p| p.extension().is_some_and(|x| x == "part")) {
            assert!(plus(&part, "-journal").exists(), "standalone private stage was not examined");
        }
        let restored = t.dir.join("restore.db");
        std::fs::copy(dir.join(daily[0]), &restored).unwrap();
        assert_eq!(read_all(&restored), [first, image]);
        let (copy, _) = open(&restored);
        assert!(copy.read_asset(700).unwrap() == payload);
    }
}
