//! Pen cells change from choosing a tool to recolouring a selection.
//! A fresh presentation receipt, not the index alone, must distinguish them.
use super::*;
use crate::demo_lifecycle::{PaintHit, Surface};
use crate::demo_ui::paint::{Damage, PanelPaint};
use crate::demo_ui::{browser::Browser, Act, Chrome, Geometry, Metrics};
use crate::guide_paint::PaintRect;
use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase};

// At 720 DIP the fixed group ends at 368. Five 40-wide pens are visible.
fn pen_center(slot: usize) -> f64 { 368. + 20. + 40. * slot as f64 }

fn toolbar(browser: &Browser, life: &mut Life<BridgePort>, selected: bool) -> Chrome {
    toolbar_at(browser, life, selected, 720)
}

fn toolbar_at(browser: &Browser, life: &mut Life<BridgePort>, selected: bool, width: i32) -> Chrome {
    let palette = life.transport().library_version().unwrap().palette.clone();
    let g = browser.geometry(Metrics::new(96), width, 880, false).unwrap();
    let ids = selected.then(|| life.selection.as_ref().map_or(&[][..], |s| s.ids.as_slice()));
    browser.scene(g, Default::default(), Some(&palette), Default::default(), life.eraser, life.lasso, ids, 0, None)
}

fn show_clipboard(b: &mut Browser, life: &mut Life<BridgePort>, width: i32) {
    if !b.shelf.tools { b.route(Act::Utilities, false, None); }
    for i in 0..8 {
        b.panel_page = i;
        let scene = toolbar_at(b, life, true, width);
        if scene.cells.iter().any(|c| c.action == Some(Act::DeleteInk)) { return; }
    }
    panic!("clipboard must be reachable in Tools");
}

fn present(life: &mut Life<BridgePort>) -> (PaintTag, Vec<Stroke>) {
    settle(life);
    life.finish_lasso(1.);
    let (tag, ink, _) = frame_for(life, 720, 772);
    paint(life, tag, false);
    (tag, ink)
}

#[test]
fn half_screen_mouse_and_touch_cannot_cross_the_command_switch_either_way() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut b = Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    let (tag, _) = present(&mut life);
    let plain = toolbar(&b, &mut life, false);
    let ink = toolbar(&b, &mut life, true);
    let next = PaintTag { raster: tag.raster + 1, ..tag };
    let mut clock = 0;
    for (down, up) in [(&plain, &ink), (&ink, &plain)] {
        let permissions = PanelPaint::default();
        let damage = |top| Damage::new(PaintRect { left: 0, top, right: 720, bottom: 880 }, down.geometry, true);
        assert_eq!(permissions.painted(damage(0), Some(tag)), Some(tag));
        permissions.presented_commands(down, || 100);
        assert_eq!(permissions.set(Some((down, up))), None);
        assert_eq!(permissions.painted(damage(108), Some(next)), None);
        assert_eq!(permissions.painted(damage(0), Some(next)), Some(next));
        permissions.presented_commands(up, || 500);
        for slot in [0, 2, 4] {
            let x = pen_center(slot);
            let index = down.hit(x, 32.).unwrap();
            assert_eq!(up.hit(x, 32.), Some(index));
            assert_eq!(plain.cells[index].rect, ink.cells[index].rect);
            assert!(plain.cells[index].action == Some(if slot == 0 { Act::EditPen } else { Act::Pen(slot) }));
            assert!(ink.cells[index].action == Some(Act::Pen(slot)));
            // For slots 2 and 4 even the action is identical. Only a new intent
            // or target, not a cosmetic change, can restart the command guard.
            assert_eq!(permissions.command_index(up, index, Some(699), || 700), None);
            assert_eq!(permissions.command_index(up, index, Some(700), || 700), Some(index));
            let old = PaintHit { ok: None, restore: None, export: false, tag, index, lost: 0 };
            let new = PaintHit { tag: next, ..old };
            let mut nav = Navigation::default();
            for (phase, hit) in [(TouchPhase::Down, old), (TouchPhase::Up, new)] {
                clock += 1;
                let touch = Touch { id: 3, point: Point { x, y: 32. }, phase, time: clock, finger: true };
                assert_eq!(nav.touch(touch, life.viewport(), Limits::new(720, 772, 1.), false, Some(hit), false), None);
            }
            for (kind, hit) in [(Kind::Down, old), (Kind::Up, new)] {
                clock += 1;
                life.pump_before(Before::default());
                life.packet_on(mouse(kind, clock, x), Surface::Controls(Some(hit)));
                if kind == Kind::Down {
                    assert!(life.bound_to_control());
                } else {
                    assert_eq!(life.finish_control(Some(next)), None);
                }
                life.pump_after(After::default());
            }
        }
    }
    quit(life, owner);
}

