use super::*;
use crate::view_navigation::{Jump, Navigation};
use crate::demo_ui::{
    browser::Browser,
    painter::{Cache, Rgb},
    tests::{fixture, validate},
    Metrics, PagePosition, Status,
};
use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput, ExportPlan};
use nightink::ink::{Sample, Stroke};
use nightink::model::{Id, Item, Look, PageStyle, WritingStart};
use std::sync::{atomic::AtomicBool, Arc};

fn stroke(id: Id, y: f32) -> Item {
    Item::ink(
        id,
        id,
        Stroke {
            color: [0, 79, 139],
            width_pt: 1.,
            highlighter: false,
            samples: vec![Sample { x: 20., y, p: 0.5 }, Sample { x: 170., y, p: 0.5 }],
        },
    )
}
fn scope(page: u64) -> Scope {
    Scope { session: 8, library: 8, page, activation: 3 }
}
fn page(id: Id, items: &[Item]) -> (Arc<ExportPlan>, SheetMap) {
    let style = PageStyle::default();
    let doc = ExportDocument::try_new(&[ExportPageInput { page_id: id, style: &style, items }]).unwrap();
    let p = Arc::new(plan(&doc, ExportMode::A4).unwrap());
    let map = SheetMap::from_plan(&p).unwrap();
    (p, map)
}
fn browser() -> Browser {
    let mut b = Browser::default();
    b.position = Some(PagePosition {
        notebook: (17, "Studio".into()),
        section: (23, "Light".into()),
        index: 3,
        total: 11,
        previous: Some(2),
        next: Some(4),
    });
    b
}
fn scene(b: &Browser, g: Geometry, rtl: bool, lost: usize) -> Chrome {
    let paper = Look { start: if rtl { WritingStart::RIGHT } else { WritingStart::LEFT }, ..Look::default() };
    b.scene(g, ExportMode::A4, Some(&fixture().pens), paper, Default::default(), Default::default(), None, lost, None)
}
#[derive(Default)]
struct Paint {
    patches: Vec<Box2>,
    fills: Vec<(Box2, Rgb)>,
    labels: Vec<(String, Rgb, i32, i32)>,
}
impl Surface for Paint {
    fn fill(&mut self, b: Box2, c: Rgb) -> Result<(), ()> {
        self.fills.push((b, c));
        Ok(())
    }
    fn patch(&mut self, b: Box2, p: &[u8]) -> Result<(), ()> {
        assert_eq!((b.w * b.h * 4) as usize, p.len());
        self.patches.push(b);
        Ok(())
    }
    fn label(&mut self, _: Box2, t: &str, c: Rgb, s: i32, w: i32, _: Align) -> Result<(), ()> {
        self.labels.push((t.into(), c, s, w));
        Ok(())
    }
}

#[test]
fn title_button_tools_and_dismissal_preserve_the_page() {
    let mut b = browser();
    let m = Metrics::new(96);
    let g = b.geometry(m, 1440, 880, false).unwrap();
    let before = scene(&b, g, false, 0);
    let count = before.cells.iter().find(|c| c.text == "4 of 11").unwrap();
    assert_eq!((count.rect.w, count.rect.h), (84, 40));
    assert!(count.action == Some(Act::Overview));
    assert!(b.route_at(g, Act::Overview, false, None).is_none());
    let opened = scene(&b, g, false, 0);
    assert!(opened.cells.iter().any(|c| c.text == "4 of 11" && c.selected && c.action == Some(Act::CloseOverview)));
    let lost = scene(&b, g, false, 1);
    assert!(!lost.cells.iter().any(|c| matches!(c.action, Some(Act::Overview | Act::Sheet(..)))));
    assert!(b.dismissal() == Some(Act::CloseOverview));
    b.route_at(g, Act::CloseOverview, false, None);
    assert!(scene(&b, g, false, 0) == before);
    b.route_at(g, Act::Utilities, false, None);
    let tools = scene(&b, g, false, 0);
    let normal = tools.cells.iter().find(|c| c.text == "100%").unwrap();
    let fit = tools.cells.iter().find(|c| c.text == "Fit width").unwrap();
    assert_eq!((fit.rect.w, fit.rect.h), (110, 44));
    assert!(fit.rect.y >= normal.rect.y + normal.rect.h && fit.action == Some(Act::Jump(Jump::FitWidth)));
    let button = tools.cells.iter().find(|c| c.text == "Overview").unwrap();
    assert!(button.rect.y >= fit.rect.y + fit.rect.h && button.action == Some(Act::Overview));
    b.route_at(g, Act::Overview, false, None);
    b.route_at(g, Act::OpenExport, false, None);
    assert!(b.export_open && !b.overview.open);
}

