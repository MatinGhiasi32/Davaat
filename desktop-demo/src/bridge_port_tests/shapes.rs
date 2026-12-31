//! Synthetic data only. Exercise the same contact reservations, owner and PDF plan as handwriting.
use super::*;
use crate::demo_lifecycle::{PenMessage, PenRead};
use crate::shape_tool::Shape;
use nightink::model::{Pen, PenKind};

fn send(life: &mut Life<BridgePort>, kind: Kind, tick: u32, x: f64, y: f64, buttons: PenButtons) {
    let p = Packet {
        device: Device::Pen { id: 7, native_device: 9 }, kind, queued_ms: tick, input_ms: tick,
        counter: tick.into(), frame: tick, buttons,
        point: (kind != Kind::Up).then_some(ViewSample { x, y, pressure: if kind == Kind::Down { 0.125 } else { 0.875 } }),
        verified_start: kind == Kind::Down, captured_mouse: false,
    };
    life.begin_dispatch(false, false);
    life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: tick }, PenRead::Decoded(p));
    life.pump_after(After::default());
}

fn saved(life: &mut Life<BridgePort>) -> Vec<Stroke> {
    settle(life);
    let (tag, ink, _) = frame(life);
    paint(life, tag, false);
    ink
}

fn pdf(life: &mut Life<BridgePort>) -> Vec<u8> {
    let generation = life.desired().unwrap();
    let (_, plan) = await_result(|| life.transport().pdf_page(generation).ok());
    nightink::export_pdf::encode_pdf(&plan).unwrap()
}

#[test]
fn arrow_preview_is_one_ordinary_edit_through_undo_redo_pdf_and_reopen() {
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    assert!(life.set_pen(Pen { kind: PenKind::Pen, color: [10, 170, 140], width_mm: 0.75 }));
    let tip = PenButtons::default();
    assert!(saved(&mut life).is_empty());
    // Handwriting before tool selection keeps every sample and its pressure.
    send(&mut life, Kind::Down, 1, 8., 10., tip);
    send(&mut life, Kind::Move, 2, 45., 80., tip);
    send(&mut life, Kind::Move, 3, 83., 20., tip);
    send(&mut life, Kind::Up, 4, 0., 0., tip);
    let handwriting = saved(&mut life);
    assert_eq!(handwriting.len(), 1);
    let raw: Vec<_> = handwriting[0].samples.iter().map(|p| (p.x, p.y, p.p)).collect();
    assert_eq!(raw, [(8., 10., 0.125), (45., 80., 0.875), (83., 20., 0.875)]);
    let before = pdf(&mut life);

    life.select_shape(Shape::Arrow);
    send(&mut life, Kind::Down, 10, 8., 10., tip);
    assert!(life.preview().is_none());
    send(&mut life, Kind::Move, 11, 45., 80., tip);
    let early = life.preview().unwrap().clone();
    send(&mut life, Kind::Move, 12, 83., 20., tip);
    let arrow = life.snapshot(|_, preview, _| preview.unwrap().clone());
    assert_ne!(early, arrow);
    assert_eq!(arrow.color, [10, 170, 140]);
    assert_eq!(arrow.width_pt, crate::ink::mm_to_pt(0.75));
    assert!(arrow.samples.iter().all(|p| p.p == 0.5 && p.y < 30.));
    send(&mut life, Kind::Up, 999, 0., 0., tip);
    let pair = saved(&mut life);
    assert_eq!(pair, [handwriting[0].clone(), arrow]);
    assert_eq!(life.shape, Some(Shape::Arrow));
    let after = pdf(&mut life);
    assert!(after.starts_with(b"%PDF-") && after != before);
    assert!(life.history(History::Undo));
    assert_eq!(saved(&mut life), handwriting);
    assert_eq!(pdf(&mut life), before);
    assert!(life.history(History::Redo));
    assert_eq!(saved(&mut life), pair);
    quit(life, owner);
    let (mut reopened, owner, _) = open(&temp.path());
    assert_eq!(saved(&mut reopened), pair);
    assert_eq!(pdf(&mut reopened), after);
    quit(reopened, owner);
}

