use super::*;
use crate::demo_lifecycle::{PaintTag, Scope};
use crate::demo_ui::paint::PanelPaint;
use crate::demo_ui::tests::repaint;
use nightink::library::LibraryReceipt;

fn browser() -> Browser {
    let mut b = Browser::default();
    b.scope = Some(LibraryScope { opening: 1, activation: 1, page: Some(10) });
    b.shelf.backups = Some(Panel::missing_rows());
    b
}
fn scene(b: &Browser) -> Chrome {
    let geometry = Geometry::new(Metrics::new(96), 320, 232).unwrap();
    let mut out = Chrome { geometry, cells: vec![], has_bitmap: true, targets: Default::default(), section_line: None };
    b.shelf.backups.as_ref().unwrap().paint(&mut out, geometry.panel, true);
    out
}
fn publish(proof: &PanelPaint, scene: &Chrome, tag: PaintTag, clock: u64) {
    assert_eq!(proof.painted(repaint(scene.geometry, None), Some(tag)), Some(tag));
    proof.presented_commands(scene, || clock);
}
fn command(proof: &PanelPaint, s: &Chrome, down: u32) -> Option<usize> {
    let r = s.cells.iter().find(|c| matches!(c.action, Some(Act::Backup(Command::Bring(_) | Command::Cancel(_)))))?.rect;
    proof.command_hit(s, (r.x + r.w/2).into(), (r.y + r.h/2).into(), Some(down), || 2000)
}
fn ok() -> LibraryResult {
    LibraryResult::Action(Ok(LibraryReceipt { page: Some(30), created: Some(30), changed: true, affected: vec![30] }))
}

#[test]
fn accepted_bring_retires_on_untick_equal_size_edit_or_donor_change() {
    let mut life = Life::new(Scope { session: 1, library: 1, page: 10, activation: 1 },
        crate::demo_view::Viewport::new(1., 0.).unwrap(), crate::pump_tests::Fake::default());
    let tag = PaintTag { generation: life.desired().unwrap(), raster: 1 };
    life.show(tag.generation);
    for edit in ["untick", "equal", "donor", "completed"] {
        let mut b = browser();
        let old = scene(&b);
        let proof = PanelPaint::default();
        publish(&proof, &old, tag, 100);
        let i = command(&proof, &old, 300).unwrap();
        let hit = b.control_hit(&old, i, tag).unwrap();
        let action = b.stage_command(&old, hit, &mut life).unwrap();
        match edit {
            "untick" => b.backup_command(Command::Row(11)),
            "equal" => { b.backup_command(Command::Row(11)); b.backup_command(Command::Row(10)); }
            "donor" => b.shelf.backups = Some(Panel::missing_rows()),
            _ => {
                let p = b.shelf.backups.as_mut().unwrap();
                p.sent = true; p.owner = b.scope; p.total = 1;
                b.finish_backup(&ok(), true);
            }
        }
        // Even before the next accepted paint the old scene has no authority.
        assert!(b.control_hit(&old, i, tag).is_none());
        assert!(b.stage_command(&old, hit, &mut life).is_none());
        assert!(!b.accepts_backup(match action { Act::Backup(c) => c, _ => panic!() }));
        b.route(action, false, None);
        assert!(!b.transferring());
        let new = scene(&b);
        assert!(command(&proof, &new, 600).is_none());
        publish(&proof, &new, tag, 650);
        assert!(command(&proof, &new, 600).is_none());
        assert!(command(&proof, &new, 849).is_none());
        let fresh = b.control_hit(&new, command(&proof, &new, 850).unwrap(), tag).unwrap();
        assert_ne!(fresh, hit);
        assert!(b.stage_command(&new, hit, &mut life).is_none());
        assert!(matches!(b.stage_command(&new, fresh, &mut life), Some(Act::Backup(Command::Bring(_)))));
    }
}

