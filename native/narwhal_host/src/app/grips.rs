// SPDX-License-Identifier: GPL-3.0-or-later
//! Automatic grips and direct grip drags (I-F1, I-F2).
//!
//! MEASURED today's app (`ui.effective_points_on`, `native_grip_visibility`): the
//! control points drawn are the persistent `PointsOn` set UNION the transient grips of
//! an exactly-one-object selection. `PointsOff` with that object selected suppresses its
//! automatic grips until the selection changes. Selected grips whose object is no
//! longer shown are dropped, so a hidden grip can never stay a Gumball/drag target.
//!
//! MEASURED today's app (`ui._cp_drag_begin` / `_cp_drag_update` / `_cp_drag_end`): a
//! press on a drawn grip applies the selection rules to it (plain replaces, Shift adds,
//! Ctrl removes) and, when it is selected, drags the selected grips on the construction
//! plane; the release is ONE Undo record ("Moved N control point(s)"). The object
//! selection is left alone, so the automatic grips stay up while they are dragged.
//! OURS: the native drag previews the moved grips and curves and applies once on
//! release (today's app edits in place inside one open Undo record -- the same single
//! history step); Esc or focus loss abandons the drag with nothing applied.

use super::{App, Changed};
use crate::document::Geometry;
use crate::snap;
use crate::tess::P3;

/// A running direct grip drag.
#[derive(Clone, Debug)]
pub(super) struct GripDrag {
    /// The view the drag runs in (its construction plane is the drag surface).
    pub view: usize,
    pub press: [f64; 2],
    pub start: P3,
    pub now: P3,
    pub moved: bool,
}

impl App {
    /// The one selected object that shows automatic grips, if any: a curve, not already in `PointsOn`, not suppressed by
    /// a `PointsOff` made with this very selection.
    pub(super) fn auto_points_id(&self) -> Option<[u8; 16]> {
        let [k] = self.scene.selected[..] else {
            return None;
        };
        let o = self.scene.doc.objects.get(k as usize)?;
        // MEASURED today's `bridge.control_points` (curves only) and parity
        // creation/sphere_mouse/04: a selected surface shows no automatic grips -- it
        // draws its yellow selection wires (PointsOn still shows a surface's points).
        let eligible = matches!(o.geometry, Geometry::Curve(_));
        if !eligible || self.points_on.contains(&o.id) {
            return None;
        }
        // `sync_grips` expires the suppression as soon as the selection changes.
        (!self.auto_points_off.1.contains(&o.id)).then_some(o.id)
    }

    /// MEASURED today (ui.py `effective_points_on` -> native_grip_visibility, pair
    /// selection/select_kinds): automatic points are "on" for ANY exactly-one-object
    /// selection, a box included (it simply draws no grips), so the selection gesture
    /// treats a rectangle as DragControlPoints: 0 hits, the object selection kept.
    pub(super) fn one_object_grip_gate(&self) -> bool {
        let [k] = self.scene.selected[..] else {
            return false;
        };
        self.scene
            .doc
            .objects
            .get(k as usize)
            .is_some_and(|o| !self.auto_points_off.1.contains(&o.id))
    }

    /// Every object whose control points are drawn and pickable right now.
    pub(super) fn shown_points(&self) -> Vec<[u8; 16]> {
        let mut v = self.points_on.clone();
        v.extend(self.auto_points_id());
        v
    }

    /// PointsOff with the selection that shows automatic grips: suppress them until
    /// the selection changes. True when something was suppressed.
    pub(super) fn suppress_auto_points(&mut self) -> bool {
        let Some(id) = self.auto_points_id() else {
            return false;
        };
        self.auto_points_off = (self.scene.selected.clone(), vec![id]);
        self.sel_points.retain(|(p, _)| *p != id);
        true
    }

    /// Housekeeping run by `sync`: suppression expires with its selection, and a
    /// selected grip whose object is no longer shown is dropped.
    pub(super) fn sync_grips(&mut self) {
        if !self.auto_points_off.1.is_empty() && self.auto_points_off.0 != self.scene.selected {
            self.auto_points_off = Default::default();
        }
        if !self.sel_points.is_empty() {
            let shown = self.shown_points();
            self.sel_points.retain(|(id, _)| shown.contains(id));
        }
    }

    /// The drawn grip nearest viewport pixel (x, y) within the pick radius.
    pub(super) fn grip_at(&self, x: f64, y: f64) -> Option<([u8; 16], usize)> {
        let cam = self.scene.views[self.scene.view_at(x, y)?].camera;
        let mut best: Option<(f64, ([u8; 16], usize))> = None;
        for id in self.shown_points() {
            let points = self.control_points(&id);
            let culled = self.culled_points(&cam, &id, &points);
            let hidden = self.hidden_mask(&id, &points);
            for (k, p) in points.iter().enumerate() {
                if hidden[k] || culled.contains(&k) {
                    continue;
                }
                let Some((sx, sy)) = snap::project(&cam, *p) else {
                    continue;
                };
                let d = (sx - x).hypot(sy - y);
                if d <= narwhal_host_select::OBJECT_PICK_PX && best.is_none_or(|b| d < b.0) {
                    best = Some((d, (id, k)));
                }
            }
        }
        best.map(|b| b.1)
    }

    /// An idle-viewport press on a drawn grip: select it by the modifier rules and
    /// begin dragging the selected grips. True when a grip took the press.
    pub(super) fn grip_press(&mut self, x: f64, y: f64, shift: bool, ctrl: bool) -> bool {
        let Some(hit) = self.grip_at(x, y) else {
            return false;
        };
        let action = narwhal_ui_core::selection_gesture::modifier_action(shift, ctrl);
        self.sel_points = narwhal_host_select::apply(&self.sel_points, &[hit], action);
        if !self.sel_points.contains(&hit) {
            return true;
        }
        let Some(view) = self.scene.view_at(x, y) else {
            return true;
        };
        let cam = self.scene.views[view].camera;
        if let Some(start) = self.drag_point(&cam, x, y) {
            self.grip_drag = Some(GripDrag {
                view,
                press: [x, y],
                start,
                now: start,
                moved: false,
            });
        }
        true
    }

    /// Pointer motion during a grip drag (on the DragMode plane, the construction plane by
    /// default; a snap under the cursor in that view wins).
    pub(super) fn grip_motion(&mut self, x: f64, y: f64) {
        let snapped = self
            .snapped(x, y)
            .filter(|_| self.scene.view_at(x, y) == self.grip_drag.as_ref().map(|g| g.view))
            // Off the CPlane (DragMode World / View) only an object snap wins: the grid
            // and the bare cursor point lie on the CPlane, not on the drag plane.
            .filter(|s| {
                self.drag_plane == super::view_tools::DragPlane::CPlane
                    || matches!(s.kind, Some(snap::SnapKind::Osnap(_)))
            })
            .map(|s| s.point);
        let Some(view) = self.grip_drag.as_ref().map(|g| g.view) else {
            return;
        };
        let cam = self.scene.views[view].camera;
        let p = snapped.or_else(|| self.drag_point(&cam, x, y));
        let g = self.grip_drag.as_mut().expect("checked");
        if let Some(p) = p {
            g.now = p;
        }
        if !narwhal_ui_core::selection_gesture::is_click(g.press[0], g.press[1], x, y) {
            g.moved = true;
        }
    }

