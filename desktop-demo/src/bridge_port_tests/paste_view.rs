//! The sparse two-stroke Cut reported in review. Synthetic SQLite, exact painted frames,
//! the production lasso and clipboard, no platform APIs or OS input.
use super::*;
use crate::demo_lifecycle::SelectionAction;
use crate::demo_view::Selection;
use crate::ink::Sample;
use crate::view_navigation::{Jump, Limits};
use nightink::editor::{CloseOutcome, Editor};
use nightink::library::LibraryAction;
use nightink::model::{Id, Rect, Xform};

const WIDTH: u32 = 1200;
const HEIGHT: u32 = 800;
const NORMAL: f64 = 96. / 72.;
const SEQUENCE: u32 = 71;

fn stroke(x: f32, y: f32) -> Stroke {
    Stroke { color: [117, 191, 255], highlighter: false, width_pt: 2.,
        samples: vec![Sample { x, y, p: 0.5 }, Sample { x: x + 10., y: y + 5., p: 0.5 }] }
}

fn place(editor: &mut Editor, index: u64, s: Stroke) {
    let t = editor.reserve_contact(index, 0).unwrap();
    editor.accept_stroke(t, s, 0).unwrap();
    assert_eq!(editor.flush(0).waiting_ops, 0);
}

fn present(life: &mut Life<BridgePort>) -> (PaintTag, Vec<Stroke>) {
    settle(life);
    life.finish_lasso(0.75);
    let (tag, ink, _) = frame_for(life, WIDTH, HEIGHT);
    paint(life, tag, false);
    (tag, ink)
}

fn turn(life: &mut Life<BridgePort>, id: Id, zoom: f64) {
    let tag = present(life).0;
    let revision = life.transport().library_version().unwrap().revision;
    life.transport().try_library_action(revision, tag.generation, LibraryAction::SelectPage { id }).unwrap();
    assert!(matches!(owner_list_reply(life).result, bridge::LibraryResult::Action(Ok(_))));
    let scope = life.transport().scope().unwrap();
    let start = life.transport().library_version().unwrap().start;
    let limits = Limits::new(WIDTH as i32, HEIGHT as i32, NORMAL);
    let view = limits.page_jump(Viewport::new(NORMAL * zoom, 0.).unwrap(), Jump::Top, None, start);
    assert!(life.change_scope(scope, view));
    present(life);
}

fn count(path: &Path, page: Id) -> i64 {
    Db::open_existing(path).unwrap().int("SELECT count(*) FROM item WHERE page=?", &[page.into()]).unwrap().unwrap()
}

fn stored_ink(path: &Path, page: Id) -> Vec<Stroke> {
    let db = Db::open_existing(path).unwrap();
    let mut q = db.prepare("SELECT data FROM item WHERE page=? AND kind=1 ORDER BY z,id").unwrap();
    q.bind(&[page.into()]).unwrap();
    let mut ink = Vec::new();
    while q.next().unwrap() { ink.push(nightink::model::decode_ink(q.blob(0)).unwrap()); }
    ink
}

fn setup(path: &Path, source_right: bool, dest_right: bool, marks: &[Stroke], background: Option<Stroke>) -> (Id, Id) {
    let mut editor = Editor::open(path, 0).unwrap();
    let src = editor.page_id().unwrap();
    for (i, s) in marks.iter().enumerate() { place(&mut editor, i as u64 + 1, s.clone()); }
    let dst = editor.apply_library_action(LibraryAction::NewPage, 1).unwrap().created.unwrap();
    if let Some(s) = background { place(&mut editor, 50, s); }
    editor.select_page(src, 2).unwrap();
    assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));
    let db = Db::open_existing(path).unwrap();
    for (id, right) in [(src, source_right), (dst, dest_right)] {
        if right { db.run("UPDATE node SET style=style||';dir=rtl' WHERE id=?", &[id.into()]).unwrap(); }
    }
    (src, dst)
}

fn stage(life: &mut Life<BridgePort>, copy: bool) -> Rect {
    let start = life.transport().library_version().unwrap().start;
    let limits = Limits::new(WIDTH as i32, HEIGHT as i32, NORMAL);
    let view = limits.page_jump(limits.bound(NORMAL, 0., 0.), Jump::Top, None, start);
    assert!(life.set_viewport(view));
    present(life);
    life.select_lasso();
    for (i, (kind, x, y)) in [(Kind::Down, 5., 5.), (Kind::Move, 1195., 5.),
        (Kind::Move, 1195., 795.), (Kind::Move, 5., 795.), (Kind::Up, 5., 5.)].into_iter().enumerate() {
        let mut p = mouse(kind, 10 + i as u32, x);
        p.point.as_mut().unwrap().y = y;
        life.pump_before(Before::default());
        life.packet(p);
        life.pump_after(After::default());
        life.finish_lasso(0.75);
    }
    present(life);
    let selection = life.selection.as_ref().unwrap();
    assert_eq!(selection.ids.len(), 2);
    let bounds = selection.bounds;
    life.selection_action(if copy { SelectionAction::Remember(SEQUENCE) } else { SelectionAction::Cut(SEQUENCE) });
    present(life);
    assert!(life.paste_internal(SEQUENCE));
    assert_eq!(life.viewport(), view, "staging must not move the view");
    bounds
}

fn paste(life: &mut Life<BridgePort>, bounds: Rect) -> Xform {
    let generation = life.desired().unwrap();
    let area = life.transport().paste_view(generation).unwrap();
    let by = Selection::paste_shift(bounds, area).unwrap();
    assert!(life.paste_or_read_picture(SEQUENCE, || panic!("app clipboard only")).is_none());
    settle(life);
    life.finish_lasso(0.75);
    by
}

