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
    assert_eq!(bridge.frame().unwrap().paper.paper, nightink::defaults::PAGE);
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
fn unlocatable_existing_data_rejects_the_frame_instead_of_disappearing() {
    let t = Temp::new();
    let path = t.file();
    let page = empty_fixture(&path);
    Db::open_existing(&path)
        .unwrap()
        .exec(&format!(
            "INSERT INTO item VALUES(95,{page},89,6,40,29,30,22,0,NULL,0,x'FF');"
        ))
        .unwrap();
    let (mut bridge, owner, _) = start(&path);
    let tag = bridge.want_view(spec(0.0)).unwrap();
    bridge.try_snapshot(0).unwrap();
    assert!(matches!(next(&mut bridge), Update::FrameRejected(t, FrameIssue::Unlocatable) if t == tag));
    assert!(bridge.frame().is_none());
    clean_close(bridge, owner, 1);
    assert_eq!(count(&path, "item"), 1);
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
    db.exec(
        "WITH RECURSIVE seq(id) AS (SELECT 91 UNION ALL SELECT id+1 FROM seq WHERE id < 4186) \
        INSERT INTO item SELECT seq.id,item.page,item.kind,seq.id,x0,y0,x1,y1,tall,asset,modified,data \
        FROM seq CROSS JOIN item WHERE item.id=90;",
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
    assert_eq!(count(&path, "item"), 4098);
}
