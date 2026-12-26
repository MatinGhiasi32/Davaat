use super::*;

impl Panel<'_> {
    pub(super) fn strip(&self, mut out: Chrome) -> Chrome {
        let m = out.geometry.metrics;
        let pitch = m.px(BUTTON_H) + m.px(GAP);
        // Four rows fit even at the 180 DIP floor. Keep the 144 DIP eraser and
        // 70 DIP Lasso intact, sharing the top row only on the shortest clients.
        let rows = out.geometry.panel.h / pitch;
        let short = rows < 5;
        let mut y = m.px(GAP);
        let mut show = Row::new(BUTTON_H);
        let (lasso, eraser) = self.tool_labels();
        if short {
            show.put(7, 78, "Show", Some(Act::TogglePanel));
            if self.palette.is_some() { show.put(82, 153, lasso, Some(Act::Lasso)).selected = self.lasso.selected; }
        } else {
            show.put(7, 153, "Show panel", Some(Act::TogglePanel));
        }
        out.push(y, self.header(show, STRIP_W));
        let Some(palette) = self.palette else { return out };
        let count = palette.presets().len();
        let pairs = count.div_ceil(2);
        let all = pairs as i32 + if short { 3 } else { 4 } <= rows;
        let visible = if all { pairs } else { 1 };
        for pair in 0..visible {
            let mut pens = Row::new(BUTTON_H);
            let i = if all { pair * 2 } else { palette.selected() };
            self.pen(&mut pens, 7, 78, palette, i, false);
            if !all || i + 1 < count {
                self.pen(&mut pens, 82, 153, palette, (i + 1) % count, !all);
            }
            y += pitch;
            out.push(y, pens);
        }
        let mut tools = Row::new(BUTTON_H);
        tools.put(7, 153, eraser, Some(Act::Eraser)).selected = self.eraser.selected;
        y += pitch;
        out.push(y, tools);
        if !short {
            let mut select = Row::new(BUTTON_H);
            select.put(7, 153, lasso, Some(Act::Lasso)).selected = self.lasso.selected;
            y += pitch;
            out.push(y, select);
        }
        let mut history = Row::new(BUTTON_H);
        history.put(7, 78, "Undo", Some(Act::History(History::Undo)));
        history.put(82, 153, "Redo", Some(Act::History(History::Redo)));
        out.push(y + pitch, history);
        out
    }
}
