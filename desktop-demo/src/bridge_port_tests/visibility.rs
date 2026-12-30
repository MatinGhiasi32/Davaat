//! Synthetic owner metadata and receipt decisions only: no raster, native paint or input.
use super::*;
use crate::demo_ui::{
    paint::{Damage, PanelPaint},
    transition::Waiting,
};
use crate::guide_paint::PaintRect;
use crate::paint_receipt::PaintFence;
use nightink::demo_bridge::LibraryScope;

fn fixture() -> (Temp, Life<BridgePort>, Supervisor, Id, Id) {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let first = e.page_id().unwrap();
    let section = e.nodes().find(|r| r.id == first).unwrap().parent.unwrap();
    let book = e.nodes().find(|r| r.id == section).unwrap().parent.unwrap();
    let mut create = |kind, parent, name: &str| {
        e.apply_library_action(
            A::Create { kind, parent: Some(parent), name: name.into(), placement: Placement::End },
            1,
        )
        .unwrap()
        .created
        .unwrap()
    };
    let other = create(Section, book, "Botany");
    create(Page, other, "Flowers");
    let sibling = create(Page, section, "Clay");
    e.select_page(first, 2).unwrap();
    assert!(matches!(e.close(3), CloseOutcome::Closed(r) if r.clean()));
    let (life, owner, _) = open(&t.path());
    (t, life, owner, sibling, other)
}

fn scope(d: &mut Desk<'_>) -> LibraryScope {
    d.life.transport().library_version().unwrap().scope
}

// A real accepted generation, without constructing a bitmap. The synthetic
// tag below models EndPaint, then uses the actual lifecycle recheck.
fn ready(d: &mut Desk<'_>) -> (Visible, PaintTag) {
    let g = d.current_scene().geometry;
    let q = Visible { width: g.canvas.w as u32, height: g.canvas.h as u32, ..query(d.life) };
    await_result(|| {
        d.life.drive();
        match d.life.transport().try_snapshot(q, |view, _| assert_eq!(view, q)) {
            Snapshot::Ready(()) => Some(()),
            Snapshot::Pending => None,
            _ => panic!("snapshot refused"),
        }
    });
    let tag = PaintTag { generation: q.generation, raster: q.generation };
    (q, tag)
}

fn accept(d: &mut Desk<'_>, action: A) {
    let (_, tag) = ready(d);
    paint(d.life, tag, false);
    send(d, action, tag);
    receive(d);
}

fn send(d: &mut Desk<'_>, action: A, tag: PaintTag) {
    let b = &mut d.browser;
    b.creating_section = b.from_tab_plus(&action);
    b.new_page_pending = matches!(action, A::NewPage | A::NewPageIn { .. } | A::NewSubpage { .. });
    b.section_pending = b.destination(&action);
    d.life.transport().try_library_action(b.revision, tag.generation, action).unwrap();
    b.retire_list();
    b.action_pending = true;
}

fn receive(d: &mut Desk<'_>) {
    let b = &mut d.browser;
    let update = owner_list_reply(d.life);
    b.action_pending = false;
    let version = d.life.transport().library_version().unwrap().clone();
    let scope = d.life.transport().scope().unwrap();
    let changed = Some(scope) != d.life.scope();
    if changed {
        assert!(d.life.change_scope(scope, d.life.viewport()));
    }
    if changed || version.revision != b.revision {
        b.follow(version, changed);
    }
    assert!(matches!(update.result, bridge::LibraryResult::Action(Ok(_))));
    b.finish_form_action(&update.result);
    b.status = crate::demo_ui::Status::Info("Library updated");
    d.life.retire_frame();
    assert!(!d.life.is_current());
}

fn whole(g: Geometry) -> Damage {
    Damage::new(PaintRect { left: 0, top: 0, right: g.client().w, bottom: g.client().h }, g, true)
}

