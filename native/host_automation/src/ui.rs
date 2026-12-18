// SPDX-License-Identifier: GPL-3.0-or-later
//! EXTENSION (#1046, #1049): UI-state read and view-only actions. Nothing here touches
//! document geometry or Undo (as `narwhal.frame`). Names are validated against what the
//! host reports exists; unknown names are refused by name, never guessed.

use crate::{HostAction, HostFacts};
use serde_json::{Map, Value, json};

const STANDARD: [&str; 7] = [
    "top",
    "bottom",
    "front",
    "back",
    "left",
    "right",
    "perspective",
];
const MAX_TEXT: usize = 256;
const MAX_HISTORY: usize = 16;

fn clip(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect()
}

pub(crate) fn ui_state(
    facts: &HostFacts,
    args: &Map<String, Value>,
) -> Result<Value, &'static str> {
    if !args.is_empty() {
        return Err("invalid_arguments");
    }
    let start = facts.history.len().saturating_sub(MAX_HISTORY);
    Ok(json!({
        "panels": facts.panels.iter().take(32).map(|p| json!({"id":clip(&p.id),"open":p.open,
            "tabs":p.tabs.iter().take(32).map(|t| clip(t)).collect::<Vec<_>>(),
            "active_tab":p.active_tab.as_deref().map(clip)})).collect::<Vec<_>>(),
        "command_prompt": facts.prompt.as_deref().map(clip),
        "prompt_options": facts.prompt_options.iter().take(32).map(|o| clip(o)).collect::<Vec<_>>(),
        "history": facts.history[start..].iter().map(|h| clip(h)).collect::<Vec<_>>(),
        "provenance": {"source":"host_ui_facts","consistency":"live_not_snapshot"},
    }))
}

fn one_string<'a>(
    args: &'a Map<String, Value>,
    keys: &[&'static str],
) -> Result<(&'static str, &'a str), &'static str> {
    if args.len() != 1 {
        return Err("invalid_arguments");
    }
    let (k, v) = args.iter().next().ok_or("invalid_arguments")?;
    let key = keys.iter().find(|x| **x == k).ok_or("invalid_arguments")?;
    let v = v
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= MAX_TEXT)
        .ok_or("invalid_arguments")?;
    Ok((key, v))
}

pub(crate) fn view_action(
    facts: &HostFacts,
    tool: &str,
    args: &Map<String, Value>,
) -> Result<HostAction, &'static str> {
    // Every refusal below is a static code the service may disclose.
    if tool == "narwhal.show_panel" {
        let (_, id) = one_string(args, &["panel"])?;
        // An unknown panel is not found, never created.
        return facts
            .panels
            .iter()
            .find(|p| p.id == id)
            .map(|p| HostAction::ShowPanel(p.id.clone()))
            .ok_or("object_not_found");
    }
    let (key, v) = one_string(
        args,
        &["standard_view", "named_view", "projection", "display_mode"],
    )?;
    match key {
        "standard_view" if STANDARD.contains(&v) => Ok(HostAction::StandardView(v.into())),
        "projection" if matches!(v, "perspective" | "parallel") => {
            Ok(HostAction::Projection(v.into()))
        }
        "named_view" => facts
            .named_views
            .iter()
            .find(|n| *n == v)
            .map(|n| HostAction::NamedView(n.clone()))
            .ok_or("object_not_found"),
        "display_mode" => facts
            .display_modes
            .iter()
            .find(|n| n.eq_ignore_ascii_case(v))
            .map(|n| HostAction::DisplayMode(n.clone()))
            .ok_or("object_not_found"),
        _ => Err("invalid_arguments"),
    }
}

pub(crate) fn queued(a: &HostAction) -> Value {
    let (kind, value) = match a {
        HostAction::StandardView(v) => ("standard_view", v.clone()),
        HostAction::NamedView(v) => ("named_view", v.clone()),
        HostAction::Projection(v) => ("projection", v.clone()),
        HostAction::DisplayMode(v) => ("display_mode", v.clone()),
        HostAction::ShowPanel(v) => ("panel", v.clone()),
        HostAction::SetCurrentLayer(id) => ("current_layer", id.to_uuid_string()),
    };
    json!({"status":"queued","kind":kind,"value":value,"geometry_changed":false,"undo_recorded":false,
        "guidance":"Applied on the host's next frame; read narwhal.workspace or narwhal.ui_state to confirm."})
}
