//! Synthetic owner and CPU-only dispatch at pen-column boundaries.
use super::*;
use crate::demo_lifecycle::{Notice, PaintHit, Surface};
use crate::demo_ui::{interaction::pen_shortcut, paint::PanelPaint, FormKind, Status};
use nightink::model::Lines::{Grid, Ruled};

fn edit(d: &mut Desk<'_>) -> Chrome {
    let before = d.scene();
    assert!(before.cells.iter().any(|c| c.action == Some(Act::EditPen)));
    d.browser.form(FormKind::Pen(d.life.transport().library_version().unwrap().palette.clone()), "");
    before
}

fn change(d: &mut Desk<'_>, label: &str) {
    let scene = d.current_scene();
    let Some(Act::Preset(op)) = scene.cells.iter().find(|c| c.text == label).unwrap().action else { panic!() };
    op.apply(d.browser.form.as_mut().unwrap());
}

fn picture() -> nightink::image_asset::Picture {
    let mut dib = [0; 40 + 4 * 8 * 4];
    dib[0] = 40;
    dib[4] = 8;
    dib[8] = 4;
    dib[12] = 1;
    dib[14] = 32;
    nightink::image_asset::parse_dib(&dib).unwrap()
}

// One command occurrence, beginning with the hit map of the edited scene.
fn accept(d: &mut Desk<'_>, scene: &Chrome, tag: PaintTag, requested: Act, key: bool, tick: u32) -> Act {
    let panel = PanelPaint::default();
    panel.presented_commands(scene, || u64::from(tick - 250));
    if key {
        d.life.pump_before(Before::default());
        assert!(panel.shortcut_ready(true, tick, tick.into()));
        let key = match requested {
            Act::History(History::Undo) => b'Z',
            Act::History(History::Redo) => b'Y',
            Act::PasteInk => b'V',
            _ => panic!(),
        };
        return pen_shortcut(key.into(), false).unwrap();
    }
    let r = scene.cells.iter().find(|c| c.action.as_ref() == Some(&requested)).expect("visible command").rect;
    let hit =
        |down| panel.command_hit(scene, (r.x + r.w / 2).into(), (r.y + r.h / 2).into(), Some(down), || tick.into());
    assert!(hit(tick - 100).is_none());
    let hit = PaintHit { ok: None, restore: None, export: false, tag, index: hit(tick).unwrap(), lost: 0 };
    d.life.pump_before(Before::default());
    d.life.packet_on(mouse(Kind::Down, tick, 10.), Surface::Controls(Some(hit)));
    d.life.pump_after(After::default());
    d.life.pump_before(Before::default());
    d.life.packet_on(mouse(Kind::Up, tick + 1, 10.), Surface::Controls(Some(hit)));
    let accepted = d.life.finish_control(Some(tag)).unwrap();
    assert!(d.life.finish_control(Some(tag)).is_none());
    scene.command(accepted.index).unwrap()
}

fn occupy_mailbox(life: &mut Life<BridgePort>, tag: PaintTag, g: Geometry) {
    // A cancelled speculative view still occupies the real one-request mailbox
    // until its reply is polled, but does not replace the painted base.
    let next =
        Visible { generation: tag.generation + 1, width: g.canvas.w as u32, height: g.canvas.h as u32, ..query(life) };
    assert!(matches!(life.transport().try_navigation(next, |_, _| ()), Snapshot::Pending));
    life.transport().cancel_navigation();
}

