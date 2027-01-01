//! Hit the live cell rectangles, commit against a presented synthetic page,
//! drain the exact owner reply and check the resulting SQLite library.
use super::*;
use nightink::library::{LibraryKind, LibraryKind::Notebook, LibraryQuery, LibraryReceipt};

impl Desk<'_> {
    #[track_caller]
    fn act(&mut self, a: Act) -> LibraryReceipt {
        let action = self.tap(|c| c.action.as_ref() == Some(&a)).expect("expected owner action");
        self.commit(action)
    }
    #[track_caller]
    fn dots(&mut self, kind: LibraryKind) -> Id {
        let mut id = None;
        let scene = self.scene();
        let c = scene
            .cells
            .iter()
            .find(|c| matches!(&c.action,Some(Act::OpenPageMenu(r)|Act::ShelfDots(r)) if r.kind==kind))
            .expect("no dots");
        if let Some(Act::OpenPageMenu(r) | Act::ShelfDots(r)) = &c.action {
            id = Some(r.id);
        }
        self.choose(c.action.clone().unwrap());
        let selected = self.scene();
        let last = selected
            .cells
            .iter()
            .filter(|c| matches!(c.action, Some(Act::Delete | Act::Move | Act::Rename | Act::Indent | Act::Outdent)))
            .last()
            .unwrap();
        assert_eq!(last.text, "Delete");
        assert_eq!(self.browser.shelf.picked.as_ref().unwrap().id, id.unwrap());
        id.unwrap()
    }
    #[track_caller]
    fn done(&mut self, text: &str) -> LibraryReceipt {
        self.browser.form.as_mut().unwrap().text = text.encode_utf16().collect();
        let scene = self.scene();
        assert!(scene.cells.iter().any(|c| c.text == text));
        if self.browser.editing_tab() {
            assert_eq!(scene.cells.iter().filter(|c| matches!(c.action, Some(Act::SectionColor(..)))).count(), 8);
        } else {
            assert_eq!(scene.cells.iter().filter(|c| c.action.is_some()).count(), 2);
        }
        self.act(Act::Confirm)
    }
    #[track_caller]
    fn open_book(&mut self, id: Id) {
        assert!(self.tap(|c| matches!(&c.action,Some(Act::ShelfBook(r)) if r.id==id)).is_none());
    }
}

fn blank(editor: &mut Editor, kind: LibraryKind, parent: Option<Id>, name: &str) -> Id {
    editor
        .apply_library_action(A::Create { kind, parent, name: name.to_string(), placement: Placement::End }, 0)
        .unwrap()
        .created
        .unwrap()
}
fn close_editor(editor: Editor) {
    assert!(matches!(editor.close(5000),CloseOutcome::Closed(r) if r.clean()));
}
fn second_book(path: &Path) -> (Id, Id, Id) {
    let mut e = Editor::open(path, 0).unwrap();
    let page = e.page_id().unwrap();
    let book = blank(&mut e, Notebook, None, "Second");
    let section = blank(&mut e, Section, Some(book), "Section two");
    let sibling = blank(&mut e, Page, Some(section), "Page two");
    e.select_page(page, 1).unwrap();
    close_editor(e);
    (book, section, sibling)
}

#[test]
fn new_book_section_quick_page_and_all_three_renames_reopen_under_shown_parents() {
    for width in [480, 720, 1440] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, width);
        if d.browser.strip {
            d.choose(Act::TogglePanel);
        }
        d.choose(Act::Shelf);
        let g = d.scene().geometry;
        assert_eq!(g.canvas.x, 280);
        assert_eq!(g.panel.w, if width < 1000 { 0 } else { 240 });
        d.choose(Act::NewBook);
        d.choose(d.browser.dismissal().unwrap());
        d.choose(Act::NewBook);
        let book = d.done("درس").created.unwrap();
        let created = d.act(Act::NewSection(book));
        let section = created.created.unwrap();
        assert_eq!(d.browser.position.as_ref().unwrap().section.0, section);
        assert!(d.done("یادداشت‌های روزانه").affected.contains(&section));
        let pending = d.current_scene();
        assert!(!pending.cells.iter().any(|c| c.text == "New page" && c.action.is_some()));
        d.scene();
        assert_eq!(d.browser.lists.rows(Page).unwrap().snapshot.rows.len(), 1);
        if d.browser.shelf.open && width < 1000 { d.choose(Act::Shelf); }
        if d.scene().geometry.panel.w == 0 { d.choose(Act::ToggleList); }
        let page = d.act(Act::Page(A::NewPage)).created.unwrap();
        let long = "طرح ۲ Studio برنامه‌ریزی ".repeat(4);
        for (kind, id, text) in
            [(Page, page, long.as_str()), (Section, section, "نور و سایه"), (Notebook, book, "دورهٔ دوم")]
        {
            if kind != Page && !d.browser.shelf.open {
                d.choose(Act::Shelf);
            }
            assert_eq!(d.dots(kind), id);
            d.choose(Act::Rename);
            d.choose(d.browser.dismissal().unwrap());
            assert_eq!(d.dots(kind), id);
            d.choose(Act::Rename);
            assert!(d.done(text).affected.contains(&id));
        }
        quit(life, owner);
        let editor = Editor::open(&t.path(), 4).unwrap();
        for (id, parent, name) in
            [(page, Some(section), long.as_str()), (section, Some(book), "نور و سایه"), (book, None, "دورهٔ دوم")]
        {
            let item = editor.nodes().find(|r| r.id == id).unwrap();
            assert_eq!((item.parent, item.name.as_str()), (parent, name));
        }
        assert_eq!(editor.page_id(), Some(page));
        close_editor(editor);
    }
}

#[test]
fn move_page_to_another_section_or_notebook_without_opening_a_destination_page() {
    for other in [false, true] {
        let t = Temp::new();
        let botany = seed(&t.path())[0];
        let (book, section, before) = second_book(&t.path());
        let (mut life, owner, opened) = open(&t.path());
        let mut d = Desk::new(&mut life, 1440);
        assert_eq!(d.dots(Page), opened.scope.page);
        d.choose(Act::Move);
        d.choose(d.browser.dismissal().unwrap());
        d.dots(Page);
        d.choose(Act::Move);
        let dest = if other {
            d.choose(Act::Shelf);
            d.open_book(book);
            section
        } else {
            botany
        };
        d.choose(Act::Section(dest, None));
        assert!(!d.current_scene().cells.iter().any(|c| matches!(c.action, Some(Act::Put(..)))));
        assert_eq!(d.life.scope().unwrap().page, opened.scope.page as u64);
        let place = if other { Placement::Before(before) } else { Placement::End };
        let receipt = d.act(Act::Put(Some(dest), place));
        assert_eq!(receipt.page, Some(opened.scope.page));
        quit(life, owner);
        let e = Editor::open(&t.path(), 5).unwrap();
        let rows = e.library_snapshot(LibraryQuery::Children { parent: Some(dest), offset: 0, limit: 64 }).unwrap();
        assert_eq!(rows.rows[usize::from(!other)].id, opened.scope.page);
        close_editor(e);
    }
}

#[test]
fn move_section_and_notebook_binds_to_exact_destination_not_source() {
    let t = Temp::new();
    let (book, section, _) = second_book(&t.path());
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let source = d.browser.position.clone().unwrap();
    d.choose(Act::Shelf);
    for kind in [Notebook, Section] {
        d.dots(kind);
        d.choose(Act::Move);
        d.choose(d.browser.dismissal().unwrap());
    }
    d.dots(Notebook);
    d.choose(Act::Move);
    d.act(Act::Put(None, Placement::End));
    d.dots(Section);
    d.choose(Act::Move);
    d.open_book(book);
    d.act(Act::Put(Some(book), Placement::Before(section)));
    quit(life, owner);
    let e = Editor::open(&t.path(), 5).unwrap();
    let children = |parent| e.library_snapshot(LibraryQuery::Children { parent, offset: 0, limit: 64 }).unwrap().rows;
    assert_eq!(children(None).last().unwrap().id, source.notebook.0);
    assert_eq!(children(Some(book))[0].id, source.section.0);
    close_editor(e);
}

#[test]
fn make_subpage_and_make_page_round_trip() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.dots(Page);
    assert!(d
        .scene()
        .cells
        .iter()
        .all(|c| !matches!(c.text.as_str(), "Promote subpage" | "Make subpage")));
    let sibling = d.act(Act::Page(A::NewPage)).created.unwrap();
    d.dots(Page);
    d.act(Act::Indent);
    d.dots(Page);
    assert_eq!(d.browser.shelf.picked.as_ref().unwrap().level, 1);
    d.act(Act::Outdent);
    quit(life, owner);
    let e = Editor::open(&t.path(), 5).unwrap();
    assert_eq!(e.nodes().find(|n| n.id == sibling).unwrap().level, 0);
    close_editor(e);
}

#[test]
fn delete_open_page_section_and_notebook_keep_recover_then_reopen() {
    for kind in [Page, Section, Notebook] {
        let t = Temp::new();
        let (_, _, fallback) = second_book(&t.path());
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, 1440);
        d.choose(Act::Shelf);
        d.choose(Act::ShelfBin);
        assert!(d.scene().cells.iter().any(|c| c.text == "Recycle bin is empty"));
        d.choose(Act::ShelfBin);
        let id = d.dots(kind);
        d.choose(Act::Delete);
        d.choose(d.browser.dismissal().unwrap());
        assert_eq!(d.dots(kind), id);
        d.choose(Act::Delete);
        let removed = d.act(Act::Confirm);
        assert_eq!(removed.page, Some(fallback));
        d.choose(Act::ShelfBin);
        assert_eq!(d.scene().cells.iter().filter(|c| c.action == Some(Act::Restore(id))).count(), 1);
        assert!(d.act(Act::Restore(id)).affected.contains(&id));
        assert!(d.scene().cells.iter().any(|c| c.text == "Recycle bin is empty"));
        d.choose(Act::ShelfBin);
        quit(life, owner);
        let e = Editor::open(&t.path(), 6).unwrap();
        assert_eq!(e.nodes().find(|r| r.id == id).unwrap().deleted, None);
        assert_eq!(e.page_id(), Some(fallback));
        close_editor(e);
    }
}

#[test]
fn notebook_paper_taps_dismiss_without_ink_or_selection_and_scroll_stays_open() {
    use crate::demo_lifecycle::Surface;
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase};
    for (width, device) in [(720, Some(Device::Mouse)), (1440, Some(Device::Pen { id: 7, native_device: 9 })), (1440, None)] {
        let t = Temp::new();
        let (mut life, owner, opened) = open(&t.path());
        let mut d = Desk::new(&mut life, width);
        d.choose(Act::Shelf);
        d.life.selection = Some(crate::demo_view::Selection {
            ids: vec![42], bounds: nightink::model::Rect::EMPTY, has_picture: false,
        });
        d.browser.toggle_cuts(nightink::export_layout::ExportMode::A4);
        let scene = d.scene();
        let g = scene.geometry;
        let c = g.canvas;
        assert_eq!(g.panel.w > 0, width == 1440);
        let tag = frame_for(d.life, c.w as u32, c.h as u32).0;
        paint(d.life, tag, false);
        let x = f64::from(c.x + c.w / 2);
        let y = f64::from(c.y + c.h / 2);
        assert!(d.browser.shelf_paper(&scene, 10., y).is_none());
        let index = d.browser.shelf_paper(&scene, x, y).unwrap();
        let hit = d.browser.control_hit(&scene, index, tag).unwrap();
        if let Some(device) = device {
            for (kind, tick) in [(Kind::Down, 10), (Kind::Up, 11)] {
                let mut packet = mouse(kind, tick, x);
                packet.device = device;
                packet.counter = tick.into();
                packet.frame = tick;
                packet.point.as_mut().unwrap().y = y;
                d.life.pump_before(Before::default());
                d.life.packet_on(packet, Surface::Controls(Some(hit)));
                if kind == Kind::Down {
                    assert!(d.life.bound_to_control());
                    d.life.pump_after(After::default());
                }
            }
        } else {
            let limits = Limits::new(c.w, c.h, 1.);
            let mut nav = Navigation::default();
            let view = d.life.viewport();
            let mut ruler = crate::ruler::Ruler::new(800., 600., 1.);
            let before = ruler;
            let mut touch = |phase, y, time| nav.touch_with_ruler(Touch {
                id: 1, phase, point: Point { x: 300., y }, finger: true, time,
            }, view, limits, true, Some(hit), false, false, Some(&mut ruler));
            assert!(touch(TouchPhase::Down, 300., 1).is_none());
            assert!(touch(TouchPhase::Move, 100., 2).is_none());
            assert!(touch(TouchPhase::Up, 100., 3).is_none());
            assert!(d.browser.shelf.open);
            assert!(touch(TouchPhase::Down, 300., 5).is_none());
            d.life.pump_before(Before::default());
            d.life.stage_touch_control(touch(TouchPhase::Up, 300., 6).unwrap());
            assert_eq!(ruler, before);
        }
        let hit = d.life.finish_control(Some(tag)).unwrap();
        let action = d.browser.stage_command(&scene, hit, d.life).unwrap();
        d.life.pump_after(After::default());
        assert!(d.browser.route_at(g, action, false, None).is_none());
        assert!(!d.browser.shelf.open && d.browser.page_cuts);
        assert_eq!(d.life.selection.as_ref().unwrap().ids, [42]);
        assert!(d.life.preview().is_none() && d.life.pending().is_none());
        d.life.selection = None;
        let next = d.scene();
        assert!(!d.browser.page_closes_shelf(next.geometry));
        let (tag, ink, _) = frame(d.life);
        assert!(ink.is_empty());
        paint(d.life, tag, false);
        genuine_lift(d.life, 30);
        settle(d.life);
        quit(life, owner);
        let e = Editor::open(&t.path(), 5000).unwrap();
        assert_eq!(e.page_id(), Some(opened.scope.page));
        assert_eq!(e.ink().len(), 1);
        close_editor(e);
    }
}

