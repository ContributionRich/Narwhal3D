// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-document `SelLast` / `SelPrev` selection-history state machine.
//!
//! Owns creation batches (`begin_command`, `record_created`, `last_batch`,
//! `last_created`, rollback helpers `remove_created`, `snapshot_created`,
//! `restore_created`), selection history (`selection_changed`,
//! `previous_selection`, `current_selection`), and a monotonic per-document
//! `selection_generation` counter that advances on every `selection_changed`.

use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

pub const MAX_REQUEST: usize = 32 * 1024 * 1024;
const MAX_DOCS: usize = 100_000;

#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct DocState {
    created: Vec<String>,
    batch: Option<Vec<String>>,
    pending_batch: bool,
    current: Vec<String>,
    previous: Option<Vec<String>>,
    selection_generation: u64,
}

#[derive(Default)]
pub struct Registry {
    next_id: u64,
    docs: BTreeMap<u64, DocState>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Create,
    Close {
        doc: u64,
    },
    ClearAll,
    BeginCommand {
        doc: u64,
    },
    RecordCreated {
        doc: u64,
        name: String,
    },
    LastBatch {
        doc: u64,
    },
    LastCreated {
        doc: u64,
    },
    SelectionChanged {
        doc: u64,
        names: Vec<String>,
    },
    PreviousSelection {
        doc: u64,
    },
    CurrentSelection {
        doc: u64,
    },
    SelectionGeneration {
        doc: u64,
    },
    RemoveCreated {
        doc: u64,
        names: Vec<String>,
    },
    SnapshotCreated {
        doc: u64,
    },
    RestoreCreated {
        doc: u64,
        created: Vec<String>,
        batch: Option<Vec<String>>,
        pending_batch: bool,
    },
}

