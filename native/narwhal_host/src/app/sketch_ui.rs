// SPDX-License-Identifier: GPL-3.0-or-later
//! MitCad-style sketch support on the host: non-flickering sketch preview,
//! MitCad's sketch hotkeys, plane choice (world XY/XZ/YZ datum planes from
//! MitCad `OriginDatum`, planar model faces, made plane surfaces), Hide/Show
//! Bodies (`V`) and Project (`P`), and the bottom timeline (double-click a
//! sketch card to re-edit its parametric definition).

use super::{App, Changed};
use crate::document::Geometry;
use narwhal_command_core::protocol::CPlane;
use narwhal_command_core::sketch_session::{
    mitcad_origin_cplane, parse_plane_spec, plane_spec_text,
};
use narwhal_host_document as hd;
use narwhal_ui_core::routing::{Key, CTRL, OSKEY, SHIFT};

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(v: [f64; 3]) -> [f64; 3] {
    let l = dot(v, v).sqrt();
    if l < 1e-12 {
        [1.0, 0.0, 0.0]
    } else {
        [v[0] / l, v[1] / l, v[2] / l]
    }
}

/// Quaternion `(w, x, y, z)` mapping view-local basis vectors to world
/// `x` (screen right), `y` (screen up) and `z` (toward the eye).
fn quat_from_basis(x: [f64; 3], y: [f64; 3], z: [f64; 3]) -> [f64; 4] {
    let m = [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]]];
    let tr = m[0][0] + m[1][1] + m[2][2];
    if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        [
            0.25 * s,
            (m[2][1] - m[1][2]) / s,
            (m[0][2] - m[2][0]) / s,
            (m[1][0] - m[0][1]) / s,
        ]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
        [
            (m[2][1] - m[1][2]) / s,
            0.25 * s,
            (m[0][1] + m[1][0]) / s,
            (m[0][2] + m[2][0]) / s,
        ]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
        [
            (m[0][2] - m[2][0]) / s,
            (m[0][1] + m[1][0]) / s,
            0.25 * s,
            (m[1][2] + m[2][1]) / s,
        ]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
        [
            (m[1][0] - m[0][1]) / s,
            (m[0][2] + m[2][0]) / s,
            (m[1][2] + m[2][1]) / s,
            0.25 * s,
        ]
    }
}

