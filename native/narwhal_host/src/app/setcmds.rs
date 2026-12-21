// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-viewport Grid settings (#1303): Grid and SnapSize.
//!
//! Ported from `narwhal3d/commands.py` (`GridCmd`, `SnapSizeCmd`): the same options,
//! validation (ui_core `grid_settings`, the code today's store calls) and report lines.
//! Each pane owns one [`GridSettings`] ([`crate::View::grid`]); its minor spacing, line
//! count, major interval and axes reach that pane's drawn grid, and the active pane's
//! snap spacing is the grid-snap step.
//!
//! * `Grid` -- option-only: naming it shows the active pane's values and changes nothing;
//!   options are set on the command line (invalid input keeps the previous valid value
//!   and says why), Enter applies to the active pane or, with `ApplyTo=all`, every pane.
//!   A change is ONE step of the document history (OURS: reserved document text, one
//!   value per pane slot); no change records nothing.
//! * `SnapSize` -- `Snap size <current> ( ApplyTo=ActiveViewport ):`; Enter keeps the
//!   shown value. As today, it is not an Undo step.
//!
//! * `GumballAlignment` -- `Gumball alignment <current> ( CPlane  Object  World  View
//!   Cycle ):` (`GumballAlignmentCmd`); Enter keeps the alignment. Object takes the
//!   selected object's frame as the Gumball menu's Align to Object does, and is refused
//!   by name (alignment unchanged) when the selection has none. Not an Undo step.
//!
//! OURS: the report names panes by their title (`viewports: Top, Front`) where today's
//! app printed its internal pane keys; the Grid prompt's base text "Grid settings".
use super::{App, Changed};
use narwhal_command_core::protocol::{
    Arg, Context, Descriptor, Next, OptionKind, OptionSpec, Protocol, StepKind, Value,
};
use narwhal_command_core::text::{format_g, format_num};
use narwhal_ui_core::grid_settings::{ApplyTo, GridSettings};
use std::sync::Arc;

pub(super) enum Running {
    Align,
    Grid {
        proto: Protocol,
        valid: GridSettings,
    },
    SnapSize {
        proto: Protocol,
        shown: f64,
    },
}

#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    vec!["Grid", "SnapSize", "GumballAlignment"]
}

use super::gumball_menu::Align;

fn align_name(a: Align) -> &'static str {
    match a {
        Align::CPlane => "CPlane",
        Align::World => "World",
        Align::View => "View",
        Align::Object => "Object",
    }
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

fn descriptor(name: &str, steps: Vec<(String, StepKind)>, options: Vec<OptionSpec>) -> Protocol {
    Protocol::new(Arc::new(Descriptor {
        name: name.into(),
        steps,
        variable_points: false,
        options,
        preselect_names: 0,
        cancel_on_empty_set: false,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    }))
}

fn opt(name: &str, kind: OptionKind, default: Value) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind,
        default: Some(default),
    }
}

const GRID_BASE: &str = "Grid settings";

fn grid_protocol(g: &GridSettings) -> Protocol {
    let n = |name, v: f64| opt(name, OptionKind::NumberValue, Value::Number(v));
    let t = |name, v: bool| opt(name, OptionKind::Toggle, Value::Bool(v));
    descriptor(
        "Grid",
        vec![(format!("{GRID_BASE}:"), StepKind::Text)],
        vec![
            n("SnapSpacing", g.snap_spacing),
            n("MinorLineSpacing", g.minor_spacing),
            n("MajorLineInterval", g.major_interval as f64),
            n("GridLineCount", g.grid_line_count as f64),
            t("ShowGrid", g.show_grid),
            t("ShowGridAxes", g.show_grid_axes),
            t("ShowWorldAxes", g.show_world_axes),
            opt(
                "ApplyTo",
                OptionKind::Enum(vec!["active".into(), "all".into()]),
                Value::Text(g.apply_to.as_str().into()),
            ),
        ],
    )
}

