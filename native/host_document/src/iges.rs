// SPDX-License-Identifier: GPL-3.0-or-later
//! Native IGES export (#969): exact masters and exact openNURBS geometry through
//! geometry_core's IGES writer. Native IGES import (#970): solids and surfaces as exact
//! masters, curves and points as openNURBS objects, through its IGES reader.
use crate::io::{label, unit_name, write_replacing, CURVE_CLASSES, EXACT_CLASSES, MESH_DERIVED};
use crate::{
    occt, step_unit, Document, Error, Id, Layer, Master, Object, Result, Transaction,
    ANALYTIC_MASTER, REPRESENTATION_KEY, UNITS_MILLIMETERS,
};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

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

/// Reads the IGES file at a path, lengths in units of so many millimetres (0: the unit of the
/// file), as geometry_core's packed record: [`crate::iges_read`], or the same call made in a
/// worker process, which contains a fault of OCCT on a damaged file.
pub type IgesReader<'a> = &'a dyn Fn(&Path, f64) -> std::result::Result<Vec<u8>, String>;

/// How an IGES import names layers and treats the document's units.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IgesImportOptions {
    /// Layers named "Name [15]" instead of "Name" (OURS: "Level 15" for a level without a name).
    pub append_level: bool,
    /// Open: the document takes the unit and the tolerance of the file. Otherwise both stay
    /// and the geometry is scaled to the document's unit.
    pub open: bool,
}

/// OURS: the tolerance taken from a file, in units of `unit_mm` millimetres: at least 1e-6
/// units and at most 0.1 mm (or that least value). 0.001 mm for a file without one.
fn sane_tolerance(resolution: f64, unit_mm: f64) -> f64 {
    let given = if resolution.is_finite() && resolution > 0.0 {
        resolution
    } else {
        0.001 / unit_mm
    };
    given.min(0.1 / unit_mm).max(1e-6)
}

