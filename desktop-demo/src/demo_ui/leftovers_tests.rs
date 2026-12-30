//! CPU surface and hit-map checks, including the minimum fallback geometry.
use super::*;
use crate::demo_ui::tests::with_level_actions;
use nightink::model::WritingStart;

#[test]
fn compact_forms_keep_name_focus_tint_caret_and_both_hits_through_resize() {
    let mut a = Sample::new(1, 0, 1);
    a.pages.rows[0].color = [46, 160, 107];
    let mut cache = Cache::default();
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        for (w, h) in [(320, 180), (320, 232), (479, 880), (800, 280)] {
            for kind in [FormKind::Rename(1000), FormKind::New(Page, Some(100)), FormKind::Delete(1000)] {
                let mut b = browser::Browser::default();
                b.selected = Some(a.pages.rows[0].clone());
                b.shelf.active_color = Some([91, 141, 239]);
                let delete = matches!(kind, FormKind::Delete(_));
                let rename = matches!(kind, FormKind::Rename(_));
                let name = if rename { "طرح بسیار طولانی برای یادداشت‌های امروز Studio" } else { "دفترچه برنامه روزانه و کارهای هفته آینده" };
                b.form(kind, name);
                b.fit_client(m, m.px(w), m.px(h), true, false);
                let g = b.geometry(m, m.px(w), m.px(h), false).unwrap();
                assert!(!g.strip);
                let f = b.form.as_mut().unwrap();
                assert!(!f.edit_name(8, false));
                for unit in "📓".encode_utf16() { assert_eq!(f.edit_name(unit, true), !delete); }
                assert_eq!(f.edit_name(8, true), !delete);
                assert_eq!(String::from_utf16(&f.text).unwrap(), name);
                let paper = Look { start: WritingStart::RIGHT, ..Look::default() };
                let scene = b.scene(g, ExportMode::A4, Some(&a.pages.pens), paper, Eraser::default(), Lasso::default(), None, 0, None);
                let probe = inspect(&scene, &mut cache, true);
                let live: Vec<_> = scene.cells.iter().filter(|c| c.action.is_some()).collect();
                assert_eq!(live.len(), 2);
                let labels = if delete { ["Delete", "Keep"] } else { ["Done", "Cancel"] };
                for (i, (action, left)) in [(Act::Confirm, 8), (Act::Cancel, 122)].into_iter().enumerate() {
                    let button = live[i];
                    assert!(button.action == Some(action));
                    let r = button.rect;
                    assert_eq!((r.x, r.w, r.h), (g.panel.x + m.px(left), m.px(110), m.px(40)));
                    assert!(probe.labels.contains(&(r, labels[i].into(), Align::Center)));
                    assert_eq!(scene.hit((r.x + r.w).into(), r.y.into()), None);
                }
                if delete {
                    assert!(probe.labels.iter().any(|(_, s, _)| s == name));
                    assert!(probe.fills.contains(&(live[0].rect, [224, 101, 92])));
                    let note = probe.labels.iter().find(|(_, s, _)| s == "Goes to the recycle bin").unwrap();
                    assert!(probe.styles.contains(&(note.0, painter::SOFT, 14, 400)));
                } else {
                    let tint = if rename { a.pages.rows[0].color } else { b.shelf.active_color.unwrap() };
                    assert_eq!(live[0].nav, Some(Nav::Shelf(Tile::Done(tint))));
                    let r = scene.cells.iter().find(|c| c.nav == Some(Nav::Shelf(Tile::Field(tint)))).unwrap().rect;
                    assert_eq!((r.x, r.w, r.h), (g.panel.x + m.px(8), m.px(224), m.px(40)));
                    assert!(probe.fills.contains(&(r, tint)));
                    let (label, text, _) = probe.labels.iter().find(|(_, _, a)| *a == Align::Field { rtl: true }).unwrap();
                    assert!(!text.is_empty() && name.ends_with(text) && text.len() < name.len());
                    assert!(probe.fills.iter().any(|(b, c)| *c == TEXT && b.y == r.y + m.px(9) && b.h == m.px(22)
                        && b.x >= label.x && b.x + b.w <= label.x + label.w));
                }
            }
        }
    }
}

#[test]
fn compact_clipped_name_requires_a_focused_replacement_before_done() {
    let mut b = browser::Browser::default();
    b.form(FormKind::ReplaceClipped(11), "");
    let g = Geometry::new(Metrics::new(96), 320, 232).unwrap();
    let pens = PenPalette::default();
    let scene = |b: &browser::Browser| b.scene(g, ExportMode::A4, Some(&pens), Look::default(),
        Eraser::default(), Lasso::default(), None, 0, None);
    assert!(!b.form.as_mut().unwrap().edit_name(65, false));
    let blank = scene(&b);
    let r = blank.cells.iter().find(|c| c.text == "Done").unwrap().rect;
    assert_eq!(blank.hit(r.x.into(), r.y.into()), None);
    for u in "درس 5".encode_utf16() { assert!(b.form.as_mut().unwrap().edit_name(u, true)); }
    let filled = scene(&b);
    let i = filled.hit(r.x.into(), r.y.into()).unwrap();
    assert!(filled.cells[i].action == Some(Act::Confirm));
    assert_eq!(b.route(Act::Confirm, false, None), Some(LibraryAction::Rename { id: 11, name: "درس 5".into() }));
}