fn sparse(source_right: bool, dest_right: bool, copy: bool) {
    let t = Temp::new();
    let marks = if source_right { [stroke(3022., 50.), stroke(2422., 550.)] }
        else if !dest_right { [stroke(650., 50.), stroke(50., 550.)] }
        else { [stroke(50., 50.), stroke(650., 550.)] };
    let (src, dst) = setup(&t.path(), source_right, dest_right, &marks, None);
    let (mut life, owner, _) = open(&t.path());
    let bounds = stage(&mut life, copy);
    turn(&mut life, dst, 4.);
    let top = life.viewport();
    assert_eq!(top.scroll_x_pt(), if dest_right { 2847. } else { 0. });
    let by = paste(&mut life, bounds);
    assert_eq!(count(&t.path(), src), if copy { 2 } else { 0 });
    assert_eq!(count(&t.path(), dst), 2);
    let mut expected = marks.clone();
    for mark in &mut expected {
        for p in &mut mark.samples { (p.x, p.y) = by.point(p.x, p.y); }
    }
    assert_eq!(stored_ink(&t.path(), dst), expected);
    let changed = life.viewport();
    assert_eq!(changed.scale(), top.scale());
    assert_eq!(life.selection.as_ref().unwrap().bounds, by.rect(bounds));
    let (_, ink) = present(&mut life);
    let first = by.point(marks[0].samples[0].x, 50.);
    let projected = changed.to_view(first.0, first.1).unwrap();
    assert!((0. ..WIDTH as f64).contains(&projected.0) && (0. ..HEIGHT as f64).contains(&projected.1),
        "paste is invisible: {first:?} projects to {projected:?} in {changed:?}; frame: {ink:?}");
    assert_eq!(ink.len(), 1);
    assert_eq!(ink[0], stroke(first.0, first.1));
    assert_ne!(changed, top);
    // Existing two-page replay requires undo on the page receiving the restored source,
    // redo on the destination. A normal copy has just the destination as its footprint.
    if !copy { turn(&mut life, src, 1.); }
    assert!(life.history(History::Undo));
    let restored = present(&mut life).1;
    if !copy { assert_eq!(restored, marks); }
    assert_eq!(count(&t.path(), dst), 0);
    if !copy { turn(&mut life, dst, 4.); assert!(life.set_viewport(changed)); present(&mut life); }
    assert!(life.history(History::Redo));
    assert_eq!(present(&mut life).1, ink);
    assert_eq!(life.viewport(), changed);
    assert_eq!(stored_ink(&t.path(), dst), expected);
    quit(life, owner);
}

#[test] fn sparse_cut_left_to_right() { sparse(false, true, false); }
#[test] fn sparse_cut_right_to_left() { sparse(true, false, false); }
#[test] fn sparse_cut_left_to_left() { sparse(false, false, false); }
#[test] fn sparse_copy_then_paste() { sparse(false, true, true); }

#[test]
fn external_rtl_picture_uses_the_visible_paper_when_the_sheet_sliver_is_subpixel() {
    // Include a height-only failure and an equally narrow but usable overlap at 400%.
    for (right, x, height, zoom, fallback) in [
        (true, 1577., 600, 1., true), (true, 1578., 50, 1., true),
        (true, 2252., 600, 4., false), (false, 595., 600, 1., false),
    ] {
        let t = Temp::new();
        let (src, _) = setup(&t.path(), right, false, &[], None);
        let (mut life, owner, _) = open(&t.path());
        assert_eq!(life.scope().unwrap().page, src as u64);
        assert!(life.set_viewport(Viewport::with_offset(NORMAL * zoom, x, 0.).unwrap()));
        let tag = frame_for(&mut life, 1200, 600).0;
        paint(&mut life, tag, false);
        let mut data = vec![0u8; 40 + 800 * height * 4];
        data[0] = 40;
        data[4..8].copy_from_slice(&800u32.to_le_bytes());
        data[8..12].copy_from_slice(&(height as u32).to_le_bytes());
        data[12] = 1; data[14] = 32;
        assert!(life.paste(nightink::image_asset::parse_dib(&data).unwrap()));
        settle(&mut life);
        frame_for(&mut life, 1200, 600);
        let image = &life.transport().images(false)[0];
        if fallback {
            assert_eq!(image.rect.center(), (x as f32 + 450., 225.));
            let size = if height == 600 { (540., 405.) } else { (600., 37.5) };
            assert_eq!((image.rect.w(), image.rect.h()), size);
        } else if right {
            assert!(image.rect.w() < 0.75 && image.rect.x0 >= 2476.72);
            assert!(f64::from(image.rect.h()) * NORMAL * zoom >= 1.);
        } else {
            assert!(image.rect.w() < 0.75 && image.rect.x1 < 595.28);
        }
        quit(life, owner);
    }
}

#[test]
fn no_jump_for_a_fitting_group_or_a_single_visible_stroke_in_a_sparse_group() {
    for far in [false, true] {
        let t = Temp::new();
        let marks = [stroke(50., 50.), if far { stroke(650., 550.) } else { stroke(92., 80.) }];
        let (_, dst) = setup(&t.path(), false, false, &marks, None);
        let (mut life, owner, _) = open(&t.path());
        let bounds = stage(&mut life, false);
        turn(&mut life, dst, 4.);
        let top = life.viewport();
        paste(&mut life, bounds);
        assert_eq!(present(&mut life).1.len(), if far { 1 } else { 2 });
        assert_eq!(life.viewport(), top);
        quit(life, owner);
    }
}

