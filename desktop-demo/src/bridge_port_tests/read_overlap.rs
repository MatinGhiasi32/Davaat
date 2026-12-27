//! Keep the owner list reply unpolled through pen Down and Up. A scene
//! helper that drains missing rows before it returns cannot cover this race.
use super::*;
use crate::demo_lifecycle::control_list::{ControlList, ListReply};
use crate::demo_ui::{Geometry, Metrics};
use nightink::library::{LibraryAction, LibraryError, LibraryQuery};

fn rows() -> LibraryQuery {
    LibraryQuery::Children { parent: None, offset: 0, limit: 5 }
}

#[test]
fn compact_resize_can_present_a_ready_frame_during_the_first_list_read() {
    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let tag = frame_for(&mut life, 1200, 772).0;
    paint(&mut life, tag, false);
    let m = Metrics::new(96);
    assert!(!Geometry::fits_lists(m, 420, 500));
    let g = Geometry::layout(m, 420, 500, m.strip_for(420, false)).unwrap();
    let mut list = ControlList::default();
    life.resize_or_presentation_lost();
    list.retire();
    let (w, h) = (g.canvas.w as u32, g.canvas.h as u32);
    // The resized frame was requested by refresh, and is now ready. In the
    // next turn finish_wheel_and_list runs before its paint is acknowledged.
    let tag = frame_for(&mut life, w, h).0;
    let rev = life.transport().library_version().unwrap().revision;
    assert!(!list.finish_dispatch(&mut life, &mut 0., rows(), rev, false, false));
    assert!(list.awaiting_reply());
    let wanted = Visible { width: w, height: h, ..query(&life) };
    assert!(matches!(life.transport().try_snapshot(wanted, |_, _| ()), Snapshot::Ready(())));
    life.begin_dispatch(false, false);
    life.presentation_before(probe(tag, false));
    life.presentation_after(probe(tag, false));
    life.pump_after(After::default());
    assert!(life.is_current() && life.transport().owner_needs_settlement());
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Down, 10, 15.);
    let preview = life.preview().is_some();
    let missed = life.missed();
    life.pump_after(After::default());
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Up, 11, 15.);
    life.pump_after(After::default());
    assert!(life.transport().take_library_reply().is_none());
    settle(&mut life);
    assert!(matches!(list.receive(rows(), rev, life.transport().take_library_reply().unwrap()), ListReply::Refreshed));
    quit(life, owner);
    let (mut life, owner, again) = open(&t.path());
    let ink = frame(&mut life).1;
    quit(life, owner);
    assert_eq!(opened.scope.page, again.scope.page);
    assert!(preview, "compact resize: {missed:?}, saved={}", ink.len());
    assert_eq!(ink.len(), 1);
    assert_eq!(ink[0].samples[0].x, 15.);
}

fn read_then_close(query: LibraryQuery, retired: bool) {
    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    let mut list = ControlList::default();
    let rev = life.transport().library_version().unwrap().revision;
    ask_list(&mut life, &mut list, query);
    if retired {
        list.retire();
    }
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Down, 1, 16.);
    let missed = life.missed();
    let live = life.preview().is_some();
    life.transport().revoke_presentation(); // the local overlay isn't a receipt
    life.pump_after(After::default());
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Move, 2, 24.);
    life.pump_after(After::default());
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Up, 3, 24.);
    life.pump_after(After::default());
    assert!(life.transport().take_library_reply().is_none());
    life.begin_dispatch(true, false);
    life.pump_after(After::default());
    assert_eq!(life.close(), Close::RetainingEdits);
    settle(&mut life);
    let reply = life.transport().take_library_reply().unwrap();
    match list.receive(query, rev, reply) {
        ListReply::Failed(LibraryError::Budget) => assert!(!retired),
        ListReply::Retired => assert!(retired),
        _ => panic!("expected a retired or failed read"),
    }
    assert!(list.snapshot().is_none() && !life.transport().failed());
    assert_eq!(life.close(), Close::Clean);
    quit(life, owner);
    let (mut life, owner, again) = open(&t.path());
    let ink = frame(&mut life).1;
    quit(life, owner);
    assert_eq!(again.scope.page, opened.scope.page);
    assert!(live, "read: {missed:?}, saved={}", ink.len());
    assert_eq!(ink.len(), 1);
    assert_eq!(ink[0].samples.iter().map(|s| s.x).collect::<Vec<_>>(), [16., 24.]);
}
#[test]
fn retired_read_keeps_finished_lift_on_close() {
    read_then_close(rows(), true);
}
#[test]
fn failed_read_keeps_finished_lift_on_close() {
    read_then_close(LibraryQuery::Trash { offset: 0, limit: 0 }, false);
}

