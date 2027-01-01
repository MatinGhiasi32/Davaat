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

// The number of days before January 1 of a Gregorian year, starting at year 1.
const fn days_before(year: u16) -> i64 {
    let y = year as i64 - 1;
    y * 365 + y / 4 - y / 100 + y / 400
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
    /// Interpret a stored time without opening the library or its sidecars.
    pub(crate) fn local_timestamp(ms: i64) -> Option<Self> {
        Self::local(&crate::sqlite::Db::open_memory().ok()?, ms)
    }

    /// Exact UTC fallback when the platform cannot supply a local conversion.
    pub(crate) fn utc(ms: i64) -> Option<Self> {
        let mut day = ms.div_euclid(86_400_000) + days_before(1970);
        if !(0..days_before(10000)).contains(&day) { return None; }
        let (mut year, mut end) = (1, 10000);
        while end - year > 1 {
            let mid = (year + end) / 2;
            if days_before(mid) <= day { year = mid; } else { end = mid; }
        }
        day -= days_before(year);
        let mut month = 1;
        while day >= i64::from(month_end(year, month)) {
            day -= i64::from(month_end(year, month));
            month += 1;
        }
        let minute = ms.div_euclid(60_000).rem_euclid(1440);
        Some(Self { year, month, day: day as u8 + 1, hour: (minute / 60) as u8, minute: (minute % 60) as u8 })
    }

    pub(crate) fn local_or_utc(ms: i64, local: Option<Self>) -> (Option<Self>, bool) {
        if local.is_some() { return (local, false); }
        let utc = Self::utc(ms);
        (utc, utc.is_some())
    }

    /// Current wall-clock minute for a fresh date draft, not a stored creation time.
    /// A one-shot scalar conversion uses no user files and falls back to UTC.
    pub fn now() -> Self { Self::now_with_utc_fallback().0 }

    /// The flag identifies a UTC starting value, not a timezone to save.
    pub fn now_with_utc_fallback() -> (Self, bool) {
        let ms = crate::store::unix_ms();
        Self::clock_minute(ms, Self::local_timestamp(ms))
    }

    fn clock_minute(ms: i64, local: Option<Self>) -> (Self, bool) {
        let (minute, utc_fallback) = Self::local_or_utc(ms, local);
        let minute = match minute {
            Some(t) if t.editable() => t,
            Some(t) if t.year < Self::FIRST.year => Self::FIRST,
            None if ms < 0 => Self::FIRST,
            _ => Self::LAST,
        };
        (minute, utc_fallback)
    }

    pub fn label(self) -> String {
        if !self.valid() { return String::new(); }
        let mut d = days_before(self.year) + i64::from(self.day - 1);
        for m in 1..self.month { d += i64::from(month_end(self.year, m)); }
        format!("{} {} {} {} · {:02}:{:02}", DAYS[(d % 7) as usize], self.day, MONTHS[self.month as usize - 1], self.year, self.hour, self.minute)
    }
    pub fn label_with_utc(self, utc_fallback: bool) -> String {
        let label = self.label();
        // Put the zone first so a narrow heading does not truncate it away.
        if utc_fallback && !label.is_empty() { format!("UTC · {label}") } else { label }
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

/// The single style of a page title. This is not a paper or text-box default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleLook {
    pub font: String,
    pub size: u8,
    /// None selects foreground from the paper instead of storing an RGB value.
    pub color: Option<[u8; 3]>,
}

impl Default for TitleLook {
    fn default() -> Self { Self { font: "Segoe UI".into(), size: 20, color: None } }
}

impl TitleLook {
    pub fn valid(&self) -> bool {
        (10..=28).contains(&self.size) && title_font_valid(&self.font)
    }

    // Retain the historical near-white/near-black automatic title ink for
    // untouched pages. A custom face or size still follows paper contrast.
    pub fn ink(&self, paper: [u8; 3]) -> [u8; 3] {
        self.color.unwrap_or_else(|| {
            let auto = Self::automatic_color(paper);
            if self.size != 20 || self.font != "Segoe UI" { auto }
            else if auto == [0; 3] { [17, 16, 16] } else { [244, 241, 237] }
        })
    }

    pub fn automatic_color(paper: [u8; 3]) -> [u8; 3] {
        let [r, g, b] = paper.map(|v| {
            let x = f32::from(v) / 255.;
            if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
        });
        if 0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05 > 0.4 { [0; 3] } else { [255; 3] }
    }
}

fn title_font_valid(font: &str) -> bool {
    !font.is_empty() && !font.starts_with('@') && font.encode_utf16().count() < 32
        && !font.chars().any(char::is_control)
}

fn encode_title_font(font: &str) -> String {
    font.replace('%', "%25").replace(';', "%3B").replace('=', "%3D").replace(',', "%2C")
}

fn decode_title_font(font: &str) -> Option<String> {
    // Each stored character is at most 3 UTF-8 bytes or a 3-byte escape.
    if font.len() > 31 * 3 || font.contains([',', '=']) { return None; }
    let mut bytes = font.bytes();
    let mut decoded = Vec::with_capacity(font.len());
    while let Some(b) = bytes.next() {
        decoded.push(if b != b'%' { b } else {
            match (bytes.next()?.to_ascii_uppercase(), bytes.next()?.to_ascii_uppercase()) {
                (b'2', b'5') => b'%', (b'3', b'B') => b';',
                (b'3', b'D') => b'=', (b'2', b'C') => b',', _ => return None,
            }
        });
    }
    let decoded = String::from_utf8(decoded).ok()?;
    title_font_valid(&decoded).then_some(decoded)
}

impl PageStyle {
    pub fn title_look(&self) -> TitleLook {
        let mut look = TitleLook::default();
        if let Some(font) = self.values("title_font").last().and_then(decode_title_font) {
            look.font = font;
        }
        look.size = self.values("title_size").last().and_then(|v| v.parse().ok())
            .filter(|s| (10..=28).contains(s)).unwrap_or(look.size);
        look.color = self.values("title_color").last().and_then(super::unhex);
        look
    }

    /// Leave other style parts, including unreadable values for untouched title fields, alone.
    pub fn set_title_look(&mut self, look: &TitleLook) -> bool {
        if !look.valid() { return false; }
        let before = self.title_look();
        let default = TitleLook::default();
        if look.font != before.font {
            let font = (look.font != default.font).then(|| encode_title_font(&look.font));
            self.put("title_font", font.as_deref());
        }
        if look.size != before.size {
            let size = (look.size != default.size).then(|| look.size.to_string());
            self.put("title_size", size.as_deref());
        }
        if look.color != before.color {
            let color = look.color.map(super::hex);
            self.put("title_color", color.as_deref());
        }
        true
    }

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
    pub title_look: TitleLook,
    pub clipped: bool,
    pub created_ms: i64,
    pub created: Option<PageMinute>,
    /// Display metadata only: `created` came from the UTC fallback.
    pub created_utc: bool,
    pub date: Option<PageMinute>,
    pub top_pt: Option<f32>,
    pub export: bool,
}

impl PageHeading {
    pub fn effective(&self) -> Option<PageMinute> { self.date.or(self.created) }
    pub fn date_uses_utc_fallback(&self) -> bool {
        self.date.is_none() && self.created.is_some() && self.created_utc
    }
    pub fn date_label(&self) -> Option<String> {
        self.effective().map(|t| t.label_with_utc(self.date_uses_utc_fallback()))
    }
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
        self.top_pt = crate::export_layout::pin_heading_top(start, page.items.values().map(|item| item.as_ref()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading398_title_style_roundtrips_defaults_delimiters_and_unknown_parts() {
        let mut page = PageStyle::decode("future=one=two;title_next=preserve;date=2026-12-31T15:48;breaks=12");
        let base = page.encode();
        assert_eq!(page.title_look(), TitleLook::default());
        let fancy = TitleLook { font: "فونت;=% ,".into(), size: 28, color: Some([11, 23, 45]) };
        assert!(page.set_title_look(&fancy));
        let encoded = page.encode();
        assert!(encoded.contains("title_font=فونت%3B%3D%25 %2C"));
        assert_eq!(PageStyle::decode(&encoded).title_look(), fancy);
        assert_eq!(PageStyle::decode(&PageStyle::text_for_any_page(&encoded)).title_look(), TitleLook::default());
        assert!(page.set_title_look(&TitleLook::default()));
        assert_eq!(page.encode(), base);
        let mut future = PageStyle::decode("title_color=future:auto;title_font=%ff;title_size=90");
        assert_eq!(future.title_look(), TitleLook::default());
        assert!(future.set_title_look(&TitleLook { size: 12, ..Default::default() }));
        assert!(future.encoded_text().contains("title_color=future:auto;title_font=%ff;title_size=12"));
        assert!(!future.set_title_look(&TitleLook { size: 29, ..Default::default() }));
        assert_eq!(TitleLook::automatic_color([24; 3]), [255; 3]);
        assert_eq!(TitleLook::automatic_color([243; 3]), [0; 3]);
    }

    #[test]
    fn heading395_activation_slot_checks_whole_width_both_sides_and_deep_fallback() {
        use crate::model::{Body, Item};
        use crate::page::Page;
        let mut h = PageHeading { name: String::new(), title_look: TitleLook::default(), clipped: false, created_ms: 0,
            created: None, created_utc: false, date: None, top_pt: None, export: false };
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
    fn heading397_utc_fallback_uses_the_stored_minute() {
        for (ms, expected) in [(0, "1970-01-01T00:00"), (-1, "1969-12-31T23:59"),
            (-2_208_988_800_000, "1900-01-01T00:00"), (951_782_400_000, "2000-02-29T00:00"),
            (4_107_542_400_000, "2100-03-01T00:00"), (-62_135_596_800_000, "0001-01-01T00:00"),
            (253_402_300_799_999, "9999-12-31T23:59")]
        {
            assert_eq!(PageMinute::utc(ms), PageMinute::parse(expected));
        }
        for ms in [i64::MIN, -62_135_596_800_001, 253_402_300_800_000, i64::MAX] {
            assert_eq!(PageMinute::utc(ms), None);
        }
        assert!(PageMinute::now().editable());
    }

    #[test]
    fn heading397_utc_label_depends_on_conversion_not_the_minute() {
        let utc = PageMinute::utc(0).unwrap();
        let plain = "Thursday 1 January 1970 · 00:00";
        let (created, created_utc) = PageMinute::local_or_utc(0, None);
        let mut h = PageHeading { name: String::new(), title_look: TitleLook::default(), clipped: false, created_ms: 0,
            created, created_utc, date: None, top_pt: None, export: false };
        assert_eq!(h.date_label().unwrap(), format!("UTC · {plain}"));
        h.date = Some(utc);
        assert_eq!(h.date_label().as_deref(), Some(plain));
        h.date = None;
        (h.created, h.created_utc) = PageMinute::local_or_utc(0, Some(utc));
        assert_eq!(h.date_label().as_deref(), Some(plain));
        (h.created, h.created_utc) = PageMinute::local_or_utc(i64::MAX, None);
        assert_eq!(h.date_label(), None);
        assert_eq!(PageMinute::clock_minute(0, None), (utc, true));
        assert_eq!(PageMinute::clock_minute(0, Some(utc)), (utc, false));
        assert_eq!(PageMinute::clock_minute(i64::MAX, None), (PageMinute::LAST, false));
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
