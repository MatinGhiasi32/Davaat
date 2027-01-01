use super::pages::{Lists, Nav, Widths};
use super::paint::PanelPaint;
use super::tests::{fixture, normal, repaint, validate};
use super::*;
use crate::demo_lifecycle::PaintTag;
use nightink::library::{name_is_rtl, ListRows};

struct Sample {
    books: LibrarySnapshot,
    sections: LibrarySnapshot,
    pages: LibrarySnapshot,
    position: PagePosition,
}
impl Sample {
    fn new(total: usize, index: usize, n: usize) -> Self {
        let make = |count: usize, id, parent, kind| {
            let mut s = fixture();
            s.rows = (0..count)
                .map(|i| LibraryRow {
                    id: id + i as Id,
                    parent,
                    kind,
                    name: format!("Name {i}"),
                    starred: false, name_truncated: false,
                    color: [47, 167, 181],
                    level: (i % 3) as i64,
                    deleted: None,
                })
                .collect();
            s.page = Some(1000 + index as Id);
            s.next_offset = None;
            s.pens = PenPalette::default();
            s
        };
        let books = make(1, 10, None, LibraryKind::Notebook);
        let sections = make(n, 100, Some(10), LibraryKind::Section);
        let section = sections.rows.last().unwrap();
        let pages = make(total, 1000, Some(section.id), LibraryKind::Page);
        let position = PagePosition {
            notebook: (10, "Studio".into()),
            section: (section.id, section.name.clone()),
            index,
            total,
            previous: (index > 0).then_some(999 + index as Id),
            next: (index + 1 < total).then_some(1001 + index as Id),
        };
        Self { books, sections, pages, position }
    }
    fn lists(&self) -> Lists<'_> {
        Lists {
            owner: None,
            books: Some(ListRows { snapshot: &self.books, parent: None, offset: 0 }),
            sections: Some(ListRows { snapshot: &self.sections, parent: Some(10), offset: 0 }),
            pages: Some(ListRows { snapshot: &self.pages, parent: Some(self.position.section.0), offset: 0 }),
        }
    }
    fn panel(&self) -> Panel<'_> {
        let mut p = normal(&self.pages);
        p.selected = None;
        p.status = "";
        p.position = Some(&self.position);
        p
    }
    fn scene(&self, g: Geometry, first: Option<usize>) -> Chrome {
        let lists = self.lists();
        self.panel().notebook(g, &lists, &Widths::measure(&lists, |_| Ok(g.metrics.px(70))).unwrap(), first, false)
    }
}

#[test]
fn accepted_sections_pages_status_and_action_ids_share_one_physical_layout() {
    for dpi in [96, 120, 144, 192, 240, 288] {
        let m = Metrics::new(dpi);
        for (w, h) in [(1440, 880), (720, 880), (584, 320), (480, 530)] {
            let g = Geometry::new(m, m.px(w), m.px(h)).unwrap();
            // Very short clients still use the compact fallback, but the
            // page-only layout must continue to fit its previous minimum.
            assert_eq!(Geometry::fits_lists(m,g.client().w,g.client().h), h>=530);
            for (count, index) in [(1, 0), (12, 4), (12, 10)] {
                let a = Sample::new(11, index, count);
                let scene = a.scene(g, None);
                validate(&scene);
                assert_eq!(scene.section_line, Some([34, 122, 132]));
                let has = |act| scene.cells.iter().any(|c| c.action.as_ref() == Some(&act));
                assert!(has(Act::Section(a.position.section.0, None)) && has(Act::Shelf) && has(Act::ToggleList));
                assert!(has(if count == 1 { Act::NewSection(10) } else { Act::Sections(10) }));
                assert_eq!(scene.cells.iter().filter(|c| matches!(c.action, Some(Act::OpenPageMenu(_)))).count(), 1);
                assert!(has(Act::OpenPageMenu(a.pages.rows[index].clone())));
                assert!(has(Act::Page(LibraryAction::NewPage)));
                assert!(scene
                    .cells
                    .iter()
                    .any(|c| c.selected && matches!(c.nav, Some(Nav::Page { flag: [47, 167, 181], .. }))));
                for (id, nav) in [(a.position.previous, Nav::Up), (a.position.next, Nav::Down)] {
                    let control = scene.cells.iter().find(|c| c.nav.as_ref() == Some(&nav)).unwrap();
                    assert!(control.action == id.map(|id| Act::Page(LibraryAction::SelectPage { id })));
                }
            }
        }
    }
}

