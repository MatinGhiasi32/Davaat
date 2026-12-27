use super::*;

#[test]
fn persian_arabic_and_latin_match_without_changing_names() {
    let (mut l, _, _) = setup();
    let id = page(&l, "a");
    let original = "كِتـاب\u{200c}ي ١۲3 — نمرۀ آوا Study";
    l.nodes.get_mut(&id).unwrap().name = original.into();
    for query in [
        "کتابی",
        "كتابى",
        "123",
        "۱۲۳",
        "١٢٣",
        "StudY کتابی",
        "آوَا نمره",
        "نمرة أوا",
        "123 کِتابی STUDY",
    ] {
        let found = l.find_names(query, NameWindow::First).unwrap();
        assert_eq!(found.hits.len(), 1, "{query}");
        assert_eq!(found.hits[0].row.name, original);
    }
    for query in ["\u{200c}ـَ", "", "  ", "12 unmatched"] {
        assert!(l.find_names(query, NameWindow::First).unwrap().hits.is_empty());
    }
    assert_eq!(l.nodes[&id].name, original);
}

#[test]
fn all_books_use_tree_order_prefix_then_substring_and_no_trash() {
    let (mut l, book, section) = setup();
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| page(&l, n));
    let (other, ed) = l.create(Kind::Notebook, None, "Unit B", 1);
    l.apply(&ed);
    let (second, ed) = l.create(Kind::Section, Some(other), "Unit S", 0);
    l.apply(&ed);
    let (x, ed) = l.create(Kind::Page, Some(second), "Unit x", 0);
    l.apply(&ed);
    for (id, name) in [
        (book, "My Unit Book"),
        (section, "Unit"),
        (a, "Old unit"),
        (b, "Unit B"),
        (c, "Unit C"),
        (d, ""),
    ] {
        l.nodes.get_mut(&id).unwrap().name = name.into();
    }
    l.nodes.get_mut(&c).unwrap().deleted = Some(1);
    let found = l.find_names("UNIT", NameWindow::First).unwrap();
    assert_eq!(
        found.hits.iter().map(|h| h.row.id).collect::<Vec<_>>(),
        [other, book, section, second, b, x, a]
    );
    assert_eq!(found.hits[5].notebook, Some((other, "Unit B".into())));
    assert_eq!(found.hits[5].section.as_deref(), Some("Unit S"));
    assert_eq!(l.find_names("untitled", NameWindow::First).unwrap().hits[0].row.id, d);
    l.nodes.get_mut(&other).unwrap().deleted = Some(2);
    assert_eq!(l.find_names("unit", NameWindow::First).unwrap().hits.len(), 4);
}

#[test]
fn bounded_windows_find_every_duplicate_once_in_thousands() {
    let (mut l, _, _) = setup();
    let mut n = l.nodes[&page(&l, "a")].clone();
    n.name = "duplicate".into();
    for i in 0..4101 {
        n.id = 100 + i;
        n.pos = (i / 2) as f64;
        l.nodes.insert(n.id, n.clone());
    }
    let mut ids = Vec::new();
    loop {
        let results = l.find_names("dup", ids.last().copied().map_or(NameWindow::First, NameWindow::After)).unwrap();
        assert!(results.hits.len() <= MAX_LIBRARY_ROWS);
        ids.extend(results.hits.into_iter().map(|h| h.row.id));
        if !results.more {
            break;
        }
        assert!(ids.len() < 4101);
    }
    assert_eq!(ids, (100..4201).collect::<Vec<_>>());
    assert_eq!(l.find_names("dup", NameWindow::After(-1)), Err(LibraryError::StaleNode));
}

#[test]
fn find_hidden_page_without_unfolding_or_reviving_recycled_siblings() {
    let (mut l, _, section) = setup();
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| page(&l, n));
    for id in [b, c, d] {
        let n = l.nodes.get_mut(&id).unwrap();
        n.level = 1;
        n.name = "پژوهش ۱۲۳".into();
    }
    l.nodes.get_mut(&d).unwrap().deleted = Some(1);
    l.set_fold(a, true, a).unwrap();
    let query = LibraryQuery::PageList {
        section,
        offset: 0,
        limit: 64,
        focus: None,
    };
    assert_eq!(l.bounded_snapshot(query, Some(a)).unwrap().rows.len(), 1);
    let matches = l.find_names("پژوهش 123", NameWindow::First).unwrap();
    assert_eq!(matches.hits.iter().map(|h| h.row.id).collect::<Vec<_>>(), [b, c]);
    let target = l
        .plan(LibraryAction::SelectPage { id: c }, Some(a), true)
        .unwrap()
        .receipt
        .page;
    let view = l.bounded_snapshot(query, target).unwrap();
    assert_eq!(view.rows.iter().map(|r| r.id).collect::<Vec<_>>(), [a, c]);
    assert!(view.page_list.unwrap().groups[0].folded);
}

#[test]
fn matching_never_reads_a_legacy_suffix_or_returns_a_dead_path() {
    let (mut l, book, section) = setup();
    let id = page(&l, "a");
    let prefix = "v".repeat(MAX_LIBRARY_NAME_BYTES - 1);
    let long = format!("{prefix}یhidden{}", "x".repeat(1 << 20));
    for key in [book, section, id] {
        l.nodes.get_mut(&key).unwrap().name = long.clone();
    }
    let find = |l: &Library, query| l.find_names(query, NameWindow::First).unwrap();
    for suffix in ["ی", "hidden", "xxx"] {
        assert!(find(&l, suffix).hits.is_empty());
    }
    let rows = find(&l, "vv").hits;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|h| h.row.name_truncated && h.row.name == prefix));
    assert_eq!(rows[2].notebook.as_ref().unwrap().1, prefix);
    assert_eq!(rows[2].section.as_deref(), Some(prefix.as_str()));
    l.nodes.get_mut(&book).unwrap().deleted = Some(8);
    assert!(find(&l, "vv").hits.is_empty());
    assert_eq!(l.nodes[&id].name, long);
}

#[test]
fn reverse_window_and_seek_keep_the_mark_across_rank_changes() {
    use NameWindow::*;
    let (mut l, _, _) = setup();
    let mut node = l.nodes[&page(&l, "a")].clone();
    node.name = "same".into();
    for id in 100..300 {
        node.id = id;
        node.pos = id as f64;
        l.nodes.insert(id, node.clone());
    }
    let find = |l: &Library, window| l.find_names("same", window).unwrap();
    let first = find(&l, First);
    assert!(!first.earlier && first.more);
    let next = find(&l, After(163));
    assert!(next.earlier && next.more);
    assert_eq!(next.hits[0].row.id, 164);
    assert_eq!(find(&l, Before(164)), first);
    assert_eq!(find(&l, Before(228)), next);
    assert_eq!(find(&l, At(164)), next);
    // The old first result now sorts after 199 other prefix matches.
    l.nodes.get_mut(&100).unwrap().name = "last same".into();
    let displaced = find(&l, At(100));
    assert!(displaced.earlier && !displaced.more);
    assert_eq!(displaced.hits.len(), 1);
    assert_eq!(displaced.hits[0].row.id, 100);
    let earlier = find(&l, Before(100));
    assert_eq!(earlier.hits.len(), MAX_LIBRARY_ROWS);
    assert_eq!(earlier.hits.last().unwrap().row.id, 299);
    l.nodes.get_mut(&100).unwrap().name = "different".into();
    assert_eq!(find(&l, At(100)), find(&l, First));
    assert_eq!(find(&l, At(100)).hits[0].row.id, 101);
}
