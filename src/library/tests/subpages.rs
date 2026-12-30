use super::*;
use LibraryAction::*;

fn apply(l: &mut Library, a: LibraryAction, active: Id) -> LibraryReceipt {
    if let SetPageFold { id, folded } = a {
        return l.set_fold(id, folded, active).unwrap();
    }
    let plan = l.plan(a, Some(active), true).unwrap();
    if !plan.edit.is_empty() {
        l.apply(&plan.edit);
        l.update_folds(&plan.page_orders, plan.reveal);
    }
    for w in plan.settings {
        l.settings.insert(w.key.into(), w.after);
    }
    plan.receipt
}

fn list(l: &Library, section: Id, page: Id, offset: usize, focus: Option<Id>) -> LibrarySnapshot {
    l.bounded_snapshot(
        LibraryQuery::PageList {
            limit: MAX_LIBRARY_ROWS,
            section,
            offset,
            focus,
        },
        Some(page),
    )
    .unwrap()
}

#[test]
fn new_child_follows_whole_group_including_grandchildren() {
    let (mut l, _, section) = setup();
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| page(&l, n));
    let x = apply(&mut l, NewSubpage { parent: b }, b).created.unwrap();
    let y = apply(&mut l, NewSubpage { parent: x }, x).created.unwrap();
    let z = apply(&mut l, NewSubpage { parent: b }, b).created.unwrap();
    assert_eq!(
        l.children(Some(section))
            .iter()
            .map(|n| (n.id, n.level))
            .collect::<Vec<_>>(),
        [(a, 0), (b, 0), (x, 1), (y, 2), (z, 1), (c, 0), (d, 0)]
    );
    for (parent, error) in [(y, LibraryError::InvalidLevel), (section, LibraryError::InvalidParent)] {
        assert_eq!(
            l.plan(NewSubpage { parent }, Some(if parent == y { y } else { a }), true)
                .unwrap_err(),
            error
        );
    }
}

#[test]
fn folds_are_projection_only_nested_and_revealed_on_open() {
    let (mut l, _, section) = setup();
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| page(&l, n));
    apply(&mut l, Indent { id: c }, d);
    apply(&mut l, Indent { id: b }, d);
    let before = l.nodes.clone();
    for id in [b, a] {
        assert!(apply(&mut l, SetPageFold { id, folded: true }, d).affected.is_empty());
    }
    let visible = |l: &Library, active| {
        list(l, section, active, 0, None)
            .rows
            .into_iter()
            .map(|r| r.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(visible(&l, d), [a, d]);
    assert_eq!(visible(&l, c), [a, c, d]); // Startup with hidden page active.
    apply(&mut l, SetPageFold { id: a, folded: false }, d);
    assert_eq!(visible(&l, d), [a, b, d]);
    apply(&mut l, SetPageFold { id: a, folded: true }, d);
    apply(&mut l, SelectPage { id: c }, d);
    assert_eq!(visible(&l, d), [a, d]);
    assert_eq!(l.nodes, before);
}

#[test]
fn folded_group_moves_deletes_and_recovers_together() {
    let (mut l, book, _) = setup();
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| page(&l, n));
    let (other, edit) = l.create(Kind::Section, Some(book), "Other", 1);
    l.apply(&edit);
    apply(&mut l, Indent { id: c }, d);
    apply(&mut l, Indent { id: b }, d);
    apply(&mut l, SetPageFold { id: a, folded: true }, d);
    for action in [
        Move {
            id: a,
            parent: Some(other),
            placement: Placement::End,
        },
        SoftDelete { id: a },
        RestoreGroup { id: a },
    ] {
        assert_eq!(apply(&mut l, action, d).affected, [a, b, c]);
    }
    assert_eq!(
        l.children(Some(other))
            .iter()
            .map(|n| (n.id, n.level))
            .collect::<Vec<_>>(),
        [(a, 0), (b, 1), (c, 2)]
    );
    assert_eq!(list(&l, other, d, 0, None).rows.len(), 1);
}

fn pages(l: &mut Library, count: Id) -> Vec<Id> {
    let original = l.nodes[&page(l, "a")].clone();
    l.nodes.retain(|_, n| n.kind != Kind::Page);
    (0..count)
        .map(|i| {
            let mut n = original.clone();
            n.id = 100 + i;
            n.pos = i as f64;
            l.nodes.insert(n.id, n);
            100 + i
        })
        .collect()
}

