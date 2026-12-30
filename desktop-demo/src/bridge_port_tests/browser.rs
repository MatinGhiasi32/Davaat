//! Drive the production Browser with actual scene hits, keyed owner replies and synthetic SQLite.
#[path = "export_ui.rs"]
mod export_ui;

use super::*;
use crate::demo_ui::{browser::Browser, Act, Tab, CellPaint, Chrome, Geometry, Metrics};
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
            Act::Eraser | Act::Lasso | Act::SelectRectangle | Act::InsertSpace => action.select_tool(self.life),
            other => return self.browser.route_at(scene.geometry, other, false, None),
        }
        None
    }
    #[track_caller]
    fn choose(&mut self, action: Act) {
        if matches!(action, Act::OpenExport | Act::Paper) {
            if self.width >= 480 {
                if self.browser.toolbar != Tab::Page { self.choose(Act::Toolbar(Tab::Page)); }
            } else {
                if self.browser.strip { self.choose(Act::TogglePanel); }
                for _ in 0..32 {
                    if self.scene().cells.iter().any(|c| c.action.as_ref() == Some(&action)) { break; }
                    self.tap(|c| c.text == "More" && c.action.is_some());
                }
            }
        }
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
    let receipt = desk.commit(section);
    let made = receipt.created.unwrap();
    assert_eq!(receipt.page, Some(made));
    let pending = desk.current_scene();
    let scene = desk.scene();
    assert!(scene.cells.iter().any(|c| c.text == "Empty" && c.selected));
    assert_eq!(desk.browser.lists.rows(Page).unwrap().snapshot.rows.len(), 1);
    let again = desk.tap(|c| matches!(c.action, Some(Act::Section(id, _)) if id == target)).unwrap();
    let repeat = desk.commit(again);
    assert_eq!((repeat.created, repeat.page), (None, Some(made)));
    quit(life, owner);
    let editor = Editor::open(&t.path(), 5).unwrap();
    assert_eq!(editor.page_id(), Some(made));
    assert_eq!(editor.nodes().find(|n| n.id == made).unwrap().parent, Some(target));
    assert_eq!(editor.nodes().filter(|n| n.parent == Some(target)).count(), 1);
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
    // Find pushes Recycle bin onto the next panel only for the full five-section
    // window. Use the actual More hit, not Next (which would change the list).
    let menu = desk.scene();
    assert!(menu.cells.iter().any(|c| c.action == Some(Act::Find)));
    // Below 480 the chooser lives on a Tools page, not in the strip.
    assert!(!menu.cells.iter().any(|c| c.action == Some(Act::Shapes)));
    let mut tools = desk.current_scene();
    while !tools.cells.iter().any(|c| c.action == Some(Act::OpenShapes)) {
        let next = tools.cells.iter().find(|c| c.text == "More").unwrap().action.clone().unwrap();
        desk.choose(next);
        tools = desk.scene();
    }
    while desk.browser.panel_page > 0 {
        desk.choose(Act::PanelPage(desk.browser.panel_page - 1));
    }
    assert_eq!(menu.cells.iter().any(|c| c.action == Some(Act::Trash)), next);
    let proof = desk.browser.list.proof().unwrap();
    if !next {
        desk.choose(Act::PanelPage(1));
    }
    assert_eq!(desk.browser.query(), query);
    assert_eq!(desk.browser.list.proof(), Some(proof));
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
        [("Eraser", "Whole"), ("Whole", "Part"), ("Lasso", "Lasso"), ("Eraser", "Part"), ("Eraser", "Whole")]
    {
        d.tap(|c| c.text == tool);
        let s = d.scene();
        assert!(s.cells.iter().any(|c| c.text == slot));
        assert_eq!(d.life.eraser.selected, slot != "Lasso");
        assert_eq!(d.life.eraser.whole, slot == "Whole");
    }
    quit(life, owner);
}

