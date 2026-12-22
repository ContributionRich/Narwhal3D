// SPDX-License-Identifier: GPL-3.0-or-later
//! SVG and PDF / AI Import parity with the app (import_commands._read_svg, _read_pdf_ai and
//! _plan_imported): pure_core plans the file (svg_import / pdf_import, the plans the app's
//! ctypes glue unpacks) and each planned item becomes the curve the app builds through
//! rhino3dm -- a line curve, a polyline curve, a degree-3 NURBS whose spans ARE the cubic
//! Beziers, or the exact rational conic (cpp/display.inc `nhd_build_dxf_curve` kinds 3-5).
use crate::dxf_import::{on_unit_name, Failure, Imported, ImportedItem};
use crate::{ffi, Document, Result};
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::pdf_import::{plan_pdf, PdfImportError};
use narwhal_pure_core::svg_import::{
    plan_svg_exact, BaseNameId, PlanGeometry, SvgImportError, SvgImportPlan,
};
use std::path::Path;

fn base(b: BaseNameId) -> &'static str {
    match b {
        BaseNameId::Curve => "Curve",
        BaseNameId::Circle => "Circle",
        BaseNameId::Ellipse => "Ellipse",
        BaseNameId::Rectangle => "Rectangle",
        BaseNameId::Line => "Line",
        BaseNameId::Polyline => "Polyline",
    }
}

fn curve(kind: i32, v: &[f64]) -> std::result::Result<std::sync::Arc<[u8]>, Failure> {
    ffi::build_dxf_curve(kind, v)
        .map(Into::into)
        .map_err(|e| Failure::Other(e.message().to_string()))
}

/// import_commands._plan_imported.
fn from_plan(plan: &SvgImportPlan) -> std::result::Result<Imported, Failure> {
    let mut out = Imported {
        layers: plan
            .layers
            .iter()
            .map(|(n, (r, g, b))| (n.clone(), [*r, *g, *b]))
            .collect(),
        ..Imported::default()
    };
    for item in &plan.items {
        let geometry = match &item.geom {
            PlanGeometry::Line([x0, y0, x1, y1]) => curve(4, &[*x0, *y0, 0.0, *x1, *y1, 0.0])?,
            PlanGeometry::Polyline(pts) => {
                let v: Vec<f64> = pts.iter().flat_map(|&(x, y)| [x, y, 0.0]).collect();
                curve(3, &v)?
            }
            PlanGeometry::CubicBezier { ctrl, .. } => {
                let spans = (ctrl.len().saturating_sub(1)) / 3;
                let cv: Vec<f64> = ctrl.iter().flat_map(|&(x, y)| [x, y, 0.0]).collect();
                let knots: Vec<f64> = (0..=spans).flat_map(|i| [i as f64; 3]).collect();
                ffi::nurbs_curve(3, false, 4, ctrl.len() as i32, &cv, &knots)
                    .map(Into::into)
                    .map_err(|e| Failure::Other(e.message().to_string()))?
            }
            PlanGeometry::RationalCubic { ctrl, weights, .. } => {
                // Exact SVG path arcs: homogeneous openNURBS poles, one degree-3
                // rational Bezier span per arc step / segment.
                let spans = (ctrl.len().saturating_sub(1)) / 3;
                let cv: Vec<f64> = ctrl
                    .iter()
                    .zip(weights)
                    .flat_map(|(&(x, y), &w)| [x * w, y * w, 0.0, w])
                    .collect();
                let knots: Vec<f64> = (0..=spans).flat_map(|i| [i as f64; 3]).collect();
                ffi::nurbs_curve(3, true, 4, ctrl.len() as i32, &cv, &knots)
                    .map(Into::into)
                    .map_err(|e| Failure::Other(e.message().to_string()))?
            }
            PlanGeometry::Conic(cv) => {
                let v: Vec<f64> = cv.iter().flat_map(|&(x, y, w)| [x, y, w]).collect();
                curve(5, &v)?
            }
        };
        let layer = usize::try_from(item.layer_index)
            .ok()
            .and_then(|i| plan.layers.get(i))
            .map(|(n, _)| n.clone());
        out.items.push(ImportedItem {
            geometry,
            base: base(item.base_name),
            layer,
        });
    }
    out.notes.push(if plan.has_explicit_unit_scale {
        format!(
            "user unit = {} mm (width {}{} / viewBox {})",
            py_format_g(plan.user_unit_mm),
            py_format_g(plan.width_val),
            plan.width_unit,
            py_format_g(plan.vb_width)
        )
    } else {
        "user unit = 1 px = 1/96 in".into()
    });
    if plan.arcs != 0 {
        out.notes.push(format!(
            "{} path(s) with elliptical arcs came in as exact rational curves",
            plan.arcs
        ));
    }
    if plan.skipped != 0 {
        out.notes.push(format!(
            "NOT imported: {} text/image/unresolved-use element(s)",
            plan.skipped
        ));
    }
    if plan.clipped != 0 {
        out.notes.push(format!(
            "WARNING: {} clipped group/path(s); clip boundaries are not applied, so geometry \
             outside a complex clip may remain",
            plan.clipped
        ));
    }
    Ok(out)
}