#[test]
fn page_parts_follow_open_row_and_reach_every_sibling_in_both_directions() {
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let a = Sample::new(30, 16, 5);
    assert!(a.scene(g, None).cells.iter().any(|c| c.selected && c.text == "Name 16"));
    for starts in [vec![0, 8, 16, 24], vec![24, 16, 8, 0]] {
        let mut seen = std::collections::BTreeSet::new();
        for first in starts {
            let scene = a.scene(g, Some(first));
            validate(&scene);
            for c in scene.cells {
                if let (Some(Nav::Page { .. }), Some(Act::Page(LibraryAction::SelectPage { id }))) = (c.nav, c.action) {
                    seen.insert(id);
                }
            }
        }
        assert_eq!(seen.len(), 30);
    }
}

#[test]
fn absent_rows_never_authorize_creation_and_empty_section_keeps_the_open_line() {
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let a = Sample::new(10, 4, 2);
    let mut lists = a.lists();
    lists.pages = None;
    let pending = a.panel().notebook(g, &lists, &Widths::default(), None, false);
    assert!(pending.cells.iter().all(|c| c.rect.y < g.canvas.y));
    let mut empty = fixture();
    empty.rows.clear();
    empty.next_offset = None;
    lists.pages = Some(ListRows { parent: Some(100), offset: 0, snapshot: &empty });
    let shown = a.panel().notebook(g, &lists, &Widths::default(), None, false);
    validate(&shown);
    assert_eq!(shown.section_line, pending.section_line);
    assert!(shown.cells.iter().any(|c| c.text == "No pages yet"));
    assert!(shown.cells.iter().any(|c| matches!(c.action, Some(Act::Page(LibraryAction::NewPageIn { section: 100 })))));
    assert!(!shown.cells.iter().any(|c| matches!(c.action, Some(Act::Page(LibraryAction::NewPage)))));
}

#[test]
fn empty_section_names_the_listed_section_without_a_hit_target() {
    let mut a = Sample::new(11, 0, 2);
    let gold = [216, 155, 43];
    a.sections.rows[0].name = "موسیقی".into();
    a.sections.rows[0].color = gold;
    let mut empty = fixture();
    empty.rows.clear();
    empty.next_offset = None;
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let mut lists = a.lists();
    lists.pages = Some(ListRows { parent: Some(100), offset: 0, snapshot: &empty });
    let shown = a.panel().notebook(g, &lists, &Widths::default(), None, false);
    validate(&shown);
    let title = shown.cells.iter().find(|c| c.nav == Some(Nav::EmptySection(gold))).unwrap();
    assert_eq!(title.text, "موسیقی");
    assert!(name_is_rtl(&title.text));
    assert_eq!(title.rect, Box2 { x: 1218, y: 182, w: 210, h: 32 });
    assert_eq!(shown.hit(1228., 198.), None); // chip
    assert_eq!(shown.hit(1260., 198.), None); // name
    assert_eq!(shown.hit(1260., 230.), None); // note
    // A newly created section can be outside the loaded window.
    lists.pages.as_mut().unwrap().parent = Some(999);
    let missing = a.panel().notebook(g, &lists, &Widths::default(), None, false);
    assert!(missing.cells.iter().all(|c| !matches!(c.nav, Some(Nav::EmptySection(_)))));
    assert!(missing.cells.iter().any(|c| c.text == "This section has no pages yet" && c.action.is_none()));
    assert_eq!(shown.section_line, missing.section_line);
    let new = missing.cells.iter().find(|c| c.nav == Some(Nav::New)).unwrap();
    assert!(new.action.is_none() && new.disabled(false));
    assert_eq!(missing.hit(1260., 142.), None);

    lists.pages.as_mut().unwrap().parent = Some(100);
    lists.sections.as_mut().unwrap().parent = Some(42);
    let other_book = a.panel().notebook(g, &lists, &Widths::default(), None, false);
    assert_eq!(other_book.hit(1260., 142.), None);
}