fn check_hold(old: Chrome, next: Geometry, scope: LibraryScope, same: bool) -> Chrome {
    let g = old.geometry;
    let panel = PanelPaint::default();
    let tag = PaintTag { generation: 1, raster: 1 };
    assert_eq!(panel.painted(whole(g), Some(tag)), Some(tag));
    let mut live = Some(old);
    let mut waiting = None;
    for pass in 0..3 {
        let clear = Waiting::withdraw(&mut live, &mut waiting, &panel, next, scope);
        let held = waiting.as_ref().expect("lost the whole UI before the next frame");
        assert_eq!(clear, !same && pass == 0);
        assert!(live.is_none());
        assert_eq!(held.0.geometry, g);
        assert_eq!(held.0.has_bitmap, same);
        assert!(held.0.cells.iter().any(|c| c.text == "Undo"));
        held.assert_display_only();
        assert_eq!(panel.get(), None);
        assert!(!panel.permits(probe(tag, false), tag, Some(tag.generation)));
    }
    assert_eq!(panel.set(None), None);
    let fresh = PaintTag { generation: 2, raster: 2 };
    let r = next.canvas;
    let partial = Damage::new(PaintRect { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h }, next, true);
    assert_eq!(panel.painted(partial, Some(fresh)), None);
    assert_eq!(panel.painted(whole(next), Some(fresh)), Some(fresh));
    waiting.unwrap().0
}

fn delayed_lists(d: &mut Desk<'_>, mut old: Chrome) -> Chrome {
    let mut replies = 0;
    // The ready view can be proved before even the first list reply is drained.
    let (view, tag) = ready(d);
    while d.browser.lists.send_next(|r, q| d.life.transport().try_library_query(r, q)).unwrap() {
        if replies == 0 {
            assert!(matches!(d.life.transport().try_snapshot(view, |_, _| ()), Snapshot::Ready(())));
            d.life.begin_dispatch(false, false);
            d.life.presentation_before(probe(tag, false));
            d.life.presentation_after(probe(tag, false));
            d.life.pump_after(After::default());
            assert!(d.life.is_current());
        }
        let mut next = d.current_scene();
        d.browser.stabilize(&mut next, Some(&old));
        assert!(next.has_bitmap, "fresh canvas is independent of list replies");
        assert!(!next
            .cells
            .iter()
            .any(|c| c.selected && c.rect.x >= next.geometry.panel.x && c.rect.y >= next.geometry.panel.y));
        if d.browser.shelf.open {
            assert!(next.cells.iter().any(|c| c.text == "Botany"
                && c.rect.x < next.geometry.canvas.x
                && c.rect.y >= next.geometry.canvas.y
                && !c.selected
                && c.action.is_none()));
        }
        for name in ["Botany", "Clay", "New page"] {
            let cell = next
                .cells
                .iter()
                .find(|c| c.text == name)
                .unwrap_or_else(|| panic!("{name} vanished after {replies} replies"));
            assert!(!cell.selected && cell.action.is_none(), "stale {name}");
            assert!(next.hit(cell.rect.x.into(), cell.rect.y.into()).is_none());
        }
        old = next;
        let reply = owner_list_reply(d.life);
        d.browser.lists.receive(reply).unwrap();
        replies += 1;
    }
    assert!(replies > 0);
    let mut exact = d.current_scene();
    d.browser.stabilize(&mut exact, Some(&old));
    // A Down time from the read gap cannot become a fresh New page command
    // just because that position now has an action again.
    let panel = PanelPaint::default();
    for (scene, time) in [(&old, 1000), (&exact, 1200)] {
        let t = PaintTag { generation: tag.generation, raster: time };
        assert_eq!(panel.painted(whole(scene.geometry), Some(t)), Some(t));
        panel.presented_commands(scene, || time);
    }
    let i = exact.cells.iter().position(|c| c.text == "New page").unwrap();
    let r = exact.cells[i].rect;
    let hit = |ms| panel.command_hit(&exact, r.x.into(), r.y.into(), Some(ms), || 1500);
    assert_eq!(hit(1100), None);
    assert_eq!(hit(1500), Some(i));
    exact
}

#[test]
fn page_and_back_wait_for_exact_frame_not_old_ink() {
    let (_t, mut life, owner, sibling, _) = fixture();
    let mut d = Desk::new(&mut life, 1440);
    let first = scope(&mut d).page.unwrap();
    for id in [sibling, first, sibling] {
        let old = d.scene();
        let action = d.tap(|c| c.rect.x >= 1200 && c.action == Some(Act::Page(A::SelectPage { id }))).unwrap();
        accept(&mut d, action);
        let held = check_hold(old, d.current_scene().geometry, scope(&mut d), false);
        let exact = delayed_lists(&mut d, held);
        assert!(exact.cells.iter().any(|c| c.selected && c.action == Some(Act::Page(A::SelectPage { id }))));
    }
    quit(life, owner);
}