/// "a, b, c and 4 more".
fn listed(items: &[String]) -> String {
    const SHOWN: usize = 8;
    let shown = items[..items.len().min(SHOWN)].join(", ");
    match items.len().saturating_sub(SHOWN) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// geometry_core's curve records, one per segment head to tail, as one openNURBS curve; as
/// one curve each when their ends do not meet closely enough for a polycurve.
fn curves(bytes: &[u8]) -> Result<Vec<Arc<[u8]>>> {
    let bad = || Error::new("malformed curve");
    let records: Vec<Value> = serde_json::from_slice(bytes).map_err(|_| bad())?;
    let numbers = |v: &Value| -> Option<Vec<f64>> {
        v.as_array()?
            .iter()
            .map(Value::as_f64)
            .collect::<Option<_>>()
    };
    let segments = records
        .iter()
        .map(|r| {
            let degree = r["degree"].as_i64().ok_or_else(bad)? as i32;
            let weights = numbers(&r["weights"]).ok_or_else(bad)?;
            let knots = numbers(&r["knots"]).ok_or_else(bad)?;
            let poles = r["poles"].as_array().ok_or_else(bad)?;
            let rational = weights.iter().any(|w| *w != weights[0]);
            let mut cv = Vec::with_capacity(4 * poles.len());
            for (p, w) in poles.iter().zip(&weights) {
                let p = numbers(p).filter(|p| p.len() == 3).ok_or_else(bad)?;
                if rational {
                    cv.extend(p.iter().map(|c| c * w));
                    cv.push(*w);
                } else {
                    cv.extend(p);
                }
            }
            let count = poles.len() as i32;
            crate::build::nurbs_curve(3, rational, degree + 1, count, &cv, &knots)
        })
        .collect::<Result<Vec<_>>>()?;
    let refs: Vec<&[u8]> = segments.iter().map(|s| s.as_ref()).collect();
    Ok(match crate::build::poly_curve(&refs) {
        Ok(joined) => vec![joined],
        Err(_) => segments,
    })
}

impl Document {
    /// Millimetres in one unit of the document.
    fn unit_mm(&self) -> Result<f64> {
        match self.custom_unit_scale()? {
            Some(meters) => crate::custom_unit_mm(meters),
            None => {
                step_unit(self.units().0).map_err(|_| {
                    Error::new("refused: the document has no unit to scale the IGES file to")
                })?;
                Self::unit_scale(self.units().0, UNITS_MILLIMETERS)
            }
        }
    }

    /// The IGES file at `path` as a document of its own in this document's units, for Insert.
    pub fn iges_document(&self, path: &Path, read: IgesReader) -> Result<Document> {
        let mut other = Document::new()?;
        let layer = other.current_layer();
        let mut t = other.begin("Import");
        let (units, tolerance) = self.units();
        t.set_unit_system(units, false, self.custom_unit_scale()?, None)?;
        t.set_tolerance(tolerance)?;
        t.import_iges(path, layer, &IgesImportOptions::default(), read)?;
        t.commit();
        Ok(other)
    }

    fn iges_objects(&self, kind: &str, bytes: &[u8], layer: Id) -> Result<Vec<Object>> {
        let one = match kind {
            "curves" => {
                return curves(bytes)?
                    .into_iter()
                    .map(|c| self.new_object(c, layer))
                    .collect()
            }
            "points" => {
                let p: [f64; 3] =
                    serde_json::from_slice(bytes).map_err(|_| Error::new("malformed point"))?;
                self.new_object(crate::ffi::build_point(&p)?.into(), layer)
            }
            _ => self.object_from_master(Master::measure(bytes.into())?, layer, None),
        };
        Ok(vec![one?])
    }
}

impl Transaction<'_> {
    /// Import an IGES file as exact geometry: solids and surfaces as OCCT masters without a
    /// recipe, curves and points as openNURBS objects. An entity on a level goes on the layer
    /// named after it (found or made), others on `layer`. What is invalid, has no exact form or
    /// is not read is left out and named in the message; a file with nothing usable is an error.
    pub fn import_iges(
        &mut self,
        path: &Path,
        layer: Id,
        options: &IgesImportOptions,
        read: IgesReader,
    ) -> Result<(Vec<Id>, String)> {
        let name = crate::dxf_import::basename(path);
        let wanted = if options.open {
            0.0
        } else {
            self.document().unit_mm()?
        };
        let (header, pieces) = read(path, wanted)
            .and_then(|packed| occt::iges_unpack(&packed))
            .map_err(|detail| {
                let v: Value = serde_json::from_str(&detail).unwrap_or(Value::Null);
                let reason = v["reason"].as_str().unwrap_or(&detail);
                Error::new(format!("refused: {name}: {reason}"))
            })?;
        let bad = || Error::new("IGES import: malformed result");
        let file_unit = (1..=10)
            .find(|u| step_unit(*u).ok() == header["file_unit"].as_str())
            .ok_or_else(bad)?;
        let mut about = format!("IGES, {}", unit_name(file_unit));
        if options.open {
            let unit_mm = header["unit_mm"].as_f64().ok_or_else(bad)?;
            let resolution = header["resolution"].as_f64().unwrap_or(0.0);
            let tolerance = sane_tolerance(resolution, unit_mm);
            self.set_document_settings(Some(file_unit), false, Some(tolerance), None, None)?;
            about += &format!(", tolerance {tolerance}");
        } else if file_unit != self.document().units().0 {
            let unit = match self.document().units().0 {
                crate::CUSTOM_UNITS => "custom units",
                unit => unit_name(unit),
            };
            about += &format!(" scaled to {unit}");
        }

        let rows = |key: &str| header[key].as_array().ok_or_else(bad);
        let names: HashMap<i64, &str> = rows("levels")?
            .iter()
            .filter_map(|l| Some((l[0].as_i64()?, l[1].as_str()?)))
            .filter(|(_, name)| !name.is_empty())
            .collect();
        let mut layers: HashMap<i64, Id> = HashMap::from([(0, layer)]);
        let entity = |kind: &Value, de: &Value| format!("type {kind} at D{de}");
        let mut lost: Vec<String> = rows("failed")?
            .iter()
            .map(|f| format!("{} (not transferred exactly)", entity(&f[0], &f[1])))
            .collect();
        let mut ids = Vec::new();
        for (row, bytes) in rows("pieces")?.iter().zip(&pieces) {
            let kind = row[0].as_str().ok_or_else(bad)?;
            let objects = match self.document().iges_objects(kind, bytes, layer) {
                Ok(objects) => objects,
                Err(e) => {
                    let part = kind.trim_end_matches('s');
                    let entity = entity(&row[3], &row[4]);
                    lost.push(format!("{part} of {entity} ({})", e.message()));
                    continue;
                }
            };
            let level = row[2].as_i64().ok_or_else(bad)?;
            let target = match layers.get(&level) {
                Some(id) => *id,
                None => {
                    let id = self.iges_layer(level, names.get(&level).copied(), options)?;
                    layers.insert(level, id);
                    id
                }
            };
            for mut object in objects {
                object.attributes.layer = target;
                ids.push(self.add_object(object)?);
            }
        }

        let mut notes = String::new();
        if !lost.is_empty() {
            notes += &format!(". NOT imported: {}", listed(&lost));
        }
        let left_out: Vec<String> = rows("left_out")?
            .iter()
            .map(|t| format!("{} of type {}", t[1], t[0]))
            .collect();
        if !left_out.is_empty() {
            notes += &format!(
                ". NOT read (annotation, finite elements, CSG): {}",
                listed(&left_out)
            );
        }
        let scale = header["model_scale"].as_f64().unwrap_or(1.0);
        if scale != 1.0 && scale != 0.0 {
            notes += &format!(". The drawing scale {scale} in the file is not applied");
        }
        if ids.is_empty() {
            return Err(Error::new(format!(
                "nothing in {name} could be imported{notes}"
            )));
        }
        let message = format!(
            "Imported {} object(s) from {name} ({about}){notes}",
            ids.len()
        );
        Ok((ids, message))
    }

    /// The layer of an IGES level, matched by name as other imports match theirs.
    fn iges_layer(
        &mut self,
        level: i64,
        name: Option<&str>,
        options: &IgesImportOptions,
    ) -> Result<Id> {
        let mut name = name.map_or_else(|| format!("Level {level}"), str::to_string);
        if options.append_level {
            name += &format!(" [{level}]");
        }
        if let Some(l) = self.document().layers().iter().find(|l| l.name == name) {
            return Ok(l.id);
        }
        self.add_layer(Layer {
            id: Id::new_random(),
            name,
            parent: Id::NIL,
            color: [0, 0, 0, 255],
            visible: true,
            locked: false,
            plot_color: None,
            plot_weight: 0.0,
        })
    }
}
