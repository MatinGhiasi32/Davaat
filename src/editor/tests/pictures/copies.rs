use super::*;
use crate::backup::restore::{dates, Prepared, Selection};
use crate::model::{Size, WritingStart};
use std::fs;

fn act(e: &mut Editor, a: A) -> Id {
    e.apply_library_action(a, 50).unwrap().page.unwrap()
}
fn filled(t: &Dir) -> (Editor, Id) {
    let mut e = Editor::open(&t.file(), 0).unwrap();
    let page = e.page_id().unwrap();
    paste(&mut e, 77);
    let ink = write(&mut e);
    let image = rows(&mut e)[0].id;
    e.change_paper(8, |s| {
        s.set_start(WritingStart::RIGHT);
        s.set_paper([40, 20, 5]);
        assert!(s.set_size(Size::Custom(360., 720.)));
        assert!(s.set_breaks(&[300.]));
        assert!(s.set_groups(&[vec![image, ink]]));
    })
    .unwrap();
    act(
        &mut e,
        A::Rename {
            id: page,
            name: "نور".into(),
        },
    );
    (e, page)
}
fn back(e: &mut Editor) -> PathBuf {
    let BackupOutcome::Checked(Some(path)) = e.backup_if_due(80) else {
        panic!("no snapshot")
    };
    path
}
fn prepared(t: &Dir, pages: Vec<Id>, whole_book: bool) -> Prepared {
    let days = dates(&t.file()).unwrap();
    assert_eq!(days.len(), 1);
    let b = days[0].browse().unwrap();
    let book = &b.window(None, 0).unwrap().0[0];
    b.prepare(Selection {
        book: book.id,
        section: (!whole_book).then_some(b.window(Some(book.id), 0).unwrap().0[0].id),
        pages,
    })
    .unwrap()
}
fn ink_bytes(t: &Dir, page: Id) -> Vec<u8> {
    let db = Db::open_reader(&t.file()).unwrap();
    let mut st = db
        .prepare("SELECT data FROM item WHERE page=? AND kind=1")
        .unwrap();
    st.bind(&[page.into()]).unwrap();
    assert!(st.next().unwrap());
    st.blob(0).to_vec()
}

