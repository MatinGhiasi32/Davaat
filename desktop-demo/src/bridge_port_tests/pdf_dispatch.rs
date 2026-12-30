//! The real order matters: a proved tap precedes pump_after, dispatch and
//! settlement precede library synchronization. No native input or files.
use super::*;
use crate::demo_lifecycle::{PaintHit, Surface as HitSurface};
use crate::demo_ui::paint::Damage;
use crate::guide_paint::PaintRect;
use crate::pdf_export::{modal::Gate, Change, Destination, Dialog, PdfExport, Phase, PickerLayout};

fn picker_layout(scene: &Chrome) -> Option<PickerLayout> {
    let layout = PickerLayout::checked(Some(scene.geometry), Some(scene), false, false, false, false);
    assert!(layout.is_some());
    layout
}

fn proof(scene: &Chrome, tag: PaintTag) -> PanelPaint {
    let p = PanelPaint::default();
    let g = scene.geometry;
    let area = PaintRect { left: 0, top: 0, right: g.client().w, bottom: g.client().h };
    assert_eq!(p.painted(Damage::new(area, g, true), Some(tag)), Some(tag));
    p.presented_commands(scene, || 100);
    p
}

fn hit(d: &Desk, scene: &Chrome, tag: PaintTag, name: &str) -> PaintHit {
    let p = proof(scene, tag);
    let r = find(scene, name).rect;
    let at = |down| p.command_hit(scene, (r.x + r.w / 2).into(), (r.y + r.h / 2).into(), Some(down), || 500);
    assert!(at(299).is_none());
    // Re-publishing identical targets must not restart the overlap guard.
    p.presented_commands(scene, || 490);
    let index = at(300).unwrap();
    assert!(p.permits(PaintProbe { front: Some(tag), ..Default::default() }, tag, d.life.shown()));
    d.browser.control_hit(scene, index, tag).expect("painted hit")
}

fn chosen(_: String) -> Result<Dialog, String> {
    let (dialog, send, _) = Dialog::new();
    let path = std::env::temp_dir().join("Documents").join("یادداشت.pdf");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    send.send(Ok(Some(Destination::chosen(path).unwrap()))).unwrap();
    Ok(dialog)
}

fn dispatch(d: &mut Desk, scene: &Chrome, hit: PaintHit, pdf: &mut PdfExport) {
    dispatch_with(d, scene, hit, pdf, chosen);
}

fn dispatch_with(
    d: &mut Desk,
    scene: &Chrome,
    hit: PaintHit,
    pdf: &mut PdfExport,
    pick: impl FnOnce(String) -> Result<Dialog, String>,
) {
    assert!(d.life.idle_for_capture(HitSurface::Controls(Some(hit))));
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase};
    let mut nav = Navigation::default();
    let r = scene.cells[hit.index].rect;
    let touch = |phase, time| Touch {
        id: 8,
        phase,
        point: Point { x: (r.x + 2).into(), y: (r.y + 2).into() },
        finger: true,
        time,
    };
    let limits = Limits::new(96, 96, 1.0);
    d.life.pump_before(Before::default());
    assert!(nav.touch(touch(TouchPhase::Down, 300), d.life.viewport(), limits, false, Some(hit), false).is_none());
    d.life.pump_after(After::default());
    assert!(nav.holding_export() && nav.holding_control());
    d.life.pump_before(Before::default());
    let hit = nav.touch(touch(TouchPhase::Up, 350), d.life.viewport(), limits, false, Some(hit), false).unwrap();
    assert!(!nav.holding_control());
    d.life.stage_touch_control(hit);
    let hit = d.life.finish_control(Some(hit.tag)).expect("single proved Up");
    let action = d.browser.stage_command(scene, hit, d.life).expect("before pump_after");
    d.life.pump_after(After { maintenance: true, ..Default::default() });
    d.life.finish_eraser();
    d.life.finish_lasso(1.0);
    assert!(hit.export);
    pdf.request(d.life, &mut d.browser, hit, action, pick);
}

fn labels(scene: &Chrome) -> Vec<String> {
    let mut surface = Labels::default();
    scene.draw(&mut surface, &mut Cache::default()).unwrap();
    surface.0.into_iter().map(|(s, ..)| s).collect()
}

fn no_save(_: &Destination, _: &[u8]) -> Result<String, String> {
    panic!("unexpected or duplicate PDF")
}
fn done(d: &mut Desk, pdf: &mut PdfExport, g: Geometry) {
    await_result(|| {
        pdf.advance(d.life, &mut d.browser, Some(g), no_save);
        d.browser.receipt.as_ref().filter(|r| r.phase != Phase::Working).map(|_| ())
    });
}

#[test]
fn b28_query_in_flight_must_admit_export_intent() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    for (width, height) in [(1440, 880), (720, 880), (800, 400), (320, 232)] {
        let mut d = Desk::new(&mut life, if height < 530 { 320 } else { width });
        let mut pdf = PdfExport::default();
        let tag = frame(d.life).0;
        paint(d.life, tag, false);
        let entry = export_entry(&mut d, 96, width, height, A4);
        let q = d.browser.query();
        if height < 530 {
            ask_list(d.life, &mut d.browser.list, q);
        } else {
            d.browser.querying_lists =
                d.browser.lists.send_next(|r, q| d.life.transport().try_library_query(r, q)).unwrap();
            assert!(d.browser.querying_lists);
        }
        assert!(d.life.transport().owner_needs_settlement());
        let target = hit(&d, &entry, tag, "Export");
        assert!(!d.life.idle_for_capture(HitSurface::Controls(Some(PaintHit { restore: None, export: false, ..target }))));
        dispatch(&mut d, &entry, target, &mut pdf);
        assert!(matches!(pdf.advance(d.life, &mut d.browser, Some(entry.geometry), no_save), Change::Receipt));
        assert!(d.browser.receipt.as_ref().unwrap().phase == Phase::Working);
        let reply = owner_list_reply(d.life);
        if height < 530 {
            assert!(matches!(
                d.browser.list.receive(q, d.browser.revision, reply),
                crate::demo_lifecycle::control_list::ListReply::Refreshed
            ));
        } else {
            d.browser.querying_lists = false;
            assert!(d.browser.lists.receive(reply).unwrap());
        }
        assert!(matches!(pdf.advance(d.life, &mut d.browser, Some(entry.geometry), no_save), Change::Controls));
        d.scene();
        let menu = fit(&mut d, 96, width, height, false, A4);
        assert!(find(&menu, PAGE).action.is_some() && find(&menu, TAB).action.is_some());
    }
    quit(life, owner);
}

