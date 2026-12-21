// SPDX-License-Identifier: GPL-3.0-or-later
//! Print's output (#1134): the page the Print dialog's settings describe, written as a
//! vector file, as the Python app's `print2d.build_page` + `print2d.write` and
//! `ui.print_dialog_print` do.
//!
//! - The view is the chosen viewport as a parallel view (`ui.print_view_spec`): its
//!   screen right/up axes, the target at the centre, and the visible width/height at
//!   the target. A perspective view is refused with the Python message.
//! - Printable objects: object and layer visible and a print width that is not
//!   "No Print"; colour and width resolve from object/layer print attributes
//!   (pure_core `print2d::resolve_rgb` / `resolve_width`, the Rust the Python calls).
//! - Curves print exactly (piecewise Bezier, pure_core `nurbs_bezier_points`). Exact
//!   solids and surfaces print their visible outlines by OCCT hidden-line removal
//!   (geometry_core `visible_outlines_v1`, the code `bridge.visible_outline_curves`
//!   runs); without it a brep prints its edges and the page says its silhouettes are
//!   not drawn. Points, meshes and other objects are named as not printed, never
//!   skipped silently (print2d `_NOTE_TEXT`).
//! - Layout is pure_core `print2d::layout_page`; the file is pure_core
//!   `vector_export::encode_page` (PDF, .ai as PDF, SVG in the paper unit) or
//!   cdr_core `package_v15` (CorelDRAW 2015/X7).

use super::App;
use narwhal_host_chrome::panels::print_dialog::PrintSettings;
use narwhal_host_document as hd;
use narwhal_host_document::display::DisplayGeometry;
use narwhal_pure_core::print2d as p2;
use narwhal_pure_core::vector_export::{
    encode_page, encode_svg_page_exact, rational_quadratic_arc, PageSegment, PageStroke,
};

/// print2d._NOTE_TEXT.
fn note_text(note: &str) -> String {
    match note {
        "silhouettes" => "some surfaces or solids have no exact shape and print their EDGES \
                          only -- their silhouettes (outlines) are not drawn"
            .into(),
        "points" => "point objects are not printed yet".into(),
        "meshes" => "meshes are not printed yet".into(),
        other => format!("{other} objects are not printed yet"),
    }
}

/// A laid-out page: its size, strokes and notes (print2d.Page).
#[derive(Debug, Clone)]
pub(crate) struct Page {
    pub width_mm: f64,
    pub height_mm: f64,
    pub strokes: Vec<PageStroke>,
    pub notes: Vec<String>,
    /// The paper unit: (name, abbreviation, mm per unit).
    pub unit: (&'static str, &'static str, f64),
    /// Paper millimetres per model unit.
    pub scale: f64,
    /// Per stroke: its EXACT pieces for SVG when it has circular or elliptical
    /// rational spans (written as SVG arcs), else None (its cubics are exact).
    pub exact: Vec<Option<Vec<PageSegment>>>,
    /// Rational Bezier spans on the page (circles, arcs, ellipses, rational NURBS):
    /// PDF, AI and CDR have no exact conic and carry them as cubics within
    /// `PAGE_TOL_MM`, the app's Hermite route.
    pub rational_spans: usize,
    /// Of those, the spans SVG writes exactly as elliptical arcs.
    pub arc_spans: usize,
}

impl Page {
    /// The named approximation this page's file `ext` (".svg", ".pdf", ...) makes,
    /// if any -- never silent (OURS wording).
    pub fn approximation_note(&self, ext: &str) -> Option<String> {
        let approx = if ext.eq_ignore_ascii_case(".svg") {
            self.rational_spans - self.arc_spans
        } else {
            self.rational_spans
        };
        (approx > 0).then(|| {
            format!(
                "APPROXIMATE: {approx} rational span(s) (circles, arcs, ellipses or \
                 rational curves{}) written as cubic Beziers within {} mm",
                if ext.eq_ignore_ascii_case(".svg") {
                    " that are not elliptical arcs"
                } else {
                    "; this format has no exact conic"
                },
                p2::PAGE_TOL_MM
            )
        })
    }
}

