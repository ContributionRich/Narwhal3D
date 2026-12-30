//! A label must not lie about what its row runs.
//!
//! Two rules, over every authored toolbar and menu row:
//! 1. identical labels run identical commands;
//! 2. a label that spells another command's name does not run a different command.
//!
//! "Command names" are every command the content itself refers to.
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const DATA: &str = include_str!("../src/content_data/content.json");

/// Menu rows whose submenu supplies the missing context (Edit > Copy is the clipboard,
/// Select > Points selects points). Toolbar rows stand alone and get no exceptions.
const MENU_CONTEXT: &[(&str, &str)] = &[
    ("Copy", "copytoclipboard"),
    ("Properties", "documentproperties"),
    ("Points", "selpt"),
    ("Lines", "selline"),
];

/// Toolbar rows that deliberately borrow a related command's artwork until they get
/// their own (icon stem, command). They are not shifted rows: label, tooltip and command
/// agree with each other.
const SHARED_ART: &[(&str, &str)] = &[
    ("insertcontrolpoint", "removecontrolpoint"),
    ("insertcontrolpoint", "removeknot"),
    ("mergecoplanarface", "mergeallcoplanarfaces"),
    ("setview_top", "plan"),
    ("render_settings", "documentpropertiespage"),
    ("grid_on", "noecho"),
    ("hide", "show"),
    ("hide", "showselected"),
];

struct Row {
    label: String,
    command: String,
    /// What identical labels are compared on.
    action: String,
    menu: bool,
}

/// The content's tagged containers as plain JSON (a dict becomes an object).
fn plain(v: &Value) -> Value {
    match v {
        Value::Array(items) => Value::Array(items.iter().map(plain).collect()),
        Value::Object(o) if o["t"] == "dict" => Value::Object(
            o["v"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| {
                    let key = p[0]
                        .as_str()
                        .map_or_else(|| p[0].to_string(), str::to_owned);
                    (key, plain(&p[1]))
                })
                .collect(),
        ),
        Value::Object(o) => plain(&o["v"]),
        other => other.clone(),
    }
}

fn toolbar_rows(v: &Value, rows: &mut Vec<Row>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| toolbar_rows(i, rows)),
        Value::Object(o) => {
            for (label, command) in [("text", "command"), ("right_tooltip", "right_command")] {
                let get = |k: &str| o.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
                let (Some(label), Some(command)) = (get(label), get(command)) else {
                    continue;
                };
                // A placeholder key is unique per slot; its tooltip says what it would do.
                let action = match get("tooltip") {
                    Some(tooltip) if command.starts_with("todo_") => format!("todo: {tooltip}"),
                    _ => command.to_owned(),
                };
                rows.push(Row {
                    label: label.to_owned(),
                    command: command.to_owned(),
                    action,
                    menu: false,
                });
            }
            o.values().for_each(|i| toolbar_rows(i, rows));
        }
        _ => {}
    }
}

fn menu_rows(v: &Value, rows: &mut Vec<Row>) {
    match v {
        Value::Array(items) => {
            if let [kind, label, _, command] = items.as_slice() {
                if kind == "item" {
                    let command = command.as_str().unwrap_or("");
                    if !command.is_empty() {
                        rows.push(Row {
                            label: label.as_str().unwrap().replace(" (Not implemented)", ""),
                            command: command.to_owned(),
                            action: command.to_owned(),
                            menu: true,
                        });
                    }
                    return;
                }
            }
            items.iter().for_each(|i| menu_rows(i, rows));
        }
        Value::Object(o) => o.values().for_each(|i| menu_rows(i, rows)),
        _ => {}
    }
}

/// Every authored row: the toolbar data plus the authored menus.
fn rows() -> Vec<Row> {
    let data: Value = serde_json::from_str(DATA).unwrap();
    let resources = &data["resources"];
    let mut rows = Vec::new();
    toolbar_rows(&plain(&resources["toolbar_data"]), &mut rows);
    let menus = plain(&resources["menubar_resource_data"]);
    menu_rows(&menus["_CORE_MENUS"], &mut rows);
    menu_rows(&menus["_SERVICE_GROUPS"], &mut rows);
    assert!(rows.iter().filter(|r| !r.menu).count() > 1000);
    assert!(rows.iter().filter(|r| r.menu).count() > 200);
    rows
}