#[test]
fn empty_cancelled_and_overridden_drags_never_publish_the_raw_path() {
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    assert!(saved(&mut life).is_empty());
    life.select_shape(Shape::Rectangle);
    let tip = PenButtons::default();
    for (i, end) in [None, Some((9., 9.)), Some((48., 66.))].into_iter().enumerate() {
        let t = 10 * i as u32 + 1;
        send(&mut life, Kind::Down, t, 8., 8., tip);
        if let Some((x, y)) = end { send(&mut life, Kind::Move, t + 1, x, y, tip); }
        if i == 2 {
            assert!(life.preview().is_some());
            life.acknowledge_cancel();
        }
        send(&mut life, Kind::Up, t + 2, 0., 0., tip);
        assert!(life.preview().is_none() && saved(&mut life).is_empty());
    }
    let side = PenButtons { barrel: true, eraser: false };
    send(&mut life, Kind::Down, 41, 5., 8., tip);
    send(&mut life, Kind::Move, 42, 72., 51., tip);
    send(&mut life, Kind::Move, 43, 62., 82., side);
    assert_eq!(life.preview().unwrap().samples.len(), 3); // raw late-button lasso
    send(&mut life, Kind::Up, 44, 0., 0., side);
    life.finish_lasso(1.);
    assert!(saved(&mut life).is_empty());
    assert_eq!(life.edit_cut(), 0);
    let back = PenButtons { eraser: true, barrel: false };
    send(&mut life, Kind::Down, 51, 8., 12., back);
    assert!(life.eraser_path().is_some() && life.preview().is_none());
    send(&mut life, Kind::Up, 52, 0., 0., back);
    life.finish_eraser();
    assert!(saved(&mut life).is_empty());
    assert_eq!(life.shape, Some(Shape::Rectangle));
    assert_eq!(life.edit_cut(), 1); // The explicit eraser edit, even on empty paper.
    quit(life, owner);
}

#[test]
fn locked_preview_releases_reverses_and_saves_as_one_undoable_stroke() {
    for shape in [Shape::Line, Shape::Arrow] {
        let temp = Temp::new();
        let (mut life, owner, _) = open(&temp.path());
        assert!(saved(&mut life).is_empty());
        life.select_shape(shape);
        let tip = PenButtons::default();
        send(&mut life, Kind::Down, 1, 120., 40., tip);
        // 5.2/100 lies just inside the cone; 5.3/100 lies outside it.
        for (tick, y) in [(2, 45.2), (3, 45.3), (4, 45.4), (5, 45.2)] {
            send(&mut life, Kind::Move, tick, 220., y, tip);
            let shaft = life.preview().unwrap().samples[1];
            assert!(shaft.x > 120.);
            assert_eq!(shaft.y == 40., y == 45.2);
        }
        send(&mut life, Kind::Move, 6, 120., 40., tip);
        assert!(life.preview().is_none());
        send(&mut life, Kind::Move, 7, 20., 36., tip);
        let preview = life.preview().unwrap().clone();
        assert!(preview.samples[1].x < 120. && preview.samples[1].y == 40.);
        send(&mut life, Kind::Up, 8, 0., 0., tip);
        assert_eq!(saved(&mut life), [preview.clone()]);
        assert!(life.history(History::Undo));
        assert!(saved(&mut life).is_empty());
        assert!(life.history(History::Redo));
        assert_eq!(saved(&mut life), [preview.clone()]);
        quit(life, owner);
        let (mut reopened, owner, _) = open(&temp.path());
        assert_eq!(saved(&mut reopened), [preview]);
        quit(reopened, owner);
    }
}

