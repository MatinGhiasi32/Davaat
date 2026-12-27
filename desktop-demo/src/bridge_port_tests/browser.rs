//! Drive the production Browser with actual scene hits, keyed owner replies and synthetic SQLite.
#[path = "export_ui.rs"]
mod export_ui;

use super::*;
use crate::demo_ui::{browser::Browser, Act, CellPaint, Chrome, Geometry, Metrics};
use nightink::editor::{CloseOutcome, Editor};
use nightink::library::{
    LibraryAction as A,
    LibraryKind::{Page, Section},
    Placement,
};
use nightink::model::{Id, Look};

// A stays open. B has contents, the fourth added section is empty and hidden by
// tab overflow, and the last section requires a second utility list window.
fn seed(path: &Path) -> Vec<Id> {
    let mut editor = Editor::open(path, 0).unwrap();
    let first = editor.page_id().unwrap();
    let parent = |id| editor.nodes().find(|n| n.id == id).unwrap().parent.unwrap();
    let book = parent(parent(first));
    let mut create = |kind, parent, name: &str| {
        editor
            .apply_library_action(
                A::Create { kind, parent: Some(parent), name: name.into(), placement: Placement::End },
                1,
            )
            .unwrap()
            .created
            .unwrap()
    };
    let ids: Vec<_> = ["Botany", "Clay", "Drawing", "Empty", "Frames", "Garden", "Deleted"]
        .into_iter()
        .map(|name| create(Section, book, name))
        .collect();
    create(Page, ids[0], "Flowers");
    editor.apply_library_action(A::SoftDelete { id: ids[6] }, 2).unwrap();
    editor.select_page(first, 3).unwrap();
    assert!(matches!(editor.close(4), CloseOutcome::Closed(r) if r.clean()));
    ids
}

struct Desk<'a> {
    life: &'a mut Life<BridgePort>,
    browser: Browser,
    width: i32,
}
impl<'a> Desk<'a> {
    fn new(life: &'a mut Life<BridgePort>, width: i32) -> Self {
        let mut browser = Browser::default();
        browser.follow(life.transport().library_version().unwrap().clone(), true);
        browser.strip = Metrics::new(96).strip_for(width, false);
        Self { life, browser, width }
    }
    fn notebook(&self) -> bool {
        self.browser.normal() && Geometry::fits_lists(Metrics::new(96), self.width, 880)
    }
    fn current_scene(&mut self) -> Chrome {
        let g = self.browser.geometry(Metrics::new(96), self.width, 880, false).unwrap();
        let version = self.life.transport().library_version().unwrap();
        let paper = Look { start: version.start, ..Look::default() };
        let palette = version.palette.clone();
        self.browser.scene(
            g,
            Default::default(),
            Some(&palette),
            paper,
            self.life.eraser,
            self.life.lasso,
            self.life.selection.as_ref().map(|s| s.ids.as_slice()),
            0,
            None,
        )
    }
    fn scene(&mut self) -> Chrome {
        let notebook = self.notebook();
        let b = &mut self.browser;
        if notebook && !b.shelf.bin {
            while b.lists.send_next(|rev, query| self.life.transport().try_library_query(rev, query)).unwrap() {
                b.lists.receive(owner_list_reply(self.life)).unwrap();
            }
        } else if b.list.needs_query() && b.form.is_none() {
            let query = b.query();
            read_list(self.life, &mut b.list, query);
        }
        self.current_scene()
    }
    #[track_caller]
    fn tap(&mut self, wanted: impl Fn(&CellPaint) -> bool) -> Option<A> {
        let scene = self.scene();
        let index = scene.cells.iter().position(wanted).expect("control not in this scene");
        let r = scene.cells[index].rect;
        assert_eq!(scene.hit((r.x + r.w / 2).into(), (r.y + r.h / 2).into()), Some(index));
        let action = scene.cells[index].action.clone().unwrap();
        if !self.browser.can_change(self.life) {
            return None;
        }
        match action {
            Act::TogglePanel => self.browser.toggle_strip(),
            Act::ToggleList => self.browser.toggle_list(scene.geometry),
            Act::PanelPage(page) => self.browser.panel_page = page,
            Act::Eraser | Act::Lasso => action.select_tool(self.life),
            other => return self.browser.route_at(scene.geometry, other, false, None),
        }
        None
    }
    #[track_caller]
    fn choose(&mut self, action: Act) {
        assert!(self.tap(|c| c.action.as_ref() == Some(&action)).is_none());
    }
}

