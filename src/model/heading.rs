//! Page metadata. A date override is a local wall-clock minute, not a second
//! timestamp: travelling or changing DST must not move an explicit choice.
use super::{key_of, PageStyle, Rect, WritingStart};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageMinute {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

fn month_end(year: u16, month: u8) -> u8 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl PageMinute {
    const FIRST: Self = Self { year: 1900, month: 1, day: 1, hour: 0, minute: 0 };
    const LAST: Self = Self { year: 2100, month: 12, day: 31, hour: 23, minute: 59 };

    fn valid(self) -> bool {
        (1..=9999).contains(&self.year) && (1..=12).contains(&self.month)
            && (1..=month_end(self.year, self.month)).contains(&self.day)
            && self.hour < 24 && self.minute < 60
    }
    pub(crate) fn editable(self) -> bool { (1900..=2100).contains(&self.year) && self.valid() }

    fn parse(s: &str) -> Option<Self> {
        if s.len() != 16 || !s.is_ascii() || !s.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-', 10 => b == b'T', 13 => b == b':', _ => b.is_ascii_digit(),
        }) { return None; }
        let t = Self { year: s[..4].parse().ok()?, month: s[5..7].parse().ok()?, day: s[8..10].parse().ok()?,
            hour: s[11..13].parse().ok()?, minute: s[14..].parse().ok()? };
        t.valid().then_some(t)
    }
    pub(crate) fn local(db: &crate::sqlite::Db, ms: i64) -> Option<Self> {
        let mut q = db.prepare("SELECT strftime('%Y-%m-%dT%H:%M',?,'unixepoch','localtime')").ok()?;
        q.bind(&[ms.div_euclid(1000).into()]).ok()?;
        if !q.next().ok()? { return None; }
        Self::parse(&q.text(0))
    }
    pub fn label(self) -> String {
        if !self.valid() { return String::new(); }
        let y = usize::from(self.year - 1);
        let mut d = y * 365 + y / 4 - y / 100 + y / 400 + usize::from(self.day - 1);
        for m in 1..self.month { d += usize::from(month_end(self.year, m)); }
        format!("{} {} {} {} · {:02}:{:02}", DAYS[d % 7], self.day, MONTHS[self.month as usize - 1], self.year, self.hour, self.minute)
    }
    pub fn replace(mut self, field: usize, value: u16) -> Option<Self> {
        match field {
            0 if (1..=31).contains(&value) => self.day = value as u8,
            1 if (1..=12).contains(&value) => self.month = value as u8,
            2 if (1900..=2100).contains(&value) => self.year = value,
            3 if value < 24 => self.hour = value as u8,
            4 if value < 60 => self.minute = value as u8,
            _ => return None,
        }
        self.day = self.day.min(month_end(self.year, self.month));
        self.editable().then_some(self)
    }
    pub fn step(mut self, field: usize, delta: i32) -> Self {
        if delta == 0 || field > 4 { return self; }
        if self.year < 1900 { return Self::FIRST; }
        if self.year > 2100 { return Self::LAST; }
        if !self.valid() { return self; }
        let n = i64::from(delta);
        if field == 1 || field == 2 {
            // Repeated presses must also clamp in intermediate months:
            // Jan 31 → Feb 28 → Mar 28, not March 31.
            let mut month = i64::from(self.year) * 12 + i64::from(self.month - 1);
            let stride = if field == 2 { 12 } else { 1 } * n.signum();
            for _ in 0..n.abs() {
                month += stride;
                if !(1900 * 12..=2100 * 12 + 11).contains(&month) { break; }
                self.year = (month / 12) as u16;
                self.month = (month % 12 + 1) as u8;
                self.day = self.day.min(month_end(self.year, self.month));
            }
            return self;
        }
        let minutes = i64::from(self.hour) * 60 + i64::from(self.minute) + n * match field { 0 => 1440, 3 => 60, _ => 5 };
        self.hour = (minutes.rem_euclid(1440) / 60) as u8;
        self.minute = minutes.rem_euclid(60) as u8;
        let mut d = i64::from(self.day) + minutes.div_euclid(1440);
        // Bounded by 201 years even for an extreme repeat count.
        while d < 1 {
            if self.month == 1 {
                if self.year == 1900 { return Self::FIRST; }
                self.year -= 1;
                self.month = 12;
            } else { self.month -= 1; }
            d += i64::from(month_end(self.year, self.month));
        }
        while d > i64::from(month_end(self.year, self.month)) {
            d -= i64::from(month_end(self.year, self.month));
            if self.month == 12 {
                if self.year == 2100 { return Self::LAST; }
                self.year += 1;
                self.month = 1;
            } else { self.month += 1; }
        }
        self.day = d as u8;
        self
    }
}