#[test]
fn repeated_lasso_taps_toggle_only_when_in_hand() {
    // Mode switches are now explicit. Repeated taps must not toggle the
    // remembered barrel mode; returning from Eraser or Space selects the named tool.
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    for (tool, slot, rectangle) in [
        ("Lasso", "Lasso", false), ("Select", "Rectangle", true), ("Eraser", "Whole", true),
        ("Select", "Rectangle", true), ("Insert space", "Space", true),
        ("Lasso", "Lasso", false), ("Lasso", "Lasso", false),
    ] {
        d.tap(|c| c.text == tool && c.action.is_some());
        assert!(d.scene().cells.iter().any(|c| c.text == slot && (slot != "Lasso" || c.action.is_none())));
        assert_eq!(d.life.lasso.selected, slot != "Whole");
        assert_eq!(d.life.lasso.in_room(), slot == "Space");
        assert_eq!(d.life.lasso.rectangle, rectangle);
    }
    quit(life, owner);
}

#[test]
fn lasso_and_rectangle_buttons_are_separate_and_idempotent() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    for (tool, slot) in
        [("Lasso", "Lasso"), ("Lasso", "Lasso"), ("Select", "Rectangle"), ("Select", "Rectangle"),
         ("Eraser", "Whole"), ("Select", "Rectangle"), ("Lasso", "Lasso")]
    {
        d.tap(|c| c.text == tool && c.action.is_some());
        let scene = d.scene();
        assert!(scene.cells.iter().any(|c| c.text == tool && c.selected));
        assert!(scene.cells.iter().any(|c| c.text == slot && (slot == "Whole" || c.action.is_none())));
        assert_eq!(d.life.lasso.selected, slot != "Whole");
        assert!(!d.life.lasso.in_room());
        assert_eq!(d.life.lasso.rectangle, slot != "Lasso");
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
    let previous = d.browser.shelf.active_color.unwrap();
    let plus = d.tap(|c| c.action == Some(Act::NewSection(book))).unwrap();
    let receipt = d.commit(plus);
    let section = receipt.created.unwrap();
    let page = receipt.page.unwrap();
    assert_ne!(previous, d.browser.shelf.active_color.unwrap());
    assert_eq!(d.browser.position.as_ref().unwrap().section, (section, "New section".into()));
    assert!(!d.browser.shelf.open);
    let scene = d.scene();
    assert!(scene.cells.iter().any(|c| c.text == "New section" && c.selected && c.rect.y < scene.geometry.canvas.y));
    let f = d.browser.form.as_mut().unwrap();
    assert!(f.marked);
    assert!(!f.edit_name(13, true));
    assert!(f.marked);
    for unit in "یادداشت‌های روزانه ۲".encode_utf16() { assert!(f.edit_name(unit, true)); }
    assert_eq!(String::from_utf16(&f.text).unwrap(), "یادداشت‌های روزانه ۲");
    let scene = d.scene();
    let index = d.browser.tab_enter(&scene).unwrap();
    assert!(scene.cells[index].action == Some(Act::Confirm));
    let action = d.tap(|c| c.action == Some(Act::Confirm)).unwrap();
    assert!(d.commit(action).affected.contains(&section));
    assert!(!d.browser.shelf.open && !d.browser.editing_tab());
    assert_eq!(d.browser.position.as_ref().unwrap().section.1, "یادداشت‌های روزانه ۲");
    assert_eq!(d.tap(|c| c.text == "New page"), Some(A::NewPage));
    assert_eq!(d.browser.lists.rows(Page).unwrap().snapshot.rows[0].id, page);
    quit(life, owner);
}