#[test]
fn hidden_target_over_draw_budget_preserves_cut_source_and_can_retry() {
    let t = Temp::new();
    let marks = [stroke(50., 50.), stroke(650., 550.)];
    let dense = Stroke { color: [15, 25, 82], width_pt: 100., highlighter: true,
        samples: (0..4096).map(|i| Sample { x: if i % 2 == 0 { 2380. } else { 2520. }, y: 70., p: 0.5 }).collect() };
    let at = Viewport::with_offset(4. * NORMAL, 2348.5, 0.).unwrap();
    assert_eq!(crate::demo_bitmap::check_committed_frame(WIDTH, HEIGHT, at, &[&dense]), Err(crate::demo_bitmap::Error::WorkLimit));
    let (src, dst) = setup(&t.path(), false, true, &marks, Some(dense));
    let (mut life, owner, _) = open(&t.path());
    let bounds = stage(&mut life, false);
    turn(&mut life, dst, 4.);
    let top = life.viewport();
    paste(&mut life, bounds);
    assert_eq!(life.viewport(), top);
    assert_eq!(count(&t.path(), src), 2);
    assert_eq!(count(&t.path(), dst), 1);
    assert!(life.transport().save_warning().unwrap().contains("drawing limits"));
    assert!(life.paste_internal(SEQUENCE));
    // Same staged Cut, on a fresh page, now has an admissible landing view.
    let tag = present(&mut life).0;
    let revision = life.transport().library_version().unwrap().revision;
    life.transport().try_library_action(revision, tag.generation, LibraryAction::NewPage).unwrap();
    assert!(matches!(owner_list_reply(&mut life).result, bridge::LibraryResult::Action(Ok(_))));
    let next = life.transport().scope().unwrap();
    assert!(life.change_scope(next, top));
    present(&mut life);
    paste(&mut life, bounds);
    assert_eq!(present(&mut life).1.len(), 1);
    assert_eq!(count(&t.path(), src), 0);
    assert_eq!(count(&t.path(), next.page as i64), 2);
    quit(life, owner);
}

#[test]
fn mixed_group_reveals_a_hidden_top_picture_but_not_one_already_visible() {
    for right in [true, false] {
        let t = Temp::new();
        let (src, dst) = setup(&t.path(), false, right, &[stroke(650., 550.)], None);
        let (mut life, owner, _) = open(&t.path());
        let tag = frame_for(&mut life, 100, 100).0;
        paint(&mut life, tag, false);
        let mut dib = vec![0u8; 40];
        dib[0] = 40; dib[4] = 2; dib[8] = 1; dib[12] = 1; dib[14] = 32;
        dib.extend([1, 2, 3, 0, 7, 8, 9, 0]);
        assert!(life.paste(nightink::image_asset::parse_dib(&dib).unwrap()));
        settle(&mut life);
        let bounds = stage(&mut life, false);
        turn(&mut life, dst, 4.);
        let top = life.viewport();
        let by = paste(&mut life, bounds);
        assert_eq!(life.viewport() != top, right);
        let (_, ink) = present(&mut life);
        assert!(ink.is_empty());
        assert_eq!(count(&t.path(), src), 0);
        let image = &life.transport().images(false)[0];
        assert_eq!(image.picture.pixels(), &[[3, 2, 1], [9, 8, 7]]);
        let (x, y) = image.rect.center();
        assert_eq!((x, y), by.point(50., 50.));
        let (u, v) = life.viewport().to_view(x, y).unwrap();
        assert!(u > 0. && u < WIDTH as f64 && v > 0. && v < HEIGHT as f64);
        quit(life, owner);
    }
}

#[test]
fn queued_pen_cannot_bind_across_paste_even_when_the_new_paint_arrives_first() {
    use crate::demo_lifecycle::{PenMessage, PenRead};
    use crate::paint_receipt::PaintFence;
    let t = Temp::new();
    let marks = [stroke(50., 50.), stroke(650., 550.)];
    let (_, dst) = setup(&t.path(), false, true, &marks, None);
    let (mut life, owner, _) = open(&t.path());
    let bounds = stage(&mut life, false);
    turn(&mut life, dst, 4.);
    let old = present(&mut life).0;
    let prior = life.viewport();
    paste(&mut life, bounds);
    assert_ne!(life.viewport(), prior);
    assert!(!life.is_current());
    let guard = PaintFence::default();
    guard.arm(life.desired().unwrap());
    guard.painted(old, || panic!("a stale paint must not release the guard"));
    let down = |life: &mut Life<BridgePort>, ms, paint: Option<PaintTag>| {
        let mut p = mouse(Kind::Down, ms, 600.);
        p.device = Device::Pen { id: 8, native_device: 9 };
        p.frame = ms; p.counter = ms.into(); p.captured_mouse = false;
        life.pump_before(Before::default());
        if let Some(time) = guard.take() { life.retire_unrouted(time); }
        if let Some(tag) = paint { life.presentation_before(probe(tag, false)); }
        life.pen_retrieved(PenMessage { id: 8, kind: Kind::Down, queued_ms: ms }, PenRead::Decoded(p));
        if let Some(tag) = paint { life.presentation_after(probe(tag, false)); }
        life.pump_after(After::default());
    };
    down(&mut life, 80, None);
    assert!(life.bound().is_none());
    let tag = frame_for(&mut life, WIDTH, HEIGHT).0;
    guard.painted(tag, || 100);
    guard.painted(tag, || panic!("repairs do not extend the fence"));
    down(&mut life, 99, Some(tag));
    assert!(life.is_current() && life.bound().is_none());
    down(&mut life, 100, None);
    assert!(life.bound().is_none());
    down(&mut life, 101, None);
    assert_eq!(life.bound(), Some(Device::Pen { id: 8, native_device: 9 }));
    life.resize_or_presentation_lost();
    assert_eq!(count(&t.path(), dst), 2);
    quit(life, owner);
}

#[test] fn delayed_paste_waits_for_shelf_read() { delayed(480, HEIGHT, NORMAL, ShelfRead); }
#[test] fn delayed_shrink() { delayed(480, HEIGHT, NORMAL, Layout); }
#[test] fn delayed_double_dpi() { delayed(WIDTH, HEIGHT, NORMAL * 2., Layout); }
#[test] fn delayed_grow() { delayed(2000, HEIGHT, NORMAL, Layout); }
#[test] fn delayed_unchanged() { delayed(WIDTH, HEIGHT, NORMAL, Layout); }
#[test] fn delayed_user_pan_wins() { delayed(WIDTH, HEIGHT, NORMAL, Pan); }
#[test] fn delayed_taller_same_offset() { delayed(WIDTH, 950, NORMAL, Layout); }
#[test] fn delayed_already_shown() { delayed(3400, HEIGHT, NORMAL, Layout); }
#[test] fn delayed_candidate_over_budget() { delayed(2400, HEIGHT, NORMAL, Refuse); }
#[test] fn delayed_new_activation_wins() { delayed(WIDTH, HEIGHT, NORMAL, Turn); }

