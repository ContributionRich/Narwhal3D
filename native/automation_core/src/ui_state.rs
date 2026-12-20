// SPDX-License-Identifier: GPL-3.0-or-later
//! OURS: bounded, redacted read-only app UI state (`narwhal.ui_state`) and
//! view-only panel/tab activation (`narwhal_show_panel` / `narwhal.show_panel`).
//!
//! No layout rearranging, no viewport splitting, no document mutation, and zero
//! Undo records. History is strictly capped at 16 entries with filesystem paths,
//! URLs, control characters, and clipboard contents stripped/redacted.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

pub const UI_STATE_SCHEMA: &str = "narwhal.ai.ui_state.v1";
pub const MAX_OPEN_PANELS: usize = 16;
pub const MAX_PANEL_ID_BYTES: usize = 48;
pub const MAX_TAB_ID_BYTES: usize = 48;
pub const MAX_ACTIVE_COMMAND_BYTES: usize = 64;
pub const MAX_PROMPT_TEXT_BYTES: usize = 256;
pub const MAX_PROMPT_OPTIONS: usize = 32;
pub const MAX_RAW_OPTIONS_INPUT: usize = 128;
pub const MAX_OPTION_LABEL_BYTES: usize = 64;
pub const MAX_HISTORY_ENTRIES: usize = 16;
pub const MAX_RAW_HISTORY_INPUT: usize = 512;
pub const MAX_HISTORY_ENTRY_BYTES: usize = 128;

const RIGHT_DOCK_TABS: &[&str] = &[
    "layers",
    "properties",
    "display",
    "bug_report",
    "library",
    "ai_assistant",
];

const TOOLBAR_TABS: &[&str] = &[
    "standard",
    "cplanes",
    "set_view",
    "display",
    "select",
    "viewport_layout",
    "visibility",
    "transform",
    "curve_tools",
    "surface_tools",
    "solid_tools",
    "subd_tools",
    "mesh_tools",
    "render",
    "drafting",
];

#[derive(Clone, Copy, Debug)]
struct PanelSpec {
    id: &'static str,
    tabs: &'static [&'static str],
    hosted_in_right_dock: bool,
}

const KNOWN_PANELS: &[PanelSpec] = &[
    PanelSpec {
        id: "right_dock",
        tabs: RIGHT_DOCK_TABS,
        hosted_in_right_dock: false,
    },
    PanelSpec {
        id: "layers",
        tabs: &[],
        hosted_in_right_dock: true,
    },
    PanelSpec {
        id: "properties",
        tabs: &[],
        hosted_in_right_dock: true,
    },
    PanelSpec {
        id: "display",
        tabs: &[],
        hosted_in_right_dock: true,
    },
    PanelSpec {
        id: "bug_report",
        tabs: &[],
        hosted_in_right_dock: true,
    },
    PanelSpec {
        id: "library",
        tabs: &[],
        hosted_in_right_dock: true,
    },
    PanelSpec {
        id: "ai_assistant",
        tabs: &[],
        hosted_in_right_dock: true,
    },
    PanelSpec {
        id: "toolbar",
        tabs: TOOLBAR_TABS,
        hosted_in_right_dock: false,
    },
    PanelSpec {
        id: "command_bar",
        tabs: &[],
        hosted_in_right_dock: false,
    },
    PanelSpec {
        id: "left_sidebar",
        tabs: &[],
        hosted_in_right_dock: false,
    },
    PanelSpec {
        id: "osnap",
        tabs: &[],
        hosted_in_right_dock: false,
    },
    PanelSpec {
        id: "status_bar",
        tabs: &[],
        hosted_in_right_dock: false,
    },
];

fn panel_spec(panel_id: &str) -> Option<&'static PanelSpec> {
    KNOWN_PANELS.iter().find(|spec| spec.id == panel_id)
}

pub fn is_known_panel_id(panel_id: &str) -> bool {
    panel_id.len() <= MAX_PANEL_ID_BYTES && panel_spec(panel_id).is_some()
}