impl Desk<'_> {
    fn commit(&mut self, action: A) -> nightink::library::LibraryReceipt {
        let g = self.browser.geometry(Metrics::new(96), self.width, 880, false).unwrap();
        let tag = frame_for(self.life, g.canvas.w as u32, g.canvas.h as u32).0;
        paint(self.life, tag, false);
        let b = &mut self.browser;
        b.creating_section = b.from_tab_plus(&action);
        b.new_page_pending = matches!(action, A::NewPage | A::NewPageIn { .. } | A::NewSubpage { .. });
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

#[test]
fn compact_refused_child_switch_keeps_active_window_but_named_create_seeks_new_row() {
    let t = Temp::new();
    let path = t.path();
    let mut editor = Editor::open(&path, 0).unwrap();
    let parent = editor.page_id().unwrap();
    let section = editor.nodes().find(|r| r.id == parent).unwrap().parent.unwrap();
    for i in 0..6 {
        editor.apply_library_action(A::NewSubpage { parent }, i * 2 + 1).unwrap();
        editor.select_page(parent, i * 2 + 2).unwrap();
    }
    assert!(matches!(editor.close(13), CloseOutcome::Closed(r) if r.clean()));
    Db::open_existing(&path).unwrap().exec("CREATE TRIGGER refuse_open BEFORE INSERT ON setting \
        WHEN NEW.key='nightink.active_page.v1' BEGIN SELECT RAISE(ABORT,'test rejection'); END;").unwrap();
    let (mut life, owner, _) = open(&path);
    let mut desk = Desk::new(&mut life, 420);
    desk.browser.strip = false;
    assert!(!desk.scene().cells.iter().any(|c| c.text == "Subpage"));
    let refused = desk.commit(A::NewSubpage { parent });
    assert!(refused.created.is_some() && refused.created != refused.page);
    assert_eq!(refused.page, Some(parent));
    let scene = desk.scene();
    assert!(scene.cells.iter().any(|c| c.selected && matches!(&c.action, Some(Act::Open(row)) if row.id == parent)));
    let list = desk.browser.list.snapshot().unwrap();
    assert_eq!(list.page_list.as_ref().unwrap().offset, 0);
    assert!(!list.rows.iter().any(|row| Some(row.id) == refused.created));

    let named = desk.commit(A::Create {
        kind: Page, parent: Some(section), name: "Named page".into(), placement: Placement::End,
    });
    assert_eq!(named.page, Some(parent));
    desk.scene();
    let list = desk.browser.list.snapshot().unwrap();
    assert_eq!(list.page_list.as_ref().unwrap().offset, 5);
    assert!(list.rows.iter().any(|row| Some(row.id) == named.created));
    // Exercise geometry retirement on a real, owner-proved compact window.
    assert!(desk.browser.list.proof().is_some());
    desk.browser.retire_list_for_geometry();
    assert!(desk.browser.list.proof().is_none() && desk.browser.list.snapshot().is_none());
    assert!(desk.browser.list.needs_query());
    assert!(!desk.current_scene().cells.iter().any(|c|
        matches!(&c.action, Some(Act::Open(row) | Act::Pick(row)) if Some(row.id) == named.created)));
    quit(life, owner);
}

#[test]
fn find_retries_busy_and_never_uses_retired_or_uncertain_results() {
    use nightink::library::NameWindow;
    let t = Temp::new();
    seed(&t.path());
    let (mut life, owner, _) = open(&t.path());
    let mut b = Browser::default();
    b.follow(life.transport().library_version().unwrap().clone(), true);
    b.open_find();
    for unit in "Flowers".encode_utf16() {
        b.shelf.search.as_mut().unwrap().edit(unit);
    }
    let send = |b: &mut Browser, life: &mut Life<BridgePort>| {
        b.send_find(|revision, text, window| life.transport().try_find(revision, text, window))
    };
    let busy = life.transport().try_find(b.revision, nightink::library::FindQuery::Names("Clay".into()), NameWindow::First).unwrap();
    assert!(!send(&mut b, &mut life));
    assert!(!b.querying_search);
    assert_eq!(owner_list_reply(&mut life).key, busy);
    assert!(send(&mut b, &mut life));
    let s = b.shelf.search.as_mut().unwrap();
    s.edit(8);
    s.edit(b's' as u16); // same spelling, retired key
    let retired = owner_list_reply(&mut life);
    assert!(matches!(&retired.result, bridge::LibraryResult::Names(Ok(r)) if r.hits.len() == 1));
    b.receive_find(retired);
    assert!(b.shelf.search.as_ref().unwrap().current().is_none());
    assert!(send(&mut b, &mut life));
    let mut stale = owner_list_reply(&mut life);
    stale.key.revision += 1;
    b.receive_find(stale);
    assert!(b.shelf.search.as_ref().unwrap().current().is_none());
    assert!(send(&mut b, &mut life));
    b.receive_find(owner_list_reply(&mut life));
    assert!(b.shelf.search.as_ref().unwrap().current().is_some());
    b.shelf.search.as_mut().unwrap().edit(8);
    assert!(send(&mut b, &mut life));
    let mut uncertain = owner_list_reply(&mut life);
    uncertain.result = bridge::LibraryResult::Uncertain; // inject at the browser seam only
    b.receive_find(uncertain);
    assert!(matches!(b.query_status, crate::demo_ui::Status::Uncertain));
    assert!(b.shelf.search.as_ref().unwrap().current().is_none());
    assert!(!b.send_find(|_, _, _| panic!("no automatic uncertain retry")));
    quit(life, owner);
}

#[test]
fn wide_find_activation_keeps_both_rows_and_reseeks_a_displaced_mark() {
    use nightink::library::NameWindow;

    fn refresh(d: &mut Desk<'_>, expected: NameWindow) {
        let life = &mut *d.life;
        assert!(d.browser.send_find(|revision, text, window| {
            assert_eq!(window, expected);
            life.transport().try_find(revision, text, window)
        }));
        let reply = owner_list_reply(life);
        assert_eq!(reply.key.revision, d.browser.revision);
        assert_eq!(Some(reply.key.scope), d.browser.activation());
        assert!(matches!(&reply.result, bridge::LibraryResult::Names(Ok(r)) if r.hits.len() <= 64));
        d.browser.receive_find(reply);
    }
    fn visible(d: &mut Desk<'_>) -> Vec<(Id, bool)> {
        d.current_scene().cells.into_iter().filter_map(|cell| match cell.action {
            Some(Act::Found(id)) => Some((id, cell.selected)),
            _ => None,
        }).collect()
    }

    let t = Temp::new();
    let mut editor = Editor::open(&t.path(), 0).unwrap();
    let first = editor.page_id().unwrap();
    let section = editor.nodes().find(|r| r.id == first).unwrap().parent;
    editor.apply_library_action(A::Rename { id: first, name: "topic pair A".into() }, 1).unwrap();
    let mut create = |name, time| editor.apply_library_action(A::Create {
        kind: Page, parent: section, name, placement: Placement::End,
    }, time).unwrap().created.unwrap();
    let second = create("topic pair B".into(), 2);
    for i in 0..64 {
        create(format!("topic {i}"), i + 3);
    }
    assert!(matches!(editor.close(70), CloseOutcome::Closed(r) if r.clean()));

    let (mut life, owner, opened) = open(&t.path());
    assert_eq!(opened.scope.page, first);
    let mut d = Desk::new(&mut life, 1000);
    d.browser.open_find();
    for unit in "topic pair".encode_utf16() {
        d.browser.shelf.search.as_mut().unwrap().edit(unit);
    }
    refresh(&mut d, NameWindow::First);
    assert_eq!(visible(&mut d), [(first, true), (second, false)]);
    let action = d.tap(|c| c.action == Some(Act::Found(second))).unwrap();
    assert_eq!(d.commit(action).page, Some(second)); // real owner switch + follow
    assert!(visible(&mut d).is_empty()); // no rows from the old activation
    refresh(&mut d, NameWindow::First);
    assert_eq!(visible(&mut d), [(first, false), (second, true)]);
    d.width = 1440;
    assert_eq!(visible(&mut d), [(first, false), (second, true)]);

    let search = d.browser.shelf.search.as_mut().unwrap();
    for _ in " pair".chars() { search.edit(8); }
    refresh(&mut d, NameWindow::First);
    d.browser.shelf.search.as_mut().unwrap().step(true);
    assert_eq!(visible(&mut d)[1], (second, true));
    // Move the marked name behind 65 prefix matches. Never expose a wrong mark
    // between the fresh window and the keyed seek.
    d.commit(A::Rename { id: second, name: "tail topic".into() });
    refresh(&mut d, NameWindow::First);
    assert!(visible(&mut d).is_empty());
    refresh(&mut d, NameWindow::At(second));
    assert_eq!(visible(&mut d), [(second, true)]);
    d.commit(A::Rename { id: second, name: "unrelated".into() });
    refresh(&mut d, NameWindow::At(second));
    assert_eq!(visible(&mut d)[0], (first, true));

    // There are now 65 matching names. Retire the cursor of the last window
    // while leaving its marked neighbour in the query.
    let search = d.browser.shelf.search.as_mut().unwrap();
    for _ in 1..64 { search.step(true); }
    let anchor = search.current().unwrap();
    search.step(true);
    refresh(&mut d, NameWindow::After(anchor));
    let neighbour = d.browser.shelf.search.as_ref().unwrap().current().unwrap();
    d.commit(A::Rename { id: anchor, name: "outside".into() });
    let send = |d: &mut Desk<'_>, expected| {
        let life = &mut *d.life;
        assert!(d.browser.send_find(|revision, text, window| {
            assert_eq!((&text, window), (&nightink::library::FindQuery::Names("topic".into()), expected));
            life.transport().try_find(revision, text, window)
        }));
    };
    send(&mut d, NameWindow::After(anchor));
    let stale = owner_list_reply(d.life);
    assert!(matches!(&stale.result, bridge::LibraryResult::Names(Err(nightink::library::LibraryError::StaleNode))));
    d.browser.receive_find(stale);
    assert!(visible(&mut d).is_empty());
    send(&mut d, NameWindow::At(neighbour));
    assert!(!d.browser.send_find(|_, _, _| panic!("duplicate seek")));
    assert!(d.browser.shelf.search.as_mut().unwrap().edit(b'x' as u16));
    let late = owner_list_reply(d.life);
    assert!(matches!(&late.result, bridge::LibraryResult::Names(Ok(r)) if r.hits[0].row.id == neighbour));
    d.browser.receive_find(late);
    assert!(visible(&mut d).is_empty());
    assert!(!d.browser.send_find(|_, text, window| {
        assert_eq!((text, window), (nightink::library::FindQuery::Names("topicx".into()), NameWindow::First));
        Err(TryError::Busy)
    }));
    quit(life, owner);
}

