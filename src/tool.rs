//! Which tool a pen contact uses. Decided from the pen's own buttons, whatever is selected on screen.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Draw,
    Erase,
    Lasso,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PenButtons {
    pub barrel: bool,
    /// The eraser end is touching or pointing at the screen.
    pub eraser: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Keep using this tool.
    Use(Tool),
    /// The side button was pressed just after touching down: turn the short ink into a lasso.
    TurnIntoLasso,
    /// The side button was released: close the lasso and go back to the pen.
    FinishLasso,
    /// Still touching after the lasso ended. Do nothing until the pen lifts, so that letting go of
    /// the button a moment before lifting does not leave a stray mark.
    Idle,
}

/// The side button often lands a moment after the tip.
const LATE_BUTTON_MS: f64 = 120.0;

pub struct Contact {
    tool: Option<Tool>,
    start_ms: f64,
}

impl Contact {
    pub fn down(b: PenButtons, now_ms: f64) -> (Contact, Tool) {
        let tool = if b.eraser { Tool::Erase } else if b.barrel { Tool::Lasso } else { Tool::Draw };
        (Contact { tool: Some(tool), start_ms: now_ms }, tool)
    }

    pub fn update(&mut self, b: PenButtons, now_ms: f64) -> Step {
        match self.tool {
            None => Step::Idle,
            Some(Tool::Lasso) if !b.barrel => {
                self.tool = None;
                Step::FinishLasso
            }
            Some(Tool::Draw) if b.barrel && now_ms - self.start_ms <= LATE_BUTTON_MS => {
                self.tool = Some(Tool::Lasso);
                Step::TurnIntoLasso
            }
            Some(t) => Step::Use(t),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TIP: PenButtons = PenButtons { barrel: false, eraser: false };
    const SIDE: PenButtons = PenButtons { barrel: true, eraser: false };
    const BACK: PenButtons = PenButtons { barrel: false, eraser: true };

    #[test]
    fn each_end_and_button_picks_its_tool() {
        assert_eq!(Contact::down(TIP, 0.0).1, Tool::Draw);
        assert_eq!(Contact::down(SIDE, 0.0).1, Tool::Lasso);
        assert_eq!(Contact::down(BACK, 0.0).1, Tool::Erase);
        assert_eq!(Contact::down(PenButtons { barrel: true, eraser: true }, 0.0).1, Tool::Erase);
    }

    #[test]
    fn releasing_the_button_ends_the_lasso_without_drawing() {
        let (mut c, _) = Contact::down(SIDE, 0.0);
        assert_eq!(c.update(SIDE, 50.0), Step::Use(Tool::Lasso));
        assert_eq!(c.update(TIP, 60.0), Step::FinishLasso);
        assert_eq!(c.update(TIP, 70.0), Step::Idle);
        assert_eq!(c.update(SIDE, 80.0), Step::Idle);
        assert_eq!(Contact::down(TIP, 90.0).1, Tool::Draw);
    }

    #[test]
    fn a_late_button_counts_but_a_squeeze_mid_word_does_not() {
        let (mut c, _) = Contact::down(TIP, 0.0);
        assert_eq!(c.update(SIDE, 60.0), Step::TurnIntoLasso);
        let (mut c, _) = Contact::down(TIP, 0.0);
        assert_eq!(c.update(SIDE, 400.0), Step::Use(Tool::Draw));
    }
}
