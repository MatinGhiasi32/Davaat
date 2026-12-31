//! Rasterise only the screen band, after the cached page and before ink.
use super::{bgrx, pixels, Band, Ruler};
use crate::demo_ui::painter::{Rgb, TEXT};

fn mix(pixel: &mut [u8; 4], color: [u8; 4], alpha: f64) {
    if alpha >= 1. { *pixel = color; }
    else if alpha > 0. {
        let a = (alpha * 255.).round() as u16;
        for i in 0..3 {
            pixel[i] = ((u16::from(color[i]) * a + u16::from(pixel[i]) * (255 - a) + 127) / 255) as u8;
        }
    }
}

// A small upright numeral face for the CPU bitmap. No font or window dependency.
const DIGITS: [[u8; 7]; 12] = [
    [14, 17, 17, 17, 17, 17, 14], [4, 12, 4, 4, 4, 4, 14],
    [14, 17, 1, 2, 4, 8, 31], [30, 1, 1, 14, 1, 1, 30],
    [2, 6, 10, 18, 31, 2, 2], [31, 16, 16, 30, 1, 1, 30],
    [6, 8, 16, 30, 17, 17, 14], [31, 1, 2, 4, 4, 8, 8],
    [14, 17, 17, 14, 17, 17, 14], [14, 17, 17, 15, 1, 2, 12],
    [14, 10, 14, 0, 0, 0, 0], // degree sign
    [0, 0, 0, 14, 0, 0, 0], // minus sign
];