#[test]
fn overflow_empty_section_new_page_reopens_in_that_section_only() {
    let t = Temp::new();
    let target = seed(&t.path())[3];
    let (mut life, owner, opened) = open(&t.path());
    let mut desk = Desk::new(&mut life, 584);
    let p = desk.browser.position.clone().unwrap();
    assert!(!desk.scene().cells.iter().any(|c| c.action == Some(Act::Section(target, None))));
    desk.choose(Act::Sections(p.notebook.0));
    let section = desk.tap(|c| c.action == Some(Act::Section(target, None))).unwrap();
    desk.commit(section);
    let pending = desk.current_scene();
    let scene = desk.scene();
    assert!(scene.cells.iter().any(|c| c.text == "Empty"));
    assert!(desk.browser.lists.rows(Page).unwrap().snapshot.rows.is_empty());
    let action = desk.tap(|c| c.text == "New page").unwrap();
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    let rev = life.transport().library_version().unwrap().revision;
    life.transport().try_library_action(rev, tag.generation, action).unwrap();
    let bridge::LibraryResult::Action(Ok(receipt)) = owner_list_reply(&mut life).result else { panic!("create") };
    let made = receipt.created.unwrap();
    assert_eq!(receipt.page, Some(made));
    let scope = life.transport().scope().unwrap();
    assert!(life.change_scope(scope, life.viewport()));
    quit(life, owner);
    let editor = Editor::open(&t.path(), 5).unwrap();
    assert_eq!(editor.page_id(), Some(made));
    assert_eq!(editor.nodes().find(|n| n.id == made).unwrap().parent, Some(target));
    let siblings: Vec<_> = editor.nodes().filter(|n| n.parent == Some(p.section.0)).map(|n| n.id).collect();
    assert_eq!(siblings, [opened.scope.page]);
    assert!(pending.cells.iter().all(|c| c.text != "New page" || c.action.is_none()));
    assert!(matches!(editor.close(6), CloseOutcome::Closed(r) if r.clean()));
}

#[test]
fn page_dots_bind_to_the_accepted_row_not_another_utility_query() {
    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let mut desk = Desk::new(&mut life, 1440);
    desk.tap(|c| c.text.is_empty() && c.rect.x >= 1200 && c.rect.y > 108 && c.action.is_some());
    let ready = desk.scene();
    assert!(ready.cells.iter().any(|c| c.action == Some(Act::Delete)));
    assert_eq!(desk.browser.shelf.picked.as_ref().unwrap().id, opened.scope.page);
    desk.choose(Act::Delete);
    assert_eq!(desk.tap(|c| matches!(c.action, Some(Act::Confirm))), Some(A::SoftDelete { id: opened.scope.page }));
    quit(life, owner);
}