/// `UNIT_SCALE_MM[model unit]`: a KeyError (worded as the app words it) for unscaled units.
fn model_unit_mm(doc: &Document) -> std::result::Result<f64, Failure> {
    let name = on_unit_name(doc.units().0);
    narwhal_pure_core::numparse::unit_system_mm(name)
        .ok_or_else(|| Failure::Other(format!("'{name}'")))
}

fn read(path: &Path) -> std::result::Result<Vec<u8>, Failure> {
    std::fs::read(path)
        .map_err(|e| Failure::Other(format!("[Errno {}] {e}", e.raw_os_error().unwrap_or(0))))
}

impl Document {
    /// Read an SVG as the app's Import reads it (native_svg_import.plan_svg_bytes).
    pub fn read_svg(&self, path: &Path) -> Result<Imported> {
        (|| -> std::result::Result<Imported, Failure> {
            let raw = read(path)?;
            let mm = model_unit_mm(self)?;
            if raw.len() > 32 * 1024 * 1024 {
                return Err(Failure::Value("SVG input exceeds 32 MiB size limit".into()));
            }
            let plan = plan_svg_exact(&raw, mm, (0.0, 0.0)).map_err(|e| {
                Failure::Value(
                    match e {
                        SvgImportError::Input => {
                            "SVG input invalid UTF-8, oversized, or invalid scale"
                        }
                        SvgImportError::Xml => "Malformed SVG XML document",
                        SvgImportError::Parse => "Malformed SVG numeric attribute or path data",
                        SvgImportError::Limit => "SVG document exceeds import resource limits",
                    }
                    .into(),
                )
            })?;
            from_plan(&plan)
        })()
        .map_err(|f| f.into_error(path))
    }

    /// Read a PDF or PDF-compatible AI as the app's Import reads it (_read_pdf_ai).
    pub fn read_pdf_ai(&self, path: &Path) -> Result<Imported> {
        (|| -> std::result::Result<Imported, Failure> {
            let raw = read(path)?;
            let mm = model_unit_mm(self)?;
            let plan = plan_pdf(&raw, mm, (0.0, 0.0)).map_err(|e| {
                Failure::Value(
                    match e {
                        PdfImportError::Input => "invalid model unit scale or offset",
                        PdfImportError::NotPdf => "the file does not contain a PDF document",
                        PdfImportError::Encrypted => "encrypted PDF files are not supported",
                        PdfImportError::Malformed(_) => {
                            "the PDF file structure is damaged and could not be read"
                        }
                        PdfImportError::Limit => "the PDF exceeds the import resource limits",
                        PdfImportError::NoPages => "the PDF has no readable pages",
                        PdfImportError::Unsupported(_) => {
                            "the PDF uses a stream encoding that is not supported yet"
                        }
                        PdfImportError::LegacyPostScript => {
                            "legacy PostScript Illustrator files are not supported yet"
                        }
                    }
                    .into(),
                )
            })?;
            let mut out = from_plan(&plan.plan)?;
            let ai = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("ai"));
            if ai {
                out.notes
                    .push("PDF-compatible AI imported with PDF options".into());
            }
            out.notes.push(
                "text objects were not imported; text converted to curves/outlines is imported"
                    .into(),
            );
            out.notes.push(
                "PDF fills import as their boundary paths; hatch fills are not implemented".into(),
            );
            out.notes
                .push("PDF layer hierarchy and bitmap Pictures are not implemented".into());
            if plan.page_count > 1 {
                out.notes.push(format!(
                    "all {} pages imported vertically (page-selection dialog not implemented)",
                    plan.page_count
                ));
            }
            Ok(out)
        })()
        .map_err(|f| f.into_error(path))
    }
}

