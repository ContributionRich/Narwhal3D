// SPDX-License-Identifier: GPL-3.0-or-later
//! Native Import/Export: STEP of exact OCCT masters (geometry_core), binary STL of mesh
//! objects, and reading another .3dm/.narwhal for Insert.
use crate::display::DisplayGeometry;
use crate::{occt, Document, Error, Id, Master, Object, Result, REPRESENTATION_KEY};
use std::path::Path;

/// The app's mesh-derived representation tag (narwhal3d/kernel MESH_DERIVED).
pub const MESH_DERIVED: &str = "mesh-derived";
/// The start of every STL header this host writes: the file holds meshes, not exact geometry.
pub const STL_HEADER: &str = "Narwhal3D binary STL: mesh objects (mesh, not exact geometry)";

/// openNURBS unit system -> the OCCT STEP unit name (occt_backend.STEP_UNITS); refused for
/// units STEP cannot declare.
pub fn step_unit(units: u32) -> Result<&'static str> {
    Ok(match units {
        1 => "UM",
        2 => "MM",
        3 => "CM",
        4 => "M",
        5 => "KM",
        6 => "UIN",
        7 => "MIL",
        8 => "INCH",
        9 => "FT",
        10 => "MI",
        u => {
            return Err(Error::new(format!(
                "refused: STEP cannot declare unit system {u}"
            )))
        }
    })
}

fn label(o: &Object) -> String {
    if o.attributes.name.is_empty() {
        o.id.to_uuid_string()
    } else {
        format!("\"{}\"", o.attributes.name)
    }
}

impl Document {
    /// Write the objects' exact OCCT masters as one STEP file in the document's units.
    /// Refused by name, writing nothing: a mesh-derived (faceted) object, and an object with
    /// no exact master (not implemented yet for plain openNURBS geometry).
    pub fn export_step(&self, ids: &[Id], path: &Path) -> Result<()> {
        if ids.is_empty() {
            return Err(Error::new("refused: nothing to export"));
        }
        let unit = step_unit(self.units().0)?;
        let mut masters = Vec::new();
        for id in ids {
            let o = self
                .object(*id)
                .ok_or_else(|| Error::new("no such object"))?;
            if o.geometry.user_string(REPRESENTATION_KEY) == Some(MESH_DERIVED) {
                return Err(Error::new(format!(
                    "refused: {} is mesh-derived (faceted); STEP export carries exact geometry only", label(o))));
            }
            let m = o.master.as_ref().ok_or_else(|| Error::new(format!(
                "refused: {} has no exact OCCT master; STEP export of plain openNURBS geometry is not implemented yet",
                label(o))))?;
            masters.push(m.bintools.as_ref());
        }
        let bytes = occt::step_export(&masters, unit)?;
        std::fs::write(path, bytes)
            .map_err(|e| Error::new(format!("cannot write {}: {e}", path.display())))
    }

    /// A STEP file's items as exact masters (numbers in the document's units), each with its
    /// document form (exact openNURBS form when it builds, else the app's proxy), on `layer`.
    pub(crate) fn objects_from_step(&self, path: &Path, layer: Id) -> Result<Vec<Object>> {
        let unit = step_unit(self.units().0)?;
        let shapes = occt::step_import(path, unit)?;
        shapes
            .into_iter()
            .map(|s| self.object_from_master(Master::measure(s.into())?, layer, None))
            .collect()
    }

    /// Write mesh objects as one binary STL (the header says so). Anything that is not a
    /// mesh is refused by name: STL never carries a silently faceted curved surface.
    pub fn export_stl(&self, ids: &[Id], path: &Path) -> Result<()> {
        if ids.is_empty() {
            return Err(Error::new("refused: nothing to export"));
        }
        let mut triangles: Vec<[[f64; 3]; 3]> = Vec::new();
        for id in ids {
            let o = self
                .object(*id)
                .ok_or_else(|| Error::new("no such object"))?;
            if o.geometry.class != "ON_Mesh" {
                return Err(Error::new(format!(
                    "refused: {} is not a mesh (STL export carries mesh objects only; mesh it first)", label(o))));
            }
            let DisplayGeometry::Mesh {
                vertices,
                triangles: tris,
            } = self.display(*id)?
            else {
                return Err(Error::new("the mesh did not decode as a mesh"));
            };
            triangles.extend(tris.iter().map(|t| {
                [
                    vertices[t[0] as usize],
                    vertices[t[1] as usize],
                    vertices[t[2] as usize],
                ]
            }));
        }
        let mut out = Vec::with_capacity(84 + 50 * triangles.len());
        let mut header = [b' '; 80];
        let tag = STL_HEADER.as_bytes();
        header[..tag.len()].copy_from_slice(tag);
        out.extend_from_slice(&header);
        out.extend_from_slice(&(triangles.len() as u32).to_le_bytes());
        for [a, b, c] in &triangles {
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let n = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            let n = if len > 0.0 {
                [n[0] / len, n[1] / len, n[2] / len]
            } else {
                [0.0; 3]
            };
            for p in [&n, a, b, c] {
                for x in p {
                    out.extend_from_slice(&(*x as f32).to_le_bytes());
                }
            }
            out.extend_from_slice(&0u16.to_le_bytes());
        }
        std::fs::write(path, out)
            .map_err(|e| Error::new(format!("cannot write {}: {e}", path.display())))
    }
}

/// Open another document for Insert (.narwhal by extension, else .3dm).
pub(crate) fn open_any(path: &Path) -> Result<Document> {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("narwhal"))
    {
        Document::open_narwhal(path)
    } else {
        Document::open_3dm(path)
    }
}
