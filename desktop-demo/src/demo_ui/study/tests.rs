use super::*;
use crate::demo_lifecycle::{Life, PaintHit, PaintTag, Scope};
use crate::demo_ui::tests::{fixture, normal, validate};
use crate::pdf_export::PdfExport;
use nightink::demo_bridge::{LibraryScope, LibraryVersion};
use nightink::model::WritingStart;

fn version(page: Id) -> LibraryVersion {
    LibraryVersion {
        scope: LibraryScope { opening: 1, activation: page as u64, page: Some(page) },
        revision: 1, palette: fixture().pens,
        position: Some(PagePosition {
            notebook: (17, "Long notebook ".repeat(12)), section: (23, "بخش آموزش ".repeat(16)),
            index: 0, total: 1, previous: None, next: None,
        }),
        section_color: None, resume: None, start: WritingStart::LEFT, whole_eraser: false,
    }
}

fn scene(b: &Browser, g: Geometry, paper: Look) -> Chrome {
    b.scene(g, ExportMode::A4, Some(&fixture().pens), paper, Default::default(), Default::default(), None, 0, None)
}

#[test]
fn study_tools_entry_follows_paper_and_tall_picker_preserves_warnings() {
    let snapshot = fixture();
    let version = version(1);
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        for lines in [Lines::Keywords, Lines::Columns, Lines::Ruled] {
            let paper = Look { lines, ..Look::default() };
            let eligible = lines != Lines::Ruled;
            for compact in [false, true] {
                let mut panel = normal(&snapshot);
                panel.position = version.position.as_ref();
                panel.selected = None;
                panel.paper = paper;
                let rows = panel.tools_rows(compact, Some(23), dpi);
                let idx = rows.iter().position(|row| row.cells[0].action == Some(Act::Paper)).unwrap();
                let study = rows.iter().position(|row| row.cells[0].action == Some(Act::Study(Command::Start)));
                assert_eq!(study, eligible.then_some(idx + 1));
                panel.ink_selected = true;
                assert!(!panel.tools_rows(compact, Some(23), dpi).iter().flat_map(|row| &row.cells)
                    .any(|c| matches!(c.action, Some(Act::Study(_)))));
            }
            for strip in [false, true] {
                let mut b = Browser::default();
                b.position = version.position.clone();
                b.paper_open = true;
                b.strip = strip;
                let height = 370 + if strip { 68 } else { 108 };
                let g = b.geometry(m, m.px(480), m.px(height), false).unwrap();
                let mut chrome = scene(&b, g, paper);
                validate(&chrome);
                let button = chrome.cells.iter().find(|c| c.action == Some(Act::Study(Command::Start)));
                assert_eq!(button.is_some(), eligible);
                if let Some(c) = button {
                    assert_eq!(c.rect, Box2 { x: g.panel.x + m.px(8), w: m.px(224), y: g.panel.y + m.px(318), h: m.px(44) });
                }
                chrome.disable_study();
                assert!(!chrome.cells.iter().any(|c| matches!(c.action, Some(Act::Study(_)))));
                b.status = Status::Warning("Check the destination");
                validate(&scene(&b, g, paper));
            }
        }
    }
}

