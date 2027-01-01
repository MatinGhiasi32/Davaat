//! The Page tab's floating formatting controls. This state only picks a look;
//! the caller owns the editing target, undo, and persistence.
use super::band::Art;
use super::painter::{Rgb, PRESS, RAISED, TEXT};
use super::{Act, Box2, CellPaint, Chrome, Metrics, Role, Swatch};
use std::collections::VecDeque;
use std::rc::Rc;

#[path = "format_draw.rs"]
mod drawing;
pub(super) use drawing::draw;

const SIZES: &[u8] = &[8, 9, 10, 11, 12, 14, 16, 18, 20, 24, 28, 32, 36, 48, 60, 72];
const TITLE_SIZES: &[u8] = &[10, 11, 12, 14, 16, 18, 20, 22, 24, 28];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Combined,
    Font,
    Size,
    Color,
    Fine,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Combined | Self::Font => "Font",
            Self::Size => "Size",
            Self::Color => "Colour",
            Self::Fine => "Fine colour",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Value {
    pub font: Option<String>,
    pub size: Option<u8>,
    pub color: Option<Rgb>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Font(String),
    Size(u8),
    Color(Option<Rgb>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Open(Kind),
    Back,
    Search,
    Pick(Choice),
    Fine,
    Channel(usize, i8),
    ApplyFine,
    Stay,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    None,
    Redraw,
    Keyboard,
    Apply(Choice),
}

pub(crate) struct Context<'a> {
    pub value: &'a Value,
    pub fonts: &'a [String],
    pub recent: &'a [String],
    pub sample: &'a str,
    pub rtl: bool,
    pub title: bool,
    pub automatic: bool,
    pub keyboard_top: Option<i32>,
    pub paper: Rgb,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Paint {
    Toolbar(Kind),
    Frame(Box2),
    Line,
    Thumb,
    Search,
    FontRow(Option<Pixels>),
    Row,
    GroupRow,
    Middle,
    Swatch,
}

// A warmed thumbnail is shared between the old and new published scenes.
// Compare its identity, not several thousand pixels during each chrome repair.
#[derive(Clone, Debug)]
pub(super) struct Pixels(Rc<[u8]>);
impl PartialEq for Pixels {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SampleKey {
    epoch: u64,
    w: usize,
    h: usize,
    size: u8,
    rtl: bool,
    bg: Rgb,
}

struct SampleEntry {
    key: SampleKey,
    face: String,
    text: String,
    pixels: Option<Pixels>,
}

#[derive(Default)]
struct Samples {
    entries: VecDeque<SampleEntry>,
    bytes: usize,
}

impl Samples {
    fn get(
        &mut self,
        face: &str,
        text: &str,
        key: SampleKey,
        render: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<Pixels> {
        let same = |e: &SampleEntry| e.key == key && e.face == face && e.text == text;
        if let Some(i) = self.entries.iter().position(same) {
            let entry = self.entries.remove(i)?;
            let pixels = entry.pixels.clone();
            self.entries.push_back(entry);
            return pixels;
        }
        let pixels = render()
            .filter(|v| v.len() == key.w * key.h * 4)
            .map(|p| Pixels(p.into()));
        let bytes = |p: &Option<Pixels>| p.as_ref().map_or(0, |p| p.0.len());
        let len = bytes(&pixels);
        if len <= 6_000_000 {
            while self.entries.len() >= 128 || self.bytes + len > 6_000_000 {
                let Some(old) = self.entries.pop_front() else {
                    break;
                };
                self.bytes -= bytes(&old.pixels);
            }
            self.bytes += len;
            self.entries.push_back(SampleEntry {
                face: face.into(),
                text: text.into(),
                key,
                pixels: pixels.clone(),
            });
        }
        pixels
    }
}

#[derive(Default)]
struct Fonts {
    source: Vec<String>,
    sorted: Vec<(String, String)>,
    recent: Vec<String>,
    matches: Vec<String>,
    recent_count: usize,
}

fn search_key(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'ي' => 'ی',
            'ك' => 'ک',
            _ => c,
        })
        .collect()
}

fn sample_words(text: &str, rtl: bool) -> String {
    let mut s = String::new();
    for word in text.split_whitespace() {
        if !s.is_empty() {
            s.push(' ');
        }
        s.extend(word.chars().take(48 - s.chars().count()));
        if s.chars().count() >= 48 {
            break;
        }
    }
    if s.is_empty() {
        if rtl { "متن نمونه" } else { "Sample" }.into()
    } else {
        s.trim_end().to_owned()
    }
}

impl Fonts {
    fn refresh(&mut self, installed: &[String], recent: &[String], query: &[u16]) {
        let mut changed = false;
        if installed != self.source.as_slice() {
            changed = true;
            self.source = installed.to_vec();
            self.sorted = installed
                .iter()
                .map(|name| (search_key(name), name.clone()))
                .collect();
            self.sorted
                .sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            self.sorted.dedup_by(|a, b| a.1 == b.1);
        }
        let recent = &recent[..recent.len().min(3)];
        if recent != self.recent.as_slice() {
            self.recent = recent.to_vec();
            changed = true;
        }
        if changed {
            self.filter(query);
        }
    }

    fn filter(&mut self, query: &[u16]) {
        let q = search_key(&String::from_utf16_lossy(query));
        self.matches.clear();
        self.recent_count = 0;
        if q.is_empty() {
            for name in &self.recent {
                if self.source.contains(name) && !self.matches.contains(name) {
                    self.matches.push(name.clone());
                }
            }
            self.recent_count = self.matches.len();
        }
        self.matches.extend(
            self.sorted
                .iter()
                .filter(|(key, _)| key.contains(&q))
                .map(|(_, v)| v.clone()),
        );
    }
}

struct Open {
    kind: Kind,
    origin: Kind,
    anchor: Option<Box2>,
    input: Vec<u16>,
    first: usize,
    max: usize,
    shown: usize,
    reveal_size: bool,
    replace_input: bool,
}

impl Open {
    fn show(&mut self, kind: Kind) {
        self.kind = kind;
        self.input.clear();
        self.replace_input = false;
        self.first = 0;
        self.max = 0;
        self.shown = 0;
        self.reveal_size = kind == Kind::Size;
    }
}

#[derive(Default)]
pub(crate) struct State {
    open: Option<Open>,
    fonts: Fonts,
    samples: Samples,
    fine: Rgb,
    effective: Rgb,
    title: bool,
}

fn typed_size(input: &[u16], title: bool) -> Option<u8> {
    let s = String::from_utf16_lossy(input);
    let mut num = 0u8;
    for c in s.chars() {
        let n = match c {
            '0'..='9' => c as u32 - '0' as u32,
            '۰'..='۹' => c as u32 - '۰' as u32,
            '٠'..='٩' => c as u32 - '٠' as u32,
            _ => return None,
        };
        num = num.checked_mul(10)?.checked_add(n as u8)?;
    }
    (if title { 10..=28 } else { 6..=96 })
        .contains(&num)
        .then_some(num)
}

impl State {
    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }
    pub(crate) fn close(&mut self) -> bool {
        self.open.take().is_some()
    }

    pub(crate) fn scroll(&mut self, rows: i32) -> bool {
        let Some(p) = self.open.as_mut() else {
            return false;
        };
        let next = p.first.saturating_add_signed(rows as isize).min(p.max);
        if next == p.first {
            return false;
        }
        p.first = next;
        true
    }

    pub(crate) fn activate(&mut self, command: Command, anchor: Option<Box2>) -> Effect {
        match command {
            Command::Open(kind) => {
                if let Some(p) = self
                    .open
                    .as_mut()
                    .filter(|p| p.kind == Kind::Combined && kind != Kind::Combined)
                {
                    p.show(kind);
                } else {
                    let mut p = Open {
                        kind,
                        origin: kind,
                        anchor,
                        input: Vec::new(),
                        first: 0,
                        max: 0,
                        shown: 0,
                        reveal_size: false,
                        replace_input: false,
                    };
                    p.show(kind);
                    self.open = Some(p);
                }
                if kind == Kind::Font {
                    self.fonts.filter(&[]);
                }
                Effect::Redraw
            }
            Command::Back => {
                let Some(p) = self.open.as_mut() else {
                    return Effect::None;
                };
                if p.kind == Kind::Fine {
                    p.show(Kind::Color);
                } else if p.origin == Kind::Combined {
                    p.show(Kind::Combined);
                } else {
                    self.close();
                }
                Effect::Redraw
            }
            Command::Search if self.open.as_ref().is_some_and(|p| p.kind == Kind::Font) => {
                Effect::Keyboard
            }
            Command::Pick(choice)
                if self.open.as_ref().is_some_and(|p| {
                    matches!(
                        (p.kind, &choice),
                        (Kind::Font, Choice::Font(_))
                            | (Kind::Size, Choice::Size(_))
                            | (Kind::Color | Kind::Fine, Choice::Color(_))
                    )
                }) =>
            {
                self.close();
                Effect::Apply(choice)
            }
            Command::Fine if self.open.as_ref().is_some_and(|p| p.kind == Kind::Color) => {
                self.fine = self.effective;
                self.open.as_mut().unwrap().show(Kind::Fine);
                Effect::Redraw
            }
            Command::Channel(i, d)
                if self.open.as_ref().is_some_and(|p| p.kind == Kind::Fine) && i < 3 =>
            {
                self.fine[i] = self.fine[i].saturating_add_signed(d);
                Effect::Redraw
            }
            Command::ApplyFine if self.open.as_ref().is_some_and(|p| p.kind == Kind::Fine) => {
                self.close();
                Effect::Apply(Choice::Color(Some(self.fine)))
            }
            _ => Effect::None,
        }
    }

    pub(crate) fn key(&mut self, key: usize, ctrl: bool) -> Option<Effect> {
        let p = self.open.as_ref()?;
        match key {
            0x1b => {
                self.close();
                Some(Effect::Redraw)
            }
            0x0d => {
                let choice = match p.kind {
                    Kind::Font => self.fonts.matches.first().cloned().map(Choice::Font),
                    Kind::Size => typed_size(&p.input, self.title).map(Choice::Size),
                    Kind::Fine => Some(Choice::Color(Some(self.fine))),
                    _ => None,
                };
                Some(choice.map_or(Effect::None, |c| self.activate(Command::Pick(c), None)))
            }
            0x21..=0x22 | 0x24 | 0x23 | 0x26 | 0x28 => {
                let page = p.shown.max(1) as i32;
                let step = match key {
                    0x21 => -page,
                    0x22 => page,
                    0x24 => i32::MIN,
                    0x23 => i32::MAX,
                    0x26 => -1,
                    _ => 1,
                };
                Some(if self.scroll(step) {
                    Effect::Redraw
                } else {
                    Effect::None
                })
            }
            0x41 if ctrl && matches!(p.kind, Kind::Font | Kind::Size) => {
                self.open.as_mut().unwrap().replace_input = true;
                Some(Effect::None)
            }
            // Shortcuts in the focused popup must not mutate the underlying draft.
            _ if ctrl => Some(Effect::None),
            _ => None,
        }
    }

    pub(crate) fn unit(&mut self, unit: u16) -> bool {
        let Some(p) = self.open.as_mut() else {
            return false;
        };
        if matches!(p.kind, Kind::Font | Kind::Size) && (unit == 8 || unit >= 0x20 && unit != 0x7f)
        {
            if std::mem::take(&mut p.replace_input) {
                p.input.clear();
            }
            if unit == 8 {
                if p.input
                    .pop()
                    .is_some_and(|u| (0xdc00..=0xdfff).contains(&u))
                    && p.input
                        .last()
                        .is_some_and(|u| (0xd800..=0xdbff).contains(u))
                {
                    p.input.pop();
                }
            } else if p.input.len() < 128 {
                p.input.push(unit);
            }
            if p.kind == Kind::Font {
                self.fonts.filter(&p.input);
                p.first = 0;
            }
        }
        true
    }

    pub(crate) fn decorate(&mut self, out: &mut Chrome, cx: Context<'_>) {
        self.title = cx.title;
        self.effective = cx.value.color.unwrap_or_else(|| automatic(cx.paper));
        let opened = self.open.as_ref();
        for cell in &mut out.cells {
            if let Some(Art::Format(Paint::Toolbar(kind))) = cell.art {
                cell.selected = opened.is_some_and(|p| p.origin == kind) && cell.action.is_some();
                apply_value(cell, kind, cx.value);
                if kind == Kind::Size {
                    if let Some(p) = opened.filter(|p| p.kind == Kind::Size && !p.input.is_empty())
                    {
                        cell.subtitle = Some(String::from_utf16_lossy(&p.input).into_boxed_str());
                    }
                }
            }
        }
        let Some(p) = self.open.as_mut() else { return };
        if p.kind == Kind::Font {
            self.fonts.refresh(cx.fonts, cx.recent, &p.input);
        }
        panel(
            out,
            p,
            cx,
            &self.fonts,
            &mut self.samples,
            self.fine,
            |face, text, key| {
                nightink::page_edit::text::font_sample_patch(
                    face, text, key.w, key.h, key.size, key.rtl, TEXT, key.bg,
                )
            },
        );
    }
}

