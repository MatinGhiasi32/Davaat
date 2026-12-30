//! CPU-only public session contract against synthetic SQLite libraries.

use nightink::editor::{BackupOutcome, CloseOutcome, ContactPhase, ContactToken, EditError, Editor, Recovery, BACKUP_MS, MAX_STROKE_SAMPLES, RETRY_MS, VOLATILE_INK_NOTICE};
use nightink::ink::{Sample, Stroke};
use nightink::model::{Id, Item, Lines};
use nightink::sqlite::Db;
use nightink::store::{Op, Store};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        loop {
            let p = std::env::temp_dir().join(format!("nightink-editor-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            match std::fs::create_dir(&p) {
                Ok(()) => return Self(p),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("synthetic editor directory: {e}"),
            }
        }
    }
    fn path(&self) -> PathBuf { self.0.join("notes.db") }
}
impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

fn point(x: f32, y: f32) -> Sample { Sample { x, y, p: 0.451_23 } }
fn payload(x: f32) -> Stroke {
    Stroke { samples: vec![point(x, 100.1), point(x + 4.77, 102.39)], color: [250, 210, 178], width_pt: 2.25, highlighter: false }
}
fn accepted(editor: &mut Editor, x: f32, now: i64) -> ContactToken {
    let token = editor.reserve_contact(7, now).unwrap();
    let status = editor.accept_stroke(token, payload(x), now).unwrap();
    assert_eq!(status.token, token);
    assert!(matches!(status.phase, ContactPhase::Held | ContactPhase::Pending));
    token
}
fn stroke(editor: &mut Editor, x: f32, now: i64) -> Id {
    let token = accepted(editor, x, now);
    assert_eq!(editor.flush(now).contact.unwrap().phase, ContactPhase::Durable);
    token.id()
}
fn close(editor: Editor, now: i64) -> Recovery {
    match editor.close(now) {
        CloseOutcome::Closed(r) => r,
        CloseOutcome::StillOpen { why, .. } => panic!("close did not finish: {why}"),
    }
}
fn val(path: &Path, sql: &str) -> i64 { Db::open_existing(path).unwrap().int(sql, &[]).unwrap().unwrap() }
fn text(path: &Path, sql: &str) -> String {
    let db = Db::open_existing(path).unwrap();
    let mut s = db.prepare(sql).unwrap();
    assert!(s.next().unwrap());
    s.text(0)
}
fn exec(path: &Path, sql: &str) { Db::open_existing(path).unwrap().exec(sql).unwrap(); }

#[test]
fn lasso_edits_are_atomic_undoable_and_leave_other_ink_byte_identical() {
    use nightink::demo_view::Selection;
    use nightink::page::Page;
    use nightink::page_edit::PageEdit;

    let temp = Temp::new();
    let path = temp.path();
    let mut e = Editor::open(&path, 1).unwrap();
    let a = stroke(&mut e, 10., 2);
    let b = stroke(&mut e, 20., 3);
    let outside = stroke(&mut e, 300., 4);
    let other = || text(&path, &format!("SELECT hex(data) FROM item WHERE id={outside}"));
    let original = other();
    let snapshot = |e: &Editor| e.ink().iter().map(|i| (i.id, i.z, i.stroke.clone())).collect::<Vec<_>>();
    let mut page = Page::new(e.page_id().unwrap());
    page.load(snapshot(&e).into_iter().map(|(id, z, s)| Item::ink(id, z, s)).collect());
    let selected = Selection::lasso(&page, &[(0., 80.), (40., 80.), (40., 120.), (0., 120.)]).unwrap();
    assert_eq!(selected.ids, [a, b]);
    let ids = selected.ids.clone();
    let color = PageEdit::Recolor { ids: ids.clone(), color: [5, 7, 9] };
    let before = snapshot(&e);
    exec(&path, &format!("CREATE TRIGGER stop_b BEFORE INSERT ON item WHEN NEW.id={b} BEGIN SELECT RAISE(ABORT,'full'); END;"));
    assert_eq!(e.page_edit(color.clone(), 5, |_| true), Err(EditError::SaveBlocked));
    assert_eq!(snapshot(&e), before);
    exec(&path, "DROP TRIGGER stop_b");
    assert!(close(e, 6).clean());
    let mut e = Editor::open(&path, 7).unwrap();
    assert_eq!(snapshot(&e), before);
    let by = selected.drag(&[(14., 100.), (18., 104.)], 1.).unwrap();
    let r = selected.outline(1.);
    let resize = selected.drag(&[(r.x1, r.y1), (r.x1 + 10., r.y1 + 5.)], 1.).unwrap();
    for (n, edit) in [color, PageEdit::Transform { ids: ids.clone(), by },
        PageEdit::Transform { ids: ids.clone(), by: resize },
        PageEdit::Paste { dx: 12., dy: 12. }, PageEdit::Delete { ids: ids.clone() }].into_iter().enumerate()
    {
        let now = 10 + n as i64 * 10;
        if matches!(edit, PageEdit::Paste { .. }) {
            e.page_edit(PageEdit::Remember { ids: ids.clone() }, now, |_| unreachable!()).unwrap();
        }
        let old = snapshot(&e);
        assert!(e.page_edit(edit, now, |_| true).unwrap().0);
        let new = snapshot(&e);
        assert_ne!(old, new);
        assert!(e.undo(now + 1).unwrap());
        assert_eq!(e.flush(now + 2).waiting_ops, 0);
        assert_eq!(snapshot(&e), old);
        assert!(e.redo(now + 3).unwrap());
        assert_eq!(e.flush(now + 4).waiting_ops, 0);
        assert_eq!(snapshot(&e), new);
        assert_eq!(other(), original);
    }
    let next = stroke(&mut e, 50., 60);
    let final_ink = snapshot(&e);
    assert_eq!(final_ink.last().unwrap().0, next);
    assert!(close(e, 61).clean());
    let e = Editor::open(&path, 62).unwrap();
    assert_eq!(snapshot(&e), final_ink);
    assert_eq!(other(), original);
    assert!(close(e, 63).clean());
}

#[test]
fn moving_a_sharp_corner_preserves_every_stored_sample_and_pressure() {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 1).unwrap();
    let token = e.reserve_contact(1, 2).unwrap();
    let mut stroke = payload(0.);
    stroke.samples = vec![
        Sample { x: 8., y: 30., p: 0.2 }, Sample { x: 16., y: 4., p: 0.9 },
        Sample { x: 24., y: 30., p: 0.1 }, Sample { x: 28., y: 12., p: 0.65 },
    ];
    e.accept_stroke(token, stroke, 2).unwrap();
    assert_eq!(e.flush(3).contact.unwrap().phase, ContactPhase::Durable);
    let original = e.ink()[0].stroke.clone();
    let mut moved = original.clone();
    for p in &mut moved.samples { p.x += 12.; p.y -= 3.; }
    let by = nightink::model::Xform::shift(12., -3.);
    let edit = nightink::page_edit::PageEdit::Transform { ids: vec![token.id()], by };
    assert!(e.page_edit(edit, 4, |_| true).unwrap().0);
    assert_eq!(e.ink()[0].stroke, &moved);
    assert!(e.undo(5).unwrap());
    assert_eq!(e.flush(6).waiting_ops, 0);
    assert_eq!(e.ink()[0].stroke, &original);
    assert!(close(e, 7).clean());
}

#[test]
fn thousand_stroke_move_is_one_transaction_and_one_undo_step() {
    use nightink::model::Xform;
    use nightink::page_edit::PageEdit;
    use std::time::Instant;
    let t = Temp::new();
    let path = t.path();
    let mut e = Editor::open(&path, 1).unwrap();
    let ids = (0..1000).map(|i| stroke(&mut e, i as f32, i + 2)).collect();
    let snapshot = |e: &Editor| e.ink().iter().map(|i| (i.id, i.z, i.stroke.clone())).collect::<Vec<_>>();
    let old = snapshot(&e);
    let edit = PageEdit::Transform { ids, by: Xform::shift(4., 8.) };
    let start = Instant::now();
    assert!(e.page_edit(edit, 1002, |_| true).unwrap().0);
    let moved = start.elapsed();
    let new = snapshot(&e);
    assert_eq!(new.len(), 1000);
    for (before, after) in old.iter().zip(&new) {
        assert_eq!(after.2.samples[0].x, before.2.samples[0].x + 4.);
        assert_eq!(after.2.samples[0].y, before.2.samples[0].y + 8.);
    }
    let t1 = Instant::now();
    assert!(e.undo(1003).unwrap());
    let undone = t1.elapsed();
    assert_eq!(snapshot(&e), old);
    let t2 = Instant::now();
    assert!(e.redo(1004).unwrap());
    let redone = t2.elapsed();
    assert_eq!(snapshot(&e), new);
    assert!(close(e, 1005).clean());
    let t3 = Instant::now();
    let e = Editor::open(&path, 1006).unwrap();
    assert_eq!(snapshot(&e), new);
    eprintln!("1000 strokes: move {moved:?}, undo {undone:?}, redo {redone:?}, reopen+verify {:?}", t3.elapsed());
    assert!(close(e, 1007).clean());
}

#[test]
fn writing_paper_and_history_round_trip_with_durable_ids() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 100).unwrap();
    assert!(editor.opened().created && editor.opened().starter_created);
    assert_eq!(editor.nodes().count(), 3);
    assert!(editor.paper().is_some());
    let page = editor.page_id().unwrap();
    let a = stroke(&mut editor, 50.03, 101);
    let b = stroke(&mut editor, 10.77, 102);
    let want: Vec<_> = editor.ink().iter().map(|i| (i.id, i.z, i.stroke.clone())).collect();
    assert_eq!(want.iter().map(|r| r.0).collect::<Vec<_>>(), [a, b]);
    assert_eq!(editor.flush(103).waiting_ops, 0);
    assert!(editor.undo(104).unwrap());
    assert_eq!(editor.flush(105).waiting_ops, 0);
    assert_eq!(val(&path, "SELECT count(*) FROM item"), 1);
    assert!(editor.redo(106).unwrap());
    let prior = editor.paper().unwrap().encode().to_owned();
    assert!(editor.set_lines(Lines::Grid, 107).unwrap());
    assert!(editor.undo(108).unwrap());
    assert_eq!(editor.paper().unwrap().encode(), prior);
    assert!(editor.redo(109).unwrap());
    assert!(Editor::open(&path, 110).err().unwrap().message.contains("already open"));
    assert!(close(editor, 110).clean());
    let mut reopened = Editor::open(&path, 111).unwrap();
    assert!(!reopened.opened().created && !reopened.opened().recovered_stroke);
    assert_eq!(reopened.page_id(), Some(page));
    assert!(!reopened.can_undo() && !reopened.can_redo());
    assert!(reopened.paper().unwrap().encode().contains("lines=grid"));
    assert_eq!(reopened.ink().iter().map(|i| (i.id, i.z, i.stroke.clone())).collect::<Vec<_>>(), want);
    assert!(stroke(&mut reopened, 21.0, 112) > b);
    assert!(close(reopened, 113).clean());
}

#[test]
fn overlay_absence_is_not_idle_and_discard_never_persists_a_prefix() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    editor.flush(0);
    assert!(VOLATILE_INK_NOTICE.contains("hard exit"));
    let late_tool = editor.reserve_contact(27, 0).unwrap();
    assert_eq!(editor.tick(10_000).contact.unwrap().phase, ContactPhase::Preview);
    assert!(editor.ink().is_empty() && editor.pending_ink().is_none());
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 0);
    let mut editor = match editor.close(10_001) {
        CloseOutcome::StillOpen { editor, .. } => editor,
        _ => panic!("an absent overlay is not an implicit cancellation"),
    };
    assert_eq!(editor.reserve_contact(28, 10_002), Err(EditError::ContactUnresolved));
    // These are disposition inputs to the editor, not simulations of the viewport/device.
    assert_eq!(editor.discard_contact(late_tool).unwrap().phase, ContactPhase::Discarded);
    assert_eq!(editor.discard_contact(late_tool).unwrap().phase, ContactPhase::Discarded);
    let blocked_lift = editor.reserve_contact(27, 10_003).unwrap();
    assert_ne!(late_tool, blocked_lift, "reuse of a caller contact number is a new reservation");
    assert_eq!(editor.discard_contact(late_tool), Err(EditError::StaleContact));
    let mut invalid = payload(25.0);
    invalid.samples[1].p = 1.1;
    let refused = editor.accept_stroke(blocked_lift, invalid.clone(), 10_004).unwrap_err();
    assert_eq!(refused.error, EditError::InvalidInk);
    assert_eq!(refused.stroke, invalid);
    assert_eq!(editor.tick(20_000).contact.unwrap().phase, ContactPhase::BlockedPreview);
    assert_eq!(editor.accept_stroke(blocked_lift, payload(25.0), 20_000).unwrap_err().error, EditError::AlreadyFinalized);
    assert_eq!(editor.discard_contact(blocked_lift).unwrap().phase, ContactPhase::Discarded);
    assert!(close(*editor, 20_001).clean());
    let mut reopened = Editor::open(&path, 20_002).unwrap();
    assert!(!reopened.opened().recovered_stroke);
    assert_eq!(reopened.discard_contact(blocked_lift), Err(EditError::StaleContact));
    assert_eq!(reopened.accept_stroke(blocked_lift, payload(25.0), 20_002).unwrap_err().error, EditError::StaleContact);
    assert!(reopened.ink().is_empty());
    // Model an abrupt discard by dropping a reserved preview without disposition: nothing was sent.
    let abandoned = reopened.reserve_contact(27, 20_003).unwrap();
    reopened.tick(22_000);
    drop(reopened);
    let mut next = Editor::open(&path, 22_001).unwrap();
    assert!(!next.opened().recovered_stroke && next.ink().is_empty());
    assert_eq!(next.discard_contact(abandoned), Err(EditError::StaleContact));
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 0);
    assert_eq!(val(&path, "SELECT count(*) FROM item"), 0);
    assert!(close(next, 22_002).clean());
}

#[test]
fn a_preexisting_durable_draft_is_recovered_without_a_demo_draft_write() {
    let t = Temp::new();
    let path = t.path();
    let editor = Editor::open(&path, 0).unwrap();
    let page = editor.page_id().unwrap();
    assert!(close(editor, 0).clean());
    // Lay down a draft as an earlier client could, using Store directly only in this fixture.
    let (store, c) = Store::open(&path, || {}).unwrap();
    let id = c.next_id;
    store.save(vec![Op::Draft { page, item: Arc::new(Item::ink(id, 1, payload(40.0))) }]);
    assert!(store.close().is_ok());
    assert_eq!(val(&path, "SELECT id FROM draft"), id);
    let mut restored = Editor::open(&path, 10).unwrap();
    assert!(restored.opened().recovered_stroke);
    assert_eq!(restored.ink().iter().map(|i| i.id).collect::<Vec<_>>(), [id]);
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 0);
    let later = restored.reserve_contact(9, 20).unwrap();
    restored.tick(3_000);
    assert_eq!(restored.discard_contact(later).unwrap().phase, ContactPhase::Discarded);
    assert!(close(restored, 3_001).clean());
    assert_eq!(val(&path, "SELECT id FROM item"), id);
}

