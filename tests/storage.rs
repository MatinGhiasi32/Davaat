//! Saving, crash recovery and undo, against real files on disk.

use nightink::ink::{Sample, Stroke};
use nightink::library::Library;
use nightink::model::*;
use nightink::sqlite::Db;
use nightink::store::*;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nightink-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.join("notes.db")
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
    let Ok(path) = std::env::var("NIGHTINK_CHILD") else { return };
    let (s, mut l) = open(Path::new(&path));
    let (page, e) = l.starter();
    s.save(ops_of(&e));
    let mut r = Rng(std::process::id() as u64 + 1);
    for id in 1.. {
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
                let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "child_writer", "--nocapture"])
                    .env("NIGHTINK_CHILD", &path)
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                let out = child.stdout.take().unwrap();
                let reader = std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).collect::<Vec<_>>());
                std::thread::sleep(Duration::from_millis(700 + 137 * k));
                child.kill().unwrap();
                child.wait().unwrap();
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
    let saved: Vec<i64> = runs.into_iter().map(|t| t.join().unwrap()).collect();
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
