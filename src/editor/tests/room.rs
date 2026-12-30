use super::*;
use crate::model::{encode_body, Look, WritingStart, Xform};
use crate::page_edit::{PageEdit, Room};

fn stroke(x: f32, ys: &[f32]) -> Stroke {
    Stroke { samples: ys.iter().map(|&y| Sample { x, y, p: 0.75 }).collect(), color: [19, 84, 177], highlighter: true, width_pt: 2. }
}
fn pull(at: f32, dy: f32) -> PageEdit {
    PageEdit::Room(Room::pull(Look { spacing: 24., ..Look::default() }, at, at + dy, 1.))
}
fn disk(e: &Editor) -> Vec<Item> { e.store.read_page(e.page_id().unwrap()).unwrap() }

#[test]
fn whole_lines_at_zoom_rtl_thresholds_and_blank() {
    for scale in [0.25, 0.75, 1., 2., 4.] {
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            for lines in [Lines::Grid, Lines::Ruled, Lines::Blank, Lines::Dotted,
                Lines::Keywords, Lines::Columns, Lines::Checklist] {
                for spacing in [24., 33.12, 42.] {
                    let paper = Look { start, lines, spacing, ..Look::default() };
                    let r = Room::pull(paper, 120., 120. - 2.8 * spacing, 1. / scale);
                    assert_eq!(paper.paper_guides().spacing_pt, (lines != Lines::Blank).then_some(f64::from(spacing)));
                    if lines == Lines::Blank {
                        assert_eq!(r.lines(), None);
                        assert_eq!(r.distance(), (120. - 2.8 * spacing) - 120.);
                    } else {
                        assert_eq!(r.lines(), Some(-3));
                        assert_eq!(r.distance(), -3. * spacing);
                    }
                    assert_eq!(Room::pull(paper, 100., 100. + 5.9 / scale, 1. / scale).distance(), 0.);
                }
            }
        }
    }
    let p = Look { spacing: 24., ..Look::default() };
    assert_eq!(Room::pull(p, 0., 11.99, 1.).distance(), 0.);
    assert_eq!(Room::pull(p, 0., 12., 2.).distance(), 24.);
}

#[test]
fn crossing_shapes_midpoint_and_off_screen_ink_include_unflushed_lift() {
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    let mut before = vec![];
    for (n, (x, ys)) in [(10., &[30., 830.][..]), (22., &[400., 600.]), (2900., &[130., 990., 945., 990.]),
        (20., &[65000., 65010.])].into_iter().enumerate() {
        let token = e.reserve_contact(n as u64 + 1, 2).unwrap();
        let s = stroke(x, ys);
        before.push(Item::ink(token.id, token.z, s.clone()));
        e.accept_stroke(token, s, 3).unwrap();
        if n < 3 { e.flush(4); }
    }
    assert!(e.page_edit(pull(500., 50.), 5, |_| true).unwrap().0);
    let moved = disk(&e);
    assert_eq!(moved.len(), 4);
    for (n, (a, b)) in before.iter().zip(&moved).enumerate() {
        let mut expected = a.clone();
        if n >= 2 {
            let Body::Ink(s) = &mut expected.body else { unreachable!() };
            for p in &mut s.samples { p.y += 48.; }
            expected.bounds = crate::model::ink_bounds(s);
        }
        assert_eq!(&expected, b);
        assert_eq!(encode_body(&expected.body), encode_body(&b.body));
    }
    assert!(e.undo(6).unwrap());
    assert_eq!(disk(&e), before);
    assert!(e.redo(7).unwrap());
    assert!(closed(e).clean());
    let e = Editor::open(&t.file(), 10).unwrap();
    assert_eq!(disk(&e), moved);
    assert!(closed(e).clean());
}