#[test]
fn switch_section_and_create_page_hold_labels_without_hits() {
    let (_t, mut life, owner, _, other) = fixture();
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Shelf);
    let old = d.scene();
    let action = d.tap(|c| c.action == Some(Act::Section(other, None))).unwrap();
    accept(&mut d, action);
    let held = check_hold(old, d.current_scene().geometry, scope(&mut d), false);
    let exact = delayed_lists(&mut d, held);
    assert!(exact.cells.iter().any(|c| c.text == "Flowers" && c.selected));
    assert!(!exact.cells.iter().any(|c| c.text == "Clay"));
    let action = d.tap(|c| c.text == "New page").unwrap();
    accept(&mut d, action);
    let held = check_hold(exact, d.current_scene().geometry, scope(&mut d), false);
    assert!(!held.cells.iter().any(|c| c.text == "Flowers" && c.selected));
    assert!(d.scene().cells.iter().any(|c| c.text == "Flowers" && !c.selected));
    quit(life, owner);
}

#[test]
fn new_section_confirmation_keeps_the_list() {
    revision(true);
}

#[test]
fn preset_refresh_keeps_the_list() {
    revision(false);
}

#[test]
fn quick_new_page_keeps_navigation() {
    let (_t, mut life, owner, _, _) = fixture();
    let mut d = Desk::new(&mut life, 1440);
    let old = d.scene();
    let action = d.tap(|c| c.text == "New page").unwrap();
    accept(&mut d, action);
    let held = check_hold(old, d.current_scene().geometry, scope(&mut d), false);
    let exact = delayed_lists(&mut d, held);
    assert!(exact.cells.iter().any(|c| c.selected && matches!(c.action, Some(Act::Page(_)))));
    quit(life, owner);
}

fn revision(create: bool) {
    let (_t, mut life, owner, _, _) = fixture();
    let mut d = Desk::new(&mut life, 1440);
    let old = d.scene();
    if create {
        let book = d.browser.position.as_ref().unwrap().notebook.0;
        let action = d.tap(|c| c.action == Some(Act::NewSection(book))).unwrap();
        accept(&mut d, action);
        let pending = d.current_scene();
        assert!(pending.cells.iter().any(|c| c.text == "New section" && c.selected));
        assert!(pending.cells.iter().all(|c| c.action != Some(Act::Confirm)));
        assert!(d.scene().cells.iter().any(|c| c.action == Some(Act::Confirm)));
    } else {
        accept(&mut d, A::SelectPen { slot: 1 });
        let exact = delayed_lists(&mut d, old);
        assert!(exact.cells.iter().any(|c| c.text == "Clay"));
    }
    quit(life, owner);
}

#[test]
fn new_section_open_cancel_and_sibling_layout_changes_keep_display_only() {
    let (_t, mut life, owner, _, _) = fixture();
    let mut d = Desk::new(&mut life, 1440);
    let book = d.browser.position.as_ref().unwrap().notebook.0;
    let action = d.tap(|c| c.action == Some(Act::NewSection(book))).unwrap();
    accept(&mut d, action);
    for act in [
        Act::Cancel,
        Act::Shelf,
        Act::Shelf,
        Act::ToggleList,
        Act::ToggleList,
        Act::TogglePanel,
        Act::TogglePanel,
    ] {
        let old = d.scene();
        d.choose(act);
        let next = d.current_scene().geometry;
        if next != old.geometry {
            check_hold(old, next, scope(&mut d), true);
        } else {
            assert!(old.retain_bitmap(false, Some(next)));
        }
    }
    assert!(!d.browser.strip && !d.browser.prefer_strip && !d.browser.shelf.open);
    quit(life, owner);
}

