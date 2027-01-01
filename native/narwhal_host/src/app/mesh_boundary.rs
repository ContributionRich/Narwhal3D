// SPDX-License-Identifier: GPL-3.0-or-later
//! DupMeshHoleBoundary (#1388): the open boundary of a mesh that a picked edge lies on, as a
//! closed polyline through the stored vertices. The walk is
//! `narwhal_pure_core::mesh_boundary`; the prompt runs with the curve tools (`curves1`).
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_boundary::{Edges, Refusal};

const NAME: &str = "DupMeshHoleBoundary";

/// Edges whose distances from the pick differ by less than this many pixels are picked
/// alike, as at a corner.
const SAME_PX: f64 = 1.0;

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn along(a: P3, d: P3, t: f64) -> P3 {
    [a[0] + t * d[0], a[1] + t * d[1], a[2] + t * d[2]]
}

/// The point of the segment `a`-`b` nearest to `p`.
fn nearest_to_point(a: P3, b: P3, p: P3) -> P3 {
    let d = sub(b, a);
    let t = dot(sub(p, a), d) / dot(d, d);
    along(a, d, t.clamp(0.0, 1.0))
}

/// The point of the segment `a`-`b` nearest to the line from `o` along the unit vector `u`.
fn nearest_to_ray(a: P3, b: P3, (o, u): (P3, P3)) -> P3 {
    // Seen along the line only what is across it counts.
    let across = |v: P3| along(v, u, -dot(v, u));
    let d = across(sub(b, a));
    let dd = dot(d, d);
    let t = if dd > 0.0 {
        dot(across(sub(o, a)), d) / dd
    } else {
        0.0
    };
    along(a, sub(b, a), t.clamp(0.0, 1.0))
}

/// A mesh edge near the pick: how far, whether only one face uses it, how deep it lies, and
/// the edge.
struct Near {
    away: f64,
    naked: bool,
    depth: f64,
    mesh: usize,
    ends: [u32; 2],
}

/// The edge picked: of the nearest ones, within `same`, a naked one before one between two
/// faces (at a corner of a hole both are as near), then the one in front.
fn picked(near: Vec<Near>, same: f64) -> Option<Near> {
    let least = near.iter().map(|n| n.away).fold(f64::INFINITY, f64::min);
    near.into_iter()
        .filter(|n| n.away <= least + same)
        .min_by(|a, b| b.naked.cmp(&a.naked).then(a.depth.total_cmp(&b.depth)))
}

struct Mesh {
    name: String,
    vertices: Vec<P3>,
    edges: Edges,
}

impl App {
    /// The meshes that can be picked, as stored.
    fn meshes_to_pick(&self) -> Result<Vec<Mesh>, String> {
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let shown = &self.scene.doc;
        shown
            .objects
            .iter()
            .filter(|o| matches!(o.geometry, Geometry::Mesh { .. }))
            .filter(|o| !shown.locked.contains(&o.id))
            .map(|o| {
                let id = hd::Id(o.id);
                let name = self.label_of(id);
                let (vertices, faces) = doc
                    .mesh_faces(id)
                    .map_err(|e| format!("'{name}': {}", e.message().trim()))?;
                let edges = Edges::new(&vertices, &faces);
                Ok(Mesh {
                    name,
                    vertices,
                    edges,
                })
            })
            .collect()
    }