#[test]
fn spanning_picture_and_ink_move_as_one_or_neither() {
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    let mut dib = vec![0; 40 + 80 * 80 * 4];
    dib[0] = 40; dib[4] = 80; dib[8] = 80; dib[12] = 1; dib[14] = 32;
    e.paste(crate::image_asset::parse_dib(&dib).unwrap().into(), Rect::new((0., 0.), (100., 100.)), 1., 1).unwrap();
    let t1 = e.reserve_contact(2, 2).unwrap();
    e.accept_stroke(t1, stroke(75., &[45., 80.]), 3).unwrap();
    e.flush(4);
    let before = disk(&e);
    let r = before[0].bounds;
    let at = r.y0 + r.h() / 4.;
    assert!(r.y0 < at && at < r.y1);
    let db = Db::open_existing(&t.file()).unwrap();
    db.exec("CREATE TRIGGER refuse BEFORE INSERT ON item WHEN NEW.kind=1 BEGIN SELECT RAISE(ABORT,'full'); END").unwrap();
    assert_eq!(e.page_edit(pull(at, 24.), 6, |_| true), Err(EditError::PictureNotSaved));
    assert_eq!(disk(&e), before);
    db.exec("DROP TRIGGER refuse").unwrap();
    drop(db);
    assert!(e.page_edit(pull(at, 24.), 7, |_| true).unwrap().0);
    let moved = before.iter().map(|i| i.transformed(Xform::shift(0., 24.))).collect::<Vec<_>>();
    assert_eq!(disk(&e), moved);
    assert!(e.undo(8).unwrap());
    assert_eq!(disk(&e), before);
    assert!(e.redo(9).unwrap());
    assert!(closed(e).clean());
    let e = Editor::open(&t.file(), 10).unwrap();
    assert_eq!(disk(&e), moved);
    assert!(closed(e).clean());
}

#[test]
fn closing_keeps_a_gap_at_exact_tangency_and_never_uses_an_incomplete_index() {
    let mut p = Page::new(1);
    p.load(vec![Item::ink(1, 1, stroke(3000., &[10., 50.])), Item::ink(2, 2, stroke(0., &[124., 180.]))]);
    let plan = |page: &Page, action: PageEdit| action.plan_items(page, &[], || unreachable!());
    assert_eq!(plan(&p, pull(70., -100.)), Err(EditError::NoPage));
    p.loaded = true;
    let (edit, _, _) = plan(&p, pull(70., -100.)).unwrap();
    assert_eq!(edit.len(), 1);
    p.apply(&edit);
    assert_eq!(p.items[&2].stroke().unwrap().samples[0].y, 76.);
    assert!(p.items[&2].bounds.y0 > p.items[&1].bounds.y1);
    let blank = Look { lines: Lines::Blank, ..Look::default() };
    let (edit, _, _) = plan(&p, PageEdit::Room(Room::pull(blank, 56., 10., 1.))).unwrap();
    p.apply(&edit);
    assert!(p.items[&2].bounds.y0 > p.items[&1].bounds.y1);
    assert_eq!(p.items[&2].bounds.y0 - p.items[&1].bounds.y1, 1. / crate::model::GRID);
    assert!(plan(&p, pull(56., -100.)).unwrap().0.is_empty());
}

#[test]
fn above_selection_cap_is_one_transaction_one_undo_and_one_redo() {
    let t = Dir::new();
    let e = Editor::open(&t.file(), 0).unwrap();
    let page = e.page_id().unwrap();
    let count = MAX_ATOMIC_ITEMS as Id + 1;
    let before = (1..=count).map(|id| Item::ink(id, id, stroke(2., &[id as f32 * 10.]))).collect::<Vec<_>>();
    e.store.save(before.iter().map(|i| Op::PutItem { page, item: Arc::new(i.clone()) }).collect());
    assert_eq!(disk(&e), before);
    assert!(closed(e).clean());
    let mut e = Editor::open(&t.file(), 10).unwrap();
    assert_eq!(e.page_edit(PageEdit::Transform { ids: (1..=count).collect(), by: Xform::shift(0., 24.) }, 11, |_| true), Err(EditError::QueueFull));
    assert!(e.page_edit(pull(0., 24.), 12, |_| true).unwrap().0);
    let after = before.iter().map(|i| i.transformed(Xform::shift(0., 24.))).collect::<Vec<_>>();
    assert_eq!(disk(&e), after);
    assert!(e.undo(13).unwrap());
    assert_eq!(disk(&e), before);
    assert!(!e.can_undo());
    assert!(e.redo(14).unwrap());
    assert!(!e.can_redo());
    assert!(closed(e).clean());
    let e = Editor::open(&t.file(), 20).unwrap();
    assert_eq!(disk(&e), after);
    assert!(closed(e).clean());
}