#[test]
fn exact_duplicate_repeated_and_original_can_go_to_bin() {
    let t = Dir::new();
    let (mut e, original) = filled(&t);
    let old = e.library.nodes[&original].clone();
    let source = rows(&mut e);
    let bytes = ink_bytes(&t, original);
    let child = act(&mut e, A::NewSubpage { parent: original });
    act(&mut e, A::SelectPage { id: original });
    let next = act(&mut e, A::NewPage);
    act(&mut e, A::SelectPage { id: original });
    let copy = act(&mut e, A::Duplicate { id: original });
    assert_eq!(
        e.library
            .children(old.parent)
            .iter()
            .map(|n| n.id)
            .collect::<Vec<_>>(),
        [original, child, copy, next]
    );
    assert_eq!(e.library.nodes[&copy].name, "نور (2)");
    assert!(!e.can_undo());
    assert_eq!(ink_bytes(&t, copy), bytes);
    assert_eq!(e.library.nodes[&original], old);
    assert_eq!(e.store.read_page(original).unwrap(), source);
    let cloned = rows(&mut e);
    assert_eq!(cloned.len(), 2);
    for (a, b) in source.iter().zip(&cloned) {
        assert_ne!(a.id, b.id);
        assert_eq!((a.z, a.bounds), (b.z, b.bounds));
    }
    let mut style = old.style.clone();
    style.set_groups(&[cloned.iter().map(|i| i.id).collect()]);
    assert_eq!(e.paper(), Some(&style));
    let asset = |row: &Item| {
        if let Body::Image { asset, .. } = row.body {
            asset
        } else {
            panic!()
        }
    };
    let (a, b) = (asset(&source[0]), asset(&cloned[0]));
    assert_ne!(a, b);
    assert_eq!(e.store.read_asset(a), e.store.read_asset(b));
    let third = act(&mut e, A::Duplicate { id: copy });
    assert_eq!(e.library.nodes[&third].name, "نور (3)");
    act(&mut e, A::SoftDelete { id: original });
    assert!(matches!(e.close(100), CloseOutcome::Closed(_)));
    let mut e = Editor::open(&t.file(), 110).unwrap();
    act(&mut e, A::SelectPage { id: copy });
    assert_eq!(rows(&mut e), cloned);
    assert_eq!(e.loaded_current_page().unwrap().pictures[&b], picture(77));
}
#[test]
fn group_limit_and_multibyte_name_boundary() {
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    let id = e.page_id().unwrap();
    act(
        &mut e,
        A::Rename {
            id,
            name: "ن".repeat(128),
        },
    );
    let other = act(&mut e, A::Duplicate { id });
    let name = &e.library.nodes[&other].name;
    assert_eq!(name.len(), 256);
    assert!(name.ends_with(" (2)"));
    let mut child = act(&mut e, A::NewSubpage { parent: other });
    for _ in 1..63 {
        child = act(&mut e, A::Duplicate { id: child });
    }
    let before = e.library.nodes.clone();
    assert_eq!(
        e.apply_library_action(A::Duplicate { id: child }, 60),
        Err(LibraryError::GroupFull)
    );
    assert_eq!(e.library.nodes, before);
}
#[test]
fn interrupted_second_page_rolls_back_nodes_items_and_assets() {
    let t = Dir::new();
    let (mut e, id) = filled(&t);
    act(&mut e, A::Duplicate { id });
    back(&mut e);
    let plan = prepared(&t, vec![], false);
    let db = Db::open_existing(&t.file()).unwrap();
    let counts = || {
        ["node", "item", "asset"].map(|table| {
            db.int(&format!("SELECT count(*) FROM {table}"), &[])
                .unwrap()
        })
    };
    let before = counts();
    db.exec("CREATE TRIGGER interrupt BEFORE INSERT ON item WHEN (SELECT count(*) FROM item)>=6 BEGIN SELECT RAISE(ABORT,'interrupted'); END").unwrap();
    let first = e
        .apply_library_action(A::BringBack(plan.clone()), 99)
        .unwrap();
    assert_eq!(first.affected.len(), 2);
    let result = e.apply_library_action(A::BringBack(plan), 100);
    assert!(
        matches!(result,Err(LibraryError::Rejected(ref s)) if s.contains("interrupted")),
        "{result:?}"
    );
    let [nodes, items, assets] = before.map(Option::unwrap);
    assert_eq!(
        counts(),
        [Some(nodes + 2), Some(items + 2), Some(assets + 1)]
    );
    assert_eq!(e.library.nodes.len(), nodes as usize + 2);
    act(
        &mut e,
        A::SelectPage {
            id: first.created.unwrap(),
        },
    );
    assert_eq!(rows(&mut e).len(), 2);
}
#[test]
fn whole_section_and_subset_preserve_order_and_backup_bytes() {
    let t = Dir::new();
    let (mut e, id) = filled(&t);
    let child = act(&mut e, A::NewSubpage { parent: id });
    let path = back(&mut e);
    let bytes = fs::read(&path).unwrap();
    let time = path.metadata().unwrap().modified().unwrap();
    let old = e.library.nodes.clone();
    let batch = prepared(&t, vec![], false);
    assert_eq!(batch.count(), 2);
    let created = e
        .apply_library_action(A::BringBack(batch.clone()), 81)
        .unwrap()
        .created;
    let first = act(&mut e, A::BringBack(batch.clone()));
    assert_eq!(Some(first), created);
    let section = e.library.nodes[&first].parent.unwrap();
    assert!(e.library.nodes[&section].name.starts_with("Back from "));
    assert_eq!(
        e.library.nodes[&section].parent,
        e.library.page_position(id).map(|p| p.notebook.0)
    );
    assert_eq!(
        e.library
            .children(Some(section))
            .iter()
            .map(|n| n.level)
            .collect::<Vec<_>>(),
        [0, 1]
    );
    assert_eq!(rows(&mut e).len(), 2);
    assert_eq!(ink_bytes(&t, first), ink_bytes(&t, id));
    assert!(e.paper().unwrap().look().start.right());
    for (id, n) in &old {
        assert_eq!(e.library.nodes[id], *n);
    }
    let sub = act(&mut e, A::BringBack(prepared(&t, vec![child], false)));
    assert_eq!(e.library.nodes[&sub].level, 0);
    let other = e.library.nodes[&sub].parent.unwrap();
    assert!(e.library.nodes[&other].name.ends_with(" (2)"));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(path.metadata().unwrap().modified().unwrap(), time);
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
}
#[test]
fn version_two_uses_read_only_compatible_schema_and_whole_book() {
    let t = Dir::new();
    let (mut e, id) = filled(&t);
    let path = back(&mut e);
    Db::open_existing(&path)
        .unwrap()
        .exec("DROP TABLE next_id;PRAGMA user_version=2")
        .unwrap();
    let before = fs::read(&path).unwrap();
    let page = act(&mut e, A::BringBack(prepared(&t, vec![], true)));
    assert_ne!(
        e.library.page_position(id).unwrap().notebook.0,
        e.library.page_position(page).unwrap().notebook.0
    );
    assert_eq!(fs::read(path).unwrap(), before);
}
#[test]
fn damaged_newer_unsupported_and_changed_snapshots_are_refused() {
    let t = Dir::new();
    let (mut e, _) = filled(&t);
    let path = back(&mut e);
    let old = e.library.nodes.clone();
    let day = dates(&t.file()).unwrap().remove(0);
    let b = day.browse().unwrap();
    let select = Selection {
        book: b.window(None, 0).unwrap().0[0].id,
        section: None,
        pages: vec![],
    };
    Db::open_existing(&path)
        .unwrap()
        .exec("UPDATE asset SET data=X'00'")
        .unwrap();
    assert!(b.prepare(select.clone()).is_err());
    assert!(day.browse().unwrap().prepare(select).is_err());
    for version in [0, 4] {
        Db::open_existing(&path)
            .unwrap()
            .exec(&format!("PRAGMA user_version={version}"))
            .unwrap();
        assert!(day.browse().is_err());
    }
    fs::write(&path, b"not a database").unwrap();
    assert!(day.browse().is_err());
    assert!(dates(&t.file()).unwrap()[0].unavailable.is_some());
    assert_eq!(e.library.nodes, old);
}
#[cfg(target_os = "linux")]
#[test]
fn no_writes_when_space_is_short() {
    let t = Dir::new();
    let (mut e, id) = filled(&t);
    back(&mut e);
    let before = e.library.nodes.clone();
    e.store.desktop_backup = Some(crate::backup::DesktopBackup {
        available_bytes: |_| Some(1024),
        ..crate::backup::HEADLESS
    });
    for action in [
        A::Duplicate { id },
        A::BringBack(prepared(&t, vec![], false)),
    ] {
        assert_eq!(
            e.apply_library_action(action, 80),
            Err(LibraryError::Copy("Not enough disk space."))
        );
    }
    assert_eq!(e.library.nodes, before);
    assert_eq!(
        e.store.read_live_contents().unwrap().nodes.len(),
        before.len()
    );
}

