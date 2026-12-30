//! Transient paper only. A room pull is never preview ink, a scroll source,
//! or a new committed frame. Paint its ground *under* pictures and writing.
use super::*;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
use nightink::page_edit::Room;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Ground {
    band: Range<usize>,
    edges: [Range<usize>; 2],
    color: [u8; 3],
}

impl Ground {
    pub(super) fn scaled(&self, ratio: f64, height: u32) -> Self {
        let fit = |r: Range<usize>| pixels(r.start as f64 / ratio, r.end as f64 / ratio, height);
        Self { band: fit(self.band.clone()), edges: self.edges.clone().map(fit), color: self.color }
    }

    pub(super) fn paint(&self, target: &mut Band<'_>) {
        let mut fill = |rows: &Range<usize>, color| {
            for y in rows.start.max(target.rows.start)..rows.end.min(target.rows.end) {
                let offset = (y - target.rows.start) * target.layout.stride;
                target.bytes[offset..offset + target.layout.stride].as_chunks_mut::<4>().0.fill(bgrx(color));
            }
        };
        fill(&self.band, ROOM_GROUND);
        for edge in &self.edges { fill(edge, self.color); }
    }
}

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
impl Renderer {
    pub(crate) fn render_room(&mut self, width: u32, height: u32, view: Viewport, ink: &[&Stroke],
        rows: &GuideRows, room: Room, px_per_dip: f64,
    ) -> Result<(), Error> {
        let first = view.guide_y(f64::from(room.at()));
        let end = first + f64::from(room.distance()) * view.scale();
        let mut ground = rows.clone();
        let band = pixels(first.min(end), first.max(end), height);
        let half = 0.75 * px_per_dip;
        ground.room = Some(Ground {
            band: band.clone(),
            edges: [first, end].map(|edge| pixels(edge - half, edge + half, height)),
            color: crate::demo_ui::painter::TEXT,
        });
        self.render_with_rows(width, height, view, ink, None, &ground)?;
        let b = self.front.as_mut().expect("published complete raster");
        b.scroll = None;
        if band.len() as f64 >= 32. * px_per_dip {
            b.room_label = room.lines().map(|n| ((band.start + band.len() / 2) as i32, n));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightink::model::WritingStart;

    #[test]
    fn room_band_replaces_rules_not_ink_and_does_not_leak_into_the_next_frame() {
        for px in [1., 2.] {
            let paper = Look { lines: Lines::Grid, spacing: 24., start: WritingStart::RIGHT, ..Look::default() };
            let mut r = Renderer { paper, ..Renderer::default() };
            let view = Viewport::new(px, 0.).unwrap();
            let mark = Stroke { color: [219, 112, 220], highlighter: false, width_pt: 5.,
                samples: vec![Sample { x: 8., y: 8., p: 0.5 }, Sample { x: 8., y: 90., p: 0.5 }] };
            let pixel = |r: &Renderer, x: usize, y: usize| {
                let b = r.front().unwrap();
                let i = (y * b.stride() + x * 4) * px as usize;
                <[u8; 4]>::try_from(&b.bytes[i..i+4]).unwrap()
            };
            r.render(256, 256, view, &[&mark], None).unwrap();
            let plain = r.front().unwrap().bytes.clone();
            let ink = pixel(&r, 8, 48);
            assert_ne!(ink, bgrx(PAGE));
            for (a, b, count) in [(12., 84., 3), (84., 12., -3)] {
                let room = Room::pull(paper, a, b, 1.);
                r.render_room(256, 256, view, &[&mark], &GuideRows::default(), room, px).unwrap();
                assert_eq!(r.front().unwrap().room_label, Some((48 * px as i32, count)));
                for y in [12, 48, 84] { assert_eq!(pixel(&r, 8, y), ink); }
                assert_eq!(pixel(&r, 24, 48), bgrx(ROOM_GROUND));
                assert_eq!(pixel(&r, 2, 12), bgrx(crate::demo_ui::painter::TEXT));
                assert_eq!(pixel(&r, 110, 84), bgrx(crate::demo_ui::painter::TEXT));
                assert!(r.front().unwrap().scroll.is_none());
            }
            for (lines, end) in [(Lines::Blank, 84.), (Lines::Grid, 36.), (Lines::Grid, 12.)] {
                let room = Room::pull(Look { lines, ..paper }, 12., end, 1.);
                r.render_room(256, 256, view, &[&mark], &GuideRows::default(), room, px).unwrap();
                assert!(r.front().unwrap().room_label.is_none());
            }
            r.render(256, 256, view, &[&mark], None).unwrap();
            assert_eq!(r.front().unwrap().bytes, plain);
            assert!(r.front().unwrap().room_label.is_none());
        }
    }
}