#[test]
fn external_changes_and_recovery_cannot_retain_a_display() {
    let (_t, mut life, owner, _, _) = fixture();
    let mut d = Desk::new(&mut life, 1440);
    let g = d.scene().geometry;
    let s = scope(&mut d);
    for (m, w) in [(96, 1441), (144, 1440)] {
        let next = Geometry::new(Metrics::new(m), w, 880).unwrap();
        assert!(Waiting::begin(d.current_scene(), next, s).is_none());
    }
    assert!(Waiting::begin(d.current_scene(), g, LibraryScope { opening: s.opening + 1, ..s }).is_none());
    let palette = d.life.transport().library_version().unwrap().palette.clone();
    for (pens, lost) in [(None, 0), (Some(&palette), 2)] {
        let scene = d.browser.scene(
            g,
            Default::default(),
            pens,
            Look::default(),
            d.life.eraser,
            d.life.lasso,
            None,
            lost,
            None,
        );
        assert!(Waiting::begin(scene, g, LibraryScope { activation: s.activation + 1, ..s }).is_none());
    }
    let proof = PanelPaint::default();
    for (next, target) in [
        (Geometry::new(Metrics::new(96), 1441, 880).unwrap(), s),
        (Geometry::new(Metrics::new(144), 1440, 880).unwrap(), s),
        (g, LibraryScope { opening: s.opening + 1, ..s }),
        (g, LibraryScope { page: None, ..s }),
    ] {
        let mut live = Some(d.current_scene());
        let mut held = None;
        assert!(!Waiting::withdraw(&mut live, &mut held, &proof, g, s));
        assert!(held.as_ref().unwrap().0.has_bitmap);
        assert!(Waiting::withdraw(&mut live, &mut held, &proof, next, target));
        assert!(live.is_none() && held.is_none());
    }
    quit(life, owner);
}

#[test]
fn deleted_or_warned_context_does_not_repeat_old_names() {
    use crate::demo_ui::Status;
    let (_t, mut life, owner, sibling, _) = fixture();
    let mut d = Desk::new(&mut life, 1440);
    let old = d.scene();
    let action = d.tap(|c| c.rect.x >= 1200 && c.action == Some(Act::Page(A::SelectPage { id: sibling }))).unwrap();
    accept(&mut d, action);
    d.browser.query_status = Status::Warning("List unavailable. Try again.");
    let mut warned = d.current_scene();
    d.browser.stabilize(&mut warned, Some(&old));
    assert!(!warned.cells.iter().any(|c| c.text == "Clay"));
    let another = LibraryScope { activation: scope(&mut d).activation + 1, ..scope(&mut d) };
    assert!(Waiting::begin(warned, old.geometry, another).is_none());
    d.browser.query_status = Status::default();
    d.tap(|c| matches!(c.action, Some(Act::OpenPageMenu(_))));
    d.choose(Act::Delete);
    let deleting = d.current_scene();
    let action = d.tap(|c| c.action == Some(Act::Confirm)).unwrap();
    accept(&mut d, action);
    let mut after = d.current_scene();
    d.browser.stabilize(&mut after, Some(&deleting));
    assert!(!after.cells.iter().any(|c| c.text == "Clay"));
    assert!(Waiting::begin(deleting, after.geometry, scope(&mut d)).is_none());
    quit(life, owner);
}

#[test]
fn narrow_section_closes_before_owner_reply_then_retires_only_old_paper() {
    let (_t, mut life, owner, _, other) = fixture();
    let mut d = Desk::new(&mut life, 900);
    d.choose(Act::Shelf);
    let old = d.scene();
    let before = d.current_scene();
    let mut live = Some(d.current_scene());
    let prior = scope(&mut d);
    let (_, tag) = ready(&mut d);
    paint(d.life, tag, false);
    let action = d.tap(|c| c.action == Some(Act::Section(other, None))).unwrap();
    send(&mut d, action, tag);
    let g = d.current_scene().geometry;
    assert!(!d.browser.shelf.open && old.geometry.canvas.x > 0 && g.canvas.x == 0);
    d.life.resize_or_presentation_lost();
    let panel = PanelPaint::default();
    let mut held = None;
    for _ in 0..2 {
        assert!(!Waiting::withdraw(&mut live, &mut held, &panel, g, prior));
        assert!(held.as_ref().unwrap().0.has_bitmap && live.is_none());
    }
    let q = Visible { width: g.canvas.w as u32, height: g.canvas.h as u32, ..query(d.life) };
    assert!(matches!(d.life.transport().try_snapshot(q, |_, _| ()), Snapshot::Pending));
    receive(&mut d);
    let next = scope(&mut d);
    assert_ne!(prior.page, next.page);
    let direct = Waiting::begin(old, g, next).unwrap();
    let fresh = d.scene();
    for pass in 0..2 {
        assert_eq!(Waiting::withdraw(&mut live, &mut held, &panel, g, next), pass == 0);
        let waiting = held.as_ref().expect("second withdrawal lost the whole shell");
        waiting.assert_display_only();
        let shell = &waiting.0;
        assert!(*shell == direct.0 && !shell.has_bitmap);
        lasting_controls(&before, shell, &fresh);
        assert!(shell.cells.iter().any(|c| c.text == "Botany" && !c.selected));
        assert!(shell.cells.iter().all(|c| c.action.is_none()));
        assert!(live.is_none() && panel.get().is_none());
    }
    // A shell without a bitmap is not a source for another activation.
    let later = LibraryScope { activation: next.activation + 1, ..next };
    assert!(Waiting::withdraw(&mut live, &mut held, &panel, g, later));
    assert!(held.is_none());
    quit(life, owner);
}

