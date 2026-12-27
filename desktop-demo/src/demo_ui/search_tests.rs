use super::*;
use nightink::demo_bridge::{LibraryScope, LibraryVersion};
use nightink::library::{LibraryReceipt, NameHit};

fn browser() -> Browser {
    let mut b = Browser::default();
    b.follow(
        LibraryVersion {
            scope: LibraryScope {
                opening: 1,
                activation: 1,
                page: Some(10),
            },
            revision: 1,
            position: Some(PagePosition {
                notebook: (1, "کتاب".into()),
                section: (2, "Latin".into()),
                index: 0,
                total: 1,
                previous: None,
                next: None,
            }),
            section_color: None, palette: Default::default(),
            resume: None,
            start: Default::default(),
            whole_eraser: false,
        },
        true,
    );
    b
}

fn hit(id: Id, kind: LibraryKind) -> NameHit {
    let mut row = super::super::tests::fixture().rows.remove(0);
    row.kind = kind;
    row.id = id;
    row.name = format!("نتیجه {id}");
    row.deleted = None;
    row.parent = match kind {
        LibraryKind::Notebook => None,
        LibraryKind::Section => Some(1),
        LibraryKind::Page => Some(2),
    };
    NameHit {
        row,
        notebook: (kind != LibraryKind::Notebook).then(|| (1, "کتاب".into())),
        section: (kind == LibraryKind::Page).then(|| "Latin".into()),
    }
}

fn results(count: usize) -> NameResults {
    NameResults {
        hits: (0..count).map(|i| hit(i as Id + 10, LibraryKind::Page)).collect(),
        earlier: false,
        more: false,
    }
}

fn scene(b: &Browser, g: Geometry) -> Chrome {
    b.scene(
        g,
        Default::default(),
        Some(&PenPalette::default()),
        Look::default(),
        Default::default(),
        Default::default(),
        None,
        0,
        None,
    )
}

#[test]
fn find_preserves_name_drafts_and_move_and_forgets_the_query_on_escape() {
    let mut b = browser();
    b.form(FormKind::Rename(10), "draft");
    b.open_find();
    assert!(b.shelf.search.is_none());
    assert_eq!(String::from_utf16(&b.form.as_ref().unwrap().text).unwrap(), "draft");
    b.leave_form();
    b.moving = Some(hit(10, LibraryKind::Page).row);
    b.open_find();
    assert!(b.shelf.search.is_none());
    b.moving = None;
    b.strip = true;
    b.open_find();
    assert!(!b.strip && b.shelf.open);
    let search = b.shelf.search.as_mut().unwrap();
    for unit in "کتاب💡".encode_utf16() {
        search.edit(unit);
    }
    assert!(search.edit(8));
    assert_eq!(search.text, "کتاب");
    assert!(b.dismissal() == Some(Act::CloseFind));
    b.route(Act::CloseFind, false, None);
    b.open_find();
    assert!(b.shelf.search.as_ref().unwrap().text.is_empty());
}

#[test]
fn every_size_keeps_the_mark_hit_and_breadcrumbs_in_the_results_area() {
    for dpi in [96, 120, 144, 192, 240, 288] {
        let m = Metrics::new(dpi);
        for (w, h) in [
            (320, 180),
            (320, 232),
            (400, 460),
            (480, 530),
            (720, 880),
            (1000, 530),
            (1440, 960),
        ] {
            let mut b = browser();
            b.open_find();
            let g = b.geometry(m, m.px(w), m.px(h), false).unwrap();
            let compact = w < 480;
            let search = b.shelf.search.as_mut().unwrap();
            search.edit(b'L' as u16);
            search.accept(results(64));
            let s = scene(&b, g);
            let rows: Vec<_> = s
                .cells
                .iter()
                .filter(|c| matches!(c.action, Some(Act::Found(_))))
                .collect();
            assert!(!rows.is_empty(), "{w} {h} {dpi}");
            if w == 320 && h == 232 {
                assert_eq!(rows.len(), 2);
            }
            assert_eq!(rows.iter().filter(|c| c.selected).count(), 1);
            assert_eq!(rows[0].subtitle.as_deref(), Some("کتاب"));
            assert_eq!(rows[0].section_name.as_deref(), Some("Latin"));
            for (i, c) in s
                .cells
                .iter()
                .enumerate()
                .filter(|(_, c)| matches!(c.action, Some(Act::Found(_) | Act::MoreResults(_) | Act::CloseFind)))
            {
                let r = c.rect;
                assert!(r.w >= m.px(40) && r.h >= m.px(40));
                assert!(r.y >= g.canvas.y && r.y + r.h <= g.client().h);
                assert!(if compact {
                    r.x >= g.panel.x && r.x + r.w <= g.client().w
                } else {
                    r.x >= 0 && r.x + r.w <= g.canvas.x
                });
                assert_eq!(s.hit(r.x.into(), r.y.into()), Some(i));
                assert_eq!(s.hit((r.x + r.w - 1).into(), (r.y + r.h - 1).into()), Some(i));
            }
            if let Some(a) = s
                .cells
                .iter()
                .find_map(|c| c.action.clone().filter(|a| matches!(a, Act::MoreResults(_))))
            {
                b.route_at(g, a, false, None);
                let next = scene(&b, g);
                assert!(next
                    .cells
                    .iter()
                    .any(|c| c.selected && c.action == Some(Act::Found(10 + rows.len() as Id))));
            } else {
                assert!(w == 320);
            }
        }
    }
}

