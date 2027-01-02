// SPDX-License-Identifier: GPL-3.0-or-later
//! Sweep1 through two to four cross-sections (the bounded Freeform route). MEASURED from
//! `solid_commands.py` `Sweep1Cmd.execute`, `bridge.sweep1_freeform_from_sources` and
//! `surfacing_backend.prepare_freeform` / `sweep1_freeform_approx`: the exact rail and
//! section wires go to geometry_core's `prepare_freeform_v1`, which maps each section's
//! physical start point to its native rail parameter; the result is the
//! `sweep1_freeform_approx` version-1 recipe (one exact open face, replayed by OCCT).
//! Sweep2 (NEW in the native host, see [`sweep2`]) lives here too.
//! OURS: no `source_provenance` (the host document has no source UUID/hash binding yet).
use super::effects_surfaces::typed_profile;
use crate::document::{Document, Geometry, NurbsCurve};
use narwhal_command_core::surface_cmds::SurfaceRequest;
use narwhal_pure_core::nearest::Nurbs;
use serde_json::{json, Value};

type P3 = [f64; 3];

pub(super) type Picked = std::collections::HashMap<String, NurbsCurve>;

/// The named curve, or the exact join of the surface edges a ChainEdges rail names.
pub(super) fn curve(doc: &Document, name: &str, picked: &Picked) -> Result<NurbsCurve, String> {
    if let Some(c) = picked.get(name) {
        return Ok(c.clone());
    }
    if name.contains("#edge") {
        return super::sweep_chain::joined(name, picked);
    }
    match doc.objects.iter().find(|o| o.id_string() == name) {
        Some(o) => match &o.geometry {
            Geometry::Curve(c) => Ok(c.clone()),
            _ => Err(format!("{name}: not a curve")),
        },
        None => Err(format!("{name}: no longer in the document")),
    }
}

/// The curve's exact end points (first and last samples are the domain ends).
pub(super) fn ends(c: &NurbsCurve) -> (P3, P3) {
    let p = crate::tess::sample_curve(c, 0.0);
    (p[0], p[p.len() - 1])
}

