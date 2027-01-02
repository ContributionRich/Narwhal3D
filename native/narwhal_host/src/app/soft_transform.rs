// SPDX-License-Identifier: GPL-3.0-or-later
//! SoftTransform (#1874): while it is on, moved mesh vertices and control points take the
//! points around them along, by a share that falls to nothing at the radius
//! (`pure_core::soft_transform`).
//!
//! * `Enable=Yes|No`, `Radius` in model units, `Shape=Smooth|Linear|Sphere|Sharp` (the curve
//!   the share falls by). Enter sets them, Esc leaves them as they were; options typed
//!   on the command's own line are set at once.
//! * It works on the points shown by PointsOn (a mesh's vertices since #1874) and on a selected
//!   curve's own points, however they are moved: dragged, by the Gumball, or by Move, Rotate
//!   and Scale. Each move is ONE Undo step; the setting itself is none.
//!
//! OURS: the wording, the default radius 5 and shape Smooth; the distance is a straight line
//! to the nearest picked point of the same object, so other objects never follow; a session
//! setting, off at the start and not saved. The corners of an exact solid (SolidPtOn) are
//! moved as picked and take nothing along: a soft bend would not keep its faces exact. So are
//! the points of a cage (CageEdit), because its solids would change with them. SetPt,
//! MoveUVN and Weight set the picked points alone.
use super::App;
use crate::document::{Geometry, Object};
use crate::geom;
use crate::tess::P3;
use narwhal_command_core::protocol::{OptionKind, OptionSpec, Protocol, Value};
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::soft_transform::{follow, shares, Shape};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

pub(super) const NAME: &str = "SoftTransform";

/// Per object with picked points, the share of a move each of its points takes.
pub(super) type Shares = [([u8; 16], Rc<Vec<f64>>)];

/// What the shares of one object were made for.
struct Made {
    points: Vec<P3>,
    picked: Vec<usize>,
    soft: Option<(f64, Shape)>,
    shares: Rc<Vec<f64>>,
}

pub(super) struct Soft {
    on: bool,
    radius: f64,
    shape: Shape,
    /// A drag asks for the same shares at every motion.
    made: RefCell<HashMap<[u8; 16], Made>>,
}

impl Default for Soft {
    fn default() -> Self {
        Soft {
            on: false,
            radius: 5.0,
            shape: Shape::default(),
            made: Default::default(),
        }
    }
}

impl Soft {
    pub(super) fn state(&self) -> String {
        if self.on {
            let r = py_format_g(self.radius);
            format!("Soft transform is on, radius {r}, {}", self.shape.name())
        } else {
            "Soft transform is off".into()
        }
    }

    pub(super) fn show_in(&self, proto: &mut Protocol) {
        proto.set_option_value("Enable", Value::Bool(self.on));
        proto.set_option_value("Radius", Value::Number(self.radius));
        proto.set_option_value("Shape", Value::Text(self.shape.name().into()));
    }

    pub(super) fn take_from(&mut self, proto: &Protocol) {
        if let Some(Value::Bool(on)) = proto.option_value("Enable") {
            self.on = *on;
        }
        if let Some(Value::Number(r)) = proto.option_value("Radius") {
            self.radius = *r;
        }
        if let Some(Value::Text(t)) = proto.option_value("Shape") {
            let known = Shape::ALL.into_iter().find(|s| s.name() == t);
            self.shape = known.unwrap_or(self.shape);
        }
    }
}

pub(super) fn option_specs() -> Vec<OptionSpec> {
    let shapes = Shape::ALL.iter().map(|s| s.name().to_string()).collect();
    [
        ("Enable", OptionKind::Toggle),
        ("Radius", OptionKind::NumberValue),
        ("Shape", OptionKind::Enum(shapes)),
    ]
    .into_iter()
    .map(|(name, kind)| OptionSpec {
        name: name.into(),
        kind,
        default: None,
    })
    .collect()
}

