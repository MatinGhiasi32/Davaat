//! Named, synthetic Linux cases that exercise the production transport against real SQLite.
mod browser;
#[cfg(target_os = "linux")]
mod daily;
mod half_ink;
#[cfg(target_os = "linux")]
mod recovery;
mod straighten;
mod shapes;
mod room;
mod writing;
mod paste_view;
use crate::bridge_port::{BridgePort, FrontCustody};
use crate::demo_adapter::{DesktopPort, Snapshot, Visible};
use crate::demo_bitmap::Renderer;
use crate::demo_lifecycle::{
    After, Before, Close, Device, Edit, ExitReason, History, Hold, Kind, Life, Packet, PaintProbe,
    PaintTag, Port,
};
use crate::demo_view::{ViewSample, Viewport};
use crate::ink::Stroke;
use crate::local_policy::{
    self as policy, LibrarySet, BACKUPS, EDITOR_SENTINEL, MARKER, NAME, SHM, WAL,
};
use crate::tool::PenButtons;
use nightink::demo_bridge::{
    self as bridge, Bridge, Custody, ExitCause, OwnerExit, Quit, Supervisor, TryError, Update,
};
use nightink::sqlite::Db;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "nightink-real-desktop-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("synthetic temporary directory: {e}"),
            }
        }
    }
    fn path(&self) -> PathBuf {
        self.0.join("demo.db")
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn await_result<T>(mut step: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(result) = step() {
            return result;
        }
        assert!(
            Instant::now() < until,
            "bounded synthetic owner wait expired"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn await_update(b: &mut Bridge) -> Update {
    await_result(|| match b.poll() {
        Update::Idle => None,
        update => Some(update),
    })
}
fn open(path: &Path) -> (Life<BridgePort>, Supervisor, bridge::Opened) {
    let (mut bridge, owner) = bridge::launch(path.to_owned(), 0).unwrap();
    let Update::Open(Ok(opened)) = await_update(&mut bridge) else {
        panic!("synthetic bridge should open")
    };
    let mut port = BridgePort::opened(bridge).unwrap();
    port.set_test_time(0);
    (
        Life::new(port.scope().expect("real page"), Viewport::new(1.0, 0.0).unwrap(), port),
        owner,
        opened,
    )
}
// Only a synthetic path-set adapter: no Windows/NTFS/ACL/marker enforcement is being modeled.
// Share exactly the admission policy and checked size/presence recording; bridge is real.
fn fixture_gate<T>(
    path: &Path,
    fresh: bool,
    launch: impl FnOnce(&Path) -> T,
) -> Result<T, &'static str> {
    let root = path.parent().unwrap();
    let mut set = LibrarySet::default();
    for entry in std::fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let name = name.to_str().unwrap();
        if matches!(name, MARKER | BACKUPS) {
            continue;
        }
        let metadata = std::fs::symlink_metadata(entry.path()).unwrap();
        assert!(metadata.is_file());
        set.record(name, metadata.len())?;
    }
    assert!(root.join(MARKER).is_file());
    set.has_backup_entries = std::fs::read_dir(root.join(BACKUPS))
        .unwrap()
        .next()
        .is_some();
    policy::startup(fresh, &set)?;
    Ok(launch(path))
}

fn fixture_home(temp: &Temp) -> PathBuf {
    std::fs::write(temp.0.join(MARKER), b"test-owned marker placeholder").unwrap();
    std::fs::create_dir(temp.0.join(BACKUPS)).unwrap();
    temp.0.join(NAME)
}

fn query(life: &Life<BridgePort>) -> Visible {
    Visible {
        scope: life.scope().expect("real page"),
        generation: life.desired().unwrap(),
        viewport: life.viewport(),
        width: 96,
        height: 96,
    }
}
fn frame(life: &mut Life<BridgePort>) -> (PaintTag, Vec<Stroke>, Vec<u8>) {
    frame_for(life, 96, 96)
}
fn frame_for(life: &mut Life<BridgePort>, width: u32, height: u32) -> (PaintTag, Vec<Stroke>, Vec<u8>) {
    let q = Visible { width, height, ..query(life) };
    let (strokes, bytes) = await_result(|| {
        life.drive();
        let paper = life.transport().paper();
        match life.transport().try_snapshot(q, |actual, strokes| {
            assert_eq!(actual, q);
            let mut r = Renderer::default();
            r.paper = paper;
            r.render(q.width, q.height, q.viewport, strokes, None)
                .unwrap();
            (
                strokes.iter().map(|s| (*s).clone()).collect(),
                r.front().unwrap().bytes().to_vec(),
            )
        }) {
            Snapshot::Ready(frame) => Some(frame),
            Snapshot::Pending => None,
            Snapshot::Rejected => panic!("unexpected frame rejection"),
        }
    });
    (
        PaintTag {
            generation: q.generation,
            raster: q.generation,
        },
        strokes,
        bytes,
    )
}
fn probe(tag: PaintTag, damaged: bool) -> PaintProbe {
    PaintProbe {
        receipt: Some(tag),
        front: Some(tag),
        damaged,
    }
}
fn paint(life: &mut Life<BridgePort>, tag: PaintTag, damaged_on_recheck: bool) {
    life.pump_before(Before::default());
    life.presentation_before(probe(tag, false));
    life.presentation_after(probe(tag, damaged_on_recheck));
    life.pump_after(After::default());
}
fn mouse(kind: Kind, tick: u32, x: f64) -> Packet {
    Packet {
        device: Device::Mouse,
        kind,
        queued_ms: tick,
        input_ms: tick,
        counter: 0,
        frame: 0,
        point: Some(ViewSample {
            x,
            y: 22.0,
            pressure: 0.52,
        }),
        buttons: PenButtons::default(),
        verified_start: true,
        captured_mouse: true,
    }
}
fn packet(life: &mut Life<BridgePort>, kind: Kind, tick: u32, x: f64) {
    // Deliberately do not poll owner here: this drives same-occurrence packets even before the
    // event endpoint reads the reserve reply. The actual runtime also supports this ordering.
    life.begin_dispatch(false, false);
    life.packet(mouse(kind, tick, x));
    life.pump_after(After::default());
}
fn genuine_lift(life: &mut Life<BridgePort>, tick: u32) {
    packet(life, Kind::Down, tick, 10.0);
    assert_eq!(life.bound(), Some(Device::Mouse));
    packet(life, Kind::Move, tick + 1, 21.0);
    packet(life, Kind::Up, tick + 2, 35.0);
}
fn settle(life: &mut Life<BridgePort>) {
    settle_at(life, 2_000);
}
fn settle_at(life: &mut Life<BridgePort>, now: i64) {
    life.transport().set_test_time(now);
    await_result(|| {
        life.drive();
        assert!(!life.transport().failed(), "unexpected bridge failure");
        (life.pending().is_none()
            && life.accepted().next().is_none()
            && !life.transport().owner_needs_settlement())
        .then_some(())
    });
}
fn quit(mut life: Life<BridgePort>, owner: Supervisor) {
    life.pump_before(Before {
        close: true,
        ..Before::default()
    });
    life.pump_after(After::default());
    settle(&mut life);
    assert_eq!(life.close(), Close::Clean);
    let mut b = life.take_clean().ok().unwrap().into_bridge();
    await_result(|| match b.try_close(3_000) {
        Ok(()) => Some(()),
        Err(TryError::Full | TryError::Busy) => {
            let _ = b.poll();
            None
        }
        Err(error) => panic!("clean close submission: {error:?}"),
    });
    assert!(matches!(await_update(&mut b), Update::Quit(Quit::Clean)));
    assert!(
        matches!(owner.join().unwrap(), OwnerExit::Closed { cause: ExitCause::RequestedClose, recovery, contact: None } if recovery.clean())
    );
}

#[test]
fn exact_first_packet_survives_unpolled_reserve_and_reopens_identical_committed_pixels() {
    let temp = Temp::new();
    let path = fixture_home(&temp);
    let (mut life, supervisor, opened) = fixture_gate(&path, true, open).unwrap();
    assert!(opened.created);
    let (tag, contents, _) = frame(&mut life);
    assert!(contents.is_empty());
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
    let pending = life
        .pending()
        .expect("whole lift waits for actual reserve reply");
    assert_eq!(pending.hold, Hold::Retryable);
    let Edit::Ink(whole) = &pending.edit else {
        panic!("not ink")
    };
    assert_eq!(
        whole.samples.iter().map(|s| s.x).collect::<Vec<_>>(),
        [10.0, 21.0, 35.0]
    );
    let whole = whole.clone();
    let q = query(&life);
    assert_eq!(
        life.transport()
            .try_unverified(q, Some(&whole), |base, overlay| (
                base.len(),
                overlay.samples.len()
            )),
        Some((0, 3))
    );
    let wrong = Visible { width: 95, ..q };
    assert!(life
        .transport()
        .try_unverified(wrong, Some(&whole), |_, _| ())
        .is_none());
    settle(&mut life);
    let (tag, proved, bytes) = frame(&mut life);
    assert_eq!(proved.len(), 1);
    assert_eq!(
        proved[0].samples.iter().map(|s| s.x).collect::<Vec<_>>(),
        [10.0, 21.0, 35.0]
    );
    paint(&mut life, tag, false);
    quit(life, supervisor);

    let (mut reopened, supervisor, info) = fixture_gate(&path, false, open).unwrap();
    assert!(!info.created && !info.recovered_stroke && !info.kept_draft);
    assert_ne!(opened.scope.opening, info.scope.opening);
    let (tag, after, reopened_bytes) = frame(&mut reopened);
    assert_eq!(after, proved);
    assert_eq!(reopened_bytes, bytes);
    paint(&mut reopened, tag, false);
    quit(reopened, supervisor);
    let db = Db::open_existing(&path).unwrap();
    assert_eq!(db.int("SELECT count(*) FROM draft", &[]).unwrap(), Some(0));
    drop(db);
    // Also leave a harmless empty WAL beside the intact main. The gate must delegate to Store.
    std::fs::write(temp.0.join(WAL), []).unwrap();
    let (mut reopened, supervisor, info) = fixture_gate(&path, false, open).unwrap();
    assert!(!info.created);
    let (tag, after, with_empty_wal) = frame(&mut reopened);
    assert_eq!(after, proved);
    assert_eq!(with_empty_wal, bytes);
    paint(&mut reopened, tag, false);
    quit(reopened, supervisor);
}

#[test]
fn guide_metadata_cannot_retire_a_ready_frame() {
    let temp = Temp::new();
    let (mut life, supervisor, _) = open(&temp.path());
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    let exact = query(&life);
    assert!(life.is_current());
    assert_eq!(life.transport().overview_scope(tag.generation), life.scope());
    assert!(life.transport().overview_scope(tag.generation + 1).is_none());
    await_result(|| life.transport().page_guides(exact).cloned());
    let stale = Visible { generation: exact.generation + 1, ..exact };
    assert!(life.transport().page_guides(stale).is_none());
    assert!(life.is_current());
    assert_eq!(life.shown(), Some(tag.generation));
    quit(life, supervisor);
}

#[test]
fn provisional_or_stale_paint_cannot_reserve_and_same_event_loss_seals_without_ink() {
    let temp = Temp::new();
    let (mut life, supervisor, _) = open(&temp.path());
    let (tag, _, _) = frame(&mut life);
    life.pump_before(Before::default());
    life.presentation_before(probe(tag, false));
    life.packet(mouse(Kind::Down, 1, 1.0));
    assert!(
        life.bound().is_none(),
        "provisional pixels cannot start the real owner reservation"
    );
    life.presentation_after(probe(tag, true));
    life.pump_after(After::default());
    packet(&mut life, Kind::Up, 2, 3.0);
    assert!(life.pending().is_none());

    let moved = Viewport::new(1.0, 4.0).unwrap();
    assert!(life.set_viewport(moved));
    paint(&mut life, tag, false);
    packet(&mut life, Kind::Down, 3, 5.0);
    assert!(life.bound().is_none());
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    packet(&mut life, Kind::Down, 5, 10.0);
    packet(&mut life, Kind::Move, 6, 15.0);
    life.begin_dispatch(false, false);
    life.packet(mouse(Kind::Up, 7, 23.0));
    assert!(life.pending().is_some());
    life.during_dispatch(false, true);
    life.pump_after(After::default());
    assert!(life.pending().is_none());
    settle(&mut life);
    life.acknowledge_cancel();
    assert!(frame(&mut life).1.is_empty());
    quit(life, supervisor);
}

#[test]
fn pen_history_arc_saves_reopens_and_undo_removes_the_whole_stroke() {
    use crate::demo_lifecycle::{PenDownVeto, PenMessage, PenRead, Surface};
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    let pen = |kind, tick, x, y, pressure| Packet {
        device: Device::Pen { id: 8, native_device: 90 }, kind,
        queued_ms: if kind == Kind::Move { 14 } else { tick }, input_ms: tick,
        counter: u64::from(tick), frame: tick, buttons: PenButtons::default(),
        point: (kind != Kind::Up).then_some(ViewSample { x, y, pressure }),
        verified_start: kind == Kind::Down, captured_mouse: false,
    };
    let down = pen(Kind::Down, 10, 10., 50., 0.5);
    let h = [pen(Kind::Move, 14, 80., 50., 0.5), pen(Kind::Move, 13, 70., 30., 0.75),
        pen(Kind::Move, 12, 45., 20., 0.5), pen(Kind::Move, 11, 20., 30., 0.25)];
    for p in [down, h[0], pen(Kind::Up, 15, 0., 0., 0.)] {
        life.begin_dispatch(false, false);
        let message = PenMessage { id: 8, kind: p.kind, queued_ms: p.queued_ms };
        life.pen_batch(message, PenRead::Decoded(p), PenDownVeto::default(), Surface::Canvas,
            if p.kind == Kind::Move { &h } else { &[] });
        life.pump_after(After::default());
    }
    settle(&mut life);
    let (tag, saved, _) = frame(&mut life);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].samples.iter().map(|q| (q.x, q.y, q.p)).collect::<Vec<_>>(),
        [(10., 50., 0.5), (20., 30., 0.25), (45., 20., 0.5), (70., 30., 0.75), (80., 50., 0.5)]);
    paint(&mut life, tag, false);
    for action in [History::Undo, History::Redo] {
        life.begin_dispatch(false, false);
        assert!(life.history(action));
        life.pump_after(After::default());
        settle(&mut life);
        let (tag, ink, _) = frame(&mut life);
        if action == History::Undo { assert!(ink.is_empty()); } else { assert_eq!(ink, saved); }
        paint(&mut life, tag, false);
    }
    quit(life, owner);
    let (mut reopened, owner, _) = open(&t.path());
    assert_eq!(frame(&mut reopened).1, saved);
    quit(reopened, owner);
}

#[test]
fn history_is_paint_bound_and_noop_is_not_mislabeled_as_an_adopted_edit() {
    let temp = Temp::new();
    let (mut life, supervisor, _) = open(&temp.path());
    let (tag, _, _) = frame(&mut life);
    assert!(!life.history(History::Undo));
    paint(&mut life, tag, false);
    life.begin_dispatch(false, false);
    assert!(life.history(History::Undo));
    life.pump_after(After::default());
    settle(&mut life); // no-op must not wait for a nonexistent durable operation
    assert_eq!(life.transport().save_warning(), Some("Nothing to undo on this page"));
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
    assert_eq!(life.window_title("", "", ""), "Davaat");
    await_result(|| { life.drive(); life.accepted().next() });
    assert_eq!(life.transport().save_warning(), None, "no stale Undo hint before the first save reply");
    assert_eq!(life.window_title("", "", ""), "Davaat");
    settle(&mut life);
    assert!(!life.history(History::Undo)); // adoption invalidated the earlier presentation
    let (tag, ink, _) = frame(&mut life);
    assert_eq!(ink.len(), 1);
    paint(&mut life, tag, false);
    life.begin_dispatch(false, false);
    assert!(life.history(History::Undo));
    life.during_dispatch(false, true);
    life.pump_after(After::default());
    assert!(life.pending().is_none());
    assert_eq!(frame(&mut life).1.len(), 1);
    for (action, count) in [(History::Undo, 0), (History::Redo, 1)] {
        let (tag, _, _) = frame(&mut life);
        paint(&mut life, tag, false);
        life.begin_dispatch(false, false);
        assert!(life.history(action));
        life.pump_after(After::default());
        settle(&mut life);
        assert!(!life.history(History::Undo));
        assert_eq!(frame(&mut life).1.len(), count);
    }
    quit(life, supervisor);
}

#[test]
fn interrupted_dispatch_hands_off_exact_unoffered_lift_not_a_durable_receipt() {
    let temp = Temp::new();
    let (mut life, supervisor, _) = open(&temp.path());
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    packet(&mut life, Kind::Down, 10, 12.0);
    life.begin_dispatch(false, false);
    life.packet(mouse(Kind::Up, 11, 34.0));
    let owner = life.into_owner(ExitReason::LoopFailed);
    let (port, pending, accepted, _) = owner.hand_to_owner();
    assert!(accepted.iter().all(Option::is_none));
    let pending = pending.unwrap();
    assert_eq!(pending.hold, Hold::Rejected);
    let Edit::Ink(exact) = pending.edit else {
        panic!("not retained")
    };
    assert_eq!(
        exact.samples.iter().map(|s| s.x).collect::<Vec<_>>(),
        [12.0, 34.0]
    );
    let mut endpoint = port.into_bridge();
    assert!(matches!(
        await_update(&mut endpoint),
        Update::Reserved(_, Ok(()))
    ));
    endpoint.try_handoff(100).unwrap();
    assert!(matches!(
        await_update(&mut endpoint),
        Update::Quit(Quit::NeedsOwner)
    ));
    let OwnerExit::Live {
        cause: ExitCause::Handoff,
        editor,
        contact: Some(contact),
    } = supervisor.join().unwrap()
    else {
        panic!("live owner lost")
    };
    assert_eq!(contact.custody, Custody::Unadopted);
    assert!(
        contact.whole().is_none(),
        "owner holds only the cancelled reservation, not the unoffered exact local lift"
    );
    assert!(editor.ink().is_empty());
}

#[test]
fn permanent_sqlite_refusal_retains_accepted_ticket_and_actual_owner_without_clean_close() {
    let temp = Temp::new();
    let (life, supervisor, _) = open(&temp.path());
    quit(life, supervisor);
    let db = Db::open_existing(&temp.path()).unwrap();
    db.exec("CREATE TABLE refused_demo_required(v INTEGER NOT NULL); CREATE TRIGGER refused_demo_ink BEFORE INSERT ON item BEGIN INSERT INTO refused_demo_required VALUES(NULL); END;").unwrap();
    drop(db);
    let (mut life, supervisor, _) = open(&temp.path());
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
    let mut now = 3_000;
    await_result(|| {
        now += 1_000;
        life.transport().set_test_time(now);
        life.drive();
        life.save_failed().then_some(())
    });
    assert!(life.pending().is_none());
    assert_eq!(life.accepted().count(), 1);
    life.pump_before(Before {
        close: true,
        ..Before::default()
    });
    life.pump_after(After::default());
    assert_eq!(life.close(), Close::RetainingEdits);
    let mut text = crate::demo_ui::text::State::default();
    assert!(text.request_handoff(&mut life));
    assert_eq!(life.close(), Close::OwnerHandoff);
    let (port, pending, keys, _) = life
        .into_owner(ExitReason::RequestedHandoff)
        .hand_to_owner();
    assert!(pending.is_none() && keys.iter().flatten().count() == 1);
    let mut bridge = port.into_bridge();
    let (_, whole) = bridge.held_ink().unwrap();
    assert_eq!(
        whole.samples.iter().map(|s| s.x).collect::<Vec<_>>(),
        [10.0, 21.0, 35.0]
    );
    assert!(bridge.unpublished_ink().is_none());
    handoff(&mut bridge);
    let OwnerExit::Live {
        cause: ExitCause::Handoff,
        contact: Some(contact),
        ..
    } = supervisor.join().unwrap()
    else {
        panic!("lost original owner")
    };
    assert_eq!(contact.custody, Custody::Editor);
    assert_eq!(contact.whole().unwrap().samples.len(), 3);
}

fn handoff(b: &mut Bridge) {
    await_result(|| match b.try_handoff(10_000) {
        Ok(()) => Some(()),
        Err(TryError::Busy | TryError::Full) => {
            let _ = b.poll();
            None
        }
        Err(e) => panic!("handoff submission: {e:?}"),
    });
    assert!(matches!(await_update(b), Update::Quit(Quit::NeedsOwner)));
}

#[test]
fn waiting_and_mismatched_store_proof_have_distinct_nonclean_status_and_keep_exact_ink() {
    for (sql, is_mismatch) in [
        ("CREATE TRIGGER demo_blocked BEFORE INSERT ON item BEGIN SELECT RAISE(ABORT,'synthetically waiting'); END;", false),
        ("CREATE TRIGGER demo_mismatch AFTER INSERT ON item BEGIN UPDATE item SET z=z+1 WHERE id=NEW.id; END;", true),
    ] {
        let temp = Temp::new();
        let (life, owner, _) = open(&temp.path());
        quit(life, owner);
        let db = Db::open_existing(&temp.path()).unwrap();
        db.exec(sql).unwrap();
        drop(db);
        let (mut life, owner, _) = open(&temp.path());
        let (tag, _, _) = frame(&mut life);
        paint(&mut life, tag, false);
        genuine_lift(&mut life, 10);
        await_result(|| {
            life.transport().set_test_time(3_000);
            life.drive();
            (life.accepted().count() == 1).then_some(())
        });
        let mut now = 3_000;
        await_result(|| {
            now += 700;
            life.transport().set_test_time(now);
            life.drive();
            let status = life.transport().save_warning();
            if is_mismatch { (status == Some("Save not confirmed. Keep Davaat open. Do not retry.")).then_some(()) }
            else { (status == Some("Save delayed. Retrying… Keep Davaat open.")).then_some(()) }
        });
        let title = life.window_title("", "", "Exporting PDF…");
        assert!(title.starts_with(if is_mismatch { "Save not confirmed." } else { "Save delayed." }));
        assert!(!title.contains("Saved") && !title.contains("Exporting"));
        let mut b = crate::demo_ui::browser::Browser::default();
        b.update_messages(1, false, life.messages(), None, "Exporting PDF…");
        assert!(b.message_line().0.starts_with(life.transport().save_warning().unwrap()));
        assert!(b.message_line().1 && b.message_line().0.ends_with("Exporting PDF…"));
        assert_eq!(life.save_failed(), is_mismatch);
        assert_eq!(life.accepted().count(), 1);
        life.pump_before(Before { close: true, ..Before::default() });
        life.pump_after(After::default());
        assert_eq!(life.close(), Close::RetainingEdits);
        let (port, pending, keys, _) = life.into_owner(ExitReason::RequestedHandoff).hand_to_owner();
        assert!(pending.is_none() && keys.iter().flatten().count() == 1);
        let mut b = port.into_bridge();
        handoff(&mut b);
        let OwnerExit::Live { cause: ExitCause::Handoff, contact: Some(contact), .. } = owner.join().unwrap() else { panic!("lost exact original owner") };
        assert_eq!(contact.whole().unwrap().samples.iter().map(|s| s.x).collect::<Vec<_>>(), [10.0, 21.0, 35.0]);
    }
}

#[test]
fn startup_refuses_lone_misplaced_closed_database_as_shm_without_touching_a_byte() {
    for empty_main in [false, true] {
        let temp = Temp::new();
        let path = fixture_home(&temp);
        let (mut life, owner, _) = fixture_gate(&path, true, open).unwrap();
        let (tag, _, _) = frame(&mut life);
        paint(&mut life, tag, false);
        genuine_lift(&mut life, 10);
        settle(&mut life);
        assert_eq!(frame(&mut life).1.len(), 1);
        quit(life, owner);

        // Deliberately misplaced closed synthetic file, not a crash, ordinary trace, or an
        // actual SHM mapping. No SQLite owner or sidecar descriptors remain during displacement.
        let original = std::fs::read(&path).unwrap();
        assert!(original.starts_with(b"SQLite format 3\0"));
        let shm = temp.0.join(SHM);
        let wal = temp.0.join(WAL);
        assert!(!shm.exists() && !wal.exists());
        std::fs::rename(&path, &shm).unwrap();
        std::fs::write(&wal, []).unwrap();
        if empty_main {
            std::fs::write(&path, []).unwrap();
        }
        assert!(std::fs::read_dir(temp.0.join(BACKUPS))
            .unwrap()
            .next()
            .is_none());
        let before = test_directory_bytes(&temp.0);
        let launched = std::cell::Cell::new(false);
        let refusal = fixture_gate(&path, false, |path| {
            launched.set(true);
            open(path)
        });
        assert!(refusal.is_err() && !launched.get());
        assert_eq!(test_directory_bytes(&temp.0), before);
        assert_eq!(std::fs::read(shm).unwrap(), original);
    }
}

fn test_directory_bytes(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut entries = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(root).unwrap().map(Result::unwrap) {
        if entry.file_type().unwrap().is_file() {
            entries.insert(
                entry.path().strip_prefix(root).unwrap().to_owned(),
                std::fs::read(entry.path()).unwrap(),
            );
        } else {
            assert_eq!(entry.file_name(), BACKUPS);
            for backup in std::fs::read_dir(entry.path()).unwrap().map(Result::unwrap) {
                entries.insert(
                    backup.path().strip_prefix(root).unwrap().to_owned(),
                    std::fs::read(backup.path()).unwrap(),
                );
            }
        }
    }
    entries
}

#[test]
fn preexisting_bootstrap_refuses_editor_backup_and_marker_only_evidence() {
    for evidence in [
        None,
        Some(EDITOR_SENTINEL),
        Some("backups/notes-20261225000000.db"),
    ] {
        for empty_main in [false, true] {
            let temp = Temp::new();
            let path = fixture_home(&temp);
            if empty_main {
                std::fs::write(&path, []).unwrap();
            }
            if let Some(name) = evidence {
                let bytes: &[u8] = if name == EDITOR_SENTINEL {
                    b""
                } else {
                    b"test-owned backup witness"
                };
                std::fs::write(temp.0.join(name), bytes).unwrap();
            }
            let before = test_directory_bytes(&temp.0);
            assert!(fixture_gate(&path, false, |_| panic!(
                "must not start SQLite for refused set"
            ))
            .is_err());
            assert_eq!(test_directory_bytes(&temp.0), before);
        }
    }
}

#[test]
fn active_preview_blocks_handoff_until_finished_or_explicitly_cancelled() {
    for cancel in [false, true] {
        let temp = Temp::new();
        let (mut life, owner, _) = open(&temp.path());
        let (tag, _, _) = frame(&mut life);
        paint(&mut life, tag, false);
        packet(&mut life, Kind::Down, 10, 10.0);
        packet(&mut life, Kind::Move, 11, 21.0);
        let preview = life.preview().unwrap().clone();
        assert_eq!(preview.samples.len(), 2);
        life.begin_dispatch(false, false);
        assert!(!life.request_handoff());
        life.pump_after(After::default());
        assert_eq!(life.close(), Close::Open);
        assert_eq!(life.notice(), crate::demo_lifecycle::Notice::HandoffBlocked);
        assert_eq!(life.preview(), Some(&preview));
        assert!(life.pending().is_none());
        if cancel {
            life.acknowledge_cancel();
        } else {
            packet(&mut life, Kind::Up, 12, 35.0);
        }
        assert!(life.request_handoff());
        assert_eq!(life.close(), Close::OwnerHandoff);
        let received = life.into_owner(ExitReason::RequestedHandoff);
        assert_eq!(received.incomplete_cancelled(), cancel);
        if !cancel {
            let Edit::Ink(whole) = &received.pending().unwrap().edit else {
                panic!("not ink")
            };
            assert_eq!(
                whole.samples.iter().map(|p| p.x).collect::<Vec<_>>(),
                [10.0, 21.0, 35.0]
            );
        } else {
            assert!(received.pending().is_none());
        }
        let (port, pending, accepted, waiting) = received.hand_to_owner();
        let mut bridge = port.into_bridge();
        handoff(&mut bridge);
        let owner = owner.join().unwrap();
        let front = FrontCustody::from_window(pending, accepted, cancel, waiting);
        let mut lines = Vec::new();
        front.describe(Some(&owner), |line| lines.push(line));
        assert_eq!(
            lines
                .iter()
                .any(|line| line.contains("incomplete contact was cancelled")),
            cancel
        );
        assert_eq!(
            lines
                .iter()
                .any(|line| line.contains("completed stroke from the window remains")),
            !cancel
        );
        assert!(lines
            .iter()
            .any(|line| line.contains("metadata without a whole stroke")));
    }
}

