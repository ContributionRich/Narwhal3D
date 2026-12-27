//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The faces, edges and vertices of an exact shape with their analytic parameters and
//! adjacency (`cpp/sub_objects.inc`), as JSON rows. Every index is 1-based in
//! `TopExp::MapShapes` order: the numbering bevel recipes and local moves use.
use crate::*;
use serde_json::{json, Map, Value};

extern "C" {
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_sub_objects(
        data: *const u8,
        length: usize,
        kind: u32,
        first: usize,
        count: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
        total: *mut usize,
    ) -> i32;
}

/// Most parts one call returns.
pub const MAX_SUB_OBJECTS: usize = 1024;

/// `GeomAbs_SurfaceType` order (the document summary's face names, then the two it refuses).
const SURFACES: [&str; 11] = [
    "PLANE",
    "CYLINDER",
    "CONE",
    "SPHERE",
    "TORUS",
    "BEZIER",
    "BSPLINE",
    "REVOLUTION",
    "EXTRUSION",
    "OFFSET",
    "OTHER",
];
/// `GeomAbs_CurveType` order.
const CURVES: [&str; 9] = [
    "LINE",
    "CIRCLE",
    "ELLIPSE",
    "HYPERBOLA",
    "PARABOLA",
    "BEZIER",
    "BSPLINE",
    "OFFSET",
    "OTHER",
];

/// Reads the adapter's flat record stream; `None` once it is malformed.
struct Stream<'a>(&'a [f64]);
impl<'a> Stream<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [f64]> {
        let (head, tail) = self.0.split_at_checked(n)?;
        self.0 = tail;
        Some(head)
    }
    fn ids(&mut self) -> Option<Vec<u64>> {
        let n = self.take(1)?[0] as usize;
        Some(self.take(n)?.iter().map(|v| *v as u64).collect())
    }
}

fn face_row(s: &mut Stream) -> Option<Map<String, Value>> {
    let h = s.take(4)?;
    let p = s.take(11)?;
    let name = *SURFACES.get(h[0] as usize)?;
    let mut row = json!({ "type": name });
    let params = match name {
        "PLANE" => json!({"origin": p[..3], "normal": p[3..6]}),
        "CYLINDER" => json!({"radius": p[0], "axis_origin": p[1..4], "axis_direction": p[4..7],
            "concave": h[1] == 1.0}),
        "CONE" => json!({"reference_radius": p[0], "half_angle_radians": p[1], "apex": p[2..5],
            "axis_origin": p[5..8], "axis_direction": p[8..11]}),
        "SPHERE" => json!({"radius": p[0], "center": p[1..4], "concave": h[1] == 1.0}),
        "TORUS" => json!({"major_radius": p[0], "minor_radius": p[1], "center": p[2..5],
            "axis_direction": p[5..8]}),
        "REVOLUTION" => json!({"axis_origin": p[..3], "axis_direction": p[3..6]}),
        "EXTRUSION" => json!({"direction": p[..3]}),
        "BEZIER" | "BSPLINE" => json!({"degree_u": h[2], "degree_v": h[3]}),
        _ => json!({}),
    };
    let row_map = row.as_object_mut()?;
    row_map.extend(params.as_object()?.clone());
    row_map.insert("edges".into(), json!(s.ids()?));
    Some(std::mem::take(row_map))
}

fn edge_row(s: &mut Stream) -> Option<Map<String, Value>> {
    let h = s.take(9)?;
    let p = s.take(8)?;
    let name = if h[0] < 0.0 {
        "DEGENERATE"
    } else {
        *CURVES.get(h[0] as usize)?
    };
    let mut row = json!({"type": name, "closed": h[1] == 1.0, "start": h[3..6], "end": h[6..9]});
    let params = match name {
        "CIRCLE" => json!({"center": p[..3], "axis_direction": p[3..6], "radius": p[6]}),
        "ELLIPSE" => json!({"center": p[..3], "axis_direction": p[3..6],
            "major_radius": p[6], "minor_radius": p[7]}),
        "BEZIER" | "BSPLINE" => json!({ "degree": h[2] }),
        _ => json!({}),
    };
    let row_map = row.as_object_mut()?;
    row_map.extend(params.as_object()?.clone());
    row_map.insert("seam".into(), json!(s.take(1)?[0] == 1.0));
    row_map.insert("faces".into(), json!(s.ids()?));
    row_map.insert("vertices".into(), json!(s.ids()?));
    Some(std::mem::take(row_map))
}

