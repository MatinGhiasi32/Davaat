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