#[test]
fn count_bytes_and_page_end_refuse_the_whole_move() {
    for (count, samples, last, error) in [(MAX_ROOM_ITEMS + 1, 1, 25., EditError::QueueFull),
        (46, MAX_STROKE_SAMPLES, 25., EditError::QueueFull), (2, 1, MAX_COORD - 5., EditError::PageTooLong)] {
        let mut page = Page::new(7);
        page.loaded = true;
        page.load((1..=count).map(|n| Item::ink(n as Id, n as Id,
            stroke(10., &vec![if n == count { last } else { 20. }; samples]))).collect());
        let before = page.items.clone();
        assert_eq!(pull(5., 24.).plan(&mut page, &[], || unreachable!()), Err(error));
        assert_eq!(page.items, before);
    }
}

#[test]
fn a_tiny_blank_gap_cannot_move_only_the_nearer_marks() {
    let mut page = Page::new(4);
    page.loaded = true;
    page.load(vec![Item::ink(1, 1, stroke(0., &[10.])),
        Item::ink(2, 2, stroke(0., &[12. + 2. / crate::model::GRID])),
        Item::ink(3, 3, stroke(0., &[900_000.]))]);
    let before = page.items.clone();
    let blank = Look { lines: Lines::Blank, ..Look::default() };
    let action = PageEdit::Room(Room::pull(blank, 11., 0., 1.));
    assert!(action.plan(&mut page, &[], || unreachable!()).unwrap().0.is_empty());
    assert_eq!(page.items, before);
}

#[test]
fn signed_picture_and_ink_at_the_room_limit_replay_together_and_reopen() {
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    let page = e.page_id().unwrap();
    let mut dib = vec![0; 40 + 16 * 16 * 4];
    dib[0] = 40; dib[4] = 16; dib[8] = 16; dib[12] = 1; dib[14] = 32;
    let view = Rect::new((-7850., -150.), (-7750., -50.));
    assert!(e.paste(crate::image_asset::parse_dib(&dib).unwrap().into(), view, 1., 1).unwrap());
    assert_eq!(e.history_head(true).unwrap().unwrap().2, MAX_ATOMIC_ITEMS);
    let picture = disk(&e).pop().unwrap();
    assert!(picture.bounds.x1 < -7700. && picture.bounds.y1 < 0.);
    e.store.save((1..MAX_ROOM_ITEMS as Id).map(|i| {
        let ink = Item::ink(picture.id + i, picture.z + i, stroke(-7800., &[-100.]));
        Op::PutItem { page, item: Arc::new(ink) }
    }).collect());
    let before = disk(&e);
    assert_eq!(before.len(), MAX_ROOM_ITEMS);
    assert!(closed(e).clean());

    let mut e = Editor::open(&t.file(), 2).unwrap();
    // The highest mark is above zero: allow closing the existing signed
    // gutter by one line, not a jump to zero or an unbounded pull upward.
    assert!(e.page_edit(pull(-112., -120.), 3, |_| true).unwrap().0);
    let after: Vec<_> = before.iter().map(|i| i.transformed(Xform::shift(0., -24.))).collect();
    assert_eq!(disk(&e), after);
    let (_, changes, cap) = e.history_head(true).unwrap().unwrap();
    assert_eq!((changes.len(), cap), (MAX_ROOM_ITEMS, MAX_ROOM_ITEMS));
    // Picture replay must check the ceiling too, before touching the page.
    let back: Edit = changes.iter().rev().map(Change::reversed).collect();
    assert_eq!(e.apply_history(&back, ops_of(&back), MAX_ATOMIC_ITEMS), Err(EditError::QueueFull));
    assert_eq!(disk(&e), after);
    assert!(e.undo(4).unwrap());
    assert_eq!(disk(&e), before);
    assert!(!e.can_undo());
    assert!(e.redo(5).unwrap());
    assert_eq!(disk(&e), after);
    assert!(!e.can_redo());
    assert!(closed(e).clean());
    let e = Editor::open(&t.file(), 6).unwrap();
    assert_eq!(disk(&e), after);
    assert!(!e.can_undo());
    assert!(closed(e).clean());
}