/// `GridCmd._candidate`: the option values as validated settings.
fn grid_candidate(p: &Protocol) -> Result<GridSettings, String> {
    let num = |name: &str| match p.option_value(name) {
        Some(Value::Number(v)) => *v,
        _ => f64::NAN,
    };
    let yes = |name: &str| matches!(p.option_value(name), Some(Value::Bool(true)));
    let count = |name: &str, label: &str| {
        let v = num(name);
        if v.is_finite() && v.fract() == 0.0 && v >= 1.0 {
            Ok(v as u64)
        } else {
            Err(format!("{label} must be a positive integer"))
        }
    };
    let apply_to = match p.option_value("ApplyTo") {
        Some(Value::Text(t)) => ApplyTo::parse(t).map_err(|e| e.message().to_string())?,
        _ => ApplyTo::Active,
    };
    GridSettings::new(
        num("SnapSpacing"),
        num("MinorLineSpacing"),
        count("MajorLineInterval", "major_interval")?,
        count("GridLineCount", "grid_line_count")?,
        yes("ShowGrid"),
        yes("ShowGridAxes"),
        yes("ShowWorldAxes"),
        apply_to,
    )
    .map_err(|e| e.message().to_string())
}

fn set_grid_options(p: &mut Protocol, g: &GridSettings) {
    p.set_option_value("SnapSpacing", Value::Number(g.snap_spacing));
    p.set_option_value("MinorLineSpacing", Value::Number(g.minor_spacing));
    p.set_option_value("MajorLineInterval", Value::Number(g.major_interval as f64));
    p.set_option_value("GridLineCount", Value::Number(g.grid_line_count as f64));
    p.set_option_value("ShowGrid", Value::Bool(g.show_grid));
    p.set_option_value("ShowGridAxes", Value::Bool(g.show_grid_axes));
    p.set_option_value("ShowWorldAxes", Value::Bool(g.show_world_axes));
    p.set_option_value("ApplyTo", Value::Text(g.apply_to.as_str().into()));
}

impl App {
    /// Every pane's settings as the stored JSON array.
    fn grids_json(grids: &[GridSettings]) -> String {
        serde_json::Value::Array(grids.iter().map(GridSettings::to_dict).collect()).to_string()
    }

    /// The panes' grids follow the document (Undo / Redo / reload): a missing or
    /// unreadable slot is the default profile.
    pub(super) fn sync_history_grids(&mut self) {
        let Some(doc) = self.history.authority.as_ref().map(|a| &a.doc) else {
            return;
        };
        let stored: Vec<serde_json::Value> = doc
            .viewport_grids()
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or_default();
        for (k, v) in self.scene.views.iter_mut().enumerate() {
            v.grid = stored
                .get(k)
                .and_then(|s| GridSettings::from_dict_value(s).ok())
                .unwrap_or_default();
        }
    }

