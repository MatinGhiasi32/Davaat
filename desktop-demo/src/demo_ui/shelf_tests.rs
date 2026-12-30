use super::*;
use crate::demo_ui::painter::{Align, Cache, Rgb, Surface, EDGE, OFF, TEXT};
use crate::demo_ui::shelf::{Shelf, Tile};
use LibraryKind::Page;

struct Probe {
    geometry: Geometry,
    fills: Vec<(Box2, Rgb)>,
    patches: Vec<(Box2, Rgb)>,
    labels: Vec<(Box2, String, Align)>,
    styles: Vec<(Box2, Rgb, i32, i32)>,
}
impl Probe {
    fn bounds(&self, b: Box2) {
        let c = self.geometry.canvas;
        let client = self.geometry.client();
        assert!(
            b.x >= 0 && b.y >= 0 && b.w > 0 && b.h > 0 && b.x + b.w <= client.w && b.y + b.h <= client.h,
            "{b:?} outside {client:?}"
        );
        assert!(b.y + b.h <= c.y || b.x + b.w <= c.x || b.x >= c.x + c.w, "{b:?} covers {c:?}");
    }
}
impl Surface for Probe {
    fn fill(&mut self, b: Box2, c: Rgb) -> Result<(), ()> {
        self.bounds(b);
        self.fills.push((b, c));
        Ok(())
    }
    fn patch(&mut self, b: Box2, pixels: &[u8]) -> Result<(), ()> {
        self.bounds(b);
        assert_eq!(pixels.len(), (4 * b.w * b.h) as usize);
        let i = 4 * ((b.h / 2) * b.w + b.w / 2) as usize;
        self.patches.push((b, [pixels[i + 2], pixels[i + 1], pixels[i]]));
        Ok(())
    }
    fn label(&mut self, b: Box2, s: &str, color: Rgb, size: i32, weight: i32, a: Align) -> Result<(), ()> {
        self.bounds(b);
        assert!(matches!(size, 12 | 14 | 15 | 16 | 18));
        assert!(matches!(weight, 400 | 600));
        self.labels.push((b, s.into(), a));
        self.styles.push((b, color, size, weight));
        Ok(())
    }
}
fn inspect(scene: &Chrome, cache: &mut Cache, draw: bool) -> Probe {
    let mut surface = Probe { geometry: scene.geometry, fills: vec![], patches: vec![], labels: vec![], styles: vec![] };
    let m = scene.geometry.metrics;
    for (i, c) in scene.cells.iter().enumerate() {
        let b = c.rect;
        surface.bounds(b);
        if c.action.is_none() {
            continue;
        }
        let band_slack = i32::from(b.y < scene.geometry.canvas.y); // fractional-DPI band uses differences of rounded edges.
        assert!(b.w + band_slack >= m.px(40) && b.h + band_slack >= m.px(40), "small hit {b:?}");
        let expected = (!c.disabled(scene.cells[0].role == Role::Loss)).then_some(i);
        for (x, y) in [(0, 0), (b.w / 2, b.h / 2), (b.w - 1, b.h - 1)] {
            assert_eq!(scene.hit(f64::from(b.x + x), f64::from(b.y + y)), expected, "{} {b:?}", c.text);
        }
        for other in scene.cells[i + 1..].iter().filter(|o| o.action.is_some()) {
            let a = other.rect;
            assert!(
                a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y,
                "overlapping hits {b:?} {a:?}"
            );
        }
    }
    if draw {
        scene.draw(&mut surface, cache).unwrap();
    }
    surface
}

