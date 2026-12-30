use super::*;
use crate::demo_ui::{
    browser::Browser,
    paint::PanelPaint,
    tests::{fixture, normal, validate},
    Geometry, Metrics,
};
use nightink::defaults::{NEW_PAGE_PAPER, PAGE, PENS};
use nightink::library::LibraryAction;

fn pens(n: usize, i: usize) -> PenPalette {
    let mut pens = vec![Pen { kind: PenKind::Highlighter, color: [60, 120, 180], width_mm: 6. }; n];
    for (j, p) in pens.iter_mut().enumerate() {
        p.color[1] += j as u8;
    }
    PenPalette::new(pens, i).unwrap()
}

/// Traverse only visible, hittable actions. No poking hidden pages or RGB
/// fields directly. Include the forced 180-DIP client from the old row tests.
pub(in crate::demo_ui) fn reachable(g: Geometry, n: usize) {
    let snap = fixture();
    let start = if n == 1 { 0 } else { 2 };
    let palette = pens(n, start);
    let render = |form: &Form| {
        let mut panel = normal(&snap);
        panel.form = Some(form);
        panel.ink_selected = true;
        let scene = panel.scene(g, 0);
        validate(&scene);
        assert!(!scene.cells.iter().any(|c| matches!(c.action, Some(Act::Pen(_)))));
        for action in [Act::Confirm, Act::Cancel] {
            let b = scene.cells.iter().find(|c| c.action.as_ref() == Some(&action)).unwrap().rect;
            assert!(b.w >= g.metrics.px(44) && b.h >= g.metrics.px(44));
        }
        scene
    };
    let mut paths = vec![Vec::<Edit>::new()];
    let mut seen = Vec::new();
    let mut edits = Vec::new();
    let mut chips = Vec::new();
    let mut channels = Vec::new();
    let mut neighbours = vec![];
    while let Some(path) = paths.pop() {
        let mut form = Form::new(FormKind::Pen(palette.clone()), "");
        for edit in &path {
            edit.apply(&mut form);
        }
        let st = &form.column;
        let FormKind::Pen(draft) = &form.kind else { panic!() };
        let key = (st.part, st.row, st.leaf, st.fine, draft.active_pen().kind);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        assert!(seen.len() < 80); // Up to 40 states for each tool kind.
        let scene = render(&form);
        for c in scene.cells {
            let Some(Act::Preset(edit)) = c.action else { continue };
            if c.text == "Previous pen" {
                neighbours = path.clone();
            }
            if let Some(Intent::Channel(k, delta)) = c.intent {
                if !channels.contains(&(k, delta)) {
                    channels.push((k, delta));
                }
            }
            if matches!(edit, Edit::Part(_) | Edit::Leaf(_) | Edit::Fine(_) | Edit::Row(_) | Edit::Kind(_)) {
                let mut next = path.clone();
                next.push(edit);
                paths.push(next);
            }
            if let (Edit::Colour(raw), Some(Nav::Preset(Face::Disc(shown)))) = (edit, c.nav) {
                let kind = draft.active_pen().kind;
                assert_eq!(shown, raw);
                if !chips.contains(&(kind, raw)) { chips.push((kind, raw)); }
            }
            if !edits.contains(&edit) {
                edits.push(edit);
            }
        }
    }
    assert_eq!(channels.len(), 12);
    for pen in PENS {
        assert!(chips.contains(&(PenKind::Pen, pen.color)));
    }
    assert_eq!(chips.len(), PEN_COLORS.len() + MARKER_COLORS.len());
    for (kind, colors) in [(PenKind::Pen, PEN_COLORS), (PenKind::Highlighter, MARKER_COLORS)] {
        for c in colors {
            assert!(chips.contains(&(kind, rgb(c))), "unreachable {kind:?} chip {c:06X} at {g:?}");
        }
    }
    for w in [2., 3., 4., 5., 6., 8.] {
        assert!(edits.contains(&Edit::Width(w)));
    }
    for k in [PenKind::Pen, PenKind::Highlighter] {
        assert!(edits.contains(&Edit::Kind(k)));
    }
    assert_eq!(edits.contains(&Edit::Add), n < MAX_PRESETS);
    assert_eq!(edits.contains(&Edit::AddWhite), n < MAX_PRESETS);
    assert_eq!(edits.contains(&Edit::Remove), n > 1);
    if n == 1 {
        assert!(!edits.iter().any(|e| matches!(e, Edit::Move(_))));
        return;
    }
    for j in [start - 1, start + 1] {
        assert!(edits.contains(&Edit::Move(j)));
    }
    let mut form = Form::new(FormKind::Pen(palette), "");
    for edit in neighbours {
        edit.apply(&mut form);
    }
    let mut current = start;
    for i in (0..start).rev().chain(1..n) {
        let step = Edit::Select(i);
        assert!(render(&form).cells.iter().any(|c| c.action == Some(Act::Preset(step))), "{current} -> {i} {g:?}");
        step.apply(&mut form);
        let FormKind::Pen(p) = &form.kind else { panic!() };
        current = p.selected();
        assert_eq!(current, i);
    }
}

