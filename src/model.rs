//! What notes are made of, and how ink is written to disk.

use crate::defaults;
use crate::ink::{radius, Sample, Stroke};
use std::sync::Arc;

mod heading;
pub use heading::{PageHeading, PageMinute, TitleLook};
mod writing;
pub use writing::WritingStart;

pub type Id = i64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    pub const EMPTY: Rect = Rect { x0: f32::MAX, y0: f32::MAX, x1: f32::MIN, y1: f32::MIN };
    pub fn new(a: (f32, f32), b: (f32, f32)) -> Rect {
        Rect { x0: a.0.min(b.0), y0: a.1.min(b.1), x1: a.0.max(b.0), y1: a.1.max(b.1) }
    }
    pub fn is_empty(&self) -> bool {
        self.x0 > self.x1 || self.y0 > self.y1
    }
    pub fn union(&self, o: &Rect) -> Rect {
        Rect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }
    pub fn contains(&self, o: &Rect) -> bool {
        self.x0 <= o.x0 && self.y0 <= o.y0 && self.x1 >= o.x1 && self.y1 >= o.y1
    }
    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
    pub fn grow(&self, d: f32) -> Rect {
        Rect { x0: self.x0 - d, y0: self.y0 - d, x1: self.x1 + d, y1: self.y1 + d }
    }
    pub fn w(&self) -> f32 {
        self.x1 - self.x0
    }
    pub fn h(&self) -> f32 {
        self.y1 - self.y0
    }
    pub fn center(&self) -> (f32, f32) {
        ((self.x0 + self.x1) / 2.0, (self.y0 + self.y1) / 2.0)
    }
}

/// Moves and scales: p -> p * s + d.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Xform {
    pub sx: f32,
    pub sy: f32,
    // A resize offset can be ten times the page coordinate. Rounding it
    // before cancellation would move even the fixed corner of a selection.
    pub dx: f64,
    pub dy: f64,
}

impl Xform {
    pub const ID: Xform = Xform { sx: 1.0, sy: 1.0, dx: 0.0, dy: 0.0 };
    pub fn shift(dx: f32, dy: f32) -> Xform {
        Xform { sx: 1.0, sy: 1.0, dx: dx.into(), dy: dy.into() }
    }
    /// Maps rectangle `a` onto rectangle `b`.
    pub fn fit(a: Rect, b: Rect) -> Xform {
        let (sx, sy) = (b.w() / a.w().max(1e-3), b.h() / a.h().max(1e-3));
        Xform { sx, sy, dx: f64::from(b.x0) - f64::from(a.x0) * f64::from(sx),
            dy: f64::from(b.y0) - f64::from(a.y0) * f64::from(sy) }
    }
    pub fn point(&self, x: f32, y: f32) -> (f32, f32) {
        // One rounding after the offset, shared by ink, shapes and rectangles.
        ((f64::from(x) * f64::from(self.sx) + self.dx) as f32,
         (f64::from(y) * f64::from(self.sy) + self.dy) as f32)
    }
    pub fn rect(&self, r: Rect) -> Rect {
        Rect::new(self.point(r.x0, r.y0), self.point(r.x1, r.y1))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Ink(Stroke),
    /// `more` is what a newer version stored after that. It is kept, and otherwise ignored.
    Image { asset: Id, rect: Rect, more: Vec<u8> },
    /// Something a newer version wrote. Kept and moved around untouched, never drawn. `asset` is the image it uses.
    Unknown { kind: i64, asset: Option<Id>, data: Vec<u8> },
}

/// Optional construction data, never the source of the visible ink. `kind` is
/// the stable tool number, and `control` is relative to the two drag anchors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeForm {
    pub kind: u8,
    pub dashed: bool,
    pub start: (f32, f32),
    pub end: (f32, f32),
    pub control: (f32, f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapePart {
    pub form: ShapeForm,
    pub group: Id,
    pub count: u16,
}

impl ShapePart {
    // Never reconstruct missing strokes. A partial selection, an erased dash,
    // or a member edited separately (even in an older build) is ordinary ink.
    pub(crate) fn complete<'a>(mut items: impl Iterator<Item = &'a Item>) -> Option<(Self, &'a Stroke)> {
        let first = items.next()?;
        let part = *first.shape.as_deref()?;
        let ink = first.stroke()?;
        let mut count = 1;
        for item in items {
            let s = item.stroke()?;
            if item.shape.as_deref() != Some(&part) || s.color != ink.color
                || s.highlighter != ink.highlighter || s.width_pt != ink.width_pt { return None; }
            count += 1;
        }
        (count == usize::from(part.count)).then_some((part, ink))
    }
}

/// Anything placed on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: Id,
    /// Stacking order within the page; later is on top.
    pub z: i64,
    pub bounds: Rect,
    pub body: Body,
    pub shape: Option<Box<ShapePart>>,
}