#[test]
fn every_row_mode_fits_at_scale_and_keeps_its_live_choices_inside_the_columns() {
    let mut cache = Cache::default();
    let mut sample = Sample::new(64, 39, 64);
    sample.pages.next_offset = Some(128);
    let mut lists = sample.lists();
    lists.pages.as_mut().unwrap().offset = 64;
    for dpi in [96, 110, 120, 144, 192, 240, 288] {
        let m = Metrics::new(dpi);
        for (w, h) in [(480, 530), (720, 880), (999, 530), (1000, 530), (1440, 880)] {
            let g = Geometry::new(m, m.px(w), m.px(h)).unwrap();
            for row in [&sample.books.rows[0], &sample.sections.rows[63], &sample.pages.rows[39]] {
                let mut shelf = Shelf::default();
                shelf.open = row.kind != Page || w >= 1000;
                let g = shelf.geometry(g);
                for mode in ["actions", "rename", "delete", "move", "new"] {
                    let mut panel = sample.panel();
                    shelf.close_row();
                    let form = match mode {
                        "move" => {
                            shelf.moving = Some(row.clone());
                            None
                        }
                        "new" => {
                            shelf.creating = Some(row.kind);
                            Some(Form::new(FormKind::New(row.kind, row.parent), ""))
                        }
                        _ => {
                            shelf.picked = Some(row.clone());
                            match mode {
                                "rename" => Some(Form::new(FormKind::Rename(row.id), "طرح ۲ Studio")),
                                "delete" => Some(Form::new(FormKind::Delete(row.id), "")),
                                _ => None,
                            }
                        }
                    };
                    panel.form = form.as_ref();
                    let scene = panel.workspace(g, &lists, &Widths::default(), None, false, &shelf);
                    inspect(&scene, &mut cache, dpi == 96 && w == 480 || dpi == 192 && w == 1440);
                    let has = |a| scene.cells.iter().any(|c| c.action.as_ref() == Some(&a));
                    match mode {
                        "actions" => assert!(
                            has(Act::Rename) && has(Act::Move) && has(Act::Delete),
                            "{:?} at {dpi}, {w}x{h}",
                            row.kind
                        ),
                        "move" => assert!(has(Act::Cancel)),
                        _ => assert!(has(Act::Confirm) && has(Act::Cancel)),
                    }
                }
            }
        }
    }
}

#[test]
fn name_fields_measure_the_logical_end_and_rtl_caret_without_overflow() {
    let sample = Sample::new(3, 1, 1);
    let mut shelf = Shelf::default();
    shelf.picked = Some(sample.pages.rows[1].clone());
    let mut cache = Cache::default();
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        let g = Geometry::new(m, m.px(1440), m.px(880)).unwrap();
        for name in
            ["برنامه‌ریزی", "طرح ۲ Studio", "نور و سایه", "English", "نام بسیار طولانی برای یک دفتر تازه با نام تازه"]
        {
            let form = Form::new(FormKind::Rename(1001), name);
            let mut p = sample.panel();
            p.form = Some(&form);
            let scene = p.workspace(g, &sample.lists(), &Widths::default(), None, false, &shelf);
            let f = scene.cells.iter().find(|c| matches!(c.nav, Some(Nav::Shelf(Tile::Field(_))))).unwrap().rect;
            assert_eq!((f.w, f.h), (m.px(206), m.px(40)));
            let s = inspect(&scene, &mut cache, true);
            let (b, label, align) = s.labels.iter().find(|(b, _, _)| b.y == f.y && b.h == f.h).unwrap();
            assert!(name.ends_with(label));
            let caret = s.fills.iter().find(|(r, c)| r.y == f.y + m.px(9) && r.h == m.px(22) && *c == TEXT).unwrap().0;
            let width = m.px(8 * label.chars().count() as i32);
            if name_is_rtl(name) {
                assert_eq!(*align, Align::Field { rtl: true });
                assert!(caret.x + caret.w < b.x + b.w - width);
            } else {
                assert_eq!(*align, Align::Field { rtl: false });
                assert!(caret.x > b.x + width);
            }
        }
    }
}