#[test]
fn half_screen_real_selection_commands_and_undo_after_delete() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut b = Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    let (tag, _) = present(&mut life);
    show_clipboard(&mut b, &mut life, 720);
    let before = toolbar(&b, &mut life, false);
    let proof = PanelPaint::default();
    let damage = || Damage::new(PaintRect { left: 0, top: 0, right: 720, bottom: 880 }, before.geometry, true);
    assert_eq!(proof.painted(damage(), Some(tag)), Some(tag));
    for (kind, tick, x) in [(Kind::Down, 1, 10.), (Kind::Move, 2, 21.), (Kind::Up, 3, 35.)] {
        packet(&mut life, kind, tick, x);
        let during = toolbar(&b, &mut life, false);
        assert_eq!(proof.set(Some((&before, &during))), Some(before.geometry.canvas));
    }
    let (tag, original) = present(&mut life);
    assert_eq!(original.len(), 1);
    assert!(toolbar(&b, &mut life, false) == before);
    Act::Lasso.select_tool(&mut life);
    let plain = toolbar(&b, &mut life, false);
    assert_eq!(proof.set(Some((&before, &plain))), None);
    assert_eq!(proof.painted(damage(), Some(tag)), Some(tag));
    for (i, (kind, x, y)) in [
        (Kind::Down, 2., 12.),
        (Kind::Move, 42., 12.),
        (Kind::Move, 42., 29.),
        (Kind::Move, 2., 29.),
        (Kind::Up, 2., 29.),
    ]
    .into_iter()
    .enumerate()
    {
        life.pump_before(Before::default());
        let mut p = mouse(kind, 10 + i as u32, x);
        p.point.as_mut().unwrap().y = y;
        life.packet(p);
        life.pump_after(After::default());
        let selected = life.selection.is_some();
        let active = toolbar(&b, &mut life, selected);
        assert_eq!(proof.set(Some((&plain, &active))), Some(plain.geometry.canvas));
    }
    let (mut tag, _) = present(&mut life);
    assert!(life.selection.is_some());
    let scene = toolbar(&b, &mut life, true);
    assert_eq!(proof.set(Some((&plain, &scene))), None);
    assert_eq!(proof.painted(damage(), Some(tag)), Some(tag));
    let mut previous = original.clone();
    for (tick, expected) in [(20, Act::CopyInk), (30, Act::CutInk), (40, Act::DeleteInk)] {
        let r = scene.cells.iter().find(|c| c.action.as_ref() == Some(&expected)).unwrap().rect;
        let (x, y) = (f64::from(r.x + 10), f64::from(r.y + 10));
        let hit = PaintHit { ok: None, restore: None, export: false, tag, index: scene.hit(x, y).unwrap(), lost: 0 };
        life.pump_before(Before::default());
        life.packet_on(mouse(Kind::Down, tick, x), Surface::Controls(Some(hit)));
        life.pump_after(After::default());
        life.pump_before(Before::default());
        life.packet_on(mouse(Kind::Up, tick + 1, x), Surface::Controls(Some(hit)));
        let accepted = life.finish_control(proof.get()).unwrap();
        life.pump_after(After::default());
        let act = scene.cells[accepted.index].action.as_ref().unwrap();
        assert!(act == &expected);
        act.edit_ink(&mut life, || tick);
        let (fresh, ink) = present(&mut life);
        let selected = life.selection.is_some();
        let after = toolbar(&b, &mut life, selected);
        assert_eq!(proof.set(Some((&scene, &after))), selected.then_some(scene.geometry.canvas));
        assert_eq!(proof.painted(damage(), Some(fresh)), Some(fresh));
        tag = fresh;
        match expected {
            Act::CopyInk => {
                assert_eq!(ink, original);
                assert!(selected && life.paste_internal(tick));
            }
            Act::CutInk => {
                // NightInk stages Cut; the source is removed only on a successful Paste.
                assert_eq!(life.notice(), crate::demo_lifecycle::Notice::Cut);
                assert_eq!(ink, previous);
                assert!(selected && life.paste_internal(tick));
            }
            Act::DeleteInk => {
                assert!(ink.is_empty());
                assert!(!selected && after == plain);
                assert!(life.history(History::Undo));
                assert_eq!(present(&mut life).1, previous);
                // Copy and staged Cut must not sit between Delete and the original stroke.
                assert!(life.history(History::Undo));
                assert!(present(&mut life).1.is_empty());
            }
            _ => unreachable!(),
        }
        previous = ink;
    }
    quit(life, owner);
}

