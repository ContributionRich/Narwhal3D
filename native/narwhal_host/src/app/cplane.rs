// SPDX-License-Identifier: GPL-3.0-or-later
//! CPlane command glue. MEASURED: commands.py CPlaneCmd; frame math in pure_core.
//! Object extends the existing planar-object path to an exact solid's picked face.
//!
//! Options (the MEASURED prompt `CPlane origin <x,y,z> ( All=No  Curve  Elevation
//! Gumball  Object  Rotate  Surface  Through  View  World  3Point  Undo  Redo )`):
//! World offers all six world planes; Elevation moves the origin along the normal and
//! keeps the command at the origin prompt; Rotate turns the plane about a picked axis by
//! a typed angle or two reference points; Through moves the plane along its normal to
//! pass through a point; Curve sets the plane perpendicular to a curve at the exact
//! closest point (pure_core NURBS evaluator); Surface sets the tangent plane at the
//! exact closest point of the picked surface / polysurface / solid's OCCT shape (X along
//! du, pure_core `cplane_surface_tangent`), and with IgnoreTrims=Yes the closest point of
//! that face's whole surface, also outside its trims. All=Yes changes every viewport as
//! ONE Undo step, or none of them: an origin pick keeps each orientation, Through and
//! Elevation move every plane along its own normal, Rotate turns every plane about the same
//! axis by the same angle, View makes each parallel to its own view, and the options that
//! make a plane by themselves give it to all (OURS: this reading of All). Vertical sets a plane perpendicular
//! to the current one (Y = old Z, X toward the picked point within the old plane); ZAxis
//! sets Z toward a picked point (X from the old X); Surface Flip reverses the tangent
//! plane (Z and Y negated). Undo / Redo
//! walk the shared document history when its next step is this viewport's CPlane change
//! (with All=Yes any viewport's). Refused by name (the plane is unchanged):
//! Gumball with no Gumball shown (Gumball otherwise takes the Gumball's origin and its
//! aligned or turned axes).
use super::{App, Changed};
use crate::{camera, document::Geometry, tess::P3};
use narwhal_host_select::{Key, PartKind};
use narwhal_pure_core::cplane_ops::cplane_3point;

#[path = "mplane.rs"]
mod mplane;

pub(super) struct Pending {
    viewport: usize,
    mode: Mode,
    points: Vec<P3>,
    all: bool,
    /// Rotate: the first reference point was picked instead of an angle.
    rotate_ref: bool,
    /// Curve / Surface / Mobile: the picked object's id.
    curve: Option<[u8; 16]>,
    /// Surface: Flip reverses the tangent plane (Z and Y negated, X kept).
    flip: bool,
    /// Surface: the whole surface counts, not only the part inside the trims.
    ignore_trims: bool,
    /// MPlane: the plane follows its object by itself; take the object's own plane.
    automatic: bool,
    own_plane: bool,
}
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Origin,
    Three,
    Object,
    World,
    Elevation,
    Rotate,
    Through,
    Curve,
    Surface,
    Vertical,
    ZAxis,
    /// The MPlane command: `mplane`.
    Mobile,
}

pub(super) const WORLD: [(&str, [P3; 4]); 6] = [
    (
        "Back",
        [[0.0; 3], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
    ),
    (
        "Bottom",
        [
            [0.0; 3],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, -1.0],
        ],
    ),
    ("Front", camera::CPLANE_FRONT),
    (
        "Left",
        [
            [0.0; 3],
            [0.0, -1.0, 0.0],
            [0.0, 0.0, 1.0],
            [-1.0, 0.0, 0.0],
        ],
    ),
    ("Right", camera::CPLANE_RIGHT),
    ("Top", camera::CPLANE_TOP),
];

fn frame4(f: narwhal_pure_core::cplane_ops::CPlaneFrame) -> [P3; 4] {
    let z = narwhal_pure_core::cplane::cross(f.xaxis, f.yaxis).expect("finite frame");
    [f.origin, f.xaxis, f.yaxis, z]
}

fn frame9(f: &[P3; 4]) -> [f64; 9] {
    [
        f[0][0], f[0][1], f[0][2], f[1][0], f[1][1], f[1][2], f[2][0], f[2][1], f[2][2],
    ]
}

fn changed() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