#[test]
fn loss_dims_both_flags_and_subpage_branch_and_only_acknowledgement_hits() {
    let a = Sample::new(3, 1, 1);
    let m = Metrics::new(96);
    let shelf = Shelf { open: true, ..Shelf::default() };
    let g = shelf.geometry(Geometry::new(m, 1440, 880).unwrap());
    let mut p = a.panel();
    p.lost = 2;
    let scene = p.workspace(g, &a.lists(), &Widths::default(), None, false, &shelf);
    let s = inspect(&scene, &mut Cache::default(), true);
    for x in [0, 1436] {
        assert!(s.fills.iter().any(|(b, c)| b.x == x && b.w == 4 && b.h == 44 && *c == OFF));
    }
    assert!(s.fills.iter().any(|(b, c)| b.x == 1226 && b.h == 10 && *c == EDGE));

    // On the hidden strip the warning is the entire hit. Even its second
    // line, showing the sticky shape, acknowledges the same exact count.
    let mut cache = Cache::default();
    for dpi in [96, 101, 110, 120, 144, 192, 240, 288] {
        let m = Metrics::new(dpi);
        for h in [232, 880] {
            let g = Geometry::layout(m, m.px(320), m.px(h), true).unwrap();
            for lost in [1, 2, 9999, usize::MAX] {
                let mut p = a.panel();
                p.lost = lost;
                p.shape = Some(Shape::Rectangle);
                let scene = p.scene(g, 0);
                validate(&scene);
                assert_eq!(scene.cells.len(), 1);
                assert!(scene.cells[0].action == Some(Act::Acknowledge(lost)));
                let probe = inspect(&scene, &mut cache, true);
                let [first, second, ok] = &probe.labels[..] else { panic!("two lines and OK") };
                assert!(first.1.starts_with(&format!("{lost} stroke")));
                assert!(first.1.contains("not saved") || second.1.starts_with("Not saved"));
                assert!(second.1.ends_with("Rectangle active"));
                assert_eq!(ok.1, "OK");
                assert_eq!(first.0.y + first.0.h, second.0.y);
                assert!(second.0.x + second.0.w <= ok.0.x);
                assert_eq!(probe.styles[1].1, painter::WARNING);
                for (rect, label, _) in &probe.labels {
                    assert!(rect.w >= m.px(8 * label.chars().count() as i32));
                    assert_eq!(scene.hit(rect.x.into(), rect.y.into()), Some(0));
                }
            }
        }
    }
}

#[test]
fn quiet_tabs_and_plus_follow_the_exact_live_actions() {
    let mut sample = Sample::new(4, 2, 2);
    sample.sections.rows[0].color = [216, 155, 43];
    let mut cache = Cache::default();
    let m = Metrics::new(96);
    let g = Geometry::new(m, 1440, 880).unwrap();
    let row = sample.pages.rows[2].clone();
    let section = sample.sections.rows[1].clone();
    let book = sample.books.rows[0].clone();
    for (moving, form, live_tabs) in [
        (None, None, true),
        (Some(row.clone()), None, true),
        (Some(book.clone()), None, false),
        (Some(section.clone()), None, false),
        (None, Some(FormKind::Rename(book.id)), false),
        (None, Some(FormKind::Delete(book.id)), false),
        (None, Some(FormKind::New(LibraryKind::Notebook, None)), false),
    ] {
        let plus = moving.is_none() && form.is_none();
        let mut shelf = Shelf { open: true, moving, ..Shelf::default() };
        let mut p = sample.panel();
        let f = form.map(|kind| Form::new(kind, ""));
        if let Some(editor) = &f {
            p.form = Some(editor);
            if matches!(editor.kind, FormKind::New(..)) {
                shelf.creating = Some(LibraryKind::Notebook);
            } else {
                shelf.picked = Some(book.clone());
            }
        }
        let scene = p.workspace(shelf.geometry(g), &sample.lists(), &Widths::default(), None, false, &shelf);
        let rendered = inspect(&scene, &mut cache, true);
        for c in &scene.cells {
            let live = match c.nav {
                Some(Nav::Tab { .. } | Nav::Book(_) | Nav::Overflow) => live_tabs,
                Some(Nav::Plus) => plus,
                _ => continue,
            };
            assert_eq!(c.action.is_some(), live);
            assert_ne!(c.disabled(false), live);
            assert_eq!(scene.hit((c.rect.x + 10).into(), (c.rect.y + 10).into()).is_some(), live);
        }
        let amber = if live_tabs { [85, 62, 22] } else { [44, 34, 18] };
        assert!(rendered.fills.iter().any(|(b, c)| b.y == 75 && *c == amber));
        assert!(rendered.fills.iter().any(|(b, c)| b.y == 71 && *c == [34, 122, 132]));
        let ink = if plus { painter::SOFT } else { OFF };
        // The 1.6 DIP stroke straddles the two middle pixels at 1x.
        let center = shapes::mix(painter::CHROME, ink, 0.8);
        assert!(rendered.patches.iter().any(|(b, c)| b.y == 80 && b.w == 18 && *c == center));
    }
}

