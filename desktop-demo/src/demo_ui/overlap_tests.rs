//! Accepted-paint transitions, not a second list of guarded controls.
use super::*;
use crate::demo_ui::shelf::Shelf;
use nightink::demo_bridge::{LibraryScope, LibraryVersion};
use nightink::library::{
    LibraryKind::{Notebook, Page, Section},
    LibraryLists,
};

fn sample(shift: Id) -> Sample {
    let mut a = Sample::new(11, 3, 5);
    a.sections.rows.rotate_right(1);
    a.books.rows.extend([11, 12].map(|id| LibraryRow { id, ..a.books.rows[0].clone() }));
    // Two sibling subpages: both Make page and Make subpage are live.
    for (i, p) in a.pages.rows.iter_mut().enumerate() {
        p.level = i64::from(i == 2 || i == 3);
    }
    for r in a.books.rows.iter_mut().chain(&mut a.sections.rows).chain(&mut a.pages.rows) {
        r.id += shift;
        r.parent = r.parent.map(|p| p + shift);
    }
    a.position.notebook.0 += shift;
    a.position.section.0 += shift;
    a.position.previous = a.position.previous.map(|i| i + shift);
    a.position.next = a.position.next.map(|i| i + shift);
    a.pages.page = Some(a.pages.rows[3].id);
    let id = a.pages.page.unwrap();
    super::super::tests::with_level_actions(&mut a.pages, id);
    a
}

fn draw(a: &Sample, g: Geometry, shelf: &Shelf, form: Option<&Form>, bin: Option<&LibrarySnapshot>) -> Chrome {
    let mut owner = LibraryLists::default();
    owner.follow(&LibraryVersion {
        scope: LibraryScope { opening: 1, activation: 3, page: a.pages.page },
        revision: 8,
        position: Some(a.position.clone()),
        section_color: Some(a.sections.rows[0].color),
        palette: a.pages.pens.clone(),
        resume: None,
        start: Default::default(),
        whole_eraser: false,
    });
    let mut lists = a.lists();
    lists.owner = Some(&owner);
    lists.sections.as_mut().unwrap().parent = Some(a.position.notebook.0);
    let mut p = a.panel();
    p.form = form;
    p.snapshot = bin;
    p.trash = bin.is_some();
    let mut scene = p.workspace(shelf.geometry(g), &lists, &Widths::default(), None, false, shelf);
    scene.targets.scope = Some(LibraryScope { opening: 1, activation: 3, page: a.pages.page });
    scene
}

