// SPDX-License-Identifier: GPL-3.0-or-later
//! CageEdit's exact OCCT route for solids, polysurfaces and trimmed surfaces under a
//! non-affine cage edit (OURS).
//!
//! The captive's exact B-rep is converted to NURBS (geometry_core's seam-safe
//! `nurbs_convert_seam_safe_v1`: planes, cylinders, cones, spheres and tori become their
//! exact rational B-spline forms, nothing is fitted), then geometry_core's
//! `cage_pole_map_v1` raises every face surface and edge curve to at least `degree`
//! (exact degree elevation), optionally refines it `level` times by exact knot
//! insertion, and maps every pole, edge pole and vertex through the cage. The topology
//! -- faces, trims (pcurves), edges, vertices -- is kept as it was; OCCT then re-solves
//! the edge tolerances (`SameParameter`).
//!
//! Mapping poles APPROXIMATES the exact deformation (the cage map is not a projective
//! map), so the result reports its measured deviation: the largest distance between
//! the exactly mapped input surface points and the result at the same face parameters,
//! and the largest edge tolerance OCCT needed to keep the faces joined. The result is
//! refused by name unless OCCT finds it valid and, when the input was airtight,
//! airtight. Never tessellated: every face stays one smooth NURBS surface.
use crate::exact::{inspect_brep, Source};
use crate::tess::P3;
use std::cell::Cell;

/// The deformed exact shape and what it measured.
pub struct Deformed {
    /// OCCT BinTools bytes of the deformed shape.
    pub bytes: Vec<u8>,
    /// Max distance from the exact deformation at the sampled face points.
    pub deviation: f64,
    /// Largest edge tolerance after OCCT re-joined the faces.
    pub gap: f64,
}

type MapFn<'a> = &'a dyn Fn(P3) -> P3;

thread_local! {
    // The cage map for the callback below, set only while `cage_deform` runs. A raw
    // pointer to a borrowed closure: the C callback carries no context argument.
    static MAP: Cell<Option<*const (dyn Fn(P3) -> P3 + 'static)>> = const { Cell::new(None) };
    static OUT: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "C" fn map_points(data: *mut f64, count: usize) -> i32 {
    let Some(f) = MAP.with(Cell::get) else {
        return 1;
    };
    let rows = unsafe { std::slice::from_raw_parts_mut(data, 3 * count) };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `cage_deform` keeps the closure alive while the pointer is set.
        let f = unsafe { &*f };
        for r in rows.chunks_exact_mut(3) {
            let p = f([r[0], r[1], r[2]]);
            r.copy_from_slice(&p);
        }
        0
    }))
    .unwrap_or(1)
}

unsafe extern "C" fn emit(data: *const u8, count: usize) -> i32 {
    let bytes = unsafe { std::slice::from_raw_parts(data, count) };
    OUT.with(|o| *o.borrow_mut() = bytes.to_vec());
    0
}

extern "C" {
    fn narwhal_geometry_core_nurbs_convert_seam_safe_v1(
        input: *const u8,
        length: usize,
        output: *mut u8,
        capacity: usize,
    ) -> i64;
    fn narwhal_geometry_core_cage_pole_map_v1(
        input: *const u8,
        length: usize,
        degree: i32,
        level: i32,
        map: Option<unsafe extern "C" fn(*mut f64, usize) -> i32>,
        emit: Option<unsafe extern "C" fn(*const u8, usize) -> i32>,
        worst: *mut f64,
        detail: *mut u8,
        detail_size: usize,
    ) -> i64;
}

/// The seam-safe exact NURBS form of `bytes`.
fn nurbs(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let call = |out: *mut u8, cap: usize| unsafe {
        narwhal_geometry_core_nurbs_convert_seam_safe_v1(bytes.as_ptr(), bytes.len(), out, cap)
    };
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        return Err(format!("its exact NURBS conversion failed ({n})"));
    }
    let mut out = vec![0u8; n as usize];
    if call(out.as_mut_ptr(), out.len()) != n {
        return Err("its exact NURBS conversion changed size".into());
    }
    Ok(out)
}

/// One pole-map pass of the converted `input` (see the module doc).
fn pole_map(input: &[u8], map: MapFn, degree: i32, level: i32) -> Result<(Vec<u8>, f64), String> {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            MAP.with(|m| m.set(None));
            OUT.with(|o| o.borrow_mut().clear());
        }
    }
    let _reset = Reset;
    // SAFETY: only the lifetime is erased; `_reset` clears the pointer before `map` ends.
    let raw: *const (dyn Fn(P3) -> P3 + 'static) = unsafe { std::mem::transmute(map) };
    MAP.with(|m| m.set(Some(raw)));
    let mut worst = 0.0;
    let mut detail = [0u8; 512];
    let status = unsafe {
        narwhal_geometry_core_cage_pole_map_v1(
            input.as_ptr(),
            input.len(),
            degree,
            level,
            Some(map_points),
            Some(emit),
            &mut worst,
            detail.as_mut_ptr(),
            detail.len(),
        )
    };
    if status != 0 {
        let end = detail.iter().position(|b| *b == 0).unwrap_or(0);
        let why = String::from_utf8_lossy(&detail[..end]);
        return Err(if why.is_empty() {
            format!("the exact cage deformation failed ({status})")
        } else {
            format!("the exact cage deformation was refused ({why})")
        });
    }
    let out = OUT.with(|o| std::mem::take(&mut *o.borrow_mut()));
    if out.is_empty() {
        return Err("the exact cage deformation returned nothing".into());
    }
    Ok((out, worst))
}

