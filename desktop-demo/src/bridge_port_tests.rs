//! Named, synthetic Linux cases that exercise the production transport against real SQLite.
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
        Life::new(port.scope(), Viewport::new(1.0, 0.0).unwrap(), port),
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
        scope: life.scope(),
        generation: life.desired().unwrap(),
        viewport: life.viewport(),
        width: 96,
        height: 96,
    }
}
fn frame(life: &mut Life<BridgePort>) -> (PaintTag, Vec<Stroke>, Vec<u8>) {
    let q = query(life);
    let (strokes, bytes) = await_result(|| {
        life.drive();
        match life.transport().try_snapshot(q, |actual, strokes| {
            assert_eq!(actual, q);
            let mut r = Renderer::default();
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
    life.transport().set_test_time(2_000);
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
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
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
    let (port, pending, accepted) = owner.hand_to_owner();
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
    let (port, pending, keys) = life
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
            if is_mismatch { (status == Some("Canonical save unverified; no replay")).then_some(()) }
            else { (status == Some("Save blocked; original owner keeps retrying")).then_some(()) }
        });
        assert_eq!(life.save_failed(), is_mismatch);
        assert_eq!(life.accepted().count(), 1);
        life.pump_before(Before { close: true, ..Before::default() });
        life.pump_after(After::default());
        assert_eq!(life.close(), Close::RetainingEdits);
        let (port, pending, keys) = life.into_owner(ExitReason::RequestedHandoff).hand_to_owner();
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
        let (port, pending, accepted) = received.hand_to_owner();
        let mut bridge = port.into_bridge();
        handoff(&mut bridge);
        let owner = owner.join().unwrap();
        let front = FrontCustody::from_window(pending, accepted, cancel);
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
    let (port, pending, _accepted) = life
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