    /// The release: one Undo record moving the selected grips by the drag.
    pub(super) fn grip_release(&mut self, x: f64, y: f64) -> Changed {
        self.grip_motion(x, y);
        let g = self.grip_drag.take().expect("checked");
        let d = [0, 1, 2].map(|i| g.now[i] - g.start[i]);
        let mut changed = Changed {
            redraw: true,
            ..Default::default()
        };
        if g.moved && d.iter().any(|v| *v != 0.0) {
            let mut m = [0.0; 16];
            for i in 0..4 {
                m[i * 5] = 1.0;
            }
            (m[3], m[7], m[11]) = (d[0], d[1], d[2]);
            let (keep, grips) = (self.scene.selected.clone(), self.sel_points.clone());
            let moved = self.move_points(&m);
            // The edit re-lists the display; the dragged object and grips stay picked.
            self.scene.selected = keep;
            self.sel_points = grips;
            match moved {
                Ok(_) => {
                    let n = self.sel_points.len();
                    let s = if n == 1 { "" } else { "s" };
                    let what = self.picked_point_word();
                    self.hud.cmd.message(format!("Moved {n} {what}{s}"));
                    changed.upload = true;
                }
                Err(e) => {
                    let what = self.picked_point_word();
                    self.hud.cmd.message(format!("Drag {what}: {e}"))
                }
            }
        }
        self.sync();
        changed
    }

    /// Esc / focus loss / Undo during a grip drag: nothing applied.
    pub(super) fn grip_cancel(&mut self) -> bool {
        if self.grip_drag.take().is_none() {
            return false;
        }
        let what = self.picked_point_word();
        self.hud.cmd.message(format!("Drag {what} cancelled"));
        true
    }

    /// The running drag of the selected grips as a matrix (display only): a direct grip
    /// drag, or a Gumball drag of grips.
    pub(super) fn live_points_transform(&self) -> Option<[f64; 16]> {
        if let Some(g) = self.grip_drag.as_ref().filter(|g| g.moved) {
            let d = [0, 1, 2].map(|i| g.now[i] - g.start[i]);
            return Some(crate::geom::translation(d));
        }
        self.gumball_points_transform()
    }

    /// The running Gumball drag's matrix when it moves the selected GRIPS (not their
    /// objects); None otherwise. Display only -- the release moves the points through
    /// `perform` exactly as before.
    pub(super) fn gumball_points_transform(&self) -> Option<[f64; 16]> {
        let g = self.gum.as_ref()?;
        (g.moved
            && g.extrude.is_none()
            && !g.copy
            && !self.gum_menu.relocating
            && !self.sel_points.is_empty())
        .then_some(g.total)
    }

    /// The dragged curves, surfaces and mesh edges as they would be after the release
    /// (display only; SoftTransform's neighbours included): a direct grip drag, or a Gumball
    /// drag of picked grips (owner bug 2026-12-30 -- the curve must deform live, not slide
    /// or stay put).
    pub(super) fn grip_ghost_wires(&self) -> Vec<Vec<P3>> {
        let Some(m) = self.live_points_transform() else {
            return Vec::new();
        };
        let all = self.point_shares();
        let shares = |id: &[u8; 16]| all.iter().find(|(k, _)| k == id).map(|(_, s)| s);
        let mut out = Vec::new();
        for o in &self.scene.doc.objects {
            let Geometry::Curve(c) = &o.geometry else {
                continue;
            };
            let Some(shares) = shares(&o.id) else {
                continue;
            };
            let Ok(cvs) = self.curve_moved(&o.id, c, shares, &m) else {
                continue;
            };
            let c = crate::document::NurbsCurve { cvs, ..c.clone() };
            out.push(crate::tess::sample_curve(&c, 0.0));
        }
        // A one-face surface: its moved surface's boundary and mid isocurves (OURS:
        // today's app edits in place, so its surface follows the drag; the trims of a
        // trimmed face are not re-fitted for the ghost -- the release does that).
        for o in &self.scene.doc.objects {
            let Geometry::Brep { faces, .. } = &o.geometry else {
                continue;
            };
            let [f] = faces.as_slice() else { continue };
            let Some(shares) = shares(&o.id).filter(|s| s.len() == f.surface.cvs.len() / 4) else {
                continue;
            };
            let mut srf = f.surface.clone();
            super::soft_transform::move_cvs(&mut srf.cvs, shares, &m);
            out.extend(surface_ghost(&srf));
        }
        out.extend(self.mesh_ghost(&all, &m));
        out
    }
}

/// The number of distinct grips of a CLOSED curve whose trailing control points repeat
/// its leading ones, or None for any other curve. Index `k` and every `j` with
/// `j % m == k % m` are one grip (defect 2026-12-30: dragging one of two
/// coincident CVs opened the closed curve, and its unmoved twin showed as a stray point).
/// - periodic (unclamped start): the last `degree` CVs wrap the first `degree`, so
///   `m = n - degree` (DERIVED: openNURBS's periodic form, which `periodic_curve` builds
///   for a closed `Curve`; the reference shows one grip per distinct CV);
/// - clamped and closed: the last CV coincides with the first, so `m = n - 1`.
pub(crate) fn closed_curve_grips(c: &crate::document::NurbsCurve) -> Option<usize> {
    let n = c.cvs.len() / 4;
    let d = c.order.checked_sub(1)?;
    if d == 0 || n < 3 {
        return None;
    }
    let p = |k: usize| {
        let h = &c.cvs[4 * k..4 * k + 4];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3], h[3]]
    };
    let same = |a: usize, b: usize| {
        let (a, b) = (p(a), p(b));
        (0..4).all(|i| (a[i] - b[i]).abs() <= 1e-9 * (1.0 + a[i].abs().max(b[i].abs())))
    };
    let clamped = c.knots.len() >= d && c.knots[..d].iter().all(|&t| t == c.knots[0]);
    if !clamped && n > d + 1 && (0..d).all(|i| same(i, n - d + i)) {
        return Some(n - d);
    }
    (clamped && same(0, n - 1)).then_some(n - 1)
}

impl App {
    /// `closed_curve_grips` of the curve object `id`.
    pub(super) fn closed_grips(&self, id: &[u8; 16]) -> Option<usize> {
        match self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| &o.id == id)
            .map(|o| &o.geometry)
        {
            Some(Geometry::Curve(c)) => closed_curve_grips(c),
            _ => None,
        }
    }

    /// The picked control points with every closed-curve twin added (the edit set).
    pub(super) fn picked_with_twins(&self) -> Vec<([u8; 16], usize)> {
        let mut out: Vec<([u8; 16], usize)> = Vec::new();
        for &(id, k) in &self.sel_points {
            let n = self.document_control_points(&id).len();
            let ks: Vec<usize> = match self.closed_grips(&id) {
                Some(m) => (0..n).filter(|j| j % m == k % m).collect(),
                None => vec![k],
            };
            for j in ks {
                if !out.contains(&(id, j)) {
                    out.push((id, j));
                }
            }
        }
        out
    }
}

/// HidePt / ShowPt / InvertPt (#1397, #1396): display state of the drawn control
/// points. Nothing here edits geometry or records Undo (DERIVED: display state only).
/// OURS: the hidden set is keyed by (object id, point index) and remembers the point
/// count; an edit that changes the count (InsertControlPoint, Rebuild) voids the entry,
/// as do PointsOff and ShowPt. It is not saved with the document.
impl App {
    /// Which of the control points `p` of `id` are neither drawn nor pickable: those HidePt
    /// hides, and those that stand where another one is drawn and move with it -- a closed
    /// curve's wrap CVs (never a second, stray point) and a mesh's repeated vertices.
    pub(super) fn hidden_mask(&self, id: &[u8; 16], p: &[P3]) -> Vec<bool> {
        let mut out = vec![false; p.len()];
        if self.shown_mesh(id) {
            let mut seen = std::collections::HashSet::with_capacity(p.len());
            for (q, hide) in p.iter().zip(&mut out) {
                *hide = !seen.insert(super::soft_transform::place(q));
            }
        } else if let Some(m) = self.closed_grips(id) {
            out[m.min(p.len())..].fill(true);
        }
        for (h, k, n) in &self.hidden_points {
            if h == id && *n == p.len() && *k < p.len() {
                out[*k] = true;
            }
        }
        out
    }

    /// Control point `k` of `id` is in [`Self::hidden_mask`].
    pub(super) fn point_hidden(&self, id: &[u8; 16], k: usize) -> bool {
        self.hidden_mask(id, &self.control_points(id))
            .get(k)
            .copied()
            .unwrap_or(true)
    }