#[test]
fn signed_gap_and_page_end_respect_the_stationary_mark_and_picture_rect() {
    let mut p = Page::new(7);
    p.loaded = true;
    p.load(vec![Item::ink(1, 1, stroke(-7800., &[-200.])), Item::ink(2, 2, stroke(0., &[-125.]))]);
    let (shift, _, _) = pull(-180., -120.).plan_items(&p, &[], || unreachable!()).unwrap();
    p.apply(&shift);
    assert_eq!(p.items[&1].stroke().unwrap().samples[0].y, -200.);
    assert_eq!(p.items[&2].stroke().unwrap().samples[0].y, -197.);
    assert!(p.items[&1].bounds.y1 < p.items[&2].bounds.y0);

    let mut top = Page::new(2);
    top.loaded = true;
    top.load(vec![Item::ink(1, 1, stroke(-MAX_COORD, &[-MAX_COORD + 5.]))]);
    assert!(pull(-MAX_COORD, -24.).plan_items(&top, &[], || unreachable!()).unwrap().0.is_empty());

    let mut image = Item::image(3, 3, 3, Rect::new((-MAX_COORD, -170.), (-7800., -120.)));
    image.bounds.y0 = -500.; // falsely appears to stay behind
    p.load(vec![image]);
    assert_eq!(pull(-180., 24.).plan_items(&p, &[], || unreachable!()), Err(EditError::InvalidInk));
    let mut edge = Page::new(1);
    edge.loaded = true;
    edge.load(vec![Item::image(1, 1, 1, Rect::new((-MAX_COORD, MAX_COORD - 80.), (-7800., MAX_COORD)))]);
    assert_eq!(pull(0., 24.).plan_items(&edge, &[], || unreachable!()), Err(EditError::PageTooLong));
}

fn stored_room_page(t: &Dir, items: &[Item]) -> Editor {
    let e = Editor::open(&t.file(), 0).unwrap();
    let page = e.page_id().unwrap();
    e.store.save(items.iter().map(|item| Op::PutItem { page, item: Arc::new(item.clone()) }).collect());
    assert_eq!(disk(&e), items);
    assert!(closed(e).clean());
    Editor::open(&t.file(), 1).unwrap()
}

#[test]
fn a_conservative_offscreen_index_does_not_move_the_wrong_stroke_or_hide_a_gap() {
    let t = Dir::new();
    let mut a = Item::ink(1, 1, stroke(-7800., &[50.]));
    a.bounds.y1 = 201.; // Actual 49..51. The index midpoint is below the pull.
    let b = Item::ink(2, 2, stroke(-7800., &[140.]));
    let before = vec![a.clone(), b.clone()];
    let mut e = stored_room_page(&t, &before);
    for dy in [24., -24.] {
        let after = vec![a.clone(), b.transformed(Xform::shift(0., dy))];
        assert!(e.page_edit(pull(100., dy), 2, |_| true).unwrap().0);
        assert_eq!(e.history_head(true).unwrap().unwrap().1.len(), 1);
        assert_eq!(disk(&e), after);
        assert!(e.undo(3).unwrap());
        assert_eq!(disk(&e), before);
        assert!(!e.can_undo());
        assert!(e.redo(4).unwrap());
        assert_eq!(disk(&e), after);
        assert!(e.undo(5).unwrap());
    }
    // Moving the padded row would silently rewrite its index. Refusing it
    // must keep the previous redo, including the original untouched box.
    assert_eq!(e.page_edit(pull(10., 24.), 6, |_| panic!("unexpected preview")), Err(EditError::InvalidInk));
    assert!(e.can_redo() && !e.can_undo());
    assert_eq!(disk(&e), before);
    assert!(closed(e).clean());
}

#[test]
fn a_false_stationary_index_cannot_admit_an_overlap_or_publish_history() {
    let t = Dir::new();
    let mut a = Item::ink(1, 1, stroke(-7800., &[126.]));
    a.bounds.y0 = 49.;
    a.bounds.y1 = 51.;
    let before = vec![a, Item::ink(2, 2, stroke(-7800., &[150.]))];
    let mut e = stored_room_page(&t, &before);
    let stamp = e.loaded_current_page().unwrap().guide_stamp.clone();
    assert_eq!(e.page_edit(pull(100., -24.), 2, |_| panic!("unexpected preview")), Err(EditError::InvalidInk));
    let page = e.loaded_current_page().unwrap();
    assert!(Arc::ptr_eq(&stamp, &page.guide_stamp));
    for item in &before { assert_eq!(page.items[&item.id].as_ref(), item); }
    assert!(!e.can_undo() && !e.can_redo());
    assert_eq!(disk(&e), before);
    assert!(closed(e).clean());
}