#[test]
fn column_reaches_every_action_at_every_supported_size() {
    for dpi in [96, 120, 144, 168, 192] {
        let m = Metrics::new(dpi);
        for (w, h) in [(1440, 960), (720, 880), (800, 400), (320, 232)] {
            for n in [1, 10, 16] {
                let mut b = Browser::default();
                b.fit_client(m, m.px(w), m.px(h), true, false);
                b.form(FormKind::Pen(pens(n, 0)), "");
                let g = b.geometry(m, m.px(w), m.px(h), false).unwrap();
                reachable(g, n);
            }
        }
    }
}

#[test]
fn white_pen_is_an_explicit_draft_edit_not_a_recolour_or_a_marker() {
    let mut snap = fixture();
    let marker = Pen { kind: PenKind::Highlighter, color: [255; 3], width_mm: 3.75 };
    let black = Pen { kind: PenKind::Pen, color: PAGE, width_mm: 0.39 };
    snap.pens = PenPalette::new(vec![marker.clone(), black.clone()], 0).unwrap();
    let render = |form: &Form, paper| {
        let mut panel = normal(&snap);
        panel.paper.paper = paper;
        panel.paper.start = nightink::model::WritingStart::RIGHT;
        panel.form = Some(form);
        panel.ink_selected = true;
        let page = panel.scene(Geometry::new(Metrics::new(96), 1440, 960).unwrap(), 0);
        validate(&page);
        page
    };
    let mut form = Form::new(FormKind::Pen(snap.pens.clone()), "");
    let light = render(&form, [255; 3]);
    assert!(!light.cells.iter().any(|c| c.text.ends_with("white pen")));
    assert!(light.cells.iter().any(|c| c.text == "Ink may blend into paper"));
    let before = render(&form, NEW_PAGE_PAPER);
    let add = before.cells.iter().find(|c| c.text == "Add white pen").unwrap();
    assert_eq!(add.rect.h, 44);
    assert!(add.rect.y > before.cells.iter().find(|c| c.text == "Remove").unwrap().rect.y);
    let Some(Act::Preset(Edit::AddWhite)) = add.action else { panic!() };
    Edit::AddWhite.apply(&mut form);
    Edit::AddWhite.apply(&mut form); // Even a duplicate request cannot add another white.
    let active = render(&form, NEW_PAGE_PAPER);
    assert!(active.cells.iter().any(|c| c.text == "Use white pen" && c.disabled(false) && c.action.is_none()));
    Edit::Select(2).apply(&mut form);
    let page = render(&form, NEW_PAGE_PAPER);
    assert!(page.cells.iter().any(|c| c.text == "Ink may blend into paper"));
    let use_white = page.cells.iter().find(|c| c.text == "Use white pen").unwrap();
    let Some(Act::Preset(Edit::Select(slot))) = use_white.action else { panic!() };
    Edit::Select(slot).apply(&mut form);
    assert_eq!(snap.pens.presets(), &[marker.clone(), black.clone()]);
    let LibraryAction::SetPens { pens: saved } = form.confirm().unwrap() else { panic!() };
    assert_eq!(saved.selected(), 1);
    assert_eq!(saved.presets(), &[marker, Pen { kind: PenKind::Pen, color: [255; 3], width_mm: 3.75 }, black]);
    let mut full = Form::new(FormKind::Pen(pens(MAX_PRESETS, 0)), "");
    let page = render(&full, PAGE);
    assert!(page.cells.iter().any(|c| c.text == "Add white pen" && c.disabled(false) && c.action.is_none()));
    Edit::AddWhite.apply(&mut full);
    assert_eq!(full.column.revision, 0);
}