/// Why a value just set is refused.
pub(super) fn refused(v: &Value) -> Option<String> {
    match v {
        Value::Number(r) if !(*r > 0.0 && r.is_finite()) => Some(format!(
            "{NAME}: Radius must be a number above 0, not {}",
            py_format_g(*r)
        )),
        _ => None,
    }
}

/// A place as a key; 0 and -0 are one place.
pub(super) fn place(p: &P3) -> [u64; 3] {
    p.map(|v| (v + 0.0).to_bits())
}

/// Homogeneous control points moved by their shares of `m`.
pub(super) fn move_cvs(cvs: &mut [f64], shares: &[f64], m: &[f64; 16]) {
    for (h, s) in cvs.chunks_exact_mut(4).zip(shares) {
        if *s == 0.0 {
            continue;
        }
        let w = h[3];
        let p = [h[0] / w, h[1] / w, h[2] / w];
        let q = follow(p, geom::apply(m, p), *s);
        for i in 0..3 {
            h[i] = q[i] * w;
        }
    }
}

/// The most mesh edges a drag draws.
const GHOST_EDGES: usize = 20_000;

impl App {
    pub(super) fn shown_mesh(&self, id: &[u8; 16]) -> bool {
        let o = self.scene.doc.objects.iter().find(|o| &o.id == id);
        o.is_some_and(|o| matches!(o.geometry, Geometry::Mesh { .. }))
    }

    /// `o` is stored as a mesh, not only shown as one.
    pub(super) fn stored_mesh(&self, o: &Object) -> bool {
        matches!(o.geometry, Geometry::Mesh { .. })
            && self.history.authority.as_ref().is_none_or(|a| {
                a.doc
                    .object(hd::Id(o.id))
                    .is_some_and(|o| o.geometry.class == "ON_Mesh")
            })
    }

    /// For each object with picked points, in the order picked, how far each of its points
    /// goes with them: 1 for the picked ones and those at the same place on a closed curve or
    /// a mesh, a part of it around them while SoftTransform is on, else 0.
    pub(super) fn point_shares(&self) -> Vec<([u8; 16], Rc<Vec<f64>>)> {
        let mut picked: Vec<([u8; 16], Vec<usize>)> = Vec::new();
        for &(id, k) in &self.sel_points {
            match picked.iter_mut().rev().find(|(i, _)| *i == id) {
                Some((_, v)) => v.push(k),
                None => picked.push((id, vec![k])),
            }
        }
        let mut made = self.soft.made.borrow_mut();
        made.retain(|id, _| picked.iter().any(|(i, _)| i == id));
        picked
            .into_iter()
            .map(|(id, picked)| {
                let points = self.document_control_points(&id);
                let soft = (self.soft.on && !self.soft_leaves(&id))
                    .then_some((self.soft.radius, self.soft.shape));
                if let Some(m) = made.get(&id) {
                    if m.soft == soft && m.picked == picked && m.points == points {
                        return (id, m.shares.clone());
                    }
                }
                let shares = Rc::new(self.shares_of(&id, &points, &picked, soft));
                let m = Made {
                    points,
                    picked,
                    soft,
                    shares: shares.clone(),
                };
                made.insert(id, m);
                (id, shares)
            })
            .collect()
    }

    fn shares_of(
        &self,
        id: &[u8; 16],
        points: &[P3],
        picked: &[usize],
        soft: Option<(f64, Shape)>,
    ) -> Vec<f64> {
        let mut out = match soft {
            Some((radius, shape)) => shares(points, picked, radius, shape),
            None => vec![0.0; points.len()],
        };
        for k in picked {
            if let Some(s) = out.get_mut(*k) {
                *s = 1.0;
            }
        }
        if self.shown_mesh(id) {
            let at: HashSet<_> = picked
                .iter()
                .filter_map(|k| points.get(*k).map(place))
                .collect();
            for (p, s) in points.iter().zip(&mut out) {
                if at.contains(&place(p)) {
                    *s = 1.0;
                }
            }
        } else if let Some(m) = self.closed_grips(id) {
            // The CVs of one grip move alike, whichever of them was picked.
            for k in m..out.len() {
                let s = out[k].max(out[k % m]);
                (out[k], out[k % m]) = (s, s);
            }
            for k in m..out.len() {
                out[k] = out[k % m];
            }
        }
        out
    }