#[test]
fn nonclean_custody_wording_distinguishes_real_held_from_unpublished_and_missing_owners() {
    let temp = Temp::new();
    let (mut life, supervisor, _) = open(&temp.path());
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
    assert!(life.request_handoff());
    let (port, pending, _accepted, _) = life
        .into_owner(ExitReason::RequestedHandoff)
        .hand_to_owner();
    let mut pending = pending.unwrap();
    let Edit::Ink(ref whole) = pending.edit else {
        panic!("not ink")
    };
    let whole = whole.clone();
    let mut b = port.into_bridge();
    let Update::Reserved(key, Ok(())) = await_update(&mut b) else {
        panic!("reservation not acquired")
    };
    b.publish_captured_lift(key, std::sync::Arc::new(whole.clone()))
        .unwrap();
    assert_eq!(b.held_ink(), Some((key, &whole)));
    let mut front = FrontCustody::default();
    front.observe_unpublished(b.unpublished_ink());
    assert!(
        !front.has_unpublished(),
        "held evidence is not an unpublished stroke"
    );
    handoff(&mut b);
    let owner = supervisor.join().unwrap();
    let OwnerExit::Live {
        contact: Some(ref actual),
        ..
    } = owner
    else {
        panic!("held stroke lost")
    };
    assert_eq!(actual.custody, Custody::Unadopted);
    assert_eq!(actual.whole(), Some(&whole));
    let mut lines = Vec::new();
    front.describe(Some(&owner), |line| lines.push(line));
    assert!(lines
        .contains(&"The owner returned a whole stroke in memory; this does not verify a save."));
    assert!(!lines.iter().any(|line| line.contains("unpublished")));

    // Exercise the receiving end with an explicitly synthetic unpublished/partial return. The
    // real losing atomic publication and bridge.unpublished_ink are independently tested in
    // NightInk's exact core lib; no production panic or transport injection shim is added here.
    let mut partial = FrontCustody::without_window_report();
    partial.observe_unpublished(Some((key, &whole)));
    partial.observe_unpublished(None); // A later poll cannot erase already collected evidence.
    assert!(partial.has_unpublished());
    lines.clear();
    partial.describe(None, |line| lines.push(line));
    assert!(lines.contains(&"No owner result was collected; owner-side custody is unconfirmed."));
    assert!(lines.contains(
        &"The window did not return a custody report; window-side custody is unconfirmed."
    ));
    assert!(lines.contains(
        &"The window kept a whole unpublished stroke in memory; it was not offered to the editor."
    ));
    assert!(!lines.iter().any(
        |line| line.contains("editor was collected") || line.contains("owner returned a whole")
    ));

    // The presence of an exact local payload does not resolve a lost adoption receipt.
    pending.hold = Hold::Uncertain;
    let partial = FrontCustody::from_window(
        Some(pending),
        [None; crate::demo_lifecycle::MAX_ACCEPTED],
        false,
        Vec::new(),
    );
    lines.clear();
    partial.describe(None, |line| lines.push(line));
    assert!(lines.contains(&"A whole completed stroke from the window remains in memory."));
    assert!(lines.contains(&"The pending request's adoption is unconfirmed; do not replay it."));
    assert!(lines.contains(&"No owner result was collected; owner-side custody is unconfirmed."));
}

#[test]
fn nonempty_main_reaches_store_and_ambiguous_journal_refusal_keeps_the_set_intact() {
    let temp = Temp::new();
    let path = fixture_home(&temp);
    let (mut life, supervisor, _) = fixture_gate(&path, true, open).unwrap();
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
    settle(&mut life);
    quit(life, supervisor);
    let journal = temp.0.join(policy::JOURNAL);
    std::fs::copy(&path, journal).unwrap(); // Deliberately misplaced closed synthetic DB, not a journal.
    let before = test_directory_bytes(&temp.0);
    let (mut endpoint, supervisor) =
        fixture_gate(&path, false, |p| bridge::launch(p.to_owned(), 0).unwrap()).unwrap();
    let Update::Open(Err(bridge::OpenIssue::File(error))) = await_update(&mut endpoint) else {
        panic!("normal Store must still refuse a whole database under the journal name");
    };
    assert_eq!(error.code, -7);
    assert!(error.message.contains("would destroy"));
    assert!(matches!(
        supervisor.join().unwrap(),
        OwnerExit::OpenFailed(_)
    ));
    assert_eq!(test_directory_bytes(&temp.0), before);
}


#[test]
fn recovery_port_requires_exact_raster_and_retires_authority_on_damage() {
    use nightink::library::{LibraryAction, LibraryQuery};
    let temp = Temp::new(); let path = temp.path();
    let editor = nightink::editor::Editor::open(&path, 0).unwrap();
    let page = editor.page_id().unwrap();
    assert!(matches!(editor.close(1), nightink::editor::CloseOutcome::Closed(r) if r.clean()));
    Db::open_existing(&path).unwrap().run("UPDATE node SET deleted=333 WHERE id=?", &[page.into()]).unwrap();
    let (mut b, owner) = bridge::launch(path, 2).unwrap();
    let Update::RecoveryOpen(opened) = await_update(&mut b) else { panic!("exact recovery opening") };
    let port = BridgePort::opened(b).unwrap();
    assert!(port.scope().is_none());
    let mut life = Life::new_recovery(opened.scope.opening, opened.scope.activation, Viewport::new(1.0, 0.0).unwrap(), port);
    life.transport().set_test_time(3);
    life.transport().try_library_query(1, LibraryQuery::Trash { offset: 0, limit: 1 }).unwrap();
    let reply = await_result(|| { life.drive(); life.transport().take_library_reply() });
    let proof = reply.recovery.unwrap();
    let action = || LibraryAction::Restore { id: page };
    let tag = PaintTag { generation: life.desired().unwrap(), raster: 11 };
    let wrong = PaintTag { raster: 12, ..tag };
    assert!(life.transport().stage_recovery_presentation(tag, proof));
    assert!(!life.transport().commit_presentation(wrong));
    assert_eq!(life.transport().try_recovery_action(tag, proof, action()), Err(TryError::Stale));
    let full = PaintProbe { receipt: Some(tag), front: Some(tag), damaged: false };
    life.pump_before(Before::default());
    life.presentation_before(full);
    life.presentation_after(full);
    life.pump_after(After::default());
    assert!(life.is_current());
    assert_eq!(life.transport().try_recovery_action(wrong, proof, action()), Err(TryError::Stale));
    life.resize_or_presentation_lost();
    assert_eq!(life.transport().try_recovery_action(tag, proof, action()), Err(TryError::Stale));
    let tag = PaintTag { generation: life.desired().unwrap(), raster: 13 };
    assert!(life.transport().stage_recovery_presentation(tag, proof));
    let full = PaintProbe { receipt: Some(tag), front: Some(tag), damaged: false };
    life.pump_before(Before::default());
    life.presentation_before(full);
    life.presentation_after(PaintProbe { damaged: true, ..full });
    life.pump_after(After::default());
    assert!(!life.is_current());
    assert_eq!(life.transport().try_recovery_action(tag, proof, action()), Err(TryError::Stale));
    let mut b = life.into_owner(ExitReason::RequestedHandoff).hand_to_owner().0.into_bridge();
    b.try_close(4).unwrap();
    assert!(matches!(await_update(&mut b), Update::Quit(Quit::Clean)));
    assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { cause: ExitCause::RequestedClose, .. }));
}


#[test]
fn pageless_recovery_gesture_through_real_port_restores_ancestors_and_original_frame() {
    use crate::demo_lifecycle::{PaintHit, Surface};
    use nightink::demo_bridge::LibraryResult;
    use nightink::library::{LibraryAction, LibraryQuery};
    let t = Temp::new(); let path = t.path();
    let (mut original, original_owner, v4) = open(&path);
    let (tag, _, _) = frame(&mut original);
    paint(&mut original, tag, false);
    genuine_lift(&mut original, 10);
    settle(&mut original);
    let (_, strokes_before, pixels_before) = frame(&mut original);
    assert_eq!(strokes_before.len(), 1);
    quit(original, original_owner);
    let page = v4.scope.page;
    let db = Db::open_existing(&path).unwrap();
    let parent = |id: i64| db.int("SELECT parent FROM node WHERE id=?", &[id.into()]).unwrap().unwrap();
    let section = parent(page);
    let book = parent(section);
    let read_ink = |db: &Db| {
        let mut row = db.prepare("SELECT id,data FROM item WHERE page=?").unwrap();
        row.bind(&[page.into()]).unwrap();
        assert!(row.next().unwrap());
        let item = (row.int(0), row.blob(1).to_vec());
        assert!(!row.next().unwrap());
        item
    };
    let ink = read_ink(&db);
    db.exec("UPDATE node SET deleted=717").unwrap();
    let settings = db.int("SELECT count(*) FROM setting", &[]).unwrap();
    drop(db);
    let (mut b, owner) = bridge::launch(path.clone(), 2_500).unwrap();
    let Update::RecoveryOpen(opened) = await_update(&mut b) else { panic!("expected a page-less open") };
    let view = Viewport::new(1.0, 0.0).unwrap();
    let mut life = Life::new_recovery(opened.scope.opening, opened.scope.activation, view, BridgePort::opened(b).unwrap());
    life.transport().set_test_time(2_501);
    let trash = LibraryQuery::Trash { offset: 0, limit: 6 };
    let mut tick = 200;
    for (i, id) in [book, section, page].into_iter().enumerate() {
        let version = life.transport().library_version().unwrap().clone();
        assert_eq!(version.scope, opened.scope);
        assert_eq!(version.revision, i as u64 + 1);
        assert!(life.scope().is_none() && !life.idle_for_edit() && !life.history(History::Undo));
        life.transport().try_library_query(version.revision, trash).unwrap();
        let reply = await_result(|| { life.drive(); life.transport().take_library_reply() });
        let proof = reply.recovery.unwrap();
        let LibraryResult::Snapshot(Ok(snapshot)) = reply.result else { panic!("proved recycle bin") };
        let index = snapshot.rows.iter().position(|row| row.id == id && row.deleted == Some(717)).unwrap();
        let db = Db::open_existing(&path).unwrap();
        assert_eq!(db.int("SELECT count(*) FROM node WHERE deleted=717", &[]).unwrap(), Some(3-i as i64));
        assert_eq!(db.int("SELECT count(*) FROM setting", &[]).unwrap(), settings);
        assert_eq!(read_ink(&db), ink);
        drop(db);
        let tag = PaintTag { generation: life.desired().unwrap(), raster: 110 + i as u64 };
        let hit = PaintHit { ok: None, restore: None, export: false, tag, index, lost: 0 };
        let restore = || LibraryAction::Restore { id };
        assert!(life.transport().stage_recovery_presentation(tag, proof));
        assert_eq!(life.transport().try_recovery_action(tag, proof, restore()), Err(TryError::Stale));
        paint(&mut life, tag, false);
        life.pump_before(Before::default());
        life.packet_on(mouse(Kind::Down, tick, 10.0), Surface::Controls(Some(hit)));
        assert!(life.bound_to_control());
        life.pump_after(After::default());
        life.pump_before(Before::default());
        tick += 1;
        life.packet_on(mouse(Kind::Up, tick, 10.0), Surface::Controls(Some(hit)));
        let accepted = life.finish_control(Some(tag)).expect("same fresh painted target on lift");
        assert_eq!(accepted, hit);
        assert!(life.finish_control(Some(tag)).is_none());
        life.pump_after(After::default());
        life.transport().try_recovery_action(accepted.tag, proof, restore()).unwrap();
        assert_eq!(life.transport().try_recovery_action(tag, proof, restore()), Err(TryError::Stale));
        let reply = await_result(|| { life.drive(); life.transport().take_library_reply() });
        let LibraryResult::Action(Ok(receipt)) = reply.result else { panic!("proved restore of original ID {id}") };
        assert_eq!(receipt.affected, [id]);
        assert_eq!(receipt.page, (id == page).then_some(page));
        assert!(receipt.changed && receipt.created.is_none());
        tick += 1;
    }
    let new = life.transport().scope().unwrap();
    assert_eq!((new.session, new.activation, new.page), (opened.scope.opening, opened.scope.activation + 1, page as u64));
    assert!(life.change_scope(new, view));
    assert!(!life.is_current());
    let (tag, restored_strokes, restored_pixels) = frame(&mut life);
    assert_eq!(restored_strokes, strokes_before);
    assert_eq!(restored_pixels, pixels_before);
    paint(&mut life, tag, false);
    packet(&mut life, Kind::Up, tick, 10.0);
    assert!(life.pending().is_none() && life.bound().is_none());
    quit(life, owner);
    let db = Db::open_existing(&path).unwrap();
    assert_eq!(read_ink(&db), ink);
    assert_eq!(db.int("SELECT count(*) FROM node WHERE deleted IS NULL", &[]).unwrap(), Some(3));
    assert_eq!(db.int("SELECT parent FROM node WHERE id=?", &[page.into()]).unwrap(), Some(section));
    assert_eq!(db.int("SELECT parent FROM node WHERE id=?", &[section.into()]).unwrap(), Some(book));
}


#[test]
fn exact_marker_budget_refuses_only_the_extra_lift_and_keeps_history_usable() {
    use crate::demo_lifecycle::Notice;
    use nightink::model::{Pen, PenKind};
    let t = Temp::new(); let path = t.path();
    let (mut life, owner, _) = open(&path);
    assert!(life.set_viewport(Viewport::new(4.0 / 3.0, 0.0).unwrap()));
    assert!(life.set_pen(Pen { kind: PenKind::Highlighter, color: [240, 220, 30], width_mm: 50.0 }));
    let send = |life: &mut Life<BridgePort>, kind, tick, x| {
        let mut packet = mouse(kind, tick, x);
        packet.point.as_mut().unwrap().y = 200.0;
        life.begin_dispatch(false, false);
        life.packet(packet);
        life.pump_after(After::default());
    };
    let mut tick = 10;
    for i in 0..7 {
        let (tag, ink, _) = frame_for(&mut life, 800, 400);
        assert_eq!(ink.len(), i);
        paint(&mut life, tag, false);
        send(&mut life, Kind::Down, tick, 200.0);
        assert_eq!(life.bound(), Some(Device::Mouse));
        for step in 1..100 {
            send(&mut life, Kind::Move, tick + step, 200.0 + 4.0 * f64::from(step));
        }
        send(&mut life, Kind::Up, tick + 100, 596.0);
        settle_at(&mut life, (i as i64 + 1) * 2_000);
        tick += 101;
    }
    let (tag, seven, pixels) = frame_for(&mut life, 800, 400);
    assert_eq!(seven.len(), 7);
    assert!(seven.iter().all(|s| s.highlighter && s.samples.len() == 100));
    let id = Db::open_existing(&path).unwrap().int("SELECT min(id) FROM item", &[]).unwrap().unwrap();
    let copy = || nightink::page_edit::PageEdit::Remember { ids: vec![id] };
    assert!(life.transport().try_page_edit(tag.generation, copy()).is_err());
    paint(&mut life, tag, false);
    assert!(life.transport().try_page_edit(tag.generation + 1, copy()).is_err());
    life.transport().try_page_edit(tag.generation, copy()).unwrap();
    assert!(!life.messages().saving);
    settle_at(&mut life, 15_000);
    assert!(!life.transport().take_page_edit_reply().unwrap().unwrap().changed);
    let (tag, _, _) = frame_for(&mut life, 800, 400);
    paint(&mut life, tag, false);
    life.transport().try_page_edit(tag.generation, nightink::page_edit::PageEdit::Paste { dx: 0., dy: 0. }).unwrap();
    assert!(life.messages().saving);
    settle_at(&mut life, 15_000);
    assert_eq!(life.transport().take_page_edit_reply(), Some(Err(bridge::Reject::HistoryNotDrawable)));
    assert_eq!(life.transport().save_warning(), Some("Page edit exceeds drawing limits; nothing changed"));
    let (tag, retained, after) = frame_for(&mut life, 800, 400);
    assert_eq!(retained, seven);
    assert_eq!(after, pixels);
    paint(&mut life, tag, false);
    send(&mut life, Kind::Down, tick, 200.0);
    send(&mut life, Kind::Up, tick + 1, 200.0);
    settle_at(&mut life, 16_000);
    assert_eq!(life.notice(), Notice::RasterLimit);
    assert!(!life.transport().has_unverified_ink());
    let (tag, retained, after) = frame_for(&mut life, 800, 400);
    assert_eq!(retained, seven);
    assert_eq!(after, pixels);
    assert!(!life.history(History::Undo));
    paint(&mut life, tag, false);
    life.begin_dispatch(false, false);
    assert!(!life.history(History::Undo)); // A fresh frame alone cannot dismiss the loss.
    assert_eq!(life.lost_strokes(), 1);
    let title = life.title_notice("", "", "", crate::demo_lifecycle::TitleAdvice { escape: true, library_uncertain: false }).0;
    assert!(title.starts_with("Stroke not saved. Too much ink in this view. Press Esc. Then write in an emptier place.") && !title.contains("OK"));
    // The failed paste is a hint, not a second lost stroke. Keep the
    // immediate Esc instruction in the title and the hint in its own channel.
    let hint = "Page edit exceeds drawing limits; nothing changed";
    assert!(!title.contains(hint));
    assert_eq!(life.messages().hint, Some(hint));
    let mut browser = crate::demo_ui::browser::Browser::default();
    let mut version = life.transport().library_version().unwrap().clone();
    browser.follow(version.clone(), true);
    assert!(browser.live_ok_version(&mut life));
    browser.revision += 1;
    assert!(!browser.live_ok_version(&mut life));
    version.scope.activation += 1;
    browser.follow(version, true);
    assert!(!browser.live_ok_version(&mut life));
    crate::demo_ui::paint::tap_ok(&mut life, tag);
    life.pump_after(After::default());
    assert!(!life.loss_needs_ack());
    life.begin_dispatch(false, false);
    assert!(life.history(History::Undo));
    life.pump_after(After::default());
    settle_at(&mut life, 18_000);
    assert_eq!(frame_for(&mut life, 800, 400).1.len(), 6);
    quit(life, owner);
    assert_eq!(Db::open_existing(&path).unwrap().int("SELECT COUNT(*) FROM item", &[]).unwrap(), Some(6));
}

fn choose_control(life: &mut Life<BridgePort>, tag: PaintTag, tick: u32) -> PaintTag {
    use crate::demo_lifecycle::{PaintHit, Surface};
    let hit = PaintHit { ok: None, restore: None, export: false, tag, index: 0, lost: 0 };
    life.pump_before(Before::default());
    life.packet_on(mouse(Kind::Down, tick, 10.0), Surface::Controls(Some(hit)));
    assert!(life.bound_to_control());
    life.pump_after(After::default());
    life.pump_before(Before::default());
    life.packet_on(mouse(Kind::Up, tick + 1, 10.0), Surface::Controls(Some(hit)));
    let accepted = life.finish_control(Some(tag)).expect("single fresh control gesture");
    life.pump_after(After::default());
    accepted.tag
}

#[test]
fn active_over_budget_page_navigates_without_ink_or_history_authority() {
    use crate::ink::{mm_to_pt, Sample};
    use nightink::demo_bridge::LibraryResult;
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::library::{LibraryAction as A, LibraryKind, LibraryQuery as Q, Placement};
    let t = Temp::new(); let path = t.path();
    let editor = Editor::open(&path, 0).unwrap();
    let page = editor.page_id().unwrap();
    assert!(matches!(editor.close(0), CloseOutcome::Closed(r) if r.clean()));
    let section = Db::open_existing(&path).unwrap().int("SELECT parent FROM node WHERE id=?", &[page.into()]).unwrap();
    let mut editor = Editor::open(&path, 0).unwrap();
    let healthy = editor.apply_library_action(A::Create { kind: LibraryKind::Page, parent: section,
        name: "Good".into(), placement: Placement::End }, 1).unwrap().created.unwrap();
    // Seed a legal old document payload without using the desktop admission we are testing.
    let token = editor.reserve_contact(1, 2).unwrap();
    let marker = Stroke { color: [250, 230, 15], width_pt: mm_to_pt(50.0), highlighter: true,
        samples: (0..701).map(|i| Sample { x: 150.0 + (i % 2) as f32 * 3.0, y: 150.0, p: 0.5 }).collect() };
    editor.accept_stroke(token, marker, 3).unwrap();
    assert!(matches!(editor.close(4), CloseOutcome::Closed(r) if r.clean()));

    let (mut life, owner, _) = open(&path);
    let view = Viewport::new(4.0 / 3.0, 0.0).unwrap();
    assert!(life.set_viewport(view));
    let q = Visible { width: 800, height: 400, ..query(&life) };
    let raster_refusal = await_result(|| {
        life.drive();
        match life.transport().try_snapshot(q, |v, base| Renderer::default().render(v.width, v.height, v.viewport, base, None)) {
            Snapshot::Ready(result) => Some(result), Snapshot::Pending => None, Snapshot::Rejected => panic!("ink DTO itself should be supported"),
        }
    });
    assert_eq!(raster_refusal, Err(crate::demo_bitmap::Error::WorkLimit));
    life.resize_or_presentation_lost();
    life.transport().try_library_query(1, Q::Children { parent: section, offset: 0, limit: 6 }).unwrap();
    let reply = await_result(|| { life.drive(); life.transport().take_library_reply() });
    let proof = reply.recovery.unwrap();
    assert!(matches!(reply.result, LibraryResult::Snapshot(Ok(s)) if s.rows.iter().any(|r| r.id == healthy)));
    let tag = PaintTag { generation: life.desired().unwrap(), raster: 200 };
    assert!(life.transport().stage_recovery_presentation(tag, proof));
    paint(&mut life, tag, false);
    assert!(!life.history(History::Undo));
    packet(&mut life, Kind::Down, 10, 20.0);
    assert!(life.bound().is_none());
    let hit = choose_control(&mut life, tag, 20);
    life.transport().try_recovery_action(hit, proof, A::SelectPage { id: healthy }).unwrap();
    let reply = await_result(|| { life.drive(); life.transport().take_library_reply() });
    assert!(matches!(reply.result, LibraryResult::Action(Ok(a)) if a.changed && a.page == Some(healthy)));
    let next = life.transport().scope().unwrap();
    assert!(life.change_scope(next, view));
    assert!(!life.is_current() && !life.history(History::Undo));
    let (tag, ink, _) = frame_for(&mut life, 800, 400);
    assert!(ink.is_empty() && !life.is_current());
    paint(&mut life, tag, false);
    assert!(life.is_current());
    quit(life, owner);
    assert_eq!(Db::open_existing(&path).unwrap().int("SELECT COUNT(*) FROM item WHERE page=?", &[page.into()]).unwrap(), Some(1));
}

#[test]
fn first_page_with_empty_recycle_bin_requires_the_exact_painted_section() {
    use nightink::demo_bridge::LibraryResult;
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::library::{LibraryAction as A, LibraryKind, LibraryQuery as Q, Placement};
    let t = Temp::new(); let path = t.path();
    let editor = Editor::open(&path, 0).unwrap();
    let former = editor.page_id().unwrap();
    assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
    let db = Db::open_existing(&path).unwrap();
    let section = db.int("SELECT parent FROM node WHERE id=?", &[former.into()]).unwrap().unwrap();
    db.run("DELETE FROM node WHERE id=?", &[former.into()]).unwrap();
    drop(db);
    let (mut b, owner) = bridge::launch(path.clone(), 2).unwrap();
    let Update::RecoveryOpen(opened) = await_update(&mut b) else { panic!("page-less opening") };
    let view = Viewport::new(1.0, 0.0).unwrap();
    let mut life = Life::new_recovery(opened.scope.opening, opened.scope.activation, view, BridgePort::opened(b).unwrap());
    life.transport().set_test_time(3);
    let create = || A::Create { kind: LibraryKind::Page, parent: Some(section), name: "My first page".into(), placement: Placement::End };
    let mut tick = 10;
    for (query, allowed) in [(Q::Trash { offset: 0, limit: 6 }, false),
        (Q::Children { parent: Some(section), offset: 0, limit: 6 }, true)] {
        life.invalidate();
        life.transport().try_library_query(1, query).unwrap();
        let reply = await_result(|| { life.drive(); life.transport().take_library_reply() });
        assert!(matches!(reply.result, LibraryResult::Snapshot(Ok(s)) if s.rows.is_empty() && s.page.is_none()));
        let proof = reply.recovery.unwrap();
        let tag = PaintTag { generation: life.desired().unwrap(), raster: 210 + u64::from(tick) };
        assert!(life.transport().stage_recovery_presentation(tag, proof));
        assert_eq!(life.transport().try_recovery_action(tag, proof, create()), Err(TryError::Stale));
        paint(&mut life, tag, false);
        let hit = choose_control(&mut life, tag, tick);
        assert_eq!(Db::open_existing(&path).unwrap().int("SELECT COUNT(*) FROM node WHERE kind=3", &[]).unwrap(), Some(0));
        life.transport().try_recovery_action(hit, proof, create()).unwrap();
        let reply = await_result(|| { life.drive(); life.transport().take_library_reply() });
        if allowed {
            assert!(matches!(reply.result, LibraryResult::Action(Ok(a)) if a.changed && a.created.is_some() && a.created == a.page));
        } else {
            assert!(matches!(reply.result, LibraryResult::Rejected(bridge::Reject::Stale)));
            assert!(life.scope().is_none());
        }
        assert_eq!(life.transport().try_recovery_action(tag, proof, create()), Err(TryError::Stale));
        tick += 2;
    }
    let page = life.transport().scope().unwrap();
    assert!(life.change_scope(page, view));
    assert!(!life.is_current());
    let (tag, ink, _) = frame(&mut life);
    assert!(ink.is_empty() && !life.is_current());
    paint(&mut life, tag, false);
    assert!(life.is_current());
    quit(life, owner);
    let (reopened, owner, _) = open(&path);
    assert_eq!(reopened.scope().unwrap().page, page.page);
    quit(reopened, owner);
}

mod read_overlap;

fn owner_list_reply(life: &mut Life<BridgePort>) -> bridge::LibraryUpdate {
    await_result(|| { life.drive(); life.transport().take_library_reply() })
}

fn ask_list(life: &mut Life<BridgePort>, list: &mut crate::demo_lifecycle::control_list::ControlList, query: nightink::library::LibraryQuery) {
    assert!(list.needs_query());
    let rev = life.transport().library_version().unwrap().revision;
    life.transport().try_library_query(rev, query).unwrap();
    list.requested(query);
    assert!(list.awaiting_reply() && !list.needs_query());
}

fn read_list(life: &mut Life<BridgePort>, list: &mut crate::demo_lifecycle::control_list::ControlList, query: nightink::library::LibraryQuery) -> bridge::RecoveryProof {
    use crate::demo_lifecycle::control_list::ListReply;
    ask_list(life, list, query);
    let reply = owner_list_reply(life);
    let rev = life.transport().library_version().unwrap().revision;
    assert!(matches!(list.receive(query, rev, reply), ListReply::Refreshed));
    assert!(!list.awaiting_reply() && !list.needs_query());
    list.proof().unwrap()
}

#[test]
fn new_page_in_an_empty_section_opens_there_and_undo_does_not_remove_it() {
    use nightink::library::{LibraryAction as A, LibraryError, LibraryKind, LibraryLists, Placement};
    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let book = life.transport().library_version().unwrap().position.as_ref().unwrap().notebook.0;
    let act = |life: &mut Life<BridgePort>, action| {
        let tag = frame(life).0;
        paint(life, tag, false);
        let rev = life.transport().library_version().unwrap().revision;
        life.transport().try_library_action(rev, tag.generation, action).unwrap();
        let bridge::LibraryResult::Action(result) = owner_list_reply(life).result else { panic!("expected action reply") };
        result
    };
    let make_section = |name: &str| A::Create {
        kind: LibraryKind::Section, parent: Some(book), name: name.into(), placement: Placement::End,
    };
    let gone = act(&mut life, make_section("Removed")).unwrap().created.unwrap();
    act(&mut life, A::SoftDelete { id: gone }).unwrap();
    assert_eq!(act(&mut life, A::NewPageIn { section: gone }), Err(LibraryError::InvalidState));
    assert_eq!(act(&mut life, A::NewPageIn { section: -1 }), Err(LibraryError::StaleNode));
    let section = act(&mut life, make_section("Empty")).unwrap().created.unwrap();
    let mut lists = LibraryLists::default();
    lists.follow(life.transport().library_version().unwrap());
    let selected = act(&mut life, lists.section_action(section)).unwrap();
    assert_eq!(selected.page, Some(opened.scope.page));
    let receipt = act(&mut life, A::NewPageIn { section }).unwrap();
    let page = receipt.created.unwrap();
    assert_eq!(receipt.page, Some(page));
    let scope = life.transport().scope().unwrap();
    assert!(life.change_scope(scope, life.viewport()));
    let p = life.transport().library_version().unwrap().position.as_ref().unwrap();
    assert_eq!((p.section.0, p.total), (section, 1));
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    assert!(life.history(History::Undo));
    settle(&mut life);
    assert_eq!(life.transport().save_warning(), Some("Nothing to undo on this page"));
    assert_eq!(life.transport().library_version().unwrap().scope.page, Some(page));
    quit(life, owner);

    let (mut life, owner, opened) = open(&t.path());
    assert_eq!(opened.scope.page, page);
    let p = life.transport().library_version().unwrap().position.as_ref().unwrap();
    assert_eq!((p.section.0, p.total), (section, 1));
    assert!(frame(&mut life).1.is_empty());
    quit(life, owner);
}

fn seeded_ink(db: &Db, page: i64, id: i64, stroke: Stroke) {
    use nightink::model::{encode_ink, Item};
    let item = Item::ink(id, id, stroke);
    let b = item.bounds;
    let data = encode_ink(item.stroke().unwrap());
    db.run("INSERT INTO item VALUES(?,?,1,?,?,?,?,?,?,NULL,0,?)", &[
        id.into(), page.into(), id.into(), (b.x0 as f64).into(), (b.y0 as f64).into(),
        (b.x1 as f64).into(), (b.y1 as f64).into(), ((b.h() > 400.0) as i64).into(), data.as_slice().into(),
    ]).unwrap();
}

#[test]
fn overview_truncated_page_keeps_sheet_buttons_and_shows_only_the_more_notice() {
    use crate::demo_ui::{browser::Browser, Act, Geometry, Metrics};
    use nightink::editor::{CloseOutcome, Editor};
    let temp = Temp::new();
    let editor = Editor::open(&temp.path(), 0).unwrap();
    let page = editor.page_id().unwrap();
    assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
    seeded_ink(&Db::open_existing(&temp.path()).unwrap(), page, 100, Stroke {
        color: [0; 3], width_pt: 2., highlighter: false,
        samples: vec![crate::ink::Sample { x: 20., y: 960_000., p: 0.5 }],
    });
    let (mut life, owner, _) = open(&temp.path());
    let tag = frame(&mut life).0;
    assert!(life.transport().overview_scope(tag.generation).is_none());
    paint(&mut life, tag, false);
    let scope = life.transport().overview_scope(tag.generation).unwrap();
    let map = await_result(|| life.transport().overview(tag.generation)).unwrap();
    assert!(map.truncated());
    let mut b = Browser::default();
    b.overview.open = true;
    let g = Geometry::new(Metrics::new(96), 720, 640).unwrap();
    assert!(b.overview.tick(Instant::now(), scope, Some(Ok(map)), life.viewport(), g, g.client().h));
    let palette = &life.transport().library_version().unwrap().palette;
    let out = b.scene(g, nightink::export_layout::ExportMode::A4, Some(palette), Default::default(),
        Default::default(), Default::default(), None, 0, None);
    assert!(out.cells.iter().any(|c| matches!(c.action, Some(Act::Sheet(0, _)))));
    assert!(out.cells.iter().any(|c| c.text == "More cannot be shown"));
    assert!(!out.cells.iter().any(|c| c.text == "Overview cannot be shown"));
    quit(life, owner);
}

