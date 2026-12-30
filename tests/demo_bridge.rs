//! Real local synthetic SQLite through the same asynchronous portable owner seam.
use nightink::demo_bridge::*;
use nightink::demo_view::{Error as ViewError, Progress, ViewSample, Viewport};
use nightink::editor::{CloseOutcome, Editor};
use nightink::ink::{Sample, Stroke};
use nightink::model::{encode_ink, Id, Item};
use nightink::sqlite::Db;
use nightink::store::Op;
use nightink::tool::PenButtons;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
#[path = "demo_bridge/import_colors.rs"]
mod import_colors;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let p = std::env::temp_dir().join(format!(
                "nightink-demo-bridge-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&p) {
                Ok(()) => return Self(p),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("synthetic bridge fixture: {e}"),
            }
        }
    }
    fn file(&self) -> PathBuf {
        self.0.join("demo.db")
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn next(bridge: &mut Bridge) -> Update {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match bridge.poll() {
            Update::Idle => {
                assert!(Instant::now() < deadline, "owner reply deadline");
                std::thread::sleep(Duration::from_millis(1));
            }
            update => return update,
        }
    }
}
fn start(path: &Path) -> (Bridge, Supervisor, Opened) {
    let (mut bridge, owner) = launch(path.to_owned(), 0).unwrap();
    let Update::Open(Ok(opened)) = next(&mut bridge) else {
        panic!("open did not succeed")
    };
    (bridge, owner, opened)
}
fn spec(y: f64) -> ViewSpec {
    ViewSpec {
        viewport: Viewport::new(1.0, y).unwrap(),
        width: 100,
        height: 100,
    }
}
fn frame(bridge: &mut Bridge, y: f64, now: i64) -> FrameTag {
    let tag = bridge.want_view(spec(y)).unwrap();
    bridge.try_snapshot(now).unwrap();
    assert!(matches!(next(bridge), Update::FrameReady(t) if t == tag));
    bridge.mark_presented(tag).unwrap();
    tag
}
fn sample(x: f64, y: f64) -> ViewSample {
    ViewSample {
        x,
        y,
        pressure: 0.451_23,
    }
}
fn buttons() -> PenButtons {
    PenButtons::default()
}
fn reserve(bridge: &mut Bridge, tag: FrameTag, now: i64) -> ContactKey {
    let key = bridge.try_reserve(tag, 7, now).unwrap();
    assert!(matches!(next(bridge), Update::Reserved(k, Ok(())) if k == key));
    key
}
fn lift(bridge: &mut Bridge, key: ContactKey, x: f64) -> Stroke {
    assert_eq!(
        bridge.begin(sample(x, 30.0), buttons(), 1.0).unwrap(),
        Progress::Draft
    );
    assert_eq!(
        bridge.update(sample(x + 5.2, 34.0), buttons(), 2.0).unwrap(),
        Progress::Draft
    );
    assert_eq!(bridge.finish(buttons(), 3.0).unwrap(), LiftResult::Held);
    let (got, stroke) = bridge.held_ink().unwrap();
    assert_eq!(got, key);
    stroke.clone()
}
fn adopt(bridge: &mut Bridge, key: ContactKey, now: i64) {
    bridge.try_adopt(now).unwrap();
    assert_eq!(bridge.try_adopt(now), Err(TryError::Full));
    assert!(matches!(next(bridge), Update::Ink(InkReceipt { key: k, phase: SavePhase::Adopted }) if k == key));
    assert_eq!(bridge.try_adopt(now), Err(TryError::WrongPhase));
}
fn status(bridge: &mut Bridge, now: i64) -> Status {
    bridge.try_status(now).unwrap();
    let Update::Status(s) = next(bridge) else {
        panic!("status reply expected")
    };
    s
}
fn expect_ink(bridge: &mut Bridge, key: ContactKey, phase: SavePhase, now: i64) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let s = status(bridge, now);
        if let Some(ack) = s.ink {
            assert_eq!(ack.key, key);
            if ack.phase == phase {
                return;
            }
            assert!(
                matches!(ack.phase, SavePhase::Pending | SavePhase::Adopted),
                "unexpected ink outcome: {s:?}"
            );
        }
        assert!(Instant::now() < deadline, "ink proof deadline");
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn history(bridge: &mut Bridge, direction: Direction, now: i64) {
    let key = bridge.try_history(direction, now).unwrap();
    assert!(matches!(next(bridge), Update::History(k, Ok(true)) if k == key));
    bridge.drive(now + 600, true);
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let s = status(bridge, now + 600);
        if s.history
            == Some(HistoryReceipt {
                key,
                phase: SavePhase::Durable,
            })
        {
            break;
        }
        assert!(Instant::now() < deadline, "history proof deadline: {s:?}");
    }
}
fn clean_close(mut bridge: Bridge, owner: Supervisor, now: i64) {
    bridge.try_close(now).unwrap();
    assert!(matches!(next(&mut bridge), Update::Quit(Quit::Clean)));
    match owner.join().unwrap() {
        OwnerExit::Closed {
            cause: ExitCause::RequestedClose,
            recovery,
            contact: None,
        } => assert!(recovery.clean()),
        _ => panic!("verified owner close expected"),
    }
}
fn count(path: &Path, table: &str) -> i64 {
    Db::open_existing(path)
        .unwrap()
        .int(&format!("SELECT count(*) FROM {table}"), &[])
        .unwrap()
        .unwrap()
}

#[test]
fn actual_ink_autosave_undo_redo_and_reopen_use_the_original_editor() {
    let t = Temp::new();
    let path = t.file();
    let (mut bridge, owner, opened) = start(&path);
    assert!(opened.created);
    let first = frame(&mut bridge, 0.0, 0);
    assert_eq!(bridge.frame().unwrap().paper.paper, [32, 31, 30]);
    let key = reserve(&mut bridge, first, 1);
    let whole = lift(&mut bridge, key, 18.5);
    assert_eq!(count(&path, "item"), 0);
    assert_eq!(count(&path, "draft"), 0);
    adopt(&mut bridge, key, 3);
    assert_eq!(bridge.try_reserve(first, 8, 4), Err(TryError::Busy));
    bridge.drive(603, false);
    expect_ink(&mut bridge, key, SavePhase::Durable, 603);
    assert!(bridge.held_ink().is_none());
    assert_eq!(bridge.try_reserve(first, 8, 605), Err(TryError::Stale));
    frame(&mut bridge, 0.0, 605);
    let saved = &bridge.frame().unwrap().ink[0];
    let (id, z) = (saved.id(), saved.z());
    let canonical = Item::ink(id, z, whole);
    assert_eq!(saved.stroke(), canonical.stroke().unwrap());
    history(&mut bridge, Direction::Undo, 610);
    frame(&mut bridge, 0.0, 1211);
    assert!(bridge.frame().unwrap().ink.is_empty());
    assert_eq!(count(&path, "item"), 0);
    history(&mut bridge, Direction::Redo, 1212);
    frame(&mut bridge, 0.0, 1813);
    assert_eq!(
        (
            bridge.frame().unwrap().ink[0].id(),
            bridge.frame().unwrap().ink[0].z()
        ),
        (id, z)
    );
    clean_close(bridge, owner, 1814);

    let (mut reopened, owner, again) = start(&path);
    assert_ne!(again.scope.opening, opened.scope.opening);
    assert_eq!(again.scope.page, opened.scope.page);
    assert!(!again.created && !again.recovered_stroke);
    let current = frame(&mut reopened, 0.0, 0);
    assert_eq!(reopened.try_reserve(first, 7, 1), Err(TryError::Stale));
    assert_eq!(
        reopened.frame().unwrap().ink[0].stroke(),
        canonical.stroke().unwrap()
    );
    let token = reserve(&mut reopened, current, 1);
    assert_ne!(token, key);
    reopened.try_cancel(2).unwrap();
    assert!(matches!(next(&mut reopened), Update::Discarded(k, Ok(())) if k == token));
    clean_close(reopened, owner, 3);
}

#[test]
fn close_while_an_adopted_lift_is_pending_still_checks_the_live_store() {
    let t = Temp::new();
    let path = t.file();
    let (mut bridge, owner, _) = start(&path);
    let tag = frame(&mut bridge, 0.0, 0);
    let key = reserve(&mut bridge, tag, 1);
    let whole = lift(&mut bridge, key, 12.0);
    assert_eq!(
        bridge.try_close(2),
        Err(TryError::ContactActive),
        "unadopted ink cannot vanish on quit"
    );
    adopt(&mut bridge, key, 2);
    clean_close(bridge, owner, 3);
    let editor = Editor::open(&path, 4).unwrap();
    let ink = editor.ink();
    assert_eq!(ink.len(), 1);
    assert_eq!(
        ink[0].stroke,
        Item::ink(ink[0].id, ink[0].z, whole).stroke().unwrap()
    );
    assert!(matches!(editor.close(4), CloseOutcome::Closed(r) if r.clean()));
}

fn rejected_on_disk(mismatch: bool) {
    let t = Temp::new();
    let path = t.file();
    let (mut bridge, owner, _) = start(&path);
    let tag = frame(&mut bridge, 0.0, 0);
    let key = reserve(&mut bridge, tag, 1);
    let whole = lift(&mut bridge, key, 21.0);
    let db = Db::open_existing(&path).unwrap();
    let sql = if mismatch {
        "CREATE TRIGGER alter_ink AFTER INSERT ON item BEGIN UPDATE item SET z=z+7 WHERE id=NEW.id; END;"
    } else {
        "CREATE TABLE fixture_failure(v INTEGER NOT NULL); CREATE TRIGGER alter_ink BEFORE INSERT ON item BEGIN INSERT INTO fixture_failure VALUES(NULL); END;"
    };
    db.exec(sql).unwrap();
    adopt(&mut bridge, key, 2);
    bridge.drive(603, true);
    expect_ink(
        &mut bridge,
        key,
        if mismatch {
            SavePhase::Uncertain
        } else {
            SavePhase::Refused
        },
        603,
    );
    assert_eq!(bridge.held_ink().unwrap().1, &whole);
    assert_eq!(bridge.try_history(Direction::Undo, 604), Err(TryError::Busy));
    bridge.try_close(604).unwrap();
    assert!(matches!(next(&mut bridge), Update::Quit(Quit::NeedsOwner)));
    let OwnerExit::Closed {
        recovery,
        contact: None,
        ..
    } = owner.join().unwrap()
    else {
        panic!("expected a reachable nonclean result")
    };
    assert!(!recovery.clean() && recovery.waiting.is_empty());
    let op = if mismatch {
        assert!(recovery.refused.is_empty() && recovery.uncertain.len() == 1);
        &recovery.uncertain[0]
    } else {
        assert!(recovery.uncertain.is_empty() && recovery.refused.len() == 1);
        &recovery.refused[0].op
    };
    let Op::PutItem { page, item } = op else {
        panic!("whole write expected")
    };
    assert_eq!(
        (*page, item.as_ref()),
        (tag.scope.page, &Item::ink(item.id, item.z, whole))
    );
    db.exec("DROP TRIGGER alter_ink").unwrap();
    drop(db);
    let editor = Editor::open(&path, 605).unwrap();
    assert!(!editor.opened().recovered_stroke);
    if mismatch {
        assert_eq!(editor.ink()[0].z, item.z + 7);
    } else {
        assert!(editor.ink().is_empty());
    }
    assert_eq!(count(&path, "draft"), 0);
    assert!(matches!(editor.close(606), CloseOutcome::Closed(r) if r.clean()));
}

#[test]
fn refused_whole_lift_has_exact_canonical_custody_and_no_replay() {
    rejected_on_disk(false);
}
#[test]
fn mismatched_durable_readback_is_uncertain_not_saved() {
    rejected_on_disk(true);
}

#[test]
fn invalid_lift_and_late_tool_retraction_stay_volatile_until_discard() {
    let t = Temp::new();
    let path = t.file();
    let (mut bridge, owner, _) = start(&path);
    for invalid in [true, false] {
        let tag = frame(&mut bridge, 0.0, 0);
        let key = reserve(&mut bridge, tag, 1);
        bridge.begin(sample(12.0, 20.0), buttons(), 1.0).unwrap();
        if invalid {
            let bad = ViewSample {
                pressure: f32::NAN,
                ..sample(16.0, 24.0)
            };
            assert_eq!(
                bridge.update(bad, buttons(), 2.0),
                Err(InputError::View(ViewError::InvalidPressure))
            );
            assert_eq!(
                bridge.finish(buttons(), 3.0),
                Err(InputError::View(ViewError::InvalidPressure))
            );
        } else {
            let eraser = PenButtons {
                eraser: true,
                ..buttons()
            };
            assert!(matches!(
                bridge.update(sample(16.0, 24.0), eraser, 2.0).unwrap(),
                Progress::Unsupported(_)
            ));
            assert!(bridge.draft().is_none());
            assert_eq!(bridge.try_close(2), Err(TryError::ContactActive));
            assert_eq!(
                bridge.finish(buttons(), 3.0).unwrap(),
                LiftResult::DiscardRequired
            );
        }
        assert!(bridge.held_ink().is_none());
        assert_eq!(bridge.try_adopt(4), Err(TryError::WrongPhase));
        bridge.drive(1000, true);
        assert_eq!(count(&path, "item"), 0);
        assert_eq!(count(&path, "draft"), 0);
        bridge.try_cancel(1001).unwrap();
        assert!(matches!(next(&mut bridge), Update::Discarded(k, Ok(())) if k == key));
    }
    clean_close(bridge, owner, 1002);
}

#[test]
fn dropped_endpoint_retains_an_unoffered_whole_lift_in_a_live_owner() {
    let t = Temp::new();
    let path = t.file();
    let (mut bridge, owner, _) = start(&path);
    let tag = frame(&mut bridge, 0.0, 0);
    let key = reserve(&mut bridge, tag, 1);
    let whole = lift(&mut bridge, key, 26.0);
    drop(bridge);
    let OwnerExit::Live {
        cause: ExitCause::EndpointLost,
        mut editor,
        contact: Some(contact),
    } = owner.join().unwrap()
    else {
        panic!("the real editor must survive endpoint loss")
    };
    assert_eq!(
        (contact.key, contact.custody, contact.whole()),
        (key, Custody::Unadopted, Some(&whole))
    );
    assert_eq!(count(&path, "item"), 0);
    editor.discard_contact(contact.token).unwrap();
    assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
    assert_eq!(
        contact.whole(),
        Some(&whole),
        "explicitly retained; never replayed"
    );
}

fn empty_fixture(path: &Path) -> Id {
    let editor = Editor::open(path, 0).unwrap();
    let page = editor.page_id().unwrap();
    assert!(matches!(editor.close(0), CloseOutcome::Closed(r) if r.clean()));
    page
}
fn fixture_item(db: &Db, page: Id, id: Id, z: i64, point: (f32, f32), n: usize) {
    let stroke = Stroke {
        color: [210, 220, 230],
        width_pt: 2.0,
        highlighter: false,
        samples: vec![
            Sample {
                x: point.0,
                y: point.1,
                p: 0.5
            };
            n
        ],
    };
    let i = Item::ink(id, z, stroke);
    let b = i.bounds;
    let data = encode_ink(i.stroke().unwrap());
    db.run(
        "INSERT INTO item VALUES(?,?,1,?,?,?,?,?,?,NULL,0,?)",
        &[
            id.into(),
            page.into(),
            z.into(),
            (b.x0 as f64).into(),
            (b.y0 as f64).into(),
            (b.x1 as f64).into(),
            (b.y1 as f64).into(),
            ((b.h() > 400.0) as i64).into(),
            data.as_slice().into(),
        ],
    )
    .unwrap();
}