    /// The points `p` of `id`, moved by their shares of `m`.
    pub(super) fn move_by_shares(&self, id: &[u8; 16], p: &mut [P3], m: &[f64; 16]) {
        let all = self.point_shares();
        let Some((_, shares)) = all.iter().find(|(i, _)| i == id) else {
            return;
        };
        for (q, s) in p.iter_mut().zip(shares.iter()) {
            if *s != 0.0 {
                *q = follow(*q, geom::apply(m, *q), *s);
            }
        }
    }

    /// The meshes among `all` with their vertices moved by their shares of `m`: as shown, and
    /// as stored with their normals computed again.
    #[allow(clippy::type_complexity)]
    pub(super) fn moved_meshes(
        &mut self,
        all: &Shares,
        m: &[f64; 16],
    ) -> Result<Vec<([u8; 16], Geometry, Arc<[u8]>)>, String> {
        let mut out = Vec::new();
        for (id, shares) in all.iter().filter(|(id, _)| self.shown_mesh(id)) {
            let name = self.label_of(hd::Id(*id));
            let a = self.history.authority.as_ref().ok_or("no document")?;
            let err = |e: hd::Error| format!("'{name}': {}", e.message().trim());
            let (mut to, faces) = a.doc.mesh_faces(hd::Id(*id)).map_err(err)?;
            if to.len() != shares.len() {
                return Err(format!("'{name}' is not stored as the mesh shown"));
            }
            for (p, s) in to.iter_mut().zip(shares.iter()) {
                *p = follow(*p, geom::apply(m, *p), *s);
            }
            let archive = a
                .doc
                .mesh_archive_offset(hd::Id(*id), &to, None)
                .map_err(err)?;
            // As the mesh stores them (single precision, for most meshes).
            let hd::display::DisplayGeometry::Mesh { vertices, .. } =
                hd::display::decode(&archive).map_err(err)?
            else {
                return Err(format!("'{name}' cannot be shown"));
            };
            let g = Geometry::Mesh {
                vertices,
                triangles: super::meshcmds::drawn(&faces),
            };
            out.push((*id, g, archive));
        }
        Ok(out)
    }

    /// The edges of the meshes among `all` that a running drag moves.
    pub(super) fn mesh_ghost(&self, all: &Shares, m: &[f64; 16]) -> Vec<Vec<P3>> {
        let mut out = Vec::new();
        for (id, shares) in all {
            let o = self.scene.doc.objects.iter().find(|o| &o.id == id);
            let Some(Geometry::Mesh {
                vertices,
                triangles,
            }) = o.map(|o| &o.geometry)
            else {
                continue;
            };
            let mut edges = HashSet::new();
            for (k, t) in triangles.iter().enumerate() {
                // A quad is drawn as two triangles in a row that share its diagonal.
                let pair = |a: Option<&[u32; 3]>, b: Option<&[u32; 3]>| matches!((a, b), (Some(a), Some(b)) if a[0] == b[0] && a[2] == b[1]);
                let first = pair(Some(t), triangles.get(k + 1));
                let second = pair(k.checked_sub(1).map(|k| &triangles[k]), Some(t));
                let sides = [
                    (t[0], t[1], !second),
                    (t[1], t[2], true),
                    (t[2], t[0], !first),
                ];
                for (a, b, side) in sides {
                    let moves = |v: u32| shares.get(v as usize).is_some_and(|s| *s != 0.0);
                    if side && (moves(a) || moves(b)) {
                        edges.insert((a.min(b), a.max(b)));
                    }
                }
            }
            let mut edges: Vec<_> = edges.into_iter().collect();
            edges.sort_unstable();
            let at = |v: u32| {
                let p = vertices[v as usize];
                follow(p, geom::apply(m, p), shares[v as usize])
            };
            let step = edges.len().div_ceil(GHOST_EDGES).max(1);
            out.extend(edges.iter().step_by(step).map(|&(a, b)| vec![at(a), at(b)]));
        }
        out
    }

