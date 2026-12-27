use super::*;
#[path = "../launcher/daily.rs"]
mod worker;

#[test]
fn actual_owner_and_launcher_make_one_checked_copy_even_on_short_sessions() {
    let temp = Temp::new();
    let path = fixture_home(&temp);
    for first in [true, false] {
        let (life, owner, opened) = fixture_gate(&path, first, open).unwrap();
        assert_eq!(opened.created, first);
        let daily = worker::Daily::start(&path, ());
        quit(life, owner);
        assert!(daily.finish_after_save(|| panic!("unexpected wait")));
        let files = std::fs::read_dir(temp.0.join(BACKUPS)).unwrap().map(Result::unwrap);
        let mut copies = Vec::new();
        for entry in files {
            assert!(policy::backup_name(entry.file_name().to_str().unwrap()));
            if entry.path().extension().is_some_and(|ext| ext == "db") { copies.push(entry.path()); }
        }
        assert_eq!(copies.len(), 1);
        // Restore only to a disposable new directory, never edit a published backup in place.
        let restored = Temp::new();
        std::fs::copy(&copies[0], restored.path()).unwrap();
        let (life, owner, copy) = open(&restored.path());
        assert_eq!(copy.scope.page, opened.scope.page);
        quit(life, owner);
    }
}

#[test]
fn real_pinned_owner_refuses_to_upgrade_without_safe_backup_room() {
    let temp = Temp::new();
    let path = fixture_home(&temp);
    Db::open(&path).unwrap().exec(include_str!("../../../tests/version1.sql")).unwrap();
    let dir = temp.0.join(BACKUPS);
    for i in 0..127 {
        std::fs::File::create_new(dir.join(format!("recovered-{i:014}.db"))).unwrap();
    }
    let (mut bridge, owner) = bridge::launch_pinned(path.clone(), 0, worker::DESKTOP).unwrap();
    assert!(matches!(await_update(&mut bridge), Update::Open(Err(bridge::OpenIssue::File(ref e)))
        if e.message.contains("directory slots")));
    drop(bridge);
    assert!(matches!(owner.join().unwrap(), OwnerExit::OpenFailed(_)));
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 127);
    assert_eq!(Db::open_unchanged(&path).unwrap().int("PRAGMA user_version", &[]).unwrap(), Some(1));
}
