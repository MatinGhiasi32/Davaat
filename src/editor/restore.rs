//! One proved page per owner request. Between these requests a normal frame
//! can be used for writing or Cancel; the UI never holds an editor lock.
use super::*;
use crate::backup::restore::{Continuation, Prepared};

impl Editor {
    pub(super) fn restore_one(
        &mut self,
        ready: Prepared,
        current: Option<Id>,
        loaded: bool,
        now: i64,
    ) -> Result<LibraryReceipt, LibraryError> {
        let batch = &ready.0;
        let mut cursor = batch
            .cursor
            .try_lock()
            .map_err(|_| LibraryError::InvalidState)?;
        let mut run = if !batch.started.swap(true, Ordering::Relaxed) {
            let plan = self.library.copy_plan(
                LibraryAction::BringBack(ready.clone()),
                current,
                loaded,
                &self.store,
                &mut self.remaining_ids,
            )?;
            Continuation {
                session: self.session,
                first: plan.receipt.created.ok_or(LibraryError::InvalidState)?,
                left: ready.count(),
                writes: Box::new(plan.page_transactions()),
            }
        } else {
            cursor.take().ok_or(LibraryError::InvalidState)?
        };
        let plan = run.writes.next().ok_or(LibraryError::InvalidState)?;
        if run.session != self.session || plan.before_page != current {
            return Err(LibraryError::StaleNode);
        }
        // The user may have written more notes since the initial batch check.
        plan.remaining_room(&self.store)?;
        let mut receipt = self.commit_library_plan(plan)?;
        run.left -= 1;
        if run.left > 0 {
            *cursor = Some(run);
        } else {
            // The final activation has the same independent proof as NewPage.
            match self.apply_library_action(LibraryAction::SelectPage { id: run.first }, now) {
                Ok(opened) => receipt.page = opened.page,
                Err(error) if error.is_uncertain() => return Err(error),
                Err(_) => (),
            }
        }
        Ok(receipt)
    }
}