#[test]
fn visible_query_uses_padding_z_order_and_retains_prior_frame_on_error() {
    let t = Temp::new();
    let path = t.file();
    let page = empty_fixture(&path);
    let db = Db::open_existing(&path).unwrap();
    fixture_item(&db, page, 91, 4, (12.0, 18.0), 2);
    fixture_item(&db, page, 90, 4, (15.0, 18.0), 2);
    fixture_item(&db, page, 93, -5, (102.5, 20.0), 1); // touches only padded x range
    fixture_item(&db, page, 94, 1, (12.0, 550.0), 2);
    db.exec(&format!(
        "INSERT INTO item VALUES(95,{page},89,6,8,210,22,242,0,NULL,0,x'FF');"
    ))
    .unwrap();
    drop(db);
    let (mut bridge, owner, _) = start(&path);
    let old = frame(&mut bridge, 0.0, 0);
    let got: Vec<_> = bridge
        .frame()
        .unwrap()
        .ink
        .iter()
        .map(|s| (s.z(), s.id()))
        .collect();
    assert_eq!(got, [(-5, 93), (4, 90), (4, 91)]);
    assert_eq!(
        bridge.want_view(ViewSpec {
            width: MAX_VIEW_SIDE + 1,
            ..spec(0.0)
        }),
        Err(TryError::Frame(FrameIssue::Size))
    );
    assert_eq!(bridge.frame().unwrap().tag, old);
    let bad = bridge.want_view(spec(200.0)).unwrap();
    bridge.try_snapshot(1).unwrap();
    assert!(matches!(next(&mut bridge), Update::FrameRejected(tag, FrameIssue::Unsupported(95)) if tag == bad));
    assert_eq!(bridge.frame().unwrap().tag, old);
    assert_eq!(bridge.mark_presented(old), Err(TryError::Stale));
    let _ = frame(&mut bridge, 500.0, 2);
    assert_eq!(bridge.frame().unwrap().ink[0].id(), 94);
    clean_close(bridge, owner, 3);
}

fn dense_case(strokes: usize, n: usize, expected: bool) {
    let t = Temp::new();
    let path = t.file();
    let page = empty_fixture(&path);
    let db = Db::open_existing(&path).unwrap();
    db.transaction(|db| {
        for i in 0..strokes {
            fixture_item(db, page, (i + 100) as i64, (i + 1) as i64, (18.0, 25.0), n);
        }
        Ok(())
    })
    .unwrap();
    drop(db);
    let (mut bridge, owner, _) = start(&path);
    let wanted = bridge.want_view(spec(0.0)).unwrap();
    bridge.try_snapshot(0).unwrap();
    if expected {
        assert!(matches!(next(&mut bridge), Update::FrameReady(t) if t == wanted));
        let frame = bridge.frame().unwrap();
        assert_eq!((frame.ink.len(), frame.samples), (strokes, strokes * n));
    } else {
        assert!(matches!(next(&mut bridge), Update::FrameRejected(t, FrameIssue::Density) if t == wanted));
        assert!(bridge.frame().is_none());
    }
    clean_close(bridge, owner, 1);
}

#[test]
fn exact_stroke_and_sample_limits_succeed_and_excess_is_never_truncated() {
    dense_case(MAX_VISIBLE_STROKES - 1, 1, true);
    dense_case(MAX_VISIBLE_STROKES, 50, true);
    dense_case(MAX_VISIBLE_STROKES, 1, true);
    dense_case(MAX_VISIBLE_STROKES + 1, 1, false);
    dense_case(
        MAX_VISIBLE_SAMPLES / MAX_VISIBLE_STROKE_SAMPLES,
        MAX_VISIBLE_STROKE_SAMPLES,
        true,
    );
    dense_case(
        MAX_VISIBLE_SAMPLES / MAX_VISIBLE_STROKE_SAMPLES + 1,
        MAX_VISIBLE_STROKE_SAMPLES,
        false,
    );
    dense_case(1, MAX_VISIBLE_STROKE_SAMPLES + 1, false);
}

#[test]
fn a_density_failure_can_come_from_index_work_even_with_no_visible_ink() {
    let t = Temp::new();
    let path = t.file();
    let page = empty_fixture(&path);
    let db = Db::open_existing(&path).unwrap();
    fixture_item(&db, page, 90, 1, (1000.0, 25.0), 1);
    db.exec(
        "WITH RECURSIVE seq(id) AS (SELECT 91 UNION ALL SELECT id+1 FROM seq WHERE id < 32858) \
        INSERT INTO item SELECT seq.id,item.page,item.kind,seq.id,x0,y0,x1,y1,tall,asset,modified,data \
        FROM seq CROSS JOIN item WHERE item.id=90;",
    )
    .unwrap();
    drop(db);
    let (mut bridge, owner, _) = start(&path);
    let tag = bridge.want_view(spec(0.0)).unwrap();
    bridge.try_snapshot(0).unwrap();
    assert!(matches!(next(&mut bridge), Update::FrameRejected(t, FrameIssue::Density) if t == tag));
    assert!(bridge.frame().is_none());
    clean_close(bridge, owner, 1);
}

#[test]
fn unlocatable_existing_data_rejects_the_frame_but_a_proved_healthy_page_is_reachable() {
    use nightink::library::{LibraryAction as A, LibraryKind, LibraryQuery as Q, Placement};
    let t = Temp::new();
    let path = t.file();
    let page = empty_fixture(&path);
    let section = Db::open_existing(&path).unwrap().int("SELECT parent FROM node WHERE id=?", &[page.into()]).unwrap();
    let mut editor = Editor::open(&path, 0).unwrap();
    let healthy = editor.apply_library_action(A::Create { kind: LibraryKind::Page, parent: section,
        name: "Healthy".into(), placement: Placement::End }, 1).unwrap().created.unwrap();
    assert!(matches!(editor.close(2), CloseOutcome::Closed(r) if r.clean()));
    let db = Db::open_existing(&path).unwrap();
    db.exec(&format!("INSERT INTO item VALUES(95,{page},89,6,40,29,30,22,0,NULL,0,x'FF');")).unwrap();
    fixture_item(&db, healthy, 96, 1, (20.0, 25.0), 2);
    drop(db);

    let (mut bridge, owner, _) = start(&path);
    let tag = bridge.want_view(spec(0.0)).unwrap();
    bridge.try_snapshot(0).unwrap();
    assert!(matches!(next(&mut bridge), Update::FrameRejected(t, FrameIssue::Unlocatable) if t == tag));
    assert!(bridge.frame().is_none());

    let children = Q::Children { parent: section, offset: 0, limit: 4 };
    let (rows, first) = control_query(&mut bridge, children);
    assert_eq!(rows.page, Some(page));
    assert!(rows.rows.iter().any(|r| r.id == healthy));
    let select = || A::SelectPage { id: healthy };
    assert_eq!(bridge.try_recovery_action(first, select(), 2), Err(TryError::Stale));
    bridge.mark_recovery_presented(first).unwrap();
    assert_eq!(bridge.try_reserve(tag, 1, 2), Err(TryError::Stale));
    assert!(bridge.try_history(Direction::Undo, 2).is_err());
    let key = bridge.try_recovery_action(first, A::SelectPage { id: healthy + 500 }, 2).unwrap();
    assert!(matches!(next(&mut bridge), Update::Library(r) if r.key == key && matches!(r.result, LibraryResult::Rejected(Reject::Stale))));
    assert_eq!(bridge.mark_recovery_presented(first), Err(TryError::Stale));

    let (_, proof) = control_query(&mut bridge, children);
    bridge.mark_recovery_presented(proof).unwrap();
    let key = bridge.try_recovery_action(proof, select(), 3).unwrap();
    assert!(matches!(next(&mut bridge), Update::Library(r) if r.key == key
        && matches!(&r.result, LibraryResult::Action(Ok(a)) if a.changed && a.page == Some(healthy))));
    assert_eq!(bridge.scope().unwrap().page, healthy);
    assert!(bridge.try_history(Direction::Undo, 4).is_err());
    let fresh = bridge.want_view(spec(0.0)).unwrap();
    bridge.try_snapshot(4).unwrap();
    assert!(matches!(next(&mut bridge), Update::FrameReady(t) if t == fresh));
    assert_eq!(bridge.frame().unwrap().ink[0].id(), 96);
    assert_eq!(bridge.try_reserve(fresh, 2, 4), Err(TryError::Stale));
    bridge.mark_presented(fresh).unwrap();
    let key = bridge.try_history(Direction::Undo, 5).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Ok(false)) if k == key));
    clean_close(bridge, owner, 607);
    assert_eq!(count(&path, "item"), 2);
    let db = Db::open_existing(&path).unwrap();
    assert_eq!(db.int("SELECT COUNT(*) FROM item WHERE id=95 AND data=x'FF'", &[]).unwrap(), Some(1));
}

#[test]
fn backup_command_is_serviced_by_the_owner_on_a_synthetic_library() {
    let t = Temp::new();
    let path = t.file();
    let (mut bridge, owner, _) = start(&path);
    let view = frame(&mut bridge, 0.0, 0);
    let key = reserve(&mut bridge, view, 1);
    lift(&mut bridge, key, 18.0);
    adopt(&mut bridge, key, 2);
    bridge.drive(602, true);
    expect_ink(&mut bridge, key, SavePhase::Durable, 603);
    bridge.try_backup(604).unwrap();
    let Update::Backup(nightink::editor::BackupOutcome::Checked(Some(copy))) = next(&mut bridge) else {
        panic!("a new synthetic daily backup was expected")
    };
    assert_eq!(count(&copy, "item"), 1);
    clean_close(bridge, owner, 605);
}

#[test]
fn waiting_close_transfers_exact_whole_ink_without_inventing_a_saved_receipt() {
    let t = Temp::new();
    let path = t.file();
    let (mut bridge, owner, _) = start(&path);
    let view = frame(&mut bridge, 0.0, 0);
    let key = reserve(&mut bridge, view, 1);
    let whole = lift(&mut bridge, key, 18.0);
    let db = Db::open_existing(&path).unwrap();
    db.exec("CREATE TRIGGER blocked_ink BEFORE INSERT ON item BEGIN SELECT RAISE(ABORT,'waiting'); END;")
        .unwrap();
    adopt(&mut bridge, key, 2);
    bridge.try_close(3).unwrap();
    assert!(matches!(next(&mut bridge), Update::Quit(Quit::NeedsOwner)));
    let OwnerExit::Closed {
        recovery,
        contact: None,
        ..
    } = owner.join().unwrap()
    else {
        panic!("waiting custody must be returned")
    };
    assert!(!recovery.clean() && recovery.refused.is_empty() && recovery.uncertain.is_empty());
    let [Op::PutItem { page, item }] = recovery.waiting.as_slice() else {
        panic!("expected one waiting whole stroke")
    };
    assert_eq!(
        (*page, item.as_ref()),
        (view.scope.page, &Item::ink(item.id, item.z, whole))
    );
    db.exec("DROP TRIGGER blocked_ink").unwrap();
    drop(db);
    assert_eq!(count(&path, "item"), 0);
    assert_eq!(count(&path, "draft"), 0);
}

#[test]
fn handoff_returns_the_live_owner_and_exact_completed_but_unadopted_ink() {
    let t = Temp::new();
    let path = t.file();
    let (mut bridge, owner, _) = start(&path);
    let view = frame(&mut bridge, 0.0, 0);
    let key = reserve(&mut bridge, view, 1);
    let whole = lift(&mut bridge, key, 18.0);
    bridge.try_handoff(2).unwrap();
    assert!(matches!(next(&mut bridge), Update::Quit(Quit::NeedsOwner)));
    let OwnerExit::Live {
        cause: ExitCause::Handoff,
        mut editor,
        contact: Some(contact),
    } = owner.join().unwrap()
    else {
        panic!("real owner required")
    };
    assert_eq!(
        (contact.key, contact.custody, contact.whole()),
        (key, Custody::Unadopted, Some(&whole))
    );
    editor.discard_contact(contact.token).unwrap();
    assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));
    assert_eq!(count(&path, "item"), 0);
}

#[test]
fn review_invalid_view_revokes_old_draw_permission_but_retains_pixels() {
    let t = Temp::new();
    let (mut bridge, owner, _) = start(&t.file());
    for (invalid, issue) in [
        (
            ViewSpec {
                width: MAX_VIEW_SIDE + 1,
                ..spec(0.0)
            },
            FrameIssue::Size,
        ),
        (spec(nightink::demo_view::MAX_PAGE_POINT_PT), FrameIssue::Geometry),
    ] {
        let old = frame(&mut bridge, 0.0, 0);
        assert_eq!(bridge.want_view(invalid), Err(TryError::Frame(issue)));
        assert_eq!(bridge.frame().unwrap().tag, old);
        assert_eq!(
            bridge.try_reserve(old, 23, 1),
            Err(TryError::Stale),
            "prior presentation after {issue:?}"
        );
        assert_eq!(bridge.mark_presented(old), Err(TryError::Stale));
        assert_eq!(bridge.try_snapshot(1), Err(TryError::NotReady));
    }
    let fresh = frame(&mut bridge, 20.0, 2);
    let k = reserve(&mut bridge, fresh, 3);
    bridge.try_cancel(4).unwrap();
    assert!(matches!(next(&mut bridge), Update::Discarded(a, Ok(())) if a == k));
    clean_close(bridge, owner, 5);
}

#[test]
fn review_snapshot_refresh_cannot_revoke_a_ready_reservations_presentation() {
    let t = Temp::new();
    let (mut bridge, owner, _) = start(&t.file());
    let tag = frame(&mut bridge, 0.0, 0);
    let key = reserve(&mut bridge, tag, 1);
    let attempt = bridge.try_snapshot(2);
    if attempt.is_ok() {
        let reply = next(&mut bridge);
        let drawn = bridge.begin(sample(18.0, 21.0), buttons(), 1.0);
        panic!("refresh accepted during a reservation: reply={reply:?}, unpresented begin={drawn:?}");
    }
    assert_eq!(attempt, Err(TryError::ContactActive));
    assert_eq!(
        bridge.begin(sample(18.0, 21.0), buttons(), 1.0).unwrap(),
        Progress::Draft
    );
    assert_eq!(bridge.try_snapshot(3), Err(TryError::ContactActive));
    bridge.try_cancel(4).unwrap();
    assert!(matches!(next(&mut bridge), Update::Discarded(k, Ok(())) if k == key));
    clean_close(bridge, owner, 5);
}