#[test]
fn results_refresh_by_id_or_first_and_edits_retire_old_targets() {
    let mut b = browser();
    b.open_find();
    let s = b.shelf.search.as_mut().unwrap();
    s.edit(b'a' as u16);
    s.accept(results(64));
    s.step(true);
    s.step(true);
    s.step(false);
    assert_eq!(s.current(), Some(11));
    s.refresh();
    assert!(s.current().is_none());
    let mut fresh = results(4);
    fresh.hits.rotate_right(1);
    s.accept(fresh);
    assert_eq!(s.current(), Some(11));
    s.refresh();
    s.accept(results(1));
    assert_eq!(s.current(), Some(10));
    let mut many = results(64);
    many.more = true;
    s.accept(many);
    s.more(64);
    assert!(s.results.is_none());
    assert_eq!(s.window, NameWindow::After(73));
    s.edit(b'b' as u16);
    assert_eq!(s.window, NameWindow::First);
    let g = Geometry::new(Metrics::new(96), 1440, 900).unwrap();
    assert!(b.route_at(g, Act::Found(10), false, None).is_none());
    assert!(!b.send_find(|rev, text, window| {
        assert_eq!((rev, text, window), (1, "ab", NameWindow::First));
        Err(TryError::Busy)
    }));
    assert!(!b.querying_search);
}

#[test]
fn exact_result_opens_by_id_and_only_wide_windows_retain_the_query() {
    for w in [320, 480, 720, 1000, 1440] {
        let mut b = browser();
        b.open_find();
        let g = b.geometry(Metrics::new(96), w, 600, false).unwrap();
        let s = b.shelf.search.as_mut().unwrap();
        s.edit(b'a' as u16);
        s.accept(results(2));
        assert_eq!(
            b.route_at(g, Act::Found(11), false, None),
            Some(LibraryAction::SelectPage { id: 11 })
        );
        b.finish_form_action(&LibraryResult::Action(Ok(LibraryReceipt {
            changed: true,
            affected: vec![],
            created: None,
            page: Some(11),
        })));
        assert_eq!(b.shelf.search.is_some(), w >= 1000);
        b.open_find();
        b.shelf.search.as_mut().unwrap().accept(NameResults {
            hits: vec![hit(20, LibraryKind::Section)],
            earlier: false,
            more: false,
        });
        assert_eq!(
            b.route_at(g, Act::Found(20), false, None),
            Some(LibraryAction::SelectSection {
                id: 20,
                preferred: None
            })
        );
        b.finish_form_action(&LibraryResult::Action(Err(LibraryError::StaleNode)));
        assert!(b.shelf.search.as_ref().unwrap().results.is_none());
        b.shelf.search.as_mut().unwrap().accept(NameResults {
            hits: vec![hit(30, LibraryKind::Notebook)],
            earlier: false,
            more: false,
        });
        assert!(b.route_at(g, Act::Found(30), false, None).is_none());
        assert!(b.shelf.search.is_none());
        assert_eq!(b.shelf.book, Some(30));
    }
}