#[test]
fn full_narrow_low_rtl_paging_and_exact_painted_hits_at_both_scales() {
    let (_p, map) = page(1, &[stroke(1, 5100.)]);
    assert_eq!(map.count(), 7);
    let mut cache = Cache::default();
    for dpi in [96, 120, 192] {
        let m = Metrics::new(dpi);
        for (width, height) in [(320, 180), (480, 232), (720, 300), (720, 408), (480, 640), (720, 880), (1440, 880)] {
            for strip in [false, true] {
                let mut b = browser();
                b.strip = strip;
                let old = b.geometry(m, m.px(width), m.px(height), false).unwrap();
                b.route(Act::Overview, false, None);
                let g = b.geometry(m, m.px(width), m.px(height), false).unwrap();
                assert_eq!(old.canvas.y, g.canvas.y);
                assert_eq!(g.panel.w, m.px(240));
                for rtl in [false, true] {
                    b.overview.install(scope(1), map.clone(), 0, 0, None);
                    let mut shown = 0;
                    loop {
                        let out = scene(&b, g, rtl, 0);
                        validate(&out);
                        let mut paint = Paint::default();
                        out.draw(&mut paint, &mut cache).unwrap();
                        let small = g.panel.h < m.px(300);
                        let back = out.cells.iter().find(|c| c.text == "Return").unwrap();
                        assert_eq!(back.rect.w, m.px(if small { 52 } else { 80 }));
                        assert_eq!(back.rect.h, m.px(if small { 40 } else { 44 }));
                        assert!(back.action.is_none() && back.role == Role::Disabled);
                        let tiles: Vec<_> =
                            out.cells.iter().filter(|c| matches!(c.action, Some(Act::Sheet(..)))).collect();
                        assert!(!tiles.is_empty());
                        if shown == 0 {
                            assert_eq!(
                                tiles[0].rect.x,
                                g.panel.x
                                    + m.px(match (small, rtl) {
                                        (true, true) => 160,
                                        (true, false) => 8,
                                        (false, true) => 124,
                                        _ => 12,
                                    })
                            );
                            assert_eq!(tiles[0].rect.w, m.px(if small { 72 } else { 104 }));
                            assert!(tiles[0].selected);
                            assert!(paint.labels.contains(&("1".into(), TEXT, 12, 600)));
                            if small {
                                assert!(tiles[0].rect.h >= m.px(56));
                                assert_eq!(tiles.len(), 3);
                            } else {
                                assert_eq!(tiles[0].rect.h, m.px(167));
                                assert!(paint.labels.contains(&("7 sheets".into(), SOFT, 12, 400)));
                            }
                        }
                        for c in tiles {
                            assert_eq!(c.text, (shown + 1).to_string());
                            let r = Box2 { h: if small { c.rect.h } else { m.px(147) }, ..c.rect };
                            assert!(paint.fills.contains(&(r, if shown == 0 { TEXT } else { EDGE })));
                            shown += 1;
                        }
                        let Some(next) = out
                            .cells
                            .iter()
                            .find_map(|c| c.action.as_ref().filter(|a| matches!(a,Act::TurnSheets(n,_) if *n==shown)))
                            .cloned()
                        else {
                            break;
                        };
                        b.route_at(g, next, false, None);
                    }
                    assert_eq!(shown, 7);
                }
            }
        }
    }
}