    /// The points of `id` change exact solids, so nothing follows them: a solid's corners, and
    /// a cage, which can hold solids. Nor do a curve's other edit points: each
    /// move keeps them in place (OURS).
    fn soft_leaves(&self, id: &[u8; 16]) -> bool {
        self.solid_points.contains(id)
            || self.shows_edit_points(id)
            || self.cage_binding_of(*id).is_some()
    }

    /// Points that nothing follows were moved while the setting is on: says so.
    pub(super) fn soft_note(&mut self) {
        if !self.soft.on {
            return;
        }
        let edit = |id: &[u8; 16]| self.shows_edit_points(id);
        let picked = |f: &dyn Fn(&[u8; 16]) -> bool| self.sel_points.iter().any(|(id, _)| f(id));
        if picked(&edit) {
            self.hud.cmd.message(format!(
                "{NAME}: not applied to edit points; only the picked ones moved"
            ));
        } else if picked(&|id| self.soft_leaves(id)) {
            self.hud.cmd.message(format!(
                "{NAME}: not applied to the corners of solids and the points of cages; only \
                 the picked ones moved"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;
    use crate::snap;

    /// A flat grid of `n` by `n` quads of side 1 with a corner at the origin; vertex
    /// `i * (n + 1) + j` is at (i, j).
    fn grid(n: u32) -> (Vec<P3>, Vec<[u32; 4]>) {
        let w = n + 1;
        let v = (0..w * w)
            .map(|k| [f64::from(k / w), f64::from(k % w), 0.0])
            .collect();
        let f = (0..n * n)
            .map(|k| {
                let a = k / n * w + k % n;
                [a, a + w, a + w + 1, a + 1]
            })
            .collect();
        (v, f)
    }

    fn add_mesh(a: &mut App, v: &[P3], f: &[[u32; 4]]) -> [u8; 16] {
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(v, f).unwrap());
        let g = Geometry::Mesh {
            vertices: v.to_vec(),
            triangles: super::super::meshcmds::drawn(f),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.scene.doc.objects.last().unwrap().id
    }

    /// A 12 by 12 grid mesh with its points on, seen from the top.
    fn mesh_app() -> (App, [u8; 16]) {
        let mut a = four_views();
        a.scene.active = 0;
        let (v, f) = grid(12);
        let id = add_mesh(&mut a, &v, &f);
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        assert_eq!(a.points_on, [id], "{:?}", a.hud.cmd.transcript());
        assert!(a.control_polygon(&id).is_empty(), "no line joins them");
        (a, id)
    }

    const MIDDLE: usize = 6 * 13 + 6;

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn stored(a: &App, id: [u8; 16]) -> Vec<P3> {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        doc.mesh_faces(hd::Id(id)).unwrap().0
    }

    fn said(a: &App, text: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(text))
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// Presses on the middle vertex and drags it by 40 pixels; not released yet.
    fn drag_middle(a: &mut App, id: [u8; 16]) -> (f64, f64) {
        // The Gumball of the selected mesh stands on its middle and would take the press.
        a.scene.selected.clear();
        a.sel_points.clear();
        a.sync();
        let cam = a.scene.views[0].camera;
        let (x, y) = snap::project(&cam, a.document_control_points(&id)[MIDDLE]).unwrap();
        a.cursor(x, y);
        a.press_with(x, y, false, false);
        assert_eq!(a.sel_points, [(id, MIDDLE)]);
        for k in 1..=8 {
            a.cursor(x + 5.0 * f64::from(k), y);
        }
        (x + 40.0, y)
    }

    /// Where each vertex of `from` belongs once the middle one has gone to `to`.
    fn softened(from: &[P3], to: P3, radius: f64, share: impl Fn(f64) -> f64) -> Vec<P3> {
        let c = from[MIDDLE];
        let d = [0, 1, 2].map(|i| to[i] - c[i]);
        from.iter()
            .map(|p| {
                let t = (p[0] - c[0]).hypot(p[1] - c[1]) / radius;
                let s = if t < 1.0 { share(t) } else { 0.0 };
                [0, 1, 2].map(|i| p[i] + s * d[i])
            })
            .collect()
    }

    fn near(a: &[P3], b: &[P3], tol: f64) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(a, b)| (0..3).all(|i| (a[i] - b[i]).abs() <= tol))
    }

    /// Acceptance 1 and 2: with Radius 5 a dragged vertex takes the ones within 5 along and
    /// leaves the others exactly; the drag shows it before the release; it is one Undo step.
    /// With Enable=No only the vertex moves.
    #[test]
    fn a_dragged_vertex_takes_its_neighbours_along_only_while_it_is_on() {
        let (mut a, id) = mesh_app();
        let (flat, _) = grid(12);
        let before = undos(&a);
        typed(&mut a, "SoftTransform Enable=Yes Radius=5\n");
        assert_eq!(last(&a), "Soft transform is on, radius 5, Smooth.");
        assert_eq!(undos(&a), before, "the setting is no Undo step");

        let (x, y) = drag_middle(&mut a, id);
        let live = a.control_points(&id);
        let ghost = a.grip_ghost_wires();
        // The sides of the quads with an end that moves, without the diagonals the quads are
        // drawn with.
        let moves = |k: usize| (flat[k][0] - 6.0).hypot(flat[k][1] - 6.0) < 5.0;
        let sides = (0..169)
            .flat_map(|k| [(k, k + 13, k < 156), (k, k + 1, k % 13 < 12)])
            .filter(|(a, b, side)| *side && (moves(*a) || moves(*b)))
            .count();
        assert_eq!(ghost.len(), sides);
        assert!(ghost.iter().all(|e| e.iter().all(|p| live.contains(p))));
        assert_eq!(stored(&a, id), flat, "nothing is stored during the drag");
        a.release(x, y);
        assert_eq!(last(&a), "Moved 1 control point");
        let now = stored(&a, id);
        assert!(near(&now, &live, 1e-5), "the drag showed the result");
        assert!(now[MIDDLE][0] > 6.5, "{:?}", now[MIDDLE]);
        let smooth = |t: f64| 1.0 - t * t * (3.0 - 2.0 * t);
        assert!(near(
            &now,
            &softened(&flat, live[MIDDLE], 5.0, smooth),
            1e-5
        ));
        for (p, q) in flat.iter().zip(&now) {
            let d = (p[0] - 6.0).hypot(p[1] - 6.0);
            assert_eq!(p == q, d >= 5.0, "{p:?} went to {q:?}");
        }
        assert_eq!(a.document_control_points(&id), now, "the picture follows");
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, id), flat);

        typed(&mut a, "SoftTransform Enable=No\n");
        assert_eq!(last(&a), "Soft transform is off.");
        let (x, y) = drag_middle(&mut a, id);
        a.release(x, y);
        let now = stored(&a, id);
        let moved: Vec<usize> = (0..169).filter(|k| now[*k] != flat[*k]).collect();
        assert_eq!(moved, [MIDDLE]);
        assert_eq!(undos(&a), before + 1);
    }

