//! Choose among living paths only. The planner and the original writer each
//! supply their own rows; neither needs to materialize or sort a second tree.
use super::{Id, Reverse};

type Slot = (f64, Id); // finite position, then stable ID
pub(crate) type Path = [Slot; 3];

#[derive(PartialEq, PartialOrd)]
enum Rank {
    Next(Slot),
    Previous(Reverse<Slot>),
    NextSection(Slot, Slot),
    PreviousSection(Reverse<Slot>, Slot),
    Elsewhere(Path),
}

pub(crate) struct Choice {
    from: Option<Path>,
    best: Option<(Rank, Id)>,
}

impl Choice {
    pub(crate) fn new(from: Option<Path>) -> Self {
        Self { from, best: None }
    }

    pub(crate) fn consider(&mut self, path: Path) {
        let [book, section, page] = path;
        let rank = match self.from {
            Some([_, s, p]) if section.1 == s.1 => {
                if page > p { Rank::Next(page) } else { Rank::Previous(Reverse(page)) }
            }
            Some([b, s, _]) if book.1 == b.1 => {
                // In a different section always start at its first usable page.
                if section > s { Rank::NextSection(section, page) }
                else { Rank::PreviousSection(Reverse(section), page) }
            }
            _ => Rank::Elsewhere(path),
        };
        if self.best.as_ref().is_none_or(|(best, _)| rank < *best) {
            self.best = Some((rank, page.1));
        }
    }

    pub(crate) fn page(self) -> Option<Id> {
        self.best.map(|(_, id)| id)
    }
}
