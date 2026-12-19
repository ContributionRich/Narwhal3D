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
    plan_svg, BaseNameId, PlanGeometry, SvgImportError, SvgImportPlan,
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
            "APPROXIMATE: {} path(s) with elliptical arcs came in as cubic Beziers within \
             3e-4 of the radius (SVG arcs are not NURBS-exact through svgpath)",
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
            let plan = plan_svg(&raw, mm, (0.0, 0.0)).map_err(|e| {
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
