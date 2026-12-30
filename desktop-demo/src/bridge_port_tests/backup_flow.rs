use super::*;

#[test]
fn duplicate_then_bring_back_through_the_real_owner_in_cancelable_steps() {
    use crate::demo_ui::backups::Command;
    use nightink::editor::BackupOutcome;
    let t = Temp::new();
    let mut seed = Editor::open(&t.path(), 0).unwrap();
    let a = seed.page_id().unwrap();
    let b = seed
        .apply_library_action(A::NewPage, 2)
        .unwrap()
        .created
        .unwrap();
    seed.apply_library_action(
        A::Rename {
            id: b,
            name: "نور".into(),
        },
        3,
    )
    .unwrap();
    assert!(matches!(
        seed.backup_if_due(4),
        BackupOutcome::Checked(Some(_))
    ));
    seed.apply_library_action(A::SoftDelete { id: a }, 5)
        .unwrap();
    assert!(matches!(seed.close(6),CloseOutcome::Closed(r) if r.clean()));
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    assert_eq!(d.dots(Page), b);
    let duplicate = d.act(Act::Page(A::Duplicate { id: b }));
    assert_eq!(duplicate.page, duplicate.created);
    d.choose(Act::Shelf);
    d.choose(Act::ShelfBin);
    assert!(d.scene().cells.iter().any(|c| c.text == "Look in a backup"));
    d.browser.open_backups(&t.path());
    let frame = |d: &mut Desk| {
        d.life.retire_frame();
        let g = d.scene().geometry;
        let tag = frame_for(d.life, g.canvas.w as u32, g.canvas.h as u32).0;
        paint(d.life, tag, false);
        let scene = d.current_scene();
        d.browser.note_band_drawn(&scene);
        tag
    };
    let advance = |d: &mut Desk| {
        frame(d);
        await_result(|| d.browser.advance_backup(d.life, None, Instant::now()).then_some(()));
    };
    let submit = |d: &mut Desk, cancel: bool| {
        let tag = frame(d);
        let scene = d.current_scene();
        let g = scene.geometry;
        let proof = crate::demo_ui::paint::PanelPaint::default();
        let area = crate::guide_paint::PaintRect { left: 0, top: 0, right: g.client().w, bottom: g.client().h };
        assert_eq!(proof.painted(crate::demo_ui::paint::Damage::new(area, g, true), Some(tag)), Some(tag));
        proof.presented_commands(&scene, || 100);
        assert!(scene.cells.iter().any(|c| c.text == "Bringing back 2 pages…"));
        await_result(|| d.browser.advance_backup(d.life, Some((&scene, &proof)), Instant::now()).then_some(()));
        if cancel {
            // No pending library reply has been consumed. The already accepted Cancel
            // remains a local stop request, never permission to start another edit.
            let index = scene.cells.iter().position(|c| c.text == "Cancel").unwrap();
            assert_eq!(proof.command_index(&scene, index, Some(300), || 320), Some(index));
            let hit = d.browser.control_hit(&scene, index, tag).unwrap();
            assert!(d.life.idle_for_capture(crate::demo_lifecycle::Surface::Controls(Some(hit))));
            let cancel = d.browser.stage_command(&scene, hit, d.life).unwrap();
            assert!(d.browser.cancel_backup(&cancel));
            d.browser.route(cancel, false, None);
            assert!(d.browser.transferring() && d.browser.action_pending);
            assert!(!d.browser.advance_backup(d.life, Some((&scene, &proof)), Instant::now()));
            assert!(scene.cells.iter().enumerate().all(|(i, _)| d.browser.control_hit(&scene, i, tag).is_none()));
        }
        assert!(d.browser.action_pending);
        finish_page(d);
    };
    advance(&mut d);
    d.choose(Act::Backup(Command::Day(0)));
    advance(&mut d);
    d.tap(|c| c.text == "My notebook" && matches!(c.action, Some(Act::Backup(Command::Row(_)))));
    advance(&mut d);
    d.tap(|c| c.text == "Notes" && matches!(c.action, Some(Act::Backup(Command::Row(_)))));
    advance(&mut d);
    assert!(d
        .scene()
        .cells
        .iter()
        .any(|c| c.backup_detail() == Some("In the recycle bin")));
    d.choose(Act::Backup(Command::Row(b)));
    assert!(d
        .scene()
        .cells
        .iter()
        .any(|c| c.text == "Bring back 1 page"));
    d.choose(Act::Backup(Command::Row(b)));
    d.tap(|c| matches!(c.action, Some(Act::Backup(Command::Bring(_)))));
    advance(&mut d);
    // Ctrl+F must not hide a cancellable transfer behind a fresh search.
    d.browser.open_find();
    assert!(d.browser.transferring() && d.browser.shelf.search.is_none());
    submit(&mut d, true);
    assert_eq!(d.browser.restore_message, "Cancelled. 1 of 2 pages back.");
    assert!(!d.browser.advance_backup(d.life, None, Instant::now()));
    assert!(d.browser.restore_message.contains("1 of 2"));
    assert!(!d.browser.transferring());
    d.tap(|c| matches!(c.action, Some(Act::Backup(Command::Bring(_)))));
    advance(&mut d);
    submit(&mut d, false);
    submit(&mut d, false);
    assert_eq!(d.browser.restore_message, "2 pages are back");
    assert!(d
        .browser
        .position
        .as_ref()
        .unwrap()
        .section
        .1
        .starts_with("Back from "));
    quit(life, owner);
    let e = Editor::open(&t.path(), 0).unwrap();
    assert_eq!(
        e.nodes()
            .filter(|n| n.name.starts_with("Back from "))
            .count(),
        2
    );
    assert_eq!(
        e.nodes()
            .filter(|n| n.kind == nightink::model::Kind::Page)
            .count(),
        6
    );
    assert!(matches!(e.close(7),CloseOutcome::Closed(r) if r.clean()));
}