#[test]
fn invalid_hidden_samples_and_width_refuse_the_whole_pull() {
    for bad in 0..5 {
        let mut a = Item::ink(1, 1, stroke(-7800., &[50.]));
        let Body::Ink(s) = &mut a.body else { unreachable!() };
        match bad {
            0 => s.samples[0].x = f32::NAN,
            1 => s.samples[0].p = 1.5,
            2 => s.samples[0].y = -MAX_COORD - 1.,
            3 => s.samples.clear(),
            _ => s.width_pt = f32::INFINITY,
        }
        let mut page = Page::new(1);
        page.loaded = true;
        page.load(vec![a, Item::ink(2, 2, stroke(0., &[140.]))]);
        let stamp = page.guide_stamp.clone();
        assert_eq!(pull(100., 24.).plan(&mut page, &[], || unreachable!()), Err(EditError::InvalidInk));
        assert!(Arc::ptr_eq(&stamp, &page.guide_stamp));
    }
}

#[test]
fn a_far_ink_segment_must_translate_without_collapsing() {
    let t = Dir::new();
    let near = Item::ink(1, 1, stroke(20., &[140.]));
    let far = Item::ink(2, 2, stroke(20., &[524287.96875, 524288.]));
    let before = vec![near, far];
    let mut e = stored_room_page(&t, &before);
    assert_eq!(e.page_edit(pull(100., 24.), 2, |_| panic!("unexpected preview")), Err(EditError::InvalidInk));
    assert!(!e.can_undo() && !e.can_redo());
    assert_eq!(disk(&e), before);
    // The same points are exactly representable one line higher.
    assert!(e.page_edit(pull(100., -24.), 3, |_| true).unwrap().0);
    let shifted: Vec<_> = before.iter().map(|i| i.transformed(Xform::shift(0., -24.))).collect();
    assert_eq!(disk(&e), shifted);
    assert!(e.undo(4).unwrap());
    assert_eq!(disk(&e), before);
    assert!(closed(e).clean());
}

#[test]
fn picture_shift_checks_both_edges_and_span_but_allows_subgrid_rounding() {
    for (a, b, allowed) in [(524287.96875, 524288.0625, false), (127.1, 137.3, true)] {
        let mut page = Page::new(1);
        page.loaded = true;
        let mut dib = vec![0u8; 44];
        dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
        page.pictures.insert(3, crate::image_asset::parse_dib(&dib).unwrap().into());
        let image = Item::image(1, 1, 3, Rect::new((10., a), (30., b)));
        let moved = image.transformed(Xform::shift(0., 24.));
        assert!(moved.bounds.h() > 0.);
        assert_ne!(f64::from(moved.bounds.y0) - f64::from(a), 24.);
        page.load(vec![image, Item::ink(2, 2, stroke(15., &[140.]))]);
        let before = page.items.clone();
        let result = pull(100., 24.).plan(&mut page, &[], || unreachable!());
        if allowed {
            assert_eq!(result.unwrap().0.len(), 2);
            assert_eq!(page.items[&1].as_ref(), &moved);
        } else {
            assert_eq!(result, Err(EditError::InvalidInk));
            assert_eq!(page.items, before);
        }
    }
}