impl Registry {
    pub fn execute(&mut self, request: Request) -> Result<Value, &'static str> {
        match request {
            Request::Create => {
                if self.docs.len() >= MAX_DOCS {
                    return Err("doc_limit");
                }
                let id = self.next_id.checked_add(1).ok_or("id_exhausted")?;
                self.next_id = id;
                self.docs.insert(id, DocState::default());
                Ok(json!({ "doc": id }))
            }
            Request::Close { doc } => {
                self.docs.remove(&doc);
                Ok(json!({}))
            }
            Request::ClearAll => {
                self.docs.clear();
                Ok(json!({}))
            }
            Request::BeginCommand { doc } => {
                let state = self.docs.get_mut(&doc).ok_or("unknown_doc")?;
                state.pending_batch = true;
                Ok(json!({}))
            }
            Request::RecordCreated { doc, name } => {
                let state = self.docs.get_mut(&doc).ok_or("unknown_doc")?;
                if !state.created.iter().any(|existing| existing == &name) {
                    state.created.push(name.clone());
                }
                let start_new_batch = state.pending_batch || state.batch.is_none();
                state.pending_batch = false;
                if start_new_batch {
                    state.batch = Some(Vec::new());
                }
                if let Some(batch) = state.batch.as_mut()
                    && !batch.iter().any(|existing| existing == &name)
                {
                    batch.push(name);
                }
                Ok(json!({}))
            }
            Request::LastBatch { doc } => {
                let state = self.docs.get(&doc).ok_or("unknown_doc")?;
                let names = state.batch.as_ref().unwrap_or(&state.created);
                Ok(json!({ "names": names }))
            }
            Request::LastCreated { doc } => {
                let state = self.docs.get(&doc).ok_or("unknown_doc")?;
                Ok(json!({ "names": state.created }))
            }
            Request::SelectionChanged { doc, names } => {
                let state = self.docs.get_mut(&doc).ok_or("unknown_doc")?;
                let old_current = std::mem::replace(&mut state.current, names);
                state.previous = Some(old_current);
                state.selection_generation = state.selection_generation.wrapping_add(1);
                Ok(json!({ "generation": state.selection_generation }))
            }
            Request::PreviousSelection { doc } => {
                let state = self.docs.get(&doc).ok_or("unknown_doc")?;
                Ok(json!({ "names": state.previous }))
            }
            Request::CurrentSelection { doc } => {
                let state = self.docs.get(&doc).ok_or("unknown_doc")?;
                Ok(json!({
                    "names": state.current,
                    "generation": state.selection_generation,
                }))
            }
            Request::SelectionGeneration { doc } => {
                let state = self.docs.get(&doc).ok_or("unknown_doc")?;
                Ok(json!({ "generation": state.selection_generation }))
            }
            Request::RemoveCreated { doc, names } => {
                let state = self.docs.get_mut(&doc).ok_or("unknown_doc")?;
                let drop_set: HashSet<&str> = names.iter().map(String::as_str).collect();
                state.created.retain(|n| !drop_set.contains(n.as_str()));
                if let Some(batch) = state.batch.as_mut() {
                    batch.retain(|n| !drop_set.contains(n.as_str()));
                }
                Ok(json!({}))
            }
            Request::SnapshotCreated { doc } => {
                let state = self.docs.get(&doc).ok_or("unknown_doc")?;
                Ok(json!({
                    "created": state.created,
                    "batch": state.batch,
                    "pending_batch": state.pending_batch,
                }))
            }
            Request::RestoreCreated {
                doc,
                created,
                batch,
                pending_batch,
            } => {
                let state = self.docs.get_mut(&doc).ok_or("unknown_doc")?;
                state.created = created;
                state.batch = batch;
                state.pending_batch = pending_batch;
                Ok(json!({}))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_doc(reg: &mut Registry) -> u64 {
        reg.execute(Request::Create).unwrap()["doc"]
            .as_u64()
            .unwrap()
    }

    #[test]
    fn two_commands_reset_batch_and_noop_command_keeps_previous_batch() {
        let mut reg = Registry::default();
        let doc = new_doc(&mut reg);

        reg.execute(Request::BeginCommand { doc }).unwrap();
        reg.execute(Request::RecordCreated {
            doc,
            name: "Rect1".into(),
        })
        .unwrap();
        reg.execute(Request::RecordCreated {
            doc,
            name: "Rect2".into(),
        })
        .unwrap();
        assert_eq!(
            reg.execute(Request::LastBatch { doc }).unwrap()["names"],
            json!(["Rect1", "Rect2"])
        );

        // Second command resets the batch lazily at first record_created.
        reg.execute(Request::BeginCommand { doc }).unwrap();
        assert_eq!(
            reg.execute(Request::LastBatch { doc }).unwrap()["names"],
            json!(["Rect1", "Rect2"])
        );
        reg.execute(Request::RecordCreated {
            doc,
            name: "Line1".into(),
        })
        .unwrap();
        assert_eq!(
            reg.execute(Request::LastBatch { doc }).unwrap()["names"],
            json!(["Line1"])
        );
        assert_eq!(
            reg.execute(Request::LastCreated { doc }).unwrap()["names"],
            json!(["Rect1", "Rect2", "Line1"])
        );

        // Third command creates nothing -> keeps previous batch.
        reg.execute(Request::BeginCommand { doc }).unwrap();
        assert_eq!(
            reg.execute(Request::LastBatch { doc }).unwrap()["names"],
            json!(["Line1"])
        );
    }

    #[test]
    fn deduplication_preserves_insertion_order() {
        let mut reg = Registry::default();
        let doc = new_doc(&mut reg);

        reg.execute(Request::BeginCommand { doc }).unwrap();
        for name in ["A", "B", "A", "C", "B"] {
            reg.execute(Request::RecordCreated {
                doc,
                name: name.into(),
            })
            .unwrap();
        }
        assert_eq!(
            reg.execute(Request::LastCreated { doc }).unwrap()["names"],
            json!(["A", "B", "C"])
        );
        assert_eq!(
            reg.execute(Request::LastBatch { doc }).unwrap()["names"],
            json!(["A", "B", "C"])
        );
    }

    #[test]
    fn selection_changed_pushes_old_to_previous_and_empty_change_preserves_selprev() {
        let mut reg = Registry::default();
        let doc = new_doc(&mut reg);

        assert_eq!(
            reg.execute(Request::PreviousSelection { doc }).unwrap()["names"],
            Value::Null
        );
        assert_eq!(
            reg.execute(Request::SelectionGeneration { doc }).unwrap()["generation"],
            json!(0)
        );

        // First selection: old current ([]) becomes previous, generation -> 1.
        let r1 = reg
            .execute(Request::SelectionChanged {
                doc,
                names: vec!["L1".into(), "L2".into()],
            })
            .unwrap();
        assert_eq!(r1["generation"], json!(1));
        assert_eq!(
            reg.execute(Request::PreviousSelection { doc }).unwrap()["names"],
            json!([])
        );
        assert_eq!(
            reg.execute(Request::CurrentSelection { doc }).unwrap()["names"],
            json!(["L1", "L2"])
        );

        // Second selection pushes ["L1", "L2"] into previous.
        let r2 = reg
            .execute(Request::SelectionChanged {
                doc,
                names: vec!["L3".into()],
            })
            .unwrap();
        assert_eq!(r2["generation"], json!(2));
        assert_eq!(
            reg.execute(Request::PreviousSelection { doc }).unwrap()["names"],
            json!(["L1", "L2"])
        );

        // Empty selection change does NOT erase SelPrev: old current ["L3"] becomes previous!
        let r3 = reg
            .execute(Request::SelectionChanged { doc, names: vec![] })
            .unwrap();
        assert_eq!(r3["generation"], json!(3));
        assert_eq!(
            reg.execute(Request::PreviousSelection { doc }).unwrap()["names"],
            json!(["L3"])
        );
        assert_eq!(
            reg.execute(Request::CurrentSelection { doc }).unwrap()["names"],
            json!([])
        );
    }

    #[test]
    fn documents_are_isolated_and_closing_one_preserves_other() {
        let mut reg = Registry::default();
        let d1 = new_doc(&mut reg);
        let d2 = new_doc(&mut reg);

        reg.execute(Request::BeginCommand { doc: d1 }).unwrap();
        reg.execute(Request::RecordCreated {
            doc: d1,
            name: "Doc1Obj".into(),
        })
        .unwrap();
        reg.execute(Request::SelectionChanged {
            doc: d1,
            names: vec!["Doc1Obj".into()],
        })
        .unwrap();
        reg.execute(Request::SelectionChanged {
            doc: d1,
            names: vec![],
        })
        .unwrap();

        reg.execute(Request::BeginCommand { doc: d2 }).unwrap();
        reg.execute(Request::RecordCreated {
            doc: d2,
            name: "Doc2Obj".into(),
        })
        .unwrap();
        reg.execute(Request::SelectionChanged {
            doc: d2,
            names: vec!["Doc2Obj".into()],
        })
        .unwrap();

        assert_eq!(
            reg.execute(Request::LastBatch { doc: d1 }).unwrap()["names"],
            json!(["Doc1Obj"])
        );
        assert_eq!(
            reg.execute(Request::LastBatch { doc: d2 }).unwrap()["names"],
            json!(["Doc2Obj"])
        );
        assert_eq!(
            reg.execute(Request::PreviousSelection { doc: d1 }).unwrap()["names"],
            json!(["Doc1Obj"])
        );
        assert_eq!(
            reg.execute(Request::PreviousSelection { doc: d2 }).unwrap()["names"],
            json!([])
        );

        // Closing d1 does not affect d2; d1 queries fail closed with unknown_doc.
        reg.execute(Request::Close { doc: d1 }).unwrap();
        assert_eq!(
            reg.execute(Request::LastBatch { doc: d1 }),
            Err("unknown_doc")
        );
        assert_eq!(
            reg.execute(Request::LastBatch { doc: d2 }).unwrap()["names"],
            json!(["Doc2Obj"])
        );
    }

    #[test]
    fn snapshot_restore_and_remove_created_preserve_exact_semantics() {
        let mut reg = Registry::default();
        let doc = new_doc(&mut reg);

        reg.execute(Request::BeginCommand { doc }).unwrap();
        let snap = reg.execute(Request::SnapshotCreated { doc }).unwrap();
        assert_eq!(snap["created"], json!([]));
        assert_eq!(snap["batch"], Value::Null);
        assert_eq!(snap["pending_batch"], json!(true));

        reg.execute(Request::RecordCreated {
            doc,
            name: "Temp1".into(),
        })
        .unwrap();
        reg.execute(Request::RecordCreated {
            doc,
            name: "Temp2".into(),
        })
        .unwrap();
        reg.execute(Request::RemoveCreated {
            doc,
            names: vec!["Temp1".into()],
        })
        .unwrap();
        assert_eq!(
            reg.execute(Request::LastBatch { doc }).unwrap()["names"],
            json!(["Temp2"])
        );

        reg.execute(Request::RestoreCreated {
            doc,
            created: vec![],
            batch: None,
            pending_batch: true,
        })
        .unwrap();
        assert_eq!(reg.execute(Request::SnapshotCreated { doc }).unwrap(), snap);
    }
}