#[test]
fn narrow_new_section_switches_paper_without_opening_the_shelf() {
    let (_t, mut life, owner, _, _) = fixture();
    let mut d = Desk::new(&mut life, 900);
    let book = d.browser.position.as_ref().unwrap().notebook.0;
    let old = d.scene();
    let prior = scope(&mut d);
    let (_, tag) = ready(&mut d);
    paint(d.life, tag, false);
    let action = d.tap(|c| c.action == Some(Act::NewSection(book))).unwrap();
    send(&mut d, action, tag);
    assert!(!d.browser.shelf.open && !d.browser.shelf.close_after_edit);
    assert_eq!(old.geometry, d.current_scene().geometry);
    receive(&mut d);
    let next = scope(&mut d);
    assert!(!d.browser.shelf.open && next != prior);
    let g = d.current_scene().geometry;
    assert_eq!(g.canvas.x, 0);
    check_hold(old, g, next, false);
    quit(life, owner);
}

// Model the native paint timing with plain data. Exercise the real staging,
// receipt, queue floor and Life admission path without a window or raster.
fn closing_list(eraser: bool) {
    let (_t, mut life, owner, _, _) = fixture();
    let mut d = Desk::new(&mut life, 1440);
    if eraser { d.choose(Act::Eraser); }
    let old = d.scene();
    let row = old.cells.iter().find(|c| c.text == "Clay").unwrap().rect;
    let (x, y) = (f64::from(row.x + row.w / 2), f64::from(row.y + row.h / 2));
    assert!(!old.geometry.canvas_input(x, y, false) && old.hit(x, y).is_some());
    d.choose(Act::ToggleList);
    let g = d.current_scene().geometry;
    assert!(g.canvas_input(x, y, false));
    d.life.resize_or_presentation_lost();
    let fence = PaintFence::default();
    let mut held = Waiting::begin(old, g, scope(&mut d));
    let (_, tag) = ready(&mut d);
    assert!(Waiting::take_for_frame(&mut held, &fence, tag.generation).is_some());
    fence.painted(tag, || 100);
    let mut receipt = Some(probe(tag, false));
    let mut dispatch = |life: &mut Life<BridgePort>, kind, ms| {
        life.pump_before(Before::default());
        if let Some(time) = fence.take() { life.retire_unrouted(time); }
        if let Some(p) = receipt { life.presentation_before(p); }
        let mut sample = mouse(kind, ms, x);
        sample.point.as_mut().unwrap().y = y - f64::from(g.canvas.y);
        life.packet(sample);
        if let Some(p) = receipt.take() { life.presentation_after(p); }
        life.pump_after(After::default());
    };
    if !eraser {
        dispatch(d.life, Kind::Move, 70); // Commit the receipt before the queued ink Down.
        assert!(d.life.is_current());
    }
    for ms in [80, 99, 100, 101] { // Before, during, tied with and after the replacement paint.
        dispatch(d.life, Kind::Down, ms);
        assert_eq!(d.life.bound().is_some(), ms > 100, "queued at {ms}, eraser={eraser}");
        assert_eq!(d.life.eraser_path().is_some(), eraser && ms > 100);
    }
    d.life.acknowledge_cancel(); // Drop only the valid post-paint preview.
    quit(life, owner);
}

#[test]
fn closing_list_fences_eraser_on_provisional_canvas() {
    closing_list(true);
}

#[test]
fn closing_list_fences_ink_after_queued_move_commits_canvas() {
    closing_list(false);
}