#[test]
fn legacy_sections_without_full_order_still_offer_find_in_manage() {
    let mut b = browser();
    b.position = None;
    b.open_find();
    let g = b.geometry(Metrics::new(96), 1440, 880, false).unwrap();
    let s = b.shelf.search.as_mut().unwrap();
    s.edit(b'a' as u16);
    s.accept(results(2));
    assert!(scene(&b, g).cells.iter().any(|c| c.action == Some(Act::Found(10))));
    assert_eq!(
        b.route_at(g, Act::Found(11), false, None),
        Some(LibraryAction::SelectPage { id: 11 })
    );
    b.finish_form_action(&LibraryResult::Action(Ok(LibraryReceipt {
        changed: true,
        affected: vec![],
        created: None,
        page: Some(11),
    })));
    assert!(matches!(
        b.query(),
        nightink::library::LibraryQuery::PageList { section: 2, .. }
    ));
}

#[test]
fn supplementary_scalar_is_admitted_or_rejected_whole_at_the_byte_limit() {
    let mut s = Search::default();
    let pair: Vec<_> = "💡".encode_utf16().collect();
    s.text = "a".repeat(253);
    s.accept(results(1));
    assert!(!s.edit(pair[0]));
    assert!(s.high.is_none());
    assert!(!s.edit(pair[1]));
    assert_eq!(s.text, "a".repeat(253));
    assert_eq!(s.current(), Some(10)); // rejected text did not retire results
    assert!(s.edit(8));
    assert!(!s.edit(pair[0]));
    assert_eq!(s.text, "a".repeat(252));
    assert!(s.edit(pair[1]));
    assert_eq!(s.text.len(), MAX_LIBRARY_NAME_BYTES);
    assert!(s.text.ends_with('💡'));
    assert!(s.edit(8));
    assert_eq!(s.text, "a".repeat(252));
    assert!(!s.edit(pair[1]));
    assert!(!s.edit(pair[0]));
    assert!(s.edit(b'b' as u16));
    assert!(s.text.ends_with("ab"));
}

#[test]
fn crossing_64_in_both_directions_marks_the_adjacent_id() {
    let mut s = Search::default();
    let mut first = results(64);
    first.more = true;
    s.accept(first.clone());
    for _ in 1..64 {
        s.step(true);
    }
    assert_eq!(s.current(), Some(73));
    s.step(true);
    assert_eq!(s.window, NameWindow::After(73));
    assert!(s.current().is_none());
    s.accept(NameResults {
        hits: vec![hit(74, LibraryKind::Page)],
        earlier: true,
        more: false,
    });
    assert_eq!(s.current(), Some(74));
    s.step(false);
    assert_eq!(s.window, NameWindow::Before(74));
    assert!(s.current().is_none());
    s.accept(first);
    assert_eq!(s.current(), Some(73));
    s.step(true);
    assert_eq!(s.window, NameWindow::After(73));
    s.refresh();
    assert_eq!(s.window, NameWindow::At(73));
    assert!(s.current().is_none());
    s.accept(NameResults {
        hits: vec![hit(73, LibraryKind::Page)],
        earlier: true,
        more: false,
    });
    assert_eq!(s.current(), Some(73));
}

#[test]
fn marked_enter_binds_book_and_page_to_exact_paint_scope_id_and_revision() {
    for kind in [LibraryKind::Notebook, LibraryKind::Section, LibraryKind::Page] {
        let mut b = browser();
        b.open_find();
        let g = b.geometry(Metrics::new(96), 1440, 900, false).unwrap();
        let mut version = LibraryVersion {
            scope: b.scope.unwrap(), revision: b.revision, position: b.position.clone(),
            section_color: None, palette: Default::default(), resume: None, start: Default::default(), whole_eraser: false,
        };
        let s = b.shelf.search.as_mut().unwrap();
        s.edit(b'a' as u16);
        s.accept(NameResults {
            hits: vec![hit(25, kind), hit(26, kind)],
            ..NameResults::default()
        });
        let mut shown = scene(&b, g);
        let tag = PaintTag { generation: 1, raster: 2 };
        let proof: crate::demo_ui::FindEnter = b.marked_result(&shown, tag, &version).unwrap();
        assert_eq!(proof.id, 25);
        assert_ne!(b.marked_result(&shown, PaintTag { raster: 3, ..tag }, &version), Some(proof));
        version.revision += 1;
        assert!(b.marked_result(&shown, tag, &version).is_none());
        version.revision -= 1;
        version.scope.activation += 1;
        assert!(b.marked_result(&shown, tag, &version).is_none());
        version.scope.activation -= 1;
        shown.cells[proof.hit.index].selected = false;
        assert!(b.marked_result(&shown, tag, &version).is_none());
        shown.cells[proof.hit.index].selected = true;
        b.shelf.search.as_mut().unwrap().step(true);
        assert!(b.marked_result(&shown, tag, &version).is_none());
        assert_ne!(b.marked_result(&scene(&b, g), tag, &version), Some(proof));
        b.shelf.search.as_mut().unwrap().edit(b'b' as u16);
        assert!(b.marked_result(&shown, tag, &version).is_none());
    }
}