fn automatic(paper: Rgb) -> Rgb {
    // Pick the higher contrast of ordinary white and black.
    if super::shapes::luminance(paper) < (0.05_f32 * 1.05).sqrt() {
        [255; 3]
    } else {
        [0; 3]
    }
}

fn apply_value(cell: &mut CellPaint, kind: Kind, value: &Value) {
    match kind {
        Kind::Font => cell.subtitle = Some(value.font.as_deref().unwrap_or("–").into()),
        Kind::Size => {
            cell.subtitle = Some(
                value
                    .size
                    .map_or_else(|| "–".into(), |n| n.to_string())
                    .into_boxed_str(),
            )
        }
        Kind::Color => cell.swatch = value.color.map(Swatch::Tile),
        _ => {}
    }
}

pub(super) fn controls(
    out: &mut Chrome,
    text_right: i32,
    export_left: i32,
    captions: bool,
    enabled: bool,
) {
    let g = out.geometry;
    let m = g.metrics;
    let end = m.px(text_right);
    let gap = export_left - end;
    let wide = captions && gap >= m.px(200);
    let start = if wide { m.px(text_right + 8) } else { end };
    let mut add = |b, kind: Kind| {
        let label = if kind == Kind::Combined && !captions {
            ""
        } else {
            kind.name()
        };
        out.add(
            b,
            label,
            if enabled {
                Role::Button
            } else {
                Role::Disabled
            },
            enabled.then_some(Act::Format(Command::Open(kind))),
        )
        .art = Some(Art::Format(Paint::Toolbar(kind)));
    };
    if !wide {
        let width = if captions { 72 } else { 44 };
        add(
            Box2 {
                x: start,
                w: m.px(text_right + width) - start,
                ..g.band
            },
            Kind::Combined,
        );
        return;
    }
    let size = m.px(48);
    let color = m.px(56);
    let font = if gap >= m.px(256) {
        m.px(136)
    } else {
        (gap - m.px(120)).max(m.px(80))
    };
    add(
        Box2 {
            x: start,
            w: font,
            ..g.band
        },
        Kind::Font,
    );
    add(
        Box2 {
            x: start + font,
            w: size,
            ..g.band
        },
        Kind::Size,
    );
    add(
        Box2 {
            x: start + font + size,
            w: color,
            ..g.band
        },
        Kind::Color,
    );
    out.add(
        Box2 {
            x: m.px(text_right + 4),
            y: 0,
            w: m.px(1),
            h: g.band.h,
        },
        "",
        Role::Info,
        None,
    )
    .art = Some(Art::Format(Paint::Line));
}