#[test]
fn notebook_delete_follows_the_same_book_and_section_after_reopening() {
    let t = Temp::new();
    let (book, section, first) = second_book(&t.path());
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let next = blank(&mut e, Page, Some(section), "Next");
    e.select_page(first, 1).unwrap();
    close_editor(e);
    for deleting in [true, false] {
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, 1440);
        d.choose(Act::Shelf);
        if deleting {
            assert_eq!(d.dots(Page), first);
            d.choose(Act::Delete);
            assert_eq!(d.act(Act::Confirm).page, Some(next));
        }
        d.scene();
        let p = d.browser.position.as_ref().unwrap();
        assert_eq!((p.notebook.0, p.section.0), (book, section));
        assert_eq!(d.browser.lists.rows(Section).unwrap().parent, Some(book));
        let pages = d.browser.lists.rows(Page).unwrap();
        assert_eq!((pages.parent, pages.snapshot.page), (Some(section), Some(next)));
        quit(life, owner);
    }
}

#[test]
fn named_page_in_a_browsed_empty_section_goes_to_that_section_only() {
    let t = Temp::new();
    let dest = seed(&t.path())[3];
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Shelf);
    d.act(Act::Section(dest, None));
    d.choose(Act::Utilities);
    d.choose(Act::NamedPage(dest));
    d.choose(d.browser.dismissal().unwrap());
    d.choose(Act::Shelf);
    d.choose(Act::Utilities);
    d.choose(Act::NamedPage(dest));
    let id = d.done("نام صفحه").created.unwrap();
    quit(life, owner);
    let e = Editor::open(&t.path(), 6).unwrap();
    let page = e.nodes().find(|n| n.id == id).unwrap();
    assert_eq!(page.parent, Some(dest));
    assert_eq!(page.name, "نام صفحه");
    close_editor(e);
}

#[test]
fn stale_ancestor_page_move_target_and_bin_retire_before_replacement() {
    let t = Temp::new();
    let deleted = seed(&t.path())[6];
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Shelf);
    for kind in [Notebook, Section, Page] {
        d.dots(kind);
        d.choose(Act::Delete);
        d.browser.lists.show_part(kind, 0);
        assert!(d.browser.route(Act::Confirm, false, None).is_none());
        assert!(!d.current_scene().cells.iter().any(|c| matches!(c.action, Some(Act::Confirm))));
        d.choose(d.browser.dismissal().unwrap());
    }
    d.dots(Page);
    d.choose(Act::Move);
    let section = d.browser.position.as_ref().unwrap().section.0;
    let end = Act::Put(Some(section), Placement::End);
    assert!(d.scene().cells.iter().any(|c| c.action == Some(end.clone())));
    d.browser.lists.show_part(Page, 0);
    assert!(d.browser.route(end, false, None).is_none());
    d.choose(d.browser.dismissal().unwrap());
    d.choose(Act::ShelfBin);
    assert!(d.scene().cells.iter().any(|c| c.action == Some(Act::Restore(deleted))));
    d.browser.retire_list();
    assert!(d.browser.route(Act::Restore(deleted), false, None).is_none());
    quit(life, owner);
}

#[test]
fn sixty_four_books_and_sections_full_bin_and_new_items_beyond_first_window() {
    use std::collections::BTreeSet;
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let page = e.page_id().unwrap();
    let parent = |id| e.nodes().find(|r| r.id == id).unwrap().parent.unwrap();
    let section = parent(page);
    let book = parent(section);
    let mut books = BTreeSet::from([book]);
    let mut sections = BTreeSet::from([section]);
    let mut deleted = BTreeSet::new();
    for i in 1..64 {
        books.insert(blank(&mut e, Notebook, None, &format!("Notebook {i}")));
        sections.insert(blank(&mut e, Section, Some(book), &format!("طرح ۲ Studio {i}")));
    }
    for i in 0..65 {
        let id = blank(&mut e, Page, Some(section), &format!("Trial {i}"));
        e.apply_library_action(A::SoftDelete { id }, i).unwrap();
        deleted.insert(id);
    }
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Shelf);
    let mut reached = 0;
    for _ in 0..24 {
        let scene = d.scene();
        for c in scene.cells.iter().filter(|c| c.rect.x < 280 && c.rect.y >= 108) {
            match &c.action {
                Some(Act::ShelfBook(row)) => {
                    books.remove(&row.id);
                }
                Some(Act::Section(id, _)) => {
                    sections.remove(id);
                }
                _ => continue,
            }
            let index = scene.hit(f64::from(c.rect.x + 10), f64::from(c.rect.y + 20)).unwrap();
            assert!(scene.cells[index].action == c.action);
            reached += 1;
        }
        if !scene.cells.iter().any(|c| c.text == "More items") {
            break;
        }
        d.tap(|c| c.text == "More items");
    }
    assert!(reached >= 128 && books.is_empty() && sections.is_empty());
    for _ in 0..24 {
        if !d.scene().cells.iter().any(|c| c.text == "Earlier") {
            break;
        }
        d.tap(|c| c.text == "Earlier");
    }
    d.choose(Act::ShelfBin);
    for _ in 0..16 {
        let scene = d.scene();
        let mut last = None;
        for c in &scene.cells {
            if let Some(Act::Restore(id)) = c.action {
                assert_eq!((c.rect.w, c.rect.h), (80, 40));
                assert!(last.is_none_or(|y| c.rect.y - y >= 60));
                last = Some(c.rect.y);
                deleted.remove(&id);
                assert!(scene.hit(f64::from(c.rect.x + 10), f64::from(c.rect.y + 10)).is_some());
            }
        }
        if !scene.cells.iter().any(|c| c.text == "More items") {
            break;
        }
        d.tap(|c| c.text == "More items");
    }
    assert!(deleted.is_empty());
    d.tap(|c| c.text == "Earlier items");
    d.choose(Act::ShelfBin);
    for _ in 0..14 {
        if d.scene().cells.iter().any(|c| c.action == Some(Act::NewSection(book))) {
            break;
        }
        d.tap(|c| c.text == "More items");
    }
    let added = d.act(Act::NewSection(book)).created.unwrap();
    assert!(d.done("Section sixty-five").affected.contains(&added));
    assert!(d.scene().cells.iter().any(|c| c.text == "Section sixty-five"));
    assert!(d.scene().cells.iter().any(|c| c.action == Some(Act::Page(A::NewPage))));
    for _ in 0..14 {
        if d.scene().cells.iter().any(|c| c.action == Some(Act::NewBook)) {
            break;
        }
        d.tap(|c| c.text == "More items");
    }
    d.choose(Act::NewBook);
    let extra = d.done("Book sixty-five").created.unwrap();
    assert!(d.scene().cells.iter().any(|c| c.action == Some(Act::NewSection(extra))));
    quit(life, owner);
}

#[test]
fn shelf_more_reaches_utilities_and_all_fallback_pens_without_management_menu() {
    use crate::demo_lifecycle::History;
    use crate::view_navigation::Jump;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    for width in [480, 720, 1440] {
        let mut d = Desk::new(&mut life, width);
        if d.browser.strip {
            d.choose(Act::TogglePanel);
        }
        let p = d.browser.position.clone().unwrap();
        let mut required = vec![
            Act::History(History::Undo),
            Act::History(History::Redo),
            Act::PasteInk,
            Act::EditPen,
            Act::Eraser,
            Act::Lasso,
            Act::Toolbar(Tab::Page),
            Act::Jump(Jump::Top),
            Act::Jump(Jump::Last),
            Act::Jump(Jump::Normal),
            Act::ReturnToPages,
        ];
        assert_ne!(p.notebook.0, p.section.0);
        let mut pens = std::collections::BTreeSet::new();
        d.choose(Act::Shelf);
        d.choose(Act::Utilities);
        for _ in 0..6 {
            let scene = d.scene();
            for (i, c) in scene.cells.iter().enumerate() {
                let Some(a) = &c.action else { continue };
                assert!(!matches!(a, Act::Books | Act::Up | Act::New | Act::Pick(_)));
                assert_eq!(scene.hit(f64::from(c.rect.x + c.rect.w / 2), f64::from(c.rect.y + 10)), Some(i));
                if let Act::Pen(slot) = a {
                    pens.insert(*slot);
                }
                assert!(!matches!(a, Act::SetPdfMode(_) | Act::Paper | Act::ExportPdf(_) | Act::ExportTool(_) | Act::OpenExport));
                required.retain(|r| r != a);
            }
            if !scene.cells.iter().any(|c| c.text == "More" && c.action.is_some()) {
                break;
            }
            d.tap(|c| c.text == "More");
        }
        assert!(required.is_empty(), "missing {} utility actions at {width}", required.len());
        if width < 1000 {
            assert_eq!(pens.len(), 10);
        }
        while d.browser.panel_page > 0 {
            d.tap(|c| c.text == "Back");
        }
        d.choose(Act::ReturnToPages);
        assert!(d.scene().cells.iter().any(|c| c.action == Some(Act::Shelf)));
    }
    quit(life, owner);
}

#[test]
fn control_only_patches_are_disjoint_and_writing_beside_shelf_never_repaints_them() {
    use crate::view_navigation::Limits;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let initial = d.scene();
    d.choose(Act::Shelf);
    let shelf = d.scene();
    let g = shelf.geometry;
    assert!(initial.repairs(&shelf, None, None).is_none()); // a real geometry change
    d.dots(Page);
    let actions = d.scene();
    assert_eq!(shelf.repairs(&actions, None, None).unwrap(), [g.panel]);
    d.choose(Act::Rename);
    let form = d.scene();
    d.browser.form.as_mut().unwrap().text = "نور و سایه".encode_utf16().collect();
    let edited = d.scene();
    let field = edited.cells.iter().find(|c| c.text == "نور و سایه").unwrap().rect;
    assert!(field.x >= g.panel.x && field.x + field.w <= g.panel.x + g.panel.w);
    assert!(field.y >= g.panel.y && field.y + field.h <= g.panel.y + g.panel.h);
    assert_eq!(form.repairs(&edited, None, None).unwrap(), [field]);
    d.choose(d.browser.dismissal().unwrap());
    d.dots(Section);
    let only_left = shelf.repairs(&d.scene(), None, None).unwrap();
    assert_eq!(only_left.len(), 1);
    assert_eq!((only_left[0].x, only_left[0].w), (0, g.canvas.x));
    let old = d.life.viewport();
    let v = Limits::new(g.canvas.w, g.canvas.h, old.scale()).with_shelf(g.canvas.x).reframe(old, 0);
    assert!(d.life.set_viewport(v));
    let before = d.scene();
    let tag = frame_for(d.life, g.canvas.w as u32, g.canvas.h as u32).0;
    paint(d.life, tag, false);
    assert!(!g.canvas_input(279., 135., false));
    assert!(g.canvas_input(280., 135., false));
    genuine_lift(d.life, 10);
    settle(d.life);
    let (_, ink, _) = frame_for(d.life, g.canvas.w as u32, g.canvas.h as u32);
    assert_eq!(ink.len(), 1);
    assert!((ink[0].samples[0].x - 290.).abs() < 1e-4);
    assert!(before == d.scene());
    quit(life, owner);
}