fn inventory(g: Geometry, shift: Id, frames: &mut Vec<Chrome>) {
    let a = sample(shift);
    let mut shelf = Shelf::default();
    frames.push(draw(&a, g, &shelf, None, None));
    shelf.open = true;
    frames.push(draw(&a, g, &shelf, None, None));
    let mut bin = a.pages.clone();
    for (i, row) in bin.rows.iter_mut().enumerate() {
        row.deleted = Some(27);
        row.kind = [Page, Section, Notebook][i % 3];
    }
    bin.next_offset = Some(64);
    shelf.bin = true;
    for start in [0, 5] {
        shelf.first = Some(start);
        frames.push(draw(&a, g, &shelf, None, Some(&bin)));
    }
    shelf.bin = false;
    shelf.first = None;
    for row in [&a.books.rows[0], &a.sections.rows[0], &a.pages.rows[3]] {
        shelf.open = row.kind != Page || g.band.w >= g.metrics.px(1000);
        shelf.picked = Some(row.clone());
        frames.push(draw(&a, g, &shelf, None, None));
        for kind in [FormKind::Rename(row.id), FormKind::Delete(row.id)] {
            frames.push(draw(&a, g, &shelf, Some(&Form::new(kind, &row.name)), None));
        }
        shelf.moving = shelf.picked.take();
        frames.push(draw(&a, g, &shelf, None, None));
        shelf.close_row();
        shelf.creating = Some(row.kind);
        let kind = if row.kind == Section {
            FormKind::TabSection(row.parent.unwrap())
        } else {
            FormKind::New(row.kind, row.parent)
        };
        frames.push(draw(&a, g, &shelf, Some(&Form::new(kind, "طرح")), None));
        shelf.close_row();
    }
    // The fallback still serves small clients and controls-only recovery.
    for mode in ["actions", "move", "ink", "bin", "recovery", "delete", "pen", "tools"] {
        let form = match mode {
            "delete" => Some(Form::new(FormKind::Delete(a.pages.page.unwrap()), "Page")),
            "pen" => Some(Form::new(FormKind::Pen(a.pages.pens.clone()), "")),
            _ => None,
        };
        let mut page = 0;
        loop {
            let mut p = a.panel();
            p.form = form.as_ref();
            match mode {
                "actions" => p.selected = Some(&a.pages.rows[3]),
                "move" => {
                    p.moving = Some((a.pages.page.unwrap(), Some(a.position.section.0)));
                    p.moving_here = true;
                }
                "ink" | "tools" => p.ink_selected = true,
                "bin" | "recovery" => {
                    p.trash = true;
                    p.snapshot = Some(&bin);
                    p.create = None;
                    if mode == "recovery" {
                        p.palette = None;
                    }
                }
                _ => (),
            }
            let scene =
                p.utility_scene(g, page, false, &Widths::default(), Some(a.position.section.0), mode == "tools");
            let more = scene.cells.iter().any(|c| matches!(c.action,Some(Act::PanelPage(n)) if n>page));
            frames.push(scene);
            if !more {
                break;
            }
            page += 1;
        }
    }
}

fn full(proof: &PanelPaint, scene: &Chrome, time: u64) {
    let tag = PaintTag { generation: 1, raster: time };
    assert_eq!(proof.painted(repaint(scene.geometry, None), Some(tag)), Some(tag));
    proof.presented_commands(scene, || time);
}

fn change(proof: &PanelPaint, old: &Chrome, new: &Chrome) {
    if let Some(regions) = old.repairs(new, None, None) {
        assert!(proof.present_repairs(
            new,
            &regions,
            |r| {
                let damage = repaint(new.geometry, Some(r));
                damage.panel && !damage.canvas
            },
            || 1500
        ));
    } else {
        let area = proof.set(Some((old, new)));
        assert!(proof.get().is_none());
        let tag = PaintTag { generation: 2, raster: 1500 };
        assert_eq!(proof.painted(repaint(new.geometry, area), Some(tag)), Some(tag));
        proof.presented_commands(new, || 1500);
    }
}

fn only_targets_changed(old: &Chrome, new: &Chrome) {
    let proof = PanelPaint::default();
    full(&proof, old, 500);
    assert!(old != new);
    assert!(old.repairs(new, None, None).is_none()); // Not a pixel-identical no-op.
    assert_eq!(proof.set(Some((old, new))), Some(new.geometry.canvas));
    assert!(proof.get().is_none()); // New identities still need a successful paint.
}

fn hit(proof: &PanelPaint, scene: &Chrome, x: i32, y: i32, index: usize, repeat: bool) {
    for down in [1499, 1699, 1700] {
        // Even the old Down is dispatched *after* the new deadline.
        assert_eq!(
            proof.command_hit(scene, x.into(), y.into(), Some(down), || 1900),
            (repeat || down >= 1700).then_some(index),
            "{} ({x},{y}), Down {down}",
            scene.cells[index].text
        );
    }
}