#[test]
fn identical_labels_run_identical_commands() {
    let mut seen: BTreeMap<(bool, String), BTreeSet<String>> = BTreeMap::new();
    for row in rows() {
        let label = row.label.split_whitespace().collect::<Vec<_>>().join(" ");
        seen.entry((row.menu, label.to_lowercase()))
            .or_default()
            .insert(row.action);
    }
    let clashes: Vec<_> = seen.iter().filter(|(_, a)| a.len() > 1).collect();
    assert!(
        clashes.is_empty(),
        "(menu?, label) -> commands: {clashes:#?}"
    );
}

#[test]
fn a_label_naming_a_command_runs_that_command() {
    let bare = |s: &str| {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let rows = rows();
    let commands: BTreeSet<&str> = rows.iter().map(|r| r.command.as_str()).collect();
    let lies: Vec<_> = rows
        .iter()
        .filter(|r| {
            let named = bare(&r.label);
            named != r.command
                && commands.contains(named.as_str())
                && !(r.menu
                    && MENU_CONTEXT
                        .iter()
                        .any(|&(l, c)| bare(l) == named && c == r.command))
        })
        .map(|r| json!({"label": r.label, "runs": r.command, "menu": r.menu}))
        .collect();
    assert!(lies.is_empty(), "{lies:#?}");
}

/// Toolbar icons named after one command (`narwhal-<command>[_variant].png`) must sit on
/// a row that runs that command or a variant of it, left or right. A shifted label column was found in
/// 2026-12; this catches the same shift in the icon column.
#[test]
fn an_icon_named_after_a_command_sits_on_that_command() {
    fn walk(v: &Value, out: &mut Vec<(String, String, String)>) {
        match v {
            Value::Array(items) => items.iter().for_each(|i| walk(i, out)),
            Value::Object(o) => {
                let get = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                if let Some(stem) = get("icon")
                    .strip_prefix("narwhal-")
                    .and_then(|s| s.strip_suffix(".png"))
                {
                    out.push((stem.to_owned(), get("command"), get("right_command")));
                }
                o.values().for_each(|i| walk(i, out));
            }
            _ => {}
        }
    }
    let data: Value = serde_json::from_str(DATA).unwrap();
    let mut buttons = Vec::new();
    walk(&plain(&data["resources"]["toolbar_data"]), &mut buttons);
    assert!(buttons.len() > 1000);
    let commands: BTreeSet<String> = rows().into_iter().map(|r| r.command).collect();
    let mut checked = 0;
    let wrong: Vec<_> = buttons
        .iter()
        .filter(|(stem, command, right)| {
            let named = stem.split('_').next().unwrap();
            if !commands.contains(named)
                || command.starts_with("todo_")
                || SHARED_ART.contains(&(stem.as_str(), command.as_str()))
            {
                return false;
            }
            checked += 1;
            // A family icon (`hide` on `hidept`) is shared by its variants.
            !command.contains(named) && !right.contains(named)
        })
        .map(|(icon, runs, right)| json!({"icon": icon, "runs": runs, "right": right}))
        .collect();
    assert!(checked > 500, "only {checked} icons checked");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// `Left view` must look from the left. The authored macros once had Left and Right
/// swapped, so the Set View buttons ran the opposite view of their labels.
#[test]
fn a_view_row_sets_the_view_it_names() {
    let data: Value = serde_json::from_str(DATA).unwrap();
    let macros = &data["resources"]["toolbar_macro_data"]["v"][0][1]["v"];
    let mut checked = 0;
    for pair in macros.as_array().unwrap() {
        let key = &pair[0]["v"];
        if key[1] != "setview" {
            continue;
        }
        let label = key[0].as_str().unwrap();
        let script = pair[1]["v"][0].as_str().unwrap();
        let side = label.split(' ').next().unwrap();
        let scope = if label.ends_with("of CPlane") {
            "_CPlane"
        } else {
            "_World"
        };
        assert_eq!(
            script,
            format!("'_SetView {scope} _{side}"),
            "{label} runs {script}"
        );
        checked += 1;
    }
    assert!(checked >= 12, "{checked}");
}