#[test]
fn only_replacement_paint_fences_once_even_with_retry_and_overlapping_paste() {
    let (_t, mut life, owner, _, _) = fixture();
    let mut d = Desk::new(&mut life, 1440);
    let g = d.scene().geometry;
    let s = scope(&mut d);
    let fence = PaintFence::default();
    let tag = |generation| PaintTag { generation, raster: generation };
    fence.arm(2); // Paste, then two replacements before either paint completes.
    for generation in [3, 4] {
        let mut slot = Waiting::begin(d.current_scene(), g, s);
        assert!(Waiting::take_for_frame(&mut slot, &fence, generation).is_some());
        fence.painted(tag(generation - 1), || panic!("old front"));
        assert_eq!(fence.take(), None);
    }
    let panel = PanelPaint::default();
    assert_eq!(panel.painted(Damage::default(), Some(tag(4))), None);
    assert!(panel.request_retry(tag(4)));
    assert_eq!(fence.take(), None);
    let retry = panel.painted(whole(g), Some(tag(5))).unwrap();
    fence.painted(retry, || 100);
    fence.painted(retry, || panic!("repair extended the fence"));
    assert_eq!(fence.take(), Some(100));
    assert_eq!(fence.take(), None);
    quit(life, owner);
}

#[test]
fn ordinary_refresh_does_not_fence_immediate_ink() {
    let (_t, mut life, owner, _, _) = fixture();
    let mut d = Desk::new(&mut life, 1440);
    let (_, tag) = ready(&mut d);
    let fence = PaintFence::default();
    assert!(Waiting::take_for_frame(&mut None, &fence, tag.generation).is_none());
    fence.painted(tag, || panic!("ordinary ink must not be fenced"));
    paint(d.life, tag, false);
    packet(d.life, Kind::Down, 100, 40.);
    assert_eq!(d.life.bound(), Some(Device::Mouse));
    d.life.acknowledge_cancel();
    quit(life, owner);
}

// Compare the actual intersection, not a list of the controls we remembered
// to add. Do not expect any old target, selection or hit authority to survive.
fn lasting_controls(before: &Chrome, held: &Chrome, fresh: &Chrome) {
    assert!(held.cells.iter().all(|c| c.action.is_none()));
    let mut missing = vec![];
    for c in before.cells.iter().filter(|c| c.action.is_some()) {
        let same = |b: &CellPaint| b.rect == c.rect && b.text == c.text && b.role == c.role;
        if fresh.cells.iter().any(|b| same(b) && b.action == c.action) {
            let r = c.rect;
            assert!(held.hit((r.x + r.w / 2).into(), (r.y + r.h / 2).into()).is_none());
            if !held.cells.iter().any(same) {
                missing.push((&c.text, r));
            }
        }
    }
    assert!(missing.is_empty(), "lasting controls disappeared: {missing:?}");
}

#[test]
fn lasting_controls_survive_page_section_and_creation_holds() {
    for width in [1440, 720, 320, 560] {
        let (_t, mut life, owner, sibling, other) = fixture();
        let mut d = Desk::new(&mut life, width);
        if width == 720 {
            d.choose(Act::ToggleList);
        }
        let book = d.browser.position.as_ref().unwrap().notebook.0;
        for step in 0..4 {
            if step == 3 && width < 584 { break; }
            let before = d.scene();
            let old = d.current_scene();
            if step != 3 {
                assert_eq!(old.cells.iter().any(|c| c.action == Some(Act::Toolbar(Tab::Page))), width >= 480);
                assert_eq!(old.cells.iter().any(|c| c.action == Some(Act::Utilities)), width >= 1100);
            }
            let action = match step {
                0 if !old.geometry.strip => d.tap(|c| c.action == Some(Act::Page(A::SelectPage { id: sibling }))).unwrap(),
                1 if !old.geometry.strip => d.tap(|c| matches!(c.action, Some(Act::Section(id, _)) if id == other)).unwrap(),
                2 if !old.geometry.strip => d.tap(|c| c.action == Some(Act::Page(A::NewPage))).unwrap(),
                // A collapsed strip still follows owner activations without a visible list.
                0 => A::SelectPage { id: sibling },
                1 => A::SelectSection { id: other, preferred: None },
                2 => A::NewPage,
                _ => d.tap(|c| c.action == Some(Act::NewSection(book))).unwrap(),
            };
            let prior = scope(&mut d);
            accept(&mut d, action);
            let next = scope(&mut d);
            assert_ne!(prior, next);
            let fresh = d.scene();
            let held = check_hold(old, fresh.geometry, next, prior == next);
            lasting_controls(&before, &held, &fresh);
        }
        quit(life, owner);
    }
}