#[test]
fn every_overlapping_control_and_every_new_command_uses_the_last_accepted_picture() {
    let mut frames = vec![];
    for (w, h, dpi) in [(1440, 880, 96), (720, 880, 96), (480, 530, 96), (1000, 560, 144)] {
        let m = Metrics::new(dpi);
        let g = Geometry::new(m, m.px(w), m.px(h)).unwrap();
        for shift in [0, 5000] {
            inventory(g, shift, &mut frames);
        }
    }
    let (mut changed, mut repeat, mut paging) = (0, 0, 0);
    let mut cases = [0; 9];
    for old in &frames {
        for new in &frames {
            let proof = PanelPaint::default();
            full(&proof, old, 500);
            change(&proof, old, new);
            let editor = |scene: &Chrome| matches!(scene.targets.form, Some(paint::Target::Palette(_)));
            let boundary = editor(old) != editor(new);
            for (index, c) in new.cells.iter().enumerate() {
                let Some(action) = &c.action else { continue };
                if c.disabled(false) {
                    continue;
                }
                // The wide compact header can now remain visible in the editor.
                // Its pager closes a clean draft, so a changed target must age
                // like any other outside command. Only ordinary pagers repeat.
                let pager = !editor(new) && matches!(action, Act::PagePart(_) | Act::PanelPage(_));
                let same = old.cells.iter().any(|a| {
                    a.rect == c.rect
                        && old.targets.of(a) == new.targets.of(c)
                        && match (a.intent, c.intent) {
                            (Some(before), Some(after)) => before == after,
                            (None, None) => a.action == c.action,
                            _ => false,
                        }
                });
                let r = c.rect;
                let mut covered = false;
                for a in &old.cells {
                    let q = a.rect;
                    let (x, y) = (q.x.max(r.x), q.y.max(r.y));
                    if x >= (q.x + q.w).min(r.x + r.w) || y >= (q.y + q.h).min(r.y + r.h) {
                        continue;
                    }
                    // Include disabled rows and ink behind a newly opened pane.
                    hit(&proof, new, x, y, index, !boundary && (pager || same));
                    covered = true;
                    if pager {
                        paging += 1;
                    } else if same {
                        repeat += 1;
                    } else {
                        changed += 1;
                        let which = match (&a.action, action) {
                            (Some(Act::Delete), Act::Confirm) if c.text == "Delete" => 0,
                            (Some(Act::Delete), Act::Cancel) if c.text == "Keep" => 1,
                            (Some(Act::Move), Act::Put(..)) => 2,
                            (Some(Act::Page(LibraryAction::NewPage)), Act::Page(LibraryAction::NewPage)) => 3,
                            (Some(Act::Restore(_)), Act::Restore(_)) => 4,
                            (Some(Act::Page(_)), Act::Indent) => 5,
                            (Some(Act::Page(_)), Act::Outdent) => 6,
                            (Some(Act::Page(LibraryAction::NewPage)), Act::Cancel) => 7,
                            (Some(Act::Put(..)), Act::Put(..)) => 8,
                            _ => continue,
                        };
                        cases[which] += 1;
                    }
                }
                if !covered {
                    hit(&proof, new, r.x, r.y, index, !boundary && (pager || same));
                }
            }
        }
    }
    println!("{} scenes; {} ordered pairs; {changed} changed, {repeat} repeated, {paging} paging overlaps; inventory {cases:?}",frames.len(),frames.len()*frames.len());
    assert!(cases.iter().all(|n| *n > 0));
}

// This check deliberately does not infer expectations from action equality:
// even the same labels, slots and coordinates must not hide a changed item.
fn replaced_at(old: &Chrome, new: &Chrome, wanted: impl Fn(&Act) -> bool) {
    let proof = PanelPaint::default();
    full(&proof, old, 500);
    change(&proof, old, new);
    let mut count = 0;
    for (i, c) in new.cells.iter().enumerate().filter(|(_, c)| c.action.as_ref().is_some_and(&wanted)) {
        assert!(old.cells.iter().any(|a| a.rect == c.rect && a.action.as_ref().is_some_and(&wanted)));
        hit(&proof, new, c.rect.x + 1, c.rect.y + 1, i, false);
        count += 1;
    }
    assert!(count > 0, "fixture must expose the requested action");
}

