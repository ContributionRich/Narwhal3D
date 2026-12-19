// SPDX-License-Identifier: GPL-3.0-or-later
//! Sweep1 through two to four cross-sections (the bounded Freeform route). MEASURED from
//! `solid_commands.py` `Sweep1Cmd.execute`, `bridge.sweep1_freeform_from_sources` and
//! `surfacing_backend.prepare_freeform` / `sweep1_freeform_approx`: the exact rail and
//! section wires go to geometry_core's `prepare_freeform_v1`, which maps each section's
//! physical start point to its native rail parameter; the result is the
//! `sweep1_freeform_approx` version-1 recipe (one exact open face, replayed by OCCT).
//! OURS: no `source_provenance` (the host document has no source UUID/hash binding yet).
use super::effects_surfaces::typed_profile;
use crate::document::{Document, Geometry, NurbsCurve};
use narwhal_command_core::surface_cmds::SurfaceRequest;
use serde_json::{json, Value};

type P3 = [f64; 3];

fn curve<'a>(doc: &'a Document, name: &str) -> Result<&'a NurbsCurve, String> {
    match doc.objects.iter().find(|o| o.id_string() == name) {
        Some(o) => match &o.geometry {
            Geometry::Curve(c) => Ok(c),
            _ => Err(format!("{name}: not a curve")),
        },
        None => Err(format!("{name}: no longer in the document")),
    }
}

/// The curve's exact end points (first and last samples are the domain ends).
fn ends(c: &NurbsCurve) -> (P3, P3) {
    let p = crate::tess::sample_curve(c, 0.0);
    (p[0], p[p.len() - 1])
}

fn is_closed(c: &NurbsCurve) -> bool {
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
pub(super) fn sweep1_freeform(doc: &Document, r: &SurfaceRequest) -> Result<Geometry, String> {
    let names: Vec<&String> = std::iter::once(&r.names[0]).chain(&r.sections).collect();
    let curves = names
        .iter()
        .map(|n| curve(doc, n))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Sweep1: {e}. Nothing was created."))?;
    if curves.iter().any(|c| is_closed(c)) {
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
    let recipes: Vec<Value> = curves.iter().map(|c| typed_profile(c)).collect();
    let inputs = freeform_inputs(&recipes).map_err(fail)?;
    // Points default to each section's start (no reversal on the typed route).
    let points: Vec<P3> = curves[1..].iter().map(|c| ends(c).0).collect();
    let parameters = station_parameters(&inputs, &points, tolerance).map_err(fail)?;
    let recipe = json!({"kind": "sweep1_freeform_approx", "version": 1,
        "rail": recipes[0], "sections": recipes[1..], "parameters": parameters,
        "reverse": vec![false; points.len()], "tolerance": tolerance});
    super::exact_solid("Sweep1", recipe).map_err(fail)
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
}