#[test]
fn compound_shape_preview_is_one_edit_through_undo_redo_and_reopen() {
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    let tip = PenButtons::default();
    assert!(life.set_pen(Pen { kind: PenKind::Pen, color: [56, 83, 171], width_mm: 0.75 }));
    assert!(saved(&mut life).is_empty());
    send(&mut life, Kind::Down, 1, 8., 10., tip);
    send(&mut life, Kind::Up, 2, 0., 0., tip);
    let mut before = saved(&mut life);
    assert_eq!(before.len(), 1);
    for (i, shape) in [Shape::Grid, Shape::Dashed, Shape::Axes, Shape::CornerAxes, Shape::Axes3D,
        Shape::NumberLine, Shape::Cube, Shape::Cylinder, Shape::Cone, Shape::Sphere].into_iter().enumerate()
    {
        let tick = i as u32 * 10 + 3;
        life.select_shape(shape);
        send(&mut life, Kind::Down, tick, 10., 14., tip);
        send(&mut life, Kind::Move, tick + 1, 81., 73., tip);
        assert!(life.editing_overlay() && life.has_local_overlay());
        send(&mut life, Kind::Move, tick + 2, 10., 14., tip);
        assert!(life.preview().is_none() && life.editing_overlay() && life.has_local_overlay());
        send(&mut life, Kind::Move, tick + 3, 81., 73., tip);
        let preview: Vec<_> = life.snapshot(|_, first, rest| first.into_iter().chain(rest.iter().copied()).cloned().collect());
        assert!(preview.len() >= 2 && preview.iter().all(|s| s.color == [56, 83, 171] && s.width_pt == crate::ink::mm_to_pt(0.75)));
        send(&mut life, Kind::Up, tick + 4, 0., 0., tip);
        life.finish_shape();
        let after = saved(&mut life);
        assert_eq!(after.len(), before.len() + preview.len(), "{shape:?}");
        assert_eq!(&after[before.len()..], preview);
        assert!(life.history(History::Undo));
        assert_eq!(saved(&mut life), before);
        assert!(life.history(History::Redo));
        assert_eq!(saved(&mut life), after);
        before = after;
    }
    let exported = pdf(&mut life);
    quit(life, owner);
    let (mut reopened, owner, _) = open(&temp.path());
    assert_eq!(saved(&mut reopened), before);
    assert_eq!(pdf(&mut reopened), exported);
    quit(reopened, owner);
}

#[test]
fn compound_shape_cancellation_and_invalid_tail_keep_the_entire_page() {
    use nightink::page_edit::PageEdit;
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    assert!(saved(&mut life).is_empty());
    life.select_shape(Shape::Grid);
    let tip = PenButtons::default();
    send(&mut life, Kind::Down, 1, 8., 15., tip);
    send(&mut life, Kind::Move, 2, 83., 85., tip);
    let stroke = life.preview().unwrap().clone();
    assert!(life.cancel_shape_drag());
    send(&mut life, Kind::Up, 3, 0., 0., tip);
    life.finish_shape();
    assert_eq!(life.edit_cut(), 0);
    assert!(saved(&mut life).is_empty());
    let mut outside = stroke.clone();
    outside.samples[1].x = -20.;
    let mut full = stroke.clone();
    full.samples.resize(crate::demo_view::MAX_DRAFT_SAMPLES, stroke.samples[0]);
    for bad in [outside, full] {
        let generation = life.desired().unwrap();
        let edit = PageEdit::Shape(vec![stroke.clone(), bad]);
        life.transport().try_page_edit(generation, edit).unwrap();
        settle(&mut life);
        assert_eq!(life.transport().take_page_edit_reply(), Some(Err(bridge::Reject::HistoryNotDrawable)));
        assert!(saved(&mut life).is_empty());
    }
    quit(life, owner);
    let (mut reopened, owner, _) = open(&temp.path());
    assert!(saved(&mut reopened).is_empty());
    quit(reopened, owner);
}

#[test]
fn compound_shape_never_saves_a_prefix_at_the_visible_stroke_limit() {
    let t = Temp::new();
    dense_page(&t.path(), bridge::MAX_VISIBLE_STROKES - 1, 1);
    let (mut life, owner, _) = open(&t.path());
    let before = saved(&mut life);
    assert_eq!(before.len(), bridge::MAX_VISIBLE_STROKES - 1);
    let tip = PenButtons::default();
    life.select_shape(Shape::Axes);
    send(&mut life, Kind::Down, 1, 10., 14., tip);
    send(&mut life, Kind::Move, 2, 82., 71., tip);
    send(&mut life, Kind::Up, 3, 0., 0., tip);
    life.finish_shape();
    settle(&mut life);
    assert_eq!(life.transport().take_page_edit_reply(), Some(Err(bridge::Reject::HistoryNotDrawable)));
    assert_eq!(saved(&mut life), before);
    quit(life, owner);
    let (mut reopened, owner, _) = open(&t.path());
    assert_eq!(saved(&mut reopened), before);
    quit(reopened, owner);
}

#[test]
fn shape_pick_closes_on_narrow_paper_and_remembers_the_last_choice() {
    use crate::demo_ui::{browser::Browser, Act, Geometry, Metrics};
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    let mut browser = Browser::default();
    for (width, shape) in [(583, Shape::ElbowArrow), (584, Shape::Grid)] {
        browser.take_tool(&mut life, Act::OpenShapes);
        browser.pick_shape_at(&mut life, shape, Geometry::new(Metrics::new(96), width, 640));
        assert_eq!(browser.dismissal() == Some(Act::CloseShapes), width >= 584);
        browser.leave_shapes(&mut life);
        browser.take_tool(&mut life, Act::Shapes);
        assert_eq!(life.shape, Some(shape));
    }
    quit(life, owner);
}