#[test]
fn accepted_item_change_blocks_each_identical_looking_row_menu_question_and_placement() {
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let pair = [sample(0), sample(5000)];
    let mut shelf = Shelf::default();
    shelf.open = true;
    let [old, new] = pair.each_ref().map(|a| draw(a, g, &shelf, None, None));
    only_targets_changed(&old, &new);
    replaced_at(&old, &new, |a| matches!(a, Act::Shelf));
    replaced_at(&old, &new, |a| matches!(a, Act::ShelfBook(_)));
    replaced_at(&old, &new, |a| matches!(a, Act::Section(..)));
    replaced_at(&old, &new, |a| matches!(a, Act::ShelfDots(_) | Act::OpenPageMenu(_) | Act::ExportMenu(_)));
    replaced_at(&old, &new, |a| matches!(a, Act::NewSection(_)));
    replaced_at(&old, &new, |a| matches!(a, Act::Page(LibraryAction::NewPage)));
    replaced_at(&old, &new, |a| matches!(a, Act::Page(LibraryAction::SelectPage { id: 1000 | 6000 })));
    for kind in [Notebook, Section, Page] {
        let [before, after] = pair.each_ref().map(|a| {
            let row = match kind {
                Notebook => &a.books.rows[0],
                Section => &a.sections.rows[0],
                Page => &a.pages.rows[3],
            };
            let mut s = Shelf::default();
            s.open = true;
            s.picked = Some(row.clone());
            let menu = draw(a, g, &s, None, None);
            let rename = draw(a, g, &s, Some(&Form::new(FormKind::Rename(row.id), &row.name)), None);
            let delete = draw(a, g, &s, Some(&Form::new(FormKind::Delete(row.id), &row.name)), None);
            s.moving = s.picked.take();
            let placement = draw(a, g, &s, None, None);
            s.close_row();
            s.creating = Some(kind);
            let create = draw(a, g, &s, Some(&Form::new(FormKind::New(kind, row.parent), "title")), None);
            [menu, rename, delete, placement, create]
        });
        for (old, new) in before.iter().zip(&after) {
            only_targets_changed(old, new);
        }
        replaced_at(&before[0], &after[0], |a| matches!(a, Act::Rename | Act::Delete | Act::Move));
        if kind == Page {
            for (old, new) in before.iter().zip(&after) {
                only_targets_changed(old, new);
            }
            replaced_at(&before[0], &after[0], |a| matches!(a, Act::Indent | Act::Outdent));
        }
        for i in [1, 2, 4] {
            if i == 4 && kind == Notebook {
                continue;
            } // New notebook always has the library root as its parent.
            replaced_at(&before[i], &after[i], |a| matches!(a, Act::Confirm | Act::Cancel));
        }
        replaced_at(&before[3], &after[3], |a| matches!(a, Act::Put(..) | Act::Cancel));
    }
}

#[test]
fn the_same_tab_and_book_can_choose_a_different_destination_or_remembered_page() {
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let a = sample(0);
    let mut b = sample(0);
    b.pages.rows[3].id = 8000;
    b.pages.page = Some(8000);
    let mut shelf = Shelf::default();
    shelf.open = true;
    let open = draw(&a, g, &shelf, None, None);
    let another = draw(&b, g, &shelf, None, None);
    replaced_at(&open, &another, |act| matches!(act,Act::Section(id,_) if *id==a.position.section.0));
    shelf.moving = Some(a.pages.rows[3].clone());
    let first = draw(&a, g, &shelf, None, None);
    shelf.moving = Some(b.pages.rows[3].clone());
    let second = draw(&b, g, &shelf, None, None);
    // Every section now loses its dots when Move begins. Both halves
    // (the old label and the old dots) must be guarded as new destinations.
    let proof = PanelPaint::default();
    full(&proof, &open, 500);
    change(&proof, &open, &first);
    let mut checked = 0;
    for c in &open.cells {
        let Some(Act::ExportMenu(row)) = &c.action else { continue };
        if row.kind != Section { continue; }
        let i = first.cells.iter().position(|a| a.action == Some(Act::Section(row.id, None)) && a.rect.y == c.rect.y).unwrap();
        for x in [first.cells[i].rect.x + 1, c.rect.x + 1] {
            hit(&proof, &first, x, c.rect.y + 1, i, false);
        }
        checked += 1;
    }
    assert!(checked > 0);
    replaced_at(&first, &second, |act| matches!(act, Act::Section(..) | Act::ShelfBook(_) | Act::Put(..)));
    // Same source, same position in two empty lists, different section.
    let [one, two] = [0, 1].map(|i| {
        let mut dest = sample(0);
        dest.position.section.0 = dest.sections.rows[i].id;
        let mut lists = dest.lists();
        let mut empty = dest.pages.clone();
        empty.rows.clear();
        lists.pages.as_mut().unwrap().snapshot = &empty;
        a.panel().workspace(shelf.geometry(g), &lists, &Widths::default(), None, false, &shelf)
    });
    replaced_at(&one, &two, |act| matches!(act, Act::Put(_, Placement::End)));
}