fn dense_page(path: &Path, count: usize, samples: usize) {
    use crate::ink::Sample;
    use nightink::editor::{CloseOutcome, Editor};
    let editor = Editor::open(path, 0).unwrap();
    let page = editor.page_id().unwrap();
    assert!(matches!(editor.close(0), CloseOutcome::Closed(r) if r.clean()));
    let db = Db::open_existing(path).unwrap();
    seeded_ink(&db, page, 100, Stroke { color: [225, 40, 35], width_pt: 1.0, highlighter: false,
        samples: (0..samples).map(|i| Sample { x: 20.0 + i as f32 * 0.25, y: 22.0, p: 0.5 }).collect() });
    db.run("WITH RECURSIVE n(i) AS (SELECT 101 UNION ALL SELECT i+1 FROM n WHERE i<?) \
        INSERT INTO item SELECT i,page,kind,i,x0,y0,x1,y1,tall,asset,modified,data \
        FROM n CROSS JOIN item WHERE item.id=100", &[(99 + count as i64).into()]).unwrap();
}

#[test]
fn long_strokes_above_the_old_sample_limit_open_and_accept_ink() {
    let t = Temp::new();
    dense_page(&t.path(), 1640, 80);
    let (mut life, owner, _) = open(&t.path());
    let (tag, ink, _) = frame(&mut life);
    assert_eq!(ink.iter().map(|s| s.samples.len()).sum::<usize>(), 131_200);
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
    settle(&mut life);
    let saved = frame(&mut life).1;
    assert_eq!(saved.len(), 1641);
    assert_eq!(saved[..1640], ink);
    quit(life, owner);
}

#[test]
fn dense_selection_moves_cuts_and_erasures_refuse_atomically() {
    use nightink::{editor::EditError, model::Xform, page_edit::PageEdit};
    let t = Temp::new();
    dense_page(&t.path(), 4097, 1);
    let (mut life, owner, _) = open(&t.path());
    let (mut tag, ink, pixels) = frame(&mut life);
    paint(&mut life, tag, false);
    let ids = life.transport().lasso(tag.generation, &[(10., 10.), (30., 10.), (30., 30.), (10., 30.)])
        .unwrap().unwrap().ids;
    assert_eq!(ids.len(), 4097);
    for edit in [PageEdit::Transform { ids: ids.clone(), by: Xform::shift(1., 1.) }, PageEdit::Cut { ids },
        PageEdit::Erase { path: vec![(20., 22.)], radius_pt: 2., whole: true }]
    {
        life.transport().try_page_edit(tag.generation, edit).unwrap();
        settle(&mut life);
        assert_eq!(life.transport().take_page_edit_reply(), Some(Err(bridge::Reject::Editor(EditError::QueueFull))));
        assert!(life.transport().save_warning().unwrap().contains("Edit too large"));
        let (next, retained, after) = frame(&mut life);
        assert_eq!(retained, ink);
        assert_eq!(after, pixels);
        tag = next;
        paint(&mut life, tag, false);
    }
    quit(life, owner);
}

#[test]
fn two_waiting_lifts_fill_a_dense_view_and_only_the_next_lift_is_refused() {
    use crate::demo_lifecycle::Notice;
    let t = Temp::new();
    let full = bridge::MAX_VISIBLE_STROKES;
    dense_page(&t.path(), full - 3, 1);
    let (mut life, owner, _) = open(&t.path());
    let (tag, ink, _) = frame(&mut life);
    assert_eq!(ink.len(), full - 3);
    paint(&mut life, tag, false);
    for (tick, x) in [(1, 30.), (4, 40.), (7, 50.)] { quick_lift(&mut life, tick, x, true); }
    life.snapshot(|_, first, rest| assert!(first.is_some() && rest.len() == 2));
    for count in full - 2..=full {
        quick_durable(&mut life);
        let (tag, saved, _) = frame(&mut life);
        assert_eq!(saved.len(), count);
        assert_eq!(saved.last().unwrap().samples[0].x, 50. - (full - count) as f32 * 10.);
        paint(&mut life, tag, false);
    }
    quick_lift(&mut life, 10, 60., true);
    settle(&mut life);
    assert_eq!(life.notice(), Notice::RasterLimit);
    assert!(life.window_title("", "", "").contains("Stroke not saved"));
    assert!(!life.transport().has_unverified_ink());
    let retained = frame(&mut life).1;
    assert_eq!(retained.len(), full);
    life.begin_dispatch(true, false);
    life.pump_after(After::default());
    assert_eq!(life.lost_strokes(), 1);
    assert_eq!(life.close(), Close::ConfirmCancellation);
    crate::pump_tests::confirmed_loss_escape(&mut life);
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    assert_eq!(frame(&mut life).1, retained);
    quit(life, owner);
    assert_eq!(Db::open_existing(&t.path()).unwrap().int("SELECT count(*) FROM draft", &[]).unwrap(), Some(0));
}

#[test]
fn dense_top_of_only_page_has_wheel_escape_without_stale_canvas_permission() {
    use crate::demo_lifecycle::control_list::{ControlList, ListReply};
    use crate::ink::Sample;
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::library::{LibraryAction as A, LibraryQuery as Q};
    let t = Temp::new(); let path = t.path();
    let editor = Editor::open(&path, 0).unwrap();
    let page = editor.page_id().unwrap();
    assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
    let db = Db::open_existing(&path).unwrap();
    let section = db.int("SELECT parent FROM node WHERE id=?", &[page.into()]).unwrap();
    let tap = |y| Stroke { color: [225, 40, 35], width_pt: 2.0, highlighter: false,
        samples: vec![Sample { x: 20.0, y, p: 0.5 }] };
    db.exec("BEGIN IMMEDIATE").unwrap();
    let last = 100 + bridge::MAX_VISIBLE_STROKES as i64;
    for id in 100..=last { seeded_ink(&db, page, id, tap(20.0)); }
    let lower = tap(420.0);
    seeded_ink(&db, page, last + 1, lower.clone());
    db.exec("COMMIT").unwrap();
    let read = |db: &Db| {
        let mut q = db.prepare("SELECT id,page,kind,z,x0,y0,x1,y1,tall,asset,modified,data FROM item ORDER BY id").unwrap();
        let mut rows = Vec::new();
        while q.next().unwrap() {
            rows.push((q.int(0), q.int(1), q.int(2), q.int(3), q.real(4), q.real(5),
                q.real(6), q.real(7), q.int(8), q.opt_int(9), q.int(10), q.blob(11).to_vec()));
        }
        rows
    };
    let before = read(&db);
    assert_eq!(before.len(), bridge::MAX_VISIBLE_STROKES + 2);
    drop(db);

    let (mut life, owner, _) = open(&path);
    let initial_scope = life.scope();
    for (width, height) in [(160, 548), (1200, 900)] {
        life.resize_or_presentation_lost();
        let wanted = Visible { width, height, ..query(&life) };
        await_result(|| {
            life.drive();
            match life.transport().try_snapshot(wanted, |_, _| ()) {
                Snapshot::Rejected => Some(()), Snapshot::Pending => None,
                Snapshot::Ready(_) => panic!("the dense top must not silently drop ink"),
            }
        });
    }
    life.resize_or_presentation_lost();
    let pages = Q::Children { parent: section, offset: 0, limit: 6 };
    let mut list = ControlList::default();
    let proof = read_list(&mut life, &mut list, pages);
    assert_eq!(list.snapshot().unwrap().rows.iter().map(|r| r.id).collect::<Vec<_>>(), [page]);
    let old = PaintTag { generation: life.desired().unwrap(), raster: 900 };
    assert!(life.transport().stage_recovery_presentation(old, proof));
    paint(&mut life, old, false);
    assert!(life.is_current());
    assert!(!life.history(History::Undo));
    packet(&mut life, Kind::Down, 10, 20.0);
    assert!(life.bound().is_none());
    assert!(!life.scroll_page(-72.0), "a clamped wheel must not retire the scene");
    assert_eq!(life.desired(), Some(old.generation));
    assert!(life.scroll_page(360.0));
    list.retire();
    assert!(list.proof().is_none() && list.needs_query());
    assert_eq!(life.scope(), initial_scope);
    assert_eq!(life.viewport().scroll_y_pt(), 360.0);
    assert_eq!(life.transport().try_recovery_action(old, proof, A::SelectPage { id: page }), Err(TryError::Stale));
    paint(&mut life, old, false);
    assert!(!life.is_current() && !life.history(History::Undo));

    // If further geometry retires an in-flight query, even the same query/revision cannot
    // accept that old list's proof. Drain it and request exactly one replacement.
    ask_list(&mut life, &mut list, pages);
    assert!(!life.scroll_page(72.0), "owner must settle before another scroll");
    list.retire();
    assert!(!list.needs_query());
    let in_flight = owner_list_reply(&mut life);
    assert!(matches!(list.receive(pages, 1, in_flight), ListReply::Retired));
    assert!(list.proof().is_none() && list.needs_query());
    assert_ne!(read_list(&mut life, &mut list, pages), proof);

    let (fresh, ink, _) = frame(&mut life);
    assert_eq!(ink, [lower]);
    packet(&mut life, Kind::Down, 20, 20.0);
    assert!(life.bound().is_none() && !life.history(History::Undo));
    paint(&mut life, fresh, false);
    assert!(life.is_current());
    life.begin_dispatch(false, false);
    assert!(life.history(History::Undo));
    life.during_dispatch(false, true); // Prove it becomes available, but don't modify the fixture.
    life.pump_after(After::default());
    quit(life, owner);
    let db = Db::open_existing(&path).unwrap();
    assert_eq!(read(&db), before);
}

#[test]
fn no_op_page_selection_refreshes_fallback_proof_and_other_page_click_works() {
    use crate::demo_lifecycle::control_list::{ControlList, ListReply};
    use crate::ink::{mm_to_pt, Sample};
    use nightink::demo_bridge::LibraryResult;
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::library::{LibraryAction as A, LibraryKind, LibraryQuery as Q, Placement};
    let t = Temp::new(); let path = t.path();
    let editor = Editor::open(&path, 0).unwrap();
    let page = editor.page_id().unwrap();
    assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
    let section = Db::open_existing(&path).unwrap().int("SELECT parent FROM node WHERE id=?", &[page.into()]).unwrap();
    let mut editor = Editor::open(&path, 0).unwrap();
    let healthy = editor.apply_library_action(A::Create { kind: LibraryKind::Page, parent: section,
        name: "Good".into(), placement: Placement::End }, 2).unwrap().created.unwrap();
    assert_eq!(editor.apply_library_action(A::SelectPage { id: page }, 3).unwrap().page, Some(page));
    assert!(matches!(editor.close(4), CloseOutcome::Closed(r) if r.clean()));
    let marker = Stroke { color: [250, 230, 15], width_pt: mm_to_pt(50.0), highlighter: true,
        samples: (0..701).map(|i| Sample { x: 150.0 + (i % 2) as f32 * 3.0, y: 150.0, p: 0.5 }).collect() };
    seeded_ink(&Db::open_existing(&path).unwrap(), page, 101, marker);

    let (mut life, owner, opened) = open(&path);
    assert_eq!(opened.scope.page, page);
    let view = Viewport::new(4.0 / 3.0, 0.0).unwrap();
    assert!(life.set_viewport(view));
    let pages = Q::Children { parent: section, offset: 0, limit: 6 };
    let mut list = ControlList::default();
    let spent = read_list(&mut life, &mut list, pages);
    let (tag, ink, _) = frame_for(&mut life, 160, 548);
    assert_eq!(ink.len(), 1);
    paint(&mut life, tag, false);
    let hit = choose_control(&mut life, tag, 100);
    life.transport().try_library_action(1, hit.generation, A::SelectPage { id: page }).unwrap();
    list.retire(); // Same transition as accepting the action in the shell.
    let reply = owner_list_reply(&mut life);
    let rev = life.transport().library_version().unwrap().revision;
    assert_eq!(rev, 1);
    assert!(matches!(list.receive(pages, rev, reply), ListReply::Action(LibraryResult::Action(Ok(a))) if !a.changed && a.page == Some(page)));
    assert!(list.proof().is_none() && list.needs_query());
    let before_resize = read_list(&mut life, &mut list, pages);
    assert_ne!(before_resize, spent);

    life.resize_or_presentation_lost();
    list.retire();
    let wanted = Visible { width: 800, height: 548, ..query(&life) };
    let refusal = await_result(|| {
        life.drive();
        match life.transport().try_snapshot(wanted, |v, base| Renderer::default().render(v.width, v.height, v.viewport, base, None)) {
            Snapshot::Ready(result) => Some(result), Snapshot::Pending => None, Snapshot::Rejected => panic!("legal stored ink DTO"),
        }
    });
    assert_eq!(refusal, Err(crate::demo_bitmap::Error::WorkLimit));
    life.resize_or_presentation_lost();
    list.retire(); // Entry retires even a list available before this raster refusal.
    let stale = PaintTag { generation: life.desired().unwrap(), raster: 910 };
    assert!(life.transport().stage_recovery_presentation(stale, spent));
    paint(&mut life, stale, false);
    assert!(!life.is_current());
    let proof = read_list(&mut life, &mut list, pages);
    assert_ne!(proof, before_resize);
    assert!(list.snapshot().unwrap().rows.iter().any(|r| r.id == healthy));
    let current = PaintTag { raster: 911, ..stale };
    assert!(life.transport().stage_recovery_presentation(current, proof));
    paint(&mut life, current, false);
    let hit = choose_control(&mut life, current, 110);
    life.transport().try_recovery_action(hit, proof, A::SelectPage { id: healthy }).unwrap();
    list.retire();
    let reply = owner_list_reply(&mut life);
    assert!(matches!(list.receive(pages, 2, reply), ListReply::Action(LibraryResult::Action(Ok(a))) if a.changed && a.page == Some(healthy)));
    let scope = life.transport().scope().unwrap();
    assert!(life.change_scope(scope, view));
    assert!(!life.is_current() && !life.history(History::Undo));
    let (fresh, ink, _) = frame(&mut life);
    assert!(ink.is_empty());
    paint(&mut life, fresh, false);
    assert!(life.is_current());
    quit(life, owner);
}

fn notebook_only(path: &Path) -> (Life<BridgePort>, Supervisor, i64) {
    use nightink::editor::{CloseOutcome, Editor};
    let editor = Editor::open(path, 0).unwrap();
    assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
    let db = Db::open_existing(path).unwrap();
    let book = db.int("SELECT id FROM node WHERE kind=1", &[]).unwrap().unwrap();
    db.exec("DELETE FROM node WHERE kind IN (2,3)").unwrap();
    assert_eq!(db.int("SELECT COUNT(*) FROM node", &[]).unwrap(), Some(1));
    drop(db);
    let (mut bridge, owner) = bridge::launch(path.to_owned(), 2).unwrap();
    let Update::RecoveryOpen(opened) = await_update(&mut bridge) else { panic!("expected a page-less opening") };
    let mut life = Life::new_recovery(opened.scope.opening, opened.scope.activation, Viewport::new(1.0, 0.0).unwrap(), BridgePort::opened(bridge).unwrap());
    life.transport().set_test_time(3);
    (life, owner, book)
}

#[test]
fn notebook_only_shell_offers_new_only_on_proved_empty_children_list() {
    use crate::demo_lifecycle::control_list::{ControlList, ListReply};
    use nightink::library::{LibraryKind as K, LibraryQuery as Q};
    let t = Temp::new(); let path = t.path();
    let (mut life, owner, book) = notebook_only(&path);
    let mut list = ControlList::default();
    let children = Q::Children { parent: Some(book), offset: 0, limit: 6 };
    let trash = Q::Trash { offset: 0, limit: 6 };
    read_list(&mut life, &mut list, trash);
    assert!(list.snapshot().unwrap().rows.is_empty());
    assert!(list.empty_create(trash, K::Section).is_none());
    assert!(list.empty_create(children, K::Section).is_none());
    list.retire();
    let missing = Q::Children { parent: Some(book + 500), offset: 0, limit: 6 };
    ask_list(&mut life, &mut list, missing);
    let failure = owner_list_reply(&mut life);
    assert!(matches!(list.receive(missing, 1, failure), ListReply::Failed(e) if !e.is_uncertain()));
    assert!(list.proof().is_none() && !list.needs_query(), "a refused query must not spin");
    list.retire();
    read_list(&mut life, &mut list, children);
    assert_eq!(list.empty_create(children, K::Section), Some((K::Section, book)));
    assert!(list.empty_create(children, K::Notebook).is_none());
    assert!(list.empty_create(Q::Children { parent: Some(book), offset: 6, limit: 6 }, K::Section).is_none());
    assert!(list.empty_create(Q::Children { parent: Some(book + 500), offset: 0, limit: 6 }, K::Section).is_none());
    list.retire();
    assert!(list.empty_create(children, K::Section).is_none());
    assert!(!life.scroll_page(72.0), "page-less controls cannot scroll a canvas");
    quit(life, owner);
    assert_eq!(Db::open_existing(&path).unwrap().int("SELECT COUNT(*) FROM node", &[]).unwrap(), Some(1));
}

#[test]
fn integrated_notebook_only_explicit_section_then_page_uses_two_distinct_query_proofs() {
    use crate::demo_lifecycle::control_list::{ControlList, ListReply};
    use nightink::demo_bridge::LibraryResult;
    use nightink::library::{LibraryAction as A, LibraryKind as K, LibraryQuery as Q, Placement};
    let t = Temp::new(); let path = t.path();
    let (mut life, owner, book) = notebook_only(&path);
    let mut list = ControlList::default();
    let children = |parent| Q::Children { parent: Some(parent), offset: 0, limit: 6 };
    let create = |life: &mut Life<BridgePort>, list: &mut ControlList, kind, parent, tick: u32| {
        let query = children(parent);
        let proof = read_list(life, list, query);
        let (kind, parent) = list.empty_create(query, kind).expect("exact empty owner list");
        let action = || A::Create { kind, parent: Some(parent), placement: Placement::End, name: format!("First {kind:?}") };
        let start = PaintTag { generation: life.desired().unwrap(), raster: u64::from(tick) };
        assert!(life.transport().stage_recovery_presentation(start, proof));
        paint(life, start, false);
        choose_control(life, start, tick); // New opens the form; it never submits a write.
        life.invalidate();
        let confirm = PaintTag { generation: life.desired().unwrap(), raster: u64::from(tick) + 1 };
        assert_eq!(life.transport().try_recovery_action(start, proof, action()), Err(TryError::Stale));
        assert!(life.transport().stage_recovery_presentation(confirm, proof));
        assert_eq!(life.transport().try_recovery_action(confirm, proof, action()), Err(TryError::Stale));
        paint(life, confirm, false);
        let hit = choose_control(life, confirm, tick + 2);
        life.transport().try_recovery_action(hit, proof, action()).unwrap();
        list.retire();
        let reply = owner_list_reply(life);
        let rev = life.transport().library_version().unwrap().revision;
        let ListReply::Action(LibraryResult::Action(Ok(receipt))) = list.receive(query, rev, reply) else {
            panic!("exact {kind:?} create must be authorized by the separate bridge grant");
        };
        assert_eq!(life.transport().try_recovery_action(hit, proof, action()), Err(TryError::Stale));
        assert!(receipt.changed && receipt.created.is_some());
        (receipt, proof)
    };
    let (section, section_proof) = create(&mut life, &mut list, K::Section, book, 10);
    assert!(section.page.is_none() && life.transport().scope().is_none());
    assert_eq!(Db::open_existing(&path).unwrap().int("SELECT COUNT(*) FROM node WHERE kind=3", &[]).unwrap(), Some(0));
    let section = section.created.unwrap();
    let notebook_proof = read_list(&mut life, &mut list, children(book));
    assert_ne!(notebook_proof, section_proof);
    assert!(list.snapshot().unwrap().rows.iter().any(|r| r.id == section && r.kind == K::Section));
    assert!(list.empty_create(children(book), K::Section).is_none());
    let tag = PaintTag { generation: life.desired().unwrap(), raster: 20 };
    assert!(life.transport().stage_recovery_presentation(tag, notebook_proof));
    paint(&mut life, tag, false);
    choose_control(&mut life, tag, 20); // Open the proved new section before requesting its pages.
    life.invalidate();
    list.retire();
    let (page, page_proof) = create(&mut life, &mut list, K::Page, section, 30);
    assert_ne!(section_proof, page_proof);
    assert_eq!(page.page, page.created);
    let scope = life.transport().scope().unwrap();
    let view = life.viewport();
    assert!(life.change_scope(scope, view));
    assert!(!life.is_current());
    let (tag, ink, _) = frame(&mut life);
    assert!(ink.is_empty());
    paint(&mut life, tag, false);
    assert!(life.is_current());
    quit(life, owner);
    let (reopened, owner, _) = open(&path);
    assert_eq!(reopened.scope().unwrap().page, scope.page);
    quit(reopened, owner);
}

#[test]
fn admitted_wheel_steps_precede_new_list_reads_and_clamped_wheel_refreshes() {
    use crate::demo_lifecycle::control_list::{ControlList, ListReply};
    use nightink::library::LibraryQuery;
    let t = Temp::new();
    let path = t.path();
    let (mut life, owner, _) = open(&path);
    let scope = life.scope();
    let revision = life.transport().library_version().unwrap().revision;
    let query = LibraryQuery::Children { parent: None, offset: 0, limit: 6 };
    let mut list = ControlList::default();
    // As on fallback entry, the previous scene and its list are retired. With the old
    // dispatch order a fresh read here made the actual port busy before the wheel ran.
    list.retire();
    for expected in [72.0, 144.0] {
        assert!(life.can_scroll_page() && list.needs_query());
        let mut wheel = 72.0; // Admitted by the shell while this page and owner were idle.
        let generation = life.desired();
        assert!(list.finish_dispatch(&mut life, &mut wheel, query, revision, false, false));
        assert_eq!(life.viewport().scroll_y_pt(), expected);
        assert_eq!(wheel, 0.0);
        assert_eq!(life.scope(), scope);
        assert_ne!(life.desired(), generation);
        assert!(!life.is_current() && !life.history(History::Undo));
        assert!(list.needs_query() && !life.transport().owner_needs_settlement());
    }

    let mut idle = 0.0;
    let generation = life.desired();
    assert!(!list.finish_dispatch(&mut life, &mut idle, query, revision, false, false));
    assert!(list.awaiting_reply() && life.transport().owner_needs_settlement());
    assert!(!life.can_scroll_page());
    // That busy state is real, not a fake port's choice. Pending geometry may not bypass
    // a request that was already outstanding before the end-of-dispatch policy runs.
    let mut stale_wheel = 72.0;
    assert!(!list.finish_dispatch(&mut life, &mut stale_wheel, query, revision, false, false));
    assert_eq!(stale_wheel, 0.0);
    assert_eq!(life.viewport().scroll_y_pt(), 144.0);
    assert_eq!(life.desired(), generation);
    let reply = owner_list_reply(&mut life);
    assert!(matches!(list.receive(query, revision, reply), ListReply::Refreshed));
    assert!(list.proof().is_some() && !list.needs_query());
    assert!(!list.finish_dispatch(&mut life, &mut idle, query, revision, false, false));
    assert!(!life.transport().owner_needs_settlement());

    let mut back_to_top = -144.0;
    assert!(list.finish_dispatch(&mut life, &mut back_to_top, query, revision, false, false));
    assert!(list.needs_query() && !life.transport().owner_needs_settlement());
    assert_eq!(life.viewport().scroll_y_pt(), 0.0);
    let generation = life.desired();
    let mut clamped = -72.0;
    assert!(!list.finish_dispatch(&mut life, &mut clamped, query, revision, false, false));
    assert_eq!(clamped, 0.0);
    assert_eq!(life.desired(), generation, "no geometry change must not invalidate paint");
    assert!(list.awaiting_reply() && life.transport().owner_needs_settlement());
    let reply = owner_list_reply(&mut life);
    assert!(matches!(list.receive(query, revision, reply), ListReply::Refreshed));
    assert!(!list.needs_query());
    assert!(!list.finish_dispatch(&mut life, &mut clamped, query, revision, false, false));
    assert!(!life.transport().owner_needs_settlement());
    quit(life, owner);
}