fn submit(d: &mut Desk<'_>, command: Act, key: bool, full: bool, tick: u32) {
    let before = edit(d);
    let scene = d.current_scene();
    assert_eq!(before.geometry == scene.geometry, d.width == 1440);
    let g = scene.geometry;
    let tag = frame_for(d.life, g.canvas.w as u32, g.canvas.h as u32).0;
    paint(d.life, tag, false);
    let act = accept(d, &scene, tag, command, key, tick);
    assert!(d.browser.can_change(d.life));
    let version = d.life.transport().library_version().unwrap();
    assert!(d.browser.outside_pen(&act, &version.palette, g));
    if full {
        occupy_mailbox(d.life, tag, g);
    }
    match act {
        Act::History(h) => assert!(d.life.history(h)),
        Act::PasteInk => assert!(d.life.paste(picture())),
        _ => panic!(),
    }
    let ticket = d.life.pending().unwrap().ticket;
    assert!(d.browser.pen_redraw);
    d.life.pump_after(After::default());
    let mut redraw = d.browser.finish_pen_redraw(d.life);
    assert_ne!(d.life.notice(), Notice::Invalid);
    if full {
        assert!(!redraw && d.browser.pen_redraw);
        let pending = d.life.pending().unwrap();
        assert_eq!((pending.ticket, pending.hold), (ticket, Hold::Retryable));
        assert!(!d.browser.can_change(d.life));
        assert!(!d.life.idle_for_library() && !d.life.idle_for_capture(Surface::Canvas));
        await_result(|| {
            d.life.pump_before(Before::default());
            assert!(!d.life.history(History::Undo));
            d.life.pump_after(After { maintenance: true, ..After::default() });
            redraw = d.browser.finish_pen_redraw(d.life);
            redraw.then_some(())
        });
    }
    assert!(redraw && !d.browser.finish_pen_redraw(d.life));
    // The pending owner edit still forbids chrome repair. This is now safe.
    assert!(!d.life.can_toggle_panel(tag));
    d.life.retire_frame();
    let queued = d.life.pending().unwrap();
    assert_eq!((queued.hold, queued.ticket.token, queued.ticket.attempt), (Hold::InFlight, ticket.token, 1));
    assert!(!d.life.history(History::Undo));
    // Require real owner adoption, not merely a successful local enqueue.
    await_result(|| {
        d.life.pump_before(Before::default());
        d.life.pump_after(After { maintenance: true, ..After::default() });
        assert_ne!(d.life.notice(), Notice::Invalid);
        d.life.accepted().find(|t| t.token == ticket.token)
    });
    settle(d.life);
    assert!(!d.life.is_current());
    let canvas = before.geometry.canvas;
    frame_for(d.life, canvas.w as u32, canvas.h as u32);
}

// Paper is now a chooser, not an edit in the band. Prime Redo with the same
// paper change, then exercise the actual painted history command across exit.
fn prime_redo(life: &mut Life<BridgePort>) {
    for action in [History::CyclePaper, History::Undo] {
        let tag = frame(life).0;
        paint(life, tag, false);
        assert!(life.history(action));
        life.drive();
        settle(life);
    }
}

fn dispatch(width: i32, key: bool, full: bool) {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    prime_redo(&mut life);
    let mut d = Desk::new(&mut life, width);
    for (tick, dir, expected) in
        [(500, History::Redo, Grid), (900, History::Undo, Ruled), (1300, History::Redo, Grid)]
    {
        submit(&mut d, Act::History(dir), key && tick != 500, full, tick);
        assert_eq!(d.life.transport().paper().lines, expected);
    }
    submit(&mut d, Act::PasteInk, key, full, 1700);
    assert_eq!(d.life.transport().images(false).len(), 1);
    submit(&mut d, Act::History(History::Undo), key, full, 2100);
    assert_eq!(d.life.transport().images(false).len(), 0);
    assert_eq!(d.life.transport().paper().lines, Grid);
    quit(life, owner);
}
#[test]
fn changed_geometry_commands() {
    dispatch(932, false, false); // First width with a painted Paste command.
}
#[test]
fn unchanged_geometry_commands() {
    dispatch(1440, false, false);
}
#[test]
fn changed_geometry_shortcuts_and_full() {
    dispatch(800, true, true);
}
#[test]
fn unchanged_geometry_shortcuts_and_full() {
    dispatch(1440, true, true);
}

