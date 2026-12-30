//! The open page is the only state. Choices use the same checked history path
//! as Undo; no draft paper or saved pen settings live in this column.
use super::*;
use nightink::page::{PaperChoice, Spacing};
use painter::{Rgb, CHROME, PRESS, RAISED, TEXT};
use shapes::{corner, mix, Picture};

const KINDS: [(Lines, &str); 7] = [
    (Lines::Blank, "Blank"), (Lines::Ruled, "Ruled"), (Lines::Grid, "Grid"), (Lines::Dotted, "Dots"),
    (Lines::Keywords, "Keywords"), (Lines::Columns, "Columns"), (Lines::Checklist, "Checklist"),
];
const SPACING: [(Spacing, &str); 3] = [
    (Spacing::Narrow, "Narrow"), (Spacing::Normal, "Normal"), (Spacing::Wide, "Wide"),
];

impl Chrome {
    pub(super) fn paper_column(&mut self, paper: Look, lost: usize) {
        let g = self.geometry;
        let (m, col) = (g.metrics, g.panel);
        let tall = col.h >= m.px(316);
        let header = col.h >= m.px(300); // Shared chooser_frame reserves the path at this height.
        let inset = if g.strip && !header { m.px(40) } else { 0 };
        let bottom = self.chooser_bottom();
        let tile = |x, w, y, h| Box2 { x: col.x + m.px(x), w: m.px(w), y, h };
        for cell in &mut self.cells {
            if cell.action == Some(Act::Paper) { cell.selected = true; }
        }
        if header || lost == 0 {
            let (y, h) = if header { (col.y + m.px(8), m.px(44)) }
                else if g.strip { (col.y, inset) } else { (g.band.h, col.y - g.band.h) };
            self.add(tile(8, 76, y, h), "Back", Role::Quiet, Some(Act::ClosePaper));
        }
        let room = bottom - col.y - inset;
        let gap = m.px(4).min(room / 2 - m.px(40));
        let h = if tall { m.px(64) } else { m.px(56).min(room / 2 - gap) };
        let top = col.y + if header { m.px(64) } else { inset + gap };
        // Squeeze only gaps if a save warning needs the last few DIP.
        let lift = (col.y + m.px(308) - bottom).max(0);
        let second = if tall { col.y + m.px(136) - lift / 3 } else { top + h + gap };
        for (i, (lines, label)) in KINDS.into_iter().enumerate() {
            let rect = if i < 4 { tile(8 + i as i32 * 57, 53, top, h) }
                else if tall { tile(8 + (i as i32 - 4) * 76, 72, second, h) }
                else {
                    let (x, w) = [(8, 58), (70, 52), (126, 54)][i - 4];
                    tile(x, w, second, h)
                };
            let selected = lines == paper.lines;
            let action = History::SetPaper(PaperChoice { lines, spacing: None });
            let c = self.add(rect, label, Role::Button, (!selected).then_some(Act::History(action)));
            c.art = Some(Art::PaperTile(lines, paper.start.right()));
            c.selected = selected;
        }
        let enabled = paper.lines != Lines::Blank;
        let role = if enabled { Role::Button } else { Role::Disabled };
        let spacing = paper.rule_spacing_pt();
        if !tall {
            let c = self.add(tile(184, 48, second, h), "Spacing", role, enabled.then_some(Act::History(History::CycleSpacing)));
            c.art = Some(Art::PaperSpacing);
            c.subtitle = SPACING.iter().find(|(size, _)| spacing == size.points())
                .map(|&(_, label)| label.into()).or_else(|| Some(format!("{spacing:.2}").into_boxed_str()));
            return;
        }
        for (i, (size, label)) in SPACING.into_iter().enumerate() {
            let rect = tile(8 + i as i32 * 76, 72, col.y + m.px(212) - lift * 2 / 3, m.px(44));
            let selected = enabled && spacing == size.points();
            let action = History::SetPaper(PaperChoice { lines: paper.lines, spacing: Some(size) });
            let c = self.add(rect, label, role, (enabled && !selected).then_some(Act::History(action)));
            c.art = Some(Art::PaperField);
            c.selected = selected;
        }
        for (x, label, right) in [(8, "Starts left", false), (122, "Starts right", true)] {
            let selected = right == paper.start.right();
            let rect = tile(x, 110, col.y + m.px(264) - lift, m.px(44));
            let c = self.add(rect, label, Role::Button, (!selected).then_some(Act::History(History::SwitchStart(m.dpi()))));
            c.art = Some(Art::PaperField);
            c.selected = selected;
        }
        if paper.paper_guides().divider_x_pt.is_some() && col.h >= m.px(370) {
            // Never overlap a save warning on a short strip. A quiet Saved
            // footer can give way; Tools remains available at every height.
            let button = tile(8, 224, col.y + m.px(318), m.px(44));
            self.cells.retain(|c| !(c.nav == Some(Nav::Message) && c.role == Role::Info
                && c.text == "Saved" && c.rect.y >= col.y && c.rect.y < button.y + button.h));
            if self.chooser_bottom() >= button.y + button.h {
                self.add(button, "Test yourself", Role::Button, Some(Act::Study(study::Command::Start)));
            }
        } else if bottom >= col.y + m.px(358) {
            for (y, label) in [(318, "New pages keep the ruling"), (338, "on dark gray paper.")] {
                self.add(tile(8, 224, col.y + m.px(y), m.px(20)), label, Role::Info, None);
            }
        }
    }
}

impl Picture {
    pub(super) fn paper_pixel(&self, x: f32, y: f32, scale: f32) -> Rgb {
        let (w, h) = (self.w as f32 / scale, self.h as f32 / scale);
        let inside = corner(w / 2. - x.abs(), h / 2. - (y - h / 2.).abs(), 8.);
        let field = if self.selected { mix(TEXT, PRESS, (inside - 1.6) * scale + 0.5) } else { RAISED };
        let bg = mix(CHROME, field, inside * scale + 0.5);
        let Art::PaperTile(lines, right) = self.art else { return bg };
        let (half, top, height) = (w / 2. - 8., if h >= 60. { 7. } else { 3. }, (h - 25.).min(32.));
        let edge = corner(half - x.abs(), height / 2. - (y - top - height / 2.).abs(), 4.);
        if edge * scale < -0.5 { return bg; }
        let from_start = half + if right { -x } else { x };
        let row = height / 4.;
        let dx = (x - 4.).rem_euclid(8.) - 4.;
        let dy = (y - top).rem_euclid(row) - row / 2.;
        let radius = |d: f32| 0.5 + (0.5 - d.abs()) * scale;
        let guide = match lines {
            Lines::Blank => 0.,
            Lines::Grid => radius(dx).max(radius(dy)),
            Lines::Dotted => (1. - dx.hypot(dy)) * scale + 0.5,
            _ => radius(dy),
        };
        let mut sheet = mix(nightink::defaults::PAGE, [106, 122, 128], guide);
        if matches!(lines, Lines::Ruled | Lines::Keywords | Lines::Columns | Lines::Checklist) {
            let inset = if lines == Lines::Keywords { half * 0.55 } else { 8. };
            let mut margin = radius(from_start - inset);
            if lines == Lines::Columns { margin = margin.max(radius(x)); }
            sheet = mix(sheet, [142, 100, 100], margin);
            if lines == Lines::Checklist {
                let size = (row / 4.).min(2.);
                let d = (from_start - 4.).abs().max((dy + row * 0.42).abs());
                sheet = mix(sheet, [130, 147, 153], radius(d - size));
            }
        }
        mix(bg, sheet, edge * scale + 0.5)
    }
}