#[test]
fn b28_lift_pending_must_admit_export_intent() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let mut pdf = PdfExport::default();
    d.choose(Act::OpenExport);
    let menu = d.scene();
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let revision = d.browser.revision;
    let target = hit(&d, &menu, tag, PAGE);
    genuine_lift(d.life, 1000);
    assert!(d.life.pending().is_some() && d.life.is_current());
    // Bind before the next owner poll, which may retire the paint proof.
    d.life.begin_dispatch(false, false);
    d.life.stage_touch_control(target);
    let accepted = d.life.finish_control(Some(tag)).expect("intent while lift pending");
    let action = d.browser.stage_command(&menu, accepted, d.life).unwrap();
    d.life.pump_after(After::default());
    pdf.request(d.life, &mut d.browser, accepted, action, chosen);
    assert!(pdf.ready_to_show(d.life, &d.browser, picker_layout(&menu), true));
    let g = Some(menu.geometry);
    assert!(matches!(pdf.advance(d.life, &mut d.browser, g, no_save), Change::Receipt));
    assert!(labels(&d.current_scene()).contains(&"Making the PDF…".into()));
    settle(d.life);
    assert_eq!(revision, d.life.transport().library_version().unwrap().revision);
    let (fresh, ink, _) = frame(d.life);
    assert_eq!(ink.len(), 1);
    paint(d.life, fresh, false);
    let (_, plan) = await_result(|| d.life.transport().pdf_page(fresh.generation).ok());
    let expected = nightink::export_pdf::encode_pdf(&plan).unwrap();
    pdf.advance(d.life, &mut d.browser, g, move |_, bytes| {
        assert_eq!(bytes, expected);
        Ok("Ink 2026-12-27 17-22-05.pdf".into())
    });
    done(&mut d, &mut pdf, menu.geometry);
    assert_eq!(d.browser.receipt.unwrap().phase, Phase::Done);
    quit(life, owner);
}

#[test]
fn b28_result_visible_in_the_chooser() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let mut pdf = PdfExport::default();
    d.choose(Act::OpenExport);
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    await_result(|| d.life.transport().pdf_page(tag.generation).ok());
    for (outcome, expected) in
        [(Ok("یادداشت.pdf".into()), "PDF saved"), (Err("Cannot create PDF: disk full".into()), "Not exported")]
    {
        let scene = d.scene();
        let target = hit(&d, &scene, tag, PAGE);
        dispatch(&mut d, &scene, target, &mut pdf);
        pdf.advance(d.life, &mut d.browser, Some(scene.geometry), move |_, bytes| {
            assert!(bytes.starts_with(b"%PDF-"));
            outcome
        });
        let working = d.current_scene();
        assert_eq!(working.geometry, scene.geometry);
        assert!(labels(&working).contains(&"Making the PDF…".into()));
        for name in [PAGE, TAB, BOOK] {
            assert!(find(&working, name).action.is_none());
        }
        done(&mut d, &mut pdf, scene.geometry);
        let result = d.current_scene();
        let text = labels(&result);
        assert!(text.contains(&expected.into()), "title only: {}", pdf.title());
        if expected == "PDF saved" {
            for label in ["یادداشت.pdf", "in Documents"] {
                assert!(text.contains(&label.into()));
            }
        } else {
            assert!(!text.iter().any(|label| label.contains("disk full")));
        }
        let p = proof(&scene, tag);
        for (old, new) in [(&scene, &working), (&working, &result)] {
            let regions = old.repairs(new, None, None).unwrap();
            assert_eq!(regions, [scene.geometry.panel]);
            assert!(p.present_repairs(new, &regions, |_| true, || 1000));
            assert_eq!(p.get(), Some(tag));
            assert!(d.life.can_toggle_panel(tag));
        }
    }
    quit(life, owner);
}

#[test]
fn b28_save_as_focus_cancel_failure_close_and_first_contact() {
    use std::sync::atomic::Ordering;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let mut pdf = PdfExport::default();
    d.choose(Act::OpenExport);
    let menu = d.scene();
    let g = Some(menu.geometry);
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let target = hit(&d, &menu, tag, PAGE);
    for result in ["cancel", "shutdown", "failure", "save"] {
        let before = d.current_scene();
        let (dialog, send, close) = Dialog::new();
        dispatch_with(&mut d, &before, target, &mut pdf, |suggestion| {
            assert!(suggestion.ends_with(".pdf"));
            Ok(dialog)
        });
        assert!(pdf.picking());
        // A nested focus/cancel-mode notification after a completed Up is
        // not an interrupted stroke. Pump the owner while the dialog is open.
        d.life.pump_before(Before { lost: true, close: false, presented: None });
        d.life.pump_after(After { maintenance: true, ..Default::default() });
        assert_eq!(d.life.lost_strokes(), 0);
        assert!(matches!(pdf.advance(d.life, &mut d.browser, g, no_save), Change::None));
        assert!(pdf.picking());
        assert!(!close.load(Ordering::Acquire));
        if result != "save" {
            assert!(before == d.current_scene());
        }
        pdf.request(d.life, &mut d.browser, target, menu.command(target.index).unwrap(), |_| {
            panic!("second dialog")
        });
        let path = t.0.join("chosen.pdf");
        let answer = match result {
            "cancel" => Ok(None),
            "failure" => Err("Save As failed: private diagnostic".into()),
            _ => Ok(Some(Destination::chosen(path.clone()).unwrap())),
        };
        if result == "shutdown" {
            pdf.cancel_dialog();
            assert!(close.load(Ordering::Acquire));
        }
        send.send(answer).unwrap();
        let changed = pdf.advance(d.life, &mut d.browser, g, Destination::save);
        assert!(!pdf.picking());
        match result {
            "cancel" | "shutdown" => {
                assert!(matches!(changed, Change::None));
                assert!(before == d.current_scene());
                assert!(!path.exists());
            }
            "failure" => {
                assert!(matches!(changed, Change::Receipt));
                assert!(labels(&d.current_scene()).contains(&"Not exported".to_owned()));
                assert!(!d.browser.receipt.as_ref().unwrap().detail.contains("diagnostic"));
                assert!(!path.exists());
            }
            "save" => {
                done(&mut d, &mut pdf, menu.geometry);
                assert!(std::fs::read(&path).unwrap().starts_with(b"%PDF-"));
                assert_eq!(d.browser.receipt.as_ref().unwrap().detail, "chosen.pdf");
                std::fs::remove_file(&path).unwrap();
                let mut gate = Gate::default();
                gate.enabled(false, 500);
                gate.enabled(true, 700);
                for stale in [500, 699] {
                    assert!(gate.blocks(stale, 710));
                }
                assert!(!gate.blocks(700, 710));
                genuine_lift(d.life, 701);
                settle(d.life);
                assert_eq!(frame(d.life).1.len(), 1);
                break;
            }
            _ => unreachable!(),
        }
    }
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let target = hit(&d, &menu, tag, PAGE);
    let (dialog, send, close) = Dialog::new();
    dispatch_with(&mut d, &menu, target, &mut pdf, |_| Ok(dialog));
    d.life.pump_before(Before { close: true, ..Default::default() });
    d.life.pump_after(After::default());
    pdf.advance(d.life, &mut d.browser, g, no_save);
    assert!(close.load(Ordering::Acquire) && !pdf.picking());
    // Even an OK racing with the owner's close is not permission to write.
    assert!(send.send(Ok(Some(Destination::chosen(t.0.join("late.pdf")).unwrap()))).is_err());
    pdf.advance(d.life, &mut d.browser, g, no_save);
    assert!(!pdf.picking());
    assert!(!t.0.join("late.pdf").exists());
    quit(life, owner);
}