#[test]
fn bad_numerics_and_full_input_never_publish_the_valid_prefix() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    editor.flush(0);
    let token = editor.reserve_contact(2, 0).unwrap();
    let mut bad = payload(2.0);
    bad.samples.push(point(9.0, 105.0));
    bad.samples[1].x = f32::NAN;
    let ret = editor.accept_stroke(token, bad, 0).unwrap_err();
    assert_eq!(ret.error, EditError::InvalidInk);
    assert_eq!(ret.stroke.samples.len(), 3);
    assert!(ret.stroke.samples[1].x.is_nan());
    let mut prefix = ret.stroke;
    prefix.samples.truncate(1);
    assert_eq!(editor.accept_stroke(token, prefix, 1).unwrap_err().error, EditError::AlreadyFinalized);
    assert_eq!(editor.tick(2_000).contact.unwrap().phase, ContactPhase::BlockedPreview);
    assert_eq!(editor.discard_contact(token).unwrap().phase, ContactPhase::Discarded);
    let token = editor.reserve_contact(2, 2_001).unwrap();
    let mut too_big = payload(2.0);
    too_big.samples.resize(MAX_STROKE_SAMPLES + 1, point(2.0, 3.0));
    let ret = editor.accept_stroke(token, too_big, 2_001).unwrap_err();
    assert_eq!(ret.error, EditError::StrokeFull);
    assert_eq!(ret.stroke.samples.len(), MAX_STROKE_SAMPLES + 1);
    assert_eq!(editor.discard_contact(token).unwrap().phase, ContactPhase::Discarded);
    assert_eq!(val(&path, "SELECT count(*) FROM item"), 0);
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 0);
    assert!(close(editor, 2_002).clean());
}

#[test]
fn failed_finalization_is_retained_and_retries_once_on_the_original_store() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 100).unwrap();
    let first = stroke(&mut editor, 40.0, 100);
    exec(&path, "CREATE TRIGGER stop_writes BEFORE INSERT ON item BEGIN SELECT RAISE(ABORT,'still blocked'); END;");
    let token = accepted(&mut editor, 42.0, 101);
    let bad = editor.flush(101);
    assert_eq!(bad.contact.unwrap().phase, ContactPhase::Pending);
    assert_eq!(bad.waiting_ops, 1);
    assert!(bad.waiting_bytes > 0);
    assert!(bad.blocked.unwrap().contains("still blocked"));
    assert_eq!(editor.pending_ink().unwrap().id, token.id());
    assert_eq!(editor.ink().iter().map(|i| i.id).collect::<Vec<_>>(), [first]);
    assert_eq!(editor.undo(102), Err(EditError::ContactUnresolved));
    assert_eq!(editor.discard_contact(token), Err(EditError::AlreadyFinalized));
    assert_eq!(editor.reserve_contact(12, 102), Err(EditError::ContactUnresolved));
    assert_eq!(editor.accept_stroke(token, payload(42.0), 102).unwrap_err().error, EditError::AlreadyFinalized);
    assert_eq!(editor.tick(101 + RETRY_MS - 1).waiting_ops, 1);
    assert_eq!(val(&path, "SELECT count(*) FROM item"), 1);
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 0);
    exec(&path, "DROP TRIGGER stop_writes");
    let good = editor.tick(101 + RETRY_MS);
    assert_eq!(good.waiting_ops, 0);
    assert!(good.blocked.is_none() && good.read_error.is_none());
    assert_eq!(good.contact.unwrap().phase, ContactPhase::Durable);
    assert!(editor.pending_ink().is_none());
    assert_eq!(editor.ink().iter().map(|i| i.id).collect::<Vec<_>>(), [first, token.id()]);
    assert!(good.history_reset && !editor.can_undo());
    assert!(!editor.undo(603).unwrap());
    assert!(stroke(&mut editor, 50.0, 604) > token.id(), "reload retains the Store's reserved allocator");
    assert!(editor.undo(605).unwrap());
    assert!(editor.redo(606).unwrap());
    assert!(close(editor, 607).clean());
    let reopened = Editor::open(&path, 608).unwrap();
    assert_eq!(reopened.ink().len(), 3);
    assert_eq!(reopened.ink().iter().filter(|i| i.id == token.id()).count(), 1);
    assert!(close(reopened, 609).clean());
}

#[test]
fn recovery_observes_changed_disk_and_never_acknowledges_the_wrong_canonical_lift() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 100).unwrap();
    editor.flush(100);
    exec(&path, "CREATE TRIGGER stop_writes BEFORE INSERT ON item BEGIN SELECT RAISE(ABORT,'still blocked'); END;");
    let token = accepted(&mut editor, 42.0, 101);
    assert_eq!(editor.flush(101).waiting_ops, 1);
    exec(&path, "DROP TRIGGER stop_writes; CREATE TRIGGER change_z AFTER INSERT ON item \
        BEGIN UPDATE item SET z=z+7 WHERE id=NEW.id; END;");
    let status = editor.tick(101 + RETRY_MS);
    assert_eq!(status.contact.unwrap().phase, ContactPhase::Uncertain);
    assert_eq!(editor.ink()[0].z, token.z() + 7);
    assert_eq!(editor.pending_ink().unwrap().z, token.z());
    assert_eq!(editor.reserve_contact(10, 605), Err(EditError::ContactUnresolved));
    let report = close(editor, 606);
    assert!(matches!(report.uncertain.as_slice(), [Op::PutItem { item, .. }] if item.id == token.id() && item.z == token.z()));
}

const STOP_LIFT: &str = "CREATE TRIGGER stop_lift BEFORE INSERT ON item \
    BEGIN SELECT RAISE(ABORT,'waiting for the lift fixture'); END;";
const CHANGE_Z: &str = "UPDATE item SET z=z+7 WHERE id=NEW.id;";
const REMOVE_ROW: &str = "DELETE FROM item WHERE id=NEW.id;";
const BREAK_BODY: &str = "UPDATE item SET data=x'ff00' WHERE id=NEW.id;";
const MOVE_ROW: &str = "UPDATE item SET page=page+500 WHERE id=NEW.id;";

fn install_lift_fault(path: &Path, fault: &str) {
    exec(path, &format!("CREATE TRIGGER alter_lift AFTER INSERT ON item BEGIN {fault} END;"));
}

fn assert_exact_uncertain(report: &Recovery, token: ContactToken, whole: Stroke) {
    assert!(!report.clean() && report.why.is_some(), "{report:?}");
    let contact = report.contact.unwrap();
    assert_eq!((contact.token, contact.phase), (token, ContactPhase::Uncertain));
    assert!(report.waiting.is_empty() && report.refused.is_empty() && report.held.is_none());
    let [Op::PutItem { page, item }] = report.uncertain.as_slice() else { panic!("expected one whole lift: {report:?}"); };
    assert_eq!((*page, item.as_ref()), (token.page(), &Item::ink(token.id(), token.z(), whole)));
}

fn direct_close_after_block(fault: Option<&str>) {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    editor.flush(0);
    exec(&path, STOP_LIFT);
    let token = accepted(&mut editor, 40.1, 1);
    let whole = payload(40.1);
    let blocked = editor.flush(1);
    assert_eq!(blocked.waiting_ops, 1);
    assert_eq!(blocked.contact.unwrap().phase, ContactPhase::Pending);
    assert!(blocked.blocked.unwrap().contains("waiting for the lift fixture"));
    assert_eq!(editor.undo(2), Err(EditError::ContactUnresolved));
    assert!(!editor.can_undo() && editor.ink().is_empty());
    let canonical = Item::ink(token.id(), token.z(), whole.clone());
    assert_eq!(editor.pending_ink().unwrap().stroke, canonical.stroke().unwrap());
    // Change the fixture atomically so no background retry can slip through unchanged.
    let db = Db::open_existing(&path).unwrap();
    db.transaction(|db| {
        if let Some(sql) = fault {
            db.exec(&format!("CREATE TRIGGER alter_lift AFTER INSERT ON item BEGIN {sql} END;"))?;
        }
        db.exec("DROP TRIGGER stop_lift;")
    }).unwrap();
    drop(db);
    let report = close(editor, 3); // no tick or explicit recovery barrier after clearing the fixture
    match fault {
        None => {
            assert!(report.clean(), "{report:?}");
            assert_eq!(report.contact.unwrap().phase, ContactPhase::Durable);
        }
        Some(_) => assert_exact_uncertain(&report, token, whole),
    }
    let reopened = Editor::open(&path, 4).unwrap();
    assert!(!reopened.can_undo() && !reopened.can_redo());
    assert!(!reopened.opened().recovered_stroke);
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 0);
    if fault == Some(REMOVE_ROW) {
        assert!(reopened.ink().is_empty());
    } else {
        let ink = reopened.ink();
        assert_eq!(ink.len(), 1);
        assert_eq!((ink[0].id, ink[0].z, ink[0].stroke), (
            token.id(), token.z() + if fault == Some(CHANGE_Z) { 7 } else { 0 }, canonical.stroke().unwrap(),
        ));
    }
    assert!(close(reopened, 5).clean());
}

#[test]
fn direct_close_after_a_block_confirms_unchanged_ink() { direct_close_after_block(None); }

#[test]
fn direct_close_after_a_block_retains_lift_if_z_changed() { direct_close_after_block(Some(CHANGE_Z)); }

#[test]
fn direct_close_after_a_block_retains_lift_if_the_row_is_absent() { direct_close_after_block(Some(REMOVE_ROW)); }

fn first_save_with_fault(fault: &str) {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    editor.flush(0);
    install_lift_fault(&path, fault);
    let whole = payload(35.0);
    let token = accepted(&mut editor, 35.0, 1);
    let status = editor.flush(1);
    assert_eq!(status.waiting_ops, 0);
    assert!(status.blocked.is_none() && !status.repair_required);
    assert!(status.read_error.is_some());
    assert_eq!(status.contact.unwrap().phase, ContactPhase::Uncertain);
    assert!(editor.ink().is_empty() && !editor.can_undo());
    assert_eq!(editor.undo(2), Err(EditError::ContactUnresolved));
    assert_eq!(editor.reserve_contact(8, 2), Err(EditError::ContactUnresolved));
    assert_eq!(editor.pending_ink().unwrap().stroke, Item::ink(token.id(), token.z(), whole.clone()).stroke().unwrap());
    assert_exact_uncertain(&close(editor, 3), token, whole);

    let reopened = Editor::open(&path, 4).unwrap();
    assert!(!reopened.can_undo() && !reopened.opened().recovered_stroke);
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 0);
    match fault {
        CHANGE_Z => assert_eq!(reopened.ink()[0].z, token.z() + 7),
        REMOVE_ROW => assert!(reopened.ink().is_empty()),
        BREAK_BODY => assert_eq!(reopened.undisplayable_items(), [token.id()]),
        MOVE_ROW => {
            assert!(reopened.ink().is_empty());
            assert_eq!(val(&path, "SELECT page FROM item"), token.page() + 500);
        }
        _ => unreachable!(),
    }
    assert!(close(reopened, 5).clean());
}

#[test]
fn first_successful_put_does_not_acknowledge_a_changed_z() { first_save_with_fault(CHANGE_Z); }

#[test]
fn first_successful_put_does_not_acknowledge_an_absent_row() { first_save_with_fault(REMOVE_ROW); }

#[test]
fn first_successful_put_does_not_acknowledge_a_malformed_body() { first_save_with_fault(BREAK_BODY); }

#[test]
fn first_successful_put_does_not_acknowledge_a_row_on_the_wrong_page() { first_save_with_fault(MOVE_ROW); }

fn existing_page_with_long_name(path: &Path, bytes: usize) -> Id {
    let editor = Editor::open(path, 0).unwrap();
    let page = editor.page_id().unwrap();
    assert!(close(editor, 0).clean());
    exec(path, &format!("UPDATE node SET name=printf('%.*c',{bytes},'x') WHERE id={page}; \
        CREATE TABLE fixture_node_writes(id INTEGER); \
        CREATE TRIGGER count_page_writes AFTER INSERT ON node WHEN NEW.id={page} \
        BEGIN INSERT INTO fixture_node_writes VALUES(NEW.id); END;"));
    assert_eq!(val(path, &format!("SELECT length(name) FROM node WHERE id={page}")), bytes as i64);
    page
}

#[test]
fn prospective_byte_cap_rejects_an_oversized_paper_edit_without_changes() {
    let t = Temp::new();
    let path = t.path();
    let page = existing_page_with_long_name(&path, 8 * 1024 * 1024);
    let mut editor = Editor::open(&path, 1).unwrap();
    let before = editor.paper().unwrap().encode();
    let writer = Db::open_existing(&path).unwrap();
    writer.exec("BEGIN IMMEDIATE").unwrap();
    assert_eq!(editor.set_lines(Lines::Grid, 2), Err(EditError::QueueFull));
    assert_eq!(editor.paper().unwrap().encode(), before);
    assert!(!editor.can_undo() && !editor.can_redo());
    assert_eq!(editor.status().waiting_ops, 0);
    writer.exec("COMMIT").unwrap();
    drop(writer);
    assert_eq!(editor.flush(3).waiting_bytes, 0);
    assert_eq!(val(&path, "SELECT count(*) FROM fixture_node_writes"), 0);
    assert!(close(editor, 4).clean());
    let reopened = Editor::open(&path, 5).unwrap();
    assert_eq!(reopened.page_id(), Some(page));
    assert_eq!(reopened.paper().unwrap().encode(), before);
    assert!(close(reopened, 6).clean());
}

#[test]
fn an_oversized_starter_batch_is_refused_without_creating_partial_nodes() {
    let t = Temp::new();
    let path = t.path();
    let (store, _) = Store::open(&path, || {}).unwrap();
    store.close().unwrap();
    // `for_new_page` preserves the known `size` key even if this synthetic value cannot be
    // interpreted. All three starter nodes inherit it; each operation would fit on its own.
    let bytes = 3 * 1024 * 1024;
    exec(&path, &format!("INSERT INTO setting VALUES('page_style', 'size=' || printf('%.*c',{bytes},'x'));"));
    let refused = Editor::open(&path, 0).err().expect("batch over budget");
    assert!(refused.message.contains("save budget"));
    assert_eq!(val(&path, "SELECT count(*) FROM node"), 0);
    assert_eq!(val(&path, "SELECT length(value) FROM setting WHERE key='page_style'"), bytes + 5);
    exec(&path, "DELETE FROM setting WHERE key='page_style';");
    assert!(close(Editor::open(&path, 1).unwrap(), 1).clean());
    assert_eq!(val(&path, "SELECT count(*) FROM node"), 3);
}

