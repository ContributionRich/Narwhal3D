// SPDX-License-Identifier: GPL-3.0-or-later
//! The viewport context menu (right button held) and the middle-button popup menu.
//!
//! MEASURED (help: user interface, main window): "One of the three context menus
//! appears when you click, hold, and release the right mouse button in a viewport" --
//! the Viewport menu with nothing selected, the Object menu with objects selected, the
//! Control Point menu with control points selected. The rows and their order are the
//! ones the Blender host measured from the reference application (narwhal3d/navigate.py
//! `context_menu_items`): Repeat/Enter, the user block, Cut/Copy/Paste, the menu's own
//! rows. The popup has no separator rows (OURS). A row runs exactly as if its command
//! were typed, so a command the host lacks reports "not implemented" by name.
//!
//! MEASURED (help: options/mouse, "Middle mouse button"): the popup menu "pops up two-part
//! menu at the cursor location. You can list your favorite commands in the top section.
//! The bottom section is the list of most recent commands used." No favourites are
//! configured in the native host yet (OURS), so only the recent section shows.
use super::{App, Changed};
use narwhal_ui_core::routing::Key;

/// What a popup row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Action {
    /// Enter: accept the running command's step, or repeat the last command.
    Repeat,
    /// "Add items to this menu..." (Options > Context Menus): not in the native host yet.
    Customise,
    /// Run this command line as if typed.
    Run(String),
    /// Gumball menu row k.
    Gumball(usize),
    /// Status bar Units menu: this unit.
    StatusUnits(String),
    /// Status bar Absolute Tolerance menu: this value (`.12g`).
    StatusTolerance(String),
    /// Status bar Absolute Tolerance menu: Custom… (today: a value dialog).
    StatusToleranceCustom,
    /// A disabled label row (status pane right-click): choosing it does nothing.
    Disabled,
    /// A Layers-panel context-menu entry on layer row `.0`.
    Layer(u64, narwhal_ui_core::layer_popup::MenuItem),
    /// Layers-panel Match Properties on row `.0`: choose the layer to match.
    LayerMatchFrom(u64),
    /// Match layer row `.0`'s properties to layer row `.1`'s.
    LayerMatch(u64, u64),
    /// ChangeLayer's layer list: answer its prompt with this layer path.
    ChangeLayerTo(String),
    /// A row today shows but does not implement (ui.py `narwhal.menu_todo`):
    /// logs "<label> is not implemented yet".
    Todo(String),
}

/// The three context menus (MEASURED names).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Menu {
    Viewport,
    Object,
    ControlPoint,
}

fn run(label: &str, command: &str) -> (String, Action) {
    (label.into(), Action::Run(command.into()))
}

/// The rows of `menu` (labels without accelerator marks). `last` fills the first row.
pub(super) fn rows(menu: Menu, last: Option<&str>) -> Vec<(String, Action)> {
    let head = match last {
        Some(l) => format!("Repeat {l}"),
        None => "Enter".into(),
    };
    let mut out = vec![(head, Action::Repeat)];
    if menu == Menu::ControlPoint {
        out.push(run("Select connected points", "SelConnected"));
    }
    out.push(("Add items to this menu...".into(), Action::Customise));
    out.extend([
        run("Cut", "Cut"),
        run("Copy", "CopyToClipboard"),
        run("Paste", "Paste"),
    ]);
    out.extend(match menu {
        Menu::Viewport => vec![
            run("Show Selected Objects", "ShowSelected"),
            run("Unlock Selected Objects", "UnlockSelected"),
            run("Show Hidden Points", "ShowPt"),
            run("Points Off", "PointsOff"),
        ],
        Menu::Object => vec![
            run("Hide Objects", "Hide"),
            run("Lock Objects", "Lock"),
            run("Control Points On", "PointsOn"),
            run("Object Properties", "Properties"),
            run("Object Information", "What"),
            run("Object Material", "MaterialEditor"),
        ],
        Menu::ControlPoint => vec![
            run("Hide Selected Points", "HidePt"),
            run("Points Off", "PointsOff"),
        ],
    });
    out
}