#[test]
fn only_the_loss_row_reacts_and_identical_controls_survive_canvas_replacement() {
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let mut a = Sample::new(11, 0, 5);
    let before = a.scene(g, None);
    let panel = PanelPaint::default();
    let tag = PaintTag { generation: 4, raster: 8 };
    assert_eq!(panel.painted(repaint(g, None), Some(tag)), Some(tag));
    for _ in 0..10 {
        assert_eq!(panel.set(Some((&before, &a.scene(g, None)))), Some(g.canvas));
        assert_eq!(panel.painted(repaint(g, Some(g.canvas)), Some(tag)), Some(tag));
    }
    let mut lost = a.panel();
    lost.lost = 3;
    let scene = lost.notebook(g, &a.lists(), &Widths::default(), None, false);
    validate(&scene);
    assert_eq!(scene.geometry, before.geometry);
    assert_eq!(scene.hit(1400., 88.), Some(0));
    assert!(scene.hit(34., 26.).is_none() && scene.hit(1220., 140.).is_none());
    assert_eq!(panel.set(Some((&before, &scene))), None);
    assert_eq!(panel.get(), None);
    panel.painted(repaint(g, None), Some(tag));
    a.pages.rows[1].id += 500;
    // Only the ID changed. The identical chrome may remain, but the new
    // row must not become live until its fresh canvas receipt is accepted.
    let next=a.scene(g,None);
    panel.presented_commands(&before,|| 500);
    assert_eq!(panel.set(Some((&before, &next))), Some(g.canvas));
    let i=next.cells.iter().position(|c|matches!(c.action,Some(Act::Page(LibraryAction::SelectPage{id:1501})))).unwrap();
    let r=next.cells[i].rect;
    let hit=|down|panel.command_hit(&next,r.x.into(),r.y.into(),Some(down),||1900);
    assert_eq!(hit(1700),None);
    assert_eq!(panel.get(), None);
    assert_eq!(panel.painted(repaint(g,Some(g.canvas)),Some(tag)),Some(tag));
    panel.presented_commands(&next,||1500);
    assert_eq!(hit(1499),None);
    assert_eq!(hit(1699),None);
    assert_eq!(hit(1700),Some(i));
    a.pages.rows[1].name.push('!');
    assert_eq!(panel.set(Some((&next, &a.scene(g,None)))),None);
    assert_eq!(panel.get(), None);
}

#[test]
fn persian_names_preserve_direction_half_spaces_and_logical_ellipsis() {
    let measure = |s: &str| Ok(s.chars().count() as i32);
    for text in ["طرح ۲ Studio", "برنامه‌ریزی", "نام بسیار طولانی برای یک دفتر تازه"]
    {
        assert!(name_is_rtl(text));
        assert_eq!(painter::fit_name(text, 100, measure).unwrap(), text);
        let fitted = painter::fit_name(text, 7, measure).unwrap();
        assert!(name_is_rtl(&fitted) && fitted.ends_with('…'));
        assert!(measure(&fitted).unwrap() <= 7);
    }
    assert!(!name_is_rtl("Studio ۲ طرح"));
    let a = Sample::new(3, 0, 1);
    let g = Geometry::layout(Metrics::new(96), 1680, 880, true).unwrap();
    let lists = a.lists();
    let mut widths = Widths::measure(&lists, |_| Ok(70)).unwrap();
    widths.path = [80, 42];
    let scene = a.panel().notebook(g, &lists, &widths, None, false);
    let arrow = scene.cells.iter().find(|c| matches!(c.nav, Some(Nav::Separator))).unwrap();
    // Ten presets, then Laser and its readout. Preserve the measured
    // section width in the new spare space without moving a command.
    let readout = scene.cells.iter().find(|c| matches!(c.art, Some(Art::Slot(..)))).unwrap();
    assert_eq!(arrow.rect.x, readout.rect.x + readout.rect.w + 8 + 28 + 42 + 2);
}

