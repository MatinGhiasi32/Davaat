//! Session-only shape choice. Like Export, the chooser borrows the right column.
use super::{browser::Browser, Act, Art, Box2, Chrome, Role, Shape};
use crate::demo_lifecycle::{Life, Port};

use Shape::*;

pub(super) const GROUPS: [(&str, &[Shape]); 4] = [
    ("Lines", &[Line, Dashed, Arrow, DoubleArrow, Elbow, ElbowArrow]),
    ("Basic", &[Rectangle, Rounded, Ellipse, Triangle, RightTriangle, Diamond, Parallelogram, Trapezoid,
        Pentagon, Hexagon, Star]),
    ("Graphs", &[Axes, CornerAxes, Axes3D, NumberLine, Grid]),
    ("Notes", &[LeftBrace, RightBrace, LeftBracket, RightBracket, Cube, Cylinder, Cone, Sphere]),
];

impl Shape {
    pub(super) fn label(self) -> &'static str {
        match self {
            Line => "Line",
            Dashed => "Dashed line",
            Arrow => "Arrow",
            DoubleArrow => "Double arrow",
            Elbow => "Elbow connector",
            ElbowArrow => "Elbow arrow",
            Rectangle => "Rectangle",
            Rounded => "Rounded rectangle",
            Ellipse => "Ellipse",
            Triangle => "Triangle",
            RightTriangle => "Right triangle",
            Diamond => "Diamond",
            Parallelogram => "Parallelogram",
            Trapezoid => "Trapezoid",
            Pentagon => "Pentagon",
            Hexagon => "Hexagon",
            Star => "Star",
            Axes => "Axes",
            CornerAxes => "Corner axes",
            Axes3D => "X-Y-Z axes",
            NumberLine => "Number line",
            Grid => "Grid",
            LeftBrace => "Left brace",
            RightBrace => "Right brace",
            LeftBracket => "Left bracket",
            RightBracket => "Right bracket",
            Cube => "Cube",
            Cylinder => "Cylinder",
            Cone => "Cone",
            Sphere => "Sphere",
        }
    }
}

impl Browser {
    pub(crate) fn pick_shape_at(&mut self, life: &mut Life<impl Port>, shape: Shape, g: Option<super::Geometry>) {
        self.take_tool(life, Act::PickShape(shape));
        // A wide desk can leave the other shapes within reach alongside the page.
        self.shapes_open = g.is_some_and(|g| g.band.w >= g.metrics.px(584));
    }

    pub(crate) fn leave_shapes(&mut self, life: &mut Life<impl Port>) {
        self.paper_open = false;
        self.shapes_open = false;
        life.shape = None;
    }

    pub(crate) fn take_tool(&mut self, life: &mut Life<impl Port>, action: Act) {
        self.paper_open = false;
        let open = match action {
            Act::PickShape(shape) => { self.last_shape = Some(shape); false }
            // The tiny Tools row opens a chooser, not a drawing mode. Back
            // (including Escape) must leave ordinary handwriting untouched.
            // The full-size active-shape slot also just reopens the chooser.
            Act::OpenShapes => {
                self.close_chooser();
                self.shelf.search = None; // Never type or press Enter into a covered view.
                self.shapes_open = true;
                return;
            }
            Act::Shapes if life.shape.is_some() && life.selection.is_none() => !self.shapes_open,
            Act::Shapes => self.last_shape.is_none(),
            _ => {
                self.shapes_open = false;
                action.select_tool(life);
                if life.lasso.in_room() && !self.room_seen {
                    self.room_seen = true;
                    self.status = super::Status::Info("Drag down to add space, up to remove it");
                }
                return;
            }
        };
        self.close_chooser();
        if open { self.shelf.search = None; }
        self.shapes_open = open;
        life.select_shape(*self.last_shape.get_or_insert(Shape::Line));
    }
}