#[test]
fn a_mutation_never_uses_the_read_exception() {
    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    let rev = life.transport().library_version().unwrap().revision;
    life.transport().try_library_action(rev, tag.generation, LibraryAction::NewPage).unwrap();
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Down, 1, 10.);
    assert!(life.preview().is_none() && life.bound().is_none());
    life.pump_after(After::default());
    let reply = owner_list_reply(&mut life);
    assert!(
        matches!(reply.result, bridge::LibraryResult::Action(Ok(receipt)) if receipt.page!=Some(opened.scope.page))
    );
    let next = life.transport().scope().unwrap();
    assert!(life.change_scope(next, life.viewport()));
    assert!(frame(&mut life).1.is_empty());
    quit(life, owner);
}

#[test]
fn cancelled_occurrence_returns_the_live_read_and_never_reserves_its_tail() {
    use crate::demo_lifecycle::Token;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    let mut list = ControlList::default();
    ask_list(&mut life, &mut list, rows());
    let token = Token { scope: life.scope().unwrap(), serial: 900 };
    assert!(!life.transport().try_begin_contact(token, tag.generation + 1));
    let wrong = Token { scope: crate::demo_lifecycle::Scope { page: token.scope.page + 1, ..token.scope }, ..token };
    assert!(!life.transport().try_begin_contact(wrong, tag.generation));
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Down, 1, 16.);
    assert!(life.preview().is_some());
    life.pump_after(After { lost: true, ..After::default() });
    assert!(life.bound().is_none() && life.preview().is_none() && life.loss_needs_ack());
    life.acknowledge_cancel();
    assert!(life.transport().owner_needs_settlement());
    let rev = life.transport().library_version().unwrap().revision;
    let reply = owner_list_reply(&mut life);
    assert!(matches!(list.receive(rows(), rev, reply), ListReply::Refreshed));
    assert!(!life.transport().failed());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    quick_lift(&mut life, 4, 36., true);
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    let ink = frame(&mut life).1;
    assert_eq!(ink.len(), 1);
    assert_eq!(ink[0].samples[0].x, 36.);
    quit(life, owner);
}

#[test]
fn the_read_wait_keeps_two_more_lifts_in_order_and_a_page_switch_separate() {
    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    let rev = life.transport().library_version().unwrap().revision;
    let mut list = ControlList::default();
    ask_list(&mut life, &mut list, rows());
    for (tick, x) in [(1, 10.), (4, 20.), (7, 30.)] {
        quick_lift(&mut life, tick, x, true);
    }
    life.snapshot(|_, first, rest| assert!(first.is_some() && rest.len() == 2));
    assert!(life.transport().try_library_action(rev, tag.generation, LibraryAction::NewPage).is_err());
    let current = life.scope().unwrap();
    assert!(!life.change_scope(
        crate::demo_lifecycle::Scope { activation: current.activation + 1, page: current.page + 1, ..current },
        life.viewport()
    ));
    let mut drawn = tag;
    for n in 1..=3 {
        quick_durable(&mut life);
        let (tag, ink, _) = frame(&mut life);
        assert_eq!(ink.len(), n);
        paint(&mut life, tag, false);
        drawn = tag;
    }
    let reply = life.transport().take_library_reply().unwrap();
    assert!(matches!(list.receive(rows(), rev, reply), ListReply::Refreshed));
    assert_eq!(life.lost_strokes(), 0);
    life.transport().try_library_action(rev, drawn.generation, LibraryAction::NewPage).unwrap();
    let reply = owner_list_reply(&mut life);
    assert!(matches!(reply.result, bridge::LibraryResult::Action(Ok(_))));
    let next = life.transport().scope().unwrap();
    assert_ne!(next.page, current.page);
    assert!(life.change_scope(next, life.viewport()));
    assert!(frame(&mut life).1.is_empty());
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    let (tag, ink, _) = frame(&mut life);
    assert!(ink.is_empty());
    paint(&mut life, tag, false);
    let rev = life.transport().library_version().unwrap().revision;
    life.transport()
        .try_library_action(rev, tag.generation, LibraryAction::SelectPage { id: opened.scope.page })
        .unwrap();
    let _ = owner_list_reply(&mut life);
    let back = life.transport().scope().unwrap();
    assert!(life.change_scope(back, life.viewport()));
    assert_eq!(back.page, current.page);
    assert_eq!(frame(&mut life).1.iter().map(|s| s.samples[0].x).collect::<Vec<_>>(), [10., 20., 30.]);
    quit(life, owner);
}

// Like the Children traces above, keep the production owner reply unpolled
// until the entire occurrence has been disposed of. Use the actual search key.
fn pending_names(life: &mut Life<BridgePort>) -> crate::demo_ui::browser::Browser {
    let mut b = crate::demo_ui::browser::Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    b.open_find();
    for unit in "Untitled".encode_utf16() {
        b.shelf.search.as_mut().unwrap().edit(unit);
    }
    assert!(b.send_find(|revision, text, window| life.transport().try_find_names(revision, text, window)));
    assert!(life.transport().owner_needs_settlement());
    assert!(life.transport().ink_basis().is_none()); // still Work::Library
    b
}