#[test]
fn only_the_open_menu_has_white_dots_and_move_reuses_the_normal_row_art() {
    let mut a = Sample::new(4, 2, 2);
    a.books.rows.push(LibraryRow { id: 11, name: "Other".into(), ..a.books.rows[0].clone() });
    let m = Metrics::new(96);
    let mut cache = Cache::default();
    for row in [&a.books.rows[0], &a.sections.rows[1], &a.pages.rows[2]] {
        let mut shelf = Shelf { open: true, picked: Some(row.clone()), ..Shelf::default() };
        let g = shelf.geometry(Geometry::new(m, 1440, 880).unwrap());
        let scene = a.panel().workspace(g, &a.lists(), &Widths::default(), None, false, &shelf);
        let render = inspect(&scene, &mut cache, true);
        let mut dots = 0;
        for c in &scene.cells {
            let Some(Act::OpenPageMenu(target) | Act::ShelfDots(target)) = &c.action else { continue };
            let expected = if target == row { TEXT } else { painter::SOFT };
            let b = c.rect;
            assert!(render.patches.iter().any(|(r, ink)| r.w == 20
                && r.x + 10 == b.x + b.w / 2
                && r.y + 10 == b.y + b.h / 2
                && *ink == expected));
            dots += 1;
        }
        assert_eq!(dots, 3);
        shelf.moving = shelf.picked.take();
        let moving = a.panel().workspace(g, &a.lists(), &Widths::default(), None, false, &shelf);
        let render = inspect(&moving, &mut cache, true);
        assert_eq!(render.labels.iter().filter(|(_, name, _)| name.contains("above")).count(), 1);
        let indent = match row.kind {
            LibraryKind::Notebook => 48,
            LibraryKind::Section => 80,
            Page => 18,
        };
        let x = if row.kind == Page { g.panel.x } else { 0 };
        assert!(render.labels.iter().any(|(b, name, _)| b.x == x + indent && name == "Here, at the end"));
        assert!(moving.cells.iter().any(|c| matches!(c.action, Some(Act::Put(_, Placement::Before(_))))
            && match row.kind {
                LibraryKind::Notebook => matches!(c.nav, Some(Nav::Shelf(Tile::Book(..)))),
                LibraryKind::Section => matches!(c.nav, Some(Nav::Shelf(Tile::Section(..)))),
                Page => matches!(c.nav, Some(Nav::Page { indent: 1, .. })),
            }));
    }
}

#[test]
fn review_2_empty_move_destinations_differ_even_with_duplicate_names_and_hidden_tabs() {
    // With Export in the band and the active ninth tab reserved, one of
    // the two duplicates now fits at 1440. Both fit at 1600, neither at 720.
    for w in [1600, 1440, 720] {
        let g = Geometry::new(Metrics::new(96), w, 880).unwrap();
        let mut sample = Sample::new(1, 0, 9);
        let mut shelf = Shelf::default();
        shelf.moving = sample.pages.rows.pop();
        for (i, name) in [(0, "Clay"), (1, "Drawing"), (6, "Studio"), (7, "Studio")] {
            sample.sections.rows[i].name = name.into();
        }
        let mut cache = Cache::default();
        let mut pictures = Vec::new();
        for i in [0, 1, 6, 7] {
            let dest = &sample.sections.rows[i];
            let mut lists = sample.lists();
            let make = |lists: &Lists<'_>| sample.panel().workspace(g, lists, &Widths::default(), None, false, &shelf);
            let mut pages = lists.pages.take().unwrap();
            assert!(!make(&lists).cells.iter().any(|c| matches!(c.action, Some(Act::Put(..)))));
            pages.parent = Some(dest.id);
            lists.pages = Some(pages);
            let scene = make(&lists);
            let has = |a| scene.cells.iter().any(|c| c.action.as_ref() == Some(&a));
            assert!(has(Act::Put(Some(dest.id), Placement::End)));
            assert!(scene
                .cells
                .iter()
                .any(|c| c.selected && matches!(c.nav, Some(Nav::Tab { destination: false, .. }))));
            assert_eq!(has(Act::Section(dest.id, None)), w == 1600 || w == 1440 && i < 7 || i < 6);
            if has(Act::Section(dest.id, None)) {
                assert!(scene.cells.iter().any(|c| !c.selected
                    && c.action == Some(Act::Section(dest.id, None))
                    && matches!(c.nav, Some(Nav::Tab { destination: true, .. }))));
            } else {
                assert!(has(Act::Sections(sample.position.notebook.0)));
            }
            let probe = inspect(&scene, &mut cache, true);
            let words: Vec<_> = probe
                .labels
                .into_iter()
                .filter(|(b, _, _)| b.x >= g.panel.x && b.y >= g.panel.y)
                .map(|(_, word, _)| word)
                .collect();
            assert!(words.contains(&dest.name) && words.contains(&format!("Tab {}", i + 1)), "{words:?}");
            assert!(!pictures.contains(&words));
            pictures.push(words);
        }
    }
}

