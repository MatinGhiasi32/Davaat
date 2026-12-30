use super::*;
use crate::demo_adapter::Visible;
use crate::demo_lifecycle::{Scope, Token};

fn page(width: u32, height: u32, viewport: Viewport) -> Visible {
    Visible { width, height, viewport, generation: 1,
        scope: Scope { session: 1, library: 2, page: 3, activation: 4 } }
}

fn key(page: Visible) -> Option<(Token, u64)> {
    Some((Token { scope: page.scope, serial: 1 }, 0))
}

fn path(count: usize, speed: f32) -> Stroke {
    let samples = (0..count).map(|i| {
        let t = i as f32 * speed;
        Sample { x: 25. + (t % 2000. - 1000.).abs(), y: 310. + (t * 0.013).sin() * 170.,
            p: 0.5 + (i as f32 * 0.29).cos() * 0.4 }
    }).collect();
    Stroke { samples, width_pt: 1.3, color: [238, 116, 55], highlighter: false }
}

#[test]
fn newest_point_is_in_the_next_paint_at_constant_segment_cost() {
    let page = page(320, 80, Viewport::new(1., 0.).unwrap());
    let rows = GuideRows::default();
    let mut r = Renderer::default();
    r.render_pen(page, None, false, &[], None, &[], &rows).unwrap();
    let mut pen = path(0, 0.);
    let mut cost = None;
    for i in 0..MAX_DRAFT_SAMPLES {
        let x = if i % 2 == 0 { 103 } else { 107 };
        let p = Sample { x: x as f32 + 0.5, y: 33.5, p: 0.75 };
        pen.samples.push(p);
        let left = r.native_left.unwrap();
        let d = r.render_pen(page, key(page), false, &[], Some(&pen), &[], &rows).unwrap().unwrap();
        assert!(d.x <= x && x < d.x + d.w && d.y <= 33 && 33 < d.y + d.h && d.w <= 8);
        let f = r.front().unwrap();
        let offset = f.stride() * 33 + 4 * x as usize;
        assert_eq!(f.bytes()[offset..offset + 4], bgrx(pen.color));
        if i > 0 {
            let used = left - r.native_left.unwrap();
            assert!(used > 0);
            assert_eq!(*cost.get_or_insert(used), used);
        }
    }
}

#[test]
fn live_ink_across_a_visible_ruler_matches_full_redraw() {
    let view = Viewport::new(1., 0.).unwrap();
    let page = page(320, 180, view);
    let rows = GuideRows::default();
    let (mut live, mut full) = (Renderer::default(), Renderer::default());
    live.ruler = Some(Ruler::new(320., 180., 1.));
    full.ruler = live.ruler;
    live.render_pen(page, None, false, &[], None, &[], &rows).unwrap();
    let mut pen = path(0, 0.);
    for (x, y) in [(12., 36.), (80., 88.), (240., 92.), (300., 150.)] {
        pen.samples.push(Sample { x, y, p: 0.8 });
        let damage = live.render_pen(page, key(page), false, &[], Some(&pen), &[], &rows).unwrap();
        assert!(damage.is_some());
        full.render_with_preview(page.width, page.height, view, &[], Some(&pen), &[], &rows).unwrap();
        assert!(live.front().unwrap().bytes() == full.front().unwrap().bytes());
    }
    // A changed pose invalidates the incremental base even for the same draft.
    live.ruler.as_mut().unwrap().center.1 += 20.;
    full.ruler = live.ruler;
    assert!(live.render_pen(page, key(page), false, &[], Some(&pen), &[], &rows).unwrap().is_none());
    full.render_with_preview(page.width, page.height, view, &[], Some(&pen), &[], &rows).unwrap();
    assert!(live.front().unwrap().bytes() == full.front().unwrap().bytes());
}