fn rectangle(life: &mut Life<BridgePort>, start: u32, left: f64) {
    for (i, (kind, x, y)) in
        [(Kind::Down, left, 12.), (Kind::Move, left + 40., 29.), (Kind::Up, left + 40., 29.)].into_iter().enumerate()
    {
        life.pump_before(Before::default());
        let mut p = mouse(kind, start + i as u32, x);
        p.point.as_mut().unwrap().y = y;
        life.packet(p);
        life.pump_after(After::default());
        life.finish_lasso(1.);
    }
    present(life);
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Input {
    Mouse,
    Pen,
    Finger,
}

// Both edges are delivered after the new raster is accepted. Only the original
// Down time distinguishes an event still queued during the paint.
fn queued_press(input: Input, through_form: bool) {
    use crate::demo_lifecycle::{PenDownVeto, PenMessage, PenRead};
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut b = Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    present(&mut life);
    genuine_lift(&mut life, 1);
    let (_, original) = present(&mut life);
    Act::SelectRectangle.select_tool(&mut life);
    let mut now = 1000;
    let mut unexpected = Vec::new();
    for selecting in [true, false] {
        let old = &toolbar(&b, &mut life, !selecting);
        rectangle(&mut life, now - 700, if selecting { 2. } else { 180. });
        assert_eq!(life.selection.is_some(), selecting);
        let new = &toolbar(&b, &mut life, selecting);
        let (tag, ink) = present(&mut life);
        assert_eq!(ink, original);
        let form = through_form.then(|| {
            let palette = life.transport().library_version().unwrap().palette.clone();
            b.form(crate::demo_ui::FormKind::Pen(palette), "");
            let scene = toolbar(&b, &mut life, selecting);
            b.leave_form();
            scene
        });
        for hover in [false, true] {
            for x in [0, 2, 4].map(pen_center) {
                let mut nav = Navigation::default();
                let proof = PanelPaint::default();
                let all = || Damage::new(PaintRect { left: 0, top: 0, right: 720, bottom: 880 }, new.geometry, true);
                assert_eq!(proof.painted(all(), Some(tag)), Some(tag));
                if let Some(editor) = &form {
                    proof.presented_commands(new, || u64::from(now - 900));
                    proof.presented_commands(editor, || u64::from(now - 500));
                } else {
                    proof.presented_commands(old, || u64::from(now - 500));
                }
                if hover {
                    nav.pen_near(7, now - 400);
                    if input != Input::Pen {
                        nav.pen_left(7, now - 380);
                    }
                }
                // No band swap now: only the pen targets changed. A fresh
                // presentation still updates their selection-scoped guard.
                assert_eq!(proof.set(Some((old, new))), Some(new.geometry.canvas));
                assert_eq!(proof.painted(all(), Some(tag)), Some(tag));
                proof.presented_commands(new, || u64::from(now));
                proof.presented_commands(new, || u64::from(now + 100)); // repair must not restart the delay
                for (offset, allowed) in [(-1, false), (199, false), (201, true)] {
                    let mut accepted = None;
                    for (kind, time) in
                        [(Kind::Down, now.wrapping_add_signed(offset)), (Kind::Up, now.wrapping_add_signed(offset + 1))]
                    {
                        let hit = proof
                            .command_hit(new, x, 32., (kind == Kind::Down).then_some(time), || u64::from(now) + 300)
                            .map(|index| PaintHit { ok: None, restore: None, export: false, index, tag, lost: 0 });
                        life.pump_before(Before::default());
                        let surface = Surface::Controls(hit);
                        match input {
                            Input::Finger => {
                                let phase = if kind == Kind::Down { TouchPhase::Down } else { TouchPhase::Up };
                                let event = Touch { id: 3, point: Point { x, y: 32. }, phase, time, finger: true };
                                if let Some(tap) =
                                    nav.touch(event, life.viewport(), Limits::new(720, 772, 1.), false, hit, false)
                                {
                                    life.stage_touch_control(tap);
                                }
                            }
                            Input::Mouse => {
                                let captured =
                                    life.bound_to_control() || (kind == Kind::Down && life.idle_for_capture(surface));
                                if kind == Kind::Down || captured {
                                    let mut p = mouse(kind, time, x);
                                    p.captured_mouse = captured;
                                    life.packet_on(p, surface);
                                } else {
                                    life.retire_unrouted(time);
                                }
                            }
                            Input::Pen => {
                                let mut packet = mouse(kind, time, x);
                                packet.device = Device::Pen { id: 7, native_device: 9 };
                                packet.captured_mouse = false;
                                packet.frame = time;
                                packet.counter = u64::from(time);
                                if kind == Kind::Up {
                                    packet.point = None;
                                }
                                life.pen_retrieved_surface(
                                    PenMessage { id: 7, kind, queued_ms: time },
                                    PenRead::Decoded(packet),
                                    PenDownVeto::default(),
                                    surface,
                                );
                            }
                        }
                        if kind == Kind::Up {
                            accepted = life.finish_control(proof.get());
                        }
                        life.pump_after(After::default());
                    }
                    if accepted.is_some() != allowed {
                        unexpected.push((selecting, x, hover, offset));
                    }
                    assert!(life.bound().is_none() && !nav.knows(3) && life.pending().is_none());
                }
                now += 1000;
            }
        }
    }
    assert_eq!(present(&mut life).1, original);
    quit(life, owner);
    assert!(unexpected.is_empty(), "{input:?} command admission mismatches: {unexpected:?}");
}

#[test]
fn queued_mouse_down_during_command_switch() {
    queued_press(Input::Mouse, false);
}
#[test]
fn queued_pen_down_during_command_switch() {
    queued_press(Input::Pen, false);
}
#[test]
fn queued_touch_down_during_command_switch() {
    queued_press(Input::Finger, false);
}

#[test]
fn queued_down_on_return_from_form_for_all_devices() {
    for input in [Input::Mouse, Input::Pen, Input::Finger] {
        queued_press(input, true);
    }
}

#[test]
fn switch_guard_wraps_and_never_delays_canvas_ink_or_unchanged_tools() {
    use crate::demo_lifecycle::{PenMessage, PenRead};
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut b = Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    let (tag, _) = present(&mut life);
    let proof = PanelPaint::default();
    let old = toolbar(&b, &mut life, true);
    let plain = toolbar(&b, &mut life, false);
    let stamp = u32::MAX - 100;
    proof.presented_commands(&old, || u64::from(stamp - 500));
    assert_eq!(proof.set(Some((&old, &plain))), None);
    let damage = Damage::new(PaintRect { left: 0, top: 0, right: 720, bottom: 880 }, plain.geometry, true);
    assert_eq!(proof.painted(damage, Some(tag)), Some(tag));
    proof.presented_commands(&plain, || u64::from(stamp));
    for (delta, allowed) in [(-1, false), (0, false), (199, false), (200, true), (201, true)] {
        let at = stamp.wrapping_add_signed(delta);
        assert_eq!(proof.command_hit(&plain, pen_center(4), 32., Some(at), || u64::from(stamp) + 250).is_some(), allowed);
    }
    for x in [26., 70., 118., 162.] {
        assert!(proof.command_hit(&plain, x, 32., Some(stamp), || u64::from(stamp)).is_some());
    }
    // A selected-ink pen was a recolour command, not the new choice or editor.
    for x in [0, 3].map(pen_center) {
        assert!(proof.command_hit(&plain, x, 32., Some(stamp), || u64::from(stamp)).is_none());
        assert!(proof.command_hit(&plain, x, 32., Some(stamp.wrapping_add(200)), || u64::from(stamp) + 200).is_some());
    }
    for (i, (kind, x)) in
        [(Kind::Down, 10.), (Kind::Move, 21.), (Kind::Move, 35.), (Kind::Up, 35.)].into_iter().enumerate()
    {
        let tick = stamp + i as u32;
        let mut p = mouse(kind, tick, x);
        p.device = Device::Pen { id: 7, native_device: 9 };
        p.captured_mouse = false;
        p.frame = 10 + i as u32;
        p.counter = 100 + i as u64;
        if kind == Kind::Up {
            p.point = None;
        }
        assert!(plain.geometry.canvas_input(x, 130., i != 0));
        life.pump_before(Before::default());
        life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: tick }, PenRead::Decoded(p));
        life.pump_after(After::default());
    }
    let (_, ink) = present(&mut life);
    assert_eq!(ink.len(), 1);
    assert_eq!(ink[0].samples.iter().map(|s| s.x).collect::<Vec<_>>(), [10., 21., 35.]);
    quit(life, owner);
}

