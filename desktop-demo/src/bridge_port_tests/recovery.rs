//! The real launcher advisory with a channel in place of the Windows dialog.
use super::*;
use crate::launch_args::StartupMode;
use std::sync::mpsc;
#[path = "../launcher/notice.rs"]
mod notice;
use notice::RecoveryNotice;

// Keep only the first page of a real growth checkpoint plus the original WAL.
fn cut(path: &Path) -> (Vec<u8>, Vec<u8>) {
    let mut main = std::fs::read(path).unwrap();
    let log = path.with_file_name(format!("{}-wal", path.file_name().unwrap().to_str().unwrap()));
    let db = Db::open_existing(path).unwrap();
    db.exec("INSERT INTO asset VALUES(123,'image/png',zeroblob(74000))").unwrap();
    let wal = std::fs::read(&log).unwrap();
    let size = u32::from_be_bytes(wal[8..12].try_into().unwrap()) as usize;
    db.exec("PRAGMA wal_checkpoint(FULL)").unwrap();
    drop(db);
    let full = std::fs::read(path).unwrap();
    assert!(full.len() > main.len());
    main[..size].copy_from_slice(&full[..size]);
    std::fs::write(path, &main).unwrap();
    std::fs::write(log, &wal).unwrap();
    (main, wal)
}

fn explicit(update: &Update) -> Option<String> {
    let mut printed = None;
    let notice = RecoveryNotice::start(StartupMode::Explicit, update, |_| panic!("no dialog"), |text| {
        assert!(printed.replace(text.to_owned()).is_none());
    });
    assert!(matches!(notice, RecoveryNotice::None));
    printed
}

#[test]
fn checkpoint_advisory_survives_status_and_first_stroke_until_dismissed() {
    let temp = Temp::new();
    let path = fixture_home(&temp);
    let (fresh, owner, info) = open(&path);
    assert!(explicit(&Update::Open(Ok(info))).is_none());
    quit(fresh, owner);
    let (main, wal) = cut(&path);
    let (mut bridge, owner) = bridge::launch_pinned(path.clone(), 0, nightink::backup::HEADLESS).unwrap();
    let update = await_update(&mut bridge);
    let Update::Open(Ok(o)) = &update else { panic!("expected a page") };
    let copy = o.checkpoint_copy.as_ref().unwrap();
    let name = copy.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with("recovered-") && name.ends_with(".db"));
    assert_eq!(copy.parent().unwrap(), temp.0.join(BACKUPS));
    assert!(std::fs::read(copy).unwrap() == main && std::fs::read(copy.with_file_name(format!("{name}-wal"))).unwrap() == wal);
    let expected = format!("NightInk recovered your notes after an interrupted save. Please check the last thing you wrote.\n\n\
        The original files are kept in the backups folder:\n{name}\n{name}-wal");
    let (shown, messages) = mpsc::channel();
    let (dismiss, wait) = mpsc::channel();
    let notice = RecoveryNotice::start(StartupMode::Direct, &update, move |text| {
        shown.send(text.to_owned()).unwrap();
        wait.recv_timeout(Duration::from_secs(30)).unwrap();
        shown.send(text.to_owned()).unwrap();
    }, |_| panic!("no console"));
    assert_eq!(messages.recv_timeout(Duration::from_secs(5)).unwrap(), expected);
    for now in [1, 2] {
        bridge.try_status(now).unwrap();
        let status = await_update(&mut bridge);
        assert!(matches!(status, Update::Status(_)) && explicit(&status).is_none());
    }
    let mut port = BridgePort::opened(bridge).unwrap();
    port.set_test_time(3);
    let mut life = Life::new(port.scope().unwrap(), Viewport::new(1.0, 0.0).unwrap(), port);
    let (tag, _, _) = frame(&mut life);
    paint(&mut life, tag, false);
    genuine_lift(&mut life, 10);
    settle(&mut life);
    let (_, saved, _) = frame(&mut life);
    assert_eq!(saved.len(), 1);
    quit(life, owner);
    dismiss.send(()).unwrap();
    notice.finish_after_save(|_| panic!("duplicate notice"));
    assert_eq!(messages.recv().unwrap(), expected);
    let (mut reopened, owner, info) = open(&path);
    assert!(explicit(&Update::Open(Ok(info))).is_none());
    assert_eq!(frame(&mut reopened).1, saved);
    quit(reopened, owner);
}

#[test]
fn checkpoint_advisory_includes_drafts_even_without_an_active_page() {
    let temp = Temp::new();
    let path = temp.path();
    let db = Db::open(&path).unwrap();
    db.exec(include_str!("../../../tests/version1.sql")).unwrap();
    db.exec("UPDATE node SET deleted=333 WHERE kind=3; INSERT INTO draft VALUES(6,3,6,x'00')").unwrap();
    drop(db);
    cut(&path);
    let (mut bridge, owner) = bridge::launch(path, 0).unwrap();
    let update = await_update(&mut bridge);
    let Update::RecoveryOpen(o) = &update else { panic!("expected no active page: {update:?}") };
    assert!(o.recovered_stroke && o.kept_draft);
    let name = o.checkpoint_copy.as_ref().unwrap().file_name().unwrap().to_str().unwrap();
    let text = explicit(&update).unwrap();
    assert!(text.contains("check the last thing you wrote") && text.contains(&format!("{name}\n{name}-wal")));
    assert!(text.contains("Storage recovered or kept older draft material"));
    for (recovered_stroke, kept_draft) in [(true, false), (false, true)] {
        let single = bridge::RecoveryOpened { recovered_stroke, kept_draft, ..o.clone() };
        assert_eq!(explicit(&Update::RecoveryOpen(single)).unwrap(), text);
    }
    bridge.try_close(1).unwrap();
    assert!(matches!(await_update(&mut bridge), Update::Quit(Quit::Clean)));
    assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { .. }));
}

#[test]
fn upgrade_and_refusal_do_not_announce_a_checkpoint_recovery() {
    let temp = Temp::new();
    let path = temp.path();
    let db = Db::open(&path).unwrap();
    db.exec(include_str!("../../../tests/version1.sql")).unwrap();
    db.exec("DELETE FROM draft").unwrap();
    drop(db);
    let (life, owner, info) = open(&path);
    assert!(explicit(&Update::Open(Ok(info))).is_none());
    quit(life, owner);
    let (_, mut wal) = cut(&path);
    wal.pop();
    std::fs::write(path.with_file_name("demo.db-wal"), wal).unwrap();
    let (mut bridge, owner) = bridge::launch(path, 2).unwrap();
    let update = await_update(&mut bridge);
    assert!(matches!(update, Update::Open(Err(_))) && explicit(&update).is_none());
    assert!(matches!(owner.join().unwrap(), OwnerExit::OpenFailed(_)));
}
