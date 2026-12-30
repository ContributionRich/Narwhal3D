// SPDX-License-Identifier: GPL-3.0-or-later
//! ApplyMeshUVN (#1623): meshes and point objects drawn on the world XY plane are wrapped
//! onto an untrimmed surface, run by the host itself (`shape_cmds` picks the objects, then
//! the surface).
//!
//! MEASURED (help): select meshes and points, then the target surface; the mesh wraps
//! around the surface; option VerticalScale scales the height of the applied mesh.
//! OURS (flagged): the mapping reference is the surface's parameter rectangle as
//! CreateUVCrv draws it -- a vertex (x, y, z) goes to `S(u = x, v = y) + z times VerticalScale
//! times N(u, v)`, with `N` the exact unit normal `Su x Sv`; VerticalScale starts at 1 and is
//! remembered for the session; the inputs stay and the wrapped copies are added as ONE
//! Undo step; faces and vertex order are kept. Refused by name (nothing is made): a vertex
//! outside the parameter domain, a degenerate normal, trimmed surfaces, polysurfaces and
//! solids, inputs that are neither meshes nor points.
//!
//! Geometry rule: this is an explicit mesh command, so mesh output is the intended result;
//! the vertices are evaluated on the exact NURBS surface, never on its display mesh.
use super::App;
use crate::document::{Geometry, NurbsSurface};
use crate::tess::P3;
use narwhal_host_document as hd;

pub(super) const NAME: &str = "ApplyMeshUVN";

/// The session's options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub(super) scale: f64,
}

impl Default for Sticky {
    fn default() -> Self {
        // OURS: the first VerticalScale offered.
        Sticky { scale: 1.0 }
    }
}

pub(super) fn options(s: &Sticky) -> String {
    format!("( VerticalScale={} )", super::measure::fmt_g(s.scale, 6))
}

/// One typed option word: `VerticalScale=<number>`.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<(), String> {
    let (key, value) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word.trim(), None),
    };
    if !key.eq_ignore_ascii_case("VerticalScale") {
        return Err(format!("{NAME}: {key}: not an option ( VerticalScale )"));
    }
    let v = value.ok_or(format!("{NAME}: type VerticalScale=<number>"))?;
    match v.parse::<f64>() {
        Ok(x) if x.is_finite() => {
            s.scale = x;
            Ok(())
        }
        _ => Err(format!("{NAME}: VerticalScale={v}: type a number")),
    }
}

/// The untrimmed surface and its domain `[u0, u1, v0, v1]`; `Err` says why not.
fn target(g: &Geometry) -> Result<(&NurbsSurface, [f64; 4]), &'static str> {
    let r = super::graph_uv::uv_rectangle(g)?;
    let Geometry::Brep { faces, .. } = g else {
        return Err("is not a surface");
    };
    Ok((&faces[0].surface, [r[0][0], r[2][0], r[0][1], r[2][1]]))
}

/// One point (x, y, z) wrapped onto the surface: `S(x, y) + z * scale * N`.
pub(super) fn wrap(s: &NurbsSurface, dom: [f64; 4], p: P3, scale: f64) -> Result<P3, String> {
    let [u0, u1, v0, v1] = dom;
    let slack = 1e-9 * (1.0 + (u1 - u0).abs().max((v1 - v0).abs()));
    let (u, v) = (p[0], p[1]);
    if u < u0 - slack || u > u1 + slack || v < v0 - slack || v > v1 + slack {
        let g = |x| super::measure::fmt_g(x, 6);
        return Err(format!(
            "{},{} is outside the surface's parameter domain u {}..{}, v {}..{}",
            g(u),
            g(v),
            g(u0),
            g(u1),
            g(v0),
            g(v1)
        ));
    }
    let (u, v) = (u.clamp(u0, u1), v.clamp(v0, v1));
    let (at, n) = super::dir::surface_frame(s, u, v).ok_or("the surface does not evaluate")?;
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if p[2] != 0.0 && (len.is_nan() || len <= 1e-12) {
        return Err(format!("the surface normal is degenerate at u={u}, v={v}"));
    }
    let k = if p[2] == 0.0 { 0.0 } else { p[2] * scale / len };
    Ok([at[0] + n[0] * k, at[1] + n[1] * k, at[2] + n[2] * k])
}

