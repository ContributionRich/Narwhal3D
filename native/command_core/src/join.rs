//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Join`: "Select objects to join:" (a multi-object set step), then the join. MEASURED from
//! `commands.py` `JoinCmd`: a preselection fills the step and runs at once; an empty confirm
//! cancels; fewer than two objects is refused ("Join: select at least two objects to join").
//!
//! The effect carries the selected names in selection order (the host puts the active object
//! first: it decides the result's layer). The host joins them exactly -- curves through
//! `narwhal_pure_core_joinchain` (ends within the document absolute tolerance), surfaces and
//! polysurfaces through the native exact sewing join (2x the document tolerance, masters and
//! recipes kept) -- and publishes the results and the consumed inputs in one Undo record.

use crate::engine::Payload;
use crate::protocol::{Arg, Descriptor, OptionKind, OptionSpec, Protocol, StepKind};
use std::sync::{Arc, OnceLock};

const NAME: &str = "Join";
/// MEASURED (reference first prompt).
pub const SELECT_PROMPT: &str =
    "Select object for join. Curves, surfaces, polysurfaces, and SubDs must be open:";
/// MEASURED `JoinCmd.execute`.
pub const TOO_FEW: &str = "Join: select at least two objects to join";
/// MEASURED help: "The Undo option removes the last selected object from the join
/// operation." The host performs it (the clicked picks are its selection).
pub const UNDO: &str = "Undo";

/// MEASURED `JoinCmd.steps` / `preselect_names` / `cancel_on_empty_set`.
pub fn descriptor() -> Arc<Descriptor> {
    static JOIN: OnceLock<Arc<Descriptor>> = OnceLock::new();
    JOIN.get_or_init(|| {
        Arc::new(Descriptor {
            name: NAME.into(),
            steps: vec![(SELECT_PROMPT.into(), StepKind::ObjectsMulti)],
            variable_points: false,
            options: vec![OptionSpec {
                name: UNDO.into(),
                kind: OptionKind::Mode,
                default: None,
            }],
            preselect_names: 1,
            cancel_on_empty_set: true,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        })
    })
    .clone()
}

/// The selected names, in order, without duplicates.
pub fn names(protocol: &Protocol) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let raw = match protocol.args.first() {
        Some(Arg::Names(n)) => n.clone(),
        Some(Arg::Text(n)) => vec![n.clone()],
        _ => Vec::new(),
    };
    for n in raw {
        if !n.is_empty() && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// The `JoinCurves` effect, or the refusal when fewer than two objects are selected.
pub fn payload(protocol: &Protocol) -> Result<Payload, String> {
    let names = names(protocol);
    if names.len() < 2 {
        return Err(TOO_FEW.into());
    }
    Ok(Payload::JoinCurves(names))
}