#[test]
fn compact_resize_dismisses_the_bin_and_its_recovery_rows() {
    let t = Temp::new();
    let deleted = seed(&t.path())[6];
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 720);
    d.choose(Act::Shelf);
    d.choose(Act::ShelfBin);
    assert!(d.scene().cells.iter().any(|c| c.action == Some(Act::Restore(deleted))));
    d.width = 420;
    d.browser.compact_fallback();
    assert!(d.browser.list.snapshot().is_none());
    assert!(!d.browser.shelf.open && !d.browser.trash);
    assert!(!d.scene().cells.iter().any(|c| matches!(c.action, Some(Act::Restore(_)))));
    quit(life, owner);
}

// Initiate a real read after a local chrome repair. Deliberately do not use
// Desk::scene again: it would drain the very reply that races the next Down.
fn down_during_read(route: &str) {
    use crate::demo_ui::paint::{Damage, PanelPaint};
    use crate::guide_paint::PaintRect;
    use crate::view_navigation::Limits;
    let t = Temp::new();
    let (book, _, _) = second_book(&t.path());
    let (mut life, owner, opened) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    if route == "cancel" {
        d.dots(Page);
        d.choose(Act::Move);
    } else {
        d.choose(Act::Shelf);
    }
    let old = d.scene();
    let g = old.geometry;
    if g.canvas.x != 0 {
        let v = d.life.viewport();
        let view = Limits::new(g.canvas.w, g.canvas.h, v.scale()).with_shelf(g.canvas.x).reframe(v, 0);
        assert!(d.life.set_viewport(view));
    }
    let tag = frame_for(d.life, g.canvas.w as u32, g.canvas.h as u32).0;
    paint(d.life, tag, false);
    let proof = PanelPaint::default();
    let damage = Damage::new(PaintRect { left: 0, top: 0, right: 1440, bottom: 880 }, g, true);
    assert_eq!(proof.painted(damage, Some(tag)), Some(tag));
    proof.presented_commands(&old, || 10);
    match route {
        "cancel" => d.choose(Act::Cancel),
        "bin" => d.choose(Act::ShelfBin),
        "book" => d.open_book(book),
        _ => unreachable!(),
    }
    let next = d.current_scene();
    let clips = old.repairs(&next, None, None).unwrap();
    assert!(!clips.is_empty());
    assert!(proof.present_repairs(&next, &clips, |_| true, || 250));
    let b = &mut d.browser;
    if b.shelf.bin {
        let query = b.query();
        assert!(!b.list.finish_dispatch(d.life, &mut 0., query, b.revision, false, false));
        assert!(b.list.awaiting_reply());
    } else {
        b.querying_lists = b.lists.send_next(|rev, q| d.life.transport().try_library_query(rev, q)).unwrap();
        assert!(b.querying_lists);
    }
    assert!(d.life.is_current() && d.life.transport().owner_needs_settlement());
    assert!(g.canvas_input(f64::from(g.canvas.x) + 10., f64::from(g.canvas.y) + 22., false));
    d.life.begin_dispatch(false, false);
    quick_packet(d.life, Kind::Down, 251, 10.);
    let preview = d.life.preview().is_some();
    let missed = d.life.missed();
    d.life.pump_after(After::default());
    d.life.begin_dispatch(false, false);
    quick_packet(d.life, Kind::Up, 252, 10.);
    d.life.pump_after(After::default());
    settle(d.life);
    let reply = d.life.transport().take_library_reply().unwrap();
    if b.querying_lists {
        assert!(b.lists.receive(reply).unwrap());
    } else {
        b.list.receive(b.query(), b.revision, reply);
    }
    quit(life, owner);
    let (mut life, owner, again) = open(&t.path());
    let (_, ink, _) = frame_for(&mut life, 1440, 880);
    quit(life, owner);
    assert_eq!(again.scope.page, opened.scope.page);
    assert!(preview, "{route}: {missed:?}, saved={}", ink.len());
    assert_eq!(ink.len(), 1);
    assert_eq!(ink[0].samples[0].x, 10. + g.canvas.x as f32);
}
#[test]
fn read_overlap_move_cancel() {
    down_during_read("cancel");
}
#[test]
fn read_overlap_open_bin() {
    down_during_read("bin");
}
#[test]
fn read_overlap_switch_book() {
    down_during_read("book");
}

#[test]
fn rtl_ink_during_a_shelf_read_uses_the_painted_right_edge_and_reopens_once() {
    use crate::view_navigation::{Limits, Navigation};
    let t = Temp::new();
    let (book, _, _) = second_book(&t.path());
    let (mut life, owner, opened) = open(&t.path());
    let tag = frame_for(&mut life, 960, 772).0;
    paint(&mut life, tag, false);
    assert!(life.history(History::SwitchStart(96)));
    settle(&mut life);
    let start = life.transport().library_version().unwrap().start;
    assert!(start.right());
    let mut d = Desk::new(&mut life, 1200);
    d.choose(Act::Shelf);
    let g = d.scene().geometry;
    assert_eq!((g.canvas.x, g.canvas.w), (280, 680));
    let limits = Limits::new(g.canvas.w, g.canvas.h, g.metrics.page_scale()).with_shelf(g.canvas.x);
    let mut nav = Navigation::default();
    nav.open(start, None);
    let view = nav.reflow(limits, d.life.viewport(), limits.normal, start);
    assert!(d.life.apply_layout(view, g.canvas.w as u32, g.canvas.h as u32));
    nav.applied(limits, start);
    assert_eq!(nav.place(view, limits.normal, start).scroll_x_pt(), 3072.);
    let tag = frame_for(d.life, g.canvas.w as u32, g.canvas.h as u32).0;
    paint(d.life, tag, false);
    d.open_book(book);
    // Do not call scene() or drive() until Up: the matching list reply is unpolled.
    assert!(d.browser.lists.send_next(|rev, q| d.life.transport().try_library_query(rev, q)).unwrap());
    assert!(d.life.is_current() && d.life.transport().owner_needs_settlement());
    assert!(d.life.navigation_generation().is_none());
    for (kind, tick, x) in [(Kind::Down, 251, 600.), (Kind::Move, 252, 620.), (Kind::Up, 253, 620.)] {
        d.life.begin_dispatch(false, false);
        quick_packet(d.life, kind, tick, x);
        if kind == Kind::Down { assert_eq!(d.life.preview().unwrap().samples[0].x, 3012.); }
        d.life.pump_after(After::default());
        assert!(d.life.take_paste_point().is_none());
    }
    assert!(d.life.transport().take_library_reply().is_none());
    settle(d.life);
    assert!(d.browser.lists.receive(d.life.transport().take_library_reply().unwrap()).unwrap());
    assert_eq!(d.life.viewport(), view);
    quit(life, owner);
    let (mut life, owner, again) = open(&t.path());
    assert_eq!(again.scope.page, opened.scope.page);
    assert_eq!(life.transport().library_version().unwrap().start, start);
    assert!(life.set_viewport(view));
    let (tag, ink, _) = frame_for(&mut life, g.canvas.w as u32, g.canvas.h as u32);
    paint(&mut life, tag, false);
    assert!(life.navigation_generation().is_some());
    assert_eq!(ink.len(), 1);
    assert_eq!((ink[0].samples[0].x, ink[0].samples.last().unwrap().x), (3012., 3027.));
    quit(life, owner);
}

#[test]
fn rtl_shelf_list_forms_bin_and_compact_tools_keep_the_same_page() {
    use crate::view_navigation::{Limits, Navigation};
    let t = Temp::new();
    let mut editor = Editor::open(&t.path(), 0).unwrap();
    let first = editor.page_id().unwrap();
    let section = editor.nodes().find(|r| r.id == first).unwrap().parent;
    for i in 1..24 { blank(&mut editor, Page, section, &format!("Page {i}")); }
    let deleted = blank(&mut editor, Page, section, "Deleted page");
    editor.apply_library_action(A::SoftDelete { id: deleted }, 1).unwrap();
    editor.select_page(first, 2).unwrap();
    close_editor(editor);
    let (mut life, owner, _) = open(&t.path());
    let tag = frame_for(&mut life, 960, 772).0;
    paint(&mut life, tag, false);
    assert!(life.history(History::SwitchStart(96)));
    settle(&mut life);
    let start = life.transport().library_version().unwrap().start;
    let original = life.scope();
    assert!(start.right());
    let mut nav = Navigation::default();
    nav.open(start, None);
    for width in [420, 479, 480, 540, 720, 999, 1000, 1200] {
        let mut d = Desk::new(&mut life, width);
        if d.browser.strip { d.choose(Act::TogglePanel); }
        let check = |d: &mut Desk<'_>, nav: &mut Navigation| {
            let g = d.scene().geometry;
            let limits = Limits::new(g.canvas.w, g.canvas.h, g.metrics.page_scale()).with_shelf(g.canvas.x);
            let v = nav.reflow(limits, d.life.viewport(), limits.normal, start);
            assert!(d.life.apply_layout(v, g.canvas.w as u32, g.canvas.h as u32));
            nav.applied(limits, start);
            assert_eq!(nav.place(v, limits.normal, start).scroll_x_pt(), 3072., "width={width}");
            assert_eq!(d.life.scope(), original);
            assert_eq!(d.life.transport().library_version().unwrap().start, start);
            g
        };
        if width >= 480 {
            if d.scene().geometry.panel.w == 0 { d.choose(Act::ToggleList); }
            assert_eq!(check(&mut d, &mut nav).panel.w, 240);
            assert_eq!(d.dots(Page), first);
            d.choose(Act::Rename);
            assert!(d.browser.form.is_some());
            check(&mut d, &mut nav);
            d.choose(d.browser.dismissal().unwrap());
            let g = d.scene().geometry;
            assert!(d.browser.wheel_pages(g, -1000));
            assert!(d.scene().cells.iter().any(|c| c.text == "Page 23"));
            assert!(d.browser.wheel_pages(g, 1000));
            d.choose(Act::Shelf);
            let g = check(&mut d, &mut nav);
            assert_eq!((g.canvas.x, g.panel.w), (280, if width < 1000 { 0 } else { 240 }));
            d.choose(Act::ShelfBin);
            assert!(d.scene().cells.iter().any(|c| c.action == Some(Act::Restore(deleted))));
            check(&mut d, &mut nav);
            d.choose(Act::ShelfBin);
            d.choose(Act::Utilities);
        } else {
            assert_eq!(check(&mut d, &mut nav).canvas.x, 0);
            d.menu(Act::Books);
        }
        check(&mut d, &mut nav);
        if width >= 480 { d.choose(Act::Toolbar(Tab::Page)); }
        for page in 0..8 {
            let scene = d.scene();
            if scene.cells.iter().any(|c| c.action == Some(Act::PageSetup)) {
                d.choose(Act::PageSetup);
                let chooser = d.scene();
                assert!(chooser.cells.iter().any(|c| c.text == "Right to left" && c.selected));
                assert!(chooser.cells.iter().any(|c| c.text == "Left to right" && c.action == Some(Act::History(History::SetSetup(nightink::demo_bridge::PageSetup::Left, 96)))));
                break;
            }
            d.choose(Act::PanelPage(page + 1));
            assert!(page < 7, "missing direction row at width {width}");
        }
    }
    quit(life, owner);
}

