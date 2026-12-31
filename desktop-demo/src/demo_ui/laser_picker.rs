//! A live preference, not a pen-palette draft. Borrow the same 240 DIP chooser.
use super::*;
use crate::demo_lifecycle::{Life, Port};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pane { Colour, Width, Custom(usize) }

impl browser::Browser {
    pub(crate) fn allow_laser_head(&self) -> bool {
        !self.studying() && !self.overview.open && !self.export_open
    }

    pub(crate) fn sync_laser(&mut self, life: &Life<impl Port>) {
        self.laser = life.laser.style;
        self.laser_selected = life.laser.selected;
    }

    pub(crate) fn laser_action(&mut self, life: &mut Life<impl Port>, action: &Act) {
        match *action {
            Act::Laser | Act::EditLaser => {
                self.close_chooser();
                self.shelf.search = None;
                action.select_tool(life);
                if *action == Act::EditLaser { self.laser_pane = Some(Pane::Colour); }
            }
            Act::LaserPane(pane) if self.laser_pane.is_some() => self.laser_pane = Some(pane),
            Act::SetLaser(style) if self.laser_pane.is_some() && life.laser.selected => {
                life.laser.style = style;
            }
            Act::Pen(_) | Act::EditPen | Act::PickShape(_) | Act::Shapes | Act::TextBox
            | Act::Eraser | Act::Lasso | Act::SelectRectangle | Act::InsertSpace => {
                // A temporary barrel selection must not turn a return-to-ink
                // tap into an edit of the selected handwriting.
                if life.laser.selected && matches!(action, Act::Pen(_) | Act::EditPen) { life.selection = None; }
                life.laser.leave();
                self.laser_pane = None;
            }
            Act::Overview | Act::OpenExport | Act::Study(_) => life.laser.clear(),
            _ => return,
        }
        self.sync_laser(life);
    }
}

