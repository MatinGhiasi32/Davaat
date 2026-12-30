//! Older OneNote imports used one blue for every node. Merged libraries
//! need not retain import receipts, and Build 36 had no color picker.
use super::*;

const BLUE: [u8; 3] = COLORS[0];
pub(super) const DONE: &str = "nightink.import_colors.v1";
pub(super) fn keep_key(id: Id) -> String { format!("nightink.import_colors.v1.keep.{id}") }

// One atomic startup plan, never batches. Bound both the sorted notebook/section
// list and the variable-sized text copied into the edit and its write proof.
pub(super) const MAX_ROWS: usize = 8192;
pub(super) const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

impl Library {
    pub(crate) fn import_color_plan(&self, page: Id) -> Option<LibraryPlan> {
        if self.settings.contains_key(DONE) { return None; }

        // Work in display order, not allocation order. Recycled siblings
        // must not separate two rows that are neighbours in the live list.
        let mut rows: Vec<_> = self.nodes.values()
            .filter(|n| matches!(n.kind, Kind::Notebook | Kind::Section)).take(MAX_ROWS + 1).collect();
        if rows.len() > MAX_ROWS { return None; }
        let mut bytes_left = MAX_TEXT_BYTES;
        let group = |n: &Node| (n.kind, n.parent, n.deleted.is_some());
        rows.sort_unstable_by(|a, b| group(a).cmp(&group(b)).then_with(|| child_order(a, b)));
        let mut palette = COLORS.into_iter().cycle().filter(|&c| c != BLUE);
        let mut edit = vec![];
        let mut affected = vec![];
        for siblings in rows.chunk_by(|a, b| group(a) == group(b)) {
            let mut left = None;
            for (i, &node) in siblings.iter().enumerate() {
                if node.color != BLUE || node.kind == Kind::Section
                    && self.settings.get(&keep_key(node.id)).is_some_and(|s| !s.is_empty())
                {
                    left = Some(node.color);
                    continue;
                }
                if !bounded_node(node) { return None; }
                bytes_left = bytes_left.checked_sub(node.name.len() + node.style.encoded_text().len())?;
                // Skip an unchanged neighbour on either side. A blue row on
                // the right will in turn skip the color we choose here.
                let right = siblings.get(i + 1).map(|n| n.color);
                let color = palette.find(|&c| Some(c) != left && Some(c) != right)?;
                edit.push(self.put(Node { color, ..node.clone() }));
                affected.push(node.id);
                left = Some(color);
            }
        }
        affected.sort_unstable();
        // Even a library with no blue rows needs the marker: a later choice
        // of this exact blue must survive reopening. Commit it with the rows.
        Some(LibraryPlan {
            edit, settings: vec![SettingWrite { key: DONE.into(), before: None, after: "1".into() }],
            receipt: LibraryReceipt { changed: true, affected, created: None, page: Some(page) },
            before_page: Some(page), preload: false, fallback: false, growth: None,
            guards: vec![], page_orders: vec![], reveal: None, copies: None,
        })
    }
}
