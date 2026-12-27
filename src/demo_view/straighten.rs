//! Recognize a pen-tip hold, not a shape mode. A draft is left untouched until a valid lift.
use crate::ink::Sample;

const HOLD_MS: f64 = 700.0;
const MIN_LINE_PT: f64 = 72.0;
const MIN_LINE_PX: f64 = 36.0; // At extreme zoom-out a small mark can cover an inch of paper.
const STILL_PT: f64 = 1.5;
const STILL_PX: f64 = 4.0;
const SIDEWAYS_SLOPE: f64 = 0.15;

/// The first authoritative sample of the current pause. Never accumulate small moves
/// relative to the *previous* sample: a slow-moving tip must keep resetting the clock.
pub(super) struct Hold {
    since_ms: f64,
    anchor: usize,
    radius2: f64,
}

fn delta(a: Sample, b: Sample) -> (f64, f64) {
    (f64::from(b.x) - f64::from(a.x), f64::from(b.y) - f64::from(a.y))
}

impl Hold {
    pub(super) fn down(now_ms: f64, scale: f64) -> Self {
        Self { since_ms: now_ms, anchor: 0, radius2: STILL_PT.min(STILL_PX / scale).powi(2) }
    }

    pub(super) fn update(&mut self, samples: &[Sample], first: usize, now_ms: f64) {
        // History can veto the pause even if the current point returned to the anchor.
        // It cannot start one early: only the final point has an authoritative time.
        if samples[first..].iter().any(|&p| {
            let (x, y) = delta(samples[self.anchor], p);
            x * x + y * y > self.radius2
        }) {
            self.anchor = samples.len() - 1;
            self.since_ms = now_ms;
        }
    }

    pub(super) fn finish(self, samples: &mut Vec<Sample>, now_ms: f64, scale: f64) {
        if now_ms - self.since_ms < HOLD_MS || self.anchor == 0 { return; }
        let a = samples[0];
        let b = samples[samples.len() - 1];
        let (dx, dy) = delta(a, b);
        let length = dx.hypot(dy);
        if length < MIN_LINE_PT || length * scale < MIN_LINE_PX { return; }

        // Test the approach only: stationary pressure changes and jitter should not
        // vote for a thicker/thinner line. Keep the actual last point, not the anchor.
        let approach = &samples[..=self.anchor];
        let Some(p) = line_pressure(approach, dx / length, dy / length, length, self.radius2.sqrt()) else { return };
        // The lasso measures length using segment midpoints. Keep up to 16
        // equal spans instead of letting one tiny loop at the centre claim
        // the whole line. Never expand a draft or increase its frame budget.
        samples.truncate(17);
        let spans = (samples.len() - 1) as f64;
        for (i, q) in samples.iter_mut().enumerate() {
            let t = i as f64 / spans;
            q.x = (f64::from(a.x) + t * dx) as f32;
            q.y = (f64::from(a.y) + t * dy) as f32;
            q.p = p;
            // Same endpoints as storing the original ink. The held overlay
            // and the saved line must paint identically across adoption.
            crate::model::quantize(q);
        }
    }
}

/// Project into a frame along the intended line. Reject a bow, a retrace, and
/// even narrow hooks or zigzags inside the global corridor. A raw path-length
/// ratio would penalize the one-pixel staircase of a slow diagonal.
fn line_pressure(samples: &[Sample], ux: f64, uy: f64, length: f64, slop: f64) -> Option<f32> {
    let corridor = (0.02 * length).min(2.5);
    let mut furthest = 0.0;
    let (mut left, mut right) = (0.0_f64, 0.0_f64);
    let mut weighted = 0.0;
    for w in samples.windows(2) {
        let (x, y) = delta(samples[0], w[1]);
        let along = x * ux + y * uy;
        let across = x * uy - y * ux;
        if across.abs() > corridor || furthest - along > slop { return None; }
        // A small hook or tooth can span many pixels at high zoom. Use the same
        // capped slop as the hold, plus 15% of progress between ANY two samples.
        // Two running maxima test both signs in one pass, without allocating.
        let l = SIDEWAYS_SLOPE * along + across;
        let r = SIDEWAYS_SLOPE * along - across;
        if left - l > slop || right - r > slop { return None; }
        left = left.max(l);
        right = right.max(r);
        // The pen's radius is linear in pressure. Weight by new ground covered,
        // not packet count, so lingering on a spot cannot dominate the result.
        if along > furthest {
            weighted += (along - furthest) * (f64::from(w[0].p) + f64::from(w[1].p)) * 0.5;
            furthest = along;
        }
    }
    (furthest > 0.0).then(|| (weighted / furthest) as f32)
}

#[cfg(test)]
mod tests;