#[test]
fn tap_preserves_zoom_and_pan_uses_exact_cut_and_closes_only_after_narrow_landing() {
    let (_p, map) = page(1, &[stroke(1, 900.), stroke(2, 4500.)]);
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        for width in [480, 720, 999, 1000, 1440] {
            let mut b = browser();
            b.overview.open = true;
            let g = b.geometry(m, m.px(width), m.px(880), false).unwrap();
            let limits = Limits::new(g.canvas.w, g.canvas.h, m.page_scale());
            let view = Viewport::with_offset(m.page_scale() * 1.7, 30., 0.).unwrap();
            b.overview.install(scope(1), map.clone(), 0, 0, None);
            let target = b.overview.jump(scope(1), Some(&map), 3, b.overview.serial, g, limits, view).unwrap();
            assert_eq!(target.scale(), view.scale());
            assert_eq!(target.scroll_x_pt(), view.scroll_x_pt());
            assert!((target.guide_y(map.top(3).unwrap()) - f64::from(m.px(24))).abs() < 1e-8);
            b.shelf.tools = true;
            assert_eq!(b.sheet_landed(target), width < 1000);
            assert_eq!(b.overview.open, width >= 1000);
            if width < 1000 {
                assert!(!b.shelf.tools);
                assert_eq!(b.geometry(m, m.px(width), m.px(880), false).unwrap().panel.w, 0);
            }
        }
    }
}

#[test]
fn overview_keeps_stored_paper_in_cached_tiles_and_their_surround() {
    let style = PageStyle::decode("paper=112A5D;lines=dotted");
    let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items: &[] }]).unwrap();
    let plan = Arc::new(plan(&doc, ExportMode::A4).unwrap());
    let map = SheetMap::from_plan(&plan).unwrap();
    let mut b = browser();
    b.overview.open = true;
    let g = b.geometry(Metrics::new(96), 720, 640, false).unwrap();
    let window = Grid::new(g, g.client().h, 1, false, 0).window;
    let batch = raster::render(&map, window, &AtomicBool::new(false));
    assert_eq!(map.paper_rgb(), [17, 42, 93]);
    assert!(batch.tile(0).unwrap().bytes().chunks_exact(4).all(|p| p == [93, 42, 17, 0]));
    drop(plan);
    assert!(map.read(0).is_none());
    b.overview.install(scope(1), map, 0, 0, Some(batch));
    let out = scene(&b, g, false, 0);
    let tile = out.cells.iter().find(|c| matches!(c.action, Some(Act::Sheet(0, _)))).unwrap();
    assert!(matches!(tile.nav, Some(Nav::Sheet { paper: [17, 42, 93], .. })));
    assert!(tile.preview.is_some());
    let mut paint = Paint::default();
    out.draw(&mut paint, &mut Cache::default()).unwrap();
    assert!(paint.fills.iter().any(|(_, rgb)| *rgb == [17, 42, 93]));
}

#[test]
fn only_visible_batch_uses_stored_colours_and_no_lines_even_across_blank_sheets() {
    let (_p, map) = page(1, &[stroke(1, 40.), stroke(2, 6000.)]);
    let mut b = browser();
    b.overview.open = true;
    let g = b.geometry(Metrics::new(96), 720, 640, false).unwrap();
    let window = Grid::new(g, g.client().h, map.count(), false, 0).window;
    assert!(window.end < map.count());
    let batch = raster::render(&map, window, &AtomicBool::new(false));
    assert!(batch.tile(window.end).is_none());
    let tile = batch.tile(0).unwrap();
    assert!(tile.bytes().chunks_exact(4).any(|p| p == [139, 79, 0, 0]));
    assert!(batch.tile(1).unwrap().bytes().chunks_exact(4).all(|p| p == [0; 4]));
    b.overview.install(scope(1), map.clone(), 0, 0, Some(batch));
    let out = scene(&b, g, false, 0);
    let mut paint = Paint::default();
    out.draw(&mut paint, &mut Cache::default()).unwrap();
    assert_eq!(paint.patches.iter().filter(|b| b.w == window.w as i32 && b.h == window.h as i32).count(), window.end);
    assert!(raster::render(&map, window, &AtomicBool::new(true)).tile(0).is_none());
}

