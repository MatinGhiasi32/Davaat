use super::*;
use crate::demo_view::Selection;
use crate::image_asset::{parse_dib, Picture};
use crate::library::{LibraryAction as A, LibraryKind, Placement};
use crate::model::Xform;
use crate::page_edit::PageEdit;

fn picture(value: u8) -> Arc<Picture> {
    let mut dib = vec![0u8; 40];
    dib[0] = 40;
    dib[4] = 120;
    dib[8] = 120;
    dib[12] = 1;
    dib[14] = 32;
    dib.resize(40 + 120 * 120 * 4, value);
    parse_dib(&dib).unwrap().into()
}
fn paste(e: &mut Editor, value: u8) {
    assert!(e.paste(picture(value), Rect::new((0., 0.), (100., 100.)), 1., 1).unwrap());
}
fn rows(e: &mut Editor) -> Vec<Item> {
    assert_eq!(e.flush(40).waiting_ops, 0);
    let disk = e.store.read_page(e.page_id().unwrap()).unwrap();
    let page = e.loaded_current_page().unwrap();
    assert_eq!(disk.len(), page.items.len());
    for i in &disk {
        assert_eq!(&*page.items[&i.id], i);
        if let Body::Image { asset, .. } = i.body {
            assert_eq!(e.store.read_asset(asset).unwrap(), page.pictures[&asset].encode());
        }
    }
    disk
}
fn write(e: &mut Editor) -> Id {
    let token = e.reserve_contact(1, 2).unwrap();
    let samples = (0..=14).map(|i| Sample { x: 15. + 5. * i as f32, y: 30., p: 0.5 }).collect();
    e.accept_stroke(token, Stroke { color: [120, 220, 10], highlighter: false, width_pt: 2., samples }, 3).unwrap();
    e.flush(4);
    token.id()
}

#[test]
fn writing_on_a_picture_moves_and_splits_then_undo_and_redo_replay_exactly() {
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    let mut states = vec![rows(&mut e)];
    paste(&mut e, 77);
    states.push(rows(&mut e));
    let id = write(&mut e);
    states.push(rows(&mut e));
    let path = [(0., 15.), (100., 15.), (100., 70.), (0., 70.)];
    let selection = Selection::lasso(e.loaded_current_page().unwrap(), &path).unwrap();
    assert_eq!(selection.ids, [id]);
    let by = Xform::shift(0., 20.);
    e.page_edit(PageEdit::Transform { ids: selection.ids, by }, 6, |_| true).unwrap();
    states.push(rows(&mut e));
    assert_eq!(states[3][1].stroke().unwrap().samples[0].y, 50.);
    e.page_edit(PageEdit::Erase { path: vec![(50., 30.), (50., 70.)], radius_pt: 5., whole: false }, 7, |_| true)
        .unwrap();
    states.push(rows(&mut e));
    assert_eq!(states[4].len(), 3);
    for s in &states[1..] {
        assert_eq!(s[0], states[1][0]);
    }
    for state in states[..4].iter().rev() {
        assert!(e.undo(50).unwrap());
        assert_eq!(rows(&mut e), *state);
    }
    assert!(!e.can_undo());
    for state in &states[1..] {
        assert!(e.redo(60).unwrap());
        assert_eq!(rows(&mut e), *state);
    }
    assert!(!e.can_redo());
    assert!(closed(e).clean());
    let mut reopened = Editor::open(&t.file(), 100).unwrap();
    assert_eq!(rows(&mut reopened), states[4]);
    assert!(closed(reopened).clean());
}

#[test]
fn pictures_on_parent_and_subpage_survive_group_delete_restore_and_reopen() {
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    let main = e.page_id().unwrap();
    let section = e.node_by_id(main).unwrap().parent;
    e.flush(1);
    let mut create = |name: &str| {
        e.apply_library_action(
            A::Create { kind: LibraryKind::Page, parent: section, name: name.into(), placement: Placement::End },
            2,
        )
        .unwrap()
        .created
        .unwrap()
    };
    let child = create("Child");
    let other = create("Other");
    e.apply_library_action(A::Indent { id: child }, 3).unwrap();
    e.select_page(main, 4).unwrap();
    e.set_lines(Lines::Grid, 5).unwrap();
    paste(&mut e, 10); // no explicit flush after a paper change
    let parent_rows = rows(&mut e);
    e.select_page(child, 6).unwrap();
    paste(&mut e, 70);
    let child_rows = rows(&mut e);
    e.select_page(other, 7).unwrap();
    let deleted = e.apply_library_action(A::SoftDelete { id: main }, 8).unwrap();
    assert_eq!(deleted.affected, [main, child]);
    assert!(closed(e).clean());
    let mut e = Editor::open(&t.file(), 10).unwrap();
    for (id, expected) in [(main, parent_rows), (child, child_rows)] {
        e.apply_library_action(A::Restore { id }, 11).unwrap();
        e.select_page(id, 12).unwrap();
        assert_eq!(rows(&mut e), expected);
        if id == main {
            assert_eq!(e.paper().unwrap().look().lines, Lines::Grid);
        }
    }
    assert_eq!(e.node_by_id(child).unwrap().level, 1);
    assert!(closed(e).clean());
}