#[test]
fn old_menu_keeps_a_measured_path_and_one_action_per_full_height_row() {
    let a = Sample::new(5, 0, 1);
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let mut width = Widths::default();
    width.path = [65, 40];
    for i in [0, 1] {
        let mut p = a.panel();
        p.title.clear();
        p.selected = Some(&a.pages.rows[0]);
        let chrome = p.browser_scene(g, i, false, &width, None);
        validate(&chrome);
        let arrows: Vec<_> =
            chrome.cells.iter().filter(|c| matches!(c.nav, Some(Nav::Separator))).map(|c| c.rect.x).collect();
        assert_eq!(arrows, [83, 149]);
        let items: Vec<_> = chrome.cells.iter().filter(|c| matches!(c.nav, Some(Nav::Menu))).collect();
        assert!(!items.is_empty());
        for cell in items {
            assert_eq!((cell.rect.x, cell.rect.w, cell.rect.h), (1200, 240, 44));
        }
    }
}

#[test]
fn page_parts_cross_owner_windows_without_reusing_an_old_screen_offset() {
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let a = Sample::new(30, 0, 1);
    let scene = a.panel().workspace_scrolled(g, &a.lists(), &Widths::default(), None, false,
        &shelf::Shelf::default(), Some(0.5));
    let bounds = scene.page_scroll_bounds().unwrap();
    let (index, row) = scene.cells.iter().enumerate().find(|(_, c)| matches!(c.nav, Some(Nav::Page { .. }))).unwrap();
    assert!(row.rect.y < bounds.y);
    assert_ne!(scene.hit(row.rect.x.into(), (bounds.y - 1).into()), Some(index));
    assert_eq!(scene.hit(row.rect.x.into(), bounds.y.into()), Some(index));
    assert!(!scene.cells.iter().any(|c| matches!(c.action, Some(Act::PagePart(Part::Pages { .. })))));
    let (last, row) = scene.cells.iter().enumerate().rev().find(|(_, c)| matches!(c.nav, Some(Nav::Page { .. }))).unwrap();
    let bottom = bounds.y + bounds.h;
    assert_eq!(scene.hit(row.rect.x.into(), (bottom - 1).into()), Some(last));
    assert_ne!(scene.hit(row.rect.x.into(), bottom.into()), Some(last));
    let mut pages = Sample::new(70, 0, 1);
    let rest = pages.pages.rows.split_off(32);
    pages.pages.rows = rest;
    let mut lists = pages.lists();
    lists.pages.as_mut().unwrap().offset = 32;
    let next = pages.panel().notebook(g, &lists, &Widths::default(), Some(64), false);
    validate(&next);
    assert!(next.cells.iter().any(|c| matches!(c.action, Some(Act::Page(LibraryAction::SelectPage { id: 1069 })))));
}

#[path="shelf_tests.rs"]
mod shelf_tests;
#[path="overlap_tests.rs"]
mod overlap_tests;

#[test]
fn pen_column_preserves_workspace_controls() {
    let a = Sample::new(11, 3, 5);
    let mut b = browser::Browser::default();
    b.position = Some(a.position.clone());
    let scene = |b: &browser::Browser| {
        let g = b.geometry(Metrics::new(96), 1440, 960, false).unwrap();
        b.scene(
            g,
            Default::default(),
            Some(&a.pages.pens),
            Look::default(),
            Default::default(),
            Default::default(),
            None,
            0,
            None,
        )
    };
    let before = scene(&b);
    b.form(FormKind::Pen(a.pages.pens.clone()), "");
    let during = scene(&b);
    assert_eq!(before.geometry, during.geometry);
    assert_eq!(before.repairs(&during, None, None), Some(vec![before.geometry.panel]));
    for c in &before.cells {
        if matches!(c.art, Some(Art::Command(band::Icon::Undo | band::Icon::Redo) | Art::Tool(_) | Art::Slot(..)))
            || matches!(
                c.nav,
                Some(Nav::Book(_) | Nav::Tab { .. } | Nav::Plus | Nav::Up | Nav::Down | Nav::List | Nav::Count)
            )
        {
            assert!(
                during.cells.iter().any(|d| d.rect == c.rect && d.art == c.art && d.nav == c.nav && d.text == c.text),
                "lost or moved {:?} {:?} {:?}",
                c.art,
                c.nav,
                c.rect
            );
        }
    }
    b.route(Act::Cancel, false, None);
    assert!(scene(&b) == before);
}