#[test]
fn idle_barrier_discards_older_edits_and_switch_or_close_in_flight() {
    let (_pa, a) = page(1, &[stroke(1, 2500.)]);
    let (_pb, b) = page(1, &[stroke(1, 5300.)]);
    let (_pc, c) = page(2, &[]);
    let mut state = Overview { open: true, ..Overview::default() };
    let m = Metrics::new(96);
    let g = Geometry::new(m, 720, 640).unwrap();
    let now = Instant::now();
    let view = Viewport::new(m.page_scale(), 1800.).unwrap();
    let tick = |s: &mut Overview, time, map: &SheetMap| {
        let page = if map.same(&c) { 2 } else { 1 };
        s.tick(time, scope(page), Some(Ok(map.clone())), view, g, g.client().h)
    };
    assert!(tick(&mut state, now, &a));
    assert_eq!(state.current, 2);
    assert!(state.job.is_some());
    let old = state.serial;
    state.moved(view, now);
    state.moved(Viewport::new(m.page_scale(), 1900.).unwrap(), now);
    state.pause(now);
    assert!(!tick(&mut state, now + Duration::from_millis(999), &b));
    assert!(state.batch.is_none());
    let limits = Limits::new(g.canvas.w, g.canvas.h, m.page_scale());
    assert!(state.jump(scope(2), Some(&c), 0, old, g, limits, view).is_none());
    assert!(state.landing.is_none());
    let target = state.jump(scope(1), Some(&b), 0, old, g, limits, view).unwrap();
    assert_eq!(target, limits.sheet_jump(view, a.top(0).unwrap(), None));
    let wait = |s: &mut Overview, map: &SheetMap| {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            tick(s, now + Duration::from_secs(1), map);
            if s.batch.is_some() && s.map.as_ref().unwrap().same(map) {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    };
    wait(&mut state, &b);
    assert_ne!(state.serial, old);
    assert!(state.jump(scope(1), Some(&b), 0, old, g, limits, view).is_none());
    assert!(!tick(&mut state, now + Duration::from_secs(2), &b));
    let serial = state.serial;
    state.turn(4, serial);
    tick(&mut state, now + Duration::from_secs(2), &b);
    assert!(state.job.is_some());
    state.close();
    assert!(!tick(&mut state, now + Duration::from_secs(3), &b));
    assert!(state.job.is_none() && state.batch.is_none());
    state.open = true;
    tick(&mut state, now, &a);
    wait(&mut state, &c);
    assert_eq!(state.map.as_ref().unwrap().count(), 1);
    assert_eq!(state.current, 0);
}

#[test]
fn stale_sheet_uses_displayed_cut_and_current_limits_even_after_the_old_plan_expires() {
    let (plan, old) = page(1, &[stroke(1, -130.)]);
    let (_new_plan, new) = page(1, &[stroke(1, 200.).transformed(nightink::model::Xform::shift(-7820., 0.))]);
    let top = old.top(0).unwrap();
    assert_ne!(top, new.top(0).unwrap());
    let mut state = Overview { open: true, ..Overview::default() };
    state.install(scope(1), old.clone(), 0, 0, None);
    drop(plan);
    assert!(old.read(0).is_none());
    let serial = state.serial;
    let m = Metrics::new(96);
    let g = Geometry::new(m, 720, 640).unwrap();
    let limits = Limits::new(g.canvas.w, g.canvas.h, m.page_scale()).with_content((-8000., -60.));
    let view = Viewport::with_offset(m.page_scale() * 1.7, 30., 600.).unwrap();
    for other in [scope(2), Scope { activation: 4, ..scope(1) }, Scope { session: 9, ..scope(1) }] {
        assert!(state.jump(other, None, 0, serial, g, limits, view).is_none());
    }
    assert!(state.jump(scope(1), Some(&new), old.count(), serial, g, limits, view).is_none());
    assert!(state.jump(scope(1), Some(&new), 0, serial + 1, g, limits, view).is_none());
    assert!(state.landing.is_none());
    let target = state.jump(scope(1), None, 0, serial, g, limits, view).unwrap();
    assert_eq!(target, limits.sheet_jump(view, top, None));
    assert_eq!((target.scroll_x_pt(), target.scroll_y_pt(), target.scale()), (30., -60., view.scale()));
    assert_eq!(state.jump(scope(1), Some(&new), 0, serial, g, limits, view), Some(target));
    assert!(state.open && state.landed(target) && !state.open);
    assert!(state.jump(scope(1), Some(&new), 0, serial, g, limits, view).is_none());
}

#[test]
fn empty_page_and_unavailable_plan_show_no_invented_targets() {
    let (_p, map) = page(1, &[]);
    let mut b = browser();
    b.overview.open = true;
    let g = b.geometry(Metrics::new(96), 720, 640, false).unwrap();
    b.overview.install(scope(1), map, 0, 0, None);
    let out = scene(&b, g, false, 0);
    assert!(out.cells.iter().any(|c| c.text == "1 sheet"));
    assert!(out.cells.iter().any(|c| matches!(c.action, Some(Act::Sheet(0, _))) && c.selected));
    b.status = Status::Warning("Not saved");
    assert!(b.overview.tick(Instant::now(), scope(1), Some(Err("Damaged")), Viewport::new(1., 0.).unwrap(), g, g.client().h));
    let out = scene(&b, g, false, 0);
    validate(&out);
    assert!(out.cells.iter().any(|c| c.text == "Overview cannot be shown"));
    assert!(!out.cells.iter().any(|c| c.text == "More cannot be shown"));
    assert!(!out.cells.iter().any(|c| matches!(c.action, Some(Act::Sheet(..)))));
}

#[test]
fn very_full_page_bails_out_without_copying_samples_and_keeps_other_sheets() {
    let mut items: Vec<_> = (1..=30_000).map(|id| stroke(id, 300.)).collect();
    items.push(stroke(30_001, 950.));
    let (_p, map) = page(1, &items);
    assert_eq!(map.count(), 2);
    let window = Window { first: 0, end: 2, w: 196, h: 282 };
    let now = Instant::now();
    let batch = raster::render(&map, window, &AtomicBool::new(false));
    let elapsed = now.elapsed();
    assert!(batch.tile(0).is_none());
    let retained = batch.tile(1).unwrap().bytes().len();
    assert_eq!(retained, 196 * 282 * 4);
    eprintln!("overview: 30001 strokes, 2 visible @2x, render {:?}, retained {} B", elapsed, retained);
    assert!(elapsed < Duration::from_secs(1));
}

#[test]
fn new_cuts_with_identical_blank_tiles_still_replace_the_command_receipt() {
    let (_pa, a) = page(1, &[stroke(1, 1500.)]);
    let (_pb, b) = page(1, &[stroke(1, 1600.)]);
    let mut browser = browser();
    browser.overview.open = true;
    let g = browser.geometry(Metrics::new(96), 1440, 880, false).unwrap();
    browser.overview.install(scope(1), a, 0, 0, None);
    let before = scene(&browser, g, false, 0);
    browser.overview.install(scope(1), b, 0, 0, None);
    let after = scene(&browser, g, false, 0);
    assert_eq!(before.repairs(&after, None, None), Some(vec![g.panel]));
}

#[test]
fn thirty_thousand_spread_strokes_produce_only_one_visible_window_of_pixels() {
    let items: Vec<_> =
        (0..30_000).map(|i| stroke(i + 1, 50. + ((i / 500) as f32) * 841.89 + (i % 500) as f32)).collect();
    let (_p, map) = page(1, &items);
    assert_eq!(map.count(), 60);
    let m = Metrics::new(192);
    let g = Geometry::new(m, m.px(1440), m.px(1020)).unwrap();
    let window = Grid::new(g, g.client().h, 60, false, 34).window;
    assert_eq!((window.first, window.end), (32, 40));
    let start = Instant::now();
    let batch = raster::render(&map, window, &AtomicBool::new(false));
    let elapsed = start.elapsed();
    let bytes = batch.pixel_capacity();
    let ready = (0..map.count()).filter(|&i| batch.tile(i).is_some()).count();
    eprintln!(
        "overview: 30000 strokes / 60 sheets @2x, {ready}/8 visible, render {elapsed:?}, allocated pixels {bytes} B"
    );
    assert!(elapsed < Duration::from_secs(1));
    assert!(ready <= 8 && bytes <= 4 * 1024 * 1024);
    assert!(batch.tile(31).is_none() && batch.tile(40).is_none());
}

#[test]
fn signed_sheet_shows_the_offscreen_stroke_and_preserves_a_visible_negative_pan() {
    let ink = stroke(1, -130.).transformed(nightink::model::Xform::shift(-7820., 0.));
    let min = (f64::from(ink.bounds.x0) - 24., f64::from(ink.bounds.y0) - 24.);
    let (_plan, map) = page(1, &[ink, stroke(2, 20.)]);
    assert!(map.top(0).unwrap() < -130.);
    let window = Window { first: 0, end: 1, w: 98, h: 141 };
    let batch = raster::render(&map, window, &AtomicBool::new(false));
    let tile = batch.tile(0).unwrap();
    assert!(tile.bytes().chunks_exact(4).any(|p| p == [139, 79, 0, 0]));
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            let mut b = browser();
            b.overview.open = true;
            let g = b.geometry(m, m.px(1440), m.px(880), false).unwrap();
            let limits = Limits::new(g.canvas.w, g.canvas.h, m.page_scale())
                .with_shelf(g.canvas.x).with_content(min).for_start(start);
            let scale = m.page_scale() * 1.75;
            b.overview.install(scope(1), map.clone(), 0, 0, None);
            for x in [0., -7815.] {
                let view = Viewport::with_offset(scale, x, 0.).unwrap();
                let target = b.overview.jump(scope(1), Some(&map), 0, b.overview.serial, g, limits, view).unwrap();
                assert_eq!(target.scale(), scale);
                assert!(target.scroll_x_pt() >= min.0 && target.scroll_y_pt() >= min.1);
                if x < 0. { assert_eq!(target.scroll_x_pt(), x); }
                let (u, v) = target.to_view(-7800., -130.).unwrap();
                assert!((0. ..limits.width).contains(&u) && (0. ..limits.height).contains(&v));
                assert!((target.guide_y(map.top(0).unwrap()) - f64::from(m.px(24))).abs() < 1e-8);
                let next = b.overview.jump(scope(1), Some(&map), 1, b.overview.serial, g, limits, target).unwrap();
                let (u, _) = next.to_view(20., 20.).unwrap();
                assert!((0. ..limits.width).contains(&u), "do not strand the next sheet far to the left");
            }
        }
    }
}

