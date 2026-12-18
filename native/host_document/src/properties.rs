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
        let type_name = match facts.kind {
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