#[test]
fn study_labels_follow_physical_sides_and_hits_survive_dpi_and_resize() {
    for lines in [Lines::Keywords, Lines::Columns] {
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            let paper = Look { lines, start, spacing: 24., ..Look::default() };
            let mut b = Browser::default();
            b.position = version(1).position;
            b.strip = true;
            b.paper_open = true;
            assert!(b.change_study(Command::Start, paper, true));
            assert!(!b.paper_open);
            for dpi in [96, 120, 192] {
                let m = Metrics::new(dpi);
                for (width, height) in [(320,180), (479,232), (480,232), (639,350), (640,880), (1440,880)] {
                    let g = b.geometry(m, m.px(width), m.px(height), false).unwrap();
                    let chrome = scene(&b, g, paper);
                    validate(&chrome);
                    assert_eq!(g.canvas.w, m.px(width));
                    let small = width < 480;
                    let labels = if lines == Lines::Columns { ["Left", "Right"] }
                        else if start.right() { ["Notes", "Keywords"] } else { ["Keywords", "Notes"] };
                    assert_eq!(chrome.cells[0].text, "Done");
                    for (i, label) in labels.into_iter().enumerate() {
                        let c = &chrome.cells[1 + i];
                        assert_eq!(c.text, if small { label.to_string() } else { format!("Hide {}", label.to_lowercase()) });
                        assert_eq!(c.selected, (i == 0) == start.right());
                        assert!(c.rect.w >= m.px(68));
                    }
                    let bounds = if small { [(8,56),(72,68),(144,80),(232,80)] } else { [(8,64),(84,112),(200,112),(324,88)] };
                    for (c, (x, w)) in chrome.cells.iter().zip(bounds) {
                        assert_eq!((c.rect.x, c.rect.w, c.rect.h), (m.px(x), m.px(w), m.px(44)));
                    }
                    assert_eq!(chrome.cells[3].role == Role::Disabled, !b.study.as_ref().unwrap().any_open());
                    let view = Viewport::with_offset(m.page_scale(), -12., -12.).unwrap();
                    let tap = |x| b.study_hit(&chrome, view, ViewSample { x, y: f64::from(g.canvas.y + 1), pressure: 0.5 }).unwrap();
                    let hit = tap(1.);
                    assert_eq!(hit, tap(f64::from(g.canvas.w - 1)));
                    assert!(b.study_reveal(&chrome, view, hit) == Some(Act::Study(Command::Toggle(-1))));
                    assert!(b.study_reveal(&chrome, view, usize::MAX).is_none());
                    if dpi == 96 && width == 320 {
                        assert!(b.change_study(Command::Toggle(-1), paper, true));
                    } else { assert!(b.study.as_ref().unwrap().any_open()); }
                }
            }
            assert!(b.change_study(Command::Toggle(-1), paper, true));
            assert!(!b.study.as_ref().unwrap().any_open());
            assert!(b.change_study(Command::Toggle(4), paper, true));
            assert!(b.change_study(Command::Hide(start.right()), paper, true));
            assert!(!b.study.as_ref().unwrap().any_open());
            assert!(b.change_study(Command::Toggle(5), paper, true));
            assert!(b.change_study(Command::CoverAll, paper, true));
            assert!(!b.change_study(Command::CoverAll, paper, true));
            assert!(b.change_study(Command::Done, paper, true));
            assert!(b.strip && b.paper_open && !b.studying());
        }
    }
}

#[test]
fn study_rejects_stale_preview_export_and_edit_commands_until_explicit_exit() {
    let paper = Look { lines: Lines::Keywords, ..Look::default() };
    let mut b = Browser::default();
    let v = version(1);
    b.follow(v.clone(), true);
    let m = Metrics::new(96);
    let g = b.geometry(m, 1200, 800, false).unwrap();
    let ordinary = scene(&b, g, paper);
    let mut pdf = PdfExport::default();
    let mut life = Life::new(Scope { session: 11, library: 22, page: 33, activation: 1 },
        Viewport::new(1., 0.).unwrap(), crate::pump_tests::Fake::default());
    let tag = PaintTag { generation: life.desired().unwrap(), raster: 1 };
    life.show(tag.generation);
    let hit = PaintHit { tag, index: 0, ok: None, restore: None, lost: 0, export: true };
    pdf.request(&mut life, &mut b, hit, Act::OpenExport, |_| panic!("no dialog"));
    assert!(!pdf.idle_for_study());
    assert!(!b.change_study(Command::Start, paper, pdf.idle_for_study()));
    // Even an inconsistent pending command cannot advance after a mode switch.
    assert!(b.change_study(Command::Start, paper, true));
    let layout = crate::pdf_export::PickerLayout::checked(Some(g), Some(&ordinary), false, false, false, false);
    assert!(layout.is_some());
    assert!(!pdf.ready_to_show(&mut life, &b, layout, true));
    pdf.advance(&mut life, &mut b, Some(g), |_, _| panic!("no export"));
    assert!(pdf.idle_for_study());
    assert!(b.studying() && !b.can_open_export(false));
    assert!(!b.displayed_pdf(&Act::ExportPdf(None), g, &v, pdf.mode));
    assert!(b.pdf_target(&Act::ExportPdf(None), g, &v, pdf.mode).is_none());
    let study_g = b.geometry(m, 1200, 800, false).unwrap();
    let active = scene(&b, study_g, paper);
    assert!(active.cells.iter().all(|c| c.preview.is_none() && matches!(c.action, None | Some(Act::Study(_)))));
    assert!(active.cells.iter().any(|c| c.text == FIRST_HINT));
    let tap = ViewSample { x: 5., y: f64::from(study_g.canvas.y) + 10., pressure: 0.5 };
    let index = b.study_hit(&active, life.viewport(), tap).unwrap();
    let row_hit = PaintHit { index, export: false, ..hit };
    assert!(b.stage_command(&active, row_hit, &mut life) == Some(Act::Study(Command::Toggle(0))));
    assert!(b.stage_command(&active, PaintHit { export: true, ..row_hit }, &mut life).is_none());
    for (index, c) in ordinary.cells.iter().enumerate() {
        if c.action.as_ref().is_some_and(|a| a.pdf_intent() || matches!(a, Act::Overview | Act::Paper)) {
            assert!(b.control_hit(&ordinary, index, tag).is_none());
        }
    }
    assert!(b.study_blocked());
    assert!(scene(&b, study_g, paper).cells.iter().any(|c| c.text == "Tap Done first"));
    for action in [Act::OpenExport, Act::ExportPdf(None), Act::SetPdfMode(pdf.mode), Act::Overview,
        Act::SavePicture { chooser: false, revision: v.revision }, Act::SavePicture { chooser: true, revision: v.revision },
        Act::Sheet(0, 1), Act::Paper, Act::History(History::SwitchStart(96)), Act::History(History::Undo),
        Act::History(History::Redo), Act::PasteInk, Act::CopyInk, Act::CutInk, Act::DeleteInk, Act::Pen(1), Act::Eraser]
    {
        assert!(!b.study_allows(&action));
        assert!(b.route_at(g, action.clone(), false, None).is_none());
        if action.pdf_intent() {
            pdf.request(&mut life, &mut b, hit, action, |_| panic!("no dialog"));
            assert!(pdf.idle_for_study());
        }
        assert!(b.studying() && !b.overview.open && !b.paper_open);
    }
    let proof = paint::PanelPaint::default();
    proof.presented_commands(&active, || 1000);
    assert!(proof.study_visible());
    assert!(b.change_study(Command::Done, paper, true));
    assert!(b.can_open_export(false));
    assert!(proof.study_visible()); // not writable yet
    proof.presented_commands(&ordinary, || 2000);
    assert!(!proof.study_visible() && !proof.editor_ready(1999, 2500));
    assert!(proof.editor_ready(2200, 2500));
    assert!(b.change_study(Command::Start, paper, true));
    assert!(b.change_study(Command::Toggle(7), paper, true));
    b.follow(version(2), true);
    assert!(!b.studying());
    assert!(b.study_reveal(&active, life.viewport(), active.cells.len()).is_none());
}