fn lift_behind_names(life: &mut Life<BridgePort>) -> Vec<u8> {
    quick_lift(life, 1, 16., false);
    assert!(life.transport().take_library_reply().is_none());
    // The read hasn't drained, so the accepted contact can only be InkWaiting.
    assert!(life.transport().ink_basis().is_some());
    assert!(!life.transport().has_unverified_ink());
    let pending = life.pending().unwrap();
    assert_eq!(pending.hold, Hold::Retryable);
    let Edit::Ink(stroke) = &pending.edit else { panic!("expected a whole lift") };
    assert_eq!(stroke.samples.len(), 2);
    nightink::model::encode_ink(stroke)
}

fn ink_bytes(path: &Path) -> Vec<(i64, Vec<u8>)> {
    let db = Db::open_existing(path).unwrap();
    let mut q = db.prepare("SELECT page,data FROM item WHERE kind=1 ORDER BY id").unwrap();
    let mut rows = Vec::new();
    while q.next().unwrap() {
        rows.push((q.int(0), q.blob(1).to_vec()));
    }
    rows
}

#[test]
fn retired_names_read_keeps_the_whole_lift_through_close_and_reopen() {
    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    let mut b = pending_names(&mut life);
    b.shelf.search.as_mut().unwrap().edit(b'x' as u16); // retire the issued key
    let expected = [(opened.scope.page, lift_behind_names(&mut life))];
    life.begin_dispatch(true, false);
    life.pump_after(After::default());
    assert_eq!(life.close(), Close::RetainingEdits);
    settle(&mut life);
    let late = life.transport().take_library_reply().unwrap();
    assert!(matches!(&late.result, bridge::LibraryResult::Names(Ok(r)) if r.hits.len() == 1));
    b.receive_find(late);
    assert!(!b.querying_search && b.shelf.search.as_ref().unwrap().current().is_none());
    assert_eq!(life.close(), Close::Clean);
    quit(life, owner);
    assert_eq!(ink_bytes(&t.path()), expected);
    let (mut life, owner, again) = open(&t.path());
    assert_eq!(again.scope.page, opened.scope.page);
    let ink = frame(&mut life).1;
    assert_eq!(ink.len(), 1);
    assert_eq!(nightink::model::encode_ink(&ink[0]), expected[0].1);
    quit(life, owner);
}

#[test]
fn cancelled_contact_returns_the_pending_names_read_without_ink() {
    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    let mut b = pending_names(&mut life);
    life.begin_dispatch(false, false);
    quick_packet(&mut life, Kind::Down, 1, 16.);
    assert!(life.preview().is_some() && life.transport().ink_basis().is_some());
    life.pump_after(After { lost: true, ..After::default() });
    assert!(life.loss_needs_ack() && life.pending().is_none() && life.preview().is_none());
    life.acknowledge_cancel();
    assert!(life.transport().owner_needs_settlement() && life.transport().ink_basis().is_none());
    b.receive_find(owner_list_reply(&mut life));
    assert_eq!(b.shelf.search.as_ref().unwrap().current(), Some(opened.scope.page));
    assert!(!life.transport().failed());
    quit(life, owner);
    assert!(ink_bytes(&t.path()).is_empty());
}

#[test]
fn late_names_reply_cannot_transfer_ink_or_undo_to_a_subpage() {
    fn switch(life: &mut Life<BridgePort>, action: LibraryAction) {
        let tag = frame(life).0;
        paint(life, tag, false);
        let revision = life.transport().library_version().unwrap().revision;
        life.transport().try_library_action(revision, tag.generation, action).unwrap();
        assert!(matches!(owner_list_reply(life).result, bridge::LibraryResult::Action(Ok(_))));
        let next = life.transport().scope().unwrap();
        assert!(life.change_scope(next, life.viewport()));
    }
    fn history(life: &mut Life<BridgePort>, action: History) {
        let tag = frame(life).0;
        paint(life, tag, false);
        life.begin_dispatch(false, false);
        assert!(life.history(action));
        life.pump_after(After::default());
        settle(life);
    }

    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let parent = opened.scope.page;
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    let mut b = pending_names(&mut life);
    let expected = [(parent, lift_behind_names(&mut life))];
    let child = LibraryAction::NewSubpage { parent };
    assert!(life.transport().try_library_action(b.revision, tag.generation, child.clone()).is_err());
    assert!(!life.history(History::Undo));
    settle(&mut life);
    b.receive_find(life.transport().take_library_reply().unwrap());
    assert_eq!(b.shelf.search.as_ref().unwrap().current(), Some(parent));
    assert_eq!(ink_bytes(&t.path()), expected);
    switch(&mut life, child);
    assert_ne!(life.scope().unwrap().page, parent as u64);
    history(&mut life, History::Undo);
    assert_eq!(life.transport().save_warning(), Some("Nothing to undo on this page"));
    assert_eq!(ink_bytes(&t.path()), expected);
    switch(&mut life, LibraryAction::SelectPage { id: parent });
    history(&mut life, History::Undo);
    assert!(ink_bytes(&t.path()).is_empty());
    history(&mut life, History::Redo);
    quit(life, owner);
    assert_eq!(ink_bytes(&t.path()), expected);
}
