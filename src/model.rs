//! What notes are made of, and how ink is written to disk.

use crate::defaults;
use crate::ink::{radius, Sample, Stroke};
use std::sync::Arc;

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
    pub dx: f32,
    pub dy: f32,
}

impl Xform {
    pub const ID: Xform = Xform { sx: 1.0, sy: 1.0, dx: 0.0, dy: 0.0 };
    pub fn shift(dx: f32, dy: f32) -> Xform {
        Xform { sx: 1.0, sy: 1.0, dx, dy }
    }
    /// Maps rectangle `a` onto rectangle `b`.
    pub fn fit(a: Rect, b: Rect) -> Xform {
        let (sx, sy) = (b.w() / a.w().max(1e-3), b.h() / a.h().max(1e-3));
        Xform { sx, sy, dx: b.x0 - a.x0 * sx, dy: b.y0 - a.y0 * sy }
    }
    pub fn point(&self, x: f32, y: f32) -> (f32, f32) {
        (x * self.sx + self.dx, y * self.sy + self.dy)
    }
    pub fn rect(&self, r: Rect) -> Rect {
        Rect::new(self.point(r.x0, r.y0), self.point(r.x1, r.y1))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Ink(Stroke),
    Image { asset: Id, rect: Rect },
    /// Something a newer version wrote. Kept and moved around untouched, never drawn. `asset` is the image it uses.
    Unknown { kind: i64, asset: Option<Id>, data: Vec<u8> },
}

/// Anything placed on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: Id,
    /// Stacking order within the page; later is on top.
    pub z: i64,
    pub bounds: Rect,
    pub body: Body,
}

impl Item {
    pub fn ink(id: Id, z: i64, mut s: Stroke) -> Item {
        s.samples.iter_mut().for_each(quantize);
        Item { id, z, bounds: ink_bounds(&s), body: Body::Ink(s) }
    }
    pub fn image(id: Id, z: i64, asset: Id, rect: Rect) -> Item {
        Item { id, z, bounds: rect, body: Body::Image { asset, rect } }
    }
    pub fn transformed(&self, t: Xform) -> Item {
        let mut out = self.clone();
        match &mut out.body {
            Body::Ink(s) => {
                for p in &mut s.samples {
                    (p.x, p.y) = t.point(p.x, p.y);
                }
                s.width_pt *= (t.sx * t.sy).abs().sqrt();
                return Item::ink(self.id, self.z, s.clone());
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
    Grid,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageStyle {
    pub paper: [u8; 3],
    pub lines: Lines,
    pub spacing: f32,
    pub line_color: [u8; 3],
    pub margin: bool,
    pub margin_color: [u8; 3],
}

impl Default for PageStyle {
    fn default() -> Self {
        PageStyle {
            paper: defaults::PAGE,
            lines: Lines::Ruled,
            spacing: defaults::RULE_SPACING_PT,
            line_color: defaults::RULE,
            margin: true,
            margin_color: defaults::MARGIN,
        }
    }
}

impl PageStyle {
    pub fn encode(&self) -> String {
        let l = match self.lines {
            Lines::Blank => "blank",
            Lines::Ruled => "ruled",
            Lines::Grid => "grid",
        };
        format!(
            "paper={};lines={l};spacing={};line={};margin={};margin_color={}",
            hex(self.paper), self.spacing, hex(self.line_color), self.margin as u8, hex(self.margin_color)
        )
    }
    /// Unknown keys are ignored and missing ones keep their default.
    pub fn decode(s: &str) -> PageStyle {
        let mut p = PageStyle::default();
        for (k, v) in s.split(';').filter_map(|kv| kv.split_once('=')) {
            match k {
                "paper" => p.paper = unhex(v).unwrap_or(p.paper),
                "lines" => p.lines = match v { "blank" => Lines::Blank, "grid" => Lines::Grid, _ => Lines::Ruled },
                "spacing" => p.spacing = v.parse().ok().filter(|v: &f32| (2.0..=500.0).contains(v)).unwrap_or(p.spacing),
                "line" => p.line_color = unhex(v).unwrap_or(p.line_color),
                "margin" => p.margin = v == "1",
                "margin_color" => p.margin_color = unhex(v).unwrap_or(p.margin_color),
                _ => {}
            }
        }
        p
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
    Notebook = 1,
    Section = 2,
    Page = 3,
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

const MAX_UNDO: usize = 1000;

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
const GRID: f32 = 256.0;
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
    if d.len() < 10 || d[0] != INK_V1 {
        return None;
    }
    let (highlighter, color) = (d[1] & 1 != 0, [d[2], d[3], d[4]]);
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
        Body::Image { asset, rect } => {
            let mut o = vec![1u8];
            o.extend(asset.to_le_bytes());
            for v in [rect.x0, rect.y0, rect.x1, rect.y1] {
                o.extend(v.to_le_bytes());
            }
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
            Some(Body::Image { asset, rect: Rect { x0: f(0), y0: f(1), x1: f(2), y1: f(3) } })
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
        let s = PageStyle { lines: Lines::Grid, spacing: 14.17, margin: false, ..Default::default() };
        assert_eq!(PageStyle::decode(&s.encode()), s);
        assert_eq!(PageStyle::decode("future=1;spacing=junk"), PageStyle::default());
        assert_eq!(decode_pens(&encode_pens(&default_pens())), default_pens());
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