impl Chrome {
    pub(crate) fn format_bounds(&self) -> Option<Box2> {
        // Floating format cells are the last scene layer. Closed panels add no
        // scan of the library, pens or canvas controls on ordinary pointer hits.
        self.cells
            .iter()
            .rev()
            .take_while(|c| matches!(c.art, Some(Art::Format(_))))
            .find(|c| matches!(c.art, Some(Art::Format(Paint::Frame(_)))))
            .map(|c| c.rect)
    }

    pub(crate) fn format_scroll_bounds(&self) -> Option<Box2> {
        self.cells
            .iter()
            .rev()
            .take_while(|c| matches!(c.art, Some(Art::Format(_))))
            .find_map(|c| match c.art {
                Some(Art::Format(Paint::Frame(b))) if b.h > 0 => Some(b),
                _ => None,
            })
    }

    pub(crate) fn format_anchor(&self, command: &Command) -> Option<Box2> {
        self.cells
            .iter()
            .find(|c| matches!(&c.action, Some(Act::Format(a)) if a == command))
            .map(|c| c.rect)
    }
}

fn cell(
    out: &mut Chrome,
    bounds: Box2,
    text: impl Into<String>,
    art: Paint,
    command: Option<Command>,
) -> &mut CellPaint {
    let c = out.add(bounds, text, Role::Quiet, command.map(Act::Format));
    c.art = Some(Art::Format(art));
    c
}