#[test]
fn decoded_items_order_pictures_and_ink_by_z_then_id() {
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    paste(&mut e, 32);
    write(&mut e);
    paste(&mut e, 14);
    let mut expected = rows(&mut e);
    assert!(closed(e).clean());
    let db = Db::open_existing(&t.file()).unwrap();
    db.exec("UPDATE item SET z=CASE WHEN kind=2 THEN 4 ELSE 1 END").unwrap();
    drop(db);
    for i in &mut expected {
        i.z = if i.stroke().is_some() { 1 } else { 4 };
    }
    expected.sort_by_key(|i| (i.z, i.id));
    let mut e = Editor::open(&t.file(), 0).unwrap();
    assert_eq!(rows(&mut e), expected);
    assert!(closed(e).clean());
}

#[test]
fn picture_lasso_moves_resizes_copies_and_deletes_alone_or_with_ink() {
    for with_ink in [false, true] {
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        paste(&mut e, 63);
        if with_ink {
            write(&mut e);
        }
        let mut states = vec![rows(&mut e)];
        let rect = states[0][0].bounds;
        let selected =
            Selection::lasso(e.loaded_current_page().unwrap(), &[(0., 0.), (100., 0.), (100., 100.), (0., 100.)])
                .unwrap();
        let ids = selected.ids;
        assert_eq!(ids.len(), states[0].len());
        let db = Db::open_existing(&t.file()).unwrap();
        let by = Xform::shift(4., 8.);
        let moved = PageEdit::Transform { ids: ids.clone(), by };
        if with_ink {
            // Fail the ink write after the picture has moved in the transaction.
            db.exec(
                "CREATE TRIGGER refuse BEFORE INSERT ON item WHEN NEW.kind=1 BEGIN SELECT RAISE(ABORT,'full'); END",
            )
            .unwrap();
            assert_eq!(e.page_edit(moved.clone(), 6, |_| true), Err(EditError::PictureNotSaved));
            assert_eq!(rows(&mut e), states[0]);
            db.exec("DROP TRIGGER refuse").unwrap();
        }
        assert!(e.page_edit(moved, 7, |_| true).unwrap().0);
        states.push(rows(&mut e));
        assert_eq!(states[1][0].bounds, by.rect(rect));
        let by = Xform { sx: 0.5, sy: 0.5, dx: 1., dy: 2. };
        assert!(e.page_edit(PageEdit::Transform { ids: ids.clone(), by }, 8, |_| true).unwrap().0);
        states.push(rows(&mut e));
        assert_eq!(states[2][0].bounds, by.rect(states[1][0].bounds));
        e.page_edit(PageEdit::Remember { ids: ids.clone() }, 9, |_| unreachable!()).unwrap();
        let (_, copies) = e.page_edit(PageEdit::Paste { dx: 12., dy: 13. }, 9, |_| true).unwrap();
        states.push(rows(&mut e));
        assert_eq!(copies.len(), ids.len());
        assert_eq!(states[3][ids.len()].bounds, Xform::shift(12., 13.).rect(states[2][0].bounds));
        assert_eq!(db.int("SELECT count(*) FROM asset", &[]).unwrap(), Some(1));
        let color = [9, 8, 7];
        assert_eq!(e.page_edit(PageEdit::Recolor { ids: ids.clone(), color }, 10, |_| true).unwrap().0, with_ink);
        if with_ink {
            states.push(rows(&mut e));
            assert_eq!(states[4][0], states[3][0]);
            assert_eq!(states[4][1].stroke().unwrap().color, color);
        }
        assert!(e.page_edit(PageEdit::Delete { ids }, 11, |_| true).unwrap().0);
        states.push(rows(&mut e));
        let last = states.last().unwrap();
        assert_eq!(last.iter().map(|i| i.id).collect::<Vec<_>>(), copies);
        for state in states[..states.len() - 1].iter().rev() {
            assert!(e.undo(20).unwrap());
            assert_eq!(rows(&mut e), *state);
        }
        for state in &states[1..] {
            assert!(e.redo(30).unwrap());
            assert_eq!(rows(&mut e), *state);
        }
        drop(db);
        assert!(closed(e).clean());
        let mut reopened = Editor::open(&t.file(), 50).unwrap();
        assert_eq!(rows(&mut reopened), *last);
        assert!(closed(reopened).clean());
    }
}