fn manage_section(next: bool) {
    let t = Temp::new();
    let ids = seed(&t.path());
    let id = ids[if next { 5 } else { 0 }];
    let (mut life, owner, _) = open(&t.path());
    let mut desk = Desk::new(&mut life, 420);
    desk.choose(Act::TogglePanel);
    desk.tap(|c| c.text == "More");
    desk.choose(Act::Up);
    if next {
        desk.choose(Act::Next);
    }
    let query = desk.browser.query();
    desk.tap(|c| matches!(&c.action,Some(Act::Pick(r)) if r.id == id));
    let scene = desk.scene();
    assert_eq!(desk.browser.query(), query, "Manage changed the shown parent or offset");
    let version = desk.life.transport().library_version().unwrap();
    let export = scene.cells.iter().find(|c| c.text == "Export section").unwrap();
    let Some(Act::ExportRow(choice)) = export.action else { panic!("section export") };
    assert!(matches!(desk.browser.export_row(choice, scene.geometry, version, Default::default(), false),
        Some(bridge::PdfTarget::Row { id: target, kind: Section, .. }) if target == id));
    assert!(scene.cells.iter().any(|c| c.selected && matches!(&c.action,Some(Act::Pick(r)) if r.id == id)));
    desk.choose(Act::Delete);
    assert_eq!(desk.tap(|c| matches!(c.action, Some(Act::Confirm))), Some(A::SoftDelete { id }));
    desk.choose(desk.browser.dismissal().unwrap());
    desk.choose(Act::Rename);
    assert!(
        matches!(desk.tap(|c| matches!(c.action, Some(Act::Confirm))), Some(A::Rename { id: target, .. }) if target == id)
    );
    desk.choose(desk.browser.dismissal().unwrap());
    desk.choose(Act::Move);
    assert!(
        matches!(desk.tap(|c| matches!(c.action, Some(Act::Place(Placement::End)))), Some(A::Move { id: target, .. }) if target == id)
    );
    desk.choose(desk.browser.dismissal().unwrap());
    desk.choose(Act::Trash);
    assert_eq!(desk.tap(|c| c.action == Some(Act::Restore(ids[6]))), Some(A::RestoreGroup { id: ids[6] }));
    quit(life, owner);
}

#[test]
fn narrow_up_manage_keeps_the_shown_section() {
    manage_section(false);
}

#[test]
fn narrow_next_manage_keeps_the_shown_section_and_offset() {
    manage_section(true);
}

#[test]
fn repeated_eraser_taps_toggle_only_when_in_hand() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    for (tool, slot) in
        [("Eraser", "Whole"), ("Whole", "Part"), ("Lasso", "Free"), ("Eraser", "Part"), ("Eraser", "Whole")]
    {
        d.tap(|c| c.text == tool);
        let s = d.scene();
        assert!(s.cells.iter().any(|c| c.text == slot));
        assert_eq!(d.life.eraser.selected, slot != "Free");
        assert_eq!(d.life.eraser.whole, slot == "Whole");
    }
    quit(life, owner);
}

#[test]
fn repeated_lasso_taps_toggle_only_when_in_hand() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    for (tool, slot) in
        [("Lasso", "Free"), ("Free", "Rectangle"), ("Eraser", "Whole"), ("Lasso", "Rectangle"), ("Lasso", "Free")]
    {
        d.tap(|c| c.text == tool);
        assert!(d.scene().cells.iter().any(|c| c.text == slot));
        assert_eq!(d.life.lasso.selected, slot != "Whole");
        assert_eq!(d.life.lasso.rectangle, slot != "Free");
    }
    quit(life, owner);
}

impl Desk<'_> {
    // Menu paging and list paging are separate; use the actual More and Next hits.
    fn menu(&mut self, action: Act) {
        for _ in 0..4 {
            if self.scene().cells.iter().any(|c| c.action.as_ref() == Some(&action)) {
                self.choose(action);
                return;
            }
            self.tap(|c| c.text == "More");
        }
        panic!("menu action unavailable");
    }

    fn create_section(&mut self, name: &str) -> Id {
        self.browser.form.as_mut().unwrap().text = name.encode_utf16().collect();
        let action = self.tap(|c| matches!(c.action, Some(Act::Confirm))).unwrap();
        let from_plus = self.browser.from_tab_plus(&action);
        let tag = frame(self.life).0;
        paint(self.life, tag, false);
        self.life.transport().try_library_action(self.browser.revision, tag.generation, action).unwrap();
        self.browser.creating_section = from_plus;
        self.browser.retire_list();
        let reply = owner_list_reply(self.life);
        let version = self.life.transport().library_version().unwrap().clone();
        self.browser.follow(version, false);
        let query = self.browser.query();
        let crate::demo_lifecycle::control_list::ListReply::Action(result) =
            self.browser.list.receive(query, self.browser.revision, reply)
        else {
            panic!("no action receipt")
        };
        self.browser.finish_form_action(&result);
        let bridge::LibraryResult::Action(Ok(receipt)) = result else { panic!("create section failed") };
        receipt.created.unwrap()
    }
}

