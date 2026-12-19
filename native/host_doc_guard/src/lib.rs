//! Pure, fail-closed document lifecycle coordination. No filesystem or UI access.
#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Close,
    Open,
    New,
    Exit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    Cancel,
}

/// MEASURED: narwhal3d/file_commands.py::_SAVE_QUESTION and _settle_unsaved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub title: &'static str,
    pub text: String,
    pub detail: &'static str,
    /// Yes, No, Cancel, respectively. Yes means save, not discard.
    pub buttons: [&'static str; 3],
}

impl Prompt {
    pub fn for_document(title: &str) -> Self {
        Self {
            title: "Narwhal 3D",
            text: format!("Save changes to {title}?"),
            detail: "Your changes will be lost if you don't save them.",
            buttons: ["Save", "Don't Save", "Cancel"],
        }
    }
}

/// Opaque identity of a save and the exact edit snapshot it must write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveTicket {
    serial: u64,
    edit: u64,
}

impl SaveTicket {
    pub fn edit_counter(self) -> u64 {
        self.edit
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Prompt(Prompt),
    Save(SaveTicket),
    WaitForSave(SaveTicket),
    /// Execute synchronously before dispatching another edit/event.
    Proceed(Action),
    Veto(Action),
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Busy,
    NoPrompt,
    StaleSave,
    CounterExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveResult {
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug)]
struct PendingAction {
    action: Action,
    title: String,
    prompted_edit: Option<u64>,
}

#[derive(Debug, Default)]
pub struct Guard {
    edit: u64,
    saved: u64,
    serial: u64,
    save: Option<SaveTicket>,
    pending: Option<PendingAction>,
}

impl Guard {
    pub fn is_dirty(&self) -> bool {
        self.edit != self.saved
    }

    pub fn counters(&self) -> (u64, u64) {
        (self.edit, self.saved)
    }

    /// Call for every committed document mutation, including Undo/Redo.
    pub fn edited(&mut self) -> Result<(), Error> {
        self.edit = self.edit.checked_add(1).ok_or(Error::CounterExhausted)?;
        Ok(())
    }

    /// Start an ordinary Save. The caller must capture this exact revision.
    pub fn begin_save(&mut self) -> Result<SaveTicket, Error> {
        if self.save.is_some() || self.pending.is_some() {
            return Err(Error::Busy);
        }
        self.start_save()
    }

    fn start_save(&mut self) -> Result<SaveTicket, Error> {
        self.serial = self.serial.checked_add(1).ok_or(Error::CounterExhausted)?;
        let ticket = SaveTicket {
            serial: self.serial,
            edit: self.edit,
        };
        self.save = Some(ticket);
        Ok(ticket)
    }

    /// A second lifecycle request cannot replace the first one's approval.
    pub fn request(&mut self, action: Action, title: &str) -> Result<Effect, Error> {
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        self.pending = Some(PendingAction {
            action,
            title: title.to_owned(),
            prompted_edit: None,
        });
        if let Some(ticket) = self.save {
            return Ok(Effect::WaitForSave(ticket));
        }
        Ok(self.settle())
    }

    fn settle(&mut self) -> Effect {
        if !self.is_dirty() {
            return Effect::Proceed(self.pending.take().expect("pending action").action);
        }
        let pending = self.pending.as_mut().expect("pending action");
        pending.prompted_edit = Some(self.edit);
        Effect::Prompt(Prompt::for_document(&pending.title))
    }

    pub fn answer(&mut self, answer: Answer) -> Result<Effect, Error> {
        let pending = self.pending.as_ref().ok_or(Error::NoPrompt)?;
        let prompted_edit = pending.prompted_edit.ok_or(Error::NoPrompt)?;
        if answer == Answer::Cancel {
            return Ok(Effect::Veto(
                self.pending.take().expect("pending action").action,
            ));
        }
        // A discard/save approval cannot cover edits made after the displayed question.
        if prompted_edit != self.edit {
            return Ok(self.settle());
        }
        match answer {
            Answer::No => Ok(Effect::Proceed(
                self.pending.take().expect("pending action").action,
            )),
            Answer::Yes => {
                let ticket = self.start_save()?;
                self.pending.as_mut().expect("pending action").prompted_edit = None;
                Ok(Effect::Save(ticket))
            }
            Answer::Cancel => unreachable!(),
        }
    }

    /// Failure and cancelled file pickers are not successful saves.
    pub fn finish_save(&mut self, ticket: SaveTicket, result: SaveResult) -> Result<Effect, Error> {
        if self.save != Some(ticket) {
            return Err(Error::StaleSave);
        }
        self.save = None;
        if result != SaveResult::Succeeded {
            return Ok(match self.pending.take() {
                Some(pending) => Effect::Veto(pending.action),
                None => Effect::None,
            });
        }
        self.saved = ticket.edit;
        if self.pending.is_some() {
            Ok(self.settle())
        } else {
            Ok(Effect::None)
        }
    }

    /// Esc, unavailable dialog, shutdown cancellation. An in-flight save may still
    /// finish, but its completion no longer authorizes the cancelled action.
    pub fn cancel(&mut self) -> Effect {
        match self.pending.take() {
            Some(pending) => Effect::Veto(pending.action),
            None => Effect::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exhausted_edit_counter_never_wraps_clean() {
        let mut guard = Guard {
            edit: u64::MAX,
            ..Guard::default()
        };
        assert_eq!(guard.edited(), Err(Error::CounterExhausted));
        assert_eq!(guard.counters(), (u64::MAX, 0));
        assert!(guard.is_dirty());
    }

    #[test]
    fn exhausted_save_serial_preserves_prompt_and_dirty_state() {
        let mut guard = Guard {
            edit: 1,
            serial: u64::MAX,
            ..Guard::default()
        };
        assert_eq!(guard.begin_save(), Err(Error::CounterExhausted));
        assert!(matches!(
            guard.request(Action::Exit, "Untitled"),
            Ok(Effect::Prompt(_))
        ));
        assert_eq!(guard.answer(Answer::Yes), Err(Error::CounterExhausted));
        assert!(guard.is_dirty());
        assert!(guard.save.is_none());
        assert_eq!(guard.answer(Answer::Cancel), Ok(Effect::Veto(Action::Exit)));
    }
}
