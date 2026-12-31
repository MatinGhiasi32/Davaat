//! The same owner operations on bounded paper and in every quadrant of Infinite paper.
use super::*;
use crate::demo_view::Selection;
use crate::model::{ShapeForm, Xform};
use crate::page_edit::{PageEdit, text::{ChangeBox, Editor as Text}};
use PageEdit::{DrawShape, Duplicate, Paste, Remember, Transform};

fn apply(e: &mut Editor, edit: PageEdit) -> Vec<Id> {
    e.page_edit(edit, 10, |_| true).unwrap().1
}
fn items(e: &Editor) -> Vec<Arc<Item>> {
    let mut items: Vec<_> = e.loaded_current_page().unwrap().items.values().cloned().collect();
    items.sort_by_key(|i| i.id);
    items
}
fn replay(e: &mut Editor, edit: PageEdit) -> Vec<Id> {
    let before = items(e);
    let ids = apply(e, edit);
    let after = items(e);
    assert_ne!(before, after);
    assert!(e.undo(11).unwrap());
    assert_eq!(items(e), before);
    assert!(e.redo(12).unwrap());
    assert_eq!(items(e), after);
    ids
}
fn add_group(e: &mut Editor, x: f32, y: f32) -> (Vec<Id>, Id) {
    let line = |x, end| Stroke { color: [3,5,7], highlighter: true, width_pt: 2.,
        samples: vec![Sample { x, y, p: 0.5 }, Sample { x: end, y, p: 0.5 }] };
    let form = ShapeForm { kind: 0, dashed: false, start: (x,y), end: (x+50.,y), control: (0.5,0.5) };
    let replace = replay(e, DrawShape { replace: vec![], form, strokes: vec![line(x,x+50.)] });
    let form = ShapeForm { kind: 1, dashed: true, end: (x+60.,y), ..form };
    let mut ids = replay(e, DrawShape { replace, form, strokes: vec![line(x,x+20.),line(x+40.,x+60.)] });
    let view = Rect::new((x,y+8.),(x+64.,y+56.));
    let mut dib = vec![0u8; 40];
    dib[0] = 40; dib[4] = 32; dib[8] = 24; dib[12] = 1; dib[14] = 32;
    dib.resize(40 + 32*24*4, 192);
    assert!(e.paste(crate::image_asset::parse_dib(&dib).unwrap().into(), view, 1., 12).unwrap());
    let image = items(e).pop().unwrap();
    assert!(view.contains(&image.bounds));
    assert!(matches!(image.body, Body::Image { .. }));
    ids.push(image.id);
    let mut doc = Text::default();
    assert!(doc.paste_plain("Signed فارسی"));
    let bounds = Rect::new((x,y+70.),(x+120.,y+112.));
    let add = ChangeBox { doc: doc.doc, bounds, before: None };
    let id = replay(e, PageEdit::Text(add))[0];
    (ids, id)
}