fn rows(kind: u32, first: usize, values: &[f64]) -> Option<Vec<Value>> {
    let mut s = Stream(values);
    let mut out = Vec::new();
    while !s.0.is_empty() {
        let mut row = match kind {
            COMPONENT_FACE => face_row(&mut s)?,
            COMPONENT_EDGE => edge_row(&mut s)?,
            _ => {
                let point = json!(s.take(3)?);
                Map::from_iter([("point".into(), point), ("edges".into(), json!(s.ids()?))])
            }
        };
        row.insert("index".into(), json!(first + out.len() + 1));
        out.push(Value::Object(row));
    }
    Some(out)
}

/// The adapter's record stream and part count (its first pass sizes the stream).
fn records(shape: &[u8], kind: u32, first: usize, count: usize) -> Result<(Vec<f64>, usize), i64> {
    let (mut required, mut total) = (0usize, 0usize);
    let mut call = |out: *mut f64, capacity: usize| {
        let status = unsafe {
            narwhal_occt_adapter_sub_objects(
                shape.as_ptr(),
                shape.len(),
                kind,
                first,
                count,
                out,
                capacity,
                &mut required,
                &mut total,
            )
        };
        (status, required, total)
    };
    match call(ptr::null_mut(), 0) {
        (ADAPTER_OK, 0, total) => Ok((Vec::new(), total)),
        (ADAPTER_BUFFER_TOO_SMALL, n, _) if n <= MAX_BUFFER_BYTES / 8 => {
            let mut values = vec![0.0; n];
            match call(values.as_mut_ptr(), n) {
                (ADAPTER_OK, again, total) if again == n => Ok((values, total)),
                (ADAPTER_OK | ADAPTER_BUFFER_TOO_SMALL, ..) => Err(ERROR_KERNEL_FAILURE),
                (status, ..) => Err(adapter_error(status)),
            }
        }
        (ADAPTER_BUFFER_TOO_SMALL, ..) => Err(ERROR_LIMIT_EXCEEDED),
        (ADAPTER_OK, ..) => Err(ERROR_KERNEL_FAILURE),
        (status, ..) => Err(adapter_error(status)),
    }
}

/// Up to `count` parts of `kind` from 0-based `first`: `{"total": n, "rows": [...]}`.
pub fn sub_objects(shape: &[u8], kind: u32, first: usize, count: usize) -> Result<Vec<u8>, i64> {
    let (values, total) = records(shape, kind, first, count)?;
    let rows = rows(kind, first, &values).ok_or(ERROR_KERNEL_FAILURE)?;
    serde_json::to_vec(&json!({"total": total, "rows": rows})).map_err(|_| ERROR_UNEXPECTED_FAILURE)
}

/// Steps per model unit [`shape_identity`] rounds to: 2^-24 (6e-8), above the rounding of a
/// recipe replayed or a master re-encoded, below every modelling tolerance. A binary step puts
/// short decimals and binary fractions well away from a rounding boundary.
const IDENTITY_STEPS: f64 = 16_777_216.0;

/// The numbered topology and geometry of the whole shape as little-endian `i64`s, equal for two
/// encodings of one shape and different once any face, edge or vertex is added, removed,
/// renumbered or moved: what a caller hashes to pin part indices.
pub fn shape_identity(shape: &[u8]) -> Result<Vec<u8>, i64> {
    let (values, _) = records(shape, 0, 0, 0)?;
    let mut out = Vec::with_capacity(values.len() * 8);
    for v in values {
        let step = (v * IDENTITY_STEPS).round();
        if step.abs() >= 9.0e18 {
            return Err(ERROR_LIMIT_EXCEEDED);
        }
        out.extend_from_slice(&(step as i64).to_le_bytes());
    }
    Ok(out)
}