#[test]
fn guided_long_page_moves_picture_and_hidden_ink_by_one_exact_delta() {
    // At 70,000 pt the codec's 33.12109375 is a half-step between f32s.
    // Snap 33.12 directly to 1/128 pt, including a clamped upward pull.
    for (lines, delta) in [(1, 33.1171875_f32), (-1, -33.1171875), (-3, -33.1171875)] {
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let page = e.page_id().unwrap();
        let mut dib = vec![0; 40 + 16 * 16 * 4];
        dib[0] = 40; dib[4] = 16; dib[8] = 16; dib[12] = 1; dib[14] = 32;
        let view = Rect::new((0., 150.), (100., 250.));
        assert!(e.paste(crate::image_asset::parse_dib(&dib).unwrap().into(), view, 1., 1).unwrap());
        let image = disk(&e).pop().unwrap();
        let ink = |n, x, ys: &[f32]| Item::ink(image.id + n, image.z + n, stroke(x, ys));
        let rows = [ink(1, -7800., &[100.]), ink(2, 20., &[140.00390625, 143.]),
            ink(3, -7800., &[200., 70_000., 70_000.0078125])];
        e.store.save(rows.iter().map(|i| Op::PutItem { page, item: Arc::new(i.clone()) }).collect());
        let before = disk(&e);
        assert_eq!(before.len(), 4);
        assert!(closed(e).clean());
        let mut e = Editor::open(&t.file(), 2).unwrap();
        let r = Room::pull(Look::default(), 100., 100. + lines as f32 * 33.12, 1.);
        assert_eq!(r.lines(), Some(lines));
        assert!(e.page_edit(PageEdit::Room(r), 3, |_| true).unwrap().0);
        let after = disk(&e);
        assert_eq!(after.len(), before.len());
        assert_eq!(e.history_head(true).unwrap().unwrap().1.len(), 3);
        for (old, new) in before.iter().zip(&after) {
            if old.id == rows[0].id { assert_eq!(new, old); continue; }
            let expected = old.transformed(Xform::shift(0., delta));
            assert_eq!(new, &expected);
            assert_eq!(encode_body(&new.body), encode_body(&expected.body));
            let exact = |a: f32, b: f32| assert_eq!(f64::from(b) - f64::from(a), f64::from(delta));
            exact(old.bounds.y0, new.bounds.y0);
            exact(old.bounds.y1, new.bounds.y1);
            if let Some(ink) = old.stroke() {
                for (a, b) in ink.samples.iter().zip(&new.stroke().unwrap().samples) {
                    exact(a.y, b.y);
                    assert_eq!((a.x, a.p), (b.x, b.p));
                }
            }
        }
        assert!(e.undo(4).unwrap());
        assert_eq!(disk(&e), before);
        assert!(!e.can_undo());
        assert!(e.redo(5).unwrap());
        assert_eq!(disk(&e), after);
        assert!(!e.can_redo());
        assert!(closed(e).clean());
        let e = Editor::open(&t.file(), 6).unwrap();
        assert_eq!(disk(&e), after);
        assert!(closed(e).clean());
    }
}

#[test]
fn incompatible_hidden_samples_refuse_without_consuming_redo() {
    let t = Dir::new();
    let before = vec![Item::ink(1, 1, stroke(20., &[140.])),
        Item::ink(2, 2, stroke(-7800., &[65_535.99609375, 65_536., 70_000.]))];
    let mut e = stored_room_page(&t, &before);
    // Seed redo with an exact move toward the finer lattice.
    assert!(e.page_edit(pull(100., -24.), 2, |_| true).unwrap().0);
    let prior = disk(&e);
    assert!(e.undo(3).unwrap());
    let stamp = e.loaded_current_page().unwrap().guide_stamp.clone();
    let r = Room::pull(Look::default(), 100., 133.12, 1.);
    assert_eq!(e.page_edit(PageEdit::Room(r), 4, |_| panic!("unexpected preview")), Err(EditError::InvalidInk));
    assert!(Arc::ptr_eq(&stamp, &e.loaded_current_page().unwrap().guide_stamp));
    assert_eq!(disk(&e), before);
    assert!(!e.can_undo() && e.can_redo());
    assert!(e.redo(5).unwrap());
    assert_eq!(disk(&e), prior);
    assert!(closed(e).clean());
}

#[test]
fn a_coarser_snap_must_not_round_a_picture_or_ink_box() {
    let image = Item::image(1, 1, 3, Rect::new((10., 127.1), (30., 137.3)));
    let mut thin = stroke(10., &[127.]);
    thin.width_pt = 0.2;
    for item in [image, Item::ink(1, 1, thin)] {
        let mut page = Page::new(1);
        page.loaded = true;
        let mut dib = vec![0u8; 44];
        dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
        page.pictures.insert(3, crate::image_asset::parse_dib(&dib).unwrap().into());
        page.load(vec![item, Item::ink(2, 2, stroke(-7800., &[70_000.]))]);
        let before = page.items.clone();
        let r = Room::pull(Look::default(), 100., 133.12, 1.);
        assert_eq!(PageEdit::Room(r).plan(&mut page, &[], || unreachable!()), Err(EditError::InvalidInk));
        assert_eq!(page.items, before);
    }
}