#[test]
fn cancel_drops_future_work_and_writing_keeps_its_own_ids() {
    let t = Dir::new();
    let (mut e, id) = filled(&t);
    let second = act(&mut e, A::Duplicate { id });
    back(&mut e);
    let batch = prepared(&t, vec![], false);
    let before = e.library.nodes.clone();
    let first = e.apply_library_action(A::BringBack(batch), 90).unwrap();
    assert_eq!(first.page, Some(second));
    assert_eq!(first.affected.len(), 2);
    let new_ink = write(&mut e);
    let copy = first.created.unwrap();
    assert!(e
        .store
        .read_page(copy)
        .unwrap()
        .iter()
        .all(|i| i.id != new_ink));
    assert_eq!(rows(&mut e).len(), 3);
    assert_eq!(e.library.nodes.len(), before.len() + 2);
    let again = prepared(&t, vec![], false);
    let next = e
        .apply_library_action(A::BringBack(again.clone()), 91)
        .unwrap()
        .created
        .unwrap();
    let ink = write(&mut e);
    assert_eq!(act(&mut e, A::BringBack(again)), next);
    assert_ne!(e.library.nodes[&copy].parent, e.library.nodes[&next].parent);
    assert!(e
        .store
        .read_page(second)
        .unwrap()
        .iter()
        .any(|i| i.id == ink));
}

#[test]
fn first_page_failure_does_not_leave_even_an_empty_section() {
    let t = Dir::new();
    let (mut e, id) = filled(&t);
    back(&mut e);
    let plan = prepared(&t, vec![], false);
    let before = e.library.nodes.clone();
    let db = Db::open_existing(&t.file()).unwrap();
    db.exec("CREATE TRIGGER cut BEFORE INSERT ON item BEGIN SELECT RAISE(ABORT,'cut'); END")
        .unwrap();
    assert!(
        matches!(e.apply_library_action(A::BringBack(plan),99),Err(LibraryError::Rejected(s)) if s.contains("cut"))
    );
    assert_eq!(e.library.nodes, before);
    assert_eq!(db.int("SELECT count(*) FROM node", &[]).unwrap(), Some(3));
    assert_eq!(db.int("SELECT count(*) FROM asset", &[]).unwrap(), Some(1));
    assert_eq!(e.page_id(), Some(id));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "large synthetic snapshot; requires a dedicated scratch and memory check"]