    /// Starts HidePt, ShowPt or InvertPt by name; `None` for any other word.
    pub(super) fn hidden_points_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        let name = ["HidePt", "ShowPt", "InvertPt"]
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        // Entries whose object is gone or whose point count changed are void.
        let live: Vec<([u8; 16], usize, usize)> = self
            .hidden_points
            .iter()
            .copied()
            .filter(|(id, _, n)| *n == self.control_points(id).len() && *n > 0)
            .collect();
        self.hidden_points = live;
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let line = match name {
            "HidePt" => {
                // OURS: acts on the selected control points; picking points inside the
                // command is not implemented yet.
                let picked = std::mem::take(&mut self.sel_points);
                if picked.is_empty() {
                    "HidePt: no control points are selected; select control points \
                     first (picking them inside HidePt is not implemented yet)"
                        .to_string()
                } else {
                    let mut masks = std::collections::HashMap::new();
                    for (id, k) in &picked {
                        let hidden = masks.entry(*id).or_insert_with(|| {
                            let p = self.control_points(id);
                            self.hidden_mask(id, &p)
                        });
                        if hidden.get(*k) == Some(&false) {
                            hidden[*k] = true;
                            self.hidden_points.push((*id, *k, hidden.len()));
                        }
                    }
                    format!(
                        "HidePt: {} control point{} hidden",
                        picked.len(),
                        plural(picked.len())
                    )
                }
            }
            "ShowPt" => {
                let n = self.hidden_points.len();
                self.hidden_points.clear();
                format!("ShowPt: {n} hidden control point{} shown", plural(n))
            }
            _ => {
                let shown = self.shown_points();
                if shown.is_empty() {
                    "InvertPt: no control points are on".to_string()
                } else {
                    let picked: std::collections::HashSet<_> = self.sel_points.iter().collect();
                    let mut next = Vec::new();
                    for id in &shown {
                        let hidden = self.hidden_mask(id, &self.control_points(id));
                        next.extend(
                            (0..hidden.len())
                                .filter(|k| !hidden[*k] && !picked.contains(&(*id, *k)))
                                .map(|k| (*id, k)),
                        );
                    }
                    drop(picked);
                    self.sel_points = next;
                    let n = self.sel_points.len();
                    format!("InvertPt: {n} control point{} selected", plural(n))
                }
            }
        };
        self.hud.cmd.message(line);
        Some(Changed {
            redraw: true,
            upload: true,
            geometry: false,
        })
    }
}

/// AddNextU / AddNextV / AddPrevU / AddPrevV (#1895-#1898). MEASURED the command
/// reference: each "adds the control point in the positive (negative) u (v) direction
/// to the selection". Display state only: no geometry edit, no Undo record.
/// OURS: for every selected control point the neighbour one step along the direction
/// is added (the selection is kept); a surface's points are u-major (`i * count_v + j`),
/// so u steps `i` and v steps `j`; a curve has only a u direction (V adds nothing); a
/// closed curve's grips wrap round its seam, a surface's and an open curve's stop at
/// the last row; hidden points are not added; solid vertex grips have no u/v grid and
/// are left alone.
impl App {
    /// The (u, v) control-point grid of `id`: a surface's counts, a curve's `[n, 1]`.
    /// None for anything without a u/v grid (solid vertex grips, no points).
    pub(super) fn point_grid(&self, id: &[u8; 16]) -> Option<[usize; 2]> {
        let n = self.document_control_points(id).len();
        if n == 0 || self.solid_grips(id).is_some() {
            return None;
        }
        if let Some((_, c)) = self.trimmed_surface(id) {
            return Some(c);
        }
        match self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| &o.id == id)
            .map(|o| &o.geometry)
        {
            Some(Geometry::Curve(_)) => Some([n, 1]),
            Some(Geometry::Brep { faces, .. }) => {
                let c = faces.first()?.surface.count;
                (c[0] * c[1] == n).then_some(c)
            }
            _ => None,
        }
    }

    /// The neighbour of point `k` of `id` one step along `dir` (0 = u, 1 = v) by
    /// `step` (+1 next, -1 previous); None past an open end.
    pub(super) fn point_neighbour(
        &self,
        id: &[u8; 16],
        k: usize,
        dir: usize,
        step: isize,
    ) -> Option<usize> {
        let [nu, nv] = self.point_grid(id)?;
        if dir == 0 && nv == 1 {
            // A curve: wrap round a closed curve's seam.
            if let Some(m) = self.closed_grips(id) {
                return Some(((k % m) as isize + step).rem_euclid(m as isize) as usize);
            }
        }
        let (i, j) = (k / nv, k % nv);
        let (i, j) = if dir == 0 {
            (i as isize + step, j as isize)
        } else {
            (i as isize, j as isize + step)
        };
        (i >= 0 && j >= 0 && (i as usize) < nu && (j as usize) < nv)
            .then(|| i as usize * nv + j as usize)
    }

    /// Starts AddNextU, AddNextV, AddPrevU or AddPrevV by name; `None` for any other word.
    pub(super) fn add_next_points_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        // SelConnected (reference help: "selects adjacent control points"): the u and v
        // neighbours on both sides. OURS: a mesh's and a solid's vertex grips have no u/v
        // grid, so nothing is added for them (the message counts what was added).
        const ALL: [(usize, isize); 4] = [(0, 1), (0, -1), (1, 1), (1, -1)];
        let (name, steps): (&str, &[(usize, isize)]) = [
            ("AddNextU", &[(0, 1)][..]),
            ("AddNextV", &[(1, 1)][..]),
            ("AddPrevU", &[(0, -1)][..]),
            ("AddPrevV", &[(1, -1)][..]),
            ("SelConnected", &ALL[..]),
        ]
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        let line = if self.sel_points.is_empty() {
            format!("{name}: no control points are selected; select control points first")
        } else {
            let mut added = 0usize;
            for (id, k) in self.sel_points.clone() {
                for &(dir, step) in steps {
                    let Some(q) = self.point_neighbour(&id, k, dir, step) else {
                        continue;
                    };
                    if !self.point_hidden(&id, q) && !self.sel_points.contains(&(id, q)) {
                        self.sel_points.push((id, q));
                        added += 1;
                    }
                }
            }
            let plural = if added == 1 { "" } else { "s" };
            format!("{name}: {added} control point{plural} added to the selection")
        };
        self.hud.cmd.message(line);
        Some(Changed {
            redraw: true,
            upload: true,
            geometry: false,
        })
    }
}

/// Samples per ghost isocurve.
const GHOST_SAMPLES: usize = 48;