impl App {
    pub(super) fn cplane_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let name = words.next()?.trim_start_matches(['_', '-', '!']);
        if name.eq_ignore_ascii_case("CopyCPlaneToAll") {
            return Some(self.copy_cplane_to_all(words.next()));
        }
        let mobile = name.eq_ignore_ascii_case(mplane::NAME);
        if !mobile && !name.eq_ignore_ascii_case("CPlane") {
            return None;
        }
        self.hud.cmd.set_last(line.trim());
        self.cplaning = Some(Pending {
            viewport: self.scene.active,
            mode: if mobile { Mode::Mobile } else { Mode::Origin },
            points: Vec::new(),
            all: false,
            rotate_ref: false,
            curve: None,
            flip: false,
            ignore_trims: false,
            automatic: self.mplane_automatic(self.scene.active),
            own_plane: false,
        });
        let args: Vec<_> = words.collect();
        if mobile && args.is_empty() {
            self.mplane_start();
        } else if args.is_empty() {
            self.cplane_prompt();
        }
        for word in args {
            self.cplane_input(word);
        }
        self.sync();
        Some(changed())
    }

    /// CopyCPlaneToAll (#1697): every viewport takes the active viewport's origin and
    /// axes exactly, as ONE Undo step ("CPlane", so `CPlane Undo` walks it too).
    fn copy_cplane_to_all(&mut self, argument: Option<&str>) -> Changed {
        self.hud.cmd.set_last("CopyCPlaneToAll");
        if let Some(word) = argument {
            self.hud.cmd.message(format!(
                "CopyCPlaneToAll: unknown option {} (it takes none)",
                narwhal_command_core::text::repr(word)
            ));
            return changed();
        }
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("CopyCPlaneToAll: {e}"));
            return changed();
        }
        let frame = self.scene.views[self.scene.active].camera.cplane;
        if self.scene.views.iter().all(|v| v.camera.cplane == frame) {
            self.hud
                .cmd
                .message("CopyCPlaneToAll: every viewport already has this construction plane");
            self.sync();
            return changed();
        }
        let frames = vec![Ok(frame); self.scene.views.len()];
        self.cplane_all(
            frames,
            "CopyCPlaneToAll: construction plane copied to every viewport",
        )
    }

    fn cplane_prompt(&mut self) {
        let Some(p) = &self.cplaning else {
            return;
        };
        let o = self.scene.views[p.viewport].camera.cplane[0];
        let origin = format!(
            "CPlane origin <{:.3},{:.3},{:.3}> ( All={}  Curve  Elevation  Gumball  Object  \
             Rotate  Surface  Through  View  World  Vertical  ZAxis  3Point  Undo  Redo ):",
            o[0],
            o[1],
            o[2],
            if p.all { "Yes" } else { "No" }
        );
        let surface = format!(
            "{} ( Flip  IgnoreTrims={} ):",
            if p.curve.is_none() {
                "Select surface"
            } else {
                "Point on surface for CPlane"
            },
            if p.ignore_trims { "Yes" } else { "No" }
        );
        let mobile = mplane::prompt(p);
        let text = match p.mode {
            Mode::Origin => origin.as_str(),
            Mode::Surface => surface.as_str(),
            Mode::World => "Choose world CPlane ( Back  Bottom  Front  Left  Right  Top ):",
            Mode::Object => "CPlane: pick a planar face of an exact solid",
            Mode::Elevation => "Elevation:",
            Mode::Through => "Point for CPlane to pass through:",
            Mode::Curve if p.curve.is_none() => "Select curve:",
            Mode::Curve => "Point on curve for CPlane:",
            // OURS: prompt wording (the documented steps: an origin, then a direction).
            Mode::Vertical if p.points.is_empty() => "Origin of vertical CPlane:",
            Mode::Vertical => "X axis direction:",
            Mode::ZAxis if p.points.is_empty() => "CPlane origin:",
            Mode::ZAxis => "Z axis direction:",
            Mode::Rotate => match (p.points.len(), p.rotate_ref) {
                (0, _) => "Start of rotation axis:",
                (1, _) => "End of rotation axis:",
                (_, false) => "Angle or first reference point:",
                (_, true) => "Second reference point:",
            },
            Mode::Mobile => mobile.as_str(),
            Mode::Three => match p.points.len() {
                0 => "CPlane origin:",
                1 => "CPlane X axis direction:",
                _ => "CPlane orientation:",
            },
        };
        self.hud.cmd.message(text);
    }

    pub(super) fn cplane_cancel(&mut self) -> Changed {
        self.cplaning = None;
        self.hud.cmd.message("Cancelled");
        self.sync();
        changed()
    }

    /// Every producer submits its final frame to the ONE document history (#1252):
    /// one CPlane change is one Undo step, shared with objects and properties.
    fn cplane_apply(&mut self, frame: [P3; 4]) -> Changed {
        let Some(p) = self.cplaning.take() else {
            return changed();
        };
        if p.all {
            let frames = vec![Ok(frame); self.scene.views.len()];
            return self.cplane_all(frames, "CPlane: construction plane set in all viewports");
        }
        match self.set_viewport_cplane(p.viewport, frame) {
            Ok(_) => {
                self.scene.refresh_wires();
                self.hud.cmd.message("CPlane: construction plane set");
            }
            Err(e) => self.hud.cmd.message(e),
        }
        self.sync();
        changed()
    }

    /// `CPlane Undo`: the shared history's latest step, only when it is a CPlane change
    /// of THIS viewport (`all`: of any viewport); anything else is refused by name, never
    /// undone silently.
    fn cplane_undo(&mut self, pane: usize, all: bool) -> Changed {
        let doc_top = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.undo_name().map(str::to_string));
        let before = self.own_cplanes();
        let msg = if doc_top.as_deref() != Some("CPlane") {
            "CPlane: the last Undo step is not a construction plane change"
        } else if !self.history.undo(&mut self.scene.doc) {
            "CPlane: nothing to Undo"
        } else {
            self.sync_history_cplanes();
            let moved = |k: usize| self.own_cplanes()[k] != before[k];
            if all {
                "CPlane: restored previous construction planes"
            } else if moved(pane) {
                "CPlane: restored previous construction plane"
            } else {
                // Another viewport's change: put it back and refuse.
                self.history.redo(&mut self.scene.doc);
                self.sync_history_cplanes();
                "CPlane: the last construction plane change belongs to another viewport"
            }
        };
        self.scene.refresh_wires();
        self.hud.cmd.message(msg);
        self.sync();
        changed()
    }

    pub(super) fn cplane_input(&mut self, line: &str) -> Changed {
        let Some(p) = &mut self.cplaning else {
            return changed();
        };
        let word = line.trim().trim_start_matches('_').to_ascii_lowercase();
        let k = p.viewport;
        if p.mode == Mode::Mobile {
            return self.mplane_input(line);
        }
        if p.mode == Mode::World {
            let hits: Vec<_> = WORLD
                .iter()
                .filter(|(n, _)| !word.is_empty() && n.to_ascii_lowercase().starts_with(&word))
                .collect();
            let [(_, frame)] = hits.as_slice() else {
                self.hud
                    .cmd
                    .message("Choose one of: Back, Bottom, Front, Left, Right, Top");
                self.cplane_prompt();
                return changed();
            };
            return self.cplane_apply(*frame);
        }
        if p.mode == Mode::Elevation {
            let value = narwhal_command_core::text::parse_number(line.trim(), "mm");
            p.mode = Mode::Origin;
            return match value {
                Ok(d) => self.cplane_elevate(d),
                Err(e) => {
                    self.hud.cmd.message(format!("CPlane: {e}"));
                    self.cplane_prompt();
                    changed()
                }
            };
        }
        if p.mode == Mode::Rotate && p.points.len() == 2 && !p.rotate_ref {
            if let Ok(angle) = narwhal_command_core::text::parse_number(line.trim(), "mm") {
                let (a, b) = (p.points[0], p.points[1]);
                return self.cplane_turn(|f| {
                    narwhal_pure_core::cplane_ops::cplane_rotate_axis(f, a, b, angle)
                });
            }
        }
        let (option, value) = match word.split_once('=') {
            Some((o, v)) => (o.trim(), Some(v.trim())),
            None => (word.as_str(), None),
        };
        if p.mode == Mode::Surface && option.len() >= 2 && "ignoretrims".starts_with(option) {
            match value {
                None => p.ignore_trims = !p.ignore_trims,
                Some("yes" | "y" | "true") => p.ignore_trims = true,
                Some("no" | "n" | "false") => p.ignore_trims = false,
                Some(_) => self.hud.cmd.message("CPlane: IgnoreTrims is Yes or No"),
            }
            self.cplane_prompt();
            return changed();
        }
        if p.mode == Mode::Surface && word.len() >= 2 && "flip".starts_with(word.as_str()) {
            p.flip = !p.flip;
            self.hud.cmd.message(if p.flip {
                "CPlane: Surface direction reversed"
            } else {
                "CPlane: Surface direction restored"
            });
            self.cplane_prompt();
            return changed();
        }
        if matches!(p.mode, Mode::Curve | Mode::Surface) && p.curve.is_none() {
            let surface = p.mode == Mode::Surface;
            let name = line.trim();
            let id = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string().eq_ignore_ascii_case(name))
                .map(|o| o.id);
            return match id {
                Some(id) if surface => self.cplane_surface_pick(id),
                Some(id) => self.cplane_curve_pick(id),
                None => {
                    let what = if surface {
                        "Surface option requires a surface"
                    } else {
                        "Curve option requires a curve"
                    };
                    self.hud.cmd.message(format!(
                        "CPlane: {what} ({} not found)",
                        narwhal_command_core::text::repr(name)
                    ));
                    changed()
                }
            };
        }
        if word.is_empty() && p.mode == Mode::Origin {
            // Enter accepts the shown origin: nothing changes.
            self.cplaning = None;
            self.sync();
            return changed();
        }
        let (word, value) = match word.split_once('=') {
            Some((w, v)) => (w.trim().to_string(), Some(v.trim().to_string())),
            None => (word.clone(), None),
        };
        let generic = matches!(p.mode, Mode::Origin);
        let option = [
            "all",
            "curve",
            "elevation",
            "gumball",
            "object",
            "rotate",
            "surface",
            "through",
            "view",
            "world",
            "vertical",
            "zaxis",
            "3point",
            "undo",
            "redo",
            "origin",
        ]
        .into_iter()
        .filter(|o| generic && word.len() >= 2 && o.starts_with(word.as_str()))
        .collect::<Vec<_>>();
        let word = match option.as_slice() {
            [one] => one.to_string(),
            _ => word,
        };
        match word.as_str() {
            "all" if generic => {
                p.all = match value.as_deref() {
                    Some(v) => matches!(v.to_ascii_lowercase().as_str(), "yes" | "y" | "true"),
                    None => !p.all,
                };
            }
            "elevation" if generic => {
                match value.map(|v| narwhal_command_core::text::parse_number(&v, "mm")) {
                    Some(Ok(d)) => return self.cplane_elevate(d),
                    Some(Err(e)) => self.hud.cmd.message(format!("CPlane: {e}")),
                    None => p.mode = Mode::Elevation,
                }
            }
            "rotate" if generic => {
                p.mode = Mode::Rotate;
                p.points.clear();
            }
            "through" if generic => {
                p.mode = Mode::Through;
                p.points.clear();
            }
            "curve" if generic => {
                p.mode = Mode::Curve;
                p.points.clear();
                p.curve = None;
            }
            "surface" if generic => {
                p.mode = Mode::Surface;
                p.points.clear();
                p.curve = None;
            }
            "gumball" if generic => {
                // The plane of the Gumball as drawn: its origin and its aligned (or
                // turned) axes, as today's command reads the gumball frame.
                let Some(w) = self.gumball_widget(k) else {
                    self.cplaning = None;
                    self.hud.cmd.message(
                        "CPlane: Gumball option requires an active gumball frame (unavailable)",
                    );
                    return changed();
                };
                let (o, [x, y, _]) = (w.frame.origin, w.frame.axes);
                return self.cplane_three(o, add(o, x), add(o, y));
            }
            "redo" if generic => {
                let all = p.all;
                self.cplaning = None;
                return self.cplane_redo(k, all);
            }
            "world" => {
                p.mode = Mode::World;
                p.points.clear();
            }
            "vertical" if generic => {
                p.mode = Mode::Vertical;
                p.points.clear();
            }
            "zaxis" if generic => {
                p.mode = Mode::ZAxis;
                p.points.clear();
            }
            "3point" => {
                p.mode = Mode::Three;
                p.points.clear();
            }
            "origin" => {
                p.mode = Mode::Origin;
                p.points.clear();
            }
            "object" => {
                p.mode = Mode::Object;
                p.points.clear();
                if let [(id, PartKind::Face, face)] = self.sel_parts.as_slice() {
                    return self.cplane_face(*id, *face);
                }
            }
            "view" if p.all => return self.cplane_all_views(),
            "view" => {
                let cam = &self.scene.views[k].camera;
                let x = camera::rotate(cam.rotation, [1.0, 0.0, 0.0]);
                let y = camera::rotate(cam.rotation, [0.0, 1.0, 0.0]);
                let origin = cam.cplane[0];
                // Use the shared solver to normalize the stored camera quaternion's axes.
                return self.cplane_three(origin, add(origin, x), add(origin, y));
            }
            "undo" => {
                let all = p.all;
                self.cplaning = None;
                return self.cplane_undo(k, all);
            }
            _ if p.mode == Mode::Object => {
                self.hud
                    .cmd
                    .message("CPlane Object: pick a planar face of an exact solid");
                return changed();
            }
            _ => {
                let [origin, x, y, z] = self.scene.views[k].camera.cplane;
                let plane = narwhal_command_core::protocol::CPlane { origin, x, y, z };
                match narwhal_command_core::text::parse_point(
                    line,
                    &plane,
                    p.points.last().copied(),
                    "mm",
                ) {
                    Ok(q) => return self.cplane_point(q),
                    Err(e) => {
                        self.hud.cmd.message(format!("CPlane: {e}"));
                        return changed();
                    }
                }
            }
        }
        self.cplane_prompt();
        changed()
    }

    /// Elevation: the origin along the plane's normal (All=Yes: every plane along its own);
    /// the command stays at its prompt.
    fn cplane_elevate(&mut self, d: f64) -> Changed {
        let Some(p) = &self.cplaning else {
            return changed();
        };
        let (k, all) = (p.viewport, p.all);
        let lift =
            |[o, x, y, z]: [P3; 4]| [[o[0] + z[0] * d, o[1] + z[1] * d, o[2] + z[2] * d], x, y, z];
        if all {
            let kept = self.cplaning.take();
            let views = self.scene.views.iter();
            let frames = views.map(|v| Ok(lift(v.camera.cplane))).collect();
            self.cplane_all(
                frames,
                "CPlane: construction planes moved along their normals in all viewports",
            );
            self.cplaning = kept;
        } else {
            let frame = lift(self.scene.views[k].camera.cplane);
            if let Err(e) = self.set_viewport_cplane(k, frame) {
                self.hud.cmd.message(e);
            }
        }
        self.scene.refresh_wires();
        if let Some(p) = &mut self.cplaning {
            p.mode = Mode::Origin;
        }
        self.cplane_prompt();
        self.sync();
        changed()
    }

    fn cplane_result(
        &mut self,
        what: &str,
        r: Result<narwhal_pure_core::cplane_ops::CPlaneFrame, i32>,
    ) -> Changed {
        match r {
            Ok(f) => self.cplane_apply(frame4(f)),
            Err(_) => {
                self.cplaning = None;
                self.hud
                    .cmd
                    .message(format!("CPlane: {what} failed (degenerate input)"));
                self.sync();
                changed()
            }
        }
    }

    /// Rotate: the plane turned by `turn`; All=Yes: every viewport's plane, ONE Undo step.
    fn cplane_turn(
        &mut self,
        turn: impl Fn(&[f64; 9]) -> Result<narwhal_pure_core::cplane_ops::CPlaneFrame, i32>,
    ) -> Changed {
        let Some(p) = &self.cplaning else {
            return changed();
        };
        if !p.all {
            let frame = frame9(&self.scene.views[p.viewport].camera.cplane);
            return self.cplane_result("Rotate", turn(&frame));
        }
        let frames = self.scene.views.iter().map(|v| {
            turn(&frame9(&v.camera.cplane))
                .map(frame4)
                .map_err(|_| "CPlane: Rotate failed (degenerate input)".to_string())
        });
        let frames = frames.collect();
        self.cplane_all(
            frames,
            "CPlane: construction planes turned in all viewports",
        )
    }

    /// View with All=Yes: every viewport's plane parallel to ITS OWN view, each origin kept,
    /// ONE Undo step.
    fn cplane_all_views(&mut self) -> Changed {
        let frames = self.scene.views.iter().map(|v| {
            let o = v.camera.cplane[0];
            let axis = |a: P3| add(o, camera::rotate(v.camera.rotation, a));
            cplane_3point(o, axis([1.0, 0.0, 0.0]), axis([0.0, 1.0, 0.0]))
                .map(frame4)
                .map_err(|_| "CPlane: View failed (degenerate input)".to_string())
        });
        let frames = frames.collect();
        self.cplane_all(
            frames,
            "CPlane: construction planes set parallel to their views in all viewports",
        )
    }

    /// All=Yes: every viewport's origin moves, each orientation kept, ONE Undo step.
    fn cplane_all_origins(&mut self, q: P3) -> Changed {
        let frames = self.scene.views.iter().map(|v| {
            let mut f = v.camera.cplane;
            f[0] = q;
            Ok(f)
        });
        let frames: Vec<_> = frames.collect();
        self.cplane_all(
            frames,
            "CPlane: construction plane origins set in all viewports",
        )
    }

    /// Through with All=Yes: every viewport's plane moves along ITS OWN normal so its
    /// xy plane passes through `q`, each orientation kept, ONE Undo step.
    fn cplane_all_through(&mut self, q: P3) -> Changed {
        let frames = self.scene.views.iter().map(|v| {
            narwhal_pure_core::cplane_ops::cplane_through(&frame9(&v.camera.cplane), q)
                .map(frame4)
                .map_err(|_| "CPlane: Through failed (degenerate input)".to_string())
        });
        let frames: Vec<_> = frames.collect();
        self.cplane_all(
            frames,
            "CPlane: construction planes moved through the point in all viewports",
        )
    }

    fn cplane_all(&mut self, frames: Vec<Result<[P3; 4], String>>, done: &str) -> Changed {
        self.cplaning = None;
        self.auto_cplane_lift();
        let current: Vec<_> = self.scene.views.iter().map(|v| v.camera.cplane).collect();
        let result = (|| {
            let frames = frames.into_iter().collect::<Result<Vec<_>, String>>()?;
            let a = self
                .history
                .authority
                .as_mut()
                .ok_or("CPlane: no native document")?;
            a.doc
                .bind_viewport_cplanes(&current)
                .map_err(|e| e.message().to_string())?;
            let mut tx = a.doc.begin("CPlane");
            for (k, f) in frames.into_iter().enumerate() {
                tx.set_viewport_cplane(k, f)
                    .map_err(|e| e.message().to_string())?;
            }
            tx.commit();
            self.auto_cplane_pause();
            Ok::<_, String>(())
        })();
        match result {
            Ok(()) => {
                self.sync_history_cplanes();
                self.scene.refresh_wires();
                self.hud.cmd.message(done);
            }
            Err(e) => self.hud.cmd.message(e),
        }
        self.sync();
        changed()
    }

    /// `CPlane Redo`: the shared history's next step, only when it is a CPlane change
    /// of THIS viewport (`all`: of any viewport).
    fn cplane_redo(&mut self, pane: usize, all: bool) -> Changed {
        let next = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.redo_name().map(str::to_string));
        let before = self.own_cplanes();
        let msg = if next.as_deref() != Some("CPlane") || !self.history.redo(&mut self.scene.doc) {
            if all {
                "CPlane: nothing to Redo"
            } else {
                "CPlane: nothing to Redo for this viewport"
            }
        } else {
            self.sync_history_cplanes();
            if all {
                "CPlane: re-applied construction planes"
            } else if self.own_cplanes()[pane] != before[pane] {
                "CPlane: re-applied construction plane"
            } else {
                self.history.undo(&mut self.scene.doc);
                self.sync_history_cplanes();
                "CPlane: the next construction plane change belongs to another viewport"
            }
        };
        self.scene.refresh_wires();
        self.hud.cmd.message(msg);
        self.sync();
        changed()
    }

    /// Curve: the picked curve, then a point on it.
    fn cplane_curve_pick(&mut self, id: [u8; 16]) -> Changed {
        let is_curve = self
            .scene
            .doc
            .objects
            .iter()
            .any(|o| o.id == id && matches!(o.geometry, Geometry::Curve(_)));
        if !is_curve {
            self.hud
                .cmd
                .message("CPlane: Curve option requires a curve (that object is not one)");
            return changed();
        }
        if let Some(p) = &mut self.cplaning {
            p.curve = Some(id);
        }
        self.cplane_prompt();
        changed()
    }

    /// Curve: the plane perpendicular to the curve at its exact closest point to `q`
    /// (`cplane_curve_perp`: X from the current CPlane X).
    fn cplane_curve_at(&mut self, id: [u8; 16], q: P3) -> Changed {
        let k = self
            .cplaning
            .as_ref()
            .map_or(self.scene.active, |p| p.viewport);
        let hint = self.scene.views[k].camera.cplane[1];
        let Some(Geometry::Curve(c)) = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id)
            .map(|o| o.geometry.clone())
        else {
            return self.cplane_result("Curve", Err(0));
        };
        let r = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
            .ok_or(0)
            .and_then(|n| {
                let hit = narwhal_pure_core::nearest::search(&n, q, false);
                let [pt, tan] = n.point_and_tangent(hit.t);
                narwhal_pure_core::cplane_ops::cplane_from_xz(pt, hint, tan)
            });
        self.cplane_result("Curve", r)
    }

    /// Surface: the picked surface, polysurface or solid, then a point on it.
    fn cplane_surface_pick(&mut self, id: [u8; 16]) -> Changed {
        let is_surface = self.scene.doc.objects.iter().any(|o| {
            o.id == id && matches!(o.geometry, Geometry::Brep { .. } | Geometry::Solid(_))
        });
        if !is_surface {
            self.hud
                .cmd
                .message("CPlane: Surface option requires a surface (that object is not one)");
            return changed();
        }
        if let Some(p) = &mut self.cplaning {
            p.curve = Some(id);
        }
        self.cplane_prompt();
        changed()
    }

    /// Surface: the tangent plane at the exact closest point of the object's OCCT shape
    /// to `q` (`occt_backend.nearest_face_frame`, trim-aware; never a display mesh), X
    /// along du (`cplane_surface_tangent`). IgnoreTrims: of that face's whole surface.
    fn cplane_surface_at(&mut self, id: [u8; 16], q: P3) -> Changed {
        let whole = self.cplaning.as_ref().is_some_and(|p| p.ignore_trims);
        let info = self
            .history
            .authority
            .as_ref()
            .ok_or_else(|| "no document".to_string())
            .and_then(|a| {
                a.doc
                    .exact_shape_of(narwhal_host_document::Id(id))
                    .map_err(|e| e.message().to_string())
            })
            .and_then(|bytes| {
                if whole {
                    crate::exact::nearest_surface_frame(&bytes, q)
                } else {
                    crate::exact::nearest_face_frame(&bytes, q)
                }
            });
        let frame = match info {
            Ok(Some([pt, du, dv, n])) => {
                let len = |v: P3| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                let finite = [pt, du, dv, n].iter().flatten().all(|c| c.is_finite());
                if finite && len(n) > 1e-12 && len(du) > 1e-12 {
                    narwhal_pure_core::cplane_ops::cplane_surface_tangent(pt, du, dv, n)
                        .map_err(|_| "degenerate input".to_string())
                } else {
                    Err("degenerate surface point (zero-length or non-finite normal/du)".into())
                }
            }
            Ok(None) => {
                self.cplaning = None;
                self.hud
                    .cmd
                    .message("CPlane: Surface option requires a surface (that object is not one)");
                self.sync();
                return changed();
            }
            Err(e) => Err(e),
        };
        match frame {
            Ok(f) => {
                let [o, x, y, z] = frame4(f);
                let flip = self.cplaning.as_ref().is_some_and(|p| p.flip);
                let n = |v: P3| [-v[0], -v[1], -v[2]];
                self.cplane_apply(if flip {
                    [o, x, n(y), n(z)]
                } else {
                    [o, x, y, z]
                })
            }
            Err(e) => {
                self.cplaning = None;
                self.hud
                    .cmd
                    .message(format!("CPlane: Surface failed ({e})"));
                self.sync();
                changed()
            }
        }
    }

    fn cplane_three(&mut self, a: P3, b: P3, c: P3) -> Changed {
        match cplane_3point(a, b, c) {
            Ok(f) => {
                let z = narwhal_pure_core::cplane::cross(f.xaxis, f.yaxis).expect("finite frame");
                self.cplane_apply([f.origin, f.xaxis, f.yaxis, z])
            }
            Err(_) => {
                // Keep the first two points so a degenerate third pick can be retried.
                if let Some(p) = &mut self.cplaning {
                    p.points.truncate(2);
                }
                self.hud
                    .cmd
                    .message("CPlane: coincident or collinear points cannot define a plane");
                changed()
            }
        }
    }

    fn cplane_point(&mut self, q: P3) -> Changed {
        let Some(p) = &mut self.cplaning else {
            return changed();
        };
        if p.mode == Mode::Mobile {
            return self.mplane_point(q);
        }
        if p.mode == Mode::Origin {
            if p.all {
                return self.cplane_all_origins(q);
            }
            let mut frame = self.scene.views[p.viewport].camera.cplane;
            frame[0] = q;
            return self.cplane_apply(frame);
        }
        let frame = frame9(&self.scene.views[p.viewport].camera.cplane);
        if p.mode == Mode::Through && p.all {
            return self.cplane_all_through(q);
        }
        if p.mode == Mode::Through {
            return self.cplane_result(
                "Through",
                narwhal_pure_core::cplane_ops::cplane_through(&frame, q),
            );
        }
        if p.mode == Mode::Curve {
            return match p.curve {
                Some(id) => self.cplane_curve_at(id, q),
                None => changed(),
            };
        }
        if p.mode == Mode::Surface {
            return match p.curve {
                Some(id) => self.cplane_surface_at(id, q),
                None => changed(),
            };
        }
        if matches!(p.mode, Mode::Vertical | Mode::ZAxis) {
            let Some(&o) = p.points.first() else {
                p.points.push(q);
                self.cplane_prompt();
                return changed();
            };
            let [_, x, _, z] = self.scene.views[p.viewport].camera.cplane;
            return if p.mode == Mode::Vertical {
                // Perpendicular to the current plane: X toward the pick projected into the
                // current plane, Y along the current Z.
                let d = sub(q, o);
                let h = dot(d, z);
                let xq = [q[0] - z[0] * h, q[1] - z[1] * h, q[2] - z[2] * h];
                self.cplane_three(o, xq, add(o, z))
            } else {
                // Z toward the pick; X from the current X (as Curve does).
                self.cplane_result(
                    "ZAxis",
                    narwhal_pure_core::cplane_ops::cplane_from_xz(o, x, sub(q, o)),
                )
            };
        }
        if p.mode == Mode::Rotate {
            p.points.push(q);
            match p.points.len() {
                3 => p.rotate_ref = true,
                4 => {
                    let [a, b, r1, r2] = [p.points[0], p.points[1], p.points[2], p.points[3]];
                    return self.cplane_turn(|f| {
                        narwhal_pure_core::cplane_ops::cplane_rotate_axis_ref(f, a, b, r1, r2)
                    });
                }
                _ => {}
            }
            self.cplane_prompt();
            return changed();
        }
        p.points.push(q);
        if p.points.len() == 3 {
            let [a, b, c] = [p.points[0], p.points[1], p.points[2]];
            return self.cplane_three(a, b, c);
        }
        self.cplane_prompt();
        changed()
    }

    fn cplane_face(&mut self, id: u128, index: u32) -> Changed {
        let result = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| u128::from_le_bytes(o.id) == id)
            .ok_or_else(|| "picked object is gone".to_string())
            .and_then(|o| match &o.geometry {
                Geometry::Solid(s) => crate::exact::face_plane(s, index),
                _ => Err("pick a face of an exact solid; display meshes are not planes".into()),
            });
        match result {
            Ok(Some(frame)) => self.cplane_apply(frame),
            Ok(None) => {
                self.hud
                    .cmd
                    .message("CPlane Object: selected face is not planar");
                changed()
            }
            Err(e) => {
                self.hud.cmd.message(format!("CPlane Object: {e}"));
                changed()
            }
        }
    }

    pub(super) fn cplane_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(p) = &self.cplaning else {
            return changed();
        };
        if self.scene.active != p.viewport {
            self.hud
                .cmd
                .message("Pick in the viewport where the command started");
            return changed();
        }
        if p.mode == Mode::Object {
            let mut sc = crate::mouse::scene(&self.scene, false, &[]);
            for o in &mut sc.objects {
                o.parts.retain(|p| p.kind == PartKind::Face);
            }
            let view = crate::mouse::view(self.scene.camera());
            if let Some(hit) = sc.candidates(&view, [x, y], true).first() {
                if let Key::Part(id, PartKind::Face, index) = hit.key {
                    if let Some(o) = self.scene.doc.objects.get(id as usize) {
                        return self.cplane_face(u128::from_le_bytes(o.id), index);
                    }
                }
            }
        } else if matches!(p.mode, Mode::Curve | Mode::Surface | Mode::Mobile) && p.curve.is_none()
        {
            let (surface, mobile) = (p.mode == Mode::Surface, p.mode == Mode::Mobile);
            if let Some(k) = self.pick_object(x, y) {
                let id = self.scene.doc.objects[k as usize].id;
                return if mobile {
                    self.mplane_object(id)
                } else if surface {
                    self.cplane_surface_pick(id)
                } else {
                    self.cplane_curve_pick(id)
                };
            }
        } else if !matches!(p.mode, Mode::World | Mode::Elevation) {
            if let Some(q) = self.snapped(x, y).map(|s| s.point) {
                return self.cplane_point(q);
            }
        }
        changed()
    }
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    fn close(a: P3, b: P3) {
        for i in 0..3 {
            assert!((a[i] - b[i]).abs() < 1e-12, "{a:?} != {b:?}");
        }
    }

    #[test]
    fn b5_three_picked_points_orthonormal_and_degenerate_retry() {
        let mut a = app();
        typed(&mut a, "CPlane 3Point\n");
        // Exact world picks, including an off-plane third point (e.g. an object snap).
        a.cplane_point([1.0, 2.0, 3.0]);
        a.cplane_point([3.0, 4.0, 3.0]);
        a.cplane_point([5.0, 6.0, 3.0]);
        assert!(a.cplaning.is_some(), "collinear pick must not finish");
        a.cplane_point([1.0, 2.0, 5.0]);
        let f = a.scene.camera().cplane;
        let h = std::f64::consts::FRAC_1_SQRT_2;
        close(f[0], [1.0, 2.0, 3.0]);
        close(f[1], [h, h, 0.0]);
        close(f[2], [0.0, 0.0, 1.0]);
        close(f[3], [h, -h, 0.0]);
        for i in 1..4 {
            for j in 1..4 {
                let dot: f64 = f[i].iter().zip(f[j]).map(|(a, b)| a * b).sum();
                assert!((dot - if i == j { 1.0 } else { 0.0 }).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn b5_three_mouse_picks_use_exact_object_snaps() {
        let mut a = app();
        if !a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        let points = [[1.0, 2.0, 3.0], [3.0, 4.0, 3.0], [1.0, 2.0, 5.0]];
        for p in points {
            a.history.add(&mut a.scene.doc, Geometry::Point(p)).unwrap();
        }
        a.scene.rebuild();
        typed(&mut a, "CPlane 3Point\n");
        for p in points {
            let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
            a.click(x, y);
        }
        assert!(a.cplaning.is_none(), "{:?}", a.hud.cmd.transcript());
        let f = a.scene.camera().cplane;
        let h = std::f64::consts::FRAC_1_SQRT_2;
        close(f[0], points[0]);
        close(f[1], [h, h, 0.0]);
        close(f[2], [0.0, 0.0, 1.0]);
        close(f[3], [h, -h, 0.0]);
    }

    #[test]
    fn b5_viewports_are_independent() {
        let mut a = app();
        let before = a.scene.views.clone();
        typed(&mut a, "CPlane World Right\n");
        for (i, v) in a.scene.views.iter().enumerate() {
            assert_eq!(
                v.camera.cplane,
                if i == a.scene.active {
                    camera::CPLANE_RIGHT
                } else {
                    before[i].camera.cplane
                }
            );
        }
        a.scene.active = 2;
        typed(&mut a, "CPlane Origin w3,4,5\n");
        assert_eq!(a.scene.views[2].camera.cplane[0], [3.0, 4.0, 5.0]);
        assert_eq!(a.scene.views[1].camera.cplane, camera::CPLANE_RIGHT);
        typed(&mut a, "CPlane Undo\n");
        assert_eq!(a.scene.views[2].camera.cplane, before[2].camera.cplane);
        assert_eq!(a.scene.views[1].camera.cplane, camera::CPLANE_RIGHT);
    }

    #[test]
    fn b5_ten_changes_ten_undos_and_cancel() {
        let mut a = app();
        let original = a.scene.camera().cplane;
        for i in 1..=10 {
            typed(&mut a, &format!("CPlane Origin w{i},2,3\n"));
        }
        for _ in 0..10 {
            typed(&mut a, "CPlane Undo\n");
        }
        assert_eq!(a.scene.camera().cplane, original);
        typed(&mut a, "CPlane Undo\n");
        assert_eq!(
            a.scene.camera().cplane,
            original,
            "an eleventh CPlane Undo is refused"
        );
        typed(&mut a, "CPlane 3Point\n1,2,3\n\u{1b}");
        assert!(a.cplaning.is_none());
        assert_eq!(a.scene.camera().cplane, original);
    }

    #[test]
    fn b5_line_after_rotated_cplane_uses_plane_coordinates() {
        let mut a = app();
        typed(
            &mut a,
            "CPlane 3Point\nw1,2,3\nw3,4,3\nw1,2,5\nLine\n0,0,0\n2,0,0\n",
        );
        let Geometry::Curve(c) = &a.scene.doc.objects.last().expect("Line committed").geometry
        else {
            panic!("curve");
        };
        let h = std::f64::consts::SQRT_2;
        close([c.cvs[0], c.cvs[1], c.cvs[2]], [1.0, 2.0, 3.0]);
        close([c.cvs[4], c.cvs[5], c.cvs[6]], [1.0 + h, 2.0 + h, 3.0]);
    }

    #[test]
    fn b5_view_keeps_origin_and_world_interactive() {
        let mut a = app();
        typed(&mut a, "CPlane Origin w3,4,5\nCPlane View\n");
        close(a.scene.camera().cplane[0], [3.0, 4.0, 5.0]);
        let x = camera::rotate(a.scene.camera().rotation, [1.0, 0.0, 0.0]);
        close(
            a.scene.camera().cplane[1],
            narwhal_pure_core::cplane::normalize(x).unwrap(),
        );
        typed(&mut a, "CPlane World\nFront\n");
        assert_eq!(a.scene.camera().cplane, camera::CPLANE_FRONT);
    }

    #[cfg(feature = "exact")]
    #[test]
    fn b5_object_picks_exact_box_top_not_display_triangles() {
        let mut a = app();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#.into(),
                )),
            )
            .unwrap();
        a.scene.rebuild();
        a.scene.camera_mut().set_named("Top");
        let original = a.scene.doc.objects[0].clone();
        typed(&mut a, "CPlane Object\n");
        let (x, y) = crate::snap::project(a.scene.camera(), [2.0, 2.0, 4.0]).unwrap();
        a.click(x, y);
        assert!(a.cplaning.is_none(), "{:?}", a.hud.cmd.transcript());
        let f = a.scene.camera().cplane;
        close(f[0], [0.0, 0.0, 4.0]);
        close(f[1], [1.0, 0.0, 0.0]);
        close(f[2], [0.0, 1.0, 0.0]);
        close(f[3], [0.0, 0.0, 1.0]);
        // Destroy all display triangles: the same topology query must still be exact.
        std::sync::Arc::make_mut(&mut a.scene.shaded)
            .triangles
            .clear();
        let id = u128::from_le_bytes(original.id);
        let Geometry::Solid(s) = &original.geometry else {
            panic!("solid");
        };
        let index = (0..6)
            .find(|i| crate::exact::face_plane(s, *i).unwrap().unwrap()[0][2] == 4.0)
            .unwrap();
        typed(&mut a, "CPlane World Top\nCPlane Object\n");
        a.cplane_face(id, index);
        close(a.scene.camera().cplane[0], [0.0, 0.0, 4.0]);
        assert_eq!(a.scene.doc.objects[0].id, original.id);
    }

    #[test]
    fn b5_cplane_is_one_step_of_the_shared_document_history() {
        use narwhal_ui_core::routing::{Key, CTRL};
        let mut a = app();
        let original = a.scene.camera().cplane;
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "Line\n0,0,0\n2,0,0\n");
        let n = steps(&a);
        typed(&mut a, "CPlane 3Point\nw1,2,3\nw3,4,3\nw1,2,5\n");
        let rotated = a.scene.camera().cplane;
        assert_ne!(rotated, original);
        assert_eq!(
            steps(&a),
            n + 1,
            "one CPlane change is exactly one Undo step"
        );
        typed(&mut a, "Line\n0,0,0\n2,0,0\n");
        // Ctrl+Z walks the same history: Line, then the CPlane, then the first Line.
        a.key(Key::Z, CTRL, "z");
        assert_eq!(a.scene.camera().cplane, rotated);
        assert_eq!(a.scene.doc.objects.len(), 1);
        a.key(Key::Z, CTRL, "z");
        assert_eq!(a.scene.camera().cplane, original);
        assert_eq!(a.scene.doc.objects.len(), 1);
        a.key(Key::Y, CTRL, "y");
        assert_eq!(a.scene.camera().cplane, rotated, "Redo restores the CPlane");
        // CPlane Undo refuses a non-CPlane step instead of undoing geometry.
        typed(&mut a, "Line\n0,0,0\n2,0,0\n");
        typed(&mut a, "CPlane Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(a.scene.camera().cplane, rotated);
    }

    #[test]
    fn v13_options_world_elevation_through_rotate_curve_all_redo() {
        let mut a = app();
        let last = |a: &App| a.hud.cmd.transcript().last().cloned().unwrap_or_default();
        typed(&mut a, "CPlane\n");
        assert_eq!(
            last(&a),
            "CPlane origin <0.000,0.000,0.000> ( All=No  Curve  Elevation  Gumball  Object  \
             Rotate  Surface  Through  View  World  Vertical  ZAxis  3Point  Undo  Redo ):"
        );
        typed(&mut a, "\n");
        assert!(a.cplaning.is_none(), "Enter keeps the plane");
        typed(&mut a, "CPlane\nWorld\nBa\n");
        close(a.scene.camera().cplane[3], [0.0, 1.0, 0.0]);
        typed(&mut a, "CPlane World Top\n");
        // Elevation keeps the command running at the origin prompt.
        typed(&mut a, "CPlane\nElevation\n5\n");
        close(a.scene.camera().cplane[0], [0.0, 0.0, 5.0]);
        assert!(a.cplaning.is_some());
        typed(&mut a, "\n");
        typed(&mut a, "CPlane\nThrough\nw7,8,-2\n");
        close(a.scene.camera().cplane[0], [0.0, 0.0, -2.0]);
        // Rotate 90 degrees about world Z: X becomes Y.
        typed(&mut a, "CPlane\nRotate\nw0,0,0\nw0,0,1\n90\n");
        let f = a.scene.camera().cplane;
        assert!((f[1][1] - 1.0).abs() < 1e-12, "{f:?}");
        // ...and back by two reference points.
        typed(&mut a, "CPlane\nRotate\nw0,0,0\nw0,0,1\nw0,1,0\nw1,0,0\n");
        let f = a.scene.camera().cplane;
        assert!((f[1][0] - 1.0).abs() < 1e-12, "{f:?}");
        // Curve: perpendicular to a line along X at its exact closest point.
        typed(&mut a, "Line\nw0,0,0\nw10,0,0\n");
        let name = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("CPlane\nCurve\n{name}\nw3,4,0\n"));
        let f = a.scene.camera().cplane;
        close(f[0], [3.0, 0.0, 0.0]);
        close(f[3], [1.0, 0.0, 0.0]);
        // All=Yes moves every origin as one Undo step; Redo re-applies it.
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n = steps(&a);
        typed(&mut a, "CPlane\nAll\nw1,2,3\n");
        assert_eq!(steps(&a), n + 1);
        for v in &a.scene.views {
            close(v.camera.cplane[0], [1.0, 2.0, 3.0]);
        }
        typed(&mut a, "CPlane Undo\n");
        typed(&mut a, "CPlane Redo\n");
        assert_eq!(last(&a), "CPlane: re-applied construction plane");
        close(a.scene.camera().cplane[0], [1.0, 2.0, 3.0]);
    }

    /// Gumball: the plane of the Gumball as drawn (origin at the selection centre, axes
    /// the turned frame); with nothing selected there is no Gumball and it is refused.
    #[test]
    fn gumball_option_takes_the_drawn_gumball_frame() {
        let mut a = app();
        let last = |a: &App| a.hud.cmd.transcript().last().cloned().unwrap_or_default();
        let before = a.scene.camera().cplane;
        typed(&mut a, "CPlane Gumball\n");
        assert_eq!(
            last(&a),
            "CPlane: Gumball option requires an active gumball frame (unavailable)"
        );
        assert_eq!(a.scene.camera().cplane, before);
        typed(&mut a, "Line\nw0,0,0\nw4,0,2\n");
        a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
        let h = std::f64::consts::FRAC_1_SQRT_2;
        a.gum_menu.turn = Some([[h, h, 0.0], [-h, h, 0.0], [0.0, 0.0, 1.0]]);
        a.sync();
        let w = a.gumball_widget(a.scene.active).expect("a Gumball");
        typed(&mut a, "CPlane Gumball\n");
        let f = a.scene.camera().cplane;
        close(f[0], w.frame.origin);
        close(f[0], [2.0, 0.0, 1.0]);
        close(f[1], [h, h, 0.0]);
        close(f[2], [-h, h, 0.0]);
        close(f[3], [0.0, 0.0, 1.0]);
        assert_eq!(last(&a), "CPlane: construction plane set");
    }

    /// Surface: the tangent plane at the exact closest point on a cylinder's OCCT shape
    /// (radius 2 about world Z): origin on the wall, Z radial; a curve is refused.
    #[test]
    #[cfg(feature = "exact")]
    fn surface_option_uses_the_exact_surface() {
        let mut a = app();
        let last = |a: &App| a.hud.cmd.transcript().last().cloned().unwrap_or_default();
        typed(&mut a, "CPlane World Top\n");
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        let cyl = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, "Line\nw0,0,0\nw1,0,0\n");
        let line = a.scene.doc.objects.last().unwrap().id_string();
        let before = a.scene.camera().cplane;
        typed(&mut a, &format!("CPlane\nSurface\n{line}\n"));
        assert_eq!(
            last(&a),
            "CPlane: Surface option requires a surface (that object is not one)"
        );
        assert_eq!(a.scene.camera().cplane, before);
        typed(&mut a, "\u{1b}");
        typed(&mut a, &format!("CPlane\nSurface\n{cyl}\n"));
        assert_eq!(
            last(&a),
            "Point on surface for CPlane ( Flip  IgnoreTrims=No ):"
        );
        typed(&mut a, "w0,9,2.5\n");
        let f = a.scene.camera().cplane;
        let near = |p: P3, q: P3| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-7);
        assert!(near(f[0], [0.0, 2.0, 2.5]), "{f:?}");
        assert!(near(f[3], [0.0, 1.0, 0.0]), "outward radial normal: {f:?}");
        assert!(a.cplaning.is_none());
    }
}