#[test]
fn review_bad_first_sample_is_discard_only_for_its_reservation() {
    let t = Temp::new();
    let path = t.file();
    let (mut bridge, owner, _) = start(&path);
    for (bad, at, cause) in [
        (
            ViewSample {
                pressure: f32::NAN,
                ..sample(20.0, 20.0)
            },
            1.0,
            ViewError::InvalidPressure,
        ),
        (sample(f64::INFINITY, 20.0), 1.0, ViewError::NonFinitePoint),
        (sample(20.0, 20.0), -1.0, ViewError::InvalidTime),
    ] {
        let tag = frame(&mut bridge, 0.0, 0);
        let key = reserve(&mut bridge, tag, 1);
        assert_eq!(bridge.begin(bad, buttons(), at), Err(InputError::View(cause)));
        assert_eq!(
            bridge.begin(sample(21.0, 21.0), buttons(), 2.0),
            Err(InputError::State(TryError::WrongPhase)),
            "{cause:?} cannot lead to a suffix on the same occurrence"
        );
        assert!(bridge.draft().is_none() && bridge.held_ink().is_none());
        assert_eq!(bridge.try_adopt(2), Err(TryError::WrongPhase));
        bridge.try_cancel(3).unwrap();
        assert!(matches!(next(&mut bridge), Update::Discarded(k, Ok(())) if k == key));
        assert_eq!(bridge.try_reserve(tag, 7, 4), Err(TryError::Stale));
        assert_eq!(count(&path, "item"), 0);
        assert_eq!(count(&path, "draft"), 0);
    }
    let fresh = frame(&mut bridge, 0.0, 5);
    let key = reserve(&mut bridge, fresh, 6);
    lift(&mut bridge, key, 18.0);
    adopt(&mut bridge, key, 7);
    clean_close(bridge, owner, 8);
    assert_eq!(count(&path, "item"), 1);
}

#[test]
fn review_no_blind_history_after_a_genuine_rejected_frame() {
    let t = Temp::new();
    let path = t.file();
    let page = empty_fixture(&path);
    Db::open_existing(&path)
        .unwrap()
        .exec(&format!(
            "INSERT INTO item VALUES(95,{page},89,6,8,210,22,242,0,NULL,0,x'FF');"
        ))
        .unwrap();
    let (mut bridge, owner, _) = start(&path);
    let visible = frame(&mut bridge, 0.0, 0);
    let key = reserve(&mut bridge, visible, 1);
    lift(&mut bridge, key, 18.0);
    adopt(&mut bridge, key, 2);
    bridge.drive(602, true);
    expect_ink(&mut bridge, key, SavePhase::Durable, 603);
    let rejected = bridge.want_view(spec(200.0)).unwrap();
    bridge.try_snapshot(604).unwrap();
    assert!(matches!(next(&mut bridge), Update::FrameRejected(t, FrameIssue::Unsupported(95)) if t == rejected));
    assert_eq!(count(&path, "item"), 2);
    let flags = status(&mut bridge, 604);
    assert!(
        !flags.can_undo && !flags.can_redo,
        "history affordances require presentation too"
    );
    let blind = bridge.try_history(Direction::Undo, 605);
    if let Ok(k) = blind {
        assert!(matches!(next(&mut bridge), Update::History(got, Ok(true)) if got == k));
        bridge.drive(1205, true);
        let deadline = Instant::now() + Duration::from_secs(3);
        while status(&mut bridge, 1205).history
            != Some(HistoryReceipt {
                key: k,
                phase: SavePhase::Durable,
            })
        {
            assert!(Instant::now() < deadline, "old unpresented undo did not settle");
        }
        panic!(
            "unpresented undo became durable; item rows now {}",
            count(&path, "item")
        );
    }
    assert_eq!(blind, Err(TryError::Stale));
    assert_eq!(bridge.try_history(Direction::Redo, 605), Err(TryError::Stale));
    bridge.try_backup(606).unwrap();
    assert!(matches!(
        next(&mut bridge),
        Update::Backup(nightink::editor::BackupOutcome::Checked(_))
    ));
    assert_eq!(count(&path, "item"), 2);
    frame(&mut bridge, 0.0, 607);
    history(&mut bridge, Direction::Undo, 608);
    assert_eq!(bridge.try_history(Direction::Redo, 1209), Err(TryError::Stale));
    frame(&mut bridge, 0.0, 1210);
    history(&mut bridge, Direction::Redo, 1211);
    clean_close(bridge, owner, 1812);
    let (mut reopened, owner, _) = start(&path);
    frame(&mut reopened, 0.0, 0);
    assert_eq!(reopened.frame().unwrap().ink.len(), 1);
    assert_eq!(count(&path, "item"), 2);
    clean_close(reopened, owner, 1);
}

#[test]
fn review_rejected_density_frame_also_blocks_history_without_affecting_close() {
    let t = Temp::new();
    let path = t.file();
    let page = empty_fixture(&path);
    let db = Db::open_existing(&path).unwrap();
    fixture_item(&db, page, 90, 1, (20.0, 245.0), 1);
    db.run(
        "WITH RECURSIVE seq(id) AS (SELECT 91 UNION ALL SELECT id+1 FROM seq WHERE id < ?) \
        INSERT INTO item SELECT seq.id,item.page,item.kind,seq.id,x0,y0,x1,y1,tall,asset,modified,data \
        FROM seq CROSS JOIN item WHERE item.id=90;",
        &[(90 + MAX_VISIBLE_STROKES as i64).into()],
    )
    .unwrap();
    drop(db);
    let (mut bridge, owner, _) = start(&path);
    let open_frame = frame(&mut bridge, 0.0, 0);
    let key = reserve(&mut bridge, open_frame, 1);
    lift(&mut bridge, key, 18.0);
    adopt(&mut bridge, key, 2);
    bridge.drive(602, true);
    expect_ink(&mut bridge, key, SavePhase::Durable, 603);
    let rejected = bridge.want_view(spec(200.0)).unwrap();
    bridge.try_snapshot(604).unwrap();
    assert!(matches!(next(&mut bridge), Update::FrameRejected(t, FrameIssue::Density) if t == rejected));
    assert_eq!(bridge.frame().unwrap().tag, open_frame);
    assert_eq!(bridge.try_history(Direction::Undo, 605), Err(TryError::Stale));
    clean_close(bridge, owner, 606);
    assert_eq!(count(&path, "item"), MAX_VISIBLE_STROKES as i64 + 2);
}


fn library_rows(bridge: &mut Bridge, query: nightink::library::LibraryQuery, now: i64) -> nightink::library::LibrarySnapshot {
    let rev = bridge.library_version().unwrap().revision;
    let key = bridge.try_library_query(rev, query, now).unwrap();
    let Update::Library(reply) = next(bridge) else { panic!("library query reply") };
    assert_eq!(reply.key, key);
    assert_eq!(bridge.library_version().unwrap().revision, rev);
    let LibraryResult::Snapshot(Ok(snapshot)) = reply.result else { panic!("proved library snapshot") };
    snapshot
}

fn library_act(bridge: &mut Bridge, tag: FrameTag, action: nightink::library::LibraryAction, now: i64) -> nightink::library::LibraryReceipt {
    let rev = bridge.library_version().unwrap().revision;
    let key = bridge.try_library_action(rev, tag, action, now).unwrap();
    let Update::Library(reply) = next(bridge) else { panic!("library action reply") };
    assert_eq!(reply.key, key);
    let LibraryResult::Action(Ok(receipt)) = reply.result else { panic!("proved library action: {:?}", reply.result) };
    assert_eq!(bridge.library_version().unwrap().revision, rev + if receipt.changed { 1 } else { 0 });
    receipt
}

#[test]
fn actual_library_page_activations_and_pen_palette_preserve_v4_ink() {
    use nightink::demo_presets::PenPalette;
    use nightink::library::{LibraryAction as A, LibraryKind as K, LibraryQuery as Q, Placement};
    use nightink::model::{Pen, PenKind};
    let t = Temp::new(); let path = t.file();
    // V4-shaped schema/rows: starter and default ordinary pen lift, no palette or selection.
    let (mut bridge, owner, opened) = start(&path);
    let a = opened.scope.page;
    let first = frame(&mut bridge, 0.0, 1);
    let key = reserve(&mut bridge, first, 2);
    let old = lift(&mut bridge, key, 18.0);
    adopt(&mut bridge, key, 4);
    bridge.drive(650, true);
    expect_ink(&mut bridge, key, SavePhase::Durable, 650);
    clean_close(bridge, owner, 651);
    let (mut bridge, owner, reopened) = start(&path);
    assert_eq!(reopened.scope.page, a);
    assert_eq!(bridge.library_version().unwrap().palette, PenPalette::default());
    let root = library_rows(&mut bridge, Q::Children { parent: None, offset: 0, limit: 1 }, 652);
    let section = library_rows(&mut bridge, Q::Children { parent: Some(root.rows[0].id), offset: 0, limit: 1 }, 653).rows[0].id;
    let same_page = frame(&mut bridge, 0.0, 654);
    assert!(library_act(&mut bridge, same_page, A::SelectPage { id: a }, 654).changed);
    assert_eq!(bridge.scope(), Some(reopened.scope));
    let initial = frame(&mut bridge, 0.0, 654);
    let old_revision = bridge.library_version().unwrap().revision;
    let b = library_act(&mut bridge, initial, A::Create { kind: K::Page, parent: Some(section), name: "Second".into(), placement: Placement::End }, 655).created.unwrap();
    let before_b = frame(&mut bridge, 0.0, 656);
    assert_eq!(bridge.try_library_action(old_revision, before_b, A::SelectPage { id: b }, 656), Err(TryError::Stale));
    library_act(&mut bridge, before_b, A::SelectPage { id: b }, 657);
    let first_b = bridge.scope().unwrap();
    assert_eq!(first_b.page, b);
    let old_a = reopened.scope;
    assert!(first_b.activation > old_a.activation);
    assert_eq!(bridge.mark_presented(before_b), Err(TryError::Stale));
    assert_eq!(bridge.try_reserve(before_b, 55, 657), Err(TryError::Stale));
    let shown_b = frame(&mut bridge, 0.0, 658);
    library_act(&mut bridge, shown_b, A::SelectPage { id: a }, 659);
    let new_a = bridge.scope().unwrap();
    assert_eq!(new_a.page, old_a.page);
    assert!(new_a.activation > first_b.activation);
    let shown_a = frame(&mut bridge, 0.0, 660);
    assert_eq!(bridge.frame().unwrap().ink[0].stroke(), &nightink::model::decode_ink(&encode_ink(&old)).unwrap());
    let unchanged = library_act(&mut bridge, shown_a, A::SelectPage { id: a }, 661);
    assert!(!unchanged.changed);
    assert_eq!(bridge.scope(), Some(new_a));
    let marker = Pen { kind: PenKind::Highlighter, color: [107,210,75], width_mm: 6.5 };
    let palette = PenPalette::new(vec![PenPalette::default().active_pen().clone(), marker.clone()], 1).unwrap();
    let shown_a = frame(&mut bridge, 0.0, 662);
    library_act(&mut bridge, shown_a, A::SetPens { pens: palette.clone() }, 663);
    assert_eq!(bridge.scope(), Some(new_a));
    let shown_a = frame(&mut bridge, 0.0, 664);
    library_act(&mut bridge, shown_a, A::SelectPage { id: b }, 665);
    let shown_b = frame(&mut bridge, 0.0, 666);
    let token = reserve(&mut bridge, shown_b, 667);
    assert_eq!(bridge.try_library_action(bridge.library_version().unwrap().revision, shown_b, A::SelectPage { id: a }, 668), Err(TryError::Busy));
    let stroke = lift(&mut bridge, token, 25.0);
    assert!(stroke.highlighter);
    assert_eq!(stroke.color, marker.color);
    adopt(&mut bridge, token, 670);
    bridge.drive(1_300, true);
    expect_ink(&mut bridge, token, SavePhase::Durable, 1_300);
    frame(&mut bridge, 0.0, 1_301);
    history(&mut bridge, Direction::Undo, 1_302);
    frame(&mut bridge, 0.0, 1_903);
    assert!(bridge.frame().unwrap().ink.is_empty());
    history(&mut bridge, Direction::Redo, 1_904);
    clean_close(bridge, owner, 2_505);
    let (mut bridge, owner, opened) = start(&path);
    assert_eq!(opened.scope.page, b);
    assert_eq!(bridge.library_version().unwrap().palette, palette);
    frame(&mut bridge, 0.0, 2_506);
    assert!(bridge.frame().unwrap().ink[0].stroke().highlighter);
    clean_close(bridge, owner, 2_507);
    let db = Db::open_existing(&path).unwrap();
    assert_eq!(db.int("PRAGMA user_version", &[]).unwrap(), Some(3));
    assert_eq!(db.int("SELECT count(*) FROM item WHERE page=?", &[a.into()]).unwrap(), Some(1));
    assert_eq!(db.int("SELECT count(*) FROM item WHERE page=?", &[b.into()]).unwrap(), Some(1));
}


#[test]
fn a_refused_library_write_keeps_scope_retires_old_paint_and_does_not_replay() {
    use nightink::library::{LibraryAction as A, LibraryError, LibraryKind as K, LibraryQuery as Q, Placement};
    let t = Temp::new(); let path = t.file();
    let (bridge, owner, _) = start(&path);
    clean_close(bridge, owner, 1);
    Db::open_existing(&path).unwrap().exec("CREATE TRIGGER reject_test_title BEFORE INSERT ON node WHEN NEW.name='Bad title' BEGIN SELECT RAISE(ABORT,'test rejection'); END;").unwrap();
    let (mut bridge, owner, opened) = start(&path);
    let rev = bridge.library_version().unwrap().revision;
    let tag = frame(&mut bridge, 0.0, 3);
    let key = bridge.try_library_action(rev, tag, A::Create {
        kind: K::Notebook, parent: None, name: "Bad title".into(), placement: Placement::End,
    }, 4).unwrap();
    assert_eq!(bridge.try_close(5), Err(TryError::Full));
    let Update::Library(reply) = next(&mut bridge) else { panic!("expected exact refusal") };
    assert_eq!(reply.key, key);
    assert!(matches!(reply.result, LibraryResult::Action(Err(LibraryError::Rejected(_)))));
    assert_eq!(bridge.scope(), Some(opened.scope));
    assert_eq!(bridge.library_version().unwrap().revision, rev);
    assert_eq!(bridge.mark_presented(tag), Err(TryError::Stale));
    let snapshot = library_rows(&mut bridge, Q::Children { parent: None, offset: 0, limit: 5 }, 6);
    assert_eq!(snapshot.rows.len(), 1);
    frame(&mut bridge, 0.0, 7);
    clean_close(bridge, owner, 8);
    let db = Db::open_existing(&path).unwrap();
    assert_eq!(db.int("SELECT count(*) FROM node WHERE name='Bad title'", &[]).unwrap(), Some(0));
}


// A v3 library with original durable ink but no living page. Do not generate this state
// through the new commands: it must exist before the first A+B recovery opening.
fn legacy_trash(path: &Path, ancestors: bool) -> (Id, Id, Id) {
    let page = empty_fixture(path);
    let db = Db::open_existing(path).unwrap();
    let parent = |id: Id| db.int("SELECT parent FROM node WHERE id=?", &[id.into()]).unwrap().unwrap();
    let section = parent(page);
    let book = parent(section);
    fixture_item(&db, page, 90, 1, (20.0, 25.0), 2);
    if ancestors { db.exec("UPDATE node SET deleted=123 WHERE kind IN (1,2)").unwrap(); }
    db.run("UPDATE node SET deleted=123 WHERE id=?", &[page.into()]).unwrap();
    (book, section, page)
}