#[test]
fn study_frame_loss_revokes_taps_but_idle_done_can_leave_without_a_front() {
    let mut b = Browser::default();
    b.follow(version(1), true);
    let paper = Look { lines: Lines::Columns, ..Look::default() };
    let mut life = Life::new(Scope { session: 1, library: 1, page: 1, activation: 1 },
        Viewport::new(1., 0.).unwrap(), crate::pump_tests::Fake::default());
    let proof = paint::PanelPaint::default();
    let present = |scene: &Chrome, tag: PaintTag, at| {
        let g = scene.geometry;
        let area = crate::guide_paint::PaintRect { left: 0, top: 0, right: g.client().w, bottom: g.client().h };
        assert_eq!(proof.painted(paint::Damage::new(area, g, true), Some(tag)), Some(tag));
        proof.presented_commands(scene, || at);
        crate::demo_lifecycle::PaintProbe { receipt: Some(tag), front: Some(tag), damaged: false }
    };
    let m = Metrics::new(96);
    assert!(b.change_study(Command::Start, paper, true));
    assert!(b.change_study(Command::Toggle(0), paper, true));
    let active = scene(&b, b.geometry(m, 1200, 800, false).unwrap(), paper);
    let old = PaintTag { generation: life.desired().unwrap(), raster: 1 };
    let probe = present(&active, old, 1000);
    life.show(old.generation);
    assert!(proof.permits(probe, old, life.shown()) && life.can_toggle_panel(old));

    // frame_failure retires the generation, then hide withdraws and clears paint proof.
    life.resize_or_presentation_lost();
    proof.withdraw();
    proof.clear();
    assert!(life.shown().is_none() && proof.get().is_none());
    assert!(!proof.permits(probe, old, life.shown()) && !life.can_toggle_panel(old));
    assert!(b.study.as_ref().unwrap().any_open() && proof.study_visible());
    assert!(b.can_change(&mut life) && life.selection.is_none());
    assert!(b.change_study(Command::Done, paper, true));
    life.retire_frame();
    assert!(!b.studying() && proof.study_visible());

    let ordinary = scene(&b, b.geometry(m, 1200, 800, false).unwrap(), paper);
    let next = PaintTag { generation: life.desired().unwrap(), raster: 2 };
    let fresh = present(&ordinary, next, 2000);
    life.show(next.generation);
    assert!(proof.permits(fresh, next, life.shown()) && life.can_toggle_panel(next));
    assert!(!proof.study_visible() && !life.can_toggle_panel(old));
    // Delivery after the guard expires must not rescue a Down queued behind Study.
    assert!(!proof.editor_ready(1999, 2500));
    assert!(!proof.editor_ready(2199, 2500));
    assert!(proof.editor_ready(2200, 2500));
}