#[test]
fn cached_samples_follow_paper_and_keep_the_original_marker_rgb() {
    use crate::demo_ui::{band::{Art, Tool}, painter::{Cache, RIM}, shapes::Picture};
    let m = Metrics::new(96);
    let mut snap = fixture();
    let mut cache = Cache::default();
    let mut preview = Preview::default();
    for kind in [PenKind::Pen, PenKind::Highlighter] {
        let pen = Pen { kind, color: [255; 3], width_mm: 4. };
        snap.pens = PenPalette::new(vec![pen.clone()], 0).unwrap();
        let form = Form::new(FormKind::Pen(snap.pens.clone()), "");
        for (paper, mixed) in [(PAGE, [115; 3]), (NEW_PAGE_PAPER, [132, 132, 131]), (PAGE, [115; 3])] {
            let expected = if kind == PenKind::Pen { pen.color } else { mixed };
            let mut panel = normal(&snap);
            panel.form = Some(&form);
            panel.paper.paper = paper;
            let scene = panel.scene(Geometry::new(m, 1440, 960).unwrap(), 0);
            assert!(!scene.cells.iter().any(|c| c.text == "Ink may blend into paper"));
            let slot = scene.cells.iter().find(|c| matches!(c.art, Some(Art::Slot(..)))).unwrap();
            let art = slot.art.clone().unwrap();
            assert_eq!(art, Art::Slot(Tool::Pen(pen.clone()), paper));
            let pixels = cache.get(Picture { art, metrics: m, w: 84, h: 68, selected: false,
                disabled: false, captions: true }).unwrap();
            let has = |bytes: &[u8], [r, g, b]: Rgb| bytes.chunks_exact(4).any(|p| p == [b, g, r, 0]);
            assert!(has(pixels, expected) && has(pixels, paper));
            let (ink, rect) = scene.cells.iter().find_map(|c| match c.nav {
                Some(Nav::Preset(Face::Sample(ink))) => Some((ink, c.rect)),
                _ => None,
            }).unwrap();
            let bytes = preview.pixels(ink, m, rect).unwrap();
            assert!(has(bytes, expected) && has(bytes, paper));
            let quick = scene.cells.iter().find_map(|c| match c.nav {
                Some(Nav::Preset(Face::Quick(ink))) => Some(Stamp::Line(ink)),
                _ => None,
            }).unwrap();
            assert_eq!(quick.pixel(0., 0., 2.), expected);
            assert_eq!(quick.pixel(16., 0., 2.), paper);
        }
    }
    let marker = Pen { kind: PenKind::Highlighter, color: NEW_PAGE_PAPER, width_mm: 4. };
    let line = Stamp::Line(Stroke::new(&marker, NEW_PAGE_PAPER));
    assert_eq!(line.pixel(0., 0., 2.), NEW_PAGE_PAPER);
    assert_eq!(line.pixel(12.5, 0., 2.), RIM);
}