#[test]
fn full_group_refuses_growth_and_still_deletes() {
    let (mut l, _, section) = setup();
    let ids = pages(&mut l, 67);
    for &id in &ids[1..64] {
        l.nodes.get_mut(&id).unwrap().level = 1;
    }
    l.nodes.get_mut(&ids[65]).unwrap().level = 1;
    for a in [
        Indent { id: ids[64] },
        NewSubpage { parent: ids[0] },
        NewSubpage { parent: ids[1] },
        Move {
            id: ids[65],
            parent: Some(section),
            placement: Placement::Before(ids[64]),
        },
    ] {
        assert_eq!(
            l.plan(
                a.clone(),
                Some(if let NewSubpage { parent } = a { parent } else { ids[66] }),
                true
            )
            .unwrap_err(),
            LibraryError::GroupFull
        );
    }
    assert_eq!(apply(&mut l, SoftDelete { id: ids[0] }, ids[66]).affected, ids[..64]);
}

#[test]
fn new_subpage_counts_the_whole_group_even_for_a_folded_off_window_parent() {
    for folded in [false, true] {
        for parent_index in [63, 64] {
            let (mut l, _, section) = setup();
            let ids = pages(&mut l, 128);
            let (root, child, parent) = (ids[63], ids[64], ids[parent_index]);
            for id in &ids[64..126] {
                l.nodes.get_mut(id).unwrap().level = 1;
            }
            l.nodes.get_mut(&ids[65]).unwrap().level = 2;
            let offered = |l: &Library, active, offset| list(l, section, active, offset, None).page_list.unwrap().new_subpage;
            l.set_fold(root, folded, parent).unwrap();
            for offset in [0, 64] {
                assert_eq!(offered(&l, parent, offset), Some(parent));
            }
            apply(&mut l, NewSubpage { parent }, parent);
            l.set_fold(root, folded, parent).unwrap();
            for active in [root, child] {
                for offset in [0, 64] {
                    assert_eq!(offered(&l, active, offset), None);
                }
                assert_eq!(l.plan(NewSubpage { parent: active }, Some(active), true).unwrap_err(), LibraryError::GroupFull);
            }
            assert_eq!(offered(&l, ids[126], 0), Some(ids[126]));
            l.plan(NewPage, Some(root), true).unwrap();
        }
    }
}

#[test]
fn new_subpage_uses_physical_sibling_capacity_not_the_folded_count() {
    let (mut l, _, section) = setup();
    let ids = pages(&mut l, 4095);
    let parent = ids[0];
    assert_eq!(list(&l, section, parent, 0, None).page_list.unwrap().new_subpage, Some(parent));
    apply(&mut l, NewSubpage { parent }, parent);
    l.set_fold(parent, true, parent).unwrap();
    let info = list(&l, section, parent, 0, None).page_list.unwrap();
    assert_eq!(info.total, 4095);
    assert_eq!(info.new_subpage, None);
    assert_eq!(l.plan(NewSubpage { parent }, Some(parent), true).unwrap_err(), LibraryError::Budget);
}

#[test]
fn moving_group_excludes_even_a_pinned_descendant_in_the_next_window() {
    let (mut l, book, section) = setup();
    let ids = pages(&mut l, 68);
    let (root, child, active) = (ids[63], ids[64], ids[65]);
    l.nodes.get_mut(&child).unwrap().level = 1;
    l.nodes.get_mut(&active).unwrap().level = 2;
    let here = Some(section);
    for folded in [false, true] {
        l.set_fold(root, folded, active).unwrap();
        let first = list(&l, section, active, 0, None);
        assert_eq!(first.rows[63].id, root);
        assert!(!first.is_move_anchor(root, here, root));
        assert!(first.is_move_anchor(root, here, ids[62]));
        let next = list(&l, section, active, first.next_offset.unwrap(), None);
        assert_eq!(next.rows[0].id, if folded { active } else { child });
        assert!(next.rows.iter().any(|r| r.id == active));
        assert!(!next.is_move_anchor(root, here, child));
        assert!(!next.is_move_anchor(root, here, active));
        assert!(!next.is_move_anchor(child, here, active));
        assert!(next.is_move_anchor(root, here, ids[66]));
    }
    for placement in [Placement::Before(ids[62]), Placement::End] {
        l.plan(Move { id: root, parent: here, placement }, Some(active), true).unwrap();
    }
    let (other, edit) = l.create(Kind::Section, Some(book), "Other", 1);
    l.apply(&edit);
    let (anchor, edit) = l.create(Kind::Page, Some(other), "Target", 0);
    l.apply(&edit);
    let target = list(&l, other, active, 0, None);
    assert!(target.is_move_anchor(root, Some(other), anchor));
    assert!(!target.is_move_anchor(root, here, anchor));
    let action = Move { id: root, parent: Some(other), placement: Placement::Before(anchor) };
    apply(&mut l, action, active);
    assert_eq!(l.children(Some(other)).iter().map(|n| n.id).collect::<Vec<_>>(), [root, child, active, anchor]);
}