#[path = "backup_flow.rs"]
mod backup_checks;

fn held_row(scene: &Chrome, id: Id) -> usize {
    // Prefer compact Open to the Previous / Next page shortcuts above it.
    if let Some(i) = scene.cells.iter().position(|c| matches!(&c.action, Some(Act::Open(row)) if row.id == id)) {
        return i;
    }
    scene.cells.iter().position(|c| c.rect.y >= scene.geometry.canvas.y && match &c.action {
        Some(Act::Page(A::SelectPage { id: row }) | Act::Section(row, _)) => *row == id,
        Some(Act::ShelfBook(row)) => row.id == id,
        _ => false,
    }).expect("visible row")
}

fn row_press(d: &mut Desk<'_>, id: Id, pointer: Option<u32>)
    -> (crate::demo_ui::hold::RowHold, Chrome, crate::demo_lifecycle::PaintHit, (f64, f64))
{
    let scene = d.scene();
    let index = held_row(&scene, id);
    let r = scene.cells[index].rect;
    let at = (f64::from(r.x + 12), f64::from(r.y + 22));
    assert_eq!(scene.hit(at.0, at.1), Some(index));
    let hit = d.browser.control_hit(&scene, index, PaintTag { generation: 1, raster: 2 }).unwrap();
    let mut hold = crate::demo_ui::hold::RowHold::default();
    hold.begin(&d.browser, &scene, hit, pointer, at, 1000);
    assert!(hold.active());
    (hold, scene, hit, at)
}

#[test]
fn row_hold_compact_uses_the_proved_manage_row_without_opening_it() {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let first = e.page_id().unwrap();
    let section = e.nodes().find(|r| r.id == first).unwrap().parent;
    let second = blank(&mut e, Page, section, "Second");
    e.select_page(first, 1).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 420);
    d.choose(Act::TogglePanel);
    let (mut h, mut s, hit, at) = row_press(&mut d, second, Some(4));
    assert!(matches!(&s.cells[hit.index].action, Some(Act::Open(r)) if r.id == second));
    h.track(&d.browser, &s, hit.tag, Some(4), at, 1499);
    assert!(h.finish(&d.browser, &s, hit).is_none());
    h.track(&d.browser, &s, hit.tag, Some(4), at, 1500);
    h.decorate(&d.browser, &mut s, hit.tag);
    let menu = h.finish(&d.browser, &s, hit).unwrap().unwrap();
    assert!(matches!(&menu, Act::Pick(row) if row.id == second));
    let proof = d.browser.list.proof();
    assert!(d.browser.route_at(s.geometry, menu, false, None).is_none());
    assert_eq!(d.browser.list.proof(), proof);
    assert_eq!(d.browser.activation().unwrap().page, Some(first));
    let short = d.browser.geometry(Metrics::new(96), 420, 300, false).unwrap();
    let palette = &d.life.transport().library_version().unwrap().palette;
    let menu = d.browser.scene(short, Default::default(), Some(palette), Look::default(),
        Default::default(), Default::default(), None, 0, None);
    assert!(menu.cells.iter().any(|c| c.text == "Make subpage" && c.action == Some(Act::Indent)));
    assert_eq!(d.tap(|c| c.action == Some(Act::Indent)), Some(A::Indent { id: second }));
    let (mut h, s, hit, at) = row_press(&mut d, second, None);
    h.track(&d.browser, &s, hit.tag, None, at, 1500);
    d.browser.retire_list();
    d.scene(); // Same names and IDs, but another owner reply.
    assert_ne!(d.browser.list.proof(), proof);
    assert!(matches!(h.finish(&d.browser, &s, hit), Some(None)));
    quit(life, owner);
}

#[test]
fn row_hold_distinguishes_tap_scroll_hold_cancel_and_stale_owner() {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let first = e.page_id().unwrap();
    let section = e.nodes().find(|r| r.id == first).unwrap().parent;
    let next = blank(&mut e, Page, section, "دو");
    e.select_page(first, 1).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    for pointer in [None, Some(4), Some(7)] {
        let (mut h, s, hit, p) = row_press(&mut d, next, pointer);
        assert_eq!(h.track(&d.browser, &s, hit.tag, pointer, p, 1499), None);
        assert!(h.finish(&d.browser, &s, hit).is_none()); // normal tap
        h.track(&d.browser, &s, hit.tag, pointer, (p.0, p.1 + 9.), 1499);
        assert!(!h.tick(&mut d.browser, Some(&s), true, |_| false, 1600));
        assert!(matches!(h.finish(&d.browser, &s, hit), Some(None))); // swipe consumed, no earlier rows
        let (mut h, s, hit, p) = row_press(&mut d, next, pointer);
        assert!(h.tick(&mut d.browser, Some(&s), true, |_| false, 1500));
        assert!(h.cancel());
        assert!(matches!(h.finish(&d.browser, &s, hit), Some(None)));
        let (mut h, s, hit, _) = row_press(&mut d, next, pointer);
        h.track(&d.browser, &s, hit.tag, pointer, (0., p.1), 1600);
        assert!(matches!(h.finish(&d.browser, &s, hit), Some(None)));
        let (mut h, s, hit, _) = row_press(&mut d, next, pointer);
        h.track(&d.browser, &s, hit.tag, pointer, p, 1500);
        d.browser.revision += 1;
        assert!(matches!(h.finish(&d.browser, &s, hit), Some(None)));
        d.browser.revision -= 1;
    }
    let (mut h, s, hit, p) = row_press(&mut d, next, Some(5));
    assert!(h.owns_pointer(5) && !h.owns_pointer(6));
    let drift = (p.0 + 7., p.1);
    h.track(&d.browser, &s, hit.tag, Some(5), drift, 1200);
    assert_eq!(h.touch_slop(5, drift, 5.), 8.);
    assert!(matches!(h.finish(&d.browser, &s, hit), Some(None))); // too far for an ordinary tap
    h.track(&d.browser, &s, hit.tag, Some(5), drift, 1500);
    let menu = h.finish(&d.browser, &s, hit).unwrap().unwrap();
    assert!(d.browser.route_at(s.geometry, menu, false, None).is_none());
    let s = d.scene();
    assert!(s.cells.iter().any(|c| c.text == "Make subpage" && c.action == Some(Act::Indent)));
    assert!(!s.cells.iter().any(|c| matches!(c.text.as_str(), "Subpage" | "Promote subpage" | "Duplicate")));
    assert_eq!(d.act(Act::Indent).page, Some(first));
    let (mut h, s, hit, p) = row_press(&mut d, next, None);
    h.track(&d.browser, &s, hit.tag, None, p, 1500);
    d.browser.route_at(s.geometry, h.finish(&d.browser, &s, hit).unwrap().unwrap(), false, None);
    assert!(d.scene().cells.iter().any(|c| c.text == "Promote subpage" && c.action == Some(Act::Outdent)));
    assert_eq!(d.act(Act::Outdent).page, Some(first));
    quit(life, owner);
}

#[test]
fn row_hold_reorders_all_three_lists_and_reopens_a_whole_page_group() {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let first = e.page_id().unwrap();
    let parent = |id| e.nodes().find(|r| r.id == id).unwrap().parent.unwrap();
    let section = parent(first);
    let book = parent(section);
    let child = e.apply_library_action(A::NewSubpage { parent: first }, 1).unwrap().created.unwrap();
    e.select_page(first, 2).unwrap();
    // Named Create at the end would inherit the child's level, not be a peer.
    let last = e.apply_library_action(A::NewPage, 3).unwrap().created.unwrap();
    let other = blank(&mut e, Section, Some(book), "Other");
    let second = blank(&mut e, Notebook, None, "Second");
    e.select_page(first, 4).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    // A group cannot be dropped into itself. A peer can now become a subpage.
    for id in [first] {
        let (mut h, mut s, hit, p) = row_press(&mut d, id, None);
        let y = f64::from(s.cells[held_row(&s, child)].rect.y + 8);
        h.track(&d.browser, &s, hit.tag, None, (p.0, y), 1600);
        h.decorate(&d.browser, &mut s, hit.tag);
        assert!(matches!(h.finish(&d.browser, &s, hit), Some(None)));
    }
    for (id, after, parent) in [(first, last, Some(section)), (section, other, Some(book)), (book, second, None)] {
        if id != first && !d.browser.shelf.open { d.choose(Act::Shelf); }
        if id == book {
            d.dots(Notebook);
            let menu = d.scene();
            assert!(menu.cells.iter().any(|c| c.text == "Export notebook" && c.action == Some(Act::OpenExport)));
            assert!(d.browser.escape(d.life));
        }
        let (mut h, mut s, hit, p) = row_press(&mut d, id, Some(9));
        let y = f64::from(s.cells[held_row(&s, after)].rect.y + 34);
        assert_eq!(h.track(&d.browser, &s, hit.tag, Some(9), (p.0, y), 1600), Some(Some(hit)));
        assert_eq!(h.touch_slop(9, (p.0, y), 5.), f64::INFINITY);
        assert!(matches!(h.finish(&d.browser, &s, hit), Some(None))); // no painted insertion yet
        h.decorate(&d.browser, &mut s, hit.tag);
        let action = h.finish(&d.browser, &s, hit).unwrap().unwrap_or_else(|| panic!("missing drop {id} after {after}"));
        let moved = d.browser.route_at(s.geometry, action, false, None).unwrap();
        assert_eq!(moved, if id == first { A::DropPage { id, target: section, placement: Placement::End } }
            else { A::Move { id, parent, placement: Placement::End } });
        let gap = s.cells[s.cells.len() - 2].rect;
        let title = &s.cells.last().unwrap().text;
        d.commit(moved);
        // Up leaves the lifted frame visible. Even if the canvas wins the
        // race with the updated lists, the dropped label must not vanish.
        let mut pending = d.current_scene();
        d.browser.stabilize(&mut pending, Some(&s));
        assert!(pending.cells.iter().any(|c| c.rect == gap && c.text == *title && c.action.is_none()),
            "lost {title:?} at {gap:?} while waiting for the list");
    }
    quit(life, owner);
    let e = Editor::open(&t.path(), 5).unwrap();
    let order = |parent| e.library_snapshot(LibraryQuery::Children { parent, offset: 0, limit: 64 })
        .unwrap().rows.iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(order(None), [second, book]);
    assert_eq!(order(Some(book)), [other, section]);
    assert_eq!(order(Some(section)), [last, first, child]);
    assert_eq!(e.nodes().find(|r| r.id == child).unwrap().level, 1);
    // The verified fallback now follows the new position, not the old order.
    let mut e = e;
    e.select_page(first, 6).unwrap();
    e.apply_library_action(A::SoftDelete { id: first }, 7).unwrap();
    assert_eq!(e.page_id(), Some(last));
    close_editor(e);
}

#[test]
fn row_hold_scroll_uses_the_shown_slice_and_cancel_restores_it() {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let first = e.page_id().unwrap();
    let section = e.nodes().find(|r| r.id == first).unwrap().parent;
    for i in 0..28 { blank(&mut e, Page, section, &i.to_string()); }
    e.select_page(first, 2).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let (mut h, s, hit, p) = row_press(&mut d, first, None);
    let before = d.scene();
    let edge = (p.0, f64::from(s.geometry.client().h - 8));
    h.track(&d.browser, &s, hit.tag, None, edge, 1600);
    assert!(h.tick(&mut d.browser, Some(&s), true, |_| false, 1600));
    let mut moved = d.scene();
    assert!(!moved.cells.iter().any(|c| c.action == Some(Act::Page(A::SelectPage { id: first }))));
    // One row per edge step, not a whole screen. Drop past the first stationary row.
    let y = f64::from(moved.geometry.panel.y + 68 + 122);
    h.track(&d.browser, &moved, hit.tag, None, (p.0, y), 1700);
    h.decorate(&d.browser, &mut moved, hit.tag);
    let act = h.finish(&d.browser, &moved, hit).unwrap().unwrap();
    assert!(matches!(act, Act::Page(A::DropPage { id, .. }) if id == first));
    assert!(matches!(h.drop_anchor(&d.browser, &act), Some(crate::demo_ui::browser::PageAnchor::Column { first: 0, .. })));
    h.cancel();
    assert!(h.tick(&mut d.browser, Some(&moved), true, |_| false, 1701));
    assert!(d.scene() == before);
    quit(life, owner);
}

