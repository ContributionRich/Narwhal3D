// SPDX-License-Identifier: GPL-3.0-or-later
//! Patch (#1587): one exact NURBS surface fitted through the picked curves, point objects,
//! mesh vertices (MEASURED help: "curves, meshes, point objects, and point clouds") and
//! the naked edges of picked surfaces, run by the host (`shape_cmds`) with the OCCT
//! plate fit (`GeomPlate_BuildPlateSurface`, geometry_core `patch_v1`) on an exact worker.
//!
//! A plate fit is APPROXIMATE by nature: the surface passes NEAR its inputs. The result
//! is still one exact NURBS face (never facets), and the measured deviation to every
//! input curve, point and edge is reported on the command line, never hidden.
//!
//! Options: USpans / VSpans (exact cubic span counts of the result, 1..100),
//! AdjustTangency (naked edges are tangency constraints to their surfaces), AutomaticTrim
//! (trim to the outermost closed loop the curves/edges form). OURS (flagged): defaults
//! 10 x 10 spans, AdjustTangency=No, AutomaticTrim=Yes, DeleteInput=No. StartingSurface=Yes
//! asks for the starting surface on its own after Enter (MEASURED help: "Select starting
//! surface"); DeleteInput=Yes deletes that starting surface with the new surface (MEASURED
//! help: "The starting surface is deleted after the new surface is made").
//! Stiffness (>= 1, MEASURED help: bigger is stiffer and more planar) is OURS mapping: a
//! bending penalty on the fitted poles (geometry_core `patch_adapter`), the deviation then
//! measured and reported as for every fit.
//! SamplePointSpacing (MEASURED help: "the physical distance along the input curve between
//! sample points. The minimum is eight points per curve"): a positive distance, or Auto
//! (OURS default, max(30, 4 x spans) samples per curve). PreserveEdges (MEASURED help:
//! "clamps the edges of the starting surface in place") holds the starting surface's outer
//! boundary as G0 plate constraints (OURS mapping); it needs StartingSurface=Yes.
//! StartingSurfacePull is refused by name: OCCT's plate fit takes the starting surface as
//! its initial surface with no pull weight (MEASURED: GeomPlate_BuildPlateSurface::
//! LoadInitSurface has no weight argument), so no exact mapping exists. Point clouds are not a host object type yet,
//! so they cannot be picked; a mesh contributes its vertices as point constraints.
use super::{App, Changed};
use crate::document::Geometry;
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Sticky {
    /// USpans/VSpans for LoopFill CV counts (spans + 5) and the plate fit;
    /// 0 = Auto (LoopFill picks the fewest CVs holding every side, the
    /// plate uses 10).
    pub u: u32,
    pub v: u32,
    /// Square degree override (None = Auto from the continuity).
    pub degree: Option<u8>,
    /// Two-edge blend: meet the other corners of the two chains instead
    /// of the nearer pairing.
    pub reverse_pairing: bool,
    pub tangency: bool,
    pub trim: bool,
    pub start: bool,
    pub stiffness: f64,
    pub delete: bool,
    /// None = Auto (OURS).
    pub spacing: Option<f64>,
    pub preserve: bool,
    /// Method: 0 = Plate (OCCT plate fit), 1 = LoopFill (trimmed loop fill,
    /// geometry_core `patch_loopfill`), 2 = Square (four-sided untrimmed,
    /// geometry_core `patch_square`).
    pub method: u8,
    /// Continuity for LoopFill surface sides: 0 = G0, 1 = G1, 2 = G2.
    pub continuity: u8,
    /// Per-edge continuity overrides for the two-edge blend (None = Auto,
    /// i.e. use `continuity`): first/second picked edge.
    pub cont_a: Option<u8>,
    pub cont_b: Option<u8>,
    /// Bulge (tangent-length) factors for the two-edge blend (None = 1).
    pub bulge_a: Option<f64>,
    pub bulge_b: Option<f64>,
    /// Running as the BlendSrf command (first/second-edge prompts).
    pub blend_srf: bool,
    /// The pop-out tool window (floating-palette style) shows while Patch or
    /// BlendSrf runs. `ToolWindow=On/Off` (or the window's close button).
    pub tool_window: bool,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            u: 10,
            v: 10,
            degree: None,
            reverse_pairing: false,
            tangency: false,
            trim: true,
            start: false,
            stiffness: 1.0,
            delete: false,
            spacing: None,
            preserve: false,
            method: 0,
            continuity: 1,
            cont_a: None,
            cont_b: None,
            bulge_a: None,
            bulge_b: None,
            blend_srf: false,
            tool_window: true,
        }
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

fn spans_disp(n: u32) -> String {
    if n == 0 {
        "Auto".into()
    } else {
        n.to_string()
    }
}

fn options(s: &Sticky) -> String {
    format!(
        "( SamplePointSpacing={} USpans={} VSpans={} Stiffness={} AdjustTangency={} \
         AutomaticTrim={} StartingSurface={} PreserveEdges={} DeleteInput={} Method={} \
         Continuity={} ContinuityA={} ContinuityB={} BulgeA={} BulgeB={} ToolWindow={} Degree={} ReversePairing={} )",
        s.spacing
            .map(narwhal_pure_core::coords_message::py_format_g)
            .unwrap_or_else(|| "Auto".into()),
        spans_disp(s.u),
        spans_disp(s.v),
        narwhal_pure_core::coords_message::py_format_g(s.stiffness),
        yes(s.tangency),
        yes(s.trim),
        yes(s.start),
        yes(s.preserve),
        yes(s.delete),
        ["Plate", "LoopFill", "Square"][s.method as usize],
        ["G0", "G1", "G2"][s.continuity as usize],
        s.cont_a.map_or("Auto", |c| ["G0", "G1", "G2"][c as usize]),
        s.cont_b.map_or("Auto", |c| ["G0", "G1", "G2"][c as usize]),
        s.bulge_a
            .map(narwhal_pure_core::coords_message::py_format_g)
            .unwrap_or_else(|| "Auto".into()),
        s.bulge_b
            .map(narwhal_pure_core::coords_message::py_format_g)
            .unwrap_or_else(|| "Auto".into()),
        yes(s.tool_window),
        s.degree
            .map(|d| d.to_string())
            .unwrap_or_else(|| "Auto".into()),
        yes(s.reverse_pairing)
    )
}

pub(super) fn prompt(s: &Sticky, empty: bool, edges: usize) -> String {
    if s.blend_srf {
        let g = |c: u8| ["G0", "G1", "G2"][c as usize];
        let ba = s
            .bulge_a
            .map(narwhal_pure_core::coords_message::py_format_g)
            .unwrap_or_else(|| "Auto".into());
        let bb = s
            .bulge_b
            .map(narwhal_pure_core::coords_message::py_format_g)
            .unwrap_or_else(|| "Auto".into());
        let opts = format!(
            "( Continuity={} ContinuityA={} ContinuityB={} BulgeA={} BulgeB={} )",
            g(s.continuity),
            s.cont_a.map_or("Auto", g),
            s.cont_b.map_or("Auto", g),
            ba,
            bb
        );
        return match edges {
            0 => format!("Select first edge to blend from {opts}"),
            1 => format!("Select second edge to blend from {opts}"),
            _ => format!("Press Enter to build the blend {opts}"),
        };
    }
    if empty {
        if s.method >= 1 {
            format!(
                "Select curves and surface edges around the opening to patch {}. \
                 Press Enter when done",
                options(s)
            )
        } else {
            format!(
                "Select curves, points, point clouds and meshes to fit surface through (or click surface \
                 edges around an opening for Method=LoopFill) {}. Press Enter when done",
                options(s)
            )
        }
    } else {
        format!("Press Enter to build the patch {}", options(s))
    }
}

fn expr_none() -> Option<f64> {
    None
}

/// One option word (`Key=Value`, or a bare toggle); `Err` = the message to show.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<(), String> {
    let (k, v) = match word.split_once('=') {
        Some((k, v)) => (
            k.trim().to_ascii_lowercase(),
            Some(v.trim().to_ascii_lowercase()),
        ),
        None => (word.trim().to_ascii_lowercase(), None),
    };
    let flag = |cur: bool| -> Result<bool, String> {
        match v.as_deref() {
            None => Ok(!cur),
            Some("yes" | "y" | "true" | "on") => Ok(true),
            Some("no" | "n" | "false" | "off") => Ok(false),
            Some(o) => Err(format!("Patch: {word}: expected Yes or No, not {o}")),
        }
    };
    let spans = || -> Result<u32, String> {
        match v.as_deref() {
            Some("auto") => Ok(0),
            t => t
                .and_then(|t| t.parse::<u32>().ok())
                .filter(|n| (1..=100).contains(n))
                .ok_or_else(|| {
                    format!("Patch: {word}: spans must be a whole number 1..100 or Auto")
                }),
        }
    };
    match k.as_str() {
        "uspans" | "spansu" => s.u = spans()?,
        "vspans" | "spansv" => s.v = spans()?,
        "degree" => match v.as_deref() {
            Some("auto") => s.degree = None,
            t => match t
                .and_then(|t| t.parse::<u8>().ok())
                .filter(|n| (1..=7).contains(n))
            {
                Some(d) => s.degree = Some(d),
                None => {
                    return Err(format!(
                        "Patch: {word}: Degree must be a whole number 1..7 or Auto"
                    ))
                }
            },
        },
        "reversepairing" => s.reverse_pairing = flag(s.reverse_pairing)?,
        "adjusttangency" => s.tangency = flag(s.tangency)?,
        "automatictrim" => s.trim = flag(s.trim)?,
        "startingsurface" => s.start = flag(s.start)?,
        "deleteinput" => s.delete = flag(s.delete)?,
        "preserveedges" => s.preserve = flag(s.preserve)?,
        "samplepointspacing" => match v.as_deref() {
            Some("auto") => s.spacing = None,
            t => match t.and_then(|t| t.parse::<f64>().ok()) {
                Some(x) if x.is_finite() && x > 0.0 => s.spacing = Some(x),
                _ => {
                    return Err(format!(
                        "Patch: {word}: SamplePointSpacing must be a positive distance or Auto"
                    ))
                }
            },
        },
        "method" => match v.as_deref() {
            Some("loopfill" | "loop" | "x") => s.method = 1,
            Some("square") => s.method = 2,
            Some("plate") => s.method = 0,
            None => s.method = if s.method == 0 { 1 } else { 0 },
            Some(o) => {
                return Err(format!(
                    "Patch: {word}: Method must be Plate, LoopFill or Square, not {o}"
                ))
            }
        },
        "continuity" => match v.as_deref() {
            Some("g0" | "position") => s.continuity = 0,
            Some("g1" | "tangency") => s.continuity = 1,
            Some("g2" | "curvature") => s.continuity = 2,
            _ => return Err(format!("Patch: {word}: Continuity must be G0, G1 or G2")),
        },
        "continuitya" => match v.as_deref() {
            Some("g0" | "position") => s.cont_a = Some(0),
            Some("g1" | "tangency") => s.cont_a = Some(1),
            Some("g2" | "curvature") => s.cont_a = Some(2),
            Some("auto") => s.cont_a = None,
            _ => {
                return Err(format!(
                    "Patch: {word}: ContinuityA must be G0, G1, G2 or Auto"
                ))
            }
        },
        "continuityb" => match v.as_deref() {
            Some("g0" | "position") => s.cont_b = Some(0),
            Some("g1" | "tangency") => s.cont_b = Some(1),
            Some("g2" | "curvature") => s.cont_b = Some(2),
            Some("auto") => s.cont_b = None,
            _ => {
                return Err(format!(
                    "Patch: {word}: ContinuityB must be G0, G1, G2 or Auto"
                ))
            }
        },
        "bulge" | "bulgea" | "bulgeb" => {
            let parsed = match v.as_deref() {
                Some("auto") => expr_none(),
                _ => v
                    .as_deref()
                    .and_then(|t| t.parse::<f64>().ok())
                    .filter(|x| *x > 0.0 && x.is_finite())
                    .map(Some)
                    .unwrap_or_else(|| {
                        // refined below by the error arm
                        Some(f64::NAN)
                    }),
            };
            match parsed {
                Some(x) if x.is_finite() && x > 0.0 => {
                    if k == "bulge" || k == "bulgea" {
                        s.bulge_a = Some(x);
                    }
                    if k == "bulge" || k == "bulgeb" {
                        s.bulge_b = Some(x);
                    }
                }
                Some(_) => {
                    return Err(format!(
                        "Patch: {word}: Bulge must be a number greater than 0 (or Auto)"
                    ))
                }
                None => {
                    if k == "bulge" || k == "bulgea" {
                        s.bulge_a = None;
                    }
                    if k == "bulge" || k == "bulgeb" {
                        s.bulge_b = None;
                    }
                }
            }
        }
        "toolwindow" | "tool" => s.tool_window = flag(s.tool_window)?,
        "startingsurfacepull" => {
            return Err(format!(
                "Patch: {word}: StartingSurfacePull is not implemented yet (the OCCT plate \
                 fit has no starting-surface pull weight)"
            ))
        }
        "stiffness" => match v.as_deref().and_then(|t| t.parse::<f64>().ok()) {
            Some(x) if x.is_finite() && (1.0..=1e6).contains(&x) => s.stiffness = x,
            _ => {
                return Err(format!(
                    "Patch: {word}: Stiffness must be a number 1..1000000"
                ))
            }
        },
        _ => return Err(format!("Patch: {word} is not implemented yet")),
    }
    Ok(())
}