#[test]
fn paper_and_overview_replace_each_other_without_losing_the_underlying_tools() {
    let mut b = browser();
    let g = b.geometry(Metrics::new(96), 1440, 880, false).unwrap();
    b.route_at(g, Act::Utilities, false, None);
    let tools = scene(&b, g, false, 0);
    b.route_at(g, Act::Paper, false, None);
    assert!(b.dismissal() == Some(Act::ClosePaper));
    b.route_at(g, Act::Overview, false, None);
    assert!(b.dismissal() == Some(Act::CloseOverview) && !b.paper_open);
    b.route_at(g, Act::Paper, false, None);
    assert!(b.dismissal() == Some(Act::ClosePaper) && !b.overview.open);
    b.route_at(g, Act::ClosePaper, false, None);
    assert!(scene(&b, g, false, 0) == tools);
}

#[test]
fn compact_strip_thumbnail_keeps_a_dot_near_the_bottom_of_the_sheet() {
    let dot = |id, x, color| Item::ink(id, id, Stroke {
        color, width_pt: 1., highlighter: false,
        samples: vec![Sample { x, y: 820., p: 0.5 }],
    });
    let (_plan, map) = page(1, &[
        dot(1, 470., [255; 3]), dot(2, 360., [0, 79, 139]), dot(3, 250., [0, 79, 138]),
    ]);
    assert_eq!(map.count(), 1);
    let mut b = browser();
    b.strip = true;
    b.overview.open = true;
    let g = b.geometry(Metrics::new(96), 320, 180, false).unwrap();
    let window = Grid::new(g, g.client().h, 1, false, 0).window;
    assert_eq!((window.w, window.h), (66, 86));
    let batch = raster::render(&map, window, &AtomicBool::new(false));
    let tile = batch.tile(0).unwrap();
    let bottom = &tile.bytes()[4 * window.w * (window.h - 4)..];
    for expected in [[255, 255, 255, 0], [139, 79, 0, 0], [138, 79, 0, 0]] {
        assert!(bottom.chunks_exact(4).any(|p| p == expected));
    }
}

