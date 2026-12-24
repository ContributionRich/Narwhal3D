// SPDX-License-Identifier: GPL-3.0-or-later
//! What a dropdown row DRAWS, as today's Blender-hosted menus draw it: the label without
//! the "(Not implemented)" suffix (ui.py `_todo_row`: "the grey says it"), the shortcut
//! Blender finds for the row's operator in the Window keymap, and the underlined
//! keyboard accelerator letter Blender assigns to every row of a menu.

use crate::content::MenuRow;
use narwhal_ui_core::keymap_policy::{MOD_ALT, MOD_CTRL, MOD_OSKEY, MOD_SHIFT, SHORTCUTS};

/// ui_core `toolbar_data.TODO_SUFFIX` / `menubar_resource_data.TODO_SUFFIX`.
pub const TODO_SUFFIX: &str = " (Not implemented)";

/// MEASURED ui.py `_todo_row`: an unbuilt row is greyed and drawn WITHOUT the suffix.
pub fn shown_label(label: &str) -> &str {
    label.strip_suffix(TODO_SUFFIX).unwrap_or(label)
}

/// MEASURED ui.py `NARWHAL_OT_menu_todo.execute`: an unbuilt menu row names its
/// shown label, plus `(command)` when both are set and differ ignoring case.
pub fn todo_subject(label: &str, command: &str) -> String {
    let label = shown_label(label);
    match (label.is_empty(), command.is_empty()) {
        (false, false) if !label.eq_ignore_ascii_case(command) => format!("{label} ({command})"),
        (false, _) => label.to_string(),
        (true, false) => command.to_string(),
        (true, true) => "that".to_string(),
    }
}

/// MEASURED today's menus: Blender shows, right-aligned, the Window-keymap hotkey whose
/// `narwhal.run_command` `command` property equals the row's command (File > New
/// "Ctrl N", Edit > Cut "Ctrl X", Help > Command Guide "F1"); the first binding wins
/// (Redo: "Ctrl Y"). 3D View bindings (Delete) are not shown. Blender's order of
/// modifiers is Shift Ctrl Alt OS (`WM_keymap_item_to_string`).
pub fn accel_text(command: &str) -> Option<String> {
    let s = SHORTCUTS.iter().find(|s| {
        s.keymap_name == "Window"
            && s.idname == "narwhal.run_command"
            && s.command.is_some_and(|c| c.eq_ignore_ascii_case(command))
    })?;
    let mut parts: Vec<&str> = Vec::new();
    for (bit, name) in [
        (MOD_SHIFT, "Shift"),
        (MOD_CTRL, "Ctrl"),
        (MOD_ALT, "Alt"),
        (MOD_OSKEY, "OS"),
    ] {
        if s.mods & bit != 0 {
            parts.push(name);
        }
    }
    let key = match s.key {
        "DEL" => "Delete",
        k => k,
    };
    parts.push(key);
    Some(parts.join(" "))
}

/// Blender `ui_menu_block_set_keyaccels`: one letter per row, unique in the menu. Pass 1
/// takes only the first letter of each word, pass 2 any letter; rows are visited in
/// order within each pass. Returns, per row, the BYTE index of the letter in the shown
/// label and the lowercase letter (`None` for separators and rows that got none).
pub fn key_accels(rows: &[MenuRow]) -> Vec<Option<(usize, char)>> {
    let mut out: Vec<Option<(usize, char)>> = vec![None; rows.len()];
    let mut used = 0u32;
    for pass in 0..2 {
        for (i, row) in rows.iter().enumerate() {
            if matches!(row, MenuRow::Separator) || out[i].is_some() {
                continue;
            }
            let label = shown_label(row.label()).as_bytes();
            let mut k = 0;
            while k < label.len() {
                let c = label[k].to_ascii_lowercase();
                if c.is_ascii_lowercase() && used & (1 << (c - b'a')) == 0 {
                    used |= 1 << (c - b'a');
                    out[i] = Some((k, c as char));
                    break;
                }
                if pass == 0 {
                    while k < label.len() && label[k].is_ascii_alphabetic() {
                        k += 1;
                    }
                    k += 1;
                } else {
                    k += 1;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(label: &str) -> MenuRow {
        MenuRow::Item {
            label: label.into(),
            command: None,
            enabled: true,
        }
    }

    #[test]
    fn file_menu_letters_match_today() {
        // MEASURED today's File menu (menus_click 01): N O R S v I A T - m f E w - - p ...
        let rows = [
            "New...",
            "Open...",
            "Revert (Not implemented)",
            "Save",
            "Save Small (Not implemented)",
            "Incremental Save",
            "Save As...",
            "Save as Template... (Not implemented)",
        ]
        .map(item);
        let got: Vec<Option<char>> = key_accels(&rows).iter().map(|a| a.map(|x| x.1)).collect();
        assert_eq!(
            got,
            [
                Some('n'),
                Some('o'),
                Some('r'),
                Some('s'),
                Some('v'),
                Some('i'),
                Some('a'),
                Some('t')
            ]
        );
        assert_eq!(key_accels(&rows)[4], Some((2, 'v')));
    }

    #[test]
    fn shortcuts_read_like_blender() {
        assert_eq!(accel_text("new").as_deref(), Some("Ctrl N"));
        assert_eq!(accel_text("exit").as_deref(), Some("Ctrl Q"));
        assert_eq!(accel_text("help").as_deref(), Some("F1"));
        assert_eq!(accel_text("redo").as_deref(), Some("Ctrl Y"));
        assert_eq!(accel_text("delete"), None, "3D View binding");
        assert_eq!(shown_label("Revert (Not implemented)"), "Revert");
    }

    /// MEASURED ui.py NARWHAL_OT_menu_todo: "Create and Convert Meshes (mesh) is not
    /// implemented yet"; the command is dropped when it equals the label ignoring case.
    #[test]
    fn todo_subject_names_label_and_differing_command() {
        assert_eq!(
            todo_subject("Create and Convert Meshes (Not implemented)", "mesh"),
            "Create and Convert Meshes (mesh)"
        );
        assert_eq!(todo_subject("Revert (Not implemented)", "revert"), "Revert");
        assert_eq!(todo_subject("Notes (Not implemented)", ""), "Notes");
        assert_eq!(todo_subject("", "notes"), "notes");
    }
}