#[test]
fn recovery_card_and_reopened_shelf_do_not_borrow_the_last_button_age() {
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let a = sample(0);
    let mut shelf = Shelf::default();
    shelf.open = true;
    shelf.bin = true;
    let [old, new, again] = [(20, 1), (21, 1), (21, 2)].map(|(id, deleted)| {
        let mut bin = a.pages.clone();
        bin.rows.truncate(1);
        bin.rows[0].id = id;
        bin.rows[0].deleted = Some(deleted);
        draw(&a, g, &shelf, None, Some(&bin))
    });
    only_targets_changed(&old, &new);
    only_targets_changed(&new, &again);
    replaced_at(&old, &new, |a| matches!(a, Act::Restore(_)));
    replaced_at(&new, &again, |a| matches!(a, Act::Restore(_)));
    shelf.bin = false;
    let open = draw(&a, g, &shelf, None, None);
    let closed = draw(&a, g, &Shelf::default(), None, None);
    let proof = PanelPaint::default();
    full(&proof, &open, 100);
    full(&proof, &closed, 500);
    full(&proof, &open, 1500);
    for (index, c) in
        open.cells.iter().enumerate().filter(|(_, c)| {
            matches!(c.action, Some(Act::Shelf | Act::ShelfBook(_) | Act::ShelfBin | Act::ShelfDots(_)))
        })
    {
        hit(&proof, &open, c.rect.x, c.rect.y, index, false);
    }
}

#[test]
fn only_the_last_successful_clip_accepts_a_new_action_and_typing_keeps_its_age() {
    let a = sample(0);
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let mut shelf = Shelf::default();
    shelf.open = true;
    shelf.picked = Some(a.pages.rows[3].clone());
    let old = draw(&a, g, &shelf, None, None);
    let rename = |text| draw(&a, g, &shelf, Some(&Form::new(FormKind::Rename(1003), text)), None);
    let new = rename("a");
    let (index, done) = new.cells.iter().enumerate().find(|(_, c)| matches!(c.action, Some(Act::Confirm))).unwrap();
    let (x, y) = (done.rect.x + 1, done.rect.y + 1);
    let clips = old.repairs(&new, None, None).unwrap();
    assert_eq!(clips.len(), 3);
    for fail in 0..clips.len() {
        let proof = PanelPaint::default();
        full(&proof, &old, 100);
        assert!(!proof.present_repairs(&new, &clips, |r| r != clips[fail], || panic!("failed batch read the clock")));
        assert!(proof.get().is_none());
        assert!(proof.command_hit(&new, x.into(), y.into(), Some(1400), || 1900).is_none());
        full(&proof, &new, 1500);
        hit(&proof, &new, x, y, index, false);
    }
    let proof = PanelPaint::default();
    full(&proof, &old, 100);
    let copied = std::cell::Cell::new(0);
    assert!(proof.present_repairs(
        &new,
        &clips,
        |_| {
            assert!(proof.command_hit(&new, x.into(), y.into(), Some(1400), || 1400).is_none());
            copied.set(copied.get() + 1);
            true
        },
        || {
            assert_eq!(copied.get(), clips.len());
            1500
        }
    ));
    let typed = rename("another name");
    let next = new.repairs(&typed, None, None).unwrap();
    assert_eq!(next, [name_field(&typed)]);
    assert!(proof.present_repairs(&typed, &next, |_| true, || panic!("typing reset an unchanged command")));
    hit(&proof, &typed, x, y, index, false);
}