#[test]
fn a_coarser_snap_cannot_spend_the_guarded_gap() {
    let mut page = Page::new(1);
    page.loaded = true;
    page.load(vec![Item::ink(1, 1, stroke(-7800., &[100.])), Item::ink(2, 2, stroke(20., &[135.125])),
        Item::ink(3, 3, stroke(-7800., &[900_000.]))]);
    let before = page.items.clone();
    let action = |end| PageEdit::Room(Room::pull(Look::default(), 100., end, 1.));
    // The common 1/16 pt pitch would turn this upward move into a tangent.
    assert_eq!(action(66.88).plan(&mut page, &[], || unreachable!()), Err(EditError::InvalidInk));
    assert_eq!(page.items, before);
    assert_eq!(action(133.12).plan(&mut page, &[], || unreachable!()).unwrap().0.len(), 2);
    assert_eq!(page.items[&1], before[&1]);
    for id in [2, 3] {
        assert_eq!(page.items[&id].as_ref(), &before[&id].transformed(Xform::shift(0., 33.125)));
    }
}

#[test]
fn guided_shift_preserves_an_exact_crossing_and_handles_negative_ordinates() {
    // Crossing 65,536 on an odd grid tick makes the original GRID shift
    // exact. A blanket coarser snap would instead break this move.
    for (far, dy) in [(65_520.00390625, 33.12109375), (-70_000., 33.1171875)] {
        let mut page = Page::new(1);
        page.loaded = true;
        let rows = vec![Item::ink(1, 1, stroke(-7800., &[far])), Item::ink(2, 2, stroke(10., &[140.]))];
        page.load(rows.clone());
        let r = Room::pull(Look::default(), -70_100., -70_067., 1.);
        assert_eq!(PageEdit::Room(r).plan(&mut page, &[], || unreachable!()).unwrap().0.len(), 2);
        for item in rows {
            let moved = &page.items[&item.id];
            assert_eq!(moved.as_ref(), &item.transformed(Xform::shift(0., dy)));
            assert_eq!(f64::from(moved.bounds.y0) - f64::from(item.bounds.y0), f64::from(dy));
        }
    }
}