#[test]
fn globally_refused_only_page_can_create_and_open_blank_sibling_with_or_without_trash() {
    use crate::demo_lifecycle::control_list::{ControlList, ListReply};
    use crate::ink::Sample;
    use nightink::demo_bridge::LibraryResult;
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::library::{LibraryAction as A, LibraryKind as K, LibraryQuery as Q, Placement};

    for with_trash in [false, true] {
        let t = Temp::new(); let path = t.path();
        let editor = Editor::open(&path, 0).unwrap();
        let old_page = editor.page_id().unwrap();
        assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
        let db = Db::open_existing(&path).unwrap();
        let parent = |id: i64| db.int("SELECT parent FROM node WHERE id=?", &[id.into()]).unwrap().unwrap();
        let section = parent(old_page);
        let book = parent(section);
        drop(db);
        let mut editor = Editor::open(&path, 2).unwrap();
        let wrong_section = editor.apply_library_action(A::Create { kind: K::Section, parent: Some(book),
            name: "An unrelated Section".into(), placement: Placement::End }, 2).unwrap().created.unwrap();
        let deleted = with_trash.then(|| editor.apply_library_action(A::Create { kind: K::Page, parent: Some(section),
            name: "Deleted original".into(), placement: Placement::End }, 3).unwrap().created.unwrap());
        assert!(matches!(editor.close(4), CloseOutcome::Closed(r) if r.clean()));

        let db = Db::open_existing(&path).unwrap();
        let dot = |x, y| Sample { x, y, p: 0.5 };
        let tall = Stroke { color: [221, 193, 21], width_pt: 2.0, highlighter: false,
            samples: vec![dot(5000.0, 10.0), dot(5000.0, 450.0)] };
        let healthy = Stroke { color: [190, 160, 121], width_pt: 2.0, highlighter: false,
            samples: vec![dot(45.0, 36.0)] };
        db.exec("BEGIN IMMEDIATE").unwrap();
        for id in 100_000..132_769 { seeded_ink(&db, old_page, id, tall.clone()); }
        if let Some(deleted) = deleted {
            seeded_ink(&db, deleted, 132_769, healthy.clone());
            db.run("UPDATE node SET deleted=900 WHERE id=?", &[deleted.into()]).unwrap();
        }
        db.exec("COMMIT").unwrap();
        let saved_rows = |db: &Db, page: i64| {
            let mut rows = db.prepare("SELECT id,kind,z,x0,y0,x1,y1,tall,asset,modified,data FROM item WHERE page=? ORDER BY id").unwrap();
            rows.bind(&[page.into()]).unwrap();
            let mut found = Vec::new();
            while rows.next().unwrap() {
                found.push((rows.int(0), rows.int(1), rows.int(2), [rows.real(3), rows.real(4), rows.real(5), rows.real(6)],
                    rows.int(7), rows.opt_int(8), rows.int(9), rows.blob(10).to_vec()));
            }
            found
        };
        let originals = saved_rows(&db, old_page);
        assert_eq!(originals.len(), 32_769);
        assert!(originals.iter().all(|row| row.4 == 1));
        let deleted_rows = deleted.map(|page| saved_rows(&db, page));
        assert_eq!(db.int("SELECT COUNT(*) FROM node WHERE kind=3 AND deleted IS NULL", &[]).unwrap(), Some(1));
        drop(db);

        let (mut life, owner, opened) = open(&path);
        assert_eq!(opened.scope.page, old_page);
        for (height, delta) in [(548, 0.0), (1000, 720.0)] {
            if delta != 0.0 { assert!(life.scroll_page(delta)); }
            let wanted = Visible { width: 800, height, ..query(&life) };
            await_result(|| {
                life.drive();
                match life.transport().try_snapshot(wanted, |_, _| ()) {
                    Snapshot::Rejected => Some(()), Snapshot::Pending => None,
                    Snapshot::Ready(_) => panic!("the global tall index cannot be made drawable by scrolling"),
                }
            });
        }
        life.resize_or_presentation_lost();
        let mut list = ControlList::default();
        let pages = Q::Children { parent: Some(section), offset: 0, limit: 6 };
        let trash = Q::Trash { offset: 0, limit: 6 };
        let current = Some(old_page);
        let create = || A::Create { kind: K::Page, parent: Some(section), placement: Placement::End, name: "Safe blank page".into() };
        let old = read_list(&mut life, &mut list, pages);
        assert_eq!(list.controls_create(pages, K::Page, current), Some((K::Page, section)));
        assert_eq!(list.snapshot().unwrap().rows.iter().map(|r| r.id).collect::<Vec<_>>(), [old_page]);
        list.retire();
        let trash_proof = read_list(&mut life, &mut list, trash);
        assert_eq!(list.snapshot().unwrap().rows.iter().map(|r| r.id).collect::<Vec<_>>(), deleted.into_iter().collect::<Vec<_>>());
        assert!(list.controls_create(trash, K::Page, current).is_none());
        assert!(list.controls_create(pages, K::Page, current).is_none());
        let tag = PaintTag { generation: life.desired().unwrap(), raster: 350 };
        assert!(life.transport().stage_recovery_presentation(tag, old));
        paint(&mut life, tag, false);
        assert!(!life.is_current());
        assert_eq!(life.transport().try_recovery_action(tag, old, create()), Err(TryError::Stale));
        assert!(life.transport().stage_recovery_presentation(tag, trash_proof));
        paint(&mut life, tag, false);
        let wrong = deleted.map_or_else(create, |id| A::Restore { id });
        life.transport().try_recovery_action(tag, trash_proof, wrong).unwrap();
        let rejected = owner_list_reply(&mut life);
        assert!(matches!(rejected.result, LibraryResult::Rejected(bridge::Reject::Stale)));
        list.retire();
        assert_eq!(Db::open_existing(&path).unwrap().int("SELECT COUNT(*) FROM node WHERE kind=3 AND deleted IS NULL", &[]).unwrap(), Some(1));
        if let Some(page) = deleted {
            assert_eq!(Db::open_existing(&path).unwrap().int("SELECT deleted FROM node WHERE id=?", &[page.into()]).unwrap(), Some(900));
        }

        let mut tick = 30;
        for (q, wrong) in [
            (Q::Children { parent: Some(section), offset: 1, limit: 6 }, create()),
            (pages, A::Create { kind: K::Page, parent: Some(wrong_section), placement: Placement::End, name: "Wrong parent".into() }),
            (pages, A::Create { kind: K::Section, parent: Some(section), placement: Placement::End, name: "Wrong kind".into() }),
            (pages, A::Create { kind: K::Page, parent: Some(section), placement: Placement::Before(old_page), name: "Wrong placement".into() }),
        ] {
            let proof = read_list(&mut life, &mut list, q);
            let tag = PaintTag { generation: life.desired().unwrap(), raster: u64::from(tick) };
            assert!(life.transport().stage_recovery_presentation(tag, proof));
            paint(&mut life, tag, false);
            let hit = choose_control(&mut life, tag, tick);
            life.transport().try_recovery_action(hit, proof, wrong).unwrap();
            let rejected = owner_list_reply(&mut life);
            assert!(matches!(rejected.result, LibraryResult::Rejected(bridge::Reject::Stale)));
            assert_eq!(life.transport().try_recovery_action(hit, proof, create()), Err(TryError::Stale));
            list.retire();
            tick += 4;
        }

        let proof = read_list(&mut life, &mut list, pages);
        let (kind, parent) = list.controls_create(pages, K::Page, current).unwrap();
        let new_button = PaintTag { generation: life.desired().unwrap(), raster: 400 };
        assert!(life.transport().stage_recovery_presentation(new_button, proof));
        paint(&mut life, new_button, false);
        assert!(!life.history(History::Undo));
        choose_control(&mut life, new_button, tick); // New opens the form, without mutation.
        assert_eq!(Db::open_existing(&path).unwrap().int("SELECT COUNT(*) FROM node WHERE kind=3 AND deleted IS NULL", &[]).unwrap(), Some(1));
        life.invalidate();
        assert_eq!(life.transport().try_recovery_action(new_button, proof, create()), Err(TryError::Stale));
        let form = PaintTag { generation: life.desired().unwrap(), raster: 401 };
        assert!(life.transport().stage_recovery_presentation(form, proof));
        assert_eq!(life.transport().try_recovery_action(form, proof, create()), Err(TryError::Stale));
        paint(&mut life, form, false);
        let hit = choose_control(&mut life, form, tick + 2);
        life.transport().try_recovery_action(hit, proof, A::Create { kind, parent: Some(parent),
            placement: Placement::End, name: "Safe blank page".into() }).unwrap();
        list.retire();
        let reply = owner_list_reply(&mut life);
        let rev = life.transport().library_version().unwrap().revision;
        let ListReply::Action(LibraryResult::Action(Ok(receipt))) = list.receive(pages, rev, reply) else { panic!("the exact sibling create must commit") };
        let new_page = receipt.created.unwrap();
        assert!(receipt.changed && new_page != old_page && receipt.page == Some(old_page));

        let proof = read_list(&mut life, &mut list, pages);
        assert!(list.controls_create(pages, K::Page, current).is_none(), "two living pages no longer confer the narrow grant");
        assert!(list.snapshot().unwrap().rows.iter().any(|r| r.id == new_page));
        let grown = PaintTag { generation: life.desired().unwrap(), raster: 402 };
        assert!(life.transport().stage_recovery_presentation(grown, proof));
        paint(&mut life, grown, false);
        assert_eq!(life.transport().try_recovery_action(form, proof, create()), Err(TryError::Stale));
        life.transport().try_recovery_action(grown, proof, create()).unwrap();
        let reply = owner_list_reply(&mut life);
        assert!(matches!(reply.result, LibraryResult::Rejected(bridge::Reject::Stale)));
        list.retire();
        let proof = read_list(&mut life, &mut list, pages);
        let nav = PaintTag { generation: life.desired().unwrap(), raster: 403 };
        assert!(life.transport().stage_recovery_presentation(nav, proof));
        paint(&mut life, nav, false);
        let hit = choose_control(&mut life, nav, tick + 4);
        life.transport().try_recovery_action(hit, proof, A::SelectPage { id: new_page }).unwrap();
        list.retire();
        let reply = owner_list_reply(&mut life);
        assert!(matches!(reply.result, LibraryResult::Action(Ok(a)) if a.changed && a.page == Some(new_page)));
        let view = Viewport::new(1.0, 0.0).unwrap();
        let scope = life.transport().scope().unwrap();
        assert!(life.change_scope(scope, view));
        let (new_canvas, ink, _) = frame(&mut life);
        assert!(ink.is_empty());
        packet(&mut life, Kind::Down, tick + 6, 20.0);
        assert!(life.bound().is_none() && !life.history(History::Undo));
        paint(&mut life, new_canvas, false);
        genuine_lift(&mut life, tick + 10);
        settle(&mut life);
        assert_eq!(frame(&mut life).1.len(), 1);

        if let Some(page) = deleted {
            life.invalidate();
            read_list(&mut life, &mut list, trash);
            assert!(list.snapshot().unwrap().rows.iter().any(|r| r.id == page && r.deleted.is_some()));
            let (new_canvas, ink, _) = frame(&mut life);
            assert_eq!(ink.len(), 1);
            paint(&mut life, new_canvas, false);
            let hit = choose_control(&mut life, new_canvas, tick + 20);
            let revision = life.transport().library_version().unwrap().revision;
            life.transport().try_library_action(revision, hit.generation, A::Restore { id: page }).unwrap();
            list.retire();
            let reply = owner_list_reply(&mut life);
            assert!(matches!(reply.result, LibraryResult::Action(Ok(a)) if a.changed && a.page == Some(new_page) && a.affected == [page]));
        }
        quit(life, owner);
        let (mut reopened, reopened_owner, version) = open(&path);
        assert_eq!(version.scope.page, new_page);
        assert_eq!(frame(&mut reopened).1.len(), 1);
        quit(reopened, reopened_owner);
        let db = Db::open_existing(&path).unwrap();
        assert_eq!(saved_rows(&db, old_page), originals);
        assert_eq!(db.int("SELECT deleted FROM node WHERE id=?", &[old_page.into()]).unwrap(), None);
        if let Some(page) = deleted {
            assert_eq!(db.int("SELECT deleted FROM node WHERE id=?", &[page.into()]).unwrap(), None);
            assert_eq!(saved_rows(&db, page), deleted_rows.unwrap());
        }
    }
}

#[test]
fn new_previous_next_and_list_restore_places_for_the_current_canvas() {
    use crate::demo_ui::{Geometry, Metrics};
    use crate::view_navigation::{bookmark, Limits, Navigation};
    use nightink::library::LibraryAction as A;
    let tmp = Temp::new();
    let (mut life, owner, opened) = open(&tmp.path());
    let first = opened.scope.page;
    let dpi = Metrics::new(144);
    let full = Geometry::layout(dpi, 1200, 480, false).unwrap().canvas;
    let strip = Geometry::layout(dpi, 1200, 480, true).unwrap().canvas;
    let top = Viewport::new(dpi.page_scale(), 0.).unwrap();
    let right = Viewport::with_offset(4., 2850., 8000.).unwrap();
    let second = Viewport::with_offset(3., 90., 600.).unwrap();
    let mut nav = Navigation::default();
    let mut canvas = full;
    assert!(life.set_viewport(right));
    let mut written = Vec::new();
    for (step, target) in [full, strip, strip, full].into_iter().enumerate() {
        let view = life.viewport();
        let (tag, ink, _) = frame_for(&mut life, canvas.w as u32, canvas.h as u32);
        paint(&mut life, tag, false);
        if step < 2 {
            assert!(ink.is_empty());
            genuine_lift(&mut life, 10 + step as u32 * 10);
        } else {
            // Previous returns to A even though B has the newest stroke; Next returns to B.
            assert_eq!(ink, written[step - 2]);
            assert!(life.history(History::Undo));
        }
        settle(&mut life);
        assert_eq!(life.viewport(), view);
        let (tag, ink, _) = frame_for(&mut life, canvas.w as u32, canvas.h as u32);
        if step < 2 { assert_eq!(ink.len(), 1); written.push(ink); }
        else { assert!(ink.is_empty()); }
        paint(&mut life, tag, false);
        let version = life.transport().library_version().unwrap();
        let revision = version.revision;
        let p = version.position.as_ref().unwrap();
        let action = match step {
            0 => A::NewPage,
            1 => A::SelectPage { id: p.previous.unwrap() },
            2 => A::SelectPage { id: p.next.unwrap() },
            _ => A::SelectPage { id: first }, // list row
        };
        life.transport().try_library_action(revision, tag.generation, action).unwrap();
        assert!(matches!(owner_list_reply(&mut life).result, bridge::LibraryResult::Action(Ok(_))));
        let next = life.transport().scope().unwrap();
        let previous = (life.scope(), life.viewport());
        assert!(life.change_scope(next, top));
        nav.switched(previous.0, previous.1, dpi.page_scale(), next, Default::default());
        canvas = target;
        let limits = Limits::new(canvas.w, canvas.h, dpi.page_scale());
        if let Some(view) = nav.restore.take() { assert!(life.set_viewport(limits.restore(view))); }
        assert!(!life.is_current());
        assert_eq!(next.page == u64::try_from(first).unwrap(), step == 1 || step == 3);
        match step {
            0 => { assert_eq!(life.viewport(), top); assert!(life.set_viewport(second)); }
            2 => assert_eq!(life.viewport(), second),
            // Width increased to 1200 px: only x clamps, to 3072 - 1200 / 4.
            _ => assert_eq!(life.viewport(), Viewport::with_offset(4., 2772., 8000.).unwrap()),
        }
    }
    assert!(life.set_viewport(right));
    let tag = frame_for(&mut life, full.w as u32, full.h as u32).0;
    paint(&mut life, tag, false);
    assert!(life.history(History::Redo)); // A's stroke, not the more recently undone one on B.
    settle(&mut life);
    let (tag, ink, _) = frame_for(&mut life, full.w as u32, full.h as u32);
    assert_eq!(ink, written[0]);
    paint(&mut life, tag, false);
    assert_eq!(life.viewport(), right);
    let scope = life.scope().unwrap();
    life.transport().remember_on_close(scope, bookmark(right, dpi.page_scale()));
    quit(life, owner);
    let (mut life, owner, opened) = open(&tmp.path());
    assert_eq!(opened.scope.page, first);
    let version = life.transport().library_version().unwrap();
    assert!(version.position.as_ref().unwrap().next.is_some());
    let saved = version.resume.unwrap();
    assert_eq!(Limits::new(full.w, full.h, dpi.page_scale()).restore(saved), right);
    let restored = Limits::new(strip.w, strip.h, dpi.page_scale()).restore(saved);
    assert_eq!(restored, Viewport::with_offset(4., 2772., 8000.).unwrap());
    assert!(life.set_viewport(restored));
    let (tag, ink, _) = frame_for(&mut life, strip.w as u32, strip.h as u32);
    assert_eq!(ink, written[0]);
    paint(&mut life, tag, false);
    assert!(life.is_current());
    quit(life, owner);
}

#[test]
fn view_returns_by_page_id_and_reopens_at_the_last_painted_jump() {
    use crate::view_navigation::{bookmark, Jump, Limits, Navigation};
    use nightink::library::{LibraryAction as A, LibraryKind, Placement};
    use nightink::editor::{CloseOutcome, Editor};
    let tmp = Temp::new();
    let mut editor = Editor::open(&tmp.path(), 0).unwrap();
    let page = editor.page_id().unwrap();
    let parent = editor.nodes().find(|n| n.id == page).unwrap().parent;
    let other = editor.apply_library_action(A::Create { kind: LibraryKind::Page, parent,
        name: "Other".into(), placement: Placement::End }, 1).unwrap().created.unwrap();
    editor.apply_library_action(A::SelectPage { id: page }, 2).unwrap();
    assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));
    let (mut life, owner, _) = open(&tmp.path());
    let limits = Limits::new(96, 96, 1.0);
    let top = Viewport::new(1.0, 0.0).unwrap();
    let deep = limits.bound(2.0, 2130., 810_000.);
    let mut nav = Navigation::default();
    assert!(life.set_viewport(deep));
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
    assert!(life.navigation_generation().is_none());
    settle(&mut life);
    let mut switch = |action| {
        let tag = frame(&mut life).0;
        paint(&mut life, tag, false);
        let revision = life.transport().library_version().unwrap().revision;
        life.transport().try_library_action(revision, tag.generation, action).unwrap();
        assert!(matches!(owner_list_reply(&mut life).result, bridge::LibraryResult::Action(Ok(_))));
        let next = life.transport().scope().unwrap();
        let previous = (life.scope(), life.viewport());
        assert!(life.change_scope(next, top));
        nav.switched(previous.0, previous.1, limits.normal, next, Default::default());
        if let Some(view) = nav.restore.take() { assert!(life.set_viewport(limits.restore(view))); }
        assert!(!life.is_current());
        life.viewport()
    };
    assert_eq!(switch(A::SelectPage { id: other }), top);
    assert_eq!(switch(A::SelectPage { id: page }), deep);

    // Return to the top, then prepare the actual offscreen ink via the same two-frame path as pan.
    let first = limits.jump(deep, Jump::Top, None);
    assert!(life.set_viewport(first));
    let (tag, ink, _) = frame(&mut life);
    assert!(ink.is_empty());
    paint(&mut life, tag, false);
    let last = life.transport().last_writing(tag.generation).unwrap();
    assert!(last.is_some_and(|(x, y)| x > 2130. && y > 810_000.));
    nav.set_target(limits.jump(first, Jump::Last, last), first);
    let target = nav.target.unwrap();
    let visible = Visible { generation: life.navigation_generation().unwrap(), viewport: target, ..query(&life) };
    await_result(|| {
        life.drive();
        match life.transport().try_navigation(visible, |strokes, _| assert_eq!(strokes.len(), 1)) {
            Snapshot::Ready(()) => Some(()), Snapshot::Pending => None, Snapshot::Rejected => panic!("jump rejected"),
        }
    });
    assert!(life.transport().adopt_navigation(visible));
    assert!(life.set_viewport(target));
    let shown = PaintTag { generation: visible.generation, raster: tag.raster + 1 };
    assert!(!life.settle_navigation_paint(shown, probe(tag, false)));
    assert!(!life.is_current());
    assert!(life.settle_navigation_paint(shown, probe(shown, false)));
    genuine_lift(&mut life, 30);
    settle_at(&mut life, 4000);
    let scope = life.scope().unwrap();
    life.transport().remember_on_close(scope, bookmark(target, limits.normal));
    quit(life, owner);

    let (mut life, owner, reopened) = open(&tmp.path());
    assert_eq!(reopened.scope.page, page);
    let saved = life.transport().library_version().unwrap().resume.unwrap();
    assert_eq!(limits.restore(saved), target);
    assert_eq!(Limits::new(192, 192, 2.).restore(saved).scale(), 4.);
    assert!(life.set_viewport(limits.restore(saved)));
    let ink = frame(&mut life).1;
    assert_eq!(ink.len(), 2);
    let sample = ink[1].samples[0];
    assert_eq!((sample.x, sample.y), target.to_page(10., 22.).unwrap());
    quit(life, owner);

    // A bad preference is not an edit failure. Nor is a refused preference write at close.
    Db::open_existing(&tmp.path()).unwrap().exec(&format!("UPDATE setting SET value='{page}:NaN:2:3' WHERE key='nightink.view.v1';
        CREATE TRIGGER reject_view BEFORE INSERT ON setting WHEN NEW.key='nightink.view.v1' BEGIN SELECT RAISE(ABORT,'no view'); END")).unwrap();
    let (mut life, owner, _) = open(&tmp.path());
    assert!(life.transport().library_version().unwrap().resume.is_none());
    let scope = life.scope().unwrap();
    life.transport().remember_on_close(scope, saved);
    quit(life, owner);
    let (mut life, owner, _) = open(&tmp.path());
    assert!(life.transport().library_version().unwrap().resume.is_none());
    assert!(life.set_viewport(target));
    assert_eq!(frame(&mut life).1, ink);
    quit(life, owner);
}

#[test]
fn pen_down_uses_last_painted_page_during_and_after_pan_or_pinch() {
    use crate::demo_bitmap::GuideRows;
    use crate::demo_lifecycle::{PenMessage, PenRead};
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase::*};

    for pinch in [false, true] {
        for in_flight in [false, true] {
            let temp = Temp::new();
            let (mut life, supervisor, _) = open(&temp.path());
            let (tag, _, _) = frame(&mut life);
            paint(&mut life, tag, false);
            let initial = query(&life);
            let mut n = Navigation::default();
            let mut finger = |id, phase, x, y| {
                let event = Touch { id, phase, point: Point { x, y }, finger: true, time: 10 };
                n.touch(event, initial.viewport, Limits::new(96, 96, 1.0), true, None, false);
            };
            finger(1, Down, 40.0, 60.0);
            finger(1, Move, 20.0, 40.0);
            if pinch {
                finger(2, Down, 50.0, 40.0);
                finger(2, Move, 80.0, 40.0);
                finger(2, Up, 80.0, 40.0);
            }
            if !in_flight { finger(1, Up, 20.0, 40.0); }
            let target = n.target.unwrap();
            let visible = Visible { generation: life.navigation_generation().unwrap(), viewport: target, ..initial };
            n.request = Some(target);
            assert!(matches!(life.transport().try_navigation(visible, |_, _| ()), Snapshot::Pending));
            if !in_flight {
                let mut bitmap = Renderer::default();
                await_result(|| {
                    life.drive();
                    match life.transport().try_navigation(visible, |strokes, guides| {
                        let rows = guides.map_or_else(GuideRows::default, |g| GuideRows::from_plan(g, target, 96));
                        bitmap.raster(96, 96, target, strokes, None, &rows).unwrap();
                    }) {
                        Snapshot::Ready(()) => Some(()),
                        Snapshot::Pending => None,
                        Snapshot::Rejected => panic!("navigation failed"),
                    }
                });
                assert!(life.transport().adopt_navigation(visible));
                assert!(life.set_viewport(target));
                n.settled(target);
                bitmap.publish_prepared();
                let paint = PaintTag { generation: visible.generation, raster: tag.raster + 1 };
                assert!(!life.settle_navigation_paint(paint, probe(tag, false)));
                assert!(!life.settle_navigation_paint(paint, probe(paint, true)));
                assert!(!life.is_current());
                assert!(life.settle_navigation_paint(paint, probe(paint, false)));
                await_result(|| life.transport().page_guides(visible).cloned());
                let wrong = Viewport::with_offset(target.scale(), 0.0, target.scroll_y_pt()).unwrap();
                assert!(life.transport().page_guides(Visible { viewport: wrong, ..visible }).is_none());
            }
            // No owner poll until after Up: even a complete stroke can arrive while a single
            // speculative request is pending. A draft repaint withdraws normal presentation.
            n.pen_near(7, 20);
            life.transport().cancel_navigation();
            let shown = if in_flight { initial.viewport } else { target };
            assert_eq!(life.viewport(), shown);
            for (kind, tick, x) in [(Kind::Down, 20, 10.0), (Kind::Move, 21, 24.0), (Kind::Up, 22, 24.0)] {
                let mut packet = mouse(kind, tick, x);
                packet.device = Device::Pen { id: 7, native_device: 9 };
                packet.frame = tick;
                packet.counter = tick.into();
                packet.captured_mouse = false;
                if kind == Kind::Up { packet.point = None; }
                life.begin_dispatch(false, false);
                life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: tick }, PenRead::Decoded(packet));
                life.pump_after(After::default());
                if kind == Kind::Down {
                    assert_eq!(life.bound(), Some(packet.device));
                    life.transport().revoke_presentation();
                }
            }
            assert!(life.pending().is_some());
            settle(&mut life);
            let (_, strokes, _) = frame(&mut life);
            assert_eq!(strokes.len(), 1);
            let points = &strokes[0].samples;
            assert_eq!(points.len(), 2);
            for (sample, x) in points.iter().zip([10.0, 24.0]) {
                assert_eq!((sample.x, sample.y), shown.to_page(x, 22.0).unwrap());
            }
            quit(life, supervisor);
        }
    }
}

#[test]
fn direct_paper_combines_kind_and_spacing_in_one_undo_redo_and_reopens() {
    use nightink::model::Lines;
    use nightink::page::{PaperChoice, Spacing};
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut tag = frame(&mut life).0;
    let before = life.transport().paper();
    let choice = PaperChoice { lines: Lines::Grid, spacing: Some(Spacing::Wide) };
    let expected = choice.preview(before);
    let set = History::SetPaper(choice);
    assert!(!life.history(set)); // Must have a presented frame, just like Undo.
    for (time, action, paper) in [(1000, set, expected), (2000, History::Undo, before), (3000, History::Redo, expected)] {
        paint(&mut life, tag, false);
        assert!(life.history(action));
        life.drive();
        settle_at(&mut life, time);
        tag = frame(&mut life).0;
        assert_eq!(life.transport().paper(), paper);
    }
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    frame(&mut life);
    assert_eq!(life.transport().paper(), expected);
    quit(life, owner);
}

#[test]
fn changing_paper_requires_paint_preserves_ink_and_survives_reopen() {
    use nightink::model::Lines::*;
    use History::*;
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    let (tag, _, _) = frame(&mut life);
    assert!(!life.history(CyclePaper));
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
    assert!(!life.history(CyclePaper));
    settle(&mut life);
    let (mut tag, ink, ruled) = frame(&mut life);
    assert_eq!(ink.len(), 1);
    let mut now = 2_000;
    for (action, expected) in [(CyclePaper, Grid), (CyclePaper, Blank), (CyclePaper, Ruled),
        (Undo, Blank), (Redo, Ruled), (CyclePaper, Grid)] {
        paint(&mut life, tag, false);
        assert!(life.history(action));
        life.drive();
        now += 1_000;
        settle_at(&mut life, now);
        let (fresh, strokes, pixels) = frame(&mut life);
        tag = fresh;
        assert_eq!(strokes, ink);
        assert_eq!(life.transport().paper().lines, expected);
        let pixel = |x: usize, y: usize| &pixels[(96*y+x)*4..(96*y+x+1)*4];
        match expected {
            Grid => {
                assert_eq!(pixel(33, 12), [0x40, 0x3c, 0x30, 0]);
                assert_eq!(pixel(12, 33), pixel(33, 12));
                assert_eq!(pixel(37, 12), pixel(12, 12));
            }
            Blank => assert_eq!(pixel(12, 33), pixel(12, 12)),
            Ruled => assert_eq!(pixels, ruled),
            _ => panic!("the compatibility cycle has only three papers"),
        }
    }
    quit(life, owner);
    let (mut reopened, owner, _) = open(&temp.path());
    assert_eq!(frame(&mut reopened).1, ink);
    assert_eq!(reopened.transport().paper().lines, Grid);
    quit(reopened, owner);
}

#[test]
fn spacing_is_one_undo_step_and_survives_paper_changes_and_reopen() {
    use nightink::model::Lines::*;
    use History::*;
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    let tag = frame(&mut life).0;
    assert!(!life.history(CycleSpacing));
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
    settle(&mut life);
    let (mut tag, ink, original) = frame(&mut life);
    let mut now = 2_000;
    for (action, lines, spacing) in [
        (CycleSpacing, Ruled, 42.), (Undo, Ruled, 33.12), (Redo, Ruled, 42.),
        (CyclePaper, Grid, 42.), (CycleSpacing, Grid, 24.), (CycleSpacing, Grid, 33.12),
        (CycleSpacing, Grid, 42.), (CyclePaper, Blank, 42.), (CyclePaper, Ruled, 42.),
    ] {
        paint(&mut life, tag, false);
        assert!(life.history(action));
        life.drive();
        now += 1_000;
        settle_at(&mut life, now);
        let (fresh, strokes, pixels) = frame(&mut life);
        tag = fresh;
        assert_eq!(strokes, ink);
        let paper = life.transport().paper();
        assert_eq!((paper.lines, paper.spacing), (lines, spacing));
        if action == Undo { assert_eq!(pixels, original); }
        let rule = |x: usize, y: usize| pixels[(96*y+x)*4..(96*y+x+1)*4] == [0x40, 0x3c, 0x30, 0];
        for at in [24, 33, 42] {
            assert_eq!(rule(12, at), lines != Blank && at == spacing as usize);
            assert_eq!(rule(at, 12), lines == Grid && at == spacing as usize);
        }
    }
    quit(life, owner);
    let (mut reopened, owner, _) = open(&temp.path());
    assert_eq!(frame(&mut reopened).1, ink);
    assert_eq!(reopened.transport().paper().spacing, 42.);
    quit(reopened, owner);
}

fn erase_pixels(life: &mut Life<BridgePort>, current: &[Stroke]) -> Vec<u8> {
    let q = query(life);
    let mut r = Renderer::default();
    r.paper = life.transport().paper();
    life.transport().images(false).clone_into(&mut r.images);
    let erased = life.erase_preview(q);
    assert_eq!(life.eraser_path().is_some(), erased.is_some());
    life.snapshot(|_, preview, following| {
        assert!(preview.is_none() && following.is_empty(), "eraser is never a paint stroke");
    });
    let strokes: Vec<_> = match &erased {
        Some(ink) => ink.iter().map(|i| i.stroke()).collect(),
        None => current.iter().collect(),
    };
    r.render_with_preview(96, 96, q.viewport, &strokes, None, &[], &Default::default()).unwrap();
    r.front().unwrap().bytes().to_vec()
}

#[test]
fn eraser_end_and_selected_tip_or_mouse_cut_only_on_uncancelled_lift() {
    use crate::demo_lifecycle::{PenMessage, PenRead};
    for (pen, selected, whole) in [
        (true, false, false), (true, true, false), (false, true, false),
        (true, false, true), (true, true, true), (false, true, true),
    ] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let tag = frame(&mut life).0;
        paint(&mut life, tag, false);
        genuine_lift(&mut life, 10);
        settle(&mut life);
        let (tag, start, _) = frame(&mut life);
        paint(&mut life, tag, false);
        assert!(life.eraser.whole && !life.eraser.selected);
        if selected || !whole { life.eraser.select(); }
        if !whole { life.eraser.select(); }
        if !selected { life.eraser.selected = false; } // Switch back to a pen before using its eraser end.
        let send = |life: &mut Life<BridgePort>, kind, tick, loss| {
            life.pump_before(Before::default());
            let mut p = mouse(kind, tick, 22.);
            if pen {
                p.device = Device::Pen { id: 7, native_device: 9 };
                p.frame = tick;
                p.counter = tick.into();
                p.captured_mouse = false;
                p.buttons.eraser = !selected && kind != Kind::Up;
                if kind == Kind::Up { p.point = None; }
                life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: tick }, PenRead::Decoded(p));
            } else { life.packet(p); }
            life.pump_after(After { lost: loss, ..After::default() });
            life.finish_eraser();
        };
        let original = erase_pixels(&mut life, &start);
        send(&mut life, Kind::Down, 20, false);
        let preview = erase_pixels(&mut life, &start);
        assert!(preview != original && life.has_local_overlay());
        assert!(!life.transport().owner_needs_settlement());
        life.acknowledge_cancel(); // Escape
        assert!(erase_pixels(&mut life, &start) == original);
        send(&mut life, Kind::Up, 21, false);
        assert_eq!(frame(&mut life).1, start);
        send(&mut life, Kind::Down, 30, false);
        send(&mut life, Kind::Up, 31, true); // sent capture loss inside the Up dispatch
        assert_eq!(frame(&mut life).1, start);
        assert!(life.transport().take_page_edit_reply().is_none());
        send(&mut life, Kind::Down, 40, false);
        send(&mut life, Kind::Move, 41, false);
        send(&mut life, Kind::Up, 42, false);
        assert!(life.pending().is_none() && !life.is_current());
        settle(&mut life);
        assert_eq!(life.transport().take_page_edit_reply(), Some(Ok(nightink::demo_bridge::PageEditResult { changed: true, ..Default::default() })));
        let (tag, cut, _) = frame(&mut life);
        if whole { assert!(cut.is_empty()); } else { assert_eq!(cut.len(), 2); }
        assert!(erase_pixels(&mut life, &cut) == preview);
        paint(&mut life, tag, false);
        life.eraser.selected = false;
        genuine_lift(&mut life, 50);
        settle(&mut life);
        let (tag, added, _) = frame(&mut life);
        assert_eq!(added, [cut.clone(), start.clone()].concat());
        paint(&mut life, tag, false);
        for (dir, expected) in [(History::Undo, &cut), (History::Undo, &start), (History::Redo, &cut)] {
            assert!(life.history(dir));
            settle(&mut life);
            let (tag, ink, _) = frame(&mut life);
            assert_eq!(&ink, expected);
            paint(&mut life, tag, false);
        }
        // A blank scroll origin remains writable; Last writing must not follow erased extent.
        let limits = crate::view_navigation::Limits::new(96, 96, 1.);
        let saved = limits.bound(2., 80., 4400.);
        assert!(life.set_viewport(saved));
        let tag = frame(&mut life).0;
        paint(&mut life, tag, false);
        assert_eq!(life.transport().last_writing(tag.generation).unwrap().is_none(), whole);
        let scope = life.scope().unwrap();
        life.transport().remember_on_close(scope, saved);
        quit(life, owner);
        let (mut reopened, owner, _) = open(&t.path());
        let position = reopened.transport().library_version().unwrap().resume.unwrap();
        assert_eq!(limits.restore(position), saved);
        assert_eq!(frame(&mut reopened).1, cut);
        assert_eq!(reopened.eraser.whole, whole);
        assert!(!reopened.eraser.selected);
        quit(reopened, owner);
    }
}

