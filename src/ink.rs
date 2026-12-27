//! Strokes and the triangles they are drawn with. Page coordinates are points (1/72 inch), y down.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub x: f32,
    pub y: f32,
    /// 0..=1
    pub p: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    pub x: f32,
    pub y: f32,
    pub rgba: u32,
}

pub fn pack(c: [u8; 3], a: u8) -> u32 {
    u32::from_le_bytes([c[0], c[1], c[2], a])
}

pub fn mm_to_pt(mm: f32) -> f32 {
    mm * 72.0 / 25.4
}

/// OneNote's pressure response, measured from its screen output: the line is a quarter of its
/// nominal width at zero pressure, nominal at half and 1.75 times nominal at full pressure.
#[inline]
pub fn pen_radius(width_pt: f32, pressure: f32) -> f32 {
    0.5 * width_pt * (0.25 + 1.5 * pressure.clamp(0.0, 1.0))
}

#[inline]
pub fn radius(s: &Stroke, pressure: f32) -> f32 {
    if s.highlighter { s.width_pt / 2.0 } else { pen_radius(s.width_pt, pressure) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub samples: Vec<Sample>,
    pub color: [u8; 3],
    pub width_pt: f32,
    /// Translucent, drawn under all pen ink, same width at any pressure.
    pub highlighter: bool,
}

#[derive(Clone, Copy)]
struct Node {
    x: f32,
    y: f32,
    r: f32,
}

/// How far, in pt, the drawn outline may stray from the true curve: a tenth of a pixel at 100% zoom.
pub const TOLERANCE_PT: f32 = 0.04;

fn centerline(s: &Stroke, tol: f32) -> Vec<Node> {
    let samples = &s.samples;
    let node = |x, y, p| Node { x, y, r: radius(s, p) };
    let mut out: Vec<Node> = Vec::with_capacity(samples.len() * 2);
    // Points closer than this cannot be told apart at the zoom this is drawn for.
    let gap = tol * 3.0;
    let push = |out: &mut Vec<Node>, n: Node, gap: f32| match out.last_mut() {
        Some(l) if (l.x - n.x).hypot(l.y - n.y) < gap => l.r = l.r.max(n.r),
        _ => out.push(n),
    };
    let Some(first) = samples.first() else { return out };
    out.push(node(first.x, first.y, first.p));
    // Quadratic curves through the midpoints, with the samples as control points. Each piece depends
    // only on three neighbouring samples, so ink never changes shape behind the pen.
    let mid = |a: Sample, b: Sample| Sample { x: (a.x + b.x) / 2.0, y: (a.y + b.y) / 2.0, p: (a.p + b.p) / 2.0 };
    for w in samples.windows(3) {
        let (a, c, b) = (mid(w[0], w[1]), w[1], mid(w[1], w[2]));
        // Only as many pieces as the bend needs.
        let bend = (a.x - 2.0 * c.x + b.x).hypot(a.y - 2.0 * c.y + b.y);
        let n = (bend / (4.0 * tol)).sqrt().ceil().clamp(1.0, 64.0) as usize;
        push(&mut out, node(a.x, a.y, a.p), gap);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let (q0, q1, q2) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t);
            let n = node(q0 * a.x + q1 * c.x + q2 * b.x, q0 * a.y + q1 * c.y + q2 * b.y, q0 * a.p + q1 * c.p + q2 * b.p);
            push(&mut out, n, gap);
        }
    }
    let last = samples[samples.len() - 1];
    push(&mut out, node(last.x, last.y, last.p), 1e-3);
    out
}