fn restore_large_closed_notebook() {
    use crate::model::{encode_body, encode_ink};
    use std::time::Instant;
    let t = Dir::new();
    let (mut e, _) = filled(&t);
    let dir = t.0.join("backups");
    fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("recovered-01798250000000.db");
    Db::open_reader(&t.file()).unwrap().copy_to(&copy).unwrap();
    let db = Db::open_existing(&copy).unwrap();
    db.exec("PRAGMA journal_mode=DELETE;BEGIN;INSERT INTO node VALUES(1000,NULL,1,'Separate notebook',3,0,'ABCDEF',1,1,NULL,'')").unwrap();
    let mut image = vec![0u8; 18];
    image[2] = 10;
    image[12..14].copy_from_slice(&256u16.to_le_bytes());
    image[14..16].copy_from_slice(&288u16.to_le_bytes());
    image[16..].copy_from_slice(&[24, 32]);
    for _ in 0..576 {
        image.push(127);
        image.extend((0..384).map(|i| i as u8));
    }
    let data = encode_ink(&Stroke {
        color: [120, 220, 10],
        highlighter: false,
        width_pt: 2.,
        samples: vec![
            Sample {
                x: 3.,
                y: 4.,
                p: 0.5
            };
            MAX_STROKE_SAMPLES
        ],
    });
    for i in 0..100i64 {
        let section = 2000 + i;
        db.run(
            "INSERT INTO node VALUES(?,1000,2,'Section',?,0,'ABCDEF',1,1,NULL,'')",
            &[section.into(), i.into()],
        )
        .unwrap();
        for p in 0..if i < 81 { 2i64 } else { 1 } {
            let id = 3000 + i + i.min(81) + p;
            db.run(
                "INSERT INTO node VALUES(?,?,3,'Paper',?,0,'ABCDEF',1,1,NULL,'dir=rtl')",
                &[id.into(), section.into(), p.into()],
            )
            .unwrap();
            for k in 0..if id == 3001 { 64 } else { 1 } {
                let pic = id * 100 + k;
                db.run(
                    "INSERT INTO asset VALUES(?,'image/x-tga',?)",
                    &[pic.into(), image.as_slice().into()],
                )
                .unwrap();
                let body = encode_body(
                    &Item::image(pic, pic, pic, Rect::new((10., 10.), (266., 298.))).body,
                )
                .1;
                db.run(
                    "INSERT INTO item VALUES(?,?,2,?,10,10,266,298,0,?,1,?)",
                    &[
                        pic.into(),
                        id.into(),
                        pic.into(),
                        pic.into(),
                        body.as_slice().into(),
                    ],
                )
                .unwrap();
            }
        }
    }
    // Two hundred and ten thousand separate ink rows. Keep 36 maximum
    // length strokes and a 64-picture page, not just a large padded file.
    let small = encode_ink(&Stroke {
        color: [120, 220, 10],
        highlighter: false,
        width_pt: 2.,
        samples: vec![
            Sample {
                x: 3.,
                y: 4.,
                p: 0.5
            };
            50
        ],
    });
    let mut put = db
        .prepare("INSERT INTO item VALUES(?,?,1,?,0,0,12,12,0,NULL,1,?)")
        .unwrap();
    for i in 0..210_000i64 {
        let ink = if i < 36 { &data } else { &small };
        let page = if i < 4096 { 3001 } else { 3000 + (i % 181) };
        put.run(&[
            (400000 + i).into(),
            page.into(),
            i.into(),
            ink.as_slice().into(),
        ])
        .unwrap();
    }
    drop(put);
    db.exec("COMMIT").unwrap();
    drop(db);
    let size = copy.metadata().unwrap().len();
    assert!(
        (95_000_000..125_000_000).contains(&size),
        "synthetic length {size}"
    );
    let start = Instant::now();
    let days = dates(&t.file()).unwrap();
    assert_eq!(days.len(), 1);
    let list = start.elapsed();
    let b = days[0].browse().unwrap();
    let book = b.window(None, 0).unwrap().0.pop().unwrap();
    assert_eq!(book.id, 1000);
    assert_eq!(book.note, Some("Not in your notes now"));
    let (a, more) = b.window(Some(1000), 0).unwrap();
    assert!(more);
    assert_eq!(a.len(), 64);
    let (rest, more) = b.window(Some(1000), 64).unwrap();
    assert!(!more);
    assert_eq!(rest.len(), 36);
    let browse = start.elapsed();
    let plan = b
        .prepare(Selection {
            book: 1000,
            section: None,
            pages: vec![],
        })
        .unwrap();
    let stage = start.elapsed();
    assert_eq!(plan.count(), 181);
    let mut first = None;
    let mut longest = std::time::Duration::ZERO;
    for i in 0..plan.count() {
        let before = Instant::now();
        let receipt = e
            .apply_library_action(A::BringBack(plan.clone()), 100 + i as i64)
            .unwrap();
        longest = longest.max(before.elapsed());
        if i == 0 {
            first = receipt.created;
        }
        if i == 99 {
            write(&mut e);
        }
    }
    let elapsed = start.elapsed();
    assert_eq!(first, e.page_id());
    let section = e.library.nodes[&first.unwrap()].parent.unwrap();
    let book = e.library.nodes[&section].parent.unwrap();
    assert_eq!(e.library.children(Some(book)).len(), 100);
    assert_eq!(e.library.nodes.len(), 285);
    let live = Db::open_reader(&t.file()).unwrap();
    assert_eq!(
        live.int("SELECT count(*) FROM item", &[]).unwrap(),
        Some(210_000 + 244 + 3)
    );
    assert_eq!(
        live.int("SELECT count(*) FROM asset", &[]).unwrap(),
        Some(245)
    );
    eprintln!("bytes={size}; dates={list:?}; open+windows={:?}; stage={:?}; import={:?}; max page={longest:?}; total={elapsed:?}",browse-list,stage-browse,elapsed-stage);
}

