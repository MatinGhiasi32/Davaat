use crate::demo_view::{DemoView, Lift, ViewSample, Viewport, MAX_DRAFT_SAMPLES};
use crate::ink::{erase_part, lasso_selects, Sample, Stroke};
use crate::model::{quantize, Pen, PenKind};
use crate::tool::PenButtons;

const TIP: PenButtons = PenButtons { barrel: false, eraser: false };
const SIDE: PenButtons = PenButtons { barrel: true, eraser: false };
const BACK: PenButtons = PenButtons { barrel: false, eraser: true };

fn at(x: f64, y: f64) -> ViewSample {
    ViewSample { x, y, pressure: 0.5 }
}

fn path(scale: f64, points: &[(f64, f64)]) -> DemoView {
    let mut view = DemoView::new(Viewport::new(scale, 0.).unwrap());
    let sample = |(x, y)| at(x * scale, y * scale);
    view.begin(sample(points[0]), TIP, 0.).unwrap();
    for (i, &p) in points.iter().enumerate().skip(1) {
        view.update(sample(p), TIP, 10. * i as f64).unwrap();
    }
    view
}

fn lift(view: &mut DemoView, ms: f64) -> Stroke {
    let Lift::Finished(ink) = view.finish(TIP, ms).unwrap() else { panic!("expected ink") };
    ink
}

fn check(mut view: DemoView, ms: f64, straighten: bool) -> Stroke {
    let original = view.draft().unwrap().stroke.clone();
    let ink = lift(&mut view, ms);
    if !straighten {
        assert_eq!(ink, original);
        return ink;
    }
    assert_ne!(ink, original);
    assert_eq!((ink.color, ink.highlighter, ink.width_pt), (original.color, original.highlighter, original.width_pt));
    let a = original.samples[0];
    let b = *original.samples.last().unwrap();
    for (i, &s) in ink.samples.iter().enumerate() {
        let t = i as f64 / (ink.samples.len() - 1) as f64;
        let mut expected = Sample {
            x: ((1. - t) * f64::from(a.x) + t * f64::from(b.x)) as f32,
            y: ((1. - t) * f64::from(a.y) + t * f64::from(b.y)) as f32,
            p: ink.samples[0].p,
        };
        quantize(&mut expected);
        assert_eq!(s, expected);
    }
    ink
}

#[test]
fn several_angles_zooms_and_pens_keep_endpoints_and_the_measured_width() {
    for scale in [0.5, 1., 8. / 3., 6.] {
        for (dx, dy) in [(96., 0.), (0., -96.), (-92., 1.), (96., 64.), (-80., -106.)] {
            for (kind, width_mm) in [(PenKind::Pen, 0.35), (PenKind::Pen, 1.5), (PenKind::Highlighter, 5.)] {
                let mut view = DemoView::new(Viewport::with_offset(scale, 22.123, 1234.567).unwrap());
                view.set_pen(Pen { kind, color: [13, 220, 91], width_mm }).unwrap();
                for i in 0..=24 {
                    let t = i as f64 / 24.;
                    let wobble = (std::f64::consts::TAU * t).sin() * 0.7;
                    let sample = at((135. + dx * t + wobble) * scale, (130. + dy * t - wobble) * scale);
                    if i == 0 { view.begin(sample, TIP, 0.).unwrap(); }
                    else { view.update(sample, TIP, 4. * i as f64).unwrap(); }
                }
                let ink = check(view, 796., true);
                assert_eq!(ink.samples[0].p, 0.5); // same fallback as a device with no pressure
            }
        }
    }
}

#[test]
fn pressure_uses_distance_not_message_count_or_time_held() {
    let mut v = path(1., &[(0., 0.)]);
    for (x, p, t) in [(20., 1., 5.), (100., 0., 45.), (100., 0.9, 550.), (100., 0.2, 745.)] {
        v.update(ViewSample { pressure: p, ..at(x, 0.) }, TIP, t).unwrap();
    }
    let ink = check(v, 745., true);
    // (20 * .75 + 80 * .50) / 100, rounded to the existing pressure grid.
    assert_eq!(ink.samples[0].p, 563. / 1024.);
}