#[test]
fn section_menu_fits_between_pagers_and_aligns_inside_card() {
    let a = Sample::new(4, 1, 16);
    let shelf = Shelf { open: true, picked: a.sections.rows.last().cloned(), ..Shelf::default() };
    let mut cache = Cache::default();
    for dpi in [96, 100, 102, 108, 120, 144, 192] {
        let m = Metrics::new(dpi);
        let g = shelf.geometry(Geometry::new(m, m.px(480), m.px(530)).unwrap());
        let s = a.panel().workspace(g, &a.lists(), &Widths::default(), None, false, &shelf);
        let p = inspect(&s, &mut cache, true);
        for nav in [Nav::Earlier, Nav::Later] {
            let row = s.cells.iter().find(|c| c.nav == Some(nav) && c.rect.x == 0).unwrap();
            assert!(p.labels.iter().any(|(r, t, _)| r.x == m.px(48) && *t == row.text));
        }
        let export = s.cells.iter().find(|c| c.text == "Export section").unwrap().rect;
        let card = s.cells.iter().find(|c| c.nav == Some(Nav::RowMenu)).unwrap().rect;
        let x = card.x + m.px(1);
        let mut y = export.y + export.h;
        for action in [Act::Rename, Act::Move, Act::Delete] {
            let c = s.cells.iter().find(|c| c.action == Some(action.clone())).unwrap();
            assert_eq!(c.rect, Box2 { x, y, w: card.w - 2 * m.px(1), h: m.px(44) });
            assert!(p.labels.iter().any(|(r, t, _)| r.x == x + m.px(80) && r.y == y && *t == c.text));
            assert!(p.patches.iter().any(|(r, _)| r.x + r.w / 2 == x + m.px(58) && r.y + r.h / 2 == y + c.rect.h / 2));
            y += c.rect.h;
        }
    }
}

#[test]
fn move_note_matches_real_targets_and_hidden_destination_owns_the_underline() {
    let mut a = Sample::new(2, 0, 12);
    a.sections.rows[10].color = [194, 91, 201];
    a.pages.page_list.as_mut().unwrap().move_descendants.insert(a.pages.rows[0].id, 1..2);
    let mut vacant = a.pages.clone();
    vacant.rows.clear();
    vacant.page_list = None;
    let mut cache = Cache::default();
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        let g = Geometry::new(m, m.px(720), m.px(880)).unwrap();
        for index in [0, 10, 11] {
            let dest = &a.sections.rows[index];
            let mut lists = a.lists();
            let pages = lists.pages.as_mut().unwrap();
            if index != 11 { // Another section, genuinely empty.
                pages.parent = Some(dest.id);
                pages.snapshot = &vacant;
            } // In the current section the only other page is a child of the source.
            let shelf = Shelf { moving: Some(a.pages.rows[0].clone()), ..Shelf::default() };
            let s = a.panel().workspace(g, &lists, &Widths::default(), None, false, &shelf);
            let p = inspect(&s, &mut cache, true);
            let underline = s.cells.iter().find(|c| if index == 10 { c.nav == Some(Nav::Overflow) }
                else { matches!(c.nav, Some(Nav::Tab { destination: true, .. })) }).unwrap().rect;
            let bars: Vec<_> = p.fills.iter().filter(|(r, color)| *color == TEXT && r.w == m.px(28) && r.h == m.px(2)).collect();
            assert_eq!(bars.len(), 1);
            assert_eq!(bars[0].0.x + m.px(14), underline.x + underline.w / 2);
            assert_eq!(bars[0].0.y, g.canvas.y - m.px(7));
            let end = s.cells.iter().find(|c| c.action == Some(Act::Put(Some(dest.id), Placement::End))).unwrap();
            assert_eq!(end.text, "Here");
            assert!(p.labels.iter().any(|(_, t, _)| t == "Tap where it goes"));
            assert!(p.fills.iter().any(|(r, color)| r.y == end.rect.y && r.w == m.px(5) && *color == dest.color));
        }
        let one = Sample::new(1, 0, 1);
        for source in [&one.books.rows[0], &one.sections.rows[0]] {
            let shelf = Shelf { open: true, moving: Some(source.clone()), ..Shelf::default() };
            let s = one.panel().workspace(shelf.geometry(g), &one.lists(), &Widths::default(), None, false, &shelf);
            let p = inspect(&s, &mut cache, true);
            for label in ["Here", "Tap where it goes"] { assert!(p.labels.iter().any(|(_, t, _)| t == label)); }
        }
    }
}