impl Item {
    pub fn ink(id: Id, z: i64, mut s: Stroke) -> Item {
        s.samples.iter_mut().for_each(quantize);
        Item { id, z, shape: None, bounds: ink_bounds(&s), body: Body::Ink(s) }
    }
    pub(crate) fn with_form(mut self, form: Option<ShapeForm>) -> Self {
        self.shape = form.map(|form| Box::new(ShapePart { form, group: self.id, count: 1 }));
        self
    }
    pub fn image(id: Id, z: i64, asset: Id, rect: Rect) -> Item {
        Item { id, z, shape: None, bounds: rect, body: Body::Image { asset, rect, more: vec![] } }
    }
    pub fn transformed(&self, t: Xform) -> Item {
        let mut out = self.clone();
        match &mut out.body {
            Body::Ink(s) => {
                for p in &mut s.samples {
                    (p.x, p.y) = t.point(p.x, p.y);
                }
                s.width_pt *= (t.sx * t.sy).abs().sqrt();
                s.samples.iter_mut().for_each(quantize);
                out.bounds = ink_bounds(s);
                if t.sx == t.sy && t.sx > 0. {
                    if let Some(part) = &mut out.shape {
                        let f = &mut part.form;
                        f.start = t.point(f.start.0, f.start.1);
                        f.end = t.point(f.end.0, f.end.1);
                    }
                } else { out.shape = None; }
            }
            Body::Image { rect, .. } => {
                *rect = t.rect(*rect);
                out.bounds = *rect;
            }
            Body::Unknown { .. } => out.bounds = t.rect(self.bounds),
        }
        out
    }
    pub fn stroke(&self) -> Option<&Stroke> {
        match &self.body {
            Body::Ink(s) => Some(s),
            _ => None,
        }
    }
    pub fn is_highlighter(&self) -> bool {
        self.stroke().is_some_and(|s| s.highlighter)
    }
}

pub fn ink_bounds(s: &Stroke) -> Rect {
    let mut b = Rect::EMPTY;
    for p in &s.samples {
        let r = radius(s, p.p);
        b = b.union(&Rect { x0: p.x - r, y0: p.y - r, x1: p.x + r, y1: p.y + r });
    }
    b
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lines {
    Blank,
    Ruled,
    Horizontal,
    Vertical,
    Grid,
    Dotted,
    Keywords,
    Columns,
    Checklist,
}

/// How a page looks, as far as this version can tell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub start: WritingStart,
    pub paper: [u8; 3],
    pub lines: Lines,
    pub spacing: f32,
    /// Vertical position of the ruling within one line, in written points.
    pub rule_offset: f32,
    pub line_color: [u8; 3],
    pub margin: bool,
    pub margin_color: [u8; 3],
}

impl Default for Look {
    fn default() -> Self {
        Look {
            start: WritingStart::LEFT,
            paper: defaults::PAGE,
            lines: Lines::Ruled,
            spacing: defaults::RULE_SPACING_PT,
            rule_offset: 0.,
            line_color: defaults::RULE,
            margin: true,
            margin_color: defaults::MARGIN,
        }
    }
}

