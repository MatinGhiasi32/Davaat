//! Model the paint DC's damage clip with opaque stand-ins for glyphs. Count
//! writes to the actual destination, not just the final state of the frame.
use super::*;
use crate::demo_ui::{Box2, painter::{Align, Cache, Rgb, Surface}};

struct Pixels { clip: Box2, rgb: Vec<Rgb>, writes: usize }
impl Pixels {
    fn new(clip: Box2) -> Self {
        Self { clip, rgb: vec![[255, 0, 255]; (clip.w * clip.h) as usize], writes: 0 }
    }
    fn write(&mut self, r: Box2, source: impl Fn(usize) -> Rgb) {
        let c = self.clip;
        let x0 = r.x.max(c.x);
        let x1 = (r.x + r.w).min(c.x + c.w);
        let y0 = r.y.max(c.y);
        let y1 = (r.y + r.h).min(c.y + c.h);
        if x0 >= x1 || y0 >= y1 { return; }
        self.writes += 1;
        for y in y0..y1 {
            for x in x0..x1 {
                self.rgb[((y - c.y) * c.w + x - c.x) as usize] = source(((y - r.y) * r.w + x - r.x) as usize);
            }
        }
    }
}
impl Surface for Pixels {
    fn fill(&mut self, r: Box2, c: Rgb) -> Result<(), ()> { self.write(r, |_| c); Ok(()) }
    fn patch(&mut self, r: Box2, b: &[u8]) -> Result<(), ()> {
        self.write(r, |i| [b[4*i+2], b[4*i+1], b[4*i]]);
        Ok(())
    }
    fn label(&mut self, r: Box2, text: &str, c: Rgb, _: i32, _: i32, a: Align) -> Result<(), ()> {
        let w = (8 * text.chars().count() as i32).min(r.w);
        self.fill(Box2 { x: if a.rtl(text) { r.x + r.w - w } else { r.x }, w, ..r }, c)
    }
}

fn assert_one_copy(scene: &Chrome, clip: Box2) {
    let mut cache = Cache::default();
    let mut expected = Pixels::new(clip);
    scene.draw(&mut expected, &mut cache).unwrap();
    assert!(expected.writes > 1, "fixture must paint over a background");
    let screen = std::cell::RefCell::new(Pixels::new(clip));
    scene.present_layers(clip, |r| Ok(Pixels::new(r)), |_, canvas, layer| {
        assert!(!canvas);
        match layer {
            None => scene.draw(&mut *screen.borrow_mut(), &mut cache),
            Some(out) => scene.draw(out, &mut cache),
        }
    }, |r, layer| {
        assert_eq!(r, clip);
        screen.borrow_mut().write(r, |i| layer.rgb[i]);
        Ok(())
    }).unwrap();
    let screen = screen.into_inner();
    assert!(screen.rgb == expected.rgb, "incomplete paint at {clip:?}");
    assert_eq!(screen.writes, 1, "intermediate writes at {clip:?}");
}

#[test]
fn name_fields_present_text_and_caret_together() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Shelf);
    for kind in [None, Some(Notebook), Some(Section), Some(Page)] {
        if let Some(k) = kind {
            d.dots(k);
            d.choose(Act::Rename);
        } else { d.choose(Act::NewBook); }
        type_name(&mut d);
        d.choose(d.browser.dismissal().unwrap());
    }
    let mut compact = Desk::new(d.life, 420);
    for kind in [Notebook, Section, Page] {
        compact.browser.form(crate::demo_ui::FormKind::New(kind, None), "");
        type_name(&mut compact);
        compact.browser.leave_form();
    }
    quit(life, owner);
}

fn type_name(d: &mut Desk<'_>) {
    let mut old = d.scene();
    for key in "Xش".encode_utf16().chain([8]) {
        assert!(d.browser.form.as_mut().unwrap().edit_name(key, true));
        let next = d.scene();
        let clips = old.repairs(&next, None, None).unwrap();
        assert!(!clips.is_empty());
        for r in clips {
            assert!(r.w <= 224 && r.h <= 40, "repainted more than the field or Done: {r:?}");
            assert_one_copy(&next, r);
        }
        old = next;
    }
}