#[test]
fn cancel_uses_one_guard_per_run_and_counts_from_accepted_progress() {
    let mut b = browser();
    let anchor = Instant::now();
    let p = b.shelf.backups.as_mut().unwrap();
    p.owner = b.scope; p.total = 2; p.sent = true;
    let tag = PaintTag { generation: 1, raster: 1 };
    let proof = PanelPaint::default();
    let first = scene(&b);
    publish(&proof, &first, tag, 100);
    b.shelf.backups.as_mut().unwrap().note_progress(&first, &proof, anchor);
    b.finish_backup(&ok(), true);
    let second = scene(&b);
    assert!(first.cells.iter().zip(&second.cells).all(|(a,b)| a.same_picture(b)));
    let after_reply = anchor + Duration::from_secs(3);
    assert!(!b.shelf.backups.as_ref().unwrap().can_submit(after_reply));
    publish(&proof, &second, tag, 320);
    b.shelf.backups.as_mut().unwrap().note_progress(&second, &proof, after_reply);
    assert!(command(&proof, &second, 299).is_none());
    let i = command(&proof, &second, 300).unwrap();
    let p = b.shelf.backups.as_ref().unwrap();
    assert!(!p.can_submit(after_reply + Duration::from_millis(999)));
    assert!(p.can_submit(after_reply + Duration::from_secs(1)));
    let stop = second.command(i).unwrap();
    b.route(stop.clone(), false, None);
    assert!(!b.transferring());
    let p = b.shelf.backups.as_mut().unwrap();
    p.owner = b.scope; p.total = 2; p.done = 0;
    let next = scene(&b);
    publish(&proof, &next, tag, 1000);
    assert!(command(&proof, &next, 1199).is_none());
    assert!(command(&proof, &next, 1200).is_some());
    b.route(stop, false, None);
    assert!(b.transferring());
}

#[test]
fn only_complete_confirmed_runs_mark_selected_missing_rows_as_brought_back() {
    for mode in ["subset", "section", "book", "cancel", "failure", "uncertain", "last"] {
        let mut b = browser();
        let p = b.shelf.backups.as_mut().unwrap();
        if matches!(mode, "book" | "section") { p.ticks.clear(); }
        if mode == "book" { p.section = None; }
        p.rows[2].note = Some("In the recycle bin");
        p.owner = b.scope; p.sent = true; p.total = 2; p.done = usize::from(mode != "cancel");
        if matches!(mode, "cancel" | "failure" | "uncertain" | "last") {
            b.backup_command(b.shelf.backups.as_ref().unwrap().dismiss());
            assert!(b.transferring());
        }
        let reply = match mode {
            "failure" => LibraryResult::Action(Err(LibraryError::Copy("No space."))),
            "uncertain" => LibraryResult::Uncertain,
            _ => ok(),
        };
        b.finish_backup(&reply, true);
        assert!(!b.transferring());
        let p = b.shelf.backups.as_ref().unwrap();
        let all = matches!(mode, "book" | "section");
        let complete = all || matches!(mode, "last" | "subset");
        if mode == "failure" { assert_eq!(p.message, "No space. 1 of 2 pages back."); }
        if mode == "uncertain" { assert!(p.message.contains("Save uncertain")); }
        if mode == "cancel" { assert_eq!(p.message, "Cancelled. 1 of 2 pages back."); }
        if complete { assert!(b.shelf.open && p.ticks.is_empty() && p.message.starts_with("2 pages are back")); }
        assert_eq!(p.rows[0].note, Some(if all { "Brought back" } else { "Not in your notes now" }));
        assert_eq!(p.rows[1].note, Some(if complete { "Brought back" } else { "Not in your notes now" }));
        assert_eq!(p.rows[2].note, Some("In the recycle bin"));
    }
}