#[test]
fn study_controls_only_never_reuses_the_front_or_reveals_a_line() {
    let mut b = Browser::default();
    b.follow(version(1), true);
    let paper = Look { lines: Lines::Keywords, ..Look::default() };
    assert!(b.change_study(Command::Start, paper, true));
    let g = b.geometry(Metrics::new(96), 320, 180, false).unwrap();
    let view = Viewport::new(1., 0.).unwrap();
    let tap = ViewSample { x: 5., y: f64::from(g.canvas.y + 1), pressure: 0.5 };
    let index = b.study_hit(&scene(&b, g, paper), view, tap).unwrap();
    let proof = paint::PanelPaint::default();
    for unavailable in [None, Some("Page unavailable")] {
        let controls = b.scene(g, ExportMode::A4, None, Look::default(),
            Default::default(), Default::default(), None, 0, unavailable);
        assert!(!controls.has_bitmap);
        assert!(!controls.retain_bitmap(false, Some(g)));
        assert!(b.study_hit(&controls, view, tap).is_none());
        assert!(b.study_reveal(&controls, view, index).is_none());
        proof.presented_commands(&controls, || 1000);
        assert!(proof.study_visible() && !b.can_open_export(false));
    }
    let fresh = scene(&b, g, paper);
    assert!(fresh.has_bitmap && b.study_hit(&fresh, view, tap) == Some(index));
    assert!(fresh.cells[0].action == Some(Act::Study(Command::Done)));
    assert!(b.change_study(Command::Done, paper, true));
    assert!(proof.study_visible()); // no ordinary controls presented yet
}

#[test]
fn study_rejects_an_old_activation_and_keeps_only_the_counted_loss_hit() {
    let mut b = Browser::default();
    let paper = Look { lines: Lines::Columns, ..Look::default() };
    let mut v = version(1);
    b.follow(v.clone(), true);
    b.overview.open = true;
    assert!(!b.change_study(Command::Start, paper, true));
    assert!(b.overview.open);
    b.overview.open = false;
    assert!(b.change_study(Command::Start, paper, true));
    let g = b.geometry(Metrics::new(96), 320, 180, false).unwrap();
    let view = Viewport::new(1., 0.).unwrap();
    let tap = ViewSample { x: 1., y: f64::from(g.canvas.y + 1), pressure: 0.5 };
    let old = scene(&b, g, paper);
    let index = b.study_hit(&old, view, tap).unwrap();
    v.scope.activation += 1;
    b.follow(v, true);
    assert!(b.change_study(Command::Start, paper, true));
    assert!(b.study_hit(&old, view, tap).is_none());
    assert!(b.study_reveal(&old, view, index).is_none());
    assert!(b.study_hit(&scene(&b, g, paper), view, tap).is_some());

    let loss = b.scene(g, ExportMode::A4, Some(&fixture().pens), paper,
        Default::default(), Default::default(), None, 3, None);
    assert_eq!(loss.cells.len(), 1);
    assert!(b.control_hit(&loss, 0, PaintTag { generation: 1, raster: 2 }).is_none());
    assert!(loss.cells[0].action == Some(Act::Acknowledge(3)));
    assert!(b.study_hit(&loss, view, tap).is_none());
    assert!(b.study_reveal(&loss, view, loss.cells.len()).is_none());
    assert!(b.studying());
}

#[test]
fn study_loss_needs_a_settled_target_and_its_published_ok_without_leaving_study() {
    let mut life = crate::pump_tests::refused_lifts(3, crate::demo_bitmap::Error::WorkLimit);
    let scope = life.scope().unwrap();
    let mut v = version(scope.page as Id);
    v.scope.opening = scope.session;
    v.scope.activation = scope.activation;
    let mut b = Browser::default();
    b.follow(v, true);
    let paper = Look { lines: Lines::Columns, ..Look::default() };
    assert!(b.change_study(Command::Start, paper, true));
    let g = b.geometry(Metrics::new(96), 320, 180, false).unwrap();
    let tag = PaintTag { generation: life.desired().unwrap(), raster: 2 };
    life.show(tag.generation);
    let mut loss = b.scene(g, ExportMode::A4, Some(&fixture().pens), paper,
        life.eraser, life.lasso, None, life.lost_strokes(), None);
    assert!(b.control_hit(&loss, 0, tag).is_none());
    b.bind_loss(&mut loss, &life);
    let proposal = b.control_hit(&loss, 0, tag).unwrap();
    let (target, serial) = proposal.ok.unwrap();
    assert_eq!(Some(target.id), life.settled_loss());
    assert_eq!(serial, 0);
    assert!(!life.ok_current(proposal));
    let proof = paint::PanelPaint::default();
    assert!(proof.published_ok(&loss, proposal, 300, 305).is_none());
    assert_eq!(proof.painted(crate::demo_ui::tests::repaint(g, None), Some(tag)), Some(tag));
    proof.presented_commands(&loss, || 100);
    assert!(proof.published_ok(&loss, proposal, 299, 305).is_none());
    let hit = proof.published_ok(&loss, proposal, 300, 305).unwrap();
    assert_eq!(hit.lost, 3);
    assert!(!hit.export && hit.restore.is_none());
    assert!(proof.study_visible() && life.ok_current(hit));
    // As in tap_ok, exercise the pure proof path. Fake has no live library version.
    assert!(!b.live_ok_version(&mut life));
    life.pump_before(Default::default());
    life.stage_touch_control(hit);
    let proved = life.finish_control(Some(tag)).unwrap();
    let probe = crate::demo_lifecycle::PaintProbe { front: Some(tag), ..Default::default() };
    assert!(b.finish_ok(&mut life, &loss, &proof, probe, proved, 301, 305));
    assert!(!b.finish_ok(&mut life, &loss, &proof, probe, proved, 301, 305));
    life.pump_after(Default::default());
    assert!(!life.loss_needs_ack() && b.studying() && proof.study_visible());
}