#[cfg(target_os = "linux")]
#[test]
fn unmarked_separate_copy_survives_daily_rotation_and_requires_quiescence() {
    let t = Dir::new();
    let (e, _) = filled(&t);
    let dir = t.0.join("backups");
    fs::create_dir_all(&dir).unwrap();
    let separate = dir.join("recovered-01798250000000.db");
    Db::open_reader(&t.file())
        .unwrap()
        .copy_to(&separate)
        .unwrap();
    let before = fs::read(&separate).unwrap();
    let db = Db::open_unchanged(&separate).unwrap();
    assert_eq!(
        db.int("SELECT 1 FROM identity WHERE origin IS NULL", &[])
            .unwrap(),
        Some(1)
    );
    drop(db);
    let day = dates(&t.file()).unwrap().remove(0);
    assert!(day.time.contains("Separate copy"));
    let wal = dir.join("recovered-01798250000000.db-wal");
    fs::write(&wal, []).unwrap();
    assert!(day.browse().is_err());
    fs::remove_file(wal).unwrap();
    let old = day.browse().unwrap();
    for _ in 0..9 {
        crate::backup::daily_backup_pinned(&t.file(), crate::backup::HEADLESS).unwrap();
        for entry in fs::read_dir(&dir).unwrap() {
            let p = entry.unwrap().path();
            if p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("notes-")
            {
                fs::File::options()
                    .write(true)
                    .open(p)
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(12345))
                    .unwrap();
            }
        }
    }
    let days = dates(&t.file()).unwrap();
    assert_eq!(days.len(), 8);
    assert_eq!(fs::read(&separate).unwrap(), before);
    assert_eq!(old.window(None, 0).unwrap().0.len(), 1);
    assert!(matches!(e.close(100),CloseOutcome::Closed(r) if r.clean()));
}

