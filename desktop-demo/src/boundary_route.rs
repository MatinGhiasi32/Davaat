// Model the revised shell's two distinct callback channels through the same shared policies.
// This models control flow, not actual delivery by user32 or real pointer messages.
#[derive(Clone, Copy)]
struct SentBoundary { id: u32, kind: SentPenKind, same_window: bool }
fn routed_probe(
    t: &mut Trace, envelope: PenMessage, outcome: PenRead, exact_window: bool,
    initial: &[SentBoundary], decode: &[SentBoundary], late: &[SentBoundary],
) -> ReceiptAction {
    let mut candidate = PenDownVeto::for_retrieval(envelope, exact_window);
    let mut collect = |published, sent: &[SentBoundary]| {
        let mut normal_loss = false;
        for s in sent {
            normal_loss |= pen_callback_loss(published, s.id);
            candidate.observe(s.same_window, s.kind, s.id);
        }
        normal_loss
    };
    let (_, probe) = probe(t, 81);
    let before_loss = collect(t.life.callback_pen_id(), initial);
    t.life.pump_before(Before { lost: before_loss, ..Before::default() });
    t.life.presentation_before(probe);
    if exact_window {
        let decode_loss = collect(t.life.callback_pen_id(), decode);
        t.life.during_dispatch(false, decode_loss);
        t.life.pen_retrieved_candidate(envelope, outcome, std::mem::take(&mut candidate));
    }
    let late_loss = late.iter().any(|s| pen_callback_loss(t.life.callback_pen_id(), s.id));
    t.life.during_dispatch(false, late_loss);
    let action = t.life.presentation_after(probe);
    t.life.pump_after(After::default());
    action
}