#[test]
fn b28_delayed_plan_is_one_job_or_a_visible_cancellation() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::OpenExport);
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    await_result(|| d.life.transport().pdf_page(tag.generation).ok());
    for case in ["timeout", "revision", "mode", "selection", "retired", "ready"] {
        let mut pdf = PdfExport::default();
        let menu = d.scene();
        let target = hit(&d, &menu, tag, PAGE);
        let g = Some(menu.geometry);
        d.life.transport().defer_pdf_plan = true;
        dispatch(&mut d, &menu, target, &mut pdf);
        assert!(matches!(pdf.advance(d.life, &mut d.browser, g, no_save), Change::Receipt));
        assert!(matches!(pdf.advance(d.life, &mut d.browser, g, no_save), Change::None));
        pdf.request(d.life, &mut d.browser, target, menu.command(target.index).unwrap(), |_| {
            panic!("duplicate must not open another dialog")
        });
        assert_eq!(d.browser.receipt.as_ref().unwrap().phase, Phase::Working);
        d.life.transport().defer_pdf_plan = false;
        match case {
            "timeout" => pdf.expire_wait(),
            "revision" => d.browser.revision += 1,
            "mode" => pdf.mode = Continuous,
            "selection" => {
                d.life.selection = Some(crate::demo_view::Selection {
                    ids: vec![1],
                    bounds: nightink::model::Rect::EMPTY,
                    has_picture: false,
                })
            }
            "retired" => d.choose(Act::CloseExport),
            _ => {}
        }
        if case == "ready" {
            pdf.advance(d.life, &mut d.browser, g, |_, _| Ok("final.pdf".into()));
            pdf.request(d.life, &mut d.browser, target, menu.command(target.index).unwrap(), |_| {
                panic!("second running export")
            });
            done(&mut d, &mut pdf, menu.geometry);
            assert_eq!(d.browser.receipt.as_ref().unwrap().phase, Phase::Done);
        } else {
            assert!(matches!(pdf.advance(d.life, &mut d.browser, g, no_save), Change::Receipt));
            let receipt = d.browser.receipt.as_ref().unwrap();
            assert!(matches!(receipt.phase, Phase::Failed { .. }), "{case}");
            assert!(!receipt.detail.is_empty());
            if case == "revision" {
                d.browser.revision -= 1;
            }
            if case == "retired" {
                d.choose(Act::OpenExport);
            }
            d.life.selection = None;
        }
    }
    quit(life, owner);
}

#[test]
fn b28_unrelated_real_loss_still_cancels_waiting_export() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::OpenExport);
    let menu = d.scene();
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let mut pdf = PdfExport::default();
    let target = hit(&d, &menu, tag, PAGE);
    dispatch(&mut d, &menu, target, &mut pdf);
    d.life.transport().defer_pdf_plan = true;
    pdf.advance(d.life, &mut d.browser, Some(menu.geometry), no_save);
    packet(d.life, Kind::Down, 1000, 10.0);
    d.life.pump_before(Before { lost: true, ..Default::default() });
    d.life.pump_after(After::default());
    assert_eq!(d.life.lost_strokes(), 1);
    pdf.advance(d.life, &mut d.browser, Some(menu.geometry), no_save);
    assert_eq!(d.browser.receipt.unwrap().phase, Phase::Failed { safe: false });
    d.life.acknowledge_cancel();
    quit(life, owner);
}

fn assert_export(d: &mut Desk, tag: PaintTag, scene: &Chrome, label: &str, pdf: &mut PdfExport, temp: &Temp) {
    let target = hit(d, scene, tag, label);
    let action = scene.command(target.index).unwrap();
    let owner = d.life.transport().library_version().unwrap().clone();
    let root = d.browser.pdf_target(&action, scene.geometry, &owner, pdf.mode).expect("exact command");
    let expected = match root {
        None => {
            let (_, plan) = await_result(|| d.life.transport().pdf_page(tag.generation).ok());
            nightink::export_pdf::encode_pdf(&plan.replan(pdf.mode).unwrap()).unwrap()
        }
        Some(id) => d
            .life
            .transport()
            .pdf_collection(tag.generation, id)
            .unwrap()
            .plan_for(pdf.mode)
            .unwrap()
            .1
            .encode_pdf()
            .unwrap(),
    };
    let path = temp.0.join("chosen by user.pdf");
    dispatch_with(d, scene, target, pdf, |name| {
        assert!(name.ends_with(".pdf"));
        let (dialog, send, _) = Dialog::new();
        send.send(Ok(Some(Destination::chosen(path.clone()).unwrap()))).unwrap();
        Ok(dialog)
    });
    if matches!(action, Act::ExportCurrent(_) | Act::ExportRow(_)) {
        // A read beginning after the bound tap may disable these commands.
        // It never licenses a missing layout or a snapshot at Show time.
        assert!(!d.browser.reading_lists());
        d.browser.querying_lists = true;
        assert!(pdf.ready_to_show(d.life, &d.browser, picker_layout(scene), true));
        let hidden = PickerLayout::checked(Some(scene.geometry), None, false, false, false, false);
        assert!(!pdf.ready_to_show(d.life, &d.browser, hidden, true));
        d.browser.querying_lists = false;
    }
    assert!(matches!(
        pdf.advance(d.life, &mut d.browser, Some(scene.geometry), Destination::save),
        Change::Receipt
    ));
    let working = fit(d, 96, scene.geometry.client().w, scene.geometry.client().h, false, pdf.mode);
    assert_eq!(working.geometry, scene.geometry);
    assert!(labels(&working).contains(&"Making the PDF…".into()));
    done(d, pdf, scene.geometry);
    let after = fit(d, 96, scene.geometry.client().w, scene.geometry.client().h, false, pdf.mode);
    assert!(labels(&after).contains(&"PDF saved".into()), "{}", pdf.title());
    assert_eq!(after.geometry, scene.geometry);
    let actual = std::fs::read(&path).unwrap();
    assert!(actual == expected, "exact page, mode and collection for {label}");
    std::fs::remove_file(path).unwrap();
    assert_eq!(d.life.shown(), Some(tag.generation));
    assert_eq!(d.life.transport().library_version().unwrap().scope, owner.scope);
}

