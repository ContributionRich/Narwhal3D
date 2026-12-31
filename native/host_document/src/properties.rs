// SPDX-License-Identifier: GPL-3.0-or-later
//! The Properties panel's object facts: the What report (type, degree, control points,
//! closed/periodic, extents, and whether the geometry is exact or a mesh). Edits are the
//! Transaction's `set_object_*` methods, one Undo record each.
use crate::{codec, ffi, Document, Error, Id, Result, REPRESENTATION_KEY};

/// The openNURBS facts of one object's geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct GeometryFacts {
    /// openNURBS class name.
    pub class: String,
    /// 1 curve, 2 surface, 3 brep, 4 extrusion, 5 mesh, 6 point, 7 point cloud, 8 block
    /// instance, 0 other.
    pub kind: u8,
    /// Degree (u, v) of the exact NURBS form; -1 where there is none (v for curves).
    pub degree: [i32; 2],
    /// Control-point count (u, v) of the exact NURBS form; -1 where there is none.
    pub control_points: [i32; 2],
    pub closed: [bool; 2],
    pub periodic: [bool; 2],
    /// Brep/extrusion faces, mesh faces.
    pub faces: u32,
    /// Brep/mesh vertices, points.
    pub vertices: u32,
    /// A closed solid (brep, extrusion, mesh).
    pub solid: bool,
    /// Bounding box: min xyz, max xyz.
    pub extents: [f64; 6],
    /// A curve's shape facts (rhino3dm IsCircle/IsArc/... as narwhal3d reads them).
    pub curve: Option<CurveFacts>,
    /// An extrusion's caps, outer profile and path.
    pub extrusion: Option<ExtrusionFacts>,
}

/// rhino3dm's curve shape tests (ON_ZERO_TOLERANCE) and TryGetArc/Circle(1e-9).
#[derive(Clone, Debug, PartialEq)]
pub struct CurveFacts {
    pub circle: bool,
    pub arc: bool,
    pub ellipse: bool,
    pub linear: bool,
    pub polyline: bool,
    pub rational: bool,
    /// Center and radius of the circle or arc (radius < 0 when none).
    pub center: [f64; 3],
    pub radius: f64,
    /// ON_PolylineCurve point count, ON_PolyCurve segment count (-1 when another class).
    pub polyline_points: i32,
    pub segments: i32,
}

/// ON_Extrusion facts (bridge._extrusion_rows).
#[derive(Clone, Debug, PartialEq)]
pub struct ExtrusionFacts {
    pub capped_top: bool,
    pub capped_bottom: bool,
    pub profiles: i32,
    /// The outer profile's openNURBS class, closed flag and polycurve segment count.
    pub profile_class: String,
    pub profile_closed: bool,
    pub profile_segments: i32,
    pub path: [f64; 6],
}

/// What the geometry is, as the panel says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Representation {
    /// An exact OCCT master (the stand-in only draws).
    ExactMaster,
    /// Exact openNURBS geometry (curves, surfaces, breps, points).
    Exact,
    /// A mesh object (the reference application's mesh commands).
    Mesh,
    /// Faceted geometry derived from a mesh: never exact.
    MeshDerived,
    /// A stand-in whose exact master is missing: not the geometry.
    MissingMaster,
    /// A block instance (its definition's members carry their own representation).
    Instance,
    /// An annotation or other non-geometric object.
    Other,
}

/// The What report of one object.
#[derive(Clone, Debug, PartialEq)]
pub struct WhatReport {
    pub id: Id,
    /// A readable type name ("curve", "polysurface", "mesh", ...).
    pub type_name: &'static str,
    pub facts: GeometryFacts,
    pub representation: Representation,
}