#[test]
fn fold_across_windows_resolves_active_page_among_thousands() {
    let (mut l, _, section) = setup();
    let ids = pages(&mut l, 4096);
    for &id in &ids[64..127] {
        l.nodes.get_mut(&id).unwrap().level = 1;
    }
    let active = ids[4095];
    let before = l.nodes.clone();
    apply(
        &mut l,
        SetPageFold {
            id: ids[63],
            folded: true,
        },
        active,
    );
    let first = list(&l, section, active, 0, None);
    let info = first.page_list.unwrap();
    assert_eq!(info.total, 4033);
    assert_eq!(info.groups[63].descendants, 63);
    assert_eq!(
        list(&l, section, active, first.next_offset.unwrap(), None).rows[0].id,
        ids[127]
    );
    let last = list(&l, section, active, 0, Some(active));
    assert_eq!(last.page_list.unwrap().offset, 4032);
    assert_eq!(last.rows.len(), 1);
    assert_eq!(last.rows[0].id, active);
    assert_eq!(l.nodes, before);
}

#[test]
fn old_library_and_reopen_keep_all_metadata_and_only_pin_the_active_child() {
    fn reopen(l: &Library) -> Library {
        Library::new(Contents {
            nodes: l.nodes.values().cloned().collect(),
            settings: l.settings.clone(),
            next_id: l.next_node,
            recovered_stroke: false,
            kept_draft: None,
            created: false,
            old_copy: None,
            checkpoint_copy: None,
        })
    }
    let (mut original, _, section) = setup();
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| page(&original, n));
    original.settings.insert("future.option".into(), "unchanged".into());
    original.nodes.get_mut(&b).unwrap().level = 1;
    original.nodes.get_mut(&c).unwrap().level = 1;
    let mut l = reopen(&original);
    assert_eq!(list(&l, section, c, 0, None).rows.len(), 4);
    assert_eq!(l.settings, original.settings);
    apply(&mut l, SetPageFold { id: a, folded: true }, c);
    assert_eq!(list(&reopen(&l), section, c, 0, None).rows.len(), 4);
    assert_eq!(l.settings, original.settings);
    assert_eq!(l.settings["future.option"], "unchanged");
    assert_eq!(l.nodes, original.nodes);
    assert_eq!(
        list(&l, section, c, 0, None)
            .rows
            .iter()
            .map(|n| n.id)
            .collect::<Vec<_>>(),
        [a, c, d]
    );
    assert_eq!(list(&l, section, d, 0, None).rows.len(), 2);
    assert_eq!(l.page_position(c).unwrap().index, 2);
    apply(&mut l, SoftDelete { id: b }, d);
    apply(&mut l, RestoreGroup { id: b }, d);
    assert_eq!(list(&l, section, d, 0, None).rows.len(), 4);
    apply(&mut l, SetPageFold { id: a, folded: true }, d);
    apply(&mut l, NewSubpage { parent: a }, a);
    assert_eq!(list(&l, section, d, 0, None).rows.len(), 5);
}

#[test]
fn session_folds_ignore_every_old_preference_and_rejection_preserves_state() {
    for suffix in [String::new(), " �".to_owned(), " bad".to_owned(), " ".repeat(16383), " ".repeat(16385)] {
        let (mut l, _, section) = setup();
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| page(&l, n));
        l.nodes.get_mut(&b).unwrap().level = 1;
        l.settings.insert("nightink.page_folds.v1".into(), format!("{a}{suffix}"));
        let old = l.settings.clone();
        assert_eq!(list(&l, section, d, 0, None).rows.len(), 4);
        l.set_fold(a, true, d).unwrap();
        assert_eq!(
            l.plan(NewSubpage { parent: a }, Some(c), true).unwrap_err(),
            LibraryError::InvalidParent
        );
        let pending = l.plan(NewSubpage { parent: a }, Some(a), true).unwrap();
        assert!(pending.settings.is_empty());
        // Drop the uncommitted plan, as on a writer refusal.
        assert_eq!(list(&l, section, d, 0, None).rows.len(), 3);
        apply(&mut l, SoftDelete { id: b }, d);
        assert!(!l.folded.contains(&a));
        assert_eq!(l.set_fold(a, true, d), Err(LibraryError::InvalidState));
        apply(&mut l, RestoreGroup { id: b }, d);
        assert_eq!(list(&l, section, d, 0, None).rows.len(), 4);
        assert_eq!(l.settings, old);
    }
}

#[test]
fn no_serialized_limit_on_many_session_folds() {
    let (mut l, _, section) = setup();
    let ids = pages(&mut l, 2732);
    for (i, id) in ids.iter().enumerate() {
        let mut n = l.nodes.remove(id).unwrap();
        n.id = 10_000_000_000 + i as Id;
        n.level = (i % 2) as i64;
        l.nodes.insert(n.id, n);
    }
    let active = 10_000_000_000;
    for i in 0..1366 {
        l.set_fold(active + i * 2, true, active).unwrap();
    }
    assert_eq!(list(&l, section, active, 0, None).page_list.unwrap().total, 1366);
    assert!(l.settings.is_empty());
}