fn editing_scene(name: &str) -> Chrome {
    let sample = Sample::new(3, 1, 1);
    let mut shelf = Shelf::default();
    shelf.picked = Some(sample.pages.rows[1].clone());
    let form = Form::new(FormKind::Rename(1001), name);
    let mut panel = sample.panel();
    panel.form = Some(&form);
    panel.workspace(
        Geometry::new(Metrics::new(96), 1440, 880).unwrap(),
        &sample.lists(),
        &Widths::default(),
        None,
        false,
        &shelf,
    )
}

#[test]
fn review_7_cropped_latin_tail_keeps_persian_direction_without_stranded_marks() {
    // The test surface fits 22 scalars. A naive crop starts at the accent.
    for (base, mark) in [("ب", '\u{0650}'), ("a", '\u{0301}')] {
        let tail = "abcdefghijklmnopqrstu";
        let s = editing_scene(&format!("طرح بسیار طولانی {base}{mark}{tail}"));
        let probe = inspect(&s, &mut Cache::default(), true);
        let (_, word, align) = probe.labels.iter().find(|(_, s, _)| s.ends_with(tail)).unwrap();
        assert_eq!(word, tail);
        assert!(!name_is_rtl(word) && align.rtl(word));
    }
}

#[test]
fn review_8_failed_measurement_cannot_finish_a_paint() {
    use crate::demo_ui::painter::{fit_name, measured};
    struct Failed;
    impl Surface for Failed {
        fn advance(&mut self, _: &str, _: Metrics) -> Result<i32, ()> {
            measured(false, 0)
        }
        fn fill(&mut self, _: Box2, _: Rgb) -> Result<(), ()> {
            Ok(())
        }
        fn patch(&mut self, _: Box2, _: &[u8]) -> Result<(), ()> {
            Ok(())
        }
        fn label(&mut self, _: Box2, _: &str, _: Rgb, _: i32, _: i32, _: Align) -> Result<(), ()> {
            Ok(())
        }
    }
    assert_eq!(measured(true, 0), Ok(0));
    assert!(measured(false, 180).is_err() && measured(true, -1).is_err());
    let sample = Sample::new(1, 0, 2);
    assert!(Widths::measure(&sample.lists(), |_| measured(false, 0)).is_err());
    assert!(fit_name("Long title", 20, |s| measured(s == "Long title", 100)).is_err());
    assert!(editing_scene("طرح").draw(&mut Failed, &mut Cache::default()).is_err());
}

#[test]
fn review_9_reused_rectangles_bind_the_item_operation_and_destination_not_the_typing() {
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let mut pictures = vec![];
    for id in [1001, 2020] {
        let mut sample = Sample::new(2, 1, 2);
        sample.pages.rows[0].level = 1;
        sample.pages.page = Some(id);
        sample.pages.rows[1].id = id;
        super::super::tests::with_level_actions(&mut sample.pages, id);
        let mut shelf = Shelf::default();
        shelf.picked = Some(sample.pages.rows[1].clone());
        let make = |shelf: &Shelf, form: Option<&Form>| {
            let mut panel = sample.panel();
            panel.form = form;
            let mut scene = panel.workspace(g, &sample.lists(), &Widths::default(), None, false, shelf);
            scene.targets.scope =
                Some(nightink::demo_bridge::LibraryScope { opening: 1, activation: 1, page: Some(id) });
            scene
        };
        let mut cells = Vec::new();
        let mut record = |scene: &Chrome, act: Act| {
            let c = scene.cells.iter().find(|c| c.action.as_ref() == Some(&act)).unwrap();
            cells.push((c.rect, scene.targets.of(c)));
        };
        let menu = make(&shelf, None);
        for a in [Act::Rename, Act::Move, Act::Delete, Act::Indent, Act::Outdent, Act::Page(LibraryAction::NewPage)] {
            record(&menu, a);
        }
        let mut form = Form::new(FormKind::Rename(id), "");
        for text in ["1", "Different text"] {
            form.text = text.encode_utf16().collect();
            record(&make(&shelf, Some(&form)), Act::Confirm);
        }
        form.kind = FormKind::Delete(id);
        let del = make(&shelf, Some(&form));
        record(&del, Act::Confirm);
        record(&del, Act::Cancel);
        shelf.moving = shelf.picked.take();
        let movement = make(&shelf, None);
        record(&movement, Act::Put(Some(101), Placement::End));
        record(&movement, Act::Put(Some(101), Placement::Before(1000)));
        assert!(cells[6] == cells[7]);
        pictures.push(cells);
    }
    for ((r, a), (s, b)) in pictures[0].iter().zip(&pictures[1]) {
        assert!(r == s && a != b);
    }
    let key = |section| Form::new(FormKind::New(Page, Some(section)), "").target();
    assert_ne!(key(10), key(11));
}


