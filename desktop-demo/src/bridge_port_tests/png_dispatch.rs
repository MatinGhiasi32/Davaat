//! Synthetic snapshots and chooser replies. No native picker or input.
use super::*;

const PICTURE: &str = "Save page as picture";

fn populated(path: &Path, y: f32) {
    let e = Editor::open(path, 0).unwrap();
    let page = e.page_id().unwrap();
    assert!(matches!(e.close(1), CloseOutcome::Closed(r) if r.clean()));
    let db = Db::open_existing(path).unwrap();
    seeded_ink(&db, page, 100, Stroke { color: [15, 20, 33], width_pt: 2., highlighter: false,
        samples: vec![crate::ink::Sample { x: 8., y, p: 0.5 }] });
}

#[test]
fn b33_png_size_precedes_dialog_even_for_an_offscreen_last_mark() {
    let tmp = Temp::new();
    populated(&tmp.path(), 50_000.);
    let (mut life, owner, _) = open(&tmp.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::OpenExport);
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    await_result(|| d.life.transport().pdf_page(tag.generation).ok());
    d.browser.picture_available = d.life.transport().scroll_frame().unwrap().has_content();
    let menu = d.scene();
    let target = hit(&d, &menu, tag, PICTURE);
    let mut job = PdfExport::default();
    job.request(d.life, &mut d.browser, target, menu.command(target.index).unwrap(), |_| panic!("oversize picker"));
    assert!(!job.picking());
    let text = labels(&d.current_scene());
    assert!(text.contains(&"Page too long for a picture".into()));
    assert!(text.contains(&"Picture not saved.".into()));
    assert!(!text.iter().any(|s| s.contains("Use PDF instead")));
    assert!(matches!(job.advance(d.life, &mut d.browser, Some(menu.geometry), no_save), Change::None));
    for (reason, heading, subtitle) in [
        (crate::demo_bitmap::page_png::TOO_WIDE, "Page too large for a picture", "Picture not saved."),
        (crate::demo_bitmap::page_png::FAILED, "Picture not saved", "Cannot draw this picture."),
    ] {
        let action = menu.command(target.index).unwrap();
        d.browser.receipt = Some(crate::pdf_export::Receipt::failed(action, reason));
        let text = labels(&d.current_scene());
        assert!(text.windows(2).any(|pair| pair[0] == heading && pair[1] == subtitle));
        assert!(!text.join(" ").contains("Use PDF instead"));
    }
    quit(life, owner);
}

#[test]
fn b33_png_rejects_full_page_size_while_continuous_pdf_succeeds() {
    use nightink::export_layout::{plan, ExportDocument, ExportPageInput};
    let tmp = Temp::new();
    // The prefix alone is nonempty and small enough for PNG. Build an independent
    // oracle from both original marks, not from whatever the transport offers.
    let complete = {
        let e = Editor::open(&tmp.path(), 0).unwrap();
        let page_id = e.page_id().unwrap();
        let style = e.paper().unwrap().clone();
        assert!(matches!(e.close(1), CloseOutcome::Closed(r) if r.clean()));
        let db = Db::open_existing(&tmp.path()).unwrap();
        let items = [(100, 8.), (101, 920_000.)].map(|(id, y)| {
            let ink = Stroke { color: [15, 20, 33], width_pt: 2., highlighter: false,
                samples: vec![crate::ink::Sample { x: 8., y, p: 0.5 }] };
            seeded_ink(&db, page_id, id, ink.clone());
            nightink::model::Item::ink(id, id, ink)
        });
        ExportDocument::try_new(&[ExportPageInput { page_id, style: &style, items: &items }]).unwrap()
    };
    let (mut life, owner, _) = open(&tmp.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::OpenExport);
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let map = await_result(|| d.life.transport().overview(tag.generation)).unwrap();
    assert!(map.truncated());
    assert_eq!(map.read(0).unwrap().parts().1.count(), 1);
    let refusal = d.life.transport().pdf_page(tag.generation).unwrap_err();
    assert_eq!(refusal, "Page too large to export as PDF");

    // A4 refuses its prefix; Continuous must export both marks, byte for byte.
    let mut pdf = PdfExport::default();
    pdf.mode = Continuous;
    let (send, received) = std::sync::mpsc::channel();
    pdf.start_with(d.life, tag.generation, None, move |_, bytes| {
        send.send(bytes.to_vec()).unwrap();
        Ok("complete.pdf".into())
    });
    let status = await_result(|| match pdf.status() {
        "Exporting PDF…" => None,
        terminal => Some(terminal.to_owned()),
    });
    assert_eq!(status, "PDF: complete.pdf");
    let bytes = received.try_recv().expect("Continuous must publish the complete page");
    let full = plan(&complete, Continuous).unwrap();
    assert_eq!(full.sheets().len(), 1);
    assert_eq!(full.sheets().next().unwrap().end_y_pt, 920_037.5);
    assert!(bytes == nightink::export_pdf::encode_pdf(&full).unwrap(), "partial long PDF");
    d.browser.picture_available = d.life.transport().scroll_frame().unwrap().has_content();
    let menu = d.scene();
    let target = hit(&d, &menu, tag, PICTURE);
    let mut job = PdfExport::default();
    job.request(d.life, &mut d.browser, target, menu.command(target.index).unwrap(), |_| panic!("prefix picker"));
    assert!(!job.picking());
    let receipt = d.browser.receipt.as_ref().unwrap();
    assert!(matches!(receipt.phase, Phase::Failed { .. }));
    assert_eq!(receipt.detail, "Page too long for a picture");
    let text = labels(&d.current_scene());
    assert!(text.contains(&"Page too long for a picture".into()));
    assert!(text.contains(&"Picture not saved.".into()));
    assert!(!text.iter().any(|s| s.contains("Use PDF instead")));
    assert!(matches!(job.advance(d.life, &mut d.browser, Some(menu.geometry), no_save), Change::None));
    quit(life, owner);
}