fn tab(scene: &Chrome, id: Id) -> usize {
    scene.cells.iter().position(|c| c.rect.y < scene.geometry.canvas.y &&
        matches!(c.action, Some(Act::Section(i, _)) if i == id)).expect("visible section tab")
}

fn at_center(scene: &Chrome, index: usize) -> (f64, f64) {
    let r = scene.cells[index].rect;
    (f64::from(r.x + r.w / 2), f64::from(r.y + r.h / 2))
}

#[test]
fn row_hold_tab_and_context_choose_only_the_painted_row_without_opening_it() {
    use crate::demo_ui::hold::RowHold;
    let t = Temp::new();
    let other = seed(&t.path())[0];
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Shelf);
    let s = d.scene();
    let active = d.browser.activation().unwrap().page.unwrap();
    let book = d.browser.position.as_ref().unwrap().notebook.0;
    for (id, on_tab) in [(other, true), (other, false), (book, false), (active, false)] {
        let index = if on_tab { tab(&s, id) } else { held_row(&s, id) };
        let at = at_center(&s, index);
        let hit = d.browser.control_hit(&s, index, PaintTag { generation: 1, raster: 2 }).unwrap();
        let mut h = RowHold::default();
        assert!(h.context(&d.browser, &s, hit, at, 99));
        let menu = h.finish(&d.browser, &s, hit).unwrap().unwrap();
        match &menu {
            Act::EditSection(r) => assert!(on_tab && r.id == id),
            Act::OpenPageMenu(r) => assert!(id == active && r.id == id),
            Act::ShelfDots(r) => assert!(!on_tab && r.id == id),
            _ => panic!("a context command must not activate a row"),
        }
        for pointer in [None, Some(11), Some(12)] {
            let mut h = RowHold::default();
            h.begin(&d.browser, &s, hit, pointer, at, 1000);
            assert!(h.tick(&mut d.browser, Some(&s), pointer.is_none(), |i| Some(i) == pointer, 1500));
            let mut preview = d.scene();
            h.decorate(&d.browser, &mut preview, hit.tag);
            assert_eq!(h.track(&d.browser, &preview, hit.tag, pointer, at, 1510), Some(Some(hit)));
            assert!(h.finish(&d.browser, &preview, hit) == Some(Some(menu.clone())));
        }
    }
    let new = s.cells.iter().position(|c| c.text == "New page").unwrap();
    let hit = d.browser.control_hit(&s, new, PaintTag { generation: 1, raster: 2 }).unwrap();
    assert!(!RowHold::default().context(&d.browser, &s, hit, at_center(&s, new), 0));
    assert_eq!(d.browser.activation().unwrap().page, Some(active));
    quit(life, owner);
}

#[test]
fn row_hold_tabs_reflow_sideways_keep_the_grip_and_require_the_last_shown_gap() {
    let t = Temp::new();
    let ids = seed(&t.path());
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let s = d.scene();
    let (a, b) = (ids[0], ids[1]);
    let i = tab(&s, a);
    let first = s.cells[i].rect;
    let second = s.cells[tab(&s, b)].rect;
    let start = (f64::from(first.x + 12), f64::from(first.y + 17));
    let hit = d.browser.control_hit(&s, i, PaintTag { generation: 1, raster: 2 }).unwrap();
    for pointer in [None, Some(3), Some(5)] {
        let mut h = crate::demo_ui::hold::RowHold::default();
        h.begin(&d.browser, &s, hit, pointer, start, 1000);
        let mut shown = d.scene();
        for (extra, shifted) in [(2, false), (5, true), (0, true)] {
            let dx = second.x - first.x + extra;
            let point = (start.0 + f64::from(dx), start.1);
            h.track(&d.browser, &shown, hit.tag, pointer, point, 1600);
            shown = d.scene();
            h.decorate(&d.browser, &mut shown, hit.tag);
            assert_eq!(shown.cells[tab(&shown, b)].rect.x, if shifted { first.x } else { second.x });
            assert!(shown.cells.iter().any(|c| c.text == "Botany" && c.rect.x == first.x + dx));
        }
        let action = h.finish(&d.browser, &shown, hit).unwrap().unwrap();
        assert!(matches!(action, Act::Page(A::Move { id, placement: Placement::Before(anchor), .. }) if id == a && anchor == ids[2]));
        // Up arrived on another slot before that slot could be painted.
        h.track(&d.browser, &shown, hit.tag, pointer, (start.0 - 8., start.1), 1620);
        assert!(matches!(h.finish(&d.browser, &shown, hit), Some(None)));
    }
    quit(life, owner);
}

#[test]
fn row_hold_page_takes_the_shown_level_and_folds_travel_as_one_row() {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let a = e.page_id().unwrap();
    let section = e.nodes().find(|r| r.id == a).unwrap().parent.unwrap();
    let child = e.apply_library_action(A::NewSubpage { parent: a }, 1).unwrap().created.unwrap();
    e.select_page(a, 2).unwrap();
    let peer = e.apply_library_action(A::NewPage, 3).unwrap().created.unwrap();
    let nested = e.apply_library_action(A::NewSubpage { parent: peer }, 4).unwrap().created.unwrap();
    e.select_page(a, 5).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.commit(A::SetPageFold { id: peer, folded: true });
    let (mut h, mut s, hit, p) = row_press(&mut d, peer, Some(8));
    let y = s.cells[held_row(&s, child)].rect.y;
    h.track(&d.browser, &s, hit.tag, Some(8), (p.0, f64::from(y + 8)), 1600);
    h.decorate(&d.browser, &mut s, hit.tag);
    assert_eq!(s.cells[held_row(&s, child)].rect.y, y + 44);
    assert!(s.cells.iter().any(|c| c.rect.y == y && c.rect.x == s.geometry.panel.x + 26 && c.rect.h == 44));
    let act = h.finish(&d.browser, &s, hit).unwrap().unwrap();
    let action = d.browser.route_at(s.geometry, act, false, None).unwrap();
    assert_eq!(action, A::DropPage { id: peer, target: section, placement: Placement::Before(child) });
    let receipt = d.commit(action);
    assert_eq!(receipt.page, Some(a));
    assert_eq!(receipt.affected, [peer, nested]);
    d.scene();
    let rows = &d.browser.lists.rows(Page).unwrap().snapshot.rows;
    assert_eq!(rows.iter().map(|r| (r.id, r.level)).collect::<Vec<_>>(), [(a, 0), (peer, 1), (nested, 2), (child, 1)]);
    // Dropping past the last row returns the entire group to top level.
    let (mut h, mut s, hit, p) = row_press(&mut d, peer, None);
    let y = s.cells[held_row(&s, child)].rect.y + 32;
    h.track(&d.browser, &s, hit.tag, None, (p.0, y.into()), 1600);
    h.decorate(&d.browser, &mut s, hit.tag);
    let act = h.finish(&d.browser, &s, hit).unwrap().unwrap();
    let action = d.browser.route_at(s.geometry, act, false, None).unwrap();
    assert_eq!(d.commit(action).page, Some(a));
    quit(life, owner);
    let e = Editor::open(&t.path(), 6).unwrap();
    let rows = e.library_snapshot(LibraryQuery::Children { parent: Some(section), offset: 0, limit: 64 }).unwrap().rows;
    assert_eq!(rows.iter().map(|r| (r.id, r.level)).collect::<Vec<_>>(), [(a, 0), (child, 1), (peer, 0), (nested, 1)]);
    close_editor(e);
}

#[test]
fn row_hold_crosses_paper_into_tabs_sections_and_notebooks_in_one_commit() {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let open_page = e.page_id().unwrap();
    let parent = |id| e.nodes().find(|r| r.id == id).unwrap().parent.unwrap();
    let home = parent(open_page);
    let book = parent(home);
    let target = blank(&mut e, Section, Some(book), "Target");
    let dest_book = blank(&mut e, Notebook, None, "Other book");
    let empty = blank(&mut e, Notebook, None, "Empty book");
    let dest_section = blank(&mut e, Section, Some(dest_book), "First");
    let [a, b, c, d] = ["A", "B", "C", "D"].map(|name| blank(&mut e, Page, Some(home), name));
    e.select_page(a, 1).unwrap();
    let sub = e.apply_library_action(A::NewSubpage { parent: a }, 2).unwrap().created.unwrap();
    e.select_page(open_page, 3).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut desk = Desk::new(&mut life, 1440);
    desk.choose(Act::Shelf);
    let mut created = None;
    for (id, to, on_tab, label) in [(a, target, true, "Target"), (b, target, false, "Target"),
        (c, dest_book, false, "Other book"), (d, empty, false, "Empty book"), (target, dest_book, false, "Other book")] {
        let (mut h, mut s, hit, p) = row_press(&mut desk, id, Some(8));
        let index = if on_tab { tab(&s, to) } else { held_row(&s, to) };
        let end = at_center(&s, index);
        assert!(h.tick(&mut desk.browser, Some(&s), false, |i| i == 8, 1500));
        assert!(h.crossing(Some(8)) && !h.crossing(Some(9)));
        let paper = (f64::from(s.geometry.canvas.x + 10), p.1);
        assert_eq!(h.track(&desk.browser, &s, hit.tag, Some(8), paper, 1600), Some(Some(hit)));
        assert!(matches!(h.finish(&desk.browser, &s, hit), Some(None)));
        h.track(&desk.browser, &s, hit.tag, Some(8), end, 1680);
        assert!(matches!(h.finish(&desk.browser, &s, hit), Some(None)));
        h.decorate(&desk.browser, &mut s, hit.tag);
        let act = h.finish(&desk.browser, &s, hit).unwrap().unwrap();
        let action = desk.browser.route_at(s.geometry, act, false, None).unwrap();
        assert_eq!(desk.browser.move_message(&action), Some(format!("Moved to {label}")));
        let revision = desk.browser.revision;
        let receipt = desk.commit(action);
        assert_eq!(receipt.page, Some(open_page));
        assert_eq!(desk.browser.revision, revision + 1);
        if id == d { created = receipt.created; }
    }
    quit(life, owner);
    let e = Editor::open(&t.path(), 5).unwrap();
    let parent = |id| e.nodes().find(|n| n.id == id).unwrap().parent.unwrap();
    assert_eq!(parent(target), dest_book);
    for id in [a, sub, b] { assert_eq!(parent(id), target); }
    assert_eq!(parent(c), dest_section);
    assert_eq!(parent(d), created.unwrap());
    assert_eq!(parent(parent(d)), empty);
    assert_eq!(e.page_id(), Some(open_page));
    close_editor(e);
}

#[test]
fn row_hold_quick_swipe_scrolls_without_mutation_and_lost_contact_restores_both_lists() {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let first = e.page_id().unwrap();
    let parent = e.nodes().find(|n| n.id == first).unwrap().parent;
    let rows: Vec<_> = (0..32).map(|i| blank(&mut e, Page, parent, &format!("P{i}"))).collect();
    e.select_page(first, 1).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let rev = d.browser.revision;
    let (mut h, s, hit, p) = row_press(&mut d, rows[5], Some(7));
    let at = (p.0, p.1 - 92.);
    assert_eq!(h.track(&d.browser, &s, hit.tag, Some(7), at, 1200), Some(Some(hit)));
    assert_eq!(h.touch_slop(7, at, 5.), f64::INFINITY);
    let swipe = h.finish(&d.browser, &s, hit).unwrap().unwrap();
    assert!(d.browser.route_at(s.geometry, swipe, false, None).is_none());
    let before = d.scene();
    assert_eq!(held_row(&before, rows[1]), before.cells.iter().position(|c| matches!(c.action, Some(Act::Page(A::SelectPage { .. }))) && c.rect.y >= before.geometry.panel.y).unwrap());
    let (mut h, s, hit, p) = row_press(&mut d, rows[5], Some(7));
    let edge = (p.0, f64::from(s.geometry.client().h - 8));
    h.track(&d.browser, &s, hit.tag, Some(7), edge, 1600);
    assert!(h.tick(&mut d.browser, Some(&s), false, |_| true, 1600));
    let moved = d.scene();
    assert!(!h.tick(&mut d.browser, Some(&moved), false, |_| true, 1749));
    assert!(h.tick(&mut d.browser, Some(&moved), false, |_| true, 1750));
    let moved = d.scene();
    assert!(!moved.cells.iter().any(|c| c.action == Some(Act::Page(A::SelectPage { id: rows[2] }))));
    assert!(h.tick(&mut d.browser, Some(&moved), false, |_| false, 1751));
    assert!(!h.active() && d.scene() == before);
    assert_eq!(d.browser.revision, rev);
    quit(life, owner);
}