#[test]
fn row_menu_actions_fit_the_inner_card_at_minimum_height() {
    let mut a = Sample::new(32, 13, 16);
    let id = a.pages.rows[13].id;
    super::super::tests::with_level_actions(&mut a.pages, id);
    let mut cache = Cache::default();
    for dpi in [96, 100, 102, 110, 120, 144, 192, 288] {
        let m = Metrics::new(dpi);
        for row in [&a.books.rows[0], &a.sections.rows[10], &a.pages.rows[13]] {
            let shelf = Shelf { open: row.kind != Page, picked: Some(row.clone()), ..Default::default() };
            let g = shelf.geometry(Geometry::new(m, m.px(480), m.px(530)).unwrap());
            let s = a.panel().workspace(g, &a.lists(), &Widths::default(), None, false, &shelf);
            inspect(&s, &mut cache, true);
            let card = s.cells.iter().find(|c| c.nav == Some(Nav::RowMenu)).unwrap().rect;
            assert_eq!(card.w, m.px(216));
            let inner = card.inset(m.px(1), m.px(1));
            let mut count = 0;
            for c in s.cells.iter().filter(|c| matches!(c.nav, Some(Nav::Shelf(Tile::Export { .. } | Tile::Format { .. }
                | Tile::Rename(_) | Tile::Move(_) | Tile::Delete(_) | Tile::Indent | Tile::Outdent | Tile::Duplicate)))
                || c.text == "Export notebook") {
                let r = c.rect;
                assert_eq!(r.h, m.px(44));
                assert!(r.w >= m.px(44) && r.x >= inner.x && r.x + r.w <= inner.x + inner.w
                    && r.y >= inner.y && r.y + r.h <= inner.y + inner.h, "{}: {r:?} outside {inner:?}", c.text);
                count += 1;
            }
            assert_eq!(count, match row.kind { LibraryKind::Notebook => 4, LibraryKind::Section => 5, Page => 8 });
        }
    }
}

#[test]
fn menu_highlight_is_not_a_second_active_row_and_format_has_its_own_field() {
    let mut sample = Sample::new(3, 0, 2);
    sample.pages.rows[0].color = [194, 91, 201]; // page colour differs from the active section
    sample.pages.rows[0].name = "Mirrors".into();
    sample.pages.rows[1].name = "Angles".into();
    sample.sections.rows[0].name = "Projects".into();
    sample.sections.rows[1].name = "Optics".into();
    let color = sample.sections.rows[1].color;
    let mut cache = Cache::default();
    for dpi in [96, 110, 144, 192, 288] {
        let m = Metrics::new(dpi);
        for (row, active, selected) in [
            (&sample.pages.rows[1], "Mirrors", "Angles"),
            (&sample.sections.rows[0], "Optics", "Projects"),
            (&sample.pages.rows[0], "Mirrors", "Mirrors"),
            (&sample.sections.rows[1], "Optics", "Optics"),
        ] {
            let page = row.kind == Page;
            let shelf = Shelf { open: true, picked: Some(row.clone()), ..Shelf::default() };
            let g = shelf.geometry(Geometry::new(m, m.px(1440), m.px(880)).unwrap());
            let scene = sample.panel().workspace(g, &sample.lists(), &Widths::default(), None, false, &shelf);
            let proof = inspect(&scene, &mut cache, true);
            let x = if page { g.panel.x } else { 0 };
            let label = |name| proof.labels.iter().find(|(b, s, _)| b.y >= g.canvas.y && s == name).unwrap().0;
            let title = label(selected);
            assert!(proof.styles.contains(&(title, TEXT, 15, if selected == active { 600 } else { 400 })));
            assert!(proof.styles.contains(&(label(active), TEXT, 15, 600)));
            let stripe = if page { g.panel.x + g.panel.w - m.px(4) } else { 0 };
            let bars: Vec<_> = proof.fills.iter().filter(|(r, _)| r.x == stripe && r.w == m.px(4) && r.y >= g.canvas.y).collect();
            assert_eq!(bars.len(), 1);
            assert_eq!((bars[0].0.y, bars[0].1), (label(active).y, color));
            if active != selected && page {
                assert!(!proof.patches.iter().any(|(b, _)| b.x == x && b.y == title.y - m.px(8)));
            }
            for c in scene.cells.iter().filter(|c| matches!(c.nav, Some(Nav::Shelf(Tile::Export { .. } | Tile::Move(_) | Tile::Rename(_))))) {
                let b = label(&c.text);
                assert!(b.x >= c.rect.x && b.x + b.w <= c.rect.x + c.rect.w);
                if c.text.starts_with("Export") { assert_eq!(b.x, c.rect.x + m.px(9)); }
            }
            let format = scene.cells.iter().find(|c| matches!(c.nav, Some(Nav::Shelf(Tile::Format { .. })))).unwrap();
            assert_eq!((format.rect.w, format.rect.h), (m.px(94), m.px(44)));
            let field = label("PDF: A4");
            assert_eq!(field.h, m.px(32));
            assert_eq!(field.x, format.rect.x + m.px(4));
            assert!(proof.fills.contains(&(field, painter::RAISED)));
            assert!(proof.styles.contains(&(field, TEXT, 14, 400)));
        }
    }
}