/// `curve`'s spans on the page for SVG: rational quadratic spans that are elliptical
/// arcs EXACTLY, every other span as the layout's own cubics (the same
/// `piecewise_bezier_to_cubics` call per span, so the same cubics). Returns the
/// pieces, its rational span count and its arc count.
fn exact_pieces(
    degree: usize,
    pts: &[f64],
    tol: f64,
    page: &dyn Fn([f64; 3]) -> [f64; 2],
) -> (Vec<PageSegment>, usize, usize) {
    let (mut out, mut rational, mut arcs) = (Vec::new(), 0, 0);
    let n = pts.len() / 4;
    let mut s = 0;
    while degree > 0 && s + degree < n {
        let span = &pts[4 * s..4 * (s + degree + 1)];
        let w: Vec<f64> = span.chunks_exact(4).map(|h| h[3]).collect();
        let (lo, hi) = w
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                (a.min(*v), b.max(*v))
            });
        let is_rational = (hi - lo) > 1e-12 * hi.max(1.0);
        let euclid = |h: &[f64]| {
            let k = if h[3] != 0.0 { h[3] } else { 1.0 };
            [h[0] / k, h[1] / k, h[2] / k]
        };
        let mut arc = None;
        if is_rational {
            rational += 1;
            if degree == 2 {
                let q: Vec<[f64; 2]> = span.chunks_exact(4).map(|h| page(euclid(h))).collect();
                arc = rational_quadratic_arc([q[0], q[1], q[2]], [w[0], w[1], w[2]]);
            }
        }
        match arc {
            Some(a) => {
                arcs += 1;
                out.push(a);
            }
            None => {
                let mut cubics = Vec::new();
                if p2::piecewise_bezier_to_cubics(degree, span, tol, &mut cubics).is_ok() {
                    for c in cubics {
                        out.push(PageSegment::Cubic([
                            page(c[0]),
                            page(c[1]),
                            page(c[2]),
                            page(c[3]),
                        ]));
                    }
                }
            }
        }
        s += degree;
    }
    (out, rational, arcs)
}

/// print2d.paper_unit for a document unit system name.
fn paper_unit(unit: &str) -> (&'static str, &'static str, f64) {
    match unit {
        "Millimeters" => ("Millimeters", "mm", 1.0),
        "Centimeters" => ("Centimeters", "cm", 10.0),
        "Inches" | "Feet" | "Yards" | "Miles" | "Mils" | "Microinches" | "PrinterPoints"
        | "PrinterPicas" => ("Inches", "in", 25.4),
        _ => ("Millimeters", "mm", 1.0),
    }
}

/// print_commands.parse_scale: "Fit" (None) or paper units per model unit.
fn parse_scale(text: &str) -> Result<Option<f64>, String> {
    let t = text.trim().to_lowercase();
    if t.is_empty() || t == "fit" {
        return Ok(None);
    }
    let num = |s: &str| {
        s.trim()
            .parse::<f64>()
            .map_err(|_| format!("could not convert string to float: '{}'", s.trim()))
    };
    let v = match t.split_once(':').or_else(|| t.split_once('=')) {
        Some((a, b)) => {
            let (a, b) = (num(a)?, num(b)?);
            if a <= 0.0 || b <= 0.0 {
                return Err("a scale must be positive".into());
            }
            a / b
        }
        None => num(&t)?,
    };
    if v <= 0.0 {
        return Err("a scale must be positive".into());
    }
    Ok(Some(v))
}

/// An openNURBS curve's piecewise-Bezier homogeneous points and whether it is closed.
fn curve_points(c: &hd::display::NurbsCurve) -> Option<(u32, Vec<f64>, bool)> {
    let pts = p2::nurbs_bezier_points(c.order, &c.knots, &c.cvs)?;
    let e = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
    let (s, t) = (e(&pts[..4]), e(&pts[pts.len() - 4..]));
    let d = ((s[0] - t[0]).powi(2) + (s[1] - t[1]).powi(2) + (s[2] - t[2]).powi(2)).sqrt();
    let size = pts
        .chunks_exact(4)
        .map(|h| e(h).iter().fold(0.0f64, |m, v| m.max(v.abs())))
        .fold(1.0f64, f64::max);
    Some(((c.order - 1) as u32, pts, d <= 1e-12 * size))
}

