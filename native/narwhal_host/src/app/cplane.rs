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
//! du, pure_core `cplane_surface_tangent`); All=Yes moves the origin of every viewport,
//! keeping each orientation, as ONE Undo step. Undo / Redo walk the shared document
//! history when its next step is this viewport's CPlane change. Refused by name (the
//! plane is unchanged):
//! Gumball with no Gumball shown (Gumball otherwise takes the Gumball's origin and its
//! aligned or turned axes), and All=Yes with any other option, as today.
use super::{App, Changed};
use crate::{camera, document::Geometry, tess::P3};
use narwhal_host_select::{Key, PartKind};
use narwhal_pure_core::cplane_ops::cplane_3point;

pub(super) struct Pending {
    viewport: usize,
    mode: Mode,
    points: Vec<P3>,
    all: bool,
    /// Rotate: the first reference point was picked instead of an angle.
    rotate_ref: bool,
    /// Curve / Surface: the picked object's id.
    curve: Option<[u8; 16]>,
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
        if !words
            .next()?
            .trim_start_matches(['_', '-', '!'])
            .eq_ignore_ascii_case("CPlane")
        {
            return None;
        }
        self.hud.cmd.set_last(line.trim());
        self.cplaning = Some(Pending {
            viewport: self.scene.active,
            mode: Mode::Origin,
            points: Vec::new(),
            all: false,
            rotate_ref: false,
            curve: None,
        });
        let args: Vec<_> = words.collect();
        if args.is_empty() {
            self.cplane_prompt();
        }
        for word in args {
            self.cplane_input(word);
        }
        self.sync();
        Some(changed())
    }

    fn cplane_prompt(&mut self) {
        let Some(p) = &self.cplaning else {
            return;
        };
        let o = self.scene.views[p.viewport].camera.cplane[0];
        let origin = format!(
            "CPlane origin <{:.3},{:.3},{:.3}> ( All={}  Curve  Elevation  Gumball  Object  \
             Rotate  Surface  Through  View  World  3Point  Undo  Redo ):",
            o[0],
            o[1],
            o[2],
            if p.all { "Yes" } else { "No" }
        );
        let text = match p.mode {
            Mode::Origin => origin.as_str(),
            Mode::World => "Choose world CPlane ( Back  Bottom  Front  Left  Right  Top ):",
            Mode::Object => "CPlane: pick a planar face of an exact solid",
            Mode::Elevation => "Elevation:",
            Mode::Through => "Point for CPlane to pass through:",
            Mode::Curve if p.curve.is_none() => "Select curve:",
            Mode::Curve => "Point on curve for CPlane:",
            Mode::Surface if p.curve.is_none() => "Select surface:",
            Mode::Surface => "Point on surface for CPlane:",
            Mode::Rotate => match (p.points.len(), p.rotate_ref) {
                (0, _) => "Start of rotation axis:",
                (1, _) => "End of rotation axis:",
                (_, false) => "Angle or first reference point:",
                (_, true) => "Second reference point:",
            },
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
    /// of THIS viewport; anything else is refused by name, never undone silently.
    fn cplane_undo(&mut self, pane: usize) -> Changed {
        let doc_top = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.undo_name().map(str::to_string));
        let before: Vec<_> = self.scene.views.iter().map(|v| v.camera.cplane).collect();
        let msg = if doc_top.as_deref() != Some("CPlane") {
            "CPlane: the last Undo step is not a construction plane change"
        } else if !self.history.undo(&mut self.scene.doc) {
            "CPlane: nothing to Undo"
        } else {
            self.sync_history_cplanes();
            let moved = |k: usize| self.scene.views[k].camera.cplane != before[k];
            if moved(pane) {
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
                let frame = frame9(&self.scene.views[k].camera.cplane);
                return self.cplane_result(
                    "Rotate",
                    narwhal_pure_core::cplane_ops::cplane_rotate_axis(&frame, a, b, angle),
                );
            }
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
        if generic
            && p.all
            && !matches!(word.as_str(), "all" | "elevation" | "origin")
            && option.len() == 1
        {
            let shown = [
                "Curve", "Gumball", "Object", "Rotate", "Surface", "Through", "View", "World",
                "3Point", "Undo", "Redo",
            ]
            .into_iter()
            .find(|n| n.to_ascii_lowercase() == word)
            .unwrap_or("that option");
            self.cplaning = None;
            self.hud.cmd.message(format!(
                "CPlane: All=Yes with {shown} is not implemented yet"
            ));
            return changed();
        }
        match word.as_str() {
            "all" if generic => {
                p.all = match value.as_deref() {
                    Some(v) => matches!(v.to_ascii_lowercase().as_str(), "yes" | "y" | "true"),
                    None => !p.all,
                };
            }
            "elevation" if generic => {
                if p.all {
                    self.cplaning = None;
                    self.hud
                        .cmd
                        .message("CPlane: All=Yes with Elevation is not implemented yet");
                    return changed();
                }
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
                self.cplaning = None;
                return self.cplane_redo(k);
            }
            "world" => {
                p.mode = Mode::World;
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
            "view" => {
                let cam = &self.scene.views[k].camera;
                let x = camera::rotate(cam.rotation, [1.0, 0.0, 0.0]);
                let y = camera::rotate(cam.rotation, [0.0, 1.0, 0.0]);
                let origin = cam.cplane[0];
                // Use the shared solver to normalize the stored camera quaternion's axes.
                return self.cplane_three(origin, add(origin, x), add(origin, y));
            }
            "undo" => {
                self.cplaning = None;
                return self.cplane_undo(k);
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

    /// Elevation: the origin along the plane's normal; the command stays at its prompt.
    fn cplane_elevate(&mut self, d: f64) -> Changed {
        let Some(p) = &self.cplaning else {
            return changed();
        };
        let k = p.viewport;
        let [o, x, y, z] = self.scene.views[k].camera.cplane;
        let frame = [[o[0] + z[0] * d, o[1] + z[1] * d, o[2] + z[2] * d], x, y, z];
        if let Err(e) = self.set_viewport_cplane(k, frame) {
            self.hud.cmd.message(e);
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

    /// All=Yes: every viewport's origin moves, each orientation kept, ONE Undo step.
    fn cplane_all_origins(&mut self, q: P3) -> Changed {
        self.cplaning = None;
        let current: Vec<_> = self.scene.views.iter().map(|v| v.camera.cplane).collect();
        let result = (|| {
            let a = self
                .history
                .authority
                .as_mut()
                .ok_or("CPlane: no native document")?;
            a.doc
                .bind_viewport_cplanes(&current)
                .map_err(|e| e.message().to_string())?;
            let mut tx = a.doc.begin("CPlane");
            for (k, f) in current.iter().enumerate() {
                let mut f = *f;
                f[0] = q;
                tx.set_viewport_cplane(k, f)
                    .map_err(|e| e.message().to_string())?;
            }
            tx.commit();
            Ok::<_, String>(())
        })();
        match result {
            Ok(()) => {
                self.sync_history_cplanes();
                self.scene.refresh_wires();
                self.hud
                    .cmd
                    .message("CPlane: construction plane origins set in all viewports");
            }
            Err(e) => self.hud.cmd.message(e),
        }
        self.sync();
        changed()
    }

    /// `CPlane Redo`: the shared history's next step, only when it is a CPlane change
    /// of THIS viewport.
    fn cplane_redo(&mut self, pane: usize) -> Changed {
        let next = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.redo_name().map(str::to_string));
        let before: Vec<_> = self.scene.views.iter().map(|v| v.camera.cplane).collect();
        let msg = if next.as_deref() != Some("CPlane") {
            "CPlane: nothing to Redo for this viewport"
        } else if !self.history.redo(&mut self.scene.doc) {
            "CPlane: nothing to Redo for this viewport"
        } else {
            self.sync_history_cplanes();
            if self.scene.views[pane].camera.cplane != before[pane] {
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
    /// along du (`cplane_surface_tangent`).
    fn cplane_surface_at(&mut self, id: [u8; 16], q: P3) -> Changed {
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
            .and_then(|bytes| crate::exact::nearest_face_frame(&bytes, q));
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
            Ok(f) => self.cplane_apply(frame4(f)),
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
        if p.mode == Mode::Origin {
            if p.all {
                return self.cplane_all_origins(q);
            }
            let mut frame = self.scene.views[p.viewport].camera.cplane;
            frame[0] = q;
            return self.cplane_apply(frame);
        }
        let frame = frame9(&self.scene.views[p.viewport].camera.cplane);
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
        if p.mode == Mode::Rotate {
            p.points.push(q);
            match p.points.len() {
                3 => p.rotate_ref = true,
                4 => {
                    let [a, b, r1, r2] = [p.points[0], p.points[1], p.points[2], p.points[3]];
                    return self.cplane_result(
                        "Rotate",
                        narwhal_pure_core::cplane_ops::cplane_rotate_axis_ref(&frame, a, b, r1, r2),
                    );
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
                .message("CPlane: pick in the viewport where the command started");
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
        } else if matches!(p.mode, Mode::Curve | Mode::Surface) && p.curve.is_none() {
            let surface = p.mode == Mode::Surface;
            if let Some(k) = self.pick_object(x, y) {
                let id = self.scene.doc.objects[k as usize].id;
                return if surface {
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
        a.scene.shaded.triangles.clear();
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
             Rotate  Surface  Through  View  World  3Point  Undo  Redo ):"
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
        typed(&mut a, "CPlane\nAll\nRotate\n");
        assert_eq!(
            last(&a),
            "CPlane: All=Yes with Rotate is not implemented yet"
        );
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
        assert_eq!(last(&a), "Point on surface for CPlane:");
        typed(&mut a, "w0,9,2.5\n");
        let f = a.scene.camera().cplane;
        let near = |p: P3, q: P3| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-7);
        assert!(near(f[0], [0.0, 2.0, 2.5]), "{f:?}");
        assert!(near(f[3], [0.0, 1.0, 0.0]), "outward radial normal: {f:?}");
        assert!(a.cplaning.is_none());
    }
}