#[test] fn delayed_signal_before_reflow() { delayed(480, HEIGHT, NORMAL, ResizeSignal); }

#[derive(PartialEq)]
enum DuringPaste { Layout, Pan, Turn, Refuse, ResizeSignal, ShelfRead }
use DuringPaste::*;

fn delayed(width: u32, height: u32, normal: f64, action: DuringPaste) {
    use crate::bridge_port::NavigationReplies;
    use crate::view_navigation::Navigation;
    let refuse = action == Refuse;
    let t = Temp::new();
    let marks = [stroke(50., 50.), stroke(650., 550.)];
    let dense = refuse.then(|| Stroke { color: [15, 25, 82], width_pt: 100., highlighter: true,
        samples: (0..4096).map(|i| Sample { x: if i % 2 == 0 { 2200. } else { 2290. }, y: 70., p: 0.5 }).collect() });
    let (src, dst) = setup(&t.path(), false, true, &marks, dense);
    let (mut life, owner, _) = open(&t.path());
    stage(&mut life, false);
    turn(&mut life, dst, 4.);
    let start = life.transport().library_version().unwrap().start;
    let mut nav = Navigation::default();
    nav.applied(Limits::new(WIDTH as i32, HEIGHT as i32, NORMAL), start);
    assert!(life.paste_or_read_picture(SEQUENCE, || unreachable!()).is_none());
    // Hold off pumping the real owner reply until after the layout change.
    let limits = Limits::new(width as i32, height as i32, normal);
    let changed = width != WIDTH || height != HEIGHT || normal != NORMAL;
    if changed { life.resize_or_presentation_lost(); }
    let reflow = |life: &mut Life<BridgePort>, nav: &mut Navigation| {
        let next = nav.reflow(limits, life.viewport(), normal * 4., start);
        assert!(life.apply_layout(next, width, height));
        nav.applied(limits, start);
    };
    if changed && action != ResizeSignal { reflow(&mut life, &mut nav); }
    if action == Turn {
        let old = life.scope().unwrap();
        assert!(life.change_scope(crate::demo_lifecycle::Scope { activation: old.activation + 1, ..old }, life.viewport()));
    }
    if action == Pan { assert!(life.set_viewport(limits.bound(normal * 4., 2450., 10.))); }
    let current = life.viewport();
    settle(&mut life);
    life.finish_lasso(0.75);
    assert_eq!(life.viewport().scale(), normal * 4., "zoom must stay at 400%");
    if changed || action != Layout {
        assert_eq!(life.viewport(), current, "no stale absolute landing before drawable check");
    } else {
        assert_eq!(life.viewport(), Viewport::with_offset(NORMAL * 4., 2348.5, 0.).unwrap());
    }
    assert!(life.take_paste_point().is_none(), "never submit navigation against an unpainted base");
    if changed {
        if action == ResizeSignal { reflow(&mut life, &mut nav); }
        let current = life.viewport();
        let (tag, ink, _) = frame_for(&mut life, width, height);
        paint(&mut life, tag, false);
        if action == ShelfRead {
            // A newly painted base can be current before its notebook refresh finishes.
            let rev = life.transport().library_version().unwrap().revision;
            let rows = nightink::library::LibraryQuery::Children { parent: None, offset: 0, limit: 5 };
            let key = life.transport().try_library_query(rev, rows).unwrap();
            assert!(life.take_paste_point().is_none());
            assert_eq!(owner_list_reply(&mut life).key, key);
        }
        let point = life.take_paste_point().expect("landing was lost during the shelf read");
        assert_eq!(point, (2461., 1.));
        nav.reveal_paste(limits, current, point);
        assert!(life.take_paste_point().is_none());
        if current.scroll_x_pt() <= 2461. {
            assert!(nav.target.is_none(), "already shown after growth");
        } else {
            let target = nav.next_frame(Instant::now()).unwrap();
            assert_eq!(target, limits.bound(4. * normal, 2461. - width as f64 / (8. * normal), 0.));
            let q = Visible { width, height, viewport: target, generation: life.navigation_generation().unwrap(), ..query(&life) };
            let mut bitmap = Renderer::default();
            bitmap.paper = life.transport().paper();
            bitmap.render(width, height, current, &ink.iter().collect::<Vec<_>>(), None).unwrap();
            let ready = await_result(|| {
                life.transport().poll_navigation();
                match life.transport().try_navigation(q, |strokes, _| {
                    assert!(strokes.contains(&&stroke(2461., 1.)));
                    bitmap.raster_navigation(width, height, current, target, strokes, &Default::default())
                }) {
                    Snapshot::Pending => None,
                    Snapshot::Ready(result) => Some(result),
                    Snapshot::Rejected => panic!("expected a prepared candidate"),
                }
            });
            assert_eq!(life.viewport(), current);
            nav.settled(target);
            if refuse {
                assert_eq!(ready, Err(crate::demo_bitmap::Error::WorkLimit));
                life.transport().cancel_navigation();
                assert_eq!(life.viewport(), current);
                assert!(life.is_current());
            } else {
                ready.unwrap();
                assert!(life.transport().adopt_navigation(q));
                assert!(life.set_viewport(target));
                bitmap.publish_prepared();
                let painted = PaintTag { generation: q.generation, raster: tag.raster + 1 };
                assert!(life.settle_navigation_paint(painted, probe(painted, false)));
                assert_eq!(life.viewport(), target);
            }
        }
        assert!(nav.target.is_none() && nav.request.is_none() && life.take_paste_point().is_none());
    }
    assert_eq!(count(&t.path(), src), 0);
    assert_eq!(count(&t.path(), dst), 2 + i64::from(refuse));
    assert_eq!(&stored_ink(&t.path(), dst)[usize::from(refuse)..], &[stroke(2461., 1.), stroke(3061., 501.)]);
    quit(life, owner);
}