/// Boundary and mid-parameter isocurves of `s` (u-major grid evaluation).
pub(super) fn surface_ghost(s: &crate::document::NurbsSurface) -> Vec<Vec<P3>> {
    let dom = |d: usize| (s.knots[d][s.order[d] - 2], s.knots[d][s.count[d] - 1]);
    let ((u0, u1), (v0, v1)) = (dom(0), dom(1));
    let ramp = |a: f64, b: f64| -> Vec<f64> {
        (0..GHOST_SAMPLES)
            .map(|i| a + (b - a) * i as f64 / (GHOST_SAMPLES - 1) as f64)
            .collect()
    };
    let three = |a: f64, b: f64| vec![a, 0.5 * (a + b), b];
    let mut out = Vec::new();
    // Rows of constant u, then columns of constant v.
    if let Some(g) = crate::tess::surface_grid(s, &three(u0, u1), &ramp(v0, v1)) {
        out.extend(g);
    }
    if let Some(g) = crate::tess::surface_grid(s, &ramp(u0, u1), &three(v0, v1)) {
        out.extend((0..3).map(|j| g.iter().map(|row| row[j]).collect::<Vec<_>>()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;

    /// MEASURED today's PointsOnCmd and parity grips/01: the polyline stays selected
    /// (yellow, with the Gumball) while its points are on.
    #[test]
    fn points_on_keeps_the_polyline_selected_with_the_gumball() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Polyline\n0,0,0\n20,0,0\n20,20,0\n\n");
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        assert_eq!(a.scene.selected, vec![0], "{:?}", a.hud.cmd.transcript());
        assert!(!a.hud.marks.gumball.is_empty(), "the Gumball is drawn");
        assert!(!a.hud.marks.points.is_empty(), "the points are drawn");
    }

    /// MEASURED parity creation/sphere_mouse/04: a selected sphere draws its view
    /// silhouette (the rim circle) in the selection yellow; unselected, no yellow rim.
    #[cfg(feature = "exact")] // Sphere needs the OCCT kernel.
    #[test]
    fn a_selected_sphere_draws_a_yellow_silhouette() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Sphere\n0,0,0\n5\n");
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let yellow_near_rim = |a: &App| {
            let (w, _h, px) = a.scene.capture(&gpu, 0).unwrap();
            let cam = a.scene.views[0].camera;
            let mut hits = 0;
            for deg in (0..360).step_by(15) {
                let t = (deg as f64).to_radians();
                let (x, y) =
                    crate::snap::project(&cam, [5.0 * t.cos(), 5.0 * t.sin(), 0.0]).unwrap();
                let (x, y) = (x - cam.x0, y - cam.y0);
                let found = (-2i32..=2).any(|dy| {
                    (-2i32..=2).any(|dx| {
                        let k =
                            (((y as i32 + dy) as u32) * w + (x as i32 + dx) as u32) as usize * 4;
                        px[k] > 180 && px[k + 1] > 140 && (px[k + 2] as i32) < 110
                    })
                });
                hits += found as u32;
            }
            hits
        };
        assert_eq!(yellow_near_rim(&a), 0, "unselected: no yellow rim");
        a.scene.selected = vec![0];
        a.sync();
        assert!(
            yellow_near_rim(&a) >= 20,
            "selected: a yellow rim, {}",
            yellow_near_rim(&a)
        );
    }

    /// MEASURED today's `bridge.control_points` (curves only) and parity
    /// creation/sphere_mouse/04: a selected sphere shows no automatic grips.
    #[cfg(feature = "exact")] // Sphere needs the OCCT kernel.
    #[test]
    fn a_selected_sphere_shows_no_automatic_grips() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Sphere\n0,0,0\n5\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        a.scene.selected = vec![0];
        a.sync();
        assert!(a.shown_points().is_empty());
        assert!(a.hud.marks.points.is_empty() && a.hud.marks.polygon.is_empty());
        assert!(!a.hud.marks.gumball.is_empty(), "the Gumball is drawn");
    }

    /// With a control point selected, a Gumball drag previews only that point (its
    /// other endpoint stays put live) and commits one point-only Undo record (#1589).
    #[test]
    fn gumball_drag_with_selected_control_point_moves_only_that_point() {
        use narwhal_host_gumball as hg;
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n0,0,0\n40,0,0\n");
        a.scene.selected = vec![0];
        a.sync();
        if !a.hud.flag("gumball") {
            a.hud.toggle("gumball");
        }
        typed(&mut a, "PointsOn\n");
        let id = a.scene.doc.objects[0].id;
        let cam = a.scene.views[0].camera;
        let (px, py) = snap::project(&cam, [0.0, 0.0, 0.0]).unwrap();
        a.click(px, py);
        assert_eq!(a.sel_points, vec![(id, 0)], "{:?}", a.hud.cmd.transcript());
        let w = a.gumball_widget(0).expect("gumball");
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == hg::KIND_MOVE && h.axis == 0)
            .expect("X arrow");
        let line = &h.hot[0];
        let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
        a.cursor(x, y);
        a.press_with(x, y, false, false);
        for k in 1..=8 {
            a.cursor(x + 16.0 * k as f64 / 8.0, y);
        }
        let live = a.control_points(&id);
        assert!(live[0][0] > 1e-6, "the selected point moves live: {live:?}");
        // The deformed line is ghosted live: from the moved point to the fixed end.
        let ghost = a.grip_ghost_wires();
        assert_eq!(ghost.len(), 1, "one ghosted curve");
        let (g0, g1) = (ghost[0][0], *ghost[0].last().unwrap());
        assert!(
            (g0[0] - live[0][0]).abs() < 1e-6 && (g1[0] - 40.0).abs() < 1e-6,
            "{g0:?} {g1:?}"
        );
        assert!(!a.hud.marks.preview.is_empty(), "the ghost is drawn");
        assert!(
            a.hud.marks.moved.is_empty(),
            "the whole line is not drawn moved"
        );
        assert_eq!(
            live[1],
            [40.0, 0.0, 0.0],
            "the unselected endpoint stays put during the drag"
        );
        assert_eq!(
            a.document_control_points(&id)[0],
            [0.0, 0.0, 0.0],
            "document unchanged mid-drag"
        );
        a.release(x + 16.0, y);
        let doc = a.document_control_points(&id);
        assert!((doc[0][0] - live[0][0]).abs() < 1e-6, "{doc:?}");
        assert_eq!(doc[1], [40.0, 0.0, 0.0], "only the selected point commits");
        assert!(a.hud.marks.preview.is_empty() || a.gum.is_none());
    }

    /// Owner bug 2026-12-24: a Gumball drag of a curve with its points on must carry the
    /// points along EVERY frame of the drag, not only after the release.
    #[test]
    fn gumball_drag_moves_the_shown_points_live() {
        use narwhal_host_gumball as hg;
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Polyline\n0,0,0\n20,0,0\n20,20,0\n\n");
        a.scene.selected = vec![0];
        a.sync();
        if !a.hud.flag("gumball") {
            a.hud.toggle("gumball");
        }
        typed(&mut a, "PointsOn\n");
        let id = a.scene.doc.objects[0].id;
        assert_eq!(a.shown_points(), vec![id]);
        let doc_pts = a.document_control_points(&id);
        let w = a.gumball_widget(0).expect("gumball");
        let cam = a.scene.views[0].camera;
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == hg::KIND_MOVE && h.axis == 0)
            .expect("X arrow");
        let line = &h.hot[0];
        let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
        a.cursor(x, y);
        a.press_with(x, y, false, false);
        for k in 1..=8 {
            a.cursor(x + 16.0 * k as f64 / 8.0, y);
        }
        let m = a.gum.as_ref().expect("dragging").total;
        assert!(m[3] > 1e-6, "the drag moved +X: {m:?}");
        // The document is untouched mid-drag; the shown points are the moved ones.
        assert_eq!(a.document_control_points(&id), doc_pts);
        let live: Vec<P3> = doc_pts
            .iter()
            .map(|q| [q[0] + m[3], q[1] + m[7], q[2] + m[11]])
            .collect();
        assert_eq!(a.control_points(&id), live, "points follow the drag live");
        for q in &live {
            let s = snap::project(&cam, *q).unwrap();
            let inside = s.0 >= cam.x0
                && s.0 <= cam.x0 + cam.width
                && s.1 >= cam.y0
                && s.1 <= cam.y0 + cam.height;
            if !inside {
                continue;
            }
            assert!(
                a.hud
                    .marks
                    .points
                    .iter()
                    .any(|(p, _, _)| (p.0 - s.0).abs() < 1e-6 && (p.1 - s.1).abs() < 1e-6),
                "a point is drawn at the moved {q:?}"
            );
        }
        a.release(x + 16.0, y);
        assert_eq!(a.control_points(&id), a.document_control_points(&id));
        assert!(
            (a.document_control_points(&id)[0][0] - live[0][0]).abs() < 1e-9,
            "committed there"
        );
    }

    pub(super) fn top_line() -> App {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        // Gumball off isolates the grip gestures from its handles.
        if a.hud.flag("gumball") {
            a.hud.toggle("gumball");
        }
        a
    }

    pub(super) fn at(a: &App, p: P3) -> (f64, f64) {
        snap::project(&a.scene.views[0].camera, p).unwrap()
    }

    fn end_x(a: &App) -> f64 {
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        c.cvs[4] / c.cvs[7]
    }

    fn grips_drawn(a: &App) -> usize {
        a.hud.marks.points.len()
    }

    /// I-F1: selecting one curve draws its grips; deselecting or a two-object
    /// selection hides them; PointsOff suppresses them until the selection changes;
    /// explicit PointsOn survives deselection.
    #[test]
    fn one_selected_curve_shows_automatic_grips() {
        let mut a = top_line();
        typed(&mut a, "Line\n0,2,0\n4,2,0\n");
        a.scene.selected.clear();
        a.sync();
        let none = grips_drawn(&a);
        let (x, y) = at(&a, [2.0, 0.0, 0.0]);
        a.click(x, y);
        assert_eq!(a.scene.selected, vec![0]);
        assert_eq!(grips_drawn(&a), none + 8, "2 grips x 4 views");
        // Two objects selected: no automatic grips.
        let (x2, y2) = at(&a, [2.0, 2.0, 0.0]);
        a.click_with(x2, y2, true, false);
        assert_eq!(
            a.scene.selected.len(),
            2,
            "{:?} {:?}",
            a.scene.selected,
            a.hud.cmd.transcript()
        );
        assert_eq!(grips_drawn(&a), none);
        // PointsOff with the one curve selected hides them until the selection changes.
        a.click(x, y);
        typed(&mut a, "PointsOff\n");
        assert_eq!(grips_drawn(&a), none, "suppressed");
        // run5 grips/03: PointsOn then PointsOff on the same selected curve clears its
        // grips too (the automatic grips must not reappear once PointsOn is gone).
        // A fresh selection first, so no earlier suppression is in force.
        let (ex, ey) = at(&a, [10.0, -6.0, 0.0]);
        a.click(ex, ey);
        a.click(x, y);
        assert_eq!(a.scene.selected, vec![0]);
        typed(&mut a, "PointsOn\n");
        assert_eq!(grips_drawn(&a), none + 8, "PointsOn shows them");
        typed(&mut a, "PointsOff\n");
        assert_eq!(
            grips_drawn(&a),
            none,
            "PointsOff after PointsOn clears them"
        );
        let (ex, ey) = at(&a, [10.0, -6.0, 0.0]);
        a.click(ex, ey);
        assert!(a.scene.selected.is_empty(), "a click on nothing deselects");
        a.click(x, y);
        assert_eq!(grips_drawn(&a), none + 8, "selection changed: back");
        // MEASURED today: idle Esc keeps the object selection.
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert_eq!(a.scene.selected, vec![0]);
        // Explicit PointsOn stays after deselection.
        typed(&mut a, "PointsOn\n");
        a.click(ex, ey);
        assert!(a.scene.selected.is_empty());
        assert_eq!(grips_drawn(&a), none + 8);
        // ... and the next command still runs.
        typed(&mut a, "Line\n0,5,0\n1,5,0\n");
        assert_eq!(a.scene.doc.objects.len(), 3);
    }

    /// I-F2: a press on an automatic grip drags it; the release is one Undo record;
    /// the curve stays selected and no object pick or rectangle happens.
    #[test]
    fn direct_grip_drag_moves_one_point_as_one_undo() {
        let mut a = top_line();
        let (x, y) = at(&a, [2.0, 0.0, 0.0]);
        a.click(x, y);
        let id = a.scene.doc.objects[0].id;
        assert_eq!(a.scene.selected, vec![0], "{:?}", a.hud.cmd.transcript());
        assert_eq!(a.shown_points(), vec![id]);
        let (px, py) = at(&a, [4.0, 0.0, 0.0]);
        a.press_with(px, py, false, false);
        assert_eq!(a.sel_points, vec![(id, 1)]);
        let (mx, my) = at(&a, [5.0, 0.0, 0.0]);
        a.cursor(mx, my);
        assert!(
            !a.hud.marks.preview.is_empty(),
            "the dragged curve is ghosted"
        );
        let (qx, qy) = at(&a, [6.0, 0.0, 0.0]);
        a.cursor(qx, qy);
        a.release(qx, qy);
        assert!((end_x(&a) - 6.0).abs() < 1e-6, "{}", end_x(&a));
        assert_eq!(a.scene.selected, vec![0], "the curve stays selected");
        assert!(a.hud.sel_rect.is_none());
        assert!(a.hud.marks.preview.is_empty());
        typed(&mut a, "Undo\n");
        assert!((end_x(&a) - 4.0).abs() < 1e-9, "one Undo restores it");
        typed(&mut a, "Line\n0,5,0\n1,5,0\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "next command runs");
    }

    /// Esc during a grip drag abandons it: nothing moves, nothing recorded.
    #[test]
    fn esc_abandons_a_grip_drag() {
        let mut a = top_line();
        let (x, y) = at(&a, [2.0, 0.0, 0.0]);
        a.click(x, y);
        let (px, py) = at(&a, [4.0, 0.0, 0.0]);
        a.press_with(px, py, false, false);
        let (qx, qy) = at(&a, [6.0, 0.0, 0.0]);
        a.cursor(qx, qy);
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        a.release(qx, qy);
        assert!((end_x(&a) - 4.0).abs() < 1e-9);
        typed(&mut a, "Line\n0,5,0\n1,5,0\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// A flat 3x3 surface (0..4 square) on the Top CPlane, selected with grips shown.
    fn top_surface() -> App {
        let mut a = four_views();
        a.scene.active = 0;
        let mut cvs = Vec::new();
        for i in 0..3 {
            for j in 0..3 {
                cvs.extend([i as f64 * 2.0, j as f64 * 2.0, 0.0, 1.0]);
            }
        }
        let face = crate::document::Face {
            surface: crate::document::NurbsSurface {
                order: [3, 3],
                count: [3, 3],
                knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 0.0, 1.0, 1.0]],
                cvs,
                rational: false,
            },
            planar: true,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        let srf = Geometry::Brep {
            faces: vec![face],
            edges: Vec::new(),
        };
        a.history.add(&mut a.scene.doc, srf).unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear(); // today's PointsOn keeps the selection; these tests work on the points alone
        a.sync();
        a
    }

    /// Delete with a SURFACE control point picked: removing a surface point exactly is not
    /// implemented, so it is refused by name and the surface is NOT deleted (owner bug
    /// 2026-12-31: Delete on a picked point took the whole object).
    #[test]
    fn delete_on_a_picked_surface_point_is_refused_by_name_and_keeps_the_surface() {
        let mut a = top_surface();
        let id = a.scene.doc.objects[0].id;
        let before = a.scene.doc.objects[0].geometry.clone();
        a.sel_points = vec![(id, 4)];
        typed(&mut a, "Delete\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "the surface was deleted");
        assert_eq!(a.scene.doc.objects[0].geometry, before);
        let said = a.hud.cmd.transcript().join("\n");
        assert!(
            said.contains("Delete: '") && said.contains("is not a curve; nothing changed"),
            "{said}"
        );
    }

    /// Item 4: dragging a SURFACE grip ghosts the moved surface (its boundary and mid
    /// isocurves follow the grip), not only curves.
    #[test]
    fn a_surface_grip_drag_ghosts_the_moved_surface() {
        let mut a = top_surface();
        let id = a.scene.doc.objects[0].id;
        // The corner grip (4, 4) is control point 8.
        let (px, py) = at(&a, [4.0, 4.0, 0.0]);
        a.press_with(px, py, false, false);
        assert_eq!(a.sel_points, vec![(id, 8)], "{:?}", a.hud.cmd.transcript());
        let (mx, my) = at(&a, [7.0, 4.0, 0.0]);
        a.cursor(mx, my);
        let ghost = a.grip_ghost_wires();
        assert_eq!(ghost.len(), 6, "3 + 3 isocurves");
        let reach = ghost
            .iter()
            .flatten()
            .map(|p| p[0])
            .fold(f64::MIN, f64::max);
        assert!(
            (reach - 7.0).abs() < 1e-6,
            "the ghost reaches the grip: {reach}"
        );
        assert!(!a.hud.marks.preview.is_empty(), "the ghost is drawn");
        esc_and_check(&mut a);
    }

    fn esc_and_check(a: &mut App) {
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.grip_ghost_wires().is_empty());
    }

    /// Extend by typed length, picking the curve with the mouse (#1593: plain-curve
    /// picks must work; typed-name paths alone do not prove the GUI path).
    #[test]
    fn extend_by_typed_length_by_clicking_the_curve() {
        let mut a = top_line();
        typed(&mut a, "Extend\n2\n");
        let (x, y) = at(&a, [3.9, 0.0, 0.0]);
        a.click(x, y);
        typed(&mut a, "\n");
        assert!(
            (end_x(&a) - 6.0).abs() < 1e-6,
            "end_x={} transcript={:?}",
            end_x(&a),
            a.hud.cmd.transcript()
        );
    }

    /// Extend to a boundary curve, both picks by mouse.
    #[test]
    fn extend_to_boundary_by_clicking() {
        let mut a = top_line();
        typed(&mut a, "Line\n5,-2,0\n5,2,0\n");
        typed(&mut a, "Extend\n");
        let (bx, by) = at(&a, [5.0, 0.5, 0.0]);
        a.click(bx, by);
        typed(&mut a, "\n");
        let (x, y) = at(&a, [3.9, 0.0, 0.0]);
        a.click(x, y);
        typed(&mut a, "\n");
        assert!(
            (end_x(&a) - 5.0).abs() < 1e-6,
            "end_x={} transcript={:?}",
            end_x(&a),
            a.hud.cmd.transcript()
        );
    }

    #[cfg(feature = "exact")]
    fn front_at(a: &App, p: P3) -> (f64, f64) {
        snap::project(&a.scene.views[2].camera, p).unwrap()
    }

    #[cfg(feature = "exact")]
    fn cylinder(a: &mut App, z: f64) {
        typed(a, &format!("Cylinder\n0,0,{z}\n2\n5\n"));
        a.scene.rebuild();
        a.sync();
    }

    #[cfg(feature = "exact")]
    fn last_recipe(a: &App) -> serde_json::Value {
        let Geometry::Solid(crate::exact::Source::Recipe(s)) =
            &a.scene.doc.objects.last().unwrap().geometry
        else {
            panic!("last object is not an exact solid")
        };
        serde_json::from_str(s).unwrap()
    }

    /// Extend to a surface EDGE picked by clicking it (cylinder top rim): the edge
    /// is the boundary curve, highlighted while the command runs (#1593).
    #[cfg(feature = "exact")]
    #[test]
    fn extend_to_a_surface_edge_by_clicking() {
        let mut a = four_views();
        cylinder(&mut a, 0.0);
        typed(&mut a, "Line\n0,2,10\n0,2,7\n");
        a.scene.active = 2;
        a.sync_cplane();
        typed(&mut a, "Extend\n");
        let (bx, by) = front_at(&a, [0.0, 2.0, 5.0]);
        a.click(bx, by);
        assert_eq!(
            a.picked_edge_curves.len(),
            1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        a.sync();
        assert!(
            !a.hud.marks.parts.is_empty(),
            "the picked edge stays highlighted during the command"
        );
        typed(&mut a, "\n");
        let (x, y) = front_at(&a, [0.0, 2.0, 8.0]);
        a.click(x, y);
        typed(&mut a, "\n");
        let Geometry::Curve(c) = &a.scene.doc.objects[1].geometry else {
            panic!("target line replaced by its extension")
        };
        let last = c.cvs[c.cvs.len() - 4..].to_vec();
        let end = [last[0] / last[3], last[1] / last[3], last[2] / last[3]];
        assert!(
            (end[2] - 5.0).abs() < 1e-6 && end[0].abs() < 1e-6 && (end[1] - 2.0).abs() < 1e-6,
            "extended to the rim edge: {end:?} transcript={:?}",
            a.hud.cmd.transcript()
        );
    }

    /// ExtrudeCrv whose profile is clicked as a surface edge (cylinder top rim).
    #[cfg(feature = "exact")]
    #[test]
    fn extrudecrv_profile_is_a_surface_edge_by_clicking() {
        let mut a = four_views();
        cylinder(&mut a, 0.0);
        a.scene.active = 2;
        a.sync_cplane();
        typed(&mut a, "ExtrudeCrv\n");
        let (x, y) = front_at(&a, [0.0, 2.0, 5.0]);
        a.click(x, y);
        assert_eq!(
            a.picked_edge_curves.len(),
            1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "\n3\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert_eq!(last_recipe(&a)["kind"], "extrusion");
    }

    /// Loft between two surface edges clicked on two cylinders (#1593 live report:
    /// `Error: {surface}: not a curve`).
    #[cfg(feature = "exact")]
    #[test]
    fn loft_between_two_surface_edges_by_clicking() {
        let mut a = four_views();
        cylinder(&mut a, 0.0);
        cylinder(&mut a, 10.0);
        a.scene.active = 2;
        a.sync_cplane();
        typed(&mut a, "Loft\n");
        let (x1, y1) = front_at(&a, [0.0, 2.0, 5.0]);
        a.click(x1, y1);
        let (x2, y2) = front_at(&a, [0.0, 2.0, 10.0]);
        a.click(x2, y2);
        assert_eq!(
            a.picked_edge_curves.len(),
            2,
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert_eq!(last_recipe(&a)["kind"], "loft");
    }

    /// EdgeSrf between two surface edges clicked on two cylinders (#1593: EdgeSrf
    /// only wanted standalone curves, never surface edges).
    #[cfg(feature = "exact")]
    #[test]
    fn edgesrf_between_two_surface_edges_by_clicking() {
        let mut a = four_views();
        cylinder(&mut a, 0.0);
        cylinder(&mut a, 10.0);
        a.scene.active = 2;
        a.sync_cplane();
        typed(&mut a, "EdgeSrf\n");
        let (x1, y1) = front_at(&a, [0.0, 2.0, 5.0]);
        a.click(x1, y1);
        let (x2, y2) = front_at(&a, [0.0, 2.0, 10.0]);
        a.click(x2, y2);
        assert_eq!(
            a.picked_edge_curves.len(),
            2,
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert_eq!(last_recipe(&a)["kind"], "edge_surface");
    }

    /// A degree-3 curve with 6 control points, PointsOn, nothing selected.
    fn six_point_curve() -> (App, [u8; 16]) {
        let mut a = four_views();
        a.scene.active = 0;
        if a.hud.flag("gumball") {
            a.hud.toggle("gumball");
        }
        typed(
            &mut a,
            "Curve\n0,0,0\n2,2,0\n4,0,0\n6,2,0\n8,0,0\n10,2,0\n\n",
        );
        let id = a.scene.doc.objects.last().unwrap().id;
        a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        assert_eq!(a.control_points(&id).len(), 6);
        (a, id)
    }

    /// Defect 2026-12-30, the reported case: a degree-3 Curve of 7 clicks
    /// whose last lands on the first closes PERIODIC (one seam grip, no stray twin); with
    /// points on and one point picked, a Gumball Z drag moves only that grip (the curve
    /// is ghosted deformed, never drawn moved whole), the curve stays closed, and the
    /// readout says control points moved.
    #[test]
    fn bug1_closed_curve_gumball_z_drag_of_one_grip_keeps_it_closed() {
        use narwhal_host_gumball as hg;
        let mut a = four_views();
        a.scene.active = 0;
        typed(
            &mut a,
            "Curve\n-5.318593483146067,1.0987513483146067,0\n6.3377251685393245,4.69756011235955,0\n\
             20.828503820224714,-1.5764693258426967,0\n9.204033033707866,-7.977890224719101,0\n\
             -14.968496629213481,-8.869630449438203,0\n-15.605453932584268,0.2070111235955056,0\n\
             -5.318593483146067,1.0987513483146067,0\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let id = a.scene.doc.objects[0].id;
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!("a curve")
        };
        // Periodic: 6 distinct CVs + 3 wrapped, unclamped knots.
        assert_eq!((c.order, c.cvs.len() / 4), (4, 9), "{c:?}");
        assert_eq!(closed_curve_grips(c), Some(6));
        a.scene.selected = vec![0];
        a.sync();
        if !a.hud.flag("gumball") {
            a.hud.toggle("gumball");
        }
        typed(&mut a, "PointsOn\n");
        // The wrap CVs are not drawn or pickable (no stray point on the seam).
        assert!((6..9).all(|k| a.point_hidden(&id, k)));
        assert!((0..6).all(|k| !a.point_hidden(&id, k)));
        let p0 = a.document_control_points(&id)[0];
        let (px, py) = at(&a, p0);
        a.click(px, py);
        assert_eq!(a.sel_points, vec![(id, 0)], "{:?}", a.hud.cmd.transcript());
        let view = 1; // Perspective, as in the report
        a.scene.active = view;
        a.scene.views[view]
            .camera
            .zoom_extents([-40.0, -40.0, -40.0], [40.0, 40.0, 40.0]);
        a.sync();
        let w = a.gumball_widget(view).expect("gumball");
        let cam = a.scene.views[view].camera;
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == hg::KIND_MOVE && h.axis == 2)
            .expect("Z arrow");
        let line = &h.hot[0];
        let (l0, l1) = (line[0], *line.last().unwrap());
        let along = |t: f64| [0, 1, 2].map(|i| l0[i] + t * (l1[i] - l0[i]));
        let base = snap::project(&cam, l0).unwrap();
        let (x, y) = snap::project(&cam, along(0.2)).unwrap();
        let tip = snap::project(&cam, l1).unwrap();
        let (dx, dy) = (tip.0 - base.0, tip.1 - base.1);
        let s = 60.0 / dx.hypot(dy);
        let before = a.document_control_points(&id);
        a.cursor(x, y);
        a.press_with(x, y, false, false);
        for k in 1..=8 {
            let t = s * k as f64 / 8.0;
            a.cursor(x + dx * t, y + dy * t);
        }
        assert!(
            a.hud.marks.moved.is_empty(),
            "the whole curve must not be drawn moved"
        );
        assert!(
            !a.hud.marks.preview.is_empty(),
            "the deformed curve is ghosted"
        );
        let live = a.control_points(&id);
        assert!(live[0][2] > 1e-6, "the picked grip moves up live: {live:?}");
        assert_eq!(live[6], live[0], "its wrap twin moves with it live");
        for k in [1, 2, 3, 4, 5, 7, 8] {
            assert_eq!(live[k], before[k], "point {k} stays");
        }
        a.release(x + dx * s, y + dy * s);
        let doc = a.document_control_points(&id);
        assert!(doc[0][2] > 1e-6, "{doc:?}");
        assert_eq!(doc[6], doc[0], "the seam stays closed");
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!("a curve")
        };
        assert_eq!(closed_curve_grips(c), Some(6), "still periodic and closed");
        let msg = a.hud.cmd.transcript().last().unwrap().clone();
        assert!(
            msg.starts_with("Gumball: moved 1 control point ") && msg.ends_with(" along z"),
            "{msg}"
        );
    }

    /// A clamped curve closed by coincident end CVs (e.g. a closed polyline or a read
    /// file): moving either end moves both, so the curve stays closed.
    #[test]
    fn clamped_closed_curve_end_points_move_together() {
        let mut a = four_views();
        let pts = [
            [0.0, 0.0, 0.0],
            [6.0, 0.0, 0.0],
            [6.0, 6.0, 0.0],
            [0.0, 0.0, 0.0],
        ];
        let c = super::super::curve_cmds::control_point_curve(&pts, 2);
        assert_eq!(closed_curve_grips(&c), Some(3));
        a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        a.scene.rebuild();
        let id = a.scene.doc.objects[0].id;
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        assert!(a.point_hidden(&id, 3) && !a.point_hidden(&id, 0));
        a.sel_points = vec![(id, 0)];
        a.move_points(&crate::geom::translation([0.0, 0.0, 2.0]))
            .unwrap();
        let doc = a.document_control_points(&id);
        assert_eq!(doc[0], [0.0, 0.0, 2.0]);
        assert_eq!(doc[3], [0.0, 0.0, 2.0], "the closing end follows");
        // Open curves have no twins.
        let open = super::super::curve_cmds::control_point_curve(&pts[..3], 2);
        assert_eq!(closed_curve_grips(&open), None);
    }

    #[test]
    fn points_label_names_the_control_points() {
        let l = |s: &str, n| super::super::points_label(s.to_string(), n, "control point");
        assert_eq!(
            l("Gumball: moved 2 along z", 1),
            "Gumball: moved 1 control point 2 along z"
        );
        assert_eq!(
            l("Gumball: moved 2 in the xz plane", 3),
            "Gumball: moved 3 control points 2 in the xz plane"
        );
        assert_eq!(l("Gumball: moved 2 along z", 0), "Gumball: moved 2 along z");
    }

    fn window_all(a: &mut App) {
        let (p, q) = (at(a, [-20.0, -20.0, 0.0]), at(a, [30.0, 22.0, 0.0]));
        a.press_with(p.0, p.1, false, false);
        a.release(q.0, q.1);
    }

    fn undo_depth(a: &App) -> usize {
        a.history
            .authority
            .as_ref()
            .map_or(0, |h| h.doc.undo_count())
    }

    /// #1397: HidePt hides the selected points (not drawn, not window- or
    /// click-pickable); ShowPt shows them again; nothing in the geometry or Undo changes.
    #[test]
    fn hidept_hides_selected_points_and_showpt_restores_them() {
        let (mut a, id) = six_point_curve();
        let cvs_before = a.control_points(&id);
        let undo_before = undo_depth(&a);
        a.sync();
        let all = grips_drawn(&a);
        typed(&mut a, "HidePt\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("not implemented yet"));
        a.sel_points = vec![(id, 2)];
        typed(&mut a, "HidePt\n");
        assert!(
            a.sel_points.is_empty(),
            "hiding removes the point from the selection"
        );
        a.sync();
        assert_eq!(
            grips_drawn(&a),
            all - 4,
            "one point less in each of 4 views"
        );
        window_all(&mut a);
        assert_eq!(
            a.sel_points.len(),
            5,
            "{:?} {:?} sel={:?}",
            a.sel_points,
            a.hud.cmd.transcript(),
            a.scene.selected
        );
        assert!(!a.sel_points.contains(&(id, 2)), "{:?}", a.sel_points);
        a.sel_points.clear();
        let (x, y) = at(&a, [4.0, 0.0, 0.0]);
        assert_ne!(
            a.grip_at(x, y),
            Some((id, 2)),
            "the hidden point is not pickable"
        );
        a.click(x, y);
        assert!(!a.sel_points.contains(&(id, 2)));
        a.sel_points.clear();
        typed(&mut a, "ShowPt\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("1 hidden control point shown"));
        a.sync();
        assert_eq!(grips_drawn(&a), all);
        window_all(&mut a);
        assert_eq!(a.sel_points.len(), 6);
        assert_eq!(a.control_points(&id), cvs_before);
        assert_eq!(
            undo_depth(&a),
            undo_before,
            "display state only: no Undo record"
        );
        // PointsOff then PointsOn resets the hidden set.
        a.sel_points = vec![(id, 1)];
        typed(&mut a, "HidePt\n");
        typed(&mut a, "PointsOff\n");
        a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        assert!(!a.point_hidden(&id, 1));
        // A changed point count voids the hidden entry (indices would be stale).
        a.sel_points = vec![(id, 1)];
        typed(&mut a, "HidePt\n");
        a.hidden_points[0].2 = 7;
        assert!(!a.point_hidden(&id, 1));
    }

    /// #1396: InvertPt selects the shown, unhidden points that were not selected.
    #[test]
    fn invertpt_inverts_the_point_selection_skipping_hidden_points() {
        let (mut a, id) = six_point_curve();
        let undo_before = undo_depth(&a);
        a.sel_points = vec![(id, 2)];
        typed(&mut a, "HidePt\n");
        a.sel_points = vec![(id, 0)];
        typed(&mut a, "InvertPt\n");
        assert_eq!(a.sel_points, vec![(id, 1), (id, 3), (id, 4), (id, 5)]);
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("4 control points selected"));
        typed(&mut a, "InvertPt\n");
        assert_eq!(a.sel_points, vec![(id, 0)]);
        assert_eq!(undo_depth(&a), undo_before);
        typed(&mut a, "PointsOff\n");
        typed(&mut a, "InvertPt\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("no control points are on"));
    }

    /// #1895-#1898: AddNext/AddPrev U add the curve neighbour of each selected point;
    /// V adds nothing on a curve; the ends stop; hidden points are skipped.
    #[test]
    fn addnext_addprev_u_grow_the_curve_point_selection() {
        let (mut a, id) = six_point_curve();
        let undo_before = undo_depth(&a);
        let cvs = a.control_points(&id);
        typed(&mut a, "AddNextU\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("no control points are selected"));
        a.sel_points = vec![(id, 2)];
        typed(&mut a, "AddNextU\n");
        assert_eq!(a.sel_points, vec![(id, 2), (id, 3)]);
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("1 control point added"));
        typed(&mut a, "AddPrevU\n");
        assert_eq!(a.sel_points, vec![(id, 2), (id, 3), (id, 1)]);
        typed(&mut a, "AddNextV\n");
        typed(&mut a, "AddPrevV\n");
        assert_eq!(a.sel_points.len(), 3, "a curve has no v direction");
        a.sel_points = vec![(id, 5)];
        typed(&mut a, "AddNextU\n");
        assert_eq!(
            a.sel_points,
            vec![(id, 5)],
            "an open curve stops at its end"
        );
        a.sel_points = vec![(id, 4)];
        typed(&mut a, "HidePt\n");
        a.sel_points = vec![(id, 3)];
        typed(&mut a, "AddNextU\n");
        assert_eq!(a.sel_points, vec![(id, 3)], "a hidden point is not added");
        assert_eq!(a.control_points(&id), cvs);
        assert_eq!(undo_depth(&a), undo_before, "display state only");
    }

    /// Reference help: SelConnected selects the adjacent control points -- on a curve the
    /// two beside the picked one (one at an open end), skipping hidden ones; no Undo.
    #[test]
    fn selconnected_adds_the_adjacent_points() {
        let (mut a, id) = six_point_curve();
        let undo_before = undo_depth(&a);
        a.sel_points = vec![(id, 2)];
        typed(&mut a, "SelConnected\n");
        assert_eq!(a.sel_points, vec![(id, 2), (id, 3), (id, 1)]);
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("2 control points added"));
        a.sel_points = vec![(id, 0)];
        typed(&mut a, "SelConnected\n");
        assert_eq!(a.sel_points, vec![(id, 0), (id, 1)], "an open end");
        a.sel_points = vec![(id, 4)];
        typed(&mut a, "HidePt\n");
        a.sel_points = vec![(id, 5)];
        typed(&mut a, "SelConnected\n");
        assert_eq!(a.sel_points, vec![(id, 5)], "a hidden point is not added");
        assert_eq!(undo_depth(&a), undo_before);
    }

    /// SelConnected on a surface: a corner's u and v neighbours, not the diagonal one.
    #[test]
    fn selconnected_on_a_surface_adds_the_grid_neighbours() {
        let mut a = top_surface();
        let k = a.scene.doc.objects.len() - 1;
        let id = a.scene.doc.objects[k].id;
        let [nu, nv] = a.point_grid(&id).expect("a surface grid");
        assert!(nu >= 2 && nv >= 2, "{nu}x{nv}");
        a.scene.selected = vec![k as u32];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sel_points = vec![(id, 0)];
        typed(&mut a, "SelConnected\n");
        assert_eq!(a.sel_points, vec![(id, 0), (id, nv), (id, 1)]);
    }

    /// #1895-#1898 on a surface: u steps the row index, v the column (u-major grid).
    #[test]
    fn addnext_addprev_step_a_surface_grid() {
        let mut a = top_surface();
        let k = a.scene.doc.objects.len() - 1;
        let id = a.scene.doc.objects[k].id;
        let [nu, nv] = a.point_grid(&id).expect("a surface grid");
        assert!(nu >= 2 && nv >= 2, "{nu}x{nv}");
        a.scene.selected = vec![k as u32];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sel_points = vec![(id, 0)];
        typed(&mut a, "AddNextU\n");
        assert_eq!(a.sel_points, vec![(id, 0), (id, nv)]);
        a.sel_points = vec![(id, 0)];
        typed(&mut a, "AddNextV\n");
        assert_eq!(a.sel_points, vec![(id, 0), (id, 1)]);
        a.sel_points = vec![(id, nv + 1)];
        typed(&mut a, "AddPrevU\n");
        typed(&mut a, "AddPrevV\n");
        assert_eq!(a.sel_points, vec![(id, nv + 1), (id, 1), (id, nv), (id, 0)]);
        a.sel_points = vec![(id, nv - 1)];
        typed(&mut a, "AddNextV\n");
        assert_eq!(
            a.sel_points,
            vec![(id, nv - 1)],
            "a surface row does not wrap"
        );
    }

    /// A closed curve's grips wrap round the seam.
    #[test]
    fn addnextu_wraps_a_closed_curve() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let k = a.scene.doc.objects.len() - 1;
        let id = a.scene.doc.objects[k].id;
        let m = a.closed_grips(&id).expect("closed grips");
        a.scene.selected = vec![k as u32];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sel_points = vec![(id, m - 1)];
        typed(&mut a, "AddNextU\n");
        assert_eq!(a.sel_points, vec![(id, m - 1), (id, 0)]);
        typed(&mut a, "AddPrevU\n");
        assert_eq!(a.sel_points, vec![(id, m - 1), (id, 0), (id, m - 2)]);
    }

    /// The point commands and SelControls are host-run and dispatchable from the chrome.
    #[test]
    fn point_commands_are_wired() {
        for n in [
            "HidePt",
            "ShowPt",
            "InvertPt",
            "SelControls",
            "AddNextU",
            "AddNextV",
            "AddPrevU",
            "AddPrevV",
            "SelConnected",
        ] {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(
                crate::app::HOST_DISPATCH_KEYS.contains(&n.to_lowercase().as_str()),
                "{n}"
            );
        }
    }
}

#[cfg(test)]
mod drag_mode_tests {
    use super::tests::{at, top_line};

    /// DragMode (#1528): a grip drag moves on the DragMode plane. The Top view's CPlane
    /// is lifted to z = 5: CPlane drags there, World on z = 0.
    #[test]
    fn a_grip_drag_runs_on_the_drag_mode_plane() {
        for (mode, z) in [
            (super::super::view_tools::DragPlane::CPlane, 5.0),
            (super::super::view_tools::DragPlane::World, 0.0),
        ] {
            let mut a = top_line();
            let (x, y) = at(&a, [2.0, 0.0, 0.0]);
            a.click(x, y);
            let k = a.scene.active;
            a.scene.views[k].camera.cplane[0][2] = 5.0;
            a.drag_plane = mode;
            let (px, py) = at(&a, [4.0, 0.0, 0.0]);
            a.press_with(px, py, false, false);
            let g = a.grip_drag.clone().expect("a grip drag");
            assert!(
                (g.start[2] - z).abs() < 1e-9,
                "{mode:?} start {:?}",
                g.start
            );
            let (mx, my) = at(&a, [5.0, 1.0, 0.0]);
            a.grip_motion(mx, my);
            let g = a.grip_drag.clone().unwrap();
            assert!((g.now[2] - z).abs() < 1e-9, "{mode:?} now {:?}", g.now);
        }
    }
}