#[derive(Clone, Copy)]
struct Layout {
    frame: Box2,
    top: i32,
    row: i32,
    header: i32,
    pad: i32,
    gap: i32,
    shown: usize,
    total: usize,
}

impl Layout {
    fn new(
        out: &Chrome,
        p: &mut Open,
        cx: &Context<'_>,
        fonts: &Fonts,
        sizes: &[u8],
    ) -> Option<Self> {
        let g = out.geometry;
        let m = g.metrics;
        let (width, pad, cap, total) = match p.kind {
            Kind::Combined => (232, 8, 3, 3),
            Kind::Font => (280, 8, 8, fonts.matches.len().max(1)),
            Kind::Size => (72, 0, 8, sizes.len()),
            Kind::Color => (280, 10, 5, 5),
            Kind::Fine => (280, 4, 3, 3),
        };
        let back = p.kind != Kind::Combined && p.origin == Kind::Combined;
        let row = m.px(44);
        let mut header = match p.kind {
            Kind::Fine => row, // Back, sample and Apply share one row.
            Kind::Font => row * (1 + i32::from(back)),
            Kind::Size => row * (i32::from(back) + i32::from(!p.input.is_empty() && back)),
            Kind::Color => row * i32::from(back),
            Kind::Combined => 0,
        };
        let top = m.px(64);
        let bottom = cx
            .keyboard_top
            .map_or(g.client().h - m.px(8), |y| y.min(g.client().h) - m.px(24));
        let mut room = (bottom - top).max(0);
        if p.kind == Kind::Font {
            room = room.min(m.px(416));
        }
        if room < row {
            return None;
        }
        // If the touch pane leaves room for only one header row on the compact
        // font list, keep Search accessible. Escape/outside still dismiss it.
        if header > room {
            header = row;
        }
        let pad = m
            .px(pad)
            .min(((room - header).saturating_sub(row).max(0)) / 2);
        let top_pad = if p.kind == Kind::Font { 0 } else { pad };
        let gap = if p.kind == Kind::Font
            && fonts.recent_count > 0
            && fonts.recent_count < fonts.matches.len()
        {
            m.px(9)
        } else {
            0
        };
        let body = room - header - top_pad - pad;
        let reserve = if body >= 2 * row + gap { gap } else { 0 };
        let shown = ((body - reserve) / row).min(cap).max(0) as usize;
        let shown = shown.min(total);
        if header == 0 && shown == 0 {
            return None;
        }
        p.shown = shown;
        p.max = total.saturating_sub(shown.max(1));
        if p.reveal_size && shown > 0 {
            // Centre the current value where there are enough rows on both sides.
            if let Some(size) = cx.value.size {
                let at = sizes
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, n)| n.abs_diff(size))
                    .map_or(0, |(i, _)| i);
                p.first = at.saturating_sub(shown / 2);
            }
            p.reveal_size = false;
        }
        p.first = p.first.min(p.max);
        let gap = if p.first < fonts.recent_count && fonts.recent_count < p.first + shown {
            reserve
        } else {
            0
        };
        let w = m.px(width).min(g.band.w - 2 * m.px(8));
        let anchor = out
            .format_anchor(&Command::Open(p.origin))
            .filter(|b| b.y < g.band.h)
            .or_else(|| {
                out.format_anchor(&Command::Open(Kind::Combined))
                    .filter(|b| b.y < g.band.h)
            })
            .or(p.anchor);
        let x = anchor
            .map_or(m.px(8), |a| {
                if p.origin == Kind::Size {
                    a.x + (a.w - w) / 2
                } else {
                    a.x
                }
            })
            .clamp(m.px(8), g.band.w - w - m.px(8));
        let frame = Box2 {
            x,
            y: top,
            w,
            h: header + row * shown as i32 + gap + top_pad + pad,
        };
        Some(Self {
            frame,
            top: top + top_pad + header,
            row,
            header,
            pad: top_pad,
            gap,
            shown,
            total,
        })
    }

    fn row(self, i: usize, separated: bool) -> Box2 {
        Box2 {
            y: self.top + i as i32 * self.row + if separated { self.gap } else { 0 },
            h: self.row,
            ..self.frame
        }
    }

    fn head(self, i: i32) -> Box2 {
        Box2 {
            y: self.frame.y + self.pad + i * self.row,
            h: self.row,
            ..self.frame
        }
    }
}