    /// Typed Move, and the shape: the vertices lie on a cone.
    #[test]
    fn move_follows_the_chosen_shape_and_the_normals_follow() {
        let (mut a, id) = mesh_app();
        typed(&mut a, "SoftTransform Enable=Yes Radius=4 Shape=Linear\n");
        a.sel_points = vec![(id, MIDDLE)];
        let before = undos(&a);
        typed(&mut a, "Move\n0,0,0\n0,0,2\n");
        let (flat, _) = grid(12);
        let want = softened(&flat, [6.0, 6.0, 2.0], 4.0, |t| 1.0 - t);
        assert!(near(&stored(&a, id), &want, 1e-6), "{:?}", last(&a));
        assert_eq!(undos(&a), before + 1);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let rebuilt = doc.mesh_archive_with_rebuilt_normals(hd::Id(id)).unwrap();
        assert!(rebuilt.is_none(), "the normals are those of the new shape");
    }

    /// The Gumball on a picked vertex: the drag shows the neighbours following, and its
    /// release stores what it showed as one step.
    #[test]
    fn a_gumball_drag_of_a_vertex_is_softened_live() {
        let (mut a, id) = mesh_app();
        typed(&mut a, "SoftTransform Enable=Yes Radius=3\n");
        a.sel_points = vec![(id, MIDDLE)];
        if !a.hud.flag("gumball") {
            a.hud.toggle("gumball");
        }
        a.sync();
        let before = undos(&a);
        let w = a.gumball_widget(0).expect("gumball");
        let arrow = w
            .handles
            .iter()
            .find(|h| h.kind == narwhal_host_gumball::KIND_MOVE && h.axis == 0)
            .expect("X arrow");
        let line = &arrow.hot[0];
        let cam = a.scene.views[0].camera;
        let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
        a.cursor(x, y);
        a.press_with(x, y, false, false);
        for k in 1..=8 {
            a.cursor(x + 4.0 * f64::from(k), y);
        }
        let live = a.control_points(&id);
        let (flat, _) = grid(12);
        assert!(live[MIDDLE][0] > 6.1, "{:?}", live[MIDDLE]);
        assert!(live[MIDDLE + 1][0] > 6.05, "the next one follows");
        assert_eq!(live[MIDDLE + 3], flat[MIDDLE + 3], "at the radius it stays");
        assert!(!a.grip_ghost_wires().is_empty());
        a.release(x + 32.0, y);
        assert!(near(&stored(&a, id), &live, 1e-5), "{}", last(&a));
        assert_eq!(undos(&a), before + 1);
    }

