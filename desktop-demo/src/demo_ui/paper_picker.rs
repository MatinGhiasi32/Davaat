//! Only the custom colour is a draft. Every other paper change goes through
//! the checked page history path immediately, without touching any pen.
use super::*;
use nightink::model::{distance_pt, DISTANCES_MM10};
use nightink::page::PaperChoice;
use painter::{Rgb, CHROME, PRESS, RAISED, TEXT};
use shapes::{corner, mix, Picture};

const STYLES: [(Lines, &str); 4] = [
    (Lines::Dotted, "Dots"), (Lines::Keywords, "Keywords"),
    (Lines::Columns, "Columns"), (Lines::Checklist, "Checklist"),
];
const PAPERS: [Rgb; 7] = [
    nightink::defaults::NEW_PAGE_PAPER, [0; 3], [24, 32, 43], [24, 35, 30],
    [255; 3], [250, 246, 236], [236, 235, 232],
];

#[derive(Default, Clone, Copy, PartialEq)]
pub(crate) enum Pane {
    #[default]
    Background,
    Lines,
    Styles,
    Custom(Rgb, usize),
}

fn choose(lines: Lines) -> Act {
    Act::History(History::SetPaper(PaperChoice { lines, spacing: None }))
}

fn distance_label(spacing: f32) -> String {
    let mm = DISTANCES_MM10.into_iter().find(|&n| distance_pt(n) == spacing)
        .map_or_else(|| spacing * 25.4 / 72., |n| f32::from(n) / 10.);
    if mm.fract() == 0. { format!("{mm} mm") } else { format!("{mm:.1} mm") }
}

impl browser::Browser {
    pub(crate) fn paper_submitted(&mut self, command: History) {
        if matches!(command, History::Background(_)) {
            self.paper_pane = Pane::Background;
        }
    }
}