/// geometry_core `patch_v1`: the face (BinTools) and its report.
#[cfg(feature = "exact")]
pub(super) fn fit(input: &Value) -> Result<(Vec<u8>, [f64; 9]), String> {
    extern "C" {
        fn narwhal_geometry_core_patch_v1(
            input: *const u8,
            input_length: usize,
            output: *mut u8,
            capacity: usize,
            report: *mut f64,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
    }
    let payload = input.to_string();
    let mut capacity = 1 << 16;
    loop {
        let mut out = vec![0u8; capacity];
        let mut report = [f64::NAN; 9];
        let mut detail = vec![0u8; 1024];
        let n = unsafe {
            narwhal_geometry_core_patch_v1(
                payload.as_ptr(),
                payload.len(),
                out.as_mut_ptr(),
                capacity,
                report.as_mut_ptr(),
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        if n < 0 {
            let end = detail.iter().position(|&b| b == 0).unwrap_or(detail.len());
            let d = String::from_utf8_lossy(&detail[..end]).into_owned();
            return Err(if d.is_empty() {
                format!("the plate fit failed ({n})")
            } else {
                d
            });
        }
        let n = n as usize;
        if n <= capacity {
            out.truncate(n);
            return Ok((out, report));
        }
        capacity = n;
    }
}
#[cfg(not(feature = "exact"))]
pub(super) fn fit(_: &Value) -> Result<(Vec<u8>, [f64; 9]), String> {
    Err("needs the exact (OCCT) build of the native host".into())
}

/// The command-line result line: the fit is approximate and says by how much.
pub(super) fn message(r: &[f64; 9], has_curves: bool, has_points: bool, has_edges: bool) -> String {
    let g = |x: f64| narwhal_pure_core::coords_message::py_format_g(x.max(1e-12));
    let mut parts = Vec::new();
    if has_curves {
        parts.push(format!("{} of the curves and edges", g(r[0])));
    }
    if has_points {
        parts.push(format!("{} of the points", g(r[1])));
    }
    let mut msg = format!(
        "Patch: 1 surface created ({} x {} spans{}); approximate plate fit, within {}",
        r[3] as u64,
        r[4] as u64,
        if r[5] == 1.0 { ", trimmed" } else { "" },
        parts.join(" and ")
    );
    if has_edges {
        msg += &format!(", {} degrees of the edge surfaces", g(r[2]));
    }
    if has_curves && r[8].is_finite() {
        msg += &format!(" ({} curve sample points)", r[8] as u64);
    }
    msg
}

/// geometry_core `patch_loopfill_v1`: the trimmed face (BinTools) and its report
/// (loop deviation, guide deviation, max tangency angle, spans u/v, trimmed,
/// degree, side count, samples).
#[cfg(feature = "exact")]
pub(super) fn fit_loopfill(input: &Value) -> Result<(Vec<u8>, [f64; 9]), String> {
    extern "C" {
        fn narwhal_geometry_core_patch_loopfill_v1(
            input: *const u8,
            input_length: usize,
            output: *mut u8,
            capacity: usize,
            report: *mut f64,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
    }
    let payload = input.to_string();
    let mut capacity = 1 << 16;
    loop {
        let mut out = vec![0u8; capacity];
        let mut report = [f64::NAN; 9];
        let mut detail = vec![0u8; 1024];
        let n = unsafe {
            narwhal_geometry_core_patch_loopfill_v1(
                payload.as_ptr(),
                payload.len(),
                out.as_mut_ptr(),
                capacity,
                report.as_mut_ptr(),
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        if n < 0 {
            let end = detail.iter().position(|&b| b == 0).unwrap_or(detail.len());
            let d = String::from_utf8_lossy(&detail[..end]).into_owned();
            return Err(if d.is_empty() {
                format!("the loop-fill patch failed ({n})")
            } else {
                d
            });
        }
        let n = n as usize;
        if n <= capacity {
            out.truncate(n);
            return Ok((out, report));
        }
        capacity = n;
    }
}
#[cfg(not(feature = "exact"))]
pub(super) fn fit_loopfill(_: &Value) -> Result<(Vec<u8>, [f64; 9]), String> {
    Err("needs the exact (OCCT) build of the native host".into())
}

/// The LoopFill result line: the loop fit and tangency achieved, reported.
pub(super) fn message_loopfill(r: &[f64; 9], has_surfaces: bool, continuity: u8) -> String {
    let g = |x: f64| narwhal_pure_core::coords_message::py_format_g(x.max(1e-12));
    if r[5] == 0.0 {
        // Untrimmed loft (2 edges, or sections): report slots carry CV
        // counts and both degrees.
        let deg_v = if r[7] > 0.0 { r[7] as u64 } else { r[6] as u64 };
        return format!(
            "Patch (loop fill): 1 surface created ({} x {} CVs, degree {} x {}); \
             boundary fit within {}",
            r[3] as u64,
            r[4] as u64,
            r[6] as u64,
            deg_v,
            g(r[0])
        );
    }
    let mut msg = format!(
        "Patch (loop fill): 1 trimmed surface created ({} x {} CVs, degree {}); \
         loop fit within {}",
        r[3] as u64 + r[6] as u64,
        r[4] as u64 + r[6] as u64,
        r[6] as u64,
        g(r[0])
    );
    if r[1].is_finite() && r[1] > 0.0 {
        msg += &format!(", guides within {}", g(r[1]));
    }
    if has_surfaces {
        msg += &format!(", {} degrees of the surfaces", g(r[2]));
    }
    let _ = continuity;
    msg
}

/// geometry_core `patch_square_v1`: the untrimmed face (BinTools) and its
/// report (boundary gap, tangency angle, curvature mismatch, spans u/v,
/// folds, degrees, sides).
#[cfg(feature = "exact")]
pub(super) fn fit_square(input: &Value) -> Result<(Vec<u8>, [f64; 9]), String> {
    extern "C" {
        fn narwhal_geometry_core_patch_square_v1(
            input: *const u8,
            input_length: usize,
            output: *mut u8,
            capacity: usize,
            report: *mut f64,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
    }
    let payload = input.to_string();
    let mut capacity = 1 << 16;
    loop {
        let mut out = vec![0u8; capacity];
        let mut report = [f64::NAN; 9];
        let mut detail = vec![0u8; 1024];
        let n = unsafe {
            narwhal_geometry_core_patch_square_v1(
                payload.as_ptr(),
                payload.len(),
                out.as_mut_ptr(),
                capacity,
                report.as_mut_ptr(),
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        if n < 0 {
            let end = detail.iter().position(|&b| b == 0).unwrap_or(detail.len());
            let d = String::from_utf8_lossy(&detail[..end]).into_owned();
            return Err(if d.is_empty() {
                format!("the Square patch failed ({n})")
            } else {
                d
            });
        }
        let n = n as usize;
        if n <= capacity {
            out.truncate(n);
            return Ok((out, report));
        }
        capacity = n;
    }
}
#[cfg(not(feature = "exact"))]
pub(super) fn fit_square(_: &Value) -> Result<(Vec<u8>, [f64; 9]), String> {
    Err("needs the exact (OCCT) build of the native host".into())
}

/// geometry_core `patch_preview_v1`: solve-only preview returning the
/// CV grid (see the geometry_core preview format) and its report.
#[cfg(feature = "exact")]
pub(super) fn fit_preview(input: &Value) -> Result<(Vec<f64>, [f64; 9]), String> {
    extern "C" {
        fn narwhal_geometry_core_patch_preview_v1(
            input: *const u8,
            input_length: usize,
            output: *mut f64,
            capacity: usize,
            report: *mut f64,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
    }
    let payload = input.to_string();
    let mut capacity = 1usize << 14;
    loop {
        let mut out = vec![0f64; capacity];
        let mut report = [f64::NAN; 9];
        let mut detail = vec![0u8; 1024];
        let n = unsafe {
            narwhal_geometry_core_patch_preview_v1(
                payload.as_ptr(),
                payload.len(),
                out.as_mut_ptr(),
                capacity,
                report.as_mut_ptr(),
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        if n < 0 {
            let end = detail.iter().position(|&b| b == 0).unwrap_or(detail.len());
            let d = String::from_utf8_lossy(&detail[..end]).into_owned();
            return Err(if d.is_empty() {
                format!("the patch preview failed ({n})")
            } else {
                d
            });
        }
        let n = n as usize;
        if n <= capacity {
            out.truncate(n);
            return Ok((out, report));
        }
        capacity = n;
    }
}
#[cfg(not(feature = "exact"))]
pub(super) fn fit_preview(_: &Value) -> Result<(Vec<f64>, [f64; 9]), String> {
    Err("needs the exact (OCCT) build of the native host".into())
}

/// Parse a preview CV grid (None when malformed).
fn parse_patch_preview(vals: &[f64], report: [f64; 9]) -> Option<crate::ui::PatchPreview> {
    if vals.len() < 6 {
        return None;
    }
    let (nu, nv, du, dv, ku, kv) = (
        vals[0] as usize,
        vals[1] as usize,
        vals[2] as usize,
        vals[3] as usize,
        vals[4] as usize,
        vals[5] as usize,
    );
    if nu == 0 || nv == 0 || vals.len() != 6 + ku + kv + nu * nv * 3 {
        return None;
    }
    let knots_u = vals[6..6 + ku].to_vec();
    let knots_v = vals[6 + ku..6 + ku + kv].to_vec();
    let mut cvs = Vec::with_capacity(nu * nv);
    let mut at = 6 + ku + kv;
    while at + 2 < vals.len() + 1 && cvs.len() < nu * nv {
        cvs.push([vals[at], vals[at + 1], vals[at + 2]]);
        at += 3;
    }
    Some(crate::ui::PatchPreview {
        report,
        cvs,
        nu,
        nv,
        knots_u,
        knots_v,
        degree: (du, dv),
    })
}

/// B-spline basis functions at `u` by Cox-de Boor recursion (the preview
/// evaluator; `knots` holds `n_ctrl + degree + 1` entries).
fn preview_basis(knots: &[f64], degree: usize, u: f64) -> Vec<f64> {
    let n_ctrl = knots.len() - degree - 1;
    let mut t = u;
    let lo = knots[degree];
    let hi = knots[n_ctrl];
    if t <= lo {
        t = lo;
    } else if t >= hi {
        t = f64::next_down(hi);
    }
    let mut span = degree;
    while span + 1 < n_ctrl && knots[span + 1] <= t {
        span += 1;
    }
    let mut vals = vec![0.0; n_ctrl];
    vals[span] = 1.0;
    for d in 1..=degree {
        let mut next = vec![0.0; n_ctrl];
        for i in 0..n_ctrl {
            let left_den = knots[i + d] - knots[i];
            let left = if left_den > 0.0 {
                (t - knots[i]) / left_den * vals[i]
            } else {
                0.0
            };
            let right_den = knots[i + d + 1] - knots[i + 1];
            let right = if i + 1 < n_ctrl && right_den > 0.0 {
                (knots[i + d + 1] - t) / right_den * vals[i + 1]
            } else {
                0.0
            };
            next[i] = left + right;
        }
        vals = next;
    }
    vals
}

/// Evaluate a preview surface at (u, v) in [0, 1]^2.
fn preview_eval(pv: &crate::ui::PatchPreview, u: f64, v: f64) -> [f64; 3] {
    let bu = preview_basis(&pv.knots_u, pv.degree.0, u);
    let bv = preview_basis(&pv.knots_v, pv.degree.1, v);
    let mut p = [0.0f64; 3];
    for i in 0..pv.nu {
        for j in 0..pv.nv {
            let w = bu[i] * bv[j];
            if w != 0.0 {
                let c = pv.cvs[i * pv.nv + j];
                p[0] += w * c[0];
                p[1] += w * c[1];
                p[2] += w * c[2];
            }
        }
    }
    p
}

/// The Square result line: achieved boundary fit, tangency and curvature.
pub(super) fn message_square(r: &[f64; 9]) -> String {
    let g = |x: f64| narwhal_pure_core::coords_message::py_format_g(x.max(1e-12));
    let mut msg = format!(
        "Patch (Square): 1 surface created ({} x {} CVs, spans {} x {}, degree {} x {}); \
         boundary fit within {}, tangency within {} degrees, curvature within {}%",
        r[3] as u64 + r[6] as u64,
        r[4] as u64 + r[7] as u64,
        r[3] as u64,
        r[4] as u64,
        r[6] as u64,
        r[7] as u64,
        g(r[0]),
        g(r[1]),
        g(r[2] * 100.0)
    );
    if r[5] > 0.0 {
        msg += &format!(" (net has {} folded quads)", r[5] as u64);
    }
    msg
}

/// The StartingSurface=Yes step's prompt.
pub(super) const START_PROMPT: &str = "Select the starting surface";

impl App {
    /// Sync the pop-out tool window's labels with the running Patch/BlendSrf
    /// command: visible while it runs (and `ToolWindow` is on), hidden with
    /// it. The rect is remembered in the HostUi between runs.
    pub(super) fn sync_patch_tool(&mut self) {
        let running = matches!(&self.shapec, Some(r) if r.name == "Patch");
        if !running || !self.shapec_sticky.patch.tool_window {
            self.hud.patch_tool_view = None;
            self.hud.patch_tool_drag = None;
            self.hud.patch_preview = None;
            self.hud.patch_preview_key = None;
            return;
        }
        self.update_patch_preview();
        let s = &self.shapec_sticky.patch;
        let (edges, picked) = self
            .shapec
            .as_ref()
            .map_or((0, 0), |r| (r.edges.len(), r.picked.len()));
        let g = |c: u8| ["G0", "G1", "G2"][c as usize].to_string();
        let auto_g = |o: Option<u8>| o.map_or_else(|| "Auto".to_string(), g);
        let bulge = |o: Option<f64>| {
            o.map(narwhal_pure_core::coords_message::py_format_g)
                .unwrap_or_else(|| "Auto".into())
        };
        let mut status = if s.blend_srf {
            format!("Edges picked: {edges}")
        } else {
            format!("Edges: {edges}  Objects: {picked}")
        };
        if let Some(pv) = &self.hud.patch_preview {
            let num = narwhal_pure_core::coords_message::py_format_g;
            status += &format!(
                "  preview: gap {} tangency {} deg curvature {}%",
                num(pv.report[0]),
                num(pv.report[1]),
                num(pv.report[2] * 100.0)
            );
        }
        if self.hud.patch_tool_rect.is_none() {
            let scale = self.hud.chrome_state.scale.max(0.5);
            self.hud.patch_tool_rect = Some(crate::ui::patch_tool_default_rect(
                self.width as f64,
                self.height as f64,
                scale,
            ));
        }
        self.hud.patch_tool_view = Some(crate::ui::PatchToolView {
            title: if s.blend_srf { "BlendSrf" } else { "Patch" }.into(),
            method: ["Plate", "LoopFill", "Square"][s.method as usize].into(),
            continuity: g(s.continuity),
            cont_a: auto_g(s.cont_a),
            cont_b: auto_g(s.cont_b),
            bulge_a: bulge(s.bulge_a),
            bulge_b: bulge(s.bulge_b),
            spans_u: spans_disp(s.u),
            spans_v: spans_disp(s.v),
            degree: s
                .degree
                .map(|d| d.to_string())
                .unwrap_or_else(|| "Auto".into()),
            status,
        });
    }

    /// Resolve the live preview surface for the running LoopFill/Square
    /// command, cached by picks+options so unrelated frames do not
    /// re-solve. Failures clear the preview silently - the refusal is
    /// reported by name when the user actually builds.
    fn update_patch_preview(&mut self) {
        let s = self.shapec_sticky.patch.clone();
        if s.method != 1 && s.method != 2 {
            self.hud.patch_preview = None;
            self.hud.patch_preview_key = None;
            return;
        }
        let Some(run) = &self.shapec else {
            self.hud.patch_preview = None;
            self.hud.patch_preview_key = None;
            return;
        };
        let (names, edges) = (run.picked.clone(), run.edges.clone());
        let key = format!(
            "{names:?}|{edges:?}|{}|{}|{:?}|{:?}|{:?}|{:?}|{}|{}|{:?}|{}",
            s.method,
            s.continuity,
            s.cont_a,
            s.cont_b,
            s.bulge_a,
            s.bulge_b,
            s.u,
            s.v,
            s.degree,
            s.reverse_pairing
        );
        if self.hud.patch_preview_key.as_deref() == Some(key.as_str()) {
            return;
        }
        self.hud.patch_preview_key = Some(key);
        self.hud.patch_preview = None;
        let ins = match self.patch_classify(&names) {
            Ok(x) => x,
            Err(_) => return,
        };
        if !ins.points.is_empty() {
            return;
        }
        let edge_inputs = match self.patch_edge_inputs(&edges) {
            Ok(x) => x,
            Err(_) => return,
        };
        if ins.curves.is_empty() && ins.surfaces.is_empty() && edge_inputs.is_empty() {
            return;
        }
        let tol = super::effects_sweeps::refit_tolerance(self.history.authority.as_ref());
        let mut input = patch_method_input(&s, &ins.curves, &ins.surfaces, &edge_inputs, tol);
        input["method"] = json!(if s.method == 2 { "square" } else { "loopfill" });
        if let Ok((vals, report)) = fit_preview(&input) {
            self.hud.patch_preview = parse_patch_preview(&vals, report);
        }
    }

    /// Iso-line preview of the solved patch surface, projected per pane
    /// into the PREVIEW band like the guide placement preview.
    pub(super) fn patch_preview_marks(
        &self,
        marks: &mut crate::ui::Marks,
        cams: &[&crate::camera::Camera],
    ) {
        let Some(pv) = &self.hud.patch_preview else {
            return;
        };
        let surf = pv;
        let seg = 16usize;
        for cam in cams {
            for fixed in 0..=8usize {
                let t = f64::from(fixed as u32) / 8.0;
                for dir in 0..2 {
                    let mut last: Option<(f64, f64)> = None;
                    for k in 0..=seg {
                        let u = f64::from(k as u32) / seg as f64;
                        let p = if dir == 0 {
                            preview_eval(surf, t, u)
                        } else {
                            preview_eval(surf, u, t)
                        };
                        let pr = crate::snap::project(cam, p);
                        if let (Some(a), Some(b)) = (last, pr) {
                            if let Some(s2) = super::clip(cam, a, b) {
                                marks.preview.push(s2);
                            }
                        }
                        last = pr;
                    }
                }
            }
        }
    }

    /// Double-click on a recorded Patch/BlendSrf surface: reopen it in
    /// edit mode with its recorded options and inputs (live preview
    /// included); Enter rebuilds and replaces it, Esc cancels leaving
    /// it untouched. Inputs that no longer exist refuse by name.
    pub(super) fn edit_patch_on_double_click(&mut self) -> Option<Changed> {
        let ids = self.selected_ids();
        if ids.len() != 1 {
            return None;
        }
        let target = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| narwhal_host_document::Id(o.id) == ids[0])?;
        let target_name = target.id_string();
        let rec = self.scene.doc.patch_records.get(&target_name)?.clone();
        for n in rec.names.iter().chain(rec.edges.iter().map(|e| &e.0)) {
            if !self.scene.doc.objects.iter().any(|o| o.id_string() == *n) {
                self.hud.cmd.message(format!(
                    "Patch: cannot edit {target_name}: input {n} is no longer in the document"
                ));
                return Some(Changed {
                    redraw: true,
                    ..Default::default()
                });
            }
        }
        {
            let s = &mut self.shapec_sticky.patch;
            s.method = rec.method;
            s.continuity = rec.continuity;
            s.cont_a = rec.cont_a;
            s.cont_b = rec.cont_b;
            s.bulge_a = rec.bulge_a;
            s.bulge_b = rec.bulge_b;
            s.u = rec.u;
            s.v = rec.v;
            s.degree = rec.degree;
            s.reverse_pairing = rec.reverse_pairing;
            s.blend_srf = rec.blend_srf;
        }
        let keys: Vec<u128> = rec
            .names
            .iter()
            .filter_map(|n| {
                self.scene
                    .doc
                    .objects
                    .iter()
                    .position(|o| o.id_string() == *n)
                    .map(|i| i as u128)
            })
            .collect();
        self.set_selected(&keys);
        self.sel_parts = rec
            .edges
            .iter()
            .filter_map(|(n, e)| {
                self.scene
                    .doc
                    .objects
                    .iter()
                    .find(|o| o.id_string() == *n)
                    .map(|o| {
                        (
                            u128::from_le_bytes(o.id),
                            narwhal_host_select::PartKind::Edge,
                            *e,
                        )
                    })
            })
            .collect();
        let c = self.shapec_command(if rec.blend_srf { "BlendSrf" } else { "Patch" })?;
        if let Some(run) = &mut self.shapec {
            run.edit_target = Some(target_name.clone());
        }
        self.hud.cmd.message(format!(
            "Patch: editing {target_name} - Enter rebuilds, Esc cancels"
        ));
        Some(c)
    }

    /// A press on the tool window (window pixels, y down): handled here and
    /// never reaching the viewport pick. `None` = the press misses the window.
    pub(super) fn patch_tool_press(&mut self, x: f64, y: f64) -> Option<Changed> {
        self.hud.patch_tool_view.as_ref()?;
        let rect = self.hud.patch_tool_rect?;
        if x < rect[0] || y < rect[1] || x >= rect[0] + rect[2] || y >= rect[1] + rect[3] {
            return None;
        }
        let scale = self.hud.chrome_state.scale.max(0.5);
        let act = crate::ui::patch_tool_rows(rect, scale)
            .into_iter()
            // Reverse: the Close button sits inside the Title row's rect and
            // is pushed after it, so the last match wins there.
            .rev()
            .find(|(r, _)| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3])
            .map(|(_, a)| a);
        let redraw = Changed {
            redraw: true,
            ..Default::default()
        };
        Some(match act {
            Some(crate::ui::PatchToolAct::Title) => {
                self.hud.patch_tool_drag = Some((x - rect[0], y - rect[1]));
                redraw
            }
            Some(crate::ui::PatchToolAct::Close) => {
                let _ = option("ToolWindow=Off", &mut self.shapec_sticky.patch);
                self.sync_patch_tool();
                redraw
            }
            Some(crate::ui::PatchToolAct::Build) => {
                let c = self.type_text("\n");
                self.sync_patch_tool();
                c
            }
            Some(crate::ui::PatchToolAct::Cancel) => {
                let c = self.type_text("\u{1b}");
                self.sync_patch_tool();
                c
            }
            Some(a) => self.patch_tool_apply(a),
            // On the window but no control: swallow (never pick behind it).
            None => redraw,
        })
    }

    /// One tool-window control: the SAME option word the command line would
    /// take, through [`option`], so refusals and effects match exactly.
    fn patch_tool_apply(&mut self, act: crate::ui::PatchToolAct) -> Changed {
        use crate::ui::PatchToolAct as A;
        let s = &self.shapec_sticky.patch;
        let word: String = match act {
            A::Method => {
                format!(
                    "Method={}",
                    ["LoopFill", "Square", "Plate"][s.method as usize]
                )
            }
            A::Continuity => format!("Continuity=G{}", (s.continuity + 1) % 3),
            A::ContinuityA => {
                let next = match s.cont_a {
                    None => Some(0),
                    Some(2) => None,
                    Some(c) => Some(c + 1),
                };
                match next {
                    None => "ContinuityA=Auto".into(),
                    Some(c) => format!("ContinuityA=G{c}"),
                }
            }
            A::ContinuityB => {
                let next = match s.cont_b {
                    None => Some(0),
                    Some(2) => None,
                    Some(c) => Some(c + 1),
                };
                match next {
                    None => "ContinuityB=Auto".into(),
                    Some(c) => format!("ContinuityB=G{c}"),
                }
            }
            A::SpansUMinus | A::SpansUPlus | A::SpansUValue => {
                let d = if act == A::SpansUMinus { -1 } else { 1 };
                spans_word("USpans", s.u, d)
            }
            A::SpansVMinus | A::SpansVPlus | A::SpansVValue => {
                let d = if act == A::SpansVMinus { -1 } else { 1 };
                spans_word("VSpans", s.v, d)
            }
            A::DegreeMinus | A::DegreePlus | A::DegreeValue => {
                let d = if act == A::DegreeMinus { -1 } else { 1 };
                degree_word(s.degree, d)
            }
            A::BulgeAMinus | A::BulgeAPlus | A::BulgeAValue => {
                let d = if act == A::BulgeAMinus { -0.25 } else { 0.25 };
                bulge_word("BulgeA", s.bulge_a, d)
            }
            A::BulgeBMinus | A::BulgeBPlus | A::BulgeBValue => {
                let d = if act == A::BulgeBMinus { -0.25 } else { 0.25 };
                bulge_word("BulgeB", s.bulge_b, d)
            }
            // Handled in patch_tool_press; unreachable here.
            A::Title | A::Close | A::Status | A::Build | A::Cancel => {
                return Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
        };
        if let Err(e) = option(&word, &mut self.shapec_sticky.patch) {
            self.hud.cmd.message(e);
        }
        self.shapec_ask();
        self.sync_patch_tool();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }
}

/// A spans stepper word: cycles the ladder [Auto, 4, 6, 8, 10, 12, 16, 20,
/// 28, 35] so Auto stays one step away in both directions.
fn spans_word(key: &str, cur: u32, dir: i32) -> String {
    const LADDER: [u32; 10] = [0, 4, 6, 8, 10, 12, 16, 20, 28, 35];
    let idx = LADDER.iter().position(|&n| n == cur).unwrap_or(4) as i32;
    let next = LADDER[(idx + dir).rem_euclid(LADDER.len() as i32) as usize];
    if next == 0 {
        format!("{key}=Auto")
    } else {
        format!("{key}={next}")
    }
}

/// A degree stepper word: cycles [Auto, 3, 4, 5, 6, 7] (Square only).
fn degree_word(cur: Option<u8>, dir: i32) -> String {
    const LADDER: [u8; 6] = [0, 3, 4, 5, 6, 7];
    let idx = LADDER
        .iter()
        .position(|&n| n == cur.unwrap_or(0))
        .unwrap_or(0) as i32;
    let next = LADDER[(idx + dir).rem_euclid(LADDER.len() as i32) as usize];
    if next == 0 {
        "Degree=Auto".into()
    } else {
        format!("Degree={next}")
    }
}

/// A bulge stepper word: current (Auto = 1) plus `d`, clamped to >= 0.05 and
/// rounded to cents so the prompt and the window always agree.
fn bulge_word(key: &str, cur: Option<f64>, d: f64) -> String {
    let v = ((cur.unwrap_or(1.0) + d) * 100.0).round() / 100.0;
    let v = v.max(0.05);
    format!(
        "{key}={}",
        narwhal_pure_core::coords_message::py_format_g(v)
    )
}

/// A Patch build in flight: the record to store on its created object
/// (and the edited surface it replaces, when editing by double-click).
pub(super) struct PendingPatch {
    pub(super) record: crate::document::PatchRecord,
    pub(super) edit_target: Option<String>,
}

/// Classified Patch inputs: JSON profiles of the picked objects.
struct PatchInputs {
    curves: Vec<Value>,
    surfaces: Vec<Value>,
    points: Vec<Value>,
    color: Option<[u8; 4]>,
}

/// The geometry_core input for a LoopFill/Square run from classified
/// inputs (shared by the build path and the live preview).
fn patch_method_input(
    s: &Sticky,
    curves: &[Value],
    surfaces: &[Value],
    edge_inputs: &[Value],
    tol: f64,
) -> Value {
    let cont = ["G0", "G1", "G2"][s.continuity as usize];
    let mut input = if s.method == 2 {
        // Square: spans/degree auto from the continuity (USpans and
        // VSpans do not apply) unless a Degree override is set.
        json!({"curves": curves, "surfaces": surfaces, "edges": edge_inputs,
            "tol": tol, "continuity": cont})
    } else {
        json!({"curves": curves, "surfaces": surfaces, "edges": edge_inputs,
            "tol": tol,
            "cvs_u": if s.u == 0 { 0 } else { s.u + 5 },
            "cvs_v": if s.v == 0 { 0 } else { s.v + 5 },
            "degree": 5, "continuity": cont, "fair": 1.0})
    };
    if let Some(ca) = s.cont_a {
        input["continuity_a"] = json!(["G0", "G1", "G2"][ca as usize]);
    }
    if let Some(cb) = s.cont_b {
        input["continuity_b"] = json!(["G0", "G1", "G2"][cb as usize]);
    }
    if s.method == 2 {
        if let Some(d) = s.degree {
            input["degree_u"] = json!(d);
            input["degree_v"] = json!(d);
        }
    }
    if s.reverse_pairing {
        input["reverse_pairing"] = json!(true);
    }
    if let Some(ba) = s.bulge_a {
        input["bulge_a"] = json!(ba);
    }
    if let Some(bb) = s.bulge_b {
        input["bulge_b"] = json!(bb);
    }
    input
}

impl App {
    /// The starting-surface step typed: an object's name picks it; Enter cancels.
    pub(super) fn patch_start_typed(&mut self, word: &str) -> Changed {
        if word.is_empty() {
            return self
                .shapec_hole_end("Patch: no starting surface picked. Nothing was changed.".into());
        }
        let found = self.scene.doc.objects.iter().any(|o| o.id_string() == word);
        let picked = self
            .shapec
            .as_ref()
            .map(|r| r.picked.clone())
            .unwrap_or_default();
        if !found || picked.iter().any(|p| p == word) {
            self.hud.cmd.message(format!(
                "Patch: {word}: pick a surface that is not an input"
            ));
            self.shapec_ask();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let edges = self
            .shapec
            .as_ref()
            .map(|r| r.edges.clone())
            .unwrap_or_default();
        self.patch_run(picked, Some(word.to_string()), edges)
    }

    /// A viewport click for Patch with Method=LoopFill/Square: if a surface
    /// edge is under the cursor, pick it (highlighted) and report the count;
    /// `None` lets the caller fall back to picking whole objects (curves).
    pub(super) fn patch_edge_click(&mut self, x: f64, y: f64) -> Option<Changed> {
        let (name, line) = self.edge_at(x, y)?;

        let k = self
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id_string() == name)?;
        let oid = self.scene.doc.objects[k].id;
        let edge = self
            .scene
            .exact
            .get(&oid)?
            .edge_ids
            .get(line - 1)
            .copied()?;
        let shown = self.object_display_name(k);
        let switched = self.shapec_sticky.patch.method == 0;
        let (already, count) = {
            let r = self.shapec.as_mut()?;
            let already = r.edges.contains(&(name.clone(), edge));
            if !already {
                r.edges.push((name.clone(), edge));
            }
            (already, r.edges.len())
        };
        if switched && !already {
            self.shapec_sticky.patch.method = 1;
        }
        if already {
            self.hud.cmd.message(format!(
                "Patch: that edge of {shown} is already picked ({count} edges)"
            ));
            return Some(super::exactcmds::quiet());
        }
        let part = (
            u128::from_le_bytes(oid),
            narwhal_host_select::PartKind::Edge,
            edge,
        );
        if !self.sel_parts.contains(&part) {
            self.sel_parts.push(part);
        }
        if switched && !already {
            self.hud.cmd.message(format!(
                "Patch: edge of {shown} picked ({count} edges) -- Method=LoopFill; \
                 click the edges around the opening, then Enter"
            ));
        } else {
            self.hud
                .cmd
                .message(format!("Patch: edge of {shown} picked ({count} edges)"));
        }
        Some(Changed {
            upload: true,
            ..super::exactcmds::quiet()
        })
    }

    /// The exact (BinTools) shape of a surface object.
    fn patch_shape(&self, id: [u8; 16]) -> Result<Vec<u8>, String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        (a.doc.exact_shape_of(narwhal_host_document::Id(id)))
            .map(|b| b.to_vec())
            .map_err(|e| format!("has no exact shape: {}", e.message().trim()))
    }

    /// Fits the patch through `names` (the plate fit runs on the exact worker), deformed
    /// from `start` when given. `edges` are picked surface edges (object id,
    /// OCCT edge index) for Method=LoopFill/Square.
    /// Classify picked objects into patch inputs, refusing by name on
    /// anything unusable (the caller ends the command with the message).
    fn patch_classify(&self, names: &[String]) -> Result<PatchInputs, String> {
        let mut curves = Vec::new();
        let mut points = Vec::new();
        let mut surfaces = Vec::new();
        let mut color = None;
        for n in names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| o.id_string() == *n) else {
                return Err(format!("Patch: {n}: no longer in the document"));
            };
            color.get_or_insert(o.color);
            match &o.geometry {
                Geometry::Curve(c) => curves.push(super::curve_profile(c)),
                Geometry::Point(pt) => points.push(json!(pt)),
                Geometry::Mesh { vertices, .. } => {
                    points.extend(vertices.iter().map(|pt| json!(pt)))
                }
                // A point cloud: each of its points, exactly as a point object would be.
                Geometry::Points(ps) => points.extend(ps.iter().map(|pt| json!(pt))),
                Geometry::Solid(_) | Geometry::Brep { .. } => match self.patch_shape(o.id) {
                    Ok(b) => surfaces.push(super::intersect::native_master_recipe(&b)),
                    Err(e) => return Err(format!("Patch: {n}: {e}. Nothing was changed.")),
                },
                _ => {
                    return Err(format!(
                        "Patch: only curves, points, meshes and surfaces can be patched ({n}). \
                         Nothing was changed."
                    ))
                }
            }
        }
        Ok(PatchInputs {
            curves,
            surfaces,
            points,
            color,
        })
    }

    /// The starting-surface JSON value (Null when none) and the objects
    /// to remove after a successful fit.
    fn patch_start_value(
        &self,
        start: &Option<String>,
        delete: bool,
    ) -> Result<(Value, Vec<String>), String> {
        let mut remove = Vec::new();
        let value = match start {
            None => Value::Null,
            Some(n) => {
                let o = self.scene.doc.objects.iter().find(|o| o.id_string() == *n);
                let Some(o) =
                    o.filter(|o| matches!(o.geometry, Geometry::Solid(_) | Geometry::Brep { .. }))
                else {
                    return Err(format!(
                        "Patch: the starting surface ({n}) must be a surface. Nothing was changed."
                    ));
                };
                match self.patch_shape(o.id) {
                    Ok(b) => {
                        if delete {
                            remove.push(n.clone());
                        }
                        super::intersect::native_master_recipe(&b)
                    }
                    Err(e) => return Err(format!("Patch: {n}: {e}. Nothing was changed.")),
                }
            }
        };
        Ok((value, remove))
    }

    /// Picked surface edges as geometry inputs (one sampled side each).
    fn patch_edge_inputs(&self, edges: &[(String, u32)]) -> Result<Vec<Value>, String> {
        let mut edge_inputs: Vec<Value> = Vec::new();
        for (ename, eidx) in edges {
            let Some(o) = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == *ename)
            else {
                return Err(format!("Patch: {ename}: no longer in the document"));
            };
            if !matches!(o.geometry, Geometry::Solid(_) | Geometry::Brep { .. }) {
                return Err(format!(
                    "Patch: {ename} is not a surface (picked edges come from surfaces)"
                ));
            }
            match self.patch_shape(o.id) {
                Ok(b) => edge_inputs.push(json!({
                    "surface": super::intersect::native_master_recipe(&b),
                    "edge": eidx,
                })),
                Err(e) => return Err(format!("Patch: {ename}: {e}")),
            }
        }
        Ok(edge_inputs)
    }

    pub(super) fn patch_run(
        &mut self,
        names: Vec<String>,
        start: Option<String>,
        edges: Vec<(String, u32)>,
    ) -> Changed {
        let what = "Patch";
        let s = self.shapec_sticky.patch.clone();
        let edit_target = self.shapec.as_ref().and_then(|r| r.edit_target.clone());
        let ins = match self.patch_classify(&names) {
            Ok(x) => x,
            Err(e) => return self.shapec_hole_end(e),
        };
        let PatchInputs {
            curves,
            surfaces,
            points,
            color,
        } = ins;
        let (start, remove) = match self.patch_start_value(&start, s.delete) {
            Ok(x) => x,
            Err(e) => return self.shapec_hole_end(e),
        };
        if curves.is_empty() && surfaces.is_empty() && points.len() < 3 && edges.is_empty() {
            return self.shapec_hole_end(format!(
                "{what}: pick at least one curve or surface, or three points. Nothing was changed."
            ));
        }
        let tol = super::effects_sweeps::refit_tolerance(self.history.authority.as_ref());
        let (hc, hp, he) = (
            !curves.is_empty() || !surfaces.is_empty(),
            !points.is_empty(),
            !surfaces.is_empty(),
        );
        if s.method == 1 || s.method == 2 {
            // Trimmed loop fill (method 1) and Square (method 2,
            // four-sided untrimmed): the picked curves/surfaces' edges are
            // the boundary; curve sides are G0, surface sides take
            // Continuity. Points, meshes, point clouds and a starting
            // surface are refused by name.
            let mname = if s.method == 2 { "Square" } else { "LoopFill" };
            // Picked surface edges: each contributes its own sampled side.
            let edge_inputs = match self.patch_edge_inputs(&edges) {
                Ok(x) => x,
                Err(e) => return self.shapec_hole_end(e),
            };
            if !points.is_empty() {
                return self.shapec_hole_end(format!(
                    "{what}: Method={mname} takes the boundary's curves and surfaces only \
                     (points, meshes and point clouds are not supported yet). \
                     Nothing was changed."
                ));
            }
            if !start.is_null() {
                return self.shapec_hole_end(format!(
                    "{what}: Method={mname} does not take a starting surface. \
                     Nothing was changed."
                ));
            }
            if curves.is_empty() && surfaces.is_empty() && edge_inputs.is_empty() {
                return self.shapec_hole_end(format!(
                    "{what}: Method={mname} needs the boundary's curves, surfaces or \
                     picked edges. Nothing was changed."
                ));
            }
            if s.method == 1 && (s.u > 35 || s.v > 35) {
                return self.shapec_hole_end(format!(
                    "{what}: Method=LoopFill CVs are USpans/VSpans + 5 (degree 5), \
                     at most 40. Nothing was changed."
                ));
            }
            let has_surfaces = !surfaces.is_empty();
            let mut input = patch_method_input(&s, &curves, &surfaces, &edge_inputs, tol);
            let target = names
                .first()
                .cloned()
                .or_else(|| edges.first().map(|e| e.0.clone()))
                .expect("a boundary input was picked");
            self.shapec_set_target(target);
            let color = color.unwrap_or(crate::edit::DEFAULT_COLOR);
            let continuity = s.continuity;
            let square = s.method == 2;
            let remove_edit: Vec<String> = edit_target.clone().into_iter().collect();
            self.pending_patch = Some(PendingPatch {
                record: crate::document::PatchRecord {
                    names: names.clone(),
                    edges: edges.clone(),
                    method: s.method,
                    continuity: s.continuity,
                    cont_a: s.cont_a,
                    cont_b: s.cont_b,
                    bulge_a: s.bulge_a,
                    bulge_b: s.bulge_b,
                    u: s.u,
                    v: s.v,
                    degree: s.degree,
                    reverse_pairing: s.reverse_pairing,
                    blend_srf: s.blend_srf,
                },
                edit_target: edit_target.clone(),
            });
            let build: super::boolean_bg::Build = Box::new(move || {
                let (bytes, report) = if square {
                    fit_square(&input).map_err(|e| format!("{what}: {e}. Nothing was changed."))?
                } else {
                    fit_loopfill(&input)
                        .map_err(|e| format!("{what}: {e}. Nothing was changed."))?
                };
                let face = super::intersect::native_master_recipe(&bytes);
                Ok(super::boolean_bg::Built {
                    made: vec![super::exact_solid(what, face)?],
                    remove: remove_edit,
                    color,
                    extra: None,
                    suffix: Some(if square {
                        message_square(&report)
                    } else {
                        message_loopfill(&report, has_surfaces, continuity)
                    }),
                })
            });
            return self.shapec_spawn_or_publish(what, build);
        }
        if !edges.is_empty() {
            self.hud.cmd.message(
                "Patch: picked edges are used by Method=LoopFill/Square only (ignored by the plate fit)"
                    .to_string(),
            );
        }
        let input = json!({"curves": curves, "points": points, "surfaces": surfaces,
            "start": start,
            "spans_u": s.u,
            "spans_v": s.v,
            "tangency": s.tangency,
            "trim": s.trim, "tol": tol, "stiffness": s.stiffness,
            "sample_spacing": s.spacing, "preserve": s.preserve && !start.is_null()});
        if names.is_empty() {
            return self.shapec_hole_end(format!(
                "{what}: pick at least one curve or surface, or three points. Nothing was changed."
            ));
        }
        self.shapec_set_target(names[0].clone());
        let color = color.unwrap_or(crate::edit::DEFAULT_COLOR);
        let build: super::boolean_bg::Build = Box::new(move || {
            let (bytes, report) =
                fit(&input).map_err(|e| format!("{what}: {e}. Nothing was changed."))?;
            let face = super::intersect::native_master_recipe(&bytes);
            Ok(super::boolean_bg::Built {
                made: vec![super::exact_solid(what, face)?],
                remove,
                color,
                extra: None,
                suffix: Some(message(&report, hc, hp, he)),
            })
        });
        self.shapec_spawn_or_publish(what, build)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "exact")]
    use super::super::tests::{app, typed};
    use super::*;
    #[cfg(feature = "exact")]
    use crate::document::NurbsCurve;

    #[test]
    #[test]
    fn options_auto_spans_and_degree() {
        let mut s = Sticky::default();
        option("USpans=Auto", &mut s).unwrap();
        assert_eq!(s.u, 0);
        option("VSpans=Auto", &mut s).unwrap();
        assert_eq!(s.v, 0);
        assert!(option("USpans=0", &mut s).is_err());
        option("Degree=5", &mut s).unwrap();
        assert_eq!(s.degree, Some(5));
        option("Degree=Auto", &mut s).unwrap();
        assert_eq!(s.degree, None);
        assert!(option("Degree=9", &mut s).is_err());
        option("ReversePairing=On", &mut s).unwrap();
        assert!(s.reverse_pairing);
        option("ReversePairing", &mut s).unwrap();
        assert!(!s.reverse_pairing);
        assert!(
            prompt(&s, true, 0).contains("USpans=Auto "),
            "{}",
            prompt(&s, true, 0)
        );
    }

    fn options_toggle_set_and_refuse_by_name() {
        let mut s = Sticky::default();
        option("USpans=4", &mut s).unwrap();
        option("vspans=7", &mut s).unwrap();
        option("AdjustTangency", &mut s).unwrap();
        option("AutomaticTrim=No", &mut s).unwrap();
        option("Stiffness=1", &mut s).unwrap();
        option("Stiffness=250", &mut s).unwrap();
        option("DeleteInput", &mut s).unwrap();
        assert_eq!((s.u, s.v, s.tangency, s.trim), (4, 7, true, false));
        assert_eq!((s.stiffness, s.delete), (250.0, true));
        assert!(
            prompt(&s, false, 0).contains("Stiffness=250 "),
            "{}",
            prompt(&s, false, 0)
        );
        assert!(option("Stiffness=0.5", &mut s)
            .unwrap_err()
            .contains("Stiffness must be"));
        assert_eq!(s.stiffness, 250.0);
        assert!(option("USpans=0", &mut s).is_err());
        assert!(option("PointSpacing=1", &mut s)
            .unwrap_err()
            .contains("not implemented yet"));
        assert_eq!((s.u, s.v), (4, 7), "a refusal changes nothing");
    }

    #[test]
    fn spacing_preserve_and_pull_options() {
        let mut s = Sticky::default();
        assert!(prompt(&s, true, 0).contains("SamplePointSpacing=Auto "));
        option("SamplePointSpacing=0.5", &mut s).unwrap();
        assert_eq!(s.spacing, Some(0.5));
        assert!(prompt(&s, false, 0).contains("SamplePointSpacing=0.5 "));
        assert!(option("SamplePointSpacing=0", &mut s).is_err());
        assert_eq!(s.spacing, Some(0.5));
        option("SamplePointSpacing=Auto", &mut s).unwrap();
        assert_eq!(s.spacing, None);
        option("PreserveEdges", &mut s).unwrap();
        assert!(s.preserve && prompt(&s, false, 0).contains("PreserveEdges=Yes "));
        let e = option("StartingSurfacePull=5", &mut s).unwrap_err();
        assert!(
            e.contains("StartingSurfacePull is not implemented yet"),
            "{e}"
        );
    }

    /// SamplePointSpacing reaches the plate: a coarse spacing (8 samples per line, the
    /// MEASURED minimum) fits the saddle's boundary worse than a fine one (the sample count is reported).
    #[cfg(feature = "exact")]
    #[test]
    fn sample_point_spacing_reaches_the_fit() {
        let dev = |spacing: &str| {
            let mut a = app();
            saddle(&mut a);
            typed(
                &mut a,
                &format!("Patch\nSamplePointSpacing={spacing}\nAutomaticTrim=No\n\n"),
            );
            let t = a.hud.cmd.transcript();
            let l = t
                .iter()
                .find(|l| l.starts_with("Patch: 1 surface created"))
                .unwrap_or_else(|| panic!("{t:?}"))
                .clone();
            l
        };
        let (fine, coarse) = (dev("0.25"), dev("100"));
        // 4 boundary lines at the 8-point minimum (MEASURED help) = 32.
        assert!(coarse.ends_with("(32 curve sample points)"), "{coarse}");
        assert!(!fine.ends_with("(32 curve sample points)"), "{fine}");
    }

    #[cfg(feature = "exact")]
    fn line(a: &mut App, p: [f64; 3], q: [f64; 3]) {
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Curve(NurbsCurve {
                    order: 2,
                    knots: vec![0.0, 1.0],
                    cvs: vec![p[0], p[1], p[2], 1.0, q[0], q[1], q[2], 1.0],
                    rational: false,
                }),
            )
            .unwrap();
    }

    #[cfg(feature = "exact")]
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// The saddle z = x*y/10: four boundary lines and a centre point (5, 5, 4) raised
    /// 1.5 above the saddle (the plate through the lines alone meets (5, 5) near 2.5).
    #[cfg(feature = "exact")]
    fn saddle(a: &mut App) {
        a.ensure_authority().unwrap();
        let z = |x: f64, y: f64| [x, y, x * y / 10.0];
        let c = [z(0., 0.), z(10., 0.), z(10., 10.), z(0., 10.)];
        for i in 0..4 {
            line(a, c[i], c[(i + 1) % 4]);
        }
        a.history
            .add(&mut a.scene.doc, Geometry::Point([5.0, 5.0, 4.0]))
            .unwrap();
        a.sync();
        a.scene.selected = (0..5).collect();
    }

    /// A point cloud is patched through like point objects: the saddle with its centre
    /// point given as a one-point cloud makes the same raised face, in one Undo step.
    #[cfg(feature = "exact")]
    #[test]
    fn a_point_cloud_is_patched_through_like_points() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let z = |x: f64, y: f64| [x, y, x * y / 10.0];
        let c = [z(0., 0.), z(10., 0.), z(10., 10.), z(0., 10.)];
        for i in 0..4 {
            line(&mut a, c[i], c[(i + 1) % 4]);
        }
        let archive =
            narwhal_host_document::build::point_cloud(&[[5.0, 5.0, 4.0]], None, None).unwrap();
        a.history.authority.as_mut().unwrap().pending_archives = vec![archive].into();
        a.history
            .replace(
                &mut a.scene.doc,
                &[],
                vec![Geometry::Points(vec![[5.0, 5.0, 4.0]])],
                [0; 4],
            )
            .unwrap();
        a.history
            .authority
            .as_mut()
            .unwrap()
            .pending_archives
            .clear();
        a.sync();
        a.scene.selected = (0..5).collect();
        let n = undos(&a);
        typed(&mut a, "Patch\n\n");
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter().any(|l| l.starts_with("Patch: 1 surface created")),
            "{t:?}"
        );
        assert_eq!(undos(&a), n + 1);
        let Geometry::Solid(s) = &a.scene.doc.objects[5].geometry else {
            panic!()
        };
        let bytes = crate::exact::brep_bytes(s).unwrap();
        let f = crate::exact::nearest_face_frame(&bytes, [5.0, 5.0, 4.0])
            .unwrap()
            .unwrap();
        let d =
            ((f[0][0] - 5.0).powi(2) + (f[0][1] - 5.0).powi(2) + (f[0][2] - 4.0).powi(2)).sqrt();
        assert!(d < 1e-2, "the cloud point is {d} from the patch");
    }

    #[test]
    fn method_and_continuity_options() {
        let mut s = Sticky::default();
        option("Method=LoopFill", &mut s).unwrap();
        assert_eq!(s.method, 1);
        assert!(prompt(&s, true, 0).contains("Method=LoopFill "));
        option("Method=Square", &mut s).unwrap();
        assert_eq!(s.method, 2);
        assert!(prompt(&s, true, 0).contains("Method=Square "));
        assert!(prompt(&s, true, 0).contains("Continuity=G1 "));
        option("Continuity=G2", &mut s).unwrap();
        assert_eq!(s.continuity, 2);
        option("ContinuityA=G0", &mut s).unwrap();
        option("ContinuityB=G2", &mut s).unwrap();
        assert_eq!((s.cont_a, s.cont_b), (Some(0), Some(2)));
        assert!(prompt(&s, true, 0).contains("ContinuityA=G0 "));
        assert!(prompt(&s, true, 0).contains("ContinuityB=G2 "));
        option("ContinuityA=Auto", &mut s).unwrap();
        assert_eq!(s.cont_a, None);
        option("BulgeA=1.5", &mut s).unwrap();
        assert_eq!(s.bulge_a, Some(1.5));
        assert!(option("BulgeA=0", &mut s).is_err());
        assert_eq!(s.bulge_a, Some(1.5), "a refusal changes nothing");
        option("Bulge=2", &mut s).unwrap();
        assert_eq!((s.bulge_a, s.bulge_b), (Some(2.0), Some(2.0)));
        option("Continuity=Tangency", &mut s).unwrap();
        assert_eq!(s.continuity, 1);
        assert!(option("Continuity=G9", &mut s).is_err());
        assert_eq!(s.continuity, 1, "a refusal changes nothing");
        option("ToolWindow=Off", &mut s).unwrap();
        assert!(!s.tool_window);
        assert!(prompt(&s, true, 0).contains("ToolWindow=No "));
        option("ToolWindow", &mut s).unwrap();
        assert!(s.tool_window, "bare ToolWindow toggles back on");
        option("Method=Plate", &mut s).unwrap();
        assert_eq!(s.method, 0);
    }

    /// Method=LoopFill over the saddle's four boundary lines: ONE trimmed face,
    /// ONE Undo record, reported as the loop fill.
    #[cfg(feature = "exact")]
    #[test]
    fn a_loopfill_square_is_one_trimmed_face() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let z = |x: f64, y: f64| [x, y, x * y / 10.0];
        let c = [z(0., 0.), z(10., 0.), z(10., 10.), z(0., 10.)];
        for i in 0..4 {
            line(&mut a, c[i], c[(i + 1) % 4]);
        }
        a.sync();
        a.scene.selected = (0..4).collect();
        typed(&mut a, "Patch\nMethod=LoopFill\n\n");
        let t = a.hud.cmd.transcript();
        let l = t
            .iter()
            .find(|l| l.starts_with("Patch (loop fill): 1 trimmed surface created"))
            .unwrap_or_else(|| panic!("{t:?}"));
        assert!(l.contains("degree 5"), "{l}");
        assert_eq!(a.scene.doc.objects.len(), 5);
        let Geometry::Solid(s) = &a.scene.doc.objects[4].geometry else {
            panic!("{:?}", a.hud.cmd.transcript())
        };
        let i = crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap();
        assert_eq!(i.kinds.iter().sum::<u64>(), 1, "one face: {:?}", i.kinds);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 4);
    }

    /// Method=Square over the saddle's four boundary lines: ONE untrimmed
    /// face, ONE Undo record.
    #[cfg(feature = "exact")]
    #[test]
    fn a_square_patch_is_one_untrimmed_face() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let z = |x: f64, y: f64| [x, y, x * y / 10.0];
        let c = [z(0., 0.), z(10., 0.), z(10., 10.), z(0., 10.)];
        for i in 0..4 {
            line(&mut a, c[i], c[(i + 1) % 4]);
        }
        a.sync();
        a.scene.selected = (0..4).collect();
        typed(&mut a, "Patch\nMethod=Square\n\n");
        let t = a.hud.cmd.transcript();
        let l = t
            .iter()
            .find(|l| l.starts_with("Patch (Square): 1 surface created"))
            .unwrap_or_else(|| panic!("{t:?}"));
        assert!(l.contains("boundary fit within"), "{l}");
        assert_eq!(a.scene.doc.objects.len(), 5);
        let Geometry::Solid(s) = &a.scene.doc.objects[4].geometry else {
            panic!("{:?}", a.hud.cmd.transcript())
        };
        let i = crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap();
        assert_eq!(i.kinds.iter().sum::<u64>(), 1, "one face: {:?}", i.kinds);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 4);
    }

    /// Surface edges selected before the command (sel_parts) seed the
    /// LoopFill loop: the box's four top edges fill its top opening.
    #[cfg(feature = "exact")]
    #[test]
    fn preselected_surface_edges_seed_the_loopfill_loop() {
        let mut a = app();
        a.ensure_authority().unwrap();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n10\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "{}",
            a.hud.cmd.transcript().join(" | ")
        );
        let oid = a.scene.doc.objects[0].id;
        let d = a.scene.exact.get(&oid).expect("displayed exact box");
        let mut seeded = 0usize;
        for (line, edge) in d.edges.iter().zip(&d.edge_ids) {
            let top = line.iter().all(|p| (p[2] - 10.0).abs() < 1e-9);
            let perimeter = line.iter().all(|p| {
                (p[0].abs() < 1e-9 || (p[0] - 10.0).abs() < 1e-9)
                    && (p[1].abs() < 1e-9 || (p[1] - 10.0).abs() < 1e-9)
            });
            let spans = line.iter().any(|p| p[0].abs() < 1e-9)
                && line.iter().any(|p| (p[0] - 10.0).abs() < 1e-9)
                || line.iter().any(|p| p[1].abs() < 1e-9)
                    && line.iter().any(|p| (p[1] - 10.0).abs() < 1e-9);
            if top && perimeter && spans {
                a.sel_parts.push((
                    u128::from_le_bytes(oid),
                    narwhal_host_select::PartKind::Edge,
                    *edge,
                ));
                seeded += 1;
            }
        }
        assert_eq!(seeded, 4, "top edges seeded");
        typed(&mut a, "Patch\nMethod=LoopFill\nContinuity=G0\n\n");
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.starts_with("Patch (loop fill): 1 trimmed surface created")),
            "{t:?}"
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Two picked edges with Method=LoopFill loft between them (untrimmed),
    /// instead of refusing the open loop.
    #[cfg(feature = "exact")]
    #[test]
    fn loopfill_two_edges_loft_between_them() {
        let mut a = app();
        a.ensure_authority().unwrap();
        line(&mut a, [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
        line(&mut a, [0.0, 10.0, 0.0], [10.0, 10.0, 0.0]);
        a.sync();
        a.scene.selected = (0..2).collect();
        typed(&mut a, "Patch\nMethod=LoopFill\n\n");
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.starts_with("Patch (loop fill): 1 surface created")),
            "{t:?}"
        );
        assert_eq!(a.scene.doc.objects.len(), 3);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// BlendSrf with two preselected box edges:
    /// first/second-edge prompts, then one lofted surface on Enter.
    #[cfg(feature = "exact")]
    #[test]
    fn blend_srf_prompts_and_builds() {
        let mut a = app();
        a.ensure_authority().unwrap();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n10\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        let oid = a.scene.doc.objects[0].id;
        let d = a.scene.exact.get(&oid).expect("displayed exact box");
        let mut seeded = 0usize;
        for (line, edge) in d.edges.iter().zip(&d.edge_ids) {
            let top = line.iter().all(|p| (p[2] - 10.0).abs() < 1e-9);
            let long_x = line.iter().any(|p| p[0].abs() < 1e-9)
                && line.iter().any(|p| (p[0] - 10.0).abs() < 1e-9);
            if top && long_x && seeded < 2 {
                a.sel_parts.push((
                    u128::from_le_bytes(oid),
                    narwhal_host_select::PartKind::Edge,
                    *edge,
                ));
                seeded += 1;
            }
        }
        assert_eq!(seeded, 2, "two top edges seeded");
        typed(&mut a, "BlendSrf\n");
        assert!(
            a.prompt().starts_with("Press Enter to build the blend"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "Continuity=Curvature\n\n");
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.starts_with("Patch (loop fill): 1 surface created")),
            "{t:?}"
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// The pop-out tool window's pure layout: every row inside the rect,
    /// the expected acts present, height accounted for.
    #[test]
    fn patch_tool_layout_rows_fit_the_window() {
        use crate::ui::{
            patch_tool_default_rect, patch_tool_height, patch_tool_rows, PatchToolAct as A,
        };
        let rect = [10.0, 20.0, 300.0, patch_tool_height(1.0)];
        let rows = patch_tool_rows(rect, 1.0);
        for (r, _) in &rows {
            assert!(r[0] >= rect[0] && r[1] >= rect[1], "{r:?} escapes top-left");
            assert!(
                r[0] + r[2] <= rect[0] + rect[2] + 1e-9,
                "{r:?} escapes right"
            );
            assert!(
                r[1] + r[3] <= rect[1] + rect[3] + 1e-9,
                "{r:?} escapes bottom"
            );
        }
        for act in [
            A::Title,
            A::Close,
            A::Method,
            A::Continuity,
            A::ContinuityA,
            A::ContinuityB,
            A::BulgeAMinus,
            A::BulgeAValue,
            A::BulgeAPlus,
            A::BulgeBMinus,
            A::BulgeBValue,
            A::BulgeBPlus,
            A::Status,
            A::Build,
            A::Cancel,
        ] {
            assert!(rows.iter().any(|(_, a)| *a == act), "{act:?} missing");
        }
        let d = patch_tool_default_rect(640.0, 400.0, 1.0);
        assert!(
            d[0] + d[2] <= 640.0 && d[1] + d[3] <= 400.0,
            "{d:?} off-window"
        );
    }

    /// BlendSrf pops the tool window out; its buttons drive the same sticky
    /// state as the command-line options, Close hides it without cancelling,
    /// ToolWindow=On brings it back, Build finishes the command.
    #[cfg(feature = "exact")]
    #[test]
    fn blend_srf_tool_window_pops_out_and_drives_options() {
        use crate::ui::{patch_tool_rows, PatchToolAct as A};
        let mut a = app();
        a.ensure_authority().unwrap();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n10\n");
        let oid = a.scene.doc.objects[0].id;
        let d = a.scene.exact.get(&oid).expect("displayed exact box");
        let mut seeded = 0usize;
        for (line, edge) in d.edges.iter().zip(&d.edge_ids) {
            let top = line.iter().all(|p| (p[2] - 10.0).abs() < 1e-9);
            let long_x = line.iter().any(|p| p[0].abs() < 1e-9)
                && line.iter().any(|p| (p[0] - 10.0).abs() < 1e-9);
            if top && long_x && seeded < 2 {
                a.sel_parts.push((
                    u128::from_le_bytes(oid),
                    narwhal_host_select::PartKind::Edge,
                    *edge,
                ));
                seeded += 1;
            }
        }
        assert_eq!(seeded, 2);
        typed(&mut a, "BlendSrf\n");
        let view = a
            .hud
            .patch_tool_view
            .clone()
            .expect("tool window popped out");
        assert_eq!(view.title, "BlendSrf");
        assert!(
            view.status.starts_with("Edges picked: 2"),
            "{}",
            view.status
        );
        let click_act = |a: &mut App, act: A| {
            let rect = a.hud.patch_tool_rect.expect("tool rect");
            let scale = a.hud.chrome_state.scale.max(0.5);
            let (r, _) = patch_tool_rows(rect, scale)
                .into_iter()
                .find(|(_, x)| *x == act)
                .expect("row present");
            a.click(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        };
        // Continuity cycles G1 -> G2 in the sticky state and the window.
        click_act(&mut a, A::Continuity);
        assert_eq!(a.shapec_sticky.patch.continuity, 2);
        assert_eq!(a.hud.patch_tool_view.as_ref().unwrap().continuity, "G2");
        // Bulge steppers: Auto(1) +0.25 (button and value box alike), -0.25.
        click_act(&mut a, A::BulgeAPlus);
        assert_eq!(a.shapec_sticky.patch.bulge_a, Some(1.25));
        click_act(&mut a, A::BulgeAValue);
        assert_eq!(a.shapec_sticky.patch.bulge_a, Some(1.5));
        click_act(&mut a, A::BulgeAMinus);
        assert_eq!(a.shapec_sticky.patch.bulge_a, Some(1.25));
        // A press on the title bar starts a drag, never a viewport pick.
        click_act(&mut a, A::Title);
        assert_eq!(a.shapec.as_ref().unwrap().edges.len(), 2);
        // Close hides the window; the command keeps running.
        click_act(&mut a, A::Close);
        assert!(a.hud.patch_tool_view.is_none());
        assert!(a.shapec.is_some(), "command still running after Close");
        // Typed option brings it back, synced.
        typed(&mut a, "ToolWindow=On\n");
        assert!(a.hud.patch_tool_view.is_some());
        // Build finishes the command like Enter and the window goes away.
        click_act(&mut a, A::Build);
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert!(a.hud.patch_tool_view.is_none());
    }

    /// Regression (GUI click): picked edges only, plate method, no objects -
    /// refused by name instead of indexing the empty object list.
    #[cfg(feature = "exact")]
    #[test]
    fn plate_with_only_picked_edges_refuses_by_name() {
        let mut a = app();
        a.ensure_authority().unwrap();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n10\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "{}",
            a.hud.cmd.transcript().join(" | ")
        );
        let oid = a.scene.doc.objects[0].id;
        let d = a.scene.exact.get(&oid).expect("displayed exact box");
        let edge = d.edge_ids[0];
        let name = a.scene.doc.objects[0].id_string();
        a.shapec_sticky.patch.method = 0;
        let _ = a.patch_run(vec![], None, vec![(name, edge)]);
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.contains("pick at least one curve or surface")),
            "{t:?}"
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{t:?}");
    }

    /// The live preview solves while Patch runs and clears on cancel.
    #[cfg(feature = "exact")]
    #[test]
    fn patch_preview_shows_while_picking_and_clears_on_cancel() {
        let mut a = app();
        a.ensure_authority().unwrap();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n10\n");
        let oid = a.scene.doc.objects[0].id;
        let d = a.scene.exact.get(&oid).expect("displayed exact box");
        let mut seeded = 0usize;
        for (line, edge) in d.edges.iter().zip(&d.edge_ids) {
            let top = line.iter().all(|p| (p[2] - 10.0).abs() < 1e-9);
            let perimeter = line.iter().all(|p| {
                (p[0].abs() < 1e-9 || (p[0] - 10.0).abs() < 1e-9)
                    && (p[1].abs() < 1e-9 || (p[1] - 10.0).abs() < 1e-9)
            });
            let spans = line.iter().any(|p| p[0].abs() < 1e-9)
                && line.iter().any(|p| (p[0] - 10.0).abs() < 1e-9)
                || line.iter().any(|p| p[1].abs() < 1e-9)
                    && line.iter().any(|p| (p[1] - 10.0).abs() < 1e-9);
            if top && perimeter && spans {
                a.sel_parts.push((
                    u128::from_le_bytes(oid),
                    narwhal_host_select::PartKind::Edge,
                    *edge,
                ));
                seeded += 1;
            }
        }
        assert_eq!(seeded, 4, "top edges seeded");
        typed(&mut a, "Patch\nMethod=LoopFill\nContinuity=G0\n");
        assert!(
            a.hud.marks.preview.len() >= 100,
            "preview iso lines drawn: {}",
            a.hud.marks.preview.len()
        );
        typed(&mut a, "\u{1b}");
        assert!(a.hud.patch_preview.is_none());
        assert!(
            a.hud.marks.preview.is_empty(),
            "preview cleared after cancel: {}",
            a.hud.marks.preview.len()
        );
    }

    /// USpans/VSpans=Auto: LoopFill picks its CV counts and still builds.
    #[cfg(feature = "exact")]
    #[test]
    fn loopfill_auto_spans_builds_the_square_loop() {
        let mut a = app();
        a.ensure_authority().unwrap();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n10\n");
        let oid = a.scene.doc.objects[0].id;
        let d = a.scene.exact.get(&oid).expect("displayed exact box");
        let mut seeded = 0usize;
        for (line, edge) in d.edges.iter().zip(&d.edge_ids) {
            let top = line.iter().all(|p| (p[2] - 10.0).abs() < 1e-9);
            let perimeter = line.iter().all(|p| {
                (p[0].abs() < 1e-9 || (p[0] - 10.0).abs() < 1e-9)
                    && (p[1].abs() < 1e-9 || (p[1] - 10.0).abs() < 1e-9)
            });
            let spans = line.iter().any(|p| p[0].abs() < 1e-9)
                && line.iter().any(|p| (p[0] - 10.0).abs() < 1e-9)
                || line.iter().any(|p| p[1].abs() < 1e-9)
                    && line.iter().any(|p| (p[1] - 10.0).abs() < 1e-9);
            if top && perimeter && spans {
                a.sel_parts.push((
                    u128::from_le_bytes(oid),
                    narwhal_host_select::PartKind::Edge,
                    *edge,
                ));
                seeded += 1;
            }
        }
        assert_eq!(seeded, 4, "top edges seeded");
        typed(
            &mut a,
            "Patch\nUSpans=Auto\nVSpans=Auto\nMethod=LoopFill\nContinuity=G0\n\n",
        );
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.starts_with("Patch (loop fill): 1 trimmed surface created")),
            "{t:?}"
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// The tool window's Spans/Degree steppers drive the same sticky
    /// options as the typed words (Auto included).
    #[test]
    fn patch_tool_spans_and_degree_steppers_drive_options() {
        let mut a = app();
        a.ensure_authority().unwrap();
        typed(&mut a, "Patch\n");
        let click_act = |a: &mut App, act: crate::ui::PatchToolAct| {
            let rect = a.hud.patch_tool_rect.expect("tool rect");
            let scale = a.hud.chrome_state.scale.max(0.5);
            let (r, _) = crate::ui::patch_tool_rows(rect, scale)
                .into_iter()
                .find(|(_, x)| *x == act)
                .expect("row present");
            a.click(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        };
        // Default spans 10 -> step up the ladder to 12, view follows.
        click_act(&mut a, crate::ui::PatchToolAct::SpansUPlus);
        assert_eq!(a.shapec_sticky.patch.u, 12);
        let v = a.hud.patch_tool_view.clone().expect("tool view");
        assert_eq!(v.spans_u, "12");
        // Degree: Auto -> 3 -> 4.
        click_act(&mut a, crate::ui::PatchToolAct::DegreePlus);
        assert_eq!(a.shapec_sticky.patch.degree, Some(3));
        click_act(&mut a, crate::ui::PatchToolAct::DegreePlus);
        assert_eq!(a.shapec_sticky.patch.degree, Some(4));
        // Down past 3 reaches Auto, one more wraps to the top of the ladder.
        click_act(&mut a, crate::ui::PatchToolAct::DegreeMinus);
        click_act(&mut a, crate::ui::PatchToolAct::DegreeMinus);
        assert_eq!(a.shapec_sticky.patch.degree, None);
        click_act(&mut a, crate::ui::PatchToolAct::DegreeMinus);
        assert_eq!(a.shapec_sticky.patch.degree, Some(7));
    }

    /// Double-click edit: a recorded LoopFill surface reopens with its
    /// recorded options/inputs; rebuilding replaces it (same count, new
    /// record under the new object) instead of adding another surface.
    #[cfg(feature = "exact")]
    #[test]
    fn patch_surface_double_click_edit_rebuilds_in_place() {
        let mut a = app();
        a.ensure_authority().unwrap();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n10\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "{}",
            a.hud.cmd.transcript().join(" | ")
        );
        let oid = a.scene.doc.objects[0].id;
        let d = a.scene.exact.get(&oid).expect("displayed exact box");
        let mut seeded = 0usize;
        for (line, edge) in d.edges.iter().zip(&d.edge_ids) {
            let top = line.iter().all(|p| (p[2] - 10.0).abs() < 1e-9);
            let perimeter = line.iter().all(|p| {
                (p[0].abs() < 1e-9 || (p[0] - 10.0).abs() < 1e-9)
                    && (p[1].abs() < 1e-9 || (p[1] - 10.0).abs() < 1e-9)
            });
            let spans = line.iter().any(|p| p[0].abs() < 1e-9)
                && line.iter().any(|p| (p[0] - 10.0).abs() < 1e-9)
                || line.iter().any(|p| p[1].abs() < 1e-9)
                    && line.iter().any(|p| (p[1] - 10.0).abs() < 1e-9);
            if top && perimeter && spans {
                a.sel_parts.push((
                    u128::from_le_bytes(oid),
                    narwhal_host_select::PartKind::Edge,
                    *edge,
                ));
                seeded += 1;
            }
        }
        assert_eq!(seeded, 4, "top edges seeded");
        typed(&mut a, "Patch\nMethod=LoopFill\nContinuity=G0\n\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            2,
            "{}",
            a.hud.cmd.transcript().join(" | ")
        );
        let created = a.scene.doc.objects[1].id_string();
        let rec = a
            .scene
            .doc
            .patch_records
            .get(&created)
            .expect("record stored on build");
        assert_eq!(rec.method, 1);
        assert_eq!(rec.continuity, 0);
        assert_eq!(rec.edges.len(), 4);
        // Select only the created surface and reopen it for editing.
        a.set_selected(&[1]);
        a.sel_parts.clear();
        assert!(a.edit_patch_on_double_click().is_some(), "edit opens");
        assert_eq!(a.shapec_sticky.patch.method, 1);
        assert_eq!(a.shapec_sticky.patch.continuity, 0);
        assert_eq!(
            a.shapec.as_ref().and_then(|r| r.edit_target.as_deref()),
            Some(created.as_str())
        );
        // Change an option and rebuild: replaces, does not add.
        typed(&mut a, "USpans=12\n\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            2,
            "{}",
            a.hud.cmd.transcript().join(" | ")
        );
        assert!(
            !a.scene.doc.patch_records.contains_key(&created),
            "records={:?} objects={} transcript={:?}",
            a.scene.doc.patch_records.keys().collect::<Vec<_>>(),
            a.scene.doc.objects.len(),
            a.hud
                .cmd
                .transcript()
                .iter()
                .rev()
                .take(6)
                .collect::<Vec<_>>()
        );
        let replaced = a.scene.doc.objects[1].id_string();
        assert_ne!(replaced, created);
        assert_eq!(
            a.scene.doc.patch_records.get(&replaced).map(|r| r.u),
            Some(12)
        );
    }

    /// Method=LoopFill refuses picked points by name and changes nothing.
    #[cfg(feature = "exact")]
    #[test]
    fn loopfill_refuses_points() {
        let mut a = app();
        saddle(&mut a);
        typed(&mut a, "Patch\nMethod=LoopFill\n\n");
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter().any(|l| l.contains("curves and surfaces only")),
            "{t:?}"
        );
        assert_eq!(a.scene.doc.objects.len(), 5);
    }

    /// One trimmed NURBS face through the saddle's boundary and centre point, ONE Undo
    /// record, and the deviation measured on the document's face agrees with the report.
    #[cfg(feature = "exact")]
    #[test]
    fn a_saddle_patch_is_one_exact_face_and_one_undo() {
        let mut a = app();
        saddle(&mut a);
        let n = undos(&a);
        typed(&mut a, "Patch\n\n");
        let t = a.hud.cmd.transcript();
        let line = t
            .iter()
            .find(|l| l.starts_with("Patch: 1 surface created (10 x 10 spans, trimmed)"))
            .unwrap_or_else(|| panic!("{t:?}"));
        assert!(line.contains("approximate plate fit"), "{line}");
        assert_eq!(undos(&a), n + 1);
        assert_eq!(a.scene.doc.objects.len(), 6);
        let Geometry::Solid(s) = &a.scene.doc.objects[5].geometry else {
            panic!()
        };
        let i = crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap();
        assert_eq!(i.kinds.iter().sum::<u64>(), 1, "one face: {:?}", i.kinds);
        // Measured on the document's face: it passes near the raised point and a boundary
        // corner (an approximate fit, so within 1e-2, as the message reports).
        let bytes = crate::exact::brep_bytes(s).unwrap();
        for p in [[5.0, 5.0, 4.0], [10.0, 10.0, 10.0], [5.0, 0.0, 0.0]] {
            let f = crate::exact::nearest_face_frame(&bytes, p)
                .unwrap()
                .unwrap();
            let d =
                ((f[0][0] - p[0]).powi(2) + (f[0][1] - p[1]).powi(2) + (f[0][2] - p[2]).powi(2))
                    .sqrt();
            assert!(d < 1e-2, "{p:?} is {d} from the patch: {line}");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 5);
    }

    #[cfg(feature = "exact")]
    #[test]
    fn spans_option_reaches_the_surface() {
        let mut a = app();
        saddle(&mut a);
        typed(&mut a, "Patch\nUSpans=3\nVSpans=5\nAutomaticTrim=No\n\n");
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.starts_with("Patch: 1 surface created (3 x 5 spans)")),
            "{t:?}"
        );
    }

    /// Stiffness reaches the fit: the saddle's raised centre point (1.5 off the boundary's
    /// bilinear surface) is met at Stiffness=1 and left well behind at Stiffness=5000.
    #[cfg(feature = "exact")]
    #[test]
    fn stiffness_reaches_the_surface() {
        let gap = |stiffness: &str| {
            let mut a = app();
            saddle(&mut a);
            typed(&mut a, &format!("Patch\nStiffness={stiffness}\n\n"));
            let Geometry::Solid(s) = &a.scene.doc.objects[5].geometry else {
                panic!("{:?}", a.hud.cmd.transcript())
            };
            let bytes = crate::exact::brep_bytes(s).unwrap();
            let p = [5.0, 5.0, 4.0];
            let f = crate::exact::nearest_face_frame(&bytes, p)
                .unwrap()
                .unwrap();
            ((f[0][0] - p[0]).powi(2) + (f[0][1] - p[1]).powi(2) + (f[0][2] - p[2]).powi(2)).sqrt()
        };
        let (soft, stiff) = (gap("1"), gap("5000"));
        assert!(soft < 1e-2, "{soft}");
        assert!(stiff > 0.1, "{stiff}");
    }

    /// A mesh's vertices are point constraints: the patch passes near the raised centre
    /// vertex, ONE Undo record.
    #[cfg(feature = "exact")]
    #[test]
    fn a_mesh_is_patched_through_its_vertices() {
        let mut a = app();
        a.ensure_authority().unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Mesh {
                    vertices: vec![
                        [0.0, 0.0, 0.0],
                        [10.0, 0.0, 0.0],
                        [10.0, 10.0, 0.0],
                        [0.0, 10.0, 0.0],
                        [5.0, 5.0, 2.0],
                    ],
                    triangles: vec![[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]],
                },
            )
            .unwrap();
        a.sync();
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(
            &mut a, "Patch

",
        );
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.starts_with("Patch: 1 surface created") && l.contains("of the points")),
            "{t:?}"
        );
        assert_eq!(undos(&a), n + 1);
        assert_eq!(a.scene.doc.objects.len(), 2);
        let Geometry::Solid(s) = &a.scene.doc.objects[1].geometry else {
            panic!()
        };
        let bytes = crate::exact::brep_bytes(s).unwrap();
        let p = [5.0, 5.0, 2.0];
        let f = crate::exact::nearest_face_frame(&bytes, p)
            .unwrap()
            .unwrap();
        let d =
            ((f[0][0] - p[0]).powi(2) + (f[0][1] - p[1]).powi(2) + (f[0][2] - p[2]).powi(2)).sqrt();
        assert!(d < 1e-2, "the raised vertex is {d} from the patch");
    }

    /// StartingSurface=Yes asks for the starting surface on its own; DeleteInput=Yes
    /// deletes it with the new patch in ONE Undo record (No keeps it).
    #[cfg(feature = "exact")]
    #[test]
    fn starting_surface_is_picked_and_deleted_on_request() {
        for delete in [true, false] {
            let mut a = app();
            saddle(&mut a);
            typed(&mut a, "Plane\n0,0,1\n10,10,1\n");
            assert_eq!(a.scene.doc.objects.len(), 6);
            let start = a.scene.doc.objects[5].id_string();
            a.scene.selected = (0..5).collect();
            let n = undos(&a);
            let d = if delete { "Yes" } else { "No" };
            typed(
                &mut a,
                &format!("Patch\nStartingSurface=Yes\nDeleteInput={d}\n\n"),
            );
            let prompt = a.ask_prompt.clone();
            assert_eq!(
                prompt.as_deref(),
                Some(START_PROMPT),
                "{:?}",
                a.hud.cmd.transcript()
            );
            typed(&mut a, &format!("{start}\n"));
            let t = a.hud.cmd.transcript();
            assert!(
                t.iter().any(|l| l.starts_with("Patch: 1 surface created")),
                "{t:?}"
            );
            assert_eq!(undos(&a), n + 1);
            let kept = a.scene.doc.objects.iter().any(|o| o.id_string() == start);
            assert_eq!(kept, !delete, "DeleteInput={d}");
            assert_eq!(a.scene.doc.objects.len(), if delete { 6 } else { 7 });
            typed(&mut a, "Undo\n");
            assert!(a.scene.doc.objects.iter().any(|o| o.id_string() == start));
            assert_eq!(a.scene.doc.objects.len(), 6);
        }
    }
}
