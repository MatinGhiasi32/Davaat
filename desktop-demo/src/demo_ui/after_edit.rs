//! A short-lived command, never a contact or a retained hit. A title save can
//! advance the list revision without changing the activation or pen bank.
use super::{band::{Art, Tool}, browser::Browser, Act, Chrome, History, LibraryAction, PenPalette, Role, Swatch};
use crate::demo_adapter::DesktopPort;
use crate::demo_lifecycle::{Life, PaintHit, PaintTag, Scope};

pub(crate) struct Pending {
    scope: Scope,
    until: u64,
    pub action: Act,
    palette: Option<PenPalette>,
}

impl Act {
    pub(crate) fn draw_tool(&self) -> bool {
        matches!(self, Self::Pen(_) | Self::EditPen | Self::Eraser | Self::Lasso | Self::SelectRectangle
            | Self::InsertSpace | Self::Shapes | Self::OpenShapes | Self::PickShape(_)
            | Self::Laser | Self::EditLaser | Self::Ruler | Self::PageCuts)
    }
}

impl Pending {
    pub(crate) fn capture(browser: &Browser, life: &mut Life<impl DesktopPort>, scene: &Chrome,
                          index: usize, action: &Act, now: u64) -> Option<Self> {
        let scope = life.scope()?;
        let palette = if action.draw_tool() {
            Some(tool_palette(browser, life, scene, index, action)?.clone())
        } else if matches!(action, Act::Paper | Act::PageSetup | Act::Picture(_) | Act::OpenExport
            | Act::History(History::Undo | History::Redo) | Act::TogglePanel | Act::ToggleList) {
            None
        } else { return None };
        Some(Self { scope, until: now.saturating_add(2000), action: action.clone(), palette })
    }

    pub(crate) fn expired(&self, now: u64) -> bool { now >= self.until }
    pub(crate) fn same_page(&self, scope: Option<Scope>) -> bool { Some(self.scope) == scope }

    // A premature stroke is not another tool choice. Decline the entire
    // contact without taking the request, even on a second mouse probe.
    pub(crate) fn allow_down(pending: &mut Option<Self>, canvas: bool, browser: &mut Browser,
                             life: &Life<impl DesktopPort>, now: u64) -> bool {
        // A Down can arrive before the next editor tick retires the request.
        if canvas && pending.as_ref().is_some_and(|p| p.action.draw_tool()
            && !p.expired(now) && p.same_page(life.scope())) { return false; }
        if let Some(p) = pending.take() { p.interrupt(browser, life, now, true); }
        true
    }

    // New input cancels a Page request quietly. Warn about a missed tool.
    pub(crate) fn interrupt(self, browser: &mut Browser, life: &Life<impl DesktopPort>, now: u64,
                            cancelled: bool) -> bool {
        let tool = self.action.draw_tool();
        if !tool && (cancelled || !self.same_page(life.scope()) || !self.expired(now)) { return false; }
        browser.interrupted_action(now, tool, self.action == Act::Eraser && life.eraser.selected);
        true
    }

    // Turning off the Eraser immediately can change the active pen's
    // toolbar slot from Write to Edit. Never open its editor for that tap.
    pub(crate) fn matches(&self, current: &Act) -> bool {
        self.action == *current || matches!((&self.action, current), (Act::Pen(i), Act::EditPen)
            if self.palette.as_ref().is_some_and(|bank| *i == bank.selected()))
    }

    // Called only with an exact, freshly presented page after the editors close.
    pub(crate) fn resolve(&self, browser: &Browser, life: &mut Life<impl DesktopPort>,
                          scene: &Chrome, tag: PaintTag, now: u64) -> Option<PaintHit> {
        if !self.same_page(life.scope()) || self.expired(now) || life.loss_save_failed() { return None; }
        scene.cells.iter().enumerate().find_map(|(i, cell)| {
            let current = cell.action.as_ref()?;
            if !self.matches(current) { return None; }
            if let Some(bank) = &self.palette {
                if tool_palette(browser, life, scene, i, current)? != bank { return None; }
            }
            browser.control_hit(scene, i, tag)
        })
    }
}

// Validate the shown preset too: the selected slot is implicit for EditPen,
// and a Pen(slot) painted for an ink selection means recolour, not write.
fn tool_palette<'a>(browser: &Browser, life: &'a mut Life<impl DesktopPort>, scene: &Chrome,
                    index: usize, action: &Act) -> Option<&'a PenPalette> {
    if life.selection.is_some() || scene.targets.ink.is_some() || scene.targets.scope != browser.activation()
        || !browser.live_ok_version(life) || scene.command(index).as_ref() != Some(action) { return None; }
    let palette = &life.transport().library_version()?.palette;
    if scene.targets.pen != Some(palette.selected()) { return None; }
    let slot = match action {
        Act::Pen(slot) => *slot,
        Act::EditPen => palette.selected(),
        _ => return Some(palette),
    };
    let pen = palette.presets().get(slot)?;
    let cell = scene.cells.get(index)?;
    match cell.art.as_ref() {
        Some(Art::Tool(Tool::Pen(shown)) | Art::Slot(Tool::Pen(shown), _) | Art::Write(_, shown, _))
            if pen == shown => Some(palette),
        // In the smallest strip the active pen's return-to-writing slot
        // shows the space tool instead of the pen.
        Some(Art::Tool(Tool::Room)) if slot == palette.selected() => Some(palette),
        // Tools publishes plain rows, not toolbar artwork. The Edit preset
        // row has no swatch; its implicit slot is checked by targets.pen above.
        None if matches!(action, Act::Pen(_)) && cell.role == Role::Tile
            && cell.swatch == Some(Swatch::Tile(pen.color)) => Some(palette),
        None if *action == Act::EditPen && cell.role == Role::Quiet && cell.swatch.is_none() => Some(palette),
        _ => None,
    }
}

impl Browser {
    // Single admission point for a proved tap in the band, strip or Tools.
    // Disarming is local and unconditional: a missing tile or failed save
    // must never leave the next writing contact bound to the Eraser.
    pub(crate) fn stage_tap(&mut self, scene: &Chrome, hit: PaintHit, life: &mut Life<impl DesktopPort>,
                            pending: &mut Option<Pending>, wait_since: Option<u64>) -> Option<Act> {
        let action = self.stage_command(scene, hit, life)?;
        if action.draw_tool() {
            if action != Act::Eraser { life.eraser.selected = false; }
            *pending = None;
            self.clear_action_notice();
            if let Some(now) = wait_since {
                *pending = Pending::capture(self, life, scene, hit.index, &action, now);
                if pending.is_none() {
                    self.interrupted_action(now, true, action == Act::Eraser && life.eraser.selected);
                }
            }
        }
        Some(action)
    }

    pub(crate) fn reset_new_page_tools(&mut self, life: &mut Life<impl DesktopPort>) {
        life.eraser.selected = false;
        life.lasso.selected = false;
        self.clear_action_notice();
    }

    pub(crate) fn return_to_pen(&mut self, life: &mut Life<impl DesktopPort>, palette: &PenPalette,
                                slot: usize) -> Option<LibraryAction> {
        self.leave_shapes(life);
        life.selection = None;
        life.lasso.selected = false;
        (slot != palette.selected()).then_some(LibraryAction::SelectPen { slot })
    }
}