#[test]
fn signed_frame_erase_undo_write_and_build30_bookmark() {
    let t = Temp::new();
    let left = stroke(-7800., -28.);
    let ordinary = stroke(125., 120.);
    let (page, _) = setup(&t.path(), false, false, &[left.clone(), ordinary.clone()], None);
    let (mut life, owner, _) = open(&t.path());
    assert_eq!(present(&mut life).1, [ordinary.clone()]);
    assert_eq!(life.scroll_min(), (-7825., -53.));
    assert_eq!(life.transport().scroll_frame().unwrap().first_outside(), Some((-7800., -28.)));
    assert!(life.scroll_page(-72.));
    assert_eq!(life.viewport().scroll_y_pt(), -53.);
    let view = Viewport::with_offset(1., -7822., -50.).unwrap();
    assert!(life.set_viewport(view));
    assert_eq!(present(&mut life).1, [left.clone()]);
    life.eraser.select();
    packet(&mut life, Kind::Down, 10, 22.);
    assert_eq!(life.bound(), Some(Device::Mouse));
    assert!(!life.scroll_page(72.));
    assert_eq!(life.viewport(), view);
    packet(&mut life, Kind::Up, 11, 22.);
    life.finish_eraser();
    assert!(present(&mut life).1.is_empty());
    assert_eq!(life.scroll_min(), (0., 0.));
    assert!(!life.scroll_page(0.));
    assert_eq!(life.viewport(), view);
    assert!(life.history(History::Undo));
    assert_eq!(present(&mut life).1, [left.clone()]);
    assert_eq!(life.scroll_min(), (-7825., -53.));
    life.eraser.selected = false;
    genuine_lift(&mut life, 20);
    let written = present(&mut life).1;
    assert_eq!(written.len(), 2);
    assert_eq!(written[0], left);
    let sample = written[1].samples[0];
    assert_eq!((sample.x, sample.y), (-7812., -28.));
    let scope = life.scope().unwrap();
    life.transport().remember_on_close(scope, view);
    quit(life, owner);
    assert_eq!(stored_ink(&t.path(), page), [left, ordinary, written[1].clone()]);
    let (mut life, owner, _) = open(&t.path());
    assert_eq!(life.transport().library_version().unwrap().resume, Some(Viewport::new(1., 0.).unwrap()));
    assert!(life.set_viewport(view));
    assert_eq!(present(&mut life).1, written);
    quit(life, owner);
}

#[test]
fn signed_rtl_lasso_move_copy_paste_picture_and_replay() {
    let t = Temp::new();
    let mark = stroke(-7800., -28.);
    setup(&t.path(), true, false, &[mark.clone()], None);
    let (mut life, owner, _) = open(&t.path());
    assert!(life.transport().library_version().unwrap().start.right());
    assert!(life.set_viewport(Viewport::with_offset(1., -7822., -50.).unwrap()));
    let (tag, ink) = present(&mut life);
    assert_eq!(ink, [mark.clone()]);
    let path = [(-7810., -38.), (-7780., -38.), (-7780., -10.), (-7810., -10.)];
    let selected = life.transport().lasso(tag.generation, &path).unwrap().unwrap();
    let by = selected.drag_in(&[(-7800., -28.), (-7808., -32.)], 1., life.scroll_min()).unwrap();
    assert_eq!(by, Xform::shift(-8., -4.));
    life.selection = Some(selected);
    life.selection_action(SelectionAction::Transform(by));
    assert_eq!(present(&mut life).1, [stroke(-7808., -32.)]);
    assert_eq!(life.scroll_min(), (-7833., -57.));
    assert!(life.history(History::Undo));
    let (tag, ink) = present(&mut life);
    assert_eq!(ink, [mark.clone()]);
    life.selection = life.transport().lasso(tag.generation, &path).unwrap();
    let bounds = life.selection.as_ref().unwrap().bounds;
    life.selection_action(SelectionAction::Remember(SEQUENCE));
    present(&mut life);
    let by = paste(&mut life, bounds);
    let (x, y) = by.point(-7800., -28.);
    assert!(x < 0.);
    assert_eq!(present(&mut life).1, [mark, stroke(x, y)]);
    let mut dib = [0u8; 44];
    dib[0] = 40;
    dib[4] = 1;
    dib[8] = 1;
    dib[12] = 1;
    dib[14] = 32;
    assert!(life.paste(nightink::image_asset::parse_dib(&dib).unwrap()));
    present(&mut life);
    let rect = life.transport().images(false)[0].rect;
    assert_eq!(rect.center(), (-7222., 350.));
    quit(life, owner);
}