#[test]
fn prospective_byte_cap_preserves_undo_and_redo_until_the_shadow_is_acknowledged() {
    let t = Temp::new();
    let path = t.path();
    // One edit fits; any two full node operations exceed the cap, even if the worker has
    // already written the first and no longer counts it as waiting.
    existing_page_with_long_name(&path, 4 * 1024 * 1024 + 128);
    let mut editor = Editor::open(&path, 1).unwrap();
    let before = editor.paper().unwrap().encode();
    assert!(editor.set_lines(Lines::Grid, 2).unwrap());
    let grid = editor.paper().unwrap().encode();
    assert_ne!(before, grid);
    assert_eq!(editor.undo(3), Err(EditError::QueueFull));
    assert!(editor.can_undo() && !editor.can_redo());
    assert_eq!(editor.paper().unwrap().encode(), grid);
    assert_eq!(editor.flush(4).waiting_ops, 0);
    assert_eq!(val(&path, "SELECT count(*) FROM fixture_node_writes"), 1);

    assert!(editor.undo(5).unwrap());
    assert_eq!(editor.set_lines(Lines::Blank, 6), Err(EditError::QueueFull));
    assert_eq!(editor.redo(7), Err(EditError::QueueFull));
    assert!(!editor.can_undo() && editor.can_redo());
    assert_eq!(editor.paper().unwrap().encode(), before);
    assert_eq!(editor.flush(8).waiting_ops, 0);
    assert_eq!(val(&path, "SELECT count(*) FROM fixture_node_writes"), 2);
    assert!(editor.redo(9).unwrap());
    assert!(close(editor, 10).clean());

    let reopened = Editor::open(&path, 11).unwrap();
    assert_eq!(reopened.paper().unwrap().encode(), grid);
    assert_eq!(val(&path, "SELECT count(*) FROM fixture_node_writes"), 3);
    assert!(close(reopened, 12).clean());
}

fn assert_history_blocked(editor: &mut Editor, now: i64) {
    assert!(!editor.can_undo() && !editor.can_redo());
    assert_eq!(editor.undo(now), Err(EditError::SaveBlocked));
    assert_eq!(editor.redo(now), Err(EditError::SaveBlocked));
    assert_eq!(editor.reserve_contact(9, now), Err(EditError::SaveBlocked));
}

fn history_redo_fault(fault: &str, direct_close: bool) {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    let token = accepted(&mut editor, 54.0, 0);
    assert_eq!(editor.flush(0).contact.unwrap().phase, ContactPhase::Durable);
    assert!(editor.undo(1).unwrap());
    assert_eq!(editor.flush(2).unverified_ink, 0);
    assert_eq!(val(&path, "SELECT count(*) FROM item"), 0);
    install_lift_fault(&path, fault);
    assert!(editor.redo(3).unwrap());
    assert_eq!(editor.contact_status().unwrap().phase, ContactPhase::Durable, "historical lift receipt only");
    assert_eq!(editor.status().unverified_ink, 1);
    if !direct_close {
        let status = editor.flush(4);
        assert_eq!((status.waiting_ops, status.unverified_ink), (0, 1));
        assert!(status.read_error.is_some());
        assert_history_blocked(&mut editor, 5);
        assert!(editor.flush(6).read_error.is_some(), "never resubmit the unproven operation");
    }
    let report = close(editor, 7);
    assert!(!report.clean() && report.why.is_some());
    assert_eq!(report.contact.unwrap().phase, ContactPhase::Durable, "the failure is the later redo");
    assert!(report.waiting.is_empty() && report.refused.is_empty() && report.held.is_none());
    let [Op::PutItem { page, item }] = report.uncertain.as_slice() else { panic!("expected one exact redo: {report:?}"); };
    assert_eq!((*page, item.as_ref()), (token.page(), &Item::ink(token.id(), token.z(), payload(54.0))));
    let reopened = Editor::open(&path, 8).unwrap();
    if fault == REMOVE_ROW { assert!(reopened.ink().is_empty()); } else {
        let ink = reopened.ink();
        assert_eq!(ink.len(), 1);
        assert_eq!((ink[0].id, ink[0].z, ink[0].stroke), (token.id(), token.z() + 7, item.stroke().unwrap()));
    }
    assert!(!reopened.can_undo() && !reopened.can_redo() && !reopened.opened().recovered_stroke);
    assert!(close(reopened, 9).clean());
    assert_eq!(report.uncertain.len(), 1, "reopen did not consume detached custody");
}

#[test]
fn redo_removal_is_uncertain_at_a_live_barrier() { history_redo_fault(REMOVE_ROW, false); }
#[test]
fn redo_mutation_is_uncertain_at_a_live_barrier() { history_redo_fault(CHANGE_Z, false); }
#[test]
fn redo_removal_is_uncertain_on_direct_close() { history_redo_fault(REMOVE_ROW, true); }
#[test]
fn redo_mutation_is_uncertain_on_direct_close() { history_redo_fault(CHANGE_Z, true); }

const ITEM_COLS: &str = "id,page,kind,z,x0,y0,x1,y1,tall,asset,modified,data";
fn recreate_after_delete(path: &Path, page: &str, z: &str) {
    exec(path, &format!("CREATE TRIGGER restore_item AFTER DELETE ON item BEGIN INSERT INTO item({ITEM_COLS}) \
        VALUES(OLD.id,{page},OLD.kind,{z},OLD.x0,OLD.y0,OLD.x1,OLD.y1,OLD.tall,OLD.asset,OLD.modified,OLD.data); END;"));
}

fn assert_uncertain_delete(report: &Recovery, id: Id) {
    assert!(!report.clean() && report.why.is_some());
    assert!(report.waiting.is_empty() && report.refused.is_empty() && report.held.is_none());
    assert!(matches!(report.uncertain.as_slice(), [Op::DeleteItem { id: want }] if *want == id), "{report:?}");
}

#[test]
fn undo_requires_absence_by_id_even_if_a_trigger_moved_the_row() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    let token = accepted(&mut editor, 30.0, 0);
    assert_eq!(editor.flush(0).unverified_ink, 0);
    exec(&path, &format!("INSERT INTO node SELECT 900,parent,kind,'Other',pos+1,level,color,created,modified,deleted,style FROM node WHERE id={};", token.page()));
    recreate_after_delete(&path, "900", "OLD.z");
    assert!(editor.undo(1).unwrap());
    let status = editor.flush(2);
    assert_eq!((status.waiting_ops, status.unverified_ink), (0, 1));
    assert!(status.read_error.unwrap().contains("still exists"));
    assert_history_blocked(&mut editor, 3);
    assert_uncertain_delete(&close(editor, 4), token.id());
    let mut reopened = Editor::open(&path, 5).unwrap();
    assert!(reopened.ink().is_empty());
    reopened.select_page(900, 6).unwrap();
    assert_eq!((reopened.ink()[0].id, reopened.ink()[0].z, reopened.ink()[0].stroke),
        (token.id(), token.z(), Item::ink(token.id(), token.z(), payload(30.0)).stroke().unwrap()));
    assert!(close(reopened, 7).clean());
}

#[test]
fn undo_does_not_claim_absence_while_a_same_id_draft_can_resurrect() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    let token = accepted(&mut editor, 33.0, 0);
    assert_eq!(editor.flush(0).unverified_ink, 0);
    exec(&path, "CREATE TRIGGER leave_draft AFTER DELETE ON item BEGIN \
        INSERT INTO draft(id,page,z,data) VALUES(OLD.id,OLD.page,OLD.z,OLD.data); END;");
    assert!(editor.undo(1).unwrap());
    let report = close(editor, 2);
    assert_uncertain_delete(&report, token.id());
    assert!(report.why.unwrap().contains("same-ID draft"));
    assert_eq!(val(&path, "SELECT count(*) FROM item"), 0);
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 1);
    let reopened = Editor::open(&path, 3).unwrap();
    assert!(reopened.opened().recovered_stroke);
    assert_eq!(reopened.ink()[0].id, token.id());
    assert_eq!(reopened.ink()[0].stroke, Item::ink(token.id(), token.z(), payload(33.0)).stroke().unwrap());
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 0);
    assert!(close(reopened, 4).clean());
}

#[test]
fn redo_preserves_custody_if_the_exact_put_left_a_matching_draft() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    let token = accepted(&mut editor, 34.0, 0);
    assert_eq!(editor.flush(0).unverified_ink, 0);
    assert!(editor.undo(1).unwrap());
    assert_eq!(editor.flush(1).unverified_ink, 0);
    exec(&path, "CREATE TRIGGER leave_draft AFTER INSERT ON item BEGIN \
        INSERT INTO draft(id,page,z,data) VALUES(NEW.id,NEW.page,NEW.z,NEW.data); END; \
        CREATE TRIGGER keep_draft AFTER DELETE ON draft BEGIN \
        INSERT INTO draft(id,page,z,data) VALUES(OLD.id,OLD.page,OLD.z,OLD.data); END;");
    assert!(editor.redo(2).unwrap());
    let report = close(editor, 3);
    assert!(!report.clean() && report.why.as_deref().unwrap().contains("same-ID draft"));
    assert!(report.waiting.is_empty() && report.refused.is_empty());
    let [Op::PutItem { page, item }] = report.uncertain.as_slice() else { panic!("expected one whole redo"); };
    assert_eq!((*page, item.as_ref()), (token.page(), &Item::ink(token.id(), token.z(), payload(34.0))));
    assert_eq!(val(&path, "SELECT id FROM draft"), token.id());
    exec(&path, "DROP TRIGGER leave_draft; DROP TRIGGER keep_draft;");
    let reopened = Editor::open(&path, 4).unwrap();
    assert_eq!(reopened.ink()[0].stroke, item.stroke().unwrap());
    assert!(!reopened.opened().recovered_stroke, "legacy recovery recognizes the duplicate");
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 0);
    assert!(close(reopened, 5).clean());
}

#[test]
fn a_blocked_redo_retries_in_order_and_drops_unproven_history_on_reload() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    let token = accepted(&mut editor, 32.0, 0);
    assert_eq!(editor.flush(0).unverified_ink, 0);
    assert!(editor.undo(1).unwrap());
    assert_eq!(editor.flush(2).unverified_ink, 0);
    exec(&path, STOP_LIFT);
    assert!(editor.redo(3).unwrap());
    let blocked = editor.flush(4);
    assert_eq!((blocked.waiting_ops, blocked.unverified_ink), (1, 1));
    assert_history_blocked(&mut editor, 5);
    exec(&path, "DROP TRIGGER stop_lift");
    let recovered = editor.tick(4 + RETRY_MS);
    assert_eq!((recovered.waiting_ops, recovered.unverified_ink), (0, 0));
    assert!(recovered.history_reset && recovered.read_error.is_none());
    assert!(!editor.can_undo() && !editor.can_redo());
    let next = editor.reserve_contact(9, 506).unwrap();
    assert!(next.id() > token.id());
    editor.discard_contact(next).unwrap();
    assert!(close(editor, 507).clean());
    let reopened = Editor::open(&path, 508).unwrap();
    assert_eq!(reopened.ink().len(), 1);
    assert_eq!(reopened.ink()[0].id, token.id());
    assert_eq!(reopened.ink()[0].stroke, Item::ink(token.id(), token.z(), payload(32.0)).stroke().unwrap());
    assert!(close(reopened, 509).clean());
}

#[test]
fn ordered_redo_then_undo_only_checks_the_final_delete() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    accepted(&mut editor, 32.0, 0);
    assert_eq!(editor.flush(0).unverified_ink, 0);
    assert!(editor.undo(1).unwrap());
    assert_eq!(editor.flush(2).unverified_ink, 0);
    install_lift_fault(&path, CHANGE_Z);
    assert!(editor.redo(3).unwrap());
    assert!(editor.undo(4).unwrap());
    assert_eq!(editor.status().unverified_ink, 1);
    let status = editor.flush(5);
    assert_eq!(status.unverified_ink, 0);
    assert!(status.read_error.is_none() && editor.can_redo());
    assert!(close(editor, 6).clean());
    let reopened = Editor::open(&path, 7).unwrap();
    assert!(!reopened.opened().recovered_stroke && reopened.ink().is_empty());
    assert!(close(reopened, 8).clean());
}

#[test]
fn ordered_undo_then_redo_only_checks_the_final_put() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    let token = accepted(&mut editor, 32.0, 0);
    assert_eq!(editor.flush(0).unverified_ink, 0);
    recreate_after_delete(&path, "OLD.page", "OLD.z+7");
    assert!(editor.undo(1).unwrap());
    assert!(editor.redo(2).unwrap());
    assert_eq!(editor.status().unverified_ink, 1);
    assert!(close(editor, 3).clean());
    let reopened = Editor::open(&path, 4).unwrap();
    assert_eq!((reopened.ink()[0].id, reopened.ink()[0].z, reopened.ink()[0].stroke),
        (token.id(), token.z(), Item::ink(token.id(), token.z(), payload(32.0)).stroke().unwrap()));
    assert_eq!(reopened.ink().len(), 1);
    assert!(!reopened.opened().recovered_stroke);
    assert!(close(reopened, 5).clean());
}

fn inaccessible_ancestor(notebook: bool, recovery: bool, mutation: &str) {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    editor.flush(0);
    let leaf = editor.page_id().unwrap();
    let section = editor.nodes().find(|n| n.id == leaf).unwrap().parent.unwrap();
    let book = editor.nodes().find(|n| n.id == section).unwrap().parent.unwrap();
    let ancestor = if notebook { book } else { section };
    let whole = payload(35.0);
    let contact = if recovery {
        exec(&path, STOP_LIFT);
        let token = accepted(&mut editor, 35.0, 1);
        assert_eq!(editor.flush(1).waiting_ops, 1);
        Db::open_existing(&path).unwrap().transaction(|db| db.exec(&format!(
            "CREATE TRIGGER hide_ancestor AFTER INSERT ON item BEGIN UPDATE node SET {mutation} WHERE id={ancestor}; END; DROP TRIGGER stop_lift;"
        ))).unwrap();
        token
    } else {
        exec(&path, &format!("CREATE TRIGGER hide_ancestor AFTER INSERT ON item BEGIN UPDATE node SET {mutation} WHERE id={ancestor}; END;"));
        accepted(&mut editor, 35.0, 1)
    };
    let status = editor.flush(2);
    assert_eq!((status.waiting_ops, status.unverified_ink), (0, 1));
    assert_eq!(status.contact.unwrap().phase, ContactPhase::Uncertain);
    assert!(status.read_error.unwrap().contains("exact ink is stored on an inaccessible page"));
    assert_eq!(editor.undo(3), Err(EditError::ContactUnresolved));
    if recovery { assert_eq!(editor.page_id(), None); }
    assert_exact_uncertain(&close(editor, 4), contact, whole);
    let reopened = Editor::open(&path, 5).unwrap();
    assert_eq!(reopened.page_id(), None);
    assert!(reopened.ink().is_empty() && !reopened.opened().recovered_stroke);
    assert_eq!(val(&path, "SELECT id FROM item"), contact.id(), "inaccessible is not a missing row");
    assert!(close(reopened, 6).clean());
}

#[test]
fn first_lift_checks_the_sections_reachability() { inaccessible_ancestor(false, false, "deleted=1"); }
#[test]
fn first_lift_checks_the_notebooks_reachability() { inaccessible_ancestor(true, false, "deleted=1"); }
#[test]
fn recovered_lift_checks_the_sections_reachability() { inaccessible_ancestor(false, true, "deleted=1"); }
#[test]
fn recovered_lift_checks_the_notebooks_reachability() { inaccessible_ancestor(true, true, "deleted=1"); }
#[test]
fn first_lift_requires_the_root_parent_relation_and_supported_kinds() {
    inaccessible_ancestor(true, false, "parent=id");
    inaccessible_ancestor(false, false, "kind=89");
}