fn name_field(scene: &Chrome) -> Box2 {
    scene.cells.iter().find(|c| matches!(c.nav, Some(Nav::Shelf(shelf::Tile::Field(_))))).unwrap().rect
}

#[test]
fn typing_repaints_only_the_shelf_field_and_matches_a_full_draw() {
    use super::super::painter::{Align, Cache, Rgb, Surface};
    // Like a painting DC, accept writes only inside the current damage clip.
    // Use fixed advances and opaque blocks for labels rather than a system font.
    struct Pixels { stride: i32, clip: Box2, data: Vec<Rgb> }
    impl Pixels {
        fn write(&mut self, r: Box2, color: impl Fn(usize) -> Rgb) {
            let b = self.clip;
            for y in b.y.max(r.y)..(b.y + b.h).min(r.y + r.h) {
                for x in b.x.max(r.x)..(b.x + b.w).min(r.x + r.w) {
                    self.data[(y * self.stride + x) as usize] = color(((y - r.y) * r.w + x - r.x) as usize);
                }
            }
        }
    }
    impl Surface for Pixels {
        fn fill(&mut self, r: Box2, c: Rgb) -> Result<(), ()> { self.write(r, |_| c); Ok(()) }
        fn patch(&mut self, r: Box2, bytes: &[u8]) -> Result<(), ()> {
            self.write(r, |i| [bytes[4*i+2], bytes[4*i+1], bytes[4*i]]);
            Ok(())
        }
        fn label(&mut self, r: Box2, text: &str, c: Rgb, _: i32, _: i32, a: Align) -> Result<(), ()> {
            let w = (text.chars().count() as i32 * 8).min(r.w);
            self.fill(Box2 { x: if a.rtl(text) { r.x+r.w-w } else { r.x }, w, ..r }, c)
        }
    }
    let a = sample(0);
    let mut cache = Cache::default();
    for (dpi, width) in [(96, 1440), (144, 900)] {
        let m = Metrics::new(dpi);
        let g = Geometry::new(m, m.px(width), m.px(880)).unwrap();
        for row in [&a.books.rows[0], &a.sections.rows[0]] {
            for new in [true, false] {
                let mut shelf = Shelf { open: true, ..Shelf::default() };
                let mut form = if new {
                    shelf.creating = Some(row.kind);
                    Form::new(FormKind::New(row.kind, row.parent), "")
                } else {
                    shelf.picked = Some(row.clone());
                    Form::new(FormKind::Rename(row.id), "نام")
                };
                let scene = |f: &Form| draw(&a, g, &shelf, Some(f), None);
                let mut old = scene(&form);
                let bar = Box2 { x: 0, w: old.geometry.canvas.x, ..g.canvas };
                let blank = || Pixels { stride: bar.w, clip: bar, data: vec![[0; 3]; (bar.w * (bar.y+bar.h)) as usize] };
                let mut shown = blank();
                old.draw(&mut shown, &mut cache).unwrap();
                for key in ['ب' as u16, 'x' as u16, 8] {
                    assert!(form.edit_name(key, true));
                    let next = scene(&form);
                    let field = name_field(&next);
                    assert!(field.x >= 0 && field.x + field.w <= bar.w);
                    let clips = old.repairs(&next, None, None).unwrap();
                    assert_eq!(clips, [field]);
                    let mut full = blank();
                    next.draw(&mut full, &mut cache).unwrap();
                    assert!(shown.data != full.data);
                    shown.clip = clips[0];
                    next.draw(&mut shown, &mut cache).unwrap();
                    assert!(shown.data == full.data, "pixels outside the field changed or the clip missed text");
                    old = next;
                }
            }
        }
    }
}