pub fn is_known_tab_for_panel(panel_id: &str, tab_id: &str) -> bool {
    if tab_id.is_empty() || tab_id.len() > MAX_TAB_ID_BYTES {
        return false;
    }
    panel_spec(panel_id).is_some_and(|spec| spec.tabs.contains(&tab_id))
}

pub fn known_panel_ids() -> Vec<&'static str> {
    KNOWN_PANELS.iter().map(|spec| spec.id).collect()
}

pub fn ui_state_schema() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false
    })
}

pub fn validate_ui_state_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args.is_empty() {
        Ok(())
    } else {
        Err("invalid_arguments")
    }
}

pub fn show_panel_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "panel_id": {
                "type": "string",
                "enum": known_panel_ids()
            },
            "tab_id": {
                "type": ["string", "null"],
                "minLength": 1,
                "maxLength": MAX_TAB_ID_BYTES
            }
        },
        "required": ["panel_id"],
        "additionalProperties": false
    })
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ShowPanelRequest {
    pub panel_id: String,
    #[serde(default)]
    pub tab_id: Option<String>,
}

impl ShowPanelRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.panel_id.is_empty() || self.panel_id.len() > MAX_PANEL_ID_BYTES {
            return Err("unknown_panel_id");
        }
        let spec = panel_spec(&self.panel_id).ok_or("unknown_panel_id")?;
        if let Some(tab) = &self.tab_id
            && (tab.is_empty()
                || tab.len() > MAX_TAB_ID_BYTES
                || !spec.tabs.contains(&tab.as_str()))
        {
            return Err("unknown_tab_id");
        }
        Ok(())
    }
}

pub fn validate_show_panel_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    normalize_show_panel_args(args).map(|_| ())
}

pub fn normalize_show_panel_args(
    args: &Map<String, Value>,
) -> Result<ShowPanelRequest, &'static str> {
    if args.keys().any(|key| key != "panel_id" && key != "tab_id") {
        return Err("invalid_show_panel_arguments");
    }
    let Some(panel_val) = args.get("panel_id") else {
        return Err("invalid_show_panel_arguments");
    };
    let Some(panel_id) = panel_val.as_str() else {
        return Err("invalid_show_panel_arguments");
    };
    let tab_id = match args.get("tab_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(tab)) => Some(tab.clone()),
        Some(_) => return Err("invalid_show_panel_arguments"),
    };
    let req = ShowPanelRequest {
        panel_id: panel_id.to_owned(),
        tab_id,
    };
    req.validate()?;
    Ok(req)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OpenPanelInput {
    pub panel_id: String,
    #[serde(default)]
    pub active_tab_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommandPromptInput {
    #[serde(default)]
    pub active_command: Option<String>,
    #[serde(default)]
    pub prompt_text: String,
    #[serde(default)]
    pub options: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HostUiSnapshot {
    #[serde(default)]
    pub open_panels: Vec<OpenPanelInput>,
    #[serde(default)]
    pub command_prompt: Option<CommandPromptInput>,
    #[serde(default)]
    pub command_history: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SanitizedText {
    text: String,
    redacted: bool,
    truncated: bool,
}

fn truncate_utf8(input: &str, max_bytes: usize) -> (&str, bool) {
    if input.len() <= max_bytes {
        return (input, false);
    }
    let mut end = 0usize;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    (input.get(..end).unwrap_or(""), true)
}

fn strip_controls_and_collapse(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(512));
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_control() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space && !ch.is_whitespace() {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
        if ch.is_whitespace() {
            pending_space = false;
        }
    }
    out.trim().to_owned()
}

fn is_boundary_before(bytes: &[u8], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    bytes.get(idx - 1).is_some_and(|&b| {
        b.is_ascii_whitespace()
            || matches!(b, b'"' | b'\'' | b'(' | b'[' | b'=' | b':' | b',' | b';')
    })
}

fn find_url_scheme(lower: &str) -> Option<usize> {
    let bytes = lower.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = lower.get(pos..)?.find("://") {
        let sep = pos + rel;
        let mut start = sep;
        while start > 0 {
            let Some(&prev) = bytes.get(start - 1) else {
                break;
            };
            if prev.is_ascii_alphanumeric() || matches!(prev, b'+' | b'-' | b'.') {
                start -= 1;
            } else {
                break;
            }
        }
        if start < sep
            && bytes.get(start).is_some_and(u8::is_ascii_alphabetic)
            && is_boundary_before(bytes, start)
        {
            return Some(start);
        }
        pos = sep + 3;
    }
    let mut dpos = 0usize;
    while let Some(rel) = lower.get(dpos..)?.find("data:") {
        let start = dpos + rel;
        if is_boundary_before(bytes, start)
            && let Some(after) = lower.get(start + 5..)
            && (after.starts_with("image/")
                || after.starts_with("text/")
                || after.starts_with("application/")
                || after.contains(";base64"))
        {
            return Some(start);
        }
        dpos = start + 5;
    }
    None
}

fn find_windows_drive_or_unc(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\\' {
            // Catch UNC (`\\server\...`) or drive prefix (`C:\...`) at its true start.
            if idx >= 2
                && bytes.get(idx - 1) == Some(&b':')
                && bytes.get(idx - 2).is_some_and(u8::is_ascii_alphabetic)
                && is_boundary_before(bytes, idx - 2)
            {
                return Some(idx - 2);
            }
            return Some(idx);
        }
        if b == b'/'
            && idx >= 2
            && bytes.get(idx - 1) == Some(&b':')
            && bytes.get(idx - 2).is_some_and(u8::is_ascii_alphabetic)
            && is_boundary_before(bytes, idx - 2)
        {
            return Some(idx - 2);
        }
        if b == b'/' && bytes.get(idx + 1) == Some(&b'/') && is_boundary_before(bytes, idx) {
            return Some(idx);
        }
    }
    None
}