/// Exact polynomial-Bezier export subset, shared with the native CDR adapter.
/// OURS: A4 paper in millimetres, model origin at lower-left, scale 1:1.
/// No projection, fitting, rational-to-polynomial approximation or viewport mesh.
pub(crate) fn exact_vector_paths(
    doc: &Document,
    ids: &[crate::Id],
) -> Result<narwhal_pure_core::vector_export::ExactCubicPaths> {
    use crate::{display::DisplayGeometry, Error};
    let mm = model_unit_mm(doc)
        .map_err(|_| Error::new("vector exact export: unsupported document units"))?;
    let mut out = narwhal_pure_core::vector_export::ExactCubicPaths {
        beziers: Vec::new(),
        counts: Vec::new(),
        closed: Vec::new(),
        rgb: Vec::new(),
        widths: Vec::new(),
        layers: Vec::new(),
        layer_lengths: Vec::new(),
        page_mm: [210.0, 297.0],
    };
    for &id in ids {
        let object = doc
            .object(id)
            .ok_or_else(|| Error::new("vector exact export: no such object"))?;
        let refused = |why: &str| {
            Error::new(format!(
                "vector exact export: object {}: {why}",
                id.to_uuid_string()
            ))
        };
        let DisplayGeometry::Curve(c) = crate::display::decode(&doc.geometry_archive(id)?)? else {
            return Err(refused("unsupported non-curve"));
        };
        let degree = c.order.saturating_sub(1);
        if !(1..=3).contains(&degree) {
            return Err(refused(
                "unsupported degree (only polynomial degree 1-3 Bezier spans are implemented)",
            ));
        }
        let Some(first) = c.cvs.chunks_exact(4).next() else {
            return Err(refused("empty curve"));
        };
        let w = first[3];
        if !w.is_finite() || w <= 0.0 || c.cvs.chunks_exact(4).any(|p| p[3] != w) {
            return Err(refused(
                "unsupported rational curve; no fitting is performed",
            ));
        }
        let points: Vec<[f64; 2]> = c
            .cvs
            .chunks_exact(4)
            .map(|p| [p[0] / w * mm, p[1] / w * mm])
            .collect();
        if c.cvs
            .chunks_exact(4)
            .any(|p| p[2] != 0.0 || p.iter().any(|v| !v.is_finite()))
            || points.iter().flatten().any(|v| !v.is_finite())
        {
            return Err(refused("unsupported non-World-XY or nonfinite curve"));
        }
        if points.len() < degree + 1 || !(points.len() - 1).is_multiple_of(degree) {
            return Err(refused("unsupported non-Bezier NURBS knot structure"));
        }
        let spans = (points.len() - 1) / degree;
        // A clamped piecewise Bezier curve has each unique knot repeated degree
        // times in openNURBS convention, with exactly spans+1 increasing values.
        if c.knots.len() != (spans + 1) * degree {
            return Err(refused("unsupported non-Bezier NURBS knot structure"));
        }
        let mut previous = None;
        for group in c.knots.chunks_exact(degree) {
            let v = group[0];
            if !v.is_finite() || group.iter().any(|k| *k != v) || previous.is_some_and(|p| v <= p) {
                return Err(refused("unsupported non-Bezier NURBS knot structure"));
            }
            previous = Some(v);
        }
        for span in 0..spans {
            let p = &points[span * degree..=span * degree + degree];
            // Exact polynomial degree elevation; never a sampled fit.
            let (a, b) = match degree {
                1 => (
                    [
                        p[0][0] + (p[1][0] - p[0][0]) / 3.0,
                        p[0][1] + (p[1][1] - p[0][1]) / 3.0,
                    ],
                    [
                        p[1][0] - (p[1][0] - p[0][0]) / 3.0,
                        p[1][1] - (p[1][1] - p[0][1]) / 3.0,
                    ],
                ),
                2 => (
                    [
                        (p[0][0] + 2.0 * p[1][0]) / 3.0,
                        (p[0][1] + 2.0 * p[1][1]) / 3.0,
                    ],
                    [
                        (2.0 * p[1][0] + p[2][0]) / 3.0,
                        (2.0 * p[1][1] + p[2][1]) / 3.0,
                    ],
                ),
                _ => (p[1], p[2]),
            };
            for q in [p[0], a, b, p[degree]] {
                out.beziers.extend_from_slice(&q);
            }
        }
        out.counts.push(spans as i64);
        out.closed.push(i32::from(points.first() == points.last()));
        let rgb = doc.object_color(id, None)?;
        out.rgb
            .extend(rgb[..3].iter().map(|v| f64::from(*v) / 255.0));
        let layer = doc
            .layer(object.attributes.layer)
            .ok_or_else(|| refused("missing layer"))?;
        out.layers.extend_from_slice(layer.name.as_bytes());
        out.layer_lengths.push(layer.name.len() as i64);
        out.widths.push(if layer.plot_weight > 0.0 {
            layer.plot_weight
        } else {
            0.1
        });
    }
    if out.counts.is_empty() {
        return Err(Error::new("vector exact export: no curves selected"));
    }
    Ok(out)
}