#[test]
fn signed_top_and_duplicate_reach_the_same_saved_ink_with_a_shelf() {
    use crate::view_navigation::Navigation;
    for rtl in [false, true] {
        let t = Temp::new();
        let mark = stroke(-7800., -4100.);
        let (source, _) = setup(&t.path(), rtl, false, &[mark.clone()], None);
        let (mut life, owner, _) = open(&t.path());
        assert!(present(&mut life).1.is_empty());
        let start = life.transport().library_version().unwrap().start;
        let point = life.transport().scroll_frame().unwrap().first_outside();
        assert_eq!(point, Some((-7800., -4100.)));
        let limits = Limits::new(WIDTH as i32, HEIGHT as i32, 1.)
            .with_shelf(280).with_content(life.scroll_min()).for_start(start);
        let mut nav = Navigation::default();
        nav.open(start, None);
        nav.applied(limits, start);
        let first = limits.page_jump(Viewport::new(2., 0.).unwrap(), Jump::Top, point, start);
        assert_eq!(first.scroll_y_pt(), -4125.);
        assert_eq!(first.scroll_x_pt(), if rtl { start.edge() - WIDTH as f64 / 2. } else { 0. });
        let view = limits.page_jump(first, Jump::Top, point, start);
        assert_eq!(view.to_view(-7800., -4100.).unwrap(), (50., 50.));
        assert!(life.set_viewport(view));
        let (tag, ink) = present(&mut life);
        assert_eq!(ink, [mark.clone()]);
        let previous = life.scope().unwrap();
        let revision = life.transport().library_version().unwrap().revision;
        life.transport().try_library_action(revision, tag.generation, LibraryAction::Duplicate { id: source }).unwrap();
        assert!(matches!(owner_list_reply(&mut life).result, bridge::LibraryResult::Action(Ok(_))));
        let next = life.transport().scope().unwrap();
        assert_ne!(previous.page, next.page);
        assert!(life.change_scope(next, view));
        nav.duplicated(previous, view, 1.);
        assert_eq!(nav.reflow(limits.with_content(life.scroll_min()), view, 2., start), view);
        assert_eq!(present(&mut life).1, [mark.clone()]);
        quit(life, owner);
        assert_eq!(stored_ink(&t.path(), source), [mark.clone()]);
        assert_eq!(stored_ink(&t.path(), next.page as Id), [mark]);
    }
}

#[test]
fn paste_after_erasing_last_negative_mark_preserves_cut_until_a_valid_retry() {
    let t = Temp::new();
    let marks = [stroke(50., 50.), stroke(650., 550.)];
    let left = stroke(-7800., -28.);
    let (src, dst) = setup(&t.path(), false, false, &marks, Some(left.clone()));
    let (mut life, owner, _) = open(&t.path());
    let bounds = stage(&mut life, false);
    turn(&mut life, dst, 1.);
    let view = Viewport::with_offset(1., -7822., -50.).unwrap();
    assert!(life.set_viewport(view));
    assert_eq!(present(&mut life).1, [left]);
    life.lasso.selected = false;
    life.eraser.select();
    packet(&mut life, Kind::Down, 20, 22.);
    packet(&mut life, Kind::Up, 21, 22.);
    life.finish_eraser();
    assert!(present(&mut life).1.is_empty());
    life.eraser.selected = false;
    assert_eq!(life.scroll_min(), (0., 0.));
    assert_eq!(life.viewport(), view);
    assert!(paste(&mut life, bounds).rect(bounds).x1 < 0.);
    assert!(life.transport().save_warning().unwrap().contains("nothing changed"));
    assert_eq!(stored_ink(&t.path(), src), marks);
    assert_eq!(count(&t.path(), dst), 0);
    assert!(life.paste_internal(SEQUENCE));
    assert!(life.set_viewport(Viewport::new(1., 0.).unwrap()));
    present(&mut life);
    let by = paste(&mut life, bounds);
    let mut expected = marks;
    for mark in &mut expected {
        for p in &mut mark.samples { (p.x, p.y) = by.point(p.x, p.y); }
    }
    assert_eq!(present(&mut life).1, expected);
    assert_eq!(count(&t.path(), src), 0);
    assert_eq!(stored_ink(&t.path(), dst), expected);
    quit(life, owner);
}

#[test]
fn select_all_offscreen_mixed_copy_across_pages_undo_redo_and_reopen() {
    use crate::demo_ui::Act;
    let t = Temp::new();
    let marks = [
        Stroke { color: [255; 3], width_pt: 1.75, ..stroke(33., 45.) },
        Stroke { color: [252, 89, 46], width_pt: 11.25, highlighter: true, ..stroke(41., 1800.) },
    ];
    let (src, dst) = setup(&t.path(), false, true, &marks, None);
    let (mut life, owner, _) = open(&t.path());
    assert_eq!(present(&mut life).1, marks[..1]);
    assert!(life.transport().paper().paper.iter().all(|&v| v < 128));
    let mut dib = [0u8; 44];
    dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
    dib[40..].copy_from_slice(&[21, 22, 23, 0]);
    assert!(life.paste(nightink::image_asset::parse_dib(&dib).unwrap()));
    present(&mut life);
    let image = life.transport().images(false)[0].clone();
    let view = life.viewport();
    Act::SelectAllInk.edit_ink(&mut life, || panic!("no clipboard access"));
    present(&mut life);
    assert_eq!(life.viewport(), view);
    let selection = life.selection.as_ref().unwrap();
    let bounds = selection.bounds;
    assert!(selection.has_picture && selection.ids.contains(&image.id));
    assert_eq!(selection.ids.len(), 3);
    assert!(bounds.y1 > 1800. && life.selection_box(1.).is_some());
    Act::CopyInk.edit_ink(&mut life, || SEQUENCE);
    present(&mut life);
    assert_eq!(count(&t.path(), src), 3);
    assert_eq!(stored_ink(&t.path(), src), marks);
    turn(&mut life, dst, 1.);
    let by = paste(&mut life, bounds);
    present(&mut life);
    let mut expected = marks.clone();
    for mark in &mut expected {
        for p in &mut mark.samples { (p.x, p.y) = by.point(p.x, p.y); }
    }
    assert_eq!(stored_ink(&t.path(), dst), expected);
    assert_eq!(count(&t.path(), dst), 3);
    assert_eq!(life.transport().images(false)[0].rect, by.rect(image.rect));
    assert!(life.history(History::Undo));
    present(&mut life);
    assert_eq!(count(&t.path(), dst), 0);
    assert!(life.history(History::Redo));
    present(&mut life);
    assert_eq!(count(&t.path(), dst), 3);
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    assert_eq!(life.scope().unwrap().page, dst as u64);
    assert!(life.set_viewport(Viewport::with_offset(NORMAL, 2172., 0.).unwrap()));
    present(&mut life);
    assert_eq!(life.transport().images(false)[0].picture, image.picture);
    assert_eq!(stored_ink(&t.path(), dst), expected);
    turn(&mut life, src, 1.);
    assert_eq!(stored_ink(&t.path(), src), marks);
    assert_eq!(life.transport().images(false)[0].rect, image.rect);
    assert_eq!(count(&t.path(), src), 3);
    quit(life, owner);
}