#[test]
fn moving_card_never_presents_a_blank_lane() {
    moved_cards(false);
}

#[test]
fn moving_card_within_a_slot_repairs_only_its_sweep() {
    moved_cards(true);
}

fn moved_cards(check_bounds: bool) {
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let page = e.page_id().unwrap();
    let parent = |id| e.nodes().find(|r| r.id == id).unwrap().parent.unwrap();
    let section = parent(page);
    let book = parent(section);
    blank(&mut e, Page, Some(section), "Second");
    blank(&mut e, Section, Some(book), "Other");
    blank(&mut e, Notebook, None, "Another");
    e.select_page(page, 4).unwrap();
    close_editor(e);
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    for (id, tabs) in [(page, false), (section, true), (section, false), (book, false)] {
        if !tabs && id != page && !d.browser.shelf.open { d.choose(Act::Shelf); }
        let mut s = d.scene();
        let index = if tabs { tab(&s, id) } else { held_row(&s, id) };
        let r = s.cells[index].rect;
        let x = r.x + 12;
        let y = r.y + 20;
        let hit = d.browser.control_hit(&s, index, PaintTag { generation: 1, raster: 2 }).unwrap();
        let mut h = crate::demo_ui::hold::RowHold::default();
        h.begin(&d.browser, &s, hit, None, (x.into(), y.into()), 1000);
        for delta in [10, 12] {
            let point = if tabs { (x + delta, y) } else { (x, y + delta) };
            assert_eq!(h.track(&d.browser, &s, hit.tag, None, (point.0.into(), point.1.into()), 1600), Some(Some(hit)));
            assert!(h.tick(&mut d.browser, Some(&s), true, |_| false, 1600));
            let mut next = d.scene();
            h.decorate(&d.browser, &mut next, hit.tag);
            let clips = s.repairs(&next, None, None).unwrap();
            assert_eq!(clips.len(), 1);
            if check_bounds && delta == 12 {
                let previous = s.cells.last().unwrap().rect;
                let expected = if tabs { Box2 { w: previous.w + 2, ..previous } }
                    else { Box2 { h: previous.h + 2, ..previous } };
                assert_eq!(clips, [expected]);
            }
            if !check_bounds { assert_one_copy(&next, clips[0]); }
            s = next;
        }
    }
    quit(life, owner);
}

#[test]
fn tab_editor_buffers_the_popup_with_paper_but_plain_ink_is_direct() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    let plain = d.scene();
    let g = plain.geometry;
    let mut direct = 0;
    plain.present_layers(g.canvas, |_| panic!("ordinary ink must not allocate"), |r, paper, layer: Option<&mut ()>| {
        assert_eq!(r, g.canvas);
        assert!(paper && layer.is_none());
        direct += 1;
        Ok(())
    }, |_, _| panic!("unexpected second copy")).unwrap();
    assert_eq!(direct, 1);
    let row = d.browser.lists.rows(Section).unwrap().snapshot.rows[0].clone();
    d.browser.route_at(g, Act::EditSection(row), false, None);
    let old = d.scene();
    assert!(d.browser.form.as_mut().unwrap().edit_name('ش' as u16, true));
    let next = d.scene();
    let clips = old.repairs(&next, None, None).unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].h, 44);
    assert_one_copy(&next, clips[0]);
    let popup = next.tab_popup().unwrap();
    let mut writes = 0;
    next.present_layers(popup, |r| Ok(Pixels::new(r)), |r, paper, layer| {
        assert!(paper);
        let out = layer.expect("popup would expose bare paper");
        out.fill(r, [0; 3])?;
        next.draw(out, &mut Cache::default())
    }, |r, layer| {
        assert_eq!(r, popup);
        assert!(layer.writes > 2);
        writes += 1;
        Ok(())
    }).unwrap();
    assert_eq!(writes, 1);
    assert!(next.present_layers(clips[0], |_| Ok(()), |_, _, _| Err(()),
        |_, _| panic!("published an incomplete layer")).is_err());
    assert!(next.present_layers(clips[0], |_| Ok(()), |_, _, _| Ok(()), |_, _| Err(())).is_err());
    quit(life, owner);
}