#[test]
fn compact_restore_resize_and_missing_or_replaced_cancel_need_new_visible_time() {
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        let mut b = browser();
        b.trash = true;
        let fit = |b: &mut Browser, w, h| {
            b.fit_client(m, m.px(w), m.px(h), true, false);
            assert!(!b.strip && !b.shelf.open && !b.shelf.tools);
            b.geometry(m, m.px(w), m.px(h), false).map(|g| b.scene(g, Default::default(),
                Some(&PenPalette::default()), Look::default(), Default::default(), Default::default(), None, 0, None))
        };
        let proof = PanelPaint::default();
        let tag = PaintTag { generation: 1, raster: 1 };
        let at = Instant::now();
        // Preparing in the compact Recycle bin rather than the wide shelf or Utilities.
        let p = b.shelf.backups.as_mut().unwrap();
        p.owner = b.scope;
        for width in [600, 480] {
            let s = fit(&mut b, width, 420).unwrap();
            assert!(s.cells.iter().any(|c| c.text == "Bringing back…"));
            assert_eq!(s.geometry.panel.w, m.px(240));
            publish(&proof, &s, tag, 100);
            let i = command(&proof, &s, 300).unwrap();
            assert!(b.control_hit(&s, i, tag).is_some());
        }
        b.shelf.backups.as_mut().unwrap().total = 2;
        let first = fit(&mut b, 600, 420).unwrap();
        publish(&proof, &first, tag, 200);
        let p = b.shelf.backups.as_mut().unwrap();
        p.note_progress(&first, &proof, at);
        assert!(!p.can_submit(at + Duration::from_millis(999)));
        assert!(p.can_submit(at + Duration::from_secs(1)));
        p.sent = true;
        b.finish_backup(&ok(), false);
        let p = b.shelf.backups.as_mut().unwrap();
        p.note_progress(&first, &proof, at);
        let later = at + Duration::from_secs(3);
        assert!(p.can_submit(later));
        let narrow = fit(&mut b, 480, 420).unwrap();
        let p = b.shelf.backups.as_mut().unwrap();
        assert!(!p.can_submit(later));
        publish(&proof, &narrow, tag, 500);
        assert!(command(&proof, &narrow, 699).is_none());
        let i = command(&proof, &narrow, 700).unwrap();
        p.note_progress(&narrow, &proof, later);
        assert!(!p.can_submit(later + Duration::from_millis(999)));
        // Repainting the same controls does not restart the interval.
        let narrow = fit(&mut b, 480, 420).unwrap();
        publish(&proof, &narrow, tag, 800);
        let p = b.shelf.backups.as_mut().unwrap();
        p.note_progress(&narrow, &proof, later + Duration::from_millis(900));
        assert!(p.can_submit(later + Duration::from_secs(1)));
        assert!(fit(&mut b, 300, 160).is_none());
        let p = b.shelf.backups.as_mut().unwrap();
        assert!(!p.can_submit(later + Duration::from_secs(8)));
        let mut hidden = scene(&b);
        let j = hidden.cells.iter().position(|c| c.text == "Cancel").unwrap();
        hidden.cells[j].rect.x = hidden.geometry.client().w;
        publish(&proof, &hidden, tag, 1000);
        let p = b.shelf.backups.as_mut().unwrap();
        p.note_progress(&hidden, &proof, later);
        assert!(!p.can_submit(later + Duration::from_secs(9)));
        publish(&proof, &narrow, tag, 1200);
        p.note_progress(&narrow, &proof, later);
        assert!(!p.can_submit(later + Duration::from_millis(999)));
        assert!(p.can_submit(later + Duration::from_secs(1)));
        // A replaced guard at identical geometry also needs a fresh interval.
        publish(&proof, &hidden, tag, 1400);
        publish(&proof, &narrow, tag, 1500);
        assert_eq!(command(&proof, &narrow, 1700), Some(i));
        p.note_progress(&narrow, &proof, later + Duration::from_secs(2));
        assert!(!p.can_submit(later + Duration::from_millis(2999)));
        assert!(p.can_submit(later + Duration::from_secs(3)));
    }
}