fn cross_notebook(next: bool, create: bool) {
    use nightink::library::LibraryKind::Notebook;
    let t = Temp::new();
    let mut editor = Editor::open(&t.path(), 0).unwrap();
    let mut add = |kind, parent, name: &str| {
        editor
            .apply_library_action(A::Create { kind, parent, name: name.into(), placement: Placement::End }, 1)
            .unwrap()
            .created
            .unwrap()
    };
    if next {
        for name in ["Two", "Three", "Four", "Five"] {
            add(Notebook, None, name);
        }
    }
    let other = add(Notebook, None, "Other notebook");
    let section = add(Section, Some(other), "Other section");
    assert!(matches!(editor.close(2),CloseOutcome::Closed(r) if r.clean()));
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 420);
    let active = d.browser.position.as_ref().unwrap().notebook.clone();
    assert_ne!(active.0, other);
    d.choose(Act::TogglePanel);
    d.menu(Act::Up);
    d.menu(Act::Up);
    if next {
        d.menu(Act::Next);
    }
    d.tap(|c| matches!(&c.action,Some(Act::Open(r)) if r.id==other));
    if create {
        d.menu(Act::New);
        d.create_section("New in other notebook");
    } else {
        d.tap(|c| matches!(&c.action,Some(Act::Open(r)) if r.id==section));
        assert!(d.scene().cells.iter().any(|c| c.text == "Other section"));
    }
    // Real geometry change retires the compact list, but doesn't change the open paper.
    d.width = 1440;
    d.browser.retire_list();
    d.life.resize_or_presentation_lost();
    assert!(d.scene().cells.iter().any(|c| c.action == Some(Act::Shelf) && c.text == active.1));
    let action = d.tap(|c| c.text == "New page").unwrap();
    let tag = frame_for(d.life, 1200, 772).0;
    paint(d.life, tag, false);
    d.life.transport().try_library_action(d.browser.revision, tag.generation, action).unwrap();
    let bridge::LibraryResult::Action(Ok(receipt)) = owner_list_reply(&mut life).result else { panic!("new page") };
    let made = receipt.created.unwrap();
    assert_eq!(receipt.page, Some(made));
    let scope = life.transport().scope().unwrap();
    assert!(life.change_scope(scope, life.viewport()));
    quit(life, owner);
    let editor = Editor::open(&t.path(), 3).unwrap();
    let parent = |id| editor.nodes().find(|n| n.id == id).unwrap().parent.unwrap();
    assert_eq!(parent(parent(made)), active.0, "page must be saved in the notebook shown after widening");
    assert!(matches!(editor.close(4),CloseOutcome::Closed(r) if r.clean()));
}

#[test]
fn compact_other_notebook_new_section_then_widen_targets_shown_book() {
    cross_notebook(false, true);
}
#[test]
fn compact_other_notebook_next_then_widen_targets_shown_book() {
    cross_notebook(true, true);
}
#[test]
fn compact_other_notebook_open_existing_then_widen_targets_shown_book() {
    cross_notebook(false, false);
}

#[test]
fn tab_plus_still_shows_its_own_new_section() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let book = d.browser.position.as_ref().unwrap().notebook.0;
    d.choose(Act::NewSection(book));
    let section = d.create_section("Optics");
    assert_eq!(d.tap(|c| c.text == "New page"), Some(A::NewPageIn { section }));
    quit(life, owner);
}