impl Chrome {
    pub(super) fn shape_column(&mut self, active: Option<Shape>, anchor: Option<Shape>, lost: usize) {
        let g = self.geometry;
        let (m, col) = (g.metrics, g.panel);
        let header = if col.h < m.px(300) && lost == 0 { g.band.h } else { col.y };
        let room = self.chooser_bottom() - header;
        let button = m.px(44);
        let gap = m.px(4);
        let heading = m.px(24);
        let rows: usize = GROUPS.iter().map(|(_, shapes)| shapes.len().div_ceil(4)).sum();
        let full = room >= button + 4 * heading + rows as i32 * (button + gap);
        let tiny = room < 3 * button + 2 * gap;
        let cell = |x, y, w, h| Box2 { x: col.x + m.px(x), y, w: m.px(w), h };
        let title = active.map_or("Shapes", Shape::label);
        self.add(cell(8, header, if tiny { 44 } else { 56 }, button), "Back", Role::Quiet, Some(Act::CloseShapes));
        let mut y = header + button;
        if full {
            self.add(cell(72, header, 160, button), title, Role::ShapeHeading, None);
            for (name, shapes) in GROUPS {
                self.add(cell(12, y, 216, heading), name, Role::ShapeHeading, None);
                y += heading;
                self.shape_tiles(shapes, active, y, 57, 53);
                y += shapes.len().div_ceil(4) as i32 * (button + gap);
            }
            return;
        }

        // At the shortest snapped height Back shares the tabs' row. Keep 44-DIP
        // hits even when a late save warning reserves the bottom of the column.
        let anchor = anchor.unwrap_or(Line);
        let tabs_y = if tiny { header } else { y + gap };
        let mut shapes = GROUPS[0].1;
        for (i, (name, group)) in GROUPS.into_iter().enumerate() {
            let (left, step) = if tiny { (53, 45) } else { (8, 56) };
            let x = left + i as i32 * step;
            let rect = Box2 { w: m.px(x + step) - m.px(x), ..cell(x, tabs_y, step, button) };
            let tab = self.add(rect, name, Role::Button, Some(Act::BrowseShapes(group[0])));
            tab.selected = group.contains(&anchor);
            if tab.selected { shapes = group; }
        }
        y = tabs_y + button + gap;
        if tiny && room >= 2 * button + heading + gap {
            self.add(cell(12, y, 216, heading), title, Role::ShapeHeading, None);
            y += heading;
        }
        let rows = ((self.chooser_bottom() - y + gap) / (button + gap)) as usize;
        if rows == 0 { return; } // Only the disabled loss strip can take this much room.
        let count = rows * 4;
        let first = shapes.iter().position(|&s| s == anchor).unwrap() / count * count;
        let pages = shapes.len().div_ceil(count);
        if !tiny {
            self.add(cell(68, header, if pages > 1 { 116 } else { 164 }, button), title, Role::ShapeHeading, None);
        }
        if pages > 1 {
            let next = if first + count < shapes.len() { first + count } else { 0 };
            let label = format!("{}/{} ›", first / count + 1, pages);
            let rect = cell(188, if tiny { y } else { header }, 44, button);
            self.add(rect, label, Role::Button, Some(Act::BrowseShapes(shapes[next])));
        }
        let (step, w) = if tiny && pages > 1 { (45, 44) } else { (57, 53) };
        self.shape_tiles(&shapes[first..(first + count).min(shapes.len())], active, y, step, w);
    }

    fn shape_tiles(&mut self, shapes: &[Shape], active: Option<Shape>, y: i32, step: i32, width: i32) {
        let m = self.geometry.metrics;
        for (i, &shape) in shapes.iter().enumerate() {
            let tile = Box2 {
                x: self.geometry.panel.x + m.px(8 + (i % 4) as i32 * step),
                y: y + (i / 4) as i32 * (m.px(44) + m.px(4)),
                w: m.px(width), h: m.px(44),
            };
            let c = self.add(tile, shape.label(), Role::Button, Some(Act::PickShape(shape)));
            c.art = Some(Art::ShapeTile(shape));
            c.selected = active == Some(shape);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_ui::{Geometry, Metrics};

    #[test]
    fn shape_tabs_reach_all_tiles_with_a_late_warning_without_changing_the_active_pen() {
        let palette = nightink::demo_presets::PenPalette::default();
        for (w, h) in [(320,180), (320,232), (720,180), (720,280), (720,640), (1440,880)] {
            for dpi in [96, 101, 109, 120, 144, 192, 288] {
                let m = Metrics::new(dpi);
                let mut browser = Browser::default();
                browser.shapes_open = true;
                browser.strip = w < 584;
                browser.status = crate::demo_ui::Status::Warning("Not saved");
                let g: Geometry = browser.geometry(m,m.px(w),m.px(h),false).unwrap();
                let frame = |b: &Browser| b.scene_with_shape(g, Default::default(), Some(&palette), Default::default(),
                    Default::default(), Default::default(), Some(Star), None, 0, None);
                let mut seen = Vec::new();
                let mut pages = vec![Star];
                while let Some(anchor) = pages.pop() {
                    if seen.contains(&anchor) { continue; }
                    browser.route_at(g, Act::BrowseShapes(anchor), false, None);
                    let page = frame(&browser);
                    crate::demo_ui::tests::validate(&page);
                    for c in &page.cells {
                        match c.action {
                            Some(Act::PickShape(shape)) => {
                                assert_eq!(c.selected, shape == Star);
                                assert!(c.rect.h >= m.px(44) && c.rect.w >= m.px(44));
                                seen.push(shape);
                            }
                            Some(Act::BrowseShapes(shape)) => pages.push(shape),
                            _ => {}
                        }
                    }
                    assert!(seen.contains(&anchor));
                }
                assert_eq!(seen.len(), 30, "{w}x{h} @ {dpi}");
            }
        }
    }
}
