use super::*;
use crate::demo_bridge::{
    launch, Bridge, ExitCause, LibraryScope, LibraryUpdate, LibraryVersion, OwnerExit, Quit,
    TryError, Update,
};
use crate::editor::{CloseOutcome, Editor};
use std::time::{Duration, Instant};

#[test]
fn section_taps_remember_only_this_session_and_fall_back_to_the_first_live_page() {
    let (mut library, book, section) = setup();
    let (other, edit) = library.create(Kind::Section, Some(book), "Other", 1);
    library.apply(&edit);
    let a = page(&library, "a");
    let c = page(&library, "c");
    let mut lists = LibraryLists::default();
    let mut version = LibraryVersion {
        scope: LibraryScope {
            opening: 1,
            activation: 1,
            page: Some(c),
        },
        revision: 1,
        position: library.page_position(c),
        section_color: None,
        palette: PenPalette::default(),
        resume: None,
        start: Default::default(),
        whole_eraser: true,
    };
    assert!(lists.follow(&version));
    let empty = library
        .plan(lists.section_action(other), Some(c), true)
        .unwrap();
    assert!(!empty.receipt.changed);
    assert_eq!(empty.receipt.page, Some(c));
    let (d, edit) = library.create(Kind::Page, Some(other), "Another", 0);
    library.apply(&edit);
    version.scope.activation += 1;
    version.scope.page = Some(d);
    version.revision += 1;
    version.position = library.page_position(d);
    lists.follow(&version);
    let select = |library: &mut Library, lists: &LibraryLists| {
        library
            .plan(lists.section_action(section), Some(d), true)
            .unwrap()
            .receipt
            .page
    };
    assert_eq!(select(&mut library, &lists), Some(c));
    let original = library.nodes[&c].clone();
    library.nodes.get_mut(&c).unwrap().parent = Some(other);
    assert_eq!(select(&mut library, &lists), Some(a));
    library.nodes.insert(c, original.clone());
    library.nodes.get_mut(&c).unwrap().deleted = Some(2);
    assert_eq!(select(&mut library, &lists), Some(a));
    library.nodes.insert(c, original);
    version.scope.opening += 1;
    lists.follow(&version);
    assert_eq!(select(&mut library, &lists), Some(a));
}

fn next(bridge: &mut Bridge) -> Update {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match bridge.poll() {
            Update::Idle => {
                assert!(Instant::now() < deadline, "owner reply deadline");
                std::thread::sleep(Duration::from_millis(1));
            }
            update => return update,
        }
    }
}

fn ask(bridge: &mut Bridge, lists: &mut LibraryLists) -> LibraryUpdate {
    assert!(lists
        .send_next(|rev, query| bridge.try_library_query(rev, query, 10))
        .unwrap());
    let Update::Library(reply) = next(bridge) else {
        panic!("expected a list reply")
    };
    reply
}

#[test]
fn three_lists_keep_their_own_rows_offsets_and_exact_request_keys() {
    use LibraryKind::{Notebook, Page, Section};
    let folder = std::env::temp_dir().join(format!("nightink-lists-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("notes.db");
    let mut editor = Editor::open(&path, 0).unwrap();
    let start = editor.page_position().unwrap();
    let book = start.notebook.0;
    let section = start.section.0;
    let mut create = |kind, parent, name| {
        editor
            .apply_library_action(
                LibraryAction::Create {
                    kind,
                    parent,
                    name,
                    placement: Placement::End,
                },
                1,
            )
            .unwrap()
            .created
            .unwrap()
    };
    for i in 1..7 {
        create(Notebook, None, format!("Book {i}"));
    }
    let empty = create(Section, Some(book), "Empty".into());
    for i in 2..12 {
        create(Section, Some(book), format!("Section {i}"));
    }
    for i in 1..70 {
        create(Page, Some(section), format!("Page {i}"));
    }
    let last = create(Page, Some(section), "طرح ۲ Studio".into());
    let color = editor.node_by_id(last).unwrap().color;
    editor
        .apply_library_action(
            LibraryAction::SelectSection {
                id: section,
                preferred: Some(last),
            },
            2,
        )
        .unwrap();
    let receipt = editor
        .apply_library_action(
            LibraryAction::SelectSection {
                id: empty,
                preferred: None,
            },
            2,
        )
        .unwrap();
    assert!(!receipt.changed);
    assert_eq!(editor.page_id(), Some(last));
    assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));

    let (mut bridge, owner) = launch(path, 4).unwrap();
    assert!(matches!(next(&mut bridge), Update::Open(Ok(_))));
    let mut lists = LibraryLists::default();
    lists.follow(bridge.library_version().unwrap());
    assert_eq!(
        lists.send_next(|_, _| Err(TryError::Busy)),
        Err(TryError::Busy)
    );
    let notebooks = ask(&mut bridge, &mut lists);
    let sections = ask(&mut bridge, &mut lists);
    let pages = ask(&mut bridge, &mut lists);
    // Delivery order need not match request order.
    for reply in [pages, notebooks, sections] {
        assert!(lists.receive(reply).unwrap());
    }
    assert_eq!(lists.rows(Notebook).unwrap().snapshot.rows.len(), 7);
    assert_eq!(lists.rows(Section).unwrap().snapshot.rows.len(), 12);
    let pages = lists.rows(Page).unwrap();
    assert_eq!(pages.offset, 64);
    let (position, row) = pages.indexed().last().unwrap();
    assert_eq!(
        (position, row.id, row.name.as_str(), row.color),
        (70, last, "طرح ۲ Studio", color)
    );
    assert!(!lists.follow(bridge.library_version().unwrap()));
    assert!(!lists
        .send_next(|_, _| panic!("unchanged lists must not reload"))
        .unwrap());

    lists.show_part(Page, 0);
    let retired = ask(&mut bridge, &mut lists);
    lists.show_part(Page, 64);
    lists.show_part(Page, 0);
    let current = ask(&mut bridge, &mut lists);
    assert!(!lists.receive(retired).unwrap());
    assert!(lists.rows(Page).is_none());
    assert!(lists.receive(current).unwrap());
    let pages = lists.rows(Page).unwrap();
    assert_eq!(pages.snapshot.rows.len(), 64);
    assert_eq!(pages.snapshot.next_offset, Some(64));
    assert!(lists.rows(Notebook).is_some() && lists.rows(Section).is_some());
    lists.show_section(empty);
    let reply = ask(&mut bridge, &mut lists);
    assert!(lists.receive(reply).unwrap());
    let pages = lists.rows(Page).unwrap();
    assert_eq!(pages.parent, Some(empty));
    assert!(pages.snapshot.rows.is_empty());
    assert_eq!(pages.snapshot.page, Some(last));
    bridge.try_close(12).unwrap();
    assert!(matches!(next(&mut bridge), Update::Quit(Quit::Clean)));
    assert!(matches!(owner.join().unwrap(), OwnerExit::Closed {
        cause: ExitCause::RequestedClose, recovery, contact: None,
    } if recovery.clean()));
    std::fs::remove_dir_all(folder).unwrap();
}