#[test]
fn split_libraries_collide_on_every_id_but_no_content_is_shared() {
    // Clone the same high-water mark, then let both real allocators run.
    let t = Dir::new();
    let fork = Dir::new();
    let seed = Editor::open(&t.file(), 0).unwrap();
    assert!(matches!(seed.close(1),CloseOutcome::Closed(r) if r.clean()));
    Db::open_existing(&t.file())
        .unwrap()
        .copy_to(&fork.file())
        .unwrap();
    fn branch(t: &Dir, value: u8) -> (Editor, Id, Id, Vec<Id>) {
        let mut e = Editor::open(&t.file(), 2).unwrap();
        let mut add = |kind, parent| {
            e.apply_library_action(
                A::Create {
                    kind,
                    parent,
                    name: format!("Branch {value}"),
                    placement: Placement::End,
                },
                3,
            )
            .unwrap()
            .created
            .unwrap()
        };
        let book = add(LibraryKind::Notebook, None);
        let section = add(LibraryKind::Section, Some(book));
        let mut pages = vec![];
        for i in 0..2 {
            let page = act(&mut e, A::NewPageIn { section });
            pages.push(page);
            paste(&mut e, value + i);
            let token = e.reserve_contact(10 + i as u64, 60).unwrap();
            let mut stroke = test_ink(1).stroke().unwrap().clone();
            stroke.color = [value, i, 10];
            e.accept_stroke(token, stroke, 61).unwrap();
            e.flush(62);
        }
        (e, book, section, pages)
    }
    let (mut live, book, section, pages) = branch(&t, 11);
    let (other, b, s, source_pages) = branch(&fork, 88);
    assert_eq!((b, s, &source_pages), (book, section, &pages));
    let image = |i: &Item| {
        if let Body::Image { asset, .. } = i.body {
            asset
        } else {
            panic!()
        }
    };
    for &page in &pages {
        let a = live.store.read_page(page).unwrap();
        let b = other.store.read_page(page).unwrap();
        assert_eq!(
            (a[0].id, a[1].id, image(&a[0])),
            (b[0].id, b[1].id, image(&b[0]))
        );
        assert_ne!(ink_bytes(&t, page), ink_bytes(&fork, page));
        assert_ne!(
            live.store.read_asset(image(&a[0])),
            other.store.read_asset(image(&b[0]))
        );
    }
    assert!(matches!(other.close(70),CloseOutcome::Closed(r) if r.clean()));
    let backups = t.0.join("backups");
    fs::create_dir_all(&backups).unwrap();
    let separate = backups.join("recovered-01798250000000.db");
    let source = Db::open_existing(&fork.file()).unwrap();
    // Explicit synthetic creation clocks, independent of host timer resolution.
    source
        .run("UPDATE node SET created=123456 WHERE id>=?", &[book.into()])
        .unwrap();
    // Give each source image an opaque suffix to catch lossy re-encoding.
    source
        .exec("UPDATE item SET data=CAST(data || X'00ABFC' AS BLOB) WHERE kind=2")
        .unwrap();
    source.copy_to(&separate).unwrap();
    drop(source);
    let original = fs::read(&separate).unwrap();
    let browse = dates(&t.file()).unwrap()[0].browse().unwrap();
    for (parent, id) in [
        (None, book),
        (Some(book), section),
        (Some(section), pages[0]),
        (Some(section), pages[1]),
    ] {
        let entries = browse.window(parent, 0).unwrap().0;
        assert_eq!(
            entries.iter().find(|r| r.id == id).unwrap().note,
            Some("Not in your notes now")
        );
    }
    let db = Db::open_reader(&t.file()).unwrap();
    // Node, item and asset sequences are independent. Compare every original
    // row, not newly appended assets whose IDs are still below a page ID.
    let limits = [("node", 11), ("item", 12), ("asset", 3)].map(|(table, cols)| {
        let max = db
            .int(&format!("SELECT max(id) FROM {table}"), &[])
            .unwrap()
            .unwrap();
        (table, cols, max)
    });
    let before = || {
        let mut out = vec![];
        for (table, cols, max) in limits {
            let mut q = db
                .prepare(&format!("SELECT * FROM {table} WHERE id<=? ORDER BY id"))
                .unwrap();
            q.bind(&[max.into()]).unwrap();
            while q.next().unwrap() {
                out.push((0..cols).map(|i| q.blob(i).to_vec()).collect::<Vec<_>>());
            }
        }
        out
    };
    let old = before();
    let plan = browse
        .prepare(Selection {
            book,
            section: None,
            pages: vec![],
        })
        .unwrap();
    assert_eq!(plan.count(), 2);
    let mut created = vec![];
    for i in 0..2 {
        created.push(
            live.apply_library_action(A::BringBack(plan.clone()), 80 + i)
                .unwrap()
                .created
                .unwrap(),
        );
    }
    let info = live.library.page_position(created[0]).unwrap();
    assert_ne!(info.notebook.0, book);
    assert_ne!(info.section.0, section);
    assert_eq!(
        live.library
            .children(Some(info.section.0))
            .iter()
            .map(|n| n.id)
            .collect::<Vec<_>>(),
        created
    );
    for (&new, &old) in created.iter().zip(&pages) {
        assert!(!pages.contains(&new));
        let rows = live.store.read_page(new).unwrap();
        let originals = live.store.read_page(old).unwrap();
        assert_eq!(ink_bytes(&t, new), ink_bytes(&fork, old));
        assert_ne!(rows[1].id, originals[1].id);
        assert_ne!(rows[0].id, originals[0].id);
        assert_ne!(image(&rows[0]), image(&originals[0]));
        let q = Db::open_unchanged(&separate).unwrap();
        let body = |db: &Db, id: Id| {
            let mut r = db
                .prepare("SELECT data FROM item WHERE id=? AND kind=2")
                .unwrap();
            r.bind(&[id.into()]).unwrap();
            assert!(r.next().unwrap());
            r.blob(0).to_vec()
        };
        let mut expected = body(&q, originals[0].id);
        assert_eq!(&expected[25..], &[0, 0xab, 0xfc]);
        assert_eq!(&expected[1..9], &image(&originals[0]).to_le_bytes());
        expected[1..9].copy_from_slice(&image(&rows[0]).to_le_bytes());
        assert_eq!(body(&db, rows[0].id), expected);
        let mut bytes = q.prepare("SELECT data FROM asset WHERE id=?").unwrap();
        bytes.bind(&[image(&originals[0]).into()]).unwrap();
        assert!(bytes.next().unwrap());
        assert_eq!(
            live.store.read_asset(image(&rows[0])).unwrap(),
            bytes.blob(0)
        );
    }
    assert_eq!(old.len(), 7 + 4 + 2);
    assert_eq!(old, before());
    assert_eq!(db.int("SELECT count(*) FROM asset", &[]).unwrap(), Some(4));
    assert_eq!(db.int("SELECT count(*) FROM item", &[]).unwrap(), Some(8));
    assert_eq!(original, fs::read(&separate).unwrap());
}