#[test]
fn dirty_to_clean_shortcut_guard() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 720);
    edit(&mut d);
    let proof = PanelPaint::default();
    change(&mut d, "+");
    proof.presented_commands(&d.current_scene(), || 500);
    let palette = d.life.transport().library_version().unwrap().palette.clone();
    let g = d.current_scene().geometry;
    for key in b"ZYVCX" {
        let act = pen_shortcut((*key).into(), false).unwrap();
        assert!(proof.shortcut_ready(true, 800, 900));
        assert!(!d.browser.outside_pen(&act, &palette, g));
        assert!(d.browser.pen_open() && !d.browser.pen_redraw && d.life.pending().is_none());
    }
    change(&mut d, "−");
    let clean = d.current_scene();
    proof.presented_commands(&clean, || 1000);
    assert!(!proof.shortcut_ready(true, 999, 1300));
    assert!(!proof.shortcut_ready(true, 1199, 1300));
    assert!(proof.shortcut_ready(true, 1200, 1300));
    let undo = pen_shortcut(b'Z'.into(), false).unwrap();
    assert!(d.browser.outside_pen(&undo, &palette, g));
    assert!(!proof.shortcut_ready(false, 1301, 1301)); // not repainted yet
    proof.presented_commands(&d.current_scene(), || 1400);
    assert!(!proof.shortcut_ready(false, 1399, 1800));
    assert!(proof.shortcut_ready(false, 1600, 1800));
    quit(life, owner);
}

#[test]
fn dispatch_loss_and_real_resize_still_veto_the_old_offer() {
    for resize in [false, true] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        prime_redo(&mut life);
        let mut d = Desk::new(&mut life, 800);
        edit(&mut d);
        let scene = d.current_scene();
        let g = scene.geometry;
        let tag = frame_for(d.life, g.canvas.w as u32, g.canvas.h as u32).0;
        paint(d.life, tag, false);
        let act = accept(&mut d, &scene, tag, Act::History(History::Redo), false, 500);
        let version = d.life.transport().library_version().unwrap();
        assert!(d.browser.outside_pen(&act, &version.palette, g));
        if resize {
            occupy_mailbox(d.life, tag, g);
        }
        assert!(d.life.history(History::Redo));
        d.life.pump_after(After { lost: !resize, ..After::default() });
        if resize {
            assert!(!d.browser.finish_pen_redraw(d.life));
            d.life.resize_or_presentation_lost();
            d.life.pump_before(Before::default());
            d.life.pump_after(After { maintenance: true, ..After::default() });
            assert_eq!(d.life.notice(), Notice::Invalid);
        }
        assert!(d.browser.finish_pen_redraw(d.life));
        assert!(d.life.pending().is_none() && d.life.accepted().next().is_none());
        d.life.retire_frame();
        frame(d.life);
        assert_eq!(d.life.transport().paper().lines, Ruled);
        quit(life, owner);
    }
}

fn strip_exit(route: &str) {
    for exit in ["Cancel", "Done", "Escape", "Outside"] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, 1440);
        d.choose(Act::TogglePanel);
        d.choose(Act::OpenExport);
        if route == "Tools" {
            d.choose(Act::Utilities);
            d.choose(Act::ReturnToPages);
        } else if route == "Show" {
            d.choose(Act::TogglePanel);
        } else {
            d.choose(Act::CloseExport);
        }
        d.choose(Act::Toolbar(crate::demo_ui::Tab::Draw));
        let prior = (d.browser.strip, d.browser.prefer_strip);
        assert_eq!(prior.0, route == "Hidden");
        let before = edit(&mut d);
        assert_eq!(prior, (d.browser.strip, d.browser.prefer_strip));
        match exit {
            "Cancel" => d.choose(Act::Cancel),
            "Done" => {
                change(&mut d, "+");
                let action = d.tap(|c| c.action == Some(Act::Confirm)).unwrap();
                d.commit(action);
            }
            "Escape" => assert!(d.browser.escape(d.life)),
            _ => {
                let g = d.current_scene().geometry;
                let p = &d.life.transport().library_version().unwrap().palette;
                assert!(d.browser.outside_pen(&Act::Eraser, p, g));
            }
        }
        assert!(!d.browser.pen_open());
        assert_eq!(prior, (d.browser.strip, d.browser.prefer_strip), "{route} {exit}");
        assert_eq!(before.geometry, d.scene().geometry);
        quit(life, owner);
    }
}
#[test]
fn chooser_hide_show() {
    strip_exit("Show");
}
#[test]
fn chooser_tools_back() {
    strip_exit("Tools");
}
#[test]
fn genuinely_hidden_strip() {
    strip_exit("Hidden");
}

