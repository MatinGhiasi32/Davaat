#[test]
fn loss_after_up_within_retrieved_dispatch_never_offers_that_lift() {
    let mut life = ready();
    let a = accept_a(&mut life);
    route(&mut life, packet(Kind::Down, 10));
    life.begin_dispatch(false, false);
    life.packet(packet(Kind::Up, 11));
    life.drive(); // the retrieved event is not disposed; no new offer can escape.
    assert_eq!(life.transport().out.len(), 1);
    life.during_dispatch(false, true);
    life.end_dispatch(true, false); // close may arrive after loss within the same dispatch.
    assert_eq!(life.close(), Close::ConfirmCancellation);
    assert!(life.pending().is_none());
    assert_eq!(life.accepted().collect::<Vec<_>>(), [a]);
    life.acknowledge_cancel();
    assert_eq!(life.close(), Close::RetainingEdits);
}

#[test]
fn ordered_drain_failure_cannot_retire_an_accepted_edit() {
    let mut life = ready();
    let a = accept_a(&mut life);
    life.begin_dispatch(true, false);
    life.end_dispatch(false, false);
    life.transport().drain_ack = Some(Ack::DrainFailed(a));
    life.drive();
    assert!(life.save_failed());
    assert_eq!(life.close(), Close::RetainingEdits);
    let stale = Ticket { attempt: a.attempt + 1, ..a };
    life.transport().ack(Ack::Durable(stale));
    life.drive();
    assert_eq!(life.accepted().collect::<Vec<_>>(), [a]);
    life.transport().ack(Ack::Durable(a));
    life.drive();
    assert_eq!(life.close(), Close::Clean);
    assert!(!life.save_failed());
}

#[test]
fn late_tool_conversion_and_bad_sample_never_offer_a_prefix() {
    let mut life = ready();
    route(&mut life, packet(Kind::Down, 10));
    route(&mut life, Packet { buttons: PenButtons { barrel: true, eraser: false }, ..packet(Kind::Move, 11) });
    route(&mut life, packet(Kind::Move, 12));
    route(&mut life, packet(Kind::Up, 13));
    assert!(life.preview().is_none() && life.pending().is_none());
    route(&mut life, packet(Kind::Down, 14));
    route(&mut life, Packet { point: Some(ViewSample { x: 8.0, y: 7.0, pressure: f32::NAN }), ..packet(Kind::Move, 15) });
    route(&mut life, packet(Kind::Up, 16));
    life.drive();
    assert!(life.pending().is_none() && life.transport().out.is_empty());
}

#[test]
fn stale_snapshot_cannot_even_invoke_renderer_for_a_new_mapping() {
    use crate::demo_adapter::Visible;
    let wanted = Visible { scope: SCOPE, generation: 9, viewport: Viewport::new(1.0, 100.0).unwrap(), width: 20, height: 30 };
    for wrong in [Visible { generation: 8, ..wanted }, Visible { width: 21, ..wanted },
        Visible { scope: Scope { page: 5, ..SCOPE }, ..wanted },
        Visible { viewport: Viewport::new(1.0, 50.0).unwrap(), ..wanted }]
    {
        assert_eq!(wanted.exact(wrong, &[], |_| panic!("stale snapshot reached renderer")), None::<usize>);
    }
    assert_eq!(wanted.exact(wanted, &[], |strokes| strokes.len()), Some(0));
}
