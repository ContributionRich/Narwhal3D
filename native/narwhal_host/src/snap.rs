// SPDX-License-Identifier: GPL-3.0-or-later
//! Cursor -> world point for point picks: object snaps (End, Point), Grid Snap on the
//! world XY construction plane, Ortho and a Tab direction lock relative to the
//! previous point.
//!
//! MEASURED (help `user_interface`): the Grid Snap pane toggles grid
//! snap; Ortho constrains to the construction-plane axes from the last point. OURS:
//! the 10 px object-snap radius, End/Point being the only object snaps implemented so
//! far, and object snaps winning over Grid Snap.

use crate::camera::Camera;
use crate::document::{Document, Geometry, NurbsCurve};
use crate::tess::{Shaded, P3};

/// OURS: object snap pick radius in pixels.
pub const OSNAP_RADIUS_PX: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapKind {
    End,
    Point,
    /// A host_snaps object snap on the exact geometry.
    Osnap(narwhal_host_snaps::Mode),
}

impl SnapKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::End => "End",
            Self::Point => "Point",
            Self::Osnap(m) => m.label(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Modes {
    pub osnap: bool,
    /// Alt held: suspends (or, with Disable on, enables) the persistent snaps.
    pub suspend: bool,
    /// The command's first point (Perp/Tan need a previous point).
    pub first_point: bool,
    pub grid: bool,
    pub ortho: bool,
    pub grid_spacing: f64,
    /// The Ortho step in degrees (OrthoAngle; default 90: the CPlane axes).
    pub ortho_angle: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snapped {
    pub point: P3,
    pub kind: Option<SnapKind>,
}

/// Projects a world point to viewport pixels; `None` behind the eye.
pub fn project(camera: &Camera, p: P3) -> Option<(f64, f64)> {
    Projector::new(camera).project(p)
}

/// [`project`] with the camera's matrix taken once (per-point loops: a Gumball drag
/// projects every moved wire point in every pane on each pointer move).
pub struct Projector<'a> {
    camera: &'a Camera,
    m: crate::camera::M4,
}

impl<'a> Projector<'a> {
    pub fn new(camera: &'a Camera) -> Self {
        Projector {
            camera,
            m: camera.view_projection(),
        }
    }

    /// Exactly [`project`]`(camera, p)`.
    pub fn project(&self, p: P3) -> Option<(f64, f64)> {
        let (camera, m) = (self.camera, &self.m);
        let v = [p[0], p[1], p[2], 1.0];
        let row = |r: usize| (0..4).map(|k| m[r * 4 + k] * v[k]).sum::<f64>();
        let w = row(3);
        (w > 1e-12).then(|| {
            (
                camera.x0 + (row(0) / w + 1.0) * camera.width / 2.0,
                camera.y0 + (1.0 - row(1) / w) * camera.height / 2.0,
            )
        })
    }
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Where the cursor ray meets the view's construction plane.
pub fn plane_point(camera: &Camera, x: f64, y: f64) -> Option<P3> {
    let (o, d) = camera.ray(x, y);
    let [c, _, _, n] = camera.cplane;
    let dn = dot(d, n);
    if dn.abs() < 1e-12 {
        return None;
    }
    let t = dot([c[0] - o[0], c[1] - o[1], c[2] - o[2]], n) / dn;
    (t > 0.0).then(|| [0, 1, 2].map(|i| o[i] + d[i] * t))
}

/// The point on the axis `(origin, dir)` closest to the ray `(o, d)` (MEASURED
/// `cplane.ray_axis_point`); `None` when the ray is parallel to the axis, which carries no
/// distance along it.
pub fn ray_axis_point(o: P3, d: P3, origin: P3, dir: P3) -> Option<P3> {
    let len = dot(dir, dir).sqrt();
    if len.is_nan() || len <= 1e-15 {
        return None;
    }
    let u = dir.map(|v| v / len);
    let w = [o[0] - origin[0], o[1] - origin[1], o[2] - origin[2]];
    let (a, b, c) = (dot(d, d), dot(d, u), 1.0);
    let denom = a * c - b * b;
    if denom.abs() < 1e-12 * a.max(1.0) {
        return None;
    }
    let t = (a * dot(u, w) - b * dot(d, w)) / denom;
    t.is_finite()
        .then(|| [0, 1, 2].map(|i| origin[i] + u[i] * t))
}

/// `p` moved to the nearest multiple of `spacing` along the axis (`_grid_snap_axis_point`).
pub fn grid_along_axis(p: P3, origin: P3, dir: P3, spacing: f64) -> P3 {
    let len = dot(dir, dir).sqrt();
    if len.is_nan() || len <= 1e-15 {
        return p;
    }
    let u = dir.map(|v| v / len);
    let t = dot([p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]], u);
    let t = (t / spacing).round() * spacing;
    [0, 1, 2].map(|i| origin[i] + u[i] * t)
}

fn curve_ends(c: &NurbsCurve) -> [P3; 2] {
    // Clamped NURBS (openNURBS' convention for every curve this host reads or makes):
    // the end points are the first and last control points.
    let p = |i: usize| {
        let h = &c.cvs[i * 4..i * 4 + 4];
        let w = if c.rational && h[3] != 0.0 { h[3] } else { 1.0 };
        [h[0] / w, h[1] / w, h[2] / w]
    };
    [p(0), p(c.cvs.len() / 4 - 1)]
}

/// OURS: a snap point counts as visible when no shaded face is nearer the eye along its
/// ray than this fraction of its distance (points ON a face stay visible).
pub const VISIBLE_TOLERANCE: f64 = 1e-4;

/// Depth test against the shaded display mesh (`None`: wireframe, everything visible).
pub fn visible(camera: &Camera, occluder: Option<&Shaded>, p: P3) -> bool {
    let Some(shaded) = occluder else {
        return true;
    };
    let (e, u) = camera.ray_to(p);
    let dist = (0..3).map(|i| (p[i] - e[i]).powi(2)).sum::<f64>().sqrt();
    if dist < 1e-12 {
        return true;
    }
    !crate::pick::blocked(shaded, e, u, dist * (1.0 - VISIBLE_TOLERANCE))
}

/// [`visible`] for an object snap on object `owner` (index in the document): a point
/// hidden only by its OWN object's faces still snaps. MEASURED today osnap.py snaps by
/// screen distance alone (run5 transform/*: a box's bottom corner under its own top face
/// in shaded Top snaps to w0,0,0); a point hidden behind ANOTHER object stays hidden
/// (OURS, the shaded-mode depth test).
pub fn snap_visible(camera: &Camera, occluder: Option<&Shaded>, p: P3, owner: Option<u32>) -> bool {
    let Some(shaded) = occluder else {
        return true;
    };
    let (e, u) = camera.ray_to(p);
    let dist = (0..3).map(|i| (p[i] - e[i]).powi(2)).sum::<f64>().sqrt();
    if dist < 1e-12 {
        return true;
    }
    let limit = dist * (1.0 - VISIBLE_TOLERANCE);
    // The nearest face of any OTHER object along the ray decides.
    let mut nearest_other: Option<f64> = None;
    for (k, tri) in shaded.triangles.iter().enumerate() {
        if Some(shaded.owner[k]) == owner {
            continue;
        }
        let [a, b, c] = tri.map(|i| shaded.positions[i as usize]);
        if let Some(t) = crate::pick::ray_triangle(e, u, a, b, c) {
            if nearest_other.is_none_or(|n| t < n) {
                nearest_other = Some(t);
            }
        }
    }
    nearest_other.is_none_or(|t| t >= limit)
}

/// Object snap candidates: point objects and curve / brep edge end points (block
/// instance members included, already placed by the instance).
pub fn candidates(doc: &Document) -> Vec<(P3, SnapKind)> {
    fn add(g: &Geometry, out: &mut Vec<(P3, SnapKind)>) {
        match g {
            Geometry::Point(p) => out.push((*p, SnapKind::Point)),
            Geometry::Points(ps) => out.extend(ps.iter().map(|p| (*p, SnapKind::Point))),
            Geometry::Curve(c) if c.cvs.len() >= 8 => {
                out.extend(curve_ends(c).map(|p| (p, SnapKind::End)))
            }
            Geometry::Brep { edges, .. } => {
                for e in edges.iter().filter(|e| e.cvs.len() >= 8) {
                    out.extend(curve_ends(e).map(|p| (p, SnapKind::End)));
                }
            }
            Geometry::Instance(parts) => parts.iter().for_each(|(g, _)| add(g, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for o in doc.objects.iter().filter(|o| !doc.locked.contains(&o.id)) {
        add(&o.geometry, &mut out);
    }
    out
}

/// The host_snaps targets of the displayed objects: exact curves, brep edges, points
/// and mesh vertices. A curve host_snaps refuses offers no snaps (never a polyline).
/// Exact OCCT solids snap to their exact OCCT edges. A block instance snaps to its
/// members as drawn (each already carried by the instance placement; parts numbered
/// in member order).
pub fn snapper(doc: &Document, exact: &crate::exact::Cache) -> narwhal_host_snaps::Snapper {
    let mut s = narwhal_host_snaps::Snapper::new();
    for o in &doc.objects {
        for t in object_targets(o, doc.locked.contains(&o.id), exact) {
            s.push(t);
        }
    }
    s
}

/// One object's snap targets (see [`snapper`]).
fn object_targets(
    o: &crate::document::Object,
    locked: bool,
    exact: &crate::exact::Cache,
) -> Vec<narwhal_host_snaps::Target> {
    use narwhal_host_snaps::{Curve, Geometry as G, Target};
    let mut out = Vec::new();
    let curve = |c: &crate::document::NurbsCurve| {
        Curve::new(c.order, c.knots.clone(), c.cvs.clone(), c.rational).ok()
    };
    let id = u128::from_le_bytes(o.id);
    let mut part = 0u32;
    // Every snappable piece takes the next part number, even one host_snaps
    // refuses, so edge k stays part k.
    let mut push = |g: Option<G>| {
        if let Some(Ok(t)) = g.map(|g| Target::new(id, part, g, locked)) {
            out.push(t);
        }
        part += 1;
    };
    let mut stack = vec![&o.geometry];
    while let Some(g) = stack.pop() {
        match g {
            Geometry::Point(p) => push(Some(G::Point(*p))),
            Geometry::Points(ps) => push(Some(G::Points(ps.clone()))),
            Geometry::Curve(c) => push(curve(c).map(G::Curve)),
            Geometry::Brep { edges, .. } => {
                for e in edges {
                    push(curve(e).map(G::Curve));
                }
            }
            Geometry::Mesh { vertices, .. } => push(Some(G::MeshVertices(vertices.clone()))),
            // Exact solids snap to their exact OCCT edges (ends are the vertices).
            // An instance member solid snaps to its own exact edges, already
            // carried by the instance placement.
            Geometry::Solid(src) => {
                for e in solid_edges(o, src, exact) {
                    push(curve(e).map(G::Curve));
                }
            }
            Geometry::Instance(parts) => stack.extend(parts.iter().rev().map(|(g, _)| g)),
            // Not implemented yet: SubD object snaps.
            Geometry::SubD(_) | Geometry::Annotation { .. } => {}
        }
    }
    out
}

fn solid_edges<'a>(
    o: &crate::document::Object,
    src: &crate::exact::Source,
    exact: &'a crate::exact::Cache,
) -> &'a [NurbsCurve] {
    let top = exact.edges(&o.id);
    if top.is_empty() {
        exact.member_edges(src)
    } else {
        top
    }
}

/// Which exact edge lists an object's solids snap to right now (address and length:
/// the exact cache replaces a list when its solid changes or finishes loading).
fn edge_key(o: &crate::document::Object, exact: &crate::exact::Cache) -> Vec<(usize, usize)> {
    let mut key = Vec::new();
    let mut stack = vec![&o.geometry];
    while let Some(g) = stack.pop() {
        match g {
            Geometry::Solid(src) => {
                let e = solid_edges(o, src, exact);
                key.push((e.as_ptr() as usize, e.len()));
            }
            Geometry::Instance(parts) => stack.extend(parts.iter().map(|(g, _)| g)),
            _ => {}
        }
    }
    key
}

/// The document's [`snapper`], kept across pointer moves: an object's targets (ends,
/// mids, centres, self-intersections, all from its exact curves) are rebuilt only when
/// that object, its lock or its exact edges change, and the snapper's Int pair hits
/// are reused while nothing changes. Results are identical to a fresh [`snapper`].
#[derive(Default)]
pub struct SnapCache {
    objects: Vec<CachedObject>,
    /// The construction guides (AddGuide), searched with the objects.
    guides: Vec<narwhal_host_snaps::Guide>,
    snapper: narwhal_host_snaps::Snapper,
    /// How many times an object's targets were built (tests).
    pub built: usize,
}

struct CachedObject {
    id: [u8; 16],
    locked: bool,
    geometry: Geometry,
    edges: Vec<(usize, usize)>,
    targets: Vec<narwhal_host_snaps::Target>,
}

impl SnapCache {
    /// The guides the next searches find, too.
    pub fn set_guides(&mut self, guides: &[narwhal_host_snaps::Guide]) {
        if self.guides != guides {
            self.guides = guides.to_vec();
            self.snapper.set_guides(guides);
        }
    }

    pub fn snapper(
        &mut self,
        doc: &Document,
        exact: &crate::exact::Cache,
    ) -> &narwhal_host_snaps::Snapper {
        let same = |c: &CachedObject, o: &crate::document::Object| {
            c.id == o.id
                && c.locked == doc.locked.contains(&o.id)
                && c.edges == edge_key(o, exact)
                && c.geometry == o.geometry
        };
        let fresh = self.objects.len() == doc.objects.len()
            && self
                .objects
                .iter()
                .zip(&doc.objects)
                .all(|(c, o)| same(c, o));
        if fresh {
            return &self.snapper;
        }
        let mut old: std::collections::HashMap<[u8; 16], CachedObject> =
            self.objects.drain(..).map(|c| (c.id, c)).collect();
        for o in &doc.objects {
            let c = match old.remove(&o.id).filter(|c| same(c, o)) {
                Some(c) => c,
                None => {
                    self.built += 1;
                    let locked = doc.locked.contains(&o.id);
                    CachedObject {
                        id: o.id,
                        locked,
                        geometry: o.geometry.clone(),
                        edges: edge_key(o, exact),
                        targets: object_targets(o, locked, exact),
                    }
                }
            };
            self.objects.push(c);
        }
        self.snapper = narwhal_host_snaps::Snapper::new();
        for c in &self.objects {
            for t in &c.targets {
                self.snapper.push(t.clone());
            }
        }
        self.snapper.set_guides(&self.guides);
        &self.snapper
    }
}

/// `camera` as the object snaps see it.
pub fn snap_view(camera: &Camera) -> narwhal_host_snaps::View {
    narwhal_host_snaps::View {
        matrix: camera.view_projection(),
        x0: camera.x0,
        y0: camera.y0,
        width: camera.width,
        height: camera.height,
    }
}

/// The point a click at viewport pixel (x, y) picks. `from` is the previous point of
/// the running command (Ortho / direction lock reference); `lock` a unit direction.
#[allow(clippy::too_many_arguments)]
pub fn snap(
    camera: &Camera,
    doc: &Document,
    exact: &crate::exact::Cache,
    occluder: Option<&Shaded>,
    x: f64,
    y: f64,
    modes: Modes,
    from_lock: (Option<P3>, Option<P3>),
    settings: &narwhal_host_snaps::Settings,
) -> Option<Snapped> {
    let mut cache = SnapCache::default();
    snap_cached(
        &mut cache, camera, doc, exact, occluder, x, y, modes, from_lock, settings,
    )
}

/// [`snap`] through a [`SnapCache`] kept across calls.
#[allow(clippy::too_many_arguments)]
pub fn snap_cached(
    cache: &mut SnapCache,
    camera: &Camera,
    doc: &Document,
    exact: &crate::exact::Cache,
    occluder: Option<&Shaded>,
    x: f64,
    y: f64,
    modes: Modes,
    (from, lock): (Option<P3>, Option<P3>),
    settings: &narwhal_host_snaps::Settings,
) -> Option<Snapped> {
    if modes.osnap {
        let view = snap_view(camera);
        let [o, cx, cy, _] = camera.cplane;
        let q = narwhal_host_snaps::Query {
            view: &view,
            mouse: [x, y],
            cplane: narwhal_host_snaps::CPlane {
                origin: o,
                x: cx,
                y: cy,
            },
            modes: settings.active(modes.suspend, modes.first_point),
            radius_px: settings.radius_px,
            base: from,
            snap_to_locked: settings.snap_to_locked,
            project: settings.project,
        };
        if let Ok(Some(hit)) = cache.snapper(doc, exact).query(&q) {
            let owner = doc
                .objects
                .iter()
                .position(|o| u128::from_le_bytes(o.id) == hit.object)
                .map(|k| k as u32);
            // A guide is drawn over the model, so nothing hides a place on it.
            if hit.on_guide || snap_visible(camera, occluder, hit.on_object, owner) {
                return Some(Snapped {
                    point: hit.point,
                    kind: Some(SnapKind::Osnap(hit.mode)),
                });
            }
        }
    }
    let mut p = plane_point(camera, x, y)?;
    let [c, ax, ay, _] = camera.cplane;
    // CPlane coordinates (u, v) of a world point, and back.
    let uv = |p: P3| {
        let r = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
        (dot(r, ax), dot(r, ay))
    };
    let at = |u: f64, v: f64| [0, 1, 2].map(|i| c[i] + ax[i] * u + ay[i] * v);
    if modes.grid && modes.grid_spacing > 0.0 {
        let s = modes.grid_spacing;
        let (u, v) = uv(p);
        p = at((u / s).round() * s, (v / s).round() * s);
    }
    if let Some(base) = from {
        if let Some(d) = lock {
            let t = (0..3).map(|i| (p[i] - base[i]) * d[i]).sum::<f64>();
            p = [0, 1, 2].map(|i| base[i] + d[i] * t);
        } else if modes.ortho {
            // Along the CPlane axis the cursor moved furthest on, through `base`.
            let r = [p[0] - base[0], p[1] - base[1], p[2] - base[2]];
            let step = modes.ortho_angle;
            let axis = if step.is_finite() && step > 0.0 && step != 90.0 {
                // The nearest multiple of the ortho angle from the CPlane X axis.
                let (u, v) = (dot(r, ax), dot(r, ay));
                let k = (v.atan2(u).to_degrees() / step).round() * step;
                let (s, c) = k.to_radians().sin_cos();
                [0, 1, 2].map(|i| ax[i] * c + ay[i] * s)
            } else if dot(r, ax).abs() >= dot(r, ay).abs() {
                ax
            } else {
                ay
            };
            let t = dot(r, axis);
            p = [0, 1, 2].map(|i| base[i] + axis[i] * t);
        }
    }
    Some(Snapped {
        point: [p[0] + 0.0, p[1] + 0.0, p[2] + 0.0],
        kind: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Object;

    fn camera() -> Camera {
        let mut c = Camera::new(640.0, 400.0);
        c.zoom_extents([-10.0, -10.0, 0.0], [10.0, 10.0, 5.0]);
        c
    }

    fn doc() -> Document {
        let line = NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![1.0, 1.0, 0.0, 1.0, 4.0, 1.0, 0.0, 1.0],
            rational: false,
        };
        Document {
            objects: vec![
                Object {
                    id: [1; 16],
                    color: [0; 4],
                    geometry: Geometry::Curve(line),
                },
                Object {
                    id: [2; 16],
                    color: [0; 4],
                    geometry: Geometry::Point([-3.0, 2.0, 0.0]),
                },
            ],
            ..Default::default()
        }
    }

    const ALL: Modes = Modes {
        osnap: true,
        suspend: false,
        first_point: true,
        grid: true,
        ortho: false,
        grid_spacing: 1.0,
        ortho_angle: 90.0,
    };

    #[test]
    fn object_snaps_win_within_the_radius() {
        let c = camera();
        let (x, y) = project(&c, [4.0, 1.0, 0.0]).unwrap();
        let s = snap(
            &c,
            &doc(),
            &Default::default(),
            None,
            x + 6.0,
            y - 5.0,
            ALL,
            (None, None),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            (s.point, s.kind),
            (
                [4.0, 1.0, 0.0],
                Some(SnapKind::Osnap(narwhal_host_snaps::Mode::End))
            )
        );
        let (x, y) = project(&c, [-3.0, 2.0, 0.0]).unwrap();
        let s = snap(
            &c,
            &doc(),
            &Default::default(),
            None,
            x + 3.0,
            y,
            ALL,
            (None, None),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            s.kind,
            Some(SnapKind::Osnap(narwhal_host_snaps::Mode::Point))
        );
        // Osnap off: the grid point instead.
        let off = Modes {
            osnap: false,
            ..ALL
        };
        let s = snap(
            &c,
            &doc(),
            &Default::default(),
            None,
            x + 3.0,
            y,
            off,
            (None, None),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(s.kind, None);
    }

    #[test]
    fn grid_ortho_and_direction_lock() {
        let c = camera();
        let (x, y) = project(&c, [2.3, 5.6, 0.0]).unwrap();
        let grid = Modes {
            osnap: false,
            ..ALL
        };
        assert_eq!(
            snap(
                &c,
                &doc(),
                &Default::default(),
                None,
                x,
                y,
                grid,
                (None, None),
                &Default::default()
            )
            .unwrap()
            .point,
            [2.0, 6.0, 0.0]
        );
        let free = Modes::default();
        let p = snap(
            &c,
            &doc(),
            &Default::default(),
            None,
            x,
            y,
            free,
            (None, None),
            &Default::default(),
        )
        .unwrap()
        .point;
        assert!((p[0] - 2.3).abs() < 1e-6 && (p[1] - 5.6).abs() < 1e-6);
        let ortho = Modes {
            ortho: true,
            ..free
        };
        let p = snap(
            &c,
            &doc(),
            &Default::default(),
            None,
            x,
            y,
            ortho,
            (Some([2.0, 0.0, 0.0]), None),
            &Default::default(),
        )
        .unwrap()
        .point;
        assert!(p[0] == 2.0 && (p[1] - 5.6).abs() < 1e-6, "{p:?}");
        let s = 0.5f64.sqrt();
        let p = snap(
            &c,
            &doc(),
            &Default::default(),
            None,
            x,
            y,
            free,
            (Some([0.0; 3]), Some([s, s, 0.0])),
            &Default::default(),
        )
        .unwrap()
        .point;
        assert!(
            (p[0] - p[1]).abs() < 1e-9 && (p[0] - 3.95).abs() < 1e-6,
            "{p:?}"
        );
    }

    #[test]
    fn ortho_angle_restricts_to_its_multiples() {
        let c = camera();
        let (x, y) = project(&c, [2.3, 5.6, 0.0]).unwrap();
        let at = |step: f64| {
            let m = Modes {
                ortho: true,
                ortho_angle: step,
                ..Modes::default()
            };
            snap(
                &c,
                &doc(),
                &Default::default(),
                None,
                x,
                y,
                m,
                (Some([0.0; 3]), None),
                &Default::default(),
            )
            .unwrap()
            .point
        };
        // 67.7 degrees from X: the 30-degree step lands on 60, the cursor projected.
        let p = at(30.0);
        let t = 2.3 * 0.5 + 5.6 * 0.75f64.sqrt();
        assert!(
            (p[0] - t * 0.5).abs() < 1e-6 && (p[1] - t * 0.75f64.sqrt()).abs() < 1e-6,
            "{p:?}"
        );
        // The default 90 keeps the CPlane axis.
        let p = at(90.0);
        assert!(p[0] == 0.0 && (p[1] - 5.6).abs() < 1e-6, "{p:?}");
    }
}