#[test]
fn ruler_rtl_history_matches_live_ink_one_undo_and_nothing_else_persists() {
    use crate::demo_lifecycle::Surface;
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    assert!(life.set_pen(Pen { kind: PenKind::Pen, color: [10, 170, 140], width_mm: 0.75 }));
    assert!(saved(&mut life).is_empty());
    assert!(life.history(History::SwitchStart(72)));
    assert!(saved(&mut life).is_empty());
    assert!(life.transport().paper().start.right());
    let before = life.edit_cut();
    life.toggle_ruler(96, 96);
    let tip = PenButtons::default();
    send(&mut life, Kind::Down, 1, 18., 48., tip);
    send(&mut life, Kind::Move, 2, 20., 55., tip);
    send(&mut life, Kind::Up, 3, 0., 0., tip);
    assert_eq!(life.ruler.unwrap().center, (50., 55.));
    assert!(life.preview().is_none() && saved(&mut life).is_empty());
    assert_eq!(life.edit_cut(), before);

    send(&mut life, Kind::Down, 10, 88., 11., tip);
    let history = [(13, 16., 40., 0.875), (12, 32., 12., 0.25), (11, 64., 32., 0.5)]
        .map(|(tick, x, y, pressure)| Packet {
            device: Device::Pen { id: 7, native_device: 9 }, kind: Kind::Move, queued_ms: 13, input_ms: tick,
            counter: tick.into(), frame: tick, buttons: tip, point: Some(ViewSample { x, y, pressure }),
            verified_start: false, captured_mouse: false,
        });
    life.begin_dispatch(false, false);
    life.pen_batch(PenMessage { id: 7, kind: Kind::Move, queued_ms: 13 }, PenRead::Decoded(history[0]),
        Default::default(), Surface::Canvas, &history);
    life.pump_after(After::default());
    let line = life.preview().unwrap().clone();
    assert_eq!(line.color, [10, 170, 140]);
    assert_eq!(line.width_pt, crate::ink::mm_to_pt(0.75));
    assert_eq!(line.samples.iter().map(|p| (p.x, p.y, p.p)).collect::<Vec<_>>(),
        [(88., 19., 0.125), (64., 19., 0.5), (32., 19., 0.25), (16., 19., 0.875)]);
    send(&mut life, Kind::Up, 1010, 0., 0., tip);
    assert_eq!(saved(&mut life), [line.clone()]);
    let with_ruler = pdf(&mut life);
    life.toggle_ruler(96, 96);
    assert_eq!(pdf(&mut life), with_ruler);
    assert!(life.history(History::Undo));
    assert!(saved(&mut life).is_empty());
    assert!(life.history(History::Redo));
    assert_eq!(saved(&mut life), [line.clone()]);
    life.toggle_ruler(96, 96);
    quit(life, owner);
    let (mut reopened, owner, _) = open(&temp.path());
    assert!(reopened.ruler.is_none());
    assert_eq!(saved(&mut reopened), [line]);
    assert_eq!(pdf(&mut reopened), with_ruler);
    quit(reopened, owner);
}

