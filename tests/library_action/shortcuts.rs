//! Synthetic, public Editor/Store round trips. No UI, external input or devices.
use super::*;
use nightink::library::{FindQuery::{self, *}, NameWindow::First};

const RECENT: &str = "nightink.recent_pages.v1";
fn ids(e: &Editor, query: FindQuery) -> Vec<Id> {
    e.find(&query, First).unwrap().hits.into_iter().map(|h| h.row.id).collect()
}
fn star(e: &mut Editor, id: Id, starred: bool) {
    let action = A::SetStarred { id, starred };
    let r = e.apply_library_action(action.clone(), 20).unwrap();
    assert!(r.changed && r.affected.is_empty());
    assert!(!e.apply_library_action(action, 21).unwrap().changed);
}

#[test]
fn stars_follow_stable_page_ids_across_books_renames_restart_trash_and_restore() {
    let t = Temp::new();
    let path = t.path();
    let mut e = Editor::open(&path, 0).unwrap();
    let (_, home, a) = starter(&e);
    let b = create(&mut e, K::Page, Some(home), "other", P::End);
    let book = create(&mut e, K::Notebook, None, "فیزیک / Physics", P::End);
    let section = create(&mut e, K::Section, Some(book), "نور ۲", P::End);
    assert!(ids(&e, Favourites).is_empty() && ids(&e, Recent).is_empty());
    assert_eq!(val(&path, "SELECT count(*) FROM setting"), 0);
    let ink = stroke(&mut e, 77., 15);
    let image = || text(&path, &format!("SELECT hex(data) FROM item WHERE id={ink}"));
    let original = image();
    star(&mut e, a, true);
    star(&mut e, b, true);
    assert_eq!(ids(&e, Favourites), [b, a]);
    star(&mut e, a, false);
    star(&mut e, a, true);
    assert_eq!(ids(&e, Favourites), [a, b]);
    assert!(e.can_undo());
    let name = "آزمایش light ۳ ".repeat(10);
    e.apply_library_action(A::Rename { id: a, name: name.clone() }, 22).unwrap();
    e.apply_library_action(A::Move { id: a, parent: Some(section), placement: P::End }, 23).unwrap();
    e.select_page(b, 24).unwrap();
    assert_eq!(ids(&e, Recent), [a]); // written, though well below five seconds
    assert!(close(e, 25).clean());
    let mut e = Editor::open(&path, 26).unwrap();
    let f = e.find(&Favourites, First).unwrap();
    assert_eq!(f.hits[0].row.name, name);
    assert_eq!(f.hits[0].notebook, Some((book, "فیزیک / Physics".into())));
    assert_eq!(f.hits[0].section.as_deref(), Some("نور ۲"));
    assert_eq!(ids(&e, Favourites), [a, b]);
    assert_eq!(ids(&e, Recent), [a]);
    e.apply_library_action(A::SoftDelete { id: a }, 27).unwrap();
    assert_eq!(ids(&e, Favourites), [b]);
    assert!(ids(&e, Recent).is_empty());
    assert!(close(e, 28).clean());
    let mut e = Editor::open(&path, 29).unwrap();
    e.apply_library_action(A::RestoreGroup { id: a }, 30).unwrap();
    assert_eq!(ids(&e, Recent), [a]);
    assert_eq!(ids(&e, Favourites), [a, b]);
    let list = e.library_snapshot(Q::PageList { section, offset: 0, limit: 64, focus: None }).unwrap();
    assert!(list.rows[0].starred);
    star(&mut e, a, false);
    assert!(close(e, 31).clean());
    let e = Editor::open(&path, 32).unwrap();
    assert_eq!(ids(&e, Favourites), [b]);
    assert_eq!(image(), original);
    assert!(close(e, 33).clean());
}

#[test]
fn visits_wait_for_leave_deduplicate_cap_at_twenty_and_survive_close() {
    let t = Temp::new();
    let path = t.path();
    let mut e = Editor::open(&path, 0).unwrap();
    let (_, home, a) = starter(&e);
    let pages: Vec<_> = (0..24).map(|i| create(&mut e, K::Page, Some(home), &format!("برگ {i}"), P::End)).collect();
    e.select_page(pages[0], 4999).unwrap();
    assert!(ids(&e, Recent).is_empty());
    let mut now = 4999;
    e.tick(now + 5000);
    let count = || val(&path, &format!("SELECT count(*) FROM setting WHERE key='{RECENT}'"));
    assert_eq!(count(), 0);
    for &page in &pages[1..] {
        now += 5000;
        e.select_page(page, now).unwrap();
    }
    let expected = pages[3..23].iter().rev().copied().collect::<Vec<_>>();
    assert_eq!(ids(&e, Recent), expected);
    e.select_page(pages[7], now + 1).unwrap(); // fast leaf, exclude current
    assert_eq!(ids(&e, Recent).len(), 19);
    assert!(close(e, now + 5001).clean());
    let saved = text(&path, &format!("SELECT value FROM setting WHERE key='{RECENT}'"));
    assert_eq!(saved.split(',').count(), 20);
    let mut e = Editor::open(&path, now + 5002).unwrap();
    assert_eq!(e.page_id(), Some(pages[7]));
    e.select_page(a, now + 5003).unwrap();
    let newest = std::iter::once(pages[7]).chain(expected.into_iter().filter(|&id| id != pages[7]));
    assert_eq!(ids(&e, Recent), newest.collect::<Vec<_>>());
    assert!(close(e, now + 5004).clean());
}

#[test]
fn failed_page_switch_and_failed_star_leave_no_partial_settings() {
    let t = Temp::new();
    let path = t.path();
    let mut e = Editor::open(&path, 0).unwrap();
    let (_, home, a) = starter(&e);
    let b = create(&mut e, K::Page, Some(home), "next", P::End);
    exec(&path, "CREATE TRIGGER reject_shortcuts BEFORE INSERT ON setting
        WHEN NEW.key='nightink.recent_pages.v1' OR NEW.key GLOB 'nightink.star.v1.*'
        BEGIN SELECT RAISE(FAIL,'refuse setting'); END");
    assert!(e.apply_library_action(A::SetStarred { id: a, starred: true }, 50).is_err());
    assert!(e.select_page(b, 5000).is_err());
    assert_eq!(e.page_id(), Some(a));
    assert_eq!(val(&path, "SELECT count(*) FROM setting"), 0); // neither serial nor active page leaked
    assert!(ids(&e, Favourites).is_empty() && ids(&e, Recent).is_empty());
    exec(&path, "DROP TRIGGER reject_shortcuts");
    e.select_page(b, 5001).unwrap();
    assert_eq!(ids(&e, Recent), [a]);
    assert!(close(e, 5002).clean());
}