impl Chrome {
    pub(super) fn paper_column(&mut self, paper: Look, lost: usize, pane: Pane, hints: nightink::demo_bridge::PaperHints) {
        let g = self.geometry;
        let (m, col) = (g.metrics, g.panel);
        let bottom = self.chooser_bottom();
        let header = col.h >= m.px(300);
        // In the smallest clients the chooser shares the 40-DIP context row.
        // Never borrow that row while it holds the loss acknowledgement.
        let show_header = header || lost == 0;
        let y = if header { col.y + m.px(6) } else if g.strip { col.y } else { g.band.h };
        let mut h = if header { m.px(44) } else { m.px(44).min((bottom - y) / 3).max(m.px(40)) };
        let rect = |x, w, y, h| Box2 { x: col.x + m.px(x), w: m.px(w), y, h };
        for cell in &mut self.cells {
            if cell.action == Some(Act::Paper) { cell.selected = true; }
        }
        let mut top = (y + h + m.px(4)).min(bottom - 2 * m.px(40)).max(col.y);
        // Add already-rounded pixels: rounding a whole DIP stack at once can
        // lose a pixel per row on a device with a fractional scale.
        let button = m.px(44);
        let gap = m.px(4);
        let full = bottom - top >= 6 * (button + gap) + 5 * m.px(24) + m.px(64);
        let tabs = !full && bottom - top >= 5 * button + 4 * gap;
        let tiny = bottom - top < 3 * button + 2 * gap;
        let styles_only = tiny && pane == Pane::Styles;
        let lines = matches!(pane, Pane::Lines | Pane::Styles);
        let colors = full || !lines;
        let custom = matches!(pane, Pane::Custom(..));
        let has_side = col.h >= m.px(316);
        let use_default = |out: &mut Chrome, r| {
            let used = hints.used_for_new_pages;
            let label = if used { "Used for new pages" } else { "Use for new pages" };
            out.add(r, label, if used { Role::Disabled } else { Role::Button },
                (!used).then_some(Act::History(History::UseForNewPages)));
        };
        if show_header {
            let back = if custom { Act::PaperPane(Pane::Background) } else if styles_only {
                Act::PaperPane(Pane::Lines)
            } else { Act::ClosePaper };
            self.add(rect(8, 48, y, h), "Back", Role::Quiet, Some(back));
            if let Pane::Custom(rgb, _) = pane {
                self.add(rect(60, 92, y, h), "", Role::Quiet, None).swatch = Some(Swatch::Paper(Some(rgb)));
                let done = if rgb == paper.paper { Act::PaperPane(Pane::Background) }
                    else { Act::History(History::Background(rgb)) };
                self.add(rect(156, 76, y, h), "Done", Role::Button, Some(done));
            } else if full || tabs {
                self.add(rect(60, 172, y, h), "Background & lines", Role::PaperTitle, None);
            } else if tiny && colors {
                self.add(rect(56, 44, y, h), "Lines", Role::Button, Some(Act::PaperPane(Pane::Lines)));
                use_default(self, rect(100, 132, y, h));
            } else if tiny {
                self.add(rect(60, 98, y, h), "Background", Role::Button, Some(Act::PaperPane(Pane::Background)));
                self.add(rect(162, 70, y, h), "Styles", Role::Button, Some(Act::PaperPane(Pane::Styles))).selected = styles_only;
            } else {
                self.add(rect(60, 100, y, h), "Background", Role::Button, Some(Act::PaperPane(Pane::Background))).selected = colors;
                self.add(rect(164, 68, y, h), "Lines", Role::Button, Some(Act::PaperPane(Pane::Lines))).selected = lines;
            }
        }
        if let Pane::Custom(rgb, channel) = pane {
            let wide = bottom - top >= 3 * (button + gap + m.px(24));
            h = button.min((bottom - top) / 2);
            if !wide {
                for (i, label) in ["R", "G", "B"].into_iter().enumerate() {
                    let cmd = Act::PaperPane(Pane::Custom(rgb, i));
                    self.add(rect(8 + i as i32 * 76, 72, top, h), format!("{label} {}", rgb[i]),
                        Role::Button, Some(cmd)).selected = channel == i;
                }
                top += h;
            }
            for (i, name) in ["Red", "Green", "Blue"].into_iter().enumerate() {
                if wide {
                    self.add(rect(8, 224, top, m.px(24)), format!("{name}   {}", rgb[i]), Role::PaperHeading, None);
                    top += m.px(24);
                } else if i != channel { continue; }
                for (j, step) in [-16, -1, 1, 16].into_iter().enumerate() {
                    let mut next = rgb;
                    next[i] = rgb[i].saturating_add_signed(step);
                    let action = (rgb != next).then_some(Act::PaperPane(Pane::Custom(next, i)));
                    let role = if action.is_some() { Role::Button } else { Role::Disabled };
                    self.add(rect(8 + 57 * j as i32, 53, top, h), format!("{step:+}"), role, action);
                }
                top += h + gap;
            }
            return;
        }
        if tabs {
            for (x, label, next) in [(8, "Background", Pane::Background), (122, "Lines", Pane::Lines)] {
                self.add(rect(x, 110, top, button), label, Role::Button, Some(Act::PaperPane(next))).selected =
                    (next == Pane::Lines) == lines;
            }
            top += button + gap;
        }
        let heading = |out: &mut Chrome, y: &mut i32, label| {
            out.add(rect(8, 224, *y, m.px(24)), label, Role::PaperHeading, None);
            *y += m.px(24);
        };
        if colors {
            if full || tabs && !hints.faint_ink { heading(self, &mut top, "Background"); }
            h = button.min((bottom - top) / 2);
            let space = gap.min(bottom - top - h * 2);
            for i in 0..8 {
                let c = PAPERS.get(i).copied();
                let selected = c.map_or_else(|| !PAPERS.contains(&paper.paper), |rgb| rgb == paper.paper);
                let action = c.map_or_else(|| Act::PaperPane(Pane::Custom(paper.paper, 0)),
                    |rgb| Act::History(History::Background(rgb)));
                let tile = rect(8 + 57 * (i as i32 % 4), 53, top + (i as i32 / 4) * (h + space), h);
                let cell = self.add(tile, if c.is_none() { "Custom" } else { "" }, Role::Button,
                    (!selected || c.is_none()).then_some(action));
                cell.swatch = Some(Swatch::Paper(c.or(selected.then_some(paper.paper))));
                cell.selected = selected;
            }
            top += h * 2 + space + gap;
            if hints.faint_ink && (full || bottom - top >= button + m.px(24)) {
                heading(self, &mut top, "Ink may blend into paper");
            }
        }
        if full || lines {
            if full { heading(self, &mut top, "Lines"); }
            h = button.min((bottom - top) / if tiny { 2 } else if !full && has_side { 4 } else { 3 });
            let space = if full || tiny { gap } else {
                let n = if has_side { 4 } else { 3 };
                gap.min((bottom - top - n * h) / (n - 1))
            };
            let horizontal = paper.lines.horizontal();
            let vertical = paper.lines.vertical();
            if !styles_only {
                for (x, label, icon, active, next) in [
                    (8, "Horizontal", Lines::Horizontal, horizontal, Lines::axes(!horizontal, vertical)),
                    (122, "Vertical", Lines::Vertical, vertical, Lines::axes(horizontal, !vertical)),
                ] {
                    let c = self.add(rect(x, 110, top, h), label, Role::Button, Some(choose(next)));
                    c.art = Some(Art::PaperTile(icon, false));
                    c.selected = active;
                }
                top += h + space.min(bottom - top - h * 2);
                if full { heading(self, &mut top, "Distance"); }
                let spacing = paper.rule_spacing_pt();
                let enabled = paper.lines != Lines::Blank;
                let smaller = DISTANCES_MM10.into_iter().rev().find(|&n| distance_pt(n) < spacing);
                let larger = DISTANCES_MM10.into_iter().find(|&n| distance_pt(n) > spacing);
                for (x, label, next) in [(8, "−", smaller), (188, "+", larger)] {
                    let action = next.filter(|_| enabled).map(|n| Act::History(History::Distance(n)));
                    self.add(rect(x, 44, top, h), label, if action.is_some() { Role::Button } else { Role::Disabled }, action);
                }
                self.add(rect(56, 128, top, h), distance_label(spacing), if enabled { Role::Quiet } else { Role::Disabled }, None);
                top += h + space;
                if tiny { return; }
            }
            if full { heading(self, &mut top, "Styles"); }
            let tile_h = if full || styles_only { m.px(64) } else { h };
            for (i, (kind, label)) in STYLES.into_iter().enumerate() {
                let selected = kind == paper.lines;
                let c = self.add(rect(8 + i as i32 * 57, 53, top, tile_h), label, Role::Button,
                    (!selected).then_some(choose(kind)));
                c.art = Some(Art::PaperTile(kind, paper.start.right()));
                c.selected = selected;
            }
            top += tile_h + space;
            if has_side {
                for (x, label, right) in [(8, "Starts left", false), (122, "Starts right", true)] {
                    let selected = right == paper.start.right();
                    let c = self.add(rect(x, 110, top, h), label, Role::Button,
                        (!selected).then_some(Act::History(History::SwitchStart(m.dpi()))));
                    c.art = Some(Art::PaperField);
                    c.selected = selected;
                }
                top += h + space;
            }
        }
        if colors && !tiny { use_default(self, rect(8, 224, top, button)); top += button + gap; }
        if paper.paper_guides().divider_x_pt.is_some() && col.h >= m.px(370) {
            // Keep the familiar shortcut on both compact tabs. Only a quiet
            // Saved footer can make way, never an outstanding save warning.
            let y = top.max(col.y + m.px(318));
            if y + button <= col.y + col.h {
                self.cells.retain(|c| !(c.nav == Some(Nav::Message) && c.role == Role::Info
                    && c.text == "Saved" && c.rect.y >= col.y && c.rect.y < y + button));
                if self.chooser_bottom() >= y + button {
                    self.add(rect(8, 224, y, button), "Test yourself", Role::Button, Some(Act::Study(study::Command::Start)));
                }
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
        if matches!(lines, Lines::Horizontal | Lines::Vertical) {
            let (u, v) = if lines == Lines::Horizontal { (x, y - 11.) } else { (y - 11., x) };
            let gap = (v.abs() - 5.).abs().min(v.abs());
            return mix(bg, painter::SOFT, (0.8 - gap).min(7. - u.abs()) * scale + 0.5);
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_ui::tests::{fixture, validate};

    #[test]
    fn paper_compact_sizing_all_panes_and_custom_channels() {
        let palette = fixture().pens;
        let paper = Look { paper: [85, 111, 32], lines: Lines::Columns, ..Look::default() };
        for dpi in [96, 110, 120, 144, 192, 240] {
            let m = Metrics::new(dpi);
            for (width, height) in [(320, 180), (320, 232), (480, 300), (480, 410), (640, 424),
                (720, 478), (640, 534), (640, 640), (720, 644), (1440, 880)] {
                let mut b = browser::Browser::default();
                b.strip = m.strip_for(m.px(width), false);
                b.status = Status::Warning("Check the destination");
                b.paper_hints.faint_ink = true;
                b.route(Act::Paper, false, None);
                let g = b.geometry(m, m.px(width), m.px(height), false).unwrap();
                for pane in [Pane::Background, Pane::Lines, Pane::Styles, Pane::Custom(paper.paper, 1)] {
                    b.route_at(g, Act::PaperPane(pane), false, None);
                    let menu = b.scene(g, Default::default(), Some(&palette), paper,
                        Default::default(), Default::default(), None, 0, None);
                    validate(&menu);
                    let find = |name| menu.cells.iter().find(|c| c.text == name);
                    if pane == Pane::Background {
                        assert!(find("Custom").unwrap().selected);
                        assert!(find("Use for new pages").is_some());
                        assert_eq!(menu.cells.iter().filter(|c| c.swatch.is_some()).count(), 8);
                        if height == 880 { assert!(find("Ink may blend into paper").is_some()); }
                    }
                    if let Pane::Custom(..) = pane {
                        assert!(find("Done").is_some());
                        assert!(menu.cells.iter().any(|c| c.action == Some(Act::PaperPane(Pane::Custom([85, 112, 32], 1)))));
                    }
                }
            }
        }
    }

    #[test]
    fn paper_custom_draft_changes_once_and_disabled_default_cannot_write() {
        let palette = fixture().pens;
        let mut b = browser::Browser::default();
        b.route(Act::Paper, false, None);
        let g = b.geometry(Metrics::new(96), 1440, 880, false).unwrap();
        let menu = |b: &browser::Browser| b.scene(g, Default::default(), Some(&palette), Look::default(),
            Default::default(), Default::default(), None, 0, None);
        for label in ["Custom", "+16", "+1"] {
            let scene = menu(&b);
            let cmd = scene.cells.iter().find(|c| c.text == label).unwrap().action.clone().unwrap();
            assert!(matches!(cmd, Act::PaperPane(_)));
            b.route_at(g, cmd, false, None);
        }
        let scene = menu(&b);
        let cmd = scene.cells.iter().find(|c| c.text == "Done").unwrap().action.clone().unwrap();
        assert!(cmd == Act::History(History::Background([17, 0, 0])));
        b.paper_submitted(History::Background([17, 0, 0]));
        b.paper_hints.used_for_new_pages = true;
        let scene = menu(&b);
        let used = scene.cells.iter().find(|c| c.text == "Used for new pages").unwrap();
        assert!(used.disabled(false) && used.action.is_none());
    }
}