/// MEASURED ui.py `NARWHAL_MT_context_*` bl_label: the menu's title row.
fn title(menu: Menu) -> &'static str {
    match menu {
        Menu::Viewport => "Viewport",
        Menu::Object => "Object",
        Menu::ControlPoint => "Control Point",
    }
}

/// Blender's key text for a keymap key and ui_core MOD_* bits ("Ctrl X", "F11").
fn key_text(key: &str, mods: u32) -> String {
    use narwhal_ui_core::keymap_policy::{MOD_ALT, MOD_CTRL, MOD_SHIFT};
    let mut out = String::new();
    for (bit, name) in [
        (MOD_SHIFT, "Shift "),
        (MOD_CTRL, "Ctrl "),
        (MOD_ALT, "Alt "),
    ] {
        if mods & bit != 0 {
            out.push_str(name);
        }
    }
    out.push_str(match key {
        "SPACE" => "Space Bar",
        "DEL" => "Delete",
        k => k,
    });
    out
}

/// The shortcut Blender shows beside a row: the application keymap's binding of the
/// same operator and command (`keymap_policy::SHORTCUTS`). MEASURED today's Viewport
/// menu: Enter "Space Bar", Cut "Ctrl X", Copy "Ctrl C", Paste "Ctrl V", Points Off
/// "F11".
fn shortcut_of(action: &Action) -> String {
    use narwhal_ui_core::keymap_policy::SHORTCUTS;
    match action {
        Action::Repeat => "Space Bar".into(),
        Action::Run(cmd) => SHORTCUTS
            .iter()
            .find(|s| s.idname == "narwhal.run_command" && s.command == Some(cmd.as_str()))
            .map(|s| key_text(s.key, s.mods))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// The operator description Blender shows as a row's tooltip (MEASURED ui.py:
/// `narwhal.repeat_last` bl_description; `narwhal.menu_todo` bl_description).
fn tip_of(action: &Action) -> Option<String> {
    match action {
        Action::Repeat => Some("Repeat the last Narwhal 3D command".into()),
        Action::Customise => Some("This Narwhal 3D command is not implemented yet".into()),
        _ => None,
    }
}

/// Today's whole context menu (navigate.py `context_menu_items` drawn by
/// `_draw_context_menu`): the title, then Repeat/Enter, separator, the user block,
/// separator, Cut/Copy/Paste, separator, the menu's own rows (the Object menu has a
/// separator before Object Properties). Rows, actions, shortcuts, tooltips.
pub(super) fn menu(
    menu: Menu,
    last: Option<&str>,
) -> (Vec<String>, Vec<Action>, crate::ui::MenuLook) {
    let plain = rows(menu, last);
    let mut labels = vec![format!("{}{}", crate::ui::POPUP_HEADER, title(menu))];
    let mut actions = vec![Action::Disabled];
    let sep = |labels: &mut Vec<String>, actions: &mut Vec<Action>| {
        labels.push(crate::ui::POPUP_SEPARATOR.into());
        actions.push(Action::Disabled);
    };
    // Blender draws a separator under a menu's title.
    sep(&mut labels, &mut actions);
    for (label, action) in plain {
        let before = matches!(&action, Action::Run(c) if c == "Cut"
            || c == "ShowSelected" || c == "Hide" || c == "HidePt" || c == "Properties")
            || (action == Action::Customise && menu != Menu::ControlPoint)
            || matches!(&action, Action::Run(c) if c == "SelConnected");
        if before {
            sep(&mut labels, &mut actions);
        }
        labels.push(label);
        actions.push(action);
    }
    let look = crate::ui::MenuLook {
        pane: None,
        shortcuts: actions.iter().map(shortcut_of).collect(),
        tips: actions.iter().map(tip_of).collect(),
    };
    (labels, actions, look)
}

impl App {
    /// Opens a Blender-look menu at the pointer the way today's Blender places one
    /// ([`crate::ui::menu_fit`]).
    pub(super) fn open_menu(
        &mut self,
        labels: Vec<String>,
        actions: Vec<Action>,
        mut look: crate::ui::MenuLook,
    ) -> Changed {
        // The user's keymap, when there is one, says which keys a row has.
        if let Some(keys) = &self.hud.chrome_state.accels {
            for (action, shown) in actions.iter().zip(&mut look.shortcuts) {
                if let Action::Run(command) = action {
                    let own = keys.get(&command.to_ascii_lowercase());
                    *shown = own.cloned().unwrap_or_default();
                }
            }
        }
        let at = self.cursor.map_or([0.0, 0.0], |(x, y)| [x, y]);
        let s = self.hud.chrome_state.scale;
        let at = crate::ui::menu_fit(at, &labels, self.width, self.height, s, &look);
        self.hud.choose_popup = Some((at, labels));
        self.hud.choose_menu = Some((at, look));
        self.popup_actions = Some(actions);
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// A Blender-look menu row's tooltip: shown once the pointer has rested on the row
    /// for Blender's tooltip delay (`U.tooltip_delay` 0.5 s), gone when it leaves.
    /// Redraws when the tooltip appears or goes.
    pub fn menu_tip_tick(&mut self, now: std::time::Instant) -> Changed {
        const DELAY_S: f64 = 0.5;
        let hover = if self.hud.menu_look().is_some() {
            self.cursor.and_then(|(x, y)| self.hud.choose_row_at(x, y))
        } else {
            None
        };
        let had = self.hud.menu_tip.is_some();
        let Some(k) = hover else {
            self.hud.menu_tip_since = None;
            self.hud.menu_tip = None;
            return Changed {
                redraw: had,
                ..Default::default()
            };
        };
        match self.hud.menu_tip_since {
            Some((row, _)) if row == k => {}
            _ => {
                self.hud.menu_tip_since = Some((k, now));
                self.hud.menu_tip = None;
                return Changed {
                    redraw: had,
                    ..Default::default()
                };
            }
        }
        let since = self.hud.menu_tip_since.map_or(now, |(_, t)| t);
        if had || now.duration_since(since).as_secs_f64() < DELAY_S {
            return Changed::default();
        }
        let tip = self
            .hud
            .menu_look()
            .and_then(|m| m.tips.get(k).cloned().flatten());
        let x = self.cursor.map_or(0.0, |c| c.0);
        self.hud.menu_tip = tip.map(|t| (k, t, x));
        Changed {
            redraw: self.hud.menu_tip.is_some(),
            ..Default::default()
        }
    }

    /// Which context menu the selection raises (control points win over objects: an
    /// object with its points on is still selected).
    pub(super) fn context_menu_kind(&self) -> Menu {
        if !self.sel_points.is_empty() {
            Menu::ControlPoint
        } else if !self.scene.selected.is_empty() {
            Menu::Object
        } else {
            Menu::Viewport
        }
    }

    pub(super) fn open_popup(&mut self, rows: Vec<(String, Action)>) -> Changed {
        let at = self.cursor.map_or([0.0, 0.0], |(x, y)| [x, y]);
        let (labels, actions): (Vec<String>, Vec<Action>) = rows.into_iter().unzip();
        self.place_popup(at, labels, actions)
    }

    /// Opens `labels` as the choose popup at `at` through [`crate::ui::popup_fit`]
    /// (inside the window, upward near the bottom), `actions` row for row.
    pub(super) fn place_popup(
        &mut self,
        at: [f64; 2],
        labels: Vec<String>,
        actions: Vec<Action>,
    ) -> Changed {
        let s = self.hud.chrome_state.scale;
        let at = crate::ui::popup_fit(at, &labels, self.width, self.height, s);
        self.hud.choose_popup = Some((at, labels));
        self.hud.choose_menu = None;
        self.popup_actions = Some(actions);
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The Layers row context menu on layer row `row` at `at`: ui.py
    /// `NARWHAL_MT_layer_context` (title "Layer", `LAYER_MENU` rows and separators, in
    /// the standard popup), placed by [`crate::ui::popup_fit`]. Every row works natively;
    /// Match Properties asks for the layer to match (documented "Select a layer to match").
    pub(super) fn open_layer_menu(&mut self, row: u64, at: [f64; 2]) -> Changed {
        use narwhal_ui_core::layer_popup::MenuItem as M;
        // MEASURED ui.py LAYER_MENU (None = a separator).
        let menu: [Option<(&str, Option<M>)>; 15] = [
            Some(("Select Objects", Some(M::SelectObjects))),
            Some(("Select Sublayer Objects", Some(M::SelectSublayerObjects))),
            Some(("Change Object Layer", Some(M::ChangeObjectLayer))),
            Some(("Copy Objects to Layer", Some(M::CopyObjectsToLayer))),
            None,
            Some(("New Layer", Some(M::NewLayer))),
            Some(("New Sublayer", Some(M::NewSublayer))),
            Some(("Duplicate Layer", Some(M::DuplicateLayer))),
            Some((
                "Duplicate Layer and Objects",
                Some(M::DuplicateLayerAndObjects),
            )),
            None,
            Some(("One Layer On", Some(M::OneLayerOn))),
            Some(("Match Properties", None)),
            None,
            Some(("Delete", Some(M::Delete))),
            Some(("Rename", Some(M::Rename))),
        ];
        let mut labels = vec![format!("{}Layer", crate::ui::POPUP_HEADER)];
        let mut actions = vec![Action::Disabled];
        for m in menu {
            match m {
                None => {
                    labels.push(crate::ui::POPUP_SEPARATOR.into());
                    actions.push(Action::Disabled);
                }
                Some((label, item)) => {
                    labels.push(label.into());
                    actions.push(match item {
                        Some(i) => Action::Layer(row, i),
                        None => Action::LayerMatchFrom(row),
                    });
                }
            }
        }
        self.place_popup(at, labels, actions)
    }

    /// Layers-panel Match Properties: the other layers, by name, under the title
    /// "Layer to match"; choosing one runs [`Self::match_layer_properties`].
    pub(super) fn open_layer_match_menu(&mut self, row: u64, at: [f64; 2]) -> Changed {
        let names: Vec<String> = match self.history.authority.as_ref() {
            Some(a) => a.doc.layers().iter().map(|l| l.name.clone()).collect(),
            None => Vec::new(),
        };
        let mut labels = vec![format!("{}Layer to match", crate::ui::POPUP_HEADER)];
        let mut actions = vec![Action::Disabled];
        for (k, n) in names.into_iter().enumerate() {
            let from = k as u64 + 1;
            if from != row {
                labels.push(n);
                actions.push(Action::LayerMatch(row, from));
            }
        }
        if actions.len() == 1 {
            self.hud
                .cmd
                .message("Match Properties: there is no other layer to match");
            self.sync();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        self.place_popup(at, labels, actions)
    }

    /// ChangeLayer's layer list (help: the command picks the layer from a list; OURS:
    /// the standard choose popup, every layer by full path in document order, under the
    /// title "Layer for the objects"). Typing instead closes it and answers by name.
    pub(super) fn open_change_layer_popup(&mut self) -> Changed {
        let paths: Vec<String> = match self.history.authority.as_ref() {
            Some(a) => a
                .doc
                .layers()
                .iter()
                .filter_map(|l| a.doc.layer_full_path(l.id))
                .collect(),
            None => Vec::new(),
        };
        let mut labels = vec![format!("{}Layer for the objects", crate::ui::POPUP_HEADER)];
        let mut actions = vec![Action::Disabled];
        for p in paths {
            labels.push(p.clone());
            actions.push(Action::ChangeLayerTo(p));
        }
        let at = self.cursor.map_or([0.0, 0.0], |(x, y)| [x, y]);
        self.place_popup(at, labels, actions)
    }

    /// Is the open popup the ChangeLayer list (typing passes through to the prompt)?
    pub(super) fn popup_passes_typing(&self) -> bool {
        self.popup_actions
            .as_ref()
            .is_some_and(|a| a.iter().any(|x| matches!(x, Action::ChangeLayerTo(_))))
    }

    /// A right click held for the context-menu delay: the menu for the selection.
    pub fn context_menu(&mut self) -> Changed {
        if let Some(c) = self.status_gumball_menu() {
            return c;
        }
        // MEASURED today (edge-hunt ctx_edges/03): a held right button on a viewport
        // title opens that view's title menu, not the Viewport context menu.
        if let Some((x, y)) = self.cursor {
            if let Some(c) = self.title_menu(x, y) {
                self.sync();
                return c;
            }
        }
        let kind = self.context_menu_kind();
        let last = self.hud.cmd.last_command().map(str::to_string);
        let (labels, actions, look) = menu(kind, last.as_deref());
        self.open_menu(labels, actions, look)
    }

    /// A stationary middle click. MEASURED today's `NARWHAL_OT_navigate_mmb`: in the
    /// default "Manipulate view" mode a click is a pan that did not move -- nothing
    /// happens (no popup, no message). The recent-commands popup is the other MMB
    /// mode ([`Self::recent_commands_popup`]), not the default.
    pub fn middle_click(&mut self) -> Changed {
        Changed::default()
    }

    /// The recent-commands popup (the "popup menu" MMB mode), most recent first.
    pub fn recent_commands_popup(&mut self) -> Changed {
        let recent = self.hud.cmd.recent().to_vec();
        if recent.is_empty() {
            self.hud.cmd.message("No recent commands yet");
            self.sync();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        self.open_popup(
            recent
                .into_iter()
                .map(|c| (c.clone(), Action::Run(c)))
                .collect(),
        )
    }

    /// Runs popup row `row`.
    pub(super) fn popup_pick(&mut self, actions: Vec<Action>, row: usize) -> Changed {
        match actions.into_iter().nth(row) {
            Some(Action::Repeat) => self.key(Key::Ret, 0, ""),
            Some(Action::Customise) => {
                // Today's app: narwhal.menu_todo(label, command="OptionsPage").
                self.hud
                    .cmd
                    .message("Add items to this menu... (OptionsPage) is not implemented yet");
                self.sync();
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Some(Action::Run(line)) => {
                if let Some(what) = self.busy() {
                    self.hud
                        .cmd
                        .message(format!("{line}: finish or cancel {what} first (Esc)"));
                    self.sync();
                    return Changed {
                        redraw: true,
                        ..Default::default()
                    };
                }
                self.hud.cmd.clear();
                self.hud.cmd.paste(&line);
                self.key(Key::Ret, 0, "")
            }
            Some(Action::Gumball(k)) => self.gumball_menu_pick(k),
            Some(Action::StatusUnits(u)) => {
                self.close_popups();
                self.status_units_pick(&u)
            }
            Some(Action::StatusTolerance(v)) => {
                self.close_popups();
                self.status_tolerance_pick(&v)
            }
            Some(Action::Layer(row, item)) => {
                self.close_popups();
                self.layer_menu(row, item)
            }
            Some(Action::LayerMatchFrom(row)) => {
                let at = self.hud.choose_popup.as_ref().map(|p| p.0);
                self.close_popups();
                self.open_layer_match_menu(row, at.unwrap_or_else(|| self.popup_at(None)))
            }
            Some(Action::LayerMatch(row, from)) => {
                self.close_popups();
                self.match_layer_properties(row, from)
            }
            Some(Action::ChangeLayerTo(path)) => {
                self.close_popups();
                self.hud.cmd.clear();
                self.hud.cmd.paste(&path);
                self.key(Key::Ret, 0, "")
            }
            Some(Action::Todo(label)) => {
                self.close_popups();
                self.hud
                    .cmd
                    .message(format!("{label} is not implemented yet"));
                self.sync();
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Some(Action::Disabled) => Changed {
                redraw: true,
                ..Default::default()
            },
            Some(Action::StatusToleranceCustom) => {
                self.close_popups();
                self.status_tolerance_custom()
            }
            None => Changed {
                redraw: true,
                ..Default::default()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;
    use narwhal_ui_core::layer_popup::menu_row;

    fn labels(a: &App) -> Vec<String> {
        a.hud.choose_popup.clone().expect("a popup").1
    }

    fn pick(a: &mut App, label: &str) {
        let (at, rows) = a.hud.choose_popup.clone().expect("a popup");
        let k = rows.iter().position(|r| r == label).expect(label);
        let r = match a.hud.choose_layout() {
            Some((_, boxes, _)) => boxes[k],
            None => menu_row(at, k),
        };
        a.press_with(r[0] + 5.0, r[1] + r[3] / 2.0, false, false);
    }

    /// Labels without the title and separators.
    fn items(a: &App) -> Vec<String> {
        labels(a)
            .into_iter()
            .filter(|l| l != crate::ui::POPUP_SEPARATOR && !l.starts_with(crate::ui::POPUP_HEADER))
            .collect()
    }

    fn line() -> App {
        let mut a = four_views();
        a.scene.active = 0;
        a.hud.toggle("gumball");
        a.cursor(300.0, 200.0);
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a
    }

    /// The menu follows the selection (MEASURED kinds and rows); its rows run their
    /// commands as typed: Object > Hide Objects hides, Viewport > Repeat repeats.
    #[test]
    fn context_menu_rows_follow_the_selection_and_run_their_commands() {
        let mut a = line();
        a.scene.selected.clear();
        a.sync();
        a.context_menu();
        assert_eq!(
            items(&a),
            [
                "Repeat Line",
                "Add items to this menu...",
                "Cut",
                "Copy",
                "Paste",
                "Show Selected Objects",
                "Unlock Selected Objects",
                "Show Hidden Points",
                "Points Off"
            ]
        );
        // A click outside closes it and runs nothing.
        a.press_with(5.0, 5.0, false, false);
        assert!(a.hud.choose_popup.is_none() && a.popup_actions.is_none());
        a.scene.selected = vec![0];
        a.sync();
        a.context_menu();
        let rows = items(&a);
        assert_eq!(
            rows[5..],
            [
                "Hide Objects",
                "Lock Objects",
                "Control Points On",
                "Object Properties",
                "Object Information",
                "Object Material"
            ]
        );
        assert_eq!(a.context_menu_kind(), Menu::Object);
        pick(&mut a, "Hide Objects");
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(a.hud.cmd.last_command(), Some("Hide"));
        assert!(a.scene.doc.objects.is_empty(), "hidden: not drawn");
        // Customise is reported, not faked.
        a.context_menu();
        pick(&mut a, "Add items to this menu...");
        let t = a.hud.cmd.transcript().last().unwrap();
        assert_eq!(
            t,
            "Add items to this menu... (OptionsPage) is not implemented yet"
        );
        assert!(a.hud.choose_popup.is_none(), "the menu closed");
        // Control points selected: the Control Point menu.
        a.sel_points = vec![Default::default()];
        assert_eq!(a.context_menu_kind(), Menu::ControlPoint);
        assert_eq!(rows_of(Menu::ControlPoint)[1], "Select connected points");
    }

    /// MEASURED today (ctx_edges pairs, ui.py `NARWHAL_MT_context_*`): the menu is a
    /// Blender menu titled with its kind, separators between Repeat, the user block,
    /// the clipboard rows and the menu's own rows, and the keymap's shortcuts at the
    /// right; placed with the pointer at 0.8 of its width on the first item's middle.
    #[test]
    fn context_menu_has_todays_title_separators_shortcuts_and_placement() {
        use crate::ui::{POPUP_HEADER as H, POPUP_SEPARATOR as S};
        let (labels, _, look) = menu(Menu::Viewport, None);
        let want: Vec<String> = [
            &format!("{H}Viewport") as &str,
            S,
            "Enter",
            S,
            "Add items to this menu...",
            S,
            "Cut",
            "Copy",
            "Paste",
            S,
            "Show Selected Objects",
            "Unlock Selected Objects",
            "Show Hidden Points",
            "Points Off",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(labels, want);
        let sc: Vec<(&str, &str)> = labels
            .iter()
            .zip(&look.shortcuts)
            .filter(|(_, s)| !s.is_empty())
            .map(|(l, s)| (l.as_str(), s.as_str()))
            .collect();
        assert_eq!(
            sc,
            [
                ("Enter", "Space Bar"),
                ("Cut", "Ctrl X"),
                ("Copy", "Ctrl C"),
                ("Paste", "Ctrl V"),
                ("Points Off", "F11")
            ]
        );
        assert_eq!(
            look.tips[2].as_deref(),
            Some("Repeat the last Narwhal 3D command")
        );
        let (labels, _, _) = menu(Menu::Object, Some("Line"));
        assert_eq!(labels[0], format!("{H}Object"));
        let k = labels
            .iter()
            .position(|l| l == "Object Properties")
            .unwrap();
        assert_eq!(labels[k - 1], S, "a separator before Object Properties");
        let (labels, _, _) = menu(Menu::ControlPoint, None);
        assert_eq!(labels[0], format!("{H}Control Point"));
        assert_eq!(labels[1..4], [S, "Enter", S].map(String::from));
        assert_eq!(
            labels[4..6],
            ["Select connected points", "Add items to this menu..."]
        );

        // Today at 2560x1348 / 1.3, pointer (2177, 497) on the Perspective pane's right
        // edge: frame x 1993, top 447, ~228 wide, 297 tall -- it may cross the pane's
        // edge, never the window's (/01: pushed up 13 px above the bottom).
        let mut a = super::super::tests::four_views();
        a.width = 2560;
        a.enable_chrome().unwrap();
        a.resize(2560, 1348);
        a.hud.follow_interface_scale = false;
        a.hud.chrome_state.scale = 1.3;
        a.cursor = Some((2177.0, 497.0));
        a.scene.selected.clear();
        let (labels, actions, look) = menu(Menu::Viewport, None);
        a.open_menu(labels, actions, look);
        let (f, boxes, _) = a.hud.choose_layout().unwrap();
        assert!((f[3] - 297.0).abs() <= 2.0, "{f:?}");
        assert!((f[2] - 228.0).abs() <= 12.0, "{f:?}");
        assert!((f[1] - 447.0).abs() <= 3.0, "{f:?}");
        assert!((f[0] + 0.8 * f[2] - 2177.0).abs() <= 1.0, "{f:?}");
        let enter = boxes[2];
        assert!(
            enter[1] <= 497.0 && 497.0 < enter[1] + enter[3],
            "pointer on Enter"
        );
        a.close_popups();
        a.cursor = Some((2162.0, 1249.0));
        let (labels, actions, look) = menu(Menu::Viewport, None);
        a.open_menu(labels, actions, look);
        let (f, _, _) = a.hud.choose_layout().unwrap();
        assert!((f[1] + f[3] - 1335.0).abs() <= 2.0, "{f:?}");
    }

    /// MEASURED today (ctx_edges/05): resting on Enter shows "Repeat the last Narwhal 3D
    /// command" below the row after Blender's delay; leaving the row drops it.
    #[test]
    fn context_menu_row_tooltip_after_the_delay() {
        let mut a = super::super::tests::four_views();
        a.cursor = Some((300.0, 200.0));
        let (labels, actions, look) = menu(Menu::Viewport, None);
        a.open_menu(labels, actions, look);
        let (_, boxes, _) = a.hud.choose_layout().unwrap();
        let q = boxes[2];
        a.cursor = Some((q[0] + 40.0, q[1] + q[3] / 2.0));
        let t0 = std::time::Instant::now();
        a.menu_tip_tick(t0);
        a.menu_tip_tick(t0 + std::time::Duration::from_millis(300));
        assert!(a.hud.menu_tip.is_none(), "not before the delay");
        let c = a.menu_tip_tick(t0 + std::time::Duration::from_millis(600));
        assert!(c.redraw);
        let tip = a.hud.menu_tip.clone().expect("the tooltip");
        assert_eq!(
            (tip.0, tip.1.as_str()),
            (2, "Repeat the last Narwhal 3D command")
        );
        // Another row with no description: the tooltip goes.
        let q = boxes[6];
        a.cursor = Some((q[0] + 40.0, q[1] + q[3] / 2.0));
        let c = a.menu_tip_tick(t0 + std::time::Duration::from_millis(700));
        assert!(c.redraw && a.hud.menu_tip.is_none());
        a.menu_tip_tick(t0 + std::time::Duration::from_millis(1500));
        assert!(a.hud.menu_tip.is_none(), "Cut has no tooltip");
    }

    /// MEASURED today (run9 rmb_hold_edges 03, ctx_edges 05): a menu that opens under
    /// the pointer does not highlight the row there until the pointer moves.
    #[test]
    fn the_row_under_the_pointer_lights_only_after_a_move() {
        let mut a = super::super::tests::four_views();
        a.cursor(300.0, 200.0);
        let (labels, actions, look) = menu(Menu::Viewport, None);
        a.open_menu(labels, actions, look);
        let (_, boxes, _) = a.hud.choose_layout().unwrap();
        let q = boxes[2];
        let p = (q[0] + 40.0, q[1] + q[3] / 2.0);
        // Opening records where the pointer rested; simulate it resting on row 2.
        assert_eq!(a.popup_still, Some(Some((300.0, 200.0))));
        a.cursor = Some(p);
        a.popup_still = Some(Some(p));
        a.sync();
        assert_eq!(
            a.hud.marks.choose_hover, None,
            "no row lit before the pointer moves"
        );
        assert_eq!(
            a.hud.marks.choose_still,
            Some(2),
            "drawn in the grey resting look"
        );
        a.cursor(p.0 + 2.0, p.1);
        a.sync();
        assert_eq!(a.hud.marks.choose_hover, Some(2), "lit once it moves");
        assert_eq!(a.hud.marks.choose_still, None);
    }

    fn rows_of(m: Menu) -> Vec<String> {
        rows(m, None).into_iter().map(|r| r.0).collect()
    }

    /// The middle-button popup lists recent commands, most recent first and each once;
    /// picking one runs it.
    #[test]
    fn middle_button_popup_runs_a_recent_command() {
        let mut a = four_views();
        a.scene.active = 0;
        a.cursor(300.0, 200.0);
        // A fresh command line has nothing to list: no popup, a message.
        a.hud.cmd = crate::cmdline::CommandLine::new();
        a.recent_commands_popup();
        assert!(a.hud.choose_popup.is_none(), "nothing to list yet");
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Circle\n0,0,0\n2\n");
        typed(&mut a, "Line\n0,1,0\n4,1,0\n");
        // Edge hunt mouse #2: a plain middle click (default mode) does nothing.
        let said = a.hud.cmd.transcript().len();
        assert_eq!(a.middle_click(), Changed::default());
        assert!(a.hud.choose_popup.is_none(), "no popup by default");
        assert_eq!(a.hud.cmd.transcript().len(), said, "no message");
        a.recent_commands_popup();
        assert_eq!(labels(&a), ["Line", "Circle"]);
        pick(&mut a, "Circle");
        assert_eq!(a.runner.active_name(), Some("Circle"));
    }

    /// ChangeLayer opens the layer list beside its typed prompt: choosing a row moves
    /// the selection there as ONE Undo record; typing a name instead closes the list and
    /// answers by name.
    #[test]
    fn change_layer_lists_the_layers_and_a_row_answers() {
        let mut a = four_views();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        a.ensure_authority().unwrap();
        let au = a.history.authority.as_mut().unwrap();
        let other = au.new_layer(narwhal_host_document::Id::NIL).unwrap();
        let name = au.doc.layer(other).unwrap().name.clone();
        fn doc(a: &App) -> &narwhal_host_document::Document {
            &a.history.authority.as_ref().unwrap().doc
        }
        let id = doc(&a).object_ids()[0];
        let home = doc(&a).object(id).unwrap().attributes.layer;
        let home_name = doc(&a).layer_full_path(home).unwrap();
        a.after_layer_edit(Ok(String::new()));
        typed(&mut a, "SelAll\n");
        let n = doc(&a).undo_count();
        typed(&mut a, "ChangeLayer\n");
        assert_eq!(items(&a), [home_name.clone(), name.clone()]);
        pick(&mut a, &name);
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(doc(&a).object(id).unwrap().attributes.layer, other);
        assert_eq!(doc(&a).undo_count(), n + 1);
        // Typing closes the list and the typed path answers.
        typed(&mut a, "SelAll\nChangeLayer\n");
        assert!(a.hud.choose_popup.is_some());
        typed(&mut a, &format!("{home_name}\n"));
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(doc(&a).object(id).unwrap().attributes.layer, home);
    }
}
