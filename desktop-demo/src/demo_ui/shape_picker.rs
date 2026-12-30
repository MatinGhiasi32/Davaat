//! Session-only shape choice. Like Export, the chooser borrows the right column.
use super::{browser::Browser, Act, Art, Box2, Chrome, Role, Shape};
use crate::demo_lifecycle::{Life, Port};

impl Shape {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Line => "Line",
            Self::Arrow => "Arrow",
            Self::Rectangle => "Rectangle",
            Self::Ellipse => "Ellipse",
            Self::Triangle => "Triangle",
        }
    }
}

impl Browser {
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
                    self.status = super::Status::Info("Pull down to make room, up to close it");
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
    pub(super) fn shape_column(&mut self, active: Option<Shape>, lost: usize) {
        let g = self.geometry;
        let (m, col) = (g.metrics, g.panel);
        let tall = col.h >= m.px(300);
        let inset = if g.strip && !tall { m.px(40) } else { 0 };
        if tall || lost == 0 {
            let (y, h) = if tall { (col.y + m.px(8), m.px(44)) }
                else if g.strip { (col.y, inset) } else { (g.band.h, col.y - g.band.h) };
            let back = Box2 { x: col.x + m.px(8), y, w: m.px(76), h };
            self.add(back, "Back", Role::Quiet, Some(Act::CloseShapes));
        }
        // At the minimum 180-DIP client height use two shorter rows rather
        // than clipping the last two targets. The normal low layout is 56.
        let room = self.chooser_bottom() - col.y - inset;
        let gap = m.px(4).min(room / 2 - m.px(40));
        let h = if tall { m.px(64) } else { m.px(56).min(room / 2 - gap) };
        let top = col.y + inset + if tall { m.px(64) } else { gap };
        let shapes = [Shape::Line, Shape::Arrow, Shape::Rectangle, Shape::Ellipse, Shape::Triangle];
        for (i, shape) in shapes.into_iter().enumerate() {
            let x = col.x + m.px(8 + (i % 3) as i32 * 76);
            let y = top + (i / 3) as i32 * (h + gap);
            let tile = Box2 { x, y, w: m.px(72), h };
            let c = self.add(tile, shape.label(), Role::Button, Some(Act::PickShape(shape)));
            c.art = Some(Art::ShapeTile(shape));
            c.selected = active == Some(shape);
        }
        if tall {
            for (y, text) in [(212, "Drawn with your pen's"), (232, "colour and width.")] {
                let line = Box2 { x: col.x + m.px(12), y: col.y + m.px(y), w: m.px(216), h: m.px(20) };
                self.add(line, text, Role::Info, None);
            }
        }
    }
}