impl Document {
    /// Classify the exact master afresh; never count the display proxy faces.
    pub fn exact_solid_summary(&self, id: Id) -> Result<String> {
        let object = self
            .object(id)
            .ok_or_else(|| Error::new("no such object"))?;
        if object.master.is_none()
            && matches!(
                object.geometry.user_string(REPRESENTATION_KEY),
                Some(crate::ANALYTIC_MASTER | crate::MESH_DERIVED)
            )
        {
            return Err(Error::new(
                "exact summary unavailable for a missing master or faceted legacy geometry",
            ));
        }
        let bytes = self.exact_shape_of(id)?;
        let summary = crate::occt::summary(&bytes)?;
        let faces = summary
            .get("face_types")
            .and_then(|v| v.as_object())
            .ok_or_else(|| Error::new("missing exact face classification"))?;
        let mut rows: Vec<_> = faces
            .iter()
            .map(|(name, count)| {
                let label = match name.as_str() {
                    "PLANE" => "Plane".into(),
                    "CYLINDER" => "Cylinder".into(),
                    "CONE" => "Cone".into(),
                    "SPHERE" => "Sphere".into(),
                    "TORUS" => "Torus".into(),
                    _ => name.clone(),
                };
                (label, count.as_u64().unwrap_or(0))
            })
            .collect();
        rows.sort_by_key(|(name, _)| (name != "Plane", name.clone()));
        let count: u64 = rows.iter().map(|(_, n)| n).sum();
        let types = rows
            .into_iter()
            .map(|(name, n)| format!("{name} {n}"))
            .collect::<Vec<_>>()
            .join(", ");
        let closed = summary
            .get("airtight")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        Ok(format!(
            "{count} faces: {types}, {}",
            if closed { "closed" } else { "open" }
        ))
    }
    /// The What report of an object.
    pub fn what(&self, id: Id) -> Result<WhatReport> {
        let o = self
            .object(id)
            .ok_or_else(|| Error::new("no such object"))?;
        let mut facts = codec::parse_what(&ffi::geometry_what(&self.geometry_archive(id)?)?)?;
        let tag = o.geometry.user_string(REPRESENTATION_KEY);
        let representation = if o.master.is_some() {
            Representation::ExactMaster
        } else if tag == Some(crate::MESH_DERIVED) {
            Representation::MeshDerived
        } else if tag == Some(crate::ANALYTIC_MASTER) {
            Representation::MissingMaster
        } else {
            match facts.kind {
                1..=4 | 6 | 7 => Representation::Exact,
                5 => Representation::Mesh,
                8 => Representation::Instance,
                _ => Representation::Other,
            }
        };
        if let Some(m) = o.master.as_ref() {
            // the master is the geometry: its extents, not the stand-in's
            if let Some(b) = m.summary.get("bounds").and_then(|b| b.as_array()) {
                if b.len() == 6 {
                    for (k, v) in b.iter().enumerate() {
                        facts.extents[k] = v.as_f64().unwrap_or(facts.extents[k]);
                    }
                }
            }
        }
        // Clipping planes and lights are not geometry: named as what they are.
        let special = match o.geometry.class.as_str() {
            "ON_ClippingPlaneSurface" => Some("clipping plane"),
            "ON_Light" => Some(self.light(id).map_or("light", |l| l.kind_name())),
            _ => None,
        };
        let representation = if special.is_some() {
            Representation::Other
        } else {
            representation
        };
        let type_name = match facts.kind {
            _ if special.is_some() => special.unwrap_or_default(),
            1 if o.geometry.class == "ON_PolyCurve" => {
                if facts.closed[0] {
                    "closed polycurve"
                } else {
                    "polycurve"
                }
            }
            1 => {
                if facts.closed[0] {
                    "closed curve"
                } else {
                    "curve"
                }
            }
            2 => "surface",
            3 if facts.faces == 1 => "surface",
            3 => {
                if facts.solid {
                    "closed polysurface"
                } else {
                    "polysurface"
                }
            }
            4 => {
                if facts.solid {
                    "closed extrusion"
                } else {
                    "extrusion"
                }
            }
            5 => {
                if facts.closed[0] {
                    "closed mesh"
                } else {
                    "mesh"
                }
            }
            6 => "point",
            7 => "point cloud",
            8 => "block instance",
            _ => "other",
        };
        Ok(WhatReport {
            id,
            type_name,
            facts,
            representation,
        })
    }
}