#[test]
fn time_distance_and_zoom_out_guards_are_inclusive() {
    let line = |scale, x| path(scale, &[(0., 0.), (30., 0.5), (x, 0.)]);
    for (end, yes) in [(719., false), (720., true), (721., true)] { check(line(1., 100.), end, yes); }
    for (x, yes) in [(71.99, false), (72., true), (72.01, true)] { check(line(1., x), 800., yes); }
    for (scale, yes) in [(0.3599, false), (0.36, true), (0.3601, true)] { check(line(scale, 100.), 800., yes); }
}

#[test]
fn hold_is_stationary_on_paper_and_screen_and_only_at_the_end() {
    for (scale, radius) in [(1., 1.5), (8., 0.5)] {
        for (offset, yes) in [(radius - 0.01, true), (radius, true), (radius + 0.01, false)] {
            let mut v = path(scale, &[(0., 0.), (50., 1.), (100., 0.)]);
            v.update(at((100. + offset) * scale, 0.), TIP, 700.).unwrap();
            check(v, 720., yes);
        }
    }
    let mut v = path(1., &[(0., 0.), (50., 1.), (100., 0.)]);
    for i in 1..=10 { v.update(at(100. + 0.5 * i as f64, 0.), TIP, 100. * i as f64).unwrap(); }
    check(v, 1050., false); // creep, not a hold
    let mut v = path(1., &[(0., 0.), (50., 1.)]);
    v.update(at(100., 0.), TIP, 1500.).unwrap();
    check(v, 1510., false); // a pause midway is not enough
}

#[test]
fn bends_hooks_and_retraces_just_inside_and_outside_limits() {
    for (x, limit) in [(100., 2.), (160., 2.5)] {
        for (offset, yes) in [(limit - 0.01, true), (limit, true), (limit + 0.01, false)] {
            check(path(1., &[(0., 0.), (50., offset), (x, 0.)]), 800., yes);
        }
    }
    for (d, yes) in [(1.49, true), (1.5, true), (1.51, false)] {
        check(path(1., &[(0., 0.), (50., 0.), (50. - d, 0.), (100., 0.)]), 800., yes);
        // 5 pt forward permits 0.75 pt extra sideways change.
        check(path(1., &[(0., 0.), (50., -1.), (55., d - 0.25), (100., 0.)]), 800., yes);
    }
}

#[test]
fn held_handwriting_and_closed_shapes_stay_exactly_as_drawn() {
    let cases: &[&[(f64, f64)]] = &[
        &[(0., 0.)], &[(0., 0.), (0., 0.), (1., 0.)],
        &[(10., 10.), (10., 33.), (13., 41.)], // short stem
        &[(10., 10.), (10., 100.), (90., 100.)], // L
        &[(168., 0.), (165., 5.), (159., 1.), (152., 6.), (145., 1.), (140., 6.), (40., 6.), (22., 14.), (5., 8.)], // joined right-to-left teeth, stretch and bowl
        &[(130., 0.), (26., 0.), (20., -1.), (24., -1.), (20., 0.)], // returning hook
        &[(0., 0.), (30., 6.), (60., 9.), (90., 6.), (120., 0.)],
        &[(0., 0.), (40., 1.5), (44., -1.5), (48., 1.5), (100., 0.)],
        &[(0., 0.), (110., 0.), (110., 100.), (0., 100.), (0., 0.)],
    ];
    for p in cases { check(path(1., p), 1500., false); }
    let circle: Vec<_> = (0..=60).map(|i| {
        let a = std::f64::consts::TAU * i as f64 / 60.;
        (90. * a.cos(), 90. * a.sin())
    }).collect();
    check(path(1., &circle), 2000., false);
}

#[test]
fn skipped_or_intervening_history_cannot_manufacture_a_hold() {
    let mut v = path(1., &[(0., 0.), (50., 1.), (100., 0.)]);
    v.update_with_history(at(100., 0.), TIP, 790., &[Sample { x: 98.4, y: 0., p: 0.5 }]).unwrap();
    check(v, 800., false);
    let mut v = path(1., &[(0., 0.), (50., 1.), (100., 0.)]);
    let extras = vec![Sample { x: 100., y: 6., p: 0.5 }; MAX_DRAFT_SAMPLES / 2];
    v.update_with_history(at(100., 0.), TIP, 790., &extras).unwrap();
    check(v, 1500., false);
    let mut v = path(1., &[(0., 0.)]);
    v.update_with_history(at(100., 0.), TIP, 100., &extras[..2]).unwrap();
    for i in 2..MAX_DRAFT_SAMPLES { v.update(at(100., 0.), TIP, 100. + i as f64).unwrap(); }
    check(v, 5000., false); // history compacted at the hard limit
}

