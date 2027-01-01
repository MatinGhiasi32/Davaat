//! A temporary screen layer. Written coordinates keep revealed lines fixed
//! through pan and zoom. Never change the strokes, images or background cache.
use super::*;

pub(crate) struct Study {
    divider: f64,
    spacing: f64,
    offset: f64,
    pub(crate) right: bool,
    pub(crate) keywords_right: Option<bool>,
    opened: std::collections::BTreeSet<i32>,
}

impl Study {
    pub(crate) fn new(paper: Look) -> Option<Self> {
        let guides = paper.paper_guides();
        Some(Self {
            divider: guides.divider_x_pt?,
            spacing: guides.spacing_pt?,
            offset: paper.rule_offset_pt(),
            // Start with the prompt visible, including the narrow Keywords column.
            right: !paper.start.right(),
            keywords_right: (paper.lines == Lines::Keywords).then_some(paper.start.right()),
            opened: Default::default(),
        })
    }

    pub(crate) fn cover(&mut self, right: bool) {
        self.right = right;
        self.opened.clear();
    }

    pub(crate) fn any_open(&self) -> bool { !self.opened.is_empty() }
    pub(crate) fn open(&self, line: i32) -> bool { self.opened.contains(&line) }

    pub(crate) fn toggle(&mut self, line: i32) {
        if !self.opened.remove(&line) { self.opened.insert(line); }
    }

    fn row(&self, pt: f64) -> i32 { ((pt - self.offset) / self.spacing).floor() as i32 }

    // Pixel centres and half-open bands, including the partial line above zero.
    pub(crate) fn line(&self, view: Viewport, y: f64) -> i32 {
        self.row(view.scroll_y_pt() + (y.floor() + 0.5) / view.scale())
    }

    // Never draw the prompt-side tail of an answer. Reveal whole items, not
    // fragments sliced between rules. Each side still ends at the divider.
    fn visible_side(&self, r: Rect) -> Option<bool> {
        let (x, y) = r.center();
        let right = f64::from(x) >= self.divider;
        let visible = right != self.right || if f64::from(r.h()) > 2. * self.spacing {
            let first = self.row(f64::from(r.y0));
            let end = ((f64::from(r.y1) - self.offset) / self.spacing).ceil() as i32;
            self.opened.range(first..end).next().is_some()
        } else { self.opened.contains(&self.row(y.into())) };
        visible.then_some(right)
    }

    /// Same checked work and allocation limits as an ordinary frame. This
    /// transient path never samples an old front or a cached picture layer.
    /// Leave the candidate in scratch until the usual publication decision.
    pub(crate) fn prepare(&self, renderer: &mut Renderer, width: u32, height: u32, view: Viewport,
        ink: &[&Stroke], rows: &GuideRows) -> Result<usize, Error> {
        let layout = Layout::checked(width, height)?;
        check_counts(ink, None, false)?;
        let plan = raster_plan(layout, view, ink.iter().map(|s| (*s, false)))?;
        let target = match &mut renderer.scratch {
            Some(frame) => { frame.resize(layout)?; frame }
            None => renderer.scratch.insert(Bitmap::new(layout)?),
        };
        target.paper_rgb = renderer.paper.paper;
        target.stroke_count = ink.len();
        target.ink_rows = GuideRows::default();
        let images = &renderer.images;
        let paper = renderer.paper;
        let mut rows = rows.clone();
        rows.paper_heading = renderer.paper_heading;
        let coverage = &mut renderer.coverage;
        match plan {
            RasterPlan::Native { budget, .. } => self.draw(target, coverage, paper, view, ink, images, &rows, budget),
            RasterPlan::Legacy(low, at) => {
                let mut small = Bitmap::new(low)?;
                let used = self.draw(&mut small, coverage, paper, at, ink, images, &GuideRows { paper_heading: rows.paper_heading, ..GuideRows::default() }, MAX_INK_WORK)?;
                target.expand_legacy(&small, view.scale() / BASE_PAGE_SCALE);
                let mut clear = GuideRows::default();
                for y in rows.iter() { if !target.ink_rows.contains(y) { clear.insert(y); } }
                target.page_ends(&clear);
                Ok(used)
            }
        }
    }