#[test]
fn b33_png_cancel_stale_wrong_type_and_shared_pdf_gate() {
    let tmp = Temp::new();
    populated(&tmp.path(), 8.);
    let (mut life, owner, _) = open(&tmp.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::OpenExport);
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    await_result(|| d.life.transport().pdf_page(tag.generation).ok());
    d.browser.picture_available = d.life.transport().scroll_frame().unwrap().has_content();
    let mut job = PdfExport::default();
    let docs = Temp::new();
    let path = docs.0.join("chosen.png");
    for case in ["cancel", "study", "late", "revision", "wrong type", "success"] {
        let menu = d.scene();
        let target = hit(&d, &menu, tag, PICTURE);
        let g = Some(menu.geometry);
        let (dialog, send, _) = Dialog::new();
        job.request(d.life, &mut d.browser, target, menu.command(target.index).unwrap(), |name| {
            assert!(name.ends_with(".png"));
            Ok(dialog)
        });
        assert!(job.picking());
        assert!(job.ready_to_show(d.life, &d.browser, picker_layout(&menu), true));
        let pdf = hit(&d, &menu, tag, PAGE);
        job.request(d.life, &mut d.browser, pdf, menu.command(pdf.index).unwrap(), |_| panic!("second picker"));
        if case == "study" || case == "late" {
            // Force a stale chooser reply across an otherwise forbidden mode
            // switch. It must not be replayed on Done, even with a valid path.
            use nightink::model::{Lines, Look};
            assert!(!job.idle_for_study());
            d.browser.study = crate::demo_bitmap::study::Study::new(Look { lines: Lines::Keywords, ..Look::default() });
            assert!(d.browser.studying());
            assert!(d.browser.control_hit(&menu, target.index, tag).is_none());
            assert!(d.browser.stage_command(&menu, target, d.life).is_none());
            assert!(!job.ready_to_show(d.life, &d.browser, picker_layout(&menu), true));
            if case == "late" {
                // Cancellation must stick across Done even if the answer
                // channel was empty throughout Study.
                assert!(matches!(job.advance(d.life, &mut d.browser, g, no_save), Change::None));
                assert!(job.picking());
                assert!(d.browser.change_study(crate::demo_ui::study::Command::Done, Look::default(), job.idle_for_study()));
                send.send(Ok(Some(Destination::png_fixture(path.clone()).unwrap()))).unwrap();
                assert!(matches!(job.advance(d.life, &mut d.browser, g, no_save), Change::None));
                assert!(job.idle_for_study() && d.browser.receipt.is_none());
                assert!(matches!(job.advance(d.life, &mut d.browser, g, no_save), Change::None));
                continue;
            }
            send.send(Ok(Some(Destination::png_fixture(path.clone()).unwrap()))).unwrap();
            job.advance(d.life, &mut d.browser, g, no_save);
            assert!(job.idle_for_study() && d.browser.studying());
            for chooser in [false, true] {
                let action = Act::SavePicture { chooser, revision: d.browser.revision };
                assert!(action.pdf_intent());
                job.request(d.life, &mut d.browser, target, action, |_| panic!("Study picker"));
                assert!(job.idle_for_study());
            }
            assert!(d.browser.change_study(crate::demo_ui::study::Command::Done, Look::default(), true));
            assert!(matches!(job.advance(d.life, &mut d.browser, g, no_save), Change::None));
            continue;
        }
        if case == "cancel" {
            send.send(Ok(None)).unwrap();
            assert!(matches!(job.advance(d.life, &mut d.browser, g, no_save), Change::None));
            assert!(d.browser.receipt.is_none());
        } else {
            let dest = if case == "wrong type" { Destination::chosen(docs.0.join("chosen.pdf")) }
                else { Destination::png_fixture(path.clone()) };
            send.send(Ok(Some(dest.unwrap()))).unwrap();
            if case == "revision" { d.browser.revision += 1; }
            if case != "success" {
                job.advance(d.life, &mut d.browser, g, no_save);
                assert!(matches!(d.browser.receipt.as_ref().unwrap().phase, Phase::Failed { .. }));
                assert!(labels(&d.current_scene()).contains(&"Picture not saved".into()));
                if case == "revision" { d.browser.revision -= 1; }
            } else {
                job.advance(d.life, &mut d.browser, g, |_, data| {
                    assert!(data.starts_with(b"\x89PNG\r\n\x1a\n"));
                    Ok("chosen.png".into())
                });
                let working = d.current_scene();
                assert!(labels(&working).contains(&"Making the picture…".into()));
                for name in [PAGE, TAB, BOOK, PICTURE] { assert!(find(&working, name).action.is_none()); }
                job.request(d.life, &mut d.browser, pdf, menu.command(pdf.index).unwrap(), |_| panic!("second job"));
                done(&mut d, &mut job, menu.geometry);
                let result = labels(&d.current_scene());
                assert!(result.contains(&"Picture saved".into()));
                assert!(result.contains(&"chosen.png".into()));
            }
        }
        assert_eq!(std::fs::read_dir(&docs.0).unwrap().count(), 0);
    }
    quit(life, owner);
}