#[test]
fn limits38_placements_moves_resize_duplicate_paste_undo_and_reopen() {
    for (style, x, y) in [
        ("canvas=infinite", -8000., -4000.), ("dir=rtl;canvas=infinite", 3073., 250.),
        ("canvas=infinite", -999990., -999990.), ("canvas=infinite", 999820., 999830.),
        ("dir=ltr", 1., 1.), ("dir=rtl", 2890., 999830.),
    ] {
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        e.change_paper(1, |p| *p = PageStyle::decode(style)).unwrap();
        let side = e.paper().unwrap().look().start;
        let limits = side.item_bounds((0., 0.));
        let (ids, text) = add_group(&mut e, x, y);
        let selected = |e: &Editor| Selection::from_ids(e.loaded_current_page().unwrap(), ids.clone()).unwrap();
        let b = selected(&e).bounds;
        let by = selected(&e).drag_with_limits(&[b.center(), (b.center().0+6., b.center().1+8.)], 1., limits).unwrap();
        assert_eq!(by, Xform::shift(6., 8.));
        replay(&mut e, Transform { ids: ids.clone(), by });
        let b = selected(&e).outline(1.);
        let by = selected(&e).drag_with_limits(&[(b.x1,b.y1), (b.x1+20.,b.y1+16.)], 1., limits).unwrap();
        assert!(by.sx > 1.);
        replay(&mut e, Transform { ids: ids.clone(), by });
        let dup = replay(&mut e, Duplicate { ids: ids.clone(), dx: 12., dy: 12. });
        assert_eq!(dup.len(), 3);
        let original = e.loaded_current_page().unwrap().items[&text].clone();
        let mut change = ChangeBox { doc: crate::page_edit::text::Document::read(&original).unwrap(),
            before: Some(original), bounds: Rect::new((x+4.,y+72.),(x+142.,y+128.)) };
        replay(&mut e, PageEdit::Text(change.clone()));
        change.before = None;
        change.bounds = Xform::shift(18.,18.).rect(change.bounds);
        replay(&mut e, PageEdit::Text(change));
        let b = selected(&e).bounds;
        apply(&mut e, Remember { ids });
        let shift = Selection::paste_on(b, Rect::new((x,y),(x+148.,y+142.)), side).unwrap();
        assert_eq!(replay(&mut e, Paste { dx: shift.dx as f32, dy: shift.dy as f32 }).len(), 3);
        let expected = items(&e);
        assert!(expected.iter().all(|i| limits.contains(&i.bounds)), "{style}, {x}, {y}");
        if side.infinite() {
            let span = expected.iter().fold(Rect::EMPTY, |r,i| r.union(&i.bounds));
            e.change_paper(20, |p| p.setup(Some(!side.right()), 600., Some((span.x0.into(),span.x1.into())))).unwrap();
            let page = e.loaded_current_page().unwrap();
            let (left, top) = page.scroll_min();
            assert!(left <= span.x0.into() && top <= span.y0.into());
            assert!(e.paper().unwrap().look().start.paper_width() >= span.x1.into());
            assert_eq!(items(&e), expected);
        }
        assert!(closed(e).clean());
        let e = Editor::open(&t.file(), 21).unwrap();
        assert_eq!(items(&e), expected);
        assert!(closed(e).clean());
    }
}

#[test]
fn limits38_far_groups_paste_whole_on_both_sides_or_not_at_all() {
    for (x, y, right) in [(-999990., -999990., false), (999800.,999800.,true)] {
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let src = e.page_id().unwrap();
        e.change_paper(1, |p| p.setup(None, 400., None)).unwrap();
        let (ids, _) = add_group(&mut e, x,y);
        let source = items(&e);
        let b = Selection::from_ids(e.loaded_current_page().unwrap(), ids.clone()).unwrap().bounds;
        apply(&mut e, Remember { ids: ids.clone() });
        e.apply_library_action(LibraryAction::NewPage, 20).unwrap();
        e.change_paper(21, |p| p.setup(Some(right), 500., None)).unwrap();
        let start = e.paper().unwrap().look().start;
        assert!(!start.infinite());
        let v = if right { Rect::new((3050.,0.),(3100.,48.)) } else { Rect::new((0.,0.),(20.,48.)) };
        let by = Selection::paste_on(b,v,start).unwrap();
        let copies = replay(&mut e, Paste { dx: by.dx as f32, dy: by.dy as f32 });
        let dest = e.loaded_current_page().unwrap();
        assert_eq!(copies.len(), ids.len());
        for (original, copy) in ids.iter().zip(copies) {
            let original = source.iter().find(|i| i.id == *original).unwrap();
            let copy = &dest.items[&copy];
            assert_eq!(copy.bounds, by.rect(original.bounds));
            assert!(start.item_bounds((0.,0.)).contains(&copy.bounds));
        }
        let wide = Rect::new((-999990., y),(-995000., y+10.));
        assert!(Selection::paste_on(wide,v,start).is_none());
        let before = items(&e);
        assert_eq!(e.page_edit(Paste { dx: 0., dy: 0. }, 30, |_| true), Err(EditError::InvalidInk));
        assert_eq!(items(&e), before);
        e.select_page(src, 40).unwrap();
        assert_eq!(items(&e), source);
        assert!(closed(e).clean());
    }
}