/// Fractions of each face's UV bounds sampled for the deviation (interior only).
const SAMPLES: [f64; 7] = [0.05, 0.2, 0.35, 0.5, 0.65, 0.8, 0.95];
/// A face whose kept (inside-the-trims) samples differ between input and result --
/// a sample within the grown edge tolerance of a trim flips its in/out state -- is
/// measured again on this central grid.
const CENTRAL: [f64; 3] = [0.4, 0.5, 0.6];

extern "C" {
    fn narwhal_geometry_core_face_normal_samples_v1(
        data: *const u8,
        length: usize,
        u_fractions: *const f64,
        nu: usize,
        v_fractions: *const f64,
        nv: usize,
        out: *mut f64,
        capacity: usize,
    ) -> i64;
}

/// The exact face points of `bytes` at the `fr` x `fr` grid of each face's UV bounds,
/// samples outside the trims dropped, per face.
fn face_samples(bytes: &[u8], fr: &[f64]) -> Result<Vec<Vec<P3>>, String> {
    let call = |out: *mut f64, cap: usize| unsafe {
        narwhal_geometry_core_face_normal_samples_v1(
            bytes.as_ptr(),
            bytes.len(),
            fr.as_ptr(),
            fr.len(),
            fr.as_ptr(),
            fr.len(),
            out,
            cap,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        return Err(format!("its faces cannot be sampled ({n})"));
    }
    let mut out = vec![0f64; n as usize];
    if call(out.as_mut_ptr(), out.len()) != n {
        return Err("the face sample query changed size".into());
    }
    let faces = out[0] as usize;
    let counts: Vec<usize> = out
        .get(1..1 + faces)
        .ok_or("bad face sample header")?
        .iter()
        .map(|c| *c as usize)
        .collect();
    let mut body = out[1 + faces..].chunks_exact(6);
    let mut per = Vec::with_capacity(faces);
    for c in counts {
        let rows: Vec<P3> = body.by_ref().take(c).map(|r| [r[0], r[1], r[2]]).collect();
        if rows.len() != c {
            return Err("bad face sample layout".into());
        }
        per.push(rows);
    }
    Ok(per)
}

fn gap(p: P3, q: P3) -> f64 {
    ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt()
}

/// Max distance between the exactly mapped `before` face samples and `after`'s at the
/// same face parameters (degree elevation and knot insertion keep the parametrisation).
fn deviation(before: &[u8], after: &[u8], map: MapFn) -> Result<f64, String> {
    let (a, b) = (
        face_samples(before, &SAMPLES)?,
        face_samples(after, &SAMPLES)?,
    );
    if a.len() != b.len() {
        return Err("its faces changed under the deformation".into());
    }
    let mut central = None;
    let mut worst: f64 = 0.0;
    for (f, (pa, pb)) in a.iter().zip(&b).enumerate() {
        let (pa, pb) = if pa.len() == pb.len() {
            (pa, pb)
        } else {
            if central.is_none() {
                central = Some((
                    face_samples(before, &CENTRAL)?,
                    face_samples(after, &CENTRAL)?,
                ));
            }
            let (ca, cb) = central.as_ref().expect("set");
            match (ca.get(f), cb.get(f)) {
                (Some(x), Some(y)) if x.len() == y.len() => (x, y),
                _ => return Err("its trimmed face samples changed under the deformation".into()),
            }
        };
        for (p, q) in pa.iter().zip(pb) {
            worst = worst.max(gap(map(*p), *q));
        }
    }
    Ok(worst)
}

/// The exact shape `source` deformed by `map` (module doc). `degree`: the least degree
/// every surface and edge curve is raised to (1 keeps the structure). `refine_to`:
/// refine by exact knot insertion, one span halving per pass, until the measured
/// deviation is within it or `max_levels` passes were made. Err names why it was
/// refused; nothing is approximated by facets.
pub fn cage_deform(
    source: &Source,
    map: MapFn,
    degree: i32,
    refine_to: Option<f64>,
    max_levels: i32,
) -> Result<Deformed, String> {
    let bytes = crate::exact::brep_bytes(source)?;
    let before = inspect_brep(&bytes)?;
    let input = nurbs(&bytes)?;
    let attempt = |level: i32| -> Result<Deformed, String> {
        let (out, gap) = pole_map(&input, map, degree, level)?;
        let after = inspect_brep(&out)?;
        if after.valid == 0 {
            return Err("OCCT finds the deformed shape invalid, so it was refused".into());
        }
        if (after.face_count, after.edge_count, after.vertex_count)
            != (before.face_count, before.edge_count, before.vertex_count)
        {
            return Err("the deformation changed the shape's topology, so it was refused".into());
        }
        if before.airtight != 0 && after.airtight == 0 {
            return Err("the deformed shape is no longer airtight, so it was refused".into());
        }
        let deviation = deviation(&input, &out, map)?.max(gap);
        Ok(Deformed {
            bytes: out,
            deviation,
            gap,
        })
    };
    let mut best = attempt(0)?;
    let Some(tol) = refine_to else {
        return Ok(best);
    };
    // Accurate: refine while it helps. A deeper level OCCT refuses ends the refinement
    // with the best valid result so far (each one passed every check above).
    for level in 1..=max_levels {
        if best.deviation <= tol {
            break;
        }
        match attempt(level) {
            Ok(d) if d.deviation < best.deviation => best = d,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    Ok(best)
}