#[cfg(test)]
mod b17_tests {
    use super::*;
    use crate::app::tests::{app, typed};
    fn near(a: P3, b: P3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-12)
    }

    /// Vertical: perpendicular to the current plane (Y = old Z), X toward the pick
    /// projected into the current plane; ZAxis: Z toward the pick, X from the old X.
    #[test]
    fn vertical_and_zaxis_options() {
        let mut a = app();
        typed(&mut a, "CPlane World Top\n");
        typed(&mut a, "CPlane\nVertical\n");
        let last = |a: &App| a.hud.cmd.transcript().last().cloned().unwrap_or_default();
        assert_eq!(last(&a), "Origin of vertical CPlane:");
        typed(&mut a, "w1,2,3\n");
        assert_eq!(last(&a), "X axis direction:");
        typed(&mut a, "w1,7,9\n");
        let f = a.scene.camera().cplane;
        assert!(a.cplaning.is_none());
        assert!(near(f[0], [1.0, 2.0, 3.0]), "{f:?}");
        assert!(near(f[1], [0.0, 1.0, 0.0]), "{f:?}");
        assert!(near(f[2], [0.0, 0.0, 1.0]), "{f:?}");
        assert!(near(f[3], [1.0, 0.0, 0.0]), "{f:?}");
        typed(&mut a, "CPlane World Top\nCPlane\nZAxis\nw1,2,3\n");
        assert_eq!(last(&a), "Z axis direction:");
        typed(&mut a, "w1,2,-4\n");
        let f = a.scene.camera().cplane;
        assert!(near(f[0], [1.0, 2.0, 3.0]), "{f:?}");
        assert!(near(f[1], [1.0, 0.0, 0.0]), "{f:?}");
        assert!(near(f[3], [0.0, 0.0, -1.0]), "{f:?}");
        assert!(near(f[2], [0.0, -1.0, 0.0]), "{f:?}");
    }

    /// Through with All=Yes: each viewport moves along its own normal, ONE Undo step.
    #[test]
    fn through_all_moves_every_plane_along_its_own_normal() {
        let mut a = app();
        let before: Vec<_> = a.scene.views.iter().map(|v| v.camera.cplane).collect();
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n = steps(&a);
        typed(&mut a, "CPlane\nAll=Yes\nThrough\nw7,8,9\n");
        assert!(a.cplaning.is_none());
        assert_eq!(steps(&a), n + 1);
        for (v, b) in a.scene.views.iter().zip(&before) {
            let [o, x, y, z] = v.camera.cplane;
            assert_eq!([x, y, z], [b[1], b[2], b[3]], "orientation kept");
            let d = dot(sub([7.0, 8.0, 9.0], o), z);
            assert!(d.abs() < 1e-12, "plane passes through the point: {o:?}");
            let moved = sub(o, b[0]);
            let along = dot(moved, z);
            assert!(near(moved, [z[0] * along, z[1] * along, z[2] * along]));
        }
        assert!(a
            .scene
            .views
            .iter()
            .any(|v| v.camera.cplane != before[0] && v.camera.cplane[0] != before[0][0]));
    }

    /// Surface Flip reverses the tangent plane: Z and Y negated, X and origin kept.
    #[test]
    #[cfg(feature = "exact")]
    fn surface_flip_reverses_the_normal() {
        let mut a = app();
        typed(&mut a, "CPlane World Top\nCylinder\n0,0,0\n2\n5\n");
        let cyl = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("CPlane\nSurface\nFlip\n{cyl}\nw0,9,2.5\n"));
        let f = a.scene.camera().cplane;
        let close = |p: P3, q: P3| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-7);
        assert!(close(f[0], [0.0, 2.0, 2.5]), "{f:?}");
        assert!(
            close(f[3], [0.0, -1.0, 0.0]),
            "flipped inward normal: {f:?}"
        );
        let z = narwhal_pure_core::cplane::cross(f[1], f[2]).unwrap();
        assert!(close(z, f[3]), "right-handed after flip: {f:?}");
    }
}

