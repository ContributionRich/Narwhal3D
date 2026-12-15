//! Per-document remembered set of object UUIDs hidden by `Isolate`.
//!
//! Multiple `Isolate` calls accumulate via set union so a later `Unisolate`
//! restores every object hidden by any prior `Isolate`. `pop` is destructive
//! and returns `None` when no record exists.
use std::collections::BTreeSet;

use crate::object_registry::{MAX_ROWS, Result, uuid};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct IsolateState {
    /// `None` when `Isolate` has not run (or has been popped/cleared);
    /// `Some(set)` after `remember`, storing canonical non-nil UUIDs in sorted order.
    hidden: Option<BTreeSet<String>>,
}

impl IsolateState {
    /// Record that `Isolate` hid `ids`. Unions with any existing record so
    /// successive `Isolate` calls accumulate. Validates every UUID and enforces
    /// `MAX_ROWS` atomically before mutating state.
    pub(crate) fn remember(&mut self, ids: Vec<String>) -> Result<usize> {
        for id in &ids {
            uuid(id)?;
        }
        let mut next = self.hidden.clone().unwrap_or_default();
        for id in ids {
            next.insert(id);
            if next.len() > MAX_ROWS {
                return Err("row_limit");
            }
        }
        let count = next.len();
        self.hidden = Some(next);
        Ok(count)
    }

    /// Return and clear the remembered set. `None` if `Isolate` never ran or
    /// was already popped/cleared.
    pub(crate) fn pop(&mut self) -> Option<Vec<String>> {
        self.hidden.take().map(|ids| ids.into_iter().collect())
    }

    /// Whether a remembered record is currently active.
    pub(crate) fn has_record(&self) -> bool {
        self.hidden.is_some()
    }

    /// Return the current remembered UUIDs in sorted order without clearing.
    pub(crate) fn peek(&self) -> Vec<String> {
        self.hidden
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID_A: &str = "00000000-0000-0000-0000-000000000001";
    const ID_B: &str = "00000000-0000-0000-0000-000000000002";
    const ID_C: &str = "00000000-0000-0000-0000-000000000003";

    #[test]
    fn isolate_then_unisolate_restores_exact_set_and_consumes_record() {
        let mut state = IsolateState::default();
        assert!(!state.has_record());
        assert!(state.peek().is_empty());
        assert_eq!(state.pop(), None);

        assert_eq!(
            state.remember(vec![ID_C.into(), ID_B.into(), ID_B.into()]),
            Ok(2)
        );
        assert!(state.has_record());
        assert_eq!(state.peek(), vec![ID_B.to_string(), ID_C.to_string()]);

        assert_eq!(state.pop(), Some(vec![ID_B.to_string(), ID_C.to_string()]));
        assert!(!state.has_record());
        assert!(state.peek().is_empty());
        assert_eq!(state.pop(), None);
    }

    #[test]
    fn nested_isolate_unions_remembered_sets() {
        let mut state = IsolateState::default();
        assert_eq!(state.remember(vec![ID_C.into()]), Ok(1));
        assert_eq!(state.remember(vec![ID_B.into(), ID_A.into()]), Ok(3));
        assert_eq!(
            state.pop(),
            Some(vec![ID_A.to_string(), ID_B.to_string(), ID_C.to_string()])
        );
        assert_eq!(state.pop(), None);
    }

    #[test]
    fn invalid_uuid_is_rejected_without_mutating_existing_record() {
        let mut state = IsolateState::default();
        assert_eq!(state.remember(vec![ID_A.into()]), Ok(1));
        assert_eq!(
            state.remember(vec![ID_B.into(), "not-a-uuid".into()]),
            Err("invalid_uuid")
        );
        assert_eq!(
            state.remember(vec!["00000000-0000-0000-0000-000000000000".into()]),
            Err("invalid_uuid")
        );
        assert_eq!(state.peek(), vec![ID_A.to_string()]);
    }
}
