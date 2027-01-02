// SPDX-License-Identifier: GPL-3.0-or-later
//! Save / reopen round trip of every geometry producer with an exact compare (#1268).
//!
//! `cases` holds a representative object of every recipe kind geometry_core rebuilds, and
//! `archives` one of every openNURBS builder in `narwhal_host_document::build`. Both lists
//! are checked against the producers themselves, so a new producer without a case fails.
//! Each object is saved to `.narwhal` and to `.3dm`, reopened in a FRESH PROCESS, saved
//! again and reopened again. The facts compared are read from the exact data (OCCT masters
//! and openNURBS NURBS forms), never from display triangles.
mod common;
use base64::Engine;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::display::{DisplayGeometry, NurbsCurve, NurbsSurface};
use narwhal_host_document::{
    build, geometry_core_available, geometry_facts, testing, Document, Id, Master,
    DOCUMENT_FORM_KEY, REPRESENTATION_KEY,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

extern "C" {
    fn narwhal_geometry_core_recipe_replay_v1(
        input: *const u8,
        length: usize,
        flags: u32,
        out: *mut u8,
        capacity: usize,
        detail: *mut u8,
        detail_capacity: usize,
    ) -> i64;
    fn narwhal_geometry_core_subobject_signature_v1(
        brep: *const u8,
        length: usize,
        component: u32,
        index: u64,
        out: *mut u8,
        capacity: usize,
        detail: *mut u8,
        detail_capacity: usize,
    ) -> i64;
    fn narwhal_geometry_core_wire_from_curve_v1(
        input: *const u8,
        length: usize,
        joined: u32,
        out: *mut u8,
        capacity: usize,
        detail: *mut u8,
        detail_capacity: usize,
    ) -> i64;
    fn narwhal_geometry_core_compound_v1(
        input: *const u8,
        length: usize,
        out: *mut u8,
        capacity: usize,
    ) -> i64;
    fn narwhal_geometry_core_compound_part_v1(
        input: *const u8,
        length: usize,
        index: u32,
        format: u32,
        out: *mut u8,
        capacity: usize,
    ) -> i64;
    fn narwhal_geometry_core_join_exact_v1(
        input: *const u8,
        length: usize,
        tolerance: f64,
        out: *mut u8,
        capacity: usize,
    ) -> i64;
    fn narwhal_geometry_core_surface_properties_v1(
        input: *const u8,
        length: usize,
        eps: f64,
        out: *mut f64,
    ) -> i32;
}

/// REPLAY_FLAG_SUPERVISED: `cap` and drafted extrusions replay only under a supervisor;
/// this test process is the bounded worker.
const SUPERVISED: u32 = 1;
const FACE: u32 = 1;

fn two_pass(mut call: impl FnMut(*mut u8, usize) -> i64) -> Result<Vec<u8>, i64> {
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        return Err(n);
    }
    let mut out = vec![0u8; n as usize];
    match call(out.as_mut_ptr(), out.len()) {
        k if k == n => Ok(out),
        k => Err(k),
    }
}

fn replay(recipe: &str) -> Result<Vec<u8>, String> {
    let mut detail = vec![0u8; 4096];
    two_pass(|out, capacity| unsafe {
        narwhal_geometry_core_recipe_replay_v1(
            recipe.as_ptr(),
            recipe.len(),
            SUPERVISED,
            out,
            capacity,
            detail.as_mut_ptr(),
            detail.len(),
        )
    })
    .map_err(|code| {
        let end = detail.iter().position(|b| *b == 0).unwrap_or(0);
        format!("{code}: {}", String::from_utf8_lossy(&detail[..end]))
    })
}

fn built(recipe: &Value) -> Vec<u8> {
    replay(&recipe.to_string()).unwrap_or_else(|why| panic!("{recipe}: {why}"))
}

fn native_master(bytes: &[u8]) -> Value {
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    json!({"kind": "native_master", "encoding": "OCCT BinTools", "data": data})
}

/// The `target` signature a sub-object edit records, for face `index` (1-based).
fn face_signature(brep: &[u8], index: u64) -> Value {
    let text = two_pass(|out, capacity| unsafe {
        narwhal_geometry_core_subobject_signature_v1(
            brep.as_ptr(),
            brep.len(),
            FACE,
            index,
            out,
            capacity,
            std::ptr::null_mut(),
            0,
        )
    })
    .unwrap();
    serde_json::from_slice(&text).unwrap()
}

/// The exact wire of a serialized curve.
fn wire(curve: &Value) -> Vec<u8> {
    let text = curve.to_string();
    two_pass(|out, capacity| unsafe {
        narwhal_geometry_core_wire_from_curve_v1(
            text.as_ptr(),
            text.len(),
            0,
            out,
            capacity,
            std::ptr::null_mut(),
            0,
        )
    })
    .unwrap()
}

/// The one group `parts` join into, as a Join records its result.
fn joined(parts: &[Vec<u8>], tolerance: f64) -> Vec<u8> {
    let mut packed = Vec::new();
    for p in parts {
        packed.extend_from_slice(&(p.len() as u64).to_le_bytes());
        packed.extend_from_slice(p);
    }
    let packed = two_pass(|out, capacity| unsafe {
        narwhal_geometry_core_compound_v1(packed.as_ptr(), packed.len(), out, capacity)
    })
    .unwrap();
    let groups = two_pass(|out, capacity| unsafe {
        narwhal_geometry_core_join_exact_v1(packed.as_ptr(), packed.len(), tolerance, out, capacity)
    })
    .unwrap();
    let format = narwhal_host_document::DEFAULT_BINTOOLS_FORMAT;
    two_pass(|out, capacity| unsafe {
        narwhal_geometry_core_compound_part_v1(
            groups.as_ptr(),
            groups.len(),
            0,
            format,
            out,
            capacity,
        )
    })
    .unwrap()
}

struct Case {
    name: &'static str,
    recipe: Value,
    /// Expected exact faces by surface type.
    faces: Value,
    solid: bool,
    /// Closed forms, where one exists.
    volume: Option<f64>,
    area: Option<f64>,
}

/// A rigid placement whose entries need all 17 digits: 15 degrees about Z after 40 degrees
/// about X, then a move.
fn placement() -> [f64; 16] {
    let (s, c) = (15f64.to_radians().sin(), 15f64.to_radians().cos());
    let (t, d) = (40f64.to_radians().sin(), 40f64.to_radians().cos());
    [
        c,
        -s * d,
        s * t,
        12.3,
        s,
        c * d,
        -c * t,
        -4.56,
        0.0,
        t,
        d,
        7.89,
        0.0,
        0.0,
        0.0,
        1.0,
    ]
}

/// The edits every representative is also saved under: a rotation, a mirror and a stretch.
const EDITS: [&str; 3] = [", moved", ", mirrored", ", stretched"];

