//! The two list layouts use the same owner-proved group and creation metadata.
use super::*;
use nightink::library::PageGroup;

pub(super) fn new_subpage(s: &LibrarySnapshot) -> Option<Act> {
    let parent = s.page_list.as_ref()?.new_subpage?;
    (s.page == Some(parent)).then_some(Act::Page(LibraryAction::NewSubpage { parent }))
}

pub(super) fn outdent_label(row: &LibraryRow) -> &'static str {
    if row.level == 2 { "Move out" } else { "Make page" }
}

pub(super) fn levels(s: &LibrarySnapshot, id: Id) -> (bool, bool) {
    s.page_list
        .as_ref()
        .and_then(|list| list.groups.iter().find(|g| g.id == id))
        .map_or((false, false), |g| (g.can_indent, g.can_outdent))
}

pub(super) fn group(s: &LibrarySnapshot, id: Id) -> Option<&PageGroup> {
    s.page_list
        .as_ref()?
        .groups
        .iter()
        .find(|g| g.id == id && g.descendants > 0)
}

pub(super) fn fold(group: &PageGroup, first: usize, raised: bool) -> (String, Nav, Act) {
    let count = match group.descendants {
        _ if !group.folded => String::new(),
        n if n > 99 => "99+".into(),
        n => n.to_string(),
    };
    (
        count,
        Nav::Fold {
            folded: group.folded,
            raised,
        },
        Act::Fold {
            id: group.id,
            folded: !group.folded,
            first,
        },
    )
}

impl Chrome {
    pub(super) fn page_buttons(&mut self, s: &LibrarySnapshot, new: Option<Act>) {
        let m = self.geometry.metrics;
        let col = self.geometry.panel;
        let button = Box2 {
            x: col.x + m.px(12),
            y: col.y + m.px(12),
            w: m.px(116),
            h: m.px(44),
        };
        let new = new.filter(|_| s.page_list.as_ref().is_none_or(|l| l.complete));
        let child = new.as_ref().and_then(|_| new_subpage(s));
        self.nav(button, "New page", Nav::New, new, false);
        self.nav(
            Box2 {
                x: col.x + m.px(132),
                w: m.px(96),
                ..button
            },
            "Subpage",
            Nav::Subpage,
            child,
            false,
        );
    }

    pub(super) fn fold_arrow(
        &mut self,
        row: Box2,
        end: i32,
        s: &LibrarySnapshot,
        id: Id,
        raised: bool,
        first: usize,
    ) -> i32 {
        let Some(g) = group(s, id) else { return end };
        let w = self.geometry.metrics.px(40);
        let (count, nav, action) = fold(g, first, raised);
        self.nav(
            Box2 {
                x: row.x + end - w,
                w,
                ..row
            },
            count,
            nav,
            Some(action),
            false,
        );
        end - w
    }
}