impl Document {
    /// Export the exactly representable polynomial Bezier subset to SVG or PDF/AI.
    /// General rational curves and non-Bezier knot structures refuse by name.
    pub fn export_vector_exact(&self, ids: &[crate::Id], path: &Path) -> Result<String> {
        use crate::Error;
        let extension = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !["svg", "pdf", "ai"].contains(&extension.as_str()) {
            return Err(Error::new("vector exact export: unsupported format"));
        }
        let paths = exact_vector_paths(self, ids)?;
        let bytes =
            narwhal_pure_core::vector_export::encode_exact_cubic_paths(&paths, extension == "svg")
                .map_err(|code| {
                    Error::new(format!("vector exact export: encoder refused ({code})"))
                })?;
        publish_vector_file(path, &bytes)?;
        Ok(format!(
            "Exported {} exact polynomial curve(s) to {} ({}; A4, millimetres, 1:1).",
            ids.len(),
            path.display(),
            if extension == "ai" {
                "PDF-compatible AI"
            } else {
                extension.as_str()
            }
        ))
    }
}

pub(crate) fn publish_vector_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_file_name(format!(
        "{}.saving-{}.tmp",
        path.file_name()
            .and_then(|v| v.to_str())
            .unwrap_or("vector"),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| crate::Error::new(format!("could not export {}: {e}", path.display())))
}