#[test]
fn ruler_mouse_move_turn_reset_and_pen_started_elsewhere_remains_freehand() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    assert!(saved(&mut life).is_empty());
    life.toggle_ruler(640, 320);
    let mut drag = |tick, a: (f64, f64), b: (f64, f64)| {
        for (kind, tick, (x, y)) in [(Kind::Down, tick, a), (Kind::Move, tick + 1, b), (Kind::Up, tick + 2, b)] {
            let mut p = mouse(kind, tick, x);
            p.point.as_mut().unwrap().y = y;
            life.pump_before(Before::default());
            life.packet(p);
            life.pump_after(After::default());
        }
        assert!(life.pending().is_none() && life.preview().is_none());
        life.ruler.unwrap()
    };
    assert_eq!(drag(1, (240., 160.), (230., 140.)).center, (310., 140.));
    assert_eq!(drag(5, (522., 140.), (310., 270.)).degrees, 90.);
    assert_eq!(drag(9, (310., 140.), (310., 140.)).degrees, 0.);
    assert_eq!(life.edit_cut(), 0);
    life.ruler.as_mut().unwrap().fit(96., 96., 1.);
    let tip = PenButtons::default();
    // The top edge is at y=28. Start one pixel beyond its 24-DIP catch.
    send(&mut life, Kind::Down, 15, 8., 3., tip);
    send(&mut life, Kind::Move, 16, 25., 24., tip);
    send(&mut life, Kind::Move, 17, 33., 52., tip);
    send(&mut life, Kind::Up, 18, 0., 0., tip);
    let raw = saved(&mut life);
    assert_eq!(raw[0].samples.iter().map(|p| p.y).collect::<Vec<_>>(), [3., 24., 52.]);
    // One pixel closer is exactly the new boundary. The whole stroke latches.
    send(&mut life, Kind::Down, 25, 8., 4., tip);
    send(&mut life, Kind::Move, 26, 33., 52., tip);
    assert_eq!(life.preview().unwrap().samples.iter().map(|p| p.y).collect::<Vec<_>>(), [28., 28.]);
    send(&mut life, Kind::Up, 27, 0., 0., tip);
    assert_eq!(saved(&mut life).len(), 2);
    quit(life, owner);
}

// Stop after dispatch but before finish_shape, as at the shell's final probe.
fn clipped_shape(life: &mut Life<BridgePort>, shape: Shape, early_capture: bool, cancel: bool) -> Vec<Stroke> {
    use crate::demo_ui::{Geometry, Metrics};
    assert!(saved(life).is_empty());
    life.select_shape(shape);
    send(life, Kind::Down, 1, 10., 14., PenButtons::default());
    send(life, Kind::Move, 2, 81., 73., PenButtons::default());
    let preview: Vec<_> = life.snapshot(|_, first, rest| first.into_iter().chain(rest.iter().copied()).cloned().collect());
    assert!(preview.len() > 1);
    let g = Geometry::new(Metrics::new(96), 336, 180).unwrap();
    let deferred = life.pump_before_tail(Before::default(), early_capture, true);
    assert_eq!(deferred, early_capture);
    assert!(life.pen_exit(7, 3, None, g, (81., f64::from(g.canvas.y) - 1.)));
    // Either the deferred capture signal or a fresh one arrives at the final probe.
    life.during_dispatch_with_capture(false, cancel, true);
    life.pump_after(After::default());
    preview
}

#[test]
fn shape_exit_keeps_the_whole_preview_on_capture_loss_with_one_undo() {
    for (shape, early) in [(Shape::Grid, true), (Shape::Dashed, false)] {
        let temp = Temp::new();
        let (mut life, owner, _) = open(&temp.path());
        let preview = clipped_shape(&mut life, shape, early, false);
        life.finish_shape();
        assert_eq!(saved(&mut life), preview);
        assert!(life.history(History::Undo));
        assert!(saved(&mut life).is_empty());
        quit(life, owner);
    }
}

#[test]
fn shape_exit_real_cancellation_wins_over_capture_loss() {
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    clipped_shape(&mut life, Shape::Grid, true, true);
    life.finish_shape();
    assert_eq!(life.edit_cut(), 0);
    assert!(saved(&mut life).is_empty());
    quit(life, owner);
}

#[test]
fn shape_exit_never_follows_a_page_change_even_after_repaint() {
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    clipped_shape(&mut life, Shape::Dashed, false, false);
    let generation = life.desired().unwrap();
    let revision = life.transport().library_version().unwrap().revision;
    life.transport().try_library_action(revision, generation, nightink::library::LibraryAction::NewPage).unwrap();
    assert!(matches!(owner_list_reply(&mut life).result, bridge::LibraryResult::Action(Ok(_))));
    let next = life.transport().scope().unwrap();
    assert_ne!(life.scope().unwrap().page, next.page);
    assert!(life.change_scope(next, life.viewport()));
    assert!(saved(&mut life).is_empty());
    life.finish_shape();
    assert_eq!(life.edit_cut(), 0);
    assert!(saved(&mut life).is_empty());
    quit(life, owner);
}