#[test]
fn delete_and_outdent_wording_follow_owner_group_and_actual_indent() {
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        let g = Geometry::new(m, m.px(720), m.px(880)).unwrap();
        let mut cache = Cache::default();
        for (i, label) in [(1, "Promote subpage"), (2, "Promote subpage")] {
            let mut a = Sample::new(3, i, 1);
            let row = a.pages.rows[i].clone();
            with_level_actions(&mut a.pages, row.id);
            let shelf = Shelf { picked: Some(row.clone()), ..Shelf::default() };
            let mut manage = a.panel();
            manage.selected = Some(&row);
            let menu = a.panel().workspace(g, &a.lists(), &Widths::default(), None, false, &shelf);
            for s in [manage.scene(g, 0), menu] {
                inspect(&s, &mut cache, true);
                assert!(s.cells.iter().any(|c| c.action == Some(Act::Outdent) && c.text == label));
            }
            a.pages.page_list.as_mut().unwrap().groups[0].descendants = 2 - i;
            let f = Form::new(FormKind::Delete(row.id), &row.name);
            let mut panel = a.panel();
            panel.form = Some(&f);
            let s = panel.workspace(g, &a.lists(), &Widths::default(), None, false, &shelf);
            inspect(&s, &mut cache, true);
            let lines: Vec<_> = s.cells.iter().filter(|c| c.nav == Some(Nav::Shelf(Tile::Question))).collect();
            if i == 2 {
                let title = s.cells.iter().find(|c| c.text == row.name && c.rect.y >= g.canvas.y).unwrap();
                assert_eq!(lines.len(), 1);
                assert_eq!(lines[0].text, "Goes to the recycle bin.");
                assert_eq!(lines[0].rect.y, title.rect.y + m.px(52));
            } else {
                assert_eq!(lines[1].text, "with its subpages.");
            }
        }
    }
}

#[test]
fn compact_buttons_round_the_inset_only_and_heading_matches_layout() {
    let a = Sample::new(4, 1, 2);
    let mut cache = Cache::default();
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        for (height, left) in [(232, 14), (880, 18)] {
            let g = Geometry::new(m, m.px(320), m.px(height)).unwrap();
            let mut saw_title = false;
            let mut saw_paste = false;
            crate::demo_ui::tests::actions(|i| {
                let mut panel = a.panel();
                panel.title = "دفترچه Notes".into();
                let s = panel.scene(g, i);
                let p = inspect(&s, &mut cache, true);
                if let Some((r, _, _)) = p.labels.iter().find(|(_, t, _)| t == "دفترچه Notes") {
                    saw_title = true;
                    assert_eq!(r.x, g.panel.x + m.px(left));
                }
                for c in s.cells.iter().filter(|c| c.art.is_none() && c.nav.is_none() && c.rect.y >= g.panel.y) {
                    let r = c.rect;
                    if matches!(c.role, Role::Page | Role::Button) {
                        saw_paste |= c.action == Some(Act::PasteInk);
                        let field = r.inset(m.px(1), 0);
                        assert!(p.fills.contains(&(field, painter::RAISED)));
                        for x in [field.x, field.x + field.w - m.px(8)] {
                            for y in [field.y, field.y + field.h - m.px(8)] {
                                assert!(p.patches.iter().any(|(b, _)| *b == Box2 { x, y, w: m.px(8), h: m.px(8) }));
                            }
                        }
                    } else if c.role == Role::Tile {
                        assert!(!p.patches.iter().any(|(b, _)| r.contains(b.x.into(), b.y.into())));
                    }
                }
                s
            });
            assert!(saw_title && (height == 880 || saw_paste));
        }
    }
}

#[test]
fn bin_pagers_align_with_names_and_compact_status_ends_with_the_cards() {
    let mut a = Sample::new(24, 1, 3);
    a.pages.page_list.as_mut().unwrap().any_folded = true;
    let mut cache = Cache::default();
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        let shelf = Shelf { open: true, bin: true, first: Some(5), ..Shelf::default() };
        let g = shelf.geometry(Geometry::new(m, m.px(1440), m.px(530)).unwrap());
        let s = a.panel().workspace(g, &a.lists(), &Widths::default(), Some(5), false, &shelf);
        let p = inspect(&s, &mut cache, true);
        for label in ["Earlier items", "More items", "Earlier pages", "More pages"] {
            let x = if label.ends_with("items") { m.px(48) } else { g.panel.x + m.px(44) };
            assert!(p.labels.iter().any(|(r, t, _)| t == label && r.x == x), "{label}");
        }
        let mut b = browser::Browser::default();
        b.position = Some(a.position.clone());
        let g = Geometry::new(m, m.px(320), m.px(232)).unwrap();
        let mut panel = a.panel();
        panel.status = "Saved locally";
        let export = b.export_scene(g, panel, false);
        let p = inspect(&export, &mut cache, true);
        let status = p.labels.iter().find(|(_, s, _)| s == "Saved locally").unwrap().0;
        let card = export.cells.iter().find(|c| matches!(c.nav, Some(Nav::ExportChoice { .. }))).unwrap().rect;
        assert_eq!((status.x, status.w), (card.x, card.w));
        assert_eq!(status.x + status.w, g.panel.x + m.px(228));
    }
}