fn two_pages_with_picture_and_ink() -> (Dir, Editor, Id, Id, Vec<Item>) {
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    let a = e.page_id().unwrap();
    let parent = e.node_by_id(a).unwrap().parent;
    let b = e.apply_library_action(A::Create {
        kind: LibraryKind::Page, parent, name: "Destination".into(), placement: Placement::End,
    }, 1).unwrap().created.unwrap();
    e.select_page(a, 2).unwrap();
    paste(&mut e, 46);
    // Deliberately irregular spacing, pressure and direction. Compare stored
    // samples directly, not the result of drawing or flattening the stroke.
    let token = e.reserve_contact(1, 3).unwrap();
    let samples = [(20.5, 20., 0.1), (44., 29.25, 0.9), (33., 53., 0.2), (76., 24., 0.6)]
        .into_iter().map(|(x, y, p)| Sample { x, y, p }).collect();
    e.accept_stroke(token, Stroke { samples, width_pt: 2.5, color: [3, 5, 7], highlighter: true }, 4).unwrap();
    let originals = rows(&mut e);
    (t, e, a, b, originals)
}

#[test]
fn page_history_skips_only_independent_ink_pictures_and_eraser_edits() {
    let (t, mut e, a, b, originals) = two_pages_with_picture_and_ink();
    e.select_page(b, 5).unwrap();
    write(&mut e);
    let before_erase = rows(&mut e);
    let erase = PageEdit::Erase { path: vec![(50., 15.), (50., 70.)], radius_pt: 5., whole: false };
    assert!(e.page_edit(erase, 6, |_| true).unwrap().0);
    let fragments = rows(&mut e);
    assert_eq!(fragments.len(), 2);
    e.select_page(a, 7).unwrap();
    assert!(e.undo(8).unwrap());
    assert_eq!(rows(&mut e), originals[..1]);
    assert!(e.undo(9).unwrap());
    assert!(rows(&mut e).is_empty());
    assert_eq!(e.store.read_page(b).unwrap(), fragments);
    e.select_page(b, 10).unwrap();
    assert!(e.undo(11).unwrap());
    assert_eq!(rows(&mut e), before_erase);
    e.select_page(a, 12).unwrap();
    assert!(e.redo(13).unwrap()); // picture before B's pending eraser redo
    assert_eq!(rows(&mut e), originals[..1]);
    assert_eq!(e.store.read_page(b).unwrap(), before_erase);
    e.select_page(b, 14).unwrap();
    assert!(e.redo(15).unwrap());
    assert_eq!(rows(&mut e), fragments);
    paste(&mut e, 72); // B's new edit must not erase A's ink redo.
    let saved_b = rows(&mut e);
    e.select_page(a, 16).unwrap();
    assert!(e.redo(17).unwrap());
    assert_eq!(rows(&mut e), originals);
    assert!(closed(e).clean());
    let mut reopened = Editor::open(&t.file(), 18).unwrap();
    assert_eq!(rows(&mut reopened), originals);
    reopened.select_page(b, 19).unwrap();
    assert_eq!(rows(&mut reopened), saved_b);
    assert!(closed(reopened).clean());
}