impl Band<'_> {
    fn numeral(&mut self, (x, y): (f64, f64), n: i32, angle: bool, px: f64, color: Rgb) {
        let unit = px * if angle { 2. } else { 1.4 };
        let sign = usize::from(n < 0);
        let n = n.unsigned_abs() as usize;
        let digits = n.max(1).ilog10() as usize + 1;
        let count = sign + digits + usize::from(angle);
        let left = x - (6 * count - 1) as f64 * unit / 2.;
        let top = y - 3.5 * unit;
        for i in 0..count {
            let glyph = if i < sign { 11 } else if i == sign + digits { 10 }
                else { n / 10usize.pow((sign + digits - i - 1) as u32) % 10 };
            for (row, bits) in DIGITS[glyph].iter().enumerate() {
                let a = top + row as f64 * unit;
                for y in pixels(a, a + unit, self.layout.h).filter(|v| self.rows.contains(v)) {
                    let start = (y - self.rows.start) * self.layout.stride;
                    let line = self.bytes[start..start + self.layout.stride].as_chunks_mut::<4>().0;
                    for col in 0..5 {
                        if bits & (16 >> col) == 0 { continue; }
                        let b = left + (6 * i + col) as f64 * unit;
                        line[pixels(b, b + unit, self.layout.w)].fill(bgrx(color));
                    }
                }
            }
        }
    }

    pub(super) fn paint_ruler(&mut self, r: &Ruler, scale: f64) {
        let [ground, soft, text, press] = crate::demo_ui::ruler_colors(self.paper.paper);
        let px = r.px;
        let mm = scale * 72. / 25.4;
        // Thin graduations at low zoom, never stretch them to fit.
        let step = if mm >= 4. * px { 1 } else if mm * 5. >= 4. * px { 5 } else { 10 };
        let zero = -r.control_span + 12. * px;
        let handle = r.handle();
        let (hx, hy) = r.screen(handle, 0.);
        let (c, s) = r.axis;
        let (cx, cy) = r.center;
        // All canvas points lie within one diagonal of the pivot, even after a slide.
        let reach = f64::from(self.layout.w).hypot(f64::from(self.layout.h));
        let w = c.abs() * reach + s.abs() * r.depth + 1.;
        let h = s.abs() * reach + c.abs() * r.depth + 1.;
        for y in pixels(cy - h, cy + h, self.layout.h).filter(|v| self.rows.contains(v)) {
            let dy = y as f64 + 0.5 - cy;
            let (mut lo, mut hi) = (cx - w, cx + w);
            if s.abs() > 0.001 {
                let mid = cx + dy * c / s;
                let span = (r.depth + 1.) / s.abs();
                lo = lo.max(mid - span);
                hi = hi.min(mid + span);
            }
            let cols = pixels(lo, hi, self.layout.w);
            if cols.is_empty() { continue; }
            self.ink_rows.insert(y); // A later dash-only patch must not overwrite the ruler.
            let start = (y - self.rows.start) * self.layout.stride;
            let line = self.bytes[start..start + self.layout.stride].as_chunks_mut::<4>().0;
            for x in cols {
                let (x0, y0) = (x as f64 + 0.5, y as f64 + 0.5);
                let (u, v) = r.local((x0, y0));
                let depth = r.depth - v.abs();
                if depth < -0.5 { continue; }
                let p = &mut line[x];
                mix(p, bgrx(ground), 0.78);
                mix(p, bgrx(soft), (depth + 0.5).min(1.5 * px + 0.5 - depth));
                if depth < 13. * px {
                    let tick = ((u - zero) / (mm * step as f64)).round() as i32 * step;
                    let length = if tick % 10 == 0 { 12. } else if tick % 5 == 0 { 9. } else { 5. };
                    let at = zero + mm * f64::from(tick);
                    if depth <= length * px {
                        mix(p, bgrx(soft), 0.55 * px + 0.5 - (u - at).abs());
                    }
                }
                if (u - handle).abs() <= 23. * px && v.abs() <= 23. * px {
                    let (a, b) = ((x0 - hx) / px, (y0 - hy) / px);
                    let dist = (a * a + b * b).sqrt();
                    mix(p, bgrx(press), (22. - dist) * px + 0.5);
                    // Clockwise arc and a small arrowhead, upright at every angle.
                    let arc = if a > 0. && b > 0. { f64::NEG_INFINITY } else { 1. - (dist - 10.).abs() };
                    let arrow = if (-5.0..=1.).contains(&b) { 1.3 - ((a - 10.).abs() + b).abs() } else { f64::NEG_INFINITY };
                    mix(p, bgrx(TEXT), arc.max(arrow) * px + 0.5);
                }
            }
        }
        let cm = 10. * mm;
        let spacing = (36. * px / cm).ceil().max(1.) as i32;
        let first = ((-reach - zero) / (cm * f64::from(spacing))).floor() as i32;
        let last = ((reach - zero) / (cm * f64::from(spacing))).ceil() as i32;
        for index in first..=last {
            let number = index * spacing;
            let pos = zero + f64::from(number) * cm;
            if (pos - handle).abs() < 30. * px || pos.abs() < 32. * px { continue; }
            self.numeral(r.screen(pos, -15. * px), number, false, px, soft);
        }
        // A shortened lever can put the turn arrow over the readout.
        // Keep the number on the reset side of the pivot in that case.
        let (at, size) = if handle.abs() < 48. * px {
            (r.screen(-14. * px * handle.signum(), 0.), 0.7 * px)
        } else { (r.center, px) };
        self.numeral(at, r.degrees.round() as i32 % 180, true, size, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_bitmap::{Renderer, GuideRows}, demo_view::Viewport, ink::{Sample, Stroke}};
    use nightink::model::{Lines, WritingStart};

    #[test]
    fn ruler_strip_reaches_every_intersected_canvas_border_at_any_zoom() {
        use crate::ruler::Drag;
        let mut renderer = Renderer::default();
        renderer.paper.lines = Lines::Blank;
        let (w, h) = (800, 640);
        for zoom in [0.35, 4.] {
            let view = Viewport::new(zoom, 0.).unwrap();
            renderer.ruler = None;
            renderer.render(w, h, view, &[], None).unwrap();
            let blank = renderer.front().unwrap().bytes().to_vec();
            for (center, turns) in [((32., 120.), 0), ((768., 608.), 12), ((450., 32.), 30), ((32., 608.), 45)] {
                let mut r = Ruler::new(w.into(), h.into(), 1.);
                r.drag(Drag::Slide, r.center, center, None);
                assert!(r.wheel(r.center, turns * 120));
                renderer.ruler = Some(r);
                renderer.render(w, h, view, &[], None).unwrap();
                let frame = renderer.front().unwrap().bytes();
                let mut far = 0;
                let border = (0..w).flat_map(|x| [(x, 0), (x, h - 1)])
                    .chain((0..h).flat_map(|y| [(0, y), (w - 1, y)]));
                for (x, y) in border {
                    let (u, v) = r.local((f64::from(x) + 0.5, f64::from(y) + 0.5));
                    if v.abs() > r.depth { continue; }
                    let i = (y * w + x) as usize * 4;
                    assert_ne!(frame[i..i+3], blank[i..i+3]);
                    if u.abs() > 400. { far += 1; }
                }
                assert!(far > 50);
            }
        }
    }

    #[test]
    fn short_panel_handle_arrow_and_angle_are_both_visible() {
        let mut renderer = Renderer::default();
        renderer.paper.lines = Lines::Blank;
        let color = bgrx(crate::demo_ui::ruler_colors(renderer.paper.paper)[2]);
        for px in [1., 1.5, 2.] {
            let (w, h) = (80. * px, 96. * px);
            let ruler = Ruler::new(w, h, px);
            renderer.ruler = Some(ruler);
            renderer.render(w as u32, h as u32, Viewport::new(px, 0.).unwrap(), &[], None).unwrap();
            let pixels = renderer.front().unwrap().bytes().as_chunks::<4>().0;
            // No graduations in this central band. Count the glyphs by
            // their real hit targets rather than assuming fixed positions.
            let mut reset = 0;
            let mut turn = 0;
            for y in (h / 2. - 11. * px) as usize..(h / 2. + 11. * px) as usize {
                for x in 0..w as usize {
                    if pixels[y * w as usize + x] != color { continue; }
                    match ruler.drag_at((x as f64 + 0.5, y as f64 + 0.5)) {
                        Some(crate::ruler::Drag::Angle) => reset += 1,
                        Some(crate::ruler::Drag::Turn) => turn += 1,
                        _ => (),
                    }
                }
            }
            assert!(reset > 10 && turn > 10, "{px}x: reset {reset}, turn {turn}");
        }
    }

    #[test]
    fn ruler_pixels_stay_put_graduations_track_zoom_and_ink_covers_both() {
        let mut renderer = Renderer::default();
        renderer.paper.lines = Lines::Blank;
        renderer.paper.start = WritingStart::RIGHT;
        let view = Viewport::new(1., 0.).unwrap();
        renderer.render(640, 320, view, &[], None).unwrap();
        let blank = renderer.front().unwrap().bytes().to_vec();
        renderer.ruler = Some(Ruler::new(640., 320., 1.));
        let pixel = |r: &Renderer, x: usize, y: usize| {
            let f = r.front().unwrap();
            f.bytes().as_chunks::<4>().0[y * 640 + x]
        };
        for (mm, pan) in [(2., 0.), (4., 25.), (6., -42.)] {
            let target = Viewport::with_offset(mm * 25.4 / 72., pan, 80.).unwrap();
            renderer.raster_navigation(640, 320, view, target, &[], &GuideRows::default()).unwrap();
            renderer.publish_prepared();
            assert!(renderer.front().unwrap().scroll.is_none());
            let pitch = mm as usize;
            let body = pixel(&renderer, 95, 140);
            let (light, dark) = (pixel(&renderer, 92 + 10 * pitch, 130), pixel(&renderer, 95, 130));
            assert_ne!(light, dark);
            assert_eq!(body, dark);
            assert_eq!(pixel(&renderer, 92 + pitch, 127) != body, pitch >= 4);
            assert_ne!(pixel(&renderer, 200, 124), body);
            assert_ne!(pixel(&renderer, 200, 195), body);
            assert_ne!(pixel(&renderer, 200, 122), body);
        }
        let stroke = Stroke { color: [92, 155, 244], width_pt: 5., highlighter: false,
            samples: vec![Sample { x: 320., y: 160., p: 1. }] };
        renderer.render(640, 320, view, &[], Some(&stroke)).unwrap();
        assert_eq!(pixel(&renderer, 320, 160), bgrx(stroke.color));
        renderer.ruler = None;
        renderer.render(640, 320, view, &[], None).unwrap();
        assert_eq!(renderer.front().unwrap().bytes(), blank);
    }
}