#[test]
fn eraser_mode_round_trips_without_coupling_a_bad_setting_to_ink_or_view() {
    let t = Temp::new();
    for whole in [true, false] {
        let (mut life, owner, _) = open(&t.path());
        assert_eq!(life.eraser.whole, whole);
        life.eraser.select();
        life.eraser.select();
        quit(life, owner);
    }
    let db = Db::open_existing(&t.path()).unwrap();
    assert_eq!(db.int("SELECT value='whole' FROM setting WHERE key='nightink.eraser.v1'", &[]).unwrap(), Some(1));
    db.exec("UPDATE setting SET value='unknown' WHERE key='nightink.eraser.v1';
        CREATE TRIGGER reject_eraser BEFORE INSERT ON setting WHEN NEW.key='nightink.eraser.v1'
        BEGIN SELECT RAISE(ABORT,'no eraser'); END").unwrap();
    drop(db);
    let (mut life, owner, _) = open(&t.path());
    assert!(life.eraser.whole);
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
    settle(&mut life);
    let ink = frame(&mut life).1;
    life.eraser.select();
    life.eraser.select();
    let scope = life.scope().unwrap();
    let view = Viewport::new(1.0, 100.).unwrap();
    life.transport().remember_on_close(scope, view);
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    assert!(life.eraser.whole);
    assert_eq!(life.transport().library_version().unwrap().resume, Some(view));
    assert_eq!(frame(&mut life).1, ink);
    quit(life, owner);
}

#[test]
fn whole_eraser_crosses_a_picture_and_undo_restores_pen_and_highlighter_together() {
    use crate::ink::Sample;
    use nightink::editor::{CloseOutcome, Editor};
    let t = Temp::new();
    let mut editor = Editor::open(&t.path(), 0).unwrap();
    for (id, y, highlighter) in [(1, 10., false), (2, 32., false), (3, 64., true)] {
        let token = editor.reserve_contact(id, 0).unwrap();
        let samples = [10., 86.].map(|x| Sample { x, y, p: 0.5 }).to_vec();
        let stroke = Stroke { samples, color: [15, 45, 75], highlighter, width_pt: 3. };
        editor.accept_stroke(token, stroke, 0).unwrap();
        assert_eq!(editor.flush(0).waiting_ops, 0);
    }
    assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));

    let (mut life, owner, _) = open(&t.path());
    let (tag, start, _) = frame(&mut life);
    assert_eq!(start.len(), 3);
    paint(&mut life, tag, false);
    let mut dib = vec![0u8; 40];
    dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
    dib.extend([1, 2, 3, 0]);
    assert!(life.paste(nightink::image_asset::parse_dib(&dib).unwrap()));
    settle(&mut life);
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    life.eraser.select();
    // Two segments through the centre of the 96-point view, right over the paste.
    let mut preview = Vec::new();
    for (kind, tick, y, expected) in [(Kind::Down, 10, 22., 3), (Kind::Move, 11, 48., 2),
        (Kind::Move, 12, 72., 1), (Kind::Up, 13, 72., 1)] {
        life.pump_before(Before::default());
        let mut p = mouse(kind, tick, 48.);
        p.point.as_mut().unwrap().y = y;
        life.packet(p);
        life.pump_after(After::default());
        life.finish_eraser();
        if kind != Kind::Up {
            preview = erase_pixels(&mut life, &start);
            let ink = life.erase_preview(query(&life)).unwrap();
            assert_eq!(ink.len(), expected);
        }
    }
    settle(&mut life);
    let (tag, remaining, _) = frame(&mut life);
    assert_eq!(remaining, start[..1]);
    assert!(preview == erase_pixels(&mut life, &remaining));
    assert_eq!(life.transport().images(false)[0].picture.pixels(), &[[3, 2, 1]]);
    paint(&mut life, tag, false);
    let picture = life.transport().images(false)[0].rect;
    assert_eq!(life.transport().last_writing(tag.generation).unwrap(), Some((picture.center().0, picture.y1)));
    assert!(life.history(History::Undo));
    settle(&mut life);
    assert_eq!(frame(&mut life).1, start);
    assert_eq!(life.transport().images(false).len(), 1);
    quit(life, owner);
}

#[test]
fn lasso_preview_is_only_a_screen_overlay_for_both_modes() {
    use crate::demo_ui::Act;
    for (mode, rectangle) in [(Act::Lasso, false), (Act::SelectRectangle, true)] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let (tag, _, _) = frame(&mut life);
        paint(&mut life, tag, false);
        mode.select_tool(&mut life);
        for (tick, kind, x, y) in [(10, Kind::Down, 12., 12.5), (11, Kind::Move, 72., 52.5)] {
            life.pump_before(Before::default());
            let mut p = mouse(kind, tick, x);
            p.point.as_mut().unwrap().y = y;
            life.packet(p);
            life.pump_after(After::default());
        }
        assert!(life.editing_overlay() && life.has_local_overlay());
        life.snapshot(|_, ink, rest| assert!(ink.is_none() && rest.is_empty()));
        let mut r = Renderer::default();
        r.render(96, 96, life.viewport(), &[], None).unwrap();
        let before = r.front().unwrap().bytes().to_vec();
        life.paint_selection(&mut r, query(&life), life.selection_box(1.), 1.);
        let after = r.front().unwrap().bytes();
        let changed = |x: usize, y: usize| {
            let i = (96 * y + x) * 4;
            before[i..i+3] != after[i..i+3]
        };
        assert_eq!(changed(24, 12), rectangle); // top edge, dash
        assert!(!changed(29, 12)); // gap
        assert_eq!(changed(22, 19), !rectangle); // diagonal, second dash
        life.pump_before(Before::default());
        life.packet(mouse(Kind::Up, 12, 72.));
        life.pump_after(After::default());
        life.finish_lasso(1.);
        assert!(frame(&mut life).1.is_empty());
        quit(life, owner);
    }
}

#[test]
fn rectangle_drag_in_every_direction_and_cut_paste_on_the_same_page() {
    use crate::demo_lifecycle::{Notice, SelectionAction};
    fn display(life: &mut Life<BridgePort>) -> Vec<Stroke> {
        settle(life);
        life.finish_lasso(1.);
        let (tag, ink, _) = frame(life);
        paint(life, tag, false);
        ink
    }
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    display(&mut life);
    genuine_lift(&mut life, 10);
    let ink = display(&mut life);
    crate::demo_ui::Act::SelectRectangle.select_tool(&mut life);
    let mut tick = 20;
    for (x, y) in [(2., 12.), (42., 12.), (42., 29.), (2., 29.)] {
        life.selection = None;
        let (u, v) = (44. - x, 41. - y);
        for (kind, a, b) in [(Kind::Down, x, y), (Kind::Move, u, v), (Kind::Up, u, v)] {
            life.pump_before(Before::default());
            let mut p = mouse(kind, tick, a);
            p.point.as_mut().unwrap().y = b;
            life.packet(p);
            life.pump_after(After::default());
            life.finish_lasso(1.);
            if kind == Kind::Move {
                assert!(life.selection_box(1.).is_none()); // No resize handle before lift.
                life.snapshot(|_, ink, rest| assert!(ink.is_none() && rest.is_empty()));
            }
            tick += 1;
        }
        assert_eq!(display(&mut life), ink);
        assert_eq!(life.selection.as_ref().unwrap().ids.len(), 1);
    }
    life.selection_action(SelectionAction::Cut(7));
    assert_eq!(display(&mut life), ink);
    assert_eq!(life.notice(), Notice::Cut);
    assert!(life.take_clipboard_success());
    assert!(life.paste_internal(7) && !life.paste_internal(8));
    assert!(life.paste_or_read_picture(7, || panic!("a matching Cut uses the app copy")).is_none());
    let moved = display(&mut life);
    assert_eq!(moved.len(), 1);
    assert_ne!(moved, ink);
    life.paste_selection();
    assert_eq!(display(&mut life).len(), 2);
    quit(life, owner);
}

#[test]
fn lasso_side_and_panel_copy_move_resize_recolor_delete_and_undo() {
    use crate::demo_lifecycle::{PenMessage, PenRead, SelectionAction};
    fn display(life: &mut Life<BridgePort>) -> Vec<Stroke> {
        settle(life);
        life.finish_lasso(1.);
        let (tag, ink, _) = frame(life);
        paint(life, tag, false);
        ink
    }
    fn gesture(life: &mut Life<BridgePort>, t: u32, points: &[(f64, f64)], side: bool, cancel: bool) {
        for (i, &(x, y)) in points.iter().chain(points.last()).enumerate() {
            let tick = t + i as u32;
            let kind = if i == 0 { Kind::Down } else if i == points.len() { Kind::Up } else { Kind::Move };
            life.pump_before(Before::default());
            let mut p = mouse(kind, tick, x);
            p.point.as_mut().unwrap().y = y;
            if side {
                p.device = Device::Pen { id: 7, native_device: 9 };
                p.frame = tick;
                p.counter = tick.into();
                p.captured_mouse = false;
                p.buttons.barrel = kind != Kind::Up;
                if kind == Kind::Up { p.point = None; }
                life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: tick }, PenRead::Decoded(p));
            } else { life.packet(p); }
            life.pump_after(After { lost: cancel && kind == Kind::Up, ..After::default() });
            life.finish_lasso(1.);
        }
    }
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    display(&mut life);
    genuine_lift(&mut life, 10);
    let start = display(&mut life);
    let circle = &[(2., 12.), (42., 12.), (42., 29.), (2., 29.)];
    gesture(&mut life, 20, circle, true, false);
    assert_eq!(display(&mut life), start);
    let original = life.selection.as_ref().unwrap().ids.clone();
    assert_eq!(original.len(), 1);
    gesture(&mut life, 30, &[(22., 22.), (32., 42.)], false, true);
    assert_eq!(display(&mut life), start);
    assert_eq!(life.selection.as_ref().unwrap().ids, original);
    crate::demo_ui::Act::CopyInk.edit_ink(&mut life, || 42);
    assert_eq!(display(&mut life), start);
    assert_eq!(life.selection.as_ref().unwrap().ids, original);
    life.paste_selection();
    let copies = display(&mut life);
    assert_eq!(copies.len(), 2);
    assert!(life.paste_internal(42));
    assert_ne!(life.selection.as_ref().unwrap().ids, original);
    gesture(&mut life, 40, &[(48., 48.), (58., 68.)], false, false);
    let moved = display(&mut life);
    assert!(life.selection.is_none());
    assert_eq!(moved[0], start[0]);
    assert_eq!(moved[1].samples[0].y, copies[1].samples[0].y + 20.);
    life.lasso.select();
    gesture(&mut life, 50, circle, false, false);
    display(&mut life);
    let (r, _) = life.selection_box(1.).unwrap();
    let (x, y) = (f64::from(r.x1), f64::from(r.y1));
    gesture(&mut life, 60, &[(x,y), (x+10.,y+3.)], false, false);
    let resized = display(&mut life);
    assert!(resized[0].width_pt > start[0].width_pt);
    assert_eq!(resized[1], moved[1]);
    gesture(&mut life, 70, circle, false, false);
    display(&mut life);
    life.selection_action(SelectionAction::Recolor([3,5,7]));
    let colored = display(&mut life);
    assert_eq!(colored[0].color, [3,5,7]);
    assert_eq!(colored[1], moved[1]);
    assert!(!life.lasso.selected && life.selection.is_none());
    // A held side button uses the last kind even after switching back to a pen.
    crate::demo_ui::Act::SelectRectangle.select_tool(&mut life);
    life.lasso.selected = false;
    gesture(&mut life, 80, &[circle[0], circle[2]], true, false);
    display(&mut life);
    life.selection_action(SelectionAction::Delete);
    assert_eq!(display(&mut life), colored[1..]);
    life.lasso.rectangle = false;
    gesture(&mut life, 90, &[(35., 60.), (80., 60.), (80., 77.), (35., 77.)], true, false);
    display(&mut life);
    assert!(life.selection.is_some() && life.history(History::Undo));
    assert_eq!(display(&mut life), colored);
    assert!(life.selection.is_none());
    genuine_lift(&mut life, 100);
    let final_ink = display(&mut life);
    assert_eq!(final_ink.len(), 3);
    quit(life, owner);
    let (mut reopened, owner, _) = open(&t.path());
    assert_eq!(frame(&mut reopened).1, final_ink);
    quit(reopened, owner);
}

#[test]
fn panel_toggle_requires_new_paint_and_pen_coordinates_survive_reopen() {
    use crate::demo_lifecycle::{PenMessage, PenRead};
    use crate::demo_ui::{Geometry, Metrics};
    use crate::view_navigation::Limits;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let dpi = Metrics::new(144);
    let view = Viewport::with_offset(4., 80., 150.).unwrap();
    let mut geo = Geometry::new(dpi, 1200, 480).unwrap();
    assert!(life.set_viewport(view));
    let mut tag = frame_for(&mut life, geo.canvas.w as u32, geo.canvas.h as u32).0;
    paint(&mut life, tag, false);
    for (tick, strip) in [(10, true), (20, false)] {
        let tap = choose_control(&mut life, tag, tick);
        assert!(life.can_toggle_panel(tap));
        life.invalidate();
        geo = Geometry::layout(dpi, 1200, 480, strip).unwrap();
        life.resize_or_presentation_lost();
        let limits = Limits::new(geo.canvas.w, geo.canvas.h, dpi.page_scale());
        let old = life.viewport();
        assert!(life.set_viewport(limits.bound(old.scale(), old.scroll_x_pt(), old.scroll_y_pt())));
        assert_eq!(life.viewport(), view);
        paint(&mut life, tag, false);
        assert!(!life.is_current());
        tag = frame_for(&mut life, geo.canvas.w as u32, geo.canvas.h as u32).0;
        paint(&mut life, tag, false);
        assert!(!life.can_toggle_panel(tap));
        for (kind, time, x) in [(Kind::Down, tick + 2, 700.), (Kind::Move, tick + 3, 732.), (Kind::Up, tick + 4, 732.)] {
            let mut p = mouse(kind, time, x);
            p.device = Device::Pen { id: 7, native_device: 9 };
            p.frame = time;
            p.counter = time.into();
            p.captured_mouse = false;
            if kind == Kind::Up { p.point = None; } else { p.point.as_mut().unwrap().y += 150.; geo.to_canvas(p.point.as_mut().unwrap()); }
            life.begin_dispatch(false, false);
            life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: time }, PenRead::Decoded(p));
            life.pump_after(After::default());
            assert!(!life.can_toggle_panel(tag)); // live contact, then unsaved lift
        }
        settle(&mut life);
        tag = frame_for(&mut life, geo.canvas.w as u32, geo.canvas.h as u32).0;
        paint(&mut life, tag, false);
    }
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    assert!(life.set_viewport(view));
    let (_, strokes, _) = frame_for(&mut life, geo.canvas.w as u32, geo.canvas.h as u32);
    let points: Vec<_> = strokes.iter().map(|s| s.samples.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>()).collect();
    // Same physical client points, at y = 66 and 126 px canvas origins, respectively.
    assert_eq!(points, [vec![(255., 176.5), (263., 176.5)], vec![(255., 161.5), (263., 161.5)]]);
    quit(life, owner);
}

#[test]
fn paste_button_uses_the_shortcut_sequence_rule_for_selection_picture_and_empty() {
    use crate::demo_lifecycle::SelectionAction;
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::library::{LibraryAction as A, LibraryKind, Placement};
    fn display(life: &mut Life<BridgePort>) -> Vec<Stroke> {
        settle(life);
        life.finish_lasso(1.);
        let (tag, ink, _) = frame(life);
        paint(life, tag, false);
        ink
    }
    let t = Temp::new();
    let mut editor = Editor::open(&t.path(), 0).unwrap();
    let source = editor.page_id().unwrap();
    editor.flush(0); // The first page must be on disk before a second connection reads it.
    let parent = Db::open_existing(&t.path()).unwrap().int("SELECT parent FROM node WHERE id=?", &[source.into()]).unwrap();
    let target = editor.apply_library_action(A::Create {
        kind: LibraryKind::Page, parent, name: "Other".into(), placement: Placement::End,
    }, 1).unwrap().created.unwrap();
    editor.select_page(source, 2).unwrap();
    assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));
    let (mut life, owner, _) = open(&t.path());
    display(&mut life);
    genuine_lift(&mut life, 10);
    let ink = display(&mut life);
    let g = life.shown().unwrap();
    life.selection = life.transport().lasso(g, &[(2., 12.), (42., 12.), (42., 29.), (2., 29.)]).unwrap();
    let original = life.selection.as_ref().unwrap().ids.clone();
    assert!(!life.paste_internal(7));
    assert_eq!(life.paste_or_read_picture(7, || Ok(None)), Some(Err("Nothing to paste")));
    assert!(life.pending().is_none());
    life.selection_action(SelectionAction::Remember(7));
    assert_eq!(display(&mut life), ink); // Ctrl+C does not duplicate.
    assert!(life.take_clipboard_success());
    assert!(!life.take_clipboard_success());
    assert_eq!(life.selection.as_ref().unwrap().ids, original);
    assert!(life.paste_internal(7) && !life.paste_internal(8));
    life.selection_action(SelectionAction::Remember(8));
    assert_eq!(display(&mut life), ink);
    assert!(life.paste_internal(8) && !life.paste_internal(7));
    life.selection_action(SelectionAction::Delete);
    assert!(display(&mut life).is_empty());
    assert!(life.selection.is_none() && life.paste_internal(8));
    let generation = life.shown().unwrap();
    let revision = life.transport().library_version().unwrap().revision;
    life.transport().try_library_action(revision, generation, A::SelectPage { id: target }).unwrap();
    assert!(matches!(owner_list_reply(&mut life).result, bridge::LibraryResult::Action(Ok(_))));
    let scope = life.transport().scope().unwrap();
    assert!(life.change_scope(scope, Viewport::with_offset(1., 400., 800.).unwrap()));
    assert!(display(&mut life).is_empty());
    assert!(life.paste_internal(8) && !life.paste_internal(9));
    assert!(life.paste_or_read_picture(8, || panic!("a current app copy must not read a picture")).is_none());
    assert_eq!(display(&mut life).len(), 1);
    let selected = life.selection.as_ref().unwrap();
    assert_ne!(selected.ids, original);
    assert_eq!(selected.bounds.center(), (448., 848.));
    let first = selected.ids.clone();
    life.paste_selection();
    assert_eq!(display(&mut life).len(), 2);
    assert_ne!(life.selection.as_ref().unwrap().ids, first);
    assert!(life.take_clipboard_success());
    // A changed sequence takes precedence over the remembered selection, even if empty.
    assert_eq!(life.paste_or_read_picture(9, || Ok(None)), Some(Err("Nothing to paste")));
    assert!(!life.take_clipboard_success());
    let mut dib = [0; 44];
    dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
    dib[40..].copy_from_slice(&[1, 2, 3, 0]);
    let picture = life.paste_or_read_picture(9, || nightink::image_asset::parse_dib(&dib).map(Some)).unwrap().unwrap();
    assert!(life.paste(picture));
    assert!(!life.take_clipboard_success()); // staging is not acceptance
    assert_eq!(display(&mut life).len(), 2);
    assert!(life.take_clipboard_success());
    assert_eq!(life.transport().images(false)[0].picture.pixels(), &[[3, 2, 1]]);
    quit(life, owner);
}

fn quick_packet(life: &mut Life<BridgePort>, kind: Kind, tick: u32, x: f64) {
    use crate::demo_lifecycle::{PenMessage, PenRead};
    let mut p = mouse(kind, tick, x);
    p.device = Device::Pen { id: 7, native_device: 9 };
    p.frame = tick;
    p.counter = tick.into();
    p.captured_mouse = false;
    if kind == Kind::Up { p.point = None; }
    else { p.point.as_mut().unwrap().pressure = if kind == Kind::Down { 0.25 } else { 0.75 }; }
    life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: tick }, PenRead::Decoded(p));
}

fn quick_lift(life: &mut Life<BridgePort>, tick: u32, x: f64, dot: bool) {
    // Do not poll between lifts: even the first reserve reply is still outstanding.
    for (kind, t, at) in [(Kind::Down, tick, x), (Kind::Move, tick + 1, x + 7.5), (Kind::Up, tick + 2, x)] {
        if dot && kind == Kind::Move { continue; }
        life.begin_dispatch(false, false);
        quick_packet(life, kind, t, at);
        if kind == Kind::Down {
            assert_eq!(life.preview().unwrap().samples[0].x, x as f32);
            life.transport().revoke_presentation(); // the preview is never a paint receipt
        }
        life.pump_after(After::default());
    }
}

// A fresh committed base and receipt are required between consecutive reservations.
fn quick_durable(life: &mut Life<BridgePort>) {
    await_result(|| {
        life.pump_before(Before::default());
        life.pump_after(After { maintenance: true, ..After::default() });
        assert!(!life.transport().failed());
        (!life.transport().owner_needs_settlement() && life.accepted().next().is_none()).then_some(())
    });
}

#[test]
fn retained_cut_pill_veto_survives_preview_withdrawal_and_new_paint() {
    use crate::demo_bitmap::GuideRows;
    use crate::demo_ui::{CutPointer, CutPull, CutVeto};
    use crate::guide_paint::{GuideKey, GuidePaint};
    use nightink::export_layout::ExportMode;
    for case in ["preview", "withdrawn", "tail", "laser", "mouse", "beside"] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let size = |life: &Life<BridgePort>| Visible { width: 640, height: 920, ..query(life) };
        let show = |life: &mut Life<BridgePort>| {
            let (tag, ink, _) = frame_for(life, 640, 920);
            paint(life, tag, false);
            (GuideKey { tag, view: size(life) }, ink)
        };
        let guides = GuidePaint::default();
        let (key,_) = show(&mut life);
        let plan = await_result(|| life.transport().page_guides(key.view).cloned());
        let rows = GuideRows::for_display(Some(&plan), key.view.viewport, 920, 1., true, ExportMode::A4);
        let y = key.view.viewport.guide_y(plan.sheets()[0].end_y_pt);
        let point = ViewSample { x: 600., y, pressure: 0.5 };
        let mut veto = CutVeto::default();
        let tool = if case == "mouse" { Device::Mouse } else { Device::Pen { id: 7, native_device: 9 } };
        let pointer = CutPointer::Tool(tool);
        guides.stage(key, rows.clone(), false);
        assert!(!veto.retained(pointer, point, &guides, key.view, false)); // staged only
        guides.painted(key);
        let g = crate::demo_ui::Geometry::layout(crate::demo_ui::Metrics::new(96),640,988,true).unwrap();
        let mut changed = g;
        changed.canvas.x += 1;
        for front in [None, Some((g.canvas, None))] {
            assert!(CutVeto::matches_frame(front, g, key.view, || Some(g)));
            assert!(!CutVeto::matches_frame(front, g, key.view, || None));
            assert!(!CutVeto::matches_frame(front, g, key.view, || Some(changed)));
        }
        assert!(!CutVeto::matches_frame(Some((changed.canvas, None)), g, key.view, || Some(g)));
        let live = Some((g.canvas, Some(key)));
        assert!(CutVeto::matches_frame(live, g, key.view, || panic!("live key needs no fallback")));
        let mut stale = key.view;
        stale.scope.page += 1;
        for view in [stale, Visible { width: 639, ..key.view },
            Visible { viewport: Viewport::new(1.1, 0.).unwrap(), ..key.view }] {
            assert!(!CutVeto::matches_frame(live, g, view, || Some(g)));
            assert!(!veto.retained(pointer, point, &guides, view, false));
        }
        quick_lift(&mut life, 10, 10., false);
        assert!(life.messages().saving);
        if case == "laser" { life.select_laser(); }
        if case == "preview" {
            // Exactly the retained rows used in render_pen, without a new paint receipt.
            let shown = guides.shown_rows(size(&life));
            let mut r = Renderer::default();
            life.snapshot(|_, ink, rest| r.render_with_preview(640, 920, key.view.viewport, &[], ink, rest, &shown)).unwrap();
        }
        guides.withdraw(); // both paths drop staged input authority, never the displayed rows
        let beside = case == "beside";
        let x = if beside { 495. } else { point.x };
        let mut p = mouse(Kind::Down, 20, x);
        p.point.as_mut().unwrap().y = y;
        p.device = tool;
        p.captured_mouse = tool == Device::Mouse;
        p.buttons.eraser = case == "tail";
        let mut ink = Vec::new();
        for (i,kind) in [Kind::Down, Kind::Move, Kind::Up].into_iter().enumerate() {
            p.kind = kind;
            p.queued_ms = 20 + i as u32;
            p.input_ms = p.queued_ms;
            p.frame = p.queued_ms;
            p.counter = p.frame.into();
            if kind == Kind::Move { p.point.as_mut().unwrap().y -= 80.; }
            if kind == Kind::Up && tool != Device::Mouse { p.point = None; }
            life.begin_dispatch(false,false);
            let eaten = veto.route(&mut life, tool, kind, p.point.is_some(), p.queued_ms)
                || kind == Kind::Down && veto.retained(pointer, p.point.unwrap(), &guides, size(&life), false);
            if !eaten { life.packet(p); }
            life.pump_after(After::default());
            if !beside {
                assert!(life.bound().is_none(), "{case}: pill entered the waiting ink path");
                assert!(eaten && !life.laser.visible() && life.eraser_path().is_none());
                if kind == Kind::Down {
                    quick_durable(&mut life);
                    let (next, stored) = show(&mut life);
                    ink = stored;
                    guides.stage(next, rows.clone(), false);
                    guides.painted(next);
                }
                assert!(!life.messages().saving && life.pending().is_none());
            }
        }
        if beside {
            quick_durable(&mut life);
            assert_eq!(show(&mut life).1.len(), 1);
            quick_durable(&mut life);
            ink = show(&mut life).1;
            assert_eq!(ink.len(), 2);
            assert_eq!(ink[1].samples[0].x, x as f32);
            assert!(life.history(History::Undo));
            settle(&mut life);
            ink = show(&mut life).1;
        }
        assert_eq!(ink.len(), 1);
        assert_eq!(ink[0].samples[0].x, 10.);
        assert_eq!(show(&mut life).1, ink);
        assert!(!veto.route(&mut life, tool, Kind::Move, true, 23));
        let view = size(&life);
        let fresh = await_result(|| life.transport().page_guides(view).cloned());
        let (current,_) = show(&mut life);
        guides.stage(current, GuideRows::for_display(Some(&fresh), view.viewport, 920, 1., true, ExportMode::A4), false);
        guides.painted(current);
        let (plan,index) = guides.shown_rows(view).cut_at(640, false, point.x, y).unwrap();
        let mut pull = CutPull::new(pointer, view.scope, plan, index, view.viewport, y, 1.);
        pull.update(Some(y-100.), false);
        assert!(pull.preview(view.viewport).is_some());
        assert!(life.history(History::Undo));
        settle(&mut life);
        assert!(show(&mut life).1.is_empty());
        quit(life, owner);
    }
}

#[test]
fn retained_cut_veto_never_fences_hover_or_the_next_stroke() {
    use crate::demo_bitmap::GuideRows;
    use crate::demo_lifecycle::{PenFailure, PenMessage, PenRead};
    use crate::demo_ui::{CutPointer, CutVeto};
    use crate::guide_paint::{GuideKey, GuidePaint};
    use nightink::export_layout::ExportMode;
    let pen = Device::Pen { id: 7, native_device: 9 };
    for tool in [pen, Device::Mouse] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let (tag,_,_) = frame_for(&mut life, 640, 920);
        paint(&mut life, tag, false);
        let view = Visible { width: 640, height: 920, ..query(&life) };
        let plan = await_result(|| life.transport().page_guides(view).cloned());
        let point = ViewSample { x: 600., y: view.viewport.guide_y(plan.sheets()[0].end_y_pt), pressure: 0.5 };
        let guides = GuidePaint::default();
        let key = GuideKey { tag, view };
        guides.stage(key, GuideRows::for_display(Some(&plan), view.viewport, 920, 1., true, ExportMode::A4), false);
        guides.painted(key);
        guides.withdraw();
        let mut veto = CutVeto::default();
        for (i, end) in ["no up", "cancel", "capture", "focus", "unreadable up", "next tick", "new down", "other device"].into_iter().enumerate() {
            let tick = 100 + i as u32 * 10;
            assert!(veto.retained(CutPointer::Tool(tool), point, &guides, view, false));
            life.begin_dispatch(false,false);
            assert!(veto.route(&mut life, tool, Kind::Move, true, tick));
            life.pump_after(After::default());
            life.begin_dispatch(false,false);
            match end {
                "cancel" | "unreadable up" if tool == pen => {
                    let (kind, why) = if end == "cancel" { (Kind::Move, PenFailure::Cancelled) }
                        else { (Kind::Up, PenFailure::DetailsUnavailable) };
                    let msg = PenMessage { id: 7, kind, queued_ms: tick+1 };
                    if !veto.pen_failure(&mut life, msg, why) { life.pen_retrieved(msg, PenRead::Failed(why)); }
                }
                "capture" if tool == pen => veto.lost(Some(7)),
                "capture" | "focus" | "cancel" => veto.lost(None),
                "unreadable up" => { assert!(veto.route(&mut life, tool, Kind::Up, false, tick+1)); }
                _ => {}
            }
            life.pump_after(After::default());
            if matches!(end, "cancel" | "capture" | "focus" | "unreadable up") {
                assert!(!veto.route(&mut life, tool, Kind::Move, true, tick+1), "{end} must release ownership");
            }
            // A real terminal is still a fence. Unlike a hover it forbids
            // replay of a Down bearing that exact terminal queue time.
            if end == "unreadable up" || end == "cancel" && tool == pen {
                life.begin_dispatch(false,false);
                life.packet(mouse(Kind::Down, tick+1, 495.));
                life.pump_after(After::default());
                assert!(life.bound().is_none());
            }
            let hover = tick + 2;
            let other = if tool == pen { Device::Pen { id: 8, native_device: 10 } } else { pen };
            let next = if end == "other device" { other } else { tool };
            let down = hover + u32::from(end == "next tick");
            life.begin_dispatch(false,false);
            let mut consumed = false;
            if end == "other device" || end == "new down" {
                // A continuing vetoed drag must not fence another pen or a replacement Down.
                veto.lost(Some(99));
                assert!(veto.route(&mut life, tool, Kind::Move, true, hover));
            } else {
                consumed = veto.route(&mut life, tool, Kind::Move, false, hover);
                if tool == pen && !consumed {
                    let mut p = mouse(Kind::Move, hover, 495.);
                    p.device = pen;
                    p.captured_mouse = false;
                    p.point = None;
                    p.counter = u64::from(hover)*2;
                    p.frame = hover;
                    life.pen_retrieved(PenMessage { id: 7, kind: p.kind, queued_ms: hover }, PenRead::Decoded(p));
                }
            }
            life.pump_after(After::default());
            for (j, kind) in [Kind::Down,Kind::Move,Kind::Up].into_iter().enumerate() {
                let q = down+j as u32;
                life.begin_dispatch(false,false);
                let mut p = mouse(kind, q, 495.);
                p.device = next;
                p.point.as_mut().unwrap().y = point.y-j as f64*12.;
                assert!(!veto.route(&mut life, next, kind, true, q));
                if let Device::Pen { id, .. } = next {
                    p.captured_mouse = false;
                    p.frame = q;
                    p.counter = u64::from(q)*2+1;
                    if kind == Kind::Up { p.point = None; }
                    life.pen_retrieved(PenMessage { id, kind, queued_ms: q }, PenRead::Decoded(p));
                } else { life.packet(p); }
                life.pump_after(After::default());
                if kind == Kind::Down { assert_eq!(life.bound(), Some(next), "{tool:?} after {end}"); }
            }
            assert!(!consumed, "hover must fall through");
            settle(&mut life);
            let (tag, ink, _) = frame_for(&mut life, 640, 920);
            assert_eq!(ink.len(), i+1);
            assert_eq!(ink.last().unwrap().samples[0].x, 495.);
            paint(&mut life, tag, false);
        }
        quit(life, owner);
    }
}