#[cfg(test)]
mod copy_cplane_tests {
    use super::super::tests::{app, typed};
    use super::*;

    /// Rotate the active viewport's plane, copy: every viewport has exactly it, as one
    /// Undo step; a second run changes nothing and records none; a word is refused.
    #[test]
    fn copy_cplane_to_all_is_one_step() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let k = a.scene.active;
        let frame = [
            [1.0, 2.0, 3.0],
            [0.0, 1.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        a.set_viewport_cplane(k, frame).unwrap();
        let before: Vec<_> = a.scene.views.iter().map(|v| v.camera.cplane).collect();
        assert!(before.len() > 1 && before.iter().filter(|p| **p == frame).count() == 1);
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n = undos(&a);
        typed(&mut a, "CopyCPlaneToAll Please\n");
        assert_eq!(
            a.hud.cmd.transcript().last().unwrap(),
            "CopyCPlaneToAll: unknown option 'Please' (it takes none)"
        );
        assert_eq!(undos(&a), n);
        typed(&mut a, "CopyCPlaneToAll\n");
        assert!(a.scene.views.iter().all(|v| v.camera.cplane == frame));
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "CopyCPlaneToAll\n");
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        let after: Vec<_> = a.scene.views.iter().map(|v| v.camera.cplane).collect();
        assert_eq!(after, before);
    }
}