#[test]
fn refresh_of_a_later_window_keeps_neighbours_and_never_marks_a_provisional_row() {
    let mut s = Search::default();
    s.edit(b'a' as u16);
    s.window = NameWindow::After(9);
    let mut later = results(3);
    later.earlier = true;
    s.accept(later.clone());
    s.step(true);
    s.refresh();
    s.refresh(); // Another version before the refreshed reply.
    assert_eq!(s.window, NameWindow::After(9));
    assert!(s.current().is_none());
    s.accept(later.clone());
    assert_eq!(s.current(), Some(11));
    assert_eq!(s.mark, 1);
    s.refresh();
    later.hits.remove(1);
    s.accept(later);
    assert_eq!(s.window, NameWindow::At(11));
    assert!(s.results.is_none());
    s.edit(b'b' as u16);
    assert_eq!(s.window, NameWindow::First);
    s.accept(results(3));
    assert_eq!(s.current(), Some(10));
}

// Use the portable pump and the same two gates as the shell. No native key,
// input queue, focus call, frame presentation or owner thread is involved.
fn ready_life() -> crate::demo_lifecycle::Life<crate::pump_tests::Fake> {
    use crate::demo_lifecycle::{Life, Scope};
    let scope = Scope { session: 1, library: 1, page: 10, activation: 1 };
    let mut life = Life::new(scope, crate::demo_view::Viewport::new(1., 0.).unwrap(), crate::pump_tests::Fake::default());
    life.show(life.desired().unwrap());
    life
}

#[test]
fn enter_opens_book_or_page_once_only_after_maintenance_recheck() {
    use crate::demo_lifecycle::{After, Before};
    for kind in [LibraryKind::Notebook, LibraryKind::Page] {
        for case in ["same", "retired", "mark", "owner", "read", "edit", "focus", "loss", "close", "action"] {
            let mut life = ready_life();
            let mut b = browser();
            b.open_find();
            let mut version = LibraryVersion {
                scope: b.scope.unwrap(), revision: b.revision, position: b.position.clone(),
                section_color: None, palette: Default::default(), resume: None, start: Default::default(), whole_eraser: false,
            };
            let g = b.geometry(Metrics::new(96), 1440, 900, false).unwrap();
            let s = b.shelf.search.as_mut().unwrap();
            s.edit(b'a' as u16);
            s.accept(NameResults { hits: vec![hit(25, kind), hit(26, kind)], ..Default::default() });
            let shown = scene(&b, g);
            let tag = PaintTag { generation: life.desired().unwrap(), raster: 9 };
            life.pump_before(Before::default());
            assert!(b.find_ready(&mut life, true, false));
            let mark = b.marked_result(&shown, tag, &version).unwrap();
            life.stage_touch_control(mark.hit);
            life.during_dispatch(false, false);
            let hit = life.finish_control(Some(tag)).unwrap();
            assert!(mark.rechecked(b.marked_result(&shown, tag, &version), hit, None));
            assert!(life.finish_control(Some(tag)).is_none());
            let mut action = b.stage_command(&shown, hit, &mut life).unwrap();
            life.pump_after(After { maintenance: true, close: case == "close", lost: false });
            match case {
                "retired" => life.retire_frame(),
                "mark" => b.shelf.search.as_mut().unwrap().step(true),
                "owner" => version.revision += 1,
                "read" => b.querying_search = true,
                "edit" => b.action_pending = true,
                "action" => action = Act::Found(26),
                _ => {}
            }
            let fresh = b.find_ready(&mut life, case != "focus", case == "loss")
                .then(|| b.marked_result(&shown, tag, &version)).flatten();
            let allowed = mark.rechecked(fresh, hit, Some(&action));
            assert_eq!(allowed, case == "same", "{kind:?}, {case}");
            if allowed {
                let request = b.route_at(g, action, false, None);
                if kind == LibraryKind::Notebook {
                    assert!(request.is_none() && b.shelf.search.is_none());
                    assert_eq!(b.shelf.book, Some(25));
                } else {
                    assert_eq!(request, Some(LibraryAction::SelectPage { id: 25 }));
                    assert!(b.opening_match.is_some());
                }
            } else {
                assert!(b.opening_match.is_none() && b.shelf.book != Some(25));
            }
            assert!(life.finish_control(Some(tag)).is_none());
        }
    }
}