fn open_recovery(path: &Path) -> (Bridge, Supervisor, RecoveryOpened) {
    let (mut bridge, owner) = launch(path.to_owned(), 0).unwrap();
    let Update::RecoveryOpen(opened) = next(&mut bridge) else { panic!("expected a settled, page-less opening") };
    assert!(bridge.scope().is_none() && bridge.frame().is_none());
    assert_eq!(opened.scope, bridge.library_version().unwrap().scope);
    assert!(opened.scope.page.is_none());
    (bridge, owner, opened)
}

fn control_query(bridge: &mut Bridge, query: nightink::library::LibraryQuery) -> (nightink::library::LibrarySnapshot, RecoveryProof) {
    let revision = bridge.library_version().unwrap().revision;
    let key = bridge.try_library_query(revision, query, 1).unwrap();
    let Update::Library(reply) = next(bridge) else { panic!("expected exact query") };
    assert_eq!(key, reply.key);
    assert_eq!(revision, bridge.library_version().unwrap().revision);
    let LibraryResult::Snapshot(Ok(snapshot)) = reply.result else { panic!("expected exact snapshot") };
    assert_eq!(snapshot.page, bridge.library_version().unwrap().scope.page);
    (snapshot, reply.recovery.expect("query serial bound to current control snapshot"))
}

fn recovery_query(bridge: &mut Bridge, query: nightink::library::LibraryQuery) -> (nightink::library::LibrarySnapshot, RecoveryProof) {
    let (snapshot, proof) = control_query(bridge, query);
    assert_eq!(snapshot.page, None);
    (snapshot, proof)
}

fn recovery_restore(bridge: &mut Bridge, proof: RecoveryProof, id: Id) -> LibraryResult {
    bridge.mark_recovery_presented(proof).unwrap();
    let key = bridge.try_recovery_action(proof, nightink::library::LibraryAction::Restore { id }, 2).unwrap();
    let Update::Library(reply) = next(bridge) else { panic!("expected exact recovery reply") };
    assert_eq!(reply.key, key);
    assert!(reply.recovery.is_none());
    assert_eq!(bridge.mark_recovery_presented(proof), Err(TryError::Stale));
    reply.result
}

#[test]
fn recovery_restores_original_ancestors_then_activates_original_page_and_ink() {
    use nightink::library::{LibraryAction as A, LibraryQuery as Q};
    let t = Temp::new(); let path = t.file();
    let (book, section, page) = legacy_trash(&path, true);
    let original_ink = |db: &Db| {
        let mut stmt = db.prepare("SELECT data FROM item WHERE id=90 AND page=?").unwrap();
        stmt.bind(&[page.into()]).unwrap();
        assert!(stmt.next().unwrap());
        stmt.blob(0).to_vec()
    };
    let db = Db::open_existing(&path).unwrap();
    let blob = original_ink(&db);
    let before_settings = db.int("SELECT count(*) FROM setting", &[]).unwrap();
    drop(db);
    let (mut bridge, owner, opened) = open_recovery(&path);
    let root = Q::Children { parent: None, offset: 0, limit: 6 };
    let trash = Q::Trash { offset: 0, limit: 6 };
    assert!(recovery_query(&mut bridge, root).0.rows.is_empty());
    assert_eq!(recovery_query(&mut bridge, trash).0.rows.len(), 3);
    let db = Db::open_existing(&path).unwrap();
    assert_eq!(db.int("SELECT count(*) FROM node WHERE deleted=123", &[]).unwrap(), Some(3));
    assert_eq!(db.int("SELECT count(*) FROM setting", &[]).unwrap(), before_settings);
    assert_eq!(original_ink(&db), blob);
    drop(db);
    let initial = bridge.library_version().unwrap().revision;
    for (i, id) in [book, section, page].into_iter().enumerate() {
        let (snapshot, proof) = recovery_query(&mut bridge, trash);
        assert!(snapshot.rows.iter().any(|r| r.id == id && r.deleted == Some(123)));
        assert_eq!(bridge.try_recovery_action(proof, A::Restore { id }, 2), Err(TryError::Stale));
        let LibraryResult::Action(Ok(receipt)) = recovery_restore(&mut bridge, proof, id) else { panic!("expected original row restoration {id}") };
        assert!(receipt.changed && receipt.created.is_none());
        assert_eq!(receipt.affected, [id]);
        let version = bridge.library_version().unwrap();
        assert_eq!(version.revision, initial + i as u64 + 1);
        if id != page {
            assert_eq!(version.scope, opened.scope);
            assert_eq!(receipt.page, None);
        } else {
            assert_eq!(receipt.page, Some(page));
            assert_eq!(version.scope.page, Some(page));
            assert_eq!(version.scope.opening, opened.scope.opening);
            assert_eq!(version.scope.activation, opened.scope.activation + 1);
        }
        assert!(bridge.frame().is_none());
    }
    let tag = frame(&mut bridge, 0.0, 3);
    assert_eq!(tag.scope.page, page);
    let ink = &bridge.frame().unwrap().ink[0];
    assert_eq!(ink.id(), 90);
    assert_eq!(encode_ink(ink.stroke()), blob);
    clean_close(bridge, owner, 4);
    let db = Db::open_existing(&path).unwrap();
    assert_eq!(db.int("SELECT count(*) FROM node", &[]).unwrap(), Some(3));
    assert_eq!(db.int("SELECT parent FROM node WHERE id=?", &[page.into()]).unwrap(), Some(section));
    assert_eq!(db.int("SELECT parent FROM node WHERE id=?", &[section.into()]).unwrap(), Some(book));
    assert_eq!(original_ink(&db), blob);
}

#[test]
fn recovery_requires_fresh_query_after_mismatch_damage_or_proved_refusal() {
    use nightink::library::{LibraryAction as A, LibraryError, LibraryQuery as Q};
    let t = Temp::new(); let path = t.file();
    let (_, _, page) = legacy_trash(&path, false);
    Db::open_existing(&path).unwrap().exec("CREATE TRIGGER stop_restore BEFORE UPDATE OF deleted ON node WHEN NEW.deleted IS NULL BEGIN SELECT RAISE(ABORT,'test refusal'); END;").unwrap();
    let (mut b, owner, opened) = open_recovery(&path);
    let rev = b.library_version().unwrap().revision;
    let trash = Q::Trash { offset: 0, limit: 4 };
    let root = Q::Children { parent: None, offset: 0, limit: 4 };
    let (_, first) = recovery_query(&mut b, trash);
    assert_eq!(b.try_library_query(rev + 1, trash, 2), Err(TryError::Stale));
    let (_, not_trash) = recovery_query(&mut b, root);
    assert_eq!(b.mark_recovery_presented(first), Err(TryError::Stale));
    assert!(matches!(recovery_restore(&mut b, not_trash, page), LibraryResult::Rejected(Reject::Stale)));
    let (_, scoped) = recovery_query(&mut b, trash);
    assert!(matches!(recovery_restore(&mut b, scoped, page + 1), LibraryResult::Rejected(Reject::Stale)));
    let (_, no_pens) = recovery_query(&mut b, trash);
    b.mark_recovery_presented(no_pens).unwrap();
    let key = b.try_recovery_action(no_pens, A::SelectPen { slot: 1 }, 2).unwrap();
    assert!(matches!(next(&mut b), Update::Library(reply) if reply.key == key && matches!(reply.result, LibraryResult::Rejected(Reject::Stale))));
    assert_eq!(b.library_version().unwrap().palette, nightink::demo_presets::PenPalette::default());
    let (_, current) = recovery_query(&mut b, trash);
    b.mark_recovery_presented(current).unwrap();
    b.revoke_presentation();
    assert_eq!(b.try_recovery_action(current, A::Restore { id: page }, 2), Err(TryError::Stale));
    assert!(matches!(recovery_restore(&mut b, current, page), LibraryResult::Action(Err(LibraryError::Rejected(_)))));
    assert_eq!(b.try_recovery_action(current, A::Restore { id: page }, 3), Err(TryError::Stale));
    let (rows, renewed) = recovery_query(&mut b, trash);
    assert_ne!(renewed, current);
    assert_eq!(rows.rows[0].id, page);
    assert_eq!(rows.rows[0].deleted, Some(123));
    assert_eq!(b.try_recovery_action(renewed, A::Restore { id: page }, 4), Err(TryError::Stale));
    assert_eq!(b.library_version().unwrap().scope, opened.scope);
    assert_eq!(b.library_version().unwrap().revision, rev);
    clean_close(b, owner, 5);
}

#[test]
fn recovery_open_distinguishes_refused_file_clean_close_and_endpoint_loss() {
    let t = Temp::new(); let path = t.file();
    let wrong = t.0.join("not-a-db-directory");
    std::fs::create_dir(&wrong).unwrap();
    let (mut refused, refused_owner) = launch(wrong, 0).unwrap();
    assert!(matches!(next(&mut refused), Update::Open(Err(OpenIssue::File(_)))));
    assert!(matches!(refused_owner.join().unwrap(), OwnerExit::OpenFailed(OpenIssue::File(_))));
    legacy_trash(&path, false);
    let (mut b, owner, _) = open_recovery(&path);
    assert_eq!(b.want_view(spec(0.0)), Err(TryError::NotReady));
    assert_eq!(b.try_history(Direction::Undo, 1), Err(TryError::NotReady));
    assert_eq!(b.try_backup(1), Err(TryError::NotReady));
    let latest = status(&mut b, 1);
    assert!(!latest.can_undo && !latest.can_redo);
    clean_close(b, owner, 2);
    let (mut b, owner, _) = open_recovery(&path);
    let (_, proof) = recovery_query(&mut b, nightink::library::LibraryQuery::Trash { offset: 0, limit: 4 });
    b.mark_recovery_presented(proof).unwrap();
    drop(b);
    let OwnerExit::Live { cause: ExitCause::EndpointLost, editor, contact: None } = owner.join().unwrap() else { panic!("retain original editor after loss") };
    assert!(editor.page_id().is_none());
    assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));
}

#[test]
fn recovery_rolls_back_trigger_modified_rows_and_does_not_replay() {
    use nightink::library::{LibraryAction as A, LibraryError, LibraryQuery as Q};
    let t = Temp::new(); let path = t.file();
    let (_, _, page) = legacy_trash(&path, false);
    // SQLite runs this inside the action transaction. B must refuse and roll back both writes;
    // this is not a way to inject a committed-but-unreadable result.
    Db::open_existing(&path).unwrap().exec("CREATE TRIGGER alter_restore AFTER UPDATE OF deleted ON node WHEN OLD.deleted IS NOT NULL AND NEW.deleted IS NULL BEGIN UPDATE node SET name='mismatched proof' WHERE id=NEW.id; END;").unwrap();
    let (mut b, owner, _) = open_recovery(&path);
    let trash = Q::Trash { offset: 0, limit: 5 };
    let (_, proof) = recovery_query(&mut b, trash);
    assert!(matches!(recovery_restore(&mut b, proof, page), LibraryResult::Action(Err(LibraryError::Rejected(_)))));
    assert!(b.scope().is_none() && b.frame().is_none());
    assert_eq!(b.try_recovery_action(proof, A::Restore { id: page }, 3), Err(TryError::Stale));
    clean_close(b, owner, 4);
    let db = Db::open_existing(&path).unwrap();
    assert_eq!(db.int("SELECT deleted FROM node WHERE id=? AND name<>'mismatched proof'", &[page.into()]).unwrap(), Some(123));
}


#[test]
fn recovery_of_page_in_living_ancestors_reads_original_ink_before_fresh_input() {
    use nightink::library::LibraryQuery;
    let t = Temp::new(); let path = t.file();
    let (_, _, page) = legacy_trash(&path, false);
    let (mut bridge, owner, opened) = open_recovery(&path);
    let (_, proof) = recovery_query(&mut bridge, LibraryQuery::Trash { offset: 0, limit: 1 });
    let LibraryResult::Action(Ok(receipt)) = recovery_restore(&mut bridge, proof, page)
        else { panic!("the original page should be activated") };
    assert!(receipt.changed && receipt.created.is_none());
    assert_eq!(receipt.page, Some(page));
    let scope = bridge.scope().unwrap();
    assert_eq!(scope.opening, opened.scope.opening);
    assert_eq!(scope.activation, opened.scope.activation + 1);
    assert!(bridge.frame().is_none());
    let tag = bridge.want_view(spec(0.0)).unwrap();
    bridge.try_snapshot(3).unwrap();
    assert!(matches!(next(&mut bridge), Update::FrameReady(got) if got == tag));
    assert_eq!(bridge.try_reserve(tag, 1, 3), Err(TryError::Stale));
    let frame = bridge.frame().unwrap();
    assert_eq!(frame.ink.len(), 1);
    assert_eq!(frame.ink[0].id(), 90);
    assert_eq!(frame.ink[0].stroke().color, [210, 220, 230]);
    assert_eq!(frame.ink[0].stroke().samples.len(), 2);
    bridge.mark_presented(tag).unwrap();
    let key = reserve(&mut bridge, tag, 4);
    bridge.try_cancel(5).unwrap();
    assert!(matches!(next(&mut bridge), Update::Discarded(got, Ok(())) if got == key));
    clean_close(bridge, owner, 6);
    assert_eq!(count(&path, "item"), 1);
}

fn recovery_create(bridge: &mut Bridge, proof: RecoveryProof, action: nightink::library::LibraryAction) -> LibraryResult {
    bridge.mark_recovery_presented(proof).unwrap();
    let key = bridge.try_recovery_action(proof, action, 2).unwrap();
    let Update::Library(reply) = next(bridge) else { panic!("expected recovery create receipt") };
    assert_eq!(reply.key, key);
    assert!(reply.recovery.is_none());
    assert_eq!(bridge.mark_recovery_presented(proof), Err(TryError::Stale));
    reply.result
}