#[test]
fn pen_discs_and_previews_show_the_exact_edit_targets() {
    let saved = PenPalette::default();
    let mut b = Browser::default();
    b.form(FormKind::Pen(saved.clone()), "");
    for def in PENS {
        let page = scene(&b, &saved, 1440, 960, 0);
        let cell = page.cells.iter().find(|c| c.action == Some(Act::Preset(Edit::Colour(def.color)))).unwrap();
        let Some(Nav::Preset(Face::Disc(shown))) = cell.nav else { panic!("missing swatch") };
        assert_eq!(shown, def.color);
        Edit::Colour(def.color).apply(b.form.as_mut().unwrap());
        let FormKind::Pen(draft) = &b.form.as_ref().unwrap().kind else { panic!() };
        assert_eq!(draft.active_pen().color, def.color);
        assert_eq!(Stroke::new(draft.active_pen(), PAGE).color, shown);
    }
    // The final edit selected black; neither white nor dark gray is selected.
    let page = scene(&b, &saved, 1440, 960, 0);
    for raw in [[255; 3], PAGE, [32, 31, 30]] {
        let cell = page.cells.iter().find(|c| c.action == Some(Act::Preset(Edit::Colour(raw)))).unwrap();
        assert!(matches!(cell.nav, Some(Nav::Preset(Face::Disc(c))) if c == raw));
        assert_eq!(cell.selected, raw == [0; 3]);
    }
}

#[test]
fn fine_editor_keeps_raw_channels_and_hex_when_the_preview_changes() {
    let saved = PenPalette::decode("v1:0;p:004f8a:3eb33333").unwrap();
    let mut b = Browser::default();
    b.form(FormKind::Pen(saved.clone()), "");
    Edit::Fine(true).apply(b.form.as_mut().unwrap());
    let initial = scene(&b, &saved, 1440, 960, 0);
    let plus = initial.cells.iter().find(|c| c.intent == Some(Intent::Channel(2, 1))).unwrap();
    let Some(Act::Preset(edit)) = plus.action else { panic!() };
    assert_eq!(edit, Edit::Colour([0, 79, 139]));
    edit.apply(b.form.as_mut().unwrap());
    let after = scene(&b, &saved, 1440, 960, 0);
    assert!(after.cells.iter().any(|c| c.text == "#004F8B" && c.nav == Some(Nav::Preset(Face::Hex([0, 79, 139])))));
    assert!(after.cells.iter().any(|c| c.nav == Some(Nav::Preset(Face::Channel(2, 139)))));
    let LibraryAction::SetPens { pens } = b.form.as_ref().unwrap().confirm().unwrap() else { panic!() };
    assert_eq!(pens.encode(), "v1:0;p:004f8b:3eb33333");
    assert_eq!(saved.encode(), "v1:0;p:004f8a:3eb33333");
}

#[test]
fn dark_editor_discs_keep_an_inner_rim_and_gain_a_selection_ring() {
    use crate::demo_ui::painter::{CHROME, RIM, TEXT};
    let saved = PenPalette::default();
    let mut b = Browser::default();
    b.form(FormKind::Pen(saved.clone()), "");
    for active in [false, true] {
        let s = scene(&b, &saved, 1440, 960, 0);
        let cell = s.cells.iter().find(|c| c.action == Some(Act::Preset(Edit::Colour(PAGE)))).unwrap();
        assert_eq!(cell.selected, active);
        let Some(Nav::Preset(Face::Disc(color))) = cell.nav else { panic!("missing swatch") };
        let stamp = Stamp::disc(color, cell.selected, false, false, CHROME);
        assert_eq!(stamp.pixel(0., 0., 2.), PAGE);
        assert_eq!(stamp.pixel(13., 0., 2.), RIM);
        assert_eq!(stamp.pixel(17.5, 0., 2.), if active { TEXT } else { CHROME });
        Edit::Colour(PAGE).apply(b.form.as_mut().unwrap());
    }
}

fn scene(b: &Browser, saved: &PenPalette, w: i32, h: i32, loss: usize) -> Chrome {
    let g = b.geometry(Metrics::new(96), w, h, false).unwrap();
    b.scene(
        g,
        Default::default(),
        Some(saved),
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        loss,
        None,
    )
}