const UNIX_ROOT_PREFIXES: &[&str] = &[
    "/home",
    "/users",
    "/root",
    "/tmp",
    "/var",
    "/etc",
    "/opt",
    "/usr",
    "/mnt",
    "/media",
    "/volumes",
    "/private",
    "/srv",
    "/run",
    "/dev",
    "/proc",
    "/sys",
    "/bin",
    "/sbin",
    "/lib",
    "/applications",
    "/library",
    "/system",
];

fn find_unix_or_relative_path(lower: &str) -> Option<usize> {
    let bytes = lower.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if !is_boundary_before(bytes, idx) {
            continue;
        }
        let tail = lower.get(idx..)?;
        if tail.starts_with("~/") || tail.starts_with("./") || tail.starts_with("../") {
            return Some(idx);
        }
        if b != b'/' {
            continue;
        }
        let token = tail
            .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ',' | ';'))
            .next()
            .unwrap_or("");
        if token.len() < 2 {
            continue;
        }
        if UNIX_ROOT_PREFIXES.iter().any(|prefix| {
            token == *prefix
                || token
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
        }) {
            return Some(idx);
        }
        // Any multi-segment `/dir/file` or `/file.ext` Unix path token.
        let rest = token.get(1..).unwrap_or("");
        if rest.contains('/') {
            return Some(idx);
        }
        if let Some(dot) = rest.rfind('.') {
            let ext = rest.get(dot + 1..).unwrap_or("");
            if !ext.is_empty() && ext.len() <= 8 && ext.bytes().all(|c| c.is_ascii_alphanumeric()) {
                return Some(idx);
            }
        }
    }
    None
}