/// The outline of one stroke as simple shapes that together cover it: convex polygons, given as runs
/// of points. The screen and the PDF both draw exactly these, so they cannot disagree.
pub fn shapes(s: &Stroke, tol: f32, mut emit: impl FnMut(&[(f32, f32)])) {
    let nodes = centerline(s, tol);
    let mut ring: Vec<(f32, f32)> = Vec::with_capacity(64);
    let mut disc = |n: Node, emit: &mut dyn FnMut(&[(f32, f32)])| {
        // Enough corners that each edge stays within the tolerance of the true circle.
        let k = (std::f32::consts::PI / (1.0 - (tol / n.r.max(tol)).min(0.9)).acos()).ceil().clamp(6.0, 128.0) as usize;
        ring.clear();
        ring.extend((0..k).map(|i| {
            let a = i as f32 / k as f32 * std::f32::consts::TAU;
            (n.x + a.cos() * n.r, n.y + a.sin() * n.r)
        }));
        emit(&ring);
    };
    let (Some(&first), Some(&last)) = (nodes.first(), nodes.last()) else { return };
    disc(first, &mut emit);
    if nodes.len() == 1 {
        return;
    }
    disc(last, &mut emit);
    let dir = |a: Node, b: Node| {
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let l = dx.hypot(dy).max(1e-6);
        (dx / l, dy / l)
    };
    let side = |n: Node, d: (f32, f32), k: f32| (n.x - d.1 * n.r * k, n.y + d.0 * n.r * k);
    let mut start_dir = dir(nodes[0], nodes[1]);
    for i in 0..nodes.len() - 1 {
        let (a, b) = (nodes[i], nodes[i + 1]);
        let d = dir(a, b);
        let (mut end_dir, mut next_start) = (d, d);
        if let Some(&c) = nodes.get(i + 2) {
            let e = dir(b, c);
            if d.0 * e.0 + d.1 * e.1 > 0.9 {
                let (mx, my) = (d.0 + e.0, d.1 + e.1);
                let l = mx.hypot(my);
                end_dir = (mx / l, my / l);
                next_start = end_dir;
            } else {
                disc(b, &mut emit);
                next_start = e;
            }
        }
        emit(&[side(a, start_dir, 1.0), side(a, start_dir, -1.0), side(b, end_dir, -1.0), side(b, end_dir, 1.0)]);
        start_dir = next_start;
    }
}

/// Appends the triangles for one stroke. They overlap, so translucent ink has to be drawn in a way
/// that colors each pixel once.
pub fn tessellate(s: &Stroke, tol: f32, rgba: u32, out: &mut Vec<Vertex>) {
    shapes(s, tol, |p| {
        let v = |i: usize| Vertex { x: p[i].0, y: p[i].1, rgba };
        for i in 1..p.len() - 1 {
            out.extend([v(0), v(i), v(i + 1)]);
        }
    });
}

pub fn point_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