/// #63: All=Yes with every option, and Surface IgnoreTrims.
#[cfg(test)]
mod all_and_trims_tests {
    use super::super::tests::{app, typed};
    use super::*;

    const Q: [[f64; 3]; 2] = [[1.0, 2.0, 3.0], [1.0, 7.0, 3.0]];

    fn near(a: &[P3; 4], b: &[P3; 4]) -> bool {
        (0..12).all(|i| (a[i / 3][i % 3] - b[i / 3][i % 3]).abs() < 1e-9)
    }
    fn planes(a: &App) -> Vec<[P3; 4]> {
        a.scene.views.iter().map(|v| v.camera.cplane).collect()
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    /// The last message of the command that is no prompt.
    fn said(a: &App) -> String {
        let all = a.hud.cmd.transcript();
        let last = all.iter().rev().find(|l| l.starts_with("CPlane: "));
        last.cloned().unwrap_or_default()
    }
    /// Four viewports, each with an origin and a direction of its own.
    fn four() -> App {
        let mut a = app();
        let world = ["Top", "Front", "Right", "Bottom"].map(|n| WORLD.iter().find(|w| w.0 == n));
        assert_eq!(a.scene.views.len(), 4);
        for (k, w) in world.into_iter().enumerate() {
            let [_, x, y, z] = w.unwrap().1;
            let o = [k as f64, 10.0 * k as f64, -1.0];
            a.set_viewport_cplane(k, [o, x, y, z]).unwrap();
        }
        a
    }
    /// Types `line`, expects one Undo step that gives every viewport its `want`, and that
    /// Undo and Redo bring all of them back and forth.
    fn step(a: &mut App, line: &str, want: &[[P3; 4]]) {
        let (before, n) = (planes(a), undos(a));
        assert!(
            before.iter().zip(want).filter(|(b, w)| !near(b, w)).count() > 1,
            "{line:?}: more than one viewport has to change"
        );
        typed(a, line);
        for (k, (f, w)) in planes(a).iter().zip(want).enumerate() {
            assert!(near(f, w), "{line:?}, viewport {k}: {f:?} != {w:?}");
        }
        assert_eq!(undos(a), n + 1, "{line:?}: one Undo step");
        typed(a, "\u{1b}Undo\n");
        assert_eq!(planes(a), before, "{line:?}: undone");
        typed(a, "Redo\n");
        assert!(planes(a).iter().zip(want).all(|(f, w)| near(f, w)));
        typed(a, "Undo\n");
    }

    #[test]
    fn all_elevation_and_rotate_move_every_plane_its_own_way() {
        let mut a = four();
        let old = planes(&a);
        // Along each plane's own normal: +z, -y, +x, -z.
        let along = [[0., 0., 5.], [0., -5., 0.], [5., 0., 0.], [0., 0., -5.]];
        let want: Vec<_> = old
            .iter()
            .zip(along)
            .map(|(f, d)| [add(f[0], d), f[1], f[2], f[3]])
            .collect();
        step(&mut a, "CPlane\nAll=Yes\nElevation=5\n", &want);
        step(&mut a, "CPlane\nAll=Yes\nElevation\n5\n", &want);
        // The command stays at its prompt, still with All=Yes.
        typed(&mut a, "CPlane\nAll=Yes\nElevation=5\n");
        let last = a.hud.cmd.transcript().last().cloned().unwrap();
        assert!(last.contains("( All=Yes  Curve"), "{last}");
        typed(&mut a, "Elevation=-5\n\n");
        assert!(a.cplaning.is_none());
        assert!(planes(&a).iter().zip(&old).all(|(f, w)| near(f, w)));
        // A quarter turn about the vertical through (1, 0): (x, y) to (1 - y, x - 1).
        let turn = |[x, y, z]: P3| [-y, x, z];
        let want: Vec<_> = old
            .iter()
            .map(|f| {
                let o = add(turn(sub(f[0], [1., 0., 0.])), [1., 0., 0.]);
                [o, turn(f[1]), turn(f[2]), turn(f[3])]
            })
            .collect();
        let axis = "CPlane\nAll=Yes\nRotate\nw1,0,0\nw1,0,1\n";
        step(&mut a, &format!("{axis}90\n"), &want);
        step(&mut a, &format!("{axis}w3,0,0\nw1,4,0\n"), &want);
    }

    #[test]
    fn all_view_makes_each_plane_parallel_to_its_own_view() {
        let mut a = four();
        for (k, name) in ["Right", "Top", "Front", "Left"].into_iter().enumerate() {
            a.scene.views[k].camera.set_named(name);
        }
        // Setting a view may set its plane: back to four of their own.
        let old = planes(&four());
        for (k, f) in old.iter().enumerate() {
            a.set_viewport_cplane(k, *f).unwrap();
        }
        // The axes of the picture: to the right, up and towards the eye.
        let axes: [[P3; 3]; 4] = [
            [[0., 1., 0.], [0., 0., 1.], [1., 0., 0.]],
            [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
            [[1., 0., 0.], [0., 0., 1.], [0., -1., 0.]],
            [[0., -1., 0.], [0., 0., 1.], [-1., 0., 0.]],
        ];
        let want: Vec<_> = old
            .iter()
            .zip(axes)
            .map(|(f, [x, y, z])| [f[0], x, y, z])
            .collect();
        step(&mut a, "CPlane\nAll=Yes\nView\n", &want);
    }

    /// An option that makes a plane by itself gives it to every viewport.
    #[test]
    fn all_gives_a_plane_made_by_an_option_to_every_viewport() {
        let mut a = four();
        typed(&mut a, "CPlane World Top\nLine\nw0,0,0\nw10,0,0\n");
        let line = a.scene.doc.objects.last().unwrap().id_string();
        let (x, y, z) = ([1., 0., 0.], [0., 1., 0.], [0., 0., 1.]);
        let back = |v: P3| [-v[0], -v[1], -v[2]];
        let p = "CPlane\nAll=Yes\n";
        for (rest, want) in [
            ("World\nFront\n".to_string(), [[0.; 3], x, z, back(y)]),
            ("3Point\nw1,2,3\nw1,7,3\nw1,2,9\n".into(), [Q[0], y, z, x]),
            ("ZAxis\nw1,2,3\nw1,7,3\n".into(), [Q[0], x, back(z), y]),
            ("Vertical\nw1,2,3\nw1,7,3\n".into(), [Q[0], y, z, x]),
            (format!("Curve\n{line}\nw3,4,0\n"), [[3., 0., 0.], y, z, x]),
        ] {
            let all = vec![want; 4];
            let was = a.scene.camera().cplane;
            step(&mut a, &format!("{p}{rest}"), &all);
            // Without All only the active viewport takes it.
            let mut one = planes(&a);
            one[a.scene.active] = want;
            typed(&mut a, &format!("CPlane\n{rest}"));
            assert!(planes(&a).iter().zip(&one).all(|(f, w)| near(f, w)));
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.camera().cplane, was);
        }
        // Gumball: the turned frame at the middle of the line.
        a.scene.selected = vec![0];
        a.gum_menu.turn = Some([y, back(x), z]);
        a.sync();
        let want = [[5., 0., 0.], y, back(x), z];
        step(&mut a, &format!("{p}Gumball\n"), &[want; 4]);
    }

    /// Undo and Redo with All=Yes: the last CPlane step of whichever viewport, and nothing
    /// that is no CPlane step.
    #[test]
    fn all_undo_and_redo_walk_the_steps_of_every_viewport() {
        let mut a = four();
        let old = planes(&a);
        let other = (a.scene.active + 1) % 4;
        let moved = [[9., 9., 9.], old[other][1], old[other][2], old[other][3]];
        a.set_viewport_cplane(other, moved).unwrap();
        let new = planes(&a);
        typed(&mut a, "CPlane Undo\n");
        assert!(said(&a).contains("belongs to another viewport"));
        assert_eq!(planes(&a), new);
        typed(&mut a, "CPlane All=Yes Undo\n");
        assert_eq!(said(&a), "CPlane: restored previous construction planes");
        assert_eq!(planes(&a), old);
        typed(&mut a, "CPlane Redo\n");
        assert!(said(&a).contains("belongs to another viewport"));
        assert_eq!(planes(&a), old);
        typed(&mut a, "CPlane All=Yes Redo\n");
        assert_eq!(said(&a), "CPlane: re-applied construction planes");
        assert_eq!(planes(&a), new);
        typed(&mut a, "CPlane All=Yes Redo\n");
        assert_eq!(said(&a), "CPlane: nothing to Redo");
        typed(&mut a, "Line\n0,0,0\n2,0,0\nCPlane All=Yes Undo\n");
        assert!(said(&a).contains("not a construction plane change"));
        assert_eq!((a.scene.doc.objects.len(), planes(&a)), (1, new));
    }

    /// If one viewport cannot take its plane, none changes and the reason is named.
    #[test]
    fn all_changes_every_viewport_or_none() {
        let mut a = four();
        let last = a.scene.views.len() - 1;
        let [_, x, y, z] = camera::CPLANE_TOP;
        a.set_viewport_cplane(last, [[0., 0., 1.7e308], x, y, z])
            .unwrap();
        let (old, n) = (planes(&a), undos(&a));
        typed(&mut a, "CPlane\nAll=Yes\nElevation=1e308\n");
        assert_eq!((planes(&a), undos(&a)), (old.clone(), n));
        let all = a.hud.cmd.transcript();
        assert!(
            !all.iter()
                .any(|l| l.contains("planes moved along their normals")),
            "{all:?}"
        );
        typed(
            &mut a,
            "\u{1b}CPlane\nAll=Yes\nRotate\nw1,0,0\nw1,0,0\n90\n",
        );
        assert_eq!(said(&a), "CPlane: Rotate failed (degenerate input)");
        assert_eq!((planes(&a), undos(&a)), (old.clone(), n));
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "CPlane All=Yes Gumball\n");
        assert!(said(&a).contains("requires an active gumball frame"));
        assert_eq!((planes(&a), undos(&a)), (old, n));
    }