#[test]
fn page_history_blocks_both_sides_of_a_dependent_move_and_prunes_its_branch() {
    let (_t, mut e, a, b, originals) = two_pages_with_picture_and_ink();
    e.page_edit(PageEdit::Cut { ids: originals.iter().map(|i| i.id).collect() }, 5, |_| true).unwrap();
    e.select_page(b, 6).unwrap();
    assert!(e.page_edit(PageEdit::Paste { dx: 55., dy: 110. }, 7, |_| true).unwrap().0);
    let moved = rows(&mut e);
    assert!(!e.can_undo());
    assert_eq!(e.undo(8), Err(EditError::HistoryNeedsTargetPage));
    let remove = PageEdit::Delete { ids: moved.iter().map(|i| i.id).collect() };
    assert!(e.page_edit(remove, 9, |_| true).unwrap().0);
    e.select_page(a, 10).unwrap();
    assert!(!e.can_undo());
    assert_eq!(e.undo(11), Err(EditError::HistoryBlocked));
    assert!(rows(&mut e).is_empty() && e.store.read_page(b).unwrap().is_empty());
    e.select_page(b, 12).unwrap();
    assert!(e.undo(13).unwrap());
    assert_eq!(rows(&mut e), moved);
    e.select_page(a, 14).unwrap();
    assert!(e.undo(15).unwrap());
    assert_eq!(rows(&mut e), originals);
    assert!(!e.can_redo());
    assert_eq!(e.redo(16), Err(EditError::HistoryNeedsTargetPage));
    assert!(e.undo(17).unwrap()); // A's original stroke must return before replaying the move.
    assert_eq!(rows(&mut e), originals[..1]);
    e.select_page(b, 18).unwrap();
    assert!(!e.can_redo());
    assert_eq!(e.redo(19), Err(EditError::HistoryBlocked));
    assert!(rows(&mut e).is_empty());
    e.select_page(a, 20).unwrap();
    assert!(e.redo(21).unwrap());
    assert_eq!(rows(&mut e), originals);
    write(&mut e); // Fork A: the pending move and B's dependent delete are both gone.
    e.select_page(b, 22).unwrap();
    assert!(!e.can_redo() && !e.redo(23).unwrap());
    assert!(rows(&mut e).is_empty());
    assert!(closed(e).clean());
}

#[test]
fn delete_and_paste_across_pages_have_separate_exact_history_and_saved_snapshots() {
    let (t, mut e, a, b, originals) = two_pages_with_picture_and_ink();
    let db = Db::open_existing(&t.file()).unwrap();
    let saved = |on_a: &[Item], on_b: &[Item]| {
        let copy = Dir::new();
        db.copy_to(&copy.file()).unwrap();
        let mut reader = Editor::open(&copy.file(), 0).unwrap();
        assert!(reader.clipboard.is_empty());
        for (page, expected) in [(a, on_a), (b, on_b)] {
            reader.select_page(page, 5).unwrap();
            assert_eq!(rows(&mut reader), expected);
        }
        assert!(closed(reader).clean());
    };
    let ids: Vec<_> = originals.iter().rev().map(|i| i.id).collect();
    let delete = PageEdit::Delete { ids: ids.clone() };
    db.exec("CREATE TRIGGER refuse BEFORE DELETE ON item WHEN OLD.kind=1 BEGIN SELECT RAISE(ABORT,'full'); END").unwrap();
    assert_eq!(e.page_edit(delete.clone(), 6, |_| true), Err(EditError::PictureNotSaved));
    assert_eq!(rows(&mut e), originals);
    assert!(e.clipboard.is_empty());
    db.exec("DROP TRIGGER refuse").unwrap();
    assert!(!e.page_edit(PageEdit::Remember { ids }, 7, |_| true).unwrap().0);
    assert_eq!(rows(&mut e), originals);
    saved(&originals, &[]);
    assert!(e.page_edit(delete, 7, |_| true).unwrap().0);
    assert!(rows(&mut e).is_empty());
    saved(&[], &[]);
    e.select_page(b, 8).unwrap();
    let insert = PageEdit::Paste { dx: 55.25, dy: 110.5 };
    db.exec("CREATE TRIGGER refuse BEFORE INSERT ON item WHEN NEW.kind=1 BEGIN SELECT RAISE(ABORT,'full'); END").unwrap();
    assert_eq!(e.page_edit(insert.clone(), 9, |_| true), Err(EditError::PictureNotSaved));
    assert!(rows(&mut e).is_empty());
    db.exec("DROP TRIGGER refuse").unwrap();
    let (_, ids) = e.page_edit(insert.clone(), 10, |p| p.pictures.len() == 1).unwrap();
    let pasted = rows(&mut e);
    assert_eq!(pasted.len(), 2);
    assert_eq!(ids, [pasted[0].id, pasted[1].id]);
    assert!(pasted[0].z < pasted[1].z);
    for (before, after) in originals.iter().zip(&pasted) {
        assert_ne!(before.id, after.id);
        assert_eq!(before.transformed(Xform::shift(55.25, 110.5)).body, after.body);
    }
    saved(&[], &pasted);
    assert!(e.undo(11).unwrap());
    assert!(rows(&mut e).is_empty());
    saved(&[], &[]);
    e.select_page(a, 12).unwrap();
    assert!(e.undo(13).unwrap());
    assert_eq!(rows(&mut e), originals);
    saved(&originals, &[]);
    assert!(e.redo(14).unwrap());
    assert!(rows(&mut e).is_empty());
    e.select_page(b, 15).unwrap();
    assert!(e.redo(16).unwrap());
    assert_eq!(rows(&mut e), pasted);
    // No item references the asset now. The clipboard must survive the undo,
    // deleting the empty source and a second paste without storing new bytes.
    assert!(e.undo(17).unwrap());
    e.apply_library_action(A::SoftDelete { id: a }, 18).unwrap();
    for count in [1, 2] {
        assert!(e.page_edit(insert.clone(), 19, |_| true).unwrap().0);
        let items = rows(&mut e);
        assert_eq!(items.len(), count * 2);
        assert_eq!(items[items.len() - 2].body, pasted[0].body);
        assert_eq!(items.last().unwrap().body, pasted[1].body);
        assert_eq!(db.int("SELECT count(*) FROM asset", &[]).unwrap(), Some(1));
    }
    let both = rows(&mut e);
    drop(db);
    assert!(closed(e).clean());
    let mut reopened = Editor::open(&t.file(), 20).unwrap();
    assert_eq!(rows(&mut reopened), both);
    assert!(closed(reopened).clean());
}