// Use only the admitted rows between Down and Up, just like repair does.
fn page_edge_drag(dpi: u32, count: usize, group: bool, reverse: bool) {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let first = e.page_id().unwrap();
    let section = e.nodes().find(|r| r.id == first).unwrap().parent.unwrap();
    let mut ids = vec![first];
    for i in 1..count - usize::from(group) { ids.push(blank(&mut e, Page, Some(section), &i.to_string())); }
    if group { ids.insert(1, e.apply_library_action(A::NewSubpage { parent: first }, 1).unwrap().created.unwrap()); }
    let last = *ids.last().unwrap();
    let id = if reverse { last } else { first };
    e.select_page(id, 2).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.scene();
    let palette = d.life.transport().library_version().unwrap().palette.clone();
    let m = Metrics::new(dpi);
    let g = d.browser.geometry(m, m.px(1440), m.px(530), false).unwrap();
    let scene = |b: &Browser| b.scene(g, Default::default(), Some(&palette), Look::default(),
        Default::default(), Default::default(), None, 0, None);
    let mut s = scene(&d.browser);
    let i = held_row(&s, id);
    let hit = d.browser.control_hit(&s, i, PaintTag { generation: 1, raster: 2 }).unwrap();
    let mut h = crate::demo_ui::hold::RowHold::default();
    let start = at_center(&s, i);
    h.begin(&d.browser, &s, hit, None, start, 1000);
    let edge = if reverse { g.panel.y + m.px(68) + 2 } else { g.client().h - m.px(4) };
    h.track(&d.browser, &s, hit.tag, None, (start.0, edge.into()), 1600);
    let mut steps = 0;
    while h.tick(&mut d.browser, Some(&s), true, |_| false, 1600 + 151 * steps) {
        steps += 1;
        assert!(steps <= 64 && !d.browser.lists.refreshing());
        s = scene(&d.browser);
        h.decorate(&d.browser, &mut s, hit.tag);
    }
    let placement = if count > 64 {
        // More would query another owner window. Stop above it, before
        // the last loaded row; never substitute an unproved End.
        assert!(matches!(h.finish(&d.browser, &s, hit), Some(None)));
        let last = s.cells[held_row(&s, ids[63])].rect;
        h.track(&d.browser, &s, hit.tag, None, (start.0, (last.y + last.h / 4).into()), 12000);
        s = scene(&d.browser);
        h.decorate(&d.browser, &mut s, hit.tag);
        Placement::Before(ids[63])
    } else if reverse { Placement::Before(first) } else { Placement::End };
    let act = h.finish(&d.browser, &s, hit).unwrap().expect("painted gap");
    let expected = A::DropPage { id, target: section, placement };
    let Act::Page(ref shown) = act else { panic!("expected a page move") };
    assert_eq!(shown, &expected, "dpi {dpi}, steps {steps}");
    let gap = s.cells[s.cells.len() - 2].rect;
    assert_eq!(gap.h, m.px(44));
    assert!(gap.y + gap.h <= g.client().h);
    if reverse { assert_eq!(gap.y + gap.h, s.cells[held_row(&s, first)].rect.y); }
    else if count == 16 {
        let visible = s.page_scroll_bounds().unwrap().h / m.px(44);
        assert_eq!(visible, 8); // The former More slot now holds a page.
        assert_eq!(steps, count as u32 - visible as u32 + 1); // one extra step for the gap
        assert_eq!(gap.y, s.cells[held_row(&s, last)].rect.y + gap.h);
    }
    d.browser.page_anchor = h.drop_anchor(&d.browser, &act);
    s.cells.remove(s.cells.len() - 2);
    assert!(matches!(h.finish(&d.browser, &s, hit), Some(None)), "no painted gap, no drop");
    assert!(h.tick(&mut d.browser, Some(&s), false, |_| false, 13000));
    let action = d.browser.route_at(g, act, false, None).unwrap();
    assert_eq!(action, expected);
    d.commit(action);
    quit(life, owner);
    let e = Editor::open(&t.path(), 3).unwrap();
    let rows = e.library_snapshot(LibraryQuery::Children { parent: Some(section), offset: 0, limit: 64 }).unwrap().rows;
    if reverse { ids.rotate_right(1); }
    else if count > 64 { ids[..63].rotate_left(1); }
    else { ids.rotate_left(1 + usize::from(group)); }
    if group { assert_eq!(rows.last().unwrap().level, 1); }
    assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), ids[..count.min(64)]);
    close_editor(e);
}

#[test]
fn page_edge_first_to_end() { for dpi in [96, 144, 192] { page_edge_drag(dpi, 16, false, false); } }
#[test]
fn page_edge_group_to_end() { for dpi in [96, 144, 192] { page_edge_drag(dpi, 16, true, false); } }
#[test]
fn page_edge_more_to_load() { for dpi in [96, 144, 192] { page_edge_drag(dpi, 65, false, false); } }
#[test]
fn page_edge_last_to_start() { for dpi in [96, 144, 192] { page_edge_drag(dpi, 16, false, true); } }

#[test]
fn page_edge_grips_reach_both_visible_slots() {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let first = e.page_id().unwrap();
    let section = e.nodes().find(|r| r.id == first).unwrap().parent;
    let mut ids = vec![first];
    for i in 1..16 { ids.push(blank(&mut e, Page, section, &i.to_string())); }
    e.select_page(first, 1).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let palette = life.transport().library_version().unwrap().palette.clone();
    let mut d = Desk::new(&mut life, 1440);
    d.scene();
    for dpi in [96, 144, 192] {
        let m = Metrics::new(dpi);
        let g = d.browser.geometry(m, m.px(1440), m.px(530), false).unwrap();
        for (from, to, anchor) in [(6, 0, 0), (0, 6, 7)] {
            let mut s = d.browser.scene(g, Default::default(), Some(&palette), Look::default(),
                Default::default(), Default::default(), None, 0, None);
            let i = held_row(&s, ids[from]);
            let hit = d.browser.control_hit(&s, i, PaintTag { generation: 1, raster: 2 }).unwrap();
            let mut h = crate::demo_ui::hold::RowHold::default();
            let at = |r: crate::demo_ui::Box2| (f64::from(r.x + 12), f64::from(r.y + if to == 0 { 2 } else { r.h - 2 }));
            let target = s.cells[held_row(&s, ids[to])].rect;
            h.begin(&d.browser, &s, hit, None, at(s.cells[i].rect), 1000);
            h.track(&d.browser, &s, hit.tag, None, at(target), 1600);
            h.decorate(&d.browser, &mut s, hit.tag);
            let Some(Some(Act::Page(action))) = h.finish(&d.browser, &s, hit) else { panic!("no move") };
            assert_eq!(action, A::DropPage {
                id: ids[from], target: section.unwrap(), placement: Placement::Before(ids[anchor]),
            }, "from {from}, to {to}, dpi {dpi}");
            assert_eq!(s.cells[s.cells.len() - 2].rect.y, target.y);
        }
    }
    quit(life, owner);
}

#[test]
fn page_edge_shelf_last_sibling_before_add() {
    for kind in [Section, Notebook] {
        let t = Temp::new();
        let mut e = Editor::open(&t.path(), 0).unwrap();
        let page = e.page_id().unwrap();
        let section = e.nodes().find(|r| r.id == page).unwrap().parent.unwrap();
        let book = e.nodes().find(|r| r.id == section).unwrap().parent.unwrap();
        let (id, parent) = if kind == Notebook { (book, None) } else { (section, Some(book)) };
        let mut last = id;
        for i in 1..16 { last = blank(&mut e, kind, parent, &i.to_string()); }
        e.select_page(page, 4).unwrap();
        close_editor(e);
        let (mut life, owner, _) = open(&t.path());
        let palette = life.transport().library_version().unwrap().palette.clone();
        for dpi in [96, 144, 192] {
            let m = Metrics::new(dpi);
            let mut d = Desk::new(&mut life, 1440);
            d.choose(Act::Shelf);
            d.scene();
            let g = d.browser.geometry(m, m.px(1440), m.px(530), false).unwrap();
            let scene = |b: &Browser| b.scene(g, Default::default(), Some(&palette), Look::default(),
                Default::default(), Default::default(), None, 0, None);
            let mut s = scene(&d.browser);
            let i = held_row(&s, id);
            let hit = d.browser.control_hit(&s, i, PaintTag { generation: 1, raster: 2 }).unwrap();
            let mut h = crate::demo_ui::hold::RowHold::default();
            let start = at_center(&s, i);
            h.begin(&d.browser, &s, hit, None, start, 1000);
            h.track(&d.browser, &s, hit.tag, None, (start.0, (g.client().h - m.px(60) - 2).into()), 1600);
            for i in 0..20 {
                if !h.tick(&mut d.browser, Some(&s), true, |_| false, 1600 + 151 * i) { break; }
                s = scene(&d.browser);
                h.decorate(&d.browser, &mut s, hit.tag);
            }
            let r = s.cells[held_row(&s, last)].rect;
            h.track(&d.browser, &s, hit.tag, None, (start.0, (r.y + r.h - 2).into()), 5000);
            s = scene(&d.browser);
            h.decorate(&d.browser, &mut s, hit.tag);
            let Some(Some(Act::Page(action))) = h.finish(&d.browser, &s, hit) else { panic!("no move") };
            assert_eq!(action, A::Move { id, parent, placement: Placement::End }, "{kind:?}, {dpi}");
            assert_eq!(s.cells[s.cells.len() - 2].rect.y, r.y + r.h);
        }
        // Compact has no local edge scroll: the source remains in the same
        // five-row reply, leaving one slot. Both ends are already reachable.
        let mut d = Desk::new(&mut life, 420);
        d.choose(Act::TogglePanel);
        let g = d.scene().geometry;
        d.browser.route_at(g, Act::Up, false, None);
        if kind == Notebook { d.browser.route_at(g, Act::Up, false, None); }
        d.browser.clear_list(11);
        d.scene();
        let first = d.browser.list.snapshot().unwrap().rows[0].id;
        for (id, to, placement) in [(first, last, Placement::End), (last, first, Placement::Before(first))] {
            let (mut h, mut s, hit, p) = row_press(&mut d, id, None);
            let r = s.cells[held_row(&s, to)].rect;
            let y = if to == last { r.y + r.h - 2 } else { r.y + 2 };
            h.track(&d.browser, &s, hit.tag, None, (p.0, y.into()), 1600);
            h.decorate(&d.browser, &mut s, hit.tag);
            let Some(Some(Act::Page(action))) = h.finish(&d.browser, &s, hit) else { panic!("no compact move") };
            assert_eq!(action, A::Move { id, parent, placement });
        }
        quit(life, owner);
    }
}