/// `edge_curves_v1` JSON records (euclidean poles, weights, clamped knots minus ends)
/// as openNURBS curves.
#[cfg_attr(not(feature = "exact"), allow(dead_code))]
fn edge_records(json: &serde_json::Value) -> Vec<(usize, hd::display::NurbsCurve)> {
    let mut out = Vec::new();
    for r in json.as_array().into_iter().flatten() {
        let f = |k: &str| -> Option<Vec<f64>> {
            r[k].as_array()?
                .iter()
                .map(serde_json::Value::as_f64)
                .collect()
        };
        let (Some(degree), Some(index), Some(weights), Some(knots)) = (
            r["degree"].as_u64(),
            r["index"].as_u64(),
            f("weights"),
            f("knots"),
        ) else {
            continue;
        };
        let poles: Option<Vec<[f64; 3]>> = r["poles"].as_array().and_then(|a| {
            a.iter()
                .map(|p| Some([p[0].as_f64()?, p[1].as_f64()?, p[2].as_f64()?]))
                .collect()
        });
        let Some(poles) = poles else { continue };
        if poles.len() != weights.len() {
            continue;
        }
        let cvs = poles
            .iter()
            .zip(&weights)
            .flat_map(|(p, &w)| [p[0] * w, p[1] * w, p[2] * w, w])
            .collect();
        out.push((
            index as usize,
            hd::display::NurbsCurve {
                order: degree as usize + 1,
                knots,
                cvs,
                rational: weights.iter().any(|&w| w != weights[0]),
                dim: 3,
            },
        ));
    }
    out
}

