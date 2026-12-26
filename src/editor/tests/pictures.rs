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
    assert!(e.paste(picture(value), Rect::new((0., 0.), (100., 100.)), 1).unwrap());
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