/// Copies `result` out in the two-pass protocol: its length, written when `capacity` suffices.
unsafe fn deliver(result: Result<Vec<u8>, i64>, output: *mut u8, capacity: usize) -> i64 {
    match result {
        Ok(bytes) if bytes.len() > MAX_BUFFER_BYTES => ERROR_LIMIT_EXCEEDED,
        Ok(bytes) => {
            if bytes.len() <= capacity {
                unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
            }
            bytes.len() as i64
        }
        Err(code) => code,
    }
}

/// [`shape_identity`] of caller-owned BinTools bytes. Returns the byte length, writing it when
/// `capacity` suffices, or a negative error.
/// # Safety
/// `data` must be readable for `length` bytes and `output` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_shape_identity_v1(
    data: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(data, length)
        || !output_metadata_is_valid(output, capacity)
        || spans_overlap(data, length, output, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let shape = unsafe { std::slice::from_raw_parts(data, length) };
        unsafe { deliver(shape_identity(shape), output, capacity) }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// [`sub_objects`] of caller-owned BinTools bytes (`kind` 1 face, 2 edge, 3 vertex; `count`
/// 1..=[`MAX_SUB_OBJECTS`]). Returns the JSON byte length, writing it when `capacity` suffices,
/// or a negative error.
/// # Safety
/// `data` must be readable for `length` bytes and `output` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_sub_objects_v1(
    data: *const u8,
    length: usize,
    kind: u32,
    first: usize,
    count: usize,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0
        || length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
        || count > MAX_SUB_OBJECTS
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !(COMPONENT_FACE..=COMPONENT_VERTEX).contains(&kind)
        || count == 0
        || !span_metadata_is_valid(data, length)
        || !output_metadata_is_valid(output, capacity)
        || spans_overlap(data, length, output, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let shape = unsafe { std::slice::from_raw_parts(data, length) };
        unsafe { deliver(sub_objects(shape, kind, first, count), output, capacity) }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_detmath::DetMath;

    fn replayed(recipe: &Value) -> Vec<u8> {
        crate::recipe::replay_recipe(recipe.to_string().as_bytes(), 0).expect("the recipe replays")
    }

    fn read(shape: &[u8], kind: u32, first: usize, count: usize) -> Value {
        let call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_sub_objects_v1(
                shape.as_ptr(),
                shape.len(),
                kind,
                first,
                count,
                out,
                cap,
            )
        };
        let n = call(ptr::null_mut(), 0);
        assert!(n > 0, "refused: {n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        serde_json::from_slice(&out).unwrap()
    }

    fn of_type<'a>(v: &'a Value, name: &str) -> Vec<&'a Value> {
        let rows = v["rows"].as_array().unwrap();
        rows.iter().filter(|r| r["type"] == name).collect()
    }

    fn near(v: &Value, want: &[f64]) -> bool {
        let got: Vec<f64> = match v {
            Value::Array(a) => a.iter().map(|x| x.as_f64().unwrap()).collect(),
            v => vec![v.as_f64().unwrap()],
        };
        got.len() == want.len() && got.iter().zip(want).all(|(a, b)| (a - b).abs() <= 1e-12)
    }

    fn at(x: f64, y: f64, z: f64) -> Value {
        json!([1, 0, 0, x, 0, 1, 0, y, 0, 0, 1, z, 0, 0, 0, 1])
    }

    /// A 10x8x6 box drilled through in Z at (3, 5) with radius 2: hand-derived faces, edges,
    /// vertices and adjacency. The hole's wall is concave, a solid cylinder's is not.
    #[test]
    fn a_drilled_box_lists_its_exact_parts() {
        let shape = replayed(&json!({"kind":"boolean","op":"DIFFERENCE",
            "a":{"kind":"box","dx":10,"dy":8,"dz":6},
            "b":{"kind":"cylinder","radius":2,"height":10,"xform":at(3.0, 5.0, -2.0)}}));
        let faces = read(&shape, COMPONENT_FACE, 0, 64);
        assert_eq!(faces["total"], 7, "{faces}");
        assert_eq!(of_type(&faces, "PLANE").len(), 6);
        let walls = of_type(&faces, "CYLINDER");
        assert_eq!(walls.len(), 1);
        let wall = walls[0];
        assert!(near(&wall["radius"], &[2.0]), "{wall}");
        let o: Vec<f64> = serde_json::from_value(wall["axis_origin"].clone()).unwrap();
        assert!(
            (o[0] - 3.0).abs() < 1e-12 && (o[1] - 5.0).abs() < 1e-12,
            "{wall}"
        );
        let z = wall["axis_direction"][2].as_f64().unwrap();
        assert!((z.abs() - 1.0).abs() < 1e-12, "{wall}");
        assert_eq!(wall["concave"], true);
        // Each plane's normal points out of the material: away from the box centre.
        for plane in of_type(&faces, "PLANE") {
            let o: Vec<f64> = serde_json::from_value(plane["origin"].clone()).unwrap();
            let n: Vec<f64> = serde_json::from_value(plane["normal"].clone()).unwrap();
            let c = [5.0, 4.0, 3.0];
            let d: f64 = (0..3).map(|k| (o[k] - c[k]) * n[k]).sum();
            assert!(d > 0.0, "{plane}");
        }
        // 12 box edges, two rims and the wall's seam.
        let edges = read(&shape, COMPONENT_EDGE, 0, 64);
        assert_eq!(edges["total"], 15);
        assert_eq!(of_type(&edges, "LINE").len(), 13);
        let rims = of_type(&edges, "CIRCLE");
        assert_eq!(rims.len(), 2);
        for rim in rims {
            assert!(near(&rim["radius"], &[2.0]), "{rim}");
            assert_eq!(rim["closed"], true);
            assert_eq!(rim["seam"], false);
            let ids = rim["faces"].as_array().unwrap();
            assert!(ids.len() == 2 && ids.contains(&wall["index"]), "{rim}");
        }
        let rows = edges["rows"].as_array().unwrap();
        let seams: Vec<&Value> = rows.iter().filter(|e| e["seam"] == true).collect();
        assert_eq!(seams.len(), 1);
        assert_eq!(seams[0]["faces"], json!([wall["index"]]));
        let vertices = read(&shape, COMPONENT_VERTEX, 0, 64);
        assert_eq!(vertices["total"], 10);
        // Every adjacency list agrees with the opposite one.
        for v in vertices["rows"].as_array().unwrap() {
            for e in v["edges"].as_array().unwrap() {
                let e = &rows[e.as_u64().unwrap() as usize - 1];
                assert!(e["vertices"].as_array().unwrap().contains(&v["index"]));
                let p: Vec<f64> = serde_json::from_value(v["point"].clone()).unwrap();
                assert!(near(&e["start"], &p) || near(&e["end"], &p), "{v} {e}");
            }
        }
        for f in faces["rows"].as_array().unwrap() {
            for e in f["edges"].as_array().unwrap() {
                let e = &rows[e.as_u64().unwrap() as usize - 1];
                assert!(e["faces"].as_array().unwrap().contains(&f["index"]));
            }
        }
        // Pages carry absolute indices.
        let page = read(&shape, COMPONENT_EDGE, 5, 4);
        assert_eq!(page["total"], 15);
        assert_eq!(page["rows"], json!(rows[5..9]));
        assert_eq!(
            read(&shape, COMPONENT_EDGE, 15, 4),
            json!({"total":15,"rows":[]})
        );
    }

    /// Closed-form parameters of the other analytic surfaces, one placed away from the origin.
    #[test]
    fn analytic_surfaces_report_their_parameters() {
        let f = |r: Value| read(&replayed(&r), COMPONENT_FACE, 0, 64);
        let c = f(json!({"kind":"cylinder","radius":3,"height":5,"xform":at(1.0, 2.0, 3.0)}));
        let c = of_type(&c, "CYLINDER")[0].clone();
        assert_eq!(c["concave"], false);
        assert!(near(&c["axis_origin"], &[1.0, 2.0, 3.0]), "{c}");
        let s = f(json!({"kind":"sphere","radius":2,"xform":at(1.0, 2.0, 3.0)}));
        let s = of_type(&s, "SPHERE")[0].clone();
        assert!(near(&s["radius"], &[2.0]) && near(&s["center"], &[1.0, 2.0, 3.0]));
        assert_eq!(s["concave"], false);
        let t = f(json!({"kind":"torus","major":5,"minor":1}));
        let t = of_type(&t, "TORUS")[0].clone();
        assert!(near(&t["major_radius"], &[5.0]) && near(&t["minor_radius"], &[1.0]));
        let k = f(json!({"kind":"cone","radius":3,"height":4}));
        let k = of_type(&k, "CONE")[0].clone();
        assert!(near(&k["apex"], &[0.0, 0.0, 4.0]), "{k}");
        let half = k["half_angle_radians"].as_f64().unwrap().abs();
        assert!((half - (3.0f64 / 4.0).datan()).abs() < 1e-12, "{k}");
        // The poles of a sphere are degenerate edges: listed, never offered as curves.
        let e = read(
            &replayed(&json!({"kind":"sphere","radius":2})),
            COMPONENT_EDGE,
            0,
            64,
        );
        assert_eq!(of_type(&e, "DEGENERATE").len(), 2, "{e}");
    }

    /// Equal for a solid built in place and the same solid moved there by a transform of its
    /// bytes; different for any other size, place or drilled hole.
    #[test]
    fn the_identity_follows_the_shape_not_its_encoding() {
        let id = |r: &Value| shape_identity(&replayed(r)).unwrap();
        let box_at = |x: f64| json!({"kind":"box","dx":10,"dy":8,"dz":6,"xform":at(x, 0.1, 0.0)});
        let base = id(&box_at(0.3));
        assert_eq!(base, id(&box_at(0.3)));
        let moved = |shape: &[u8], x: f64, y: f64| {
            let m: [f64; 16] = serde_json::from_value(at(x, y, 0.0)).unwrap();
            let call = |out: *mut u8, cap: usize| unsafe {
                crate::document_master::narwhal_geometry_core_transform_brep_v1(
                    shape.as_ptr(),
                    shape.len(),
                    m.as_ptr(),
                    4,
                    out,
                    cap,
                )
            };
            let n = call(ptr::null_mut(), 0);
            assert!(n > 0, "{n}");
            let mut out = vec![0u8; n as usize];
            assert_eq!(call(out.as_mut_ptr(), out.len()), n);
            out
        };
        // 0.1 + 0.2 is not 0.3 in binary: the encodings differ, the shape does not.
        let there = moved(&moved(&replayed(&box_at(0.0)), 0.1, 0.0), 0.2, 0.0);
        assert_ne!(there, replayed(&box_at(0.3)));
        assert_eq!(shape_identity(&there).unwrap(), base);
        assert_ne!(id(&box_at(0.300001)), base);
        let drilled = |r: f64| {
            json!({"kind":"boolean","op":"DIFFERENCE","a":box_at(0.3),
            "b":{"kind":"cylinder","radius":r,"height":10,"xform":at(3.0, 5.0, -2.0)}})
        };
        assert_ne!(id(&drilled(2.0)), base);
        assert_ne!(id(&drilled(2.0)), id(&drilled(2.00001)));
    }

    #[test]
    fn malformed_calls_are_refused() {
        let shape = replayed(&json!({"kind":"box","dx":1,"dy":1,"dz":1}));
        let call = |length: usize, kind: u32, count: usize| unsafe {
            narwhal_geometry_core_sub_objects_v1(
                shape.as_ptr(),
                length,
                kind,
                0,
                count,
                ptr::null_mut(),
                0,
            )
        };
        assert_eq!(call(shape.len(), 0, 1), ERROR_INVALID_ARGUMENT);
        assert_eq!(call(shape.len(), 4, 1), ERROR_INVALID_ARGUMENT);
        assert_eq!(call(shape.len(), 1, 0), ERROR_INVALID_ARGUMENT);
        assert_eq!(
            call(shape.len(), 1, MAX_SUB_OBJECTS + 1),
            ERROR_LIMIT_EXCEEDED
        );
        assert_eq!(call(0, 1, 1), ERROR_LIMIT_EXCEEDED);
        assert_eq!(call(8, 1, 1), ERROR_MALFORMED_BREP);
    }
}
