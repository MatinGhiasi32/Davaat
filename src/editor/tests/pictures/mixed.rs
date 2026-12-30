//! Real writer, synthetic libraries. No user action can replay an uncertain mixed edit.
use super::*;
use crate::store::ImageFault;

fn delete(items: &[Item]) -> PageEdit {
    PageEdit::Delete { ids: items.iter().map(|i| i.id).collect() }
}

fn assert_frozen(e: &mut Editor, originals: &[Item]) {
    assert!(e.status().read_error.unwrap().contains("do not retry"));
    assert_eq!(e.reserve_contact(3, 10), Err(EditError::SaveBlocked));
    assert_eq!(e.page_edit(delete(originals), 11, |_| true), Err(EditError::SaveBlocked));
    assert_eq!(e.undo(12), Err(EditError::SaveBlocked));
    assert_eq!(e.redo(13), Err(EditError::SaveBlocked));
    assert!(e.flush(14).read_error.is_some());
}

#[test]
fn lost_reply_unproved_rollback_and_unreadable_commit_freeze_the_editor() {
    for fault in [ImageFault::LostReply, ImageFault::LostCommit, ImageFault::ReadFailure] {
        let (t, mut e, page, _, originals) = two_pages_with_picture_and_ink();
        let head = e.history_head(true).unwrap().unwrap().0;
        e.store.next_image_fault(fault);
        assert_eq!(e.page_edit(delete(&originals), 5, |_| true), Err(EditError::StoreUnavailable));
        assert_eq!(e.history_head(true).unwrap().unwrap().0, head);
        assert_eq!(e.loaded_current_page().unwrap().items.len(), originals.len());
        assert_frozen(&mut e, &originals);
        let db = Db::open_existing(&t.file()).unwrap();
        assert_eq!(db.int("SELECT count(*) FROM item WHERE page=?", &[page.into()]).unwrap(), Some(0));
        assert!(!closed(e).clean());
        // A nonclean session may not purge assets that the old page still references.
        assert_eq!(db.int("SELECT count(*) FROM asset", &[]).unwrap(), Some(1));
        drop(db);
        let mut reopened = Editor::open(&t.file(), 15).unwrap();
        assert!(rows(&mut reopened).is_empty());
        assert!(closed(reopened).clean());
    }
}

#[test]
fn undo_rechecks_the_committed_picture_even_without_an_asset_write() {
    let (_t, mut e, page, _, originals) = two_pages_with_picture_and_ink();
    assert!(e.page_edit(delete(&originals), 5, |_| true).unwrap().0);
    let head = e.history_head(true).unwrap().unwrap().0;
    e.store.next_image_fault(ImageFault::Drift);
    assert_eq!(e.undo(6), Err(EditError::StoreUnavailable));
    assert_eq!(e.history_head(true).unwrap().unwrap().0, head);
    assert!(e.loaded_current_page().unwrap().items.is_empty());
    let disk = e.store.read_page(page).unwrap();
    assert_eq!(disk.len(), 2);
    for old in &originals {
        let restored = disk.iter().find(|i| i.id == old.id).unwrap();
        assert_eq!(restored.z, old.z + i64::from(old.stroke().is_none()));
    }
    assert_frozen(&mut e, &originals);
    assert!(!closed(e).clean());
}

#[test]
fn unexpected_extra_write_rolls_back_then_whole_page_delete_replays_and_reopens() {
    let (t, mut e, _, _, _) = two_pages_with_picture_and_ink();
    assert!(e.paste(picture(7), Rect::new((0., 9000.), (100., 9100.)), 1., 5).unwrap());
    let token = e.reserve_contact(2, 6).unwrap();
    let mut ink = Stroke { width_pt: 2., color: [255; 3], highlighter: false, samples: vec![] };
    ink.samples.push(Sample { x: 30., y: 12000., p: 0.5 });
    e.accept_stroke(token, ink, 7).unwrap();
    let all = rows(&mut e);
    assert_eq!(all.len(), 4);
    assert_eq!(all.iter().filter(|i| i.bounds.y0 > 8000.).count(), 2);
    let db = Db::open_existing(&t.file()).unwrap();
    db.exec("CREATE TRIGGER extra AFTER DELETE ON item WHEN OLD.kind=1 BEGIN
        INSERT OR REPLACE INTO setting VALUES('synthetic-extra','unexpected'); END").unwrap();
    assert_eq!(e.page_edit(delete(&all), 8, |_| true), Err(EditError::PictureNotSaved));
    assert!(e.status().read_error.is_none());
    assert_eq!(rows(&mut e), all);
    assert_eq!(db.int("SELECT 1 FROM setting WHERE key='synthetic-extra'", &[]).unwrap(), None);
    db.exec("DROP TRIGGER extra").unwrap();
    drop(db);
    assert!(e.page_edit(delete(&all), 9, |_| true).unwrap().0);
    assert!(rows(&mut e).is_empty());
    assert!(e.undo(10).unwrap());
    assert_eq!(rows(&mut e), all);
    assert!(e.redo(11).unwrap());
    assert!(rows(&mut e).is_empty());
    assert!(closed(e).clean());
    let mut reopened = Editor::open(&t.file(), 12).unwrap();
    assert!(rows(&mut reopened).is_empty());
    assert!(closed(reopened).clean());
}

#[test]
fn select_all_mixed_delete_includes_distant_ink_and_freezes_on_lost_reply() {
    for lost in [false, true] {
        let (t, mut e, _, _, _) = two_pages_with_picture_and_ink();
        let token = e.reserve_contact(2, 5).unwrap();
        e.accept_stroke(token, Stroke { width_pt: 2., color: [255; 3], highlighter: false,
            samples: vec![Sample { x: 30., y: 12000., p: 0.5 }] }, 6).unwrap();
        let before = rows(&mut e);
        let (changed, ids) = e.page_edit(PageEdit::SelectAll, 7, |_| true).unwrap();
        assert!(!changed && ids.len() == 3 && ids.contains(&token.id()));
        assert!(before.iter().all(|i| ids.contains(&i.id)));
        if lost { e.store.next_image_fault(ImageFault::LostReply); }
        let result = e.page_edit(PageEdit::Delete { ids }, 8, |_| true);
        if lost {
            assert_eq!(result, Err(EditError::StoreUnavailable));
            assert_frozen(&mut e, &before);
        } else {
            assert!(result.unwrap().0 && rows(&mut e).is_empty());
            assert!(e.undo(9).unwrap());
            assert_eq!(rows(&mut e), before);
            assert!(e.redo(10).unwrap());
            assert!(rows(&mut e).is_empty());
        }
        assert_eq!(closed(e).clean(), !lost);
        let mut reopened = Editor::open(&t.file(), 15).unwrap();
        assert!(rows(&mut reopened).is_empty());
        assert!(closed(reopened).clean());
    }
}