#[test]
fn study_single_finger_tap_does_not_consume_a_pan_pinch_or_resting_hand() {
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase::*};
    let hit = PaintHit { tag: PaintTag { generation: 1, raster: 1 }, index: 6, ok: None, restore: None, lost: 0, export: false };
    for scale in [1., 2.] {
        let mut nav = Navigation::default();
        let mut limits = Limits::new(480, 600, scale);
        limits.slop = scale * 8.;
        let view = Viewport::with_offset(scale, 40., 100.).unwrap();
        let event = |n: &mut Navigation, id, phase, x, hit| n.touch(
            Touch { id, phase, point: Point { x, y: 120. }, finger: true, time: 1000 },
            view, limits, true, Some(hit), false);
        assert_eq!(event(&mut nav, 1, Down, 100., hit), None);
        assert_eq!(event(&mut nav, 1, Up, 100. + limits.slop - 1., hit), Some(hit));
        event(&mut nav, 1, Down, 100., hit);
        assert_eq!(event(&mut nav, 1, Up, 100. + limits.slop, hit), None);
        event(&mut nav, 1, Down, 100., hit);
        assert_eq!(event(&mut nav, 1, Up, 100., PaintHit { index: 7, ..hit }), None);
        event(&mut nav, 1, Down, 100., hit);
        event(&mut nav, 1, Move, 70., hit);
        assert!(nav.target.is_some());
        assert_eq!(event(&mut nav, 1, Up, 100., hit), None);
        nav.cancel();
        event(&mut nav, 1, Down, 100., hit);
        event(&mut nav, 2, Down, 200., hit);
        event(&mut nav, 2, Move, 240., hit);
        assert!(nav.target.is_some_and(|v| v.scale() > view.scale()));
        assert_eq!(event(&mut nav, 2, Up, 200., hit), None);
        assert_eq!(event(&mut nav, 1, Up, 100., hit), None);
        nav.pen_near(3, 999);
        event(&mut nav, 1, Down, 100., hit);
        assert_eq!(event(&mut nav, 1, Up, 100., hit), None);
    }
}

#[test]
fn study_no_ink_for_tip_mouse_barrel_eraser_or_drag_and_no_entry_over_ink() {
    use crate::demo_lifecycle::{After, Before, Device, Kind, Packet, Surface};
    use crate::tool::PenButtons;
    let point = |x| ViewSample { x, y: 120., pressure: 0.5 };
    for device in [Device::Mouse, Device::Pen { id: 8, native_device: 90 }] {
        for (barrel, eraser, distance, tap) in [(false, false, 15., true), (true, false, 0., false),
            (false, true, 0., false), (false, false, 16., false)] {
            let mut life = Life::new(Scope { session: 11, library: 22, page: 33, activation: 1 },
                Viewport::new(2., 0.).unwrap(), crate::pump_tests::Fake::default());
            let tag = PaintTag { generation: life.desired().unwrap(), raster: 1 };
            life.show(tag.generation);
            life.pixels_per_dip = 2.;
            let hit = PaintHit { tag, index: 5, ok: None, restore: None, lost: 0, export: false };
            let packet = |kind, time: u32, x| Packet { device, kind, queued_ms: time, input_ms: time,
                counter: u64::from(time), frame: time, point: Some(point(x)), buttons: PenButtons { barrel, eraser },
                verified_start: true, captured_mouse: device == Device::Mouse };
            life.pump_before(Before::default());
            life.packet_on(packet(Kind::Down, 1, 120.), Surface::Controls(Some(hit)));
            life.pump_after(After::default());
            life.pump_before(Before::default());
            let close = life.study_tap(point(120. + distance));
            life.packet_on(packet(Kind::Up, 2, 120. + distance), Surface::Controls(close.then_some(hit)));
            assert_eq!(life.finish_control(Some(tag)), tap.then_some(hit));
            life.pump_after(After::default());
            assert!(life.pending().is_none() && life.preview().is_none() && life.bound().is_none());
            assert_eq!(life.edit_cut(), 0);
            if !barrel && !eraser {
                life.pump_before(Before::default());
                life.packet_on(packet(Kind::Down, 3, 120.), Surface::Canvas);
                life.pump_after(After::default());
                assert!(life.preview().is_some());
                assert!(!life.can_toggle_panel(tag));
                assert!(!Browser::default().can_change(&mut life));
                assert!(life.preview().is_some());
            }
        }
    }
}