#[test]
fn short_wide_header() {
    use nightink::model::Lines::Blank;
    for (w, lines) in [(1440, Blank), (1440, Ruled), (840, Ruled), (839, Ruled), (841, Ruled)] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, w);
        d.browser.status = Status::Info("Saved");
        let q = d.browser.query();
        read_list(d.life, &mut d.browser.list, q);
        let palette = d.life.transport().library_version().unwrap().palette.clone();
        let scene = |b: &Browser, lost| {
            let g = b.geometry(Metrics::new(96), w, 400, false).unwrap();
            b.scene(
                g,
                Default::default(),
                Some(&palette),
                Look { lines, ..Default::default() },
                Default::default(),
                Default::default(),
                None,
                lost,
                None,
            )
        };
        for strip in [false, true] {
            if strip {
                d.browser.toggle_strip();
            }
            // Find starts a fresh utility page. Six 44-DIP pitches fit, so
            // the “Writing starts” row spills to page three even without rule spacing.
            for page in 0..3 {
                d.browser.panel_page = page;
                let before = scene(&d.browser, 0);
                d.browser.form(FormKind::Pen(palette.clone()), "");
                let during = scene(&d.browser, 0);
                fn header(s: &Chrome) -> Vec<&CellPaint> {
                    s.cells.iter().filter(|c| c.rect.y >= s.geometry.band.h && c.rect.y < s.geometry.panel.y).collect()
                }
                assert!(header(&before) == header(&during), "header changed {w} {page} {strip}");
                let pager = |s: &Chrome| {
                    s.cells.iter().find_map(|c| match c.action {
                        Some(Act::PanelPage(n)) => Some(n),
                        _ => None,
                    })
                };
                assert_eq!(pager(&during).is_some(), !strip && w >= 840);
                if w == 1440 && !strip {
                    let number = format!("{}/3", page + 1);
                    assert_eq!(before.cells.iter().any(|c| c.action == Some(Act::Find)), page == 1);
                    assert_eq!(
                        before.cells.iter().any(|c| matches!(c.action, Some(Act::History(History::SwitchStart(_))))),
                        page == 2
                    );
                    assert!(!before.cells.iter().any(|c| c.action == Some(Act::History(History::CycleSpacing))));
                    for (label, x) in [("Saved", 920), ("Back", 1208), (number.as_str(), 1284), ("More", 1356)] {
                        assert!(
                            during.cells.iter().any(|c| c.text == label && c.rect.x == x && c.rect.y == 68),
                            "{label}"
                        );
                    }
                }
                assert!(during
                    .cells
                    .iter()
                    .filter(|c| c.rect.y >= during.geometry.panel.y)
                    .all(|c| matches!(c.action, None | Some(Act::Preset(_) | Act::Confirm | Act::Cancel))));
                let loss = scene(&d.browser, 1);
                assert!(loss.cells[0].action == Some(Act::Acknowledge(1)) && pager(&loss).is_none());
                if let Some(n) = pager(&during) {
                    let cmd = Act::PanelPage(n);
                    assert!(d.browser.outside_pen(&cmd, &palette, during.geometry));
                    assert!(!d.browser.pen_open());
                    d.browser.panel_page = n;
                    if page == 2 {
                        // Page two offers Back first; More is the return trip to page three.
                        assert_eq!(n, 1);
                        assert!(scene(&d.browser, 0)
                            .cells
                            .iter()
                            .any(|c| c.text == "More" && c.action == Some(Act::PanelPage(page))));
                    } else {
                        assert_eq!(pager(&scene(&d.browser, 0)), Some(page));
                    }
                    d.browser.panel_page = page;
                    d.browser.form(FormKind::Pen(palette.clone()), "");
                    let FormKind::Pen(p) = &mut d.browser.form.as_mut().unwrap().kind else { panic!() };
                    assert!(p.select(1));
                    assert!(header(&before) == header(&scene(&d.browser, 0)));
                    assert!(!d.browser.outside_pen(&cmd, &palette, during.geometry));
                    assert!(d.browser.pen_open());
                    assert_eq!(d.browser.panel_page, page);
                }
                d.browser.route(Act::Cancel, false, None);
                assert!(before == scene(&d.browser, 0));
            }
        }
        quit(life, owner);
    }
}