#[test]
fn quick_lifts_keep_both_panels_static_and_undo_one_save_at_a_time() {
    use crate::demo_lifecycle::control_list::ControlList;
    use crate::demo_ui::{paint::{Damage, PanelPaint}, Geometry, Metrics, Panel, ROWS};
    use crate::guide_paint::PaintRect;
    use nightink::library::LibraryQuery;
    for strip in [false, true] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let g = Geometry::layout(Metrics::new(96), 768, 840, strip).unwrap();
        let c = g.canvas;
        let mut list = ControlList::default();
        let parent = life.transport().library_version().unwrap().position.as_ref().unwrap().section.0;
        read_list(&mut life, &mut list, LibraryQuery::Children { parent: Some(parent), offset: 0, limit: ROWS });
        let scene = |life: &mut Life<BridgePort>| {
            let (eraser, lasso, ink_selected) = (life.eraser, life.lasso, life.selection.is_some());
            let paper = life.transport().paper();
            let lost = life.lost_strokes();
            let v = life.transport().library_version().unwrap();
            Panel { laser: Default::default(), laser_selected: false, toolbar: crate::demo_ui::Tab::Draw, receipt_row: None, eraser, lasso, shape: None, first_pen: 0, ink_selected, lost, paper, palette: Some(&v.palette), position: v.position.as_ref(),
                snapshot: list.snapshot(), title: String::new(), pdf_mode: Default::default(), status: "",
                unavailable: None, form: None, trash: false, create: v.position.as_ref().map(|p| (nightink::library::LibraryKind::Page, Some(p.section.0))), prior_items: false,
                moving: None, moving_here: false, selected: None }.scene(g, 0)
        };
        let first = frame_for(&mut life, c.w as u32, c.h as u32).0;
        let panel = PanelPaint::default();
        let mut old = scene(&mut life);
        let [undo, redo] = ["Undo", "Redo"].map(|label| {
            let button = old.cells.iter().find(|c| c.text == label).unwrap();
            let Some(crate::demo_ui::Act::History(action)) = button.action else { panic!("missing {label} action") };
            action
        });
        let area = PaintRect { left: 0, top: 0, right: g.client().w, bottom: g.client().h };
        assert_eq!(panel.painted(Damage::new(area, g, true), Some(first)), Some(first));
        paint(&mut life, first, false);
        let mut refresh = |life: &mut Life<BridgePort>, receipt| {
            assert!(old.retain_bitmap(false, Some(g)));
            panel.withdraw();
            let next = scene(life);
            let request = panel.set(Some((&old, &next)));
            assert_eq!(request, Some(c), "no panel invalidation");
            assert!(panel.get().is_none());
            let r = request.unwrap();
            let damage = Damage::new(PaintRect { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h }, g, true);
            assert!(!damage.panel, "no panel paint");
            assert_eq!(panel.painted(damage, receipt), receipt);
            old = next;
            if let Some(tag) = receipt {
                assert!(!panel.request_retry(tag));
                paint(life, tag, false);
            }
        };
        assert_eq!(life.window_title("", "", ""), "Davaat");
        let xs = [10., 33., 52.];
        for (i, &x) in xs.iter().enumerate() {
            quick_lift(&mut life, 1 + 3 * i as u32, x, i == 1);
            assert_eq!(life.window_title("", "", ""), "Davaat");
            assert!(!life.history(undo)); // first save or a queued stroke still holds the page
            assert!(!life.can_toggle_panel(first) && !life.idle_for_library());
            refresh(&mut life, None);
        }
        // Each new reservation needs the freshly painted base with the preceding lift.
        for n in 1..=3 {
            quick_durable(&mut life);
            let (tag, ink, _) = frame_for(&mut life, c.w as u32, c.h as u32);
            assert_eq!(ink.iter().map(|s| f64::from(s.samples[0].x)).collect::<Vec<_>>(), xs[..n]);
            refresh(&mut life, Some(tag));
            assert_eq!(life.window_title("", "", ""), "Davaat");
            assert_eq!(life.messages().saving, n != 3);
            assert_eq!(life.idle_for_library(), n == 3);
            assert_eq!(life.can_toggle_panel(tag), n == 3);
            if n < 3 { assert!(!life.history(undo)); }
        }
        for (action, remaining) in [(undo, 2), (undo, 1), (undo, 0), (undo, 0), (redo, 1)] {
            if action == redo { assert_eq!(life.transport().save_warning(), Some("Nothing to undo on this page")); }
            assert!(life.history(action));
            settle(&mut life);
            let (tag, ink, _) = frame_for(&mut life, c.w as u32, c.h as u32);
            assert_eq!(ink.iter().map(|s| f64::from(s.samples[0].x)).collect::<Vec<_>>(), xs[..remaining]);
            refresh(&mut life, Some(tag));
        }
        assert_eq!(life.transport().save_warning(), None);
        // A live preview changes neither the title nor a single panel pixel or button.
        life.begin_dispatch(false, false);
        quick_packet(&mut life, Kind::Down, 20, 66.);
        life.pump_after(After::default());
        assert_eq!(life.window_title("", "", ""), "Davaat");
        refresh(&mut life, None);
        life.begin_dispatch(false, false);
        quick_packet(&mut life, Kind::Up, 21, 66.);
        life.pump_after(After::default());
        refresh(&mut life, None);
        quick_durable(&mut life);
        let tag = frame_for(&mut life, c.w as u32, c.h as u32).0;
        refresh(&mut life, Some(tag));
        quit(life, owner);
    }
}

#[test]
fn quick_three_lifts_preview_then_reopen_in_order_and_have_separate_undo_steps() {
    use crate::ink::{mm_to_pt, Sample};
    use crate::demo_lifecycle::Missed;
    use nightink::model::{Pen, PenKind};
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let color = [99, 171, 230];
    let pen = Pen { color, kind: PenKind::Pen, width_mm: 0.7 };
    assert!(life.set_pen(pen.clone()));
    let page = life.scope().unwrap();
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    let mut expected = Vec::new();
    for (tick, x, dot) in [(1, 10.25, false), (4, 33.0, true), (7, 51.5, false)] {
        quick_lift(&mut life, tick, x, dot);
        let mut samples = vec![Sample { x: x as f32, y: 22.0, p: 0.25 }];
        if !dot { samples.push(Sample { x: x as f32 + 7.5, y: 22.0, p: 0.75 }); }
        expected.push(Stroke { samples, color, width_pt: mm_to_pt(0.7), highlighter: false });
    }
    let q = query(&life);
    life.snapshot(|_, first, rest| {
        let mut actual = Renderer::default();
        actual.render_with_preview(96, 96, q.viewport, &[], first, rest, &Default::default()).unwrap();
        let mut reference = Renderer::default();
        reference.render(96, 96, q.viewport, &expected.iter().collect::<Vec<_>>(), None).unwrap();
        assert_eq!(actual.front().unwrap().bytes(), reference.front().unwrap().bytes());
    });
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Down, 10, 70.0);
    life.pump_after(After::default());
    assert_eq!(life.missed(), Some(Missed::EditorBusy));
    assert!(life.bound().is_none());
    assert!(!life.set_pen(Pen { color: [1,2,3], ..pen }));
    assert!(!life.set_viewport(Viewport::new(1.0, 40.0).unwrap()));
    for n in 1..=3 {
        quick_durable(&mut life);
        let (tag, ink, _) = frame(&mut life);
        assert_eq!(ink, expected[..n]);
        life.snapshot(|_, preview, _| assert!(preview.is_none()));
        if n < 3 {
            assert!(!life.change_scope(crate::demo_lifecycle::Scope { page: page.page+1, activation: page.activation+1, ..page }, q.viewport));
            assert!(!life.can_scroll_page() && !life.idle_for_library());
            paint(&mut life, tag, true);
            assert!(!life.transport().owner_needs_settlement());
        }
        paint(&mut life, tag, false);
    }
    for (action, n) in [(History::Undo, 2), (History::Undo, 1), (History::Undo, 0),
                        (History::Redo, 1), (History::Redo, 2), (History::Redo, 3)] {
        assert!(life.history(action));
        settle(&mut life);
        let (tag, ink, _) = frame(&mut life);
        assert_eq!(ink, expected[..n]);
        paint(&mut life, tag, false);
    }
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    assert_eq!(life.scope().unwrap().page, page.page);
    assert_eq!(frame(&mut life).1, expected);
    quit(life, owner);
}

#[test]
fn quick_down_during_adoption_and_after_durability_before_repaint_holds_close() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    quick_lift(&mut life, 1, 10.0, false);
    await_result(|| { life.drive(); life.accepted().next() });
    assert!(!life.is_current());
    quick_lift(&mut life, 4, 30.0, true);
    let q = query(&life);
    life.snapshot(|port, preview, rest| {
        assert_eq!(rest[0].samples[0].x, 30.0);
        assert_eq!(port.try_unverified(q, preview, |_, a| a.samples[0].x), Some(10.0));
    });
    quick_durable(&mut life);
    assert!(!life.is_current());
    quick_lift(&mut life, 7, 50.0, false);
    life.pump_before(Before { close: true, ..Before::default() });
    life.pump_after(After::default());
    for n in 1..=2 {
        assert_eq!(life.close(), Close::RetainingEdits);
        let (tag, ink, _) = frame(&mut life);
        assert_eq!(ink.len(), n);
        paint(&mut life, tag, false);
        quick_durable(&mut life);
    }
    assert_eq!(life.close(), Close::Clean);
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    assert_eq!(frame(&mut life).1.iter().map(|s| s.samples[0].x).collect::<Vec<_>>(), [10.,30.,50.]);
    quit(life, owner);
}

#[test]
fn quick_failed_first_save_retains_both_waiting_lifts_through_refresh_and_retry() {
    use crate::ink::Sample;
    let t = Temp::new();
    let (life, owner, _) = open(&t.path());
    quit(life, owner);
    let db = Db::open_existing(&t.path()).unwrap();
    db.exec("CREATE TABLE refused_demo_required(v INTEGER NOT NULL); CREATE TRIGGER refused_demo_ink BEFORE INSERT ON item BEGIN INSERT INTO refused_demo_required VALUES(NULL); END;").unwrap();
    drop(db);
    let (mut life, owner, _) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    quick_lift(&mut life, 1, 10.0, false);
    quick_lift(&mut life, 4, 30.0, true);
    quick_lift(&mut life, 7, 51.0, false);
    let mut now = 0;
    await_result(|| {
        now += 1_000;
        life.transport().set_test_time(now);
        life.drive();
        life.save_failed().then_some(())
    });
    assert!(life.transport().failed());
    let a = life.accepted().next().unwrap();
    let b = life.pending().unwrap().ticket;
    let whole = life.snapshot(|_, first, rest| {
        assert!(first.is_none());
        assert_eq!(rest.len(), 2);
        [(*rest[0]).clone(), (*rest[1]).clone()]
    });
    let check = |life: &mut Life<BridgePort>| {
        assert_eq!(life.accepted().collect::<Vec<_>>(), [a]);
        assert_eq!(life.pending().unwrap().ticket, b);
        assert_eq!(life.lost_strokes(), 0);
        life.snapshot(|_, first, rest| {
            assert!(first.is_none());
            assert_eq!(rest, [&whole[0], &whole[1]]);
        });
    };
    life.resize_or_presentation_lost(); // terminal, before first explicit withdrawal
    check(&mut life);
    // The automatic refresh and then Ctrl+S both reach the rejected snapshot path.
    for _ in 0..2 {
        let wanted = query(&life);
        assert!(matches!(life.transport().try_snapshot(wanted, |_, _| ()), Snapshot::Rejected));
        assert!(life.withdraw_failed_snapshot());
        life.resize_or_presentation_lost();
        life.invalidate();
        check(&mut life);
        life.pump_before(Before::default());
        life.pump_after(After { maintenance: true, ..After::default() });
        assert!(!life.is_current() && !life.loss_needs_ack() && life.save_failed());
        assert_eq!(life.transport().save_warning(), Some("Could not save. Keep Davaat open."));
    }
    life.pump_before(Before { close: true, ..Before::default() });
    life.pump_after(After { maintenance: true, ..After::default() });
    assert_eq!(life.close(), Close::RetainingEdits);
    life.resize_or_presentation_lost();
    life.drive();
    check(&mut life);
    assert_eq!(life.close(), Close::RetainingEdits);
    assert!(life.request_handoff());
    let (port, pending, keys, waiting) = life.into_owner(ExitReason::RequestedHandoff).hand_to_owner();
    assert!(pending.is_none() && keys.iter().flatten().count() == 1);
    assert_eq!(waiting.len(), 2);
    assert_eq!(waiting[0].ticket, b);
    for (held, expected) in waiting.iter().zip(&whole) {
        assert_eq!(held.hold, Hold::Retryable);
        assert_eq!(held.ticket.attempt, 0);
        assert!(matches!(&held.edit, Edit::Ink(s) if s == expected));
    }
    let sample = |x, p| Sample { x, y: 22., p };
    for (held, expected) in waiting.iter().zip([vec![sample(30., 0.25)], vec![sample(51., 0.25), sample(58.5, 0.75)]]) {
        assert_eq!(held.ticket.attempt, 0);
        assert!(matches!(&held.edit, Edit::Ink(s) if s.samples == expected));
    }
    let mut bridge = port.into_bridge();
    assert_eq!(bridge.held_ink().unwrap().1.samples[0].x, 10.0);
    handoff(&mut bridge);
    assert!(matches!(owner.join().unwrap(), OwnerExit::Live { .. }));
    assert_eq!(Db::open_existing(&t.path()).unwrap().int("SELECT count(*) FROM item", &[]).unwrap(), Some(0));
}

#[test]
fn quick_same_turn_loss_vetoes_only_the_latest_lift_and_resize_requires_acknowledgement() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    quick_lift(&mut life, 1, 10.0, true);
    quick_lift(&mut life, 4, 20.0, true);
    for (tick, kind) in [(7, Kind::Down), (8, Kind::Up)] {
        life.begin_dispatch(false, false);
        quick_packet(&mut life, kind, tick, 30.0);
        life.pump_after(After { lost: kind == Kind::Up, ..After::default() });
    }
    assert!(life.loss_needs_ack());
    life.acknowledge_cancel();
    quick_durable(&mut life);
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    quick_durable(&mut life);
    life.retire_frame(); // shell withdraws the last unverified overlay before repaint
    let (tag, ink, _) = frame(&mut life);
    assert_eq!(ink.iter().map(|s| s.samples[0].x).collect::<Vec<_>>(), [10., 20.]);
    life.pump_before(Before::default());
    life.presentation_before(probe(tag, false));
    quick_packet(&mut life, Kind::Down, 9, 40.0);
    assert!(life.preview().is_some() && !life.transport().owner_needs_settlement());
    life.presentation_after(probe(tag, false));
    life.pump_after(After::default());
    life.transport().revoke_presentation();
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Up, 10, 40.0);
    life.pump_after(After::default());
    assert!(life.pending().is_some() && !life.transport().owner_needs_settlement());
    // Even a valid receipt for a different canvas size cannot reserve this lift.
    let changed = frame_for(&mut life, 95, 96).0;
    paint(&mut life, changed, false);
    assert!(life.pending().is_some() && !life.transport().owner_needs_settlement());
    life.resize_or_presentation_lost();
    life.pump_before(Before { close: true, ..Before::default() });
    life.pump_after(After::default());
    assert_eq!(life.close(), Close::ConfirmCancellation);
    life.acknowledge_cancel();
    assert_eq!(frame(&mut life).1, ink);
    quit(life, owner);
}

#[test]
fn cancelled_waiting_lifts_add_to_a_pending_loss_but_never_count_the_first_save() {
    for prior_loss in [false, true] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let tag = frame(&mut life).0;
        paint(&mut life, tag, false);
        quick_lift(&mut life, 1, 10., true);
        quick_lift(&mut life, 4, 20., true);
        for (tick, kind) in [(7, Kind::Down), (8, Kind::Up)] {
            life.begin_dispatch(false, false);
            quick_packet(&mut life, kind, tick, 30.);
            life.pump_after(After { lost: prior_loss && kind == Kind::Up, ..After::default() });
        }
        assert_eq!(life.lost_strokes(), usize::from(prior_loss));
        life.resize_or_presentation_lost();
        life.resize_or_presentation_lost(); // the same loss is not reported twice
        assert_eq!(life.lost_strokes(), 2);
        assert!(life.window_title("", "", "").starts_with("2 strokes were not saved."));
        quick_durable(&mut life);
        assert!(life.window_title("", "", "").starts_with("2 strokes were not saved."));
        assert_eq!(frame(&mut life).1.len(), 1);
        life.acknowledge_cancel();
        assert_eq!(life.lost_strokes(), 0);
        quit(life, owner);
    }
}

#[test]
fn refused_library_action_survives_list_refresh_in_both_titles() {
    // Historical regression name: in both layouts the title must retain
    // uncertainty but never acquire a routine refusal or its retry text.
    use crate::demo_ui::{browser::Browser, Status};
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    for strip in [false, true] {
        let mut b = Browser::default();
        b.strip = strip;
        b.status = Status::Warning("Nothing changed. Try again.");
        for query in [Status::default(), Status::Uncertain, Status::default()] {
            b.query_status = query;
            let (library, advice) = b.library_caption(false);
            let title = life.warning_caption("", library, None, advice).0;
            assert_eq!(title.contains("Save not confirmed."), matches!(query, Status::Uncertain));
            assert!(!title.contains("Try again"));
            b.update_messages(1, false, life.messages(), None, "");
            assert!(b.message_line().1);
        }
    }
    quit(life, owner);
}

#[test]
fn refused_library_action_survives_list_refresh_in_both_layouts() {
    use crate::demo_lifecycle::control_list::{action_status, ControlList, ListReply};
    use bridge::LibraryResult;
    use nightink::library::{LibraryAction, LibraryError, LibraryQuery};
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut list = ControlList::default();
    let query = LibraryQuery::Children { parent: None, offset: 0, limit: 5 };
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    let rev = life.transport().library_version().unwrap().revision;
    life.transport().try_library_action(rev, tag.generation, LibraryAction::SelectPen { slot: usize::MAX }).unwrap();
    let ListReply::Action(result) = list.receive(query, rev, owner_list_reply(&mut life)) else { panic!() };
    assert!(matches!(result, LibraryResult::Action(Err(LibraryError::InvalidPens))));
    let refused = action_status(&result, false);
    let stale = action_status(&LibraryResult::Rejected(bridge::Reject::Stale), true);
    ask_list(&mut life, &mut list, query);
    for strip in [false, true] {
        assert_eq!(list.title_status(refused, "", strip), refused);
    }
    assert!(matches!(list.receive(query, rev, owner_list_reply(&mut life)), ListReply::Refreshed));
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    assert_eq!(life.window_title("", "", ""), "Davaat"); // otherwise fully settled
    for strip in [false, true] {
        for action in [refused, stale] {
            let title = life.window_title("", list.title_status(action, "", strip), "");
            assert_eq!(title, "Davaat");
            let mut b = crate::demo_ui::browser::Browser::default();
            b.strip = strip;
            b.status = crate::demo_ui::Status::Warning(action);
            b.update_messages(1, false, life.messages(), None, "");
            assert_eq!(b.message_line(), (action, true));
        }
        let uncertain = action_status(&LibraryResult::Uncertain, false);
        assert!(life.window_title("", list.title_status(uncertain, "", strip), "").starts_with("Save not confirmed."));
    }
    quit(life, owner);
}

#[test]
fn empty_undo_does_not_hide_pdf_success_or_write_failure() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    assert!(life.history(History::Undo));
    settle(&mut life);
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    await_result(|| life.transport().pdf_page(tag.generation).ok());
    let mut export = crate::pdf_export::PdfExport::default();
    for (outcome, expected) in [(Ok("Notes.pdf".into()), "PDF: Notes.pdf"),
        (Err("PDF write failed: disk full".into()), "Could not save the file. Try another folder.")] {
        export.start_with(&mut life, tag.generation, None, move |_, _| outcome);
        await_result(|| (!export.status().starts_with("Exporting")).then_some(()));
        assert_eq!(export.status(), expected);
        assert_eq!(life.window_title("", "", export.status()), "Davaat");
        let mut b = crate::demo_ui::browser::Browser::default();
        b.update_messages(1, false, life.messages(), None, export.status());
        assert_eq!(b.message_line().0, format!("Nothing to undo on this page — {expected}"));
    }
    quit(life, owner);
}

#[test]
fn navigation_wakes_after_reply_then_paints_inflight_and_newest_targets() {
    use crate::bridge_port::NavigationReplies;
    use crate::demo_ui::{Geometry, Metrics, paint::{Damage, PanelPaint}};
    use crate::guide_paint::PaintRect;
    let tmp = Temp::new();
    let (mut life, supervisor, _) = open(&tmp.path());
    let (tx, rx) = std::sync::mpsc::channel();
    life.transport().set_navigation_wake(move || { let _ = tx.send(()); });
    let (tag, ink, _) = frame(&mut life);
    paint(&mut life, tag, false);
    let mut bitmap = Renderer::default();
    bitmap.paper = life.transport().paper();
    bitmap.render(96, 96, life.viewport(), &ink.iter().collect::<Vec<_>>(), None).unwrap();
    let g = Geometry::new(Metrics::new(96), 336, 180).unwrap();
    let canvas = g.canvas;
    assert_eq!((canvas.w,canvas.h),(96,96));
    let panel = PanelPaint::default();
    let all = PaintRect { left: 0, top: 0, right: 336, bottom: 180 };
    panel.painted(Damage::new(all, g, true), Some(tag));
    let mut nav = crate::view_navigation::Navigation::default();
    let mut tag = tag;
    let start = Instant::now();
    let first = Viewport::new(1., 8.).unwrap();
    let final_view = Viewport::new(1., 20.).unwrap();
    nav.set_target(first, life.viewport());
    for (ms, expected) in [(0, first), (20, final_view)] {
        let now = start + Duration::from_millis(ms);
        let original = query(&life);
        let viewport = nav.next_frame(now).unwrap();
        assert_eq!(viewport, expected);
        let new = Visible { viewport, generation: life.navigation_generation().unwrap(), ..original };
        assert!(!life.transport().poll_navigation());
        assert!(rx.try_recv().is_err());
        assert!(matches!(life.transport().try_navigation(new, |_, _| unreachable!()), Snapshot::Pending));
        if ms == 0 {
            // Moves before the reply replace the successor, not the current request.
            nav.set_target(Viewport::new(1., 15.).unwrap(), original.viewport);
            nav.set_target(final_view, original.viewport);
        }
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(life.transport().poll_navigation());
        assert!(!life.transport().poll_navigation());
        assert_eq!(query(&life), original);
        assert!(life.is_current());
        assert_eq!(nav.next_frame(now + Duration::from_millis(20)), Some(new.viewport));
        assert!(matches!(life.transport().try_navigation(new, |strokes, _| {
            bitmap.raster_navigation(96, 96, original.viewport, new.viewport, strokes, &Default::default()).unwrap();
        }), Snapshot::Ready(())));
        nav.settled(viewport);
        assert!(life.transport().adopt_navigation(new));
        assert!(life.set_viewport(new.viewport));
        bitmap.publish_prepared();
        let mut full = Renderer::default();
        full.paper = bitmap.paper;
        full.render(96, 96, new.viewport, &ink.iter().collect::<Vec<_>>(), None).unwrap();
        assert_eq!(bitmap.front().unwrap().bytes(), full.front().unwrap().bytes());
        let next = PaintTag { generation: new.generation, raster: tag.raster + 1 };
        assert_eq!(panel.navigation(canvas), Some(canvas));
        assert!(!panel.permits(probe(tag, false), tag, Some(tag.generation)));
        let damage = Damage::new(PaintRect { top: canvas.y, right: canvas.w, ..all }, g, true);
        assert!(!damage.panel);
        assert_eq!(panel.painted(damage, Some(next)), Some(next));
        assert!(!life.settle_navigation_paint(next, probe(tag, false)));
        assert!(life.settle_navigation_paint(next, probe(next, false)));
        assert_eq!(query(&life), new);
        assert!(panel.permits(probe(next, false), next, life.shown()));
        tag = next;
    }
    assert!(nav.request.is_none() && nav.target.is_none());
    genuine_lift(&mut life, 10);
    assert!(!life.transport().poll_navigation());
    settle(&mut life);
    let saved = frame(&mut life).1;
    assert_eq!(saved.len(), 1);
    let start = saved[0].samples[0];
    assert_eq!((start.x, start.y), final_view.to_page(10., 22.).unwrap());
    quit(life, supervisor);
    assert!(rx.try_recv().is_err()); // no duplicate, ordinary ink, snapshot, idle or close posts
}

#[test]
fn navigation_resize_or_page_switch_retires_pending_wake() {
    use crate::bridge_port::NavigationReplies;
    use nightink::library::{LibraryAction, LibraryKind, Placement};
    for resize in [false, true] {
        let tmp = Temp::new();
        use nightink::editor::{CloseOutcome, Editor};
        let mut editor = Editor::open(&tmp.path(), 0).unwrap();
        let page = editor.page_id().unwrap();
        let parent = editor.nodes().find(|n| n.id == page).unwrap().parent;
        let other = editor.apply_library_action(LibraryAction::Create { kind: LibraryKind::Page,
            parent, name: "Another".into(), placement: Placement::End }, 1).unwrap().created.unwrap();
        assert!(matches!(editor.close(2), CloseOutcome::Closed(r) if r.clean()));
        let (mut life, owner, _) = open(&tmp.path());
        let (tx, rx) = std::sync::mpsc::channel();
        life.transport().set_navigation_wake(move || { let _ = tx.send(()); });
        let tag = frame(&mut life).0;
        paint(&mut life, tag, false);
        let before = query(&life);
        let v = Visible { generation: life.navigation_generation().unwrap(), viewport: Viewport::new(2., 50.).unwrap(), ..before };
        assert!(matches!(life.transport().try_navigation(v, |_, _| unreachable!()), Snapshot::Pending));
        life.transport().cancel_navigation();
        if resize { life.resize_or_presentation_lost(); }
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        life.drive();
        if resize {
            assert!(!life.is_current());
            let tag = frame_for(&mut life, 128, 128).0;
            paint(&mut life, tag, false);
        } else {
            let version = life.transport().library_version().unwrap();
            let revision = version.revision;
            let action = LibraryAction::SelectPage { id: other };
            life.transport().try_library_action(revision, tag.generation, action).unwrap();
            assert!(matches!(owner_list_reply(&mut life).result, bridge::LibraryResult::Action(Ok(_))));
            let scope = life.transport().scope().unwrap();
            assert_ne!(scope.page, before.scope.page);
            assert!(life.change_scope(scope, before.viewport));
            let tag = frame(&mut life).0;
            paint(&mut life, tag, false);
        }
        assert!(!life.transport().poll_navigation());
        assert!(!life.transport().adopt_navigation(v));
        assert_eq!(life.viewport(), before.viewport);
        assert!(life.is_current());
        quit(life, owner);
    }
}