#[test]
fn study_compact_labels_keep_their_full_words_with_a_synthetic_eight_dip_advance() {
    use painter::{Align, Cache, Rgb, Surface};
    struct Labels(Metrics, usize);
    impl Surface for Labels {
        fn fill(&mut self, _: Box2, _: Rgb) -> Result<(), ()> { Ok(()) }
        fn patch(&mut self, _: Box2, _: &[u8]) -> Result<(), ()> { Ok(()) }
        fn label(&mut self, r: Box2, text: &str, _: Rgb, size: i32, weight: i32, _: Align) -> Result<(), ()> {
            assert_eq!(size, 14);
            let m = self.0;
            assert_eq!(painter::fit_name(text, r.w, |s| self.advance_at(s, m, size))?, text);
            if text == "Keywords" { self.1 += 1; }
            if text == "Done" { assert_eq!(weight, 600); }
            Ok(())
        }
    }
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        for (lines, start) in [
            (Lines::Keywords, WritingStart::LEFT), (Lines::Keywords, WritingStart::RIGHT),
            (Lines::Columns, WritingStart::LEFT), (Lines::Columns, WritingStart::RIGHT),
        ] {
            let mut b = Browser::default();
            let paper = Look { lines, start, ..Look::default() };
            assert!(b.change_study(Command::Start, paper, true));
            let mut labels = Labels(m, 0);
            for right in [!start.right(), start.right()] {
                if right == start.right() { assert!(b.change_study(Command::Hide(right), paper, true)); }
                let expected = if lines == Lines::Keywords {
                    if right == start.right() { "Keywords hidden. Tap a line to see it" }
                    else { "Notes hidden. Tap a line to see it" }
                } else if right { "Right hidden. Tap a line to see it" }
                else { "Left hidden. Tap a line to see it" };
                for width in [320, 479, 480] {
                    let g = b.geometry(m, m.px(width), m.px(180), false).unwrap();
                    let shown = scene(&b, g, paper);
                    let hint = shown.cells.last().unwrap();
                    assert_eq!(hint.text, if width < 480 { expected } else { FIRST_HINT });
                    assert!(hint.action.is_none());
                    shown.draw(&mut labels, &mut Cache::default()).unwrap();
                }
            }
            assert_eq!(labels.1, if lines == Lines::Keywords { 4 } else { 0 });
            assert!(b.change_study(Command::Toggle(0), paper, true));
            for width in [320, 479, 480, 639, 640] {
                let g = b.geometry(m, m.px(width), m.px(180), false).unwrap();
                let shown = scene(&b, g, paper);
                assert!(shown.cells.iter().any(|c| c.text == "Tap again to cover it"));
                shown.draw(&mut labels, &mut Cache::default()).unwrap();
            }
            assert!(b.study_blocked());
            let g = b.geometry(m, m.px(320), m.px(180), false).unwrap();
            assert_eq!(scene(&b, g, paper).cells.last().unwrap().text, "Tap Done first");
        }
    }
}

#[test]
fn study_crossed_copy_cannot_arm_a_line_but_keeps_buttons_and_pan() {
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase::*};
    let mut b = Browser::default();
    let paper = Look { lines: Lines::Columns, spacing: 24., ..Look::default() };
    assert!(b.change_study(Command::Start, paper, true));
    let g = b.geometry(Metrics::new(96), 640, 480, false).unwrap();
    let scene = scene(&b, g, paper);
    let view = Viewport::new(1., 96.).unwrap();
    let point = ViewSample { x: 120., y: f64::from(g.canvas.y) + 60., pressure: 0.5 };
    let tag = PaintTag { generation: 1, raster: 2 };
    let line = |crossed| b.study_line_hit(&scene, view, point, crossed).map(|index|
        PaintHit { tag, index, ok: None, restore: None, lost: 0, export: false });
    assert!(line(true).is_none() && line(false).is_some());
    let done = b.control_hit(&scene, 0, tag).unwrap();
    let mut nav = Navigation::default();
    let mut send = |phase, y, page, hit| nav.touch_on(
        Touch { id: 1, phase, point: Point { x: 120., y }, finger: true, time: 100 },
        view, Limits::new(640, 436, 1.), page, hit, false, !page);
    assert_eq!(send(Down, 60., true, line(true)), None);
    assert_eq!(send(Up, 60., true, line(false)), None);
    assert_eq!(send(Down, 20., false, Some(done)), None);
    assert_eq!(send(Up, 20., false, Some(done)), Some(done));
    assert_eq!(send(Down, 60., true, line(true)), None);
    assert_eq!(send(Move, 20., true, line(false)), None);
    assert_eq!(send(Up, 20., true, line(false)), None);
    assert!(nav.target.is_some());
}