    /// Two picked vertices: each place goes by the nearer one, and the picked go all the way.
    #[test]
    fn the_nearest_picked_vertex_decides() {
        let (mut a, id) = mesh_app();
        typed(&mut a, "SoftTransform Enable=Yes Radius=2 Shape=Linear\n");
        a.sel_points = vec![(id, 0), (id, 3)];
        a.move_points(&geom::translation([0.0, 0.0, 4.0])).unwrap();
        let z: Vec<f64> = stored(&a, id)[..7].iter().map(|p| p[2]).collect();
        assert_eq!(z, [4.0, 2.0, 2.0, 4.0, 2.0, 0.0, 0.0]);
    }

    /// Curves and surfaces: their control points, weights untouched; a closed curve stays
    /// closed; another object never follows.
    #[test]
    fn control_points_of_curves_and_surfaces_follow_too() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(
            &mut a,
            "Polyline\n0,0,0\n1,0,0\n2,0,0\n3,0,0\n\nPolyline\n0,0,0\n1,0,0\n2,0,0\n\n",
        );
        typed(&mut a, "Polyline\n0,9,0\n4,9,0\n4,13,0\n0,13,0\nClose\n");
        // A surface of 3 by 3 points, 2 apart, the middle one with the weight 1/2.
        let mut cvs = Vec::new();
        for k in 0..9 {
            let w = if k == 4 { 0.5 } else { 1.0 };
            let (x, y) = (20.0 + 2.0 * f64::from(k / 3), 2.0 * f64::from(k % 3));
            cvs.extend([x * w, y * w, 0.0, w]);
        }
        let face = crate::document::Face {
            surface: crate::document::NurbsSurface {
                order: [3, 3],
                count: [3, 3],
                knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 0.0, 1.0, 1.0]],
                cvs,
                rational: true,
            },
            planar: true,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        let g = Geometry::Brep {
            faces: vec![face],
            edges: Vec::new(),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        let ids: Vec<[u8; 16]> = a.scene.doc.objects.iter().map(|o| o.id).collect();
        assert_eq!(ids.len(), 4, "{:?}", a.hud.cmd.transcript());
        a.scene.selected = vec![0, 1, 2, 3];
        typed(
            &mut a,
            "PointsOn\nSoftTransform Enable=Yes Radius=2 Shape=Linear\n",
        );
        let up = geom::translation([0.0, 0.0, 4.0]);
        let z = |a: &App, k: usize| -> Vec<f64> {
            let p = a.document_control_points(&ids[k]);
            p.iter().map(|p| p[2]).collect()
        };
        a.sel_points = vec![(ids[0], 0)];
        a.move_points(&up).unwrap();
        assert_eq!(z(&a, 0), [4.0, 2.0, 0.0, 0.0]);
        assert_eq!(
            z(&a, 1),
            [0.0; 3],
            "the other line has points at the same places"
        );

        typed(&mut a, "SoftTransform Radius=8\n");
        a.sel_points = vec![(ids[2], 0)];
        a.move_points(&up).unwrap();
        let got = z(&a, 2);
        assert_eq!((got[0], got[4]), (4.0, 4.0), "closed still: {got:?}");
        assert_eq!((got[1], got[3]), (2.0, 2.0), "{got:?}");

        typed(&mut a, "SoftTransform Radius=4\n");
        a.sel_points = vec![(ids[3], 3)];
        a.move_points(&up).unwrap();
        let got = z(&a, 3);
        let next = 4.0 * (1.0 - 8f64.sqrt() / 4.0);
        let want = [2.0, next, 0.0, 4.0, 2.0, 0.0, 2.0, next, 0.0];
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-12, "{got:?}");
        }
        let Some(Geometry::Brep { faces, .. }) = a.geometry_of(hd::Id(ids[3])) else {
            panic!("a surface still");
        };
        assert_eq!(faces[0].surface.cvs[4 * 4 + 3], 0.5, "the weight stays");
    }

    /// Two quads that meet without being welded: their shared corners are one point each, on
    /// or off.
    #[test]
    fn vertices_at_one_place_are_one_point_and_stay_together() {
        let mut a = four_views();
        a.scene.active = 0;
        let v = [
            [0., 0., 0.],
            [4., 0., 0.],
            [4., 4., 0.],
            [0., 4., 0.],
            [4., 0., 0.],
            [8., 0., 0.],
            [8., 4., 0.],
            [4., 4., 0.],
        ];
        let id = add_mesh(&mut a, &v, &[[0, 1, 2, 3], [4, 5, 6, 7]]);
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        let hidden = a.hidden_mask(&id, &a.control_points(&id));
        let want = [false, false, false, false, true, false, false, true];
        assert_eq!(hidden, want);
        a.sel_points = vec![(id, 1)];
        a.move_points(&geom::translation([0.0, 0.0, 1.0])).unwrap();
        let p = stored(&a, id);
        assert_eq!((p[1], p[4]), ([4., 0., 1.], [4., 0., 1.]));
        assert!([0, 2, 3, 5, 6, 7].iter().all(|k| p[*k] == v[*k]));
        typed(&mut a, "InvertPt\n");
        assert!(last(&a).contains("5 control points"), "{}", last(&a));
        typed(&mut a, "HidePt\n");
        assert!(last(&a).contains("5 control points hidden"), "{}", last(&a));
    }

    /// An exact solid's corners are moved as picked, and the command line says so.
    #[cfg(feature = "exact")] // Box needs the OCCT kernel.
    #[test]
    fn an_exact_solid_is_not_softened() {
        let solid = |soft: bool| {
            let mut a = four_views();
            a.scene.active = 0;
            typed(&mut a, "Box\n0,0,0\n4,4,0\n4\n");
            a.scene.selected = vec![0];
            typed(&mut a, "SolidPtOn\n");
            if soft {
                typed(&mut a, "SoftTransform Enable=Yes Radius=50\n");
            }
            let id = a.scene.doc.objects[0].id;
            let p = a.document_control_points(&id);
            assert_eq!(p.len(), 8, "{:?}", a.hud.cmd.transcript());
            let top = |p: &P3| p[2] > 3.9;
            a.sel_points = (0..8).filter(|k| top(&p[*k])).map(|k| (id, k)).collect();
            a.move_points(&geom::translation([0.0, 0.0, 1.0])).unwrap();
            assert_eq!(said(&a, "not applied to the corners of solids"), soft);
            let mut z: Vec<f64> = a
                .document_control_points(&id)
                .iter()
                .map(|p| (p[2] * 1e6).round())
                .collect();
            z.sort_by(f64::total_cmp);
            z
        };
        assert_eq!(solid(true), solid(false));
        assert_eq!(solid(true), [0., 0., 0., 0., 5e6, 5e6, 5e6, 5e6]);
    }

    #[test]
    fn the_prompt_sets_all_values_on_enter_and_none_on_esc() {
        let mut a = four_views();
        typed(&mut a, "SoftTransform\n");
        assert_eq!(
            a.prompt(),
            "Soft transform is off. Press Enter to accept ( Enable=No  Radius=5  Shape=Smooth ):"
        );
        typed(&mut a, "Enable=Yes\nRadius\n2.5\nShape=Sharp\n");
        assert!(!a.soft.on, "not before Enter");
        for (bad, why) in [
            ("Radius=0", "Radius must be a number above 0, not 0"),
            ("Radius=-3", "Radius must be a number above 0, not -3"),
        ] {
            typed(&mut a, &format!("{bad}\n"));
            assert!(said(&a, why), "{bad}: {:?}", a.hud.cmd.transcript());
            assert!(a.prompt().contains("Radius=2.5 "), "{}", a.prompt());
        }
        typed(&mut a, "\u{1b}");
        assert!(a.nzc.is_none() && !a.soft.on && a.soft.radius == 5.0);
        typed(
            &mut a,
            "SoftTransform\nEnable=Yes\nRadius=2.5\nShape=Sharp\n\n",
        );
        assert_eq!(last(&a), "Soft transform is on, radius 2.5, Sharp.");
        // A wrong or missing value on the command's line keeps the prompt and sets nothing.
        for line in [
            "SoftTransform Enable=No Radius=0",
            "SoftTransform Enable=No Shape",
        ] {
            typed(&mut a, &format!("{line}\n"));
            assert!(a.nzc.is_some(), "{line}: {}", last(&a));
            typed(&mut a, "\u{1b}");
            assert!(a.soft.on && a.soft.radius == 2.5, "{line}");
        }
    }

    #[test]
    fn it_has_a_help_line_and_an_enabled_menu_row() {
        use narwhal_host_chrome::content::MenuRow;
        fn row(rows: &[MenuRow]) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == "softtransform" => Some(*enabled),
                MenuRow::Submenu { rows, .. } => row(rows),
                _ => None,
            })
        }
        assert!(crate::help_lines::help_line(NAME).is_some());
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&NAME));
        let mut a = crate::app::tests::app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        assert_eq!(menus.iter().find_map(|(_, r)| row(r)), Some(true));
        a.run_chrome_command("softtransform");
        assert!(a.prompt().starts_with("Soft transform is off"));
    }
}