#[test]
fn b28_toolbar_formats_chooser_and_short_clients_write_exact_pdfs() {
    let temp = Temp::new();
    seed(&temp.path());
    let (mut life, owner, _) = open(&temp.path());
    for (w, h) in [(1440, 880), (720, 880), (800, 400), (320, 232)] {
        let mut d = Desk::new(&mut life, if h < 530 { 320 } else { w });
        let mut pdf = PdfExport::default();
        d.scene();
        let tag = frame(d.life).0;
        paint(d.life, tag, false);
        let entry = export_entry(&mut d, 96, w, h, A4);
        let target = hit(&d, &entry, tag, "Export");
        dispatch_with(&mut d, &entry, target, &mut pdf, |_| panic!("opening the chooser does not save"));
        assert!(matches!(pdf.advance(d.life, &mut d.browser, Some(entry.geometry), no_save), Change::Controls));
        for (format, mode) in [("PDF: A4", Continuous), ("PDF: long", A4)] {
            let menu = fit(&mut d, 96, w, h, false, pdf.mode);
            let target = hit(&d, &menu, tag, format);
            dispatch_with(&mut d, &menu, target, &mut pdf, |_| panic!("format does not save"));
            assert!(matches!(pdf.advance(d.life, &mut d.browser, Some(menu.geometry), no_save), Change::Controls));
            assert_eq!(pdf.mode, mode);
            for choice in [PAGE, TAB, BOOK] {
                let scene = fit(&mut d, 96, w, h, false, mode);
                if choice == BOOK && h == 232 && !scene.cells.iter().any(|c| c.text == BOOK) {
                    route(&mut d, &scene, "Tools");
                    let tools = (0..35)
                        .find_map(|part| {
                            d.browser.panel_page = part;
                            let s = fit(&mut d, 96, w, h, false, mode);
                            let text = s
                                .cells
                                .iter()
                                .find(|c| c.text.starts_with("Export notebook:") && c.action.is_some())?
                                .text
                                .clone();
                            Some((s, text))
                        })
                        .expect("short chooser has Tools fallback");
                    assert_export(&mut d, tag, &tools.0, &tools.1, &mut pdf, &temp);
                    d.browser.leave_receipt();
                    let again = export_entry(&mut d, 96, w, h, mode);
                    route(&mut d, &again, "Export");
                    continue;
                }
                assert_export(&mut d, tag, &scene, choice, &mut pdf, &temp);
                if h == 232 {
                    let small = fit(&mut d, 96, w, h, false, mode);
                    route(&mut d, &small, "Back");
                }
            }
        }
    }
    quit(life, owner);
}

#[test]
fn b28_open_and_other_page_and_section_receipts_retire_displaced_commands() {
    let t = Temp::new();
    let other = seed(&t.path())[0];
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let active = e.page_id().unwrap();
    let section = e.nodes().find(|r| r.id == active).unwrap().parent.unwrap();
    let sibling = e
        .apply_library_action(
            A::Create {
                kind: Page, parent: Some(section), name: "یادداشت".into(), placement: Placement::End
            },
            1,
        )
        .unwrap()
        .created
        .unwrap();
    e.select_page(active, 2).unwrap();
    assert!(matches!(e.close(3),CloseOutcome::Closed(r) if r.clean()));
    let (mut life, owner, _) = open(&t.path());
    for w in [1440, 720] {
        for (id, kind) in [(active, Page), (sibling, Page), (section, Section), (other, Section)] {
            let mut d = Desk::new(&mut life, w);
            d.browser.listed = Some(true);
            d.choose(Act::Toolbar(Tab::Page));
            d.scene();
            if kind == Section {
                d.choose(Act::Shelf);
            }
            let toggle = |d: &mut Desk| {
                assert!(d.tap(|c|matches!(&c.action,Some(Act::OpenPageMenu(r)|Act::ShelfDots(r)|Act::ExportMenu(r)) if r.id==id)).is_none())
            };
            toggle(&mut d);
            let tag = frame(d.life).0;
            paint(d.life, tag, false);
            let label = if kind == Page { "Export page" } else { "Export section" };
            let menu = d.scene();
            let mut pdf = PdfExport::default();
            assert_export(&mut d, tag, &menu, label, &mut pdf, &t);
            let result = d.current_scene();
            let r = find(&result, label).rect;
            for y in [r.y + r.h + 2, r.y + r.h + 44] {
                assert!(result.hit((r.x + 10).into(), y.into()).is_none());
            }
            let p = proof(&result, tag);
            toggle(&mut d);
            let closed = d.current_scene();
            assert!(labels(&closed).contains(&"Done".into()));
            p.presented_commands(&closed, || 600);
            toggle(&mut d);
            let restored = d.current_scene();
            assert!(!labels(&restored).contains(&"PDF saved".into()));
            p.presented_commands(&restored, || 1000);
            for c in restored.cells.iter().filter(|c| matches!(c.action, Some(Act::Rename | Act::Delete))) {
                let at = |down| {
                    p.command_hit(&restored, (c.rect.x + 2).into(), (c.rect.y + 2).into(), Some(down), || 1300)
                };
                assert!(at(1199).is_none() && at(1200).is_some());
            }
        }
    }
    quit(life, owner);
}