#[test]
fn study_line_and_button_require_one_ordered_touch_even_across_wrap() {
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase::*};
    for page in [true, false] {
        let hit = PaintHit { tag: PaintTag { generation: 1, raster: 1 }, index: if page { 6 } else { 0 },
            ok: None, restore: None, lost: 0, export: false };
        for (start, middle, end, acts) in [
            (100, Some((Down, 101)), 102, false), (100, None, 99, false),
            (100, Some((Move, 99)), 101, false), (100, Some((Move, 102)), 101, false),
            (0, None, 1 << 31, false), (100, None, 100, true), (u32::MAX, Some((Move, 0)), 1, true),
        ] {
            let mut nav = Navigation::default();
            let mut send = |phase, time| nav.touch_on(
                Touch { id: 1, phase, point: Point { x: 20., y: 20. }, finger: true, time },
                Viewport::new(1., 0.).unwrap(), Limits::new(640, 436, 1.), page, Some(hit), false,
                !page && matches!(phase, Down));
            assert_eq!(send(Down, start), None);
            if let Some((phase, time)) = middle { assert_eq!(send(phase, time), None); }
            assert_eq!(send(Up, end), acts.then_some(hit));
            assert!(!nav.blocks_loss_key());
        }
    }
}

#[test]
fn study_escape_needs_a_clean_dispatch_not_a_front() {
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase::Down};
    let mut life = Life::new(Scope { session: 11, library: 22, page: 33, activation: 1 },
        Viewport::new(1., 0.).unwrap(), crate::pump_tests::Fake::default());
    life.resize_or_presentation_lost();
    life.pump_before(Default::default());
    assert!(life.shown().is_none() && life.study_escape_ready(true, false));
    assert!(!life.study_escape_ready(false, false)); // focus query or pending TLS veto
    for page in [true, false] {
        let mut nav = Navigation::default();
        let hit = PaintHit { tag: PaintTag { generation: 1, raster: 1 }, index: 0,
            ok: None, restore: None, lost: 0, export: false };
        nav.touch_on(Touch { id: 1, phase: Down, point: Point { x: 20., y: 20. }, finger: true, time: 100 },
            life.viewport(), Limits::new(640, 436, 1.), page, Some(hit), false, !page);
        assert!(!life.study_escape_ready(true, nav.blocks_loss_key()));
    }
    life.interrupt_ok(); // geometry_signal drained a touch loss and released the finger
    assert!(!life.study_escape_ready(true, false));
    life.pump_after(Default::default());
    life.pump_before(Default::default());
    assert!(life.study_escape_ready(true, false));
    life.during_dispatch(false, true);
    assert!(!life.study_escape_ready(true, false));
    life.pump_after(Default::default());
    life.pump_before(crate::demo_lifecycle::Before { close: true, ..Default::default() });
    assert!(!life.study_escape_ready(true, false));
}

#[test]
fn vetoed_study_button_blocks_escape_until_lift_without_rearming() {
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase::*};
    let hit = PaintHit { tag: PaintTag { generation: 1, raster: 1 }, index: 0,
        ok: None, restore: None, lost: 0, export: false };
    let view = Viewport::new(1., 0.).unwrap();
    let send = |nav: &mut Navigation, phase, time, x, target| nav.touch_on(
        Touch { id: 1, phase, point: Point { x, y: 20. }, finger: true, time },
        view, Limits::new(640, 436, 1.), false, target, false, matches!(phase, Down));
    for (phase, time, x, target) in [
        (Move, 101, 40., Some(hit)), (Move, 101, 20., None),
        (Move, 101, 20., Some(PaintHit { index: 1, ..hit })),
        (Move, 99, 20., Some(hit)), (Down, 101, 20., Some(hit)),
    ] {
        let mut nav = Navigation::default();
        let mut life = Life::new(Scope { session: 11, library: 22, page: 33, activation: 1 },
            view, crate::pump_tests::Fake::default());
        assert_eq!(send(&mut nav, Down, 100, 20., Some(hit)), None);
        assert_eq!(send(&mut nav, phase, time, x, target), None);
        life.pump_before(Default::default());
        assert!(!life.study_escape_ready(true, nav.blocks_loss_key()));
        life.pump_after(Default::default());
        assert_eq!(send(&mut nav, Move, 102, 20., Some(hit)), None);
        assert_eq!(send(&mut nav, Down, 103, 20., Some(hit)), None);
        assert!(nav.knows(1) && nav.holding_control() && !nav.active());
        assert_eq!(send(&mut nav, Up, 104, 20., Some(hit)), None);
        life.pump_before(Default::default());
        assert!(life.shown().is_none() && life.study_escape_ready(true, nav.blocks_loss_key()));
        life.pump_after(Default::default());
    }
}