#[test]
fn limits38_far_rounding_never_pushes_a_picture_or_a_rebuilt_radius_past_an_edge() {
    let area = PageStyle::decode("canvas=infinite").look().start.item_bounds((0.,0.));
    let b = Rect::new((-1000000.,-1000000.),(-999928.,-999928.));
    let s = Selection { ids: vec![1], bounds: b, has_picture: true };
    for distance in [4.,7.,100.,120.,350.] {
        let p = b.x1 + 12.;
        let by = s.drag_with_limits(&[(p,p),(p+distance,p+distance)],1.,area).unwrap();
        assert!(area.contains(&by.rect(b)));
    }
    // The source radius of 0.08 rounds down to 0.0625 in each far index box.
    for x in [-999990., 999900.] {
        let source = Item::ink(1,1,Stroke { width_pt: 0.16, highlighter:true, color:[3;3], samples:vec![
            Sample { x, y:x, p:0.5 }, Sample { x:x+64., y:x+64., p:0.5 },
        ] });
        for view in [Rect::new((0.,0.),(20.,20.)),Rect::new((3052.,0.),(3072.,20.))] {
            let by = Selection::paste_shift(source.bounds,view).unwrap();
            let landed = source.transformed(by);
            assert!(crate::model::WritingStart::LEFT.item_bounds((0.,0.)).contains(&landed.bounds));
            let points = &landed.stroke().unwrap().samples;
            assert_eq!((points[1].x-points[0].x,points[1].y-points[0].y),(64.,64.));
        }
    }
}

#[test]
fn review38_room_preserves_whole_boxes_with_ink_and_picture_through_history_and_reopen() {
    use crate::page_edit::Room;
    let t = Dir::new();
    let mut e = Editor::open(&t.file(), 0).unwrap();
    e.set_lines(Lines::Blank, 1).unwrap();
    add_group(&mut e, 10., 125.); // ink, picture and one text box below the cut
    for y in [10., 70., 80., 90.] {
        let mut text = Text::default();
        text.doc.right = true;
        assert!(text.paste_plain("۱۲۳ فارسی Test"));
        let bounds = Rect::new((200.,y), (400.,y+40.));
        apply(&mut e, PageEdit::Text(ChangeBox { doc: text.doc, bounds, before: None }));
    }
    let before = items(&e);
    let room = Room::pull(*e.paper().unwrap().look(), 100., 124., 1.);
    replay(&mut e, PageEdit::Room(room));
    let moved = items(&e);
    for (a,b) in before.iter().zip(&moved) {
        let shift = if a.bounds.y0 >= 90. { 24. } else { 0. }; // midpoint on cut stays
        assert_eq!(b.bounds, Xform::shift(0., shift).rect(a.bounds));
        if matches!(a.body, Body::Unknown { .. }) { assert_eq!(a.body, b.body); }
    }
    assert!(closed(e).clean());
    let e = Editor::open(&t.file(), 30).unwrap();
    assert_eq!(items(&e), moved);
    assert!(closed(e).clean());
}

#[test]
fn review38_plain_moves_keep_both_coordinate_bits() {
    let coords = [-1_000_000., -900_001.0625, -0.00390625, -0., 0., f32::MIN_POSITIVE,
        0.1, 0.00390625, 1.0625, 65_535.99609375, 300_000.125, 900_000., 1_000_000.];
    for x in coords {
        for dx in coords {
            let (a,b) = Xform::shift(dx, -dx).point(x, -x);
            assert_eq!(a.to_bits(), (x * 1. + dx).to_bits());
            assert_eq!(b.to_bits(), (-x * 1. + -dx).to_bits());
        }
    }
}