#[test]
fn chooser_never_leaves_close_choices_or_messages_in_a_hold() {
    for width in [1440, 720, 320] {
        let (_t, mut life, owner, sibling, _) = fixture();
        let mut d = Desk::new(&mut life, width);
        d.choose(Act::OpenExport);
        d.browser.status = crate::demo_ui::Status::Info("transient message");
        let prior = scope(&mut d);
        for next in [prior, LibraryScope { page: Some(sibling), activation: prior.activation + 1, ..prior }] {
            let chooser = d.scene();
            assert!(chooser.cells.iter().any(|c| c.action == Some(Act::CloseExport)));
            assert!(chooser.cells.iter().any(|c| c.text == "Export current page"));
            assert!(chooser.cells.iter().any(|c| c.text == "transient message"));
            let g = chooser.geometry;
            let held = check_hold(chooser, g, next, next == prior);
            assert!(held.cells.iter().all(|c| c.rect.y == 0 && c.text != "Close"));
        }
        quit(life, owner);
    }
}

#[test]
fn modal_tab_row_keeps_disabled_slots_and_never_overlaps_retained_tabs() {
    use crate::demo_ui::pages::{Lists, Widths};
    use crate::demo_ui::Role;
    for width in [640, 720, 1100, 1440] {
        for mode in ["New section", "New page", "Rename", "Move"] {
            let (_t, mut life, owner, _, _) = fixture();
            let mut d = Desk::new(&mut life, width);
            d.choose(Act::Toolbar(Tab::Page));
            if d.scene().geometry.panel.w == 0 { d.choose(Act::ToggleList); }
            d.browser.widths = Widths::measure(&Lists::from_owner(&d.browser.lists), |_| Ok(54)).unwrap();
            let before = d.scene();
            let p = d.browser.position.clone().unwrap();
            match mode {
                "New section" => {
                    if !before.cells.iter().any(|c| c.action == Some(Act::NewSection(p.notebook.0))) {
                        d.choose(Act::Sections(p.notebook.0));
                    }
                    let create = d.tap(|c| c.action == Some(Act::NewSection(p.notebook.0))).unwrap();
                    accept(&mut d, create);
                }
                "New page" => {
                    if width < 1100 { d.choose(Act::OpenExport); }
                    d.choose(Act::Utilities);
                    d.choose(Act::NamedPage(p.section.0));
                }
                _ => {
                    d.tap(|c| matches!(c.action, Some(Act::OpenPageMenu(_))));
                    d.choose(if mode == "Rename" { Act::Rename } else { Act::Move });
                }
            }
            if mode != "Move" {
                d.browser.form.as_mut().unwrap().text = "Fresh".encode_utf16().collect();
            }
            let during = d.scene();
            let action = d.tap(|c| if mode == "Move" {
                matches!(c.action, Some(Act::Put(_, Placement::End)))
            } else {
                c.action == Some(Act::Confirm)
            }).unwrap();
            accept(&mut d, action);
            assert!(d.browser.lists.refreshing());
            let mut pending = d.current_scene();
            d.browser.stabilize(&mut pending, Some(&during));
            let fresh = d.scene();
            for scene in [&before, &during, &pending, &fresh] {
                let row: Vec<_> = scene.cells.iter().filter(|c| c.rect.y == scene.geometry.band.h).collect();
                for (i, c) in row.iter().enumerate() {
                    for b in &row[i + 1..] {
                        assert!(c.rect.x + c.rect.w <= b.rect.x || b.rect.x + b.rect.w <= c.rect.x,
                            "{mode} {width}: {} {:?} overlaps {} {:?}", c.text, c.rect, b.text, b.rect);
                    }
                }
            }
            for name in ["Draw", "Page", "Export", "Tools"] {
                let y = if name == "Tools" { 68 } else { 0 };
                let button = |scene: &Chrome| scene.cells.iter().position(|c| c.rect.y == y && c.text == name);
                if name == "Tools" && width < 1100 {
                    assert!([&before, &during, &pending, &fresh].into_iter().all(|s| button(s).is_none()));
                    continue;
                }
                let r = before.cells[button(&before).unwrap()].rect;
                let c = &during.cells[button(&during).expect("missing modal button")];
                assert_eq!(c.rect, r);
                if mode == "New section" {
                    assert!(c.action.is_none());
                    let save = during.hit((r.x + r.w / 2).into(), (r.y + r.h / 2).into()).unwrap();
                    assert!(during.cells[save].action == Some(Act::Confirm));
                    continue;
                }
                assert!(c.role == Role::Disabled && c.action.is_none());
                super::export_ui::assert_dimmed(&during, c);
                assert!(during.hit((r.x + r.w / 2).into(), (r.y + r.h / 2).into()).is_none());
                for scene in [&pending, &fresh] {
                    let i = button(scene).unwrap();
                    assert_eq!(scene.cells[i].rect, r);
                    assert_eq!(scene.hit(r.x.into(), r.y.into()), Some(i));
                }
            }
            if mode != "Move" {
                assert!(during.cells.iter().any(|c| c.text == "Fresh" && c.rect.w >= if mode == "New section" { 160 } else { 200 }));
            }
            quit(life, owner);
        }
    }
}