#[test]
fn later_pages_keep_normal_pacing_but_a_hidden_heading_or_button_cannot_authorize_one() {
    let mut b = browser();
    let p = b.shelf.backups.as_mut().unwrap();
    p.owner = b.scope;
    p.total = 3;
    p.done = 1;
    p.pause();
    let proof = PanelPaint::default();
    let tag = PaintTag { generation: 1, raster: 1 };
    let s = scene(&b);
    publish(&proof, &s, tag, 100);
    let p = b.shelf.backups.as_mut().unwrap();
    p.note_progress(&s, &proof, Instant::now() - Duration::from_secs(2));
    p.sent = true;
    b.finish_backup(&ok(), false);
    let s = scene(&b);
    publish(&proof, &s, PaintTag { generation: 2, raster: 2 }, 2100);
    let p = b.shelf.backups.as_mut().unwrap();
    let reply = p.wait.unwrap();
    p.note_progress(&s, &proof, reply);
    assert!(!p.can_submit(reply + Duration::from_millis(149)));
    assert!(p.can_submit(reply + Duration::from_millis(150)));
    for what in ["strip", "heading", "disabled", "covered"] {
        let mut bad = scene(&b);
        let i = bad.cells.iter().position(|c| c.text == "Cancel").unwrap();
        let j = bad.cells.iter().position(|c| c.nav == Some(Nav::Shelf(Tile::Progress))).unwrap();
        match what {
            "strip" => {
                bad.cells[j].rect.w = 0;
                bad.cells[i].rect.w = -16;
            }
            "heading" => bad.cells[j].rect.x = bad.geometry.client().w,
            "disabled" => bad.cells[i].action = None,
            _ => bad.cells[i].rect.x = 0, // A hit on the canvas is not a control.
        }
        publish(&proof, &bad, tag, 2200);
        let p = b.shelf.backups.as_mut().unwrap();
        p.note_progress(&bad, &proof, reply);
        assert!(!p.can_submit(reply + Duration::from_secs(5)), "{what}");
    }
}

fn restore_root(s: Scope, sent: bool) -> Browser {
    let mut b = Browser::default();
    b.scope = Some(LibraryScope { opening: s.session, activation: s.activation,
        page: Some(s.page.try_into().unwrap()) });
    let mut p = Panel::default();
    p.owner = b.scope;
    p.total = 2;
    p.sent = sent;
    b.shelf.backups = Some(p);
    b
}