#[test]
fn outside_acts_only_on_the_unchanged_draft_and_never_redispatches_the_slot() {
    use crate::demo_lifecycle::History;
    let saved = PenPalette::default();
    let g = Geometry::new(Metrics::new(96), 1440, 960).unwrap();
    for action in [
        Act::EditPen,
        Act::History(History::Undo),
        Act::History(History::Redo),
        Act::PasteInk,
        Act::Eraser,
        Act::Lasso,
        Act::OpenExport,
        Act::TogglePanel,
        Act::ToggleList,
        Act::Utilities,
        Act::Shelf,
        Act::Section(2, None),
        Act::Page(LibraryAction::NewPage),
    ] {
        let mut b = Browser::default();
        b.form(FormKind::Pen(saved.clone()), "");
        let before = scene(&b, &saved, 1440, 960, 0);
        assert!(before.command(before.pen_paper(100., 300.).unwrap()) == Some(Act::EditPen));
        assert!(before.pen_paper(1210., 300.).is_none());
        Edit::Select(2).apply(b.form.as_mut().unwrap());
        assert!(!b.outside_pen(&action, &saved, g));
        let refused = scene(&b, &saved, 1440, 960, 0);
        assert!(refused.cells.iter().any(|c| c.text == "Done or Cancel first"));
        assert!(!b.outside_pen(&action, &saved, g));
        assert!(refused == scene(&b, &saved, 1440, 960, 0));
        Edit::Select(0).apply(b.form.as_mut().unwrap());
        assert!(!scene(&b, &saved, 1440, 960, 0).cells.iter().any(|c| c.text == "Done or Cancel first"));
        assert_eq!(b.outside_pen(&action, &saved, g), !matches!(action, Act::ToggleList | Act::EditPen));
        assert!(!b.pen_open());
        if action == Act::ToggleList {
            assert_eq!(b.listed, Some(true));
        }
    }
}

#[test]
fn pen_column_does_not_transfer_commands_between_parts_or_across_a_resize() {
    let mut b = Browser::default();
    b.strip = true;
    let saved = PenPalette::default();
    let proof = PanelPaint::default();
    let before = scene(&b, &saved, 320, 232, 0);
    proof.presented_commands(&before, || 100);
    b.form(FormKind::Pen(saved.clone()), "");
    let mut t = 500;
    for name in
        ["Colour", "More colours", "Fine colour", "-16", "Colour", "Pen or marker", "Add", "Next pen", "Thickness", "+"]
    {
        let chrome = scene(&b, &saved, 320, 232, 0);
        let hit = chrome.cells.iter().position(|c| c.text == name).unwrap();
        let r = chrome.cells[hit].rect;
        let at = |down| proof.command_hit(&chrome, r.x.into(), r.y.into(), Some(down), || t + 350);
        proof.presented_commands(&chrome, || t);
        if t == 500 {
            assert_eq!(proof.take_editor_floor(), Some(500));
            assert!(!proof.editor_ready(499, 850));
        }
        if !matches!(name, "Colour" | "Pen or marker" | "Thickness") || t == 500 {
            assert_eq!(at(t as u32 - 1), None, "{name}");
        }
        assert_eq!(at(t as u32 + 200), Some(hit));
        let Some(Act::Preset(edit)) = chrome.command(hit) else { panic!("missing {name}") };
        edit.apply(b.form.as_mut().unwrap());
        t += 500;
    }
    let expected = b.form.as_ref().unwrap().confirm().unwrap();
    for (dpi, w, h) in [(96, 1440, 960), (192, 720, 880), (120, 800, 400), (96, 320, 232)] {
        let m = Metrics::new(dpi);
        b.fit_client(m, m.px(w), m.px(h), true, false);
        let g = b.geometry(m, m.px(w), m.px(h), false).unwrap();
        let chrome = b.scene(
            g,
            Default::default(),
            Some(&saved),
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            0,
            None,
        );
        validate(&chrome);
        assert_eq!(b.form.as_ref().unwrap().confirm().unwrap(), expected);
    }
    let lost = scene(&b, &saved, 320, 232, 3);
    assert!(lost.cells[0].action == Some(Act::Acknowledge(3)));
    assert!(lost.pen_paper(50., 110.).is_none());
    for c in &lost.cells[1..] {
        assert!(lost.hit(c.rect.x.into(), c.rect.y.into()).is_none());
    }
    assert!(b.route(Act::Cancel, false, None).is_none());
    let after = scene(&b, &saved, 320, 232, 0);
    assert!(before == after);
    proof.presented_commands(&after, || t);
    assert_eq!(proof.take_editor_floor(), Some(t as u32));
    assert!(!proof.editor_ready(t as u32 - 1, t + 300));
    assert!(proof.editor_ready(t as u32 + 200, t + 300));
    assert!(after.command(usize::MAX).is_none());
}