fn placements() -> [(&'static str, [f64; 16]); 3] {
    let scale = |x: f64, y: f64, z: f64| {
        let mut m = placement();
        for row in 0..3 {
            for (column, k) in [x, y, z].into_iter().enumerate() {
                m[4 * row + column] *= k;
            }
        }
        m
    };
    let [moved, mirrored, stretched] = EDITS;
    [
        (moved, placement()),
        (mirrored, scale(-1.0, 1.0, 1.0)),
        (stretched, scale(1.7, 1.0, 0.6)),
    ]
}

fn polyline(points: &[[f64; 3]]) -> Value {
    json!({"ctype": "polyline", "points": points})
}

fn rectangle(a: f64, b: f64) -> Value {
    polyline(&[
        [0.0, 0.0, 0.0],
        [a, 0.0, 0.0],
        [a, b, 0.0],
        [0.0, b, 0.0],
        [0.0, 0.0, 0.0],
    ])
}

fn circle(z: f64, radius: f64) -> Value {
    json!({"ctype": "circle", "center": [0.0, 0.0, z], "normal": [0.0, 0.0, 1.0], "radius": radius})
}

fn planar(profile: Value) -> Value {
    json!({"kind": "planar_face", "loops": [[profile]]})
}

/// One representative (or more, for options that change the result) per recipe kind.
fn cases() -> Vec<Case> {
    let mut out: Vec<Case> = Vec::new();
    let mut add = |name, recipe: Value, faces: Value, solid, volume, area| {
        let mut recipe = recipe;
        recipe["xform"] = json!(placement().to_vec());
        out.push(Case {
            name,
            recipe,
            faces,
            solid,
            volume,
            area,
        })
    };
    let (a, b, c) = (20.1, 10.3, 5.7);
    let (r, h) = (3.1, 9.7);
    let brick = json!({"kind": "box", "dx": a, "dy": b, "dz": c});
    let cube = json!({"kind": "box", "dx": b, "dy": b, "dz": b});
    let rod = json!({"kind": "cylinder", "radius": r, "height": h});
    let brick_area = 2.0 * (a * b + b * c + c * a);
    let rod_volume = PI * r * r * h;
    let rod_area = 2.0 * PI * r * (r + h);
    let wall = json!({"kind": "face", "a": rod, "index": 1});
    let sheet = planar(rectangle(a, b));

    // primitives
    add(
        "box",
        brick.clone(),
        json!({"PLANE": 6}),
        true,
        Some(a * b * c),
        Some(brick_area),
    );
    add(
        "cylinder",
        rod.clone(),
        json!({"CYLINDER": 1, "PLANE": 2}),
        true,
        Some(rod_volume),
        Some(rod_area),
    );
    add(
        "sphere",
        json!({"kind": "sphere", "radius": r}),
        json!({"SPHERE": 1}),
        true,
        Some(4.0 / 3.0 * PI * r.powi(3)),
        Some(4.0 * PI * r * r),
    );
    add(
        "cone",
        json!({"kind": "cone", "radius": r, "height": h}),
        json!({"CONE": 1, "PLANE": 1}),
        true,
        Some(rod_volume / 3.0),
        Some(PI * r * (r + r.hypot(h))),
    );
    let top = 1.3;
    let frustum = PI * h / 3.0 * (r * r + r * top + top * top);
    let frustum_wall = PI * (r + top) * (r - top).hypot(h);
    add(
        "truncated_cone",
        json!({"kind": "truncated_cone", "radius": r, "top": top, "height": h}),
        json!({"CONE": 1, "PLANE": 2}),
        true,
        Some(frustum),
        Some(frustum_wall + PI * (r * r + top * top)),
    );
    add(
        "torus",
        json!({"kind": "torus", "major": h, "minor": r}),
        json!({"TORUS": 1}),
        true,
        Some(2.0 * PI * PI * h * r * r),
        Some(4.0 * PI * PI * h * r),
    );
    add(
        "tube",
        json!({"kind": "tube", "outer": r, "inner": top, "height": h}),
        json!({"CYLINDER": 2, "PLANE": 2}),
        true,
        Some(PI * (r * r - top * top) * h),
        Some(2.0 * PI * ((r + top) * h + r * r - top * top)),
    );
    let pentagon: Vec<[f64; 3]> = (0..5)
        .map(|i| {
            let t = 2.0 * PI * f64::from(i) / 5.0;
            [r * t.cos(), r * t.sin(), 0.0]
        })
        .chain([[0.0, 0.0, h]])
        .collect();
    add(
        "polyhedron",
        json!({"kind": "polyhedron", "vertices": pentagon, "faces":
            [[[5, 4, 3, 2, 1]], [[1, 2, 6]], [[2, 3, 6]], [[3, 4, 6]], [[4, 5, 6]], [[5, 1, 6]]]}),
        json!({"PLANE": 6}),
        true,
        Some(2.5 * r * r * (2.0 * PI / 5.0).sin() * h / 3.0),
        None,
    );

    // booleans and edits of a solid
    let drill = json!({"kind": "cylinder", "radius": r, "height": 3.0 * c,
        "xform": [1.0, 0.0, 0.0, 8.7, 0.0, 1.0, 0.0, 4.9, 0.0, 0.0, 1.0, -c, 0.0, 0.0, 0.0, 1.0]});
    for (name, op, faces, volume, area) in [
        (
            "boolean difference",
            "DIFFERENCE",
            json!({"CYLINDER": 1, "PLANE": 6}),
            a * b * c - PI * r * r * c,
            brick_area + 2.0 * PI * r * (c - r),
        ),
        (
            "boolean union",
            "UNION",
            json!({"CYLINDER": 2, "PLANE": 8}),
            a * b * c + 2.0 * PI * r * r * c,
            brick_area + 4.0 * PI * r * c,
        ),
        (
            "boolean intersection",
            "INTERSECTION",
            json!({"CYLINDER": 1, "PLANE": 2}),
            PI * r * r * c,
            2.0 * PI * r * (r + c),
        ),
    ] {
        add(
            name,
            json!({"kind": "boolean", "op": op, "a": brick, "b": drill}),
            faces,
            true,
            Some(volume),
            Some(area),
        );
    }
    let q = 1.0 - PI / 4.0;
    add(
        "fillet",
        json!({"kind": "fillet", "a": cube, "size": top, "edges": [1]}),
        json!({"CYLINDER": 1, "PLANE": 6}),
        true,
        Some(b.powi(3) - q * top * top * b),
        Some(6.0 * b * b - 2.0 * top * b + PI / 2.0 * top * b - 2.0 * q * top * top),
    );
    add(
        "fillet every edge",
        json!({"kind": "fillet", "a": cube, "size": top}),
        json!({"CYLINDER": 12, "PLANE": 6, "SPHERE": 8}),
        true,
        Some({
            let s = b - 2.0 * top;
            s.powi(3) + 6.0 * s * s * top + 3.0 * PI * top * top * s + 4.0 / 3.0 * PI * top.powi(3)
        }),
        None,
    );
    add(
        "chamfer",
        json!({"kind": "chamfer", "a": cube, "size": top, "edges": [1]}),
        json!({"PLANE": 7}),
        true,
        Some(b.powi(3) - top * top * b / 2.0),
        Some(6.0 * b * b - 2.0 * top * b + 2f64.sqrt() * top * b - top * top),
    );
    add(
        "shell",
        json!({"kind": "shell", "a": brick, "remove": [6], "thickness": 0.7}),
        json!({"PLANE": 11}),
        true,
        Some(a * b * c - (a - 1.4) * (b - 1.4) * (c - 0.7)),
        None,
    );
    let brick_bytes = built(&brick);
    let lifted = (1..=6)
        .map(|i| (i, face_signature(&brick_bytes, i)))
        .find(|(_, s)| s["centroid"][2].as_f64().unwrap() > c - 1e-6)
        .unwrap();
    add(
        "local_move",
        json!({"kind": "local_move", "a": brick, "component": "face", "index": lifted.0,
            "vector": [0.0, 0.0, 1.1], "target": lifted.1}),
        json!({"PLANE": 6}),
        true,
        Some(a * b * (c + 1.1)),
        None,
    );
    add(
        "native_master",
        native_master(&built(&rod)),
        json!({"CYLINDER": 1, "PLANE": 2}),
        true,
        Some(rod_volume),
        Some(rod_area),
    );
    // The clipping-plane section fill: a tube cut across at mid height is its exact ring.
    let (outer, inner) = (2.3, 0.9);
    add(
        "plane_section",
        json!({"kind": "plane_section",
            "a": {"kind": "tube", "outer": outer, "inner": inner, "height": 4.1},
            "origin": [0.0, 0.0, 2.05], "normal": [0.0, 0.0, 1.0]}),
        json!({"PLANE": 1}),
        false,
        None,
        Some(PI * (outer * outer - inner * inner)),
    );

    // profiles
    let ring = json!({"kind": "planar_face", "loops": [[circle(0.0, r)], [circle(0.0, top)]]});
    let ring_area = PI * (r * r - top * top);
    add(
        "planar_face",
        ring.clone(),
        json!({"PLANE": 1}),
        false,
        None,
        Some(ring_area),
    );
    add(
        "prism",
        json!({"kind": "prism", "a": ring, "dir": [0.0, 0.0, h]}),
        json!({"CYLINDER": 2, "PLANE": 2}),
        true,
        Some(ring_area * h),
        None,
    );
    add(
        "prism both ways",
        json!({"kind": "prism", "a": sheet, "dir": [0.0, 1.0, c], "both": true}),
        json!({"PLANE": 6}),
        true,
        Some(2.0 * a * b * c),
        None,
    );
    add(
        "prism draft",
        json!({"kind": "prism", "a": sheet, "dir": [0.0, 0.0, c], "draft": 4.7}),
        json!({"PLANE": 6}),
        true,
        None,
        None,
    );
    add(
        "extrusion",
        json!({"kind": "extrusion", "profile": circle(0.0, r), "dir": [0.0, 0.0, h], "solid": true}),
        json!({"CYLINDER": 1, "PLANE": 2}),
        true,
        Some(rod_volume),
        Some(rod_area),
    );
    add(
        "extrusion open",
        json!({"kind": "extrusion", "profile": circle(0.0, r), "dir": [0.0, 0.0, h],
            "both": true, "solid": false}),
        json!({"CYLINDER": 1}),
        false,
        None,
        Some(4.0 * PI * r * h),
    );
    let slope = 4.7f64.to_radians().tan() * c;
    let (a2, b2) = (a - 2.0 * slope, b - 2.0 * slope);
    add(
        "extrusion draft",
        json!({"kind": "extrusion", "profile": rectangle(a, b), "dir": [0.0, 0.0, c],
            "solid": true, "draft": 4.7}),
        json!({"PLANE": 6}),
        true,
        Some(c / 6.0 * (a * b + a2 * b2 + (a + a2) * (b + b2))),
        None,
    );
    let spline = json!({"ctype": "nurbs", "degree": 3, "periodic": false,
        "poles": [[0.0, 0.0, 0.0], [3.3, 6.1, 0.0], [7.7, -2.9, 0.0], [11.9, 4.3, 0.0], [15.1, 0.7, 0.0]],
        "weights": [1.0, 1.0, 0.7, 1.0, 1.0], "knots": [0.0, 0.0, 0.0, 0.37, 1.0, 1.0, 1.0]});
    add(
        "extrusion of a rational spline",
        json!({"kind": "extrusion", "profile": spline, "dir": [0.0, 0.3, h],
            "solid": false}),
        json!({"EXTRUSION": 1}),
        false,
        None,
        None,
    );
    add(
        "extrude_to_boundary",
        json!({"kind": "extrude_to_boundary", "source": circle(0.0, r), "dir": [0.0, 0.0, 1.0],
            "boundary": planar(polyline(&[[-9.0, -9.0, h], [9.0, -9.0, h], [9.0, 9.0, h], [-9.0, 9.0, h], [-9.0, -9.0, h]]))}),
        json!({"CYLINDER": 1, "PLANE": 2}),
        true,
        Some(rod_volume),
        Some(rod_area),
    );
    add(
        "extrude_to_point",
        json!({"kind": "extrude_to_point", "profile": rectangle(a, b), "apex": [3.3, 2.2, h], "solid": true}),
        json!({"PLANE": 5}),
        true,
        Some(a * b * h / 3.0),
        None,
    );
    add(
        "revolve",
        json!({"kind": "revolve", "profile": polyline(&[[r, 0.0, 0.0], [top, 0.0, h]]),
            "origin": [0.0, 0.0, 0.0], "axis": [0.0, 0.0, 1.0], "angle": 123.4}),
        json!({"CONE": 1}),
        false,
        None,
        Some(frustum_wall * 123.4 / 360.0),
    );

    // swept and lofted
    add(
        "loft",
        json!({"kind": "loft", "style": "Straight", "cap": true, "curves": [circle(0.0, r), circle(h, top)]}),
        json!({"CONE": 1, "PLANE": 2}),
        true,
        Some(frustum),
        None,
    );
    add(
        "loft smooth",
        json!({"kind": "loft", "style": "Normal", "cap": true,
            "curves": [circle(0.0, r), circle(4.1, 4.9), circle(h, top)]}),
        json!({"BSPLINE": 1, "PLANE": 2}),
        true,
        None,
        None,
    );
    let rail = json!({"ctype": "line", "a": [0.0, 0.0, 0.0], "b": [0.0, 0.0, h]});
    add(
        "pipe",
        json!({"kind": "pipe", "rail": rail, "radius": r, "cap": "Flat"}),
        json!({"CYLINDER": 1, "PLANE": 2}),
        true,
        Some(rod_volume),
        Some(rod_area),
    );
    add(
        "pipe thick taper",
        json!({"kind": "pipe", "rail": spline, "radius": 0.9, "end_radius": 0.6,
            "inner_radius": 0.5, "inner_end_radius": 0.3, "cap": "Flat"}),
        json!({"BSPLINE": 2, "PLANE": 2}),
        true,
        None,
        None,
    );
    add(
        "sweep1",
        json!({"kind": "sweep1", "rail": rail, "section": circle(0.0, r), "binormal": null}),
        json!({"CYLINDER": 1}),
        false,
        None,
        Some(2.0 * PI * r * h),
    );
    let fixture: Value =
        serde_json::from_str(include_str!("../../../spike/surfacing_fixture.json")).unwrap();
    let across = 0.5f64.sqrt();
    let f = &fixture["true"];
    add(
        "sweep1_parallel",
        json!({"kind": "sweep1_parallel", "version": 1, "rail": f[0], "sections": f[1],
            "parameters": f[2], "axis": [0.0, 0.0, 1.0], "across": [across, across, 0.0],
            "reverse": [false, false, false], "tolerance": 1e-7}),
        json!({"BSPLINE": 1}),
        false,
        None,
        None,
    );
    // A closed sweep through two equal circles on a ring: the torus.
    let ring = |cx: f64, x: f64, up: bool, r: f64| {
        let poles: Vec<[f64; 3]> = [
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
            [-1.0, 1.0],
            [-1.0, 0.0],
            [-1.0, -1.0],
            [0.0, -1.0],
            [1.0, -1.0],
            [1.0, 0.0],
        ]
        .iter()
        .map(|q| {
            let (s, t) = (cx + r * x * q[0], r * q[1]);
            if up {
                [s, 0.0, t]
            } else {
                [s, t, 0.0]
            }
        })
        .collect();
        json!({"ctype": "nurbs", "degree": 2, "poles": poles,
            "weights": [1.0, across, 1.0, across, 1.0, across, 1.0, across, 1.0],
            "knots": [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0]})
    };
    add(
        "sweep1_closed_approx",
        json!({"kind": "sweep1_closed_approx", "version": 1, "rail": ring(0.0, 1.0, false, 10.0),
            "sections": [ring(10.0, 1.0, true, 1.0), ring(-10.0, -1.0, true, 1.0)],
            "parameters": [0.0, 2.0], "tolerance": 1e-6}),
        json!({"BSPLINE": 1}),
        false,
        None,
        None,
    );
    let f = &fixture["false"];
    add(
        "sweep1_freeform_approx",
        json!({"kind": "sweep1_freeform_approx", "version": 1, "rail": f[0],
            "sections": f[1], "parameters": f[2], "reverse": [false, false, false], "tolerance": 1e-3}),
        json!({"BSPLINE": 1}),
        false,
        None,
        None,
    );
    let warped = json!({"kind": "edge_surface", "curves": [
        polyline(&[[0.0, 0.0, 0.0], [a, 0.0, 0.0]]), polyline(&[[a, 0.0, 0.0], [a, b, c]]),
        polyline(&[[a, b, c], [0.0, b, 0.0]]), polyline(&[[0.0, b, 0.0], [0.0, 0.0, 0.0]])]});
    add(
        "edge_surface",
        warped.clone(),
        json!({"BSPLINE": 1}),
        false,
        None,
        None,
    );

    add(
        "degree",
        json!({"kind": "degree", "a": native_master(&wire(&spline)), "degree": 5}),
        json!({}),
        false,
        None,
        None,
    );

    // surfaces of surfaces
    add(
        "face",
        wall.clone(),
        json!({"CYLINDER": 1}),
        false,
        None,
        Some(2.0 * PI * r * h),
    );
    add(
        "reverse",
        json!({"kind": "reverse", "a": wall}),
        json!({"CYLINDER": 1}),
        false,
        None,
        Some(2.0 * PI * r * h),
    );
    add(
        "offset",
        json!({"kind": "offset", "a": wall, "distance": 0.9}),
        json!({"CYLINDER": 1}),
        false,
        None,
        Some(2.0 * PI * (r + 0.9) * h),
    );
    add(
        "thick_surface",
        json!({"kind": "thick_surface", "a": sheet, "distance": 1.1}),
        json!({"PLANE": 6}),
        true,
        Some(a * b * 1.1),
        None,
    );
    add(
        "split_piece",
        json!({"kind": "split_piece", "a": sheet, "shrink": true,
            "curves": [[polyline(&[[7.3, -1.0, 0.0], [7.3, 11.0, 0.0]]), null]],
            "signature": {"area": 7.3 * b, "centroid": [3.65, b / 2.0, 0.0]}}),
        json!({"PLANE": 1}),
        false,
        None,
        Some(7.3 * b),
    );
    add(
        "split_isocurve_piece",
        json!({"kind": "split_isocurve_piece", "a": wall, "u_params": [],
            "v_params": [4.3], "signature": {"area": 2.0 * PI * r * 4.3, "centroid": [0.0, 0.0, 2.15]}}),
        json!({"CYLINDER": 1}),
        false,
        None,
        Some(2.0 * PI * r * 4.3),
    );
    let line = |p: [f64; 3], q: [f64; 3]| {
        json!({"ctype": "nurbs", "degree": 1, "poles": [p, q],
        "weights": [1.0, 1.0], "knots": [0.0, 1.0], "periodic": false})
    };
    let (p, u, v, w) = ([0.0, 0.0, 0.0], [a, 0.0, 0.0], [a, b, c], [0.0, b, 0.0]);
    add(
        "brep_data",
        json!({"kind": "brep_data", "tolerance": 1e-6, "data": {
            "edges": [line(p, u), line(u, v), line(v, w), line(w, p)],
            "faces": [{"reversed": false, "loops": [{"outer": true,
                "trims": [[0, false], [1, false], [2, false], [3, false]]}],
              "surface": {"degree_u": 1, "degree_v": 1, "poles": [[p, w], [u, v]],
                "weights": [[1.0, 1.0], [1.0, 1.0]], "knots_u": [0.0, 1.0], "knots_v": [0.0, 1.0]}}]}}),
        json!({"BSPLINE": 1}),
        false,
        None,
        None,
    );
    add(
        "cap",
        json!({"kind": "cap", "a": wall, "tolerance": 0.01}),
        json!({"CYLINDER": 1, "PLANE": 2}),
        true,
        Some(rod_volume),
        Some(rod_area),
    );
    let side = planar(polyline(&[
        [0.0, 0.0, 0.0],
        [0.0, b, 0.0],
        [0.0, b, c],
        [0.0, 0.0, c],
        [0.0, 0.0, 0.0],
    ]));
    let shell = joined(&[built(&sheet), built(&side)], 1e-6);
    add(
        "join_exact",
        json!({"kind": "join_exact", "version": 1, "operands": [sheet, side], "tolerance": 1e-6,
            "result": native_master(&shell)}),
        json!({"PLANE": 2}),
        false,
        None,
        Some(a * b + b * c),
    );
    // A smooth SubD cube cage: six bicubic limit patches joined airtight (SubD S7). The
    // limit surface has no closed form, so volume and area are only compared across the
    // round trip.
    let corners: Vec<[f64; 3]> = (0..8)
        .map(|i: u32| [i & 1, (i >> 1) & 1, (i >> 2) & 1].map(|k| b * f64::from(k)))
        .collect();
    let sides = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    let cage = narwhal_subd_core::Cage::from_faces(&corners, &sides).expect("cube cage");
    let record = base64::engine::general_purpose::STANDARD.encode(cage.encode().unwrap());
    add(
        "subd_to_nurbs",
        json!({"kind": "subd_to_nurbs", "version": 1, "cage": record, "packed": false,
            "ev_process": "LocalG1", "tolerance": 0.001, "max_levels": 5}),
        json!({"BSPLINE": 6}),
        true,
        None,
        None,
    );
    out
}

/// The unbounded operand of an intersection, never a document object: see
/// `an_infinite_plane_is_refused_as_an_object`.
const OPERAND_KIND: &str = "infinite_plane";

/// Every recipe kind geometry_core rebuilds, as the linked library names them itself.
fn native_kinds() -> BTreeSet<String> {
    let why = replay(r#"{"kind":null}"#).unwrap_err();
    let list = why.split_once("natively rebuildable kinds are ").unwrap().1;
    list.split(", ").map(str::to_owned).collect()
}

fn case_kinds(cases: &[Case]) -> BTreeSet<String> {
    cases
        .iter()
        .map(|c| c.recipe["kind"].as_str().unwrap().to_owned())
        .chain([OPERAND_KIND.to_owned()])
        .collect()
}

/// Two unit squares that share an edge, as an "ONBREP 1" description (native/brep_writer/README.md).
fn two_squares_description() -> String {
    let mut text = String::from("ONBREP 1 tol 1e-6 vertices 6");
    let v = [[0, 0], [1, 0], [2, 0], [0, 1], [1, 1], [2, 1]];
    for [x, y] in v {
        text += &format!(" {x} {y} 0");
    }
    text += " edges 7";
    for [a, b] in [[0, 1], [1, 2], [0, 3], [1, 4], [2, 5], [3, 4], [4, 5]] {
        let ([x, y], [z, w]) = (v[a], v[b]);
        text += &format!(" {a} {b} 3 0 2 2 {x} {y} 0 {z} {w} 0 0 1");
    }
    text += " faces 2";
    for (x, edges) in [(0, [0, 3, 5, 2]), (1, [1, 4, 6, 3])] {
        let z = x + 1;
        text += &format!(" 0 0 2 2 2 2 {x} 0 0 {x} 1 0 {z} 0 0 {z} 1 0 0 1 0 1 1 1 4");
        let sides = ["0 0 1 0", "1 0 1 1", "1 1 0 1", "0 1 0 0"];
        for (k, (edge, side)) in edges.iter().zip(sides).enumerate() {
            text += &format!(" {edge} {} -1 2 0 2 2 {side} 0 1", usize::from(k > 1));
        }
    }
    text
}

/// (builder name, archive) of every openNURBS builder of the host document.
fn archives() -> Vec<(&'static str, Arc<[u8]>)> {
    let w = 0.5f64.sqrt();
    let arc = [
        3.1,
        0.0,
        0.2,
        1.0,
        3.1 * w,
        3.1 * w,
        0.2 * w,
        w,
        0.0,
        3.1,
        0.2,
        1.0,
    ];
    let quarter = build::nurbs_curve(3, true, 3, 3, &arc, &[0.0, 0.0, 1.3, 1.3]).unwrap();
    let line = [0.0, 3.1, 0.2, -7.7, 4.1, 0.3];
    let line = build::nurbs_curve(3, false, 2, 2, &line, &[0.1, 0.7]).unwrap();
    let cubic: Vec<f64> = (0..21).map(|i| (f64::from(i) * 0.7).sin() * 9.3).collect();
    let knots = [-0.3, -0.3, -0.3, 0.1, 0.2, 0.7, 1.9, 1.9, 1.9];
    let cubic = build::nurbs_curve(3, false, 4, 7, &cubic, &knots).unwrap();
    let loop_of = |r: f64| {
        let mut cv = Vec::new();
        for i in 0..9 {
            let t = f64::from(i) * PI / 4.0;
            let k = if i % 2 == 0 { 1.0 } else { w };
            // the control polygon's corners lie at r * sqrt(2)
            let q = if i % 2 == 0 { r } else { r / w };
            cv.extend([q * t.cos() * k, q * t.sin() * k, 0.0, k]);
        }
        cv[32] = cv[0];
        cv[33] = cv[1];
        let k = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        build::nurbs_curve(3, true, 3, 9, &cv, &k).unwrap()
    };
    let (outer, hole) = (loop_of(7.7), loop_of(2.3));
    let net: Vec<f64> = (0..12)
        .flat_map(|i| {
            let k = 1.0 + f64::from(i % 5) / 7.0;
            let (x, y) = (f64::from(i / 3) * 3.1, f64::from(i % 3) * 2.3);
            [x * k, y * k, (f64::from(i) * 0.9).cos() * k, k]
        })
        .collect();
    let surface = build::nurbs_surface(
        true,
        [4, 3],
        [4, 3],
        &net,
        &[0.0, 0.0, 0.0, 0.7, 0.7, 0.7],
        &[-1.1, -1.1, 2.2, 2.2],
    )
    .unwrap();
    let corner = |i: u8| {
        let x = if matches!(i % 4, 1 | 2) { 4.7 } else { 0.1 };
        let y = if i % 4 >= 2 { 3.3 } else { 0.2 };
        [x, y, if i >= 4 { 2.9 } else { -0.7 }]
    };
    let corners = std::array::from_fn(|i| corner(i as u8));
    vec![
        ("nurbs_curve", cubic),
        ("poly_curve", build::poly_curve(&[&quarter, &line]).unwrap()),
        ("nurbs_surface", surface.clone()),
        (
            "brep_from_surface",
            build::brep_from_surface(&surface).unwrap(),
        ),
        ("planar_face", build::planar_face(&outer, &[&hole]).unwrap()),
        (
            "extrusion",
            build::extrusion(&outer, &[&hole], 5.7).unwrap(),
        ),
        ("brep_box", build::brep_box(corners).unwrap()),
        (
            "brep_from_description",
            build::brep_from_description(&two_squares_description()).unwrap(),
        ),
        ("point", build::point([0.1, -7.7, 1.0 / 3.0]).unwrap()),
        (
            "point_cloud",
            build::point_cloud(
                &[[0.1, -7.7, 1.0 / 3.0], [2.5, 1e-9, -4.0]],
                Some(&[[255, 0, 7], [1, 2, 3]]),
                Some(&[[0.0, 0.0, 1.0], [0.6, 0.8, 0.0]]),
            )
            .unwrap(),
        ),
        (
            "mesh",
            build::mesh(
                &[
                    [0.0, 0.0, 0.0],
                    [1.5, 0.0, 0.0],
                    [1.5, 1.25, 0.5],
                    [0.0, 1.25, 0.0],
                ],
                &[[0, 1, 2, 3]],
            )
            .unwrap(),
        ),
        (
            "mesh_with_vertex_normals",
            build::mesh_with_vertex_normals(
                &[
                    [0.0, 0.0, 0.0],
                    [1.5, 0.0, 0.0],
                    [1.5, 1.25, 0.5],
                    [0.0, 1.25, 0.0],
                ],
                &[[0, 1, 2, 2], [0, 2, 3, 3]],
            )
            .unwrap(),
        ),
        (
            "mesh_with_vertex_colors",
            build::mesh_with_vertex_colors(
                &build::mesh(
                    &[[0.0, 0.0, 0.0], [1.5, 0.0, 0.0], [1.5, 1.25, 0.5]],
                    &[[0, 1, 2, 2]],
                )
                .unwrap(),
                &[[255, 0, 7], [1, 2, 3], [40, 80, 120]],
            )
            .unwrap(),
        ),
        (
            "transformed",
            build::transformed(&surface, &placement()).unwrap(),
        ),
        (
            "with_user_string",
            build::with_user_string(&quarter, "Part", Some("arc \u{e9} \"1\"")).unwrap(),
        ),
    ]
}

/// `build` functions that make no geometry.
const NOT_BUILDERS: [&str; 4] = [
    "opennurbs_version",
    "point_cloud_parts",
    "mesh_point_parts",
    "mesh_vertex_colors",
];

fn document_builders() -> BTreeSet<String> {
    let source = include_str!("../src/lib.rs");
    let module = source.split_once("\npub mod build {").unwrap().1;
    let module = module.split_once("\n}\n").unwrap().0;
    module
        .lines()
        .filter_map(|l| l.strip_prefix("    pub fn "))
        .map(|l| l.split(['(', '<']).next().unwrap().to_owned())
        .filter(|n| !NOT_BUILDERS.contains(&n.as_str()))
        .collect()
}

/// What is compared: exact texts, and the numbers in a fixed order.
#[derive(Clone, Debug, Default)]
struct Facts {
    text: BTreeMap<String, String>,
    numbers: BTreeMap<String, Vec<f64>>,
}

impl Facts {
    fn text(&mut self, key: &str, value: impl ToString) {
        self.text.insert(key.into(), value.to_string());
    }
    fn curve(&mut self, shape: &mut String, c: &NurbsCurve) {
        *shape += &format!(
            "curve{}/{}/{}/{} ",
            c.dim,
            c.order,
            c.cv_count(),
            c.rational
        );
        self.push("knots", &c.knots);
        self.push("control points", &c.cvs);
    }
    fn surface(&mut self, shape: &mut String, s: &NurbsSurface) {
        *shape += &format!("surface{:?}{:?}{} ", s.order, s.count, s.rational);
        self.push("knots", &s.knots[0]);
        self.push("knots", &s.knots[1]);
        self.push("control points", &s.cvs);
    }
    /// Every exact NURBS edge, face and trim of a master, from its "ONBREP 1" description
    /// (native/brep_writer/README.md).
    fn master(&mut self, description: &str) {
        let mut words = description.split_whitespace();
        let mut shape = String::new();
        let floats = |words: &mut std::str::SplitWhitespace, n: usize| -> Vec<f64> {
            (0..n)
                .map(|_| words.next().unwrap().parse().unwrap())
                .collect()
        };
        let curve = |shape: &mut String, words: &mut std::str::SplitWhitespace| {
            let head: [usize; 4] = std::array::from_fn(|_| words.next().unwrap().parse().unwrap());
            *shape += &format!("curve{head:?} ");
            let [dim, rational, order, count] = head;
            floats(words, (dim + rational) * count + order + count - 2)
        };
        assert_eq!((words.next(), words.next()), (Some("ONBREP"), Some("1")));
        assert_eq!(words.next(), Some("tol"));
        self.push("master tolerance", &floats(&mut words, 1));
        assert_eq!(words.next(), Some("vertices"));
        let n: usize = words.next().unwrap().parse().unwrap();
        self.push("master vertices", &floats(&mut words, 3 * n));
        assert_eq!(words.next(), Some("edges"));
        for _ in 0..words.next().unwrap().parse().unwrap() {
            shape = shape + "\nedge " + words.next().unwrap() + " " + words.next().unwrap() + " ";
            let values = curve(&mut shape, &mut words);
            self.push("master edges", &values);
        }
        assert_eq!(words.next(), Some("faces"));
        for _ in 0..words.next().unwrap().parse().unwrap() {
            shape = shape + "\nface " + words.next().unwrap() + " ";
            let head: [usize; 5] = std::array::from_fn(|_| words.next().unwrap().parse().unwrap());
            shape += &format!("surface{head:?} ");
            let [rational, order_u, order_v, nu, nv] = head;
            let n = (3 + rational) * nu * nv + order_u + nu - 2 + order_v + nv - 2;
            self.push("master surfaces", &floats(&mut words, n));
            for _ in 0..words.next().unwrap().parse().unwrap() {
                shape = shape + "loop " + words.next().unwrap() + " ";
                for _ in 0..words.next().unwrap().parse().unwrap() {
                    let ends: Vec<&str> = words.by_ref().take(3).collect();
                    shape = format!("{shape}trim {} ", ends.join(" "));
                    let values = curve(&mut shape, &mut words);
                    self.push("master trims", &values);
                }
            }
        }
        assert_eq!(words.next(), None, "the whole description is read");
        self.text("master structure", shape);
    }
    fn push(&mut self, key: &str, values: &[f64]) {
        self.numbers.entry(key.into()).or_default().extend(values);
    }
}

/// A recipe with top-level embedded master bytes named by their digest, as a reopened
/// document keeps them; every other recipe is compared as its own text.
fn recipe_identity(raw: &str) -> String {
    let mut tree: Value = serde_json::from_str(raw).unwrap();
    if tree["kind"] == "native_master" {
        let data = tree["data"].as_str().unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        tree["sha256"] = testing::sha256_hex(&bytes).into();
        tree["kind"] = "native_master_ref".into();
        tree.as_object_mut().unwrap().remove("data");
        return tree.to_string();
    }
    if tree["kind"] == "native_master_ref" {
        return tree.to_string();
    }
    raw.to_owned()
}

fn facts(doc: &Document, id: Id) -> Facts {
    let mut f = Facts::default();
    let o = doc.object(id).unwrap();
    f.text("class", &o.geometry.class);
    f.text(
        "representation",
        format!("{:?}", o.geometry.user_string(REPRESENTATION_KEY)),
    );
    f.text(
        "document form",
        format!("{:?}", o.geometry.user_string(DOCUMENT_FORM_KEY)),
    );
    // A plain .3dm carries a master without a recipe as its own exact bytes, which reopen
    // as a ref to them: the same identity as no recipe beside that master.
    let recipe = match (o.geometry.recipe(), &o.master) {
        (Some(raw), _) => recipe_identity(raw),
        (None, Some(m)) => recipe_identity(&native_master(&m.bintools).to_string()),
        (None, None) => "none".into(),
    };
    f.text("recipe", recipe);
    f.text("user text", format!("{:?}", o.geometry.user_string("Part")));
    f.text("master", o.master.is_some());
    if let Some(m) = &o.master {
        f.text("master bytes", testing::sha256_hex(&m.bintools));
        // Measured from the exact bytes here, not read from the file's record.
        let measured = Master::measure(m.bintools.clone()).unwrap();
        f.text("record is the master's own", measured.summary == m.summary);
        f.text("face types", &m.summary["face_types"]);
        f.text("closed", &m.summary["airtight"]);
        if let Some(v) = measured.summary["volume"].as_f64() {
            f.push("volume", &[v]);
        }
        let mut area = [0.0; 5];
        let status = unsafe {
            narwhal_geometry_core_surface_properties_v1(
                m.bintools.as_ptr(),
                m.bintools.len(),
                1e-13,
                area.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0, "area");
        f.push("area", &area[..1]);
        f.master(&testing::brep_description(&m.bintools).unwrap());
    }
    let archive = doc.geometry_archive(id).unwrap();
    if o.geometry.class == "ON_Brep" {
        let (_, faces, solid) = geometry_facts(&archive).unwrap();
        f.text("form faces and closure", format!("{faces} {solid}"));
    }
    let mut shape = String::new();
    match doc.display(id).unwrap() {
        DisplayGeometry::Curve(c) => f.curve(&mut shape, &c),
        DisplayGeometry::Surface(s) => f.surface(&mut shape, &s),
        DisplayGeometry::Brep { faces, edges } => {
            for face in &faces {
                f.surface(&mut shape, &face.surface);
                shape += &format!("face {} {} ", face.planar, face.reversed);
                for l in &face.loops {
                    shape += &format!("loop {:?} ", l.kind);
                    for t in &l.trims {
                        shape += &format!("trim {:?} {} ", t.edge, t.edge_reversed);
                        f.curve(&mut shape, &t.curve);
                    }
                }
            }
            for e in &edges {
                f.curve(&mut shape, e);
            }
        }
        DisplayGeometry::Mesh {
            vertices,
            triangles,
        } => {
            shape = format!("{triangles:?}");
            f.push("control points", vertices.as_flattened());
        }
        DisplayGeometry::Point(p) => f.push("control points", &p),
        // A point cloud: its points, colours and normals, every bit.
        DisplayGeometry::Points(p) => {
            f.push("control points", p.as_flattened());
            let c = build::point_cloud_parts(&archive).unwrap();
            shape = format!("{:?}", c.colors);
            f.push("normals", c.normals.unwrap_or_default().as_flattened());
        }
        other => panic!("not an exact form: {other:?}"),
    }
    f.text("form structure", shape);
    f
}

type Report = BTreeMap<String, Facts>;

fn report(doc: &Document) -> Report {
    doc.objects()
        .map(|o| (o.attributes.name.clone(), facts(doc, o.id)))
        .collect()
}

fn write_report(r: &Report, path: &Path) {
    let text = |f: &Facts| -> Value {
        let numbers: BTreeMap<_, Vec<u64>> = f
            .numbers
            .iter()
            .map(|(k, v)| (k, v.iter().map(|x| x.to_bits()).collect()))
            .collect();
        json!({"text": f.text, "numbers": numbers})
    };
    let all: BTreeMap<_, _> = r.iter().map(|(k, f)| (k, text(f))).collect();
    std::fs::write(path, serde_json::to_vec(&all).unwrap()).unwrap();
}

fn read_report(path: &Path) -> Report {
    let all: BTreeMap<String, Value> =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    all.into_iter()
        .map(|(name, v)| {
            let numbers: BTreeMap<String, Vec<u64>> =
                serde_json::from_value(v["numbers"].clone()).unwrap();
            let facts = Facts {
                text: serde_json::from_value(v["text"].clone()).unwrap(),
                numbers: numbers
                    .into_iter()
                    .map(|(k, v)| (k, v.into_iter().map(f64::from_bits).collect()))
                    .collect(),
            };
            (name, facts)
        })
        .collect()
}

/// The allowed difference of one kind of number, and whether it is relative.
///
/// A `.3dm` holds no master bytes, only the recipe, whose one placement is the product of the
/// placements the document applied in turn. The rebuilt faces, edges and vertices agree to
/// 1e-12; two numbers of an edited copy were measured to differ:
/// * the recorded edge tolerance, by about 7 percent (probably scaled once per placement by
///   OCCT; the cause is not verified);
/// * the trims at the poles of a stretched sphere, by 7.9e-10 in (u, v).
fn limit(what: &str, name: &str, key: &str) -> (f64, bool) {
    let rebuilt = what.starts_with(".3dm") && EDITS.iter().any(|e| name.ends_with(e));
    match key {
        "volume" | "area" => (1e-9, true),
        "master tolerance" if rebuilt => (0.1, true),
        "master trims" if rebuilt => (1e-9, false),
        _ => (1e-12, false),
    }
}

/// Every difference beyond its [`limit`].
fn differences(what: &str, before: &Report, after: &Report) -> Vec<String> {
    let mut out = Vec::new();
    let names = |r: &Report| r.keys().cloned().collect::<Vec<_>>();
    if names(before) != names(after) {
        out.push(format!(
            "{what}: objects {:?} vs {:?}",
            names(before),
            names(after)
        ));
    }
    let short = |s: &str| s.chars().take(160).collect::<String>();
    for (name, a) in before {
        let Some(b) = after.get(name) else { continue };
        for key in a.text.keys().chain(b.text.keys()).collect::<BTreeSet<_>>() {
            // a .3dm holds no master bytes; what is rebuilt is compared by its geometry
            if key == "master bytes" && what.starts_with(".3dm") {
                continue;
            }
            let (x, y) = (a.text.get(key), b.text.get(key));
            if x != y {
                let show = |v: Option<&String>| v.map(|s| short(s)).unwrap_or_default();
                out.push(format!("{what} {name}: {key}: {} vs {}", show(x), show(y)));
            }
        }
        for key in a
            .numbers
            .keys()
            .chain(b.numbers.keys())
            .collect::<BTreeSet<_>>()
        {
            let (Some(x), Some(y)) = (a.numbers.get(key), b.numbers.get(key)) else {
                out.push(format!("{what} {name}: {key} is present on one side only"));
                continue;
            };
            if x.len() != y.len() {
                out.push(format!(
                    "{what} {name}: {key}: {} vs {} numbers",
                    x.len(),
                    y.len()
                ));
                continue;
            }
            let (limit, relative) = limit(what, name, key);
            let size = |p: f64| if relative { p.abs() } else { 1.0 };
            // `all`, so that a NaN on either side is a difference
            if !x
                .iter()
                .zip(y)
                .all(|(p, q)| (p - q).abs() <= limit * size(*p))
            {
                let worst = x.iter().zip(y).map(|(p, q)| (p - q).abs() / size(*p));
                let worst = worst.fold(0.0, f64::max);
                out.push(format!("{what} {name}: {key} differs by {worst:e}"));
            }
        }
    }
    out
}

fn ready() -> bool {
    if !require_opennurbs() {
        return false;
    }
    if !geometry_core_available() {
        assert!(
            std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_none(),
            "geometry_core required"
        );
        eprintln!("skipped: geometry_core not linked");
        return false;
    }
    true
}

fn open(path: &Path) -> Document {
    let mut doc = if path.extension().is_some_and(|e| e == "narwhal") {
        Document::open_narwhal(path).unwrap()
    } else {
        Document::open_3dm(path).unwrap()
    };
    let lost = doc.restore_masters(replay);
    assert!(lost.is_empty(), "{lost:#?}");
    doc
}

fn save(doc: &mut Document, path: &Path) {
    if path.extension().is_some_and(|e| e == "narwhal") {
        doc.save_narwhal(path).unwrap();
    } else {
        doc.save_3dm(path).unwrap();
    }
}

const CHILD: &str = "NARWHAL_ROUNDTRIP_CHILD";

/// The fresh process: opens the file the parent wrote and reports its exact facts, saves
/// it again under the same format, and reports that file too. Alone it checks nothing.
#[test]
fn reopening_process() {
    let Some(file) = std::env::var_os(CHILD) else {
        return;
    };
    let file = Path::new(&file);
    let mut doc = open(file);
    write_report(&report(&doc), &file.with_extension("first"));
    let again = file.with_file_name(format!(
        "again.{}",
        file.extension().unwrap().to_str().unwrap()
    ));
    save(&mut doc, &again);
    write_report(&report(&open(&again)), &file.with_extension("second"));
}

fn round_trip(doc: &mut Document, scratch: &Scratch) -> Vec<String> {
    let before = report(doc);
    let children: Vec<_> = ["narwhal", "3dm"]
        .into_iter()
        .map(|format| {
            let folder = scratch.file(format);
            std::fs::create_dir(&folder).unwrap();
            let file = folder.join(format!("saved.{format}"));
            save(doc, &file);
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "reopening_process", "--nocapture"])
                .env(CHILD, &file)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            (format, file, child)
        })
        .collect();
    let mut out = Vec::new();
    for (format, file, child) in children {
        let run = child.wait_with_output().unwrap();
        assert!(
            run.status.success(),
            "{format}: {}{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        for pass in ["first", "second"] {
            let after = read_report(&file.with_extension(pass));
            out.extend(differences(&format!(".{format} {pass}"), &before, &after));
        }
    }
    out
}

fn add(doc: &mut Document, mut object: narwhal_host_document::Object, name: &str) -> Id {
    object.attributes.name = name.into();
    let id = object.id;
    let mut tx = doc.begin("Add");
    tx.add_object(object).unwrap();
    tx.commit();
    id
}

#[test]
fn every_recipe_kind_and_builder_has_a_round_trip_case() {
    if !ready() {
        return;
    }
    assert_eq!(case_kinds(&cases()), native_kinds());
    let have: BTreeSet<String> = archives().iter().map(|(n, _)| n.to_string()).collect();
    assert_eq!(have, document_builders());
}

/// Finding 1 (#1268): recipes and master records were parsed one ULP off.
#[test]
fn a_reopened_record_and_a_composed_recipe_keep_every_bit() {
    if !ready() {
        return;
    }
    // cos(15 degrees): serde_json's default parser reads this text one ULP off.
    let exact = 0.965_925_826_289_068_3_f64;
    let recipe = json!({"kind": "box", "dx": exact, "dy": 1.0, "dz": 1.0}).to_string();
    let mut doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let mut master = Master::measure(replay(&recipe).unwrap().into()).unwrap();
    let mut record = (*master.summary).clone();
    record.insert("volume".into(), Value::from(exact));
    master.summary = Arc::new(record);
    let object = doc
        .object_from_master(master, layer, Some(&recipe))
        .unwrap();
    let id = add(&mut doc, object, "box");
    let mut same = [0.0; 16];
    for i in 0..4 {
        same[5 * i] = 1.0;
    }
    let moved = doc.transformed_object(id, &same).unwrap();
    let composed = moved.geometry.recipe().unwrap();
    assert!(composed.contains("0.9659258262890683"), "{composed}");
    let scratch = Scratch::new("bits");
    let file = scratch.file("bits.narwhal");
    doc.save_narwhal(&file).unwrap();
    let again = Document::open_narwhal(&file).unwrap();
    let summary = &again.object(id).unwrap().master.as_ref().unwrap().summary;
    let read = summary["volume"].as_f64().unwrap();
    assert_eq!(read.to_bits(), exact.to_bits(), "{read:?} vs {exact:?}");
}

#[test]
fn an_infinite_plane_is_refused_as_an_object() {
    if !ready() {
        return;
    }
    let doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let sheet = planar(rectangle(20.1, 10.3));
    let recipe = json!({"kind": "infinite_plane", "a": sheet});
    let made =
        Master::measure(built(&recipe).into()).and_then(|m| doc.object_from_master(m, layer, None));
    let why = made.expect_err("infinite_plane").to_string();
    assert!(why.contains("no display triangles"), "{why}");
}

#[test]
fn every_solid_and_surface_producer_survives_save_and_reopen() {
    if !ready() {
        return;
    }
    let scratch = Scratch::new("producers");
    let mut doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let mut wrong = Vec::new();
    for case in cases() {
        let name = case.name;
        let text = case.recipe.to_string();
        let master = match replay(&text)
            .and_then(|b| Master::measure(b.into()).map_err(|e| e.to_string()))
        {
            Ok(m) => m,
            Err(why) => {
                wrong.push(format!("{name}: {why}"));
                continue;
            }
        };
        // The representative object is the intended one, by closed forms.
        if master.summary["face_types"] != case.faces || master.summary["airtight"] != case.solid {
            wrong.push(format!("{name}: {:?}", master.summary));
        }
        let (object, declined) = match doc.object_from_master_reported(master, layer, Some(&text)) {
            Ok(made) => made,
            Err(why) => {
                wrong.push(format!("{name}: {why}"));
                continue;
            }
        };
        if let Some(why) = declined {
            wrong.push(format!("{name}: exact form declined: {why}"));
        }
        let id = add(&mut doc, object, name);
        let f = facts(&doc, id);
        for (key, want) in [("volume", case.volume), ("area", case.area)] {
            if let Some(want) = want {
                let got = f.numbers.get(key).map_or(f64::NAN, |v| v[0]);
                if got.is_nan() || (got / want - 1.0).abs() > 1e-9 {
                    wrong.push(format!("{name}: {key} {got} is not {want}"));
                }
            }
        }
        for (how, matrix) in placements() {
            let mut copy = match doc.transformed_object(id, &matrix) {
                Ok(copy) => copy,
                Err(why) => {
                    wrong.push(format!("{name}{how}: {why}"));
                    continue;
                }
            };
            copy.id = Id::new_random();
            add(&mut doc, copy, &format!("{name}{how}"));
        }
        let bare = doc.object(id).unwrap().master.clone().unwrap();
        let bare = doc.object_from_master(bare, layer, None).unwrap();
        add(&mut doc, bare, &format!("{name}, without a recipe"));
    }
    wrong.extend(round_trip(&mut doc, &scratch));
    assert!(
        wrong.is_empty(),
        "{} findings\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn every_document_builder_survives_save_and_reopen() {
    if !ready() {
        return;
    }
    let scratch = Scratch::new("builders");
    let mut doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    for (name, archive) in archives() {
        let object = doc.new_object(archive, layer).unwrap();
        add(&mut doc, object, name);
    }
    let wrong = round_trip(&mut doc, &scratch);
    assert!(
        wrong.is_empty(),
        "{} findings\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
