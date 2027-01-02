// SPDX-License-Identifier: GPL-3.0-or-later
//! Commands that act on the selection prompt for one when nothing is selected, as
//! today's app does (its first step is an `objects_multi` step), instead of refusing:
//! a click toggles an object, a typed name adds it, Enter runs the command on the
//! selection (with nothing selected Enter cancels it), Esc cancels.
use super::{App, Changed};

/// MEASURED (today's `COMMANDS[...].steps[0]`): the commands whose first step selects
/// objects and that the native host runs on the selection, with their exact prompts.
pub(super) const SELECT_FIRST: &[(&str, &str)] = &[
    ("Explode", "Select objects to explode:"),
    (
        "What",
        "Select objects for displaying detailed object properties:",
    ),
    ("SetObjectName", "Select objects:"),
    // OURS prompt.
    ("EditText", "Select text or dimension to edit:"),
    // OURS prompt (#1784).
    ("DimRecenterText", "Select dimensions to recenter text:"),
    // OURS prompt (#1839).
    ("TextMask", "Select text or dimensions to mask:"),
    ("ChangeLayer", "Select objects to change layer:"),
    (
        "ChangeToCurrentLayer",
        "Select objects to change to the current layer:",
    ),
    // OURS prompt (#1753).
    ("SetLinetype", "Select objects to change linetype:"),
    ("Export", "Select objects to export:"),
    // OURS prompt (#969).
    ("IGESExport", "Select objects to export to IGES:"),
    ("Flip", "Select objects:"),
    // OURS prompts (#1660-#1664).
    ("BringToFront", "Select objects to bring to the front:"),
    ("SendToBack", "Select objects to send to the back:"),
    ("BringForward", "Select objects to bring forward:"),
    ("SendBackward", "Select objects to send backward:"),
    (
        "ClearDrawOrder",
        "Select objects to clear the draw order of:",
    ),
    // OURS prompt (#1757).
    (
        "SetObjectDisplayMode",
        "Select objects to set the display mode of:",
    ),
    // OURS prompt (#1224).
    ("UnifyMeshNormals", "Select meshes to unify normals:"),
    // MEASURED prompts (#1390, #1391).
    (
        "CullDegenerateMeshFaces",
        "Select meshes to cull degenerate faces:",
    ),
    (
        "RebuildMeshNormals",
        "Select mesh objects to rebuild normals:",
    ),
    // OURS prompt (#1591).
    ("RebuildMesh", "Select mesh objects to rebuild:"),
    // OURS prompt (#1795).
    (
        "RemovePerFaceColors",
        "Select objects to remove face colors from:",
    ),
    // OURS prompt (#1384).
    ("TriangulateMesh", "Select meshes to triangulate:"),
    // OURS prompt (#1386).
    ("SplitDisjointMesh", "Select meshes to split:"),
    // OURS prompts (#1743, #1745, #1748, #1754, #1728).
    // MEASURED (meshintersect.htm step).
    ("MeshIntersect", "Select the objects."),
    ("MeshRepair", "Select meshes to repair:"),
    ("ConvertDots", "Select text dots to convert:"),
    ("SelBoundary", "Select a closed planar boundary curve:"),
    // OURS prompt (#1373).
    (
        "ShrinkTrimmedSrf",
        "Select trimmed surfaces or polysurfaces to shrink:",
    ),
    // OURS prompt (#1636); `shrink_srf` adds its Direction option.
    (
        "ShrinkTrimmedSrfToEdge",
        "Select trimmed surfaces to shrink to their edges:",
    ),
    // OURS prompts (#91).
    ("EditPtOn", "Select curves for edit point display:"),
    ("PtOffSelected", "Select objects to turn points off:"),
    // OURS prompts (#1712, #1711, #1715).
    ("RebuildUV", "Select surfaces to rebuild in one direction:"),
    ("FitSrf", "Select surfaces to fit:"),
    // OURS prompt (#1529).
    ("RefreshShade", "Select objects to refresh shading:"),
    // OURS prompt (#1577).
    (
        "MoveTargetToObjects",
        "Select objects to move the view target to:",
    ),
    // Group: MEASURED prompt (help Group); Ungroup: OURS prompt in the same words.
    ("Group", "Select objects to group:"),
    ("Ungroup", "Select objects to ungroup:"),
    // OURS prompts (help Isolate: it keeps the selected objects shown).
    ("Isolate", "Select objects to isolate:"),
    ("IsolateLock", "Select objects to keep unlocked:"),
    // MEASURED (reference UngroupAll with nothing selected).
    ("UngroupAll", "Select objects to ungroup:"),
    // OURS prompt (help PointsOn: "Select objects"; it did nothing with no selection).
    ("PointsOn", "Select objects for points on:"),
];