// A real Cut remembers its source until a successful Paste. Both ways to the
// Paste action must move it exactly once, through the actual painted hit cells.
fn cut_then_paste(menu: bool) {
    const SEQUENCE: u32 = 77;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut b = Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    present(&mut life);
    genuine_lift(&mut life, 1);
    let (_, original) = present(&mut life);
    Act::SelectRectangle.select_tool(&mut life);
    rectangle(&mut life, 10, 2.);
    assert!(life.selection.is_some());
    let mut tick = 100;
    let proof = PanelPaint::default();
    let mut tap = |life: &mut Life<BridgePort>, b: &mut Browser, wanted: Act| {
        let selected = life.selection.is_some();
        let scene = toolbar_at(b, life, selected, if menu { 720 } else { 932 });
        let g = scene.geometry;
        let (tag, _, _) = frame_for(life, g.canvas.w as u32, g.canvas.h as u32);
        paint(life, tag, false);
        let damage = Damage::new(PaintRect { left: 0, top: 0, right: g.client().w, bottom: 880 }, g, true);
        assert_eq!(proof.painted(damage, Some(tag)), Some(tag));
        proof.presented_commands(&scene, || u64::from(tick));
        tick += 300;
        let c = scene.cells.iter().find(|c| c.action.as_ref() == Some(&wanted)).expect("command must be visible");
        if wanted == Act::PasteInk {
            assert_eq!(selected, menu);
            assert_eq!(c.rect.y >= g.canvas.y, menu);
        }
        let x = f64::from(c.rect.x + c.rect.w / 2);
        let y = f64::from(c.rect.y + c.rect.h / 2);
        let index = proof.command_hit(&scene, x, y, Some(tick), || u64::from(tick)).unwrap();
        let hit = PaintHit { ok: None, restore: None, export: false, tag, index, lost: 0 };
        for kind in [Kind::Down, Kind::Up] {
            tick += 1;
            life.pump_before(Before::default());
            let mut p = mouse(kind, tick, x);
            p.point.as_mut().unwrap().y = y;
            life.packet_on(p, Surface::Controls(Some(hit)));
            if kind == Kind::Down {
                life.pump_after(After::default());
            }
        }
        let accepted = life.finish_control(proof.get()).unwrap();
        let action = scene.cells[accepted.index].action.clone().unwrap();
        assert!(action == wanted);
        if action == Act::PasteInk {
            assert!(life.paste_or_read_picture(SEQUENCE, || panic!("staged Cut must use the app copy")).is_none());
        }
        life.pump_after(After::default());
        match action {
            Act::CutInk => action.edit_ink(life, || SEQUENCE),
            Act::Shelf | Act::Utilities => {assert!(b.route_at(g,action,false,None).is_none());}
            Act::PanelPage(page) => b.panel_page = page,
            Act::PasteInk => (),
            _ => unreachable!(),
        }
    };
    show_clipboard(&mut b, &mut life, if menu { 720 } else { 932 });
    tap(&mut life, &mut b, Act::CutInk);
    assert_eq!(present(&mut life).1, original);
    assert!(life.selection.is_some());
    if !menu {
        b.route(Act::ReturnToPages, false, None);
        rectangle(&mut life, 450, 180.);
        assert!(life.selection.is_none());
    }
    tap(&mut life, &mut b, Act::PasteInk);
    let (_, moved) = present(&mut life);
    assert_eq!(moved.len(), 1);
    assert_ne!(moved, original);
    assert_eq!(moved[0].samples.len(), original[0].samples.len());
    assert!(life.history(History::Undo));
    assert_eq!(present(&mut life).1, original);
    quit(life, owner);
}

#[test]
fn staged_cut_reaches_band_paste_after_lasso_on_empty_paper() {
    cut_then_paste(false);
}
#[test]
fn staged_cut_reaches_notebook_more_paste_without_deselecting() {
    cut_then_paste(true);
}