#[test]
fn b28_badge_survives_close_until_read_and_never_steals_a_stroke() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 720);
    d.choose(Act::OpenExport);
    let menu = d.scene();
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    await_result(|| d.life.transport().pdf_page(tag.generation).ok());
    let mut pdf = PdfExport::default();
    let target = hit(&d, &menu, tag, PAGE);
    dispatch(&mut d, &menu, target, &mut pdf);
    let (send, recv) = std::sync::mpsc::channel();
    pdf.advance(d.life, &mut d.browser, Some(menu.geometry), move |_, _| {
        recv.recv_timeout(Duration::from_secs(8)).unwrap();
        Ok("Notes.pdf".into())
    });
    d.choose(Act::CloseExport);
    let closed = d.current_scene();
    packet(d.life, Kind::Down, 1010, 10.);
    assert_eq!(d.life.bound(), Some(Device::Mouse));
    send.send(()).unwrap();
    for i in 1..=4 {
        packet(d.life, Kind::Move, 1010 + i, 10. + f64::from(i));
        assert!(matches!(pdf.advance(d.life, &mut d.browser, Some(closed.geometry), no_save), Change::None));
        assert!(closed == d.current_scene());
    }
    packet(d.life, Kind::Up, 1015, 30.);
    settle(d.life);
    let (tag, ink, _) = frame(d.life);
    assert_eq!(ink.len(), 1);
    paint(d.life, tag, false);
    done(&mut d, &mut pdf, closed.geometry);
    let badge = d.current_scene();
    assert!(find(&badge, "Done").action == Some(Act::OpenExport));
    assert_eq!(badge.geometry, closed.geometry);
    let target = hit(&d, &badge, tag, "Done");
    dispatch_with(&mut d, &badge, target, &mut pdf, |_| panic!("badge cannot start a second export"));
    assert!(matches!(pdf.advance(d.life, &mut d.browser, Some(badge.geometry), no_save), Change::Controls));
    let seen = d.current_scene();
    assert!(labels(&seen).contains(&"PDF saved".into()));
    d.browser.note_pdf_drawn(&seen);
    d.choose(Act::CloseExport);
    assert!(find(&d.current_scene(), "Export").action == Some(Act::OpenExport));
    quit(life, owner);
}

#[test]
fn b28_pass2_cancel_clears_the_previous_result_before_save_as() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::OpenExport);
    let menu = d.scene();
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let mut pdf = PdfExport::default();
    assert_export(&mut d, tag, &menu, PAGE, &mut pdf, &t);
    let result = d.current_scene();
    let target = hit(&d, &result, tag, TAB);
    let (dialog, send, _) = Dialog::new();
    dispatch_with(&mut d, &result, target, &mut pdf, |_| Ok(dialog));
    let during = d.current_scene() == menu;
    send.send(Ok(None)).unwrap();
    pdf.advance(d.life, &mut d.browser, Some(menu.geometry), no_save);
    let after = d.current_scene() == menu;
    quit(life, owner);
    assert!(during && after, "stale receipt present during Save As: {}, after cancellation: {}", !during, !after);
}

#[test]
fn b28_pass2_seen_result_clears_on_close() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Toolbar(Tab::Page));
    let entry = d.scene();
    d.choose(Act::OpenExport);
    let menu = d.scene();
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let mut pdf = PdfExport::default();
    assert_export(&mut d, tag, &menu, PAGE, &mut pdf, &t);
    let result = d.current_scene();
    assert!(labels(&result).contains(&"PDF saved".into()));
    let p = proof(&result, tag);
    assert_eq!(p.get(), Some(tag));
    d.browser.note_pdf_drawn(&result);
    d.choose(Act::CloseExport);
    let normal = entry == d.current_scene();
    quit(life, owner);
    assert!(normal, "seen result still on the Export button");
}

#[test]
fn b28_manage_at_minimum_size_replaces_only_the_column_then_restores_it() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 320);
    d.choose(Act::TogglePanel);
    d.tap(|c| matches!(c.action, Some(Act::Pick(_))));
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let mut pdf = PdfExport::default();
    for label in ["Export page", "Export current page"] {
        let menu = (0..26)
            .find_map(|part| {
                d.browser.panel_page = part;
                let scene = fit(&mut d, 96, 320, 232, false, A4);
                scene.cells.iter().any(|c| c.text == label && c.action.is_some()).then_some(scene)
            })
            .expect("reachable compact action");
        assert_export(&mut d, tag, &menu, label, &mut pdf, &t);
        let result = fit(&mut d, 96, 320, 232, false, A4);
        let back = find(&result, "Back");
        assert!(back.action == Some(Act::DismissReceipt));
        d.browser.note_pdf_drawn(&result);
        route(&mut d, &result, "Back");
        assert!(menu == fit(&mut d, 96, 320, 232, false, A4));
    }
    quit(life, owner);
}

#[test]
fn b28_r2_tools_uses_its_displayed_collection_not_a_manage_row() {
    let t = Temp::new();
    seed(&t.path());
    let (mut life, owner, _) = open(&t.path());
    for (w, h) in [(464, 880), (320, 232)] {
        let mut d = Desk::new(&mut life, w);
        let tag = frame(d.life).0;
        paint(d.life, tag, false);
        d.scene();
        let entry = export_entry(&mut d, 96, w, h, A4);
        route(&mut d, &entry, "Export");
        let chooser = fit(&mut d, 96, w, h, false, A4);
        route(&mut d, &chooser, "Tools");
        let position = d.life.transport().library_version().unwrap().position.clone().unwrap();
        for (prefix, (id, name)) in [("Export section", position.section), ("Export notebook", position.notebook)] {
            for mode in [A4, Continuous] {
                let mut pdf = PdfExport::default();
                pdf.mode = mode;
                let label = format!("{prefix}: {name}");
                let menu = (0..35)
                    .find_map(|part| {
                        d.browser.panel_page = part;
                        let scene = fit(&mut d, 96, w, h, false, mode);
                        scene.cells.iter().any(|c| c.text == label && c.action.is_some()).then_some(scene)
                    })
                    .unwrap_or_else(|| panic!("missing {label} at {w}x{h}"));
                let expected = d
                    .life
                    .transport()
                    .pdf_collection(tag.generation, bridge::PdfTarget::Collection(id))
                    .unwrap()
                    .plan_for(mode)
                    .unwrap()
                    .1
                    .encode_pdf()
                    .unwrap();
                let target = hit(&d, &menu, tag, &label);
                let original = d.browser.revision;
                let action = menu.command(target.index).unwrap();
                let ver = d.life.transport().library_version().unwrap().clone();
                d.browser.revision += 1;
                assert!(d.browser.pdf_target(&action, menu.geometry, &ver, mode).is_none());
                d.browser.revision = original;
                dispatch_with(&mut d, &menu, target, &mut pdf, |suggestion| {
                    assert_eq!(suggestion, format!("{name}.pdf"));
                    chosen(suggestion)
                });
                pdf.advance(d.life, &mut d.browser, Some(menu.geometry), move |_, bytes| {
                    assert!(bytes == expected);
                    Ok("selected.pdf".into())
                });
                done(&mut d, &mut pdf, menu.geometry);
                assert_eq!(d.browser.receipt.as_ref().unwrap().phase, Phase::Done);
                let result = fit(&mut d, 96, w, h, false, mode);
                assert!(labels(&result).contains(&"PDF saved".into()));
                d.browser.note_pdf_drawn(&result);
                d.browser.leave_receipt();
            }
        }
    }
    quit(life, owner);
}