#[test]
fn subpage_and_fold_targets_fit_both_lists_at_every_scale() {
    use nightink::library::{PageGroup, PageList};
    let mut a = Sample::new(5, 0, 1);
    let id = a.pages.page.unwrap();
    a.pages.page_list = Some(PageList {
        complete: true, focus: None, offset: 0, total: 5, any_folded: true, new_subpage: Some(id),
        move_descendants: Default::default(),
        groups: vec![PageGroup { id, max_level: 1, descendants: 12, folded: true, can_indent: false, can_outdent: false }],
    });
    for dpi in [96, 120, 144, 192, 240, 288] {
        let m = Metrics::new(dpi);
        for (w, h) in [(480, 530), (720, 880), (1440, 880), (320, 232)] {
            let g = Geometry::new(m, m.px(w), m.px(h)).unwrap();
            let mut found = [false; 2];
            let mut check = |scene: Chrome| {
                validate(&scene);
                for c in &scene.cells {
                    assert_ne!(c.text, "Subpage");
                    if c.action == Some(Act::Page(LibraryAction::NewPage)) { found[0] = true; }
                    if c.action == Some(Act::Fold { id, folded: false, first: 0 }) {
                        found[1] = true;
                        assert_eq!(c.text, "12");
                        assert_eq!(c.rect.w, m.px(40));
                    }
                }
                scene
            };
            if w == 320 {
                super::tests::actions(|i| check(a.panel().scene(g, i)));
            } else {
                check(a.scene(g, None));
            }
            assert_eq!(found, [true; 2]);
        }
    }
    a.pages.page_list.as_mut().unwrap().new_subpage = None;
    let g = Geometry::new(Metrics::new(96), 720, 880).unwrap();
    let compact = a.panel().browser_rows(true, Some(a.position.section.0), 96, false);
    let cells: Vec<_> = compact.into_iter().flat_map(|row| row.cells).collect();
    assert!(!cells.iter().any(|c| c.text == "Subpage"));
    assert!(cells.iter().any(|c| c.action == Some(Act::Page(LibraryAction::NewPage))));
    let painted = a.scene(g, None);
    assert!(!painted.cells.iter().any(|c| c.text == "Subpage"));
    assert!(painted.cells.iter().any(|c| c.action == Some(Act::Page(LibraryAction::NewPage))));
}

#[test]
fn both_move_lists_exclude_the_source_and_its_projected_descendants() {
    let g = Geometry::new(Metrics::new(96), 720, 880).unwrap();
    for folded in [false, true] {
        for off_window in [false, true] {
            let mut a = Sample::new(4, 2, 1);
            let source = a.pages.rows[0].clone();
            let before = Placement::Before(a.pages.rows[3].id);
            if folded { a.pages.rows.remove(1); } // Only the active grandchild stays visible.
            if off_window { a.pages.rows.remove(0); }
            let list = a.pages.page_list.as_mut().unwrap();
            list.offset = if off_window { 64 } else { 0 };
            list.total = list.offset + a.pages.rows.len();
            list.any_folded = folded;
            let first = usize::from(!off_window);
            list.move_descendants.insert(source.id, first..a.pages.rows.len() - 1);
            let offset = list.offset;

            let mut panel = a.panel();
            panel.moving = Some((source.id, source.parent));
            panel.moving_here = true;
            let compact: Vec<_> = panel.browser_rows(true, source.parent, 96, false).into_iter()
                .flat_map(|row| row.cells)
                .filter_map(|cell| match cell.action { Some(Act::Place(p)) => Some(p), _ => None })
                .collect();
            assert_eq!(compact, [Placement::End, before]);

            let shelf = super::shelf::Shelf { moving: Some(source), ..Default::default() };
            let mut lists = a.lists();
            lists.pages.as_mut().unwrap().offset = offset;
            let scene = a.panel().workspace(g, &lists, &Widths::default(), Some(offset), false, &shelf);
            let full: Vec<_> = scene.cells.into_iter()
                .filter_map(|cell| match cell.action { Some(Act::Put(_, p)) => Some(p), _ => None })
                .collect();
            assert_eq!(full, [before, Placement::End]);
        }
    }
}