fn finish_page(d: &mut Desk) {
    let update = owner_list_reply(d.life);
    let version = d.life.transport().library_version().unwrap().clone();
    let scope = d.life.transport().scope().unwrap();
    let changed = Some(scope) != d.life.scope();
    if changed {
        assert!(d.life.change_scope(scope, d.life.viewport()));
    }
    let b = &mut d.browser;
    b.follow(version, changed);
    b.action_pending = false;
    let crate::demo_lifecycle::control_list::ListReply::Action(result) =
        b.list.receive(b.query(), b.revision, update)
    else {
        panic!()
    };
    b.finish_form_action(&result);
    b.finish_backup(&result, true);
    assert!(
        matches!(result, bridge::LibraryResult::Action(Ok(_))),
        "{result:?}"
    );
}

#[test]
fn interrupted_cancel_press_across_second_owner_reply_needs_a_fresh_tap() {
    use crate::demo_ui::{backups::Command, paint::{Damage, PanelPaint}};
    use nightink::editor::BackupOutcome;
    let t = Temp::new();
    let mut seed = Editor::open(&t.path(), 0).unwrap();
    for i in [1, 2] { seed.apply_library_action(A::NewPage, i).unwrap(); }
    assert!(matches!(seed.backup_if_due(4), BackupOutcome::Checked(Some(_))));
    assert!(matches!(seed.close(6), CloseOutcome::Closed(r) if r.clean()));
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Shelf);
    d.choose(Act::ShelfBin);
    d.browser.open_backups(&t.path());
    let proof = PanelPaint::default();
    let present = |d: &mut Desk, clock| {
        d.life.retire_frame();
        let g = d.scene().geometry;
        let tag = frame_for(d.life, g.canvas.w as u32, g.canvas.h as u32).0;
        paint(d.life, tag, false);
        let scene = d.current_scene();
        let area = crate::guide_paint::PaintRect { left: 0, top: 0, right: g.client().w, bottom: g.client().h };
        assert_eq!(proof.painted(Damage::new(area, g, true), Some(tag)), Some(tag));
        proof.presented_commands(&scene, || clock);
        (tag, scene)
    };
    let receive = |d: &mut Desk| {
        present(d, 1);
        await_result(|| d.browser.advance_backup(d.life, None, Instant::now()).then_some(()));
    };
    receive(&mut d);
    d.choose(Act::Backup(Command::Day(0)));
    receive(&mut d);
    d.tap(|c| c.text == "My notebook" && matches!(c.action, Some(Act::Backup(Command::Row(_)))));
    receive(&mut d);
    d.tap(|c| c.text == "Notes" && matches!(c.action, Some(Act::Backup(Command::Row(_)))));
    receive(&mut d);
    d.tap(|c| matches!(c.action, Some(Act::Backup(Command::Bring(_)))));
    receive(&mut d);
    let (_, first) = present(&mut d, 100);
    let start = Instant::now();
    assert!(!d.browser.advance_backup(d.life, Some((&first, &proof)), start));
    assert!(!d.browser.advance_backup(d.life, Some((&first, &proof)), start + Duration::from_millis(199)));
    assert!(d.browser.advance_backup(d.life, Some((&first, &proof)), start + Duration::from_millis(200)));
    finish_page(&mut d);
    let (second, s) = present(&mut d, 1200);
    let at = Instant::now() + Duration::from_secs(2);
    assert!(!d.browser.advance_backup(d.life, Some((&s, &proof)), at));
    assert!(d.browser.advance_backup(d.life, Some((&s, &proof)), at + Duration::from_secs(1)));
    // Only the portable command state machine: no platform input or dispatch.
    let i = s.cells.iter().position(|c| c.text == "Cancel").unwrap();
    assert_eq!(proof.command_index(&s, i, Some(2300), || 2300), Some(i));
    let held = d.browser.control_hit(&s, i, second).unwrap();
    assert!(d.life.idle_for_capture(crate::demo_lifecycle::Surface::Controls(Some(held))));
    d.browser.backup_press(held);
    assert!(d.browser.action_pending && d.browser.transferring());
    finish_page(&mut d);
    assert_ne!(d.life.desired(), Some(second.generation));
    assert!(d.browser.transferring(), "Down alone must not cancel");
    let (third, next) = present(&mut d, 2400);
    d.life.pump_before(Before::default());
    d.life.stage_touch_control(held);
    assert!(d.life.finish_control(Some(third)).is_none(), "retired Up has no authority");
    d.life.pump_after(After::default());
    let returned = Instant::now() + Duration::from_secs(4);
    for millis in [0, 150, 999] {
        assert!(!d.browser.advance_backup(d.life, Some((&next, &proof)), returned + Duration::from_millis(millis)));
    }
    let j = next.cells.iter().position(|c| c.text == "Cancel").unwrap();
    assert_eq!(proof.command_index(&next, j, Some(2900), || 2900), Some(j));
    let fresh = d.browser.control_hit(&next, j, third).unwrap();
    assert_eq!(fresh.restore, held.restore);
    d.browser.backup_press(fresh);
    d.life.pump_before(Before::default());
    d.life.stage_touch_control(fresh);
    let hit = d.life.finish_control(Some(third)).unwrap();
    let stop = d.browser.stage_command(&next, hit, d.life).unwrap();
    d.life.pump_after(After::default());
    d.browser.route(stop, false, None);
    assert_eq!(d.browser.restore_message, "Cancelled. 2 of 3 pages back.");
    assert!(!d.browser.transferring());
    quit(life, owner);
    let e = Editor::open(&t.path(), 0).unwrap();
    assert_eq!(e.nodes().filter(|n| n.kind == nightink::model::Kind::Page).count(), 5);
    assert!(matches!(e.close(7), CloseOutcome::Closed(r) if r.clean()));
}