#[test]
fn refused_finalization_behind_a_sqlite_writer_never_resurrects_a_preview() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    editor.flush(0);
    let token = editor.reserve_contact(7, 0).unwrap();
    let whole = payload(28.0);
    let mut preview = whole.clone();
    preview.samples.truncate(1);
    // The adapter would still own this one-point prefix. Time passing in the editor cannot store it.
    assert_eq!(editor.tick(3_000).contact.unwrap().phase, ContactPhase::Preview);
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 0);
    assert_eq!(val(&path, "SELECT count(*) FROM item"), 0);
    assert!(editor.ink().is_empty() && editor.pending_ink().is_none());

    let writer = Db::open_existing(&path).unwrap();
    writer.exec(&format!("CREATE TABLE fixture_failure(v INTEGER NOT NULL); \
        CREATE TRIGGER refuse_lift BEFORE INSERT ON item WHEN NEW.id={} \
        BEGIN INSERT INTO fixture_failure VALUES(NULL); END; BEGIN IMMEDIATE;", token.id())).unwrap();
    let admitted = editor.accept_stroke(token, whole.clone(), 3_001).unwrap();
    assert_eq!(admitted.phase, ContactPhase::Pending);
    assert_eq!(editor.undo(3_002), Err(EditError::ContactUnresolved));
    // Force a real SQLite BUSY barrier while the fixture holds the independent writer lock.
    // It may take two native busy timeouts; the surrounding suite is explicitly bounded.
    let locked = editor.flush(3_003);
    assert_eq!(locked.contact.unwrap().phase, ContactPhase::Pending);
    assert_eq!(locked.waiting_ops, 1, "undo did not append a delete");
    assert!(locked.blocked.as_deref().is_some_and(|s| s.contains("locked")), "{locked:?}");
    assert!(editor.ink().is_empty() && !editor.can_undo());
    assert_eq!(editor.pending_ink().unwrap().stroke.samples.len(), 2);
    writer.exec("COMMIT").unwrap();

    let refused = editor.flush(3_003 + RETRY_MS);
    assert_eq!(refused.waiting_ops, 0);
    assert_eq!(refused.contact.unwrap().phase, ContactPhase::Refused);
    assert!(refused.repair_required);
    assert_eq!(editor.undo(3_504), Err(EditError::ContactUnresolved));
    assert_eq!(editor.discard_contact(token), Err(EditError::AlreadyFinalized));
    let custody = editor.take_refused().unwrap();
    assert_eq!(custody.contact.unwrap().token, token);
    let canonical = Item::ink(token.id(), token.z(), whole);
    let prefix = Item::ink(token.id(), token.z(), preview);
    let [r] = custody.refused.as_slice() else { panic!("expected one refused edit: {custody:?}") };
    let Op::PutItem { page, item } = &r.op else { panic!("not the completed lift: {r:?}") };
    assert_eq!((*page, item.as_ref()), (token.page(), &canonical));
    assert_ne!(item.as_ref(), &prefix, "never hand back the earlier preview");
    let closed = close(editor, 3_505);
    assert_eq!(closed.contact.unwrap().phase, ContactPhase::Refused);
    assert!(!closed.clean(), "handing off the refusal is not a clean close acknowledgement");
    writer.exec("DROP TRIGGER refuse_lift; DROP TABLE fixture_failure;").unwrap();
    drop(writer);

    let reopened = Editor::open(&path, 3_506).unwrap();
    assert!(!reopened.opened().recovered_stroke);
    assert!(reopened.opened().kept_draft.is_none());
    assert!(reopened.ink().is_empty() && !reopened.can_undo());
    assert_eq!(val(&path, "SELECT count(*) FROM item"), 0);
    assert_eq!(val(&path, "SELECT count(*) FROM draft"), 0);
    assert!(close(reopened, 3_507).clean());
    assert_eq!(custody.refused.len(), 1, "reopen did not consume detached custody");
}

#[test]
fn detached_tail_is_not_replayed_into_a_stale_same_identity_file() {
    let t = Temp::new();
    let path = t.path();
    let stale = t.0.join("stale.db");
    let first = Editor::open(&path, 0).unwrap();
    assert!(close(first, 0).clean());
    std::fs::copy(&path, &stale).unwrap();
    let identity = text(&path, "SELECT id FROM identity");
    let mut editor = Editor::open(&path, 1).unwrap();
    let durable = stroke(&mut editor, 10.0, 1);
    assert_eq!(editor.flush(1).waiting_ops, 0);
    exec(&path, "CREATE TRIGGER stop_writes BEFORE INSERT ON item BEGIN SELECT RAISE(ABORT,'hold the tail'); END;");
    let pending = accepted(&mut editor, 12.0, 2).id();
    editor.flush(2);
    let report = close(editor, 3);
    assert_eq!(report.contact.unwrap().phase, ContactPhase::Pending);
    assert!(report.refused.is_empty() && report.uncertain.is_empty());
    assert!(matches!(report.waiting.as_slice(), [Op::PutItem { item, .. }] if item.id == pending));
    assert_eq!(val(&path, "SELECT id FROM item"), durable);
    // Deliberately replace *only closed synthetic files* to model a stale same-identity restore.
    // Keep the inode too, to show that even a path/identity/inode match cannot authorize replay.
    for suffix in ["-wal", "-shm", "-journal"] { assert!(!t.0.join(format!("notes.db{suffix}")).exists()); }
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&path.metadata().unwrap());
    std::fs::copy(&path, t.0.join("saved-original.db")).unwrap();
    std::fs::copy(&stale, &path).unwrap();
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::MetadataExt::ino(&path.metadata().unwrap()), inode);
    assert_eq!(text(&path, "SELECT id FROM identity"), identity);
    let reopened = Editor::open(&path, 10).unwrap();
    assert!(reopened.ink().is_empty());
    assert!(close(reopened, 10).clean());
    assert_eq!(val(&path, "SELECT count(*) FROM item"), 0);
    assert!(matches!(&report.waiting[0], Op::PutItem { item, .. } if item.id == pending));
}

#[test]
fn upgrade_and_unrendered_data_are_reported_without_reencoding() {
    let t = Temp::new();
    let path = t.path();
    Db::open(&path).unwrap().exec(include_str!("version1.sql")).unwrap();
    let mut editor = Editor::open(&path, 0).unwrap();
    let old = editor.opened().old_copy.clone().unwrap();
    assert_eq!(val(&old, "PRAGMA user_version"), 1);
    assert_eq!(val(&path, "PRAGMA user_version"), 3);
    assert!(editor.opened().recovered_stroke);
    assert_eq!(editor.page_id(), Some(3));
    assert_eq!(editor.undisplayable_items(), [3], "the preserved image is not demo ink");
    editor.select_page(4, 1).unwrap();
    assert_eq!(editor.ink().iter().map(|i| i.id).collect::<Vec<_>>(), [4]);
    assert!(editor.select_page(2, 1).is_err());
    assert_eq!(editor.page_id(), Some(4));
    assert!(close(editor, 0).clean());
    let t = Temp::new();
    let path = t.path();
    let editor = Editor::open(&path, 0).unwrap();
    let page = editor.page_id().unwrap();
    assert!(close(editor, 0).clean());
    exec(&path, &format!("INSERT INTO draft VALUES(901,{page},3,x'FA0017'); \
        INSERT INTO node SELECT 902,parent,89,'future',pos,level,color,created,modified,deleted,style FROM node WHERE id={page}; \
        INSERT INTO item(id,page,kind,z,x0,y0,x1,y1,tall,asset,modified,data) VALUES(903,{page},1,4,0,0,1,1,0,NULL,0,x'FAAB');"));
    let mut editor = Editor::open(&path, 1).unwrap();
    assert!(!editor.opened().recovered_stroke && editor.opened().kept_draft.is_some());
    assert_eq!(editor.kept_drafts().unwrap()[0].id, 901);
    assert_eq!(editor.undisplayable_nodes(), [902]);
    assert_eq!(editor.undisplayable_items(), [903]);
    assert!(editor.ink().is_empty());
    stroke(&mut editor, 51.0, 2);
    assert!(close(editor, 3).clean());
    let editor = Editor::open(&path, 4).unwrap();
    assert!(editor.opened().kept_draft.is_none());
    assert_eq!(editor.kept_drafts().unwrap()[0].id, 901);
    assert_eq!(editor.undisplayable_items(), [903]);
    assert_eq!(text(&path, "SELECT hex(data) FROM item WHERE id=903"), "FAAB");
    assert_eq!(text(&path, "SELECT hex(data) FROM kept_draft WHERE id=901"), "FA0017");
    assert!(close(editor, 5).clean());
}

#[test]
fn backup_due_uses_the_caller_clock_without_replacing_retention_policy() {
    let t = Temp::new();
    let mut editor = Editor::open(&t.path(), 10).unwrap();
    editor.flush(10);
    assert!(editor.backup_due(10));
    assert!(matches!(editor.backup_if_due(10), BackupOutcome::Checked(Some(p)) if p.is_file()));
    assert!(!editor.backup_due(10 + BACKUP_MS - 1));
    assert_eq!(editor.backup_if_due(10 + BACKUP_MS - 1), BackupOutcome::NotDue);
    assert!(editor.backup_due(10 + BACKUP_MS));
    // The session reached its fake deadline. SQLite backup still sees the genuine recent copy.
    assert_eq!(editor.backup_if_due(10 + BACKUP_MS), BackupOutcome::Checked(None));
    assert!(close(editor, 10 + BACKUP_MS).clean());
}

mod library_action {
    mod shortcuts;
    mod subpages;
    use super::*;
    use nightink::demo_presets::{PenPalette, PEN_PALETTE_KEY};
    use nightink::library::{LibraryAction as A, LibraryError as E, LibraryKind as K, LibraryQuery as Q, Placement as P, MAX_LIBRARY_NAME_BYTES, MAX_LIBRARY_ROWS};
    use nightink::model::{Pen, PenKind};

    const ROOT: Q = Q::Children { parent: None, offset: 0, limit: 64 };
    const TRASH: Q = Q::Trash { offset: 0, limit: 64 };
    const ACTIVE: &str = "nightink.active_page.v1";
    fn nodes(e: &Editor, parent: Option<Id>) -> Vec<Id> {
        e.library_snapshot(Q::Children { parent, offset: 0, limit: 64 }).unwrap().rows.into_iter().map(|n| n.id).collect()
    }
    fn create(e: &mut Editor, kind: K, parent: Option<Id>, name: &str, placement: P) -> Id {
        e.apply_library_action(A::Create { kind, parent, name: name.into(), placement }, 5).unwrap().created.unwrap()
    }
    fn starter(e: &Editor) -> (Id, Id, Id) {
        let b = nodes(e, None)[0];
        let s = nodes(e, Some(b))[0];
        (b, s, e.page_id().unwrap())
    }

    fn seed_ink(path: &Path, page: Id, item: Id) -> Vec<u8> {
        let bytes = nightink::model::encode_ink(&payload(35.0));
        Db::open_existing(path).unwrap().run(
            "INSERT INTO item VALUES(?,?,1,7,30,95,50,110,0,NULL,9,?)",
            &[item.into(), page.into(), bytes.as_slice().into()]).unwrap();
        bytes
    }