#[test]
fn return_swaps_sheet_six_and_fitted_sheet_two_until_a_page_switch() {
    use nightink::demo_bridge::{LibraryScope, LibraryVersion};
    let (_plan, map) = page(1, &[stroke(1, 980.), stroke(2, 5100.)]);
    for (width, height) in [(480, 232), (720, 880), (1440, 880)] {
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            let mut b = browser();
            b.overview.open = true;
            let m = Metrics::new(96);
            let g = b.geometry(m, width, height, false).unwrap();
            let l = Limits::new(g.canvas.w, g.canvas.h, m.page_scale()).for_start(start);
            let mut nav = Navigation::default();
            nav.open(start, None);
            nav.applied(l, start);
            let six = l.bound(2. * l.normal, 100., map.top(5).unwrap() + 50.);
            b.overview.install(scope(1), map.clone(), 5, 0, None);
            let two = b.overview.jump(scope(1), Some(&map), 1, b.overview.serial, g, l, six).unwrap();
            nav.set_jump(two, six, l.normal);
            b.previous_view = nav.settled(two);
            assert!(b.previous_view.is_some());
            assert_eq!(b.sheet_landed(two), width < 1000);
            let normal = l.reset(two);
            nav.set_target(normal, two);
            assert!(nav.settled(normal).is_none());
            let fit = l.fit_width(two, Some((50., 1150.)));
            nav.set_target(fit, two);
            assert!(nav.settled(fit).is_none());
            for (here, expected) in [(fit, six), (six, fit)] {
                b.overview.open = true;
                let out = scene(&b, g, start.right(), 0);
                validate(&out);
                assert!(out.cells.iter().any(|c| c.text == "Return" && c.action == Some(Act::Jump(Jump::Return))));
                let target = l.return_view(b.previous_view.unwrap());
                assert!((target.scroll_x_pt() - expected.scroll_x_pt()).abs() < 1e-8);
                assert_eq!(target.scroll_y_pt(), expected.scroll_y_pt());
                assert!((target.scale() - expected.scale()).abs() < 1e-8);
                b.overview.land_on(g, target);
                nav.set_jump(target, here, l.normal);
                b.previous_view = nav.settled(target);
                assert_eq!(b.sheet_landed(target), width < 1000);
            }
            b.follow(LibraryVersion {
                scope: LibraryScope { opening: 8, activation: 4, page: Some(2) }, revision: 3,
                palette: Default::default(), position: None, section_color: None, resume: None, start, whole_eraser: false,
            }, true);
            assert!(b.previous_view.is_none());
        }
    }
}