#[test]
fn shortcuts_use_the_proved_menu_and_keep_wide_results_still_until_reopened() {
    fn overview(d: &mut Desk<'_>) {
        d.browser.open_find();
        let life = &mut *d.life;
        assert!(d.browser.send_find(|revision, q, window| {
            assert_eq!(q, nightink::library::FindQuery::Shortcuts);
            life.transport().try_find(revision, q, window)
        }));
        d.browser.receive_find(owner_list_reply(life));
    }
    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let first = opened.scope.page;
    let second = d.commit(A::NewPage).created.unwrap();
    let open = d.scene().cells.into_iter().find(|c|
        matches!(&c.action, Some(Act::OpenPageMenu(r)) if r.id == second)).unwrap();
    d.choose(open.action.unwrap());
    for starred in [true, false, true] {
        let star = Act::Star { id: second, starred };
        let scene = d.scene();
        let r = scene.cells.iter().find(|c| c.action.as_ref() == Some(&star)).unwrap().rect;
        assert_eq!((r.x - scene.geometry.panel.x, r.w, r.h), (138, 44, 44));
        let action = d.tap(|c| c.action.as_ref() == Some(&star)).unwrap();
        assert_eq!(action, A::SetStarred { id: second, starred });
        assert!(d.commit(action).changed);
        assert_eq!(d.browser.shelf.picked.as_ref().unwrap().starred, starred);
        assert!(d.browser.route_at(scene.geometry, star, false, None).is_none());
    }
    d.life.transport().set_test_time(5001);
    d.commit(A::SelectPage { id: first });
    d.life.transport().set_test_time(10002);
    let third = d.commit(A::NewPage).created.unwrap();
    overview(&mut d);
    let visible = |d: &mut Desk<'_>| d.current_scene().cells.into_iter().filter_map(|cell| match cell.action {
        Some(Act::Found(id)) => Some((id, cell.selected)), _ => None,
    }).collect::<Vec<_>>();
    assert_eq!(visible(&mut d), [(second, false), (first, true)]);
    d.life.transport().set_test_time(15003);
    let a = d.tap(|c| c.action == Some(Act::Found(first))).unwrap();
    assert_eq!(d.commit(a).page, Some(first));
    assert_eq!(visible(&mut d), [(second, false), (first, true)]);
    overview(&mut d);
    assert_eq!(visible(&mut d), [(second, false), (third, true)]);
    let a = d.tap(|c| c.action == Some(Act::Found(second))).unwrap();
    assert_eq!(d.commit(a).page, Some(second));
    quit(life, owner);
}