#[test]
fn review38_far_resize_keeps_fixed_corner_and_visible_bounds() {
    let limits = PageStyle::decode("canvas=infinite").look().start.item_bounds((0.,0.));
    for lo in [-999004.8125, 999004.8125, -1_000_000., 999280., 999928.] {
        let b = Rect::new((lo,lo),(lo+72.,lo+72.));
        let s = Selection { ids: vec![1], bounds: b, has_picture: true };
        let p = b.x1 + 12.;
        for distance in [4., 77., 120., 350., 720.] {
            let by = s.drag_with_limits(&[(p,p),(p+distance,p+distance)],1.,limits).unwrap();
            let preview = by.rect(b);
            assert!(limits.contains(&preview), "{b:?} {by:?} {preview:?}");
            assert_eq!((preview.x0,preview.y0),(lo,lo));
            let picture = Item::image(1,1,1,b).transformed(by);
            assert_eq!(picture.bounds,preview);
        }
    }
}

#[test]
fn review38_enlarged_line_keeps_its_midpoint_preview_and_editable_form() {
    use crate::model::ShapePart;
    for far in [900_000., -900_000., 300_000., -300_000.] {
        for vertical in [false,true] {
            let t = Dir::new();
            let mut e = Editor::open(&t.file(),0).unwrap();
            e.change_paper(1, |p| p.setup(None,400.,None)).unwrap();
            let xy = |x,y| if vertical { (y,x) } else { (x,y) };
            let pts = [xy(far,100.), xy(far+1.0625,103.), xy(far+2.125,106.)];
            let form = ShapeForm { kind: 0, dashed: false, start: pts[0], end: pts[2], control: (0.5,0.5) };
            let ink = |points: &[(f32,f32)]| Stroke { color: [3,5,7], highlighter: true, width_pt: 2.,
                samples: points.iter().map(|&(x,y)| Sample { x,y,p:0.5 }).collect() };
            let mut ids = apply(&mut e, DrawShape { replace: vec![], form, strokes: vec![ink(&pts)] });
            let id = ids[0];
            let other = e.reserve_contact(2, 12).unwrap();
            e.accept_with_form(other,ink(&[xy(far+5.,108.)]),13,None).unwrap();
            e.flush(14);
            ids.push(other.id());
            let select = |e: &Editor| Selection::from_ids(e.loaded_current_page().unwrap(),ids.clone()).unwrap();
            let selection = select(&e);
            let h = selection.outline(1.);
            let limits = e.paper().unwrap().look().start.item_bounds((0.,0.));
            let by = selection.drag_with_limits(&[(h.x1,h.y1),(h.x1+128.,h.y1+128.)],1.,limits).unwrap();
            assert_eq!((by.sx,by.sy),(10.,10.));
            let preview = by.rect(selection.bounds);
            replay(&mut e, Transform { ids: ids.clone(), by });
            assert_eq!(select(&e).bounds,preview);
            let saved = items(&e);
            assert!(closed(e).clean());
            let mut e = Editor::open(&t.file(),20).unwrap();
            assert_eq!(items(&e), saved);
            let row = &e.loaded_current_page().unwrap().items[&id];
            let (part, stroke) = ShapePart::complete(std::iter::once(row.as_ref())).unwrap();
            let points: Vec<_> = stroke.samples.iter().map(|q| (q.x,q.y)).collect();
            assert_eq!(part.form.start,points[0]);
            assert_eq!(part.form.end,points[2]);
            for i in 0..3 {
                assert_eq!(points[i],by.point(pts[i].0,pts[i].1));
            }
            let (a,m,b) = (points[0],points[1],points[2]);
            assert_eq!((m.0-a.0,m.1-a.1),(b.0-m.0,b.1-m.1), "{points:?}");
            assert_eq!((b.0-a.0,b.1-a.1),xy(21.25,60.));
            let mut adjusted = part.form;
            adjusted.end.1 += 10.;
            let mut changed = stroke.clone();
            changed.samples.last_mut().unwrap().y += 10.;
            assert_eq!(apply(&mut e, DrawShape { replace: vec![id], form: adjusted, strokes: vec![changed] }).len(),1);
            assert!(closed(e).clean());
        }
    }
}