#[test]
fn copies_keep_new_paper_and_exact_ink_without_inheriting_shortcuts() {
    use crate::library::{FindQuery, NameWindow};
    use crate::model::{Lines, PageStyle};
    for (token, kind) in [("dotted", Lines::Dotted), ("keywords", Lines::Keywords),
        ("columns", Lines::Columns), ("checklist", Lines::Checklist)] {
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let source = e.page_id().unwrap();
        write(&mut e);
        let style = PageStyle::decode(&format!("dir=rtl;lines={token};spacing=24;future=keep"));
        e.change_paper(8, |s| *s = style.clone()).unwrap();
        act(&mut e, A::SetStarred { id: source, starred: true });
        let bytes = ink_bytes(&t, source);
        back(&mut e);
        let duplicate = act(&mut e, A::Duplicate { id: source });
        let restored = act(&mut e, A::BringBack(prepared(&t, vec![source], false)));
        assert_ne!(duplicate, restored);
        for id in [duplicate, restored] {
            assert_ne!(id, source);
            let saved = &e.library.nodes[&id].style;
            assert_eq!(saved.look().lines, kind);
            assert_eq!(saved.encode(), style.encode());
            assert_eq!(ink_bytes(&t, id), bytes);
        }
        // Both fresh activations were shorter than five seconds without writing.
        e.select_page(source, 100).unwrap();
        assert!(e.find(&FindQuery::Recent, NameWindow::First).unwrap().hits.is_empty());
        let stars = e.find(&FindQuery::Favourites, NameWindow::First).unwrap();
        assert_eq!(stars.hits.iter().map(|r| r.row.id).collect::<Vec<_>>(), [source]);
        e.select_page(duplicate, 101).unwrap();
        e.select_page(source, 5102).unwrap();
        let visits = e.find(&FindQuery::Recent, NameWindow::First).unwrap();
        assert_eq!(visits.hits.iter().map(|r| r.row.id).collect::<Vec<_>>(), [duplicate]);
        assert!(!visits.hits[0].row.starred);
    }
}

fn assert_copy_refused_without_publish(t: &Dir, mut e: Editor, page: Id) {
    let before = e.library.nodes.clone();
    let counts = || {
        let db = Db::open_reader(&t.file()).unwrap();
        ["node", "item", "asset"].map(|table| db.int(&format!("SELECT count(*) FROM {table}"), &[]).unwrap())
    };
    let initial = counts();
    back(&mut e);
    let b = dates(&t.file()).unwrap()[0].browse().unwrap();
    let book = b.window(None, 0).unwrap().0[0].id;
    assert!(b.prepare(Selection { book, section: None, pages: vec![] }).is_err());
    assert!(matches!(e.apply_library_action(A::Duplicate { id: page }, 90), Err(LibraryError::Copy(_))));
    assert_eq!(e.library.nodes, before);
    assert_eq!(counts(), initial);
    assert_eq!(e.page_id(), Some(page));
}

#[test]
fn off_location_ink_and_picture_cannot_be_duplicated_or_restored() {
    for kind in [1, 2] {
        let t = Dir::new();
        let (e, page) = filled(&t);
        let db = Db::open_existing(&t.file()).unwrap();
        db.exec(&format!("UPDATE item SET x0=8000,y0=8000,x1=8200,y1=8200 WHERE kind={kind}")).unwrap();
        assert_eq!(db.int("SELECT changes()", &[]).unwrap(), Some(1));
        drop(db);
        assert_copy_refused_without_publish(&t, e, page);
    }
}