impl App {
    /// ApplyMeshUVN: `picked` meshes and points onto the surface `surface`, as ONE Undo
    /// record. Nothing is made if any input is refused.
    pub(super) fn apply_mesh_uvn(
        &mut self,
        picked: &[String],
        surface: &str,
        scale: f64,
    ) -> Result<String, String> {
        let find = |n: &str| self.scene.doc.objects.iter().find(|o| o.id_string() == n);
        let srf = find(surface).ok_or(format!("{NAME}: {surface} is no longer in the document"))?;
        let (s, dom) = target(&srf.geometry).map_err(|e| format!("{NAME}: {surface} {e}"))?;
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let mut meshes = Vec::new();
        let mut archives = Vec::new();
        let mut points = Vec::new();
        for n in picked.iter().filter(|n| *n != surface) {
            let o = find(n).ok_or(format!("{NAME}: {n} is no longer in the document"))?;
            let at = |p: P3| wrap(s, dom, p, scale).map_err(|e| format!("{NAME}: {n}: {e}"));
            match &o.geometry {
                Geometry::Mesh { .. } => {
                    let (vertices, faces) = doc
                        .mesh_faces(hd::Id(o.id))
                        .map_err(|e| format!("{NAME}: {n}: {}", e.message().trim()))?;
                    let moved = vertices
                        .iter()
                        .map(|p| at(*p))
                        .collect::<Result<Vec<_>, _>>()?;
                    archives.push(
                        hd::build::mesh(&moved, &faces)
                            .map_err(|e| format!("{NAME}: {n}: {}", e.message().trim()))?,
                    );
                    meshes.push(Geometry::Mesh {
                        vertices: moved,
                        triangles: super::meshcmds::drawn(&faces),
                    });
                }
                Geometry::Point(p) => points.push(Geometry::Point(at(*p)?)),
                _ => return Err(format!("{NAME}: {n} is not a mesh or a point")),
            }
        }
        let (m, p) = (meshes.len(), points.len());
        if m + p == 0 {
            return Err(format!("{NAME}: select meshes or points to wrap"));
        }
        // Meshes first: each takes its archive in order; the points are encoded.
        let mut geoms = meshes;
        geoms.extend(points);
        let attrs = self.history.named(NAME, vec![None; m + p]);
        self.history.set_new_attrs(attrs, Vec::new());
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = archives.into();
        }
        let done = self
            .history
            .add_all(&mut self.scene.doc, geoms, crate::edit::DEFAULT_COLOR);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
            a.pending_attrs.clear();
        }
        self.scene.rebuild();
        done.map_err(|e| format!("{NAME}: {e}"))?;
        let says =
            |k: usize, one: &str, many: &str| format!("{k} {}", if k == 1 { one } else { many });
        Ok(format!(
            "{NAME}: wrapped {} and {} onto {surface}",
            says(m, "mesh", "meshes"),
            says(p, "point", "points")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// A quarter cylinder of radius 2 about the world Y axis: u in [0, 1] goes around
    /// (rational degree 2), v in [0, 3] along Y. Exact: S(u, v) is at radius 2.
    fn quarter_cylinder(a: &mut App) -> String {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let mut cv = Vec::new();
        for (x, z, wt) in [(2.0, 0.0, 1.0), (2.0, 2.0, w), (0.0, 2.0, 1.0)] {
            for y in [0.0, 3.0] {
                cv.extend([x * wt, y * wt, z * wt, wt]);
            }
        }
        let bytes =
            hd::build::nurbs_surface(true, [3, 2], [3, 2], &cv, &[0., 0., 1., 1.], &[0., 3.])
                .unwrap();
        let auth = a.history.authority.as_mut().unwrap();
        let layer = auth.doc.layers()[0].id;
        let mut object = auth.doc.new_object(bytes, layer).unwrap();
        object.attributes.name = "Quarter".into();
        let id = object.id;
        auth.step("Test", |t| t.add_object(object)).unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        a.sync();
        a.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id.0)
            .unwrap()
            .id_string()
    }

    fn radius_y(p: P3) -> f64 {
        (p[0] * p[0] + p[2] * p[2]).sqrt()
    }

    /// A 0.8 x 2 mesh plane on world XY and a point at z = 0.5 wrap onto the quarter
    /// cylinder: every mesh vertex lies on it (radius 2, exactly up to rounding), the
    /// faces are kept, the point stands VerticalScale * 0.5 off the surface along its
    /// normal; ONE Undo step removes everything added.
    #[test]
    fn meshes_and_points_wrap_onto_the_surface_in_one_undo() {
        let mut a = app();
        let srf = quarter_cylinder(&mut a);
        typed(&mut a, "MeshPlane\n0.1,0.5,0\n0.9,2.5,0\n");
        typed(&mut a, "Point\n0.5,1,0.5\n");
        let n0 = a.scene.doc.objects.len();
        let (mesh, point) = (
            a.scene.doc.objects[n0 - 2].id_string(),
            a.scene.doc.objects[n0 - 1].id_string(),
        );
        let faces_before = match &a.scene.doc.objects[n0 - 2].geometry {
            Geometry::Mesh { triangles, .. } => triangles.len(),
            g => panic!("not a mesh: {g:?}"),
        };
        let u0 = undos(&a);
        typed(&mut a, "ApplyMeshUVN\nVerticalScale=2\n");
        a.shapec.as_mut().unwrap().picked = vec![mesh, point];
        typed(&mut a, "\n");
        a.shapec_solid_picked(srf.clone());
        assert!(a.shapec.is_none(), "{}", last(&a));
        assert_eq!(
            last(&a),
            format!("ApplyMeshUVN: wrapped 1 mesh and 1 point onto {srf}")
        );
        assert_eq!(undos(&a), u0 + 1);
        assert_eq!(a.scene.doc.objects.len(), n0 + 2);
        match &a.scene.doc.objects[n0].geometry {
            Geometry::Mesh {
                vertices,
                triangles,
            } => {
                assert_eq!(triangles.len(), faces_before);
                for v in vertices {
                    assert!((radius_y(*v) - 2.0).abs() < 1e-12, "{v:?} off the surface");
                    assert!(v[1] >= 0.5 - 1e-12 && v[1] <= 2.5 + 1e-12, "{v:?}");
                }
            }
            g => panic!("not a mesh: {g:?}"),
        }
        match &a.scene.doc.objects[n0 + 1].geometry {
            // On the cylinder the normal is radial: radius 2 + 2 * 0.5 (outward or in).
            Geometry::Point(p) => {
                let r = radius_y(*p);
                assert!((r - 3.0).abs() < 1e-12 || (r - 1.0).abs() < 1e-12, "{p:?}");
                assert!((p[1] - 1.0).abs() < 1e-12);
            }
            g => panic!("not a point: {g:?}"),
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), n0);
    }

    /// A vertex outside the parameter domain is refused by name and nothing is made.
    #[test]
    fn a_vertex_outside_the_domain_is_refused_and_nothing_is_made() {
        let mut a = app();
        let srf = quarter_cylinder(&mut a);
        typed(&mut a, "MeshPlane\n0,0,0\n2,2,0\n");
        let n0 = a.scene.doc.objects.len();
        let mesh = a.scene.doc.objects[n0 - 1].id_string();
        let u0 = undos(&a);
        let e = a.apply_mesh_uvn(&[mesh], &srf, 1.0).unwrap_err();
        assert!(
            e.contains("is outside the surface's parameter domain u 0..1"),
            "{e}"
        );
        assert_eq!(undos(&a), u0);
        assert_eq!(a.scene.doc.objects.len(), n0);
        // Below the domain too, in u and in v: refused, not clamped onto the edge.
        for corners in ["-0.5,0.5,0\n0.5,1,0", "0.2,-1,0\n0.8,1,0"] {
            typed(&mut a, &format!("MeshPlane\n{corners}\n"));
            let n = a.scene.doc.objects.len();
            let mesh = a.scene.doc.objects[n - 1].id_string();
            let u = undos(&a);
            let e = a.apply_mesh_uvn(&[mesh], &srf, 1.0).unwrap_err();
            assert!(
                e.contains("is outside the surface's parameter domain"),
                "{e}"
            );
            assert_eq!((undos(&a), a.scene.doc.objects.len()), (u, n));
        }
    }

    #[test]
    fn vertical_scale_parses_and_refuses_junk() {
        let mut s = Sticky::default();
        assert_eq!(options(&s), "( VerticalScale=1 )");
        option("VerticalScale=0.25", &mut s).unwrap();
        assert_eq!(s.scale, 0.25);
        assert!(option("VerticalScale=x", &mut s).is_err());
        assert!(option("Height=2", &mut s).is_err());
        assert_eq!(s.scale, 0.25);
    }
}