#[test]
fn short_panel_pagers_are_never_drop_targets() {
    use crate::demo_ui::hold::RowHold;
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let page = e.page_id().unwrap();
    let parent = |id| e.nodes().find(|r| r.id == id).unwrap().parent.unwrap();
    let section = parent(page);
    let book = parent(section);
    for i in 1..16 {
        blank(&mut e, Page, Some(section), &format!("P{i}"));
        blank(&mut e, Section, Some(book), &format!("S{i}"));
        blank(&mut e, Notebook, None, &format!("N{i}"));
    }
    e.select_page(page, 4).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let palette = life.transport().library_version().unwrap().palette.clone();
    let scene = |b: &Browser, g| b.scene(g, Default::default(), Some(&palette), Look::default(),
        Default::default(), Default::default(), None, 0, None);
    for dpi in [96, 144, 192] {
        let m = Metrics::new(dpi);
        // A very short utility panel can split one owner reply across
        // multiple local panels. Neither the header nor in-panel pager
        // is a sibling, even if a different sibling remains offscreen.
        for width in [420, 900] {
            let mut d = Desk::new(&mut life, 420);
            d.choose(Act::TogglePanel);
            let g = d.browser.geometry(m, m.px(width), m.px(232), false).unwrap();
            for kind in [Page, Section, Notebook] {
                d.scene();
                let (s, i) = (0..20).find_map(|panel| {
                    d.browser.panel_page = panel;
                    let s = scene(&d.browser, g);
                    let i = s.cells.iter().position(|c| matches!(&c.action, Some(Act::Open(r)) if r.kind == kind))?;
                    Some((s, i))
                }).expect("compact row");
                for name in ["Back", "More"] {
                    let pager = s.cells.iter().position(|c| c.text == name && matches!(c.action, Some(Act::PanelPage(_)))).unwrap();
                    let hit = d.browser.control_hit(&s, i, PaintTag { generation: 1, raster: 2 }).unwrap();
                    let mut h = RowHold::default();
                    h.begin(&d.browser, &s, hit, None, at_center(&s, i), 1000);
                    h.track(&d.browser, &s, hit.tag, None, at_center(&s, pager), 1600);
                    assert!(h.tick(&mut d.browser, Some(&s), true, |_| false, 1600));
                    let mut over = scene(&d.browser, g);
                    h.decorate(&d.browser, &mut over, hit.tag);
                    assert!(matches!(h.finish(&d.browser, &over, hit), Some(None)));
                    assert!(over == s);
                }
                d.browser.route_at(g, Act::Up, false, None);
            }
        }
        let mut d = Desk::new(&mut life, 1440);
        d.choose(Act::Shelf);
        d.scene();
        let g = d.browser.geometry(m, m.px(1440), m.px(530), false).unwrap();
        for (kind, first) in [(Section, 2), (Notebook, 18), (Page, 2)] {
            d.browser.shelf.first = Some(first);
            let before = scene(&d.browser, g);
            let area = |c: &&CellPaint| (c.rect.x == g.panel.x) == (kind == Page) && c.rect.y >= g.canvas.y;
            let pager = |c: &&CellPaint| area(c) && matches!(c.action, Some(Act::PagePart(_)));
            if kind == Page {
                assert!(!before.cells.iter().any(|c| pager(&c)));
                assert!(d.browser.wheel_pages(g, -80));
            }
            let s = scene(&d.browser, g);
            let rows: Vec<_> = s.cells.iter().enumerate().filter(|(_, c)| area(c) && match &c.action {
                Some(Act::ShelfBook(_)) => kind == Notebook,
                Some(Act::Section(..)) => kind == Section,
                Some(Act::Page(A::SelectPage { .. })) => kind == Page,
                _ => false,
            }).map(|(i, _)| i).collect();
            assert!(rows.len() >= 3, "{kind:?} {dpi}");
            let pagers: Vec<_> = s.cells.iter().filter(pager).collect();
            if kind == Page {
                assert!(pagers.is_empty());
                // The two old pager positions are now real page rows.
                // A held reorder must reach both edges, not the header.
                for (source, target, top) in [(rows[0], *rows.last().unwrap(), false), (*rows.last().unwrap(), rows[0], true)] {
                    let hit = d.browser.control_hit(&s, source, PaintTag { generation: 1, raster: 2 }).unwrap();
                    let mut h = RowHold::default();
                    h.begin(&d.browser, &s, hit, None, at_center(&s, source), 1000);
                    let r = s.cells[target].rect;
                    let y = if top { r.y + m.px(3) } else { r.y + r.h - m.px(3) };
                    h.track(&d.browser, &s, hit.tag, None, ((r.x + 12).into(), y.into()), 1600);
                    let mut shown = scene(&d.browser, g);
                    h.decorate(&d.browser, &mut shown, hit.tag);
                    assert!(matches!(h.finish(&d.browser, &shown, hit), Some(Some(Act::Page(_)))));
                    assert_eq!(shown.cells[shown.cells.len() - 2].rect.y, r.y);
                    h.track(&d.browser, &shown, hit.tag, None, ((r.x + 12).into(), (g.panel.y + 1).into()), 1601);
                    assert!(matches!(h.finish(&d.browser, &shown, hit), Some(None)));
                }
                continue;
            }
            assert_eq!(pagers.len(), 2, "{kind:?} {dpi}");
            for (end, control) in pagers.iter().enumerate() {
                let (source, target) = if end == 0 { (*rows.last().unwrap(), rows[0]) }
                    else { (rows[0], *rows.last().unwrap()) };
                let hit = d.browser.control_hit(&s, source, PaintTag { generation: 1, raster: 2 }).unwrap();
                let mut h = RowHold::default();
                h.begin(&d.browser, &s, hit, None, at_center(&s, source), 1000);
                let r = s.cells[target].rect;
                let y = if end == 0 { r.y + m.px(3) } else { r.y + r.h - m.px(3) };
                h.track(&d.browser, &s, hit.tag, None, ((r.x + 12).into(), y.into()), 1600);
                let mut shown = scene(&d.browser, g);
                h.decorate(&d.browser, &mut shown, hit.tag);
                assert!(matches!(h.finish(&d.browser, &shown, hit), Some(Some(Act::Page(_)))),
                    "could not reach last visible {kind:?} slot near {}", control.text);
                let gap = shown.cells[shown.cells.len() - 2].rect;
                assert_eq!((gap.y, gap.h), (r.y, r.h), "gap must land in the visible slot");
                let r = control.rect;
                let at = (f64::from(r.x + 12), f64::from(r.y + r.h / 2));
                h.track(&d.browser, &shown, hit.tag, None, at, 1601);
                // An Up may arrive before another repair, or after it.
                assert!(matches!(h.finish(&d.browser, &shown, hit), Some(None)), "stale drop on {}", control.text);
                let mut over = scene(&d.browser, g);
                h.decorate(&d.browser, &mut over, hit.tag);
                assert!(matches!(h.finish(&d.browser, &over, hit), Some(None)), "drop on {}", control.text);
            }
        }
    }
    quit(life, owner);
}

#[test]
fn row_hold_compact_reorder_uses_its_own_page_snapshot() {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let first = e.page_id().unwrap();
    let parent = e.nodes().find(|r| r.id == first).unwrap().parent;
    let second = blank(&mut e, Page, parent, "Two");
    e.select_page(first, 1).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 420);
    d.choose(Act::TogglePanel);
    let (mut h, mut s, hit, p) = row_press(&mut d, first, None);
    let y = f64::from(s.cells[held_row(&s, second)].rect.y + 35);
    h.track(&d.browser, &s, hit.tag, None, (p.0, y), 1550);
    h.decorate(&d.browser, &mut s, hit.tag);
    let action = h.finish(&d.browser, &s, hit).unwrap().unwrap();
    assert!(matches!(action, Act::Page(A::DropPage { id, target, placement: Placement::End })
        if id == first && Some(target) == parent));
    quit(life, owner);
}

#[test]
fn row_hold_overflow_edge_reveals_one_more_section_without_opening_it() {
    let t = Temp::new();
    let ids = seed(&t.path());
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 720);
    let mut s = d.scene();
    let first = d.browser.position.as_ref().unwrap().section.0;
    let index = tab(&s, first);
    let hit = d.browser.control_hit(&s, index, PaintTag { generation: 1, raster: 2 }).unwrap();
    let start = at_center(&s, index);
    let mut h = crate::demo_ui::hold::RowHold::default();
    h.begin(&d.browser, &s, hit, Some(9), start, 1000);
    let overflow = s.cells.iter().find(|c| matches!(c.action, Some(Act::Sections(_)))).unwrap();
    let edge = (f64::from(overflow.rect.x - 12), start.1);
    let before = s.cells.iter().filter(|c| matches!(c.action, Some(Act::Section(..)))).count();
    assert!(before > 1 && before < ids.len());
    h.track(&d.browser, &s, hit.tag, Some(9), edge, 1600);
    assert!(h.tick(&mut d.browser, Some(&s), false, |_| true, 1600));
    h.decorate(&d.browser, &mut s, hit.tag);
    let action = h.finish(&d.browser, &s, hit).unwrap().unwrap();
    assert!(matches!(action, Act::Page(A::Move { id, placement: Placement::Before(anchor), .. })
        if id == first && anchor == ids[before - 1]));
    assert_eq!(d.browser.position.as_ref().unwrap().section.0, first);
    h.cancel();
    assert!(h.tick(&mut d.browser, Some(&s), false, |_| true, 1601));
    assert_eq!(tab(&d.scene(), first), index);
    quit(life, owner);
}

#[test]
fn shelf_after_hold_or_cancel_consumes_the_page_press_before_tools_and_ruler() {
    use crate::demo_lifecycle::Surface;
    for (tool, cancel) in [(Act::InsertSpace, false), (Act::Lasso, true), (Act::Eraser, false),
        (Act::PickShape(crate::shape_tool::Shape::Grid), true)] {
        let t = Temp::new();
        let (other, _, _) = second_book(&t.path());
        let (mut life, owner, opened) = open(&t.path());
        let mut d = Desk::new(&mut life, 1440);
        d.browser.take_tool(d.life, tool);
        d.choose(Act::Shelf);
        let (mut hold, scene, hit, at) = row_press(&mut d, other, Some(7));
        assert!(d.browser.shelf_paper(&scene, at.0, at.1).is_none());
        hold.track(&d.browser, &scene, hit.tag, Some(7), at, 1500);
        if cancel { assert!(hold.cancel()); }
        let menu = hold.finish(&d.browser, &scene, hit).unwrap();
        assert_eq!(menu.is_none(), cancel);
        if let Some(menu) = menu { assert!(d.browser.route_at(scene.geometry, menu, false, None).is_none()); }
        let scene = d.scene();
        assert!(d.browser.shelf.open);
        assert_eq!(d.browser.shelf.picked.is_some(), !cancel);
        let c = scene.geometry.canvas;
        d.life.toggle_ruler(c.w, c.h);
        let ruler = d.life.ruler;
        let (tag, _, _) = frame_for(d.life, c.w as u32, c.h as u32);
        d.life.stage_ruler(tag);
        paint(d.life, tag, false);
        let (x, y) = (f64::from(c.x + c.w / 2), f64::from(c.y + c.h / 2));
        let index = d.browser.shelf_paper(&scene, x, y).unwrap();
        let hit = d.browser.control_hit(&scene, index, tag).unwrap();
        for (kind, tick) in [(Kind::Down, 10), (Kind::Up, 11)] {
            let mut p = mouse(kind, tick, x);
            p.device = Device::Pen { id: 7, native_device: 9 };
            p.point.as_mut().unwrap().y = y;
            p.frame = tick;
            p.counter = tick.into();
            d.life.pump_before(Before::default());
            d.life.packet_on(p, Surface::Controls(Some(hit)));
            if kind == Kind::Down {
                assert!(d.life.bound_to_control());
                d.life.pump_after(After::default());
            }
        }
        let hit = d.life.finish_control(Some(tag)).unwrap();
        let action = d.browser.stage_command(&scene, hit, d.life).unwrap();
        d.life.pump_after(After::default());
        assert!(d.browser.route_at(scene.geometry, action, false, None).is_none());
        assert!(!d.browser.shelf.open && d.browser.shelf.picked.is_none());
        assert_eq!(d.life.ruler, ruler);
        assert_eq!(d.life.scope().unwrap().page, u64::try_from(opened.scope.page).unwrap());
        assert!(d.life.preview().is_none() && !d.life.editing_overlay() && d.life.pending().is_none());
        assert_eq!(d.life.edit_cut(), 0);
        quit(life, owner);
    }
}