fn panel(
    out: &mut Chrome,
    p: &mut Open,
    cx: Context<'_>,
    fonts: &Fonts,
    samples: &mut Samples,
    fine: Rgb,
    mut render: impl FnMut(&str, &str, SampleKey) -> Option<Vec<u8>>,
) {
    let mut sizes = if cx.title { TITLE_SIZES } else { SIZES }.to_vec();
    if let Some(size) = cx.value.size {
        if let Err(i) = sizes.binary_search(&size) {
            sizes.insert(i, size);
        }
    }
    let Some(l) = Layout::new(out, p, &cx, fonts, &sizes) else {
        return;
    };
    let m = out.geometry.metrics;
    let back = p.kind != Kind::Combined && p.origin == Kind::Combined;
    let scroll = Box2 {
        y: l.top,
        h: l.row * l.shown as i32 + l.gap,
        ..l.frame
    };
    cell(
        out,
        l.frame,
        "",
        Paint::Frame(Box2 {
            h: if p.max > 0 { scroll.h } else { 0 },
            ..scroll
        }),
        Some(Command::Stay),
    );
    if p.kind == Kind::Fine {
        let header = l.head(0);
        cell(
            out,
            Box2 {
                w: m.px(72),
                ..header
            },
            "Back",
            Paint::Middle,
            Some(Command::Back),
        );
        let w = m.px(72);
        cell(
            out,
            Box2 {
                x: header.x + header.w - w,
                w,
                ..header
            },
            "Apply",
            Paint::Middle,
            Some(Command::ApplyFine),
        );
        let tile = Box2 {
            x: header.x + (header.w - m.px(44)) / 2,
            w: m.px(44),
            ..header
        };
        cell(out, tile, "", Paint::Swatch, None).swatch = Some(Swatch::Tile(fine));
    } else if back && (p.kind != Kind::Font || l.header >= l.row * 2) {
        cell(out, l.head(0), "Back", Paint::Row, Some(Command::Back));
    }
    if p.kind == Kind::Font {
        let r = l.head(l.header / l.row - 1);
        cell(
            out,
            r,
            String::from_utf16_lossy(&p.input),
            Paint::Search,
            Some(Command::Search),
        );
        let line = Box2 {
            y: r.y + r.h - m.px(1),
            h: m.px(1),
            ..r
        };
        cell(out, line.inset(m.px(12), 0), "", Paint::Line, None);
    } else if p.kind == Kind::Size && back && l.header >= l.row * 2 {
        cell(
            out,
            l.head(1),
            String::from_utf16_lossy(&p.input),
            Paint::Middle,
            None,
        );
    }
    let sample = (p.kind == Kind::Font && l.shown > 0).then(|| sample_words(cx.sample, cx.rtl));
    for (i, index) in (p.first..p.first + l.shown).enumerate() {
        let separated = p.kind == Kind::Font && index >= fonts.recent_count;
        let r = l.row(i, separated);
        match p.kind {
            Kind::Combined => {
                let kind = [Kind::Font, Kind::Size, Kind::Color][index];
                let c = cell(
                    out,
                    r,
                    kind.name(),
                    Paint::GroupRow,
                    Some(Command::Open(kind)),
                );
                apply_value(c, kind, cx.value);
            }
            Kind::Font => {
                if let Some(face) = fonts.matches.get(index) {
                    if separated && index == fonts.recent_count && l.gap > 0 {
                        let line = Box2 {
                            y: r.y - l.gap / 2,
                            h: m.px(1),
                            ..r
                        };
                        cell(out, line.inset(m.px(12), 0), "", Paint::Line, None);
                    }
                    let selected = cx.value.font.as_ref() == Some(face);
                    let row = r.inset(m.px(4), 0);
                    let b = drawing::sample_rect(row, m);
                    let text = sample.as_deref().unwrap_or("Sample");
                    let key = SampleKey {
                        epoch: nightink::page_edit::text::font_epoch(),
                        w: b.w as usize,
                        h: b.h as usize,
                        size: m.px(17).clamp(6, 96) as u8,
                        rtl: nightink::library::name_is_rtl(text),
                        bg: if selected { PRESS } else { RAISED },
                    };
                    let patch = samples.get(face, text, key, || render(face, text, key));
                    cell(
                        out,
                        row,
                        face,
                        Paint::FontRow(patch),
                        Some(Command::Pick(Choice::Font(face.clone()))),
                    )
                    .selected = selected;
                } else {
                    cell(out, r, "No font with this name.", Paint::Row, None);
                }
            }
            Kind::Size => {
                let size = sizes[index];
                cell(
                    out,
                    r,
                    size.to_string(),
                    Paint::Middle,
                    Some(Command::Pick(Choice::Size(size))),
                )
                .selected = cx.value.size == Some(size);
            }
            Kind::Color if index < 4 => {
                let start = r.x + (r.w - m.px(264)) / 2;
                for col in 0..6 {
                    let b = Box2 {
                        x: start + m.px(44 * col),
                        w: m.px(44 * (col + 1)) - m.px(44 * col),
                        ..r
                    };
                    let rgb =
                        super::preset::rgb(super::preset::PEN_COLORS[index * 6 + col as usize]);
                    let c = cell(
                        out,
                        b,
                        "",
                        Paint::Swatch,
                        Some(Command::Pick(Choice::Color(Some(rgb)))),
                    );
                    c.swatch = Some(Swatch::Tile(rgb));
                    c.selected = !cx.automatic && cx.value.color == Some(rgb);
                }
            }
            Kind::Color => {
                let w = r.w / 2;
                cell(
                    out,
                    Box2 { w, ..r },
                    "Automatic",
                    Paint::Middle,
                    Some(Command::Pick(Choice::Color(None))),
                )
                .selected = cx.automatic;
                cell(
                    out,
                    Box2 {
                        x: r.x + w,
                        w: r.w - w,
                        ..r
                    },
                    "Fine colour",
                    Paint::Middle,
                    Some(Command::Fine),
                );
            }
            Kind::Fine => {
                let name = ["Red", "Green", "Blue"][index];
                let w = m.px(44);
                for (col, (delta, text)) in [(-10, "−10"), (-1, "−"), (1, "+"), (10, "+10")]
                    .into_iter()
                    .enumerate()
                {
                    let x = if col < 2 {
                        r.x + col as i32 * w
                    } else {
                        r.x + r.w - (4 - col as i32) * w
                    };
                    cell(
                        out,
                        Box2 { x, w, ..r },
                        text,
                        Paint::Middle,
                        Some(Command::Channel(index, delta)),
                    );
                }
                cell(
                    out,
                    r.inset(2 * w, 0),
                    format!("{name} {}", fine[index]),
                    Paint::Middle,
                    None,
                );
            }
        }
    }
    if matches!(p.kind, Kind::Font | Kind::Size) && l.shown > 0 && p.max > 0 {
        let h = (scroll.h * l.shown as i32 / l.total as i32)
            .max(m.px(20))
            .min(scroll.h);
        let y = scroll.y + (scroll.h - h) * p.first as i32 / p.max as i32;
        cell(
            out,
            Box2 {
                x: scroll.x + scroll.w - m.px(6),
                y,
                w: m.px(3),
                h,
            },
            "",
            Paint::Thumb,
            None,
        );
    }
}

#[cfg(test)]
#[path = "format_tests.rs"]
mod tests;