fn find_clipboard_marker(lower: &str) -> Option<usize> {
    if lower == "copytoclipboard" {
        return None;
    }
    let bytes = lower.as_bytes();
    for marker in [
        "clipboard_contents",
        "clipboard_text",
        "clipboard",
        "pbpaste",
        "pbcopy",
        "xclip",
        "xsel",
        "wl-paste",
        "wl-copy",
    ] {
        let mut pos = 0usize;
        while let Some(rel) = lower.get(pos..)?.find(marker) {
            let start = pos + rel;
            let end = start + marker.len();
            let boundary_start = is_boundary_before(bytes, start);
            let boundary_end = end == bytes.len()
                || bytes.get(end).is_some_and(|&c| {
                    c.is_ascii_whitespace() || matches!(c, b':' | b'=' | b'_' | b'-' | b'"' | b'\'')
                });
            if boundary_start && boundary_end {
                return Some(start);
            }
            pos = end;
        }
    }
    None
}

fn detect_sensitive_span(s: &str) -> Option<(usize, &'static str)> {
    let lower = s.to_ascii_lowercase();
    let mut best: Option<(usize, &'static str)> = None;
    let mut consider = |candidate: Option<(usize, &'static str)>| {
        if let Some((idx, tag)) = candidate
            && best.is_none_or(|(b_idx, _)| idx < b_idx)
        {
            best = Some((idx, tag));
        }
    };
    consider(find_url_scheme(&lower).map(|i| (i, "[redacted_url]")));
    consider(find_windows_drive_or_unc(s).map(|i| (i, "[redacted_path]")));
    consider(find_unix_or_relative_path(&lower).map(|i| (i, "[redacted_path]")));
    consider(find_clipboard_marker(&lower).map(|i| (i, "[redacted_clipboard]")));
    best
}

/// Returns `true` if `s` contains any filesystem path, URL, or clipboard marker.
pub fn contains_sensitive_text(s: &str) -> bool {
    detect_sensitive_span(s).is_some()
}

fn sanitize_ui_text(raw: &str, max_bytes: usize) -> SanitizedText {
    let normalized = strip_controls_and_collapse(raw);
    let (candidate, mut redacted) = match detect_sensitive_span(&normalized) {
        Some((idx, tag)) => {
            let prefix = normalized
                .get(..idx)
                .unwrap_or("")
                .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '='));
            let text = if prefix.is_empty() {
                tag.to_owned()
            } else {
                format!("{prefix} {tag}")
            };
            (text, true)
        }
        None => (normalized, false),
    };
    let final_text = if detect_sensitive_span(&candidate).is_some() {
        redacted = true;
        "[redacted]".to_owned()
    } else {
        candidate
    };
    let (bounded, truncated) = truncate_utf8(&final_text, max_bytes);
    SanitizedText {
        text: bounded.to_owned(),
        redacted,
        truncated,
    }
}

