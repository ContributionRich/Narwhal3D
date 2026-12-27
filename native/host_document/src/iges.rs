// SPDX-License-Identifier: GPL-3.0-or-later
//! Native IGES export (#969): exact masters and exact openNURBS geometry through
//! geometry_core's IGES writer.
use crate::io::{label, unit_name, write_replacing, CURVE_CLASSES, EXACT_CLASSES, MESH_DERIVED};
use crate::{occt, step_unit, Document, Error, Id, Result, ANALYTIC_MASTER, REPRESENTATION_KEY};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::path::Path;

/// What an IGES export writes. The defaults put no name in the file.
#[derive(Clone, Debug, PartialEq)]
pub struct IgesOptions {
    /// Solids as manifold solids (entity 186); otherwise every face as a trimmed surface.
    pub solids: bool,
    /// ON unit system of the file; `None`: the document's.
    pub units: Option<u32>,
    /// Model units; `None`: the document's absolute tolerance.
    pub tolerance: Option<f64>,
    pub author: String,
    pub organization: String,
    /// Each object's own colour instead of its layer's.
    pub object_colors: bool,
    /// Refuse an object that needs a spline above this degree.
    pub max_degree: Option<u32>,
    pub crlf: bool,
}

impl Default for IgesOptions {
    fn default() -> Self {
        Self {
            solids: true,
            units: None,
            tolerance: None,
            author: String::new(),
            organization: String::new(),
            object_colors: true,
            max_degree: None,
            crlf: false,
        }
    }
}

enum Content<'a> {
    Exact(Cow<'a, [u8]>),
    Skipped(&'static str),
}

impl Document {
    /// Write `ids` as one IGES file and return the message. Exact geometry only: meshes,
    /// mesh-derived objects and kinds without an IGES form here (annotations, hatches,
    /// instances) are left out and named. An object whose exact form is missing or cannot be
    /// written without approximation refuses the whole export, nothing written.
    pub fn export_iges(&self, ids: &[Id], path: &Path, options: &IgesOptions) -> Result<String> {
        let (model, tolerance) = self.units();
        let file = options.units.unwrap_or(model);
        let unit = |u: u32| {
            step_unit(u).map_err(|_| Error::new(format!("refused: IGES has no unit system {u}")))
        };
        let (model_unit, file_unit) = (unit(model)?, unit(file)?);
        let mut written = Vec::new();
        let mut shapes = Vec::new();
        let mut colors = Vec::new();
        let mut skipped = Vec::new();
        for &id in ids {
            let o = self
                .object(id)
                .ok_or_else(|| Error::new("no such object"))?;
            match self.iges_content(id)? {
                Content::Skipped(why) => skipped.push(format!("{} ({why})", label(o))),
                Content::Exact(shape) => {
                    let color = if options.object_colors {
                        self.object_color(id, None)?
                    } else {
                        self.layer(o.attributes.layer)
                            .ok_or_else(|| Error::new("the object's layer is missing"))?
                            .color
                    };
                    colors.push(json!(color[..3]));
                    written.push(id);
                    shapes.push(shape);
                }
            }
        }
        let left_out = if skipped.is_empty() {
            String::new()
        } else {
            format!(
                ". NOT written (IGES export carries exact geometry only): {}",
                skipped.join(", ")
            )
        };
        if shapes.is_empty() {
            return Err(Error::new(format!("refused: nothing to export{left_out}")));
        }
        // The name alone, never the folder; IGES text is 7-bit.
        let file_name: String = path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default()
            .chars()
            .map(|c| if (' '..='~').contains(&c) { c } else { '_' })
            .take(120)
            .collect();
        let settings = json!({
            "version": 1,
            "type": if options.solids { "solids" } else { "surfaces" },
            "model_unit": model_unit,
            "file_unit": file_unit,
            "resolution": options.tolerance.unwrap_or(tolerance),
            "author": options.author,
            "organization": options.organization,
            "file_name": file_name,
            "notes": ["Exported from Narwhal3D"],
            "colors": colors,
            "max_degree": options.max_degree,
            "line_ending": if options.crlf { "crlf" } else { "lf" },
        });
        let refs: Vec<&[u8]> = shapes.iter().map(|s| s.as_ref()).collect();
        let bytes = occt::iges_export(&refs, &settings.to_string()).map_err(|detail| {
            let v: Value = serde_json::from_str(&detail).unwrap_or(Value::Null);
            let reason = v["reason"].as_str().unwrap_or(&detail);
            let object = (v["object"].as_u64())
                .and_then(|i| written.get(i as usize))
                .and_then(|id| self.object(*id));
            Error::new(match object {
                Some(o) => format!("refused: {}: {reason}", label(o)),
                None => format!("refused: {reason}"),
            })
        })?;
        write_replacing(path, &bytes)?;
        Ok(format!(
            "Exported {} object(s) to {} (IGES, {}, {}){left_out}",
            shapes.len(),
            path.display(),
            if options.solids { "solids" } else { "surfaces" },
            unit_name(file),
        ))
    }

    fn iges_content(&self, id: Id) -> Result<Content<'_>> {
        let o = self
            .object(id)
            .ok_or_else(|| Error::new("no such object"))?;
        let tag = o.geometry.user_string(REPRESENTATION_KEY);
        if tag == Some(MESH_DERIVED) {
            return Ok(Content::Skipped("mesh-derived"));
        }
        if let Some(m) = &o.master {
            return Ok(Content::Exact(Cow::Borrowed(m.bintools.as_ref())));
        }
        if tag == Some(ANALYTIC_MASTER) {
            return Err(Error::new(format!(
                "refused: {} names an exact OCCT master that is missing; its stand-in is not exported",
                label(o)
            )));
        }
        let exact = match o.geometry.class.as_str() {
            "ON_Mesh" => return Ok(Content::Skipped("mesh")),
            c if EXACT_CLASSES.contains(&c) => self.exact_shape(id),
            c if CURVE_CLASSES.contains(&c) => crate::ffi::nhc(&self.geometry_archive(id)?)
                .and_then(|nhc| occt::exact_shape_from_nhc(&nhc)),
            _ => return Ok(Content::Skipped("not implemented yet")),
        };
        exact.map(|s| Content::Exact(Cow::Owned(s))).map_err(|e| {
            Error::new(format!(
                "refused: {} has no exact IGES form: {}",
                label(o),
                e.message()
            ))
        })
    }
}
