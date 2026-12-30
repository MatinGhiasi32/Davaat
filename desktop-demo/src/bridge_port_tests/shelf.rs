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
        assert_eq!(scene.cells.iter().filter(|c| c.action.is_some()).count(), 2);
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
        d.choose(Act::NewSection(book));
        d.choose(d.browser.dismissal().unwrap());
        d.choose(Act::NewSection(book));
        let section = d.done("یادداشت‌های روزانه").created.unwrap();
        let pending = d.current_scene();
        assert!(!pending.cells.iter().any(|c| c.text == "New page" && c.action.is_some()));
        assert!(d.scene().cells.iter().any(|c| c.text == "No pages yet"));
        let page = d.act(Act::Page(A::NewPageIn { section })).created.unwrap();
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
        .filter(|c| matches!(c.text.as_str(), "Make page" | "Make subpage"))
        .all(|c| c.action.is_none()));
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
    d.choose(Act::NewSection(book));
    let added = d.done("Section sixty-five").created.unwrap();
    assert!(d.scene().cells.iter().any(|c| c.text == "Section sixty-five"));
    assert!(d.scene().cells.iter().any(|c| c.action == Some(Act::Page(A::NewPageIn { section: added }))));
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
            Act::Paper,
            Act::Jump(Jump::Top),
            Act::Jump(Jump::Last),
            Act::Jump(Jump::Normal),
            Act::ExportPdf(None),
            Act::ReturnToPages,
        ];
        assert_ne!(p.notebook.0, p.section.0);
        let mut collections = vec![
            (format!("Export notebook: {}", p.notebook.1), p.notebook.0),
            (format!("Export section: {}", p.section.1), p.section.0),
        ];
        let mut pdf = false;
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
                if matches!(a, Act::SetPdfMode(_)) {
                    pdf = true;
                }
                if let Act::ExportTool(_) = a {
                    let version = d.life.transport().library_version().unwrap();
                    // Desk::current_scene paints the default mode. Require the exact
                    // displayed label AND the independently expected collection id.
                    let resolved = d.browser.pdf_target(a, scene.geometry, version, Default::default());
                    let index = collections.iter().position(|(label, id)| {
                        c.text == *label && matches!(resolved, Some(Some(bridge::PdfTarget::Collection(found))) if found == *id)
                    }).unwrap_or_else(|| panic!("wrong or duplicate Tools export at {width}: {}", c.text));
                    collections.remove(index);
                }
                required.retain(|r| r != a);
            }
            if !scene.cells.iter().any(|c| c.text == "More" && c.action.is_some()) {
                break;
            }
            d.tap(|c| c.text == "More");
        }
        assert!(collections.is_empty(), "missing Tools exports at {width}: {collections:?}");
        assert!(pdf && required.is_empty(), "missing {} utility actions at {width}", required.len());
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
    assert_eq!(form.repairs(&d.scene(), None, None).unwrap(), [g.panel]);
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
            d.tap(|c| matches!(c.action, Some(Act::PagePart(_))) && c.text.ends_with("more pages"));
            assert!(d.scene().cells.iter().any(|c| c.text == "Page 23"));
            d.tap(|c| matches!(c.action, Some(Act::PagePart(_))) && c.text.ends_with("earlier pages"));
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
        for page in 0..8 {
            let scene = d.scene();
            if scene.cells.iter().any(|c| c.action == Some(Act::Paper)) {
                d.choose(Act::Paper);
                let chooser = d.scene();
                assert!(chooser.cells.iter().any(|c| c.text == "Starts right" && c.selected));
                assert!(chooser.cells.iter().any(|c| c.text == "Starts left" && c.action == Some(Act::History(History::SwitchStart(96)))));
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
