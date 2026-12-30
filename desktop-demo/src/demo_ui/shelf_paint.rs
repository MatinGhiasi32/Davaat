//! Flat fills, cached corners and the same line icons as the page column.
use super::page_paint::{colors, Drawing, Glyph, Mark};
use super::painter::*;
use super::shapes::mix;
use super::shelf::Tile;
use super::{Box2, CellPaint, Geometry};
use nightink::defaults::PAGE;
use nightink::library::{name_is_rtl, LibraryKind};

impl<S: Surface> Drawing<'_, S> {
    pub(super) fn cover(&mut self, b: Box2, color: Rgb, bg: Rgb) -> Result<(), ()> {
        let m = self.m;
        self.rounded(b, 3, color, bg, false)?;
        let spine = mix([0; 3], color, 0.62);
        self.out.fill(Box2 { w: m.px(5), ..b }, spine)?;
        let a = m.px(3);
        for bottom in [false, true] {
            self.mark(
                Box2 { x: b.x, y: if bottom { b.y + b.h - a } else { b.y }, w: a, h: a },
                Mark::Corner { right: false, bottom, inside: spine, outside: bg },
            )?;
        }
        self.out.fill(Box2 { x: b.x + m.px(8), y: b.y + m.px(5), w: m.px(7), h: m.px(2) }, mix(color, [255; 3], 0.75))
    }

    // Only the four small patches need antialiasing. Draw the inner and
    // outer radii together: a second opaque corner would square off the rim.
    fn outline(&mut self, r: Box2, radius: i32, width: f32, ink: Rgb, fill: Rgb) -> Result<(), ()> {
        let m = self.m;
        let rim = (m.px((width * 10.) as i32) + 5) / 10;
        self.out.fill(r, ink)?;
        self.out.fill(r.inset(rim, rim), fill)?;
        let d = m.px(radius);
        for right in [false, true] {
            for bottom in [false, true] {
                let x = if right { r.x + r.w - d } else { r.x };
                let y = if bottom { r.y + r.h - d } else { r.y };
                self.mark(Box2 { x, y, w: d, h: d }, Mark::Rim { right, bottom, ink, fill, width })?;
            }
        }
        Ok(())
    }

    // The logical end and caret stay in the field while appending, including
    // mixed names. Do not elide the letters the user has just typed.
    fn field(&mut self, r: Box2, mut text: &str, color: Rgb, fg: Rgb, tab: Option<bool>) -> Result<(), ()> {
        let m = self.m;
        let rtl = name_is_rtl(text);
        if tab.is_some() {
            self.outline(r, 8, 1.5, TEXT, colors(color).0)?;
        } else {
            self.outline(r, 6, 1.6, color, [12, 11, 11])?;
        }
        let b = r.inset(m.px(10), 0);
        let mut width = self.out.advance(text, m)?;
        let room = if tab.is_some() { (b.w - m.px(6)) * 9 / 10 } else { b.w - m.px(6) };
        while width > room && !text.is_empty() {
            // Never strand diacritics on the leading edge of a cropped
            // Latin/Persian label. Drop marks and join controls with the base.
            text = text[text.chars().next().unwrap().len_utf8()..].trim_start_matches(|c| {
                matches!(c as u32,
                0x0300..=0x036f | 0x0610..=0x061a | 0x064b..=0x065f | 0x0670 | 0x06d6..=0x06ed |
                0x0898..=0x089f | 0x08ca..=0x08ff | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff |
                0x200c..=0x200d | 0x20d0..=0x20ff | 0xfe00..=0xfe0f | 0xfe20..=0xfe2f)
            });
            width = self.out.advance(text, m)?;
        }
        let caret = if rtl { b.x + b.w - width - m.px(4) } else { b.x + width + m.px(3) };
        let weight = if tab.is_some() { 600 } else { 400 };
        if tab == Some(true) {
            self.out.fill(b.inset(-m.px(2), m.px(8)), TEXT)?;
            return self.out.label(b, text, CHROME, 15, weight, Align::Field { rtl });
        }
        self.out.label(b, text, fg, 15, weight, Align::Field { rtl })?;
        let w = if tab.is_some() { (m.px(3) + 1) / 2 } else { m.px(1) };
        self.out.fill(Box2 { x: caret, y: b.y + m.px(9), w, h: m.px(22) }, fg)
    }

    pub(super) fn shelf(&mut self, g: Geometry, cell: &CellPaint, tile: Tile, disabled: bool) -> Result<(), ()> {
        let m = self.m;
        let r = cell.rect;
        let x = r.x;
        let cy = r.y + r.h / 2;
        let text = &cell.text;
        let open = cell.selected;
        let fg = if disabled { OFF } else { TEXT };
        let soft = if disabled { OFF } else { SOFT };
        let pad = |n| Box2 { x: x + m.px(n), w: r.w - m.px(n + 8), ..r };
        match tile {
            Tile::FindIcon => self.icon(Glyph::Find, x + r.w / 2, cy, 20, if cell.action.is_none() { OFF } else { soft }, CHROME)?,
            Tile::FindClose => self.icon(Glyph::Cross, x + r.w / 2, cy, 20, soft, CHROME)?,
            Tile::FindField => {
                self.field(r, text, soft, fg, None)?;
                if text.is_empty() {
                    self.out.label(r.inset(m.px(16), 0), "Find by name", OFF, 15, 400, Align::Left)?;
                }
            }
            Tile::BackupLink => {
                self.out.fill(Box2 { x: x + m.px(18), y: r.y, w: r.w - m.px(36), h: m.px(1) }, EDGE)?;
                self.icon(Glyph::Page, x + m.px(28), cy, 20, soft, CHROME)?;
                self.out.label(pad(48), text, soft, 15, 400, Align::Left)?;
                self.icon(Glyph::Right, x + r.w - m.px(26), cy, 16, soft, CHROME)?;
            }
            Tile::Progress => self.out.label(r.inset(m.px(8), 0), text, fg, 14, 600, Align::Center)?,
            Tile::Bring => {
                self.rounded(r, 8, RAISED, CHROME, false)?;
                self.out.label(r, text, if cell.action.is_none() { OFF } else { fg }, 14, 600, Align::Center)?;
            }
            Tile::Notice => self.out.label(r, text, WARNING, 14, 400, Align::Left)?,
            Tile::Backup(icon) => {
                use super::backups::Icon;
                let mut left = 46;
                let mut right = 40;
                match icon {
                    Icon::Date => left = 18,
                    Icon::Book(c) => self.cover(Box2 { x: x + m.px(18), y: cy - m.px(11), w: m.px(18), h: m.px(22) }, c, CHROME)?,
                    Icon::Section(c) => self.rounded(Box2 { x: x + m.px(17), y: cy - m.px(8), w: m.px(20), h: m.px(16) }, 4, c, CHROME, false)?,
                    Icon::Page(level) => {
                        left += level * 18;
                        right = 8;
                        let square = Box2 {x:x+m.px(left-29),y:cy-m.px(10),w:m.px(20),h:m.px(20)};
                        if open {
                            self.rounded(square,5,TEXT,CHROME,false)?;
                            self.icon(Glyph::Check,square.x+m.px(10),cy,16,CHROME,TEXT)?;
                        } else {self.outline(square,5,1.6,RIM,CHROME)?;}
                    }
                }
                if !matches!(icon, Icon::Page(_)) && cell.action.is_some() {
                    self.icon(Glyph::Right,x+r.w-m.px(26),cy,16,soft,CHROME)?;
                }
                let sub=cell.subtitle.as_deref().unwrap_or_default();
                let label=Box2{x:x+m.px(left), y:cy-m.px(if sub.is_empty(){11}else{20}),w:r.w-m.px(left+right),h:m.px(22)};
                self.out.label(label,text,fg,15,400,Align::Left)?;
                if !sub.is_empty() {
                    let color=if cell.role==super::Role::Warning {WARNING}else{soft};
                    self.out.label(Box2{y:cy+m.px(2),h:m.px(18),..label},sub,color,12,400,Align::Left)?;
                }
            }
            Tile::Star(starred) => {
                let color = if cell.action.is_none() { OFF } else if starred { super::page_paint::STAR_GOLD } else { soft };
                self.icon(Glyph::Star(starred), x + r.w / 2, cy, 20, color, PAGE)?;
            }
            Tile::FindHeading => self.out.label(pad(18), text, soft, 12, 600, Align::Left)?,
            Tile::Found(kind, color, current, star) => {
                let bg = if open { RAISED } else { CHROME };
                if open { self.rounded(r.inset(m.px(6), m.px(2)), 8, bg, CHROME, false)?; }
                match kind {
                    LibraryKind::Notebook => self.cover(Box2 { x: x + m.px(18), y: cy - m.px(11), w: m.px(18), h: m.px(22) }, color, bg)?,
                    LibraryKind::Section => self.rounded(Box2 { x: x + m.px(20), y: cy - m.px(7), w: m.px(14), h: m.px(14) }, 4, color, bg, false)?,
                    LibraryKind::Page if star => self.icon(Glyph::Star(true), x + m.px(27), cy, 18, super::page_paint::STAR_GOLD, bg)?,
                    LibraryKind::Page => self.icon(Glyph::Page, x + m.px(27), cy, 18, soft, bg)?,
                }
                let label = Box2 { x: x + m.px(46), y: cy - m.px(20), w: r.w - m.px(60), h: m.px(22) };
                self.out.label(label, text, fg, 15, if current { 600 } else { 400 }, Align::Left)?;
                let book = cell.subtitle.as_deref().ok_or(())?;
                let line = Box2 { y: cy + m.px(2), h: m.px(18), ..label };
                // Independent labels keep Persian and Latin breadcrumbs in path order.
                if let Some(section) = &cell.section_name {
                    let w = (self.out.advance_at(book, m, 12)? + m.px(2)).clamp(m.px(8), m.px(96));
                    self.out.label(Box2 { w, ..line }, book, soft, 12, 400, Align::Left)?;
                    self.icon(Glyph::Right, line.x + w + m.px(8), line.y + line.h / 2, 10, soft, bg)?;
                    let indent = w + m.px(16);
                    self.out.label(Box2 { x: line.x + indent, w: line.w - indent, ..line }, section, soft, 12, 400, Align::Left)?;
                } else { self.out.label(line, book, soft, 12, 400, Align::Left)?; }
            }
            Tile::Title | Tile::Back => {
                let back = tile == Tile::Back;
                if back {
                    self.icon(Glyph::Left, x + m.px(18), cy, 20, fg, CHROME)?;
                }
                self.out.label(
                    Box2 { y: r.y + m.px(2), ..pad(if back { 36 } else { 18 }) },
                    text,
                    fg,
                    18,
                    600,
                    Align::Left,
                )?;
            }
            Tile::Band(stripe, joined) => {
                let left = x == 0;
                self.out.fill(r, PAGE)?;
                let a = m.px(8);
                for (y, bottom) in [(r.y - a, true), (r.y + r.h, false)] {
                    if y + a <= g.client().h && !(joined && bottom) && y >= g.canvas.y {
                        self.mark(
                            Box2 { x: if left { r.w - a } else { x }, y, w: a, h: a },
                            Mark::Corner { right: left, bottom, inside: CHROME, outside: PAGE },
                        )?;
                    }
                }
                if let Some(color) = stripe {
                    let w = m.px(4);
                    self.out.fill(Box2 { x: if left { x } else { x + r.w - w }, w, ..r }, if disabled { OFF } else { color })?;
                }
            }
            Tile::Book(color, raised) | Tile::Section(color, raised) => {
                let book = matches!(tile, Tile::Book(..));
                let c = if disabled { OFF } else { color };
                if book {
                    self.cover(
                        Box2 { x: x + m.px(18), y: cy - m.px(11), w: m.px(18), h: m.px(22) },
                        c,
                        if raised { PAGE } else { CHROME },
                    )?;
                } else {
                    self.rounded(
                        Box2 { x: x + m.px(48), y: cy - m.px(8), w: m.px(20), h: m.px(16) },
                        5,
                        colors(c).0,
                        if raised { PAGE } else { CHROME },
                        true,
                    )?;
                }
                self.out.label(
                    {
                        let mut label = pad(if book { 48 } else { 80 });
                        if matches!(cell.action, Some(super::Act::Put(..))) {
                            label.w -= m.px(10);
                        }
                        label
                    },
                    text,
                    if open || raised { fg } else { soft },
                    if book { 16 } else { 15 },
                    if open { 600 } else { 400 },
                    Align::Left,
                )?;
            }
            Tile::Page(level, starred) => {
                let n = 18 + 18 * level;
                if level > 0 {
                    let a = x + m.px(n - 10);
                    let stroke = (m.px(12) + 5) / 10;
                    let c = if disabled { EDGE } else { OFF };
                    self.out.fill(Box2 { x: a, y: r.y + m.px(14), w: stroke, h: m.px(10) }, c)?;
                    self.out.fill(Box2 { x: a, y: r.y + m.px(24) - stroke, w: m.px(6), h: stroke }, c)?;
                }
                let mut label = pad(n);
                if starred {
                    label.w -= m.px(18);
                    self.icon(Glyph::Star(true), x + r.w - m.px(6), cy, 12, super::page_paint::STAR_GOLD, PAGE)?;
                }
                self.out.label(label, text, fg, 15, if open { 600 } else { 400 }, Align::Left)?;
            }
            Tile::Dots(raised) => self.icon(
                Glyph::Dots,
                x + r.w / 2,
                cy,
                20,
                if open { fg } else { soft },
                if raised { PAGE } else { CHROME },
            )?,
            Tile::Bin | Tile::Add(_) => {
                let section = tile == Tile::Add(true);
                if tile == Tile::Bin {
                    self.out.fill(Box2 { x: m.px(18), y: r.y, w: g.canvas.x - m.px(36), h: m.px(1) }, EDGE)?;
                }
                self.icon(
                    if tile == Tile::Bin { Glyph::Bin } else { Glyph::Plus },
                    x + m.px(if section { 58 } else { 28 }),
                    cy,
                    20,
                    soft,
                    CHROME,
                )?;
                self.out.label(pad(if section { 80 } else { 48 }), text, soft, 15, 400, Align::Left)?;
            }
            Tile::More => self.out.label(r.inset(m.px(18), 0), text, soft, 14, 400, Align::Right)?,
            Tile::Export { compact } => {
                // The inline export and format share the 216-DIP card.
                let left = if compact { g.panel.x + m.px(18) } else { x + m.px(9) };
                let label = Box2 { x: left, w: x + r.w - left, ..r };
                self.out.label(label, text, if cell.action.is_none() { OFF } else { fg }, 14, 600, Align::Left)?;
            }
            Tile::Format { compact } => {
                // Keep the field inside the format button on both menus.
                let h = m.px(32);
                // Leave an extra DIP below the field in the shared path row.
                let y = if compact && !g.strip && r.y == g.band.h { r.y + m.px(3) } else { cy - h / 2 };
                let field = Box2 { x: x + m.px(4), y, w: r.w - m.px(if compact { 8 } else { 16 }), h };
                self.rounded(field, 8, RAISED, if compact { CHROME } else { RAISED }, false)?;
                self.out.label(field, text, if cell.action.is_none() { OFF } else { fg }, 14, 400, Align::Center)?;
            }
            Tile::Duplicate | Tile::Rename(_) | Tile::Move(_) | Tile::Indent | Tile::Outdent | Tile::Delete(_) => {
                use LibraryKind::Section;
                let indent = if matches!(tile, Tile::Rename(Section) | Tile::Move(Section) | Tile::Delete(Section)) { 24 } else { 0 };
                let glyph = match tile {
                    Tile::Duplicate => Glyph::Duplicate,
                    Tile::Rename(_) => Glyph::Pen,
                    Tile::Move(_) => Glyph::Move,
                    Tile::Indent => Glyph::Indent,
                    Tile::Outdent => Glyph::Outdent,
                    _ => Glyph::Bin,
                };
                let c = if disabled || cell.action.is_none() {
                    OFF
                } else if matches!(tile, Tile::Delete(_)) {
                    DANGER
                } else {
                    TEXT
                };
                let tight = matches!(tile, Tile::Indent | Tile::Outdent | Tile::Duplicate | Tile::Delete(LibraryKind::Page)
                    | Tile::Rename(LibraryKind::Page) | Tile::Move(LibraryKind::Page));
                let (label, icon) = if tight {
                    // Measure the actual face at this DPI. Keep at least 4 DIP
                    // from the hit boundary even with wider font substitution.
                    let width = self.out.advance_at(text, m, 14)?;
                    let offset = (r.w - width - m.px(4)).clamp(m.px(30), m.px(34));
                    (Box2 { x: x + offset, w: r.w - offset - m.px(4), ..r }, offset - m.px(15))
                } else { (pad(56 + indent), m.px(34 + indent)) };
                self.icon(glyph, x + icon, cy, 20, c, RAISED)?;
                self.out.label(label, text, c, 14, 400, Align::Left)?;
            }
            Tile::Question => self.out.label(r, text, soft, 14, 400, Align::Left)?,
            Tile::Field(c) => self.field(r, text, c, fg, (r.y < g.canvas.y).then_some(open))?,
            Tile::TabPopup => {
                self.outline(r, 8, 1., EDGE, RAISED)?;
                if open {
                    self.out.fill(Box2 { x: x + m.px(10), y: r.y + m.px(6) + 2 * m.px(44),
                        w: r.w - m.px(20), h: m.px(1) }, EDGE)?;
                }
            }
            Tile::TabMore => self.icon(Glyph::Dots, x + r.w / 2, cy, 20, fg, RAISED)?,
            Tile::TabColor(color) => {
                let circle = |radius| {
                    let d = m.px(radius);
                    Box2 { x: x + r.w / 2 - d, y: cy - d, w: 2 * d, h: 2 * d }
                };
                if open { self.outline(circle(17), 17, 2., TEXT, RAISED)?; }
                self.rounded(circle(13), 13, color, RAISED, false)?;
            }
            Tile::Cancel | Tile::Done(_) | Tile::Confirm | Tile::Recover => {
                match tile {
                    Tile::Done(c) => self.rounded(r, 8, if disabled { RAISED } else { colors(c).0 }, PAGE, false)?,
                    Tile::Confirm => {
                        self.outline(r, 8, 1., [224, 101, 92], [74, 28, 26])?;
                    }
                    Tile::Recover => self.rounded(r, 8, RAISED, CHROME, false)?,
                    _ => (),
                }
                self.out.label(
                    r,
                    text,
                    if tile == Tile::Cancel { soft } else { fg },
                    14,
                    if matches!(tile, Tile::Done(_) | Tile::Confirm) { 600 } else { 400 },
                    Align::Center,
                )?;
            }
            Tile::Moving { empty } => {
                self.rounded(r, 8, RAISED, CHROME, false)?;
                let note = Box2 { x: x + m.px(12), y: r.y + m.px(10), h: m.px(20), w: r.w - m.px(60) };
                self.out.label(note, text, fg, 14, 600, Align::Left)?;
                self.out.label(
                    Box2 { y: note.y + note.h, ..note },
                    if empty { "Tap where it goes" } else { "Tap the row it goes above" },
                    soft,
                    12,
                    400,
                    Align::Left,
                )?;
            }
            Tile::Cross => self.icon(Glyph::Cross, x + r.w / 2, cy, 20, fg, RAISED)?,
            Tile::Destination(section, c) => {
                let m = self.m;
                self.out.label(Box2 { x: x + m.px(18), w: m.px(22), ..r }, "To", soft, 14, 400, Align::Left)?;
                self.rounded(
                    Box2 { x: x + m.px(41), y: cy - m.px(7), w: m.px(18), h: m.px(14) },
                    4,
                    colors(c).0,
                    CHROME,
                    true,
                )?;
                let n = if section < 100 { 42 } else { 72 };
                let target = Box2 { x: x + m.px(67), w: r.w - m.px(89 + n), ..r };
                self.out.label(target, text, fg, 15, 600, Align::Left)?;
                let order = Box2 { x: x + r.w - m.px(18 + n), w: m.px(n), ..r };
                self.out.label(order, &format!("Tab {section}"), soft, 12, 400, Align::Right)?;
            }
            Tile::Line(c, kind) => {
                let left = m.px(if kind == LibraryKind::Section { 48 } else { 18 });
                let w = r.w - left - m.px(18);
                for dx in (0..w).step_by(m.px(10) as usize) {
                    self.out.fill(
                        Box2 { x: x + left + dx, w: m.px(5).min(w - dx), h: m.px(1), ..r },
                        if disabled { OFF } else { c },
                    )?;
                }
            }
            Tile::End(kind) => {
                let left = match kind {
                    LibraryKind::Notebook => 48,
                    LibraryKind::Section => 80,
                    LibraryKind::Page => 18,
                };
                self.out.label(pad(left), text, fg, 15, 600, Align::Left)?;
            }
            Tile::Deleted(kind, c) => {
                let icon = Box2 { x: m.px(16), y: cy - m.px(8), w: m.px(20), h: m.px(16) };
                match kind {
                    LibraryKind::Notebook => {
                        self.cover(Box2 { y: cy - m.px(11), w: m.px(18), h: m.px(22), ..icon }, c, CHROME)?
                    }
                    LibraryKind::Section => self.rounded(icon, 5, colors(c).0, CHROME, true)?,
                    LibraryKind::Page => self.icon(Glyph::Page, m.px(26), cy, 20, soft, CHROME)?,
                }
                let title = Box2 { y: cy - m.px(20), h: m.px(20), ..pad(48) };
                self.out.label(title, text, fg, 15, 400, Align::Left)?;
                self.out.label(Box2 { y: cy, ..title }, &format!("{kind:?}"), soft, 12, 400, Align::Left)?;
            }
        }
        Ok(())
    }
}