/// Time the real request lane up to the callback immediately after reply enqueue.
/// Neither fixture creation, front-thread wake latency, polling nor painting is timed.
pub(crate) fn measure_navigation_reply(label: &str, strokes: Vec<Stroke>) {
    use nightink::editor::{CloseOutcome, Editor};
    let tmp = Temp::new();
    let count = strokes.len();
    let samples = strokes.iter().map(|s| s.samples.len()).sum::<usize>();
    let editor = Editor::open(&tmp.path(), 0).unwrap();
    let page = editor.page_id().unwrap();
    assert!(matches!(editor.close(0), CloseOutcome::Closed(r) if r.clean()));
    let db = Db::open_existing(&tmp.path()).unwrap();
    db.exec("BEGIN IMMEDIATE").unwrap();
    for (i, stroke) in strokes.into_iter().enumerate() {
        seeded_ink(&db, page, 100_000 + i as i64, stroke);
    }
    db.exec("COMMIT").unwrap();
    drop(db);
    let (mut bridge, owner) = bridge::launch(tmp.path(), 0).unwrap();
    assert!(matches!(await_update(&mut bridge), Update::Open(Ok(_))));
    let (tx, rx) = std::sync::mpsc::channel();
    bridge.set_navigation_wake(move || { let _ = tx.send(Instant::now()); });
    let spec = |y| bridge::ViewSpec {
        viewport: Viewport::new(8. / 3., y).unwrap(), width: 2880, height: 1920,
    };
    let mut tag = bridge.want_view(spec(0.)).unwrap();
    bridge.try_snapshot(0).unwrap();
    assert!(matches!(await_update(&mut bridge), Update::FrameReady(key) if key == tag));
    bridge.mark_presented(tag).unwrap();
    let mut times = Vec::new();
    // Alternate by 4 physical pixels to keep even the highest strokes in both views.
    for i in 0..36 {
        let next = spec(if i % 2 == 0 { 1.5 } else { 0. });
        let start = Instant::now();
        let candidate = bridge.try_prepare_view(tag, next, 0).unwrap();
        let queued = rx.recv_timeout(Duration::from_secs(8)).unwrap();
        if i >= 5 { times.push(queued.duration_since(start)); }
        assert!(matches!(bridge.poll(), Update::PreparedView(key, Ok(())) if key == candidate));
        let prepared = bridge.prepared_view().unwrap();
        assert_eq!((prepared.ink.len(), prepared.samples), (count, samples));
        bridge.adopt_prepared_view(tag, candidate).unwrap();
        tag = candidate;
        bridge.mark_presented(tag).unwrap();
    }
    times.sort_unstable();
    eprintln!("{label}: owner {count} strokes, {samples} samples, 31 replies min/median/max={:.3}/{:.3}/{:.3} ms",
        times[0].as_secs_f64() * 1000., times[15].as_secs_f64() * 1000., times[30].as_secs_f64() * 1000.);
    bridge.try_close(1).unwrap();
    assert!(matches!(await_update(&mut bridge), Update::Quit(Quit::Clean)));
    assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, .. } if recovery.clean()));
}

#[test]
fn quick_lifts_stay_visible_through_adoption_and_each_exact_repaint() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    quick_lift(&mut life, 1, 10., false);
    await_result(|| { life.drive(); life.accepted().next() });
    quick_lift(&mut life, 4, 30., true);
    quick_lift(&mut life, 7, 50., false);
    let mut bitmap = Renderer::default();
    let q = query(&life);
    bitmap.paper = life.transport().paper();
    life.snapshot(|port, preview, following| {
        assert!(matches!(port.try_snapshot(q, |_, _| ()), Snapshot::Pending));
        port.try_unverified(q, preview, |base, held| {
            bitmap.render_with_preview(96, 96, q.viewport, base, Some(held), following, &Default::default()).unwrap();
        }).unwrap();
    });
    let all = bitmap.front().unwrap().bytes().to_vec();
    for saved in 1..=3 {
        quick_durable(&mut life);
        assert!(!life.is_current());
        let q = query(&life);
        assert!(matches!(life.transport().try_snapshot(q, |_, _| ()), Snapshot::Pending));
        let (tag, ink, _) = frame(&mut life);
        assert_eq!(ink.len(), saved);
        life.snapshot(|_, preview, following| {
            let base = ink.iter().collect::<Vec<_>>();
            let (overlay, rest) = crate::demo_lifecycle::exact_overlays(preview, following);
            bitmap.render_with_preview(96, 96, q.viewport, &base, overlay, rest, &Default::default()).unwrap();
        });
        assert!(bitmap.front().unwrap().bytes() == all, "changed pixels with {saved} saved");
        paint(&mut life, tag, false);
        assert_eq!(life.idle_for_edit(), saved == 3);
    }
    quit(life, owner);
}

#[test]
fn quick_draft_must_not_replace_newly_saved_ink_with_a_stale_base() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    quick_lift(&mut life, 1, 10., false);
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Down, 4, 30.);
    life.pump_after(After::default());
    quick_durable(&mut life);
    let q = query(&life);
    life.snapshot(|port, preview, _| {
        assert_eq!(preview.unwrap().samples[0].x, 30.);
        assert!(matches!(port.try_snapshot(q, |_, _| ()), Snapshot::Pending));
        // Leave the previous bitmap alone until the new base includes stroke one.
        assert!(port.try_unverified(q, preview, |_, _| ()).is_none());
    });
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Up, 5, 30.);
    life.pump_after(After::default());
    let (tag, ink, _) = frame(&mut life);
    assert_eq!(ink.len(), 1);
    paint(&mut life, tag, false);
    quick_durable(&mut life);
    assert_eq!(frame(&mut life).1.len(), 2);
    quit(life, owner);
}

#[test]
fn saved_base_is_prefetched_then_every_pen_batch_extends_the_preview() {
    for period in [1u32, 15] {
        let tmp = Temp::new();
        let (mut life, owner, _) = open(&tmp.path());
        let tag = frame(&mut life).0;
        paint(&mut life, tag, false);
        quick_lift(&mut life, 1, 10., false);
        life.begin_dispatch(false, false);
        quick_packet(&mut life, Kind::Down, 4, 30.);
        life.pump_after(After::default());
        quick_durable(&mut life); // Stroke one saved; stroke two is still in contact.
        let q = query(&life);
        let mut bitmap = Renderer::default();
        bitmap.paper = life.transport().paper();
        let mut shown = vec![];
        let mut last = 0;
        for ms in (period..=60).step_by(period as usize) {
            life.pump_before(Before::default());
            quick_packet(&mut life, Kind::Move, ms + 4, 30. + f64::from(ms) / 10.);
            life.pump_after(After::default());
            let due = ms - last >= 34 || bitmap.new_pen_samples(&life);
            if crate::bridge_port::pen_frame_due(&mut life, Some((96, 96)), due) {
                let token = life.live_pen().unwrap();
                life.snapshot(|port, draft, rest| {
                    assert!(draft.is_some());
                    let frame = port.try_snapshot(q, |actual, base| {
                        assert_eq!(actual, q);
                        assert_eq!(base.len(), 1);
                        let tail = bitmap.render_pen(q, Some(token), false, base, draft, rest, &Default::default()).unwrap();
                        assert_eq!(tail.is_some(), !shown.is_empty()); // just one full rebase
                        let mut reference = Renderer::default();
                        reference.paper = bitmap.paper;
                        reference.render_with_preview(96, 96, q.viewport, base, draft, rest, &Default::default()).unwrap();
                        assert!(bitmap.front().unwrap().bytes() == reference.front().unwrap().bytes(), "{period} ms packets at {ms}");
                    });
                    assert!(matches!(frame, Snapshot::Ready(())));
                });
                assert!(!bitmap.new_pen_samples(&life)); // a save poll is not another pen batch
                shown.push(ms);
                last = ms;
            }
            if ms == period {
                // Model a reply before the next tick. This read-only lookup cannot
                // request a frame: the first packet must already have submitted it.
                await_result(|| { life.drive(); life.transport().visible_frame(q).map(|_| ()) });
            }
        }
        assert_eq!(shown, (2 * period..=60).step_by(period as usize).collect::<Vec<_>>());
        assert!(!life.is_current()); // drawing a draft never mints a receipt
        life.begin_dispatch(false, false);
        quick_packet(&mut life, Kind::Up, 65, 36.);
        life.pump_after(After::default());
        let (tag, first, only_first) = frame(&mut life);
        assert_eq!(first.len(), 1);
        assert!(bitmap.front().unwrap().bytes() != only_first, "next stroke missing from preview");
        paint(&mut life, tag, false);
        quick_durable(&mut life);
        assert_eq!(frame(&mut life).1.len(), 2);
        quit(life, owner);
    }
}

#[test]
fn three_lists_through_the_port_keep_tab_memory_but_not_stale_replies_or_proofs() {
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::library::{LibraryAction as A, LibraryKind::{Notebook, Section, Page}, LibraryLists, Placement};
    let tmp = Temp::new();
    let mut editor = Editor::open(&tmp.path(), 0).unwrap();
    let first = editor.page_id().unwrap();
    let parent = |id| editor.nodes().find(|n| n.id == id).unwrap().parent.unwrap();
    let section = parent(first);
    let book = parent(section);
    let mut create = |kind, parent, name: &str| editor.apply_library_action(A::Create {
        kind, parent: Some(parent), name: name.into(), placement: Placement::End,
    }, 1).unwrap().created.unwrap();
    let second = create(Page, section, "Second");
    let tab = create(Section, book, "Tab");
    let other = create(Page, tab, "Other");
    editor.select_page(second, 2).unwrap();
    assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));

    let (mut life, owner, _) = open(&tmp.path());
    let mut lists = LibraryLists::default();
    lists.follow(life.transport().library_version().unwrap());
    let ask = |life: &mut Life<BridgePort>, lists: &mut LibraryLists| {
        assert!(lists.send_next(|revision, query| life.transport().try_library_query(revision, query)).unwrap());
        owner_list_reply(life)
    };
    for (kind, count) in [(Notebook, 1), (Section, 2), (Page, 2)] {
        let reply = ask(&mut life, &mut lists);
        assert!(lists.receive(reply).unwrap());
        assert_eq!(lists.rows(kind).unwrap().snapshot.rows.len(), count);
    }
    lists.show_part(Page, 0);
    let old = ask(&mut life, &mut lists);
    let proof = old.recovery.unwrap();
    lists.show_section(tab);
    let current = ask(&mut life, &mut lists);
    assert!(!lists.receive(old).unwrap());
    assert!(lists.receive(current).unwrap());
    assert_eq!(lists.rows(Page).unwrap().snapshot.rows[0].id, other);
    // The superseded list cannot grant controls-only authority, even after presentation.
    let tag = PaintTag { generation: life.desired().unwrap(), raster: 30 };
    assert!(life.transport().stage_recovery_presentation(tag, proof));
    paint(&mut life, tag, false);
    assert!(!life.is_current());
    assert_eq!(life.transport().try_recovery_action(tag, proof, A::SelectPage { id: first }), Err(TryError::Stale));

    for (target, expected) in [(tab, other), (section, second)] {
        let tag = frame(&mut life).0;
        paint(&mut life, tag, false);
        let revision = life.transport().library_version().unwrap().revision;
        life.transport().try_library_action(revision, tag.generation, lists.section_action(target)).unwrap();
        assert!(matches!(owner_list_reply(&mut life).result, bridge::LibraryResult::Action(Ok(r)) if r.page == Some(expected)));
        let scope = life.transport().scope().unwrap();
        assert!(life.change_scope(scope, life.viewport()));
        assert!(lists.follow(life.transport().library_version().unwrap()));
    }
    quit(life, owner);
}

#[cfg(test)]
mod selection_menu {
    use super::*;
    use crate::demo_lifecycle::{PenDownVeto, PenMessage, PenRead, Surface};
    use crate::demo_ui::{Act, Chrome, Geometry, Metrics, Role, Swatch, browser::Browser, paint::{Damage, PanelPaint}};
    use crate::demo_ui::selection_menu::{Command, Picker};
    use crate::guide_paint::PaintRect;
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase};
    use nightink::demo_bridge::SelectedInk;
    use nightink::model::{Pen, PenKind};

    fn show(life: &mut Life<BridgePort>) -> (PaintTag, Vec<Stroke>) {
        settle(life);
        life.finish_lasso(1.);
        let (tag, ink, _) = frame_for(life, 640, 532);
        paint(life, tag, false);
        (tag, ink)
    }

    fn menu(life: &mut Life<BridgePort>) -> (Browser, Chrome) {
        let mut b = Browser::default();
        let v = life.transport().library_version().unwrap().clone();
        b.follow(v.clone(), true);
        let g = Geometry::layout(Metrics::new(96), 640, 600, true).unwrap();
        let selection = life.selection.as_ref().map(|s| s.ids.as_slice());
        let mut scene = b.scene(g, Default::default(), Some(&v.palette), Default::default(), life.eraser, life.lasso, selection, 0, None);
        scene.selection_menu(life, &v.palette, life.selection_box(1.));
        (b, scene)
    }

    fn action(life: &mut Life<BridgePort>, label: &str, seq: u32) {
        let (_, scene) = menu(life);
        let a = scene.cells.iter().find(|c| c.menu_cell() && c.text == label)
            .unwrap_or_else(|| panic!("missing menu action: {label}")).action.clone().unwrap();
        match a {
            Act::SelectionMenu(command) => command.apply(life, || seq),
            _ => a.edit_ink(life, || seq),
        }
    }

    fn picture() -> nightink::image_asset::Picture {
        let mut dib = vec![0u8; 40];
        dib[0] = 40; dib[4] = 4; dib[8] = 4; dib[12] = 1; dib[14] = 32;
        for _ in 0..16 { dib.extend([1, 2, 3, 0]); }
        nightink::image_asset::parse_dib(&dib).unwrap()
    }

    #[test]
    fn select_all_custom_fine_changes_only_rgb_on_handwriting_shape_and_marker_in_one_undo() {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        show(&mut life);
        assert!(life.paste(picture()));
        show(&mut life);
        life.select_all();
        show(&mut life);
        let (_, only) = menu(&mut life);
        assert_eq!(life.selected_ink, SelectedInk::Pictures);
        assert_eq!(only.cells.iter().filter(|c| c.menu_cell() && c.action.is_some()).count(), 4);
        let image = life.transport().images(false)[0].clone();
        life.cancel_without_ack();
        show(&mut life);
        for (i, kind) in [PenKind::Pen, PenKind::Highlighter, PenKind::Pen].into_iter().enumerate() {
            assert!(life.set_pen(Pen { kind, width_mm: [0.35, 5., 1.25][i], color: [15 + i as u8, 41, 98] }));
            if i == 2 { life.select_shape(crate::shape_tool::Shape::Arrow); }
            genuine_lift(&mut life, 10 + i as u32 * 10);
            life.finish_shape();
            show(&mut life);
        }
        life.select_all();
        let (_, original) = show(&mut life);
        assert_eq!(original.len(), 3);
        assert!(original[1].highlighter && !original[0].highlighter);
        assert_eq!(life.selected_ink, SelectedInk::Mixed);
        action(&mut life, "Custom", 0);
        action(&mut life, "Fine colour", 0);
        action(&mut life, "-16", 0);
        action(&mut life, "-1", 0);
        let (_, fine) = menu(&mut life);
        let color = fine.cells.iter().find_map(|c| match c.action {
            Some(Act::SelectionMenu(Command::Apply(rgb))) => Some(rgb), _ => None,
        }).unwrap();
        assert_eq!(color, [238, 255, 255]);
        assert_eq!(show(&mut life).1, original);
        action(&mut life, "Done", 0);
        let (_, ink) = show(&mut life);
        let mut expected = original.clone();
        for stroke in &mut expected { stroke.color = color; }
        assert_eq!(ink, expected);
        let unchanged = &life.transport().images(false)[0];
        assert_eq!((unchanged.id, unchanged.rect, &unchanged.picture), (image.id, image.rect, &image.picture));
        assert!(menu(&mut life).1.menu_rect().is_some());
        assert_eq!(life.selected_ink, SelectedInk::Solid(color));
        assert!(life.history(History::Undo));
        assert_eq!(show(&mut life).1, original);
        assert!(menu(&mut life).1.menu_rect().is_none());
        quit(life, owner);
    }

    #[test]
    fn laser_over_selection_never_moves_ink_or_shapes() {
        fn drag(life: &mut Life<BridgePort>, t: u32, points: &[(f64,f64)], pen: bool, side: bool) {
            for (i, &(x,y)) in points.iter().chain(points.last()).enumerate() {
                let tick = t + i as u32;
                let kind = if i == 0 { Kind::Down } else if i == points.len() { Kind::Up } else { Kind::Move };
                life.pump_before(Before::default());
                let mut p = mouse(kind, tick, x);
                p.point.as_mut().unwrap().y = y;
                if pen {
                    p.device = Device::Pen { id: 7, native_device: 9 };
                    p.frame = tick;
                    p.counter = tick.into();
                    p.captured_mouse = false;
                    p.buttons.barrel = side && kind != Kind::Up;
                    if kind == Kind::Up { p.point = None; }
                    life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: tick }, PenRead::Decoded(p));
                } else { life.packet(p); }
                life.pump_after(After::default());
                life.finish_lasso(1.);
                life.finish_shape();
                if life.laser.selected && !side {
                    assert_eq!(life.pointing(), kind != Kind::Up, "plain laser contact must bind even over selection");
                    assert!(life.laser.visible() && life.selection.is_none() && !life.messages().saving);
                }
            }
        }
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        show(&mut life);
        genuine_lift(&mut life, 10);
        let original = show(&mut life).1;
        let mut b = Browser::default();
        b.laser_action(&mut life, &Act::Laser);
        let circle = &[(2.,12.), (42.,12.), (42.,29.), (2.,29.)];
        drag(&mut life, 20, circle, true, true);
        let stored = || (std::fs::read(t.path()).unwrap(), std::fs::read(t.path().with_extension("db-wal")).unwrap());
        for (i, case) in ["barrel", "all", "grip", "mouse", "paste", "shape"].into_iter().enumerate() {
            let tick = 30 + 20 * i as u32;
            if case == "shape" {
                life.select_shape(crate::shape_tool::Shape::Arrow);
                drag(&mut life, tick, &[(10.,80.), (80.,80.)], false, false);
                assert_eq!(show(&mut life).1.len(), 2);
                b.laser_action(&mut life, &Act::Laser);
                drag(&mut life, tick+4, &[(1.,55.), (110.,55.), (110.,120.), (1.,120.)], true, true);
                assert!(life.selected_drawing().is_some());
            } else if case != "barrel" {
                life.select_all();
                show(&mut life);
                if case == "paste" {
                    action(&mut life, "Copy", 14);
                    show(&mut life);
                    assert!(life.paste_internal(14));
                    life.paste_selection();
                }
            }
            let ink = show(&mut life).1;
            let (r,_) = life.selection_box(1.).unwrap();
            let (x,y) = match case {
                "grip" => (r.x1,r.y1), "shape" => (80.,80.),
                _ => ((r.x0+r.x1)/2., (r.y0+r.y1)/2.),
            };
            let (x,y) = (f64::from(x),f64::from(y));
            let before = stored();
            let cut = life.edit_cut();
            assert!(life.laser.selected && life.selection.is_some());
            drag(&mut life, tick+10, &[(x,y), (x+24.,y+34.)], case != "mouse", false);
            assert_eq!(show(&mut life).1, ink, "{case}");
            assert_eq!(life.edit_cut(), cut);
            assert_eq!(stored(), before);
            if matches!(case, "paste" | "shape") {
                assert_eq!(ink.len(), 2);
                assert!(life.history(History::Undo));
                assert_eq!(show(&mut life).1, original);
            }
        }
        b.laser_action(&mut life, &Act::Pen(0));
        assert!(!life.laser.selected);
        drag(&mut life, 200, circle, true, true);
        assert_eq!(show(&mut life).1, original); // lasso invalidates the old paint
        assert!(life.selection.is_some());
        drag(&mut life, 210, &[(22.,22.), (55.,60.)], true, false);
        assert_ne!(show(&mut life).1, original);
        assert!(life.history(History::Undo));
        assert_eq!(show(&mut life).1, original);
        assert!(life.history(History::Undo));
        assert!(show(&mut life).1.is_empty());
        quit(life, owner);
    }

    #[test]
    fn menu_copy_duplicate_delete_cut_then_paste_and_undo() {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        show(&mut life);
        genuine_lift(&mut life, 10);
        let original = show(&mut life).1;
        life.select_all();
        show(&mut life);
        let ids = life.selection.as_ref().unwrap().ids.clone();
        action(&mut life, "Copy", 14);
        assert_eq!(show(&mut life).1, original);
        assert!(life.paste_internal(14) && menu(&mut life).1.menu_rect().is_some());
        action(&mut life, "Duplicate", 0);
        assert_eq!(show(&mut life).1.len(), 2);
        assert_ne!(ids, life.selection.as_ref().unwrap().ids);
        assert!(life.paste_internal(14));
        action(&mut life, "Delete", 0);
        assert_eq!(show(&mut life).1, original);
        assert!(menu(&mut life).1.menu_rect().is_none());
        assert!(life.history(History::Undo));
        let both = show(&mut life).1;
        assert_eq!(both.len(), 2);
        life.select_all();
        show(&mut life);
        action(&mut life, "Cut", 16);
        assert_eq!(show(&mut life).1, both);
        assert!(life.paste_internal(16) && menu(&mut life).1.menu_rect().is_none());
        life.paste_selection();
        let moved = show(&mut life).1;
        assert_eq!(moved.len(), 2);
        assert_ne!(moved, both);
        assert!(menu(&mut life).1.menu_rect().is_some());
        assert!(life.history(History::Undo));
        assert_eq!(show(&mut life).1, both);
        quit(life, owner);
    }

    #[test]
    fn lasso_menu_hides_when_dragging_resizing_or_scrolled_away_then_reanchors() {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        show(&mut life);
        genuine_lift(&mut life, 10);
        show(&mut life);
        life.select_lasso();
        for (i, (kind, x, y)) in [(Kind::Down, 3., 10.), (Kind::Move, 48., 10.), (Kind::Move, 48., 39.),
            (Kind::Move, 3., 39.), (Kind::Up, 3., 39.)].into_iter().enumerate() {
            life.pump_before(Before::default());
            let mut p = mouse(kind, 20 + i as u32, x);
            p.point.as_mut().unwrap().y = y;
            life.packet(p);
            life.pump_after(After::default());
            life.finish_lasso(1.);
        }
        let (_, original) = show(&mut life);
        assert_eq!(life.selected_ink, SelectedInk::Solid(original[0].color));
        let at = menu(&mut life).1.menu_rect().unwrap();
        assert!(life.set_viewport(Viewport::new(1., 700.).unwrap()));
        show(&mut life);
        assert!(menu(&mut life).1.menu_rect().is_none());
        assert!(life.set_viewport(Viewport::new(2., 0.).unwrap()));
        show(&mut life);
        assert_ne!(menu(&mut life).1.menu_rect().unwrap(), at);
        for (tick, handle) in [(50, false), (70, true)] {
            let (r, _) = life.selection_box(1.).unwrap();
            let (x, y) = if handle { life.viewport().to_view(r.x1, r.y1).unwrap() } else { (40., 44.) };
            for (kind, time, dx) in [(Kind::Down, tick, 0.), (Kind::Move, tick + 1, 30.)] {
                life.pump_before(Before::default());
                let mut p = mouse(kind, time, x + dx);
                p.point.as_mut().unwrap().y = y;
                life.packet(p);
                life.pump_after(After::default());
                assert!(life.selection_box(1.).unwrap().1);
                assert!(menu(&mut life).1.menu_rect().is_none());
            }
            life.pump_before(Before::default());
            life.pump_after(After { lost: true, ..After::default() });
            show(&mut life);
            assert!(menu(&mut life).1.menu_rect().is_some());
        }
        quit(life, owner);
    }

    #[test]
    fn pen_touch_and_mouse_preset_taps_only_recolor_never_draw() {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        show(&mut life);
        genuine_lift(&mut life, 10);
        show(&mut life);
        life.select_all();
        for (i, input) in ["pen", "touch", "mouse"].into_iter().enumerate() {
            let (tag, mut expected) = show(&mut life);
            let (b, scene) = menu(&mut life);
            let proof = PanelPaint::default();
            let damage = Damage::new(PaintRect { left: 0, top: 0, right: 640, bottom: 600 }, scene.geometry, true);
            assert_eq!(proof.painted(damage, Some(tag)), Some(tag));
            let now = 1000 + i as u32 * 1000;
            proof.presented_commands(&scene, || u64::from(now - 300));
            let c = scene.cells.iter().filter(|c| c.role == Role::SelectionButton && c.swatch.is_some()).nth(i+1).unwrap();
            let Some(Swatch::Tile(rgb)) = c.swatch else { unreachable!() };
            let (x, y) = (f64::from(c.rect.x+22), f64::from(c.rect.y+22));
            let mut nav = Navigation::default();
            let mut accepted = None;
            for (kind, time) in [(Kind::Down, now), (Kind::Up, now+1)] {
                life.pump_before(Before::default());
                assert!(proof.menu_input(x, y, false, time));
                let index = proof.command_hit(&scene, x, y, (kind == Kind::Down).then_some(time), || u64::from(time)).unwrap();
                let hit = b.control_hit(&scene, index, tag).unwrap();
                let surface = Surface::Controls(Some(hit));
                let mut p = mouse(kind, time, x);
                p.point.as_mut().unwrap().y = y;
                match input {
                    "touch" => {
                        let phase = if kind == Kind::Down { TouchPhase::Down } else { TouchPhase::Up };
                        let event = Touch { id: 3, point: Point { x, y }, phase, time, finger: true };
                        if let Some(tap) = nav.touch(event, life.viewport(), Limits::new(640, 532, 1.), false, Some(hit), false) {
                            life.stage_touch_control(tap);
                        }
                    }
                    "mouse" => life.packet_on(p, surface),
                    _ => {
                        p.device = Device::Pen { id: 7, native_device: 9 };
                        p.captured_mouse = false;
                        p.frame = time;
                        p.counter = time.into();
                        if kind == Kind::Up { p.point = None; }
                        life.pen_retrieved_surface(PenMessage { id: 7, kind, queued_ms: time }, PenRead::Decoded(p),
                            PenDownVeto::default(), surface);
                    }
                }
                if kind == Kind::Up { accepted = life.finish_control(proof.get()); }
                life.pump_after(After::default());
                assert!(life.preview().is_none() && !life.editing_overlay() && life.pending().is_none());
            }
            let action = b.stage_command(&scene, accepted.unwrap(), &mut life).unwrap();
            let Act::SelectionMenu(cmd) = action else { panic!("wrong target") };
            cmd.apply(&mut life, || unreachable!());
            expected[0].color = rgb;
            assert_eq!(show(&mut life).1, expected, "{input}");
            let updated = menu(&mut life).1;
            assert!(updated.cells.iter().any(|c| c.menu_cell() && c.selected && c.swatch == Some(Swatch::Tile(rgb))));
        }
        action(&mut life, "Custom", 0);
        let (_, custom) = menu(&mut life);
        assert!(custom.cells.iter().any(|c| matches!(c.action, Some(Act::SelectionMenu(Command::Show(Picker::Fine(_)))))));
        action(&mut life, "Back", 0);
        assert!(menu(&mut life).1.cells.iter().any(|c| c.menu_cell() && c.text == "Copy"));
        action(&mut life, "Custom", 0);
        let color = [0xBD, 0xC1, 0xC8]; // not a default preset
        let (_, grid) = menu(&mut life);
        let command = grid.cells.iter().find_map(|cell| match cell.action {
            Some(Act::SelectionMenu(cmd @ Command::Apply(c))) if c == color => Some(cmd), _ => None,
        }).unwrap();
        command.apply(&mut life, || unreachable!());
        assert_eq!(show(&mut life).1[0].color, color);
        assert!(menu(&mut life).1.cells.iter().any(|c| c.menu_cell() && c.text == "Copy"));
        quit(life, owner);
    }
}

#[test]
fn editable_shape_lasso_handle_adjustment_reopens_with_identical_ordinary_pdf_ink() {
    use crate::shape_tool::Shape;
    fn display(life: &mut Life<BridgePort>) -> Vec<Stroke> {
        settle(life);
        life.finish_lasso(1.);
        let (tag, ink, _) = frame(life);
        paint(life, tag, false);
        ink
    }
    fn drag(life: &mut Life<BridgePort>, t: u32, a: (f64,f64), b: (f64,f64)) {
        for (i,(kind,(x,y))) in [(Kind::Down,a),(Kind::Move,b),(Kind::Up,b)].into_iter().enumerate() {
            life.pump_before(Before::default());
            let mut p = mouse(kind,t+i as u32,x);
            p.point.as_mut().unwrap().y = y;
            life.packet(p);
            life.pump_after(After::default());
            life.finish_lasso(1.);
            life.finish_shape();
        }
    }
    fn pdf(life: &mut Life<BridgePort>) -> Vec<u8> {
        let generation = life.desired().unwrap();
        let (_, plan) = await_result(|| life.transport().pdf_page(generation).ok());
        nightink::export_pdf::encode_pdf(&plan).unwrap()
    }
    let t = Temp::new();
    let (mut life,owner,_) = open(&t.path());
    display(&mut life);
    life.select_shape(Shape::Arrow);
    drag(&mut life,10,(10.,20.),(80.,20.));
    let original = display(&mut life);
    assert_eq!(original.len(),1);
    life.select_lasso();
    life.lasso.rectangle = true;
    drag(&mut life,20,(1.,1.),(94.,93.));
    assert_eq!(display(&mut life),original);
    let arrow = life.selected_drawing().unwrap();
    assert_eq!((arrow.kind,arrow.form.start,arrow.form.end), (Shape::Arrow,(10.,20.),(80.,20.)));
    let ids = life.selection.as_ref().unwrap().ids.clone();
    let mut bitmap = Renderer::default();
    bitmap.render(96,96,life.viewport(),&[&original[0]],None).unwrap();
    life.paint_selection(&mut bitmap,query(&life),life.selection_box(1.),1.);
    let image = bitmap.front().unwrap();
    for x in [10,80] {
        let pixel = image.stride()*20+x*4;
        assert_eq!(&image.bytes()[pixel..pixel+3], &[255;3]);
    }
    drag(&mut life,25,(45.,20.),(45.,30.));
    let moved = display(&mut life);
    assert_eq!(life.selection.as_ref().unwrap().ids,ids);
    assert_eq!(life.selected_drawing().unwrap().form.start,(10.,30.));
    let mut exact = original.clone();
    for p in &mut exact[0].samples { p.y += 10.; }
    assert_eq!(moved,exact);
    drag(&mut life,30,(80.,30.),(83.,67.));
    let stretched = display(&mut life);
    assert_ne!(stretched,original);
    let mut next = life.selected_drawing().unwrap();
    assert_eq!((next.form.start,next.form.end), ((10.,30.),(83.,67.)));
    next.toggle_dash();
    next.set_kind(Shape::DoubleArrow);
    next.step_width(true);
    life.adjust_shape(next);
    let dashed = display(&mut life);
    assert!(dashed.len() > 1);
    assert_eq!(life.selected_drawing(),Some(next));
    assert!(life.history(History::Undo));
    assert_eq!(display(&mut life),stretched);
    assert!(life.history(History::Redo));
    assert_eq!(display(&mut life),dashed);
    let expected = pdf(&mut life);
    quit(life,owner);
    let (mut life,owner,_) = open(&t.path());
    assert_eq!(display(&mut life),dashed);
    assert_eq!(pdf(&mut life),expected);
    life.select_all();
    assert_eq!(display(&mut life),dashed);
    assert_eq!(life.selected_drawing(),Some(next));
    quit(life,owner);
    // Dropping only the new table leaves the same ordinary V1 page and PDF.
    let db = Db::open_existing(&t.path()).unwrap();
    db.exec("DROP TABLE shape_part").unwrap();
    drop(db);
    let (mut life,owner,_) = open(&t.path());
    assert_eq!(display(&mut life),dashed);
    assert_eq!(pdf(&mut life),expected);
    life.select_all();
    display(&mut life);
    assert!(life.selected_drawing().is_none());
    quit(life,owner);
}