#[test]
fn new_section_dims_page_count_and_both_arrows_until_dismissed() {
    let sample = Sample::new(4, 1, 1);
    let g = Geometry::new(Metrics::new(96), 1100, 680).unwrap();
    let mut shelf = Shelf { open: true, ..Default::default() };
    let form = Form::new(FormKind::TabSection(sample.position.notebook.0), "");
    for editing in [false, true, false] {
        let mut panel = sample.panel();
        panel.form = editing.then_some(&form);
        shelf.creating = editing.then_some(LibraryKind::Section);
        let scene = panel.workspace(shelf.geometry(g), &sample.lists(), &Widths::default(), None, false, &shelf);
        let paint = inspect(&scene, &mut Cache::default(), true);
        for nav in [Nav::Up, Nav::Count, Nav::Down] {
            let cell = scene.cells.iter().find(|c| c.nav == Some(nav)).unwrap();
            assert_eq!(cell.disabled(false), editing);
            assert_eq!(cell.action.is_some(), nav != Nav::Count && !editing);
            if nav == Nav::Count {
                let color = if editing { OFF } else { painter::SOFT };
                assert!(paint.styles.contains(&(cell.rect, color, 14, 400)));
            }
        }
    }
}

#[test]
fn overflow_preserves_the_toggle_and_selected_pen_beside_guarded_edits() {
    let sample = fixture(); // 16 presets, with the last one active
    let mut cache = Cache::default();
    for dpi in [96, 110, 120, 144, 192, 240] {
        let m = Metrics::new(dpi);
        for (width, height) in [(480, 880), (584, 880), (720, 880), (480, 232), (584, 232), (720, 232)] {
            for strip in [false, true] {
                let g = Geometry::layout(m, m.px(width), m.px(height), strip).unwrap();
                let band = |selected| {
                    let mut panel = normal(&sample);
                    let pos = Sample::new(1, 0, 1).position;
                    panel.position = Some(&pos);
                    panel.ink_selected = selected;
                    let mut scene = Chrome { targets: Default::default(), section_line: None, geometry: g,
                        cells: Vec::new(), has_bitmap: true };
                    assert!(panel.band(&mut scene));
                    scene
                };
                let plain = band(false);
                let edit = band(true);
                inspect(&plain, &mut cache, false);
                inspect(&edit, &mut cache, dpi == 96);
                assert_eq!(plain.cells.len(), edit.cells.len());
                for (before, after) in plain.cells.iter().zip(&edit.cells) {
                    assert_eq!(before.rect, after.rect);
                    if before.role == Role::Pen {
                        assert_eq!(before.art, after.art);
                    }
                }
                assert!(plain.cells.iter().any(|c| c.selected && c.action == Some(Act::EditPen)));
                assert!(edit.cells.iter().any(|c| c.action == Some(Act::Pen(15))));
                let toggle = |scene: &Chrome| scene.cells.iter().find(|c| c.action == Some(Act::TogglePanel)).unwrap().rect;
                assert_eq!(toggle(&plain), toggle(&edit));
                if width < 584 {
                    assert!(!edit.cells.iter().any(|c| matches!(c.action, Some(Act::DeleteInk | Act::CutInk))));
                    continue; // Selection actions live in Tools here.
                }
                let proof = PanelPaint::default();
                proof.presented_commands(&plain, || 100);
                proof.presented_commands(&edit, || 500);
                for action in [Act::CopyInk, Act::CutInk, Act::DeleteInk] {
                    let (i, c) = edit.cells.iter().enumerate().find(|(_, c)| c.action.as_ref() == Some(&action)).unwrap();
                    let r = c.rect;
                    let hit = |t| proof.command_hit(&edit, (r.x + r.w / 2).into(), (r.y + r.h / 2).into(), Some(t), || 750);
                    assert!(hit(499).is_none() && hit(699).is_none());
                    assert_eq!(hit(700), Some(i));
                }
            }
        }
    }
}