#[test]
fn ruler_down_uses_last_painted_pose_not_pending_wheel_or_unpainted_raster() {
    for (down, expected, staged) in [(12., [12., 42.], false), (54., [60., 60.], true)] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        life.toggle_ruler(192, 192);
        let (tag, _, _) = frame_for(&mut life, 192, 192);
        life.stage_ruler(tag);
        paint(&mut life, tag, false);
        // Horizontal on screen. Both starts would hit the new vertical body.
        assert!(life.ruler.as_mut().unwrap().wheel((96., 96.), 30 * 120));
        if staged { life.stage_ruler(PaintTag { raster: tag.raster + 1, ..tag }); }
        let tip = PenButtons::default();
        send(&mut life, Kind::Down, 1, 80., down, tip);
        send(&mut life, Kind::Move, 2, 20., 42., tip);
        let draft = life.preview().expect("a pending pose must not eat the Down").clone();
        assert_eq!(draft.samples.iter().map(|p| p.y).collect::<Vec<_>>(), expected);
        send(&mut life, Kind::Up, 3, 0., 0., tip);
        assert_eq!(saved(&mut life), [draft]);
        quit(life, owner);
    }
}

#[test]
fn ruler_releases_only_for_actual_barrel_lasso_conversion() {
    for (delay, expected) in [(120, [12., 60., 30.]), (121, [12., 12., 12.])] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        assert!(saved(&mut life).is_empty());
        life.toggle_ruler(96, 96);
        let side = PenButtons { barrel: true, eraser: false };
        send(&mut life, Kind::Down, 1, 72., 6., PenButtons::default());
        send(&mut life, Kind::Move, 1 + delay, 40., 60., side);
        send(&mut life, Kind::Move, 2 + delay, 12., 30., side);
        let trail = life.preview().unwrap().clone();
        assert_eq!(trail.samples.iter().map(|p| p.y).collect::<Vec<_>>(), expected);
        send(&mut life, Kind::Up, 3 + delay, 0., 0., side);
        if delay == 120 {
            life.finish_lasso(1.);
            assert!(saved(&mut life).is_empty());
        } else {
            assert_eq!(saved(&mut life), [trail]);
        }
        quit(life, owner);
    }
}

#[test]
fn ruled_ink_exiting_canvas_keeps_its_shown_prefix_as_one_edit() {
    use crate::demo_ui::{Geometry, Metrics};
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    life.toggle_ruler(96, 96);
    let (tag, _, _) = frame(&mut life);
    life.stage_ruler(tag);
    paint(&mut life, tag, false);
    send(&mut life, Kind::Down, 1, 10., 8., PenButtons::default());
    send(&mut life, Kind::Move, 2, 80., 28., PenButtons::default());
    let line = life.preview().unwrap().clone();
    assert!(line.samples.len() >= 2 && line.samples.iter().all(|s| s.y == 12.));
    let g = Geometry::new(Metrics::new(96), 336, 180).unwrap();
    life.pump_before(Before::default());
    assert!(life.pen_exit(7, 3, None, g, (98., f64::from(g.canvas.y) + 10.)));
    life.pump_after(After::default());
    assert_eq!(saved(&mut life), [line]);
    assert!(life.history(History::Undo));
    assert!(saved(&mut life).is_empty());
    quit(life, owner);
}

#[test]
fn ruler_body_owns_the_contact_in_every_editing_mode() {
    use crate::demo_ui::{Act, browser::Browser};
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut browser = Browser::default();
    life.toggle_ruler(96, 96);
    for (i, tool) in [Act::InsertSpace, Act::Lasso, Act::Eraser, Act::PickShape(Shape::Grid)].into_iter().enumerate() {
        browser.take_tool(&mut life, tool);
        let (tag, _, _) = frame(&mut life);
        life.stage_ruler(tag);
        paint(&mut life, tag, false);
        let tick = 10 * i as u32 + 1;
        let (x, y) = life.ruler.unwrap().center;
        send(&mut life, Kind::Down, tick, x - 32., y, PenButtons::default());
        send(&mut life, Kind::Move, tick + 1, x - 32., y + 3., PenButtons::default());
        assert_eq!(life.ruler.unwrap().center, (x, y + 3.));
        assert!(life.preview().is_none() && !life.editing_overlay());
        send(&mut life, Kind::Up, tick + 2, 0., 0., PenButtons::default());
        life.finish_shape();
        life.finish_eraser();
        life.finish_lasso(1.);
        assert_eq!(life.edit_cut(), 0);
        assert!(life.selection.is_none() && saved(&mut life).is_empty());
    }
    quit(life, owner);
}
