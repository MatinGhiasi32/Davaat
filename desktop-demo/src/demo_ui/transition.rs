//! Display continuity is not input authority. Never carry a command, a selection
//! of old paper or a transport proof into a replacement scene.
use super::{
    browser::Browser,
    paint::{PanelPaint, Target},
    shelf::Tile,
    Chrome, Geometry, LibraryKind, Nav, Role,
};
use crate::paint_receipt::PaintFence;
use nightink::demo_bridge::LibraryScope;

fn same_client(a: Geometry, b: Geometry) -> bool {
    a.metrics == b.metrics && a.client() == b.client()
}

fn safe_rows(c: &Chrome) -> bool {
    !c.targets.trash
        && c.targets.moving.is_none()
        && c.targets.selected.is_none()
        && matches!(c.targets.form, None | Some(Target::TabSection(_) | Target::Create(..)))
        && !c.cells.iter().any(|cell| matches!(cell.role, Role::Loss | Role::Warning))
}

// Allow only passive list artwork. Not a path, counter, open-page menu,
// selected background, form, move target or command from the old view.
fn tab(n: Nav) -> bool {
    matches!(n, Nav::Book(_) | Nav::Tab { .. } | Nav::Plus | Nav::Overflow)
}
fn page(n: Nav) -> bool {
    matches!(n, Nav::New | Nav::Fold { .. } | Nav::Page { .. })
}
fn shelf_row(n: Nav) -> bool {
    matches!(n, Nav::Shelf(Tile::Book(..) | Tile::Section(..) | Tile::Add(_)))
}
fn passive(n: Nav) -> bool {
    tab(n)
        || page(n)
        || shelf_row(n)
        || matches!(n, Nav::Up | Nav::Down | Nav::List | Nav::Shelf(Tile::Bin | Tile::More))
}

/// Separate from the front and hit map. Damage uses the old coordinate system
/// until a complete new scene is staged. Only an internal relayout may keep ink.
pub(crate) struct Waiting(pub(crate) Chrome);
impl Waiting {
    #[cfg(test)]
    pub(crate) fn assert_display_only(&self) {
        assert!(self.0.cells.iter().all(|c| c.action.is_none() && c.intent.is_none()));
    }

    /// Return whether to invalidate the whole client now. Relayout waits for
    /// replacement in place; a page change must clear the old paper at once.
    pub(crate) fn withdraw(
        live: &mut Option<Chrome>,
        held: &mut Option<Self>,
        panel: &PanelPaint,
        next: Geometry,
        scope: LibraryScope,
    ) -> bool {
        panel.clear();
        if held.as_ref().is_some_and(|w| w.fits(next, scope)) {
            return false;
        }
        // A narrow shelf can close before the owner switches pages. Recheck
        // that bitmap hold just like a live scene, stripping the old paper.
        let Some(old) = held.take().map(|w| w.0).or_else(|| live.take()) else { return false };
        *held = Self::begin(old, next, scope);
        held.as_ref().is_none_or(|w| !w.0.has_bitmap)
    }

    pub(crate) fn begin(mut old: Chrome, next: Geometry, scope: LibraryScope) -> Option<Self> {
        let prior = old.targets.scope?;
        // A clean tap can dismiss the editor and activate a page in the same
        // turn. Only its unchanged workspace is eligible for the usual hold.
        if old.targets.clean_pen {
            old.cells.retain(|c| !matches!(c.nav, Some(Nav::Preset(_))));
            old.targets.form = None;
            old.targets.clean_pen = false;
        }
        if !old.has_bitmap
            || !same_client(old.geometry, next)
            || prior.opening != scope.opening
            || prior.page.is_none()
            || scope.page.is_none()
            || !safe_rows(&old)
        {
            return None;
        }
        if prior != scope {
            old.has_bitmap = false;
            old.section_line = None;
        }
        if old.targets.chooser {
            // Even a same-page relayout must not hold Close (also Nav::Export),
            // the chooser header, names or messages. Keep just the toolbar art.
            old.cells.retain(|c| c.art.is_some());
        } else if prior != scope {
            let workspace = old.targets.book.is_some();
            let row = old.geometry.band.h;
            old.cells.retain(|c| {
                // Identify the quiet tab-row button by its paint, not Act::Utilities:
                // a preceding shelf-close hold already removed all actions.
                let tools = c.rect.y == row && c.nav.is_none() && c.role == Role::Quiet;
                c.art.is_some() || c.nav == Some(Nav::Export) || workspace && (tools || c.nav.is_some_and(passive))
            });
        }
        for cell in &mut old.cells {
            cell.action = None;
            cell.intent = None;
            if prior != scope && cell.nav.is_some() {
                cell.selected = false;
            }
        }
        old.targets.scope = Some(scope);
        Some(Self(old))
    }