/// 2D point-in-polygon (ray casting, `poly` in (u, v)).
fn point_in_poly(u: f64, v: f64, poly: &[[f64; 2]]) -> bool {
    if poly.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = (poly[i][0], poly[i][1]);
        let (xj, yj) = (poly[j][0], poly[j][1]);
        if (yi > v) != (yj > v) && u < (xj - xi) * (v - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

impl App {
    /// Ray hit on an explicit plane (used before a plane confirm changes
    /// layout, so the confirming click's point survives the relayout).
    pub(super) fn ray_plane_hit(&self, x: f64, y: f64, plane: &CPlane) -> Option<[f64; 3]> {
        let cam = self.view_camera(x, y)?;
        let (o, dir) = cam.ray(x, y);
        let denom = dot(dir, plane.z);
        if denom.abs() < 1e-9 {
            return None;
        }
        let t = dot(
            [
                plane.origin[0] - o[0],
                plane.origin[1] - o[1],
                plane.origin[2] - o[2],
            ],
            plane.z,
        ) / denom;
        if !t.is_finite() {
            return None;
        }
        Some([o[0] + dir[0] * t, o[1] + dir[1] * t, o[2] + dir[2] * t])
    }

    /// World point where the cursor ray at `(x, y)` hits the sketch's own
    /// plane (`session.frame`) -- works even when the sketch is on a face
    /// or world XZ plane while the active viewport CPlane is XY.
    pub(super) fn sketch_cursor_world(&self, x: f64, y: f64) -> Option<[f64; 3]> {
        let plane = self.runner.sketch_plane()?;
        let cam = self.view_camera(x, y)?;
        let (o, dir) = cam.ray(x, y);
        let denom = dot(dir, plane.z);
        if denom.abs() < 1e-9 {
            return None;
        }
        let t = dot(
            [
                plane.origin[0] - o[0],
                plane.origin[1] - o[1],
                plane.origin[2] - o[2],
            ],
            plane.z,
        ) / denom;
        if !t.is_finite() {
            return None;
        }
        Some([o[0] + dir[0] * t, o[1] + dir[1] * t, o[2] + dir[2] * t])
    }

    /// The timeline cards for every stored parametric sketch in the
    /// document (`NarwhalSketch/<id>` user text keys, in creation order).
    pub(super) fn timeline_marks(&self) -> Vec<crate::ui::TimelineMark> {
        let Some(a) = self.history.authority.as_ref() else {
            return Vec::new();
        };
        // Map object uuid -> its NarwhalSketchId tag from authority objects.
        let mut tag_by_id: std::collections::HashMap<[u8; 16], String> =
            std::collections::HashMap::new();
        for o in a.doc.objects() {
            if let Some((_, v)) = o
                .attributes
                .user_strings
                .iter()
                .find(|(k, _)| k == "NarwhalSketchId")
            {
                tag_by_id.insert(o.id.0, v.clone());
            }
        }
        let ut = a.doc.document_user_text();
        let mut out: Vec<crate::ui::TimelineMark> = Vec::new();
        for (k, _val) in ut {
            if let Some(id) = k.strip_prefix("NarwhalSketch/") {
                let label = format!("Sketch {}", out.len() + 1);
                let members: Vec<u32> = self
                    .scene
                    .doc
                    .objects
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| tag_by_id.get(&o.id).map_or(false, |tag| tag == id))
                    .map(|(idx, _)| idx as u32)
                    .collect();
                out.push(crate::ui::TimelineMark {
                    id: id.to_string(),
                    label,
                    active: self.active_sketch_id.as_deref() == Some(id),
                    selected: !members.is_empty()
                        && members.iter().all(|i| self.scene.selected.contains(i)),
                });
            }
        }
        out
    }

    fn sketch_definition_of(&self, id: &str) -> Option<String> {
        let a = self.history.authority.as_ref()?;
        a.doc
            .document_user_text()
            .iter()
            .find(|(k, _)| k == &format!("NarwhalSketch/{id}"))
            .map(|(_, v)| v.clone())
    }

    pub(super) fn sketch_saved_plane(&self, id: &str) -> Option<CPlane> {
        let a = self.history.authority.as_ref()?;
        let txt = a
            .doc
            .document_user_text()
            .iter()
            .find(|(k, _)| k == &format!("NarwhalSketchPlane/{id}"))
            .map(|(_, v)| v.clone())?;
        parse_plane_spec(&txt).ok()
    }

    fn reopen_sketch_by_id(&mut self, id: &str) -> Changed {
        if self.runner.active_is_sketch() {
            self.hud
                .cmd
                .message("Finish or Cancel the current sketch before editing another.");
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let Some(definition) = self.sketch_definition_of(id) else {
            self.hud
                .cmd
                .message("Timeline: sketch definition not found");
            return Changed {
                redraw: true,
                ..Default::default()
            };
        };
        let plane = self
            .sketch_saved_plane(id)
            .unwrap_or_else(|| self.runner.cplane);
        self.active_sketch_plane = Some(plane);
        self.active_sketch_id = Some(id.to_string());
        self.runner
            .set_sketch_pick_radius(self.sketch_pick_tolerance());
        let step = self
            .runner
            .start_sketch_edit_on_plane(&definition, id, Some(plane));
        if let Some(step) = step {
            self.hud.cmd.set_last("Sketch");
            let c = self.log(step);
            self.sync();
            return Changed {
                redraw: true,
                geometry: c.geometry,
                upload: true,
            };
        }
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    fn select_sketch_output(&mut self, id: &str, label: &str) -> Changed {
        let member_ids: Vec<[u8; 16]> = match self.history.authority.as_ref() {
            Some(a) => a
                .doc
                .objects()
                .filter(|o| {
                    o.attributes
                        .user_strings
                        .iter()
                        .any(|(k, v)| k == "NarwhalSketchId" && v == id)
                })
                .map(|o| o.id.0)
                .collect(),
            None => Vec::new(),
        };
        let idx: Vec<u32> = self
            .scene
            .doc
            .objects
            .iter()
            .enumerate()
            .filter(|(_, o)| member_ids.contains(&o.id))
            .map(|(i, _)| i as u32)
            .collect();
        self.scene.selected = idx.clone();
        self.hud.cmd.message(format!(
            "{label}: {} curve(s) selected (double-click to edit sketch)",
            idx.len()
        ));
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// Clicks on the bottom timeline (window pixels, y down).
    pub(super) fn timeline_press(&mut self, x: f64, y: f64) -> Option<Changed> {
        let hit = self.hud.timeline_at(x, y)?;
        let c = match hit {
            crate::ui::TimelineHit::Band => Changed {
                redraw: true,
                ..Default::default()
            },
            crate::ui::TimelineHit::Finish if self.runner.active_is_sketch() => {
                self.sketch_feed_text("Finish")
            }
            crate::ui::TimelineHit::Cancel if self.runner.active_is_sketch() => {
                // Typed Cancel discards from Idle; leave any active tool
                // first so Cancel always cancels the whole sketch.
                let _ = self
                    .runner
                    .feed(narwhal_command_core::engine::Input::Cancel);
                self.sketch_feed_text("Cancel")
            }
            crate::ui::TimelineHit::Finish | crate::ui::TimelineHit::Cancel => Changed {
                redraw: true,
                ..Default::default()
            },
            crate::ui::TimelineHit::Sketch(i) => {
                let (id, label) = self
                    .timeline_marks()
                    .get(i)
                    .map(|m| (m.id.clone(), m.label.clone()))?;
                let now = std::time::Instant::now();
                let double = match self.timeline_last_click {
                    Some((last_i, t)) => last_i == i && now.duration_since(t).as_secs_f64() < 0.45,
                    None => false,
                };
                self.timeline_last_click = Some((i, now));
                if double && !self.runner.active_is_sketch() {
                    self.timeline_last_click = None;
                    self.reopen_sketch_by_id(&id)
                } else {
                    self.select_sketch_output(&id, &label)
                }
            }
        };
        Some(c)
    }

    /// Starts a fresh sketch (or reopens `reopen = (definition, id)`) on
    /// `plane` and orients the active view square to it.
    pub(super) fn start_sketch_on_plane(
        &mut self,
        plane: CPlane,
        reopen: Option<(String, String)>,
    ) -> Changed {
        self.sketch_plane_pick = false;
        self.sketch_plane_face_only = false;
        self.active_sketch_plane = Some(plane);
        self.active_sketch_id = reopen.as_ref().map(|(_, id)| id.clone());
        self.runner.set_sketch_start_plane(plane);
        self.runner
            .set_sketch_pick_radius(self.sketch_pick_tolerance());
        let step = match &reopen {
            Some((def, id)) => self.runner.start_sketch_edit_on_plane(def, id, Some(plane)),
            None => self
                .runner
                .start_native(narwhal_command_core::engine::CommandId::Sketch, "Sketch"),
        };
        if let Some(step) = step {
            self.hud.cmd.set_last("Sketch");
            self.log(step);
        }
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// `SketchXY` / `SketchXZ` / `SketchYZ` (MitCad `OriginDatum` planes):
    /// starts a sketch on that world plane, or switches an empty live
    /// sketch to it.
    /// The smart default sketch plane: a selected planar face/plane if
    /// one is selected, else the active view's construction plane.
    pub(super) fn smart_sketch_plane(&self) -> CPlane {
        self.selected_plane_cplane().unwrap_or(self.runner.cplane)
    }

    /// Opens the plane-first stage: no sketch session yet; the chooser
    /// (XY/XZ/YZ/Face/Current) and face clicking pick the plane.
    pub(super) fn begin_sketch_plane_pick(
        &mut self,
        pending_tool: Option<String>,
        face_only: bool,
    ) {
        self.sketch_plane_pick = true;
        self.sketch_plane_face_only = face_only;
        self.sketch_plane_pending_tool = pending_tool;
        self.hud.cmd.message(
            "Sketch Plane: click a plane or face in the view (1=XY 2=XZ 3=YZ, Enter=current plane, Esc=cancel)",
        );
        self.sync();
    }

    /// Confirms a chosen plane: starts the sketch (or switches an empty
    /// live sketch's frame), aligns the view square, and feeds any tool
    /// chosen before the plane (SketchLine etc.).
    pub(super) fn confirm_sketch_plane(&mut self, plane: CPlane) -> Changed {
        self.sketch_plane_pick = false;
        self.sketch_plane_face_only = false;
        let pending = self.sketch_plane_pending_tool.take();
        let mut c = if self.runner.active_is_sketch() {
            let txt = format!("setplane:{}", plane_spec_text(&plane));
            let f = self.sketch_feed_text(&txt);
            self.active_sketch_plane = Some(plane);
            self.sync();
            f
        } else {
            self.start_sketch_on_plane(plane, None)
        };
        if let Some(tool) = pending {
            let f = self.sketch_feed_text(&tool);
            c.geometry |= f.geometry;
            c.upload |= f.upload;
            c.redraw = true;
        }
        self.hud
            .cmd
            .message("Sketch on plane: ready (L Line, D Dimension; Finish: Cmd+Enter)");
        self.sync();
        c
    }

    /// `SketchXY` / `SketchXZ` / `SketchYZ` (MitCad `OriginDatum` planes):
    /// starts a sketch on that world plane, or switches an empty live
    /// sketch to it, feeding any tool chosen before the plane.
    pub(super) fn sketch_on_datum(&mut self, id: &str) -> Changed {
        let Some(plane) = mitcad_origin_cplane(id) else {
            self.hud
                .cmd
                .message(format!("Sketch{id}: unknown datum plane"));
            return Changed {
                redraw: true,
                ..Default::default()
            };
        };
        self.confirm_sketch_plane(plane)
    }

    /// Begins picking a planar model face or made plane surface in the
    /// viewport for Sketch (or 1/2/3 keys for world XY/XZ/YZ).
    pub(super) fn sketch_plane_pick_begin(&mut self) -> Changed {
        self.begin_sketch_plane_pick(None, true);
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    pub(super) fn sketch_plane_pick_key(&mut self, key: Key, text: &str) -> Option<Changed> {
        if !self.sketch_plane_pick {
            return None;
        }
        let redraw = Changed {
            redraw: true,
            ..Default::default()
        };
        if key == Key::Esc {
            self.sketch_plane_pick = false;
            self.sketch_plane_face_only = false;
            self.sketch_plane_pending_tool = None;
            self.hud.cmd.message("Sketch Plane: cancelled");
            self.sync();
            return Some(redraw);
        }
        if key == Key::Ret || key == Key::NumpadEnter {
            let plane = self.smart_sketch_plane();
            return Some(self.confirm_sketch_plane(plane));
        }
        let t = text.trim().to_ascii_lowercase();
        let datum = match t.as_str() {
            "1" => Some("xy"),
            "2" => Some("xz"),
            "3" => Some("yz"),
            _ => None,
        };
        if let Some(id) = datum {
            let plane = mitcad_origin_cplane(id).unwrap();
            return Some(self.confirm_sketch_plane(plane));
        }
        if t == "f" {
            self.sketch_plane_face_only = true;
            self.hud
                .cmd
                .message("Sketch Plane: click a planar face or plane object (Esc=cancel)");
            self.sync();
            return Some(redraw);
        }
        Some(redraw)
    }

    pub(super) fn sketch_plane_pick_click(&mut self, x: f64, y: f64) -> Option<Changed> {
        if !self.sketch_plane_pick {
            return None;
        }
        // Chooser buttons first.
        if let Some(choice) = self.hud.plane_chooser_at(x, y) {
            return Some(match choice {
                crate::ui::PlaneChoice::Face => {
                    self.sketch_plane_face_only = true;
                    self.hud
                        .cmd
                        .message("Sketch Plane: click a planar face or plane object (Esc=cancel)");
                    self.sync();
                    Changed {
                        redraw: true,
                        ..Default::default()
                    }
                }
                crate::ui::PlaneChoice::Xy => {
                    self.confirm_sketch_plane(mitcad_origin_cplane("xy").unwrap())
                }
                crate::ui::PlaneChoice::Xz => {
                    self.confirm_sketch_plane(mitcad_origin_cplane("xz").unwrap())
                }
                crate::ui::PlaneChoice::Yz => {
                    self.confirm_sketch_plane(mitcad_origin_cplane("yz").unwrap())
                }
                crate::ui::PlaneChoice::Current => {
                    let plane = self.smart_sketch_plane();
                    self.confirm_sketch_plane(plane)
                }
            });
        }
        // A plane picked in the viewport (MitCad `Mode::PickPlane`): a
        // drawn origin datum quad or a planar face, frontmost first.
        if let Some(plane) = self.pick_plane_at(x, y) {
            let had_pending_tool = self.sketch_plane_pending_tool.is_some();
            let pre_pt = self.ray_plane_hit(x, y, &plane);
            let mut c = self.confirm_sketch_plane(plane);
            if had_pending_tool {
                if let Some(pt) = pre_pt.or_else(|| self.sketch_cursor_world(x, y)) {
                    let step = self
                        .runner
                        .feed(narwhal_command_core::engine::Input::Point(pt));
                    let f = self.log(step);
                    c.geometry |= f.geometry;
                    c.upload |= f.upload;
                    self.sync();
                }
            }
            return Some(c);
        }
        if self.sketch_plane_face_only || self.sketch_plane_pending_tool.is_none() {
            // Plain Sketch (no tool queued): an empty click does not
            // silently choose a plane -- use 1/2/3, a chooser button,
            // Enter, or click a face.
            self.hud.cmd.message(
                "Sketch Plane: click a plane (XY/XZ/YZ) or face in the view, or press Enter for the current plane",
            );
            return Some(Changed {
                redraw: true,
                ..Default::default()
            });
        }
        // Tool-first flow (SketchLine, ribbon Line, ...): the first click
        // confirms the smart plane and passes through as the tool's
        // first pick.
        let plane = self.smart_sketch_plane();
        let pre_pt = self.ray_plane_hit(x, y, &plane);
        let mut c = self.confirm_sketch_plane(plane);
        if let Some(pt) = pre_pt.or_else(|| self.sketch_cursor_world(x, y)) {
            let step = self
                .runner
                .feed(narwhal_command_core::engine::Input::Point(pt));
            let f = self.log(step);
            c.geometry |= f.geometry;
            c.upload |= f.upload;
            self.sync();
        }
        Some(c)
    }

    fn apply_picked_sketch_plane(&mut self, plane: CPlane) {
        let _ = self.confirm_sketch_plane(plane);
    }

    /// Half-extent of the drawn origin datum planes while picking a
    /// sketch plane (MitCad draws the origin planes in the view for the
    /// pick): sized to the model, with a sane empty-document size.
    pub(super) fn datum_half_extent(&self) -> f64 {
        match crate::tess::bounds(&self.scene.shaded, &self.scene.wires) {
            Some((lo, hi)) => {
                let d =
                    ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2))
                        .sqrt();
                (d * 0.75).clamp(20.0, 300.0)
            }
            None => 40.0,
        }
    }

    /// The three MitCad origin datum planes with their drawn quad corners
    /// (world), for picking/highlighting while a sketch plane is chosen.
    pub(super) fn datum_plane_quads(&self) -> Vec<(&'static str, CPlane, [[f64; 3]; 4])> {
        let h = self.datum_half_extent();
        ["xy", "xz", "yz"]
            .into_iter()
            .filter_map(|id| {
                let plane = mitcad_origin_cplane(id)?;
                let c = |su: f64, sv: f64| {
                    let u = plane.to_world(su * h, sv * h, 0.0);
                    u
                };
                Some((
                    id,
                    plane,
                    [c(-1.0, -1.0), c(1.0, -1.0), c(1.0, 1.0), c(-1.0, 1.0)],
                ))
            })
            .collect()
    }

    /// Ray hit on a drawn origin datum quad: `(depth, plane, id)`.
    pub(super) fn datum_plane_hit(&self, x: f64, y: f64) -> Option<(f64, CPlane, &'static str)> {
        let cam = self.view_camera(x, y)?;
        let eye = cam.eye();
        let (o, dir) = cam.ray(x, y);
        let h = self.datum_half_extent();
        let mut best: Option<(f64, CPlane, &'static str)> = None;
        for id in ["xy", "xz", "yz"] {
            let plane = mitcad_origin_cplane(id)?;
            let denom = dot(dir, plane.z);
            if denom.abs() < 1e-9 {
                continue;
            }
            let t = dot(
                [
                    plane.origin[0] - o[0],
                    plane.origin[1] - o[1],
                    plane.origin[2] - o[2],
                ],
                plane.z,
            ) / denom;
            let hit = [o[0] + dir[0] * t, o[1] + dir[1] * t, o[2] + dir[2] * t];
            let [u, v, _] = plane.from_world(hit);
            if u.abs() > h || v.abs() > h {
                continue;
            }
            let depth = dot([hit[0] - eye[0], hit[1] - eye[1], hit[2] - eye[2]], dir);
            if depth < -1.0 {
                continue;
            }
            if best.as_ref().is_some_and(|(bd, _, _)| depth >= *bd) {
                continue;
            }
            best = Some((depth, plane, id));
        }
        best
    }

    /// Frontmost pickable sketch support under `(x, y)` in the viewport:
    /// a drawn origin datum plane or a planar model face, whichever the
    /// ray meets first (MitCad `Mode::PickPlane`).
    pub(super) fn pick_plane_at(&self, x: f64, y: f64) -> Option<CPlane> {
        let face = self.planar_face_plane_at_with_depth(x, y);
        let datum = self.datum_plane_hit(x, y).map(|(d, p, _)| (d, p));
        match (datum, face) {
            (Some((dd, dp)), Some((fd, _))) if dd <= fd => Some(dp),
            (Some((_, dp)), None) => Some(dp),
            (_, Some((_, fp))) => Some(fp),
            (None, None) => None,
        }
    }

    pub(super) fn planar_face_plane_at(&self, x: f64, y: f64) -> Option<CPlane> {
        self.planar_face_plane_at_with_depth(x, y).map(|(_, p)| p)
    }

    fn planar_face_plane_at_with_depth(&self, x: f64, y: f64) -> Option<(f64, CPlane)> {
        let cam = self.view_camera(x, y)?;
        let eye = cam.eye();
        let (o, dir) = cam.ray(x, y);
        let mut best: Option<(f64, CPlane)> = None;
        for obj in &self.scene.doc.objects {
            let Geometry::Brep { faces, .. } = &obj.geometry else {
                continue;
            };
            for f in faces {
                if !f.planar {
                    continue;
                }
                let Some((origin, axes)) = super::gumball_object_frame::face_frame(f) else {
                    continue;
                };
                let (fx, fy) = (axes[0], axes[1]);
                let mut n = norm(axes[2]);
                if dot(
                    n,
                    [eye[0] - origin[0], eye[1] - origin[1], eye[2] - origin[2]],
                ) < 0.0
                {
                    n = [-n[0], -n[1], -n[2]];
                }
                let denom = dot(dir, n);
                if denom.abs() < 1e-9 {
                    continue;
                }
                let t = dot([origin[0] - o[0], origin[1] - o[1], origin[2] - o[2]], n) / denom;
                let hit = [o[0] + dir[0] * t, o[1] + dir[1] * t, o[2] + dir[2] * t];
                let depth = dot([hit[0] - eye[0], hit[1] - eye[1], hit[2] - eye[2]], dir);
                if depth < -1.0 || best.as_ref().is_some_and(|(bd, _)| depth >= *bd) {
                    continue;
                }
                let uv = |p: [f64; 3]| -> [f64; 2] {
                    let d = [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
                    [dot(d, fx), dot(d, fy)]
                };
                let outer: Vec<[f64; 2]> = f
                    .outer_loop
                    .iter()
                    .flat_map(|c| crate::tess::sample_curve(c, 0.0))
                    .map(uv)
                    .collect();
                if !point_in_poly(uv(hit)[0], uv(hit)[1], &outer) {
                    continue;
                }
                let in_hole = f.inner_loops.iter().any(|loop_| {
                    let poly: Vec<[f64; 2]> = loop_
                        .iter()
                        .flat_map(|c| crate::tess::sample_curve(c, 0.0))
                        .map(uv)
                        .collect();
                    point_in_poly(uv(hit)[0], uv(hit)[1], &poly)
                });
                if in_hole {
                    continue;
                }
                // Right-handed frame: y = z × x.
                let yaxis = cross(n, fx);
                best = Some((
                    depth,
                    CPlane {
                        origin,
                        x: fx,
                        y: yaxis,
                        z: n,
                    },
                ));
            }
        }
        best
    }

    /// A plane frame from a selected single planar face / plane surface
    /// object, when document selection holds exactly one such object.
    pub(super) fn selected_plane_cplane(&self) -> Option<CPlane> {
        if self.scene.selected.len() != 1 {
            return None;
        }
        let k = *self.scene.selected.first()? as usize;
        let o = self.scene.doc.objects.get(k)?;
        let Geometry::Brep { faces, .. } = &o.geometry else {
            return None;
        };
        if faces.len() != 1 || !faces[0].planar {
            return None;
        }
        let (origin, axes) = super::gumball_object_frame::face_frame(&faces[0])?;
        Some(CPlane {
            origin,
            x: axes[0],
            y: axes[1],
            z: axes[2],
        })
    }

    /// `V` in a sketch (MitCad `sketch.toggle_bodies`): hides non-sketch
    /// model bodies while sketching, or shows them again. Restored
    /// automatically on sketch exit.
    pub(super) fn toggle_sketch_bodies(&mut self) -> Changed {
        let mut c = Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        };
        if let Some(ids) = self.sketch_hidden_bodies.take() {
            if let Some(a) = self.history.authority.as_mut() {
                let _ = a.set_modes(&ids, 0, None, "Show Bodies");
            }
            let _ = self.history.refresh(&mut self.scene.doc);
            self.scene.rebuild();
            self.hud.cmd.message("Sketch: bodies shown (V hides them)");
            return c;
        }
        let ids: Vec<hd::Id> = match self.history.authority.as_ref() {
            Some(a) => a
                .doc
                .objects()
                .filter(|o| {
                    !o.attributes.hidden()
                        && o.attributes.mode != hd::MODE_BLOCK_MEMBER
                        && !o
                            .attributes
                            .user_strings
                            .iter()
                            .any(|(k, _)| k == "NarwhalSketchId")
                })
                .map(|o| o.id)
                .collect(),
            None => Vec::new(),
        };
        if ids.is_empty() {
            self.hud
                .cmd
                .message("Sketch: no model bodies to hide (curves in this sketch stay visible)");
            c.redraw = true;
            return c;
        }
        if let Some(a) = self.history.authority.as_mut() {
            let _ = a.set_modes(&ids, 1, Some(0), "Hide Bodies");
        }
        self.sketch_hidden_bodies = Some(ids);
        let _ = self.history.refresh(&mut self.scene.doc);
        self.scene.rebuild();
        self.hud
            .cmd
            .message("Sketch: bodies hidden while you sketch (press V to show them again)");
        c
    }

    pub(super) fn restore_sketch_bodies(&mut self) {
        let Some(ids) = self.sketch_hidden_bodies.take() else {
            return;
        };
        if let Some(a) = self.history.authority.as_mut() {
            let _ = a.set_modes(&ids, 0, Some(1), "Show Bodies");
        }
        let _ = self.history.refresh(&mut self.scene.doc);
        self.scene.rebuild();
    }

    /// `P` in a sketch (MitCad `sketch.project`): projects the selected
    /// model curves (and outlines of selected planar faces) onto the
    /// sketch's plane as projected reference lines.
    pub(super) fn sketch_project_selected(&mut self) -> Changed {
        if !self.runner.active_is_sketch() {
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let Some(plane) = self.runner.sketch_plane() else {
            return Changed::default();
        };
        let mut polylines: Vec<Vec<[f64; 3]>> = Vec::new();
        for &idx in &self.scene.selected {
            let Some(o) = self.scene.doc.objects.get(idx as usize) else {
                continue;
            };
            match &o.geometry {
                Geometry::Curve(c) => {
                    let pts = crate::tess::sample_curve(c, 0.0);
                    if pts.len() >= 2 {
                        polylines.push(pts);
                    }
                }
                Geometry::Brep { faces, .. } => {
                    for f in faces.iter().filter(|f| f.planar) {
                        for loop_ in std::iter::once(&f.outer_loop).chain(f.inner_loops.iter()) {
                            let mut pts: Vec<[f64; 3]> = loop_
                                .iter()
                                .flat_map(|c| crate::tess::sample_curve(c, 0.0))
                                .collect();
                            if let Some(first) = pts.first().copied() {
                                if pts.last() != Some(&first) {
                                    pts.push(first);
                                }
                            }
                            if pts.len() >= 2 {
                                polylines.push(pts);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if polylines.is_empty() {
            self.hud.cmd.message(
                "Project (P): select model curves or flat faces first, then press P to project them onto the sketch",
            );
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let mut parts = Vec::new();
        for pl in &polylines {
            let coords: Vec<String> = pl
                .iter()
                .map(|p| {
                    let [u, v, _] = plane.from_world(*p);
                    format!("{u:.6},{v:.6}")
                })
                .collect();
            parts.push(coords.join(";"));
        }
        self.sketch_feed_text(&format!("project:{}", parts.join("|")))
    }

    /// MitCad sketch hotkeys (`SketchCommands.cpp` + `SketchConstraintKeys.hpp`):
    /// plain `L R C D T X O M A V P` and Shift+letter constraints, plus
    /// Delete/Backspace deleting selected sketch items. Value editors take
    /// their own keys first (handled before this in `key_event`).
    pub(super) fn sketch_hotkey_key(&mut self, key: Key, mods: u32, text: &str) -> Option<Changed> {
        if !self.runner.active_is_sketch() {
            self.hud.chrome_state.sketch_instant = None;
            return None;
        }
        if key == Key::Esc {
            self.hud.chrome_state.sketch_instant = None;
            return None;
        }
        // In-session Undo/Redo (`edit.undo` / `edit.redo` in MitCad sketches):
        // Ctrl+Z / Cmd+Z undo, Shift+Ctrl+Z or Ctrl+Y redo. Handled here
        // directly so global model Undo is never reached.
        if mods & (CTRL | OSKEY) != 0 {
            if key == Key::Z || text.eq_ignore_ascii_case("z") {
                return Some(if mods & SHIFT != 0 {
                    self.undo(true)
                } else {
                    self.undo(false)
                });
            }
            if key == Key::Y || text.eq_ignore_ascii_case("y") {
                return Some(self.undo(true));
            }
            return None;
        }
        // Delete / Backspace delete selected sketch geometry (MitCad
        // `sketch.delete`: Key_Delete and Key_Backspace on macOS).
        if key == Key::Del || key == Key::BackSpace {
            return Some(self.sketch_feed_text("Delete"));
        }
        // Resolve the pressed letter from `text` (winit text or type_text)
        // with `route_key`'s Key::C/V/X/Y/Z variants as fallback.
        let letter: Option<char> = {
            let t = text.trim();
            let mut it = t.chars();
            match (it.next(), it.next()) {
                (Some(ch), None) if ch.is_ascii_alphabetic() => Some(ch.to_ascii_lowercase()),
                _ => match key {
                    Key::A => Some('a'),
                    Key::C => Some('c'),
                    Key::V => Some('v'),
                    Key::X => Some('x'),
                    Key::Y => Some('y'),
                    Key::Z => Some('z'),
                    _ => None,
                },
            }
        };

        // Shift+letter: MitCad's constraint shortcuts.
        if mods & SHIFT != 0 {
            self.hud.chrome_state.sketch_instant = None;
            let word = match letter? {
                'v' => "HorizVert",
                'c' => "Coincident",
                't' => "Tangent",
                'e' => "Equal",
                'p' => "Parallel",
                'r' => "Perpendicular",
                'f' => "Fix",
                'm' => "Midpoint",
                'o' => "Concentric",
                'l' => "Collinear",
                's' => "Symmetric",
                _ => return None,
            };
            return Some(self.sketch_feed_text(word));
        }

        let l = letter?;
        if !self.hud.cmd.text().is_empty() {
            return None;
        }
        self.dispatch_plain_sketch_letter(l)
    }

    fn dispatch_plain_sketch_letter(&mut self, l: char) -> Option<Changed> {
        self.hud.chrome_state.sketch_instant = None;
        match l {
            'l' => Some(self.sketch_feed_text("Line")),
            'r' => Some(self.sketch_feed_text("Rectangle")),
            'c' => Some(self.sketch_feed_text("Circle")),
            'd' => Some(self.sketch_feed_text("Dimension")),
            't' => Some(self.sketch_feed_text("Trim")),
            'x' => Some(self.sketch_feed_text("Construction")),
            'o' => Some(self.sketch_feed_text("Offset")),
            'm' => Some(self.sketch_feed_text("Move")),
            'a' => Some(self.sketch_feed_text("ToggleAnnotations")),
            'v' => Some(self.toggle_sketch_bodies()),
            'p' => Some(self.sketch_project_selected()),
            _ => None,
        }
    }
}