/// Validate, bound, and redact a host-supplied UI state snapshot for `narwhal.ui_state`.
pub fn build_ui_state(snapshot: &HostUiSnapshot) -> Result<Value, &'static str> {
    if snapshot.open_panels.len() > MAX_OPEN_PANELS {
        return Err("ui_state_panel_limit");
    }
    if snapshot.command_history.len() > MAX_RAW_HISTORY_INPUT {
        return Err("ui_state_history_limit");
    }

    let mut seen_panels = BTreeSet::new();
    let mut open_panels = Vec::with_capacity(snapshot.open_panels.len());
    for panel in &snapshot.open_panels {
        if panel.panel_id.is_empty() || panel.panel_id.len() > MAX_PANEL_ID_BYTES {
            return Err("unknown_panel_id");
        }
        let spec = panel_spec(&panel.panel_id).ok_or("unknown_panel_id")?;
        if !seen_panels.insert(spec.id) {
            return Err("duplicate_panel_id");
        }
        if let Some(tab_id) = &panel.active_tab_id
            && (tab_id.is_empty()
                || tab_id.len() > MAX_TAB_ID_BYTES
                || !spec.tabs.contains(&tab_id.as_str()))
        {
            return Err("unknown_tab_id");
        }
        open_panels.push(json!({
            "panel_id": panel.panel_id,
            "active_tab_id": panel.active_tab_id,
        }));
    }

    let mut redacted_count = 0usize;
    let command_prompt = match &snapshot.command_prompt {
        Some(prompt) => {
            if prompt.options.len() > MAX_RAW_OPTIONS_INPUT {
                return Err("ui_state_options_limit");
            }
            let active_command = prompt.active_command.as_deref().map(|cmd| {
                let s = sanitize_ui_text(cmd, MAX_ACTIVE_COMMAND_BYTES);
                if s.redacted {
                    redacted_count += 1;
                }
                s.text
            });
            let prompt_sanitized = sanitize_ui_text(&prompt.prompt_text, MAX_PROMPT_TEXT_BYTES);
            if prompt_sanitized.redacted {
                redacted_count += 1;
            }
            let options_truncated = prompt.options.len() > MAX_PROMPT_OPTIONS;
            let mut prompt_redacted = prompt_sanitized.redacted;
            let mut options = Vec::with_capacity(prompt.options.len().min(MAX_PROMPT_OPTIONS));
            for opt in prompt.options.iter().take(MAX_PROMPT_OPTIONS) {
                let s = sanitize_ui_text(opt, MAX_OPTION_LABEL_BYTES);
                if s.redacted {
                    redacted_count += 1;
                    prompt_redacted = true;
                }
                options.push(s.text);
            }
            json!({
                "active_command": active_command,
                "prompt_text": prompt_sanitized.text,
                "prompt_truncated": prompt_sanitized.truncated,
                "options": options,
                "options_truncated": options_truncated,
                "redacted": prompt_redacted,
            })
        }
        None => json!({
            "active_command": Value::Null,
            "prompt_text": "",
            "prompt_truncated": false,
            "options": [],
            "options_truncated": false,
            "redacted": false,
        }),
    };

    let total_history = snapshot.command_history.len();
    let skip_history = total_history.saturating_sub(MAX_HISTORY_ENTRIES);
    let history_truncated = total_history > MAX_HISTORY_ENTRIES;
    let mut command_history = Vec::with_capacity(total_history.min(MAX_HISTORY_ENTRIES));
    for entry in snapshot.command_history.iter().skip(skip_history) {
        let s = sanitize_ui_text(entry, MAX_HISTORY_ENTRY_BYTES);
        if s.redacted {
            redacted_count += 1;
        }
        command_history.push(s.text);
    }

    Ok(json!({
        "schema": UI_STATE_SCHEMA,
        "read_only": true,
        "document_mutated": false,
        "undo_records_added": 0,
        "open_panels": open_panels,
        "command_prompt": command_prompt,
        "command_history": command_history,
        "history_limit": MAX_HISTORY_ENTRIES,
        "history_truncated": history_truncated,
        "omitted_history_count": skip_history,
        "redacted_count": redacted_count,
    }))
}

/// Validate and produce a view-only panel/tab activation plan (`narwhal_show_panel`).
/// Never rearranges layout, never splits viewports, never mutates document revision or Undo.
pub fn plan_show_panel(
    request: &ShowPanelRequest,
    open_panels: &[OpenPanelInput],
    document_revision: Option<u64>,
) -> Result<Value, &'static str> {
    request.validate()?;
    if open_panels.len() > MAX_OPEN_PANELS {
        return Err("ui_state_panel_limit");
    }
    let mut seen = BTreeSet::new();
    for panel in open_panels {
        let spec = panel_spec(&panel.panel_id).ok_or("unknown_panel_id")?;
        if !seen.insert(spec.id) {
            return Err("duplicate_panel_id");
        }
        if let Some(tab_id) = &panel.active_tab_id
            && !spec.tabs.contains(&tab_id.as_str())
        {
            return Err("unknown_tab_id");
        }
    }
    let req_spec = panel_spec(&request.panel_id).ok_or("unknown_panel_id")?;
    let panel_open = open_panels.iter().any(|p| {
        p.panel_id == request.panel_id
            || (req_spec.hosted_in_right_dock && p.panel_id == "right_dock")
    });
    if !panel_open {
        return Err("panel_not_open");
    }

    Ok(json!({
        "applied": true,
        "panel_id": request.panel_id,
        "tab_id": request.tab_id,
        "view_only": true,
        "layout_rearranged": false,
        "viewport_split": false,
        "document_mutated": false,
        "undo_records_added": 0,
        "document_revision": document_revision,
    }))
}