pub(super) fn is_closed(c: &NurbsCurve) -> bool {
    let (a, b) = ends(c);
    let d = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    d <= 1e-9 * (1.0 + (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt())
}

#[cfg(feature = "exact")]
mod ffi {
    /// geometry_core `preparation::StationReport`.
    #[repr(C)]
    #[derive(Default)]
    pub struct StationReport {
        pub struct_size: u32,
        pub version: u32,
        pub status: i32,
        pub reason: u32,
        pub count: u32,
        pub reserved: u32,
        pub first: f64,
        pub last: f64,
        pub parameters: [f64; 4],
        pub points: [[f64; 3]; 4],
        pub max_error: f64,
    }
    extern "C" {
        pub fn narwhal_geometry_core_wire_from_curve_v1(
            input: *const u8,
            input_length: usize,
            joined: u32,
            output: *mut u8,
            capacity: usize,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_compound_v1(
            input: *const u8,
            input_length: usize,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_prepare_freeform_v1(
            input: *const u8,
            length: usize,
            points: *const f64,
            reverse: *const u8,
            count: usize,
            tolerance: f64,
            report: *mut StationReport,
        ) -> i32;
    }
}

/// MEASURED `native_geometry._PREPARATION_REFUSALS`.
#[cfg(feature = "exact")]
fn preparation_refusal(reason: u32) -> &'static str {
    match reason {
        1 => "invalid physical station input",
        2 => "unsupported rail or section curve class",
        3 => "physical stations must span rail endpoints in order with at least 5% separation",
        4 => "closed, discontinuous or degenerate source curve",
        5 => "physical station, section anchor/normal plane or common weights disagree",
        6 => "ambiguous physical station: multiple native rail parameters",
        7 => "physical station is not on the rail",
        8 => "physical station preparation exceeds its resource bound",
        _ => "native preparation failed",
    }
}

/// `occt_backend.freeform_inputs_bytes`: the exact ordered wires as one compound.
#[cfg(feature = "exact")]
fn freeform_inputs(recipes: &[Value]) -> Result<Vec<u8>, String> {
    let mut packed = Vec::new();
    for r in recipes {
        let payload = r.to_string();
        let mut detail = [0u8; 512];
        let mut call = |out: *mut u8, cap: usize| unsafe {
            ffi::narwhal_geometry_core_wire_from_curve_v1(
                payload.as_ptr(),
                payload.len(),
                0,
                out,
                cap,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        let n = call(std::ptr::null_mut(), 0);
        if n <= 0 {
            let why = String::from_utf8_lossy(&detail)
                .trim_end_matches('\0')
                .to_string();
            return Err(if why.is_empty() {
                format!("native wire refused ({n})")
            } else {
                why
            });
        }
        let mut wire = vec![0u8; n as usize];
        if call(wire.as_mut_ptr(), wire.len()) != n {
            return Err("native wire changed between passes".into());
        }
        packed.extend((wire.len() as u64).to_le_bytes());
        packed.extend(wire);
    }
    let call = |out: *mut u8, cap: usize| unsafe {
        ffi::narwhal_geometry_core_compound_v1(packed.as_ptr(), packed.len(), out, cap)
    };
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        return Err(format!(
            "the shapes could not be packed into one compound ({n})"
        ));
    }
    let mut out = vec![0u8; n as usize];
    if call(out.as_mut_ptr(), out.len()) != n {
        return Err("native compound changed between passes".into());
    }
    Ok(out)
}

/// `prepare_freeform_stations`: one native rail parameter per section start point.
#[cfg(feature = "exact")]
fn station_parameters(inputs: &[u8], points: &[P3], tolerance: f64) -> Result<Vec<f64>, String> {
    let flat: Vec<f64> = points.iter().flatten().copied().collect();
    let reverse = vec![0u8; points.len()];
    let mut report = ffi::StationReport::default();
    let status = unsafe {
        ffi::narwhal_geometry_core_prepare_freeform_v1(
            inputs.as_ptr(),
            inputs.len(),
            flat.as_ptr(),
            reverse.as_ptr(),
            points.len(),
            tolerance,
            &mut report,
        )
    };
    if status != 0 {
        return Err(preparation_refusal(report.reason).to_string());
    }
    Ok(report.parameters[..points.len()].to_vec())
}

#[cfg(not(feature = "exact"))]
fn freeform_inputs(_: &[Value]) -> Result<Vec<u8>, String> {
    Err("Freeform needs the exact (OCCT) build".into())
}
#[cfg(not(feature = "exact"))]
fn station_parameters(_: &[u8], _: &[P3], _: f64) -> Result<Vec<f64>, String> {
    Err("Freeform needs the exact (OCCT) build".into())
}

/// Sweep1 with two to four sections (the session already refused other counts/styles).
pub(super) fn sweep1_freeform(
    doc: &Document,
    r: &SurfaceRequest,
    picked: &Picked,
) -> Result<Geometry, String> {
    let names: Vec<&String> = std::iter::once(&r.names[0]).chain(&r.sections).collect();
    let curves = names
        .iter()
        .map(|n| curve(doc, n, picked))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Sweep1: {e}. Nothing was created."))?;
    if curves.iter().any(is_closed) {
        return Err(
            "Sweep1: multi-section closed/periodic sources are not implemented yet. Nothing \
             was created."
                .into(),
        );
    }
    let fail = |e: String| format!("Sweep1 failed: {e}. Nothing was created.");
    let mut seen = names.clone();
    seen.sort();
    seen.dedup();
    if seen.len() != names.len() {
        return Err(fail("Freeform requires distinct source UUIDs".into()));
    }
    // MEASURED: tolerance = min(1e-7, the document's absolute tolerance).
    let tolerance = 1e-7f64.min(crate::commands::DOCUMENT_TOLERANCE);
    let recipes: Vec<Value> = curves.iter().map(typed_profile).collect();
    let inputs = freeform_inputs(&recipes).map_err(fail)?;
    // Points default to each section's start (no reversal on the typed route).
    let points: Vec<P3> = curves[1..].iter().map(|c| ends(c).0).collect();
    let parameters = station_parameters(&inputs, &points, tolerance).map_err(fail)?;
    let recipe = json!({"kind": "sweep1_freeform_approx", "version": 1,
        "rail": recipes[0], "sections": recipes[1..], "parameters": parameters,
        "reverse": vec![false; points.len()], "tolerance": tolerance});
    super::exact_solid("Sweep1", recipe).map_err(fail)
}

/// openNURBS `IsLinear(1e-9)`: every control point on the chord of the first and last.
pub(super) fn is_linear(c: &NurbsCurve) -> bool {
    let p: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let (Some(a), Some(b)) = (p.first(), p.last()) else {
        return false;
    };
    let ab = sub(*b, *a);
    let l = dot(ab, ab).sqrt();
    l > 1e-9
        && p.iter().all(|q| {
            let aq = sub(*q, *a);
            let t = dot(aq, ab) / (l * l);
            let d = sub(aq, ab.map(|v| v * t));
            dot(d, d).sqrt() <= 1e-9
        })
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(super) fn nurbs(c: &NurbsCurve) -> Result<Nurbs<'_>, String> {
    Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
        .ok_or_else(|| "a rail is not a valid curve".to_string())
}

/// MEASURED `sweep.sweep2_sections`: `PlaneToPlane(plane0, frame) * Scale`, the scale
/// uniform about the section start, or (MaintainHeight) `Scale(plane0, sx, 1, 1)`.
pub(super) fn place_section(
    c: &NurbsCurve,
    base: &narwhal_pure_core::sweep_frames::Frame,
    to: &narwhal_pure_core::sweep_frames::Frame,
    anchor: P3,
    sx: f64,
    maintain_height: bool,
) -> NurbsCurve {
    let (bz, tz) = (cross(base.x, base.y), cross(to.x, to.y));
    let mut out = c.clone();
    for h in out.cvs.chunks_exact_mut(4) {
        let w = h[3];
        let mut q = [h[0] / w, h[1] / w, h[2] / w];
        if !maintain_height {
            q = [0, 1, 2].map(|k| anchor[k] + sx * (q[k] - anchor[k]));
        }
        let d = sub(q, base.origin);
        let (mut u, v, t) = (dot(d, base.x), dot(d, base.y), dot(d, bz));
        if maintain_height {
            u *= sx;
        }
        let p = [0, 1, 2].map(|k| to.origin[k] + u * to.x[k] + v * to.y[k] + t * tz[k]);
        h[0] = p[0] * w;
        h[1] = p[1] * w;
        h[2] = p[2] * w;
    }
    out
}

/// MEASURED `native_sweep_frames._raise_error`.
pub(super) fn frames_error(code: i32) -> String {
    match code {
        -5 => "sweep: the rail has no tangent at a station".into(),
        -8 => "sweep2: the section's endpoints coincide, so it cannot span two rails (its \
               start follows rail A and its end follows rail B)"
            .into(),
        -9 => "sweep2: the two rails meet at a station, so the section has zero width there".into(),
        c => format!("sweep_frames native protocol failure ({c})"),
    }
}

/// OURS: the native twin of `bridge.refit_rail_curve` (narwhal3d/bridge.py), composing
/// the pure_core planners it calls: an arc-length initial control-point budget
/// (`sweep_options::refit_initial_point_count`), a least-squares cubic rebuild
/// (`rebuild_curve::rebuild_curve` -- exact NURBS in, exact NURBS out, never a mesh),
/// and the doubling search (`sweep_options::refit_step`) until the deviation is within
/// `tolerance`, capped at 16 rebuilds like the Python twin's defensive bound.
pub(super) fn refit_rail(c: &NurbsCurve, tolerance: f64) -> Result<NurbsCurve, String> {
    use narwhal_pure_core::{arclength, rebuild_curve, sweep_options};
    let length = arclength::nurbs_curve_length(c.order, &c.knots, &c.cvs, c.rational)
        .map_err(|e| format!("could not measure a rail ({e:?})"))?;
    let mut points = sweep_options::refit_initial_point_count(length, tolerance)
        .map_err(|e| format!("the refit budget was refused ({e:?})"))?;
    for _ in 0..16 {
        let built = rebuild_curve::rebuild_curve(
            c.order,
            &c.knots,
            &c.cvs,
            c.rational,
            points as usize,
            3,
            false,
            tolerance,
        )
        .map_err(|e| format!("could not rebuild a rail ({e})"))?;
        match sweep_options::refit_step(points, built.deviation, tolerance) {
            Ok(0) => {
                return Ok(NurbsCurve {
                    order: built.order,
                    knots: built.knots,
                    cvs: built.cvs,
                    rational: false,
                })
            }
            Ok(next) => points = next,
            Err(e) => return Err(format!("could not refit a rail within tolerance ({e:?})")),
        }
    }
    Err("exceeded the maximum refit iterations".into())
}

/// The tolerance `RefitRails` refits to: the DOCUMENT's absolute tolerance --
/// `narwhal_host_document`'s `Document::units().1`, the openNURBS
/// `m_ModelUnitsAndTolerances.m_absolute_tolerance` that the Units dialog writes and
/// today's app reads through `units.document_tolerance` (MEASURED: narwhal3d/units.py
/// -- the document's value when it is positive and finite, else the documented
/// default). The OURS constant is only the no-document-of-record fallback (a session
/// built without the openNURBS glue, whose edits are not saved anyway).
pub(super) fn refit_tolerance(authority: Option<&crate::authority::Authority>) -> f64 {
    authority
        .and_then(|a| {
            let t = a.doc.units().1;
            (t.is_finite() && t > 0.0).then_some(t)
        })
        .unwrap_or(crate::commands::DOCUMENT_TOLERANCE)
}

/// NEW in the native host: Sweep2 (`Sweep2Cmd` / `sweep.sweep2`). The section's start
/// follows the first rail and its end the second (pure_core `compute_sweep2` frames and
/// scales at its default stations), each placed copy exact; the surface is the Smooth
/// (Normal) loft through them without re-alignment, an exact OCCT face. `tolerance` is
/// the document's absolute tolerance ([`refit_tolerance`]) that RefitRails refits the
/// rails to before the sweep.
pub(super) fn sweep2(
    doc: &Document,
    r: &SurfaceRequest,
    tolerance: f64,
    picked: &Picked,
) -> Result<Geometry, String> {
    use narwhal_pure_core::sweep_frames::compute_sweep2;
    let which = ["First rail curve", "Second rail curve"];
    let mut rails = Vec::new();
    for (k, n) in r.names.iter().take(2).enumerate() {
        rails.push(curve(doc, n, picked).map_err(|e| {
            format!(
                "Sweep2: {} is not valid ({e}). Nothing was created.",
                which[k]
            )
        })?);
    }
    let section = &curve(doc, &r.sections[0], picked)
        .map_err(|e| format!("Sweep2: Shape curve 1 is invalid ({e}). Nothing was created."))?;
    let fail = |e: String| format!("Sweep2 failed: {e}");
    // OURS: RefitRails=Yes refits both rails to a cubic NURBS within the document's
    // absolute tolerance before the sweep. Like the Python twin (`bridge.refit_rail_curve`
    // rebinds its local `rail`), the document's rail objects are never rewritten -- the
    // sweep consumes the refitted copies and the user's curves stay theirs.
    let rails = if r.flag(narwhal_command_core::surface_cmds::SURFACE_REFIT_RAILS) {
        rails
            .iter()
            .map(|c| refit_rail(c, tolerance))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Sweep2: RefitRails {e}. Nothing was created."))?
    } else {
        rails
    };
    if let Some(point) = r.point {
        let maintain = r.flag(narwhal_command_core::surface_cmds::SURFACE_MAINTAIN_HEIGHT);
        return super::sweep_ends::sweep2_to_point(&rails, section, point, maintain, tolerance)
            .map_err(|e| format!("Sweep2: {e}. Nothing was created."));
    }
    let (a, b) = (
        nurbs(&rails[0]).map_err(fail)?,
        nurbs(&rails[1]).map_err(fail)?,
    );
    let (p0, p1) = ends(section);
    let res = compute_sweep2(
        &a,
        is_linear(&rails[0]),
        &b,
        is_linear(&rails[1]),
        p0,
        p1,
        0,
        crate::commands::DOCUMENT_TOLERANCE,
    )
    .map_err(|c| fail(frames_error(c)))?;
    let maintain = r.flag(narwhal_command_core::surface_cmds::SURFACE_MAINTAIN_HEIGHT);
    let curves: Vec<Value> = res
        .frames
        .iter()
        .zip(&res.scales)
        .map(|(f, sx)| place_section(section, &res.base_frame, f, p0, *sx, maintain))
        .map(|c| super::nurbs_profile(&c))
        .collect();
    super::exact_solid(
        "Sweep2",
        json!({"kind": "loft", "curves": curves, "style": "Normal", "closed": false,
            "start_point": null, "end_point": null}),
    )
    .map_err(fail)
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use crate::app::tests::{app, last, typed};
    use crate::document::{Geometry, NurbsCurve};

    /// A degree-2 Bezier through its three control points' hull.
    fn add_arch(a: &mut crate::app::App, p: [[f64; 3]; 3]) {
        let cvs = p.iter().flat_map(|q| [q[0], q[1], q[2], 1.0]).collect();
        let c = NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs,
            rational: false,
        };
        a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        a.sync();
    }

    /// Three arched sections standing on a straight rail: one exact open face through
    /// every section (the middle one is taller, so a ruled face would miss it).
    #[test]
    fn sweep1_through_three_sections_is_one_exact_face_through_each() {
        let mut a = app();
        for p in [
            [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
            [[0.0, 0.0, 0.0], [0.0, 1.0, 1.0], [0.0, 0.0, 2.0]],
            [[5.0, 0.0, 0.0], [5.0, 1.0, 2.0], [5.0, 0.0, 4.0]],
            [[10.0, 0.0, 0.0], [10.0, 1.0, 1.0], [10.0, 0.0, 2.0]],
        ] {
            add_arch(&mut a, p);
        }
        let n: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(
            &mut a,
            &format!("Sweep1\n{}\n{}\n{}\n{}\n\n", n[0], n[1], n[2], n[3]),
        );
        assert!(
            last(&a).starts_with("Created "),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let o = a.scene.doc.objects.last().unwrap();
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!("{:?}", o.geometry)
        };
        let v: serde_json::Value = serde_json::from_str(j).unwrap();
        assert_eq!(v["kind"], "sweep1_freeform_approx");
        assert_eq!(v["sections"].as_array().map(Vec::len), Some(3));
        // The exact surface passes through the top of each section.
        extern "C" {
            fn narwhal_geometry_core_distances_v1(
                data: *const u8,
                length: usize,
                points: *const f64,
                count: usize,
                out: *mut f64,
            ) -> i64;
        }
        let bytes = crate::exact::replay(j).unwrap();
        let q = [0.0, 0.0, 2.0, 5.0, 0.0, 4.0, 10.0, 0.0, 2.0];
        let mut dist = [1.0f64; 3];
        let status = unsafe {
            narwhal_geometry_core_distances_v1(
                bytes.as_ptr(),
                bytes.len(),
                q.as_ptr(),
                3,
                dist.as_mut_ptr(),
            )
        };
        assert!(status >= 0, "{status}");
        assert!(dist.iter().all(|d| *d < 1e-6), "{dist:?}");
        // A section that does not start on the rail is refused by name.
        add_arch(&mut a, [[3.0, 5.0, 0.0], [3.0, 6.0, 1.0], [3.0, 5.0, 2.0]]);
        let off = a.scene.doc.objects.last().unwrap().id_string();
        let count = a.scene.doc.objects.len();
        typed(&mut a, &format!("Sweep1\n{}\n{}\n{off}\n\n", n[0], n[1]));
        assert!(
            last(&a).ends_with("is not on the rail. Nothing was created."),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), count);
    }

    /// Distances from `q` (flat xyz triples) to the exact surface of the last object.
    fn distances(a: &crate::app::App, q: &[f64]) -> Vec<f64> {
        extern "C" {
            fn narwhal_geometry_core_distances_v1(
                data: *const u8,
                length: usize,
                points: *const f64,
                count: usize,
                out: *mut f64,
            ) -> i64;
        }
        let o = a.scene.doc.objects.last().unwrap();
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!("{:?} {:?}", o.geometry, a.hud.cmd.transcript())
        };
        let bytes = crate::exact::replay(j).unwrap();
        let mut d = vec![1.0f64; q.len() / 3];
        let status = unsafe {
            narwhal_geometry_core_distances_v1(
                bytes.as_ptr(),
                bytes.len(),
                q.as_ptr(),
                d.len(),
                d.as_mut_ptr(),
            )
        };
        assert!(status >= 0, "{status}");
        d
    }

    /// Two diverging straight rails 4 apart at x = 0 and 8 apart at x = 10, and an arch of
    /// height 1 spanning them at x = 0: by default the arch scales in width AND height (top
    /// at z = 2 at the far end); MaintainHeight keeps its height (z = 1).
    #[test]
    fn sweep2_spans_both_rails_and_maintain_height_keeps_the_height() {
        let mut a = app();
        for l in ["0,0,0\n10,0,0", "0,4,0\n10,8,0"] {
            typed(&mut a, &format!("Line\n{l}\n"));
        }
        add_arch(&mut a, [[0.0, 0.0, 0.0], [0.0, 2.0, 2.0], [0.0, 4.0, 0.0]]);
        let n: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        let run = |a: &mut crate::app::App, opt: &str| {
            typed(a, &format!("Sweep2\n{}\n{}\n{opt}{}\n\n", n[0], n[1], n[2]));
            assert!(
                last(a).starts_with("Created "),
                "{:?}",
                a.hud.cmd.transcript()
            );
        };
        run(&mut a, "");
        let d = distances(&a, &[0.0, 2.0, 1.0, 10.0, 4.0, 2.0, 5.0, 3.0, 1.5]);
        assert!(d.iter().all(|d| *d < 1e-6), "{d:?}");
        run(&mut a, "MaintainHeight\n");
        let d = distances(&a, &[0.0, 2.0, 1.0, 10.0, 4.0, 1.0, 5.0, 3.0, 1.0]);
        assert!(d.iter().all(|d| *d < 1e-6), "{d:?}");
        // A closed section cannot span two rails (MEASURED message).
        add_arch(&mut a, [[0.0, 0.0, 0.0], [0.0, 2.0, 2.0], [0.0, 0.0, 0.0]]);
        let closed = a.scene.doc.objects.last().unwrap().id_string();
        let count = a.scene.doc.objects.len();
        typed(&mut a, &format!("Sweep2\n{}\n{}\n{closed}\n\n", n[0], n[1]));
        assert!(last(&a).contains("endpoints coincide"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), count);
    }

    /// The two-sided maximum deviation by exact closest points at 200 arc-length-uniform
    /// positions on each curve -- the measure `rebuild_curve` reports and the refit
    /// search accepts on.
    fn two_sided_deviation(a: &NurbsCurve, b: &NurbsCurve) -> f64 {
        use narwhal_pure_core::{
            arclength::ArcLengthTable,
            nearest::{self, Nurbs},
        };
        let na = Nurbs::new(a.order, &a.knots, &a.cvs, a.rational).unwrap();
        let nb = Nurbs::new(b.order, &b.knots, &b.cvs, b.rational).unwrap();
        let mut worst: f64 = 0.0;
        for (src, dst) in [(&na, &nb), (&nb, &na)] {
            let table = ArcLengthTable::new(src).unwrap();
            let total = table.total();
            let (t0, t1) = src.domain();
            for i in 0..=200 {
                let t = if i == 0 {
                    t0
                } else if i == 200 {
                    t1
                } else {
                    table
                        .param_at(src, total * f64::from(i) / 200.0, 1e-12)
                        .unwrap()
                };
                worst = worst.max(nearest::search(dst, src.point(t), false).distance);
            }
        }
        worst
    }

    /// A smooth rail already cubic within tolerance: the refit keeps its geometry
    /// (two-sided deviation within the tolerance) and comes back a cubic.
    #[test]
    fn refit_rail_keeps_a_smooth_rail_within_tolerance() {
        // A degree-2 Bezier arch through (0,0,0), (5,0,4), (10,0,0): exactly
        // representable as a cubic, so the refit reproduces it to ~0.
        let arch = NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 5.0, 0.0, 4.0, 1.0, 10.0, 0.0, 0.0, 1.0],
            rational: false,
        };
        let out = super::refit_rail(&arch, 1e-3).unwrap();
        assert_eq!(out.order, 4);
        let n = out.cvs.len() / 4;
        assert!((8..=128).contains(&n), "{n} control points");
        let dev = two_sided_deviation(&arch, &out);
        assert!(dev <= 1e-3, "deviation {dev}");
    }

    /// A coarse degree-1 polyline is OUT of tolerance for a cubic refit: the refit
    /// changes it (degree 1 -> cubic, a different control-point count) while staying
    /// within the tolerance -- the rails the sweep consumes are really refitted.
    #[test]
    fn refit_rail_changes_an_out_of_tolerance_rail() {
        // A shallow zigzag: 8 segments of length ~1.03 with 0.25-unit kinks (a ~28
        // degree turn at every interior vertex -- no cubic spline matches it exactly).
        let pts: Vec<[f64; 3]> = (0..=8)
            .map(|i| [f64::from(i), 0.0, if i % 2 == 0 { 0.0 } else { 0.25 }])
            .collect();
        let zig = crate::geom::polyline(&pts);
        assert_eq!(zig.order, 2);
        let out = super::refit_rail(&zig, 0.05).unwrap();
        // Structural change: cubic output, control-point count away from the 9 CVs.
        assert_eq!(out.order, 4);
        assert_ne!(out.cvs.len() / 4, zig.cvs.len() / 4);
        // Faithful change: within the tolerance, and actually moved (kinks rounded).
        let dev = two_sided_deviation(&zig, &out);
        assert!(dev > 1e-9 && dev <= 0.05, "deviation {dev}");
    }

    /// Sweep2-RefitRails acceptance tests 2, 3 and 6 (one section -- the port refuses
    /// two or more by name): with the option ON the command completes from refitted
    /// rails -- the exact surface still passes through the section and its scaled
    /// copies -- the document's rail curves are never rewritten, and each command is
    /// ONE Undo step. The OFF run is the same sweep on the untouched rails.
    #[test]
    fn sweep2_refit_rails_refits_for_the_sweep_in_one_undo_step() {
        let mut a = app();
        for l in ["0,0,0\n10,0,0", "0,4,0\n10,8,0"] {
            typed(&mut a, &format!("Line\n{l}\n"));
        }
        add_arch(&mut a, [[0.0, 0.0, 0.0], [0.0, 2.0, 2.0], [0.0, 4.0, 0.0]]);
        let n: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        let snap = |a: &crate::app::App| -> Vec<(usize, Vec<f64>, Vec<f64>)> {
            n.iter()
                .take(2)
                .map(|name| {
                    let o = a
                        .scene
                        .doc
                        .objects
                        .iter()
                        .find(|o| &o.id_string() == name)
                        .unwrap();
                    match &o.geometry {
                        Geometry::Curve(c) => (c.order, c.knots.clone(), c.cvs.clone()),
                        g => panic!("not a curve: {g:?}"),
                    }
                })
                .collect()
        };
        let rails_before = snap(&a);
        let run = |a: &mut crate::app::App, opt: &str| {
            let before = a.history.authority.as_ref().unwrap().doc.undo_count();
            typed(a, &format!("Sweep2\n{}\n{}\n{opt}{}\n\n", n[0], n[1], n[2]));
            assert!(
                last(a).starts_with("Created "),
                "{:?}",
                a.hud.cmd.transcript()
            );
            assert_eq!(
                a.history.authority.as_ref().unwrap().doc.undo_count(),
                before + 1,
                "one Undo step per command"
            );
        };
        // ON: refitted rails, still the correct exact surface (the refit keeps the
        // rails within the document tolerance, so the section crossings hold).
        run(&mut a, "RefitRails\n");
        let d = distances(&a, &[0.0, 2.0, 1.0, 10.0, 4.0, 2.0, 5.0, 3.0, 1.5]);
        assert!(d.iter().all(|d| *d < 1e-6), "{d:?}");
        // OFF: the untouched rails give the same correct sweep.
        run(&mut a, "");
        let d = distances(&a, &[0.0, 2.0, 1.0, 10.0, 4.0, 2.0, 5.0, 3.0, 1.5]);
        assert!(d.iter().all(|d| *d < 1e-6), "{d:?}");
        // Neither run rewrote the document's rails (acceptance test 2, both paths).
        assert_eq!(rails_before, snap(&a));
    }

    /// Sweep2-RefitRails acceptance test 5 (tagged OURS: the corpus does not document
    /// the mismatch behaviour): rails of mismatched structure -- a degree-1 line and a
    /// degree-3 straight -- with the option ON must not crash. The refit normalises
    /// both rails to cubics and the sweep completes through the section.
    #[test]
    fn sweep2_refit_rails_accepts_mismatched_rail_structures() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        // The second rail: the same straight span at y = 4..8, but degree 3 -- four
        // control points evenly spaced on the chord, clamped cubic knots.
        let chord = [
            [0.0, 4.0, 0.0],
            [10.0 / 3.0, 4.0 + 8.0 / 3.0, 0.0],
            [20.0 / 3.0, 4.0 + 16.0 / 3.0, 0.0],
            [10.0, 8.0, 0.0],
        ];
        let mut cvs = Vec::new();
        for q in chord {
            cvs.extend([q[0], q[1], q[2], 1.0]);
        }
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Curve(NurbsCurve {
                    order: 4,
                    // openNURBS knots: order + count - 2 values, multiplicity = degree
                    // at each end (the same form as `add_arch` above, one degree up).
                    knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                    cvs,
                    rational: false,
                }),
            )
            .unwrap();
        a.sync();
        add_arch(&mut a, [[0.0, 0.0, 0.0], [0.0, 2.0, 2.0], [0.0, 4.0, 0.0]]);
        let n: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(
            &mut a,
            &format!("Sweep2\n{}\n{}\nRefitRails\n{}\n\n", n[0], n[1], n[2]),
        );
        assert!(
            last(&a).starts_with("Created "),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let d = distances(&a, &[0.0, 2.0, 1.0, 10.0, 4.0, 2.0]);
        assert!(d.iter().all(|d| *d < 1e-6), "{d:?}");
    }

    /// Set the authoritative document's absolute tolerance -- the Units dialog's
    /// field -- through one transaction, the way `App::apply_units` does.
    fn set_doc_tolerance(a: &mut crate::app::App, tolerance: f64) {
        let auth = a.history.authority.as_mut().unwrap();
        let mut t = auth.doc.begin("Q7-fix test");
        t.set_tolerance(tolerance).unwrap();
        t.commit();
    }

    /// Q7-fix: the refit budget follows the DOCUMENT's tolerance -- the same rail
    /// refitted under document tolerances 0.001 and 0.1 gives DIFFERENT
    /// control-point counts, the looser one FEWER, and each refit still stays within
    /// its own tolerance.
    #[test]
    fn refit_rail_control_point_count_follows_the_document_tolerance() {
        let mut a = app();
        // The arch of `refit_rail_keeps_a_smooth_rail_within_tolerance`: exactly
        // representable as a cubic, so every budget reproduces it to ~0 and the
        // doubling search accepts the FIRST budget -- the counts are then exactly the
        // hand-derived budgets of `refit_initial_point_count`. The arch's length is
        // (1/2) * the integral of sqrt(25 + u^2) over [0, 4] ~= 11.0, and the budget
        // is ceil((L/tol)^(1/4) * 4) because cubic spline error scales as O(h^4):
        // 41 points at tol 0.001 vs 13 at tol 0.1. A 100x looser tolerance must
        // therefore need FEWER control points.
        let arch = NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 5.0, 0.0, 4.0, 1.0, 10.0, 0.0, 0.0, 1.0],
            rational: false,
        };
        set_doc_tolerance(&mut a, 0.001);
        let tight_tol = super::refit_tolerance(a.history.authority.as_ref());
        assert!(
            (tight_tol - 0.001).abs() < 1e-15,
            "the document reports {tight_tol}, not 0.001"
        );
        let tight = super::refit_rail(&arch, tight_tol).unwrap();
        set_doc_tolerance(&mut a, 0.1);
        let loose_tol = super::refit_tolerance(a.history.authority.as_ref());
        assert!(
            (loose_tol - 0.1).abs() < 1e-15,
            "the document reports {loose_tol}, not 0.1"
        );
        let loose = super::refit_rail(&arch, loose_tol).unwrap();
        let (nt, nl) = (tight.cvs.len() / 4, loose.cvs.len() / 4);
        assert!(
            nl < nt,
            "loose tolerance gave {nl} control points, tight {nt}: the count did not \
             follow the document tolerance"
        );
        // Each refit is faithful to ITS tolerance -- the two-sided measure the refit
        // search itself accepts on.
        let dt = two_sided_deviation(&arch, &tight);
        let dl = two_sided_deviation(&arch, &loose);
        assert!(dt <= 0.001, "tight deviation {dt} exceeds 0.001");
        assert!(dl <= 0.1, "loose deviation {dl} exceeds 0.1");
    }

    /// Q7-fix: the Sweep2 command consumes the DOCUMENT's absolute tolerance -- with
    /// RefitRails=Yes the same rails swept under document tolerances 0.001 and 0.1
    /// give DIFFERENT exact surfaces, so the hard-coded constant this replaces would
    /// make the two runs identical.
    #[test]
    fn sweep2_refit_rails_sweeps_differently_under_different_document_tolerances() {
        let mut a = app();
        // A tolerance-sensitive rail: a 65-point polyline sampling the parabola
        // x = 10t, z = 8t(1-t) (the arch's shape; its kinks turn ~1.2 degrees per
        // vertex, so a cubic refit converges at 0.001 easily). The two tolerances
        // leave DIFFERENT geometry behind: the tight refit tracks the polyline's
        // wiggles (the polyline sits ~4e-4 off the parabola), the loose one rounds
        // them onto the smooth parabola -- different frames, different placed
        // sections. Plus a straight second rail and the arch section the other
        // acceptance tests use.
        let rail_pts: Vec<[f64; 3]> = (0..=64)
            .map(|i| {
                let t = f64::from(i) / 64.0;
                [10.0 * t, 0.0, 8.0 * t * (1.0 - t)]
            })
            .collect();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Curve(crate::geom::polyline(&rail_pts)),
            )
            .unwrap();
        a.sync();
        typed(&mut a, "Line\n0,4,0\n10,8,0\n");
        add_arch(&mut a, [[0.0, 0.0, 0.0], [0.0, 2.0, 2.0], [0.0, 4.0, 0.0]]);
        let n: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        let recipe_of_last = |a: &crate::app::App| -> String {
            match &a.scene.doc.objects.last().unwrap().geometry {
                Geometry::Solid(crate::exact::Source::Recipe(j)) => j.clone(),
                g => panic!("not an exact solid: {g:?}"),
            }
        };
        let run = |a: &mut crate::app::App, doc_tol: f64| -> String {
            set_doc_tolerance(a, doc_tol);
            typed(
                a,
                &format!("Sweep2\n{}\n{}\nRefitRails\n{}\n\n", n[0], n[1], n[2]),
            );
            assert!(
                last(a).starts_with("Created "),
                "{:?}",
                a.hud.cmd.transcript()
            );
            recipe_of_last(a)
        };
        let tight = run(&mut a, 0.001);
        let loose = run(&mut a, 0.1);
        assert_ne!(
            tight, loose,
            "the sweep ignored the document tolerance: both runs made the same surface"
        );
    }
}
