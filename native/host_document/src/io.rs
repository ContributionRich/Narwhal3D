// SPDX-License-Identifier: GPL-3.0-or-later
//! Native Import/Export: STEP of exact OCCT masters (geometry_core), binary STL of mesh
//! objects, and reading another .3dm/.narwhal for Insert.
use crate::display::DisplayGeometry;
use crate::{
    occt, Document, Error, Id, Master, Object, Result, ANALYTIC_MASTER, REPRESENTATION_KEY,
};
use std::path::Path;

/// The app's mesh-derived representation tag (narwhal3d/kernel MESH_DERIVED).
pub const MESH_DERIVED: &str = "mesh-derived";
/// The start of every STL header this host writes: the file holds meshes, not exact geometry.
pub const STL_HEADER: &str = "Narwhal3D binary STL: mesh objects (mesh, not exact geometry)";

/// openNURBS classes with an exact brep form (faces on their own surfaces).
const EXACT_CLASSES: [&str; 6] = [
    "ON_Brep",
    "ON_Extrusion",
    "ON_NurbsSurface",
    "ON_PlaneSurface",
    "ON_RevSurface",
    "ON_SumSurface",
];

/// openNURBS curve and point classes STEP export writes as exact edges/wires and vertices.
const CURVE_CLASSES: [&str; 7] = [
    "ON_NurbsCurve",
    "ON_LineCurve",
    "ON_ArcCurve",
    "ON_PolylineCurve",
    "ON_PolyCurve",
    "ON_Point",
    "ON_PointCloud",
];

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
    /// Write the objects as one STEP file in the document's units, exactly. An object with an
    /// OCCT master writes the master. Plain openNURBS breps, extrusions and surfaces go through
    /// the exact conversion path: each face's own NURBS/revolution surface and trims are built
    /// in OCCT unchanged (an inexact NURBS form is refused), sharing the brep's own exact 3-D
    /// edge curves (OURS: only pcurves may be refitted, same-parameter within the document's tolerance; closed -> solid). Refused by name, writing nothing: a mesh-derived (faceted)
    /// object, a mesh, an object whose exact master is missing, and anything else (annotations,
    /// hatches, instances: not implemented yet). Curves export as a wire of one edge on their
    /// exact NURBS form, points as vertices. Nothing is ever faceted for STEP.
    pub fn export_step(&self, ids: &[Id], path: &Path) -> Result<()> {
        if ids.is_empty() {
            return Err(Error::new("refused: nothing to export"));
        }
        let unit = step_unit(self.units().0)?;
        let mut shapes: Vec<std::borrow::Cow<'_, [u8]>> = Vec::new();
        for id in ids {
            let o = self
                .object(*id)
                .ok_or_else(|| Error::new("no such object"))?;
            let tag = o.geometry.user_string(REPRESENTATION_KEY);
            if tag == Some(MESH_DERIVED) {
                return Err(Error::new(format!(
                    "refused: {} is mesh-derived (faceted); STEP export carries exact geometry only", label(o))));
            }
            if let Some(m) = o.master.as_ref() {
                shapes.push(std::borrow::Cow::Borrowed(m.bintools.as_ref()));
                continue;
            }
            if tag == Some(ANALYTIC_MASTER) {
                return Err(Error::new(format!(
                    "refused: {} names an exact OCCT master that is missing; its stand-in is not exported", label(o))));
            }
            match o.geometry.class.as_str() {
                "ON_Mesh" => {
                    return Err(Error::new(format!(
                        "refused: {} is a mesh; STEP export carries exact geometry only",
                        label(o)
                    )))
                }
                c if EXACT_CLASSES.contains(&c) => {
                    let exact = self.exact_shape(*id).map_err(|e| {
                        Error::new(format!(
                            "refused: {} has no exact STEP form: {}",
                            label(o),
                            e.message()
                        ))
                    })?;
                    shapes.push(std::borrow::Cow::Owned(exact));
                }
                c if CURVE_CLASSES.contains(&c) => {
                    let exact = crate::ffi::nhc(&self.geometry_archive(*id)?)
                        .and_then(|nhc| occt::exact_shape_from_nhc(&nhc))
                        .map_err(|e| {
                            Error::new(format!(
                                "refused: {} has no exact STEP form: {}",
                                label(o),
                                e.message()
                            ))
                        })?;
                    shapes.push(std::borrow::Cow::Owned(exact));
                }
                class => {
                    return Err(Error::new(format!(
                        "refused: STEP export of {} (a {class}) is not implemented yet",
                        label(o)
                    )))
                }
            }
        }
        let refs: Vec<&[u8]> = shapes.iter().map(|s| s.as_ref()).collect();
        let bytes = occt::step_export(&refs, unit)?;
        std::fs::write(path, bytes)
            .map_err(|e| Error::new(format!("cannot write {}: {e}", path.display())))
    }

    /// A plain openNURBS brep, extrusion or surface as an exact OCCT master: the faces' own
    /// surfaces and the brep's own 3-D edge curves, shared; closed -> an outward solid.
    /// Refused by name when any part has no exact form (never approximated).
    pub fn exact_master(&self, id: Id) -> Result<Master> {
        let o = self
            .object(id)
            .ok_or_else(|| Error::new("no such object"))?;
        if !EXACT_CLASSES.contains(&o.geometry.class.as_str()) {
            return Err(Error::new(format!(
                "refused: {} (a {}) has no exact brep form",
                label(o),
                o.geometry.class
            )));
        }
        Master::measure(self.exact_shape(id)?.into())
    }
    fn exact_shape(&self, id: Id) -> Result<Vec<u8>> {
        let nhf = crate::ffi::nhf_topology(&self.geometry_archive(id)?)?;
        occt::exact_shape_from_nhf2(&nhf, self.units().1)
    }

    /// A STEP file's items as exact masters (numbers in the document's units), each with its
    /// document form (exact openNURBS form when it builds, else the app's proxy), on `layer`.
    pub(crate) fn objects_from_step(&self, path: &Path, layer: Id) -> Result<Vec<Object>> {
        let unit = step_unit(self.units().0)?;
        let step = std::fs::read(path)
            .map_err(|e| Error::new(format!("cannot read {}: {e}", path.display())))?;
        let shapes = occt::step_import(&step, unit)?;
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