#[test]
fn valid_signed_quantized_ink_and_wider_sql_bounds_are_copied_exactly() {
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    let page = e.page_id().unwrap();
    let token = e.reserve_contact(1, 2).unwrap();
    let s = Stroke { color: [72, 81, 102], highlighter: false, width_pt: 2.25,
        samples: vec![Sample { x: -7800.112, y: -21.27, p: 0.317 }, Sample { x: -7798.55, y: -17.9, p: 0.592 }] };
    e.accept_stroke(token, s, 3).unwrap();
    assert_eq!(e.flush(4).waiting_ops, 0);
    let bytes = ink_bytes(&t, page);
    let precise = [-7810.000000031_f64, -25.00000019, -7789.9, -10.00000004];
    let db = Db::open_existing(&t.file()).unwrap();
    db.run("UPDATE item SET x0=?,y0=?,x1=?,y1=?", &precise.map(Into::into)).unwrap();
    back(&mut e);
    let duplicate = act(&mut e, A::Duplicate { id: page });
    let restored = act(&mut e, A::BringBack(prepared(&t, vec![page], false)));
    for id in [page, duplicate, restored] {
        assert_eq!(ink_bytes(&t, id), bytes);
        let mut row = db.prepare("SELECT x0,y0,x1,y1 FROM item WHERE page=?").unwrap();
        row.bind(&[id.into()]).unwrap();
        assert!(row.next().unwrap());
        assert_eq!([row.real(0), row.real(1), row.real(2), row.real(3)], precise);
    }
}

#[test]
fn image_placement_limit_counts_shared_assets_but_not_ink() {
    for n in [64, 65] {
        let t = Dir::new();
        let (mut e, page) = filled(&t);
        let db = Db::open_existing(&t.file()).unwrap();
        // 65 strokes and either 64 or 65 placements of just one asset.
        for (kind, count) in [(1, 65), (2, n)] {
            db.exec(&format!("WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<{})
                INSERT INTO item SELECT 10000*kind+i,page,kind,z+i,x0,y0,x1,y1,tall,asset,modified,data
                FROM (SELECT * FROM item WHERE kind={kind} LIMIT 1),seq", count - 1)).unwrap();
        }
        assert_eq!(db.int("SELECT count(*) FROM item WHERE kind=2", &[]).unwrap(), Some(n));
        assert_eq!(db.int("SELECT count(*) FROM item WHERE kind=1", &[]).unwrap(), Some(65));
        if n == 65 {
            drop(db);
            assert_copy_refused_without_publish(&t, e, page);
            continue;
        }
        back(&mut e);
        let duplicate = act(&mut e, A::Duplicate { id: page });
        let restored = act(&mut e, A::BringBack(prepared(&t, vec![page], false)));
        for id in [duplicate, restored] {
            assert_eq!(db.int("SELECT count(*) FROM item WHERE page=?", &[id.into()]).unwrap(), Some(129));
            assert_eq!(db.int("SELECT count(DISTINCT asset) FROM item WHERE page=?", &[id.into()]).unwrap(), Some(1));
        }
    }
}

#[test]
fn matching_sql_box_cannot_admit_unreachable_images_or_shrink_valid_signed_boxes() {
    use crate::model::{decode_body, encode_body, Rect};
    let edge = crate::editor::MAX_COORD;
    for (valid, (x, y)) in [(false, (20., 20_000_000.)), (false, (-edge - 1., 20.)),
        (false, (edge - 99., 20.)), (false, (20., -edge - 1.)), (true, (-edge, -7800.25))] {
        let t = Dir::new();
        let (mut e, page) = filled(&t);
        let db = Db::open_existing(&t.file()).unwrap();
        let asset = db.int("SELECT asset FROM item WHERE kind=2", &[]).unwrap().unwrap();
        let rect = Rect { x0: x, y0: y, x1: x + 100., y1: y + 100. };
        let mut bounds = [x, y, x + 100., y + 100.].map(f64::from);
        if valid { bounds[0] -= 0.12500001; bounds[3] += 3.0000001; }
        let more = vec![19, 83];
        let (_, data) = encode_body(&Body::Image { asset, rect, more: more.clone() });
        let [a, b, c, d] = bounds;
        db.run("UPDATE item SET x0=?,y0=?,x1=?,y1=?,data=? WHERE kind=2",
            &[a.into(), b.into(), c.into(), d.into(), data.as_slice().into()]).unwrap();
        assert_eq!(db.int("SELECT changes()", &[]).unwrap(), Some(1));
        if !valid {
            drop(db);
            assert_copy_refused_without_publish(&t, e, page);
            continue;
        }
        back(&mut e);
        let duplicate = act(&mut e, A::Duplicate { id: page });
        let restored = act(&mut e, A::BringBack(prepared(&t, vec![page], false)));
        for id in [page, duplicate, restored] {
            let mut row = db.prepare("SELECT x0,y0,x1,y1,asset,data FROM item WHERE page=? AND kind=2").unwrap();
            row.bind(&[id.into()]).unwrap();
            assert!(row.next().unwrap());
            assert_eq!([row.real(0), row.real(1), row.real(2), row.real(3)], bounds);
            let asset = row.int(4);
            assert_eq!(decode_body(2, Some(asset), row.blob(5)), Body::Image { asset, rect, more: more.clone() });
        }
    }
}