#[test]
fn b33_png_compact_tools_and_column_use_the_free_height_at_both_scales() {
    let tmp = Temp::new();
    let (mut life, owner, _) = open(&tmp.path());
    for (dpi, w, h) in [(96, 480, 330), (96, 720, 660), (192, 960, 660), (192, 1440, 1320)] {
        let m = Metrics::new(dpi);
        let mut d = Desk::new(&mut life, if Geometry::fits_lists(m, w, h) { 1440 } else { 320 });
        fit(&mut d, dpi, w, h, true, A4);
        d.scene();
        let home = fit(&mut d, dpi, w, h, false, A4);
        route(&mut d, &home, "Export");
        let menu = fit(&mut d, dpi, w, h, false, A4);
        let panel = menu.geometry.panel;
        let entry = menu.cells.iter().find(|c| c.text == PICTURE);
        assert_eq!(entry.is_some(), menu.chooser_bottom() - panel.y >= m.px(424));
        if let Some(c) = entry {
            assert!(c.action.is_none()); // Empty page.
            assert_eq!(c.rect, Box2 { x: panel.x + m.px(12), y: panel.y + m.px(292), w: m.px(216), h: m.px(44) });
        }
        d.browser.picture_available = true; // Exercise the nonempty layout without changing the owner.
        let menu = fit(&mut d, dpi, w, h, false, A4);
        if entry.is_some() {
            let painted = visible(&menu, &mut Cache::default(), &[PICTURE]);
            assert!(painted.0.iter().any(|(s, _, a, _)| s == PICTURE && *a == Align::Center));
        }
        route(&mut d, &menu, "Tools");
        let mut found = false;
        for _ in 0..32 {
            let tools = fit(&mut d, dpi, w, h, false, A4);
            if let Some(cell) = tools.cells.iter().find(|c| c.text == "Save as picture") {
                assert!(matches!(cell.action, Some(Act::SavePicture { chooser: false, .. })));
                found = true;
                break;
            }
            let Some(Act::PanelPage(n)) = tools.cells.iter().find(|c| c.text == "More").and_then(|c| c.action.clone()) else { break };
            d.browser.panel_page = n;
        }
        assert!(found, "{w}x{h}@{dpi}");
    }
    quit(life, owner);
}