// The text and selection fixtures build the actual control rows. Check the
// canvas part alone: a header-only draw must not be needed to see the menu.
impl Chrome {
    pub(crate) fn check_menu_layer_and_close(&mut self) {
        let clip = self.menu_rect().unwrap();
        let mut screen = Pixels::new(clip);
        let paper = [5, 6, 7];
        self.present_layers(clip, |r| Ok(Pixels::new(r)), |r, canvas, layer| {
            assert!(canvas);
            let layer = layer.expect("menu cannot be painted directly");
            layer.fill(r, paper)?;
            self.draw(layer, &mut Cache::default())
        }, |r, layer| {
            assert_eq!(r, clip);
            screen.write(r, |i| layer.rgb[i]);
            Ok(())
        }).unwrap();
        assert_eq!(screen.writes, 1);
        let mut expected = Pixels::new(clip);
        expected.fill(clip, paper).unwrap();
        self.draw(&mut expected, &mut Cache::default()).unwrap();
        assert!(screen.rgb == expected.rgb && expected.writes > 2);
        for cell in self.cells_over(self.geometry.canvas).filter(|c| c.action.is_some()) {
            let r = cell.rect;
            let at = ((r.y - clip.y + r.h / 2) * clip.w + r.x - clip.x + r.w / 2) as usize;
            assert_ne!(screen.rgb[at], paper, "{}", cell.text);
        }
        self.hide_selection_menu();
        self.present_layers(clip, |_| panic!("paper must stay direct"), |r, canvas, layer: Option<&mut ()>| {
            assert!(canvas && layer.is_none());
            screen.fill(r, paper)
        }, |_, _| panic!("unexpected copy")).unwrap();
        assert!(screen.rgb.iter().all(|p| *p == paper));
    }
}

#[test]
fn page_controls_stay_off_paper_and_unframed_messages_still_get_a_layer() {
    use crate::demo_ui::Status;
    use crate::picture::Source;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Toolbar(Tab::Page));
    d.browser.status = Status::Warning("Check the destination");
    let mut page = d.scene();
    let g = page.geometry;
    for action in [Act::Picture(Source::Gallery), Act::Picture(Source::Camera), Act::TextBox, Act::PageSetup] {
        let cell = page.cells.iter().find(|c| c.action.as_ref() == Some(&action)).unwrap();
        assert!(cell.rect.y + cell.rect.h <= g.canvas.y);
        assert_one_copy(&page, cell.rect);
    }
    assert!(page.cells_over(g.canvas).next().is_none());
    d.browser.camera_since = Some(std::time::SystemTime::UNIX_EPOCH);
    let latest = d.scene();
    let photo = latest.cells.iter().find(|c| matches!(c.action, Some(Act::Picture(Source::Latest(_))))).unwrap();
    assert_one_copy(&latest, photo.rect);
    d.choose(Act::PageSetup);
    let setup = d.scene();
    assert!(setup.cells_over(setup.geometry.canvas).next().is_none());
    for label in ["Left to right", "Right to left", "Infinite"] {
        let r = setup.cells.iter().find(|c| c.text == label).unwrap().rect;
        assert_one_copy(&setup, r);
    }
    // Move a passive warning onto the paper to exercise a non-menu overlay.
    let r = Box2 { x: g.canvas.x + 10, y: g.canvas.y + 10, w: 240, h: 44 };
    let index = page.cells.iter().position(|c| c.text == "Check the destination").unwrap();
    page.cells[index].rect = r;
    assert!(page.menu_rect().is_none() && page.tab_popup().is_none());
    assert!(page.repairs(&latest, None, None).is_none());
    let mut copies = 0;
    page.present_layers(r, |r| Ok(Pixels::new(r)), |_, canvas, layer| {
        assert!(canvas);
        page.draw(layer.unwrap(), &mut Cache::default())
    }, |_, layer| { assert!(layer.writes > 0); copies += 1; Ok(()) }).unwrap();
    assert_eq!(copies, 1);
    quit(life, owner);
}