    /// The prompt shows IgnoreTrims, it takes Yes, No and nothing else, and starts at No.
    #[test]
    fn ignore_trims_is_an_option_of_the_surface_prompt() {
        let mut a = app();
        let shown = |a: &App| a.hud.cmd.transcript().last().cloned().unwrap();
        typed(&mut a, "CPlane\nSurface\n");
        for (word, now) in [
            ("", "No"),
            ("IgnoreTrims", "Yes"),
            ("ig", "No"),
            ("IgnoreTrims=Yes", "Yes"),
            ("ignoretrims=y", "Yes"),
            ("IgnoreTrims=maybe", "Yes"),
            ("IgnoreTrims=No", "No"),
            ("_IgnoreTrims=Yes", "Yes"),
        ] {
            if !word.is_empty() {
                typed(&mut a, &format!("{word}\n"));
            }
            let want = format!("Select surface ( Flip  IgnoreTrims={now} ):");
            assert_eq!(shown(&a), want, "{word}");
        }
        assert_eq!(said(&a), "CPlane: IgnoreTrims is Yes or No");
        typed(&mut a, "\u{1b}CPlane\nSurface\n");
        assert_eq!(shown(&a), "Select surface ( Flip  IgnoreTrims=No ):");
    }

    /// A solid, a surface with a hole, a bent surface that ends, and All with a face and a
    /// surface. Expected planes by hand.
    #[cfg(feature = "exact")]
    #[test]
    fn surface_ignore_trims_uses_the_whole_surface_of_the_nearest_face() {
        let mut a = app();
        let close = |a: &App, want: [P3; 4]| {
            let f = a.scene.camera().cplane;
            let same = (0..12).all(|i| (f[i / 3][i % 3] - want[i / 3][i % 3]).abs() < 1e-7);
            assert!(same, "{f:?} != {want:?}");
        };
        let (x, y, z) = ([1., 0., 0.], [0., 1., 0.], [0., 0., 1.]);
        let back = |v: P3| [-v[0], -v[1], -v[2]];
        typed(&mut a, "CPlane World Top\nCylinder\n0,0,0\n2\n5\n");
        let cylinder = a.scene.doc.objects.last().unwrap().id_string();
        let pick = |a: &mut App, options: &str, name: &str, q: &str| {
            let n = undos(a);
            typed(a, &format!("CPlane\nSurface\n{options}{name}\n{q}\n"));
            assert!(a.cplaning.is_none(), "{:?}", a.hud.cmd.transcript());
            assert_eq!(undos(a), n + 1);
        };
        // Above the wall: on the rim, or as high as the pick. X runs around the cylinder.
        pick(&mut a, "", &cylinder, "w0,9,20");
        assert!((a.scene.camera().cplane[0][2] - 5.0).abs() < 1e-7);
        pick(&mut a, "IgnoreTrims=Yes\n", &cylinder, "w0,9,20");
        close(&a, [[0., 2., 20.], back(x), z, y]);
        pick(&mut a, "IgnoreTrims=Yes\nFlip\n", &cylinder, "w0,9,20");
        close(&a, [[0., 2., 20.], back(x), back(z), back(y)]);
        // Given after the surface.
        typed(&mut a, &format!("CPlane\nSurface\n{cylinder}\n"));
        typed(&mut a, "IgnoreTrims\nw0,-9,-20\n");
        close(&a, [[0., -2., -20.], x, z, back(y)]);
        // Every viewport takes it.
        typed(&mut a, "CPlane World Top\n");
        let want = [[0., 2., 20.], back(x), z, y];
        typed(&mut a, "CPlane\nAll=Yes\nSurface\nIgnoreTrims=Yes\n");
        typed(&mut a, &format!("{cylinder}\nw0,9,20\n"));
        assert_eq!(planes(&a).len(), 4);
        for f in planes(&a) {
            assert!((0..12).all(|i| (f[i / 3][i % 3] - want[i / 3][i % 3]).abs() < 1e-7));
        }
        // A flat ring: the pick is over its hole.
        typed(&mut a, "CPlane World Top\nCircle\nw20,0,0\n1\n");
        let inner = a.scene.doc.objects.len() as u32 - 1;
        typed(&mut a, "Circle\nw20,0,0\n3\n");
        a.scene.selected = vec![inner, inner + 1];
        typed(&mut a, "PlanarSrf\n");
        let ring = a.scene.doc.objects.last().unwrap();
        let text = a.hud.cmd.transcript();
        assert!(!matches!(ring.geometry, Geometry::Curve(_)), "{text:?}");
        let ring = ring.id_string();
        pick(&mut a, "", &ring, "w20.5,0,2");
        let o = a.scene.camera().cplane[0];
        assert!(
            (o[0] - 21.0).abs() < 1e-7 && o[2].abs() < 1e-7,
            "the hole's rim: {o:?}"
        );
        pick(&mut a, "IgnoreTrims=Yes\n", &ring, "w20.5,0,2");
        let f = a.scene.camera().cplane;
        assert!((0..3).all(|i| (f[0][i] - [20.5, 0., 0.][i]).abs() < 1e-7));
        assert!((f[3][2].abs() - 1.0).abs() < 1e-9, "{f:?}");
    }

