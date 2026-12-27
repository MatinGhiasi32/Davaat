//! Guarded editor integration fixtures: run only with the storage suite.
use super::*;

#[test]
fn session_fold_never_reads_or_replaces_a_legacy_setting_or_enters_undo() {
    for malformed in [
        "CAST('{parent}' AS BLOB)",
        "CAST('{parent} ' || x'ff' AS TEXT)",
        "'{parent} {parent} bad'",
        "'{parent} ' || printf('%016385d',0)",
    ] {
        let t = Temp::new();
        let path = t.path();
        let mut e = Editor::open(&path, 0).unwrap();
        let (_, home, a) = starter(&e);
        let b = create(&mut e, K::Page, Some(home), "hidden", P::End);
        let c = create(&mut e, K::Page, Some(home), "recycled", P::End);
        e.apply_library_action(A::Indent { id: b }, 6).unwrap();
        e.apply_library_action(A::Indent { id: c }, 6).unwrap();
        assert_eq!(levels(&e, home), [(a, 0), (b, 1), (c, 1)]);
        e.apply_library_action(A::SoftDelete { id: c }, 7).unwrap();
        assert!(close(e, 8).clean());
        let value = malformed.replace("{parent}", &a.to_string());
        exec(
            &path,
            &format!("INSERT INTO setting VALUES('nightink.page_folds.v1',{value})"),
        );
        seed_ink(&path, b, 90001);
        seed_ink(&path, c, 90002);
        let preference = || {
            text(
                &path,
                "SELECT typeof(value)||':'||hex(value) FROM setting WHERE key='nightink.page_folds.v1'",
            )
        };
        let payloads = || {
            text(&path, "SELECT group_concat(id||':'||page||':'||typeof(data)||':'||hex(data))
                FROM (SELECT id,page,data FROM item WHERE id IN (90001,90002) ORDER BY id)")
        };
        let metadata = || {
            // Restore intentionally changes c.deleted and c.modified only.
            text(&path, &format!("SELECT group_concat(id||':'||parent||':'||kind||':'||typeof(name)||':'||hex(name)
                ||':'||quote(pos)||':'||level||':'||hex(color)||':'||created||':'||typeof(style)||':'||hex(style)
                ||CASE WHEN id={b} THEN ':'||modified||':'||quote(deleted) ELSE '' END)
                FROM (SELECT * FROM node WHERE id IN ({b},{c}) ORDER BY id)"))
        };
        let recycled = || text(&path, &format!("SELECT modified||':'||quote(deleted) FROM node WHERE id={c}"));
        let recycled_before = recycled();
        let before = (preference(), payloads(), metadata());
        let mut e = Editor::open(&path, 9).unwrap();
        let shown = |e: &Editor| {
            e.library_snapshot(Q::PageList {
                section: home,
                offset: 0,
                limit: 64,
                focus: None,
            })
            .unwrap()
            .rows
            .len()
        };
        assert_eq!(shown(&e), 2);
        let ink = stroke(&mut e, 45., 10);
        let fold = A::SetPageFold { id: a, folded: true };
        assert!(e.apply_library_action(fold.clone(), 11).unwrap().affected.is_empty());
        assert_eq!(shown(&e), 1);
        assert!(e.undo(12).unwrap());
        assert!(!e.ink().iter().any(|i| i.id == ink));
        assert_eq!(shown(&e), 1);
        e.flush(13);
        exec(
            &path,
            "CREATE TRIGGER reject_child BEFORE INSERT ON node BEGIN SELECT RAISE(FAIL,'refuse child'); END",
        );
        assert!(matches!(
            e.apply_library_action(A::NewSubpage { parent: a }, 14),
            Err(E::Rejected(_))
        ));
        assert_eq!(shown(&e), 1);
        exec(&path, "DROP TRIGGER reject_child");
        assert_eq!(recycled(), recycled_before);
        assert_eq!((preference(), payloads(), metadata()), before);
        let restored = e.apply_library_action(A::RestoreGroup { id: c }, 15).unwrap();
        assert_eq!(restored.affected, [c]);
        assert_eq!(levels(&e, home), [(a, 0), (b, 1), (c, 1)]);
        assert_eq!(shown(&e), 3); // restoring a child reveals its folded parent
        assert_eq!((preference(), payloads(), metadata()), before);
        e.apply_library_action(fold.clone(), 16).unwrap();
        assert_eq!(shown(&e), 1);
        let created = e
            .apply_library_action(A::NewSubpage { parent: a }, 17)
            .unwrap()
            .created
            .unwrap();
        assert_eq!(e.page_id(), Some(created));
        assert_eq!(shown(&e), 4);
        e.apply_library_action(fold, 18).unwrap();
        assert_eq!(shown(&e), 2); // folded root plus the open child only
        assert!(close(e, 19).clean());
        let e = Editor::open(&path, 20).unwrap();
        assert_eq!(e.page_id(), Some(created));
        assert_eq!(shown(&e), 4); // new session, expanded
        assert_eq!(levels(&e, home), [(a, 0), (b, 1), (c, 1), (created, 1)]);
        assert!(close(e, 21).clean());
        assert_eq!((preference(), payloads(), metadata()), before);
    }
}

#[test]
fn folded_sixty_fourth_child_boundary_stays_deletable_and_restorable() {
    let t = Temp::new();
    let path = t.path();
    let e = Editor::open(&path, 0).unwrap();
    let (_, home, a) = starter(&e);
    assert!(close(e, 1).clean());
    exec(
        &path,
        &format!(
            "UPDATE node SET pos=0 WHERE id={a};
        WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<64)
        INSERT INTO node SELECT 50000+i,{home},3,'child',i,i<63,'AABBCC',1,1,NULL,'' FROM seq"
        ),
    );
    let mut e = Editor::open(&path, 2).unwrap();
    e.apply_library_action(A::SetPageFold { id: a, folded: true }, 3)
        .unwrap();
    e.apply_library_action(A::Indent { id: 50063 }, 4).unwrap(); // 63 -> 64
    assert_eq!(e.apply_library_action(A::Indent { id: 50064 }, 5), Err(E::GroupFull));
    assert_eq!(val(&path, "SELECT level FROM node WHERE id=50064"), 0);
    e.apply_library_action(A::SetPageFold { id: a, folded: true }, 6)
        .unwrap();
    assert_eq!(
        e.apply_library_action(A::SoftDelete { id: a }, 7)
            .unwrap()
            .affected
            .len(),
        64
    );
    assert_eq!(
        e.apply_library_action(A::RestoreGroup { id: a }, 8)
            .unwrap()
            .affected
            .len(),
        64
    );
    assert!(close(e, 9).clean());
    assert_eq!(
        val(
            &path,
            &format!("SELECT count(*) FROM node WHERE parent={home} AND deleted IS NULL")
        ),
        65
    );
    assert_eq!(
        val(&path, "SELECT count(*) FROM setting WHERE key='nightink.page_folds.v1'"),
        0
    );
}