#[test]
fn paused_restore_esc_uses_the_same_browser_and_spends_only_one_proof() {
    for case in ["ok", "sent", "revision", "failed"] {
        let scope = DesktopPort::scope(&crate::pump_tests::Fake::default()).unwrap();
        let mut b = restore_root(scope, case == "failed");
        let id = b.shelf.backups.as_ref().unwrap().revision.0;
        if case == "failed" {
            b.action_pending = true;
            let cancel = Act::Backup(Command::Cancel(id));
            assert!(b.cancel_backup(&cancel));
            b.route(cancel, false, None);
            assert!(b.shelf.backups.as_ref().unwrap().cancel_after_page);
        }
        let mut life = crate::pump_tests::closing_loss();
        assert_eq!(life.scope(), Some(scope));
        if case == "failed" {
            b.action_pending = false;
            b.finish_backup(&LibraryResult::Action(Err(LibraryError::Copy("No space."))), true);
            assert!(b.dismissal() == Some(Act::Backup(Command::Back)));
        } else {
            b.paper_open = true;
            assert!(b.dismissal() == Some(Act::ClosePaper));
        }
        let mut proof = crate::demo_lifecycle::LossTitle::default();
        crate::pump_tests::publish_closing(&life, &mut proof, 50);
        let loss = life.loss_id().unwrap();
        assert!(b.loss_route(&mut life).is_none());
        life.pump_before(Default::default());
        let mut terminal = false;
        assert!(b.route_escape(&mut life, &mut terminal));
        assert!(!terminal && !b.paper_open);
        proof.invalidate();
        life.pump_after(Default::default());
        assert_eq!(life.loss_id(), Some(loss));
        assert_eq!(life.close(), Close::ConfirmCancellation);
        assert_eq!(proof, Default::default());
        if case == "failed" {
            assert!(b.shelf.backups.is_none());
            assert_eq!(b.loss_route(&mut life), Some(LossRoute::Direct));
            crate::pump_tests::confirmed_loss_escape_in(&mut life, &mut b, &mut proof);
            assert!(life.shown().is_none());
            continue;
        }
        assert_eq!(b.loss_route(&mut life), Some(LossRoute::Paused(id)));
        b.action_pending = true;
        assert!(b.loss_route(&mut life).is_none());
        b.action_pending = false;
        if case == "ok" {
            crate::pump_tests::confirmed_loss_escape_in(&mut life, &mut b, &mut proof);
            let p = b.shelf.backups.as_ref().unwrap();
            assert_eq!(p.dismiss(), Command::Cancel(id));
            assert!(p.rearm && p.progress_shown.is_none() && !p.sent);
            assert!(!b.advance_backup(&mut life, None, Instant::now()));
        } else {
            crate::pump_tests::publish_closing(&life, &mut proof, 100);
            let captured = b.loss_route(&mut life);
            assert_eq!(captured, Some(LossRoute::Paused(id)));
            let key = life.loss_key_before(proof, 101, 102, false, true, false).unwrap();
            life.pump_before(Default::default());
            assert!(!b.route_escape(&mut life, &mut terminal) && terminal);
            let p = b.shelf.backups.as_mut().unwrap();
            if case == "sent" { p.sent = true; } else { p.revision = Revision::default(); }
            life.during_dispatch(false, false);
            let blocked = !b.prepare_loss_key(&mut life, captured);
            assert!(blocked);
            assert!(!life.finish_loss_key(&mut proof, key, 103, true, blocked));
            life.pump_after(Default::default());
            assert_eq!(life.loss_id(), Some(loss));
            assert_eq!(life.close(), Close::ConfirmCancellation);
        }
        let p = b.shelf.backups.as_ref().unwrap();
        assert_eq!(p.owner, b.scope);
        assert_eq!(p.revision.0 == id, case != "revision");
        assert_eq!(p.sent, case == "sent");
        assert!(!p.cancel_after_page && p.done == 0);
        assert!(life.shown().is_none());
        assert_eq!(proof, Default::default());
    }
}

#[test]
fn painted_ok_rearms_only_the_same_paused_restore() {
    for mode in ["ok", "sent", "changed"] {
        let mut life = crate::pump_tests::closing_loss();
        let tag = PaintTag { generation: life.desired().unwrap(), raster: 3 };
        life.show(tag.generation);
        let mut b = restore_root(life.scope().unwrap(), false);
        let g = Geometry::new(Metrics::new(96), 640, 400).unwrap();
        let mut scene = b.scene(g, Default::default(), Some(&PenPalette::default()), Default::default(),
            life.eraser, life.lasso, None, 1, None);
        b.bind_loss(&mut scene, &life);
        let pp = PanelPaint::default();
        publish(&pp, &scene, tag, 100);
        let raw = b.control_hit(&scene, 0, tag).unwrap();
        let hit = pp.published_ok(&scene, raw, 300, 305).unwrap();
        life.begin_dispatch(false, false);
        life.stage_touch_control(hit);
        let proved = life.finish_control(Some(tag)).unwrap();
        let p = b.shelf.backups.as_mut().unwrap();
        if mode == "sent" { p.sent = true; }
        if mode == "changed" { p.revision = Revision::default(); }
        let probe = crate::demo_lifecycle::PaintProbe { front: Some(tag), ..Default::default() };
        assert_eq!(b.finish_ok(&mut life, &scene, &pp, probe, proved, 301, 305), mode == "ok");
        life.end_dispatch(false, false);
        assert_eq!(life.close(), if mode == "ok" { Close::Clean } else { Close::ConfirmCancellation });
        let p = b.shelf.backups.as_ref().unwrap();
        assert_eq!(p.rearm, mode == "ok");
        assert!(p.progress_shown.is_none() && !p.cancel_after_page && p.done == 0);
        assert_eq!(p.owner, b.scope);
        assert_eq!(p.sent, mode == "sent");
    }
}