#[test]
fn clipboard_limits_refuse_whole_edits_and_leave_the_previous_copy_intact() {
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    paste(&mut e, 71);
    let ink = write(&mut e);
    let before = rows(&mut e);
    let picture = before[0].id;
    assert!(!e.page_edit(PageEdit::Remember { ids: vec![ink, picture] }, 5, |_| true).unwrap().0);
    let oversized = PageEdit::Remember { ids: vec![ink; MAX_ATOMIC_ITEMS + 1] };
    assert_eq!(e.page_edit(oversized, 6, |_| true), Err(EditError::QueueFull));
    assert_eq!(rows(&mut e), before);
    let insert = PageEdit::Paste { dx: 12., dy: 24. };
    for _ in 1..crate::image_asset::PAGE_IMAGES {
        assert!(e.page_edit(insert.clone(), 7, |_| true).unwrap().0);
    }
    let full = rows(&mut e);
    assert_eq!(full.len(), 2 * crate::image_asset::PAGE_IMAGES);
    assert_eq!(e.page_edit(insert, 8, |_| true), Err(EditError::PictureLimit));
    assert_eq!(rows(&mut e), full);
    assert!(e.undo(9).unwrap());
    assert_eq!(rows(&mut e), full[..full.len() - 2]);
    assert!(closed(e).clean());
}

#[test]
fn cut_keeps_originals_until_saved_then_moves_and_replays_both_pages_together() {
    let (t, mut e, a, b, originals) = two_pages_with_picture_and_ink();
    let cut = PageEdit::Cut { ids: originals.iter().map(|i| i.id).collect() };
    assert!(!e.page_edit(cut.clone(), 5, |_| true).unwrap().0);
    assert!(closed(e).clean());
    let mut e = Editor::open(&t.file(), 6).unwrap();
    assert_eq!(rows(&mut e), originals);
    assert!(e.clipboard.is_empty());
    e.page_edit(cut, 7, |_| true).unwrap();
    e.select_page(b, 8).unwrap();
    let insert = PageEdit::Paste { dx: 55.25, dy: 110.5 };
    let db = Db::open_existing(&t.file()).unwrap();
    db.exec("CREATE TRIGGER refuse BEFORE INSERT ON item WHEN NEW.kind=1 BEGIN SELECT RAISE(ABORT,'full'); END").unwrap();
    assert_eq!(e.page_edit(insert.clone(), 9, |_| true), Err(EditError::PictureNotSaved));
    assert_eq!(e.store.read_page(a).unwrap(), originals);
    assert!(rows(&mut e).is_empty());
    db.exec("DROP TRIGGER refuse").unwrap();
    assert!(e.page_edit(insert, 10, |_| true).unwrap().0);
    let pasted = rows(&mut e);
    assert!(e.store.read_page(a).unwrap().is_empty());
    assert_eq!(pasted.len(), 2);
    for (item, copy) in originals.iter().zip(&pasted) {
        assert_ne!(item.id, copy.id);
        assert_eq!(item.transformed(Xform::shift(55.25, 110.5)).body, copy.body);
    }
    e.select_page(a, 11).unwrap();
    assert!(e.undo(12).unwrap());
    assert_eq!(rows(&mut e), originals);
    assert!(e.store.read_page(b).unwrap().is_empty());
    e.select_page(b, 13).unwrap();
    assert!(e.redo(14).unwrap());
    drop(db);
    assert!(closed(e).clean());
    let mut reopened = Editor::open(&t.file(), 15).unwrap();
    assert_eq!(rows(&mut reopened), pasted);
    assert!(reopened.store.read_page(a).unwrap().is_empty());
    assert!(closed(reopened).clean());
}