#[test]
fn no_eraser_lasso_or_side_button_path_can_straighten() {
    for (buttons, selected) in [(BACK, false), (SIDE, false), (TIP, true)] {
        let mut v = DemoView::new(Viewport::new(1., 0.).unwrap());
        v.begin_with_lasso(at(0., 0.), buttons, 0., selected).unwrap();
        v.update(at(100., 0.), buttons, 25.).unwrap();
        assert!(!matches!(v.finish(buttons, 900.).unwrap(), Lift::Finished(_)));
    }
    for late in [false, true] {
        let mut v = path(1., &[(0., 0.), (50., 1.), (100., 0.)]);
        if !late { v.update(at(100., 0.), SIDE, 250.).unwrap(); }
        let raw = v.draft().unwrap().stroke.clone();
        assert_eq!(v.finish(if late { SIDE } else { TIP }, 1100.).unwrap(), Lift::Finished(raw));
    }
}

#[test]
fn ordinary_line_supports_partial_erasing_and_length_based_lasso() {
    let points: Vec<_> = (0..=40).map(|i| (2.5 * i as f64, (i as f64 * 0.3).sin())).collect();
    let ink = check(path(1., &points), 1200., true);
    let polygon = |a,b| [(a,-5.), (b,-5.), (b,5.), (a,5.)];
    assert!(!lasso_selects(&polygon(40., 60.), &ink));
    assert!(lasso_selects(&polygon(10., 70.), &ink));
    let parts = erase_part(&ink, (50., -10.), (50., 10.), 3.).unwrap();
    assert_eq!(parts.len(), 2);
    assert!(parts[0].samples.last().unwrap().x < 50. && parts[1].samples[0].x > 50.);
}

#[test]
fn a_slow_integer_pixel_staircase_is_not_a_zigzag() {
    for degrees in [15_f64, 30., 45., 110., 315.] {
        let angle = degrees.to_radians();
        let points: Vec<_> = (0..=288).map(|i| {
            let distance = 0.5 * i as f64;
            ((distance * angle.cos()).round(), (distance * angle.sin()).round())
        }).collect();
        check(path(1., &points), 3600., true);
    }
}

#[test]
fn zoomed_right_to_left_teeth_are_not_an_underline() {
    let teeth = [(110.,50.), (108.,48.25), (106.,50.), (104.,48.25), (102.,50.), (100.,48.25), (98.,50.), (10.,50.)];
    for scale in [8., 4., 6., 10.] {
        check(path(scale, &teeth), 770., false);
        let mirrored = teeth.map(|(x, y)| (x, 100. - y));
        check(path(scale, &mirrored), 770., false);
    }
}

#[test]
fn zoomed_hooks_survive_at_the_end_of_a_long_connector() {
    let hook = [(10.,50.), (109.,50.), (110.,49.5), (110.25,49.), (110.,48.75), (109.,48.75)];
    let rtl = [(120.,50.), (20.,50.), (19.5,49.5), (19.25,48.75), (20.,48.5), (20.5,49.), (20.,49.5)];
    for scale in [8., 6., 10.] {
        check(path(scale, &hook), 750., false);
        check(path(scale, &rtl), 760., false);
    }
}

#[test]
fn zoomed_retrace_and_sideways_slop_are_bounded_in_pixels() {
    for scale in [4., 8.] {
        for (pixels, yes) in [(3.9, true), (4., true), (4.1, false)] {
            let d = pixels / scale;
            check(path(scale, &[(110.,50.), (60.,50.), (60. + d,50.), (10.,50.)]), 730., yes);
            for sign in [-1., 1.] {
                check(path(scale, &[(110.,50.), (60.,50.), (60.,50. + sign * d), (10.,50.)]), 730., yes);
            }
        }
    }
}

#[test]
fn zoomed_right_to_left_underline_still_straightens_only_with_a_hold() {
    let underline = [(110.,50.), (85.,50.5), (60.,49.75), (35.,50.25), (10.,50.)];
    for scale in [1., 2., 4., 6., 8., 10.] {
        check(path(scale, &underline), 739., false);
        check(path(scale, &underline), 740., true);
    }
}