#[test]
fn sample_width_colour_and_rim_are_physical_not_rounded_dips() {
    let mut preview = Preview::default();
    for dpi in [96, 120, 144, 168, 192] {
        let m = Metrics::new(dpi);
        let b = Box2 { x: 0, y: 0, w: m.px(240), h: m.px(112) };
        for (kind, width_mm, color) in
            [(PenKind::Pen, 2., [255, 50, 80]), (PenKind::Highlighter, 5., [255, 244, 33]), (PenKind::Pen, 50., PAGE)]
        {
            let pen = Pen { kind, width_mm, color };
            let ink = Stroke::new(&pen, PAGE);
            let pixels = preview.pixels(ink, m, b).unwrap();
            let pixel = |x: i32, y: i32| {
                let i = ((y * b.w + x) * 4) as usize;
                [pixels[i + 2], pixels[i + 1], pixels[i]]
            };
            let x = m.px(180);
            if color == PAGE {
                assert_eq!(pixel(x, m.px(40)), PAGE);
                assert!((m.px(10)..m.px(13)).any(|y| pixel(x, y) != PAGE));
            } else {
                let mut span = 0.;
                let mut exact = false;
                for y in 0..b.h {
                    let rgb = pixel(x, y);
                    exact |= rgb == if kind == PenKind::Highlighter { [115, 110, 15] } else { color };
                    span += (rgb[0] as f32 - PAGE[0] as f32) / (ink.color[0] as f32 - PAGE[0] as f32);
                }
                assert!(exact);
                assert!((span - width_mm * dpi as f32 / 25.4).abs() <= 1., "{dpi} {span}");
            }
        }
    }
}

#[test]
fn a_queued_refused_undo_or_done_never_retargets_restored_values() {
    use crate::demo_lifecycle::History;
    let mut b = Browser::default();
    let saved = PenPalette::default();
    let proof = PanelPaint::default();
    b.form(FormKind::Pen(saved.clone()), "");
    Edit::Add.apply(b.form.as_mut().unwrap());
    proof.presented_commands(&scene(&b, &saved, 1440, 960, 0), || 500);
    Edit::Remove.apply(b.form.as_mut().unwrap());
    Edit::Select(0).apply(b.form.as_mut().unwrap());
    let restored = scene(&b, &saved, 1440, 960, 0);
    assert!(restored.targets.clean_pen);
    proof.presented_commands(&restored, || 1000);
    for act in [Act::History(History::Undo), Act::Confirm, Act::Cancel, Act::TogglePanel] {
        let c = restored.cells.iter().find(|c| c.action.as_ref() == Some(&act)).unwrap();
        let at = |down| proof.command_hit(&restored, c.rect.x.into(), c.rect.y.into(), Some(down), || 1300);
        assert_eq!(at(999), None);
        assert_eq!(at(1199), None);
        assert!(at(1200).is_some());
    }
}