#[test]
fn b28_r2_cut_rejects_later_ink_and_undo_but_not_repaint() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::OpenExport);
    for change in ["ink", "undo", "repaint"] {
        let tag = frame(d.life).0;
        paint(d.life, tag, false);
        let menu = d.scene();
        let target = hit(&d, &menu, tag, PAGE);
        let mut pdf = PdfExport::default();
        d.life.transport().defer_pdf_plan = true;
        dispatch(&mut d, &menu, target, &mut pdf);
        pdf.advance(d.life, &mut d.browser, Some(menu.geometry), no_save);
        match change {
            "ink" => genuine_lift(d.life, 2000),
            "undo" => assert!(d.life.history(History::Undo)),
            _ => d.life.retire_frame(),
        }
        settle(d.life);
        let fresh = frame(d.life).0;
        paint(d.life, fresh, false);
        d.life.transport().defer_pdf_plan = false;
        await_result(|| d.life.transport().pdf_page(fresh.generation).ok());
        pdf.advance(d.life, &mut d.browser, Some(menu.geometry), |_, _| Ok("unexpected.pdf".into()));
        if change == "repaint" {
            done(&mut d, &mut pdf, menu.geometry);
            assert_eq!(d.browser.receipt.as_ref().unwrap().phase, Phase::Done);
        } else {
            assert_eq!(d.browser.receipt.as_ref().unwrap().detail, "Page changed. Export again.");
        }
    }
    quit(life, owner);
}

#[test]
fn b33_read_during_setup_requires_the_same_visible_export_slot() {
    use crate::pdf_export::modal::Event;
    for case in ["pager", "strip", "notebook"] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, 320);
        let (menu, label) = if case == "notebook" {
            d.choose(Act::OpenExport);
            (fit(&mut d, 96, 320, 232, false, A4), BOOK)
        } else {
            d.choose(Act::TogglePanel);
            d.tap(|c| matches!(c.action, Some(Act::Pick(_))));
            let menu = (0..26).find_map(|part| {
                d.browser.panel_page = part;
                let scene = fit(&mut d, 96, 320, 232, false, A4);
                scene.cells.iter().any(|c| matches!(c.action, Some(Act::ExportRow(_)))).then_some(scene)
            }).expect("compact Manage export");
            (menu, "Export page")
        };
        let tag = frame(d.life).0;
        paint(d.life, tag, false);
        let target = hit(&d, &menu, tag, label);
        let action = menu.command(target.index).unwrap();
        assert!(matches!((&action, case),
            (Act::ExportCurrent(_), "notebook") | (Act::ExportRow(_), "pager" | "strip")));
        let mut pdf = PdfExport::default();
        let (mut dialog, send, _) = Dialog::new();
        let setup = dialog.prepare();
        dispatch_with(&mut d, &menu, target, &mut pdf, |_| Ok(dialog));
        let sta = std::thread::spawn(move || assert!(!setup.ready()));
        assert_eq!(await_result(|| pdf.modal_event()), Event::Ready);

        d.browser.querying_lists = true;
        let waiting = fit(&mut d, 96, 320, 232, false, A4);
        let slot = &waiting.cells[target.index];
        assert!(slot.rect == menu.cells[target.index].rect && slot.action.is_none() && slot.role == Role::Disabled);
        assert!(pdf.ready_to_show(d.life, &d.browser, picker_layout(&waiting), true), "{case}");
        let hidden = match case {
            "pager" => {
                // Keep the accepted row and geometry, change only the visible page.
                d.browser.panel_page = menu.cells.iter().find_map(|c| match c.action {
                    Some(Act::PanelPage(page)) => Some(page),
                    _ => None,
                }).unwrap();
                fit(&mut d, 96, 320, 232, false, A4)
            }
            "strip" => {
                d.browser.querying_lists = false;
                let resized = fit(&mut d, 96, 340, 232, true, A4);
                assert!(resized.geometry.strip && resized.geometry.panel.w == 0);
                d.browser.retire_list_for_geometry();
                let q = d.browser.query();
                ask_list(d.life, &mut d.browser.list, q);
                fit(&mut d, 96, 340, 232, false, A4)
            }
            _ => fit(&mut d, 96, 320, 180, true, A4),
        };
        assert!(d.browser.pdf_visible() && d.browser.reading_lists());
        assert!(!pdf.ready_to_show(d.life, &d.browser, picker_layout(&hidden), true), "{case}");
        pdf.reject_setup(&mut d.browser, true);
        sta.join().unwrap();
        assert!(send.send(Ok(None)).is_err() && pdf.idle_for_study());
        assert!(matches!(d.browser.receipt.take().unwrap().phase, Phase::Failed { .. }));
        d.browser.querying_lists = false;
        if case == "strip" {
            let reply = owner_list_reply(d.life);
            let q = d.browser.query();
            assert!(matches!(d.browser.list.receive(q, d.browser.revision, reply),
                crate::demo_lifecycle::control_list::ListReply::Refreshed));
        }
        let client = hidden.geometry.client();
        let settled = fit(&mut d, 96, client.w, client.h, false, A4);
        assert!(!settled.cells.iter().any(|c| c.action.as_ref() == Some(&action)));
        if case == "notebook" {
            assert_eq!(settled.cells.iter().filter(|c| matches!(c.action, Some(Act::ExportCurrent(_)))).count(), 2);
        }
        for g in [hidden.geometry, menu.geometry] {
            assert!(matches!(pdf.advance(d.life, &mut d.browser, Some(g), no_save), Change::None));
        }
        quit(life, owner);
    }
}

