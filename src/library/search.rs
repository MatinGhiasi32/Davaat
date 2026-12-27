//! Read-only name search. Keep only the best window and one look-ahead;
//! continuation is by stable ID, never by an ever-growing offset buffer.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameHit {
    pub row: LibraryRow,
    pub notebook: Option<(Id, String)>,
    pub section: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NameResults {
    pub hits: Vec<NameHit>,
    pub earlier: bool,
    pub more: bool,
}

/// Stable IDs, not offsets into an earlier revision's ranking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NameWindow {
    #[default]
    First,
    After(Id),
    Before(Id),
    /// Include the marked result first, or restart if it stopped matching.
    At(Id),
}

fn normalize(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter_map(|c| {
            Some(match c {
                'ي' | 'ى' | 'ئ' => 'ی',
                'ؤ' => 'و',
                'ك' => 'ک',
                'آ' | 'أ' | 'إ' => 'ا',
                'ۀ' | 'ة' => 'ه',
                '٠'..='٩' => (b'0' + (c as u32 - '٠' as u32) as u8) as char,
                '۰'..='۹' => (b'0' + (c as u32 - '۰' as u32) as u8) as char,
                '\u{200c}'
                | '\u{0640}'
                | '\u{0610}'..='\u{061a}'
                | '\u{064b}'..='\u{065f}'
                | '\u{0670}'
                | '\u{06d6}'..='\u{06dc}'
                | '\u{06df}'..='\u{06e4}'
                | '\u{06e7}'..='\u{06e8}'
                | '\u{06ea}'..='\u{06ed}'
                | '\u{0898}'..='\u{089f}'
                | '\u{08ca}'..='\u{08e1}'
                | '\u{08e3}'..='\u{08ff}' => return None,
                c => c,
            })
        })
        .collect()
}

// Kind, real before placeholder, prefix before substring, then the library's
// exact book / section / page order (including the ID tie-breaker).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Ranked<'a> {
    kind: usize,
    untitled: bool,
    not_prefix: bool,
    path: [Option<OrderedNode<'a>>; 3],
}

impl Ranked<'_> {
    fn display(self) -> NameHit {
        let row = LibraryRow::display(self.path[self.kind].unwrap().node);
        let notebook = (self.kind > 0).then(|| {
            let n = LibraryRow::display(self.path[0].unwrap().node);
            (n.id, n.name)
        });
        let section =
            (self.kind == 2).then(|| LibraryRow::display(self.path[1].unwrap().node).name);
        NameHit {
            row,
            notebook,
            section,
        }
    }
}

// One bounded heap in either direction, including one look-ahead.
fn best<T: Ord>(hits: impl Iterator<Item = T>) -> (Vec<T>, bool) {
    let mut heap = BinaryHeap::new();
    for hit in hits {
        if heap.len() <= MAX_LIBRARY_ROWS {
            heap.push(hit);
        } else if heap.peek().is_some_and(|last| hit < *last) {
            *heap.peek_mut().unwrap() = hit;
        }
    }
    let mut hits = heap.into_sorted_vec();
    let more = hits.len() > MAX_LIBRARY_ROWS;
    hits.truncate(MAX_LIBRARY_ROWS);
    (hits, more)
}

impl Library {
    pub(crate) fn find_names(
        &self,
        text: &str,
        window: NameWindow,
    ) -> Result<NameResults, LibraryError> {
        if text.len() > MAX_LIBRARY_NAME_BYTES {
            return Err(LibraryError::Budget);
        }
        let normalized = normalize(text);
        let words: Vec<_> = normalized.split_whitespace().collect();
        if words.is_empty() {
            return Ok(NameResults::default());
        }
        let prefix = words.join(" ");
        let rank = |n: &Node| {
            let kind = LibraryKind::from_kind(n.kind)?;
            let path = in_order_path(|id| self.node(id), n.id, true)?;
            let untitled = kind == LibraryKind::Page && n.name.is_empty();
            let name = normalize(if untitled { "Untitled page" } else { display_name(n) });
            if !words.iter().all(|w| name.contains(w)) {
                return None;
            }
            Some(Ranked {
                kind: kind as usize,
                untitled,
                not_prefix: !name.starts_with(&prefix),
                path: path.map(|n| n.map(|node| OrderedNode { node, trash: false })),
            })
        };
        let cursor = match window {
            NameWindow::First => None,
            NameWindow::At(id) => self.node(id).and_then(rank),
            NameWindow::Before(id) | NameWindow::After(id) => {
                Some(self.node(id).and_then(rank).ok_or(LibraryError::StaleNode)?)
            }
        };
        let matches = self.nodes.values().filter_map(rank);
        if let (NameWindow::Before(_), Some(stop)) = (window, cursor) {
            let (rows, earlier) = best(matches.filter(|&h| h < stop).map(Reverse));
            let hits = rows.into_iter().rev().map(|Reverse(h)| h.display()).collect();
            return Ok(NameResults { hits, earlier, more: true });
        }
        let mut earlier = false;
        let (rows, more) = best(matches.filter(|&hit| {
            let skip = cursor.is_some_and(|c| hit < c || (hit == c && matches!(window, NameWindow::After(_))));
            earlier |= skip;
            !skip
        }));
        let hits = rows.into_iter().map(Ranked::display).collect();
        Ok(NameResults { hits, earlier, more })
    }
}