#[test]
fn pen_column_crops_only_the_list_width_keeps_top_and_returns_shelf_and_strip() {
    use crate::{
        demo_view::Viewport,
        view_navigation::{Limits, Navigation},
    };
    use nightink::{library::PagePosition, model::WritingStart};
    for dpi in [96, 120, 144, 168, 192] {
        let m = Metrics::new(dpi);
        for (w, h, strip, shelf, listed) in [
            (1440, 880, false, true, true),
            (1440, 880, false, true, false),
            (1440, 880, true, false, false),
            (720, 880, false, true, false),
            (720, 880, false, false, false),
            (800, 400, false, false, true),
            (320, 232, true, false, false),
        ] {
            let mut b = Browser::default();
            b.position = Some(PagePosition {
                notebook: (1, "کارگاه".into()),
                section: (2, "نور".into()),
                index: 0,
                total: 1,
                previous: None,
                next: None,
            });
            b.strip = strip;
            b.shelf.open = shelf;
            b.listed = Some(listed);
            let geometry = |b: &Browser| b.geometry(m, m.px(w), m.px(h), false).unwrap();
            let old = geometry(&b);
            b.form(FormKind::Pen(PenPalette::default()), "");
            b.fit_client(m, m.px(w), m.px(h), false, false);
            let opened = geometry(&b);
            assert_eq!(opened.strip, strip);
            assert_eq!(opened.band, old.band);
            assert_eq!(opened.canvas.y, old.canvas.y);
            assert_eq!(opened.canvas.h, old.canvas.h);
            assert_eq!(opened.panel.w, m.px(240));
            assert_eq!(opened.canvas.x, if shelf && w >= 1000 { m.px(280) } else { 0 });
            for start in [WritingStart::LEFT, WritingStart::RIGHT] {
                let mut nav = Navigation::default();
                let scale = m.page_scale() * 1.25;
                let limits = |g: Geometry| Limits::new(g.canvas.w, g.canvas.h, m.page_scale()).with_shelf(g.canvas.x);
                nav.applied(limits(old), start);
                let x = if start.right() {
                    start.edge() - f64::from(old.canvas.w) / scale
                } else {
                    35. + f64::from(old.canvas.x) / scale
                };
                let view = Viewport::with_offset(scale, x, 125.).unwrap();
                let crop = nav.reflow(limits(opened), view, scale, start);
                let anchor = |v: Viewport, g: Geometry| {
                    v.scroll_x_pt()
                        + if start.right() { f64::from(g.canvas.w) / scale } else { -f64::from(g.canvas.x) / scale }
                };
                assert!((anchor(crop, opened) - anchor(view, old)).abs() < 1e-8);
                assert_eq!(crop.scroll_y_pt(), view.scroll_y_pt());
                assert_eq!(crop.scale(), view.scale());
            }
            b.route(Act::Cancel, false, None);
            assert_eq!(geometry(&b), old);
        }
    }
}

#[test]
fn pen_quick_steps_are_exact_and_custom_width_and_channel_limits_are_not_snapped() {
    let saved = PenPalette::new(vec![Pen { kind: PenKind::Pen, color: [0, 1, 255], width_mm: 0.42 }], 0).unwrap();
    let mut b = Browser::default();
    b.form(FormKind::Pen(saved.clone()), "");
    let initial = scene(&b, &saved, 1440, 960, 0);
    let mut widths = vec![];
    for cell in &initial.cells {
        if let Some(Act::Preset(Edit::Width(width))) = cell.action {
            assert!(WIDTHS.contains(&width));
            assert!(!cell.selected);
            widths.push(width);
        }
    }
    assert_eq!(widths, [0.4, 0.5, 0.25, 0.35, 0.5, 0.7, 1.]);
    Edit::Fine(true).apply(b.form.as_mut().unwrap());
    let fine = scene(&b, &saved, 1440, 960, 0);
    for cell in fine.cells {
        if let Some(Intent::Channel(k, step)) = cell.intent {
            let off = k == 0 && step < 0 || k == 2 && step > 0;
            assert_eq!(cell.action.is_none(), off);
            assert_eq!(cell.role == Role::Disabled, off);
        }
    }
    assert_eq!(b.form.as_ref().unwrap().confirm().unwrap(), LibraryAction::SetPens { pens: saved });
}