#[test]
fn queued_second_pen_form_cancel_must_not_delete_selected_ink() {
    use crate::demo_ui::FormKind;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut b = Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    present(&mut life);
    genuine_lift(&mut life, 1);
    let (_, original) = present(&mut life);
    Act::SelectRectangle.select_tool(&mut life);
    rectangle(&mut life, 10, 2.);
    assert!(life.selection.is_some());
    let proof = PanelPaint::default();
    let show = |life: &mut Life<BridgePort>, b: &Browser, time: u32| {
        let scene = toolbar(b, life, true);
        let g = scene.geometry;
        let (tag, _, _) = frame_for(life, g.canvas.w as u32, g.canvas.h as u32);
        paint(life, tag, false);
        let damage = Damage::new(PaintRect { left: 0, top: 0, right: 720, bottom: 880 }, g, true);
        assert_eq!(proof.painted(damage, Some(tag)), Some(tag));
        proof.presented_commands(&scene, || u64::from(time));
        scene
    };
    let visible = |scene: &Chrome, target: Act| {
        let c = scene.cells.iter().find(|c| c.action.as_ref() == Some(&target)).unwrap();
        let index = scene.hit((c.rect.x + c.rect.w / 2).into(), (c.rect.y + c.rect.h / 2).into()).unwrap();
        scene.cells[index].action.clone().unwrap()
    };
    let page = show(&mut life, &b, 100);
    b.route(visible(&page, Act::Shelf), false, None);
    let shelf = show(&mut life, &b, 300);
    b.route(visible(&shelf, Act::Utilities), false, None);
    let menu = show(&mut life, &b, 500);
    assert!(visible(&menu, Act::EditPen) == Act::EditPen);
    b.form(FormKind::Pen(life.transport().library_version().unwrap().palette.clone()), "");
    let form = show(&mut life, &b, 1000);
    // The returned Tools panel, not the toolbar, owns Delete now.
    let cancel = form.cells[form.hit(650., 142.).unwrap()].action.clone().unwrap();
    assert!(cancel == Act::Cancel);
    b.route(cancel, false, None);
    show_clipboard(&mut b, &mut life, 720);
    let returned = show(&mut life, &b, 1500);
    let tag = proof.get().unwrap();
    let r = returned.cells.iter().find(|c| c.action == Some(Act::DeleteInk)).unwrap().rect;
    let (x, y) = (f64::from(r.x + 10), f64::from(r.y + 10));
    for down in [1499, 1700] {
        for (kind, time) in [(Kind::Down, down), (Kind::Up, down + 10)] {
            let hit = proof
                .command_hit(&returned, x, y, (kind == Kind::Down).then_some(time), || u64::from(time.max(1500)))
                .map(|index| PaintHit { ok: None, restore: None, export: false, index, tag, lost: 0 });
            life.pump_before(Before::default());
            let mut p = mouse(kind, time, x);
            p.point.as_mut().unwrap().y = y;
            life.packet_on(p, Surface::Controls(hit));
            let accepted = life.finish_control(proof.get());
            life.pump_after(After::default());
            if let Some(hit) = accepted {
                returned.cells[hit.index].action.as_ref().unwrap().edit_ink(&mut life, || 0);
            }
        }
        let (_, ink) = present(&mut life);
        if down == 1499 {
            assert_eq!(ink, original, "second Cancel deleted ink");
        } else {
            assert!(ink.is_empty(), "fresh Delete was blocked");
        }
    }
    assert!(life.history(History::Undo));
    assert_eq!(present(&mut life).1, original);
    quit(life, owner);
}

fn queued_return_from_pen_form(done: bool, width: i32) {
    use crate::demo_lifecycle::SelectionAction;
    use crate::demo_ui::FormKind;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut b = Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    b.strip = true;
    present(&mut life);
    genuine_lift(&mut life, 1);
    let (_, original) = present(&mut life);
    Act::SelectRectangle.select_tool(&mut life);
    rectangle(&mut life, 10, 2.);
    assert!(life.selection.is_some());
    let proof = PanelPaint::default();
    let show = |life: &mut Life<BridgePort>, b: &Browser, width: i32, time: u64| {
        let g = Geometry::layout(Metrics::new(96), width, 880, b.strip).unwrap();
        let pens = life.transport().library_version().unwrap().palette.clone();
        let scene = b.scene(
            g,
            Default::default(),
            Some(&pens),
            Default::default(),
            life.eraser,
            life.lasso,
            life.selection.as_ref().map(|s| s.ids.as_slice()),
            0,
            None,
        );
        let (tag, _, _) = frame_for(life, g.canvas.w as u32, g.canvas.h as u32);
        paint(life, tag, false);
        assert_eq!(
            proof.painted(Damage::new(PaintRect { left: 0, top: 0, right: width, bottom: 880 }, g, true), Some(tag)),
            Some(tag)
        );
        proof.presented_commands(&scene, || time);
        scene
    };
    let visible = |scene: &Chrome, act: Act| {
        let i = scene.cells.iter().position(|c| c.action.as_ref() == Some(&act)).expect("visible control");
        let r = scene.cells[i].rect;
        assert_eq!(scene.hit((r.x + r.w / 2).into(), (r.y + r.h / 2).into()), Some(i));
    };
    visible(&show(&mut life, &b, 320, 100), Act::TogglePanel);
    b.toggle_strip();
    let query = b.query();
    read_list(&mut life, &mut b.list, query);
    visible(&show(&mut life, &b, 320, 400), Act::PanelPage(1));
    b.panel_page = 1;
    visible(&show(&mut life, &b, 320, 700), Act::EditPen);
    b.form(FormKind::Pen(life.transport().library_version().unwrap().palette.clone()), "");
    let form = show(&mut life, &b, 320, 1000);
    let x = if width == 384 { if done { 272. } else { 290. } } else { 270. };
    let exit_x = if done { 144. } else { 260. };
    let exit = form.cells[form.hit(exit_x, 142.).unwrap()].action.clone().unwrap();
    assert!(exit == if done { Act::Confirm } else { Act::Cancel });
    if let Some(action) = b.route(exit, false, None) {
        life.transport().try_library_action(b.revision, proof.get().unwrap().generation, action).unwrap();
        b.retire_list();
        let reply = owner_list_reply(&mut life);
        let version = life.transport().library_version().unwrap().clone();
        if version.revision != b.revision {
            b.follow(version, false);
        }
        b.finish_form_action(&reply.result);
    }
    // Check both the new physical exit over the list and the old band
    // coordinates over a pen or the empty gap, at the same times.
    let returned = show(&mut life, &b, width, 1500);
    assert!(proof.command_hit(&returned, exit_x, 142., Some(1499), || 1800).is_none());
    let overlap = width == 384;
    if overlap {
        assert!(returned.cells[returned.hit(x, 32.).unwrap()].action == Some(Act::Pen(1)));
    } else {
        assert_eq!(width, 320);
        assert!(!returned.cells.iter().any(|c| c.rect.contains(x, 32.)));
        assert!(returned.hit(x, 32.).is_none());
    }
    let tag = proof.get().unwrap();
    for down in [1499, 1700] {
        for (kind, time) in [(Kind::Down, down), (Kind::Up, down + 10)] {
            let hit = proof
                .command_hit(&returned, x, 32., (kind == Kind::Down).then_some(time), || u64::from(time.max(1500)))
                .map(|index| PaintHit { ok: None, restore: None, export: false, index, tag, lost: 0 });
            if kind == Kind::Down {
                assert_eq!(hit.is_some(), overlap && down == 1700);
            }
            life.pump_before(Before::default());
            let mut p = mouse(kind, time, x);
            p.point.as_mut().unwrap().y = 32.;
            life.packet_on(p, Surface::Controls(hit));
            let pressed = life.finish_control(proof.get());
            life.pump_after(After::default());
            assert_eq!(pressed.is_some(), overlap && down == 1700 && kind == Kind::Up);
            if let Some(h) = pressed {
                let Some(Act::Pen(slot)) = returned.cells[h.index].action else { panic!("recolour") };
                let color = life.transport().library_version().unwrap().palette.presets()[slot].color;
                life.selection_action(SelectionAction::Recolor(color));
            }
        }
        let (_, ink) = present(&mut life);
        if down == 1499 || !overlap {
            assert_eq!(ink, original, "second editor tap recoloured ink");
        } else {
            assert_eq!(ink[0].color, [255, 244, 33]);
        }
    }
    if overlap {
        assert!(life.history(History::Undo));
        assert_eq!(present(&mut life).1, original);
    } else {
        assert!(life.selection.is_some() && b.dismissal().is_none());
        // Follow only visible More links. The expanded clipboard rows can
        // push the last colour group onto a separate page.
        let mut missing = vec![Act::CopyInk, Act::CutInk, Act::DeleteInk, Act::PasteInk];
        missing.extend((1..10).map(Act::Pen));
        // Cancel now returns to the preserved menu page, rather than resetting it.
        if b.panel_page == 1 {
            visible(&returned, Act::PanelPage(0));
            b.panel_page = 0;
        }
        let mut page = show(&mut life, &b, 320, 1900);
        for next in 1..=3 {
            missing.retain(|act| {
                if page.cells.iter().any(|c| c.action.as_ref() == Some(act)) {
                    visible(&page, act.clone());
                    false
                } else {
                    true
                }
            });
            if missing.is_empty() {
                break;
            }
            visible(&page, Act::PanelPage(next));
            b.panel_page = next;
            page = show(&mut life, &b, 320, 2000 + 300 * next as u64);
        }
        assert!(missing.is_empty());
    }
    quit(life, owner);
}

