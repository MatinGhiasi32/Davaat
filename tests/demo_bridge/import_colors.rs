use super::*;

const BLUE: [u8; 3] = [91, 141, 239];

fn done(db: &Db) -> bool {
    db.int("SELECT 1 FROM setting WHERE key='nightink.import_colors.v1' AND value='1'", &[]).unwrap() == Some(1)
}

#[test]
fn first_snapshot_has_varied_colors_in_display_order_without_touching_other_data() {
    use nightink::library::LibraryQuery;
    let t = Temp::new();
    let path = t.file();
    let page = empty_fixture(&path);
    let db = Db::open_existing(&path).unwrap();
    fixture_item(&db, page, 90, 1, (20., 25.), 2);
    // No receipts or prefix. Include more than one list window, mixed colors,
    // reversed insertion order, a recycled row and an opaque future style.
    db.exec("UPDATE node SET color='5B8DEF';
        INSERT INTO node VALUES
            (101,NULL,1,'Blue',3,0,'5B8DEF',1,2,NULL,'future=keep'),
            (102,NULL,1,'Fixed',2,0,'2EA06B',1,2,NULL,''),
            (103,NULL,1,'کتاب',1,0,'5B8DEF',1,2,NULL,''),
            (104,101,2,'Other',1,0,'5B8DEF',1,2,NULL,''),
            (105,101,2,'Almost blue',2,0,'5B8DEE',1,2,NULL,''),
            (106,NULL,88,'Unknown',4,0,'5B8DEF',1,2,NULL,'');
        WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<75)
        INSERT INTO node SELECT 200+i,101,2,'Section '||i,80-i,0,
            CASE i WHEN 19 THEN 'D89B2B' ELSE '5B8DEF' END,1,2,CASE WHEN i=11 THEN 3 END,'' FROM seq;
        CREATE TABLE original AS SELECT * FROM node;
        CREATE TABLE ink AS SELECT * FROM item;").unwrap();
    assert!(!done(&db));
    drop(db);

    let (mut bridge, owner, opened) = start(&path);
    assert_eq!(opened.scope.page, page);
    let current = bridge.library_version().unwrap().section_color.unwrap();
    assert_ne!(current, BLUE);
    let books = library_rows(&mut bridge, LibraryQuery::Children { parent: None, offset: 0, limit: 64 }, 1);
    assert!(books.rows.iter().all(|n| n.color != BLUE));
    clean_close(bridge, owner, 2);

    let db = Db::open_existing(&path).unwrap();
    assert!(done(&db));
    assert_eq!(db.int("PRAGMA user_version", &[]).unwrap(), Some(3));
    assert_eq!(db.int("SELECT count(*) FROM (SELECT * FROM ink EXCEPT SELECT * FROM item)", &[]).unwrap(), Some(0));
    assert_eq!(db.int("SELECT count(*) FROM item", &[]).unwrap(), Some(1));
    assert_eq!(db.int("SELECT count(*) FROM node", &[]).unwrap(), Some(84));
    assert_eq!(db.int("SELECT count(*) FROM (SELECT id,parent,kind,name,pos,level,created,modified,deleted,style FROM original
        EXCEPT SELECT id,parent,kind,name,pos,level,created,modified,deleted,style FROM node)", &[]).unwrap(), Some(0));
    assert_eq!(db.int("SELECT count(*) FROM node n JOIN original o USING(id) WHERE CASE
        WHEN o.kind IN (1,2) AND o.color='5B8DEF' THEN n.color NOT IN ('2EA06B','D89B2B','C25BC9','E05A5A','2FA7B5','8B7FE8','9A8C7C')
        ELSE n.color != o.color END", &[]).unwrap(), Some(0));
    let mut rows = db.prepare("SELECT kind,parent,color FROM node WHERE kind IN (1,2) AND deleted IS NULL ORDER BY kind,parent,pos,id").unwrap();
    let mut previous = None;
    while rows.next().unwrap() {
        let row = (rows.int(0), rows.opt_int(1), rows.text(2));
        assert_ne!(previous.as_ref(), Some(&row));
        previous = Some(row);
    }
}

#[test]
fn marker_failure_rolls_back_both_colors_and_retries_only_on_reopen() {
    let t = Temp::new();
    let path = t.file();
    empty_fixture(&path);
    Db::open_existing(&path).unwrap().exec("UPDATE node SET color='5B8DEF';
        CREATE TRIGGER reject_marker BEFORE INSERT ON setting WHEN NEW.key='nightink.import_colors.v1'
        BEGIN SELECT RAISE(ABORT,'no marker'); END;").unwrap();
    for blocked in [true, false] {
        let (bridge, owner, _) = start(&path);
        assert_eq!(bridge.library_version().unwrap().section_color == Some(BLUE), blocked);
        clean_close(bridge, owner, 1);
        let db = Db::open_existing(&path).unwrap();
        assert_eq!(done(&db), !blocked);
        assert_eq!(db.int("SELECT count(*) FROM node WHERE color='5B8DEF'", &[]).unwrap(), Some(if blocked { 3 } else { 1 }));
        if blocked { db.exec("DROP TRIGGER reject_marker").unwrap(); }
    }
}

#[test]
fn later_choice_of_exact_import_blue_survives_even_if_initially_no_rows_needed_changes() {
    for initial in ["5B8DEF", "123456"] {
        let t = Temp::new();
        let path = t.file();
        empty_fixture(&path);
        Db::open_existing(&path).unwrap().run("UPDATE node SET color=?", &[initial.into()]).unwrap();
        let (bridge, owner, _) = start(&path);
        clean_close(bridge, owner, 1);
        let db = Db::open_existing(&path).unwrap();
        assert!(done(&db));
        db.exec("UPDATE node SET color='5B8DEF' WHERE kind IN (1,2)").unwrap();
        drop(db);
        let (bridge, owner, _) = start(&path);
        assert_eq!(bridge.library_version().unwrap().section_color, Some(BLUE));
        clean_close(bridge, owner, 2);
        assert_eq!(Db::open_existing(&path).unwrap().int(
            "SELECT count(*) FROM node WHERE color='5B8DEF' AND kind IN (1,2)", &[]).unwrap(), Some(2));
    }
}

#[test]
fn manual_blue_survives_refused_or_pageless_import_while_other_blues_change() {
    use nightink::library::{LibraryAction, LibraryQuery};
    for pageless in [false, true] {
        let t = Temp::new();
        let path = t.file();
        let page = if pageless { legacy_trash(&path, false).2 } else { empty_fixture(&path) };
        let db = Db::open_existing(&path).unwrap();
        db.exec("UPDATE node SET color='2EA06B' WHERE kind=2;
            UPDATE node SET color='5B8DEF' WHERE kind=1;
            INSERT INTO node SELECT 101,id,2,'Imported',20,0,'5B8DEF',1,2,NULL,'' FROM node WHERE kind=1;").unwrap();
        if !pageless {
            db.exec("CREATE TRIGGER reject_marker BEFORE INSERT ON setting WHEN NEW.key='nightink.import_colors.v1'
                BEGIN SELECT RAISE(ABORT,'no marker'); END;").unwrap();
        }
        drop(db);
        let (mut bridge, owner) = if pageless {
            let (mut bridge, owner, _) = open_recovery(&path);
            let (_, proof) = recovery_query(&mut bridge, LibraryQuery::Trash { offset: 0, limit: 1 });
            assert!(matches!(recovery_restore(&mut bridge, proof, page), LibraryResult::Action(Ok(r)) if r.page == Some(page)));
            (bridge, owner)
        } else {
            let (bridge, owner, _) = start(&path);
            (bridge, owner)
        };
        let id = bridge.library_version().unwrap().position.as_ref().unwrap().section.0;
        let tag = frame(&mut bridge, 0., 3);
        assert!(library_act(&mut bridge, tag, LibraryAction::SectionColor { id, color: BLUE }, 4).changed);
        clean_close(bridge, owner, 5);
        let db = Db::open_existing(&path).unwrap();
        assert!(!done(&db));
        assert_eq!(db.int("SELECT count(*) FROM node WHERE kind IN (1,2) AND color='5B8DEF'", &[]).unwrap(), Some(3));
        db.exec("DROP TRIGGER IF EXISTS reject_marker").unwrap();
        drop(db);
        let (bridge, owner, _) = start(&path);
        assert_eq!(bridge.library_version().unwrap().section_color, Some(BLUE));
        clean_close(bridge, owner, 6);
        let db = Db::open_existing(&path).unwrap();
        assert!(done(&db));
        assert_eq!(db.int("SELECT count(*) FROM node WHERE kind IN (1,2) AND color='5B8DEF' AND id<>?", &[id.into()]).unwrap(), Some(0));
        assert_eq!(db.int("SELECT id FROM node WHERE kind=2 AND color='5B8DEF'", &[]).unwrap(), Some(id));
    }
}

#[test]
fn refusal_of_blue_keep_setting_rolls_back_manual_color() {
    use nightink::library::LibraryAction;
    let t = Temp::new();
    let path = t.file();
    empty_fixture(&path);
    let db = Db::open_existing(&path).unwrap();
    db.exec("UPDATE node SET color='2EA06B' WHERE kind=2;
        CREATE TRIGGER reject_keep BEFORE INSERT ON setting WHEN NEW.key LIKE 'nightink.import_colors.v1.keep.%'
        BEGIN SELECT RAISE(ABORT,'no keep'); END;").unwrap();
    let id = db.int("SELECT id FROM node WHERE kind=2", &[]).unwrap().unwrap();
    let mut editor = Editor::open(&path, 0).unwrap();
    assert!(editor.apply_library_action(LibraryAction::SectionColor { id, color: BLUE }, 1).is_err());
    assert!(matches!(editor.close(2), CloseOutcome::Closed(r) if r.clean()));
    assert_eq!(db.int("SELECT id FROM node WHERE kind=2 AND color='2EA06B'", &[]).unwrap(), Some(id));
    assert_eq!(db.int("SELECT count(*) FROM setting WHERE key LIKE 'nightink.import_colors.v1%'", &[]).unwrap(), Some(0));
}