// Relative luminance in linear sRGB. Evaluated once per guide colour per
// band or PDF sheet, not for individual rows, dots or ink samples.
fn guide_contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let luminance = |rgb: [u8; 3]| {
        let [r, g, b] = rgb.map(|c| {
            let x = f32::from(c) / 255.;
            if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (luminance(a), luminance(b));
    a.max(b) / a.min(b)
}

impl Lines {
    pub fn horizontal(self) -> bool {
        matches!(self, Self::Ruled | Self::Horizontal | Self::Grid)
    }
    pub fn vertical(self) -> bool {
        matches!(self, Self::Vertical | Self::Grid)
    }
    pub fn axes(horizontal: bool, vertical: bool) -> Self {
        match (horizontal, vertical) {
            (true, true) => Self::Grid,
            (true, false) => Self::Horizontal,
            (false, true) => Self::Vertical,
            (false, false) => Self::Blank,
        }
    }
}

/// The three old presets must round-trip exactly; all other steps are metric.
pub const DISTANCES_MM10: [u16; 10] = [50, 60, 70, 85, 100, 117, 130, 148, 170, 200];
pub fn distance_pt(mm10: u16) -> f32 {
    match mm10 {
        85 => defaults::NARROW_SPACING_PT,
        117 => defaults::RULE_SPACING_PT,
        148 => defaults::WIDE_SPACING_PT,
        _ => f32::from(mm10) * 72. / 254.,
    }
}

impl Look {
    /// PageStyle always writes the historical line and margin defaults. Treat those
    /// as automatic, not as overrides. Never write the display mix back to storage.
    pub fn guide_color(&self, original: [u8; 3]) -> [u8; 3] {
        use defaults::*;
        let margin = original == SCREEN_MARGIN;
        if margin && self.margin_color != MARGIN { return self.margin_color; }
        if !margin && self.line_color != RULE { return self.line_color; }
        // Black needs about 30% rather than 22% for a fine line. Keep its
        // established colours, as well as dark gray's, byte for byte.
        if self.paper == NEW_PAGE_PAPER || self.paper == [0; 3] { return original; }
        let [r, g, b] = self.paper.map(u32::from);
        let light = (21 * r + 72 * g + 7 * b) >= 12800;
        let (target, mut percent) = match (light, margin) {
            (true, true) => ([145, 0, 0], 35),
            (false, true) => ([160, 112, 112], 45),
            (true, false) => ([42, 74, 88], 22),
            (false, false) => ([159, 196, 212], 16),
        };
        if matches!(original, SCREEN_DOT | SCREEN_CHECK) { percent *= 2; }
        let mix = |to: [u32; 3], share: u32| std::array::from_fn(|i| {
            ((u32::from(self.paper[i]) * (100 - share) + to[i] * share + 50) / 100) as u8
        });
        let color = mix(target, percent);
        // A middle tone or saturated custom paper can be almost the tint
        // itself. Fall back only if contrast drops below the fine-line floor.
        if guide_contrast(self.paper, color) >= 1.4 { return color; }
        let lighter = mix([255; 3], percent.max(30));
        let darker = mix([0; 3], percent.max(30));
        if guide_contrast(self.paper, lighter) > guide_contrast(self.paper, darker) { lighter } else { darker }
    }

    /// A Look can also be constructed directly. Never step a drawing loop by unchecked data.
    pub fn rule_spacing_pt(&self) -> f32 {
        if good_spacing(&self.spacing) { self.spacing } else { defaults::RULE_SPACING_PT }
    }

    /// Spacing previews can be narrower than the saved offset.
    pub fn rule_offset_pt(&self) -> f64 {
        if self.rule_offset.is_finite() && self.rule_offset >= 0. {
            f64::from(self.rule_offset % self.rule_spacing_pt())
        } else { 0. }
    }

    /// The keys always written, including on pages without optional settings.
    fn known(&self) -> [(&'static str, String); 6] {
        let lines = match self.lines {
            Lines::Blank => "blank",
            Lines::Ruled => "ruled",
            Lines::Horizontal => "horizontal",
            Lines::Vertical => "vertical",
            Lines::Grid => "grid",
            // Build 30 keeps an unknown value verbatim and shows ruled paper. Don't
            // claim "dots": old libraries already use that as an unknown token.
            Lines::Dotted => "dotted",
            Lines::Keywords => "keywords",
            Lines::Columns => "columns",
            Lines::Checklist => "checklist",
        };
        [
            ("paper", hex(self.paper)),
            ("lines", lines.into()),
            ("spacing", self.spacing.to_string()),
            ("line", hex(self.line_color)),
            ("margin", (self.margin as u8).to_string()),
            ("margin_color", hex(self.margin_color)),
        ]
    }

    /// Changes nothing if this version does not know the key or cannot read the value.
    fn read(&mut self, key: &str, v: &str) {
        match key {
            "paper" => self.paper = unhex(v).unwrap_or(self.paper),
            "lines" => self.lines = match v {
                "blank" => Lines::Blank,
                "ruled" => Lines::Ruled,
                "horizontal" => Lines::Horizontal,
                "vertical" => Lines::Vertical,
                "grid" => Lines::Grid,
                "dotted" => Lines::Dotted,
                "keywords" => Lines::Keywords,
                "columns" => Lines::Columns,
                "checklist" => Lines::Checklist,
                _ => self.lines,
            },
            "spacing" => self.spacing = v.parse().ok().filter(good_spacing).unwrap_or(self.spacing),
            "line" => self.line_color = unhex(v).unwrap_or(self.line_color),
            "margin" => self.margin = match v {
                "0" => false,
                "1" => true,
                _ => self.margin,
            },
            "margin_color" => self.margin_color = unhex(v).unwrap_or(self.margin_color),
            _ => {}
        }
    }
}

fn good_spacing(v: &f32) -> bool {
    (2.0..=500.0).contains(v)
}

/// The size of a sheet of paper, in points (1/72 inch), like everything on a page.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Size {
    #[default]
    A4,
    Custom(f32, f32),
}

impl Size {
    /// Width and height.
    pub fn points(self) -> (f32, f32) {
        match self {
            Size::A4 => (595.28, 841.89), // 210 by 297 mm
            Size::Custom(w, h) => (w, h),
        }
    }
    fn good(&self) -> bool {
        // From 1 to 200 inches, the largest page that every PDF reader takes.
        let good = |v: f32| (72.0..=14400.0).contains(&v);
        good(self.points().0) && good(self.points().1)
    }
    fn read(v: &str) -> Option<Size> {
        if v == "a4" {
            return Some(Size::A4);
        }
        let (w, h) = v.split_once('x')?;
        Some(Size::Custom(w.parse().ok()?, h.parse().ok()?)).filter(Size::good)
    }
}

/// Keys about what is on a page, which no other page and no default may get.
const FOR_ONE_PAGE: [&str; 8] = ["date", "breaks", "keep", "edge", "rule_offset",
    "title_font", "title_size", "title_color"];
const MAX_BREAKS: usize = 1000;
/// In all groups of a page together.
const MAX_KEPT: usize = 10_000;

/// A million points are over a thousand sheets.
fn good_break(y: &f32) -> bool {
    *y > 0.0 && *y <= 1e6
}

/// The style of a page: `key=value` parts with ";" between them. The text is what counts. It has all that a newer
/// version wrote, also what this one cannot read, and only choosing a value for a key changes the parts with that key.
#[derive(Clone, Debug, PartialEq)]
pub struct PageStyle {
    text: String,
    look: Look,
}

impl Default for PageStyle {
    fn default() -> Self {
        PageStyle::decode("")
    }
}

/// `key` in `key=value`, or all of it if there is no value.
fn key_of(part: &str) -> &str {
    part.split_once('=').map_or(part, |p| p.0)
}

impl PageStyle {
    /// What is missing, or cannot be read, looks like the default. What is missing is added, so that the page keeps
    /// this look if the defaults ever change.
    pub fn decode(s: &str) -> PageStyle {
        let mut p = PageStyle { text: s.into(), look: Look::default() };
        for (key, value) in s.split(';').filter_map(|part| part.split_once('=')) {
            p.look.read(key, value);
        }
        p.look.start = WritingStart::read(s).unwrap_or_default();
        // Optional, like the writing start. Resolve only after reading spacing.
        p.look.rule_offset = p.read_rule_offset();
        for (key, value) in Look::default().known() {
            if s.split(';').all(|part| key_of(part) != key) {
                p.put(key, Some(&value));
            }
        }
        p
    }
    pub fn encode(&self) -> String {
        self.text.clone()
    }
    /// Inspect the encoded style without allocating a copy.
    pub(crate) fn encoded_text(&self) -> &str {
        &self.text
    }
    pub fn look(&self) -> &Look {
        &self.look
    }

    /// One part in place of all with this key, or at the end if there are none. Without a value they are only removed.
    fn put(&mut self, key: &str, value: Option<&str>) {
        let new = value.map(|v| format!("{key}={v}"));
        let mut parts: Vec<&str> = self.text.split(';').filter(|_| !self.text.is_empty()).collect();
        let at = parts.iter().position(|p| key_of(p) == key).unwrap_or(parts.len());
        parts.retain(|p| key_of(p) != key);
        parts.splice(at..at, new.as_deref());
        self.text = parts.join(";");
    }
    /// The user chose a value, maybe the one that was shown already because the stored one could not be read.
    fn choose(&mut self, key: &str, f: impl FnOnce(&mut Look)) {
        f(&mut self.look);
        let value = self.look.known().into_iter().find(|k| k.0 == key).expect("one of the known keys").1;
        self.put(key, Some(&value));
    }
    /// Only these fields belong to the Background & lines panel. Direction,
    /// page size and any future keys stay with their own destination.
    pub(crate) fn copy_paper(&mut self, source: Look) {
        self.set_paper(source.paper);
        self.set_lines(source.lines);
        self.set_spacing(source.spacing);
        self.set_line_color(source.line_color);
        self.set_margin(source.margin);
        self.set_margin_color(source.margin_color);
    }

    pub fn set_paper(&mut self, v: [u8; 3]) {
        self.choose("paper", |l| l.paper = v);
    }
    pub fn set_lines(&mut self, v: Lines) {
        self.choose("lines", |l| l.lines = v);
    }
    fn read_rule_offset(&self) -> f32 {
        self.values("rule_offset").last().and_then(|v| v.parse().ok())
            .filter(|v| (0.0..self.look.spacing).contains(v)).unwrap_or(0.)
    }
    /// Ignores a distance that could not be read again.
    pub fn set_spacing(&mut self, v: f32) {
        if good_spacing(&v) {
            self.choose("spacing", |l| l.spacing = v);
            // Persist even an exact wrap to zero, not the now-invalid old offset.
            if self.look.rule_offset >= v || self.read_rule_offset() != self.look.rule_offset {
                self.look.rule_offset %= v;
                self.put("rule_offset", Some(&self.look.rule_offset.to_string()));
            }
        }
    }
    pub fn set_line_color(&mut self, v: [u8; 3]) {
        self.choose("line", |l| l.line_color = v);
    }
    pub fn set_margin(&mut self, v: bool) {
        self.choose("margin", |l| l.margin = v);
    }
    pub fn set_margin_color(&mut self, v: [u8; 3]) {
        self.choose("margin_color", |l| l.margin_color = v);
    }

    fn values<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> {
        self.text.split(';').filter_map(|part| part.split_once('=')).filter(move |p| p.0 == key).map(|p| p.1)
    }

    /// The paper that the page is divided into for a PDF. A4 if nobody chose one, or if it cannot be read.
    pub fn size(&self) -> Size {
        self.values("size").filter_map(Size::read).last().unwrap_or_default()
    }
    /// Where the user wants a new sheet to begin: distances from the top of the page, from small to large. They stay
    /// where they are when something on the page moves.
    pub fn breaks(&self) -> Vec<f32> {
        let all = self.values("breaks").flat_map(|v| v.split(','));
        let mut v: Vec<f32> = all.filter_map(|y| y.parse().ok()).filter(good_break).take(MAX_BREAKS).collect();
        v.sort_by(f32::total_cmp);
        v.dedup();
        v
    }
    /// Items that the user wants on one sheet. Some may be deleted by now, or never have been on this page. They must
    /// be ignored, but stay here in case the deleting is undone. No number is ever used again for something else.
    pub fn groups(&self) -> Vec<Vec<Id>> {
        let mut left = MAX_KEPT;
        let all = self.values("keep").flat_map(|v| v.split(','));
        let groups = all.map(|g| {
            let ids: Vec<Id> = g.split('+').filter_map(|id| id.parse().ok()).filter(|id| *id > 0).take(left).collect();
            left -= ids.len();
            ids
        });
        groups.filter(|g| g.len() > 1).collect()
    }

    // These replace all that was chosen before. They return false and change nothing if a value could not be read again
    // or there are too many.
    pub fn set_size(&mut self, v: Size) -> bool {
        let text = match v {
            Size::A4 => "a4".into(),
            Size::Custom(w, h) => format!("{w}x{h}"),
        };
        v.good() && {
            self.put("size", Some(&text));
            true
        }
    }
    pub fn set_breaks(&mut self, v: &[f32]) -> bool {
        let good = v.len() <= MAX_BREAKS && v.iter().all(good_break);
        if good {
            let mut v = v.to_vec();
            v.sort_by(f32::total_cmp);
            v.dedup();
            self.put_list("breaks", v.iter().map(f32::to_string).collect());
        }
        good
    }
    /// One item alone is no group, and is left out.
    pub fn set_groups(&mut self, v: &[Vec<Id>]) -> bool {
        let good = v.iter().map(Vec::len).sum::<usize>() <= MAX_KEPT && v.iter().flatten().all(|id| *id > 0);
        if good {
            let groups = v.iter().map(|g| {
                let mut g = g.clone();
                g.sort();
                g.dedup();
                g
            });
            let text = |g: Vec<Id>| g.iter().map(Id::to_string).collect::<Vec<_>>().join("+");
            self.put_list("keep", groups.filter(|g| g.len() > 1).map(text).collect());
        }
        good
    }
    fn put_list(&mut self, key: &str, v: Vec<String>) {
        self.put(key, Some(v.join(",")).as_deref().filter(|v| !v.is_empty()));
    }

    /// All ids in the groups of a style, also those beyond what `groups` returns.
    pub(crate) fn kept_ids(text: &str) -> impl Iterator<Item = Id> + '_ {
        let values = text.split(';').filter_map(|p| p.split_once('=')).filter(|p| p.0 == "keep").map(|p| p.1);
        values.flat_map(|v| v.split([',', '+'])).filter_map(|id| id.parse().ok())
    }

    /// `text` without the parts that are about what is on one page.
    pub fn text_for_any_page(text: &str) -> String {
        text.split(';').filter(|p| !FOR_ONE_PAGE.contains(&key_of(p))).collect::<Vec<_>>().join(";")
    }

    /// The same look and paper for a new page. Leaves out breaks, groups and the keys that are not known here: they may
    /// be about what is on the old page, and there they stay.
    pub fn for_new_page(&self) -> PageStyle {
        let known = self.look.known();
        let parts: Vec<&str> = self.text.split(';').filter(|p| key_of(p) == "size" || known.iter().any(|k| k.0 == key_of(p))).collect();
        let mut next = PageStyle { text: parts.join(";"), look: self.look };
        next.look.start = WritingStart::LEFT;
        next.look.rule_offset = 0.;
        if self.look.start.right() {
            next.set_start(WritingStart::RIGHT);
        } else if self.values("dir").any(|d| d == "ltr") {
            next.set_start(WritingStart::LEFT);
        }
        next
    }
}

pub fn hex(c: [u8; 3]) -> String {
    format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}
pub fn unhex(s: &str) -> Option<[u8; 3]> {
    let s = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(s, 16).ok().filter(|_| s.len() == 6)?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Notebook,
    Section,
    Page,
    /// Something a newer version made. It can be listed, renamed, moved, deleted and restored, but not opened.
    Other(i64),
}

impl Kind {
    pub fn from_code(code: i64) -> Kind {
        match code {
            1 => Kind::Notebook,
            2 => Kind::Section,
            3 => Kind::Page,
            _ => Kind::Other(code),
        }
    }
    pub fn code(self) -> i64 {
        match self {
            Kind::Notebook => 1,
            Kind::Section => 2,
            Kind::Page => 3,
            Kind::Other(code) => code,
        }
    }
}

/// A notebook, section or page.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: Id,
    pub parent: Option<Id>,
    pub kind: Kind,
    pub name: String,
    /// Order among siblings.
    pub pos: f64,
    /// How far a page is indented under the page above it: 0 is a page, 1 a subpage, 2 below that.
    pub level: i64,
    pub color: [u8; 3],
    pub created: i64,
    /// When it was deleted; deleted things stay recoverable.
    pub deleted: Option<i64>,
    pub style: PageStyle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PenKind {
    Pen,
    Highlighter,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pen {
    pub kind: PenKind,
    pub color: [u8; 3],
    pub width_mm: f32,
}

pub const HIGHLIGHT_ALPHA: f32 = 0.45;

pub fn default_pens() -> Vec<Pen> {
    let mut v: Vec<Pen> = defaults::PENS.iter().map(|p| Pen { kind: PenKind::Pen, color: p.color, width_mm: p.width_mm }).collect();
    v.push(Pen { kind: PenKind::Highlighter, color: [0xFF, 0xF4, 0x21], width_mm: 5.0 });
    v
}

pub fn encode_pens(p: &[Pen]) -> String {
    p.iter()
        .map(|p| format!("{},{},{}", if p.kind == PenKind::Pen { "pen" } else { "hl" }, hex(p.color), p.width_mm))
        .collect::<Vec<_>>()
        .join(";")
}
pub fn decode_pens(s: &str) -> Vec<Pen> {
    s.split(';')
        .filter_map(|p| {
            let mut f = p.split(',');
            Some(Pen {
                kind: if f.next()? == "hl" { PenKind::Highlighter } else { PenKind::Pen },
                color: unhex(f.next()?)?,
                width_mm: f.next()?.parse().ok().filter(|w: &f32| (0.05..=50.0).contains(w))?,
            })
        })
        .collect()
}

// ---- edits -------------------------------------------------------------------------------------

/// One reversible change: what was there before and what is there after.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Item { page: Id, id: Id, before: Option<Arc<Item>>, after: Option<Arc<Item>> },
    Node { id: Id, before: Option<Box<Node>>, after: Option<Box<Node>> },
    Setting { key: String, before: String, after: String },
}

impl Change {
    pub fn reversed(&self) -> Change {
        match self.clone() {
            Change::Item { page, id, before, after } => Change::Item { page, id, before: after, after: before },
            Change::Node { id, before, after } => Change::Node { id, before: after, after: before },
            Change::Setting { key, before, after } => Change::Setting { key, before: after, after: before },
        }
    }
}

pub type Edit = Vec<Change>;

/// Undo and redo for the whole library. Belongs to one `Store`: closing that removes the images that nothing uses,
/// so after opening a library start with a new one.
#[derive(Default)]
pub struct History {
    done: Vec<Edit>,
    undone: Vec<Edit>,
}

pub(crate) const MAX_UNDO: usize = 1000;

impl History {
    pub fn push(&mut self, e: Edit) {
        if e.is_empty() {
            return;
        }
        self.undone.clear();
        self.done.push(e);
        if self.done.len() > MAX_UNDO {
            self.done.remove(0);
        }
    }
    /// The changes to apply to undo the last edit.
    pub fn undo(&mut self) -> Option<Edit> {
        let e = self.done.pop()?;
        let r = e.iter().rev().map(Change::reversed).collect();
        self.undone.push(e);
        Some(r)
    }
    pub fn redo(&mut self) -> Option<Edit> {
        let e = self.undone.pop()?;
        self.done.push(e.clone());
        Some(e)
    }
    pub fn can_undo(&self) -> bool {
        !self.done.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }
    /// After something is deleted for good, edits that mention it can no longer be replayed.
    pub fn clear(&mut self) {
        self.done.clear();
        self.undone.clear();
    }
}

// ---- ink on disk -------------------------------------------------------------------------------

pub const KIND_INK: i64 = 1;
pub const KIND_IMAGE: i64 = 2;
const INK_V1: u8 = 1;
/// Stored precision: 1/256 pt, about a thousandth of a millimetre.
pub(crate) const GRID: f32 = 256.0;
const PRESSURE: f32 = 1024.0;

/// Rounds to what is stored, so a page looks identical before and after reopening it.
pub fn quantize(p: &mut Sample) {
    p.x = (p.x * GRID).round() / GRID;
    p.y = (p.y * GRID).round() / GRID;
    p.p = (p.p.clamp(0.0, 1.0) * PRESSURE).round() / PRESSURE;
}

fn put(out: &mut Vec<u8>, v: i64) {
    let mut z = ((v << 1) ^ (v >> 63)) as u64;
    while z >= 0x80 {
        out.push(z as u8 | 0x80);
        z >>= 7;
    }
    out.push(z as u8);
}
fn get(d: &mut &[u8]) -> Option<i64> {
    let (mut v, mut shift) = (0u64, 0);
    loop {
        let (&b, rest) = d.split_first()?;
        *d = rest;
        if shift >= 64 {
            return None;
        }
        if shift == 63 && b > 1 {
            return None;
        }
        v |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Some((v >> 1) as i64 ^ -((v & 1) as i64));
        }
        shift += 7;
    }
}