impl Chrome {
    pub(super) fn laser_column(&mut self, style: LaserStyle, paper: painter::Rgb, pane: Pane, lost: usize) {
        let g = self.geometry;
        let (m, col) = (g.metrics, g.panel);
        let mut y = if col.h < m.px(300) && lost == 0 { g.band.h } else { col.y };
        let room = self.chooser_bottom() - y;
        let rect = |x, w, y, h| Box2 { x: col.x + m.px(x), w: m.px(w), y, h: m.px(h) };
        let tile = |i: usize, y| rect(8 + i as i32 * 57, 53, y, 44);
        let tiny = room < 3 * m.px(44);
        let gap = if tiny { m.px(4) } else { m.px(4).min((room - 3 * m.px(44)) / 2) };
        let step = m.px(44) + gap;
        let full = room >= step * 4 + 2 * m.px(24) + m.px(56) + gap;
        let compact = room < step * 4;
        let custom = matches!(pane, Pane::Custom(_));
        // On very short clients a warning or loss can leave only two rows.
        // Fit five 44-DIP targets across, without borrowing warning space.
        if tiny && pane == Pane::Colour {
            self.add(rect(8, 44, y, 44), "Back", Role::Quiet, Some(Act::CloseShapes));
            self.add(rect(53, 44, y, 44), "Width", Role::Button, Some(Act::LaserPane(Pane::Width)));
            self.add(rect(98, 89, y, 44), "Custom", Role::Button, Some(Act::LaserPane(Pane::Custom(0))))
                .selected = !LaserStyle::COLORS.contains(&style.color);
            for (i,color) in LaserStyle::COLORS.into_iter().enumerate() {
                let slot = i as i32 + 4;
                let c = self.add(rect(8 + slot % 5 * 45, 44, y + slot / 5 * step, 44), "", Role::Button,
                    Some(Act::SetLaser(LaserStyle { color, ..style })));
                c.art = Some(Art::LaserDot(color, 24));
                c.selected = style.color == color;
            }
            return;
        }
        // CloseShapes is the shared chooser dismissal (also used for Escape).
        let back = if custom { Act::LaserPane(Pane::Colour) } else { Act::CloseShapes };
        self.add(rect(8, 56, y, 44), "Back", Role::Quiet, Some(back));
        if compact && !custom {
            for (i, p) in [Pane::Colour, Pane::Width].into_iter().enumerate() {
                self.add(rect(68 + 84*i as i32, 80, y, 44), if i == 0 { "Colour" } else { "Width" },
                    Role::Button, Some(Act::LaserPane(p))).selected = p == pane;
            }
        } else if !tiny {
            self.add(rect(72, 160, y, 44), "Laser pointer", Role::PaperTitle, None);
        }
        y += step;
        if full {
            self.add(rect(8, 224, y, 56), "", Role::Quiet, None).art = Some(Art::LaserSample(style, paper));
            y += m.px(56) + gap;
        }
        if let Pane::Custom(channel) = pane {
            for (i, label) in ["R", "G", "B"].into_iter().enumerate() {
                let r = if tiny { rect(68 + i as i32 * 55, 53, y-step, 44) }
                    else { rect(8 + i as i32 * 76, 72, y, 44) };
                self.add(r, format!("{label} {}", style.color[i]),
                    Role::Button, Some(Act::LaserPane(Pane::Custom(i)))).selected = channel == i;
            }
            if !tiny { y += step; }
            for (i, delta) in [-16, -1, 1, 16].into_iter().enumerate() {
                let mut next = style;
                next.color[channel] = style.color[channel].saturating_add_signed(delta);
                self.add(tile(i, y), format!("{delta:+}"), Role::Button, (style != next).then_some(Act::SetLaser(next)));
            }
            return;
        }
        if !compact || pane == Pane::Colour {
            if full { self.add(rect(8, 224, y, 24), "Colour", Role::PaperHeading, None); y += m.px(24); }
            for (i, color) in LaserStyle::COLORS.into_iter().enumerate() {
                let c = self.add(tile(i % 4, y + (i / 4) as i32 * step), "", Role::Button,
                    Some(Act::SetLaser(LaserStyle { color, ..style })));
                c.art = Some(Art::LaserDot(color, 24));
                c.selected = style.color == color;
            }
            self.add(tile(2, y + step), "Custom", Role::Button,
                Some(Act::LaserPane(Pane::Custom(0)))).selected = !LaserStyle::COLORS.contains(&style.color);
            y += step * 2;
        }
        if !compact || pane == Pane::Width {
            if full { self.add(rect(8, 224, y, 24), "Width", Role::PaperHeading, None); y += m.px(24); }
            for (i, width) in LaserStyle::WIDTHS.into_iter().enumerate() {
                let c = self.add(tile(i, y), "", Role::Button, Some(Act::SetLaser(LaserStyle { width, ..style })));
                c.art = Some(Art::LaserDot(painter::TEXT, width));
                c.selected = style.width == width;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_ui::tests::{fixture, validate};

    #[test]
    fn laser_column_full_compact_and_rgb_steps_have_proved_targets() {
        let palette = fixture().pens;
        for dpi in [96, 110, 144, 192, 240] {
            let m = Metrics::new(dpi);
            for (width, height, warning) in [(1440,880,false), (1136,860,false), (1025,800,false), (720,480,false),
                (480,300,false), (320,232,false), (320,180,false), (320,180,true)] {
                let mut b = browser::Browser::default();
                b.strip = m.strip_for(m.px(width), false);
                if warning { b.status = Status::Warning("Check the destination"); }
                b.laser_selected = true;
                b.laser_pane = Some(Pane::Colour);
                let g = b.geometry(m, m.px(width), m.px(height), false).unwrap();
                assert_eq!(g.panel.w, m.px(240));
                for pane in [Pane::Colour, Pane::Width, Pane::Custom(1)] {
                    b.laser_pane = Some(pane);
                    let menu = b.scene(g, Default::default(), Some(&palette), Look::default(),
                        Default::default(), Default::default(), None, 0, None);
                    validate(&menu);
                    let find = |name| menu.cells.iter().find(|c| c.text == name);
                    assert!(find("Back").is_some());
                    if height > 400 {
                        let sample = menu.cells.iter().find(|c| matches!(c.art, Some(Art::LaserSample(..)))).unwrap();
                        assert_eq!((sample.rect.w,sample.rect.h), (m.px(224),m.px(56)));
                        assert!(find("Laser pointer").is_some());
                        let pic = shapes::Picture { art: sample.art.clone().unwrap(), metrics: m, w: sample.rect.w,
                            h: sample.rect.h, selected: false, disabled: false, captions: false };
                        assert_eq!(pic.render().unwrap().len(), (sample.rect.w*sample.rect.h*4) as usize);
                    }
                    if pane == Pane::Colour {
                        let custom = find("Custom").unwrap();
                        if !warning { assert_eq!(custom.rect.w, m.px(53)); }
                        for color in LaserStyle::COLORS {
                            let action = Act::SetLaser(LaserStyle { color, ..b.laser });
                            let c = menu.cells.iter().find(|c| c.action == Some(action.clone())).unwrap();
                            assert_eq!((c.rect.w, c.rect.h), (m.px(if warning { 44 } else { 53 }), m.px(44)));
                        }
                    } else if pane == Pane::Width {
                        for width in LaserStyle::WIDTHS {
                            assert!(menu.cells.iter().any(|c| c.art == Some(Art::LaserDot(painter::TEXT, width))));
                        }
                    } else {
                        assert!(find("+16").unwrap().action == Some(Act::SetLaser(LaserStyle { color: [255,61,32], width: 5 })));
                    }
                }
                b.route(b.dismissal().unwrap(), false, None);
                assert!(b.laser_pane.is_none() && b.laser_selected && b.form.is_none());
            }
        }
    }
}