    fn draw(&self, target: &mut Bitmap, coverage: &mut Vec<CoverageWord>, paper: Look, view: Viewport,
        ink: &[&Stroke], images: &[PlacedImage], rows: &GuideRows, budget: usize) -> Result<usize, Error> {
        let layout = target.layout;
        let mut band = Band { layout, paper, rows: 0..layout.h as usize,
            bytes: &mut target.bytes, ink_rows: &mut target.ink_rows };
        let x = (self.divider - view.scroll_x_pt()) * view.scale();
        let half = (f64::from(RULE_WIDTH_PT) * view.scale()).max(1.0) / 2.0;
        let divider = pixels(x - half, x + half, layout.w);
        let side = |right| if right { divider.end..layout.w as usize } else { 0..divider.start };
        band.guides(view, rows);
        let cover = side(self.right);
        for (y, row) in band.bytes.chunks_exact_mut(layout.stride).enumerate() {
            if self.open(self.line(view, y as f64)) { continue; }
            for pixel in &mut row.as_chunks_mut::<4>().0[cover.clone()] {
                if *pixel == bgrx(paper.paper) { *pixel = bgrx(ROOM_GROUND); }
            }
        }
        for image in images {
            if let Some(right) = self.visible_side(image.rect) { band.image(view, image, side(right)); }
        }
        let mask = Renderer::mask(coverage, layout.bytes, ink.iter().any(|s| s.highlighter))?;
        mask.fill(CoverageWord::default());
        let mut work = budget;
        for marker in [true, false] {
            for (i, stroke) in ink.iter().filter(|s| s.highlighter == marker).enumerate() {
                let Some(right) = self.visible_side(nightink::model::ink_bounds(stroke)) else { continue };
                let span = side(right);
                if span.is_empty() { continue; }
                let coverage = marker.then_some((&mut mask[..], i + 1));
                band.stroke(view, stroke, coverage, &mut work,
                    |cols| cols.start.max(span.start)..cols.end.min(span.end))?;
            }
        }
        Ok(budget - work)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightink::model::WritingStart;

    fn pixel(r: &Renderer, x: usize, y: usize) -> [u8; 4] {
        let b = r.front().unwrap();
        let i = b.stride() * y + x * 4;
        b.bytes()[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn study_preserves_rules_divider_and_signed_rows_across_zoom_pan_and_side_changes() {
        for lines in [Lines::Blank, Lines::Ruled, Lines::Checklist, Lines::Grid, Lines::Dotted] {
            assert!(Study::new(Look { lines, ..Look::default() }).is_none());
        }
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            for lines in [Lines::Keywords, Lines::Columns] {
                let paper = Look { lines, start, spacing: 24., ..Look::default() };
                let mut r = Renderer { paper, ..Renderer::default() };
                let mut study = Study::new(paper).unwrap();
                assert_eq!(study.right, !start.right());
                study.toggle(-1);
                for dpi in [1_usize, 2] {
                    let view = Viewport::with_offset(dpi as f64, paper.paper_guides().divider_x_pt.unwrap() - 50., -24.).unwrap();
                    study.prepare(&mut r, (100 * dpi) as u32, (64 * dpi) as u32, view, &[], &GuideRows::default()).unwrap();
                    r.publish_prepared();
                    let (hidden, prompt) = if study.right { (80, 20) } else { (20, 80) };
                    assert_eq!(study.line(view, 0.), -1);
                    assert_eq!(pixel(&r, hidden * dpi, 12 * dpi), bgrx(PAGE));
                    assert_eq!(pixel(&r, hidden * dpi, 36 * dpi), bgrx([47, 44, 42]));
                    assert_eq!(pixel(&r, prompt * dpi, 36 * dpi), bgrx(PAGE));
                    assert_eq!(pixel(&r, hidden * dpi, 48 * dpi - 1), bgrx(SCREEN_RULE));
                    assert_eq!(pixel(&r, 50 * dpi, 36 * dpi), bgrx(SCREEN_MARGIN));
                }
                study.cover(!study.right);
                assert!(!study.any_open());
                let x = study.divider + if study.right { 10. } else { -110. };
                study.prepare(&mut r, 100, 40, Viewport::with_offset(1., x, -12.).unwrap(), &[], &GuideRows::default()).unwrap();
                r.publish_prepared();
                assert_eq!(pixel(&r, 50, 3), bgrx(ROOM_GROUND));
            }
        }
    }

    #[test]
    fn shifted_study_rows_include_the_partial_row_above_the_first_line() {
        let mut study = Study::new(Look { lines: Lines::Columns, spacing: 24., rule_offset: 13., ..Look::default() }).unwrap();
        let view = Viewport::new(1., 0.).unwrap();
        assert_eq!(study.line(view, 12.), -1);
        assert_eq!(study.line(view, 13.), 0);
        study.toggle(1);
        assert_eq!(study.visible_side(Rect::new((400., -20.), (410., 37.))), None);
        assert_eq!(study.visible_side(Rect::new((400., -20.), (410., 38.))), Some(true));
    }

    #[test]
    fn study_counts_hidden_ink_and_keeps_the_covered_front_on_refusal() {
        let paper = Look { lines: Lines::Columns, spacing: 24., ..Look::default() };
        let mut study = Study::new(paper).unwrap();
        study.cover(false);
        let mark = |n| Stroke {
            width_pt: 130., color: [210, 170, 140], highlighter: true,
            samples: vec![Sample { x: 80., y: 100., p: 0.5 }; n],
        };
        let allowed = mark(600);
        let severe = mark(MAX_DRAFT_SAMPLES);
        for ratio in [1., 2.] {
            let view = Viewport::new(BASE_PAGE_SCALE * ratio, 0.).unwrap();
            let (w, h) = ((576. * ratio) as u32, (720. * ratio) as u32);
            let rows = GuideRows::default();
            let mut r = Renderer { paper, ..Renderer::default() };
            r.render(w, h, view, &[&allowed], None).unwrap();
            let ordinary = r.front().unwrap().bytes.clone();
            study.prepare(&mut r, w, h, view, &[&allowed], &rows).unwrap();
            r.publish_prepared();
            let covered = r.front().unwrap().bytes.clone();
            assert_ne!(ordinary, covered);
            // Neither the cover nor a failed candidate discounts committed work.
            assert_eq!(check_committed_frame(w, h, view, &[&severe]), Err(Error::WorkLimit));
            assert_eq!(study.prepare(&mut r, w, h, view, &[&severe], &rows), Err(Error::WorkLimit));
            assert_eq!(r.front().unwrap().bytes(), covered);
            let too_many = vec![&allowed; MAX_VISIBLE_STROKES + 1];
            assert_eq!(study.prepare(&mut r, w, h, view, &too_many, &rows), Err(Error::SampleLimit));
            assert_eq!(r.front().unwrap().bytes(), covered);
            r.render(w, h, view, &[&allowed], None).unwrap();
            assert_eq!(r.front().unwrap().bytes(), ordinary);
        }
    }

    #[test]
    fn study_uses_whole_items_not_sliced_answers_or_an_old_picture_layer() {
        let paper = Look { lines: Lines::Keywords, spacing: 24., ..Look::default() };
        let mut r = Renderer { paper, ..Renderer::default() };
        let view = Viewport::new(1., 0.).unwrap();
        let mut dib = vec![0_u8; 40];
        dib[0] = 40;
        dib[4] = 1;
        dib[8] = 1;
        dib[12] = 1;
        dib[14] = 32;
        dib.extend([30, 60, 90, 0]);
        r.images.push(PlacedImage { id: 7, asset: 1, z: 9, rect: Rect::new((138., 60.), (208., 70.)),
            picture: nightink::image_asset::parse_dib(&dib).unwrap().into() });
        let pen = |x, y, end_x, end_y, highlighter| Stroke {
            width_pt: 5., color: [210, 170, 140], highlighter,
            samples: vec![Sample { x, y, p: 1. }, Sample { x: end_x, y: end_y, p: 1. }],
        };
        let answer = pen(118., 12., 190., 12., false);
        let prompt = pen(100., 36., 170., 36., true);
        let tall = pen(180., 5., 180., 85., false);
        let crossing = pen(204., 19., 204., 30., false);
        let ink = [&answer, &prompt, &tall, &crossing];
        r.render(220, 96, view, &ink, None).unwrap();
        let ordinary = r.front().unwrap().bytes.clone();
        let ink_color = pixel(&r, 180, 79);
        let picture = pixel(&r, 175, 66);
        let mut study = Study::new(paper).unwrap();
        let draw = |r: &mut Renderer, study: &Study| {
            study.prepare(r, 220, 96, view, &ink, &GuideRows::default()).unwrap();
            r.publish_prepared();
            assert!(r.front().unwrap().scroll.is_none());
        };
        draw(&mut r, &study);
        assert_eq!(pixel(&r, 129, 12), bgrx(PAGE)); // answer tail cannot leak left
        assert_ne!(pixel(&r, 129, 36), bgrx(PAGE));
        assert_eq!(pixel(&r, 142, 66), bgrx(PAGE));
        for (x, y) in [(176, 12), (164, 36), (175, 66), (180, 79)] {
            assert_eq!(pixel(&r, x, y), bgrx(ROOM_GROUND));
        }
        study.toggle(0);
        draw(&mut r, &study);
        assert_eq!(pixel(&r, 129, 12), bgrx(PAGE)); // divider remains a hard clip
        assert_eq!(pixel(&r, 176, 12), ink_color);
        assert_eq!(pixel(&r, 180, 79), ink_color); // tall item, any touched row
        assert_eq!(pixel(&r, 204, 21), bgrx(PAGE)); // short item belongs to row 1
        study.toggle(0);
        study.toggle(1);
        study.toggle(2);
        draw(&mut r, &study);
        assert_eq!(pixel(&r, 204, 21), ink_color); // no horizontal slicing at y=24
        assert_eq!(pixel(&r, 175, 66), picture);
        assert_eq!(pixel(&r, 142, 66), bgrx(PAGE));
        assert_eq!(pixel(&r, 164, 36), bgrx(PAGE)); // prompt tail clipped even on open row
        let before = r.front().unwrap().bytes.clone();
        assert_eq!(study.prepare(&mut r, MAX_DIMENSION + 1, 96, view, &ink, &GuideRows::default()), Err(Error::SizeLimit));
        assert_eq!(r.front().unwrap().bytes(), before);
        r.render(220, 96, view, &ink, None).unwrap();
        assert_eq!(r.front().unwrap().bytes(), ordinary);
    }
}