#[test]
fn far_picture_triggers_one_exact_guided_shift_with_or_without_near_ink() {
    for (lines, near) in [(1, false), (-1, false), (1, true), (-1, true)] {
        let t = Dir::new();
        let e = Editor::open(&t.file(), 0).unwrap();
        let page = e.page_id().unwrap();
        let mut dib = [0u8; 44];
        dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
        let picture = crate::image_asset::parse_dib(&dib).unwrap();
        let mut before = vec![Item::image(1, 1, 3, Rect::new((10., 70_000.), (30., 70_016.)))];
        if near { before.push(Item::ink(2, 2, stroke(20., &[140.]))); }
        let asset = Arc::new(picture.encode());
        let check_asset = |e: &Editor| assert_eq!(e.store.read_asset(3).unwrap(), *asset);
        let mut ops = vec![Op::PutAsset { id: 3, mime: crate::image_asset::MIME.into(), data: asset.clone() }];
        ops.extend(before.iter().map(|i| Op::PutItem { page, item: Arc::new(i.clone()) }));
        e.store.image_edit(ops).unwrap();
        assert_eq!(disk(&e), before);
        check_asset(&e);
        assert!(closed(e).clean());

        let mut e = Editor::open(&t.file(), 1).unwrap();
        let end = 100. + lines as f32 * 33.12;
        let r = Room::pull(Look::default(), 100., end, 1.);
        assert_eq!(r.lines(), Some(lines));
        let original = lines as f32 * 33.12109375;
        for y in [70_000_f32, 70_016.] {
            let miss = f64::from(y + original) - f64::from(y) - f64::from(original);
            assert_eq!(miss.abs(), 1. / 256.);
        }
        assert_eq!(f64::from(140. + original) - 140., f64::from(original));
        assert!(e.page_edit(PageEdit::Room(r), 2, |_| true).unwrap().0);
        let after = disk(&e);
        check_asset(&e);
        let delta = lines as f32 * 33.1171875;
        assert_eq!(after.len(), before.len());
        let (_, changes, cap) = e.history_head(true).unwrap().unwrap();
        assert_eq!((changes.len(), cap), (before.len(), MAX_ROOM_ITEMS));
        let exact = |a: f32, b: f32| assert_eq!(f64::from(b) - f64::from(a), f64::from(delta));
        for (old, new) in before.iter().zip(&after) {
            assert_eq!(new, &old.transformed(Xform::shift(0., delta)));
            exact(old.bounds.y0, new.bounds.y0);
            exact(old.bounds.y1, new.bounds.y1);
            if let Some(s) = old.stroke() {
                exact(s.samples[0].y, new.stroke().unwrap().samples[0].y);
            }
        }
        assert!(e.undo(3).unwrap());
        assert_eq!(disk(&e), before);
        check_asset(&e);
        assert!(!e.can_undo() && e.can_redo());
        // Blank must not borrow the guided fallback or disturb this redo.
        let blank = Look { lines: Lines::Blank, ..Look::default() };
        let action = PageEdit::Room(Room::pull(blank, 100., end, 1.));
        let stamp = e.loaded_current_page().unwrap().guide_stamp.clone();
        assert_eq!(e.page_edit(action, 4, |_| panic!("unexpected preview")), Err(EditError::InvalidInk));
        assert!(Arc::ptr_eq(&stamp, &e.loaded_current_page().unwrap().guide_stamp));
        assert_eq!(disk(&e), before);
        check_asset(&e);
        assert!(!e.can_undo() && e.can_redo());
        assert!(e.redo(5).unwrap());
        assert_eq!(disk(&e), after);
        check_asset(&e);
        assert!(!e.can_redo());
        assert!(closed(e).clean());
        let e = Editor::open(&t.file(), 6).unwrap();
        assert_eq!(disk(&e), after);
        check_asset(&e);
        assert!(closed(e).clean());
    }
}

#[test]
fn picture_preflight_keeps_subgrid_success_and_refuses_incompatible_ink_or_gap() {
    let make = |y0, y1, y| {
        let mut page = Page::new(1);
        page.loaded = true;
        let mut dib = [0u8; 44];
        dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
        page.pictures.insert(3, crate::image_asset::parse_dib(&dib).unwrap().into());
        page.load(vec![Item::image(1, 1, 3, Rect::new((10., y0), (30., y1))),
            Item::ink(2, 2, stroke(-7800., &[y])), Item::ink(3, 3, stroke(20., &[100.]))]);
        page
    };
    let action = |end| PageEdit::Room(Room::pull(Look::default(), 100., end, 1.));
    // The odd grid tick crosses 65,536 exactly only with the original shift.
    // The near picture's nonzero, sub-grid rounding must not trigger a retry.
    let mut page = make(127.1, 137.3, 65_520.00390625);
    let before = page.items.clone();
    let by = Xform::shift(0., 33.12109375);
    let expected = before[&1].transformed(by);
    let miss = (f64::from(expected.bounds.y0) - f64::from(before[&1].bounds.y0) - f64::from(by.dy)).abs();
    assert!(miss > 0. && miss < 1. / 256.);
    assert_eq!(action(133.12).plan(&mut page, &[], || unreachable!()).unwrap().0.len(), 2);
    assert_eq!(page.items[&1].as_ref(), &expected);
    assert_eq!(page.items[&2].as_ref(), &before[&2].transformed(by));
    assert_eq!(page.items[&3], before[&3]);

    // A picture-triggered change may neither round that same ink nor spend
    // the last guarded gap (the second proposal is -33.125, a tangent).
    for (mut page, end) in [(make(70_000., 70_016., 65_520.00390625), 133.12),
                            (make(900_000., 900_016., 135.125), 66.88)] {
        let before = page.items.clone();
        let stamp = page.guide_stamp.clone();
        assert_eq!(action(end).plan(&mut page, &[], || unreachable!()), Err(EditError::InvalidInk));
        assert_eq!(page.items, before);
        assert!(Arc::ptr_eq(&stamp, &page.guide_stamp));
    }
}