impl PageStyle {
    pub fn page_date(&self) -> Option<PageMinute> {
        let mut parts = self.text.split(';').filter(|p| key_of(p) == "date");
        let raw = parts.next()?.strip_prefix("date=")?;
        if parts.next().is_some() { return None; }
        PageMinute::parse(raw).filter(|t| t.editable())
    }
    pub(crate) fn set_page_date(&mut self, value: Option<PageMinute>) {
        if value.is_some_and(|t| !t.editable()) { return; }
        let encoded = value.map(|t| format!("{:04}-{:02}-{:02}T{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute));
        self.put("date", encoded.as_deref());
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageHeading {
    pub name: String,
    pub clipped: bool,
    pub created_ms: i64,
    pub created: Option<PageMinute>,
    pub date: Option<PageMinute>,
    pub top_pt: Option<f32>,
    pub export: bool,
}

impl PageHeading {
    pub fn effective(&self) -> Option<PageMinute> { self.date.or(self.created) }
    pub fn area(&self, start: WritingStart, width_pt: f32) -> Option<Rect> {
        if !width_pt.is_finite() || width_pt <= 0. { return None; }
        let x0 = start.edge() as f32 + if start.right() { -45. - width_pt } else { 45. };
        let y0 = self.top_pt?;
        Some(Rect { x0, y0, x1: x0 + width_pt, y1: y0 + 75. })
    }

    /// Sweep conflicting intervals from the bottom up. Even an occupied
    /// Infinite corner must not make the owner search an unbounded page.
    pub(crate) fn pin(&mut self, start: WritingStart, page: &crate::page::Page) {
        self.top_pt = None;
        self.top_pt = Some(-75.);
        let span = self.area(start, 510.).unwrap();
        let max = crate::editor::MAX_COORD;
        if span.x0 < -max || span.x1 > max { self.top_pt = None; return; }
        // The live edge index rules out the common case in constant time.
        if page.scroll_min().1 == 0. { return; }
        self.top_pt = None;
        let cap = crate::export_layout::MAX_ITEMS;
        if page.items.len() > cap || page.items.capacity() > 4 * cap { return; }
        let mut remaining = crate::export_layout::MAX_TOTAL_SAMPLES;
        let mut conflicts = Vec::new();
        let near = |b: Rect| b.y0 < 0. && b.x1 > span.x0 - 4. && b.x0 < span.x1 + 4.;
        for item in page.items.values().filter(|i| near(i.bounds)) {
            // A conservative index alone is not evidence that the corner is occupied.
            let b = match &item.body {
                super::Body::Image { rect, .. } => *rect,
                super::Body::Ink(s) => {
                    if s.samples.len() > remaining { return; }
                    remaining -= s.samples.len();
                    super::ink_bounds(s)
                }
                super::Body::Unknown { .. } => item.bounds,
            };
            if near(b) { conflicts.push(b); }
        }
        conflicts.sort_unstable_by(|a, b| b.y1.total_cmp(&a.y1));
        let mut top = -75.;
        for b in conflicts {
            if b.y1 <= top - 4. { break; }
            if b.y0 < top + 79. {
                top = b.y0 - 79.;
                if f64::from(top) + 79. > f64::from(b.y0) { top = top.next_down(); }
            }
        }
        self.top_pt = (top >= -max).then_some(top);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading395_activation_slot_checks_whole_width_both_sides_and_deep_fallback() {
        use crate::model::{Body, Item};
        use crate::page::Page;
        let mut h = PageHeading { name: String::new(), clipped: false, created_ms: 0,
            created: None, date: None, top_pt: None, export: false };
        for start in [WritingStart::LEFT, WritingStart::RIGHT, PageStyle::decode("canvas=infinite").look().start] {
            let mut page = Page::new(1);
            h.pin(start, &page);
            let full = h.area(start, 510.).unwrap();
            assert_eq!(full.y0, -75.);
            assert_eq!(full.y1, 0.);
            if start.right() { assert_eq!(full.x1, start.edge() as f32 - 45.); }
            else { assert_eq!(full.x0, start.edge() as f32 + 45.); }
            let b = |x, y, bottom| Rect::new((x, y), (x + 25., bottom));
            page.load(vec![Item::image(1, 1, 1, b(full.x1 + 4., -60., -10.)),
                Item::image(2, 2, 2, b(full.x0, -1600., -1500.))]);
            h.pin(start, &page);
            assert_eq!(h.top_pt, Some(-75.));
            page.load(vec![Item::image(3, 3, 3, b(full.x1 - 20., -65., -15.))]);
            h.pin(start, &page);
            assert_eq!(h.top_pt, Some(-144.));
            let mut text = Item::image(4, 4, 4, b(full.x0, -170., -110.));
            text.body = Body::Unknown { kind: crate::page_edit::text::KIND, asset: None, data: vec![] };
            page.load(vec![text]);
            h.pin(start, &page);
            assert_eq!(h.top_pt, Some(-249.));
            let min = start.edit_min(page.scroll_min(), h.top_pt);
            assert_eq!(min.0, page.scroll_min().0);
            assert!(min.1 < -1500.);
            page.load(vec![Item::image(5, 5, 5, b(full.x0, -999999., -80.))]);
            h.pin(start, &page);
            assert!(h.area(start, 510.).is_none());
            assert_eq!(page.items.len(), 5);
        }
    }

    #[test]
    fn heading395_calendar() {
        let t = |s| PageMinute::parse(s).unwrap();
        let new_year = t("2027-01-01T00:02");
        assert_eq!(t("2026-12-31T15:48").label(), "Thursday 31 December 2026 · 15:48");
        assert_eq!(new_year.step(4, -1), t("2026-12-31T23:57"));
        assert_eq!(new_year.step(4, -1).step(4, 1), new_year);
        assert_eq!(new_year.step(3, -1), t("2026-12-31T23:02"));
        assert_eq!(t("2025-01-31T12:09").step(1, 2), t("2025-03-28T12:09"));
        assert_eq!(new_year.step(1, -1), t("2026-12-01T00:02"));
        assert_eq!(new_year.step(0, -1), t("2026-12-31T00:02"));
        assert_eq!(t("2000-03-01T00:00").step(0, -1).day, 29);
        assert_eq!(t("2100-03-01T00:00").step(0, -1).day, 28);
        assert_eq!(t("2000-02-29T00:00").step(2, 1).day, 28);
        assert_eq!(t("2025-01-31T00:00").replace(1, 2).unwrap().day, 28);
        assert_eq!(new_year.replace(4, 43).unwrap().minute, 43);
        assert_eq!(new_year.replace(0, 0), None);
        assert_eq!(new_year.replace(2, 2101), None);
        assert_eq!(new_year.step(0, i32::MIN), PageMinute::FIRST);
        assert_eq!(new_year.step(4, i32::MAX), PageMinute::LAST);
    }

    #[test]
    fn heading395_override_does_not_spread_or_rewrite_future_parts() {
        let good = "date=2026-12-31T15:48";
        let t = PageMinute::parse(&good[5..]);
        for bad in ["", "date=2026-12-31T15:48;date=2026-12-31T15:48", "date=2026-12-31T15:48Z",
            "date=2026-02-29T15:48", "date=2026-02-01T24:00", "date=2026-2-01T15:00", "date=2026-02-01T+1:00"] {
            let mut s = PageStyle::decode(&format!("later=1;{bad};opaque=x"));
            assert_eq!(s.page_date(), None);
            assert!(s.encode().contains(bad));
            s.set_page_date(t);
            assert_eq!(s.page_date(), t);
            assert!(s.encode().contains(good));
            assert_eq!(s.for_new_page().page_date(), None);
            assert!(!PageStyle::text_for_any_page(&s.encode()).contains("date="));
            s.set_page_date(None);
            assert!(s.encode().contains("opaque=x") && s.encode().contains("later=1"));
            assert!(!s.encode().contains("date="));
        }
    }
}
