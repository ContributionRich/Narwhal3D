// SPDX-License-Identifier: GPL-3.0-or-later
//! The document AUTHORITY: `narwhal_host_document` holds the exact objects that Save
//! writes, and its one Undo history. The host's own decoded [`crate::document::Document`]
//! is the DISPLAY CACHE, keyed by the same object ids. Every edit record is applied to
//! both, so Undo and Redo step both together.
//!
//! What host_document cannot build yet is refused by name, and the edit does not happen
//! (rule 4: never approximate). It has a NURBS curve builder and an exact transform.
//! It has no point, brep or mesh builder and no archive decoder. So:
//! * new curves (Line, Polyline, Circle, Arc, Rectangle, copies of curves) are stored
//!   exactly;
//! * Move of any object, including breps and meshes read from a file, uses
//!   `transformed_object` on the authority's own archive;
//! * new points, boxes, meshes and OCCT solids are refused while a document is
//!   authoritative.

use crate::document::{Geometry, Object};
use narwhal_host_document as hd;
use std::path::Path;

pub struct Authority {
    pub doc: hd::Document,
    /// A pure translation applied by the next record (Move): breps and meshes from a
    /// file are moved exactly in the authority, not re-encoded.
    pub pending_translation: Option<[f64; 3]>,
}

fn err(e: hd::Error) -> String {
    e.message().to_string()
}

/// A host curve as an exact openNURBS archive; anything else is refused by name.
pub fn encode(g: &Geometry) -> Result<std::sync::Arc<[u8]>, String> {
    match g {
        Geometry::Curve(c) => {
            let count = c.cvs.len() / 4;
            let cv: Vec<f64> = if c.rational {
                c.cvs.clone()
            } else {
                c.cvs.chunks(4).flat_map(|p| p[..3].to_vec()).collect()
            };
            hd::build::nurbs_curve(3, c.rational, c.order as i32, count as i32, &cv, &c.knots)
                .map_err(err)
        }
        other => Err(format!(
            "{}: the native document cannot store it yet (host_document has no point, brep \
             or mesh builder)",
            match other {
                Geometry::Point(_) => "a point",
                Geometry::Brep { .. } => "a brep",
                Geometry::Mesh { .. } => "a mesh",
                Geometry::Solid(_) => "an exact OCCT solid",
                Geometry::Curve(_) => unreachable!(),
            }
        )),
    }
}

impl Authority {
    /// A new empty authoritative document (default layer).
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            doc: hd::Document::new().map_err(err)?,
            pending_translation: None,
        })
    }

    /// Opens `path` as the authority, plus its display cache. Every displayed object
    /// must be an authority object (same ids).
    pub fn open(path: &Path) -> Result<(Self, crate::document::Document), String> {
        let doc = hd::Document::open_3dm(path).map_err(err)?;
        let shown = crate::document::open(path)?;
        if let Some(o) = shown
            .objects
            .iter()
            .find(|o| doc.object(hd::Id(o.id)).is_none())
        {
            return Err(format!(
                "Open: object {} is displayed but not in the document",
                o.id_string()
            ));
        }
        Ok((
            Self {
                doc,
                pending_translation: None,
            },
            shown,
        ))
    }

    fn layer(&self) -> Result<hd::Id, String> {
        self.doc
            .layers()
            .first()
            .map(|l| l.id)
            .ok_or_else(|| "the document has no layer".to_string())
    }

    /// Applies one edit record (objects out, objects in) as ONE authority transaction.
    /// An object that is both removed and added (same id) is a modification. Nothing
    /// changes on failure.
    pub fn apply(&mut self, removed: &[Object], added: &[Object]) -> Result<(), String> {
        let shift = self.pending_translation.take();
        let layer = self.layer()?;
        let mut objects = Vec::new();
        for o in added {
            let id = hd::Id(o.id);
            let mut object = match (self.doc.object(id), shift) {
                (Some(_), Some(v)) => {
                    let m = [
                        1.0, 0.0, 0.0, v[0], 0.0, 1.0, 0.0, v[1], 0.0, 0.0, 1.0, v[2], 0.0, 0.0,
                        0.0, 1.0,
                    ];
                    self.doc.transformed_object(id, &m).map_err(err)?
                }
                _ => self
                    .doc
                    .new_object(encode(&o.geometry)?, layer)
                    .map_err(err)?,
            };
            object.id = id;
            objects.push(object);
        }
        let mut t = self.doc.begin("Edit");
        for o in removed {
            if !added.iter().any(|a| a.id == o.id) {
                t.delete_object(hd::Id(o.id)).map_err(err)?;
            }
        }
        for object in objects {
            if t.document().object(object.id).is_some() {
                t.replace_object(object).map_err(err)?;
            } else {
                t.add_object(object).map_err(err)?;
            }
        }
        t.commit();
        Ok(())
    }

    pub fn save(&mut self, path: &Path) -> Result<(), String> {
        self.doc.save_3dm(path).map_err(err)
    }
}