    fn assert_legacy_ink(e: &Editor, page: Id, item: Id, bytes: &[u8]) {
        assert_eq!(e.page_id(), Some(page));
        let v = e.ink();
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].id, v[0].z), (item, 7));
        assert_eq!(nightink::model::encode_ink(v[0].stroke), bytes);
    }

    #[test]
    fn explicit_first_page_in_a_living_section_with_empty_trash() {
        first_page_in_a_living_section(false);
    }

    #[test]
    fn explicit_first_page_does_not_replace_a_recoverable_page() {
        first_page_in_a_living_section(true);
    }

    fn first_page_in_a_living_section(keep_trash: bool) {
        let t = Temp::new();
        let path = t.path();
        let e = Editor::open(&path, 0).unwrap();
        let (book, section, old) = starter(&e);
        assert!(close(e, 1).clean());
        let item = 50_000;
        let original = if keep_trash {
            exec(&path, &format!("UPDATE node SET deleted=200 WHERE id={old}"));
            Some(seed_ink(&path, old, item))
        } else {
            exec(&path, &format!("DELETE FROM node WHERE id={old}"));
            None
        };
        let mut e = Editor::open(&path, 2).unwrap();
        assert!(!e.opened().created && !e.opened().starter_created);
        assert_eq!(e.page_id(), None);
        assert_eq!(e.library_snapshot(ROOT).unwrap().page, None);
        assert_eq!(nodes(&e, None), [book]);
        assert_eq!(nodes(&e, Some(book)), [section]);
        assert!(nodes(&e, Some(section)).is_empty());
        let trash = e.library_snapshot(TRASH).unwrap();
        assert_eq!(trash.rows.len(), usize::from(keep_trash));
        assert_eq!(val(&path, "SELECT count(*) FROM node WHERE kind=3 AND deleted IS NULL"), 0);
        let add = |parent| A::Create { kind: K::Page, parent, name: "My first page".into(), placement: P::End };
        assert_eq!(e.apply_library_action(add(Some(book)), 3), Err(E::InvalidParent));
        assert_eq!(e.page_id(), None);
        let receipt = e.apply_library_action(add(Some(section)), 4).unwrap();
        let page = receipt.created.unwrap();
        assert_ne!(page, old);
        assert!(receipt.changed);
        assert_eq!((receipt.page, receipt.affected), (Some(page), vec![page]));
        assert_eq!(e.page_id(), Some(page));
        assert!(e.paper().is_some() && e.ink().is_empty());
        assert_eq!(e.library_snapshot(TRASH).unwrap().rows, trash.rows);
        assert_eq!(text(&path, &format!("SELECT value FROM setting WHERE key='{ACTIVE}'")), page.to_string());
        let new_ink = stroke(&mut e, 71.0, 5);
        assert!(close(e, 6).clean());
        let mut e = Editor::open(&path, 7).unwrap();
        assert_eq!(e.page_id(), Some(page));
        assert_eq!(e.ink()[0].id, new_ink);
        if let Some(original) = original {
            assert_eq!(val(&path, &format!("SELECT deleted FROM node WHERE id={old}")), 200);
            assert_eq!(e.apply_library_action(A::Restore { id: old }, 8).unwrap().page, Some(page));
            e.select_page(old, 9).unwrap();
            assert_legacy_ink(&e, old, item, &original);
        }
        assert!(close(e, 10).clean());
    }

    #[test]
    fn page_above_the_old_item_cap_switches_back_completely_and_reopens() {
        const FIRST_OPAQUE: Id = 100_000;
        const COUNT: i64 = 65_536;
        const INK: Id = FIRST_OPAQUE + COUNT;
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (_, section, large) = starter(&e);
        let other = create(&mut e, K::Page, Some(section), "Other", P::End);
        assert!(close(e, 1).clean());
        exec(&path, &format!("WITH RECURSIVE seq(id) AS (SELECT {FIRST_OPAQUE} UNION ALL SELECT id+1 FROM seq WHERE id<{INK}-1)
            INSERT INTO item SELECT id,{large},99,id,0,0,1,1,0,NULL,9,X'FAAB' FROM seq"));
        let original = seed_ink(&path, large, INK);
        let expected = (FIRST_OPAQUE..INK).collect::<Vec<_>>();
        let check = |e: &Editor| {
            assert_legacy_ink(e, large, INK, &original);
            assert_eq!(e.undisplayable_items(), expected);
        };
        let mut e = Editor::open(&path, 2).unwrap();
        check(&e);
        e.select_page(other, 3).unwrap();
        assert_eq!(e.page_id(), Some(other));
        assert!(e.ink().is_empty() && e.undisplayable_items().is_empty());
        e.select_page(large, 4).unwrap();
        check(&e);
        assert!(close(e, 5).clean());
        let e = Editor::open(&path, 6).unwrap();
        check(&e);
        assert!(close(e, 7).clean());
    }

    #[test]
    fn sole_page_above_the_old_byte_cap_restores_its_ink_and_reopens() {
        const OPAQUE: Id = 50_000;
        const INK: Id = OPAQUE + 1;
        const BYTES: i64 = 64 * 1024 * 1024 + 1;
        let t = Temp::new();
        let path = t.path();
        let e = Editor::open(&path, 0).unwrap();
        let (_, section, large) = starter(&e);
        assert!(close(e, 1).clean());
        exec(&path, &format!("UPDATE node SET deleted=200 WHERE id={large};
            INSERT INTO item VALUES({OPAQUE},{large},99,5,0,0,1,1,0,NULL,9,zeroblob({BYTES}))"));
        let original = seed_ink(&path, large, INK);
        let mut e = Editor::open(&path, 2).unwrap();
        assert_eq!(e.page_id(), None);
        assert_eq!(e.library_snapshot(TRASH).unwrap().rows[0].id, large);
        let restored = e.apply_library_action(A::Restore { id: large }, 3).unwrap();
        assert_eq!((restored.page, restored.affected), (Some(large), vec![large]));
        assert_legacy_ink(&e, large, INK, &original);
        assert_eq!(e.undisplayable_items(), [OPAQUE]);
        let other = create(&mut e, K::Page, Some(section), "Other", P::End);
        e.select_page(other, 6).unwrap();
        assert!(e.ink().is_empty() && e.undisplayable_items().is_empty());
        e.select_page(large, 7).unwrap();
        assert_legacy_ink(&e, large, INK, &original);
        assert_eq!(e.undisplayable_items(), [OPAQUE]);
        assert!(close(e, 8).clean());
        let e = Editor::open(&path, 9).unwrap();
        assert_legacy_ink(&e, large, INK, &original);
        assert_eq!(e.undisplayable_items(), [OPAQUE]);
        assert_eq!(val(&path, &format!("SELECT length(data) FROM item WHERE id={OPAQUE}")), BYTES);
        assert!(close(e, 10).clean());
    }

    fn levels(e: &Editor, section: Id) -> Vec<(Id, i64)> {
        e.library_snapshot(Q::Children { parent: Some(section), offset: 0, limit: 64 }).unwrap()
            .rows.into_iter().map(|r| (r.id, r.level)).collect()
    }

    #[test]
    fn subpage_levels_save_together_without_adopting_siblings_or_changing_ink() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (_, section, a) = starter(&e);
        let [b, c, d, tail] = ["B", "C", "D", "Tail"].map(|name| create(&mut e, K::Page, Some(section), name, P::End));
        e.select_page(c, 6).unwrap();
        let ink = stroke(&mut e, 45.0, 7);
        let original = text(&path, "SELECT hex(data) FROM item");
        assert_eq!(e.apply_library_action(A::Indent { id: a }, 8), Err(E::NoPreviousPeer));
        assert_eq!(e.apply_library_action(A::Outdent { id: a }, 8), Err(E::InvalidLevel));
        e.apply_library_action(A::Indent { id: c }, 9).unwrap();
        assert_eq!(e.apply_library_action(A::Indent { id: c }, 9), Err(E::NoPreviousPeer));
        assert_eq!(e.apply_library_action(A::Indent { id: b }, 10).unwrap().affected, [b, c]);
        e.apply_library_action(A::Indent { id: d }, 11).unwrap();
        let before = [(a, 0), (b, 1), (c, 2), (d, 1), (tail, 0)];
        assert_eq!(levels(&e, section), before);
        assert_eq!(e.apply_library_action(A::Indent { id: c }, 12), Err(E::InvalidLevel));
        assert_eq!(e.apply_library_action(A::Indent { id: b }, 12), Err(E::InvalidLevel));
        // Fail the second row, after the parent has already changed position and level.
        exec(&path, &format!("CREATE TRIGGER stop_level BEFORE UPDATE OF level ON node WHEN NEW.id={c}
            BEGIN SELECT RAISE(FAIL,'subpage write refused'); END"));
        assert!(matches!(e.apply_library_action(A::Outdent { id: b }, 13), Err(E::Rejected(_))));
        assert_eq!(levels(&e, section), before);
        exec(&path, "DROP TRIGGER stop_level");
        assert!(close(e, 14).clean());
        let mut e = Editor::open(&path, 15).unwrap();
        assert_eq!(levels(&e, section), before);
        assert_eq!(e.apply_library_action(A::Outdent { id: b }, 16).unwrap().affected, [b, c]);
        let after = [(a, 0), (d, 1), (b, 0), (c, 1), (tail, 0)];
        assert_eq!(levels(&e, section), after);
        assert!(close(e, 17).clean());
        let e = Editor::open(&path, 18).unwrap();
        assert_eq!(levels(&e, section), after);
        assert_eq!((e.page_id(), e.ink()[0].id), (Some(c), ink));
        assert_eq!(text(&path, "SELECT hex(data) FROM item"), original);
        assert!(close(e, 19).clean());
    }

    #[test]
    fn browser_reorders_moves_deletes_and_recovers_the_whole_group() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (book, home, a) = starter(&e);
        let other = create(&mut e, K::Section, Some(book), "Other", P::End);
        let [b, c, d] = ["B", "C", "D"].map(|name| create(&mut e, K::Page, Some(home), name, P::End));
        e.apply_library_action(A::Indent { id: d }, 6).unwrap();
        e.apply_library_action(A::Indent { id: c }, 7).unwrap();
        e.select_page(d, 8).unwrap();
        let ink = stroke(&mut e, 49.0, 9);
        let group = [(b, 0), (c, 1), (d, 2)];
        e.apply_library_action(A::Move { id: b, parent: Some(home), placement: P::Before(a) }, 10).unwrap();
        assert_eq!(levels(&e, home), [(b, 0), (c, 1), (d, 2), (a, 0)]);
        e.apply_library_action(A::Move { id: b, parent: Some(other), placement: P::End }, 11).unwrap();
        assert_eq!(levels(&e, home), [(a, 0)]);
        assert_eq!(levels(&e, other), group);
        assert_eq!(e.apply_library_action(A::SoftDelete { id: b }, 12).unwrap().affected, [b, c, d]);
        assert!(levels(&e, other).is_empty());
        assert_eq!(e.page_id(), Some(a));
        assert!(close(e, 13).clean());
        let mut e = Editor::open(&path, 14).unwrap();
        assert_eq!(e.library_snapshot(TRASH).unwrap().rows.len(), 3);
        assert_eq!(e.apply_library_action(A::RestoreGroup { id: b }, 15).unwrap().affected, [b, c, d]);
        assert!(e.library_snapshot(TRASH).unwrap().rows.is_empty());
        assert!(close(e, 16).clean());
        let mut e = Editor::open(&path, 17).unwrap();
        assert_eq!(levels(&e, home), [(a, 0)]);
        assert_eq!(levels(&e, other), group);
        e.select_page(d, 18).unwrap();
        assert_eq!(e.ink()[0].id, ink);
        assert!(close(e, 19).clean());
    }

    #[test]
    fn subpage_recovered_into_another_section_joins_no_page_there() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (book, home, a) = starter(&e);
        let other = create(&mut e, K::Section, Some(book), "Other", P::End);
        let [_, c] = ["B", "C"].map(|name| create(&mut e, K::Page, Some(other), name, P::End));
        e.apply_library_action(A::Indent { id: c }, 1).unwrap();
        e.select_page(a, 2).unwrap();
        e.apply_library_action(A::SoftDelete { id: c }, 3).unwrap();
        e.apply_library_action(A::SoftDelete { id: other }, 4).unwrap();
        e.apply_library_action(A::RestoreGroup { id: c }, 5).unwrap();
        assert_eq!(levels(&e, home), [(a, 0), (c, 0)]);
        assert!(close(e, 6).clean());
        let e = Editor::open(&path, 7).unwrap();
        assert_eq!(levels(&e, home), [(a, 0), (c, 0)]);
        assert!(close(e, 8).clean());
    }

    #[test]
    fn new_page_never_takes_over_a_deleted_pages_subpage() {
        for (separately, before_tail) in [(false, false), (true, false), (false, true), (true, true)] {
            let t = Temp::new();
            let path = t.path();
            let mut e = Editor::open(&path, 0).unwrap();
            let (_, home, a) = starter(&e);
            let [b, c, tail] = ["B", "C", "Tail"].map(|name| create(&mut e, K::Page, Some(home), name, P::End));
            e.apply_library_action(A::Indent { id: c }, 1).unwrap();
            if !before_tail { e.apply_library_action(A::SoftDelete { id: tail }, 2).unwrap(); }
            if separately { e.apply_library_action(A::SoftDelete { id: c }, 3).unwrap(); }
            e.apply_library_action(A::SoftDelete { id: b }, 4).unwrap();
            let d = create(&mut e, K::Page, Some(home), "D", if before_tail { P::Before(tail) } else { P::End });
            assert_eq!(e.apply_library_action(A::Restore { id: c }, 6), Err(E::ParentDeleted));
            e.apply_library_action(A::Restore { id: b }, 7).unwrap();
            e.apply_library_action(A::Restore { id: c }, 8).unwrap();
            let mut expected = vec![(a, 0), (b, 0), (c, 1), (d, 0)];
            if before_tail { expected.push((tail, 0)); }
            assert_eq!(levels(&e, home), expected);
            assert_eq!(e.apply_library_action(A::SoftDelete { id: d }, 9).unwrap().affected, [d]);
            assert!(close(e, 10).clean());
        }
    }

    #[test]
    fn child_first_recovery_can_restore_parent_without_adoption() {
        recover_parent_and_child(true, false);
    }

    #[test]
    fn parent_first_recovery_preserves_original_subpage_group() {
        recover_parent_and_child(false, false);
    }

    #[test]
    fn nested_child_first_recovery_does_not_attach_parent_to_unrelated_page() {
        recover_parent_and_child(true, true);
    }

    #[test]
    fn nested_parent_first_recovery_keeps_original_position_and_group() {
        recover_parent_and_child(false, true);
    }

    fn recover_parent_and_child(child_first: bool, nested: bool) {
        const A_PAGE: Id = 13;
        const PARENT: Id = 14;
        const CHILD: Id = 15;
        const SECTION: Id = 12;
        const DEST: Id = 16;
        const TAIL: Id = 17;
        const P_INK: Id = 81;
        const C_INK: Id = 82;
        let t = Temp::new();
        let path = t.path();
        let (store, _) = Store::open(&path, || {}).unwrap();
        store.close().unwrap();
        exec(&path, "INSERT INTO node VALUES
            (11,NULL,1,'Book',0,0,'AABBCC',101,111,NULL,''),
            (12,11,2,'Section',0,0,'AABBCC',102,112,NULL,''),
            (13,12,3,'A',0,0,'aabbcc',103,113,NULL,''),
            (14,12,3,'Parent',2,0,'abCDef',104,114,200,CAST(X'6675747572653D00FF' AS TEXT)),
            (15,12,3,'Child',4,1,'AbcDEf',105,115,200,''),
            (16,11,2,'Destination',1,0,'AABBCC',106,116,NULL,''),
            (17,12,3,'Tail',1.0e300,0,'aAbBcC',107,117,NULL,'')");
        if nested { exec(&path, "UPDATE node SET level=level+1, deleted=NULL WHERE id IN (14,15)"); }
        let parent_ink = seed_ink(&path, PARENT, P_INK);
        let child_ink = seed_ink(&path, CHILD, C_INK);
        let raw_node = |id| text(&path, &format!("SELECT quote(id)||','||quote(parent)||','||quote(kind)||','||hex(name)||','||
            quote(pos)||','||quote(level)||','||hex(color)||','||quote(created)||','||quote(modified)||','||quote(deleted)||','||hex(style)
            FROM node WHERE id={id}"));
        let raw_ink = |id| text(&path, &format!("SELECT quote(id)||','||quote(page)||','||quote(kind)||','||quote(z)||','||
            quote(x0)||','||quote(y0)||','||quote(x1)||','||quote(y1)||','||quote(tall)||','||quote(asset)||','||quote(modified)||','||hex(data)
            FROM item WHERE id={id}"));
        let original_parent_ink = raw_ink(P_INK);
        let original_child_ink = raw_ink(C_INK);
        let original_a = raw_node(A_PAGE);
        let original_tail = raw_node(TAIL);
        let parent_identity = || text(&path, "SELECT id||','||parent||','||kind||','||hex(name)||','||level||','||
            hex(color)||','||created||','||hex(style) FROM node WHERE id=14");
        let original_parent = parent_identity();
        let mut e = Editor::open(&path, 0).unwrap();
        assert_eq!(e.page_id(), Some(A_PAGE));
        if nested {
            let removed = e.apply_library_action(A::SoftDelete { id: PARENT }, 0).unwrap();
            assert_eq!(removed.affected, [PARENT, CHILD]);
        }
        let [first, second] = if child_first { [CHILD, PARENT] } else { [PARENT, CHILD] };
        let disk_before = raw_node(second);
        if child_first {
            // Refused now: the child would join A. An older build may already have left it there.
            let trashed = raw_node(CHILD);
            for action in [A::Restore { id: CHILD }, A::RestoreGroup { id: CHILD }] {
                assert_eq!(e.apply_library_action(action, 1), Err(E::ParentDeleted));
            }
            assert_eq!(raw_node(CHILD), trashed);
            assert!(close(e, 1).clean());
            exec(&path, "UPDATE node SET deleted=NULL WHERE id=15");
            e = Editor::open(&path, 1).unwrap();
            assert_eq!(e.page_id(), Some(A_PAGE));
        } else {
            let recovered = e.apply_library_action(A::Restore { id: first }, 1).unwrap();
            assert!(recovered.changed && recovered.created.is_none());
            assert_eq!((recovered.affected, recovered.page), (vec![first], Some(A_PAGE)));
        }
        assert_eq!(raw_node(second), disk_before);
        let first_after_recovery = raw_node(first);
        if child_first {
            // Same-count, non-anchor drift after the editor observed the child. Even if the
            // planned append would still appear safe, its order/level witness must be exact.
            exec(&path, "UPDATE node SET level=level+1 WHERE id=15");
            assert!(matches!(e.apply_library_action(A::Restore { id: second }, 2), Err(E::Rejected(_))));
            assert_eq!(raw_node(second), disk_before);
            exec(&path, "UPDATE node SET level=level-1 WHERE id=15");
            assert_eq!(raw_node(first), first_after_recovery);
        }
        let recovered = e.apply_library_action(A::Restore { id: second }, 2).unwrap();
        assert!(recovered.changed && recovered.created.is_none());
        assert_eq!((recovered.affected, recovered.page), (vec![second], Some(A_PAGE)));
        assert_eq!(raw_node(first), first_after_recovery, "second recovery left the first row byte-for-byte unchanged");
        assert_eq!(raw_node(A_PAGE), original_a);
        assert_eq!(raw_node(TAIL), original_tail);
        assert_eq!(parent_identity(), original_parent);
        assert_eq!(raw_ink(P_INK), original_parent_ink);
        assert_eq!(raw_ink(C_INK), original_child_ink);
        let order = if child_first { [A_PAGE, CHILD, PARENT, TAIL] } else { [A_PAGE, PARENT, CHILD, TAIL] };
        let before_close = nodes(&e, Some(SECTION));
        assert_eq!(text(&path, "SELECT pos=2 FROM node WHERE id=14"), if child_first { "0" } else { "1" });
        assert!(e.library_snapshot(TRASH).unwrap().rows.is_empty());
        let recovered_rows = (raw_node(PARENT), raw_node(CHILD));
        e.select_page(PARENT, 3).unwrap();
        assert_legacy_ink(&e, PARENT, P_INK, &parent_ink);
        e.select_page(CHILD, 4).unwrap();
        assert_legacy_ink(&e, CHILD, C_INK, &child_ink);
        assert!(close(e, 5).clean());
        let mut e = Editor::open(&path, 6).unwrap();
        let after_reopen = nodes(&e, Some(SECTION));
        assert_legacy_ink(&e, CHILD, C_INK, &child_ink);
        assert_eq!((raw_node(PARENT), raw_node(CHILD)), recovered_rows);
        assert_eq!((raw_ink(P_INK), raw_ink(C_INK)), (original_parent_ink, original_child_ink));
        // A later explicit move of the unrelated root B must not move either recovered page.
        let moved = e.apply_library_action(A::Move { id: TAIL, parent: Some(DEST), placement: P::End }, 7).unwrap();
        assert_eq!(moved.affected, [TAIL]);
        assert_eq!(before_close, order);
        assert_eq!(after_reopen, order);
        // A second explicit move proves C stayed under A in child-first and under P in parent-first.
        // A nested P also must stay under A in child-first (a level-0 P has no inferred owner).
        let owner = if child_first { A_PAGE } else { PARENT };
        let moved = e.apply_library_action(A::Move { id: owner, parent: Some(DEST), placement: P::End }, 8).unwrap();
        if child_first && nested {
            assert_eq!(moved.affected, [A_PAGE, PARENT, CHILD]);
            assert_eq!(nodes(&e, Some(DEST)), [TAIL, A_PAGE, CHILD, PARENT]);
        } else {
            assert_eq!(moved.affected, [owner, CHILD]);
            assert_eq!(nodes(&e, Some(DEST)), [TAIL, owner, CHILD]);
        }
        assert_legacy_ink(&e, CHILD, C_INK, &child_ink);
        assert!(close(e, 8).clean());
    }

    #[test]
    fn move_create_and_restore_cannot_adopt_a_stationary_subpage() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (book, section, a) = starter(&e);
        let other = create(&mut e, K::Section, Some(book), "Destination", P::End);
        assert!(close(e, 1).clean());
        let (c, grandchild, x, r, ink) = (1000, 1001, 1002, 1003, 1004);
        exec(&path, &format!("UPDATE node SET pos=0 WHERE id={a}; INSERT INTO node VALUES
            ({c},{section},3,'C',4,1,'AABBCC',1,1,NULL,''),
            ({grandchild},{section},3,'Grandchild',5,3,'AABBCC',1,1,NULL,''),
            ({x},{section},3,'X',7,0,'AABBCC',1,1,NULL,''),
            ({r},{section},3,'Recover',2,0,'AABBCC',1,1,200,'')"));
        let original = seed_ink(&path, c, ink);
        let mut e = Editor::open(&path, 2).unwrap();
        for action in [
            A::Move { id: x, parent: Some(section), placement: P::Before(c) },
            A::Create { kind: K::Page, parent: Some(section), name: "No adoption".into(), placement: P::Before(c) },
            A::Create { kind: K::Page, parent: Some(section), name: "No nested adoption".into(), placement: P::Before(grandchild) },
        ] {
            assert_eq!(e.apply_library_action(action, 3), Err(E::InvalidPosition));
            assert_eq!(nodes(&e, Some(section)), [a, c, grandchild, x]);
        }
        assert_eq!(val(&path, &format!("SELECT deleted FROM node WHERE id={r}")), 200);
        assert_eq!(val(&path, &format!("SELECT count(*) FROM node WHERE parent={section}")), 5);
        let restored = e.apply_library_action(A::Restore { id: r }, 3).unwrap();
        assert_eq!(restored.affected, [r]);
        assert_eq!(nodes(&e, Some(section)), [a, c, grandchild, r, x]);
        let moved = e.apply_library_action(A::Move { id: x, parent: Some(other), placement: P::End }, 4).unwrap();
        assert_eq!(moved.affected, [x]);
        // The same constraint holds on the destination of a cross-section move.
        assert_eq!(e.apply_library_action(A::Move { id: x, parent: Some(section), placement: P::Before(c) }, 5), Err(E::InvalidPosition));
        let moved = e.apply_library_action(A::Move { id: a, parent: Some(other), placement: P::End }, 6).unwrap();
        let mut expected = vec![a, c, grandchild];
        expected.sort_unstable();
        assert_eq!(moved.affected, expected);
        assert_eq!(nodes(&e, Some(other)), [x, a, c, grandchild]);
        e.select_page(c, 7).unwrap();
        assert_legacy_ink(&e, c, ink, &original);
        assert!(close(e, 8).clean());
    }

    #[test]
    fn stale_non_anchor_subpage_levels_cannot_split_a_moving_group() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (book, section, first) = starter(&e);
        let x = create(&mut e, K::Page, Some(section), "X", P::End);
        let c = create(&mut e, K::Page, Some(section), "C", P::End);
        let other = create(&mut e, K::Section, Some(book), "Destination", P::End);
        let attempt = || A::Move { id: x, parent: Some(other), placement: P::End };
        // A noncooperating writer leaves the sibling count, active page and destination unchanged.
        // The reader's X-only group is stale; moving it now would detach C.
        exec(&path, &format!("UPDATE node SET level=1 WHERE id={c}"));
        assert!(matches!(e.apply_library_action(attempt(), 6), Err(E::Rejected(_))));
        assert_eq!(val(&path, &format!("SELECT parent FROM node WHERE id={x}")), section);
        assert_eq!(nodes(&e, Some(section)), [first, x, c]);
        assert!(close(e, 7).clean());
        let mut e = Editor::open(&path, 8).unwrap();
        assert_eq!(e.apply_library_action(attempt(), 9).unwrap().affected, [x, c]);
        assert_eq!(nodes(&e, Some(other)), [x, c]);
        assert!(close(e, 10).clean());
    }

    #[test]
    fn literal_ink_survives_copy_to_another_notebook_switch_and_reopen() {
        use nightink::page_edit::PageEdit::{Paste, Remember};
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let original = e.page_id().unwrap();
        let book = create(&mut e, K::Notebook, None, "Other book", P::End);
        let section = create(&mut e, K::Section, Some(book), "Section", P::End);
        let copy = create(&mut e, K::Page, Some(section), "Copy", P::End);
        e.select_page(original, 6).unwrap();
        let colors = [[255; 3], [0; 3], [18, 52, 86]];
        let pens = colors.map(|color| Pen { kind: PenKind::Pen, color, width_mm: 0.35 });
        e.apply_library_action(A::SetPens { pens: PenPalette::new(pens.to_vec(), 0).unwrap() }, 7).unwrap();
        let mut ids = Vec::new();
        for (slot, expected) in colors.into_iter().enumerate() {
            let now = 8 + slot as i64;
            e.apply_library_action(A::SelectPen { slot }, now).unwrap();
            let palette = e.library_snapshot(ROOT).unwrap().pens;
            let pen = palette.active_pen();
            assert_eq!(pen.color, expected);
            let token = e.reserve_contact(7, now).unwrap();
            let stroke = Stroke { color: pen.color, width_pt: nightink::ink::mm_to_pt(pen.width_mm),
                ..payload(50. + slot as f32 * 15.) };
            e.accept_stroke(token, stroke, now).unwrap();
            assert_eq!(e.flush(now).contact.unwrap().phase, ContactPhase::Durable);
            ids.push(token.id());
        }
        let verify = |e: &Editor| {
            let bytes: Vec<_> = e.ink().iter().map(|ink| nightink::model::encode_ink(ink.stroke)).collect();
            assert_eq!(bytes.len(), colors.len());
            for (raw, [r, g, b]) in bytes.iter().zip(colors) { assert_eq!(raw[..5], [1, 0, r, g, b]); }
        };
        verify(&e);
        assert!(!e.page_edit(Remember { ids }, 11, |_| unreachable!()).unwrap().0);
        e.select_page(copy, 12).unwrap();
        assert!(e.ink().is_empty());
        assert!(e.page_edit(Paste { dx: 4., dy: 8. }, 13, |_| true).unwrap().0);
        verify(&e);
        e.select_page(original, 14).unwrap();
        verify(&e);
        assert!(close(e, 15).clean());
        let mut e = Editor::open(&path, 16).unwrap();
        assert_eq!(e.library_snapshot(ROOT).unwrap().pens, PenPalette::new(pens.to_vec(), 2).unwrap());
        assert_eq!(e.page_id(), Some(original));
        verify(&e);
        e.select_page(copy, 17).unwrap();
        verify(&e);
        assert!(close(e, 18).clean());
    }

    #[test]
    fn palette_only_uses_the_same_proved_lane_and_reopens_exactly() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        assert_eq!(e.flush(1).waiting_ops, 0);
        let p = e.page_id().unwrap();
        let preset = |kind, color, bits| Pen { kind, color, width_mm: f32::from_bits(bits) };
        let palette = PenPalette::new(vec![preset(PenKind::Highlighter, [230, 5, 177], 0x40b12345), preset(PenKind::Pen, [4, 17, 81], 0x3f123456)], 1).unwrap();
        assert_eq!(e.library_snapshot(ROOT).unwrap().pens, PenPalette::default());
        assert_eq!(e.apply_library_action(A::SelectPen { slot: 900 }, 2), Err(E::InvalidPens));
        let first = e.apply_library_action(A::SetPens { pens: palette.clone() }, 2).unwrap();
        assert!(first.changed && first.affected.is_empty() && first.created.is_none());
        assert_eq!(first.page, Some(p));
        assert_eq!(text(&path, &format!("SELECT value FROM setting WHERE key='{PEN_PALETTE_KEY}'")), palette.encode());
        assert!(!e.apply_library_action(A::SelectPen { slot: 1 }, 3).unwrap().changed);
        assert!(e.apply_library_action(A::SelectPen { slot: 0 }, 3).unwrap().changed);
        assert_eq!(val(&path, &format!("SELECT count(*) FROM setting WHERE key='{ACTIVE}'")), 0);
        let mut wanted = palette;
        assert!(wanted.select(0));
        assert!(close(e, 4).clean());
        let e = Editor::open(&path, 5).unwrap();
        assert_eq!(e.page_id(), Some(p));
        assert_eq!(e.library_snapshot(ROOT).unwrap().pens, wanted);
        assert_eq!(text(&path, &format!("SELECT value FROM setting WHERE key='{PEN_PALETTE_KEY}'")), wanted.encode());
        assert!(close(e, 6).clean());
    }

    #[test]
    fn hierarchy_paging_and_fallback_are_scoped_ordered_and_durable() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (original, section, first) = starter(&e);
        let second = create(&mut e, K::Page, Some(section), "Second", P::End);
        let new_book = create(&mut e, K::Notebook, None, "Research", P::Before(original));
        let new_section = create(&mut e, K::Section, Some(new_book), "Empty is allowed", P::End);
        let third = create(&mut e, K::Page, Some(new_section), "Third", P::End);
        let root_at = |offset| Q::Children { parent: None, offset, limit: 1 };
        let first_rows = e.library_snapshot(root_at(0)).unwrap();
        assert_eq!(first_rows.next_offset, Some(1));
        assert_eq!(first_rows.rows[0].id, new_book);
        assert_eq!(e.library_snapshot(root_at(1)).unwrap().rows[0].id, original);
        assert!(e.library_snapshot(root_at(2)).unwrap().rows.is_empty());
        assert_eq!(e.library_snapshot(Q::Trash { offset: 0, limit: MAX_LIBRARY_ROWS + 1 }), Err(E::Budget));
        assert_eq!(e.library_snapshot(Q::Trash { offset: usize::MAX, limit: 1 }), Err(E::Budget));
        assert_eq!(e.apply_library_action(A::Move { id: original, parent: Some(section), placement: P::End }, 6), Err(E::InvalidParent));
        assert_eq!(e.apply_library_action(A::Move { id: second, parent: Some(section), placement: P::Before(third) }, 6), Err(E::InvalidPosition));
        assert_eq!(e.apply_library_action(A::Rename { id: i64::MAX, name: "Missing".into() }, 6), Err(E::StaleNode));
        assert_eq!(e.apply_library_action(A::Rename { id: second, name: "x".repeat(MAX_LIBRARY_NAME_BYTES + 1) }, 6), Err(E::InvalidName));
        assert!(!e.apply_library_action(A::Rename { id: second, name: "Second".into() }, 6).unwrap().changed);
        assert!(!e.apply_library_action(A::Move { id: second, parent: Some(section), placement: P::End }, 6).unwrap().changed);
        assert!(e.apply_library_action(A::SelectPage { id: first }, 7).unwrap().changed, "persisted selection was absent");
        assert!(!e.apply_library_action(A::SelectPage { id: first }, 7).unwrap().changed);
        let lost = stroke(&mut e, 70.0, 7);
        let gone = e.apply_library_action(A::SoftDelete { id: first }, 8).unwrap();
        assert_eq!((gone.affected, gone.page, e.page_id()), (vec![first], Some(second), Some(second)));
        assert_eq!(text(&path, &format!("SELECT value FROM setting WHERE key='{ACTIVE}'")), second.to_string());
        assert_eq!(e.library_snapshot(TRASH).unwrap().rows[0].id, first);
        assert_eq!(val(&path, &format!("SELECT page FROM item WHERE id={lost}")), first);
        assert!(e.apply_library_action(A::SoftDelete { id: new_book }, 9).unwrap().changed);
        assert_eq!(e.page_id(), Some(second));
        assert_eq!(e.apply_library_action(A::SoftDelete { id: original }, 10), Err(E::LastPage));
        assert!(e.apply_library_action(A::Restore { id: new_book }, 11).unwrap().changed);
        assert!(e.apply_library_action(A::Restore { id: first }, 11).unwrap().changed);
        assert_eq!(nodes(&e, Some(section)), [first, second]);
        assert!(close(e, 12).clean());
        let e = Editor::open(&path, 13).unwrap();
        assert_eq!(e.page_id(), Some(second), "persisted selection wins over the newly first page");
        assert!(close(e, 14).clean());
        exec(&path, &format!("UPDATE setting SET value='not a page' WHERE key='{ACTIVE}'"));
        let mut e = Editor::open(&path, 15).unwrap();
        assert_eq!(e.page_id(), Some(third));
        assert_eq!(text(&path, &format!("SELECT value FROM setting WHERE key='{ACTIVE}'")), "not a page");
        assert!(e.apply_library_action(A::SelectPage { id: third }, 16).unwrap().changed);
        assert!(close(e, 17).clean());
    }

    #[test]
    fn deletion_follows_the_open_group_then_sections_in_the_same_book() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (_, _, elsewhere) = starter(&e);
        let book = create(&mut e, K::Notebook, None, "Current", P::End);
        let [left, middle, _empty, right] = ["Left", "Middle", "Empty", "Right"].map(|name|
            create(&mut e, K::Section, Some(book), name, P::End));
        let previous = create(&mut e, K::Page, Some(left), "Previous section", P::End);
        let [first, group, child, next, other] = ["First", "Group", "Child", "Next", "Other"].map(|name|
            create(&mut e, K::Page, Some(middle), name, P::End));
        let after = create(&mut e, K::Page, Some(right), "Next section", P::End);
        e.apply_library_action(A::Indent { id: child }, 6).unwrap();
        e.select_page(child, 7).unwrap();
        for (remove, expected) in [(other, child), (group, next), (next, first), (first, after),
                                   (middle, after), (right, previous), (left, elsewhere)] {
            assert_eq!(e.apply_library_action(A::SoftDelete { id: remove }, 8).unwrap().page, Some(expected));
            assert!(close(e, 9).clean());
            e = Editor::open(&path, 10).unwrap();
            assert_eq!(e.page_id(), Some(expected));
        }
        assert!(close(e, 11).clean());
    }

    #[test]
    fn deletion_rejects_an_unseen_better_section_before_committing() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (book, section, first) = starter(&e);
        let a = create(&mut e, K::Section, Some(book), "Next", P::End);
        let b = create(&mut e, K::Section, Some(book), "Last", P::End);
        create(&mut e, K::Page, Some(a), "A", P::End);
        create(&mut e, K::Page, Some(b), "B", P::End);
        exec(&path, &format!("UPDATE node SET pos=(SELECT (x.pos+y.pos)/2 FROM node x,node y WHERE x.id={section} AND y.id={a}) WHERE id={b}"));
        assert!(matches!(e.apply_library_action(A::SoftDelete { id: section }, 6), Err(E::Rejected(_))));
        assert_eq!(e.page_id(), Some(first));
        assert_eq!(val(&path, &format!("SELECT deleted IS NULL FROM node WHERE id={section}")), 1);
        assert!(close(e, 7).clean());
    }

    #[test]
    fn restore_keeps_a_page_in_its_original_book_when_an_empty_home_is_available() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (original, section, first) = starter(&e);
        let empty = create(&mut e, K::Section, Some(original), "Empty", P::End);
        let alternate = create(&mut e, K::Notebook, None, "Other book", P::End);
        let outside = create(&mut e, K::Section, Some(alternate), "Other section", P::End);
        let remaining = create(&mut e, K::Page, Some(outside), "Elsewhere", P::End);
        let ink = stroke(&mut e, 8.0, 5);
        assert_eq!(e.apply_library_action(A::SoftDelete { id: first }, 6).unwrap().page, Some(remaining));
        e.apply_library_action(A::SoftDelete { id: section }, 7).unwrap();
        assert_eq!(e.apply_library_action(A::Restore { id: first }, 8).unwrap().page, Some(remaining));
        let trash = e.library_snapshot(TRASH).unwrap();
        assert_eq!(trash.rows.iter().map(|n| n.id).collect::<Vec<_>>(), [section]);
        assert_eq!(nodes(&e, Some(empty)), [first]);
        e.select_page(first, 9).unwrap();
        assert_eq!(e.ink()[0].id, ink);
        assert!(close(e, 10).clean());
    }

    #[test]
    fn bounded_renumbering_refuses_large_tie_groups_and_clips_only_display_names() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (original, section, current) = starter(&e);
        let second = create(&mut e, K::Page, Some(section), "Second", P::End);
        assert!(close(e, 5).clean());
        let db = Db::open_existing(&path).unwrap();
        let long = format!("{}érest", "x".repeat(MAX_LIBRARY_NAME_BYTES - 1));
        db.run("UPDATE node SET name=? WHERE id=?", &[long.as_str().into(), original.into()]).unwrap();
        db.run("UPDATE node SET pos=0 WHERE parent=?", &[section.into()]).unwrap();
        db.exec("WITH RECURSIVE seq(id) AS (SELECT 4000 UNION ALL SELECT id+1 FROM seq WHERE id<4064)
            INSERT INTO node SELECT id,NULL,1,'tie',0,0,'aabbcc',50,50,NULL,'' FROM seq").unwrap();
        db.run("UPDATE node SET pos=0 WHERE id=?", &[original.into()]).unwrap();
        let mut e = Editor::open(&path, 6).unwrap();
        let root = e.library_snapshot(ROOT).unwrap();
        assert_eq!(root.rows.len(), MAX_LIBRARY_ROWS);
        assert_eq!(root.next_offset, Some(MAX_LIBRARY_ROWS));
        assert_eq!(root.rows[0].id, original);
        assert!(root.rows[0].name_truncated);
        assert_eq!(root.rows[0].name.len(), MAX_LIBRARY_NAME_BYTES - 1);
        assert_eq!(e.apply_library_action(A::Create { kind: K::Notebook, parent: None,
            name: "Can't make room".into(), placement: P::Before(4000) }, 7), Err(E::Budget));
        assert_eq!(e.library_snapshot(ROOT).unwrap(), root);
        let insert = create(&mut e, K::Page, Some(section), "Fits", P::Before(second));
        assert_eq!(nodes(&e, Some(section)), [current, insert, second]);
        assert_eq!(text(&path, &format!("SELECT name FROM node WHERE id={original}")), long);
        assert!(close(e, 8).clean());
    }

    #[test]
    fn v4_restore_of_separately_deleted_ancestors_and_page_keeps_original_ink() {
        let t = Temp::new();
        let path = t.path();
        // Make a synthetic V4-style library with only the old schema and old-format writes.
        let (store, _) = Store::open(&path, || {}).unwrap();
        store.close().unwrap();
        let db = Db::open_existing(&path).unwrap();
        db.exec("INSERT INTO node VALUES
            (11,NULL,1,'Original book',0,0,'AABBCC',101,111,701,'book=untouched'),
            (12,11,2,'Original section',0,0,'AABBCC',102,112,702,'section=untouched'),
            (13,12,3,'Original page',0,0,'AABBCC',103,113,703,'later=opaque');
            INSERT INTO setting VALUES('legacy_setting','preserve')").unwrap();
        let bytes = nightink::model::encode_ink(&payload(7.5));
        db.run("INSERT INTO item VALUES(71,13,1,7,0,0,100,150,0,NULL,200,?)", &[bytes.as_slice().into()]).unwrap();
        let check_raw = || {
            let mut r = db.prepare("SELECT id,page,z,modified,data FROM item").unwrap();
            assert!(r.next().unwrap());
            assert_eq!((r.int(0), r.int(1), r.int(2), r.int(3)), (71, 13, 7, 200));
            assert_eq!(r.blob(4), bytes);
            assert!(!r.next().unwrap());
        };
        let no_active = || assert_eq!(db.int("SELECT count(*) FROM setting WHERE key=?", &[ACTIVE.into()]).unwrap(), Some(0));
        let e = Editor::open(&path, 0).unwrap();
        assert_eq!(e.page_id(), None);
        assert!(!e.opened().starter_created);
        assert_eq!(e.library_snapshot(TRASH).unwrap().rows.iter().map(|n| n.id).collect::<Vec<_>>(), [13, 12, 11]);
        no_active();
        assert!(close(e, 1).clean());
        let mut e = Editor::open(&path, 2).unwrap();
        let book = e.apply_library_action(A::Restore { id: 11 }, 3).unwrap();
        assert_eq!((book.changed, book.affected, book.page), (true, vec![11], None));
        no_active();
        let created = create(&mut e, K::Section, Some(11), "Another empty section", P::End);
        assert_ne!(created, 12);
        assert_eq!(e.page_id(), None);
        no_active();
        let section = e.apply_library_action(A::Restore { id: 12 }, 4).unwrap();
        assert_eq!((section.affected, section.page), (vec![12], None));
        no_active();
        assert!(e.ink().is_empty());
        let page = e.apply_library_action(A::Restore { id: 13 }, 5).unwrap();
        assert_eq!((page.affected, page.page, e.page_id()), (vec![13], Some(13), Some(13)));
        assert_eq!(e.ink().iter().map(|i| (i.id, i.z)).collect::<Vec<_>>(), [(71, 7)]);
        assert_eq!(text(&path, &format!("SELECT value FROM setting WHERE key='{ACTIVE}'")), "13");
        assert_eq!(e.apply_library_action(A::SoftDelete { id: 11 }, 6), Err(E::LastPage));
        check_raw();
        assert_eq!(text(&path, "SELECT style FROM node WHERE id=13"), "later=opaque");
        assert_eq!(text(&path, "SELECT value FROM setting WHERE key='legacy_setting'"), "preserve");
        assert!(close(e, 7).clean());
        let e = Editor::open(&path, 8).unwrap();
        assert_eq!(e.page_id(), Some(13));
        assert_eq!(e.ink()[0].id, 71);
        check_raw();
        assert!(close(e, 9).clean());
    }

    #[test]
    fn stale_pageless_view_cannot_authorize_a_recovery_step() {
        let t = Temp::new();
        let path = t.path();
        let e = Editor::open(&path, 0).unwrap();
        let (_, _, first) = starter(&e);
        assert!(close(e, 1).clean());
        exec(&path, &format!("UPDATE node SET deleted=200 WHERE id={first}"));
        let mut e = Editor::open(&path, 2).unwrap();
        assert_eq!(e.page_id(), None);
        // A noncooperating fixture restores a living page behind the in-memory view.
        exec(&path, &format!("UPDATE node SET deleted=NULL WHERE id={first}"));
        let attempt = e.apply_library_action(A::Create { kind: K::Notebook, parent: None,
            name: "Stale precondition".into(), placement: P::End }, 3);
        assert!(matches!(attempt, Err(E::Rejected(_))));
        assert_eq!(e.page_id(), None);
        assert_eq!(val(&path, "SELECT count(*) FROM node"), 3);
        assert_eq!(val(&path, &format!("SELECT count(*) FROM setting WHERE key='{ACTIVE}'")), 0);
        assert!(close(e, 4).clean());
    }

    #[test]
    fn growth_never_strands_a_scope_at_the_sibling_cap() {
        const CAP: i64 = 4096;
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (book, target, first) = starter(&e);
        let from = create(&mut e, K::Section, Some(book), "Move from", P::End);
        let dead_home = create(&mut e, K::Section, Some(book), "Dead home", P::End);
        assert!(close(e, 1).clean());
        let db = Db::open_existing(&path).unwrap();
        let seed = |id: Id, parent: Id, pos: f64, level: i64, deleted: Option<i64>| db.run(
            "INSERT INTO node VALUES(?,?,3,'fixture',?,?,'AABBCC',1,1,?,'')",
            &[id.into(), parent.into(), pos.into(), level.into(), deleted.into()]).unwrap();
        const LOW: Id = 20_000;
        db.run("WITH RECURSIVE seq(id) AS (SELECT ? UNION ALL SELECT id+1 FROM seq WHERE id<?)
            INSERT INTO node SELECT id,?,3,'fixture',id,0,'aabbcc',50,50,NULL,'' FROM seq",
            &[LOW.into(), (LOW+CAP-3).into(), target.into()]).unwrap();
        seed(4000, target, 40_000.0, 0, Some(45));
        seed(4001, dead_home, 40_001.0, 0, Some(46));
        seed(4002, from, 40_002.0, 0, None);
        seed(4003, from, 40_003.0, 1, None);
        db.run("UPDATE node SET deleted=60 WHERE id=?", &[dead_home.into()]).unwrap();
        let mut e = Editor::open(&path, 2).unwrap();
        let count = || db.int("SELECT count(*) FROM node WHERE parent=? AND deleted IS NULL", &[target.into()]).unwrap().unwrap();
        let row = |id: Id| {
            let mut q = db.prepare("SELECT parent,deleted,pos,modified FROM node WHERE id=?").unwrap();
            q.bind(&[id.into()]).unwrap();
            assert!(q.next().unwrap());
            (q.int(0), q.opt_int(1), q.real(2), q.int(3))
        };
        let create_action = || A::Create { kind: K::Page, parent: Some(target), name: "At cap".into(), placement: P::End };
        let cross = || A::Move { id: 4002, parent: Some(target), placement: P::End };
        assert_eq!(count(), CAP-1);
        let moving = [row(4002), row(4003)];
        assert_eq!(e.apply_library_action(cross(), 3), Err(E::Budget));
        assert_eq!([row(4002), row(4003)], moving);
        // Before the write, the Store also checks the actual group's count, not just the snapshot.
        seed(5000, target, 50_000.0, 0, None);
        assert!(matches!(e.apply_library_action(create_action(), 3), Err(E::Rejected(_))));
        assert_eq!(count(), CAP);
        db.exec("DELETE FROM node WHERE id=5000").unwrap();
        let created = e.apply_library_action(create_action(), 4).unwrap().created.unwrap();
        assert_eq!(count(), CAP);
        let old = [row(4000), row(4001), row(4002), row(4003)];
        assert_eq!(e.apply_library_action(create_action(), 5), Err(E::Budget));
        assert_eq!(e.apply_library_action(cross(), 5), Err(E::Budget));
        for id in [4000, 4001] { assert_eq!(e.apply_library_action(A::Restore { id }, 5), Err(E::Budget)); }
        assert_eq!([row(4000), row(4001), row(4002), row(4003)], old);
        assert_eq!(count(), CAP);
        assert!(e.apply_library_action(A::Move { id: first, parent: Some(target), placement: P::End }, 6).unwrap().changed);
        assert_eq!(count(), CAP);
        for (remove, revive) in [(created, 4000), (LOW, 4001)] {
            assert!(e.apply_library_action(A::SoftDelete { id: remove }, 7).unwrap().changed);
            assert_eq!(count(), CAP-1);
            assert!(e.apply_library_action(A::Restore { id: revive }, 8).unwrap().changed);
            assert_eq!(count(), CAP);
            assert_eq!(row(revive).0, target);
        }
        for id in [LOW+1, LOW+2] { e.apply_library_action(A::SoftDelete { id }, 9).unwrap(); }
        assert_eq!(count(), CAP-2);
        let moved = e.apply_library_action(cross(), 10).unwrap();
        assert_eq!(moved.affected, [4002, 4003]);
        assert_eq!([row(4002).0, row(4003).0], [target, target]);
        assert_eq!(count(), CAP);
        assert!(close(e, 11).clean());
        seed(5001, target, 50_001.0, 0, None);
        let mut e = Editor::open(&path, 12).unwrap();
        assert_eq!(count(), CAP+1);
        assert_eq!(e.apply_library_action(create_action(), 13), Err(E::Budget));
        assert_eq!(e.apply_library_action(A::Move { id: first, parent: Some(target), placement: P::End }, 13), Err(E::Budget));
        assert_eq!(e.apply_library_action(A::SoftDelete { id: first }, 13), Err(E::Budget));
        assert_eq!(count(), CAP+1);
        assert!(close(e, 14).clean());
    }

    #[test]
    fn metadata_keeps_original_ink_history_and_rebases_paper_only() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (_, section, first) = starter(&e);
        let second = create(&mut e, K::Page, Some(section), "Second", P::End);
        let id = stroke(&mut e, 32.0, 5);
        let old_style = e.paper().unwrap().encode();
        let replacement = if old_style.contains("lines=grid") { Lines::Blank } else { Lines::Grid };
        assert!(e.set_lines(replacement, 6).unwrap());
        let new_style = e.paper().unwrap().encode();
        e.apply_library_action(A::Rename { id: first, name: "Renamed".into() }, 7).unwrap();
        e.apply_library_action(A::Move { id: first, parent: Some(section), placement: P::End }, 7).unwrap();
        assert_eq!(nodes(&e, Some(section)), [second, first]);
        assert!(e.undo(8).unwrap());
        assert_eq!(e.paper().unwrap().encode(), old_style);
        assert!(e.redo(8).unwrap());
        assert_eq!(e.paper().unwrap().encode(), new_style);
        assert!(e.undo(8).unwrap());
        e.apply_library_action(A::SelectPage { id: second }, 9).unwrap();
        assert!(!e.can_undo() && !e.can_redo());
        assert!(!e.undo(9).unwrap() && !e.redo(9).unwrap());
        assert_eq!(val(&path, &format!("SELECT page FROM item WHERE id={id}")), first);
        e.select_page(first, 9).unwrap();
        assert!(e.undo(9).unwrap());
        assert_eq!(e.flush(9).unverified_ink, 0);
        assert!(e.ink().is_empty());
        assert_eq!(val(&path, &format!("SELECT count(*) FROM item WHERE id={id}")), 0);
        assert!(e.redo(10).unwrap());
        assert_eq!(e.flush(10).unverified_ink, 0);
        assert_eq!(val(&path, &format!("SELECT page FROM item WHERE id={id}")), first);
        e.apply_library_action(A::SoftDelete { id: first }, 11).unwrap();
        assert!(!e.can_undo() && !e.can_redo());
        assert_eq!(e.page_id(), Some(second));
        assert!(!e.undo(12).unwrap());
        assert!(!e.redo(12).unwrap());
        assert_eq!(val(&path, &format!("SELECT page FROM item WHERE id={id}")), first);
        e.apply_library_action(A::Restore { id: first }, 13).unwrap();
        assert!(!e.can_undo() && !e.can_redo());
        e.select_page(first, 13).unwrap();
        assert!(e.can_undo() && e.can_redo());
        assert!(e.redo(14).unwrap());
        assert_eq!(e.flush(14).waiting_ops, 0);
        assert_eq!(nodes(&e, Some(section)), [second, first]);
        assert_eq!(text(&path, &format!("SELECT name FROM node WHERE id={first}")), "Renamed");
        assert_eq!(text(&path, &format!("SELECT style FROM node WHERE id={first}")), new_style);
        e.apply_library_action(A::SelectPage { id: first }, 15).unwrap();
        assert_eq!(e.ink()[0].id, id);
        assert!(close(e, 16).clean());
    }

    #[test]
    fn refusal_and_busy_never_publish_or_requeue_a_compound_action() {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (_, section, first) = starter(&e);
        let next = create(&mut e, K::Page, Some(section), "Next", P::End);
        let verified = stroke(&mut e, 71.0, 5);
        // Force failure after the tombstone but before the matching active setting write.
        exec(&path, &format!("CREATE TRIGGER reject_active BEFORE INSERT ON setting WHEN NEW.key='{ACTIVE}' \
            BEGIN SELECT RAISE(FAIL,'synthetic active write refusal'); END"));
        let try_remove = |e: &mut Editor| e.apply_library_action(A::SoftDelete { id: first }, 6);
        assert!(matches!(try_remove(&mut e), Err(E::Rejected(_))));
        assert_eq!(val(&path, &format!("SELECT deleted IS NULL FROM node WHERE id={first}")), 1);
        assert_eq!(e.page_id(), Some(first));
        assert_eq!(e.ink()[0].id, verified);
        assert!(e.library_snapshot(TRASH).unwrap().rows.is_empty());
        assert_eq!(e.reconcile_library_action(), Err(E::NoUncertainAction));
        exec(&path, "DROP TRIGGER reject_active");
        let lock = Db::open_existing(&path).unwrap();
        lock.exec("BEGIN IMMEDIATE").unwrap();
        assert!(matches!(try_remove(&mut e), Err(E::Busy(_))));
        assert_eq!(e.page_id(), Some(first));
        lock.exec("ROLLBACK").unwrap();
        assert_eq!(e.flush(10).waiting_ops, 0);
        assert_eq!(val(&path, &format!("SELECT deleted IS NULL FROM node WHERE id={first}")), 1);
        assert_eq!(try_remove(&mut e).unwrap().page, Some(next));
        assert!(close(e, 11).clean());
    }
}

#[test]
fn split_erase_is_atomic_and_restores_exact_ink_and_order() {
    use nightink::page_edit::PageEdit;
    fn contents(e: &Editor) -> Vec<(Id, i64, Stroke)> {
        e.ink().iter().map(|i| (i.id, i.z, i.stroke.clone())).collect()
    }
    let t = Temp::new();
    let path = t.path();
    let mut e = Editor::open(&path, 0).unwrap();
    let first = e.reserve_contact(1, 1).unwrap();
    let mut line = payload(0.0);
    line.samples = (0..=20).map(|i| point(5.0 * i as f32, 30.0)).collect();
    e.accept_stroke(first, line, 2).unwrap();
    e.flush(3);
    let untouched = stroke(&mut e, 40.0, 4);
    let bytes = || text(&path, &format!("SELECT hex(data) || ':' || z || ':' || modified FROM item WHERE id={untouched}"));
    let original = contents(&e);
    let original_bytes = bytes();
    let erase = || PageEdit::Erase { path: vec![(25., 15.), (25., 50.), (75., 50.), (75., 15.)], radius_pt: 6., whole: false };
    // Fail on a new fragment, after the first piece would have replaced the original row.
    exec(&path, &format!("CREATE TRIGGER reject_piece BEFORE INSERT ON item WHEN NEW.id > {untouched} BEGIN SELECT RAISE(ABORT,'no space'); END;"));
    assert_eq!(e.page_edit(erase(), 5, |_| true), Err(EditError::SaveBlocked));
    assert_eq!(contents(&e), original);
    assert_eq!(val(&path, "SELECT count(*) FROM item"), 2);
    assert_eq!(text(&path, &format!("SELECT hex(data) FROM item WHERE id={}", first.id())),
        nightink::model::encode_ink(&original[0].2).iter().map(|b| format!("{b:02X}")).collect::<String>());
    exec(&path, "DROP TRIGGER reject_piece");
    assert_eq!(e.page_edit(erase(), 6, |_| true), Ok((true, vec![])));
    let cut = contents(&e);
    assert_eq!(cut.len(), 4);
    assert_eq!(cut[0].0, first.id());
    assert!(cut[..3].iter().all(|(_, z, line)| *z == first.z() && line.samples.iter().all(|p| {
        (p.x-25.).abs() >= 6. && (p.x-75.).abs() >= 6.
    })));
    assert_eq!(cut[3], original[1]);
    assert!(e.undo(7).unwrap());
    assert_eq!(contents(&e), original);
    assert!(e.redo(8).unwrap());
    assert_eq!(contents(&e), cut);
    assert_eq!(bytes(), original_bytes);
    let last = stroke(&mut e, 92., 9);
    assert!(last > cut[2].0);
    let saved = contents(&e);
    assert_eq!(&saved[..4], cut.as_slice());
    assert!(close(e, 10).clean());
    let opened = Editor::open(&path, 11).unwrap();
    assert_eq!(contents(&opened), saved);
    assert_eq!(bytes(), original_bytes);
    assert!(close(opened, 12).clean());
}

#[test]
fn erasing_right_after_a_paper_change_saves_both() {
    use nightink::page_edit::PageEdit;
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let id = stroke(&mut e, 40.0, 1);
    assert!(e.set_lines(Lines::Grid, 100).unwrap());
    let erase = PageEdit::Delete { ids: vec![id] };
    assert!(e.page_edit(erase, 101, |_| true).unwrap().0);
    assert!(e.ink().is_empty());
    assert!(e.undo(102).unwrap());
    assert_eq!(e.ink().len(), 1);
    assert!(close(e, 103).clean());
    let opened = Editor::open(&t.path(), 104).unwrap();
    assert_eq!(opened.ink().len(), 1);
    assert_eq!(opened.paper().unwrap().look().lines, Lines::Grid);
    assert!(close(opened, 105).clean());
}

#[test]
fn selection_edits_preserve_ids_and_paste_in_original_stacking_order() {
    use nightink::page_edit::PageEdit::*;
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let a = stroke(&mut e, 10., 1);
    let b = stroke(&mut e, 50., 2);
    assert!(!e.page_edit(Remember { ids: vec![b, a] }, 3, |_| unreachable!()).unwrap().0);
    let (_, ids) = e.page_edit(Paste { dx: 4., dy: 5. }, 3, |_| true).unwrap();
    assert_eq!(e.ink().iter().map(|i| i.id).collect::<Vec<_>>(), [a, b, ids[0], ids[1]]);
    assert_eq!(e.ink()[2].stroke.samples[0].x, 14.);
    e.page_edit(Transform { ids: ids.clone(), by: nightink::model::Xform::shift(2., 1.) }, 4, |_| true).unwrap();
    e.page_edit(Recolor { ids: ids.clone(), color: [3, 5, 7] }, 5, |_| true).unwrap();
    assert_eq!(e.ink()[2].stroke.samples[0].x, 16.);
    assert_eq!(e.ink()[3].stroke.color, [3, 5, 7]);
    assert!(e.page_edit(Delete { ids: vec![ids[0], -1] }, 6, |_| true).is_err());
    assert_eq!(e.ink().len(), 4);
    e.page_edit(Delete { ids }, 7, |_| true).unwrap();
    assert_eq!(e.ink().iter().map(|i| i.id).collect::<Vec<_>>(), [a, b]);
    assert!(close(e, 8).clean());
}

#[test]
fn equal_stack_tops_exhaust_until_the_last_is_removed_even_after_replay() {
    use nightink::page_edit::PageEdit;
    let t = Temp::new();
    let path = t.path();
    let mut e = Editor::open(&path, 1).unwrap();
    let a = stroke(&mut e, 10., 2);
    let b = stroke(&mut e, 20., 3);
    let c = stroke(&mut e, 30., 4);
    assert!(close(e, 5).clean());
    exec(&path, &format!("UPDATE item SET z=CASE WHEN id={a} THEN -7 ELSE {} END", i64::MAX));
    let mut e = Editor::open(&path, 6).unwrap();
    assert_eq!(e.reserve_contact(1, 7), Err(EditError::ZOrderExhausted));
    e.page_edit(PageEdit::Delete { ids: vec![c] }, 8, |_| true).unwrap();
    assert_eq!(e.reserve_contact(2, 9), Err(EditError::ZOrderExhausted));
    e.page_edit(PageEdit::Delete { ids: vec![b] }, 10, |_| true).unwrap();
    let token = e.reserve_contact(3, 11).unwrap();
    assert_eq!(token.z(), 1);
    e.discard_contact(token).unwrap();
    assert!(e.undo(12).unwrap());
    assert_eq!(e.flush(13).waiting_ops, 0);
    assert_eq!(e.reserve_contact(4, 14), Err(EditError::ZOrderExhausted));
    assert!(e.redo(15).unwrap());
    assert_eq!(e.flush(16).waiting_ops, 0);
    let token = accepted(&mut e, 40., 17);
    assert_eq!(token.z(), 1);
    assert_eq!(e.flush(18).waiting_ops, 0);
    assert!(close(e, 19).clean());
    assert_eq!(val(&path, &format!("SELECT z FROM item WHERE id={}", token.id())), 1);
}

#[test]
fn rejected_selection_preview_keeps_the_cut_and_does_not_consume_ids_or_z() {
    use nightink::page_edit::PageEdit::*;
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 1).unwrap();
    let a = stroke(&mut e, 10., 2);
    let b = stroke(&mut e, 20., 3);
    assert!(!e.page_edit(Cut { ids: vec![a] }, 4, |_| unreachable!()).unwrap().0);
    assert_eq!(e.page_edit(Remember { ids: vec![b, b] }, 5, |_| unreachable!()), Err(EditError::InvalidInk));
    let mut proposed = None;
    let refused = e.page_edit(Paste { dx: 4., dy: 400. }, 6, |preview| {
        assert_eq!(preview.items.len(), 3);
        assert!(preview.items.contains_key(&a) && preview.items.contains_key(&b));
        let copy = preview.items.values().find(|i| i.z == 3).unwrap();
        assert_eq!(preview.near(copy.bounds).map(|i| i.id).collect::<Vec<_>>(), [copy.id]);
        proposed = Some(copy.id);
        false
    });
    assert_eq!(refused, Err(EditError::InvalidInk));
    assert_eq!(e.ink().iter().map(|i| (i.id, i.z)).collect::<Vec<_>>(), [(a, 1), (b, 2)]);
    let (_, pasted) = e.page_edit(Paste { dx: 1., dy: 400. }, 7, |preview| {
        // Admission precedes the second, guarded transaction removing the cut source.
        preview.items.len() == 3 && preview.items.contains_key(&a)
    }).unwrap();
    assert_eq!(pasted, [proposed.unwrap()]);
    assert_eq!(e.ink().iter().map(|i| (i.id, i.z)).collect::<Vec<_>>(), [(b, 2), (pasted[0], 3)]);
    assert!(close(e, 8).clean());
}

#[test]
fn new_papers_undo_without_touching_ink_and_reopen() {
    use nightink::page::{PaperChoice, Spacing};
    for kind in [Lines::Dotted, Lines::Keywords, Lines::Columns, Lines::Checklist] {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let id = stroke(&mut e, 40., 1);
        let ink = || text(&path, "SELECT hex(data) FROM item");
        let before = ink();
        let initial = e.paper().unwrap().encode();
        let choice = PaperChoice { lines: kind, spacing: Some(Spacing::Wide) };
        assert!(e.set_paper(choice, 2).unwrap());
        assert!(!e.set_paper(choice, 3).unwrap());
        assert!(e.undo(4).unwrap());
        assert_eq!(e.paper().unwrap().encode(), initial);
        assert!(e.redo(5).unwrap());
        assert!(close(e, 6).clean());
        let e = Editor::open(&path, 7).unwrap();
        let look = e.paper().unwrap().look();
        assert_eq!((look.lines, look.spacing), (kind, 42.));
        assert_eq!(e.ink().iter().map(|i| i.id).collect::<Vec<_>>(), [id]);
        assert_eq!(ink(), before);
        assert!(close(e, 8).clean());
    }
}

#[test]
fn new_study_pages_and_subpages_inherit_paper_not_ink() {
    use nightink::library::LibraryAction;
    for kind in [Lines::Dotted, Lines::Keywords, Lines::Columns, Lines::Checklist] {
        let t = Temp::new();
        let mut editor = Editor::open(&t.path(), 0).unwrap();
        let parent = editor.page_id().unwrap();
        let id = stroke(&mut editor, 40., 1);
        assert!(editor.set_lines(kind, 2).unwrap());
        assert_eq!(editor.flush(3).waiting_ops, 0);
        let original = editor.paper().unwrap().encode();
        for action in [LibraryAction::NewPage, LibraryAction::NewSubpage { parent }] {
            let new = editor.apply_library_action(action, 4).unwrap().created.unwrap();
            assert_eq!(editor.page_id(), Some(new));
            assert_eq!(editor.paper().unwrap().encode(), original);
            assert!(editor.ink().is_empty());
            editor.select_page(parent, 5).unwrap();
            assert_eq!(editor.ink()[0].id, id);
        }
        assert!(close(editor, 6).clean());
    }
}