#[test]
fn queued_done_over_second_pen() {
    queued_return_from_pen_form(true, 384);
}
#[test]
fn queued_cancel_left_edge_over_second_pen() {
    queued_return_from_pen_form(false, 384);
}

#[test]
fn compact_pen_exits_over_the_gap_reject_queued_and_fresh_taps() {
    for done in [true, false] {
        queued_return_from_pen_form(done, 320);
    }
}

#[test]
fn first_stroke_in_a_just_closed_column_is_not_a_control() {
    use crate::demo_lifecycle::{PenMessage, PenRead};
    for shelf in [true, false] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let mut b = Browser::default();
        b.follow(life.transport().library_version().unwrap().clone(), true);
        b.route(Act::Shelf, false, None);
        if !shelf { b.route(Act::Utilities, false, None); }
        let menu = toolbar(&b, &mut life, false);
        let previous = if shelf { Act::ShelfBin } else { Act::ReturnToPages };
        let target = menu.cells.iter().find(|c| c.action.as_ref() == Some(&previous)).unwrap().rect;
        let x = f64::from(target.x + 20);
        let y = f64::from(target.y + 20);
        assert!(menu.hit(x, y).is_some());
        let proof = PanelPaint::default();
        proof.presented_commands(&menu, || 100);
        b.route(if shelf {Act::Shelf} else {Act::ReturnToPages}, false, None);
        let plain = toolbar(&b, &mut life, false);
        let (tag, _) = present(&mut life);
        let damage = Damage::new(PaintRect { left: 0, top: 0, right: 720, bottom: 880 }, plain.geometry, true);
        assert_eq!(proof.painted(damage, Some(tag)), Some(tag));
        proof.presented_commands(&plain, || 500);
        for (i, (kind, dx)) in
            [(Kind::Down, 0.), (Kind::Move, 12.), (Kind::Move, 24.), (Kind::Up, 24.)].into_iter().enumerate()
        {
            let tick = 500 + i as u32;
            assert!(plain.geometry.canvas_input(x + dx, y, i != 0));
            assert!(proof.command_hit(&plain, x + dx, y, Some(tick), || 500).is_none());
            let mut p = mouse(kind, tick, x + dx);
            p.device = Device::Pen { id: 7, native_device: 9 };
            p.frame = tick;
            p.counter = tick.into();
            p.captured_mouse = false;
            p.point.as_mut().unwrap().y = y;
            plain.geometry.to_canvas(p.point.as_mut().unwrap());
            if kind == Kind::Up {
                p.point = None;
            }
            life.pump_before(Before::default());
            life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: tick }, PenRead::Decoded(p));
            life.pump_after(After::default());
            let same = toolbar(&b, &mut life, false);
            proof.presented_commands(&same, || panic!("live ink restarted controls"));
            assert_eq!(proof.set(Some((&plain, &same))), Some(plain.geometry.canvas));
        }
        let (_, ink) = present(&mut life);
        assert_eq!(ink.len(), 1);
        assert_eq!(ink[0].samples.iter().map(|s| s.x).collect::<Vec<_>>(), [x as f32, x as f32 + 12., x as f32 + 24.]);
        quit(life, owner);
    }
}

fn accepted(proof: &PanelPaint, scene: &Chrome, tag: PaintTag, when: u64) {
    let g = scene.geometry;
    let d = Damage::new(PaintRect { left: 0, top: 0, right: g.client().w, bottom: g.client().h }, g, true);
    assert_eq!(proof.painted(d, Some(tag)), Some(tag));
    proof.presented_commands(scene, || when);
}