#[test]
fn b37_manage_current_page_cannot_use_stale_layout_before_refit() {
    use crate::pdf_export::modal::Event;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 320);
    d.choose(Act::TogglePanel);
    d.tap(|c| matches!(c.action, Some(Act::Pick(_))));
    let menu = (0..26).find_map(|part| {
        d.browser.panel_page = part;
        let scene = fit(&mut d, 96, 320, 232, false, A4);
        scene.cells.iter().any(|c| c.action == Some(Act::ExportPdf(None))).then_some(scene)
    }).expect("direct Manage export");
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let target = hit(&d, &menu, tag, "Export current page");
    assert!(menu.command(target.index) == Some(Act::ExportPdf(None)));
    let mut pdf = PdfExport::default();
    let (mut dialog, send, _) = Dialog::new();
    let setup = dialog.prepare();
    dispatch_with(&mut d, &menu, target, &mut pdf, |_| Ok(dialog));
    let sta = std::thread::spawn(move || assert!(!setup.ready()));
    assert_eq!(await_result(|| pdf.modal_event()), Event::Ready);
    let layout = picker_layout(&menu);
    assert!(pdf.ready_to_show(d.life, &d.browser, layout, true));
    let stale = PickerLayout::checked(Some(menu.geometry), Some(&menu), false, false, true, false);
    assert!(!pdf.ready_to_show(d.life, &d.browser, stale, true));
    // Same geometry, different visible commands: even a cached valid layout must fail.
    d.browser.panel_page = menu.cells.iter().find_map(|c| match c.action {
        Some(Act::PanelPage(page)) => Some(page), _ => None,
    }).unwrap();
    assert!(!pdf.ready_to_show(d.life, &d.browser, layout, true));
    pdf.reject_setup(&mut d.browser, true);
    sta.join().unwrap();
    assert!(send.send(Ok(None)).is_err() && pdf.idle_for_study());
    quit(life, owner);
}

#[test]
fn b33_page_export_cannot_use_cached_chooser_geometry_before_refit() {
    use crate::pdf_export::modal::Event;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::OpenExport);
    let chooser = d.scene();
    let cached = Some(chooser.geometry);
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let target = hit(&d, &chooser, tag, BOOK);
    let action = chooser.command(target.index).unwrap();
    assert!(matches!(action, Act::ExportCurrent(_)));
    let mut pdf = PdfExport::default();
    let (mut dialog, send, _) = Dialog::new();
    let setup = dialog.prepare();
    dispatch_with(&mut d, &chooser, target, &mut pdf, |_| Ok(dialog));
    let sta = std::thread::spawn(move || assert!(!setup.ready()));
    assert_eq!(await_result(|| pdf.modal_event()), Event::Ready);
    assert!(pdf.ready_to_show(d.life, &d.browser, picker_layout(&chooser), true));

    // Before geometry_signal: either pending signal vetoes even with the
    // old scene still installed. Recovery can lead or lag the target mode.
    let recovery = d.browser.scene(chooser.geometry, A4, None, Look::default(), Default::default(),
        Default::default(), None, 0, Some("Page unavailable"));
    let live = Some(&chooser);
    for invalid in [
        PickerLayout::checked(cached, live, false, false, true, false),
        PickerLayout::checked(cached, live, false, false, false, true),
        PickerLayout::checked(cached, live, true, false, false, false),
        PickerLayout::checked(cached, live, false, true, false, false),
        PickerLayout::checked(cached, Some(&recovery), false, false, false, false),
    ] {
        assert!(!pdf.ready_to_show(d.life, &d.browser, invalid, true));
    }
    // After signal folding: hide removed chrome and the frame, but refresh
    // has not yet replaced the 1440 x 880 cache or resized the chooser.
    d.life.resize_or_presentation_lost();
    assert!(d.life.shown().is_none());
    let hidden = PickerLayout::checked(cached, None, false, false, false, false);
    assert!(!pdf.ready_to_show(d.life, &d.browser, hidden, true));
    pdf.reject_setup(&mut d.browser, true);
    sta.join().unwrap();
    assert!(send.send(Ok(None)).is_err());
    assert!(pdf.idle_for_study());
    assert!(matches!(d.browser.receipt.take().unwrap().phase, Phase::Failed { .. }));
    let small = fit(&mut d, 96, 480, 180, false, A4);
    assert!(small.cells.iter().all(|c| c.action.as_ref() != Some(&action)));
    assert!(PickerLayout::checked(cached, Some(&small), false, false, false, false).is_none());
    for g in [Some(small.geometry), cached] {
        assert!(matches!(pdf.advance(d.life, &mut d.browser, g, no_save), Change::None));
    }
    quit(life, owner);
}

#[test]
fn b28_r2_owner_restored_before_path_and_before_first_stroke() {
    use crate::pdf_export::modal::Event;
    for saved in [false, true] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, 1440);
        d.choose(Act::OpenExport);
        let tag = frame(d.life).0;
        paint(d.life, tag, false);
        let menu = d.scene();
        let target = hit(&d, &menu, tag, PAGE);
        let g = Some(menu.geometry);
        let mut pdf = PdfExport::default();
        let (mut dialog, send, _) = Dialog::new();
        let setup = dialog.prepare();
        dispatch_with(&mut d, &menu, target, &mut pdf, |_| Ok(dialog));
        let mut gate = Gate::default();
        // Slow setup: an enabled owner still accepts a new Down.
        assert!(!gate.blocks(800, 800));
        assert!(!pdf.ready_to_show(d.life, &d.browser, picker_layout(&menu), false));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let sta = std::thread::spawn(move || {
            assert!(setup.ready());
            assert!(setup.returned(saved));
            done_tx.send(()).unwrap();
        });
        assert_eq!(await_result(|| pdf.modal_event()), Event::Ready);
        assert!(pdf.ready_to_show(d.life, &d.browser, picker_layout(&menu), true));
        gate.enabled(false, 900);
        assert!(gate.disabled() && pdf.resume_dialog());
        assert_eq!(await_result(|| pdf.modal_event()), Event::Returned);
        assert!(done_rx.try_recv().is_err());
        gate.enabled(true, 1000);
        assert_eq!(pdf.restored(&mut d.browser), saved);
        assert!(pdf.resume_dialog());
        done_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        sta.join().unwrap();
        // The channel is intentionally unanswered. Poll time must not become
        // the cutoff. The first genuine occurrence can share the enable tick.
        assert!(pdf.picking() && gate.blocks(999, 1010) && !gate.blocks(1000, 1010));
        genuine_lift(d.life, 1000);
        settle(d.life);
        let (fresh, ink, _) = frame(d.life);
        assert_eq!(ink.len(), 1);
        paint(d.life, fresh, false);
        let path = t.0.join("result.pdf");
        send.send(Ok(saved.then(|| Destination::chosen(path.clone()).unwrap()))).unwrap();
        pdf.advance(d.life, &mut d.browser, g, no_save);
        assert!(!pdf.picking() && !path.exists());
        if saved {
            assert_eq!(pdf.title(), "Page changed. Export again.");
        } else {
            assert!(d.browser.receipt.is_none());
        }
        quit(life, owner);
    }
}