#[test]
fn manage_fold_and_edit_anchors_never_move_the_active_column_to_a_different_section() {
    use super::browser::{Browser,PageAnchor};
    use nightink::demo_bridge::{LibraryScope,LibraryVersion};
    use nightink::library::LibraryQuery;
    let a=Sample::new(1,0,1);
    let version = |revision| LibraryVersion { scope:LibraryScope {opening:1,activation:1,page:a.pages.page},revision,
        position:Some(a.position.clone()),section_color:None,palette:Default::default(),resume:None,start:Default::default(),whole_eraser:true };
    let mut b=Browser::default();
    b.follow(version(1),true);
    b.route(Act::Up,false,None);
    let mut other=a.sections.rows[0].clone();
    other.id=200;
    b.route(Act::Open(other),false,None);
    for (rev,focus) in [(2,None),(3,Some(9067))] {
        b.page_anchor=Some(PageAnchor::Manage {section:200,offset:65,focus});
        b.follow(version(rev),false);
        assert_eq!(b.query(),LibraryQuery::PageList {section:200,offset:65,limit:ROWS,focus});
        assert_eq!(b.first,None);
    }
    b.route(Act::ReturnToPages,false,None);
    assert_eq!(b.query(),LibraryQuery::PageList {section:a.position.section.0,offset:0,limit:ROWS,focus:a.pages.page});
    b.page_anchor=Some(PageAnchor::Column {section:200,first:65});
    b.follow(version(4),false);
    assert_eq!(b.first,None);
    assert!(matches!(b.query(),LibraryQuery::PageList {section:100,offset:0,..}));
}

#[test]
fn row_hold_cards_and_gaps_stay_in_chrome_at_fractional_and_high_dpi() {
    use super::painter::{Align, Cache, Rgb, Surface, CHROME, PRESS, RIM, TEXT};
    struct Paint { g: Geometry, fills: Vec<Rgb>, labels: Vec<String> }
    impl Paint {
        fn check(&self, r: Box2) {
            let c = self.g.canvas;
            assert!(r.w > 0 && r.h > 0 && r.x >= 0 && r.y >= 0);
            assert!(r.x + r.w <= self.g.client().w && r.y + r.h <= self.g.client().h);
            assert!(r.x >= c.x + c.w || r.y + r.h <= c.y || r.x + r.w <= c.x);
        }
    }
    impl Surface for Paint {
        fn fill(&mut self, r: Box2, color: Rgb) -> Result<(), ()> { self.check(r); self.fills.push(color); Ok(()) }
        fn patch(&mut self, r: Box2, _: &[u8]) -> Result<(), ()> { self.check(r); Ok(()) }
        fn label(&mut self, r: Box2, text: &str, _: Rgb, _: i32, _: i32, _: Align) -> Result<(), ()> {
            self.check(r); self.labels.push(text.to_string()); Ok(())
        }
    }
    for dpi in [96, 120, 144, 192, 288] {
        let m = Metrics::new(dpi);
        let g = Geometry::new(m, m.px(720), m.px(880)).unwrap();
        let mut scene = Sample::new(4, 0, 3).scene(g, None);
        let row = Box2 { y: g.panel.y + m.px(68), h: m.px(44), ..g.panel }.inset(m.px(8), 0);
        let tab = scene.cells.iter().find(|c| matches!(c.nav, Some(Nav::Tab { .. }))).unwrap().rect;
        scene.cells.clear();
        scene.nav(row, "", Nav::RowGap(Some(Placement::End)), None, false);
        scene.nav(row, "برگه", Nav::Lifted(1, 3), None, false);
        scene.nav(tab, "Section", Nav::LiftedTab(2, [47, 167, 181]), None, false);
        scene.nav(tab, "", Nav::DropInto(2), None, false);
        let mut paint = Paint { g, fills: vec![], labels: vec![] };
        scene.draw(&mut paint, &mut Cache::default()).unwrap();
        for color in [CHROME, PRESS, RIM, TEXT] { assert!(paint.fills.contains(&color)); }
        assert_eq!(paint.labels, ["+3", "برگه", "Section"]);
    }
}
