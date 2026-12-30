//! A crash image is the DB and its WAL, not a clean close or a rollback.
use super::*;
use crate::editor::{CloseOutcome, Editor};
use crate::ink::{Sample, Stroke};
use crate::page_edit::{PageEdit, Room};
use std::fs;

#[test]
fn room_wal_mid_move_and_after_commit_reopen_all_old_or_all_new() {
    let dir = std::env::temp_dir().join(format!("room-wal-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("source.db");
    let e = Editor::open(&path, 0).unwrap();
    let id = e.page_id().unwrap();
    assert!(matches!(e.close(1), CloseOutcome::Closed(r) if r.clean()));
    let db = Db::open_existing(&path).unwrap();
    db.exec("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; PRAGMA cache_size=5; BEGIN IMMEDIATE").unwrap();
    for i in 1..=96 {
        let s = Stroke { color: [2,3,4], highlighter: false, width_pt: 1.,
            samples: (0..256).map(|j| Sample { x: j as f32, y: i as f32 * 20., p: 0.5 }).collect() };
        put_item(&db, id, &Item::ink(i, i, s)).unwrap();
    }
    db.exec("COMMIT; PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    let before = read_full_page(&db, id).unwrap();
    let mut index = crate::page::Page::new(id);
    index.load(before.clone());
    index.loaded = true;
    let (edit, _, _) = PageEdit::Room(Room::pull(Look::default(), 0., 33., 1.)).plan_items(&index, &[], || unreachable!()).unwrap();
    let ops = ops_of(&edit);
    assert_eq!(ops.len(), before.len());
    let snapshot = |name: &str| {
        let copy = dir.join(name);
        fs::copy(&path, &copy).unwrap();
        assert!(fs::copy(dir.join("source.db-wal"), dir.join(format!("{name}-wal"))).unwrap() > 32);
        let e = Editor::open(&copy, 2).unwrap();
        let mut rows: Vec<_> = e.loaded_current_page().unwrap().items.values().map(|i| (**i).clone()).collect();
        rows.sort_by_key(|i| i.z);
        assert!(matches!(e.close(3), CloseOutcome::Closed(r) if r.clean()));
        rows
    };
    // Same write loop as save_atomic_ink. Force dirty pages out to the WAL
    // before copying: an incomplete prefix really is on disk at this point.
    db.exec("BEGIN IMMEDIATE").unwrap();
    for op in &ops[..ops.len() / 2] { save_one(&db, op).unwrap(); }
    assert_ne!(before, read_full_page(&db, id).unwrap());
    assert_eq!(snapshot("middle.db"), before);
    db.exec("ROLLBACK").unwrap();
    assert!(save_atomic_ink(&db, &ops, &[]).unwrap());
    let after = snapshot("done.db");
    assert_eq!(after, before.iter().map(|i| i.transformed(Xform::shift(0., Look::default().spacing))).collect::<Vec<_>>());
    drop(db);
    fs::remove_dir_all(dir).unwrap();
}