fn press_at(proof: &PanelPaint, scene: &Chrome, action: Act, down: u32) -> Option<Act> {
    let c = scene.cells.iter().find(|c| c.action.as_ref() == Some(&action)).expect("visible operation");
    let r = c.rect;
    let index = proof
        .command_hit(scene, (r.x + r.w / 2).into(), (r.y + r.h / 2).into(), Some(down), || u64::from(down) + 250)?;
    scene.cells[index].action.clone()
}

#[test]
fn toolbar_tabs_only_change_chrome_for_a_zoomed_page_with_selected_ink() {
    use crate::demo_ui::Tab;
    use crate::demo_view::Viewport;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut b = Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    present(&mut life);
    genuine_lift(&mut life, 1);
    let original = present(&mut life).1;
    Act::Lasso.select_tool(&mut life);
    life.lasso.rectangle = true;
    rectangle(&mut life, 10, 2.);
    let ids = life.selection.as_ref().unwrap().ids.clone();
    let view = Viewport::with_offset(2., 2., 3.).unwrap();
    assert!(life.set_viewport(view));
    let tag = present(&mut life).0;
    let version = life.transport().library_version().unwrap().clone();
    let proof = PanelPaint::default();
    for (time, tab) in [(100, Tab::Page), (500, Tab::Draw)] {
        let scene = toolbar(&b, &mut life, true);
        accepted(&proof, &scene, tag, time);
        let action = press_at(&proof, &scene, Act::Toolbar(tab), time as u32 + 250).unwrap();
        assert!(b.can_change(&mut life));
        assert!(b.route_at(scene.geometry, action, false, None).is_none());
        assert_eq!(b.toolbar, tab);
        assert_eq!(life.viewport(), view);
        assert_eq!(life.selection.as_ref().unwrap().ids, ids);
        assert!(life.lasso.selected && life.lasso.rectangle);
        assert_eq!(b.position, version.position);
        let live = life.transport().library_version().unwrap();
        assert!(live.palette == version.palette && live.scope == version.scope && live.revision == version.revision);
    }
    assert_eq!(present(&mut life).1, original);
    quit(life, owner);
}

#[test]
fn new_selection_rejects_the_previous_selections_delete() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut b = Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    present(&mut life);
    genuine_lift(&mut life, 1);
    present(&mut life);
    packet(&mut life, Kind::Down, 10, 190.);
    packet(&mut life, Kind::Up, 11, 214.);
    let (_, original) = present(&mut life);
    assert_eq!(original.len(), 2);
    Act::SelectRectangle.select_tool(&mut life);
    rectangle(&mut life, 20, 2.);
    let a = life.selection.as_ref().unwrap().ids.clone();
    show_clipboard(&mut b, &mut life, 720);
    let proof = PanelPaint::default();
    let tag = present(&mut life).0;
    accepted(&proof, &toolbar(&b, &mut life, true), tag, 500);
    rectangle(&mut life, 40, 180.);
    assert_ne!(life.selection.as_ref().unwrap().ids, a);
    let tag = present(&mut life).0;
    let scene = toolbar(&b, &mut life, true);
    accepted(&proof, &scene, tag, 1500);
    accepted(&proof, &toolbar(&b, &mut life, true), tag, 1650);
    if let Some(act) = press_at(&proof, &scene, Act::DeleteInk, 1499) {
        act.edit_ink(&mut life, || 0);
    }
    assert_eq!(present(&mut life).1, original, "queued Delete removed the newly selected stroke");
    for act in [Act::DeleteInk, Act::CopyInk, Act::CutInk, Act::Pen(1)] {
        assert!(press_at(&proof, &scene, act.clone(), 1699).is_none());
        assert!(press_at(&proof, &scene, act, 1700).is_some());
    }
    press_at(&proof, &scene, Act::DeleteInk, 1700).unwrap().edit_ink(&mut life, || 0);
    assert_eq!(present(&mut life).1, original[..1]);
    assert!(life.history(History::Undo));
    assert_eq!(present(&mut life).1, original);
    quit(life, owner);
}