/// Sanitize, validate, bound, and redact a host-returned `narwhal_ui_state` /
/// `narwhal.ui_state` JSON payload before it can reach a provider or MCP client.
/// Strips any unexpected/clipboard fields and enforces `build_ui_state` invariants.
pub fn sanitize_tool_output(value: &Value) -> Result<Value, &'static str> {
    let obj = value.as_object().ok_or("ui_state_unavailable")?;
    let mut stripped_extra_keys = 0usize;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "schema"
                | "read_only"
                | "document_mutated"
                | "undo_records_added"
                | "open_panels"
                | "command_prompt"
                | "command_history"
                | "history_limit"
                | "history_truncated"
                | "omitted_history_count"
                | "redacted_count"
        ) {
            stripped_extra_keys += 1;
        }
    }

    let open_panels = match obj.get("open_panels") {
        None => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > MAX_OPEN_PANELS {
                return Err("ui_state_panel_limit");
            }
            let mut parsed = Vec::with_capacity(items.len());
            for item in items {
                let panel_obj = item.as_object().ok_or("ui_state_unavailable")?;
                let panel_id = panel_obj
                    .get("panel_id")
                    .and_then(Value::as_str)
                    .ok_or("unknown_panel_id")?;
                let active_tab_id = match panel_obj.get("active_tab_id") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(tab)) => Some(tab.clone()),
                    Some(_) => return Err("unknown_tab_id"),
                };
                parsed.push(OpenPanelInput {
                    panel_id: panel_id.to_owned(),
                    active_tab_id,
                });
            }
            parsed
        }
        Some(_) => return Err("ui_state_unavailable"),
    };

    let command_prompt = match obj.get("command_prompt") {
        None | Some(Value::Null) => None,
        Some(Value::Object(prompt_obj)) => {
            for key in prompt_obj.keys() {
                if !matches!(
                    key.as_str(),
                    "active_command"
                        | "prompt_text"
                        | "prompt_truncated"
                        | "options"
                        | "options_truncated"
                        | "redacted"
                ) {
                    stripped_extra_keys += 1;
                }
            }
            let active_command = match prompt_obj.get("active_command") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => return Err("ui_state_unavailable"),
            };
            let prompt_text = match prompt_obj.get("prompt_text") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => s.clone(),
                Some(_) => return Err("ui_state_unavailable"),
            };
            let options = match prompt_obj.get("options") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(arr)) => {
                    if arr.len() > MAX_RAW_OPTIONS_INPUT {
                        return Err("ui_state_options_limit");
                    }
                    let mut out = Vec::with_capacity(arr.len());
                    for opt in arr {
                        let s = opt.as_str().ok_or("ui_state_unavailable")?;
                        out.push(s.to_owned());
                    }
                    out
                }
                Some(_) => return Err("ui_state_unavailable"),
            };
            Some(CommandPromptInput {
                active_command,
                prompt_text,
                options,
            })
        }
        Some(_) => return Err("ui_state_unavailable"),
    };

    let command_history = match obj.get("command_history") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => {
            if arr.len() > MAX_RAW_HISTORY_INPUT {
                return Err("ui_state_history_limit");
            }
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str().ok_or("ui_state_unavailable")?;
                out.push(s.to_owned());
            }
            out
        }
        Some(_) => return Err("ui_state_unavailable"),
    };

    let mut sanitized = build_ui_state(&HostUiSnapshot {
        open_panels,
        command_prompt,
        command_history,
    })?;
    if stripped_extra_keys > 0
        && let Some(prev) = sanitized.get("redacted_count").and_then(Value::as_u64)
    {
        sanitized["redacted_count"] = json!(prev.saturating_add(stripped_extra_keys as u64));
    }
    Ok(sanitized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_paths_urls_and_clipboard_while_preserving_cad_commands() {
        let snap = HostUiSnapshot {
            open_panels: vec![
                OpenPanelInput {
                    panel_id: "right_dock".into(),
                    active_tab_id: Some("layers".into()),
                },
                OpenPanelInput {
                    panel_id: "command_bar".into(),
                    active_tab_id: None,
                },
            ],
            command_prompt: Some(CommandPromptInput {
                active_command: Some("Open".into()),
                prompt_text: "Pick file /home/alice/secret/hull.3dm (Scale=1/2)".into(),
                options: vec!["Yes/No".into(), "C:\\Users\\Bob\\doc.3dm".into()],
            }),
            command_history: vec![
                "Box".into(),
                "CopyToClipboard".into(),
                "Open /home/alice/private/part.3dm".into(),
                "Import C:\\Users\\Bob\\My Models\\wing.step".into(),
                "Attach \\\\fileserver\\eng\\spec.3dm".into(),
                "Open file:///tmp/secret.3dm".into(),
                "Fetch https://example.com/private?token=abc".into(),
                "Paste clipboard: top-secret-payload".into(),
            ],
        };
        let state = build_ui_state(&snap).unwrap();
        let serialized = state.to_string();
        for forbidden in [
            "/home/alice",
            "C:\\Users",
            "\\\\fileserver",
            "file://",
            "https://",
            "top-secret-payload",
            "hull.3dm",
            "wing.step",
            "spec.3dm",
            "secret.3dm",
        ] {
            assert!(
                !serialized.contains(forbidden),
                "leaked {forbidden} in {serialized}"
            );
        }
        assert_eq!(state["command_history"][0], "Box");
        assert_eq!(state["command_history"][1], "CopyToClipboard");
        assert_eq!(state["command_prompt"]["options"][0], "Yes/No");
        assert!(state["redacted_count"].as_u64().unwrap() >= 8);
    }

    #[test]
    fn history_is_capped_to_last_16_entries() {
        let history: Vec<String> = (1..=25).map(|i| format!("Cmd{i}")).collect();
        let snap = HostUiSnapshot {
            open_panels: vec![],
            command_prompt: None,
            command_history: history,
        };
        let state = build_ui_state(&snap).unwrap();
        let entries = state["command_history"].as_array().unwrap();
        assert_eq!(entries.len(), 16);
        assert_eq!(entries.first().unwrap(), "Cmd10");
        assert_eq!(entries.last().unwrap(), "Cmd25");
        assert_eq!(state["history_truncated"], true);
        assert_eq!(state["omitted_history_count"], 9);
    }

    #[test]
    fn show_panel_refuses_unknown_panel_tab_or_extra_keys() {
        let unknown_panel: Map<String, Value> =
            serde_json::from_value(json!({"panel_id": "nonexistent_panel"})).unwrap();
        assert_eq!(
            validate_show_panel_args(&unknown_panel),
            Err("unknown_panel_id")
        );

        let unknown_tab: Map<String, Value> =
            serde_json::from_value(json!({"panel_id": "right_dock", "tab_id": "bogus_tab"}))
                .unwrap();
        assert_eq!(
            validate_show_panel_args(&unknown_tab),
            Err("unknown_tab_id")
        );

        let extra_key: Map<String, Value> = serde_json::from_value(
            json!({"panel_id": "right_dock", "tab_id": "layers", "split_viewport": true}),
        )
        .unwrap();
        assert_eq!(
            validate_show_panel_args(&extra_key),
            Err("invalid_show_panel_arguments")
        );
    }
}