#[test]
fn b28_r2_failed_setup_and_grant_never_own_a_stale_window() {
    use crate::pdf_export::modal::Event;
    let mut gate = Gate::default();
    gate.enabled(false, 77);
    gate.enabled(true, 77);
    assert!(gate.blocks(77, 90) && !gate.blocks(78, 90));
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::OpenExport);
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let menu = d.scene();
    let target = hit(&d, &menu, tag, PAGE);
    for grant in [false, true] {
        let mut pdf = PdfExport::default();
        let (mut dialog, send, _) = Dialog::new();
        let setup = dialog.prepare();
        dispatch_with(&mut d, &menu, target, &mut pdf, |_| Ok(dialog));
        if grant {
            let sta = std::thread::spawn(move || assert!(!setup.ready()));
            assert_eq!(await_result(|| pdf.modal_event()), Event::Ready);
            packet(d.life, Kind::Down, 2000, 10.0);
            assert!(!pdf.ready_to_show(d.life, &d.browser, picker_layout(&menu), true));
            pdf.reject_setup(&mut d.browser, true);
            sta.join().unwrap();
            assert_eq!(d.life.bound(), Some(Device::Mouse));
            packet(d.life, Kind::Up, 2001, 22.0);
            settle(d.life);
            assert_eq!(frame(d.life).1.len(), 1);
        } else {
            drop(setup);
            assert_eq!(pdf.modal_event(), Some(Event::Disconnected));
            assert!(!pdf.resume_dialog());
            send.send(Err("Save As failed: SECRET-DIAGNOSTIC".into())).unwrap();
            pdf.advance(d.life, &mut d.browser, Some(menu.geometry), no_save);
            assert!(!pdf.title().contains("SECRET"));
            assert!(!d.browser.receipt.as_ref().unwrap().detail.contains("SECRET"));
            assert!(!pdf.finish_after_save().unwrap().contains("SECRET"));
        }
    }
    quit(life, owner);
}

#[test]
fn b28_r2_close_after_ok_while_planning_reports_not_saved() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::OpenExport);
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let menu = d.scene();
    let target = hit(&d, &menu, tag, PAGE);
    let mut pdf = PdfExport::default();
    d.life.transport().defer_pdf_plan = true;
    dispatch(&mut d, &menu, target, &mut pdf);
    pdf.advance(d.life, &mut d.browser, Some(menu.geometry), no_save);
    d.life.pump_before(Before { close: true, ..Default::default() });
    d.life.pump_after(After::default());
    pdf.advance(d.life, &mut d.browser, Some(menu.geometry), no_save);
    assert!(pdf.finish_after_save().unwrap().starts_with("PDF not saved"));
    quit(life, owner);
}

#[test]
fn b28_r2_close_during_confirmed_path_resolution_does_not_wait_or_publish() {
    use crate::pdf_export::modal::Event;
    for confirmed in [false, true] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, 1440);
        d.choose(Act::OpenExport);
        let tag = frame(d.life).0;
        paint(d.life, tag, false);
        let menu = d.scene();
        let target = hit(&d, &menu, tag, PAGE);
        let mut pdf = PdfExport::default();
        let (mut dialog, send, _) = Dialog::new();
        let setup = dialog.prepare();
        dispatch_with(&mut d, &menu, target, &mut pdf, |_| Ok(dialog));
        let sta = std::thread::spawn(move || {
            assert!(setup.ready());
            assert!(setup.returned(confirmed));
        });
        assert_eq!(await_result(|| pdf.modal_event()), Event::Ready);
        assert!(pdf.resume_dialog());
        assert_eq!(await_result(|| pdf.modal_event()), Event::Returned);
        pdf.restored(&mut d.browser);
        assert!(pdf.resume_dialog());
        sta.join().unwrap();
        d.life.pump_before(Before { close: true, ..Default::default() });
        d.life.pump_after(After::default());
        pdf.advance(d.life, &mut d.browser, Some(menu.geometry), no_save);
        assert_eq!(pdf.finish_after_save().is_some(), confirmed);
        assert!(send.send(Ok(None)).is_err());
        quit(life, owner);
    }
}

#[test]
fn b28_integrated_folder_clock_starts_after_owner_restores() {
    use crate::pdf_export::modal::Event;
    for stall in [false, true] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, 1440);
        d.choose(Act::OpenExport);
        let tag = frame(d.life).0;
        paint(d.life, tag, false);
        let menu = d.scene();
        let target = hit(&d, &menu, tag, PAGE);
        let g = Some(menu.geometry);
        let mut pdf = PdfExport::default();
        let (mut dialog, send, _) = Dialog::new();
        let setup = dialog.prepare();
        pdf.request(d.life, &mut d.browser, target, menu.command(target.index).unwrap(), |_| Ok(dialog));
        // Force exactly the gap between the owner's event poll and advance:
        // 31 seconds in Show, Save accepted, Returned still in the queue.
        assert_eq!(pdf.modal_event(), None);
        pdf.expire_wait();
        assert!(setup.post_return(true));
        assert!(matches!(pdf.advance(d.life, &mut d.browser, g, no_save), Change::None));
        assert!(pdf.picking() && d.browser.receipt.is_none());
        assert_eq!(pdf.modal_event(), Some(Event::Returned));
        assert!(pdf.restored(&mut d.browser) && pdf.resume_dialog());
        assert_eq!(d.browser.receipt.as_ref().unwrap().detail, "Checking the folder…");
        if stall {
            pdf.expire_wait();
            pdf.advance(d.life, &mut d.browser, g, no_save);
            assert_eq!(pdf.title(), "Could not save the file. Try another folder.");
            assert!(!pdf.picking() && send.send(Ok(None)).is_err());
        } else {
            let path = t.0.join("chosen.pdf");
            send.send(Ok(Some(Destination::chosen(path.clone()).unwrap()))).unwrap();
            pdf.advance(d.life, &mut d.browser, g, Destination::save);
            done(&mut d, &mut pdf, menu.geometry);
            assert_eq!(d.browser.receipt.as_ref().unwrap().phase, Phase::Done);
            assert!(std::fs::read(path).unwrap().starts_with(b"%PDF-"));
        }
        quit(life, owner);
    }
}

#[path = "png_dispatch.rs"]
mod png_dispatch;