impl Desk<'_> {
    fn commit(&mut self, action: A) -> nightink::library::LibraryReceipt {
        let g = self.browser.geometry(Metrics::new(96), self.width, 880, false).unwrap();
        let tag = frame_for(self.life, g.canvas.w as u32, g.canvas.h as u32).0;
        paint(self.life, tag, false);
        let b = &mut self.browser;
        b.creating_section = b.from_tab_plus(&action);
        b.new_page_pending = matches!(action, A::NewPage | A::NewPageIn { .. });
        b.section_pending = b.destination(&action);
        self.life.transport().try_library_action(b.revision, tag.generation, action).unwrap();
        b.retire_list();
        let update = owner_list_reply(self.life);
        let version = self.life.transport().library_version().unwrap().clone();
        let scope = self.life.transport().scope().unwrap();
        let changed = Some(scope) != self.life.scope();
        if changed {
            assert!(self.life.change_scope(scope, self.life.viewport()));
        }
        if changed || version.revision != b.revision {
            b.follow(version, changed);
        }
        b.new_page_pending = false;
        let crate::demo_lifecycle::control_list::ListReply::Action(result) =
            b.list.receive(b.query(), b.revision, update)
        else {
            panic!("expected action")
        };
        b.finish_form_action(&result);
        let bridge::LibraryResult::Action(r) = result else { panic!("missing owner receipt") };
        r.unwrap()
    }
}

#[path = "shelf.rs"]
mod shelf;

#[path = "interaction.rs"]
mod interaction;

#[path = "visibility.rs"]
mod visibility;

#[test]
fn pen_column_done_is_the_only_owner_write_including_close_and_escape() {
    use crate::demo_ui::FormKind;
    for exit in ["Done", "Cancel", "Escape", "Close"] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let original = life.transport().library_version().unwrap().palette.clone();
        let mut d = Desk::new(&mut life, 1440);
        let before = d.scene();
        assert!(before.cells.iter().any(|c| c.action == Some(Act::EditPen)));
        d.browser.form(FormKind::Pen(original.clone()), "");
        for name in ["Add", "+", "Marker", "Left", "Fine colour", "-16", "Right"] {
            let scene = d.scene();
            let cell = scene.cells.iter().find(|c| c.text == name).unwrap();
            let hit = scene.hit(cell.rect.x.into(), cell.rect.y.into()).unwrap();
            let Some(Act::Preset(edit)) = scene.command(hit) else { panic!("{name}") };
            edit.apply(d.browser.form.as_mut().unwrap());
            assert_eq!(d.life.transport().library_version().unwrap().palette, original);
        }
        let FormKind::Pen(draft) = &d.browser.form.as_ref().unwrap().kind else { panic!() };
        let expected = draft.clone();
        assert_ne!(expected, original);
        match exit {
            "Done" => {
                d.browser.shelf.first = Some(0);
                let mutation = d.tap(|c| c.text == "Done").unwrap();
                assert_eq!(mutation, A::SetPens { pens: expected.clone() });
                d.commit(mutation);
                assert_eq!(d.browser.shelf.first, Some(0));
                assert!(!d.browser.pen_open());
            }
            "Cancel" => {
                d.choose(Act::Cancel);
                assert!(before == d.scene());
            }
            "Escape" => {
                assert!(d.browser.escape(d.life));
                assert!(before == d.scene());
            }
            _ => assert!(d.browser.pen_open()),
        }
        quit(life, owner);
        let (mut life, owner, _) = open(&t.path());
        let saved = &life.transport().library_version().unwrap().palette;
        assert_eq!(saved, if exit == "Done" { &expected } else { &original });
        quit(life, owner);
    }
}

#[path = "pen_exit.rs"]
mod pen_exit;
