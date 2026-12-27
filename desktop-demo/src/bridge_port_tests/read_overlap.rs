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