#[test]
fn shortcuts_manage_star_is_scoped_to_the_current_page_row() {
    let t = Temp::new();
    let (mut life, owner, opened) = open(&t.path());
    let mut d = Desk::new(&mut life, 420);
    d.choose(Act::TogglePanel);
    let id = opened.scope.page;
    for (starred, label) in [(true, "Add star"), (false, "Remove star")] {
        let menu = d.scene();
        if !menu.cells.iter().any(|c| matches!(&c.action, Some(Act::Pick(r)) if r.id == id)) {
            d.tap(|c| c.text == "More");
        }
        d.tap(|c| matches!(&c.action, Some(Act::Pick(r)) if r.id == id));
        let menu = d.scene();
        let star = Act::Star { id, starred };
        assert!(menu.cells.iter().any(|c| c.action == Some(star.clone()) && c.text == label));
        assert!(d.browser.route_at(menu.geometry, Act::Star { id: id + 1, starred }, false, None).is_none());
        let action = d.tap(|c| c.action.as_ref() == Some(&star)).unwrap();
        assert_eq!(action, A::SetStarred { id, starred });
        assert!(d.commit(action).changed);
    }
    quit(life, owner);
}

#[test]
fn empty_find_enter_reopens_starred_previous_page_through_owner() {
    use crate::demo_lifecycle::PaintTag;
    for width in [480, 1440] {
        let t = Temp::new();
        let (mut life, owner, opened) = open(&t.path());
        let mut d = Desk::new(&mut life, width);
        let previous = opened.scope.page;
        d.commit(A::SetStarred { id: previous, starred: true });
        d.life.transport().set_test_time(6000);
        let current = d.commit(A::NewPage).created.unwrap();
        assert_ne!(previous, current);
        d.browser.open_find();
        let port_life = &mut *d.life;
        assert!(d.browser.send_find(|revision, q, window| port_life.transport().try_find(revision, q, window)));
        d.browser.receive_find(owner_list_reply(port_life));
        let scene = d.current_scene();
        d.browser.note_band_drawn(&scene);
        let version = d.life.transport().library_version().unwrap().clone();
        let tag = PaintTag { generation: d.life.desired().unwrap(), raster: 1 };
        let mark = d.browser.marked_result(&scene, tag, &version).unwrap();
        assert_eq!(mark.id, previous);
        let act = d.browser.stage_command(&scene, mark.hit, d.life).unwrap();
        assert!(mark.rechecked(d.browser.marked_result(&scene, tag, &version), mark.hit, Some(&act)));
        let action = d.browser.route_at(scene.geometry, act, false, None).unwrap();
        assert_eq!(d.commit(action).page, Some(previous));
        quit(life, owner);
    }
}