#[test]
fn empty_notebook_recovery_requires_typed_complete_list_and_reopens() {
    use nightink::library::{LibraryAction as A, LibraryError, LibraryKind as K, LibraryQuery as Q, Placement};
    let t = Temp::new(); let path = t.file();
    empty_fixture(&path);
    let db = Db::open_existing(&path).unwrap();
    let book = db.int("SELECT id FROM node WHERE kind=1", &[]).unwrap().unwrap();
    db.exec("DELETE FROM node WHERE kind IN (2,3); CREATE TRIGGER reject_test_section BEFORE INSERT ON node WHEN NEW.name='Refuse' BEGIN SELECT RAISE(ABORT,'test rejection'); END;").unwrap();
    drop(db);
    let (mut bridge, owner, _) = open_recovery(&path);
    let children = |parent, offset| Q::Children { parent, offset, limit: 6 };
    let add = |kind, parent, placement, name: &str| A::Create { kind, parent: Some(parent), placement, name: name.into() };
    let section_action = || add(K::Section, book, Placement::End, "First section");
    let (trash, wrong) = recovery_query(&mut bridge, Q::Trash { offset: 0, limit: 6 });
    assert!(trash.rows.is_empty());
    assert_eq!(bridge.try_recovery_action(wrong, section_action(), 2), Err(TryError::Stale));
    assert!(matches!(recovery_create(&mut bridge, wrong, section_action()), LibraryResult::Rejected(Reject::Stale)));
    let (_, root) = recovery_query(&mut bridge, children(None, 0));
    assert!(matches!(recovery_create(&mut bridge, root, section_action()), LibraryResult::Rejected(Reject::Stale)));
    let (skipped, offset) = recovery_query(&mut bridge, children(Some(book), 1));
    assert!(skipped.rows.is_empty());
    assert!(matches!(recovery_create(&mut bridge, offset, section_action()), LibraryResult::Rejected(Reject::Stale)));
    for wrong in [add(K::Page, book, Placement::End, "Wrong kind"),
        add(K::Section, book+1, Placement::End, "Wrong parent"),
        add(K::Section, book, Placement::Before(book), "Wrong placement")] {
        let (_, proof) = recovery_query(&mut bridge, children(Some(book), 0));
        assert!(matches!(recovery_create(&mut bridge, proof, wrong), LibraryResult::Rejected(Reject::Stale)));
    }
    let (_, old) = recovery_query(&mut bridge, children(Some(book), 0));
    let (empty, latest) = recovery_query(&mut bridge, children(Some(book), 0));
    assert!(empty.rows.is_empty() && empty.next_offset.is_none() && !empty.truncated);
    assert_eq!(bridge.mark_recovery_presented(old), Err(TryError::Stale));
    assert!(matches!(recovery_create(&mut bridge, latest, add(K::Section, book, Placement::End, "Refuse")),
        LibraryResult::Action(Err(LibraryError::Rejected(_)))));
    assert_eq!(count(&path, "node"), 1);
    let (_, confirmed) = recovery_query(&mut bridge, children(Some(book), 0));
    let LibraryResult::Action(Ok(receipt)) = recovery_create(&mut bridge, confirmed, section_action()) else { panic!("verified explicit section") };
    let section = receipt.created.unwrap();
    assert!(receipt.changed && receipt.page.is_none() && bridge.scope().is_none());
    assert_eq!(receipt.affected, [section]);
    let (sections, nonempty) = recovery_query(&mut bridge, children(Some(book), 0));
    assert_eq!(sections.rows.first().unwrap().id, section);
    assert!(matches!(recovery_create(&mut bridge, nonempty, section_action()), LibraryResult::Rejected(Reject::Stale)));
    clean_close(bridge, owner, 3);

    let (mut bridge, owner, _) = open_recovery(&path);
    assert_eq!(bridge.mark_recovery_presented(confirmed), Err(TryError::Stale));
    let (pages, section_list) = recovery_query(&mut bridge, children(Some(section), 0));
    assert!(pages.rows.is_empty());
    assert!(matches!(recovery_create(&mut bridge, section_list, add(K::Section, section, Placement::End, "Wrong type")), LibraryResult::Rejected(Reject::Stale)));
    let (_, fresh) = recovery_query(&mut bridge, children(Some(section), 0));
    let LibraryResult::Action(Ok(first)) = recovery_create(&mut bridge, fresh, add(K::Page, section, Placement::End, "First page")) else { panic!("verified explicit page") };
    let page = first.created.unwrap();
    assert_eq!(first.page, Some(page));
    assert!(bridge.frame().is_none());
    clean_close(bridge, owner, 4);
    let (mut bridge, owner, opened) = start(&path);
    assert_eq!(opened.scope.page, page);
    frame(&mut bridge, 0.0, 5);
    assert!(bridge.frame().unwrap().ink.is_empty());
    clean_close(bridge, owner, 6);
    let db = Db::open_existing(&path).unwrap();
    assert_eq!(db.int("SELECT count(*) FROM node", &[]).unwrap(), Some(3));
    assert_eq!(db.int("SELECT count(*) FROM node WHERE deleted IS NOT NULL", &[]).unwrap(), Some(0));
    assert_eq!(db.int("SELECT parent FROM node WHERE id=?", &[section.into()]).unwrap(), Some(book));
    assert_eq!(db.int("SELECT parent FROM node WHERE id=?", &[page.into()]).unwrap(), Some(section));
}

#[test]
fn portable_redo_waits_for_the_original_page() {
    use nightink::library::{LibraryAction as A, LibraryKind as K, Placement};
    let t = Temp::new(); let path = t.file();
    let a = empty_fixture(&path);
    let section = Db::open_existing(&path).unwrap().int("SELECT parent FROM node WHERE id=?", &[a.into()]).unwrap();
    let (mut bridge, owner, _) = start(&path);
    let shown = frame(&mut bridge, 0.0, 1);
    let b = library_act(&mut bridge, shown, A::Create { kind: K::Page, parent: section,
        name: "Other page".into(), placement: Placement::End }, 2).created.unwrap();
    let shown = frame(&mut bridge, 0.0, 3);
    let token = reserve(&mut bridge, shown, 4);
    let original = lift(&mut bridge, token, 25.0);
    adopt(&mut bridge, token, 5);
    bridge.drive(700, true);
    expect_ink(&mut bridge, token, SavePhase::Durable, 700);
    frame(&mut bridge, 0.0, 701);
    history(&mut bridge, Direction::Undo, 702);
    let shown = frame(&mut bridge, 0.0, 1_303);
    library_act(&mut bridge, shown, A::SelectPage { id: b }, 1_304);
    frame(&mut bridge, 0.0, 1_305);
    assert!(!status(&mut bridge, 1_305).can_redo);
    let redo = bridge.try_history(Direction::Redo, 1_306).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Ok(false)) if k == redo));
    assert_eq!(count(&path, "item"), 0);
    let other = frame(&mut bridge, 0.0, 1_908);
    assert_eq!(bridge.scope().unwrap().page, b);
    assert!(bridge.frame().unwrap().ink.is_empty());
    library_act(&mut bridge, other, A::SelectPage { id: a }, 1_909);
    frame(&mut bridge, 0.0, 1_910);
    assert!(status(&mut bridge, 1_910).can_redo);
    history(&mut bridge, Direction::Redo, 1_911);
    frame(&mut bridge, 0.0, 2_512);
    assert_eq!(bridge.frame().unwrap().ink.len(), 1);
    assert_eq!(encode_ink(bridge.frame().unwrap().ink[0].stroke()), encode_ink(&original));
    clean_close(bridge, owner, 2_513);
    assert_eq!(count(&path, "item"), 1);
}

#[test]
fn checked_history_on_a_blank_page_cannot_remove_or_restore_another_pages_ink() {
    use nightink::library::{LibraryAction as A, LibraryKind as K, Placement};
    let t = Temp::new(); let path = t.file();
    let a = empty_fixture(&path);
    let section = Db::open_existing(&path).unwrap().int("SELECT parent FROM node WHERE id=?", &[a.into()]).unwrap();
    let (mut bridge, owner, _) = start(&path);
    let shown = frame(&mut bridge, 0.0, 1);
    let b = library_act(&mut bridge, shown, A::Create { kind: K::Page, parent: section,
        name: "Other page".into(), placement: Placement::End }, 2).created.unwrap();
    let shown = frame(&mut bridge, 0.0, 3);
    let token = reserve(&mut bridge, shown, 4);
    let original = lift(&mut bridge, token, 25.0);
    adopt(&mut bridge, token, 5);
    bridge.drive(700, true);
    expect_ink(&mut bridge, token, SavePhase::Durable, 700);
    let shown = frame(&mut bridge, 0.0, 701);
    let id = bridge.frame().unwrap().ink[0].id();
    library_act(&mut bridge, shown, A::SelectPage { id: b }, 702);
    frame(&mut bridge, 0.0, 703);

    fn other_page_budget(_: &Frame) -> bool { panic!("the other page's budget cannot describe this ink") }
    let settle = |bridge: &mut Bridge, key, now| {
        bridge.drive(now, true);
        let until = Instant::now() + Duration::from_secs(8);
        while !status(bridge, now).history.is_some_and(|r| r.key == key && r.phase == SavePhase::Durable) {
            assert!(Instant::now() < until, "history durability deadline");
        }
    };
    assert!(!status(&mut bridge, 703).can_undo);
    let remove = bridge.try_history_checked(Direction::Undo, 704, other_page_budget).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Ok(false)) if k == remove));
    assert_eq!(count(&path, "item"), 1);
    let other = frame(&mut bridge, 0.0, 705);
    library_act(&mut bridge, other, A::SelectPage { id: a }, 706);
    frame(&mut bridge, 0.0, 707);
    assert_eq!(encode_ink(bridge.frame().unwrap().ink[0].stroke()), encode_ink(&original));
    let remove = bridge.try_history_checked(Direction::Undo, 708, |_| true).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Ok(true)) if k == remove));
    settle(&mut bridge, remove, 1_309);
    assert_eq!(count(&path, "item"), 0);
    let shown = frame(&mut bridge, 0.0, 1_310);
    library_act(&mut bridge, shown, A::SelectPage { id: b }, 1_311);
    let other = frame(&mut bridge, 0.0, 1_312);
    let restore = bridge.try_history_checked(Direction::Redo, 1_313, other_page_budget).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Ok(false)) if k == restore));
    assert_eq!(bridge.scope().unwrap().page, b);
    assert_eq!(bridge.mark_presented(other), Err(TryError::Stale));
    assert_eq!(bridge.try_history_checked(Direction::Redo, 1_314, other_page_budget), Err(TryError::Stale));
    assert!(!status(&mut bridge, 1_315).can_redo);
    assert_eq!(count(&path, "item"), 0);
    let other = frame(&mut bridge, 0.0, 1_316);
    assert!(bridge.frame().unwrap().ink.is_empty());
    assert!(!status(&mut bridge, 1_316).can_redo);
    library_act(&mut bridge, other, A::SelectPage { id: a }, 1_317);
    frame(&mut bridge, 0.0, 1_318);
    assert!(status(&mut bridge, 1_318).can_redo);
    fn original_budget(frame: &Frame) -> bool { frame.ink.len() == 1 }
    let restore = bridge.try_history_checked(Direction::Redo, 1_319, original_budget).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Ok(true)) if k == restore));
    settle(&mut bridge, restore, 1_920);
    frame(&mut bridge, 0.0, 1_921);
    let expected = [(id, encode_ink(&original))];
    let got: Vec<_> = bridge.frame().unwrap().ink.iter().map(|ink| (ink.id(), encode_ink(ink.stroke()))).collect();
    assert_eq!(got, expected);

    // A real two-page Cut is the exception: it still needs the ink's receiving page and proof.
    use nightink::page_edit::PageEdit;
    let cut = bridge.try_page_edit(PageEdit::Cut { ids: vec![id] }, 1_922, |_| true).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Ok(false)) if k == cut));
    let shown = frame(&mut bridge, 0., 1_923);
    library_act(&mut bridge, shown, A::SelectPage { id: b }, 1_924);
    frame(&mut bridge, 0., 1_925);
    let paste = bridge.try_page_edit(PageEdit::Paste { dx: 4., dy: 5. }, 1_926, original_budget).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Ok(true)) if k == paste));
    settle(&mut bridge, paste, 2_527);
    frame(&mut bridge, 0., 2_528);
    let wrong = bridge.try_history_checked(Direction::Undo, 2_529, other_page_budget).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Err(Reject::HistoryNeedsTargetPage)) if k == wrong));
    let other = frame(&mut bridge, 0., 2_530);
    assert_ne!(bridge.frame().unwrap().ink[0].id(), id);
    library_act(&mut bridge, other, A::SelectPage { id: a }, 2_531);
    frame(&mut bridge, 0., 2_532);
    let veto = bridge.try_history_checked(Direction::Undo, 2_533, |_| false).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Err(Reject::HistoryNotDrawable)) if k == veto));
    frame(&mut bridge, 0., 2_534);
    assert!(bridge.frame().unwrap().ink.is_empty());
    let undo = bridge.try_history_checked(Direction::Undo, 2_535, original_budget).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Ok(true)) if k == undo));
    settle(&mut bridge, undo, 3_136);
    frame(&mut bridge, 0., 3_137);
    assert_eq!(bridge.frame().unwrap().ink[0].id(), id);
    assert_eq!(encode_ink(bridge.frame().unwrap().ink[0].stroke()), encode_ink(&original));
    let wrong = bridge.try_history_checked(Direction::Redo, 3_138, other_page_budget).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Err(Reject::HistoryNeedsTargetPage)) if k == wrong));
    clean_close(bridge, owner, 3_139);
    assert_eq!(count(&path, "item"), 1);
}

#[test]
fn refusing_prospective_paper_leaves_the_page_and_history_unchanged() {
    use nightink::model::Lines;
    let temp = Temp::new();
    let (mut bridge, owner, _) = start(&temp.file());
    frame(&mut bridge, 0.0, 0);
    let key = bridge.try_history_checked(Direction::CyclePaper, 1, |f| {
        assert_eq!(f.paper.lines, Lines::Grid);
        false
    }).unwrap();
    assert!(matches!(next(&mut bridge), Update::History(k, Err(Reject::HistoryNotDrawable)) if k == key));
    frame(&mut bridge, 0.0, 2);
    assert_eq!(bridge.frame().unwrap().paper.lines, Lines::Ruled);
    assert!(!status(&mut bridge, 3).can_undo);
    clean_close(bridge, owner, 4);
}

#[test]
fn page_edit_needs_settled_paint_and_admits_the_result_before_writing() {
    use nightink::page_edit::PageEdit;
    let t = Temp::new();
    let (mut b, owner, _) = start(&t.file());
    let erase = || PageEdit::Erase { path: vec![(12., 30.)], radius_pt: 6., whole: false };
    assert!(b.try_page_edit(erase(), 0, |_| true).is_err());
    let tag = frame(&mut b, 0., 1);
    let key = reserve(&mut b, tag, 2);
    assert_eq!(b.try_page_edit(erase(), 2, |_| true), Err(TryError::Busy));
    lift(&mut b, key, 10.);
    assert_eq!(b.try_page_edit(erase(), 2, |_| true), Err(TryError::Busy));
    adopt(&mut b, key, 3);
    expect_ink(&mut b, key, SavePhase::Durable, 604);
    frame(&mut b, 0., 605);
    let k = b.try_page_edit(erase(), 606, |f| !f.ink.is_empty()).unwrap();
    assert!(matches!(next(&mut b), Update::History(reply, Err(Reject::HistoryNotDrawable)) if reply == k));
    assert_eq!(count(&t.file(), "item"), 1);
    assert_eq!(b.try_page_edit(erase(), 607, |_| true), Err(TryError::Stale));
    frame(&mut b, 0., 608);
    let id = b.frame().unwrap().ink[0].id();
    let copy = b.try_page_edit(PageEdit::Remember { ids: vec![id] }, 608, |_| unreachable!()).unwrap();
    assert!(matches!(next(&mut b), Update::History(reply, Ok(false)) if reply == copy));
    frame(&mut b, 0., 609);
    let k = b.try_page_edit(PageEdit::Paste { dx: 2., dy: 3. }, 609, |f| f.ink.len() == 2).unwrap();
    assert!(matches!(next(&mut b), Update::History(reply, Ok(true)) if reply == k));
    assert_eq!(status(&mut b, 610).history, Some(HistoryReceipt { key: k, phase: SavePhase::Durable }));
    let ids = b.take_page_edit_result().ids;
    frame(&mut b, 0., 611);
    assert_eq!(ids, [b.frame().unwrap().ink[1].id()]);
    clean_close(b, owner, 612);
}