#[test]
fn interrupted_study_buttons_release_individually_and_never_join_a_pan() {
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase::*};
    let hit = PaintHit { tag: PaintTag { generation: 1, raster: 1 }, index: 0,
        ok: None, restore: None, lost: 0, export: false };
    let send = |nav: &mut Navigation, id, phase, page, y| nav.touch_on(
        Touch { id, phase, point: Point { x: 20., y }, finger: true, time: 100 },
        Viewport::new(1., 0.).unwrap(), Limits::new(640, 436, 1.), page, Some(hit), false,
        !page && matches!(phase, Down));
    for (first, last) in [(1, 2), (2, 1)] {
        let mut nav = Navigation::default();
        assert_eq!(send(&mut nav, 1, Down, false, 20.), None);
        assert_eq!(send(&mut nav, 2, Down, false, 20.), None);
        nav.capture_lost(3);
        assert!(nav.knows(1) && nav.knows(2));
        nav.capture_lost(first);
        assert!(!nav.knows(first) && nav.knows(last) && nav.blocks_loss_key());
        assert_eq!(send(&mut nav, last, Cancel, false, 20.), None);
        assert!(!nav.blocks_loss_key());
        assert_eq!(send(&mut nav, last, Up, false, 20.), None);
        assert_eq!(send(&mut nav, last, Down, false, 20.), None);
        assert_eq!(send(&mut nav, last, Up, false, 20.), Some(hit));
    }
    for page_first in [true, false] {
        let mut nav = Navigation::default();
        for page in [page_first, !page_first] {
            assert_eq!(send(&mut nav, if page { 1 } else { 2 }, Down, page, 80.), None);
        }
        assert_eq!(send(&mut nav, 1, Move, true, 20.), None);
        assert!(nav.target.is_some() && nav.active() && nav.holding_control());
        nav.capture_lost(1);
        assert!(!nav.active() && nav.target.is_none() && nav.knows(2) && nav.blocks_loss_key());
        nav.focus_lost();
        assert!(!nav.blocks_loss_key());
        assert_eq!(send(&mut nav, 2, Up, false, 80.), None);
    }
}

#[test]
fn blocked_study_shortcut_cannot_clear_a_held_button_before_escape() {
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase::*};
    let mut b = Browser::default();
    let paper = Look { lines: Lines::Columns, ..Look::default() };
    assert!(b.change_study(Command::Start, paper, true));
    let view = Viewport::new(1., 0.).unwrap();
    let mut life = Life::new(Scope { session: 11, library: 22, page: 33, activation: 1 },
        view, crate::pump_tests::Fake::default());
    let mut nav = Navigation::default();
    let hit = PaintHit { tag: PaintTag { generation: 1, raster: 1 }, index: 0,
        ok: None, restore: None, lost: 0, export: false };
    let send = |nav: &mut Navigation, phase, time, x| nav.touch_on(
        Touch { id: 1, phase, point: Point { x, y: 20. }, finger: true, time },
        view, Limits::new(640, 436, 1.), false, Some(hit), false, matches!(phase, Down));
    assert_eq!(send(&mut nav, Down, 100, 20.), None);
    assert_eq!(send(&mut nav, Move, 101, 40.), None);

    // First blocked Ctrl+Z: changing the hint would request a chrome redraw.
    life.pump_before(Default::default());
    assert!(b.can_change(&mut life) && b.study_hint == FIRST_HINT);
    assert!(!b.study_shortcut_hint(&nav));
    assert_eq!(b.study_hint, FIRST_HINT);
    life.pump_after(Default::default());
    life.pump_before(Default::default());
    assert!(!life.study_escape_ready(true, nav.blocks_loss_key()));
    life.pump_after(Default::default());

    assert_eq!(send(&mut nav, Up, 102, 20.), None);
    life.pump_before(Default::default());
    assert!(life.shown().is_none() && life.study_escape_ready(true, nav.blocks_loss_key()));
    life.pump_after(Default::default());
    assert!(b.study_shortcut_hint(&nav)); // idle shortcuts can still request the hint
}