fn cross(a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

fn segments_distance(a: (f32, f32), b: (f32, f32), c: (f32, f32), d: (f32, f32)) -> f32 {
    if cross(a, b, c) * cross(a, b, d) < 0.0 && cross(c, d, a) * cross(c, d, b) < 0.0 {
        return 0.0;
    }
    point_segment(a, c, d).min(point_segment(b, c, d)).min(point_segment(c, a, b)).min(point_segment(d, a, b))
}

/// The smoothed line as straight pieces, for deciding what a lasso selects. The app and its PDFs draw
/// straight lines between the stored samples, so nothing made from this may be saved as ink.
pub fn flatten(s: &Stroke) -> Vec<Sample> {
    let to_pressure = |r: f32| ((2.0 * r / s.width_pt - 0.25) / 1.5).clamp(0.0, 1.0);
    let p = |n: &Node| if s.highlighter { 0.5 } else { to_pressure(n.r) };
    centerline(s, TOLERANCE_PT).iter().map(|n| Sample { x: n.x, y: n.y, p: p(n) }).collect()
}

/// Does an eraser of radius `r` moving from `from` to `to` touch this stroke? Testing the whole
/// movement, not just its end points, means a fast flick cannot jump over a line.
pub fn eraser_hits(s: &Stroke, from: (f32, f32), to: (f32, f32), r: f32) -> bool {
    let pt = |s: &Sample| (s.x, s.y);
    match s.samples.as_slice() {
        [] => false,
        [one] => point_segment(pt(one), from, to) <= r + radius(s, one.p),
        many => many.windows(2).any(|w| {
            // Pieces are short, so the average is right to well under a pixel.
            let ink = (radius(s, w[0].p) + radius(s, w[1].p)) / 2.0;
            segments_distance(from, to, pt(&w[0]), pt(&w[1])) <= r + ink
        }),
    }
}

/// What is left of a stroke after an eraser of radius `r` passes from `from` to `to`, or None if it
/// was not touched. Only ink the eraser touched goes: the pieces keep their round ends exactly at the
/// eraser's edge, and every other sample exactly as it was written.
pub fn erase_part(s: &Stroke, from: (f32, f32), to: (f32, f32), r: f32) -> Option<Vec<Stroke>> {
    if !eraser_hits(s, from, to, r) {
        return None;
    }
    let far = |a: &Sample| point_segment((a.x, a.y), from, to) > r + radius(s, a.p);
    let lerp = |a: &Sample, b: &Sample, t: f32| Sample { x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t, p: a.p + (b.p - a.p) * t };
    // Where the line crosses the eraser's edge, given one point on each side of it.
    let edge = |out: &Sample, gone: &Sample| {
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..14 {
            let m = (lo + hi) / 2.0;
            if far(&lerp(out, gone, m)) { lo = m } else { hi = m }
        }
        lerp(out, gone, lo)
    };
    let mut parts: Vec<Vec<Sample>> = vec![];
    let mut cur: Vec<Sample> = vec![];
    let mut prev: Option<Sample> = None;
    let mut touched = false;
    // Walk in steps small enough that the eraser cannot fit between two of them.
    let step = (r * 0.5).max(0.2);
    for (i, b) in s.samples.iter().enumerate() {
        let a = prev.unwrap_or(*b);
        let n = if i == 0 { 1 } else { ((b.x - a.x).hypot(b.y - a.y) / step).ceil().clamp(1.0, 4000.0) as usize };
        let mut last = a;
        for k in 1..=n {
            let q = if k == n { *b } else { lerp(&a, b, k as f32 / n as f32) };
            if far(&q) {
                if cur.is_empty() && i > 0 {
                    cur.push(edge(&q, &last));
                }
                if k == n {
                    cur.push(q);
                }
            } else {
                touched = true;
                if !cur.is_empty() {
                    cur.push(edge(&last, &q));
                    parts.push(std::mem::take(&mut cur));
                }
            }
            last = q;
        }
        prev = Some(*b);
    }
    if !touched {
        return None;
    }
    parts.push(cur);
    // A crumb shorter than its own width is only the round end of what was erased.
    let keep = |v: &Vec<Sample>| {
        let len: f32 = v.windows(2).map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y)).sum();
        !v.is_empty() && len > 0.15
    };
    Some(parts.into_iter().filter(keep).map(|samples| Stroke { samples, ..s.clone() }).collect())
}

pub fn inside(poly: &[(f32, f32)], x: f32, y: f32) -> bool {
    let mut c = false;
    let mut j = poly.len().wrapping_sub(1);
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0 {
            c = !c;
        }
        j = i;
    }
    c
}