#[test]
fn b33_save_as_grant_requires_the_source_action_on_the_same_settled_page() {
    fn turn(d: &mut Desk<'_>, scene: &Chrome, label: &str) {
        let r = find(scene, label).rect;
        let i = scene.hit((r.x + r.w / 2).into(), (r.y + r.h / 2).into()).unwrap();
        let Some(Act::PanelPage(page)) = scene.command(i) else { panic!("expected pager") };
        d.browser.panel_page = page;
    }

    for case in ["dismiss", "page", "compact", "shrink", "overview", "generation"] {
        let tmp = Temp::new();
        populated(&tmp.path(), 8.);
        let (mut life, owner, _) = open(&tmp.path());
        let (w, h) = match case {
            "page" => (480, 330),
            "compact" => (320, 880),
            "shrink" => (1440, 532), // 424 DIP below the header
            _ => (1440, 880),
        };
        let mut d = Desk::new(&mut life, if w < 584 { 320 } else { w });
        if case == "compact" {
            d.browser.toggle_strip(); // Ordinary page list, then More, not Tools.
            d.scene();
        } else {
            d.choose(Act::OpenExport);
        }
        let tag = frame(d.life).0;
        paint(d.life, tag, false);
        await_result(|| d.life.transport().pdf_page(tag.generation).ok());
        d.browser.picture_available = d.life.transport().scroll_frame().unwrap().has_content();
        let mut scene = fit(&mut d, 96, w, h, false, A4);
        let name = match case {
            "shrink" | "generation" => PICTURE,
            "overview" => "Export PDF",
            _ => "Save as picture",
        };
        if name != PICTURE && case != "compact" {
            route(&mut d, &scene, "Tools");
            scene = fit(&mut d, 96, w, h, false, A4);
        }
        for _ in 0..32 {
            if scene.cells.iter().any(|c| c.text == name) { break; }
            turn(&mut d, &scene, "More");
            scene = fit(&mut d, 96, w, h, false, A4);
        }
        if case == "compact" { assert!(!d.browser.shelf.tools); }
        if case == "shrink" { assert_eq!(scene.chooser_bottom() - scene.geometry.panel.y, 424); }
        let mut target = hit(&d, &scene, tag, name);
        let action = scene.command(target.index).unwrap();
        let mut job = PdfExport::default();
        if case == "generation" {
            target.tag.generation = tag.generation.wrapping_add(1);
            job.request(d.life, &mut d.browser, target, action, |_| panic!("stale picker"));
            assert!(job.idle_for_study());
            let receipt = d.browser.receipt.as_ref().unwrap();
            assert!(!receipt.seen && matches!(receipt.phase, Phase::Failed { .. }));
            assert_eq!(receipt.format, crate::pdf_export::Format::Png);
            assert_eq!(job.finish_after_save(), Some("Picture not saved. Export again after reopening the app."));
            quit(life, owner);
            continue;
        }
        let (dialog, send, _) = Dialog::new();
        dispatch_with(&mut d, &scene, target, &mut job, |_| Ok(dialog));
        assert!(job.picking() && job.ready_to_show(d.life, &d.browser, picker_layout(&scene), true), "{case}");
        let revision = d.browser.revision;
        match case {
            "dismiss" => route(&mut d, &scene, "Back to pages"),
            "page" | "compact" => turn(&mut d, &scene, "Back"),
            "overview" => route(&mut d, &scene, "Overview"),
            "shrink" => {}
            _ => unreachable!(),
        }
        let hidden = fit(&mut d, 96, w, if case == "shrink" { h - 1 } else { h }, false, A4);
        if case == "shrink" { assert_eq!(hidden.chooser_bottom() - hidden.geometry.panel.y, 423); }
        if case == "page" { assert!(d.browser.shelf.tools); }
        if case == "overview" { assert!(d.browser.dismissal() == Some(Act::CloseOverview)); }
        assert!(hidden.cells.iter().all(|c| c.action.as_ref() != Some(&action)));
        assert_eq!(d.life.shown(), Some(tag.generation));
        assert_eq!(d.browser.revision, revision);
        assert!(d.life.idle_for_edit() && !d.browser.reading_lists());
        assert!(!job.ready_to_show(d.life, &d.browser, picker_layout(&hidden), true), "{case}");
        job.reject_setup(&mut d.browser, true);
        assert!(send.send(Ok(None)).is_err());
        assert!(job.idle_for_study());
        assert!(matches!(job.advance(d.life, &mut d.browser, Some(scene.geometry), no_save), Change::None));
        assert!(matches!(d.browser.receipt.as_ref().unwrap().phase, Phase::Failed { .. }));
        quit(life, owner);
    }
}