    /// Starts Grid or SnapSize by name.
    pub(super) fn setc_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        let name = names_all()
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        if name == "GumballAlignment" {
            self.setc = Some(Running::Align);
            self.setc_ask();
            return Some(quiet());
        }
        self.sync_history_grids();
        let current = self.scene.views[self.scene.active].grid;
        self.setc = Some(if name == "Grid" {
            Running::Grid {
                proto: grid_protocol(&current),
                valid: current,
            }
        } else {
            Running::SnapSize {
                proto: descriptor(
                    "SnapSize",
                    vec![("Snap size:".into(), StepKind::Distance)],
                    vec![opt(
                        "ApplyTo",
                        OptionKind::Enum(vec!["ActiveViewport".into(), "AllViewports".into()]),
                        Value::Text("ActiveViewport".into()),
                    )],
                ),
                shown: current.snap_spacing,
            }
        });
        self.setc_ask();
        Some(quiet())
    }

    fn setc_ask(&mut self) {
        let text = match &self.setc {
            Some(Running::Align) => format!(
                "Gumball alignment <{}> ( CPlane  Object  World  View  Cycle ):",
                align_name(self.gum_menu.align)
            ),
            Some(Running::Grid { proto, .. }) => {
                proto.prompt_with_base(Some(&format!("{GRID_BASE}:")))
            }
            Some(Running::SnapSize { proto, shown }) => {
                if proto.has_pending_option() {
                    proto.prompt()
                } else {
                    proto.prompt_with_base(Some(&format!("Snap size <{}>:", format_num(*shown))))
                }
            }
            None => return,
        };
        self.sync();
        self.hud.cmd.message(text);
    }

    pub(super) fn setc_cancel(&mut self) -> Changed {
        let name = match self.setc.take() {
            Some(Running::Align) => "GumballAlignment",
            Some(Running::Grid { .. }) => "Grid",
            Some(Running::SnapSize { .. }) => "SnapSize",
            None => "",
        };
        self.hud.cmd.message(format!("{name} cancelled"));
        self.sync();
        quiet()
    }

    pub(super) fn setc_input(&mut self, line: &str) -> Changed {
        match self.setc.as_mut() {
            Some(Running::Align) => {
                let text = line.trim().to_ascii_lowercase();
                if text.is_empty() {
                    self.setc = None;
                    self.sync();
                    return quiet();
                }
                let hits: Vec<&str> = ["CPlane", "Object", "World", "View", "Cycle"]
                    .into_iter()
                    .filter(|o| o.to_ascii_lowercase().starts_with(&text))
                    .collect();
                let [mut pick] = hits.as_slice() else {
                    self.hud.cmd.message(format!(
                        "GumballAlignment: unknown option {}",
                        narwhal_command_core::text::repr(line.trim())
                    ));
                    self.setc_ask();
                    return quiet();
                };
                if pick == "Cycle" {
                    // MEASURED commands.py GumballAlignment: Cycle steps CPlane ->
                    // Object -> World -> CPlane; View steps to CPlane.
                    pick = match self.gum_menu.align {
                        Align::CPlane => "Object",
                        Align::Object => "World",
                        Align::World | Align::View => "CPlane",
                    };
                }
                let msg = match pick {
                    "CPlane" | "World" | "View" => {
                        self.gum_menu.align = match pick {
                            "CPlane" => Align::CPlane,
                            "World" => Align::World,
                            _ => Align::View,
                        };
                        self.gum_menu.turn = None;
                        format!("Gumball aligned to {pick}")
                    }
                    // The Gumball menu's Align to Object: refused (and unchanged) when
                    // the selection has no object frame.
                    _ => match self.object_alignment_frame() {
                        Err(reason) => {
                            narwhal_ui_core::gumball_policy::alignment_not_implemented_message(
                                Some("Object"),
                                reason.as_deref(),
                            )
                        }
                        Ok(_) => {
                            self.gum_menu.align = Align::Object;
                            self.gum_menu.turn = None;
                            self.gum_menu.object_refusal_noted = None;
                            "Gumball aligned to Object".to_string()
                        }
                    },
                };
                self.setc = None;
                self.hud.cmd.message(msg);
                self.sync();
                quiet()
            }
            Some(Running::Grid { proto, valid }) => {
                let text = line.trim();
                if text.is_empty() && !proto.has_pending_option() {
                    let r = grid_candidate(proto);
                    self.setc = None;
                    let msg = match r {
                        Ok(c) => self.grid_apply(c),
                        Err(e) => format!("Grid: {e}"),
                    };
                    self.hud.cmd.message(msg);
                    self.sync();
                    return quiet();
                }
                let ctx = Context::default();
                let step = if proto.has_pending_option() {
                    Some(proto.feed_text(text, &ctx))
                } else {
                    proto.feed_option(text, &ctx)
                };
                match step {
                    None => self.hud.cmd.message(format!(
                        "Grid: unknown option {}",
                        narwhal_command_core::text::repr(text)
                    )),
                    Some(s) => {
                        if let Some(m) = s.message {
                            self.hud.cmd.message(m);
                        }
                        // GridCmd.on_option_set: an invalid value keeps the last valid.
                        if !proto.has_pending_option() {
                            match grid_candidate(proto) {
                                Ok(c) => *valid = c,
                                Err(e) => {
                                    let keep = *valid;
                                    set_grid_options(proto, &keep);
                                    self.hud.cmd.message(format!("Grid: {e}"));
                                }
                            }
                        }
                    }
                }
                self.setc_ask();
                quiet()
            }
            Some(Running::SnapSize { proto, shown }) => {
                let text = line.trim();
                let step = if text.is_empty() && !proto.has_pending_option() {
                    proto.advance_arg(Arg::Number(*shown))
                } else {
                    proto.feed_text(text, &Context::default())
                };
                match step.next {
                    Next::Execute => {
                        let spacing = match proto.args.first() {
                            Some(Arg::Number(v)) => *v,
                            _ => f64::NAN,
                        };
                        let all = matches!(
                            proto.option_value("ApplyTo"),
                            Some(Value::Text(t)) if t == "AllViewports"
                        );
                        self.setc = None;
                        let msg = self.snap_size_apply(spacing, all);
                        self.hud.cmd.message(msg);
                        self.sync();
                    }
                    Next::Continue => {
                        if let Some(m) = step.message {
                            self.hud.cmd.message(m);
                        }
                        self.setc_ask();
                    }
                    _ => {
                        self.setc = None;
                        if let Some(m) = step.message {
                            self.hud.cmd.message(m);
                        }
                        self.sync();
                    }
                }
                quiet()
            }
            None => Changed::default(),
        }
    }

    fn pane_names(&self, panes: &[usize]) -> String {
        if panes.is_empty() {
            return "none".into();
        }
        panes
            .iter()
            .map(|&k| self.scene.views[k].name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// `GridCmd.execute`: apply to the active pane or every pane; one Undo step when
    /// anything changed.
    fn grid_apply(&mut self, candidate: GridSettings) -> String {
        let targets: Vec<usize> = match candidate.apply_to {
            ApplyTo::All => (0..self.scene.views.len()).collect(),
            ApplyTo::Active => vec![self.scene.active],
        };
        let changed: Vec<usize> = targets
            .into_iter()
            .filter(|&k| self.scene.views[k].grid != candidate)
            .collect();
        if !changed.is_empty() {
            let mut grids: Vec<GridSettings> = self.scene.views.iter().map(|v| v.grid).collect();
            for &k in &changed {
                grids[k] = candidate;
            }
            let json = Self::grids_json(&grids);
            let Some(a) = self.history.authority.as_mut() else {
                return "Grid: no native document".into();
            };
            let mut tx = a.doc.begin("Grid");
            if let Err(e) = tx.set_viewport_grids(&json) {
                return format!("Grid: {}", e.message());
            }
            tx.commit();
            self.sync_history_grids();
        }
        format!(
            "Grid settings updated (viewports: {})",
            self.pane_names(&changed)
        )
    }

    /// `SnapSizeCmd.execute`: only the snap spacing, not an Undo step.
    fn snap_size_apply(&mut self, spacing: f64, all: bool) -> String {
        if !(spacing.is_finite() && spacing > 0.0) {
            return "SnapSize: snap_spacing must be a positive finite number".into();
        }
        let apply_to = if all { ApplyTo::All } else { ApplyTo::Active };
        let targets: Vec<usize> = if all {
            (0..self.scene.views.len()).collect()
        } else {
            vec![self.scene.active]
        };
        let changed: Vec<usize> = targets
            .into_iter()
            .filter(|&k| self.scene.views[k].grid.snap_spacing != spacing)
            .collect();
        if !changed.is_empty() {
            let mut grids: Vec<GridSettings> = self.scene.views.iter().map(|v| v.grid).collect();
            for &k in &changed {
                grids[k].snap_spacing = spacing;
                grids[k].apply_to = apply_to;
            }
            let json = Self::grids_json(&grids);
            if let Some(a) = self.history.authority.as_mut() {
                if let Err(e) = a.doc.bind_viewport_grids(&json) {
                    return format!("SnapSize: {}", e.message());
                }
            }
            self.sync_history_grids();
        }
        format!(
            "Grid snap spacing {} (viewports: {})",
            format_g(spacing),
            self.pane_names(&changed)
        )
    }
}

fn names_all() -> [&'static str; 3] {
    ["Grid", "SnapSize", "GumballAlignment"]
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    #[test]
    fn every_command_is_host_run_and_not_refused() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(crate::commands::refusal(&n.to_lowercase()).is_none(), "{n}");
        }
    }

    #[test]
    fn grid_sets_the_active_pane_reaches_drawing_and_is_one_undo_step() {
        use narwhal_ui_core::routing::{Key, CTRL};
        let mut a = app();
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "Grid\n");
        assert!(
            last(&a).starts_with("Grid settings ( SnapSpacing=1"),
            "{}",
            last(&a)
        );
        // Naming Grid then Enter changes nothing and records nothing.
        let n = steps(&a);
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Grid settings updated (viewports: none)");
        assert_eq!(steps(&a), n);
        let active = a.scene.active;
        typed(
            &mut a,
            "Grid\nMinorLineSpacing\n2.5\nMajorLineInterval\n4\nShowGrid\n\n",
        );
        let name = a.scene.views[active].name.clone();
        assert_eq!(
            last(&a),
            format!("Grid settings updated (viewports: {name})")
        );
        assert_eq!(steps(&a), n + 1, "one Undo step");
        let g = a.scene.views[active].grid_render();
        assert_eq!((g.spacing, g.major_every, g.show_grid), (2.5, 4, false));
        let other = (active + 1) % a.scene.views.len();
        assert_eq!(a.scene.views[other].grid, GridSettings::default());
        // An invalid value keeps the previous one and says why.
        typed(&mut a, "Grid\nGridLineCount\n2.5\n");
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l == "Grid: grid_line_count must be a positive integer"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "ApplyTo\nall\nSnapSpacing\n3\n\n");
        assert!(a.scene.views.iter().all(|v| v.grid.snap_spacing == 3.0));
        assert!(a.scene.views.iter().all(|v| v.grid.minor_spacing == 2.5));
        assert_eq!(steps(&a), n + 2);
        // Ctrl+Z walks the same history.
        a.key(Key::Z, CTRL, "z");
        assert_eq!(a.scene.views[other].grid, GridSettings::default());
        assert_eq!(a.scene.views[active].grid.minor_spacing, 2.5);
        a.key(Key::Z, CTRL, "z");
        assert_eq!(a.scene.views[active].grid, GridSettings::default());
        a.key(Key::Y, CTRL, "y");
        assert_eq!(a.scene.views[active].grid.minor_spacing, 2.5);
    }

    #[test]
    fn gumball_alignment_sets_the_frame_and_object_follows_the_menu() {
        let mut a = app();
        typed(&mut a, "GumballAlignment\n");
        assert_eq!(
            last(&a),
            "Gumball alignment <CPlane> ( CPlane  Object  World  View  Cycle ):"
        );
        typed(&mut a, "w\n");
        assert_eq!(last(&a), "Gumball aligned to World");
        assert!(a.gum_menu.align == Align::World);
        typed(&mut a, "GumballAlignment\nCycle\n");
        assert_eq!(last(&a), "Gumball aligned to CPlane");
        typed(&mut a, "GumballAlignment\nObject\n");
        assert_eq!(last(&a), "Gumball aligned to Object");
        assert!(a.gum_menu.align == Align::Object);
        typed(&mut a, "GumballAlignment\nCycle\n");
        assert!(a.gum_menu.align == Align::World, "Object cycles to World");
        // Two selected objects have no single frame: refused by name, unchanged.
        typed(&mut a, "GumballAlignment\nCPlane\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "GumballAlignment\nObject\n");
        assert!(
            last(&a).contains("Align to Object is not implemented"),
            "{}",
            last(&a)
        );
        assert!(a.gum_menu.align == Align::CPlane, "unchanged");
        a.scene.selected.clear();
        typed(&mut a, "GumballAlignment\nView\n");
        assert!(a.gum_menu.align == Align::View);
    }

    #[test]
    fn snap_size_prompts_current_value_and_reaches_grid_snap() {
        let mut a = app();
        let n = a.history.authority.as_ref().map(|x| x.doc.undo_count());
        typed(&mut a, "SnapSize\n");
        assert_eq!(last(&a), "Snap size <1> ( ApplyTo=ActiveViewport ):");
        typed(&mut a, "0.25\n");
        let active = a.scene.active;
        let name = a.scene.views[active].name.clone();
        assert_eq!(
            last(&a),
            format!("Grid snap spacing 0.25 (viewports: {name})")
        );
        assert_eq!(a.modes().grid_spacing, 0.25, "the grid snap step");
        assert_eq!(
            a.history.authority.as_ref().map(|x| x.doc.undo_count()),
            n,
            "not an Undo step"
        );
        typed(&mut a, "SnapSize\n");
        assert_eq!(last(&a), "Snap size <0.25> ( ApplyTo=ActiveViewport ):");
        typed(&mut a, "ApplyTo\nAllViewports\n2\n");
        assert!(a.scene.views.iter().all(|v| v.grid.snap_spacing == 2.0));
        typed(&mut a, "SnapSize\n-1\n");
        assert!(last(&a).starts_with("SnapSize:"), "{}", last(&a));
        assert!(a.scene.views.iter().all(|v| v.grid.snap_spacing == 2.0));
    }
}