#[test]
fn smallest_strip_reaches_all_clipboard_actions_through_show_and_more() {
    let pens = fixture().pens;
    let m = Metrics::new(96);
    for height in [180, 232, 880] {
        let mut b = browser::Browser::default();
        b.position = Some(Sample::new(1, 0, 1).position);
        b.strip = true;
        let mut needed = vec![Act::CopyInk, Act::CutInk, Act::DeleteInk, Act::PasteInk];
        for step in 0..32 {
            let g = b.geometry(m, 320, height, false).unwrap();
            let scene = b.scene(g, ExportMode::A4, Some(&pens), Default::default(), Default::default(),
                Default::default(), Some(&[7]), 0, None);
            inspect(&scene, &mut Cache::default(), false);
            assert_eq!(scene.targets.ink.as_deref(), Some(&[7][..]));
            if step == 0 {
                assert!(scene.cells.iter().any(|c| c.text == "Show" && c.action == Some(Act::TogglePanel)));
                b.toggle_strip();
                continue;
            }
            needed.retain(|a| !scene.cells.iter().any(|c| c.action.as_ref() == Some(a)));
            if needed.is_empty() { break; }
            let next = scene.cells.iter().find(|c| c.text == "More").unwrap();
            let Some(Act::PanelPage(page)) = next.action else { panic!("clipboard unreachable at {height}") };
            b.panel_page = page;
        }
        assert!(needed.is_empty());
    }
}

#[test]
fn compact_done_follows_the_open_section_even_without_tabs_or_a_list_query() {
    use nightink::demo_bridge::{LibraryScope, LibraryVersion};
    let a = Sample::new(1, 0, 1);
    let mut b = browser::Browser::default();
    // Cold open; another section; a new colour on that same section; no colour.
    for (revision, section, color, fill) in [
        (1, 100, Some([47, 167, 181]), [34, 122, 132]),
        (2, 101, Some([216, 155, 43]), [143, 102, 28]),
        (3, 101, Some([194, 91, 201]), [163, 76, 169]),
        (4, 102, None, painter::RAISED),
    ] {
        let mut position = a.position.clone();
        position.section.0 = section;
        let scope = LibraryScope { opening: 1, activation: section as u64, page: Some(section + 900) };
        b.follow(LibraryVersion {
            scope, revision, position: Some(position), section_color: color,
            palette: a.pages.pens.clone(), resume: None, start: Default::default(), whole_eraser: false,
        }, revision != 3);
        for (w, h) in [(320, 232), (800, 400), (480, 650)] {
            let m = Metrics::new(96);
            b.fit_client(m, w, h, true, false);
            b.form(FormKind::Pen(a.pages.pens.clone()), "");
            let g = b.geometry(m, w, h, false).unwrap();
            let scene = b.scene(g, ExportMode::A4, Some(&a.pages.pens), Default::default(), Default::default(),
                Default::default(), None, 0, None);
            let done = scene.cells.iter().find(|c| c.action == Some(Act::Confirm)).unwrap().rect;
            let probe = inspect(&scene, &mut Cache::default(), true);
            assert!(probe.fills.iter().any(|(r, c)| done.contains(r.x.into(), r.y.into()) && *c == fill));
            b.route(Act::Cancel, false, None);
        }
    }
}

#[path = "leftovers_tests.rs"]
mod leftovers_tests;

#[path = "backup_tests.rs"]
mod backup_checks;