    /// A click: the mesh edge drawn under the cursor. An edge hidden behind a shaded face
    /// cannot be picked. Without one there, an object snap may have found a point of an edge.
    pub(super) fn mesh_boundary_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(cam) = self.view_camera(x, y).copied() else {
            return Changed::default();
        };
        let meshes = match self.meshes_to_pick() {
            Ok(m) => m,
            Err(e) => return self.mesh_boundary_say(&e),
        };
        let ray = cam.ray(x, y);
        let occluder = self.occluder_at(x, y);
        let occluder = occluder.as_deref();
        let mut near = Vec::new();
        for (mesh, m) in meshes.iter().enumerate() {
            for e in m.edges.iter() {
                let [a, b] = e.ends.map(|v| m.vertices[v as usize]);
                let p = nearest_to_ray(a, b, ray);
                let Some((px, py)) = crate::snap::project(&cam, p) else {
                    continue;
                };
                let away = (px - x).hypot(py - y);
                if away <= crate::pick::CURVE_PICK_PX && crate::snap::visible(&cam, occluder, p) {
                    near.push(Near {
                        away,
                        naked: e.faces == 1,
                        depth: dot(sub(p, ray.0), ray.1),
                        mesh,
                        ends: e.ends,
                    });
                }
            }
        }
        match picked(near, SAME_PX) {
            Some(n) => self.dup_mesh_boundary(&meshes[n.mesh], n.ends),
            None => match self.snapped(x, y).filter(|s| s.kind.is_some()) {
                Some(s) => self.mesh_boundary_at(s.point),
                None => self.mesh_boundary_say("there is no mesh edge at that point"),
            },
        }
    }

    /// A point given by its coordinates: the mesh edge it lies on, within the document
    /// tolerance.
    pub(super) fn mesh_boundary_at(&mut self, q: P3) -> Changed {
        let meshes = match self.meshes_to_pick() {
            Ok(m) => m,
            Err(e) => return self.mesh_boundary_say(&e),
        };
        // The slack covers the rounding of the distance, not of the point.
        let reach = self.model_tolerance() + 1e-9;
        let mut near = Vec::new();
        for (mesh, m) in meshes.iter().enumerate() {
            for e in m.edges.iter() {
                let [a, b] = e.ends.map(|v| m.vertices[v as usize]);
                let d = sub(nearest_to_point(a, b, q), q);
                let away = dot(d, d).sqrt();
                if away <= reach {
                    near.push(Near {
                        away,
                        naked: e.faces == 1,
                        depth: 0.0,
                        mesh,
                        ends: e.ends,
                    });
                }
            }
        }
        match picked(near, 1e-9) {
            Some(n) => self.dup_mesh_boundary(&meshes[n.mesh], n.ends),
            None => self.mesh_boundary_say("there is no mesh edge at that point"),
        }
    }

    /// Reports `why`, changes nothing and asks again.
    fn mesh_boundary_say(&mut self, why: &str) -> Changed {
        self.curve_tool_say(format!("{NAME}: {why}; nothing changed"), false)
    }

    /// The whole boundary the edge lies on as one closed polyline, as ONE Undo step, which
    /// ends the command.
    fn dup_mesh_boundary(&mut self, mesh: &Mesh, ends: [u32; 2]) -> Changed {
        let name = &mesh.name;
        let around = match mesh.edges.boundary(ends) {
            Ok(b) => b,
            Err(Refusal::Interior) => {
                return self.mesh_boundary_say(&format!(
                    "that edge of '{name}' lies between faces, not on an open boundary"
                ))
            }
            Err(Refusal::Unclear) => {
                return self.mesh_boundary_say(&format!(
                    "the boundary of '{name}' meets an edge of three or more faces, so it has \
                     no single way on"
                ))
            }
        };
        let points: Vec<P3> = around
            .iter()
            .chain(&around[..1])
            .map(|v| mesh.vertices[*v as usize])
            .collect();
        let curve = Geometry::Curve(crate::geom::polyline(&points));
        match self.add_named("Polyline", vec![curve], vec![None]) {
            Ok(_) => self.curve_tool_end(
                format!(
                    "{NAME}: copied the boundary of '{name}' as a closed polyline of {} edges",
                    around.len()
                ),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::NurbsCurve;

    const CORNERS: [P3; 8] = [
        [0., 0., 0.],
        [2., 0., 0.],
        [2., 3., 0.],
        [0., 3., 0.],
        [0., 0., 4.],
        [2., 0., 4.],
        [2., 3., 4.],
        [0., 3., 4.],
    ];
    /// A box without its top.
    const OPEN: [[u32; 4]; 5] = [
        [0, 3, 2, 1],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];

    fn needs_opennurbs() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
    }

    /// Adds the open box moved by `x`.
    fn add(a: &mut App, x: f64) {
        a.ensure_authority().unwrap();
        let vertices = CORNERS.map(|[u, v, w]| [u + x, v, w]);
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(&vertices, &OPEN).unwrap());
        let g = Geometry::Mesh {
            vertices: vertices.to_vec(),
            triangles: OPEN
                .iter()
                .flat_map(|f| [[f[0], f[1], f[2]], [f[0], f[2], f[3]]])
                .collect(),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
    }

    fn curves(a: &App) -> Vec<NurbsCurve> {
        let of = |g: &Geometry| match g {
            Geometry::Curve(c) => Some(c.clone()),
            _ => None,
        };
        let shown = a.scene.doc.objects.iter();
        shown.filter_map(|o| of(&o.geometry)).collect()
    }

    fn points(c: &NurbsCurve) -> Vec<P3> {
        assert_eq!((c.order, c.rational), (2, false));
        c.cvs.chunks_exact(4).map(|p| [p[0], p[1], p[2]]).collect()
    }

    /// The top of the box moved by `x`, from the corner `first`, forwards or backwards.
    fn is_top(c: &NurbsCurve, x: f64) {
        let p = points(c);
        assert_eq!(p.len(), 5, "{p:?}");
        assert_eq!(p[0], p[4], "closed on the exact start");
        for w in p.windows(2) {
            let d = sub(w[1], w[0]);
            assert!([4.0, 9.0].contains(&dot(d, d)), "along an edge: {w:?}");
        }
        for q in &CORNERS[4..] {
            assert!(p.contains(&[q[0] + x, q[1], q[2]]), "{p:?}");
        }
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn undo_count(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// A point on one edge of the hole gives all four as one closed polyline through the
    /// stored corners; the mesh stays and one Undo takes the curve away. A corner of the hole
    /// does too, although an edge between two faces ends there.
    #[test]
    fn dup_mesh_hole_boundary_copies_the_whole_loop_in_one_undo() {
        needs_opennurbs();
        let mut a = app();
        add(&mut a, 0.0);
        let mesh = a.scene.doc.objects[0].clone();
        for at in ["1,0,4", "2,3,4"] {
            let steps = undo_count(&a);
            typed(&mut a, &format!("DupMeshHoleBoundary\n{at}\n"));
            assert!(
                last(&a).contains("closed polyline of 4 edges"),
                "{}",
                last(&a)
            );
            assert!(a.crv_tool.is_none(), "one boundary, then done");
            assert_eq!(undo_count(&a), steps + 1);
            let c = curves(&a);
            assert_eq!(c.len(), 1);
            is_top(&c[0], 0.0);
            a.refresh_display().unwrap();
            assert_eq!(curves(&a), c, "stored as drawn");
            assert_eq!(a.scene.doc.objects[0].geometry, mesh.geometry);
            typed(&mut a, "Undo\n");
            assert!(curves(&a).is_empty());
            assert_eq!(a.scene.doc.objects.len(), 1);
        }
    }

    /// An edge between two faces, a point on no edge and a locked mesh give nothing, and the
    /// command asks again.
    #[test]
    fn dup_mesh_hole_boundary_refuses_an_interior_edge() {
        needs_opennurbs();
        let mut a = app();
        add(&mut a, 0.0);
        let steps = undo_count(&a);
        typed(&mut a, "DupMeshHoleBoundary\n");
        for (at, why) in [
            ("1,0,0", "lies between faces, not on an open boundary"),
            ("0,0,2", "lies between faces, not on an open boundary"),
            ("1,1,0", "there is no mesh edge at that point"),
            ("1,0,4.1", "there is no mesh edge at that point"),
        ] {
            typed(&mut a, &format!("{at}\n"));
            assert!(last(&a).contains(why), "{at}: {}", last(&a));
            assert!(last(&a).contains("nothing changed"));
            assert!(a.crv_tool.is_some(), "the command goes on");
        }
        assert!(curves(&a).is_empty());
        assert_eq!(undo_count(&a), steps);
        let id = a.scene.doc.objects[0].id;
        a.scene.doc.locked.insert(id);
        typed(&mut a, "1,0,4\n");
        assert!(last(&a).contains("there is no mesh edge"), "{}", last(&a));
        assert!(curves(&a).is_empty(), "locked");
    }

    /// A click takes the edge under the cursor on the mesh that was clicked. The toolbar
    /// button runs the command.
    #[test]
    fn dup_mesh_hole_boundary_click_takes_the_edge_under_the_cursor() {
        needs_opennurbs();
        let mut a = app();
        add(&mut a, 0.0);
        add(&mut a, 6.0);
        a.run_chrome_command("dupmeshholeboundary");
        let screen = |a: &App, p| crate::snap::project(a.scene.camera(), p).unwrap();
        // Three quarters up a side edge: between faces.
        let (x, y) = screen(&a, [8.0, 0.0, 2.6]);
        a.click(x, y);
        assert!(last(&a).contains("lies between faces"), "{}", last(&a));
        assert!(curves(&a).is_empty());
        // Off every edge: above everything drawn.
        let corners = [0.0, 6.0].map(|x| CORNERS.map(|c| screen(&a, along(c, [x, 0., 0.], 1.0))));
        let top = corners.into_iter().flatten();
        let (x, y) = top.min_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        a.click(x, y - 30.0);
        assert!(last(&a).contains("no mesh edge"), "{}", last(&a));
        let (x, y) = screen(&a, [7.3, 0.0, 4.0]);
        a.click(x, y + 2.0);
        let c = curves(&a);
        assert_eq!(c.len(), 1, "{}", last(&a));
        is_top(&c[0], 6.0);
        assert!(a.crv_tool.is_none());
    }

    #[test]
    fn the_nearest_point_of_an_edge() {
        let (a, b) = ([0., 0., 0.], [4., 0., 0.]);
        assert_eq!(nearest_to_point(a, b, [1., 2., 3.]), [1., 0., 0.]);
        assert_eq!(nearest_to_point(a, b, [9., 2., 3.]), b);
        let down = [0., 0., -1.];
        assert_eq!(nearest_to_ray(a, b, ([3., 5., 9.], down)), [3., 0., 0.]);
        assert_eq!(nearest_to_ray(a, b, ([-3., 5., 9.], down)), a);
        // An edge seen from its end.
        assert_eq!(nearest_to_ray(a, b, ([9., 0., 0.], [-1., 0., 0.])), a);
        let of = |away, naked, depth| Near {
            away,
            naked,
            depth,
            mesh: 0,
            ends: [0, 0],
        };
        let first = |v| {
            let n: Near = picked(v, 1.0).unwrap();
            (n.away, n.depth)
        };
        let all = vec![of(0.0, false, 1.0), of(0.5, true, 9.0), of(3.0, true, 2.0)];
        assert_eq!(first(all), (0.5, 9.0), "a naked edge as near");
        let all = vec![of(0.0, true, 5.0), of(0.5, true, 2.0), of(1.5, true, 1.0)];
        assert_eq!(first(all), (0.5, 2.0), "the one in front");
        assert!(picked(Vec::new(), 1.0).is_none());
    }
}
