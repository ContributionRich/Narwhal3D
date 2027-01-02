// SPDX-License-Identifier: GPL-3.0-or-later
//! ApplyMesh (#1947): meshes are laid onto a surface by their texture coordinates, run by the
//! host itself (`shape_cmds` picks the meshes, then the surface).
//!
//! A vertex with the texture coordinate (s, t) goes to `S(u, v)`, where s and t from 0 to 1
//! run over the surface's whole domain. `S` is the exact NURBS surface, never its display
//! mesh. This is an explicit mesh command, so a mesh is the intended result.
//!
//! OURS (flagged): several meshes can be picked; the inputs stay and the new meshes are added
//! as ONE Undo step; faces, n-gons, texture coordinates and vertex colours are kept and the
//! normals are computed again; a surface whose trims only follow its own border (as Plane
//! makes it) counts as untrimmed; u and v are those of the surface's NURBS form, as the other
//! surface commands take them. A file stores texture coordinates as 32-bit numbers, so one
//! that is outside 0 to 1 by rounding only ([`SLACK`]) is taken as 0 or 1. Refused by name
//! (nothing is made): a mesh without texture coordinates, one further outside, other trims,
//! polysurfaces and solids, and picked objects that are not meshes.
use super::App;
use crate::document::{Geometry, NurbsSurface};
use narwhal_host_document as hd;

const NAME: &str = "ApplyMesh";

/// How far outside 0 to 1 a texture coordinate may be.
const SLACK: f64 = 1e-6;

/// The parameter domain `[start, end]` of `s` in both directions.
fn domain(s: &NurbsSurface) -> Option<[[f64; 2]; 2]> {
    let of = |d: usize| {
        let (o, n, k) = (s.order[d], s.count[d], &s.knots[d]);
        (o >= 2 && n >= o && k.len() == n + o - 2).then(|| [k[o - 2], k[n - 1]])
    };
    Some([of(0)?, of(1)?])
}

/// The surface object `id` shown as `g`, and its domain; `Err` says why not. The document
/// decides what is trimmed: a boundary along all four sides of the surface cuts nothing away.
fn target<'a>(
    doc: &hd::Document,
    id: hd::Id,
    g: &'a Geometry,
) -> Result<(&'a NurbsSurface, [[f64; 2]; 2]), &'static str> {
    let s = match g {
        Geometry::Brep { faces, .. } if faces.len() == 1 => &faces[0].surface,
        Geometry::Brep { .. } | Geometry::Solid(_) => {
            return Err("is a polysurface or a solid: not implemented yet")
        }
        _ => return Err("is not a surface"),
    };
    doc.surface_snapshot(id)
        .map_err(|e| match e.message().trim() {
            "requires_single_untrimmed_surface" => "is trimmed: not implemented yet",
            "surface_display_transposed" => {
                "is held transposed from its surface: not implemented yet"
            }
            _ => "has no valid exact surface",
        })?;
    Ok((s, domain(s).ok_or("has no valid parameter domain")?))
}

/// The point of the surface at the texture coordinate `t`.
fn place(s: &NurbsSurface, dom: [[f64; 2]; 2], t: [f64; 2]) -> Result<[f64; 3], String> {
    if !t.iter().all(|x| (-SLACK..=1.0 + SLACK).contains(x)) {
        let g = |x| super::measure::fmt_g(x, 6);
        return Err(format!(
            "has the texture coordinate {},{}, outside 0 to 1: not implemented yet",
            g(t[0]),
            g(t[1])
        ));
    }
    let at = |d: usize| {
        let (x, [a, b]) = (t[d].clamp(0.0, 1.0), dom[d]);
        // Both ends are met exactly.
        ((1.0 - x) * a + x * b).clamp(a, b)
    };
    let (p, _) =
        super::dir::surface_frame(s, at(0), at(1)).ok_or("the surface does not evaluate")?;
    Ok(p)
}

impl App {
    /// ApplyMesh: the meshes `picked` onto the surface `surface`, as ONE Undo record. Nothing
    /// is made if any of them is refused.
    pub(super) fn apply_mesh(
        &mut self,
        picked: &[String],
        surface: &str,
    ) -> Result<String, String> {
        let find = |n: &str| {
            let mut all = self.scene.doc.objects.iter();
            all.find(|o| o.id_string() == n)
                .ok_or(format!("{NAME}: {n} is no longer in the document"))
        };
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let srf = find(surface)?;
        let (s, dom) = target(doc, hd::Id(srf.id), &srf.geometry)
            .map_err(|e| format!("{NAME}: {surface} {e}"))?;
        let (mut meshes, mut archives) = (Vec::new(), Vec::new());
        for n in picked {
            let o = find(n)?;
            if !matches!(o.geometry, Geometry::Mesh { .. }) {
                return Err(format!("{NAME}: {n} is not a mesh"));
            }
            let id = hd::Id(o.id);
            let bad = |e: hd::Error| format!("{NAME}: {n}: {}", e.message().trim());
            let texture = doc.mesh_texture_coordinates(id).map_err(bad)?;
            if texture.is_empty() {
                return Err(format!("{NAME}: {n} has no texture coordinates"));
            }
            let vertices = texture
                .iter()
                .map(|t| place(s, dom, *t).map_err(|e| format!("{NAME}: {n} {e}")))
                .collect::<Result<Vec<_>, _>>()?;
            let (_, faces) = doc.mesh_faces(id).map_err(bad)?;
            archives.push(doc.mesh_archive_deformed(id, &vertices).map_err(bad)?);
            meshes.push(Geometry::Mesh {
                vertices,
                triangles: super::meshcmds::drawn(&faces),
            });
        }
        let n = meshes.len();
        let attrs = self.history.named(NAME, vec![None; n]);
        self.history.set_new_attrs(attrs, Vec::new());
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = archives.into();
        }
        let done = self
            .history
            .add_all(&mut self.scene.doc, meshes, crate::edit::DEFAULT_COLOR);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
            a.pending_attrs.clear();
        }
        self.scene.rebuild();
        done.map_err(|e| format!("{NAME}: {e}"))?;
        let many = if n == 1 { "mesh" } else { "meshes" };
        Ok(format!("{NAME}: applied {n} {many} to {surface}"))
    }
}

#[cfg(test)]
#[path = "apply_mesh_tests.rs"]
mod tests;