#[test]
fn capabilities_use_hidden_peers_and_full_groups_across_display_windows() {
    let (mut l, _, section) = setup();
    let [p, a, b, c] = ["a", "b", "c", "d"].map(|n| page(&l, n));
    for id in [a, b] {
        l.nodes.get_mut(&id).unwrap().level = 1;
    }
    l.set_fold(p, true, b).unwrap();
    let shown = list(&l, section, b, 0, None);
    assert_eq!(shown.rows.iter().map(|n| n.id).collect::<Vec<_>>(), [p, b, c]);
    assert!(shown.page_list.unwrap().groups[1].can_indent);
    l.nodes.get_mut(&c).unwrap().level = 2;
    let shown = l
        .bounded_snapshot(
            LibraryQuery::PageList {
                section,
                offset: 0,
                limit: 1,
                focus: Some(b),
            },
            Some(b),
        )
        .unwrap();
    let group = &shown.page_list.as_ref().unwrap().groups[0];
    assert!(!group.can_indent && group.can_outdent);
    assert_eq!(
        l.plan(Indent { id: b }, Some(b), true).unwrap_err(),
        LibraryError::InvalidLevel
    );
}

#[test]
fn over_limit_legacy_sections_keep_physical_browse_without_structural_authority() {
    let (mut l, _, section) = setup();
    let ids = pages(&mut l, 4097);
    l.nodes.get_mut(&ids[1]).unwrap().level = 1;
    for offset in [0, 64, 4095, 4096] {
        let shown = list(&l, section, ids[0], offset, None);
        let old = l
            .bounded_snapshot(
                LibraryQuery::Children {
                    parent: Some(section),
                    offset,
                    limit: 64,
                },
                Some(ids[0]),
            )
            .unwrap();
        assert_eq!(shown.rows, old.rows);
        assert_eq!(shown.next_offset, old.next_offset);
        let info = shown.page_list.unwrap();
        assert!(!info.complete && info.groups.is_empty() && info.new_subpage.is_none());
    }
    assert_eq!(l.set_fold(ids[0], true, ids[0]), Err(LibraryError::Budget));
    assert_eq!(
        l.plan(Indent { id: ids[2] }, Some(ids[0]), true).unwrap_err(),
        LibraryError::Budget
    );
}

#[test]
fn the_sixty_fourth_page_fits_but_restoring_a_sixty_fifth_does_not() {
    let (mut l, _, section) = setup();
    let ids = pages(&mut l, 65);
    for id in &ids[1..64] {
        l.nodes.get_mut(id).unwrap().level = 1;
    }
    apply(&mut l, SoftDelete { id: ids[20] }, ids[64]);
    let extra = apply(&mut l, NewSubpage { parent: ids[0] }, ids[0]).created.unwrap();
    assert_eq!(
        list(&l, section, ids[64], 0, None).page_list.unwrap().groups[0].descendants,
        63
    );
    assert_eq!(
        l.plan(RestoreGroup { id: ids[20] }, Some(ids[64]), true).unwrap_err(),
        LibraryError::GroupFull
    );
    apply(&mut l, SoftDelete { id: extra }, ids[64]);
    apply(&mut l, RestoreGroup { id: ids[20] }, ids[64]);
    assert_eq!(apply(&mut l, SoftDelete { id: ids[0] }, ids[64]).affected, ids[..64]);
}

#[test]
fn legacy_oversized_group_allows_same_size_reorder_and_shrink_but_not_growth() {
    let (mut l, _, section) = setup();
    let ids = pages(&mut l, 68);
    for id in &ids[1..66] {
        l.nodes.get_mut(id).unwrap().level = 1;
    }
    let active = ids[67];
    let descendants = |l: &Library| list(l, section, active, 0, None).page_list.unwrap().groups[0].descendants;
    assert_eq!(descendants(&l), 65);
    assert_eq!(l.plan(Indent { id: ids[66] }, Some(active), true).unwrap_err(), LibraryError::GroupFull);
    let reorder = Move { id: ids[1], parent: Some(section), placement: Placement::Before(ids[3]) };
    assert!(apply(&mut l, reorder, active).changed);
    assert_eq!(descendants(&l), 65);
    apply(&mut l, SoftDelete { id: ids[65] }, active);
    assert_eq!(descendants(&l), 64); // still oversized, but can keep shrinking
    assert_eq!(l.plan(RestoreGroup { id: ids[65] }, Some(active), true).unwrap_err(), LibraryError::GroupFull);
    apply(&mut l, Outdent { id: ids[64] }, active);
    assert_eq!(descendants(&l), 63);
    assert_eq!(apply(&mut l, SoftDelete { id: ids[0] }, active).affected, ids[..64]);
}
