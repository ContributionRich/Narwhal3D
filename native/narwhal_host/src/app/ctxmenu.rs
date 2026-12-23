// SPDX-License-Identifier: GPL-3.0-or-later
//! The viewport context menu (right button held) and the middle-button popup menu.
//!
//! MEASURED (help: user_interface/rhino_window): "One of the three context menus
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

impl App {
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
        self.popup_actions = Some(actions);
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The Layers row context menu on layer row `row` at `at`: ui.py
    /// `NARWHAL_MT_layer_context` (title "Layer", `LAYER_MENU` rows and separators, in
    /// the standard popup), placed by [`crate::ui::popup_fit`]. Rows today leaves to
    /// `narwhal.menu_todo` say "not implemented yet"; New Sublayer works natively.
    pub(super) fn open_layer_menu(&mut self, row: u64, at: [f64; 2]) -> Changed {
        use narwhal_ui_core::layer_popup::MenuItem as M;
        // MEASURED ui.py LAYER_MENU (None = a separator).
        let menu: [Option<(&str, Option<M>)>; 15] = [
            Some(("Select Objects", Some(M::SelectObjects))),
            Some(("Select Sublayer Objects", None)),
            Some(("Change Object Layer", Some(M::ChangeObjectLayer))),
            Some(("Copy Objects to Layer", None)),
            None,
            Some(("New Layer", Some(M::NewLayer))),
            Some(("New Sublayer", Some(M::NewSublayer))),
            Some(("Duplicate Layer", None)),
            Some(("Duplicate Layer and Objects", None)),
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
                        None => Action::Todo(label.into()),
                    });
                }
            }
        }
        self.place_popup(at, labels, actions)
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
        self.open_popup(rows(kind, last.as_deref()))
    }

    /// A stationary middle click: the recent-commands popup, most recent first.
    pub fn middle_click(&mut self) -> Changed {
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
        let r = menu_row(at, k);
        a.press_with(r[0] + 5.0, r[1] + r[3] / 2.0, false, false);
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
            labels(&a),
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
        let rows = labels(&a);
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
        a.middle_click();
        assert!(a.hud.choose_popup.is_none(), "nothing to list yet");
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Circle\n0,0,0\n2\n");
        typed(&mut a, "Line\n0,1,0\n4,1,0\n");
        a.middle_click();
        assert_eq!(labels(&a), ["Line", "Circle"]);
        pick(&mut a, "Circle");
        assert_eq!(a.runner.active_name(), Some("Circle"));
    }
}
