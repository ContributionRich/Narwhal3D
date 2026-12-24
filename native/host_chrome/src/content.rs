//! Menus and toolbars from ui_core's content owner (`content.rs` + `content_data`).
//!
//! ui_core keeps its content module private and publishes it through the stable
//! `narwhal_ui_content_read` entry point (content ABI 1). This crate links ui_core as an
//! rlib and calls that entry point directly, so menu expansion (core menus, service
//! groups, toolbar-derived groups, the "(Not implemented)" suffix) has exactly ONE
//! source; nothing here re-derives a menu.

use serde_json::{json, Value};
use std::collections::BTreeSet;

extern "C" {
    fn narwhal_ui_content_abi() -> u32;
    fn narwhal_ui_content_read(
        op: u32,
        input: *const u8,
        input_len: usize,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> u32;
}

/// The content ABI this crate was written against.
pub const CONTENT_ABI: u32 = 1;
const OP_RESOURCE: u32 = 0;
const OP_EXPANDED_MENUS: u32 = 2;

fn read(op: u32, args: &Value) -> Result<Value, String> {
    // SAFETY: the entry point is ui_core's own; pointers are valid for their lengths and
    // the input/output/required buffers never alias.
    unsafe {
        if narwhal_ui_content_abi() != CONTENT_ABI {
            return Err("ui_core content ABI changed".into());
        }
        let input = serde_json::to_vec(args).map_err(|e| e.to_string())?;
        let mut required = 0usize;
        let status = narwhal_ui_content_read(
            op,
            input.as_ptr(),
            input.len(),
            std::ptr::null_mut(),
            0,
            &mut required,
        );
        if status != 0 {
            return Err(format!("content op {op}: status {status}"));
        }
        let mut out = vec![0u8; required];
        let status = narwhal_ui_content_read(
            op,
            input.as_ptr(),
            input.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut required,
        );
        if status != 0 {
            return Err(format!("content op {op}: status {status}"));
        }
        let tagged: Value = serde_json::from_slice(&out[..required]).map_err(|e| e.to_string())?;
        Ok(plain(&tagged))
    }
}

/// Strip the content encoding's `{"t": "tuple"|"list"|"dict"|..., "v": ...}` tags.
fn plain(v: &Value) -> Value {
    match v {
        Value::Object(o) if o.contains_key("t") && o.contains_key("v") => {
            let items = o["v"].as_array().cloned().unwrap_or_default();
            if o["t"] == "dict" {
                let mut map = serde_json::Map::new();
                for pair in items {
                    let key = match &pair[0] {
                        Value::String(s) => s.clone(),
                        other => plain(other).to_string(),
                    };
                    map.insert(key, plain(&pair[1]));
                }
                Value::Object(map)
            } else {
                Value::Array(items.iter().map(plain).collect())
            }
        }
        Value::Array(a) => Value::Array(a.iter().map(plain).collect()),
        other => other.clone(),
    }
}

/// One dropdown row.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuRow {
    Item {
        label: String,
        command: Option<String>,
        enabled: bool,
    },
    Separator,
    Submenu {
        label: String,
        rows: Vec<MenuRow>,
        enabled: bool,
    },
}

impl MenuRow {
    pub fn label(&self) -> &str {
        match self {
            MenuRow::Item { label, .. } | MenuRow::Submenu { label, .. } => label,
            MenuRow::Separator => "",
        }
    }
    pub fn enabled(&self) -> bool {
        match self {
            MenuRow::Item { enabled, .. } | MenuRow::Submenu { enabled, .. } => *enabled,
            MenuRow::Separator => false,
        }
    }
}

/// Command keys that are not commands (`menubar_resource_data.SPECIAL_COMMANDS`).
const SPECIAL_PREFIX: &str = "__";

fn rows_from(v: &Value, registered: &BTreeSet<String>) -> Vec<MenuRow> {
    let mut out = Vec::new();
    for row in v.as_array().into_iter().flatten() {
        let kind = row[0].as_str().unwrap_or("");
        let label = crate::content::plain_label(row[1].as_str().unwrap_or(""));
        match kind {
            // collapse_separators: no leading or repeated separators.
            "sep" if !matches!(out.last(), None | Some(MenuRow::Separator)) => {
                out.push(MenuRow::Separator);
            }
            "item" => {
                let command = row[3].as_str().map(str::to_owned);
                let enabled = command
                    .as_deref()
                    .is_some_and(|c| !c.starts_with(SPECIAL_PREFIX) && registered.contains(c));
                out.push(MenuRow::Item {
                    label,
                    command,
                    enabled,
                });
            }
            "popup" => {
                let rows = rows_from(&row[3], registered);
                let enabled = rows.iter().any(MenuRow::enabled);
                out.push(MenuRow::Submenu {
                    label,
                    rows,
                    enabled,
                });
            }
            _ => {}
        }
    }
    while matches!(out.last(), Some(MenuRow::Separator)) {
        out.pop();
    }
    out
}

/// `menubar.plain_label`: drop `&` mnemonics, keep a doubled `&&` as `&`.
pub fn plain_label(label: &str) -> String {
    let mut out = String::new();
    let mut it = label.chars().peekable();
    while let Some(c) = it.next() {
        if c == '&' {
            if it.peek() == Some(&'&') {
                it.next();
                out.push('&');
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// The expanded menu bar for a command registry: `(title, rows)` left to right.
pub fn menus(registered: &BTreeSet<String>) -> Result<Vec<(String, Vec<MenuRow>)>, String> {
    let keys: Vec<&String> = registered.iter().collect();
    let v = read(OP_EXPANDED_MENUS, &json!({ "registered": keys }))?;
    Ok(v.as_array()
        .ok_or("menus: not a list")?
        .iter()
        .map(|pair| {
            (
                plain_label(pair[0].as_str().unwrap_or("")),
                rows_from(&pair[1], registered),
            )
        })
        .collect())
}

/// One toolbar button (`toolbar_data` record).
#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub text: String,
    pub tooltip: String,
    pub command: Option<String>,
    pub right_command: Option<String>,
    pub icon: Option<String>,
    pub link: Option<String>,
}

impl Button {
    /// `toolbars.Button.is_separator`.
    pub fn is_separator(&self) -> bool {
        self.text.is_empty()
            && self.tooltip.is_empty()
            && self.command.is_none()
            && self.right_command.is_none()
            && self.icon.is_none()
            && self.link.is_none()
    }
}

/// Toolbar categories in display order with their buttons.
pub fn toolbar_tabs() -> Result<Vec<(String, Vec<Button>)>, String> {
    let data = read(OP_RESOURCE, &json!({ "name": "toolbar_data" }))?;
    let s = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    Ok(data["TABS"]
        .as_array()
        .ok_or("toolbar_data.TABS missing")?
        .iter()
        .map(|tab| {
            let buttons = tab["buttons"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|b| Button {
                    text: s(&b["text"]).unwrap_or_default(),
                    tooltip: s(&b["tooltip"]).unwrap_or_default(),
                    command: s(&b["command"]),
                    right_command: s(&b["right_command"]),
                    icon: s(&b["icon"]),
                    link: s(&b["link"]),
                })
                .filter(|b| !b.is_separator())
                .collect();
            (tab["name"].as_str().unwrap_or("").to_owned(), buttons)
        })
        .collect())
}