/// OCCT hidden-line removal of `shapes` together, seen along `normal` with `xaxis` to
/// the right: per shape, its visible outline curves (None: not available).
#[cfg(feature = "exact")]
fn visible_outlines(
    shapes: &[std::sync::Arc<[u8]>],
    normal: [f64; 3],
    xaxis: [f64; 3],
) -> Option<Vec<Vec<hd::display::NurbsCurve>>> {
    extern "C" {
        fn narwhal_geometry_core_compound_v1(
            input: *const u8,
            input_length: usize,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        fn narwhal_geometry_core_visible_outlines_v1(
            data: *const u8,
            length: usize,
            frame: *const f64,
            tangent: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }
    let mut packed = Vec::new();
    for s in shapes {
        packed.extend((s.len() as u64).to_le_bytes());
        packed.extend_from_slice(s);
    }
    let two_pass = |call: &dyn Fn(*mut u8, usize) -> i64| -> Option<Vec<u8>> {
        let n = call(std::ptr::null_mut(), 0);
        if n <= 0 {
            return None;
        }
        let mut out = vec![0u8; n as usize];
        (call(out.as_mut_ptr(), out.len()) == n).then_some(out)
    };
    let compound = two_pass(&|o, c| unsafe {
        narwhal_geometry_core_compound_v1(packed.as_ptr(), packed.len(), o, c)
    })?;
    let frame = [
        normal[0], normal[1], normal[2], xaxis[0], xaxis[1], xaxis[2],
    ];
    let json = two_pass(&|o, c| unsafe {
        narwhal_geometry_core_visible_outlines_v1(
            compound.as_ptr(),
            compound.len(),
            frame.as_ptr(),
            1,
            o,
            c,
        )
    })?;
    let value: serde_json::Value = serde_json::from_slice(&json).ok()?;
    let mut per = vec![Vec::new(); shapes.len()];
    for (index, c) in edge_records(&value) {
        // The record's index is the child's 1-based position.
        per.get_mut(index.checked_sub(1)?)?.push(c);
    }
    Some(per)
}

#[cfg(not(feature = "exact"))]
fn visible_outlines(
    _: &[std::sync::Arc<[u8]>],
    _: [f64; 3],
    _: [f64; 3],
) -> Option<Vec<Vec<hd::display::NurbsCurve>>> {
    None
}

impl App {
    /// The viewport named `name` as a print view.
    fn print_view(&self, name: &str) -> Result<p2::ParallelView, String> {
        let v = self
            .scene
            .views
            .iter()
            .find(|v| v.name == name)
            .or_else(|| self.scene.views.get(self.scene.active))
            .ok_or("there is no active viewport to print")?;
        let c = &v.camera;
        let ppu = c.pixels_per_unit();
        Ok(p2::ParallelView {
            xaxis: crate::camera::rotate(c.rotation, [1.0, 0.0, 0.0]),
            yaxis: crate::camera::rotate(c.rotation, [0.0, 1.0, 0.0]),
            center: c.target,
            width: c.width / ppu,
            height: c.height / ppu,
            perspective: !c.parallel,
        })
    }

    /// print2d.build_page: the page `s` describes, from the document's printable
    /// objects (only the selected ones with "Only selected objects").
    pub(crate) fn print_page(&self, s: &PrintSettings) -> Result<Page, String> {
        let view = self.print_view(&s.view)?;
        if view.perspective {
            return Err("printing a PERSPECTIVE view is not implemented yet -- \
                        print Top, Front, Right or another parallel view"
                .into());
        }
        let a = self
            .history
            .authority
            .as_ref()
            .ok_or("there is no document")?;
        let d = &a.doc;
        let units = d.units().0;
        let unit = narwhal_host_chrome::panels::dialog::unit_name(units).unwrap_or("Millimeters");
        let color_mode = match s.color.as_str() {
            "DisplayColor" => p2::COLOR_MODE_DISPLAY,
            "BlackWhite" => p2::COLOR_MODE_BLACK_WHITE,
            _ => p2::COLOR_MODE_PRINT,
        };
        let default_w = s.width_mm();
        let selected = s.selected_only.then(|| self.selected_ids());
        let ids: Vec<hd::Id> = self
            .scene
            .doc
            .objects
            .iter()
            .map(|o| hd::Id(o.id))
            .filter(|id| selected.as_ref().is_none_or(|sel| sel.contains(id)))
            .collect();
        // Printable objects with their resolved colour, width and layer name.
        let mut printable = Vec::new();
        for id in ids {
            let Some(o) = d.object(id) else { continue };
            let at = &o.attributes;
            let layer = d.layer(at.layer);
            let visible =
                at.visible && at.mode != hd::MODE_HIDDEN && layer.is_none_or(|l| l.visible);
            let (lc, lpc, lw) = layer
                .map(|l| (l.color, l.print_color(), l.plot_weight))
                .unwrap_or(([0, 0, 0, 255], [0, 0, 0, 255], 0.0));
            let rgb3 = |c: hd::Color| [c[0], c[1], c[2]];
            let rgb = p2::resolve_rgb(
                color_mode,
                i32::from(at.color_source),
                i32::from(at.print_color_source),
                rgb3(at.color),
                rgb3(at.print_color),
                rgb3(lc),
                rgb3(lpc),
            );
            let width = p2::resolve_width(
                i32::from(at.print_width_source),
                at.print_width,
                lw,
                default_w,
            );
            if let (true, Some(w)) = (visible, width) {
                let lname = layer.map(|l| l.name.clone()).unwrap_or_default();
                printable.push((id, rgb, w, lname));
            }
        }
        // Exact solids and surfaces: visible outlines, hidden together.
        let mut shapes = Vec::new();
        let mut shape_of = Vec::new();
        for (k, (id, ..)) in printable.iter().enumerate() {
            let solid = matches!(
                d.display(*id),
                Ok(DisplayGeometry::Brep { .. } | DisplayGeometry::Surface(_))
            );
            if solid {
                if let Ok(shape) = d.exact_shape_of(*id) {
                    shapes.push(shape);
                    shape_of.push(k);
                }
            }
        }
        let normal = {
            let (x, y) = (view.xaxis, view.yaxis);
            [
                x[1] * y[2] - x[2] * y[1],
                x[2] * y[0] - x[0] * y[2],
                x[0] * y[1] - x[1] * y[0],
            ]
        };
        let mut outlines: Vec<Option<Vec<hd::display::NurbsCurve>>> = vec![None; printable.len()];
        if !shapes.is_empty() {
            if let Some(per) = visible_outlines(&shapes, normal, view.xaxis) {
                for (k, curves) in shape_of.into_iter().zip(per) {
                    outlines[k] = Some(curves);
                }
            }
        }
        // Every curve, packed for the layout.
        let mut notes = std::collections::BTreeSet::new();
        let (mut degrees, mut counts, mut points) = (Vec::new(), Vec::new(), Vec::new());
        let mut meta = Vec::new();
        let mut raw = Vec::new();
        for (k, (id, rgb, w, lname)) in printable.iter().enumerate() {
            let curves = match outlines[k].take() {
                Some(c) => c,
                None => match d.display(*id) {
                    Ok(DisplayGeometry::Curve(c)) => vec![c],
                    Ok(DisplayGeometry::Brep { edges, .. }) => {
                        notes.insert("silhouettes".to_string());
                        edges
                    }
                    Ok(DisplayGeometry::Point(_)) => {
                        notes.insert("points".into());
                        Vec::new()
                    }
                    Ok(DisplayGeometry::Mesh { .. }) => {
                        notes.insert("meshes".into());
                        Vec::new()
                    }
                    _ => {
                        notes.insert(
                            d.object(*id)
                                .map(|o| o.geometry.class.clone())
                                .unwrap_or_default(),
                        );
                        Vec::new()
                    }
                },
            };
            for c in curves {
                let Some((deg, pts, closed)) = curve_points(&c) else {
                    continue;
                };
                degrees.push(deg);
                counts.push(pts.len() / 4);
                raw.push((deg as usize, pts.clone()));
                points.extend(pts);
                meta.push((closed, *rgb, *w, lname.clone()));
            }
        }
        let cdr = s.extension() == ".cdr";
        let mut scale = parse_scale(&s.scale)?;
        if cdr && scale.is_none() {
            scale = Some(1.0);
        }
        let out = p2::layout_page(
            &view,
            &s.size,
            s.orientation == "Landscape",
            s.custom_w_mm,
            s.custom_h_mm,
            s.area == "Extents",
            scale.is_none(),
            scale.unwrap_or(1.0),
            0.0,
            unit,
            &degrees,
            &counts,
            &points,
        )
        .map_err(|code| match code {
            p2::ERR_UNKNOWN_PAPER_SIZE => format!("unknown paper size {:?}", s.size),
            p2::ERR_INVALID_CUSTOM_SIZE => {
                "a custom paper size needs a positive width and height".to_string()
            }
            _ => format!("the page could not be laid out ({code})"),
        })?;
        let mut strokes = Vec::new();
        let mut exact = Vec::new();
        let (mut rational_spans, mut arc_spans) = (0, 0);
        let (ox, oy, [cu, cv], k) = (
            out.width_mm / 2.0,
            out.height_mm / 2.0,
            out.origin_uv,
            out.scale,
        );
        let on_page = |p: [f64; 3]| {
            let [u, v] = view.to_view(p);
            [ox + (u - cu) * k, oy + (v - cv) * k]
        };
        let tol = if k > 0.0 {
            p2::PAGE_TOL_MM / k
        } else {
            p2::PAGE_TOL_MM
        };
        let mut at = 0;
        for (((closed, rgb, w, layer), n), (deg, pts)) in
            meta.into_iter().zip(out.seg_counts).zip(raw)
        {
            if n > 0 {
                let (pieces, r, a) = exact_pieces(deg, &pts, tol, &on_page);
                rational_spans += r;
                arc_spans += a;
                exact.push((a > 0).then_some(pieces));
                strokes.push(PageStroke {
                    beziers: out.beziers_2d[at..at + n].to_vec(),
                    closed,
                    rgb,
                    width_mm: w,
                    layer,
                });
                at += n;
            }
        }
        Ok(Page {
            width_mm: out.width_mm,
            height_mm: out.height_mm,
            strokes,
            notes: notes.iter().map(|n| note_text(n)).collect(),
            unit: paper_unit(unit),
            scale: out.scale,
            exact,
            rational_spans,
            arc_spans,
        })
    }
}

/// print2d.write: `page` as the file `path` names by its extension. Returns the bytes
/// written.
pub(crate) fn write_page(
    path: &std::path::Path,
    page: &Page,
    title: &str,
    cdr_version: &str,
) -> Result<usize, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_lowercase();
    let refused = |code: i32| format!("the vector writer refused the page ({code})");
    let data = match ext.as_str() {
        "pdf" | "ai" => encode_page(&page.strokes, page.width_mm, page.height_mm, title, None)
            .map_err(refused)?,
        "svg" => {
            let (name, abbr, mm) = page.unit;
            let digits = match name {
                "Centimeters" => 5,
                "Inches" => 6,
                _ => 4,
            };
            encode_svg_page_exact(
                &page.strokes,
                &page.exact,
                page.width_mm,
                page.height_mm,
                (abbr, mm, digits),
            )
            .map_err(refused)?
        }
        "cdr" => match cdr_version {
            "15" => cdr_v15(page, title)?,
            "17" => cdr_v17(page, title)?,
            v => return Err(format!("CDR output version must be 15 or 17, not {v}")),
        },
        _ => {
            return Err(format!(
                "{}: print/export writes .pdf, .ai, .svg, .dxf or .cdr",
                path.display()
            ))
        }
    };
    std::fs::write(path, &data).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(data.len())
}

/// native_cdr._request_packet + cdr_writer.write_cdr (v15).
fn cdr_v15(page: &Page, title: &str) -> Result<Vec<u8>, String> {
    let mut names: Vec<String> = Vec::new();
    let mut layers = Vec::new();
    let mut strokes = Vec::new();
    for s in page.strokes.iter().filter(|s| !s.beziers.is_empty()) {
        let layer = if s.layer.is_empty() {
            "Layer 1".to_string()
        } else {
            s.layer.clone()
        };
        if !names.contains(&layer) {
            names.push(layer.clone());
            // uuid.uuid4().bytes_le: random, version 4, RFC 4122 variant.
            let mut g = hd::Id::new_random().0;
            g[7] = (g[7] & 0x0f) | 0x40;
            g[8] = (g[8] & 0x3f) | 0x80;
            layers.push(serde_json::json!({"name": layer, "guid_le": g.to_vec()}));
        }
        strokes.push(serde_json::json!({
            "beziers": s.beziers, "closed": s.closed, "rgb": s.rgb,
            "width_mm": s.width_mm, "layer": layer,
        }));
    }
    let request = serde_json::json!({
        "page_w_mm": page.width_mm, "page_h_mm": page.height_mm, "hairline": false,
        "title": title, "strokes": strokes, "layers": layers,
    });
    narwhal_cdr_core::package_v15(request.to_string().as_bytes())
}

/// embedded_cdr.write_v17: the bundled helper's request, packaged by its writer
/// (strictly reopened as version 17 with every stroke).
fn cdr_v17(page: &Page, title: &str) -> Result<Vec<u8>, String> {
    let mut layers: Vec<String> = Vec::new();
    let mut strokes = Vec::new();
    for s in page.strokes.iter().filter(|s| !s.beziers.is_empty()) {
        let layer = if s.layer.is_empty() {
            "Layer 1".to_string()
        } else {
            s.layer.clone()
        };
        if !layers.contains(&layer) {
            layers.push(layer.clone());
        }
        strokes.push(serde_json::json!({
            "beziers": s.beziers, "closed": s.closed, "rgb": s.rgb,
            "width_mm": s.width_mm, "layer": layer,
        }));
    }
    let request = serde_json::json!({
        "page_w_mm": page.width_mm, "page_h_mm": page.height_mm,
        "title": title, "hairline": false, "strokes": strokes, "layers": layers,
    });
    narwhal_cdr_multiversion::encode_v17(request.to_string().as_bytes())
        .map_err(|e| format!("cannot write CDR v17: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_parse_like_python() {
        assert_eq!(parse_scale("Fit"), Ok(None));
        assert_eq!(parse_scale("1:20"), Ok(Some(0.05)));
        assert_eq!(parse_scale("2=1"), Ok(Some(2.0)));
        assert!(parse_scale("0:1").is_err());
    }
}