/// The commands whose objects picked at the selection prompt are left unselected.
const PICKED_NOT_KEPT: &[&str] = &["Explode", "UngroupAll"];

fn redraw() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

impl App {
    /// With nothing selected, start the selection prompt for `line`'s command (if it
    /// is one of [`SELECT_FIRST`]); `None` lets the command run.
    pub(super) fn select_first(&mut self, line: &str) -> Option<Changed> {
        if !self.scene.selected.is_empty() || !self.sel_points.is_empty() {
            return None;
        }
        let word = line
            .split_whitespace()
            .next()?
            .trim_start_matches(['_', '-', '!']);
        let (name, prompt) = SELECT_FIRST
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        let rest = line.trim_start()[line.trim_start().len().min(word.len())..].to_string();
        self.pick_for = Some((format!("{name}{rest}"), prompt));
        self.sync();
        Some(redraw())
    }

    pub(super) fn pick_for_prompt(&self) -> Option<String> {
        let (command, prompt) = self.pick_for.as_ref()?;
        Some(match super::shrink_srf::prompt_option(command) {
            Some(option) => format!("{} ( {option} ):", prompt.trim_end_matches(':')),
            None => prompt.to_string(),
        })
    }

    /// A typed line at the selection prompt: an object name adds it; Enter runs the
    /// command on the selection (with nothing selected it cancels).
    pub(super) fn pick_for_input(&mut self, line: &str) -> Changed {
        let text = line.trim();
        let cmd = self
            .pick_for
            .as_ref()
            .map(|(c, _)| c.clone())
            .unwrap_or_default();
        if !text.is_empty() && super::mesh_bool::is_option_word(&cmd, text) {
            self.mesh_bool_prompt_option(text);
            self.sync();
            return redraw();
        }
        let option = (self.pick_for.as_ref()).and_then(|(c, _)| self.shrink_prompt_input(c, text));
        if let Some(option) = option {
            match (option, self.pick_for.as_mut()) {
                (Ok(command), Some(p)) => p.0 = command,
                (Err(e), _) => self.hud.cmd.message(e),
                _ => {}
            }
            self.sync();
            return redraw();
        }
        if !text.is_empty() {
            let cmd = self
                .pick_for
                .as_ref()
                .map(|p| p.0.clone())
                .unwrap_or_default();
            match self.object_named(text) {
                Some((k, _)) if self.draw_order_pick_filtered(&cmd, k) => self
                    .hud
                    .cmd
                    .message(format!("'{text}' cannot take a draw order")),
                Some((k, _)) => {
                    if !self.scene.selected.contains(&k) {
                        self.scene.selected.push(k);
                        self.scene.selected.sort_unstable();
                    }
                }
                None => self.hud.cmd.message(format!("No object named '{text}'")),
            }
            self.sync();
            return redraw();
        }
        if self.scene.selected.is_empty() {
            // Enter with nothing picked ends the command (it never waits for Enter
            // after Enter with nothing happening).
            return self.pick_for_cancel();
        }
        let (cmd, _) = self.pick_for.take().expect("pick_for is running");
        self.pick_resumed = true;
        let mut c = self.run_name(&cmd);
        self.pick_resumed = false;
        // MEASURED: objects picked at these prompts (and Explode's parts of them) are
        // not left selected.
        let word = cmd.split_whitespace().next().unwrap_or("");
        if PICKED_NOT_KEPT.iter().any(|n| n.eq_ignore_ascii_case(word)) {
            self.scene.selected.clear();
        }
        if c.geometry {
            self.scene.rebuild();
            c.upload = true;
        }
        self.sync();
        c.redraw = true;
        c
    }

    /// A click at the selection prompt toggles the object under the cursor.
    pub(super) fn pick_for_click(&mut self, x: f64, y: f64) -> Changed {
        let cmd = self
            .pick_for
            .as_ref()
            .map(|p| p.0.clone())
            .unwrap_or_default();
        if let Some(k) = self
            .pick_object(x, y)
            .filter(|&k| !self.draw_order_pick_filtered(&cmd, k))
        {
            if let Some(at) = self.scene.selected.iter().position(|&s| s == k) {
                self.scene.selected.remove(at);
            } else {
                self.scene.selected.push(k);
                self.scene.selected.sort_unstable();
            }
        }
        self.sync();
        redraw()
    }

    pub(super) fn pick_for_cancel(&mut self) -> Changed {
        if let Some((cmd, _)) = self.pick_for.take() {
            let name = cmd.split_whitespace().next().unwrap_or("").to_string();
            self.hud.cmd.message(format!("{name} cancelled"));
        }
        self.sync();
        redraw()
    }
}