#[test]
fn find_and_shape_chooser_never_leave_a_hidden_search_or_clear_a_warning() {
    // Mirror refresh: fit the changed client, revoke the old proof, then build
    // the first scene. A same-size overlay still changes the canvas geometry.
    let m = Metrics::new(120);
    for (width, height) in [(1440, 880), (320, 232), (720, 600)] {
        let (w, h) = (m.px(width), m.px(height));
        for query in [Status::Warning("List unavailable. Try again."), Status::Uncertain] {
            let mut life = ready_life();
            let mut b = browser();
            b.fit_client(m, w, h, true, false);
            let before = b.geometry(m, w, h, false).unwrap();
            assert_eq!(before.strip, width == 320);
            assert!(!b.shelf.open);
            b.query_status = query;
            b.status = Status::Info("Saved");
            assert!(b.find_ready(&mut life, true, false));
            b.open_find();
            b.fit_client(m, w, h, false, false);
            let found = b.geometry(m, w, h, false).unwrap();
            assert_ne!(before, found);
            life.resize_or_presentation_lost();
            b.retire_list_for_geometry();
            let warned = |b: &Browser, g| scene(b, g).cells.iter()
                .any(|c| c.role == Role::Warning && c.text == query.panel().0);
            assert!(warned(&b, found));
            b.status = Status::Warning("Save failed");
            let expected = if matches!(query, Status::Uncertain) { query } else { b.status };
            assert!(scene(&b, found).cells.iter().any(|c| c.role == Role::Warning && c.text == expected.panel().0));
            let lost = b.scene(found, Default::default(), Some(&PenPalette::default()), Look::default(),
                Default::default(), Default::default(), None, 2, None);
            assert!(lost.cells[0].action == Some(Act::Acknowledge(2)));
            assert!(lost.cells.iter().skip(1).all(|c| c.action.is_none() || c.disabled(true)));
            if width == 720 {
                b.status = Status::default();
                let search = b.shelf.search.as_mut().unwrap();
                search.edit(b'a' as u16);
                search.accept(results(2));
                assert!(scene(&b, found).cells.iter().any(|c| c.action == Some(Act::Found(11))));
                b.take_tool(&mut life, Act::OpenShapes);
                b.fit_client(m, w, h, false, false);
                let shapes = b.geometry(m, w, h, false).unwrap();
                assert_ne!(found, shapes);
                life.resize_or_presentation_lost();
                b.retire_list_for_geometry();
                assert!(warned(&b, shapes));
                assert!(b.route_at(shapes, Act::Found(11), false, None).is_none());
                assert!(b.opening_match.is_none());
            }
            assert!(b.escape(&mut life));
            b.route(Act::Up, false, None); // Navigation must not carry the old query warning.
            b.retire_list_for_geometry();
            assert!(b.query_status.text().is_empty());
            b.query_status = Status::Info("Loading");
            b.retire_list_for_geometry();
            assert!(b.query_status.text().is_empty());
        }
    }
    let mut life = ready_life();
    let mut b = browser();
    b.query_status = Status::Uncertain;
    b.status = Status::Warning("Save failed");
    b.open_find();
    let g = b.geometry(Metrics::new(120), 400, 290, false).unwrap();
    assert!(scene(&b, g).cells.iter().any(|c| c.role == Role::Warning && c.text == Status::Uncertain.panel().0));
    b.take_tool(&mut life, Act::OpenShapes);
    assert!(b.shapes_open && b.shelf.search.is_none() && life.shape.is_none());
    b.open_find();
    assert!(!b.shapes_open && b.dismissal() == Some(Act::CloseFind));
    b.querying_search = true;
    assert!(!b.find_ready(&mut life, true, false));
    assert!(b.escape(&mut life)); // retire the query, not the outstanding mailbox read
    assert!(b.shelf.search.is_none() && b.reading_lists());
    assert!(matches!(b.query_status, Status::Uncertain));
    assert_eq!(b.status.text(), "Save failed");
}