impl Document {
    /// Native CDR v15 fixed-grid polynomial curve subset, not general CDR support.
    pub fn export_cdr_exact(&self, ids: &[crate::Id], path: &Path) -> Result<String> {
        use narwhal_cdr_core::{Layer, Request, Stroke};
        let paths = exact_vector_paths(self, ids)?;
        let mut offset = 0;
        let mut name_offset = 0;
        let mut strokes = Vec::new();
        let mut layers = std::collections::BTreeMap::new();
        for (index, &count) in paths.counts.iter().enumerate() {
            let length = paths.layer_lengths[index] as usize;
            let name = String::from_utf8(paths.layers[name_offset..name_offset + length].to_vec())
                .map_err(|_| crate::Error::new("CDR exact export: invalid layer name"))?;
            name_offset += length;
            let object = self
                .object(ids[index])
                .ok_or_else(|| crate::Error::new("no such object"))?;
            layers.insert(name.clone(), object.attributes.layer.0);
            let mut beziers = Vec::new();
            for _ in 0..count {
                let s = &paths.beziers[offset..offset + 8];
                offset += 8;
                beziers.push([[s[0], s[1]], [s[2], s[3]], [s[4], s[5]], [s[6], s[7]]]);
            }
            strokes.push(Stroke {
                beziers,
                closed: paths.closed[index] != 0,
                rgb: [
                    paths.rgb[3 * index],
                    paths.rgb[3 * index + 1],
                    paths.rgb[3 * index + 2],
                ],
                width_mm: paths.widths[index],
                layer: name,
            });
        }
        let request = Request {
            page_w_mm: paths.page_mm[0],
            page_h_mm: paths.page_mm[1],
            hairline: false,
            title: "Exact polynomial curve subset".into(),
            strokes,
            layers: layers
                .into_iter()
                .map(|(name, guid_le)| Layer { name, guid_le })
                .collect(),
        };
        let bytes = narwhal_cdr_core::encode_exact_v15_package(&request)
            .map_err(|e| crate::Error::new(format!("CDR exact export refused: {e}")))?;
        publish_vector_file(path, &bytes)?;
        Ok(format!("Exported {} exact polynomial curve(s) to {} (CDR v15 fixed-grid subset, A4, millimetres, 1:1).",ids.len(),path.display()))
    }

    /// Decode only the established bounded v15 curve subset. Every refusal is
    /// named before any object is published by the existing Import transaction.
    pub fn read_cdr(&self, path: &Path) -> Result<Imported> {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(64 * 1024 * 1024 + 1).read_to_end(&mut bytes))
            .map_err(|e| crate::Error::new(format!("CDR import refused: {e}")))?;
        let drawing = narwhal_cdr_core::decode_v15_subset(&bytes)
            .map_err(|e| crate::Error::new(format!("CDR import refused: {e}")))?;
        let mm = model_unit_mm(self).map_err(|f| f.into_error(path))?;
        let mut out = Imported::default();
        for object in drawing.objects {
            // Imported's layer table has a single display colour per layer.
            // OURS: distinguish differently coloured objects without losing colour.
            let [r, g, b] = object.rgb;
            let layer = format!("{} [#{r:02X}{g:02X}{b:02X}]", object.layer);
            if !out.layers.iter().any(|(name, _)| name == &layer) {
                out.layers.push((layer.clone(), object.rgb));
            }
            for path in object.paths {
                let mut cv = Vec::new();
                for (index, segment) in path.beziers.iter().enumerate() {
                    if index != 0 && path.beziers[index - 1][3] != segment[0] {
                        return Err(crate::Error::new(
                            "CDR import refused: disconnected cubic path",
                        ));
                    }
                    for p in segment.iter().skip(if index == 0 { 0 } else { 1 }) {
                        cv.extend_from_slice(&[p[0] / mm, p[1] / mm, 0.0]);
                    }
                }
                if path.beziers.is_empty() {
                    continue;
                }
                let knots: Vec<f64> = (0..=path.beziers.len())
                    .flat_map(|i| [i as f64; 3])
                    .collect();
                let geometry =
                    crate::build::nurbs_curve(3, false, 4, (cv.len() / 3) as i32, &cv, &knots)?;
                out.items.push(ImportedItem {
                    geometry,
                    base: "Curve",
                    layer: Some(layer.clone()),
                });
            }
        }
        out.notes.push("CDR v15 polynomial curve subset; millimetres scaled to model units; colours use per-colour layers; original layer hierarchy and outline widths are not imported; general CDR features are not implemented".into());
        Ok(out)
    }
}