#[test]
fn paste_rolls_back_as_one_change_and_preserves_ink_through_history_and_recovery() {
    use nightink::editor::EditError;
    use nightink::library::{LibraryAction, LibraryKind, Placement};
    let t = Temp::new();
    let path = t.file();
    let mut e = Editor::open(&path, 0).unwrap();
    let page = e.page_id().unwrap();
    let token = e.reserve_contact(1, 0).unwrap();
    e.accept_stroke(
        token,
        Stroke {
            color: [15, 45, 75],
            highlighter: true,
            width_pt: 9.,
            samples: vec![Sample { x: 50., y: 1000., p: 0.55 }],
        },
        1,
    )
    .unwrap();
    assert_eq!(e.flush(4).waiting_ops, 0);
    let parent = e.nodes().find(|n| n.id == page).unwrap().parent;
    let book = e.nodes().find(|n| Some(n.id) == parent).unwrap().parent.unwrap();
    let other = e
        .apply_library_action(
            LibraryAction::Create {
                kind: LibraryKind::Page,
                parent,
                name: "Other".into(),
                placement: Placement::End,
            },
            5,
        )
        .unwrap()
        .created
        .unwrap();
    assert!(matches!(e.close(6), CloseOutcome::Closed(r) if r.clean()));
    let ink = || {
        let db = Db::open_existing(&path).unwrap();
        let mut st = db.prepare("SELECT data FROM item WHERE kind=1").unwrap();
        assert!(st.next().unwrap());
        st.blob(0).to_vec()
    };
    let original = ink();
    let mut dib = vec![0u8; 40];
    dib[0] = 40;
    dib[4] = 2;
    dib[8] = 1;
    dib[12] = 1;
    dib[14] = 32;
    dib.extend([9, 8, 7, 0, 6, 5, 4, 0]);
    let picture = std::sync::Arc::new(nightink::image_asset::parse_dib(&dib).unwrap());
    let (mut b, owner, _) = start(&path);
    assert_eq!(b.try_paste(picture.clone(), 1), Err(TryError::Stale));
    let db = Db::open_existing(&path).unwrap();
    db.exec("CREATE TRIGGER refuse BEFORE INSERT ON item WHEN NEW.kind=2 BEGIN SELECT RAISE(ABORT,'full'); END")
        .unwrap();
    frame(&mut b, 950., 1);
    b.try_paste(picture.clone(), 2).unwrap();
    assert!(matches!(next(&mut b), Update::History(_, Err(Reject::Editor(EditError::PictureNotSaved)))));
    assert_eq!((count(&path, "item"), count(&path, "asset")), (1, 0));
    assert!(!status(&mut b, 3).can_undo);
    frame(&mut b, 950., 4);
    assert!(b.frame().unwrap().images.is_empty());
    db.exec("DROP TRIGGER refuse").unwrap();
    drop(db);
    let key = b.try_paste(picture.clone(), 5).unwrap();
    assert!(matches!(next(&mut b),Update::History(k,Ok(true)) if k==key));
    assert_eq!(status(&mut b, 6).history.unwrap().phase, SavePhase::Durable);
    frame(&mut b, 950., 7);
    let pasted = &b.frame().unwrap().images[0];
    assert!(std::sync::Arc::ptr_eq(&pasted.picture, &picture));
    let id = pasted.id;
    let loop_path = [(20., 980.), (80., 980.), (80., 1020.), (20., 1020.)];
    let selection = b.frame().unwrap().lasso(&loop_path).unwrap();
    assert!(selection.ids.contains(&id));
    assert_eq!(selection.ids.len(), 2);
    assert_eq!(ink(), original);
    history(&mut b, Direction::Undo, 8);
    frame(&mut b, 950., 610);
    assert!(b.frame().unwrap().images.is_empty());
    assert_eq!(ink(), original);
    history(&mut b, Direction::Redo, 611);
    frame(&mut b, 950., 1212);
    assert_eq!(b.frame().unwrap().images[0].id, id);
    assert_eq!(ink(), original);
    clean_close(b, owner, 1300);

    let mut e = Editor::open(&path, 0).unwrap();
    e.select_page(other, 1).unwrap();
    e.apply_library_action(LibraryAction::SoftDelete { id: page }, 2).unwrap();
    e.apply_library_action(LibraryAction::Restore { id: page }, 3).unwrap();
    e.select_page(page, 4).unwrap();
    assert!(matches!(e.close(5), CloseOutcome::Closed(r) if r.clean()));
    let (mut b, owner, _) = start(&path);
    frame(&mut b, 0., 0);
    assert!(b.frame().unwrap().images.is_empty());
    // The full page plan includes the offscreen picture on sheet two, below the marker.
    let deadline = Instant::now() + Duration::from_secs(8);
    let plan = loop {
        if let Ok((_, plan)) = b.frame().unwrap().pdf_page() {
            break plan;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    };
    let bytes = nightink::export_pdf::encode_pdf(&plan).unwrap();
    let pdf = String::from_utf8_lossy(&bytes);
    let pages: Vec<_> = pdf.split("/Type /Page ").skip(1).collect();
    assert_eq!(pages.len(), 2);
    assert!(!pages[0].contains("/I0"));
    assert!(pages[1].find("/I0 Do").unwrap() < pages[1].find("/HL gs").unwrap());
    assert!(pages[1].contains("/Subtype /Image /Width 2 /Height 1"));
    assert!(bytes.windows(6).any(|p| p == [7, 8, 9, 4, 5, 6]));
    let tag = b.frame().unwrap().tag;
    let notebook = b.try_pdf_collection(tag, book, 1).unwrap().plan().unwrap().1;
    assert_eq!(notebook.pages().len(), 2);
    let sheet = notebook.pages().iter().find(|p| p.page_id == page).unwrap().sheet_range.end - 1;
    let bytes = notebook.encode_pdf().unwrap();
    let pdf = String::from_utf8_lossy(&bytes);
    let sheets: Vec<_> = pdf.split("/Type /Page ").skip(1).collect();
    assert_eq!(sheets.len(), 3);
    assert_eq!(pdf.matches("/I0 Do").count(), 1);
    assert!(sheets[sheet].find("/I0 Do").unwrap() < sheets[sheet].find("/HL gs").unwrap());
    assert!(bytes.windows(6).any(|p| p == [7, 8, 9, 4, 5, 6]));
    frame(&mut b, 950., 1);
    assert_eq!(b.frame().unwrap().images[0].picture, picture);
    assert_eq!(ink(), original);
    clean_close(b, owner, 5);
}

fn pdf_scope_fixture(path: &Path) -> (Id, Id) {
    let first = empty_fixture(path);
    let db = Db::open_existing(path).unwrap();
    let book = db.int("SELECT id FROM node WHERE kind=1", &[]).unwrap().unwrap();
    db.exec(&format!("INSERT INTO node VALUES
        (100,{book},2,'Early',-10,0,'',0,0,NULL,''),
        (101,100,3,'Blank',3,0,'',0,0,NULL,''),
        (102,100,3,'Parent',1,0,'',0,0,NULL,'dir=rtl'),
        (103,100,3,'Child',1,1,'',0,0,NULL,''),
        (104,100,3,'Grandchild',2,2,'',0,0,NULL,''),
        (105,100,3,'Removed',4,0,'',0,0,1,''),
        (106,{book},2,'Deleted',-9,0,'',0,0,1,''),
        (107,106,3,'Hidden',0,0,'',0,0,NULL,''),
        (108,NULL,1,'Other',7,0,'',0,0,NULL,''),
        (109,108,2,'Unrelated',1,0,'',0,0,NULL,''),
        (110,109,3,'Elsewhere',1,0,'',0,0,NULL,'')")).unwrap();
    // Two marks on the RTL parent, then distinct marks even on excluded pages.
    // The parent's source starts at 2476.72 pt, so its dots print at x=50 and 60.
    fixture_item(&db, 102, 90, 1, (2526.72, 120.), 1);
    fixture_item(&db, 102, 91, 2, (2536.72, 900.), 1);
    for (page, x) in [(103, 30.), (104, 40.), (first, 70.), (105, 80.), (107, 90.), (110, 100.)] {
        fixture_item(&db, page, 200 + page, 1, (x, 120.), 1);
    }
    (book, first)
}

// Follow the PDF's page tree and content references, not object order or plan IDs.
// These short, ink-only streams stay uncompressed; each 2 pt dot starts at its right edge.
fn assert_pdf_dots(bytes: &[u8], expected: &[&[i32]]) {
    let pdf = std::str::from_utf8(&bytes[15..]).unwrap();
    let object = |id: &str| pdf.split_once(&format!("\n{} 0 obj\n", id.trim())).unwrap().1
        .split_once("endobj").unwrap().0;
    let kids = pdf.split_once("/Kids [").unwrap().1.split_once(']').unwrap().0;
    let pages: Vec<_> = kids.trim().split_terminator(" 0 R").collect();
    assert_eq!(pages.len(), expected.len());
    assert_eq!(pdf.matches("/Type /Page ").count(), expected.len());
    assert!(pdf.contains(&format!("/Count {} ", expected.len())));
    for (i, id) in pages.iter().enumerate() {
        let contents = object(id).split_once("/Contents ").unwrap().1.split_once(" 0 R").unwrap().0;
        let dots: Vec<_> = object(contents).lines().filter(|l| l.ends_with(" m")).map(|l| {
            let x = l.split_whitespace().next().unwrap().parse::<f64>().unwrap();
            (x - 1.).round() as i32
        }).collect();
        assert_eq!(dots, expected[i], "sheet {}", i + 1);
    }
}

#[test]
fn pdf_page_and_section_encode_only_their_own_ink_in_reading_order() {
    use nightink::export_layout::ExportMode;
    use nightink::export_pdf::encode_pdf;
    use nightink::library::LibraryAction;
    let t = Temp::new();
    let path = t.file();
    let (_, first) = pdf_scope_fixture(&path);
    let (mut bridge, owner, _) = start(&path);
    let tag = frame(&mut bridge, 0., 1);
    library_act(&mut bridge, tag, LibraryAction::SelectPage { id: first }, 2);
    let tag = frame(&mut bridge, 0., 3);
    assert_eq!(tag.scope.page, first); // Export the other tab without switching to it.
    for mode in [ExportMode::A4, ExportMode::Continuous] {
        let (_, section) = bridge.try_pdf_collection(tag, 100, 4).unwrap().plan_for(mode).unwrap();
        let sheets: &[&[i32]] = match mode {
            ExportMode::A4 => &[&[50], &[60], &[30], &[40], &[]],
            ExportMode::Continuous => &[&[50, 60], &[30], &[40], &[]],
        };
        assert_pdf_dots(&section.encode_pdf().unwrap(), sheets);
    }
    let mut check_page = |id, now, a4: &[&[i32]], long: &[i32]| {
        let tag = bridge.frame().unwrap().tag;
        library_act(&mut bridge, tag, LibraryAction::SelectPage { id }, now);
        assert_eq!(frame(&mut bridge, 0., now + 1).scope.page, id);
        let deadline = Instant::now() + Duration::from_secs(8);
        let page = loop {
            if let Ok((_, plan)) = bridge.frame().unwrap().pdf_page() { break plan; }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_pdf_dots(&encode_pdf(&page).unwrap(), a4);
        let continuous = page.replan(ExportMode::Continuous).unwrap();
        assert_pdf_dots(&encode_pdf(&continuous).unwrap(), &[long]);
    };
    check_page(102, 5, &[&[50], &[60]], &[50, 60]); // no descendants
    check_page(103, 7, &[&[30]], &[30]); // neither parent nor grandchild
    clean_close(bridge, owner, 9);
}

#[test]
fn pdf_collection_orders_subpages_and_starts_each_page_on_a_fresh_sheet() {
    use nightink::library::LibraryQuery;
    let t = Temp::new();
    let path = t.file();
    let (book, first) = pdf_scope_fixture(&path);
    let (mut bridge, owner, _) = start(&path);
    let reader = Db::open_existing(&path).unwrap();
    let version = || reader.int("PRAGMA data_version", &[]).unwrap().unwrap();
    let before = version();
    let tag = frame(&mut bridge, 0., 1);
    let rows = library_rows(&mut bridge, LibraryQuery::Children { parent: Some(100), offset: 0, limit: 5 }, 2);
    let (title, section) = bridge.try_pdf_collection(tag, 100, 3).unwrap().plan().unwrap();
    assert_eq!(title, "Early");
    assert!(section.pages().iter().map(|p| p.page_id).eq(rows.rows.iter().map(|r| r.id)));
    let (title, notebook) = bridge.try_pdf_collection(tag, book, 4).unwrap().plan().unwrap();
    assert_eq!(title, "My notebook");
    assert_eq!(notebook.pages().iter().map(|p| p.page_id).collect::<Vec<_>>(), [102, 103, 104, 101, first]);
    assert_eq!(notebook.sheets().map(|s| s.page_id).collect::<Vec<_>>(), [102, 102, 103, 104, 101, first]);
    for page in notebook.pages() {
        assert_eq!(notebook.sheets().nth(page.sheet_range.start).unwrap().start_y_pt, 0.);
    }
    let pdf = notebook.encode_pdf().unwrap();
    assert_pdf_dots(&pdf, &[&[50], &[60], &[30], &[40], &[], &[70]]);
    let text = String::from_utf8_lossy(&pdf);
    assert!(text.contains("/Count 6 "));
    assert_eq!(text.matches("/MediaBox [0 0 595.280000000 841.890000000]").count(), 6);
    assert_eq!(version(), before, "no database writes");
    assert_eq!(bridge.frame().unwrap().tag, tag);
    clean_close(bridge, owner, 5);
}

#[test]
fn pdf_collection_pins_the_saved_version_and_does_not_hold_the_next_write() {
    use nightink::export_pdf::encode_pdf;
    let t = Temp::new();
    let path = t.file();
    empty_fixture(&path);
    let section = Db::open_existing(&path).unwrap().int("SELECT id FROM node WHERE kind=2", &[]).unwrap().unwrap();
    let (mut bridge, owner, _) = start(&path);
    let tag = frame(&mut bridge, 0., 0);
    let pinned = bridge.try_pdf_collection(tag, section, 1).unwrap();
    // Do not receive or release that snapshot until another write has committed.
    let key = reserve(&mut bridge, tag, 2);
    lift(&mut bridge, key, 18.5);
    assert!(bridge.try_pdf_collection(tag, section, 3).is_err());
    adopt(&mut bridge, key, 4);
    assert!(bridge.try_pdf_collection(tag, section, 5).is_err());
    bridge.drive(605, false);
    expect_ink(&mut bridge, key, SavePhase::Durable, 605);
    let before = pinned.plan().unwrap().1.encode_pdf().unwrap();
    assert!(!String::from_utf8_lossy(&before).contains(" c\n"));
    let tag = frame(&mut bridge, 0., 606);
    let after = bridge.try_pdf_collection(tag, section, 607).unwrap().plan().unwrap().1;
    let bytes = after.encode_pdf().unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains(" c\n"));
    let deadline = Instant::now() + Duration::from_secs(8);
    let page = loop {
        if let Ok((_, plan)) = bridge.frame().unwrap().pdf_page() { break plan; }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    };
    assert_eq!(bytes, encode_pdf(&page).unwrap());
    clean_close(bridge, owner, 608);
}

#[test]
fn pdf_collection_uses_the_right_picture_below_ink_on_each_page() {
    use nightink::library::LibraryAction;
    use std::sync::Arc;
    let t = Temp::new();
    let path = t.file();
    let first = empty_fixture(&path);
    let db = Db::open_existing(&path).unwrap();
    let book = db.int("SELECT id FROM node WHERE kind=1", &[]).unwrap().unwrap();
    let section = db.int("SELECT id FROM node WHERE kind=2", &[]).unwrap().unwrap();
    db.run("INSERT INTO node VALUES(200,?,3,'Next',1,0,'',0,0,NULL,'')", &[section.into()]).unwrap();
    fixture_item(&db, first, 91, 1, (50., 50.), 1);
    fixture_item(&db, 200, 92, 1, (50., 50.), 1);
    drop(db);
    let (mut bridge, owner, _) = start(&path);
    let mut tag = frame(&mut bridge, 0., 1);
    let mut singles = Vec::new();
    for (now, rgb) in [(2, b"GREEN!"), (10, b"OCEAN!")] {
        if now == 10 {
            library_act(&mut bridge, tag, LibraryAction::SelectPage { id: 200 }, now - 2);
            frame(&mut bridge, 0., now - 1);
        }
        let mut dib = vec![0u8; 40];
        dib[0] = 40;
        dib[4] = 2;
        dib[8] = 1;
        dib[12] = 1;
        dib[14] = 32;
        for p in rgb.chunks_exact(3) { dib.extend([p[2], p[1], p[0], 0]); }
        let picture = Arc::new(nightink::image_asset::parse_dib(&dib).unwrap());
        let key = bridge.try_paste(picture, now).unwrap();
        assert!(matches!(next(&mut bridge), Update::History(k, Ok(true)) if k == key));
        assert_eq!(status(&mut bridge, now + 1).history.unwrap().phase, SavePhase::Durable);
        tag = frame(&mut bridge, 0., now + 2);
        let until = Instant::now() + Duration::from_secs(8);
        let page = loop {
            if let Ok((_, plan)) = bridge.frame().unwrap().pdf_page() { break plan; }
            assert!(Instant::now() < until);
            std::thread::yield_now();
        };
        let single = nightink::export_pdf::encode_pdf(&page).unwrap();
        singles.push(String::from_utf8_lossy(&single).into_owned());
    }
    let section_pdf = bridge.try_pdf_collection(tag, section, 14).unwrap().plan().unwrap().1.encode_pdf().unwrap();
    let notebook = bridge.try_pdf_collection(tag, book, 15).unwrap().plan().unwrap().1;
    // The pinned reader still has the pictures after the original writer closes.
    clean_close(bridge, owner, 16);
    assert_eq!(notebook.encode_pdf().unwrap(), section_pdf);
    let pdf = String::from_utf8_lossy(&section_pdf);
    let pages: Vec<_> = pdf.split("/Type /Page ").skip(1).collect();
    assert_eq!(pages.len(), 2);
    for (i, marker) in ["GREEN!", "OCEAN!"].into_iter().enumerate() {
        let page = pages[i];
        assert!(page.contains(marker) && !pages[1 - i].contains(marker));
        assert!(page.find("/I0 Do").unwrap() < page.find(" c\n").unwrap());
        // Both the content stream and the RGB stream must match open-page output.
        let streams = |s: &str| s.split("\nstream\n").skip(1)
            .map(|part| part.split("\nendstream").next().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(streams(page), streams(&singles[i]));
    }

    // An unreadable asset on a non-current page must refuse the entire notebook.
    let db = Db::open_existing(&path).unwrap();
    db.run("UPDATE asset SET data=x'00' WHERE id IN (SELECT asset FROM item WHERE page=?)", &[first.into()]).unwrap();
    drop(db);
    let (mut bridge, owner, _) = start(&path);
    let tag = frame(&mut bridge, 0., 1);
    let plan = bridge.try_pdf_collection(tag, book, 2).unwrap().plan().unwrap().1;
    assert_eq!(plan.encode_pdf().unwrap_err(), "Page 1 could not be read or drawn");
    clean_close(bridge, owner, 3);
}

#[test]
fn pdf_collection_enforces_the_point_budget_across_pages() {
    use nightink::export_layout::{MAX_SAMPLES_PER_STROKE, MAX_TOTAL_SAMPLES};
    let t = Temp::new();
    let path = t.file();
    empty_fixture(&path);
    let db = Db::open_existing(&path).unwrap();
    db.exec("INSERT INTO node SELECT 100,id,2,'Full',1,0,'',0,0,NULL,'' FROM node WHERE kind=1;
        INSERT INTO node VALUES (101,100,3,'A',1,0,'',0,0,NULL,''), (102,100,3,'B',2,0,'',0,0,NULL,'')").unwrap();
    // Each page fits independently; neither the last stroke nor the last page may be omitted.
    let mut remaining = MAX_TOTAL_SAMPLES;
    let mut id = 1;
    while remaining > 0 {
        let n = remaining.min(MAX_SAMPLES_PER_STROKE);
        fixture_item(&db, 101, id, id, (20., 25.), n);
        remaining -= n;
        id += 1;
    }
    fixture_item(&db, 102, id, id, (40., 25.), 1);
    let book = db.int("SELECT id FROM node WHERE kind=1", &[]).unwrap().unwrap();
    drop(db);
    let (mut bridge, owner, _) = start(&path);
    let tag = frame(&mut bridge, 0., 1);
    let reason = bridge.try_pdf_collection(tag, 100, 2).unwrap().plan().err().unwrap();
    assert_eq!(reason, format!("PDF limit: {MAX_TOTAL_SAMPLES} ink points; export pages separately"));
    let reason = bridge.try_pdf_collection(tag, book, 3).unwrap().plan().err().unwrap();
    assert_eq!(reason, format!("PDF limit: {MAX_TOTAL_SAMPLES} ink points; export sections separately"));
    clean_close(bridge, owner, 4);
}

#[test]
#[ignore = "measure separately: 40 handwritten pages through saved SQLite and PDF output"]
fn measure_pdf_collection() {
    measure_handwriting(10, 32, true);
}

#[test]
#[ignore = "measure separately: 960,000 points across 40 densely handwritten pages"]
fn measure_pdf_collection_dense() {
    // This output is larger than the headless sandbox's 256 MiB per-file limit.
    // Check the entire encoded document in memory; the ordinary case also writes it.
    measure_handwriting(25, 48, false);
}

fn measure_handwriting(per_line: i64, points: i64, write_file: bool) {
    let t = Temp::new();
    let path = t.file();
    empty_fixture(&path);
    let db = Db::open_existing(&path).unwrap();
    db.exec("INSERT INTO node SELECT 100,id,2,'Handwriting',1,0,'',0,0,NULL,'' FROM node WHERE kind=1;
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<40)
        INSERT INTO node SELECT 100+i,100,3,'',i,0,'',0,0,NULL,'' FROM n;").unwrap();
    // Twenty lines per page; vary stroke density within the same writing area.
    let step = 500. / per_line as f32;
    db.transaction(|db| {
        for i in 0..20 * per_line {
            let x = 50. + (i % per_line) as f32 * step;
            let y = 55. + (i / per_line) as f32 * 38.;
            let samples = (0..points).map(|k| {
                let a = k as f32 * 0.6 + i as f32;
                Sample { x: x + k as f32 * (step * 0.8 / points as f32), y: y + 6. * a.sin(), p: 0.6 + 0.3 * a.cos() }
            }).collect();
            let item = Item::ink(i + 1, i, Stroke { samples, width_pt: 1.5, color: [210,220,230], highlighter: false });
            let data = encode_ink(item.stroke().unwrap());
            let b = item.bounds;
            db.run("INSERT INTO item SELECT id*1000+?,id,1,?,?,?,?,?,0,NULL,0,? FROM node WHERE parent=100",
                &[i.into(),i.into(),f64::from(b.x0).into(),f64::from(b.y0).into(),f64::from(b.x1).into(),
                  f64::from(b.y1).into(),data.as_slice().into()])?;
        }
        Ok(())
    }).unwrap();
    drop(db);
    let (mut bridge, owner, _) = start(&path);
    let tag = frame(&mut bridge, 0., 1);
    let start = Instant::now();
    let (_, plan) = bridge.try_pdf_collection(tag, 100, 2).unwrap().plan().unwrap();
    let planned = start.elapsed();
    assert_eq!((plan.pages().len(), plan.sheets().len()), (40, 40));
    let bytes = plan.encode_pdf().unwrap();
    let encoded = start.elapsed();
    let strokes = 40 * 20 * per_line;
    eprintln!("40 pages, {strokes} strokes, {} points: plan {planned:?}, encoded at {encoded:?}, {} bytes", strokes * points, bytes.len());
    if write_file {
        let output = t.0.join("Handwriting.pdf");
        std::fs::write(&output, &bytes).unwrap();
        assert_eq!(std::fs::metadata(&output).unwrap().len(), bytes.len() as u64);
        eprintln!("Written at {:?}", start.elapsed());
    }
    assert!(bytes.starts_with(b"%PDF-1.4") && bytes.ends_with(b"%%EOF\n"));
    let trailer = std::str::from_utf8(&bytes[bytes.len() - 64..]).unwrap();
    let start: usize = trailer.split_once("startxref\n").unwrap().1.lines().next().unwrap().parse().unwrap();
    let mut xref = std::str::from_utf8(&bytes[start..]).unwrap().lines();
    assert_eq!(xref.next(), Some("xref"));
    let count: usize = xref.next().unwrap().strip_prefix("0 ").unwrap().parse().unwrap();
    assert_eq!(xref.next(), Some("0000000000 65535 f "));
    let mut pages = 0;
    for id in 1..count {
        let pos: usize = xref.next().unwrap()[..10].parse().unwrap();
        let object = bytes[pos..].strip_prefix(format!("{id} 0 obj\n").as_bytes()).unwrap();
        if object.starts_with(b"<< /Type /Page ") { pages += 1; }
    }
    assert_eq!(pages, 40);
    assert_eq!(xref.next(), Some("trailer"));
    clean_close(bridge, owner, 3);
}

#[test]
fn new_page_double_tap_ink_and_reopen_use_only_settled_page_frames() {
    use nightink::library::{LibraryAction as A, LibraryKind, LibraryQuery, Placement};
    let t = Temp::new(); let path = t.file();
    let (mut b, owner, _) = start(&path);
    let section = b.library_version().unwrap().position.as_ref().unwrap().section.0;
    // Put the old page at the bottom of the first five-row list.
    let [_, _, _, old, after] = ["2", "3", "4", "5", "After"].map(|name| {
        let tag = frame(&mut b, 0., 1);
        library_act(&mut b, tag, A::Create { kind: LibraryKind::Page, parent: Some(section),
            name: name.into(), placement: Placement::End }, 1).created.unwrap()
    });
    let tag = frame(&mut b, 0., 2);
    library_act(&mut b, tag, A::SelectPage { id: old }, 2);
    for (time, direction) in [(3, Direction::CyclePaper), (605, Direction::CycleSpacing)] {
        frame(&mut b, 0., time);
        let key = b.try_history_checked(direction, time, |_| true).unwrap();
        assert!(matches!(next(&mut b), Update::History(k, Ok(true)) if k == key));
        b.drive(time + 600, true);
        assert_eq!(status(&mut b, time + 600).history, Some(HistoryReceipt { key, phase: SavePhase::Durable }));
    }
    let tag = frame(&mut b, 0., 1206);
    let paper = b.frame().unwrap().paper;
    let key = reserve(&mut b, tag, 1207);
    let rev = b.library_version().unwrap().revision;
    assert!(b.try_library_action(rev, tag, A::NewPage, 1207).is_err());
    let original = lift(&mut b, key, 18.);
    assert!(b.try_library_action(rev, tag, A::NewPage, 1208).is_err());
    adopt(&mut b, key, 1209);
    expect_ink(&mut b, key, SavePhase::Durable, 1810);
    let tag = frame(&mut b, 0., 1811);
    let sent = b.try_library_action(rev, tag, A::NewPage, 1812).unwrap();
    assert!(b.try_library_action(rev, tag, A::NewPage, 1812).is_err());
    assert!(b.try_reserve(tag, 88, 1812).is_err());
    let Update::Library(reply) = next(&mut b) else { panic!("expected one library reply") };
    assert_eq!(reply.key, sent);
    let LibraryResult::Action(Ok(receipt)) = reply.result else { panic!("expected saved page") };
    let fresh = receipt.created.unwrap();
    assert_eq!(b.scope().unwrap().page, fresh);
    assert_eq!(b.try_reserve(tag, 89, 1813), Err(TryError::Stale));
    let tag = frame(&mut b, 0., 1814);
    assert!(b.frame().unwrap().ink.is_empty());
    assert_eq!(b.frame().unwrap().paper, paper);
    let key = reserve(&mut b, tag, 1815);
    let written = lift(&mut b, key, 44.);
    adopt(&mut b, key, 1816);
    expect_ink(&mut b, key, SavePhase::Durable, 2417);
    clean_close(b, owner, 2418);

    let (mut b, owner, opened) = start(&path);
    assert_eq!(opened.scope.page, fresh);
    let p = b.library_version().unwrap().position.as_ref().unwrap();
    assert_eq!((p.section.0, p.index, p.total, p.previous, p.next), (section, 5, 7, Some(old), Some(after)));
    let list = library_rows(&mut b, LibraryQuery::Children { parent: Some(section), offset: 5, limit: 5 }, 2419);
    assert_eq!(list.rows.iter().map(|r| r.id).collect::<Vec<_>>(), [fresh, after]);
    for (page, stroke) in [(fresh, written), (old, original)] {
        let tag = frame(&mut b, 0., 2420);
        assert_eq!(tag.scope.page, page);
        assert_eq!(b.frame().unwrap().paper, paper);
        assert_eq!(b.frame().unwrap().ink.len(), 1);
        assert_eq!(encode_ink(b.frame().unwrap().ink[0].stroke()), encode_ink(&stroke));
        if page == fresh { library_act(&mut b, tag, A::SelectPage { id: old }, 2420); }
    }
    clean_close(b, owner, 2421);
}

#[test]
fn imported_notebook_titles_are_renamed_once_before_the_first_snapshot() {
    use nightink::library::{LibraryAction as A, LibraryKind as K, LibraryQuery as Q, Placement};
    let t = Temp::new(); let path = t.file();
    let mut e = Editor::open(&path, 0).unwrap();
    let page = e.page_id().unwrap();
    let section = e.nodes().find(|n| n.id == page).unwrap().parent.unwrap();
    let book = e.nodes().find(|n| n.id == section).unwrap().parent.unwrap();
    for (id, name) in [(section, "OneNote: Section"), (page, "OneNote: Page")] {
        e.apply_library_action(A::Rename { id, name: name.into() }, 1).unwrap();
    }
    let [same, nested, lower, no_space, later] = ["ریاضی", "Nested", "onenote: Other",
        "OneNote:Other", "My OneNote: Book"].map(|name| e.apply_library_action(A::Create {
            kind: K::Notebook, parent: None, name: name.into(), placement: Placement::End,
        }, 1).unwrap().created.unwrap());
    assert!(matches!(e.close(2), CloseOutcome::Closed(r) if r.clean()));
    // A real import or old backup has no owner-entered title marker.
    let db = Db::open_existing(&path).unwrap();
    for (id, name) in [(book, "OneNote: ریاضی"), (nested, "OneNote: OneNote: Nested")] {
        db.run("UPDATE node SET name=? WHERE id=?", &[name.into(), id.into()]).unwrap();
    }
    drop(db);
    let (mut b, owner, opened) = start(&path);
    assert_eq!(opened.scope.page, page);
    let p = b.library_version().unwrap().position.as_ref().unwrap();
    assert_eq!((p.notebook.1.as_str(), p.section.1.as_str()), ("ریاضی", "OneNote: Section"));
    let rows = library_rows(&mut b, Q::Children { parent: None, offset: 0, limit: 64 }, 3).rows;
    assert_eq!(rows.iter().map(|r| (r.id, r.name.as_str())).collect::<Vec<_>>(), [
        (book, "ریاضی"), (same, "ریاضی"), (nested, "OneNote: Nested"), (lower, "onenote: Other"),
        (no_space, "OneNote:Other"), (later, "My OneNote: Book")]);
    let tag = frame(&mut b, 0., 4);
    library_act(&mut b, tag, A::Rename { id: book, name: "OneNote: Deliberate".into() }, 5);
    clean_close(b, owner, 6);
    let (b, owner, opened) = start(&path);
    assert_eq!(opened.scope.page, page);
    clean_close(b, owner, 7);
    let e = Editor::open(&path, 8).unwrap();
    for (id, name) in [(book, "OneNote: Deliberate"), (nested, "OneNote: Nested"), (page, "OneNote: Page")] {
        assert_eq!(e.nodes().find(|n| n.id == id).unwrap().name, name);
    }
    assert!(matches!(e.close(9), CloseOutcome::Closed(r) if r.clean()));
}

#[test]
fn intentional_imported_notebook_prefix_survives_create_rename_move_and_reopen() {
    use nightink::library::{LibraryAction as A, LibraryKind as K, LibraryQuery as Q, Placement};
    let t = Temp::new(); let path = t.file();
    let mut e = Editor::open(&path, 0).unwrap();
    let book = e.nodes().find(|n| n.parent.is_none()).unwrap().id;
    e.apply_library_action(A::Rename { id: book, name: "Work".into() }, 1).unwrap();
    let name = "OneNote: Work";
    let created = e.apply_library_action(A::Create { kind: K::Notebook, parent: None,
        name: name.into(), placement: Placement::End }, 2).unwrap().created.unwrap();
    e.apply_library_action(A::Rename { id: book, name: name.into() }, 3).unwrap();
    assert!(matches!(e.close(4), CloseOutcome::Closed(r) if r.clean()));
    for first in [book, created] {
        let (mut b, owner, _) = start(&path);
        let rows = library_rows(&mut b, Q::Children { parent: None, offset: 0, limit: 64 }, 5).rows;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, first);
        assert!(rows.iter().all(|r| r.name == name));
        if first == book {
            let tag = frame(&mut b, 0., 6);
            library_act(&mut b, tag, A::Move { id: created, parent: None, placement: Placement::Before(book) }, 7);
        }
        clean_close(b, owner, 8);
    }
}

#[test]
fn refused_imported_notebook_prefix_create_or_rename_writes_nothing() {
    use nightink::library::{LibraryAction as A, LibraryKind, Placement};
    let t = Temp::new(); let path = t.file();
    let mut e = Editor::open(&path, 0).unwrap();
    let id = e.nodes().find(|n| n.parent.is_none()).unwrap().id;
    e.apply_library_action(A::Rename { id, name: "Work".into() }, 1).unwrap();
    Db::open_existing(&path).unwrap().exec("CREATE TRIGGER refuse_marker BEFORE INSERT ON setting
        WHEN NEW.key LIKE 'nightink.import_title.%' BEGIN SELECT RAISE(ABORT,'test rejection'); END;").unwrap();
    for action in [A::Create { kind: LibraryKind::Notebook, parent: None, name: "OneNote: Work".into(), placement: Placement::End },
        A::Rename { id, name: "OneNote: Work".into() }] {
        assert!(e.apply_library_action(action, 2).is_err());
        let db = Db::open_existing(&path).unwrap();
        assert_eq!(db.int("SELECT count(*) FROM node WHERE kind=1", &[]).unwrap(), Some(1));
        assert_eq!(db.int("SELECT id FROM node WHERE name='Work'", &[]).unwrap(), Some(id));
        assert_eq!(db.int("SELECT count(*) FROM setting WHERE key LIKE 'nightink.import_title.%'", &[]).unwrap(), Some(0));
    }
    assert!(matches!(e.close(3), CloseOutcome::Closed(r) if r.clean()));
}

#[test]
fn refused_imported_notebook_rename_leaves_title_and_marker_together() {
    let t = Temp::new(); let path = t.file();
    let e = Editor::open(&path, 0).unwrap();
    assert!(matches!(e.close(2), CloseOutcome::Closed(r) if r.clean()));
    Db::open_existing(&path).unwrap().exec("UPDATE node SET name='OneNote: Test' WHERE kind=1").unwrap();
    Db::open_existing(&path).unwrap().exec("CREATE TRIGGER refuse_title BEFORE INSERT ON setting
        WHEN NEW.key LIKE 'nightink.import_title.%' BEGIN SELECT RAISE(ABORT,'test rejection'); END;").unwrap();
    for name in ["OneNote: Test", "Test"] {
        let (b, owner, _) = start(&path);
        assert_eq!(b.library_version().unwrap().position.as_ref().unwrap().notebook.1, name);
        clean_close(b, owner, 3);
        Db::open_existing(&path).unwrap().exec("DROP TRIGGER IF EXISTS refuse_title").unwrap();
    }
}

#[test]
fn page_neighbours_include_subpages_skip_deleted_and_preserve_the_group_on_insert() {
    use nightink::library::{LibraryAction as A, LibraryKind, LibraryQuery, Placement};
    let t = Temp::new(); let (mut b, owner, opened) = start(&t.file());
    let first = opened.scope.page;
    let section = b.library_version().unwrap().position.as_ref().unwrap().section.0;
    let act = |b: &mut Bridge, action| { let tag = frame(b, 0., 1); library_act(b, tag, action, 1) };
    let [sub, deleted, last] = ["Sub", "Deleted", "Last"].map(|name| act(&mut b, A::Create {
        kind: LibraryKind::Page, parent: Some(section), name: name.into(), placement: Placement::End,
    }).created.unwrap());
    act(&mut b, A::Indent { id: sub });
    act(&mut b, A::SoftDelete { id: deleted });
    for (page, before, after, forward) in [(first, None, Some(sub), true), (sub, Some(first), Some(last), true),
        (last, Some(sub), None, false), (sub, Some(first), Some(last), false)] {
        let p = b.library_version().unwrap().position.as_ref().unwrap();
        assert_eq!((b.scope().unwrap().page, p.previous, p.next), (page, before, after));
        let id = (if forward { p.next } else { p.previous }).unwrap();
        act(&mut b, A::SelectPage { id });
    }
    let fresh = act(&mut b, A::NewPage).created.unwrap();
    let list = library_rows(&mut b, LibraryQuery::Children { parent: Some(section), offset: 0, limit: 5 }, 2);
    assert_eq!(list.rows.iter().map(|r| (r.id, r.level)).collect::<Vec<_>>(), [(first, 0), (sub, 1), (fresh, 0), (last, 0)]);
    clean_close(b, owner, 3);
}

#[test]
fn new_page_survives_a_refused_open_without_changing_the_active_page() {
    use nightink::library::LibraryAction as A;
    let t = Temp::new(); let path = t.file();
    let (b, owner, _) = start(&path);
    clean_close(b, owner, 1);
    Db::open_existing(&path).unwrap().exec("CREATE TRIGGER refuse_open BEFORE INSERT ON setting \
        WHEN NEW.key='nightink.active_page.v1' BEGIN SELECT RAISE(ABORT,'test rejection'); END;").unwrap();
    let (mut b, owner, opened) = start(&path);
    let tag = frame(&mut b, 0., 2);
    let receipt = library_act(&mut b, tag, A::NewPage, 3);
    assert_eq!(receipt.page, Some(opened.scope.page));
    assert_eq!(b.scope(), Some(opened.scope));
    let p = b.library_version().unwrap().position.as_ref().unwrap();
    assert_eq!((p.total, p.next), (2, receipt.created));
    clean_close(b, owner, 4);
}

#[test]
fn writing_start_is_per_page_in_saved_section_and_notebook_pdfs() {
    use nightink::export_layout::ExportMode;
    let t = Temp::new();
    let path = t.file();
    let first = empty_fixture(&path);
    let db = Db::open_existing(&path).unwrap();
    let book = db.int("SELECT id FROM node WHERE kind=1", &[]).unwrap().unwrap();
    let section = db.int("SELECT id FROM node WHERE kind=2", &[]).unwrap().unwrap();
    db.exec(&format!("INSERT INTO node VALUES
        (101,{section},3,'From right',1,0,'',0,0,NULL,'dir=rtl'),
        (102,{section},3,'Custom left',2,0,'',0,0,NULL,'dir=ltr;edge=2020'),
        (103,{section},3,'Custom right',3,0,'',0,0,NULL,'dir=rtl;edge=900')")).unwrap();
    for (id, x) in [(first, 30.), (101, 3020.), (102, 2100.), (103, 855.)] {
        fixture_item(&db, id, id + 201, 1, (x, 150.), 1);
    }
    drop(db);
    let (mut bridge, owner, _) = start(&path);
    let tag = frame(&mut bridge, 0., 1);
    for mode in [ExportMode::A4, ExportMode::Continuous] {
        for root in [section, book] {
            let (_, output) = bridge.try_pdf_collection(tag, root, 3).unwrap().plan_for(mode).unwrap();
            assert_eq!(output.sheets().len(), 4);
            for (sheet, (page, left)) in output.sheets().zip([(first, 0.), (101, 2476.72), (102, 2020.), (103, 304.72)]) {
                assert_eq!(sheet.page_id, page);
                assert!((sheet.source_left_pt - left).abs() < 1e-9);
                assert_eq!(sheet.scale, 1.);
            }
            let bytes = output.encode_pdf().unwrap();
            let pdf = String::from_utf8_lossy(&bytes);
            assert_eq!(pdf.matches("557.405000000 0.000000000 0.750000000 ").count(), 2);
            assert_eq!(pdf.matches("37.125000000 0.000000000 0.750000000 ").count(), 2);
        }
    }
    clean_close(bridge, owner, 5);
}

#[test]
fn no_op_move_preserves_fold_and_revision_until_explicit_unfold() {
    use nightink::library::{LibraryAction as A, LibraryKind, LibraryQuery, Placement};
    let t = Temp::new();
    let (mut bridge, owner, opened) = start(&t.file());
    let parent = opened.scope.page;
    let section = bridge.library_version().unwrap().position.as_ref().unwrap().section.0;
    let act = |b: &mut Bridge, action| {
        let tag = frame(b, 0., 1);
        library_act(b, tag, action, 1)
    };
    let visible = |b: &mut Bridge| {
        let query = LibraryQuery::PageList { section, offset: 0, limit: 5, focus: None };
        library_rows(b, query, 1).rows.into_iter().map(|r| r.id).collect::<Vec<_>>()
    };
    let [hidden, active, boundary] = ["H", "A", "B"].map(|name| {
        act(&mut bridge, A::Create {
            kind: LibraryKind::Page, parent: Some(section), name: name.into(), placement: Placement::End,
        }).created.unwrap()
    });
    act(&mut bridge, A::Indent { id: hidden });
    act(&mut bridge, A::Indent { id: active });
    act(&mut bridge, A::SelectPage { id: active });
    act(&mut bridge, A::SetPageFold { id: parent, folded: true });
    let revision = bridge.library_version().unwrap().revision;
    assert_eq!(visible(&mut bridge), [parent, active, boundary]);
    let receipt = act(&mut bridge, A::Move {
        id: active, parent: Some(section), placement: Placement::Before(boundary),
    });
    assert!(!receipt.changed && receipt.affected.is_empty());
    assert_eq!(bridge.library_version().unwrap().revision, revision);
    assert_eq!(visible(&mut bridge), [parent, active, boundary]);
    assert!(act(&mut bridge, A::SetPageFold { id: parent, folded: false }).changed);
    assert_eq!(bridge.library_version().unwrap().revision, revision + 1);
    assert_eq!(visible(&mut bridge), [parent, hidden, active, boundary]);
    clean_close(bridge, owner, 2);
}

#[test]
fn pending_name_search_cannot_switch_paper_or_take_custody_of_ink_or_undo() {
    use nightink::library::{LibraryAction as A, NameWindow};
    let t = Temp::new();
    let (mut b, owner, opened) = start(&t.file());
    let parent = opened.scope.page;
    let tag = frame(&mut b, 0., 1);
    let child = library_act(&mut b, tag, A::NewSubpage { parent }, 2).created.unwrap();
    let tag = frame(&mut b, 0., 3);
    library_act(&mut b, tag, A::Rename { id: child, name: "Needle".into() }, 4);
    let tag = frame(&mut b, 0., 5);
    library_act(&mut b, tag, A::SelectPage { id: parent }, 6);
    let tag = frame(&mut b, 0., 7);
    library_act(&mut b, tag, A::SetPageFold { id: parent, folded: true }, 8);
    let tag = frame(&mut b, 0., 9);
    let rev = b.library_version().unwrap().revision;
    let key = reserve(&mut b, tag, 10);
    let original = lift(&mut b, key, 18.);
    assert_eq!(b.try_find_names(rev, "Needle", NameWindow::First, 11), Err(TryError::Busy));
    assert_eq!(b.held_ink().unwrap().0, key);
    adopt(&mut b, key, 12);
    assert_eq!(b.try_find_names(rev, "Needle", NameWindow::First, 13), Err(TryError::Busy));
    b.drive(650, true);
    expect_ink(&mut b, key, SavePhase::Durable, 650);
    let tag = frame(&mut b, 0., 651);
    let find = b.try_find_names(rev, "needle", NameWindow::First, 652).unwrap();
    assert_eq!(b.try_library_action(rev, tag, A::SelectPage { id: child }, 653), Err(TryError::Full));
    assert_eq!(b.try_history(Direction::Undo, 653), Err(TryError::Full));
    assert_eq!(b.try_reserve(tag, 88, 653), Err(TryError::Full));
    let Update::Library(reply) = next(&mut b) else { panic!("expected name reply") };
    assert_eq!(reply.key, find);
    assert!(reply.recovery.is_none());
    let LibraryResult::Names(Ok(names)) = reply.result else { panic!("expected names") };
    assert_eq!(names.hits.len(), 1);
    let row = &names.hits[0].row;
    assert_eq!((row.id, row.level), (child, 1));
    assert_eq!(b.scope().unwrap().page, parent);
    assert_eq!(b.library_version().unwrap().revision, rev);
    assert_eq!(encode_ink(b.frame().unwrap().ink[0].stroke()), encode_ink(&original));
    library_act(&mut b, tag, A::SelectPage { id: row.id }, 654);
    let tag = frame(&mut b, 0., 655);
    assert_eq!(b.scope().unwrap().page, child);
    assert!(b.frame().unwrap().ink.is_empty());
    assert!(!status(&mut b, 656).can_undo);
    library_act(&mut b, tag, A::SelectPage { id: parent }, 657);
    frame(&mut b, 0., 658);
    assert_eq!(encode_ink(b.frame().unwrap().ink[0].stroke()), encode_ink(&original));
    history(&mut b, Direction::Undo, 659);
    frame(&mut b, 0., 1260);
    assert!(b.frame().unwrap().ink.is_empty());
    clean_close(b, owner, 1261);
}