fn page_undo(next: bool) {
    use nightink::library::LibraryAction as A;
    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let mut b = Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    let change = |b: &mut Browser, life: &mut Life<BridgePort>, action| {
        let tag = present(life).0;
        life.transport().try_library_action(b.revision, tag.generation, action).unwrap();
        let bridge::LibraryResult::Action(Ok(receipt)) = owner_list_reply(life).result else { panic!("switch page") };
        let scope = life.transport().scope().unwrap();
        assert!(life.change_scope(scope, life.viewport()));
        b.follow(life.transport().library_version().unwrap().clone(), true);
        receipt.page.unwrap()
    };
    let draw = |life: &mut Life<BridgePort>, time| {
        present(life);
        genuine_lift(life, time);
        present(life);
        genuine_lift(life, time + 5);
        assert_eq!(present(life).1.len(), 2);
    };
    draw(&mut life, 10);
    let a = opened.scope.page;
    let second = change(&mut b, &mut life, A::NewPage);
    draw(&mut life, 30);
    if next {
        change(&mut b, &mut life, A::SelectPage { id: a });
    }
    let proof = PanelPaint::default();
    let draw_proof = PanelPaint::default();
    let draw_before = toolbar_at(&b, &mut life, false, 888);
    accepted(&draw_proof, &draw_before, present(&mut life).0, 500);
    b.toolbar = crate::demo_ui::Tab::Page;
    let before = toolbar_at(&b, &mut life, false, 888);
    accepted(&proof, &before, present(&mut life).0, 500);
    let id = if next { second } else { a };
    let Some(Act::Page(turn)) = press_at(&proof, &before, Act::Page(A::SelectPage { id }), 1100) else {
        panic!("page arrow")
    };
    assert_eq!(change(&mut b, &mut life, turn), id);
    let (tag, original) = present(&mut life);
    let after = toolbar_at(&b, &mut life, false, 888);
    accepted(&proof, &after, tag, 1500);
    let undo = Act::History(History::Undo);
    if let Some(Act::History(h)) = press_at(&proof, &after, undo.clone(), 1499) {
        assert!(life.history(h));
    }
    assert_eq!(present(&mut life).1, original, "queued Undo removed ink on the new page");
    b.toolbar = crate::demo_ui::Tab::Draw;
    let draw_after = toolbar_at(&b, &mut life, false, 888);
    accepted(&draw_proof, &draw_after, tag, 1500);
    assert!(press_at(&draw_proof, &draw_after, Act::PageCuts, 1699).is_none());
    assert!(press_at(&draw_proof, &draw_after, Act::PageCuts, 1700).is_some());
    b.toolbar = crate::demo_ui::Tab::Page;
    for act in [undo.clone(), Act::History(History::Redo), Act::OpenExport, Act::Paper, Act::PageSetup] {
        assert!(press_at(&proof, &after, act.clone(), 1699).is_none());
        assert!(press_at(&proof, &after, act, 1700).is_some());
    }
    for (tick, len) in [(1700, 1), (1740, 0)] {
        let current = toolbar_at(&b, &mut life, false, 888);
        let Some(Act::History(h)) = press_at(&proof, &current, undo.clone(), tick) else {
            panic!("same-page Undo delayed")
        };
        assert!(life.history(h));
        let (tag, ink) = present(&mut life);
        assert_eq!(ink.len(), len);
        accepted(&proof, &toolbar_at(&b, &mut life, false, 888), tag, u64::from(tick) + 10);
    }
    quit(life, owner);
}
#[test]
fn page_next_rejects_previous_undo() {
    page_undo(true);
}
#[test]
fn page_previous_rejects_previous_undo() {
    page_undo(false);
}

#[test]
fn preset_remove_cannot_remove_the_next_target_too() {
    use crate::demo_ui::FormKind;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut b = Browser::default();
    let version = life.transport().library_version().unwrap().clone();
    b.follow(version.clone(), true);
    b.form(FormKind::Pen(version.palette), "");
    let proof = PanelPaint::default();
    let tag = present(&mut life).0;
    let apply = |scene: &Chrome, b: &mut Browser, down| {
        let remove = scene.cells.iter().find(|c| c.text == "Remove").unwrap().action.clone().unwrap();
        if let Some(Act::Preset(edit)) = press_at(&proof, scene, remove, down) {
            edit.apply(b.form.as_mut().unwrap());
        }
    };
    let count = |b: &Browser| match &b.form.as_ref().unwrap().kind {
        FormKind::Pen(p) => p.presets().len(),
        _ => unreachable!(),
    };
    let before = toolbar(&b, &mut life, false);
    accepted(&proof, &before, tag, 500);
    assert_eq!(count(&b), 10);
    apply(&before, &mut b, 1000);
    let after = toolbar(&b, &mut life, false);
    accepted(&proof, &after, tag, 1500);
    apply(&after, &mut b, 1499);
    assert_eq!(count(&b), 9, "queued Remove hit the next preset");
    for c in after.cells.iter().filter(|c| c.text == "Pen" || (c.text.is_empty() && c.swatch.is_some())) {
        if let Some(act) = &c.action {
            assert!(press_at(&proof, &after, act.clone(), 1699).is_none());
        }
    }
    apply(&after, &mut b, 1700);
    assert_eq!(count(&b), 8);
    quit(life, owner);
}

#[test]
fn pen_column_paper_contact_is_only_a_dismissal_on_a_clean_proved_lift() {
    use crate::demo_lifecycle::{PenDownVeto, PenMessage, PenRead};
    use crate::demo_ui::FormKind;
    for (dirty, stale) in [(false, false), (true, false), (false, true)] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let mut b = Browser::default();
        let version = life.transport().library_version().unwrap().clone();
        b.follow(version.clone(), true);
        b.form(FormKind::Pen(version.palette.clone()), "");
        if dirty {
            let scene = toolbar(&b, &mut life, false);
            let add = scene.cells.iter().find(|c| c.text == "Add").unwrap();
            let Some(Act::Preset(edit)) = add.action else { panic!() };
            edit.apply(b.form.as_mut().unwrap());
        }
        let scene = toolbar(&b, &mut life, false);
        let (tag, ink) = present(&mut life);
        for (kind, time) in [(Kind::Down, 501), (Kind::Move, 511), (Kind::Up, 521)] {
            let x = f64::from(time - 420);
            let mut packet = mouse(kind, time, x);
            packet.device = Device::Pen { id: 7, native_device: 9 };
            packet.captured_mouse = false;
            packet.frame = time;
            packet.counter = u64::from(time);
            packet.point.as_mut().unwrap().y = 265.;
            let hit = PaintHit { ok: None, restore: None, export: false, index: scene.pen_paper(x, 265.).unwrap(), tag, lost: 0 };
            life.pump_before(Before::default());
            life.pen_retrieved_surface(
                PenMessage { id: 7, kind, queued_ms: time }, PenRead::Decoded(packet),
                PenDownVeto::default(), Surface::Controls(Some(hit)),
            );
            assert_eq!(life.bound_to_control(), kind != Kind::Up);
            let choice = life.finish_control((!stale).then_some(tag));
            assert_eq!(choice.is_some(), !stale && kind == Kind::Up);
            if let Some(hit) = choice {
                assert!(!b.outside_pen(&scene.command(hit.index).unwrap(), &version.palette, scene.geometry));
            }
            life.pump_after(After::default());
            assert_eq!(life.lost_strokes(), 0);
            assert!(life.pending().is_none());
        }
        assert_eq!(b.pen_open(), dirty || stale);
        assert_eq!(present(&mut life).1, ink);
        quit(life, owner);
    }
}