#[test]
fn select_all_refusal_keeps_previous_selection_and_copy_usable() {
    use crate::demo_ui::Act;
    for missing in [false, true] {
        let t = Temp::new();
        let mark = stroke(30., 40.);
        let (src, dst) = setup(&t.path(), false, false, &[mark.clone()], None);
        let db = Db::open_existing(&t.path()).unwrap();
        if missing {
            let item = nightink::model::Item::image(100, 100, 777, Rect::new((30., 3000.), (40., 3010.)));
            let (kind, data) = nightink::model::encode_body(&item.body);
            db.run("INSERT INTO item VALUES(100,?,?,100,30,3000,40,3010,0,777,0,?)",
                &[src.into(), kind.into(), data.as_slice().into()]).unwrap();
        } else {
            seeded_ink(&db, src, 100, stroke(40., 3000.));
            db.exec("WITH RECURSIVE n(i) AS (SELECT 101 UNION ALL SELECT i+1 FROM n WHERE i<4195)
                INSERT INTO item SELECT i,page,kind,i,x0,y0,x1,y1,tall,asset,modified,data
                FROM n CROSS JOIN item WHERE item.id=100").unwrap();
        }
        drop(db);
        let (mut life, owner, _) = open(&t.path());
        let tag = present(&mut life).0;
        let path = [(10., 10.), (80., 10.), (80., 80.), (10., 80.)];
        life.selection = life.transport().lasso(tag.generation, &path).unwrap();
        let ids = life.selection.as_ref().unwrap().ids.clone();
        let bounds = life.selection.as_ref().unwrap().bounds;
        Act::CopyInk.edit_ink(&mut life, || SEQUENCE);
        present(&mut life);
        Act::SelectAllInk.edit_ink(&mut life, || unreachable!());
        present(&mut life);
        let warning = life.transport().save_warning().unwrap();
        assert!(warning.contains(if missing { "picture unavailable" } else { "Selection too large" }));
        assert_eq!(life.selection.as_ref().unwrap().ids, ids);
        assert!(life.paste_internal(SEQUENCE));
        turn(&mut life, dst, 1.);
        paste(&mut life, bounds);
        assert_eq!(count(&t.path(), dst), 1);
        quit(life, owner);
    }
}

#[test]
fn select_all_duplicate_is_one_step_and_does_not_consume_a_cut() {
    use crate::demo_ui::Act;
    let t = Temp::new();
    let marks = [stroke(40., 40.), stroke(140., 50.)];
    let (src, dst) = setup(&t.path(), false, false, &marks, None);
    let (mut life, owner, _) = open(&t.path());
    let tag = present(&mut life).0;
    let path = [(10., 10.), (80., 10.), (80., 80.), (10., 80.)];
    life.selection = life.transport().lasso(tag.generation, &path).unwrap();
    let cut = life.selection.as_ref().unwrap().bounds;
    Act::CutInk.edit_ink(&mut life, || SEQUENCE);
    present(&mut life);
    Act::SelectAllInk.edit_ink(&mut life, || unreachable!());
    present(&mut life);
    let old = life.selection.as_ref().unwrap().ids.clone();
    Act::DuplicateInk.edit_ink(&mut life, || unreachable!());
    let ink = present(&mut life).1;
    assert_eq!(ink, [marks[0].clone(), marks[1].clone(), stroke(52., 52.), stroke(152., 62.)]);
    let copies = life.selection.as_ref().unwrap();
    assert_eq!(copies.ids.len(), 2);
    assert!(copies.ids.iter().all(|id| !old.contains(id)));
    assert!(life.history(History::Undo));
    assert_eq!(present(&mut life).1, marks);
    turn(&mut life, dst, 1.);
    paste(&mut life, cut);
    assert_eq!(stored_ink(&t.path(), src), marks[1..]);
    assert_eq!(count(&t.path(), dst), 1);
    quit(life, owner);
}

#[test]
fn select_all_resize_checks_hidden_width_before_writing_and_reopens() {
    use crate::demo_ui::Act;
    for width in [142., 128.] {
        let t = Temp::new();
        let mut marks = [stroke(130., 100.), stroke(130., 450.)];
        for mark in &mut marks { mark.samples.truncate(1); }
        marks[0].width_pt = width;
        let (src, _) = setup(&t.path(), false, false, &marks, None);
        let (mut life, owner, _) = open(&t.path());
        let view = Viewport::new(NORMAL, 400.).unwrap();
        assert!(life.set_viewport(view));
        assert_eq!(present(&mut life).1, marks[1..]);
        Act::SelectAllInk.edit_ink(&mut life, || unreachable!());
        present(&mut life);
        let selected = life.selection.as_ref().unwrap();
        let ids = selected.ids.clone();
        let bounds = selected.bounds;
        assert_eq!(ids.len(), 2);
        Act::CopyInk.edit_ink(&mut life, || SEQUENCE);
        present(&mut life);
        let by = Xform { sx: 2., sy: 2., dx: f64::from(-bounds.x0), dy: f64::from(-bounds.y0) };
        life.selection_action(SelectionAction::Transform(by));
        let visible = present(&mut life).1;
        if width == 142. {
            assert!(life.transport().save_warning().unwrap().contains("drawing limits"));
            assert_eq!(life.selection.as_ref().unwrap().ids, ids);
            assert!(life.paste_internal(SEQUENCE));
            assert_eq!(visible, marks[1..]);
            assert_eq!(stored_ink(&t.path(), src), marks);
        } else {
            assert_eq!(visible[0].width_pt, 4.);
            assert_eq!(stored_ink(&t.path(), src)[0].width_pt, 256.);
            assert!(life.history(History::Undo));
            assert_eq!(present(&mut life).1, marks[1..]);
        }
        quit(life, owner);
        let (mut life, owner, _) = open(&t.path());
        assert_eq!(present(&mut life).1, marks);
        assert!(life.set_viewport(view));
        assert_eq!(present(&mut life).1, marks[1..]);
        quit(life, owner);
    }
}

#[test]
fn select_all_duplicate_checks_and_reveals_its_offscreen_landing() {
    use crate::demo_ui::Act;
    for (n, visible) in [(1, false), (65, false), (65, true)] {
        let t = Temp::new();
        let mut mark = stroke(40., 3000.);
        mark.samples.resize(4096, mark.samples[0]);
        let mut marks = vec![mark; n];
        if visible { marks.push(stroke(40., 50.)); }
        let (src, _) = setup(&t.path(), false, false, &marks, None);
        let (mut life, owner, _) = open(&t.path());
        assert_eq!(present(&mut life).1.len(), usize::from(visible));
        let view = life.viewport();
        Act::SelectAllInk.edit_ink(&mut life, || unreachable!());
        present(&mut life);
        let old = life.selection.as_ref().unwrap().ids.clone();
        assert_eq!(old.len(), marks.len());
        Act::DuplicateInk.edit_ink(&mut life, || unreachable!());
        let shown = present(&mut life).1;
        if n == 65 {
            // 532,480 samples in the hidden cluster even when a visible copy prevents a jump.
            assert!(life.transport().save_warning().unwrap().contains("drawing limits"));
            assert_eq!(life.viewport(), view);
            assert_eq!(life.selection.as_ref().unwrap().ids, old);
            assert_eq!(count(&t.path(), src), marks.len() as i64);
        } else {
            assert_ne!(life.viewport(), view);
            assert_eq!(shown.len(), 2);
            assert_eq!(shown[1].samples[0].y, 3012.);
            assert_ne!(life.selection.as_ref().unwrap().ids, old);
        }
        quit(life, owner);
    }
}

#[test]
fn duplicate_local_selection_on_a_page_with_more_than_a_frame_of_samples() {
    use crate::demo_ui::Act;
    let t = Temp::new();
    let mut marks = vec![stroke(40., 50.)];
    for y in [3000., 6000., 9000.] {
        let mut mark = stroke(40., y);
        mark.samples.resize(4096, mark.samples[0]);
        marks.extend(vec![mark; 43]);
    }
    let (src, _) = setup(&t.path(), false, false, &marks, None);
    let (mut life, owner, _) = open(&t.path());
    let tag = present(&mut life).0;
    let path = [(10., 10.), (80., 10.), (80., 80.), (10., 80.)];
    life.selection = life.transport().lasso(tag.generation, &path).unwrap();
    Act::DuplicateInk.edit_ink(&mut life, || unreachable!());
    assert_eq!(present(&mut life).1, [marks[0].clone(), stroke(52., 62.)]);
    assert_eq!(count(&t.path(), src), marks.len() as i64 + 1);
    quit(life, owner);
}

#[test]
fn select_all_refuses_a_visible_extended_picture_instead_of_selecting_only_ink() {
    use crate::demo_ui::Act;
    let t = Temp::new();
    let (src, _) = setup(&t.path(), false, false, &[stroke(40., 50.)], None);
    let (mut life, owner, _) = open(&t.path());
    present(&mut life);
    let mut dib = [0u8; 44];
    dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
    assert!(life.paste(nightink::image_asset::parse_dib(&dib).unwrap()));
    present(&mut life);
    quit(life, owner);
    Db::open_existing(&t.path()).unwrap().exec("UPDATE item SET data=CAST(data || X'01' AS BLOB) WHERE asset IS NOT NULL").unwrap();
    let (mut life, owner, _) = open(&t.path());
    assert_eq!(present(&mut life).1.len(), 1);
    assert_eq!(life.transport().images(false).len(), 1);
    Act::SelectAllInk.edit_ink(&mut life, || unreachable!());
    present(&mut life);
    assert_eq!(life.transport().save_warning(), Some("Cannot select all: unsupported ink or picture"));
    assert!(life.selection.is_none());
    assert_eq!(count(&t.path(), src), 2);
    quit(life, owner);
}

#[test]
fn limits38_duplicate_rejects_too_many_nearby_hidden_strokes_before_commit() {
    use nightink::model::Item;
    use nightink::store::{Op, Store};
    let t = Temp::new();
    let e = Editor::open(&t.path(), 0).unwrap();
    let page = e.page_id().unwrap();
    assert!(matches!(e.close(1), CloseOutcome::Closed(r) if r.clean()));
    let (store, _) = Store::open(&t.path(), || {}).unwrap();
    let n = bridge::MAX_VISIBLE_STROKES as i64;
    // Only the first mark is in view. An 80-point pan after Duplicate would
    // expose all the copies and the dense column in one otherwise valid frame.
    let marks: Vec<_> = (1..=n).map(|id| Item::ink(id,id,stroke(if id == 1 { 100. } else { 1240. }, 50.))).collect();
    store.save(marks.iter().map(|m| Op::PutItem { page, item: m.clone().into() }).collect());
    assert!(store.close().is_ok());
    let (mut life, owner, _) = open(&t.path());
    let (tag, ink) = present(&mut life);
    assert_eq!(ink.len(), 1);
    let path = [(70., 10.), (140., 10.), (140., 80.), (70., 80.)];
    life.selection = life.transport().lasso(tag.generation, &path).unwrap();
    let ids = life.selection.as_ref().unwrap().ids.clone();
    life.selection_action(SelectionAction::Duplicate);
    assert_eq!(present(&mut life).1, ink);
    assert!(life.transport().save_warning().unwrap().contains("drawing limits"));
    assert_eq!(life.selection.as_ref().unwrap().ids, ids);
    assert_eq!(count(&t.path(), page), n);
    quit(life, owner);
    let (store, _) = Store::open(&t.path(), || {}).unwrap();
    assert_eq!(store.read_page(page).unwrap(), marks);
    assert!(store.close().is_ok());
}
