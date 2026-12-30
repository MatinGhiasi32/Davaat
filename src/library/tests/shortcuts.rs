use super::*;
use crate::library::shortcuts::STAR_PREFIX;
use FindQuery::*;
use NameWindow::*;

#[test]
fn many_stars_use_bounded_stable_windows_in_reverse_star_order() {
    let (mut l, book, section) = setup();
    let long = format!("{}ی etc", "ژab".repeat(65));
    for id in [book, section] { l.nodes.get_mut(&id).unwrap().name = long.clone(); }
    let mut node = l.nodes[&page(&l, "a")].clone();
    node.name = long.clone();
    for id in 100..50_100 {
        node.id = id;
        node.pos = id as f64;
        l.nodes.insert(id, node.clone());
        if id % 2 == 0 { l.settings.insert(format!("{STAR_PREFIX}{id}"), id.to_string()); }
    }
    let current = Some(50_099);
    let find = |q, w| l.find(&q, w, current).unwrap();
    let overview = find(Shortcuts, First);
    assert_eq!(overview.starred_total, Some(25_000));
    assert_eq!(overview.hits.len(), 44);
    let first = find(Favourites, First);
    assert_eq!(first.hits.len(), MAX_LIBRARY_ROWS);
    assert_eq!(first.hits[0].row.id, 50_098);
    assert!(first.hits.iter().all(|h| h.row.starred && h.row.name_truncated && long.starts_with(&h.row.name)));
    let h = &first.hits[0];
    assert_eq!(h.notebook, Some((book, h.row.name.clone())));
    assert_eq!(h.section, Some(h.row.name.clone()));
    let next = find(Favourites, After(first.hits.last().unwrap().row.id));
    assert_eq!(next.hits[0].row.id, 49_970);
    assert_eq!(find(Favourites, Before(49_970)), first);
    assert_eq!(find(Favourites, At(49_970)), next);
    assert_eq!(find(Favourites, At(123)), first);
    assert!(next.earlier && next.more);
    let tail = find(Favourites, After(104));
    assert!(tail.earlier && !tail.more);
    assert_eq!(tail.hits.iter().map(|h| h.row.id).collect::<Vec<_>>(), [102, 100]);
    assert_eq!(l.find(&Favourites, After(123), current), Err(LibraryError::StaleNode));
}

#[test]
fn shortcuts_ignore_missing_wrong_kind_malformed_and_trashed_ancestors() {
    let (mut l, book, section) = setup();
    let [a, b, c] = ["a", "b", "c"].map(|n| page(&l, n));
    for id in ["-1".into(),format!("0{a}"),"9999".into(),book.to_string(),section.to_string(),a.to_string()] {
        l.settings.insert(format!("{STAR_PREFIX}{id}"), "1".into());
    }
    l.settings.insert(format!("{STAR_PREFIX}{b}"), "unknown".into());
    l.settings.insert(RECENT.into(), format!("9999,?,{b},{book},{b},{c},{a},0,-1,{section},"));
    let ids = |l: &Library, query| l.find(&query, First, Some(c)).unwrap().hits.into_iter().map(|h| h.row.id).collect::<Vec<_>>();
    assert_eq!(ids(&l, Favourites), [a]);
    assert_eq!(ids(&l, Recent), [b, a]);
    assert!(l.plan(LibraryAction::SetStarred { id: b, starred: true }, Some(c), true).is_err());
    assert!(l.plan(LibraryAction::SetStarred { id: book, starred: true }, Some(c), true).is_err());
    for parent in [book, section] {
        l.nodes.get_mut(&parent).unwrap().deleted = Some(1);
        assert!(ids(&l, Shortcuts).is_empty());
        l.nodes.get_mut(&parent).unwrap().deleted = None;
        assert_eq!(ids(&l, Favourites), [a]);
        assert_eq!(ids(&l, Recent), [b, a]);
    }
}