/// A stroke is selected when at least half of it is inside the loop.
pub fn lasso_selects(poly: &[(f32, f32)], s: &Stroke) -> bool {
    let line = flatten(s);
    if poly.len() < 3 || line.is_empty() {
        return false;
    }
    // By length, so writing slowly somewhere does not make that part count for more.
    let (mut all, mut within) = (0.0, 0.0);
    for w in line.windows(2) {
        let len = (w[1].x - w[0].x).hypot(w[1].y - w[0].y);
        all += len;
        if inside(poly, (w[0].x + w[1].x) / 2.0, (w[0].y + w[1].y) / 2.0) {
            within += len;
        }
    }
    if all < 0.5 { inside(poly, line[0].x, line[0].y) } else { within * 2.0 >= all }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(p: f32) -> Stroke {
        let samples = (0..=20).map(|i| Sample { x: i as f32 * 5.0, y: 0.0, p }).collect();
        Stroke { samples, color: [1, 2, 3], width_pt: 2.0, highlighter: false }
    }
    fn mesh(s: &Stroke) -> Vec<Vertex> {
        let mut v = vec![];
        tessellate(s, TOLERANCE_PT, 0, &mut v);
        v
    }

    #[test]
    fn pressure_matches_onenote_measurements() {
        // (pressure, measured mm) for a 1 mm pen, read from OneNote's screen.
        for (p, mm) in [(0.05, 0.338), (0.2, 0.569), (0.35, 0.796), (0.5, 1.018), (0.65, 1.237), (0.8, 1.462), (1.0, 1.763)] {
            assert!((2.0 * pen_radius(1.0, p) - mm).abs() < 0.03, "pressure {p}");
        }
    }

    #[test]
    fn drawn_width_follows_pressure() {
        for p in [0.1, 0.5, 1.0] {
            let v = mesh(&line(p));
            let top = v.iter().map(|v| v.y).fold(f32::MIN, f32::max);
            assert!((top - pen_radius(2.0, p)).abs() < 1e-3);
            assert_eq!(v.len() % 3, 0);
        }
    }

    #[test]
    fn dots_and_degenerate_strokes_are_visible_and_finite() {
        let s = |x| Sample { x, y: 1.0, p: 0.5 };
        for samples in [vec![s(1.0)], vec![s(1.0); 5], vec![s(1.0), s(2.0)], vec![s(1.0), s(9.0), s(1.0)]] {
            let v = mesh(&Stroke { samples, color: [0; 3], width_pt: 2.0, highlighter: false });
            assert!(!v.is_empty() && v.iter().all(|v| v.x.is_finite() && v.y.is_finite()));
        }
        assert!(mesh(&Stroke { samples: vec![], color: [0; 3], width_pt: 2.0, highlighter: false }).is_empty());
    }

    #[test]
    fn eraser_catches_fast_moves_and_misses_far_ones() {
        let s = line(0.5);
        assert!(eraser_hits(&s, (50.0, -40.0), (50.0, 40.0), 1.0));
        assert!(eraser_hits(&s, (50.0, 3.0), (50.0, 3.0), 3.0));
        assert!(!eraser_hits(&s, (0.0, 20.0), (100.0, 20.0), 3.0));
    }

    #[test]
    fn part_eraser_cuts_only_where_it_touches() {
        let s = line(0.5); // from x=0 to 100, radius 1
        let cut = erase_part(&s, (50.0, 0.0), (50.0, 0.0), 4.0).unwrap();
        assert_eq!(cut.len(), 2);
        let ink_edge = |s: &Stroke, f: fn(f32, f32) -> f32, k: f32| s.samples.iter().map(|p| p.x + k).fold(f32::NAN, f);
        assert!((ink_edge(&cut[0], f32::max, 1.0) - 46.0).abs() < 0.05, "ink ends where the eraser begins");
        assert!((ink_edge(&cut[1], f32::min, -1.0) - 54.0).abs() < 0.05);
        assert!(erase_part(&s, (50.0, 20.0), (50.0, 20.0), 4.0).is_none());
        assert!(erase_part(&s, (-5.0, 0.0), (105.0, 0.0), 4.0).unwrap().is_empty());
        // A narrow eraser crossing between two far-apart samples.
        let long = Stroke { samples: vec![Sample { x: 0.0, y: 0.0, p: 0.5 }, Sample { x: 500.0, y: 0.0, p: 0.5 }], ..s };
        assert_eq!(erase_part(&long, (250.0, -9.0), (250.0, 9.0), 1.0).unwrap().len(), 2);
    }

    #[test]
    fn eraser_reaches_the_whole_drawn_line() {
        // The pen doubles back at x=12, and the app draws all the way there.
        let samples = [0.0, 12.0, 0.0].map(|x| Sample { x, y: 0.0, p: 0.5 }).to_vec();
        let s = Stroke { samples, color: [0; 3], width_pt: 1.0, highlighter: false };
        let right = 12.0 + radius(&s, 0.5);
        assert!(!eraser_hits(&s, (right + 4.1, 0.0), (right + 4.1, 0.0), 4.0));
        assert!(eraser_hits(&s, (right + 3.8, 0.0), (right + 3.8, 0.0), 4.0));
    }

    #[test]
    fn part_eraser_keeps_untouched_samples_exactly() {
        // An L with its corner at (40, 0), written with varying pressure.
        let mut samples: Vec<Sample> = (0..=5).map(|i| Sample { x: i as f32 * 8.0, y: 0.0, p: 0.3 + i as f32 * 0.07 }).collect();
        samples.extend((1..=8).map(|i| Sample { x: 40.0, y: i as f32 * 8.0, p: 0.9 - i as f32 * 0.05 }));
        for highlighter in [false, true] {
            let s = Stroke { samples: samples.clone(), color: [0; 3], width_pt: 1.0, highlighter };
            // The first tap cuts between (40, 24) and (40, 40); the second shortens the first piece again.
            let cut = erase_part(&s, (40.0, 32.0), (40.0, 32.0), 6.0).unwrap();
            assert_eq!(cut.len(), 2);
            assert_eq!(cut[0].samples[..9], s.samples[..9]);
            assert_eq!(cut[0].samples.len(), 10);
            assert_eq!(cut[1].samples[1..], s.samples[10..]);
            let again = erase_part(&cut[0], (40.0, 25.0), (40.0, 25.0), 4.0).unwrap();
            assert_eq!(again.len(), 1);
            assert_eq!(again[0].samples[..8], s.samples[..8]);
            assert_eq!(again[0].samples.len(), 9);
        }
    }

    #[test]
    fn part_eraser_leaves_a_tiny_mark_it_only_passes() {
        let samples = vec![Sample { x: 0.0, y: 0.0, p: 0.35 }, Sample { x: 0.133, y: 0.0, p: 0.0 }];
        let s = Stroke { samples, color: [0; 3], width_pt: 0.5, highlighter: false };
        assert!(erase_part(&s, (4.213, 0.0), (4.213, 0.0), 4.0).is_none());
        assert!(erase_part(&s, (4.0, 0.0), (4.0, 0.0), 4.0).unwrap().is_empty());
    }

    #[test]
    fn lasso_ignores_writing_speed() {
        let mut samples: Vec<Sample> = (0..100).map(|i| Sample { x: i as f32 * 0.1, y: 0.0, p: 0.5 }).collect();
        samples.push(Sample { x: 100.0, y: 0.0, p: 0.5 });
        let s = Stroke { samples, color: [0; 3], width_pt: 1.0, highlighter: false };
        assert!(!lasso_selects(&[(-1.0, -5.0), (12.0, -5.0), (12.0, 5.0), (-1.0, 5.0)], &s));
        assert!(lasso_selects(&[(12.0, -5.0), (110.0, -5.0), (110.0, 5.0), (12.0, 5.0)], &s));
    }

    #[test]
    fn lasso_needs_half_the_stroke() {
        let s = line(0.5);
        let b = |x0: f32, x1: f32| [(x0, -5.0), (x1, -5.0), (x1, 5.0), (x0, 5.0)];
        assert!(lasso_selects(&b(-1.0, 101.0), &s));
        assert!(!lasso_selects(&b(-1.0, 30.0), &s));
        assert!(!lasso_selects(&[(0.0, 0.0), (1.0, 1.0)], &s));
    }
}