pub fn encode_ink(s: &Stroke) -> Vec<u8> {
    let mut o = Vec::with_capacity(16 + s.samples.len() * 5);
    o.push(INK_V1);
    o.push(s.highlighter as u8);
    o.extend(s.color);
    o.extend(s.width_pt.to_le_bytes());
    put(&mut o, s.samples.len() as i64);
    let mut last = [0i64; 3];
    for p in &s.samples {
        let now = [(p.x * GRID).round() as i64, (p.y * GRID).round() as i64, (p.p * PRESSURE).round() as i64];
        for i in 0..3 {
            put(&mut o, now[i] - last[i]);
        }
        last = now;
    }
    o
}

pub fn decode_ink(mut d: &[u8]) -> Option<Stroke> {
    // A flag that is not known here would be lost when the stroke is saved again.
    if d.len() < 10 || d[0] != INK_V1 || d[1] > 1 {
        return None;
    }
    let (highlighter, color) = (d[1] == 1, [d[2], d[3], d[4]]);
    let width_pt = f32::from_le_bytes(d[5..9].try_into().ok()?);
    d = &d[9..];
    let n = get(&mut d)?;
    if n < 0 || n as usize > d.len() || !(width_pt.is_finite() && width_pt > 0.0) {
        return None;
    }
    let mut samples = Vec::with_capacity(n as usize);
    let mut a = [0i64; 3];
    for _ in 0..n {
        for v in &mut a {
            *v = v.checked_add(get(&mut d)?)?;
        }
        samples.push(Sample { x: a[0] as f32 / GRID, y: a[1] as f32 / GRID, p: a[2] as f32 / PRESSURE });
    }
    // Anything left over means this is not what we think it is; keep the original bytes instead.
    (d.is_empty() && samples.iter().all(|s| (0.0..=1.0).contains(&s.p))).then_some(Stroke { samples, color, width_pt, highlighter })
}