#[test]
fn cut_stale_or_missing_source_or_refused_removal_leaves_a_normal_copy() {
    for case in ["edited", "removed", "trash", "refused"] {
        let (t, mut e, a, b, originals) = two_pages_with_picture_and_ink();
        let db = Db::open_existing(&t.file()).unwrap();
        e.page_edit(PageEdit::Cut { ids: originals.iter().map(|i| i.id).collect() }, 5, |_| true).unwrap();
        let ids = vec![originals[1].id];
        match case {
            "edited" => { e.page_edit(PageEdit::Recolor { ids, color: [1, 2, 3] }, 6, |_| true).unwrap(); }
            "removed" => { e.page_edit(PageEdit::Delete { ids }, 6, |_| true).unwrap(); }
            "trash" => { e.apply_library_action(A::SoftDelete { id: a }, 6).unwrap(); }
            _ => db.exec("CREATE TRIGGER refuse BEFORE DELETE ON item WHEN OLD.kind=1 BEGIN SELECT RAISE(ABORT,'full'); END").unwrap(),
        }
        let expected = e.store.read_page(a).unwrap();
        e.select_page(b, 7).unwrap();
        let insert = PageEdit::Paste { dx: 0., dy: 0. };
        assert!(e.page_edit(insert, 8, |_| true).unwrap().0);
        assert_eq!(e.store.read_page(a).unwrap(), expected);
        let copies = rows(&mut e);
        assert_eq!(copies.len(), 2);
        for (item, copy) in originals.iter().zip(copies) { assert_eq!(item.body, copy.body); }
        if case == "refused" { db.exec("DROP TRIGGER refuse").unwrap(); }
        assert!(e.undo(9).unwrap());
        assert!(rows(&mut e).is_empty());
        assert_eq!(e.store.read_page(a).unwrap(), expected);
        drop(db);
        assert!(closed(e).clean());
    }
}

#[test]
fn cut_on_same_page_moves_once_and_replacing_clipboard_cancels_the_move() {
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    let first = write(&mut e);
    let second = write(&mut e);
    let before = rows(&mut e);
    let insert = PageEdit::Paste { dx: 10., dy: 20. };
    e.page_edit(PageEdit::Cut { ids: vec![first] }, 5, |_| true).unwrap();
    e.page_edit(PageEdit::Cut { ids: vec![second] }, 6, |_| true).unwrap();
    e.page_edit(insert.clone(), 7, |_| true).unwrap();
    let moved = rows(&mut e);
    assert_eq!(moved.len(), 2);
    assert_eq!(moved[0], before[0]);
    assert_eq!(moved[1].body, before[1].transformed(Xform::shift(10., 20.)).body);
    assert!(e.undo(8).unwrap());
    assert_eq!(rows(&mut e), before);
    assert!(e.redo(9).unwrap());
    assert_eq!(rows(&mut e), moved);
    e.page_edit(insert.clone(), 10, |_| true).unwrap();
    assert_eq!(rows(&mut e).len(), 3);
    e.page_edit(PageEdit::Cut { ids: vec![first] }, 11, |_| true).unwrap();
    e.page_edit(PageEdit::Remember { ids: vec![first] }, 12, |_| true).unwrap();
    e.page_edit(insert, 13, |_| true).unwrap();
    assert_eq!(rows(&mut e).len(), 4);
    assert!(closed(e).clean());
}

mod copies;
mod mixed;