#[test]
fn pen_column_clean_tab_tap_keeps_the_workspace_not_the_editor_in_a_hold() {
    use crate::demo_ui::{FormKind, Role};
    for width in [720, 1440] {
        let (_t, mut life, owner, _, other) = fixture();
        let mut d = Desk::new(&mut life, width);
        let palette = d.life.transport().library_version().unwrap().palette.clone();
        let before = d.scene();
        d.browser.form(FormKind::Pen(palette.clone()), "");
        let editor = d.scene();
        let visible_editor = d.current_scene();
        for cell in before.cells.iter().filter(|c| c.rect.y < before.geometry.canvas.y) {
            if cell.role == Role::Pen {
                assert!(editor
                    .cells
                    .iter()
                    .any(|e| e.rect == cell.rect && e.selected == cell.selected && e.role == Role::Pen));
            } else {
                assert!(editor.cells.contains(cell), "moved or changed {}", cell.text);
            }
        }
        let tab = editor.cells.iter().find(|c| c.text == "Botany").unwrap();
        let index = editor.hit(tab.rect.x.into(), tab.rect.y.into()).unwrap();
        let act = editor.command(index).unwrap();
        assert!(matches!(act,Act::Section(id,_) if id == other));
        assert!(d.browser.outside_pen(&act, &palette, editor.geometry));
        let choice = d.browser.route_at(editor.geometry, act, false, None).unwrap();
        accept(&mut d, choice);
        let fresh = d.scene();
        let held = check_hold(visible_editor, fresh.geometry, scope(&mut d), false);
        assert!(!held.cells.iter().any(|c| matches!(c.text.as_str(), "Done" | "Cancel" | "Marker")));
        lasting_controls(&editor, &held, &fresh);
        assert_eq!(d.browser.position.as_ref().unwrap().section.0, other);
        quit(life, owner);
    }
}

#[test]
fn pen_column_cancel_fences_newly_exposed_paper_without_delaying_fresh_ink() {
    use crate::demo_ui::FormKind;
    for eraser in [false, true] {
        let (_t, mut life, owner, _, _) = fixture();
        let mut d = Desk::new(&mut life, 720);
        if eraser {
            d.choose(Act::Eraser);
        }
        let palette = d.life.transport().library_version().unwrap().palette.clone();
        d.browser.form(FormKind::Pen(palette), "");
        let editor = d.scene();
        let proof = PanelPaint::default();
        proof.presented_commands(&editor, || 100);
        let r = editor.cells.iter().find(|c| c.action == Some(Act::Cancel)).unwrap().rect;
        let (x, y) = (f64::from(r.x + 22), f64::from(r.y + 22));
        let index = proof.command_hit(&editor, x, y, Some(500), || 500).unwrap();
        d.browser.route(editor.command(index).unwrap(), false, None);
        let next = d.scene();
        assert!(next.geometry.canvas_input(x, y, false));
        d.life.resize_or_presentation_lost();
        let (_, tag) = ready(&mut d);
        assert_eq!(proof.painted(whole(next.geometry), Some(tag)), Some(tag));
        proof.presented_commands(&next, || 1000);
        let mut receipt = Some(probe(tag, false));
        for ms in [999, 1000, 1001] {
            d.life.pump_before(Before::default());
            if let Some(time) = proof.take_editor_floor() {
                d.life.retire_unrouted(time);
            }
            if let Some(p) = receipt {
                d.life.presentation_before(p);
            }
            let mut sample = mouse(Kind::Down, ms, x);
            sample.point.as_mut().unwrap().y = y - f64::from(next.geometry.canvas.y);
            d.life.packet(sample);
            if let Some(p) = receipt.take() {
                d.life.presentation_after(p);
            }
            d.life.pump_after(After::default());
            assert_eq!(d.life.bound().is_some(), ms > 1000);
            assert_eq!(d.life.eraser_path().is_some(), ms > 1000 && eraser);
        }
        d.life.acknowledge_cancel();
        quit(life, owner);
    }
}