pub fn encode_body(b: &Body) -> (i64, Vec<u8>) {
    match b {
        Body::Ink(s) => (KIND_INK, encode_ink(s)),
        Body::Image { asset, rect, more } => {
            let mut o = vec![1u8];
            o.extend(asset.to_le_bytes());
            for v in [rect.x0, rect.y0, rect.x1, rect.y1] {
                o.extend(v.to_le_bytes());
            }
            o.extend(more);
            (KIND_IMAGE, o)
        }
        Body::Unknown { kind, data, .. } => (*kind, data.clone()),
    }
}

/// `asset` is what was stored next to the data, for items that this version cannot read.
pub fn decode_body(kind: i64, asset: Option<Id>, d: &[u8]) -> Body {
    let known = match kind {
        KIND_INK => decode_ink(d).map(Body::Ink),
        KIND_IMAGE if d.len() >= 25 && d[0] == 1 => {
            let f = |i: usize| f32::from_le_bytes(d[9 + i * 4..13 + i * 4].try_into().unwrap());
            let asset = i64::from_le_bytes(d[1..9].try_into().unwrap());
            Some(Body::Image { asset, rect: Rect { x0: f(0), y0: f(1), x1: f(2), y1: f(3) }, more: d[25..].to_vec() })
        }
        _ => None,
    };
    known.unwrap_or_else(|| Body::Unknown { kind, asset, data: d.to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wavy(n: usize) -> Stroke {
        let samples = (0..n)
            .map(|i| Sample { x: 100.3 + i as f32 * 0.7, y: 90000.1 + (i as f32 * 0.3).sin() * 9.0, p: (i % 11) as f32 / 10.0 })
            .collect();
        Stroke { samples, color: [0x75, 0xBF, 0xFF], width_pt: 0.992, highlighter: false }
    }

    #[test]
    fn ink_survives_a_round_trip_exactly() {
        for n in [1, 2, 500] {
            let i = Item::ink(1, 1, wavy(n));
            let s = i.stroke().unwrap();
            assert_eq!(&decode_ink(&encode_ink(s)).unwrap(), s);
        }
    }

    #[test]
    fn damaged_or_newer_data_is_kept_not_lost() {
        let mut d = encode_ink(&wavy(20));
        d[0] = 9;
        assert_eq!(encode_body(&decode_body(KIND_INK, None, &d)), (KIND_INK, d.clone()));
        for cut in 0..d.len() {
            d[0] = INK_V1;
            decode_body(KIND_INK, None, &d[..cut]);
        }
        assert_eq!(encode_body(&decode_body(77, None, b"future")), (77, b"future".to_vec()));
    }

    #[test]
    fn a_wrong_point_count_is_not_silently_truncated() {
        let mut d = encode_ink(&wavy(20));
        d[9] = 10; // 5 points instead of 20
        assert!(decode_ink(&d).is_none());
        assert_eq!(encode_body(&decode_body(KIND_INK, None, &d)).1, d);
    }

    #[test]
    fn styles_and_pens_round_trip() {
        let mut s = PageStyle::default();
        s.set_lines(Lines::Grid);
        s.set_spacing(14.17);
        s.set_margin(false);
        s.set_paper([1, 2, 3]);
        s.set_line_color([4, 5, 6]);
        s.set_margin_color([7, 8, 9]);
        let look = Look { start: WritingStart::LEFT, paper: [1, 2, 3], lines: Lines::Grid, spacing: 14.17, rule_offset: 0., line_color: [4, 5, 6], margin: false, margin_color: [7, 8, 9] };
        assert_eq!((s.look(), s.encode().split(';').count()), (&look, 6));
        assert_eq!(PageStyle::decode(&s.encode()), s);
        let odd = PageStyle::decode("future=1;spacing=junk");
        assert_eq!(odd.look(), PageStyle::default().look());
        assert!(odd.encode().starts_with("future=1;spacing=junk;paper="));
        assert_eq!(PageStyle::decode(&odd.encode()), odd);
        assert_eq!(decode_pens(&encode_pens(&default_pens())), default_pens());
    }

    #[test]
    fn rule_offset_is_optional_and_belongs_to_one_page() {
        let old = "paper=201F1E;lines=ruled;spacing=33.12;line=133B57;margin=1;margin_color=910000";
        assert_eq!(PageStyle::decode(old).encode(), old);
        for bad in ["-1", "NaN", "inf", "33.12", "44", "", "bad"] {
            let raw = format!("rule_offset={bad};{old}");
            let style = PageStyle::decode(&raw);
            assert_eq!(style.look().rule_offset, 0.);
            assert_eq!(style.encode(), raw);
        }
        let mut style = PageStyle::decode(&format!("rule_offset=13.0;{old}"));
        style.set_lines(Lines::Grid);
        style.set_margin(false);
        style.set_spacing(24.);
        assert_eq!(style.look().rule_offset_pt(), 13.);
        assert!(style.encode().starts_with("rule_offset=13.0;"));
        let child = style.for_new_page();
        assert_eq!(child.look().rule_offset_pt(), 0.);
        assert!(!child.encode().contains("rule_offset"));
        style.set_spacing(6.);
        assert_eq!(style.look().rule_offset_pt(), 1.);
        assert_eq!(PageStyle::decode(&style.encode()), style);

        let mut exact = PageStyle::decode("spacing=33.12;rule_offset=24");
        exact.set_spacing(24.);
        assert!(exact.encode().starts_with("spacing=24;rule_offset=0;"));
        assert_eq!(PageStyle::decode(&exact.encode()), exact);
    }

    #[test]
    fn only_choosing_a_value_replaces_what_could_not_be_read() {
        // Whatever is not chosen stays as it is, with repeated and empty parts.
        let odd = "x=1;lines=grid;lines=dots;x=2;;later;paper=;spacing=20;margin=1;line=000000;margin_color=000000";
        let mut s = PageStyle::decode(odd);
        assert_eq!((s.encode().as_str(), s.look().lines), (odd, Lines::Grid));
        s.set_margin(false);
        assert_eq!(s.encode(), odd.replace("margin=1", "margin=0"));
        for bad in [f32::NAN, f32::INFINITY, -1.0, 0.0, 501.0] {
            s.set_spacing(bad);
        }
        assert_eq!((s.look().spacing, s.encode()), (20.0, odd.replace("margin=1", "margin=0")));
        s.set_lines(Lines::Grid);
        assert_eq!(s.encode(), odd.replace("margin=1", "margin=0").replace("lines=grid;lines=dots", "lines=grid"));
        // Also the default, at once or after something else.
        for first in [None, Some(Lines::Grid)] {
            let mut s = PageStyle::decode("lines=dots");
            assert_eq!(s.look().lines, Lines::Ruled);
            first.into_iter().for_each(|l| s.set_lines(l));
            s.set_lines(Lines::Ruled);
            assert!(s.encode().starts_with("lines=ruled;") && !s.encode().contains("dots"));
        }
    }

    #[test]
    fn paper_axes_distances_and_unknown_keys_round_trip() {
        for (h, v, lines) in [(false, false, Lines::Blank), (true, false, Lines::Horizontal),
            (false, true, Lines::Vertical), (true, true, Lines::Grid)] {
            assert_eq!(Lines::axes(h, v), lines);
            assert_eq!((lines.horizontal(), lines.vertical()), (h, v));
            for n in DISTANCES_MM10 {
                let mut style = PageStyle::decode("dir=rtl;future=keep;breaks=415;rule_offset=12");
                style.set_lines(lines);
                style.set_spacing(distance_pt(n));
                style.set_paper([62, 17, 136]);
                assert_eq!(PageStyle::decode(&style.encode()), style);
                assert!(style.encode().starts_with("dir=rtl;future=keep;breaks=415;rule_offset=12;"));
                assert_eq!(style.for_new_page().look().lines, lines);
            }
        }
        assert_eq!([85, 117, 148].map(distance_pt), [24., 33.12, 42.]);
        for kind in [Lines::Keywords, Lines::Columns, Lines::Checklist, Lines::Dotted] {
            assert!(!kind.horizontal() && !kind.vertical());
        }
    }

    #[test]
    fn paper_guide_contrast_and_custom_overrides() {
        use defaults::*;
        let black = Look::default();
        let proposal = guide_contrast([0; 3], [35, 43, 47]); // 22% toward #9FC4D4
        let actual = guide_contrast([0; 3], black.guide_color(SCREEN_RULE));
        assert!((1.45..1.47).contains(&proposal) && (1.84..1.85).contains(&actual));
        for original in [SCREEN_RULE, SCREEN_DOT, SCREEN_CHECK, SCREEN_MARGIN] {
            let gray = Look { paper: NEW_PAGE_PAPER, ..black };
            assert_eq!(gray.guide_color(original), original);
            for r in (0..=255).step_by(17) {
                for g in (0..=255).step_by(17) {
                    for b in (0..=255).step_by(17) {
                        let look = Look { paper: [r, g, b], ..black };
                        let guide = look.guide_color(original);
                        assert!(guide_contrast(look.paper, guide) >= 1.4, "{:?} {:?}", look.paper, guide);
                    }
                }
            }
        }
        let custom = PageStyle::decode("line=9C1A28;margin_color=FF11BB;paper=FFFFFF");
        assert_eq!(custom.look().guide_color(SCREEN_RULE), [156, 26, 40]);
        assert_eq!(custom.look().guide_color(SCREEN_MARGIN), [255, 17, 187]);
    }

    #[test]
    fn paper_breaks_and_groups_keep_out_what_cannot_be_read_again() {
        let old = PageStyle::default();
        assert_eq!((old.size(), old.breaks(), old.groups()), (Size::A4, vec![], vec![]));
        let mut s = PageStyle::decode("new=1");
        assert!(s.set_size(Size::Custom(72.0, 14400.0)) && s.set_breaks(&[9.5, 0.1, 9.5]) && s.set_groups(&[vec![5, 4, 5], vec![6], vec![]]));
        let good = s.clone();
        assert_eq!((s.size(), s.breaks(), s.groups()), (Size::Custom(72.0, 14400.0), vec![0.1, 9.5], vec![vec![4, 5]]));
        assert_eq!(PageStyle::decode(&s.encode()), s);
        let twice = PageStyle::decode("size=100x200;breaks=9;size=300x400;keep=1+2;size=1x1;breaks=7;keep=3+4");
        assert_eq!((twice.size(), twice.breaks(), twice.groups()), (Size::Custom(300.0, 400.0), vec![7.0, 9.0], vec![vec![1, 2], vec![3, 4]]));
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -0.0, -700.0, 1e-40, 2e7] {
            assert!(!s.set_size(Size::Custom(bad, 700.0)) && !s.set_size(Size::Custom(700.0, bad)), "{bad}");
            // Only just more than nothing is a place on the page.
            assert_eq!(s.clone().set_breaks(&[100.0, bad]), bad == 1e-40, "{bad}");
        }
        assert!(!s.set_breaks(&vec![1.0; MAX_BREAKS + 1]));
        assert!(!s.set_groups(&[vec![1, 0]]) && !s.set_groups(&[vec![1, -2]]) && !s.set_groups(&vec![vec![1, 2]; MAX_KEPT / 2 + 1]));
        assert_eq!(s, good);
        // As many as are allowed can be read again, all of them.
        let (breaks, ids): (Vec<f32>, Vec<Id>) = ((1..=MAX_BREAKS).map(|y| y as f32).collect(), (1..=MAX_KEPT as Id).collect());
        assert!(s.set_breaks(&breaks) && s.set_groups(&[ids.clone()]));
        assert_eq!((s.breaks(), s.groups()), (breaks, vec![ids]));
        let more: Vec<String> = (1..=MAX_BREAKS + 5).map(|y| y.to_string()).collect();
        assert_eq!(PageStyle::decode(&format!("breaks={}", more.join(","))).breaks().len(), MAX_BREAKS);
        assert!(s.set_breaks(&[]) && s.set_groups(&[vec![8]]) && s.set_size(Size::A4));
        assert!(s.encode().starts_with("new=1;") && s.encode().ends_with(";size=a4"));
    }

    #[test]
    fn undo_and_redo_walk_the_same_path() {
        let c = |a: &str, b: &str| vec![Change::Setting { key: "k".into(), before: a.into(), after: b.into() }];
        let mut h = History::default();
        h.push(c("a", "b"));
        h.push(c("b", "c"));
        assert_eq!(h.undo(), Some(c("c", "b")));
        assert_eq!(h.undo(), Some(c("b", "a")));
        assert_eq!(h.undo(), None);
        assert_eq!(h.redo(), Some(c("a", "b")));
        h.push(c("b", "x"));
        assert!(!h.can_redo());
    }

    #[test]
    fn moving_and_scaling() {
        let i = Item::ink(1, 1, wavy(30));
        let t = Xform::fit(i.bounds, Rect { x0: 0.0, y0: 0.0, x1: i.bounds.w() * 2.0, y1: i.bounds.h() * 2.0 });
        let j = i.transformed(t);
        assert!((j.stroke().unwrap().width_pt - 1.984).abs() < 1e-3);
        assert!(j.bounds.x0.abs() < 0.1 && (j.bounds.w() - i.bounds.w() * 2.0).abs() < 0.1);
    }
}