#[test]
fn picture_import_selected_in_view_saved_as_pixels_only_pdf_and_one_undo() {
    use crate::picture::{read, tests::jpeg_fixture, Follow, Target};
    let temp = Temp::new();
    let file = temp.0.join("synthetic-private-location.JPG");
    std::fs::write(&file, jpeg_fixture(6, 3, 2)).unwrap();
    // Substitute only the Windows pixel decoder. The file, EXIF transform,
    // paste, owner, SQLite, selected frame, PDF and history are real.
    let load = || read(&file, |_, info| info.upright((1..=6).flat_map(|x| [30,20,x,255]).collect())).unwrap();
    let (mut life, owner, _) = open(&temp.path());
    let tag = frame(&mut life).0;
    assert!(Target::capture(&life, tag).is_none());
    paint(&mut life, tag, false);
    let target = Target::capture(&life, tag).unwrap();
    life.retire_frame();
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    assert!(target.insert(&mut life, load()).is_none());
    assert!(life.pending().is_none());
    let target = Target::capture(&life, tag).unwrap();
    let mut follow = Some(target.insert(&mut life, load()).unwrap());
    settle(&mut life);
    let tag = frame(&mut life).0;
    let view = query(&life);
    Follow::select(&mut follow, &mut life, view);
    let selected = life.selection.take().unwrap();
    let image = &life.transport().images(false)[0];
    assert_eq!(selected.ids, [image.id]);
    assert!(selected.has_picture && selected.bounds == image.rect);
    assert!(image.rect.x0 > 0. && image.rect.x1 < 96. && image.rect.y0 > 0. && image.rect.y1 < 96.);
    assert_eq!(image.picture.pixels(), [4,1,5,2,6,3].map(|r| [r,20,30]));
    paint(&mut life, tag, false);
    let (_, plan) = await_result(|| life.transport().pdf_page(tag.generation).ok());
    let pdf = nightink::export_pdf::encode_pdf(&plan).unwrap();
    let descriptor = b"/Subtype /Image /Width 2 /Height 3";
    assert!(pdf.windows(descriptor.len()).any(|s| s == descriptor));
    for (direction, count) in [(History::Undo, 0), (History::Redo, 1)] {
        assert!(life.history(direction));
        settle(&mut life);
        let tag = frame(&mut life).0;
        assert_eq!(life.transport().images(false).len(), count);
        paint(&mut life, tag, false);
    }
    quit(life, owner);
    let marker = b"synthetic-private-location";
    for bytes in [std::fs::read(temp.path()).unwrap(), pdf] {
        assert!(!bytes.windows(marker.len()).any(|s| s == marker));
    }
    std::fs::remove_file(file).unwrap();
    let (mut life, owner, _) = open(&temp.path());
    frame(&mut life);
    assert_eq!(life.transport().images(false)[0].picture.pixels(), [4,1,5,2,6,3].map(|r| [r,20,30]));
    quit(life, owner);
}

#[test]
fn picture_roll_newest_since_launch_no_fallback_to_old_or_oversize() {
    use crate::picture::{latest, read, tests::PNG};
    use std::time::UNIX_EPOCH;
    let temp = Temp::new();
    let old = temp.0.join("old.png");
    let now = temp.0.join("new.JpEg");
    let since = UNIX_EPOCH + Duration::from_secs(1000);
    std::fs::write(&old, PNG).unwrap();
    std::fs::File::options().write(true).open(&old).unwrap().set_modified(UNIX_EPOCH).unwrap();
    std::fs::write(temp.0.join("movie.mp4"), [0]).unwrap();
    std::fs::create_dir(temp.0.join("folder.bmp")).unwrap();
    assert!(latest(&temp.0, since).is_err());
    std::fs::write(&now, PNG).unwrap();
    assert_eq!(latest(&temp.0, since).unwrap(), now);
    assert!(read(&now, |_,_| panic!("wrong type")).is_err());
    std::fs::write(&now, [0;100]).unwrap();
    assert!(read(&now, |_,_| panic!("broken file")).is_err());
    std::fs::File::create(&now).unwrap().set_len(64 * 1024 * 1024 + 1).unwrap();
    assert_eq!(read(&now, |_,_| panic!("oversize file")).unwrap_err(), "Picture too large");
    assert!(read(&old, |_,_| Err("decoder error")).is_err());
}

#[test]
fn limits38_real_shape_draft_handle_move_duplicate_and_clipboard_at_page_edges() {
    use crate::shape_tool::Shape;
    use crate::demo_lifecycle::SelectionAction;
    use bridge::PageSetup;
    fn display(life: &mut Life<BridgePort>) -> Vec<Stroke> {
        settle(life);
        life.finish_lasso(1.);
        let (tag, ink, _) = frame(life);
        paint(life, tag, false);
        ink
    }
    fn drag(life: &mut Life<BridgePort>, t: u32, a: (f64,f64), b: (f64,f64)) {
        for (i,(kind,(x,y))) in [(Kind::Down,a),(Kind::Move,b),(Kind::Up,b)].into_iter().enumerate() {
            life.pump_before(Before::default());
            let mut p = mouse(kind,t+i as u32,x);
            p.point.as_mut().unwrap().y = y;
            life.packet(p);
            life.pump_after(After::default());
            life.finish_lasso(1.);
            life.finish_shape();
        }
    }
    for (mode, x, y) in [
        (PageSetup::Infinite,-8500.,-180.), (PageSetup::Infinite,3073.,300.),
        (PageSetup::Infinite,-1_000_000.,-1_000_000.), (PageSetup::Infinite,999904.,999904.),
        (PageSetup::Left,0.,0.), (PageSetup::Right,2976.,0.),
    ] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        display(&mut life);
        if mode != PageSetup::Left {
            assert!(life.history(History::SetSetup(mode,96)));
            display(&mut life);
        }
        let v = Viewport::with_offset(1.,x,y).unwrap();
        assert!(life.set_viewport(v));
        display(&mut life);
        life.select_shape(Shape::Arrow);
        drag(&mut life,10,(10.,20.),(80.,20.));
        let first = display(&mut life);
        assert_eq!(first.len(),1,"{mode:?} at {x},{y}");
        life.select_lasso();
        life.lasso.rectangle = true;
        drag(&mut life,20,(1.,1.),(94.,93.));
        assert_eq!(display(&mut life),first);
        let form = life.selected_drawing().unwrap().form;
        assert_eq!(form.start,(x as f32 + 10.,y as f32 + 20.));
        drag(&mut life,25,(45.,20.),(45.,30.));
        display(&mut life);
        drag(&mut life,30,(80.,30.),(87.,67.));
        let stretched = display(&mut life);
        let form = life.selected_drawing().unwrap().form;
        assert_eq!(form.start,(x as f32 + 10.,y as f32 + 30.));
        assert_eq!(form.end,(x as f32 + 87.,y as f32 + 67.));
        life.selection_action(SelectionAction::Remember(65));
        display(&mut life);
        life.selection_action(SelectionAction::Duplicate);
        let pair = display(&mut life);
        assert_eq!(pair.len(),2,"{mode:?} at {x},{y}");
        assert!(life.history(History::Undo));
        assert_eq!(display(&mut life),stretched);
        assert!(life.history(History::Redo));
        assert_eq!(display(&mut life),pair);
        life.paste_selection();
        let all = display(&mut life);
        assert_eq!(all.len(),3);
        let start = life.transport().paper().start;
        assert!(all.iter().all(|s| start.item_bounds((0.,0.)).contains(&nightink::model::ink_bounds(s))));
        if mode == PageSetup::Infinite {
            assert!(life.history(History::SetSetup(PageSetup::Right,96)));
            assert_eq!(display(&mut life),all);
        }
        quit(life,owner);
        let (mut life, owner, _) = open(&t.path());
        assert!(life.set_viewport(v));
        assert_eq!(display(&mut life),all);
        quit(life,owner);
    }
}

mod switched_shape {
    use super::*;
    use crate::shape_tool::Shape;
    use bridge::PageSetup;
    fn display(life: &mut Life<BridgePort>) -> Vec<Stroke> {
        settle(life);
        life.finish_lasso(1.);
        let (tag, ink, _) = frame(life);
        paint(life, tag, false);
        ink
    }
    fn drag(life: &mut Life<BridgePort>, t: u32, a: (f64,f64), b: (f64,f64)) {
        for (i,(kind,(x,y))) in [(Kind::Down,a),(Kind::Move,b),(Kind::Up,b)].into_iter().enumerate() {
            life.pump_before(Before::default());
            let mut p = mouse(kind,t+i as u32,x);
            p.point.as_mut().unwrap().y = y;
            life.packet(p);
            if kind == Kind::Move && life.shape.is_some() && life.viewport().scroll_x_pt() > 3072.
                && !life.transport().paper().start.infinite() {
                assert!(life.preview().is_none());
            }
            life.pump_after(After::default());
            life.finish_lasso(1.);
            life.finish_shape();
        }
    }

    fn switched(x: f64, side: PageSetup) -> (Temp, Life<BridgePort>, Supervisor) {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        display(&mut life);
        assert!(life.history(History::SetSetup(PageSetup::Infinite,96)));
        display(&mut life);
        let v = Viewport::with_offset(1.,x,0.).unwrap();
        assert!(life.set_viewport(v));
        display(&mut life);
        life.select_shape(Shape::Line);
        drag(&mut life,10,(10.,20.),(80.,20.));
        let first = display(&mut life);
        assert_eq!(first.len(),1);
        assert!(life.history(History::SetSetup(side,96)));
        assert_eq!(display(&mut life),first);
        assert_eq!(life.viewport(), v);
        (t,life,owner)
    }

    #[test]
    fn review38_grips_match_editable_shapes_only_after_switch() {
        for side in [PageSetup::Left, PageSetup::Right] {
            for x in [100.,8000.] {
                let (_t,mut life,owner) = switched(x,side);
                life.select_lasso();
                life.lasso.rectangle = true;
                drag(&mut life,20,(1.,1.),(94.,93.));
                let ink = display(&mut life);
                let q = query(&life);
                let ids = life.selection.as_ref().unwrap().ids.clone();
                let outline = life.selection_box(1.).unwrap();
                let mut actual = Renderer::default();
                let mut plain = Renderer::default();
                for r in [&mut actual, &mut plain] { r.render(96,96,q.viewport,&[&ink[0]],None).unwrap(); }
                life.paint_selection(&mut actual,q,Some(outline),1.);
                plain.settled_selection(q.viewport,outline.0,1.,&ids,life.transport().visible_frame(q).unwrap());
                let grips = life.selected_drawing().is_some();
                assert_eq!(grips,x < 3072.);
                assert_eq!(actual.front().unwrap().bytes() != plain.front().unwrap().bytes(),grips);
                quit(life,owner);
            }
        }
    }

    #[test]
    fn review38_no_new_line_from_overhang_but_inside_drag_still_clamps() {
        for side in [PageSetup::Left, PageSetup::Right] {
            let (_t,mut life,owner) = switched(8000.,side);
            life.select_shape(Shape::Line);
            let cut = life.edit_cut();
            for (time,end) in [(20,(10.,80.)),(23,(80.,10.)),(26,(50.,80.))] {
                drag(&mut life,time,(10.,10.),end);
                display(&mut life);
                assert_eq!(life.edit_cut(),cut);
                assert_eq!(life.window_title("", "", ""), "Davaat");
                assert_eq!(life.messages().notice, Some("Outside page. Try Infinite."));
            }
            assert!(life.set_viewport(Viewport::with_offset(1.,3024.,0.).unwrap()));
            assert!(display(&mut life).is_empty());
            drag(&mut life,30,(10.,10.),(90.,80.));
            let ink = display(&mut life);
            assert_eq!(ink.len(),1);
            assert!(nightink::model::ink_bounds(&ink[0]).x1 <= 3072.);
            drag(&mut life,40,(55.,10.),(20.,80.)); // starts outside, reaches back in
            assert_eq!(display(&mut life).len(),2);
            quit(life,owner);
        }
    }
}

#[test]
fn laser_keeps_library_bytes_frame_thumbnail_pdf_and_both_history_directions() {
    use crate::demo_ui::{Act, browser::Browser};
    use crate::demo_lifecycle::SelectionAction;
    fn display(life: &mut Life<BridgePort>) -> (Vec<Stroke>, Vec<u8>) {
        settle(life);
        let (tag, ink, bytes) = frame(life);
        paint(life, tag, false);
        (ink, bytes)
    }
    fn pdf(life: &mut Life<BridgePort>) -> Vec<u8> {
        let generation = life.desired().unwrap();
        let (_, plan) = await_result(|| life.transport().pdf_page(generation).ok());
        nightink::export_pdf::encode_pdf(&plan).unwrap()
    }
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    display(&mut life);
    genuine_lift(&mut life, 10);
    let original = display(&mut life);
    assert_eq!(original.0.len(), 1);
    let version = life.transport().library_version().unwrap().clone();
    let document = pdf(&mut life);
    let page = query(&life);
    let cut = life.edit_cut();
    let thumbnails = await_result(|| life.transport().overview(page.generation)).unwrap();
    // Include the live WAL: a newly written value need not have reached the main file.
    let bytes = || (std::fs::read(t.path()).unwrap(), std::fs::read(t.path().with_extension("db-wal")).unwrap());
    let before = bytes();
    let mut b = Browser::default();
    let all = [(0.,0.),(90.,0.),(90.,90.),(0.,90.),(0.,0.)];
    let selected = life.transport().visible_frame(page).unwrap().lasso(&all).unwrap();
    assert_eq!(selected.ids.len(), 1);
    life.selection = Some(selected);
    b.laser_action(&mut life, &Act::Laser);
    assert!(life.laser.selected && life.selection.is_none());
    let title = life.window_title("", "", "");
    for (i, kind) in [Kind::Down, Kind::Move, Kind::Up].into_iter().enumerate() {
        packet(&mut life, kind, 30+i as u32, 25.+i as f64*12.);
        assert_eq!(life.pointing(), kind != Kind::Up);
        assert!(life.laser.visible() && life.preview().is_none() && !life.has_local_overlay());
        life.snapshot(|_, draft, waiting| assert!(draft.is_none() && waiting.is_empty()));
        assert_eq!(life.window_title("", "", ""), title);
        assert!(life.pending().is_none() && life.accepted().next().is_none());
        assert!(!life.transport().owner_needs_settlement() && !life.transport().has_unverified_ink());
        assert_eq!(life.lost_strokes(), 0);
        assert_eq!(life.edit_cut(), cut);
        assert_eq!(query(&life), page);
    }
    life.selection_action(SelectionAction::Remember(55));
    assert!(!life.paste_internal(55));
    assert_eq!(life.transport().library_version().unwrap().revision, version.revision);
    assert_eq!(life.transport().library_version().unwrap().palette, version.palette);
    assert_eq!(pdf(&mut life), document);
    // The thumbnails use this exact immutable plan, not the display mask.
    let map = life.transport().overview(page.generation).unwrap().unwrap();
    assert!(thumbnails.same(&map));
    assert_eq!(map.read(0).unwrap().parts().1.count(), 1);
    let live = life.transport().visible_frame(page).unwrap();
    assert_eq!(live.lasso(&all).unwrap().ids.len(), 1);
    let only_laser = [(40.,15.),(60.,15.),(60.,30.),(40.,30.),(40.,15.)];
    assert!(live.lasso(&only_laser).is_none());
    assert_eq!(display(&mut life), original);
    assert_eq!(bytes(), before);
    assert!(life.history(History::Undo));
    assert!(display(&mut life).0.is_empty());
    assert!(life.laser.visible());
    genuine_lift(&mut life, 40);
    assert!(life.history(History::Redo));
    assert_eq!(display(&mut life), original);
    b.laser_action(&mut life, &Act::EditLaser);
    let style = nightink::demo_presets::LaserStyle { color: [15, 22, 107], width: 8 };
    b.laser_action(&mut life, &Act::SetLaser(style));
    assert_eq!(b.laser, style);
    // Even a barrel-button selection between the two tools must not be recoloured.
    let current = query(&life);
    life.selection = life.transport().visible_frame(current).unwrap().lasso(&all);
    assert!(life.selection.is_some());
    b.laser_action(&mut life, &Act::Pen(version.palette.selected()));
    assert!(life.selection.is_none());
    assert!(!life.laser.selected && !life.laser.visible());
    genuine_lift(&mut life, 50);
    let after = display(&mut life);
    assert_eq!(after.0, vec![original.0[0].clone(), original.0[0].clone()]);
    assert_ne!(after.0[1].color, style.color);
    assert!(life.history(History::Undo));
    assert_eq!(display(&mut life), original);
    b.laser_action(&mut life, &Act::Laser);
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    assert_eq!(life.laser.style, style);
    assert!(!life.laser.selected && !life.laser.visible());
    assert_eq!(life.transport().library_version().unwrap().palette, version.palette);
    assert_eq!(display(&mut life), original);
    assert_eq!(pdf(&mut life), document);
    quit(life, owner);
}

#[test]
fn laser_pen_loss_buttons_exit_scroll_and_immediate_return_to_real_pen() {
    use crate::demo_ui::{Act, browser::Browser};
    use crate::demo_lifecycle::{PenDownVeto, PenMessage, PenRead, Surface};
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    let mut b = Browser::default();
    b.laser_action(&mut life, &Act::Laser);
    let pen = |kind, tick, buttons| Packet {
        device: Device::Pen { id: 8, native_device: 90 }, kind, buttons,
        counter: u64::from(tick), frame: tick, queued_ms: tick, input_ms: tick,
        point: (kind != Kind::Up).then_some(ViewSample { x: f64::from(tick), y: 30., pressure: 0.1 }),
        verified_start: kind == Kind::Down, captured_mouse: false,
    };
    let send = |life: &mut Life<BridgePort>, p: Packet| {
        life.begin_dispatch(false, false);
        let message = PenMessage { id: 8, kind: p.kind, queued_ms: p.queued_ms };
        life.pen_batch(message, PenRead::Decoded(p), PenDownVeto::default(), Surface::Canvas, &[]);
        life.pump_after(After::default());
    };
    for (tick, buttons) in [(10, PenButtons { barrel: true, eraser: false }), (20, PenButtons { barrel: false, eraser: true })] {
        send(&mut life, pen(Kind::Down, tick, Default::default()));
        send(&mut life, pen(Kind::Up, tick+1, Default::default()));
        assert!(life.laser.visible() && !life.pointing());
        send(&mut life, pen(Kind::Down, tick+2, buttons));
        assert!(!life.laser.visible() && !life.pointing());
        assert_eq!(life.eraser_path().is_some(), buttons.eraser);
        assert!(life.editing_overlay());
        life.begin_dispatch(false, true);
        life.pump_after(After::default());
        assert!(life.laser.selected && life.bound().is_none());
    }
    send(&mut life, pen(Kind::Down, 30, Default::default()));
    assert!(life.pointing());
    life.begin_dispatch(false, true);
    life.pump_after(After::default());
    assert_eq!(life.lost_strokes(), 0);
    assert!(!life.laser.visible() && !life.loss_needs_ack());
    send(&mut life, pen(Kind::Down, 34, Default::default()));
    life.begin_dispatch(false, false);
    life.laser_departed(8, 33);
    life.laser_departed(9, 35);
    assert!(life.pointing());
    life.laser_departed(8, 35);
    life.pump_after(After::default());
    assert!(!life.pointing() && !life.laser.visible() && life.lost_strokes() == 0);
    send(&mut life, pen(Kind::Down, 40, Default::default()));
    send(&mut life, pen(Kind::Up, 41, Default::default()));
    assert!(life.set_viewport(Viewport::with_offset(1.5, 2., 3.).unwrap()));
    assert!(life.laser.visible());
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    for action in [Act::Overview, Act::OpenExport, Act::Eraser, Act::Lasso, Act::InsertSpace, Act::Pen(0)] {
        b.laser_action(&mut life, &Act::Laser);
        life.laser.hover(Some((21.,25.)));
        assert!(life.laser.visible());
        b.laser_action(&mut life, &action);
        assert!(!life.laser.visible());
    }
    for (i,kind) in [Kind::Down, Kind::Move, Kind::Up].into_iter().enumerate() {
        send(&mut life, pen(kind, 43+i as u32, Default::default()));
    }
    settle(&mut life);
    let (tag, ink, _) = frame(&mut life);
    assert_eq!(ink.len(), 1);
    assert_eq!(ink[0].samples.len(), 2);
    paint(&mut life, tag, false);
    quit(life, owner);
}

#[test]
fn laser_fingers_only_navigate_resize_page_change_and_close_retire_the_display() {
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase};
    use nightink::library::LibraryAction;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    life.select_laser();
    let mut nav = Navigation::default();
    let limits = Limits::new(96,96,1.);
    for (time,phase,y) in [(1,TouchPhase::Down,80.), (2,TouchPhase::Move,20.), (3,TouchPhase::Up,20.)] {
        let point = Point { x: 20., y };
        let event = Touch { id: 21, phase, point, finger: true, time };
        assert!(nav.touch(event,life.viewport(),limits,true,None,life.bound().is_some()).is_none());
        assert!(!life.laser.visible() && life.bound().is_none());
    }
    assert!(nav.target.is_some());
    genuine_lift(&mut life, 10);
    assert!(life.laser.visible());
    life.resize_or_presentation_lost();
    assert!(!life.laser.visible() && life.laser.selected);
    // A Down crossing a resize is unproved; it isn't a lost stroke.
    let title = life.window_title("", "", "");
    packet(&mut life, Kind::Down, 15, 5.);
    assert_eq!(life.window_title("", "", ""), title);
    assert_eq!(life.lost_strokes(), 0);
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    genuine_lift(&mut life,20);
    let revision = life.transport().library_version().unwrap().revision;
    life.transport().try_library_action(revision, tag.generation, LibraryAction::NewPage).unwrap();
    assert!(matches!(owner_list_reply(&mut life).result, bridge::LibraryResult::Action(Ok(_))));
    let scope = life.transport().scope().unwrap();
    assert!(life.change_scope(scope, life.viewport()));
    assert!(!life.laser.visible() && life.laser.selected);
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    packet(&mut life, Kind::Down, 30, 20.);
    assert!(life.pointing());
    quit(life, owner);
}

#[test]
fn picture397_select_tap_move_resize_copy_delete_replay_and_write() {
    use crate::demo_lifecycle::SelectionAction;
    fn display(life: &mut Life<BridgePort>) -> Vec<Stroke> {
        settle(life);
        life.finish_lasso(1.);
        let (tag, ink, _) = frame(life);
        paint(life, tag, false);
        ink
    }
    fn gesture(life: &mut Life<BridgePort>, t: u32, a: (f32, f32), b: (f32, f32)) {
        for (dt, kind, (x, y)) in [(0, Kind::Down, a), (1, Kind::Move, b), (2, Kind::Up, b)] {
            life.pump_before(Before::default());
            let mut p = mouse(kind, t + dt, x.into());
            p.point.as_mut().unwrap().y = y.into();
            life.packet(p);
            life.pump_after(After::default());
            life.finish_lasso(1.);
        }
        display(life);
    }
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    display(&mut life);
    let mut dib = vec![0u8; 40 + 48 * 40 * 4];
    dib[0] = 40; dib[4] = 48; dib[8] = 40; dib[12] = 1; dib[14] = 32;
    dib[40..].fill(87);
    assert!(life.paste(nightink::image_asset::parse_dib(&dib).unwrap()));
    display(&mut life);
    let original = life.transport().images(false)[0].rect;
    let c = original.center();
    let middle = [(c.0 - 8., c.1 - 7.), (c.0 + 8., c.1 - 7.),
        (c.0 + 8., c.1 + 7.), (c.0 - 8., c.1 + 7.)];
    let loop_hit = |life: &mut Life<BridgePort>| {
        let generation = life.shown().unwrap();
        life.transport().lasso(generation, &middle).unwrap().unwrap()
    };
    assert!(loop_hit(&mut life).has_picture);
    // With no selection tool, the same spot is ordinary writing.
    for (tick, kind, dx) in [(10, Kind::Down, 0.), (11, Kind::Move, 5.), (12, Kind::Up, 5.)] {
        use crate::demo_lifecycle::{PenMessage, PenRead};
        let p = Packet { device: Device::Pen { id: 8, native_device: 90 }, frame: tick, counter: tick.into(),
            point: (kind != Kind::Up).then_some(ViewSample { x: f64::from(c.0) + dx, y: c.1.into(), pressure: 0.5 }),
            captured_mouse: false, ..mouse(kind, tick, 0.) };
        life.begin_dispatch(false, false);
        life.pen_retrieved(PenMessage { id: 8, kind, queued_ms: tick }, PenRead::Decoded(p));
        life.pump_after(After::default());
    }
    let ink = display(&mut life);
    assert_eq!(ink.len(), 1);
    assert!(!loop_hit(&mut life).has_picture); // Do not move a background with its annotations.
    crate::demo_ui::Act::SelectRectangle.select_tool(&mut life);
    gesture(&mut life, 20, c, (c.0 + 1., c.1 + 1.));
    let selected = life.selection.as_ref().unwrap();
    assert!(selected.has_picture && selected.ids.len() == 1 && selected.bounds == original);
    gesture(&mut life, 30, c, (c.0 + 5., c.1 + 3.));
    let moved = life.transport().images(false)[0].rect;
    assert_eq!(moved.center(), (c.0 + 5., c.1 + 3.));
    let r = life.selection_box(1.).unwrap().0;
    gesture(&mut life, 40, (r.x1, r.y1), (r.x1 + 6., r.y1 + 5.));
    let sized = life.transport().images(false)[0].rect;
    assert!(sized.w() > moved.w() && sized.h() > moved.h());
    assert_eq!(life.selection.as_ref().unwrap().bounds, sized);
    life.selection_action(SelectionAction::Remember(12));
    display(&mut life);
    assert!(life.paste_internal(12));
    life.paste_selection();
    assert_eq!(display(&mut life), ink);
    let images = life.transport().images(false);
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].picture.pixels(), images[1].picture.pixels());
    let front = images[1].id;
    life.selection = None;
    life.lasso.rectangle = false;
    gesture(&mut life, 50, c, c);
    assert_eq!(life.selection.as_ref().unwrap().ids, [front]);
    life.selection_action(SelectionAction::Delete);
    assert_eq!(display(&mut life), ink);
    assert_eq!(life.transport().images(false).len(), 1);
    for (direction, count) in [(History::Undo, 2), (History::Redo, 1)] {
        assert!(life.history(direction));
        assert_eq!(display(&mut life), ink);
        assert_eq!(life.transport().images(false).len(), count);
    }
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    assert_eq!(display(&mut life), ink);
    assert_eq!(life.transport().images(false)[0].rect, sized);
    life.select_lasso();
    gesture(&mut life, 60, c, c);
    assert_eq!(life.selection.as_ref().unwrap().bounds, sized);
    quit(life, owner);
}

#[test]
#[cfg(target_os = "linux")]
fn whole_pixel_ink397_matches_build396_raster_and_pdf() {
    use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
    use nightink::model::{decode_ink, encode_ink, Item, PageStyle};
    // Legacy pen packets at 200% DPI. No fitted curve or neighbour averaging.
    let xy = [(12, 21), (13, 20), (14, 20), (15, 20), (17, 19), (18, 19),
        (20, 18), (21, 17), (22, 16), (22, 15), (22, 14), (21, 14), (20, 15)];
    let stroke = Stroke { color: [238, 236, 234], width_pt: 0.875, highlighter: false,
        samples: xy.into_iter().map(|(x, y)| crate::ink::Sample {
            x: x as f32 * 0.375, y: y as f32 * 0.375, p: 0.5,
        }).collect() };
    let stored = encode_ink(&stroke);
    let saved = decode_ink(&stored).unwrap();
    assert_eq!(saved, stroke);
    let mut r = Renderer::default();
    r.render(384, 288, Viewport::with_offset(48., 2.5, 3.5).unwrap(), &[&saved], None).unwrap();
    let style = PageStyle::decode("");
    let items = [Item::ink(1, 1, saved)];
    let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items: &items }]).unwrap();
    let pdf = nightink::export_pdf::encode_pdf(&plan(&doc, ExportMode::A4).unwrap()).unwrap();
    let fingerprint = |data: &[u8]| data.iter().fold(0xcbf29ce484222325u64,
        |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100000001b3));
    // Full bytes, captured in a test-only overlay on the unmodified Build 39.6 tree.
    let actual = [fingerprint(&stored), fingerprint(r.front().unwrap().bytes()), fingerprint(&pdf)];
    assert_eq!(actual, [6651252429684236319, 17029194637652191717, 6326078943689893005]);
}