#[test]
fn incremental_pressure_and_markers_match_full_replay_and_cover_all_damage() {
    let view = Viewport::with_offset(1.25, -5., 3.125).unwrap();
    let page = page(257, 119, view);
    let mut rows = GuideRows::default();
    rows.insert(51);
    let p = |x, y, p| Sample { x, y, p };
    let mut ink = path(0, 0.);
    ink.samples = vec![p(60., 0., 0.75), p(60., 100., 1.)];
    ink.width_pt = 7.;
    let mut old_marker = ink.clone();
    old_marker.highlighter = true;
    old_marker.width_pt = 28.;
    old_marker.color = [135, 80, 95];
    let base = [&ink, &old_marker];
    for marker in [false, true] {
        let mut r = Renderer::default();
        let mut reference = Renderer::default();
        r.render_pen(page, None, false, &base, None, &[], &rows).unwrap();
        let mut pen = Stroke { color: [3, 92, 161], width_pt: 13., samples: Vec::new(), highlighter: marker };
        for batch in [vec![p(3., 37., 0.01)], vec![p(169., 38., 1.), p(7., 39., 0.2)],
            vec![p(7., 39., 0.2), p(60., 53., 1.), p(212., 88., 0.7)], vec![p(-9., -2., 0.)]] {
            pen.samples.extend(batch);
            let before = r.front().unwrap().bytes().to_vec();
            let damage = r.render_pen(page, key(page), false, &base, Some(&pen), &[], &rows).unwrap();
            let f = r.front().unwrap();
            reference.render_with_preview(page.width, page.height, view, &base, Some(&pen), &[], &rows).unwrap();
            assert!(f.bytes() == reference.front().unwrap().bytes(), "marker={marker} n={}", pen.samples.len());
            if marker && pen.samples.len() == 1 { continue; }
            let d = damage.unwrap();
            for (i, (a, b)) in before.iter().zip(f.bytes()).enumerate() {
                if a != b {
                    let (x, y) = ((i % f.stride() / 4) as i32, (i / f.stride()) as i32);
                    assert!(d.x <= x && x < d.x + d.w && d.y <= y && y < d.y + d.h);
                }
            }
        }
    }
}

#[test]
fn changing_the_queue_page_or_prefix_requires_a_complete_rebase() {
    let mut page = page(320, 80, Viewport::new(1., 0.).unwrap());
    let mut r = Renderer::default();
    let rows = GuideRows::default();
    let mut pen = path(0, 0.);
    let mut draw = |page, reset, n, held| {
        pen.samples.push(Sample { x: 10. * n as f32, y: 25., p: 0.5 });
        let mut prior = pen.clone();
        prior.samples.truncate(1);
        let token = Some((key(page).unwrap().0, reset));
        if held {
            r.render_pen(page, token, true, &[], Some(&prior), &[&pen], &rows).unwrap()
        } else {
            r.render_pen(page, token, false, &[], Some(&pen), &[], &rows).unwrap()
        }
    };
    assert!(draw(page, 0, 1, true).is_none());
    assert!(draw(page, 0, 2, true).is_some());
    assert!(draw(page, 0, 3, false).is_none());
    assert!(draw(page, 0, 4, false).is_some());
    assert!(draw(page, 1, 5, false).is_none());
    page.generation += 1;
    assert!(draw(page, 1, 6, false).is_none());
}

#[test]
fn a_late_guide_stays_visible_and_a_rejected_tail_publishes_no_partial_ink() {
    let page = page(120, 80, Viewport::new(1., 0.).unwrap());
    let mut r = Renderer::default();
    let mut rows = GuideRows::default();
    r.render_pen(page, None, false, &[], None, &[], &rows).unwrap();
    rows.insert(18);
    r.commit_late_guides(&rows);
    let background = r.front().unwrap().bytes().to_vec();
    let mut draft = path(0, 0.);
    draft.samples.push(Sample { x: 16., y: 25., p: 0.6 });
    assert!(r.render_pen(page, key(page), false, &[], Some(&draft), &[], &rows).unwrap().is_some());
    let start = 18 * r.front().unwrap().stride();
    assert_eq!(&r.front().unwrap().bytes()[start..start+480], &background[start..start+480]);
    let mut bad = draft.clone();
    bad.samples.extend([Sample { x: 70., y: 35., p: 0.5 }, Sample { x: 95., y: 55., p: 1.01 }]);
    assert!(r.render_pen(page, key(page), false, &[], Some(&bad), &[], &rows).unwrap().is_none());
    assert!(r.front().unwrap().bytes() == background);
}