    /// A surface that ends by itself (a quarter of a cylinder): the border is its end.
    #[cfg(feature = "exact")]
    #[test]
    fn surface_ignore_trims_stops_where_the_surface_itself_ends() {
        use crate::document::{Face, NurbsSurface};
        let mut a = app();
        let h = 0.5f64.sqrt();
        let ring = [(2., 0., 1.), (2., 2., h), (0., 2., 1.)];
        let cvs = ring.iter().flat_map(|(x, y, w)| {
            let at = move |z: f64| [x * w, y * w, z * w, *w];
            [at(0.), at(3.)].concat()
        });
        let quarter = Geometry::Brep {
            faces: vec![Face {
                surface: NurbsSurface {
                    order: [3, 2],
                    count: [3, 2],
                    knots: [vec![0., 0., 1., 1.], vec![0., 1.]],
                    cvs: cvs.collect(),
                    rational: true,
                },
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        };
        let name = a.history.add(&mut a.scene.doc, quarter).unwrap();
        a.scene.rebuild();
        for (q, want) in [
            ("w3,-4,8", [2., 0., 3.]),
            ("w-5,3,1", [0., 2., 1.]),
            ("w3,3,-7", [2. * h, 2. * h, 0.]),
        ] {
            typed(
                &mut a,
                &format!("CPlane\nSurface\nIgnoreTrims=Yes\n{name}\n{q}\n"),
            );
            let o = a.scene.camera().cplane[0];
            assert!(
                (0..3).all(|i| (o[i] - want[i]).abs() < 1e-7),
                "{q}: {o:?} {:?}",
                a.hud.cmd.transcript().last()
            );
        }
    }
}