    // A row still visible during the first replacement paint may now be
    // canvas. Only consuming a hold arms this fence, not ordinary ink frames.
    pub(crate) fn take_for_frame(slot: &mut Option<Self>, fence: &PaintFence, generation: u64) -> Option<Self> {
        let waiting = slot.take()?;
        fence.arm(generation);
        Some(waiting)
    }

    fn fits(&self, next: Geometry, scope: LibraryScope) -> bool {
        self.0.targets.scope == Some(scope) && same_client(self.0.geometry, next)
    }
}

impl Browser {
    /// A frame may arrive before any, some or all of the list replies. Keep
    /// only the missing visual rows, not their actions or owner snapshots.
    /// The new toolbar, status, page position and canvas never wait on a list.
    pub(crate) fn stabilize(&self, next: &mut Chrome, previous: Option<&Chrome>) {
        if !self.lists.refreshing()
            || !next.has_bitmap
            || next.geometry.strip
            || self.status.panel().1
            || self.query_status.panel().1
            || !safe_rows(next)
        {
            return;
        }
        let Some(old) = previous else { return };
        if !same_client(old.geometry, next.geometry)
            || !safe_rows(old)
            || old.targets.book.is_none()
            || old.targets.book != next.targets.book
            || old.targets.scope.is_none()
            || old.targets.scope != next.targets.scope
        {
            return;
        }
        let pages = self.lists.rows(LibraryKind::Page).is_none()
            && old.geometry.panel == next.geometry.panel
            && next.geometry.panel.w > 0
            && old.cells.iter().any(|c| c.nav.is_some_and(page))
            && !next.cells.iter().any(|c| c.rect.x >= next.geometry.panel.x && c.rect.y >= next.geometry.panel.y);
        // Do not light a newly arrived tab above pages from the preceding section.
        let tabs = (pages || self.lists.rows(LibraryKind::Section).is_none())
            && old.geometry.band == next.geometry.band
            && old.geometry.canvas.y == next.geometry.canvas.y
            // A new notice may have borrowed space previously used by tabs.
            && !next.cells.iter().any(|message| message.nav == Some(Nav::Message)
                && message.rect.y == next.geometry.band.h && old.cells.iter().any(|c|
                    c.nav.is_some_and(tab) && c.rect.x + c.rect.w > message.rect.x))
            && old.cells.iter().any(|c| matches!(c.nav, Some(Nav::Tab { .. } | Nav::Overflow)));
        // When the shelf is open its rows use the same notebook/section
        // windows. Never overlay a draft or copy a delete/menu/selection tile.
        let shelf = tabs
            && old.geometry.canvas.x > 0
            && old.geometry.canvas.x == next.geometry.canvas.x
            && next.targets.form.is_none()
            && old.cells.iter().any(|c| matches!(c.nav, Some(Nav::Shelf(Tile::Book(..)))));
        if shelf {
            next.cells.retain(|c| {
                c.rect.x >= next.geometry.canvas.x
                    || c.rect.y < next.geometry.canvas.y
                    || matches!(c.nav, Some(Nav::Shelf(Tile::Title | Tile::Bin | Tile::More)))
            });
        }
        if tabs {
            next.cells.retain(|c| !c.nav.is_some_and(tab));
        }
        for c in &old.cells {
            let Some(nav) = c.nav else { continue };
            // The frame at drop still has a lifted card, not its ordinary
            // row. Keep only the label in the promised slot while that list
            // is missing, never a drop target, placement or command.
            if old.geometry == next.geometry && match nav {
                Nav::LiftedTab(..) => tabs,
                Nav::Lifted(..) if c.rect.x < old.geometry.canvas.x => shelf,
                Nav::Lifted(..) => pages,
                _ => false,
            } {
                let slot = old.cells.iter().find(|c| matches!(c.nav, Some(Nav::RowGap(Some(_)))));
                next.nav(slot.map_or(c.rect, |s| s.rect), &c.text, nav, None, false);
            }
            if tabs && tab(nav) || shelf && shelf_row(nav) || pages && page(nav) {
                next.nav(c.rect, &c.text, nav, None, false);
            }
        }
    }
}
