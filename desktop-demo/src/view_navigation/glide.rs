//! Finger motion in screen DIPs. Message times estimate velocity; monotonic
//! elapsed time integrates it independently of how often the UI can paint.
use std::time::Instant;

#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Glide {
    samples: [(u32, (f64, f64)); 24],
    n: usize,
    moved: Option<u32>,
    flight: Option<(Instant, f64, f64, f64)>,
    travelled: f64,
}

impl Glide {
    pub(crate) fn clear(&mut self) { *self = Self::default(); }
    pub(crate) fn active(&self) -> bool { self.flight.is_some() }
    pub(crate) fn sample(&mut self, time: u32, at: (f64, f64)) {
        if self.n != 0 {
            let (last, p) = self.samples[self.n - 1];
            if time.wrapping_sub(last) > 90 { self.clear(); }
            else {
                if (at.0 - p.0).hypot(at.1 - p.1) >= 0.5 { self.moved = Some(time); }
                if time == last { self.n -= 1; }
            }
        }
        if self.n == self.samples.len() {
            self.samples.copy_within(1.., 0);
            self.n -= 1;
        }
        self.samples[self.n] = (time, at);
        self.n += 1;
    }
    pub(crate) fn release(&mut self, time: u32, now: Instant) {
        const MIN: f64 = 550.;
        const MAX: f64 = 4200.;
        let samples = &self.samples[..self.n];
        self.n = 0;
        self.flight = None;
        self.travelled = 0.;
        if !self.moved.take().is_some_and(|t| time.wrapping_sub(t) < 48) { return; }
        let Some(&(_, end)) = samples.last() else { return };
        let Some(&(t, start)) = samples.iter().find(|(t, _)| time.wrapping_sub(*t) <= 90) else { return };
        let ms = time.wrapping_sub(t);
        if ms < 12 { return; }
        let (x, y) = (end.0 - start.0, end.1 - start.1);
        let length = x.hypot(y);
        let speed = length * 1000. / f64::from(ms);
        if speed.is_finite() && speed >= MIN {
            self.flight = Some((now, x / length, y / length, speed.min(MAX)));
        }
    }
    pub(crate) fn step(&mut self, now: Instant) -> Option<(f64, f64)> {
        let (start, x, y, speed) = self.flight?;
        // Integral of v0 * exp(-5.5/1.7 t), cut off at 30 DIP/s (< 1.6 s).
        let v = speed * (-5.5 / 1.7 * now.saturating_duration_since(start).as_secs_f64()).exp();
        if v <= 30. { self.flight = None; }
        let total = (speed - v.max(30.)) / (5.5 / 1.7);
        let d = total - self.travelled;
        self.travelled = total;
        Some((d * x, d * y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn glide399_flick_decays_by_elapsed_time_but_slow_or_rested_release_stops() {
        let now = Instant::now();
        let flick = |dy, rest| {
            let mut g = Glide::default();
            g.sample(u32::MAX - 39, (0., 0.));
            g.sample(0, (0., dy));
            g.sample(rest, (0., dy));
            g.release(rest, now);
            g
        };
        assert!(!flick(10., 4).active());
        assert!(!flick(110., 50).active());
        let mut g = flick(80., 4);
        let mut slow_frame = g;
        let first = g.step(now + Duration::from_millis(50)).unwrap().1;
        let next = g.step(now + Duration::from_millis(100)).unwrap().1;
        assert!(first > next && next > 0.);
        let end = now + Duration::from_secs(2);
        let last = g.step(end).unwrap().1;
        assert!((first + next + last - slow_frame.step(end).unwrap().1).abs() < 1e-8);
        assert!(!g.active() && g.step(end).is_none());
    }
}