#[test]
fn section_tab_color_keeps_draft_escape_keeps_color_and_outside_saves_name() {
    for width in [480, 720, 1440] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, width);
        if d.browser.strip { d.choose(Act::TogglePanel); }
        let g = d.scene().geometry;
        let original = d.browser.lists.rows(Section).unwrap().snapshot.rows[0].clone();
        let id = original.id;
        let color = nightink::library::COLORS.into_iter().find(|c| *c != original.color).unwrap();
        let mut stale = original.clone();
        stale.name.push('!');
        assert!(d.browser.route_at(g, Act::EditSection(stale), false, None).is_none());
        assert!(!d.browser.editing_tab());
        // Both a stationary lift and a context press deliver this exact row.
        d.browser.route_at(g, Act::EditSection(original.clone()), false, None);
        let scene = d.scene();
        let popup = scene.tab_popup().unwrap();
        assert!(popup.x >= 8 && popup.x + popup.w <= width - 8 && popup.y >= g.canvas.y);
        assert!(scene.cells.iter().all(|c| c.action != Some(Act::Delete)));
        assert!(scene.cells.iter().filter(|c| matches!(c.action, Some(Act::SectionMore(_) | Act::SectionColor(..))))
            .all(|c| c.rect.h >= 44 && c.rect.w >= 44));
        let f = d.browser.form.as_mut().unwrap();
        assert!(f.marked);
        for c in "درس 🖋".encode_utf16().chain([8]) { assert!(f.edit_name(c, true)); }
        assert_eq!(String::from_utf16(&f.text).unwrap(), "درس ");
        assert!(d.act(Act::SectionColor(id, color)).affected.contains(&id));
        let scene = d.scene();
        assert!(scene.cells.iter().any(|c| c.action == Some(Act::SectionColor(id, color)) && c.selected));
        assert_eq!(String::from_utf16(&d.browser.form.as_ref().unwrap().text).unwrap(), "درس ");
        let proof = crate::demo_ui::paint::PanelPaint::default();
        proof.presented_commands(&scene, || 500);
        let popup = scene.tab_popup().unwrap();
        let (x, y) = (f64::from(popup.x + 1), f64::from(popup.y + 1));
        assert!(proof.menu_input(x, y, false, 800));
        assert!(d.browser.escape(d.life));
        let closed = d.scene();
        assert!(scene.repairs(&closed, None, None).is_none());
        proof.presented_commands(&closed, || 1000);
        assert!(proof.menu_input(x, y, false, 1199));
        assert!(!proof.menu_input(x, y, false, 1200));
        let updated = d.browser.lists.rows(Section).unwrap().snapshot.rows[0].clone();
        assert_eq!(updated.color, color);
        assert_eq!(updated.name, original.name);
        assert!(!d.browser.editing_tab() && !d.browser.shelf.open);
        d.browser.route_at(g, Act::EditSection(updated), false, None);
        let f = d.browser.form.as_mut().unwrap();
        for c in "طرح ۲ Studio".encode_utf16() { assert!(f.edit_name(c, true)); }
        let scene = d.scene();
        let save = scene.hit(32., 460.).unwrap();
        assert!(Some(save) == d.browser.tab_enter(&scene));
        let action = d.browser.route_at(g, scene.command(save).unwrap(), false, None).unwrap();
        assert!(d.commit(action).affected.contains(&id));
        assert!(!d.browser.editing_tab() && !d.browser.shelf.open);
        quit(life, owner);
        let editor = Editor::open(&t.path(), 4).unwrap();
        let saved = editor.nodes().find(|n| n.id == id).unwrap();
        assert_eq!((saved.name.as_str(), saved.color), ("طرح ۲ Studio", color));
        close_editor(editor);
    }
}

#[test]
fn section_tab_more_guards_delete_and_never_opens_the_shelf() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let book = d.browser.position.as_ref().unwrap().notebook.0;
    let receipt = d.act(Act::NewSection(book));
    let id = receipt.created.unwrap();
    let page = receipt.page.unwrap();
    assert!(d.browser.form.as_mut().unwrap().edit_name(8, true));
    d.choose(Act::Confirm); // empty replacement keeps the default
    let g = d.scene().geometry;
    let row = d.browser.lists.rows(Section).unwrap().snapshot.rows.iter().find(|r| r.id == id).unwrap().clone();
    assert_eq!(row.name, "New section");
    d.browser.route_at(g, Act::EditSection(row.clone()), false, None);
    for c in "Fresh".encode_utf16() { d.browser.form.as_mut().unwrap().edit_name(c, true); }
    d.act(Act::SectionMore(id)); // save before opening commands
    let menu = d.scene();
    assert!(menu.cells.iter().any(|c| c.action == Some(Act::Move)));
    assert!(menu.cells.iter().any(|c| matches!(c.action, Some(Act::ExportRow(_)))));
    d.choose(Act::Delete);
    let confirm = d.scene();
    assert!(d.browser.tab_enter(&confirm).is_none());
    let cancel = confirm.hit(90., 600.).unwrap();
    assert!(confirm.cells[cancel].action == Some(Act::Cancel));
    assert!(!d.browser.shelf.open);
    d.act(Act::Confirm);
    assert!(!d.browser.editing_tab() && !d.browser.shelf.open);
    quit(life, owner);
    let editor = Editor::open(&t.path(), 4).unwrap();
    let section = editor.nodes().find(|n| n.id == id).unwrap();
    assert_eq!(section.name, "Fresh");
    assert!(section.deleted.is_some());
    assert_eq!(editor.nodes().find(|n| n.id == page).unwrap().parent, Some(id));
    close_editor(editor);
}

#[test]
fn section_tab_browsing_and_reopen_do_not_create_pages() {
    let t = Temp::new();
    let empty = seed(&t.path())[3];
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Shelf);
    d.browser.show_section(empty);
    d.scene();
    assert!(d.browser.lists.rows(Page).unwrap().snapshot.rows.is_empty());
    quit(life, owner);
    let editor = Editor::open(&t.path(), 4).unwrap();
    assert!(!editor.nodes().any(|n| n.parent == Some(empty)));
    close_editor(editor);
}

#[test]
fn section_tab_tap_saves_name_and_opens_empty_sibling_once() {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let book = e.nodes().find(|r| r.kind == nightink::model::Kind::Notebook).unwrap().id;
    let other = blank(&mut e, Section, Some(book), "Empty");
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let g = d.scene().geometry;
    let row = d.browser.lists.rows(Section).unwrap().snapshot.rows[0].clone();
    let id = row.id;
    d.browser.route_at(g, Act::EditSection(row.clone()), false, None);
    let color = nightink::library::COLORS.into_iter().find(|c| *c != row.color).unwrap();
    let draft = "یادداشت ۳";
    for c in draft.encode_utf16() { d.browser.form.as_mut().unwrap().edit_name(c, true); }
    let applied = d.act(Act::SectionColor(id, color));
    assert_eq!(applied.affected, vec![id]);
    d.scene();
    assert_eq!(d.browser.lists.rows(Section).unwrap().snapshot.rows[0].name, row.name);
    let opened = d.act(Act::Section(other, None));
    let page = opened.created.unwrap();
    assert_eq!(opened.page, Some(page));
    assert!(opened.affected.contains(&id));
    assert!(!d.browser.shelf.open && !d.browser.editing_tab());
    quit(life, owner);
    let editor = Editor::open(&t.path(), 4).unwrap();
    let saved = editor.nodes().find(|n| n.id == id).unwrap();
    assert_eq!((saved.name.as_str(), saved.color), (draft, color));
    assert_eq!(editor.nodes().filter(|n| n.parent == Some(other)).count(), 1);
    assert_eq!(editor.page_id(), Some(page));
    close_editor(editor);
}

#[test]
fn section_tab_move_uses_proved_notebook_without_opening_shelf() {
    let t = Temp::new();
    let mut editor = Editor::open(&t.path(), 0).unwrap();
    for i in 1..64 { blank(&mut editor, Notebook, None, &format!("Notebook {i}")); }
    let book = blank(&mut editor, Notebook, None, "Last notebook");
    close_editor(editor);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let g = d.scene().geometry;
    let row = d.browser.lists.rows(Section).unwrap().snapshot.rows[0].clone();
    let id = row.id;
    d.browser.route_at(g, Act::EditSection(row), false, None);
    d.choose(Act::SectionMore(id));
    d.choose(Act::Move);
    assert!(!d.browser.shelf.open);
    for _ in 0..16 { d.tap(|c| c.text == "Next" && c.action.is_some()); }
    let moved = d.act(Act::SectionMoveTo(id, book));
    assert!(moved.affected.contains(&id));
    quit(life, owner);
    let editor = Editor::open(&t.path(), 4).unwrap();
    assert_eq!(editor.nodes().find(|n| n.id == id).unwrap().parent, Some(book));
    close_editor(editor);
}

#[test]
fn section_tab_overflow_keeps_plus_and_never_opens_shelf() {
    for width in [480, 584, 720] {
        let t = Temp::new();
        seed(&t.path());
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, width);
        if d.browser.strip { d.choose(Act::TogglePanel); }
        let book = d.browser.position.as_ref().unwrap().notebook.0;
        let s = d.scene();
        assert!(s.cells.iter().any(|c| c.action == Some(Act::Sections(book))));
        assert!(!d.browser.shelf.open);
        let created = d.act(Act::NewSection(book));
        assert!(created.page.is_some());
        let editing = d.scene();
        assert!(editing.cells.iter().any(|c| c.text == "New section" && c.selected));
        assert!(!d.browser.shelf.open);
        d.choose(Act::Cancel);
        assert_eq!(d.browser.position.as_ref().unwrap().section.0, created.created.unwrap());
        quit(life, owner);
    }
}

#[test]
fn section_tab_refused_activation_rolls_back_page_section_and_name_together() {
    let t = Temp::new();
    let mut editor = Editor::open(&t.path(), 0).unwrap();
    let original_page = editor.page_id();
    let current = editor.nodes().find(|r| r.kind == nightink::model::Kind::Section).unwrap().clone();
    let book = current.parent.unwrap();
    let other = blank(&mut editor, Section, Some(book), "Empty");
    let count = editor.nodes().count();
    close_editor(editor);
    Db::open_existing(&t.path()).unwrap().exec("CREATE TRIGGER refuse_tab BEFORE INSERT ON setting \
        WHEN NEW.key='nightink.active_page.v1' BEGIN SELECT RAISE(ABORT,'test rejection'); END;").unwrap();
    let mut editor = Editor::open(&t.path(), 1).unwrap();
    for action in [A::NewSection { book }, A::OpenSection {
        id: other, preferred: original_page, rename: Some((current.id, "Rejected".into())),
    }] {
        assert!(editor.apply_library_action(action, 2).is_err());
        assert_eq!(editor.nodes().count(), count);
        assert_eq!(editor.page_id(), original_page);
    }
    close_editor(editor);
    let mut editor = Editor::open(&t.path(), 3).unwrap();
    assert_eq!(editor.nodes().count(), count);
    assert_eq!(editor.nodes().find(|r| r.id == current.id).unwrap().name, current.name);
    assert_eq!(editor.page_id(), original_page);
    assert!(!editor.nodes().any(|r| r.parent == Some(other)));
    assert!(editor.apply_library_action(A::SectionColor { id: book, color: nightink::library::COLORS[0] }, 4).is_err());
    close_editor(editor);
}

#[test]
fn section_tab_rename_keeps_the_browsed_book_without_switching_paper() {
    let t = Temp::new();
    let (book, section, _) = second_book(&t.path());
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let prior = d.browser.activation();
    d.choose(Act::Shelf);
    d.open_book(book);
    let g = d.scene().geometry;
    let row = d.browser.lists.rows(Section).unwrap().snapshot.rows[0].clone();
    assert_eq!(row.id, section);
    d.browser.route_at(g, Act::EditSection(row), false, None);
    assert!(d.done("Renamed").affected.contains(&section));
    assert!(d.scene().cells.iter().any(|c| c.text == "Renamed" && c.action == Some(Act::Section(section, None))));
    assert_eq!(d.browser.activation(), prior);
    assert!(d.browser.shelf.open);
    quit(life, owner);
}

#[path = "flicker.rs"]
mod flicker;
