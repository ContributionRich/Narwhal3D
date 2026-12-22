//! DISPLAY tessellation of an exact shape (`occt_backend.tessellate`,
//! `tessellate_with_edges`, `document_proxy_tessellation`). The mesh only draws, snaps and
//! hit-tests; it is never document geometry and is computed on a mesh-free copy, so the
//! exact master is untouched.
use crate::recipe::{write_detail, Refusal};
use crate::*;
use std::ffi::c_void;
use std::sync::Mutex;

extern "C" {
    fn narwhal_occt_adapter_exact_face_part(
        input: *const u8,
        length: usize,
        index: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        face_count: *mut u32,
    ) -> i32;

    fn narwhal_occt_adapter_display_mesh(
        data: *const u8,
        length: usize,
        deflection: f64,
        angle: f64,
        want_edges: u32,
        codec: u32,
        sink_context: *mut c_void,
        sink: unsafe extern "C" fn(*mut c_void, *const f64, usize),
    ) -> i32;
    fn narwhal_occt_adapter_planar_polyhedron(
        data: *const u8,
        length: usize,
        sink_context: *mut c_void,
        sink: unsafe extern "C" fn(*mut c_void, *const f64, usize),
    ) -> i32;
    fn narwhal_occt_adapter_wire_samples(
        data: *const u8,
        length: usize,
        per: u32,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_edge_ends(
        data: *const u8,
        length: usize,
        index: u64,
        out: *mut f64,
        count: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_kink_parameters(
        data: *const u8,
        length: usize,
        out: *mut f64,
        capacity: usize,
        count: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_schema1_volume(data: *const u8, length: usize, out: *mut f64) -> i32;
    fn narwhal_occt_adapter_binary_format() -> i32;
    fn narwhal_occt_adapter_validation_threads(threads: i32) -> i32;
    fn narwhal_occt_adapter_part_info(
        data: *const u8,
        length: usize,
        kind: u32,
        index: u64,
        out: *mut f64,
        count: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_subshapes(
        data: *const u8,
        length: usize,
        kind: u32,
        sink_context: *mut c_void,
        sink: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    ) -> i32;
    fn narwhal_occt_adapter_incidence(
        data: *const u8,
        length: usize,
        kind: u32,
        index: u64,
        other: u32,
        out: *mut u64,
        capacity: usize,
        count: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_planar_normalized_types(
        data: *const u8,
        length: usize,
        tolerance: f64,
        counts: *mut u64,
    ) -> i32;
    fn narwhal_occt_adapter_face_uv(
        data: *const u8,
        length: usize,
        points: *const f64,
        count: usize,
        tol: f64,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_face_plane(
        data: *const u8,
        length: usize,
        out: *mut f64,
        planar: *mut i32,
    ) -> i32;
    fn narwhal_occt_adapter_face_loops(
        data: *const u8,
        length: usize,
        nurbs_only: u32,
        sink_context: *mut c_void,
        sink: unsafe extern "C" fn(*mut c_void, *const f64, usize),
    ) -> i32;
    fn narwhal_occt_adapter_subobject_topology(
        data: *const u8,
        length: usize,
        deflection: f64,
        angle: f64,
        sink_context: *mut c_void,
        sink: unsafe extern "C" fn(*mut c_void, *const f64, usize),
    ) -> i32;
}

/// Header values written before the mesh by [`narwhal_geometry_core_display_mesh_v1`].
pub const DISPLAY_MESH_HEADER: usize = 3;

/// Relative tolerance for a node lying on a boundary row (`occt_backend.RULED_ROW_TOL`).
const RULED_ROW_TOL: f64 = 1e-7;

/// A display mesh: vertices, 0-based triangles (outward winding) and the vertex pairs on
/// the shape's visible B-Rep edges.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DisplayMesh {
    pub vertices: Vec<[f64; 3]>,
    pub triangles: Vec<[usize; 3]>,
    pub edges: Vec<[usize; 2]>,
}

unsafe extern "C" fn collect(context: *mut c_void, values: *const f64, count: usize) {
    if context.is_null() || values.is_null() {
        return;
    }
    let sink = unsafe { &mut *context.cast::<Vec<f64>>() };
    sink.extend_from_slice(unsafe { std::slice::from_raw_parts(values, count) });
}

/// Python's float `sum` (Neumaier compensated, CPython >= 3.12).
fn py_sum(values: [f64; 3]) -> f64 {
    let (mut s, mut c) = (0.0f64, 0.0f64);
    for x in values {
        let t = s + x;
        if s.abs() >= x.abs() {
            c += (s - t) + x;
        } else {
            c += (x - t) + s;
        }
        s = t;
    }
    if c != 0.0 && c.is_finite() {
        s + c
    } else {
        s
    }
}

fn normal_sum(triangles: &[[usize; 3]], nodes: &[[f64; 3]]) -> [f64; 3] {
    let (mut sx, mut sy, mut sz) = (0.0, 0.0, 0.0);
    for &[a, b, c] in triangles {
        let (pa, pb, pc) = (nodes[a - 1], nodes[b - 1], nodes[c - 1]);
        let (ux, uy, uz) = (pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]);
        let (vx, vy, vz) = (pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]);
        sx += uy * vz - uz * vy;
        sy += uz * vx - ux * vz;
        sz += ux * vy - uy * vx;
    }
    [sx, sy, sz]
}

/// Re-triangulate an extrusion WALL (ruled along parameter `d`) as a strip of rungs between
/// its two boundary rows, or `None` to keep OCCT's triangles (`occt_backend._ruled_strip`).
///
/// OCCT can mesh a thin ruled wall with skewed fans whose neighbouring triangles crease, so
/// the viewport draws false lines across the wall (82 of 153 walls in a representative
/// model). A wall straight along its rulings IS the ruled surface between its boundary
/// rows, so the row nodes alone (OCCT's own, shared with the caps) are zipped in parameter
/// order. Display only. Triangles are 1-based, as OCCT's.
fn ruled_strip(
    d: usize,
    uv: &[[f64; 2]],
    nodes: &[[f64; 3]],
    occt: &[[usize; 3]],
) -> Option<Vec<[usize; 3]>> {
    let along: Vec<f64> = uv.iter().map(|p| p[1 - d]).collect();
    let across: Vec<f64> = uv.iter().map(|p| p[d]).collect();
    let lo = across.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = across.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = hi - lo;
    if span.is_nan() || span <= 0.0 {
        return None;
    }
    let tol = RULED_ROW_TOL * 1f64.max(lo.abs()).max(hi.abs()) + 1e-9 * span;
    let mut row0: Vec<usize> = (0..uv.len())
        .filter(|&i| (across[i] - lo).abs() <= tol)
        .collect();
    let mut row1: Vec<usize> = (0..uv.len())
        .filter(|&i| (across[i] - hi).abs() <= tol)
        .collect();
    if row0.len() < 2 || row1.len() < 2 {
        return None; // not a two-row wall (trimmed): keep OCCT's
    }
    row0.sort_by(|&a, &b| along[a].total_cmp(&along[b]));
    row1.sort_by(|&a, &b| along[a].total_cmp(&along[b]));
    let (a0, a1) = (along[row0[0]], along[row0[row0.len() - 1]]);
    let (b0, b1) = (along[row1[0]], along[row1[row1.len() - 1]]);
    if (a0 - b0).abs().max((a1 - b1).abs()) > 1e-6 * 1f64.max((a1 - a0).abs()) {
        return None; // the rows do not span the same profile range
    }
    let mut out = Vec::with_capacity(row0.len() + row1.len());
    let (mut i, mut j) = (0usize, 0usize);
    while i < row0.len() - 1 || j < row1.len() - 1 {
        if j >= row1.len() - 1 || (i < row0.len() - 1 && along[row0[i + 1]] <= along[row1[j + 1]]) {
            out.push([row0[i] + 1, row0[i + 1] + 1, row1[j] + 1]);
            i += 1;
        } else {
            out.push([row1[j] + 1, row0[i] + 1, row1[j + 1] + 1]);
            j += 1;
        }
    }
    let (old, new) = (normal_sum(occt, nodes), normal_sum(&out, nodes));
    if py_sum([old[0] * new[0], old[1] * new[1], old[2] * new[2]]) < 0.0 {
        for t in &mut out {
            t.swap(1, 2); // keep OCCT's winding (face side)
        }
    }
    Some(out)
}

fn take(stream: &[f64], at: &mut usize, n: usize) -> Result<std::ops::Range<usize>, Refusal> {
    let start = *at;
    let end = start
        .checked_add(n)
        .filter(|&e| e <= stream.len())
        .ok_or_else(|| Refusal {
            code: ERROR_KERNEL_FAILURE,
            detail: "the display mesh record is truncated".into(),
        })?;
    *at = end;
    Ok(start..end)
}

fn count(value: f64) -> Result<usize, Refusal> {
    if value.is_finite() && value >= 0.0 && value.fract() == 0.0 && value < 9.0e15 {
        Ok(value as usize)
    } else {
        Err(Refusal {
            code: ERROR_KERNEL_FAILURE,
            detail: "the display mesh record has an invalid count".into(),
        })
    }
}

/// Assemble the adapter's per-face records into one mesh (`occt_backend._tessellate`).
fn assemble(stream: &[f64], want_edges: bool) -> Result<DisplayMesh, Refusal> {
    let mut mesh = DisplayMesh::default();
    let mut at = 0usize;
    while at < stream.len() {
        let head = take(stream, &mut at, 6)?;
        let h = &stream[head];
        let (n, nt, has_uv, ruled, reversed, polygons) = (
            count(h[0])?,
            count(h[1])?,
            h[2] == 1.0,
            h[3],
            h[4] == 1.0,
            count(h[5])?,
        );
        let base = mesh.vertices.len();
        let xyz = take(stream, &mut at, n.saturating_mul(3))?;
        let nodes: Vec<[f64; 3]> = stream[xyz]
            .chunks_exact(3)
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        let uv: Vec<[f64; 2]> = if has_uv {
            let r = take(stream, &mut at, n.saturating_mul(2))?;
            stream[r].chunks_exact(2).map(|p| [p[0], p[1]]).collect()
        } else {
            Vec::new()
        };
        let tr = take(stream, &mut at, nt.saturating_mul(3))?;
        let mut tris = Vec::with_capacity(nt);
        for t in stream[tr].chunks_exact(3) {
            let t = [count(t[0])?, count(t[1])?, count(t[2])?];
            if t.iter().any(|&k| k == 0 || k > n) {
                return Err(Refusal {
                    code: ERROR_KERNEL_FAILURE,
                    detail: "the display mesh names a node it does not have".into(),
                });
            }
            tris.push(t);
        }
        if want_edges && has_uv && (ruled == 0.0 || ruled == 1.0) {
            if let Some(zipped) = ruled_strip(ruled as usize, &uv, &nodes, &tris) {
                tris = zipped;
            }
        }
        for [a, b, c] in tris {
            let (a, c) = if reversed { (c, a) } else { (a, c) };
            mesh.triangles
                .push([base + a - 1, base + b - 1, base + c - 1]);
        }
        for _ in 0..polygons {
            let len = take(stream, &mut at, 1)?;
            let len = count(stream[len.start])?;
            let ids = take(stream, &mut at, len)?;
            let ids: Vec<usize> = stream[ids]
                .iter()
                .map(|&v| count(v))
                .collect::<Result<_, _>>()?;
            if ids.iter().any(|&k| k == 0 || k > n) {
                return Err(Refusal {
                    code: ERROR_KERNEL_FAILURE,
                    detail: "the display mesh names a node it does not have".into(),
                });
            }
            mesh.edges
                .extend(ids.windows(2).map(|w| [base + w[0] - 1, base + w[1] - 1]));
        }
        mesh.vertices.extend(nodes);
    }
    if mesh.triangles.is_empty() {
        return Err(Refusal {
            code: ERROR_KERNEL_FAILURE,
            detail: "tessellation produced no triangles".into(),
        });
    }
    Ok(mesh)
}

/// The display mesh of `shape` (BinTools). `codec` 0 meshes for the live viewport at
/// `deflection` / `angle`; 1-4 are the frozen document proxy codecs (`deflection`/`angle`
/// ignored). `want_edges` adds the visible B-Rep edge pairs and zips extrusion walls.
pub fn display_mesh(
    shape: &[u8],
    deflection: f64,
    angle: f64,
    want_edges: bool,
    codec: u32,
) -> Result<DisplayMesh, Refusal> {
    if codec > 4
        || (codec == 0
            && !(deflection.is_finite() && deflection > 0.0 && angle.is_finite() && angle > 0.0))
    {
        return Err(Refusal {
            code: ERROR_INVALID_ARGUMENT,
            detail: format!("unsupported display mesh request (codec {codec})"),
        });
    }
    let mut stream: Vec<f64> = Vec::new();
    let status = unsafe {
        narwhal_occt_adapter_display_mesh(
            shape.as_ptr(),
            shape.len(),
            deflection,
            angle,
            u32::from(want_edges),
            codec,
            (&mut stream as *mut Vec<f64>).cast(),
            collect,
        )
    };
    if status != ADAPTER_OK {
        return Err(Refusal {
            code: adapter_error(status),
            detail: "the display mesher failed".into(),
        });
    }
    assemble(&stream, want_edges)
}

fn flatten(mesh: &DisplayMesh) -> Vec<f64> {
    let mut out = Vec::with_capacity(
        DISPLAY_MESH_HEADER
            + 3 * mesh.vertices.len()
            + 3 * mesh.triangles.len()
            + 2 * mesh.edges.len(),
    );
    out.push(mesh.vertices.len() as f64);
    out.push(mesh.triangles.len() as f64);
    out.push(mesh.edges.len() as f64);
    out.extend(mesh.vertices.iter().flatten());
    out.extend(mesh.triangles.iter().flatten().map(|&k| k as f64));
    out.extend(mesh.edges.iter().flatten().map(|&k| k as f64));
    out
}

type CachedMesh = (Vec<u8>, Result<Vec<f64>, Refusal>);
static LAST_MESH: Mutex<Option<CachedMesh>> = Mutex::new(None);

/// Display mesh of `input` (BinTools; see [`display_mesh`]) as f64s:
/// `[vertex_count, triangle_count, edge_count, xyz * vertices, abc * triangles (0-based),
/// ab * edges (0-based)]`. Returns the value count, copying only when `capacity` holds it (a
/// short capacity keeps the result for an immediate identical call); negative error + NUL
/// detail. `flags` bit 0 = want edges. Never document geometry.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `capacity` f64s,
/// `detail` for `detail_capacity` bytes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_display_mesh_v1(
    input: *const u8,
    input_length: usize,
    deflection: f64,
    angle: f64,
    flags: u32,
    codec: u32,
    output: *mut f64,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        write_detail(detail, detail_capacity, "");
        if input_length == 0
            || flags > 1
            || codec > 4
            || !span_metadata_is_valid(input, input_length)
            || (capacity != 0 && !span_metadata_is_valid(output.cast_const(), capacity))
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let shape = unsafe { std::slice::from_raw_parts(input, input_length) };
        let mut key = shape.to_vec();
        key.extend_from_slice(&deflection.to_le_bytes());
        key.extend_from_slice(&angle.to_le_bytes());
        key.extend_from_slice(&flags.to_le_bytes());
        key.extend_from_slice(&codec.to_le_bytes());
        let mut last = match LAST_MESH.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if !matches!(&*last, Some((cached, _)) if *cached == key) {
            let result = display_mesh(shape, deflection, angle, flags == 1, codec)
                .map(|mesh| flatten(&mesh));
            *last = Some((key, result));
        }
        let Some((_, result)) = &*last else {
            return ERROR_UNEXPECTED_FAILURE;
        };
        match result {
            Err(refusal) => {
                write_detail(detail, detail_capacity, &refusal.detail);
                let code = refusal.code;
                *last = None;
                code
            }
            Ok(values) => {
                let n = values.len() as i64;
                if capacity >= values.len() {
                    unsafe { ptr::copy_nonoverlapping(values.as_ptr(), output, values.len()) };
                    *last = None;
                }
                n
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Pickable parts of a shape (`occt_backend.subobject_topology`), ids 1-based in the
/// unique-shape map order. Face triangles are display-mesh corner points (hit-testing
/// only); edge points sample the exact curves; degenerated edges are absent.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Subobjects {
    pub faces: Vec<Vec<[[f64; 3]; 3]>>,
    pub edges: Vec<(usize, Vec<[f64; 3]>)>,
    pub vertices: Vec<[f64; 3]>,
}

pub fn subobject_topology(
    shape: &[u8],
    deflection: f64,
    angle: f64,
) -> Result<Subobjects, Refusal> {
    if !(deflection.is_finite() && deflection > 0.0 && angle.is_finite() && angle > 0.0) {
        return Err(Refusal {
            code: ERROR_INVALID_ARGUMENT,
            detail: "the pick mesh needs a positive deflection and angle".into(),
        });
    }
    let mut stream: Vec<f64> = Vec::new();
    let status = unsafe {
        narwhal_occt_adapter_subobject_topology(
            shape.as_ptr(),
            shape.len(),
            deflection,
            angle,
            (&mut stream as *mut Vec<f64>).cast(),
            collect,
        )
    };
    if status != ADAPTER_OK {
        return Err(Refusal {
            code: adapter_error(status),
            detail: "the pick topology could not be built".into(),
        });
    }
    let mut at = 0usize;
    let head = take(&stream, &mut at, 3)?;
    let (nf, ne, nv) = (
        count(stream[head.start])?,
        count(stream[head.start + 1])?,
        count(stream[head.start + 2])?,
    );
    let mut out = Subobjects::default();
    for _ in 0..nf {
        let h = take(&stream, &mut at, 2)?;
        let (n, nt) = (count(stream[h.start])?, count(stream[h.start + 1])?);
        let xyz = take(&stream, &mut at, n.saturating_mul(3))?;
        let nodes: Vec<[f64; 3]> = stream[xyz]
            .chunks_exact(3)
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        let tr = take(&stream, &mut at, nt.saturating_mul(3))?;
        let mut tris = Vec::with_capacity(nt);
        for t in stream[tr].chunks_exact(3) {
            let mut corner = [[0.0; 3]; 3];
            for (k, v) in t.iter().enumerate() {
                let i = count(*v)?;
                if i == 0 || i > n {
                    return Err(Refusal {
                        code: ERROR_KERNEL_FAILURE,
                        detail: "the pick mesh names a node it does not have".into(),
                    });
                }
                corner[k] = nodes[i - 1];
            }
            tris.push(corner);
        }
        out.faces.push(tris);
    }
    for id in 1..=ne {
        let h = take(&stream, &mut at, 2)?;
        let (degenerated, np) = (stream[h.start] == 1.0, count(stream[h.start + 1])?);
        let r = take(&stream, &mut at, np.saturating_mul(3))?;
        if !degenerated {
            out.edges.push((
                id,
                stream[r]
                    .chunks_exact(3)
                    .map(|p| [p[0], p[1], p[2]])
                    .collect(),
            ));
        }
    }
    let r = take(&stream, &mut at, nv.saturating_mul(3))?;
    out.vertices = stream[r]
        .chunks_exact(3)
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    if at != stream.len() {
        return Err(Refusal {
            code: ERROR_KERNEL_FAILURE,
            detail: "the pick topology record has trailing values".into(),
        });
    }
    Ok(out)
}

fn flatten_subobjects(parts: &Subobjects) -> Vec<f64> {
    let mut out = vec![
        parts.faces.len() as f64,
        parts.edges.len() as f64,
        parts.vertices.len() as f64,
    ];
    for tris in &parts.faces {
        out.push(tris.len() as f64);
        out.extend(tris.iter().flatten().flatten());
    }
    for (id, points) in &parts.edges {
        out.push(*id as f64);
        out.push(points.len() as f64);
        out.extend(points.iter().flatten());
    }
    out.extend(parts.vertices.iter().flatten());
    out
}

static LAST_SUBOBJECTS: Mutex<Option<CachedMesh>> = Mutex::new(None);

/// [`subobject_topology`] of `input` (BinTools) as f64s: `[faces, kept_edges, vertices,
/// per face (id = position): triangles, 9 * triangles corner coordinates, per kept edge:
/// id, points, 3 * points, 3 * vertices]`. Returns the value count, copying only when
/// `capacity` holds it (a short capacity keeps the result for an immediate identical call);
/// negative error + NUL detail.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `capacity` f64s,
/// `detail` for `detail_capacity` bytes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_subobject_topology_v1(
    input: *const u8,
    input_length: usize,
    deflection: f64,
    angle: f64,
    output: *mut f64,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        write_detail(detail, detail_capacity, "");
        if input_length == 0
            || !span_metadata_is_valid(input, input_length)
            || (capacity != 0 && !span_metadata_is_valid(output.cast_const(), capacity))
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let shape = unsafe { std::slice::from_raw_parts(input, input_length) };
        let mut key = shape.to_vec();
        key.extend_from_slice(&deflection.to_le_bytes());
        key.extend_from_slice(&angle.to_le_bytes());
        let mut last = match LAST_SUBOBJECTS.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if !matches!(&*last, Some((cached, _)) if *cached == key) {
            let result =
                subobject_topology(shape, deflection, angle).map(|p| flatten_subobjects(&p));
            *last = Some((key, result));
        }
        let Some((_, result)) = &*last else {
            return ERROR_UNEXPECTED_FAILURE;
        };
        match result {
            Err(refusal) => {
                write_detail(detail, detail_capacity, &refusal.detail);
                let code = refusal.code;
                *last = None;
                code
            }
            Ok(values) => {
                let n = values.len() as i64;
                if capacity >= values.len() {
                    unsafe { ptr::copy_nonoverlapping(values.as_ptr(), output, values.len()) };
                    *last = None;
                }
                n
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// GeomAbs_SurfaceType names as `occt_backend` spells them in refusals.
const SURFACE_TYPE_NAMES: [&str; 11] = [
    "PLANE",
    "CYLINDER",
    "CONE",
    "SPHERE",
    "TORUS",
    "BEZIERSURFACE",
    "BSPLINESURFACE",
    "SURFACEOFREVOLUTION",
    "SURFACEOFEXTRUSION",
    "OFFSETSURFACE",
    "OTHERSURFACE",
];

/// A closed solid of planar faces and straight edges (`occt_backend.planar_polyhedron`):
/// vertex / face / edge ids are positions + 1 in the unique maps; each face's outer loop
/// comes first, walked outward, then its holes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Polyhedron {
    pub vertices: Vec<[f64; 3]>,
    pub faces: Vec<Vec<Vec<usize>>>,
    pub edges: Vec<[usize; 2]>,
}

pub fn planar_polyhedron(shape: &[u8]) -> Result<Polyhedron, Refusal> {
    let mut stream: Vec<f64> = Vec::new();
    let status = unsafe {
        narwhal_occt_adapter_planar_polyhedron(
            shape.as_ptr(),
            shape.len(),
            (&mut stream as *mut Vec<f64>).cast(),
            collect,
        )
    };
    if status != ADAPTER_OK {
        return Err(Refusal {
            code: adapter_error(status),
            detail: "the polyhedron could not be read".into(),
        });
    }
    let mut at = 0usize;
    let h = take(&stream, &mut at, 3)?;
    let (code, index) = (stream[h.start], count(stream[h.start + 1])?);
    let refusal = |detail: String| {
        Err(Refusal {
            code: ERROR_POLICY_REFUSED,
            detail,
        })
    };
    match code as i64 {
        0 => {}
        1 => return refusal("the object is not one closed solid".into()),
        2 => return refusal(format!("edge {index} is CURVED")),
        3 => {
            let kind = SURFACE_TYPE_NAMES
                .get(count(stream[h.start + 2])?)
                .copied()
                .unwrap_or("not a plane");
            return refusal(format!("face {index} is CURVED ({kind})"));
        }
        4 => return refusal(format!("face {index} has fewer than three corners")),
        _ => {
            return Err(Refusal {
                code: ERROR_KERNEL_FAILURE,
                detail: "unknown polyhedron status".into(),
            })
        }
    }
    let next = |at: &mut usize| -> Result<usize, Refusal> {
        let r = take(&stream, at, 1)?;
        count(stream[r.start])
    };
    let mut out = Polyhedron::default();
    let nv = next(&mut at)?;
    let r = take(&stream, &mut at, nv.saturating_mul(3))?;
    out.vertices = stream[r]
        .chunks_exact(3)
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    let id = |v: usize| -> Result<usize, Refusal> {
        if v == 0 || v > nv {
            Err(Refusal {
                code: ERROR_KERNEL_FAILURE,
                detail: "the polyhedron names a vertex it does not have".into(),
            })
        } else {
            Ok(v)
        }
    };
    let ne = next(&mut at)?;
    for _ in 0..ne {
        let a = id(next(&mut at)?)?;
        let b = id(next(&mut at)?)?;
        out.edges.push([a, b]);
    }
    let nf = next(&mut at)?;
    for _ in 0..nf {
        let nl = next(&mut at)?;
        let mut loops = Vec::with_capacity(nl);
        for _ in 0..nl {
            let n = next(&mut at)?;
            let mut ids = Vec::with_capacity(n);
            for _ in 0..n {
                ids.push(id(next(&mut at)?)?);
            }
            loops.push(ids);
        }
        out.faces.push(loops);
    }
    if at != stream.len() {
        return Err(Refusal {
            code: ERROR_KERNEL_FAILURE,
            detail: "the polyhedron record has trailing values".into(),
        });
    }
    Ok(out)
}

fn flatten_polyhedron(p: &Polyhedron) -> Vec<f64> {
    let mut out = vec![p.vertices.len() as f64];
    out.extend(p.vertices.iter().flatten());
    out.push(p.edges.len() as f64);
    out.extend(p.edges.iter().flatten().map(|&v| v as f64));
    out.push(p.faces.len() as f64);
    for loops in &p.faces {
        out.push(loops.len() as f64);
        for l in loops {
            out.push(l.len() as f64);
            out.extend(l.iter().map(|&v| v as f64));
        }
    }
    out
}

/// [`planar_polyhedron`] of `input` (BinTools) as f64s: `[vertices, xyz..., edges, (a, b)
/// vertex ids..., faces, per face: loops, per loop: corners, vertex ids...]`, ids 1-based.
/// Returns the value count (the result is rebuilt per call), copying when `capacity` holds
/// it; a refusal is negative with a NUL `detail` naming it ("edge 3 is CURVED").
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `capacity` f64s,
/// `detail` for `detail_capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_planar_polyhedron_v1(
    input: *const u8,
    input_length: usize,
    output: *mut f64,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        write_detail(detail, detail_capacity, "");
        if input_length == 0
            || !span_metadata_is_valid(input, input_length)
            || (capacity != 0 && !span_metadata_is_valid(output.cast_const(), capacity))
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let shape = unsafe { std::slice::from_raw_parts(input, input_length) };
        match planar_polyhedron(shape) {
            Err(refusal) => {
                write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
            Ok(p) => {
                let values = flatten_polyhedron(&p);
                if capacity >= values.len() {
                    unsafe { ptr::copy_nonoverlapping(values.as_ptr(), output, values.len()) };
                }
                values.len() as i64
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// One unique part's light facts: `[type, degenerated, x, y, z]` -- a face's
/// `GeomAbs_SurfaceType`; an edge's `GeomAbs_CurveType`, degenerated flag and parameter
/// midpoint; a vertex's point. `Err((code, count))` carries the part count when `index` is
/// out of range (`ERROR_INVALID_ARGUMENT`).
pub fn part_info(brep: &[u8], kind: u32, index: u64) -> Result<[f64; 5], (i64, usize)> {
    let mut out = [0.0f64; 5];
    let mut count = 0usize;
    let status = unsafe {
        narwhal_occt_adapter_part_info(
            brep.as_ptr(),
            brep.len(),
            kind,
            index,
            out.as_mut_ptr(),
            &mut count,
        )
    };
    if status != ADAPTER_OK {
        return Err((adapter_error(status), count));
    }
    Ok(out)
}

/// [`part_info`]: writes 5 doubles and returns 0; on an out-of-range `index` returns
/// `ERROR_INVALID_ARGUMENT` with the part count in `*count`; other errors negative.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for 5 f64s, `count` for one.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_part_info_v1(
    input: *const u8,
    input_length: usize,
    kind: u32,
    index: u64,
    output: *mut f64,
    count: *mut u64,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if input_length == 0
            || output.is_null()
            || count.is_null()
            || !span_metadata_is_valid(input, input_length)
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let brep = unsafe { std::slice::from_raw_parts(input, input_length) };
        match part_info(brep, kind, index) {
            Ok(values) => {
                unsafe {
                    ptr::copy_nonoverlapping(values.as_ptr(), output, 5);
                    *count = 0;
                }
                0
            }
            Err((code, parts)) => {
                unsafe { *count = parts as u64 };
                code
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Most samples one [`wire_samples`] call takes.
pub const MAX_WIRE_SAMPLES: u32 = 1 << 16;

/// `per` points along the ONE wire in `brep`, at the midpoints of `per` equal steps of its
/// composite parameter, flattened `xyz`. `ERROR_INVALID_ARGUMENT` unless exactly one wire.
pub fn wire_samples(brep: &[u8], per: u32) -> Result<Vec<f64>, i64> {
    if per == 0 || per > MAX_WIRE_SAMPLES {
        return Err(ERROR_INVALID_ARGUMENT);
    }
    let mut out = vec![0.0f64; 3 * per as usize];
    let status = unsafe {
        narwhal_occt_adapter_wire_samples(brep.as_ptr(), brep.len(), per, out.as_mut_ptr())
    };
    if status != ADAPTER_OK {
        return Err(adapter_error(status));
    }
    Ok(out)
}

/// [`wire_samples`] into `output` (3 * `per` doubles): 0 or a negative error.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for 3 * `per` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_wire_samples_v1(
    input: *const u8,
    input_length: usize,
    per: u32,
    output: *mut f64,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if input_length == 0 || output.is_null() || !span_metadata_is_valid(input, input_length) {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let brep = unsafe { std::slice::from_raw_parts(input, input_length) };
        match wire_samples(brep, per) {
            Ok(points) => {
                unsafe { ptr::copy_nonoverlapping(points.as_ptr(), output, points.len()) };
                0
            }
            Err(code) => code,
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Oriented world end points `[first xyz, last xyz]` of unique edge `index` (1-based), in
/// its topological walking direction. `Err((ERROR_INVALID_ARGUMENT, edge count))` when out
/// of range; `ERROR_POLICY_REFUSED` for a degenerated edge or a missing vertex.
pub fn edge_ends(brep: &[u8], index: u64) -> Result<[f64; 6], (i64, usize)> {
    let mut out = [0.0f64; 6];
    let mut count = 0usize;
    let status = unsafe {
        narwhal_occt_adapter_edge_ends(
            brep.as_ptr(),
            brep.len(),
            index,
            out.as_mut_ptr(),
            &mut count,
        )
    };
    if status != ADAPTER_OK {
        return Err((adapter_error(status), count));
    }
    Ok(out)
}

/// [`edge_ends`]: writes 6 doubles and returns 0; an out-of-range `index` returns
/// `ERROR_INVALID_ARGUMENT` with the edge count in `*count`; other errors negative.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for 6 f64s, `count` for one.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_edge_ends_v1(
    input: *const u8,
    input_length: usize,
    index: u64,
    output: *mut f64,
    count: *mut u64,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if input_length == 0
            || output.is_null()
            || count.is_null()
            || !span_metadata_is_valid(input, input_length)
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let brep = unsafe { std::slice::from_raw_parts(input, input_length) };
        match edge_ends(brep, index) {
            Ok(values) => {
                unsafe {
                    ptr::copy_nonoverlapping(values.as_ptr(), output, 6);
                    *count = 0;
                }
                0
            }
            Err((code, edges)) => {
                unsafe { *count = edges as u64 };
                code
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// The exact interior G1 breaks of the ONE edge in `brep` (the one-degree rule
/// `extrusion_crease_curves` uses); empty when its 3D curve is not a B-spline.
/// `ERROR_POLICY_REFUSED` for an undefined one-sided tangent; `ERROR_INVALID_ARGUMENT` when
/// `brep` does not hold exactly one edge.
pub fn kink_parameters(brep: &[u8]) -> Result<Vec<f64>, i64> {
    let mut out = vec![0.0f64; 16];
    loop {
        let mut count = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_kink_parameters(
                brep.as_ptr(),
                brep.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut count,
            )
        };
        if status == ADAPTER_BUFFER_TOO_SMALL && count > out.len() {
            out.resize(count, 0.0);
            continue;
        }
        if status != ADAPTER_OK {
            return Err(adapter_error(status));
        }
        out.truncate(count);
        return Ok(out);
    }
}

/// Stock OCCT surface integral for the historical compatibility witness.
///
/// # Safety
/// Trusted exact input and four writable doubles; spans must be disjoint.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_crease_raw_area_v1(
    data: *const u8,
    length: usize,
    eps: f64,
    out: *mut f64,
) -> i32 {
    extern "C" {
        fn narwhal_occt_adapter_crease_raw_area(
            data: *const u8,
            length: usize,
            eps: f64,
            out: *mut f64,
        ) -> i32;
    }
    if length == 0
        || length > MAX_BUFFER_BYTES
        || !eps.is_finite()
        || eps <= 0.
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(out.cast_const(), 4)
        || spans_overlap(data, length, out.cast(), 32)
    {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    unsafe { narwhal_occt_adapter_crease_raw_area(data, length, eps, out) }
}

/// Construct an exact OCCT comparison fixture from the original area catalog.
///
/// # Safety
/// Input and output must be live and disjoint; the input is a trusted cap B-rep.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_crease_area_fixture_v1(
    kind: u32,
    cap: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    extern "C" {
        fn narwhal_occt_adapter_crease_area_fixture(
            kind: u32,
            cap: *const u8,
            length: usize,
            output: *mut u8,
            capacity: usize,
            required: *mut usize,
        ) -> i32;
    }
    if kind > 9
        || length == 0
        || length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
        || !span_metadata_is_valid(cap, length)
        || !output_metadata_is_valid(output, capacity)
        || spans_overlap(cap, length, output, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_crease_area_fixture(kind, cap, length, output, capacity, &mut required)
    };
    if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
        return adapter_error(status);
    }
    if required > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    required as i64
}

/// Inspect exact wrapped B-spline domains as `[edge first, edge last, spline first, spline last]`.
///
/// # Safety
/// Trusted BinTools input and four writable doubles; spans must be disjoint.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_wrapped_edge_domain_v1(
    data: *const u8,
    length: usize,
    out: *mut f64,
) -> i32 {
    extern "C" {
        fn narwhal_occt_adapter_wrapped_edge_domain(
            data: *const u8,
            length: usize,
            out: *mut f64,
        ) -> i32;
    }
    if length == 0
        || length > MAX_BUFFER_BYTES
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(out.cast_const(), 4)
        || spans_overlap(data, length, out.cast(), 32)
    {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    unsafe { narwhal_occt_adapter_wrapped_edge_domain(data, length, out) }
}

/// Exact pcurve regression fixtures for crease clipping.
///
/// # Safety
/// Trusted BinTools input; spans must be live and disjoint. `facts` holds five doubles.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_crease_trim_fixture_v1(
    data: *const u8,
    length: usize,
    mode: u32,
    output: *mut u8,
    capacity: usize,
    facts: *mut f64,
) -> i64 {
    extern "C" {
        fn narwhal_occt_adapter_crease_trim_fixture(
            data: *const u8,
            length: usize,
            mode: u32,
            output: *mut u8,
            capacity: usize,
            required: *mut usize,
            facts: *mut f64,
        ) -> i32;
    }
    if mode > 3
        || length == 0
        || length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(facts.cast_const(), 5)
        || !output_metadata_is_valid(output, capacity)
        || spans_overlap(data, length, output, capacity)
        || spans_overlap(data, length, facts.cast(), 40)
        || spans_overlap(output, capacity, facts.cast(), 40)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_crease_trim_fixture(
            data,
            length,
            mode,
            output,
            capacity,
            &mut required,
            facts,
        )
    };
    if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
        return adapter_error(status);
    }
    if required > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    required as i64
}

/// Independent exact distance to the trimmed faces of a crease fixture.
///
/// # Safety
/// All spans must be live and disjoint. `points` holds `3 * count` doubles and
/// `distances` holds `count` doubles. Decode trusted exact B-rep bytes only.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_crease_membership_v1(
    data: *const u8,
    length: usize,
    points: *const f64,
    count: usize,
    distances: *mut f64,
) -> i32 {
    extern "C" {
        fn narwhal_occt_adapter_crease_membership(
            data: *const u8,
            length: usize,
            points: *const f64,
            count: usize,
            distances: *mut f64,
        ) -> i32;
    }
    if length == 0
        || length > MAX_BUFFER_BYTES
        || !(1..=256).contains(&count)
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(points, count * 3)
        || !span_metadata_is_valid(distances.cast_const(), count)
        || spans_overlap(data, length, distances.cast(), count * 8)
        || spans_overlap(points.cast(), count * 24, distances.cast(), count * 8)
        || unsafe { std::slice::from_raw_parts(points, count * 3) }
            .iter()
            .any(|x| !x.is_finite())
    {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    unsafe { narwhal_occt_adapter_crease_membership(data, length, points, count, distances) }
}

/// [`kink_parameters`]: returns the break count, writing them when it fits `output_capacity`
/// (query with capacity 0), or a negative error.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `output_capacity` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_kink_parameters_v1(
    input: *const u8,
    input_length: usize,
    output: *mut f64,
    output_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if input_length == 0
            || (output.is_null() && output_capacity != 0)
            || !span_metadata_is_valid(input, input_length)
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let brep = unsafe { std::slice::from_raw_parts(input, input_length) };
        match kink_parameters(brep) {
            Ok(kinks) => {
                if kinks.len() <= output_capacity {
                    unsafe { ptr::copy_nonoverlapping(kinks.as_ptr(), output, kinks.len()) };
                }
                kinks.len() as i64
            }
            Err(code) => code,
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// The FROZEN schema-1 summary volume: plain `BRepGProp::VolumeProperties` at 1e-13,
/// deliberately not the span-safe measurement (saved documents recorded this algorithm).
pub fn schema1_volume(brep: &[u8]) -> Result<f64, i64> {
    let mut out = 0.0f64;
    let status =
        unsafe { narwhal_occt_adapter_schema1_volume(brep.as_ptr(), brep.len(), &mut out) };
    if status != ADAPTER_OK {
        return Err(adapter_error(status));
    }
    Ok(out)
}

/// [`schema1_volume`] into `*output`; 0 or a negative error.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for one f64.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_schema1_volume_v1(
    input: *const u8,
    input_length: usize,
    output: *mut f64,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if input_length == 0 || output.is_null() || !span_metadata_is_valid(input, input_length) {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let brep = unsafe { std::slice::from_raw_parts(input, input_length) };
        match schema1_volume(brep) {
            Ok(v) => {
                unsafe { *output = v };
                0
            }
            Err(code) => code,
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// This kernel's current BinTools format version.
#[no_mangle]
pub extern "C" fn narwhal_geometry_core_binary_format_v1() -> i64 {
    i64::from(unsafe { narwhal_occt_adapter_binary_format() })
}

/// Bounds this kernel's default OCCT thread pool to `threads` (>= 1; 0 only reads it);
/// returns the pool's resulting thread count, or a negative error.
#[no_mangle]
pub extern "C" fn narwhal_geometry_core_validation_threads_v1(threads: u32) -> i64 {
    let Ok(threads) = i32::try_from(threads) else {
        return ERROR_INVALID_ARGUMENT;
    };
    match unsafe { narwhal_occt_adapter_validation_threads(threads) } {
        count if count > 0 => i64::from(count),
        status => adapter_error(status),
    }
}

unsafe extern "C" fn collect_blob(context: *mut c_void, bytes: *const u8, count: usize) {
    if context.is_null() || (bytes.is_null() && count != 0) {
        return;
    }
    let sink = unsafe { &mut *context.cast::<Vec<Vec<u8>>>() };
    sink.push(if count == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(bytes, count) }.to_vec()
    });
}

/// `occt_backend.unique_faces` / `_unique_edges` / `_unique_vertices`: every unique
/// sub-shape of `kind` (1 face, 2 edge, 3 vertex) in `TopExp::MapShapes` order, each as its
/// own exact BinTools blob.
pub fn subshapes(brep: &[u8], kind: u32) -> Result<Vec<Vec<u8>>, Refusal> {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let status = unsafe {
        narwhal_occt_adapter_subshapes(
            brep.as_ptr(),
            brep.len(),
            kind,
            (&mut parts as *mut Vec<Vec<u8>>).cast(),
            collect_blob,
        )
    };
    if status != ADAPTER_OK {
        return Err(Refusal {
            code: adapter_error(status),
            detail: "the sub-shapes could not be read".into(),
        });
    }
    Ok(parts)
}

/// Select one exact face in the unique native map without encoding its siblings.
/// Returns the required byte count, or zero for out-of-range with `face_count` set.
/// # Safety
/// Input, output and face-count pointers must refer to live, disjoint spans.
/// Decode trusted B-rep bytes only, or run under the decoder supervisor.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_exact_face_part_v1(
    input: *const u8,
    length: usize,
    index: u32,
    output: *mut u8,
    capacity: usize,
    face_count: *mut u32,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || !output_metadata_is_valid(output, capacity)
        || !span_metadata_is_valid(face_count.cast_const(), 1)
        || spans_overlap(input, length, output, capacity)
        || spans_overlap(input, length, face_count.cast::<u8>(), 4)
        || spans_overlap(output, capacity, face_count.cast::<u8>(), 4)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_exact_face_part(
            input,
            length,
            index,
            output,
            capacity,
            &mut required,
            face_count,
        )
    };
    if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
        return adapter_error(status);
    }
    if required > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    required as i64
}

/// Every [`subshapes`] blob packed as `[u64 LE length][bytes]...` (the `compound_v1` input
/// layout).
pub fn pack_subshapes(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(parts.iter().map(|p| p.len() + 8).sum());
    for part in parts {
        out.extend_from_slice(&(part.len() as u64).to_le_bytes());
        out.extend_from_slice(part);
    }
    out
}

/// The last query: (input bytes, kind, packed result), kept for the fill call.
type SubshapeEntry = (Vec<u8>, u32, Vec<u8>);

static LAST_SUBSHAPES: Mutex<Option<SubshapeEntry>> = Mutex::new(None);

/// [`subshapes`] packed by [`pack_subshapes`]: returns the packed length, copying when
/// `capacity` holds it (the result is kept for the immediate fill call); negative on error.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_subshapes_v1(
    input: *const u8,
    input_length: usize,
    kind: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if input_length == 0
            || !(1..=6).contains(&kind)
            || !span_metadata_is_valid(input, input_length)
            || (capacity != 0 && !span_metadata_is_valid(output.cast_const(), capacity))
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let brep = unsafe { std::slice::from_raw_parts(input, input_length) };
        let mut cache = LAST_SUBSHAPES.lock().unwrap_or_else(|e| e.into_inner());
        let hit = matches!(&*cache, Some((b, k, _)) if b == brep && *k == kind);
        if !hit {
            match subshapes(brep, kind) {
                Ok(parts) => *cache = Some((brep.to_vec(), kind, pack_subshapes(&parts))),
                Err(refusal) => return refusal.code,
            }
        }
        let length = cache.as_ref().map_or(0, |entry| entry.2.len());
        if length > MAX_BUFFER_BYTES {
            *cache = None;
            return ERROR_LIMIT_EXCEEDED;
        }
        if capacity >= length && length > 0 {
            if let Some((_, _, packed)) = cache.take() {
                unsafe { ptr::copy_nonoverlapping(packed.as_ptr(), output, length) };
            }
        }
        length as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// The unique-map ids (1-based) of kind `other` related to part `index` of `kind` (1 face,
/// 2 edge, 3 vertex): the parts below it in first-met order, or the parts containing it in
/// ascending order; the same kind is the part itself. Out of range is refused by name.
pub fn incidence(brep: &[u8], kind: u32, index: u64, other: u32) -> Result<Vec<u64>, Refusal> {
    let names = ["", "face", "edge", "vertex"];
    if !(1..=3).contains(&kind) || !(1..=3).contains(&other) {
        return Err(Refusal {
            code: ERROR_INVALID_ARGUMENT,
            detail: "incidence kinds are 1 face, 2 edge, 3 vertex".into(),
        });
    }
    let mut ids = vec![0u64; 64];
    let mut count = 0usize;
    let mut status = unsafe {
        narwhal_occt_adapter_incidence(
            brep.as_ptr(),
            brep.len(),
            kind,
            index,
            other,
            ids.as_mut_ptr(),
            ids.len(),
            &mut count,
        )
    };
    if status == 1 {
        ids = vec![0u64; count];
        status = unsafe {
            narwhal_occt_adapter_incidence(
                brep.as_ptr(),
                brep.len(),
                kind,
                index,
                other,
                ids.as_mut_ptr(),
                ids.len(),
                &mut count,
            )
        };
    }
    match status {
        ADAPTER_OK => {
            ids.truncate(count);
            Ok(ids)
        }
        -1 => Err(Refusal {
            code: ERROR_POLICY_REFUSED,
            detail: format!(
                "{} {index} is out of range; this shape has {count} {}s",
                names[kind as usize], names[kind as usize]
            ),
        }),
        _ => Err(Refusal {
            code: adapter_error(status),
            detail: "the topology could not be read".into(),
        }),
    }
}

/// [`incidence`]: returns the id count, writing the ids when `capacity` holds them all;
/// negative with a NUL `detail` on refusal.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `capacity` u64s,
/// `detail` for `detail_capacity` bytes.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_incidence_v1(
    input: *const u8,
    input_length: usize,
    kind: u32,
    index: u64,
    other: u32,
    output: *mut u64,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        write_detail(detail, detail_capacity, "");
        if input_length == 0
            || !span_metadata_is_valid(input, input_length)
            || (capacity != 0 && !span_metadata_is_valid(output.cast_const(), capacity))
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let brep = unsafe { std::slice::from_raw_parts(input, input_length) };
        match incidence(brep, kind, index, other) {
            Err(refusal) => {
                write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
            Ok(ids) => {
                if capacity >= ids.len() && !ids.is_empty() {
                    unsafe { ptr::copy_nonoverlapping(ids.as_ptr(), output, ids.len()) };
                }
                ids.len() as i64
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// The labels `document_planar_normalized_types` gives each `GeomAbs_SurfaceType`: PLANE and
/// BSPLINE by name, the rest as Python's OCP prints the enum.
const NORMALIZED_TYPE_LABELS: [&str; 11] = [
    "PLANE",
    "GeomAbs_SurfaceType.GeomAbs_Cylinder",
    "GeomAbs_SurfaceType.GeomAbs_Cone",
    "GeomAbs_SurfaceType.GeomAbs_Sphere",
    "GeomAbs_SurfaceType.GeomAbs_Torus",
    "GeomAbs_SurfaceType.GeomAbs_BezierSurface",
    "BSPLINE",
    "GeomAbs_SurfaceType.GeomAbs_SurfaceOfRevolution",
    "GeomAbs_SurfaceType.GeomAbs_SurfaceOfExtrusion",
    "GeomAbs_SurfaceType.GeomAbs_OffsetSurface",
    "GeomAbs_SurfaceType.GeomAbs_OtherSurface",
];

/// `occt_backend.document_planar_normalized_types`: `{label: count}` JSON, a B-spline face
/// that is planar at `tolerance` labelled PLANE (recognition only; nothing is altered).
pub fn planar_normalized_types(brep: &[u8], tolerance: f64) -> Result<Vec<u8>, Refusal> {
    if !tolerance.is_finite() || tolerance < 0.0 {
        return Err(Refusal {
            code: ERROR_INVALID_ARGUMENT,
            detail: "planar recognition tolerance must be finite and non-negative".into(),
        });
    }
    let mut counts = [0u64; 11];
    let status = unsafe {
        narwhal_occt_adapter_planar_normalized_types(
            brep.as_ptr(),
            brep.len(),
            tolerance,
            counts.as_mut_ptr(),
        )
    };
    if status != ADAPTER_OK {
        return Err(Refusal {
            code: adapter_error(status),
            detail: "the face types could not be read".into(),
        });
    }
    let mut labels = serde_json::Map::new();
    for (label, n) in NORMALIZED_TYPE_LABELS.iter().zip(counts) {
        if n > 0 {
            labels.insert((*label).to_string(), serde_json::json!(n));
        }
    }
    serde_json::to_vec(&labels).map_err(|_| Refusal {
        code: ERROR_KERNEL_FAILURE,
        detail: "the face types could not be encoded".into(),
    })
}

/// [`planar_normalized_types`] as UTF-8 JSON: returns its length, copying when `capacity`
/// holds it; negative on error.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_planar_normalized_types_v1(
    input: *const u8,
    input_length: usize,
    tolerance: f64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if input_length == 0
            || !span_metadata_is_valid(input, input_length)
            || (capacity != 0 && !span_metadata_is_valid(output.cast_const(), capacity))
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let brep = unsafe { std::slice::from_raw_parts(input, input_length) };
        match planar_normalized_types(brep, tolerance) {
            Err(refusal) => refusal.code,
            Ok(json) => {
                if capacity >= json.len() {
                    unsafe { ptr::copy_nonoverlapping(json.as_ptr(), output, json.len()) };
                }
                json.len() as i64
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Largest point batch [`face_uv`] projects in one call.
pub const MAX_FACE_UV_POINTS: usize = 1 << 20;

/// `occt_backend.face_uv_info` + `point_uv_on_face` of one BinTools FACE: `[u0, u1, v0, v1,
/// u_period, v_period]` (a period is 0 when not periodic) followed by each point's `(u, v)` on
/// the face's exact located surface.
pub fn face_uv(face: &[u8], points: &[[f64; 3]], tol: f64) -> Result<Vec<f64>, Refusal> {
    if points.len() > MAX_FACE_UV_POINTS || !tol.is_finite() || tol <= 0.0 {
        return Err(Refusal {
            code: ERROR_INVALID_ARGUMENT,
            detail: "face uv: invalid point count or tolerance".into(),
        });
    }
    let flat: Vec<f64> = points.iter().flatten().copied().collect();
    let mut out = vec![0.0f64; 6 + 2 * points.len()];
    let status = unsafe {
        narwhal_occt_adapter_face_uv(
            face.as_ptr(),
            face.len(),
            flat.as_ptr(),
            points.len(),
            tol,
            out.as_mut_ptr(),
        )
    };
    if status != ADAPTER_OK {
        return Err(Refusal {
            code: adapter_error(status),
            detail: "the face's surface parameters could not be read".into(),
        });
    }
    Ok(out)
}

/// [`face_uv`]: `points` holds `count` xyz triples; writes `6 + 2 * count` doubles to
/// `output` (`capacity` must hold them) and returns that count, or a negative error.
/// # Safety
/// `input` readable for `input_length` bytes, `points` for `3 * count` f64s, `output`
/// writable for `capacity` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_uv_v1(
    input: *const u8,
    input_length: usize,
    points: *const f64,
    count: usize,
    tol: f64,
    output: *mut f64,
    capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if input_length == 0
            || count > MAX_FACE_UV_POINTS
            || !span_metadata_is_valid(input, input_length)
            || (count != 0 && !span_metadata_is_valid(points, 3 * count))
            || output.is_null()
            || capacity != 6 + 2 * count
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let face = unsafe { std::slice::from_raw_parts(input, input_length) };
        let flat = if count == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(points, 3 * count) }
        };
        let triples: Vec<[f64; 3]> = flat.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
        match face_uv(face, &triples, tol) {
            Err(refusal) => refusal.code,
            Ok(values) => {
                unsafe { ptr::copy_nonoverlapping(values.as_ptr(), output, values.len()) };
                values.len() as i64
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// `occt_backend.face_plane` of one BinTools FACE: `[origin, x, y, outward normal]`, or None
/// when the face is not planar.
pub fn face_plane(face: &[u8]) -> Result<Option<[f64; 12]>, Refusal> {
    let mut out = [0.0f64; 12];
    let mut planar = 0i32;
    let status = unsafe {
        narwhal_occt_adapter_face_plane(face.as_ptr(), face.len(), out.as_mut_ptr(), &mut planar)
    };
    if status != ADAPTER_OK {
        return Err(Refusal {
            code: adapter_error(status),
            detail: "the face plane could not be read".into(),
        });
    }
    Ok((planar == 1).then_some(out))
}

/// [`face_plane`]: writes 12 doubles to `output` and returns 1 for a planar face, 0 for any
/// other surface, negative on error.
/// # Safety
/// `input` readable for `input_length` bytes; `output` writable for 12 f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_plane_v1(
    input: *const u8,
    input_length: usize,
    output: *mut f64,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if input_length == 0 || output.is_null() || !span_metadata_is_valid(input, input_length) {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let face = unsafe { std::slice::from_raw_parts(input, input_length) };
        match face_plane(face) {
            Err(refusal) => refusal.code,
            Ok(None) => 0,
            Ok(Some(values)) => {
                unsafe { ptr::copy_nonoverlapping(values.as_ptr(), output, 12) };
                1
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// `occt_backend.face_loops` of one BinTools FACE: `[outer, hole...]`, each loop the edges in
/// walking order, kept as their type (`line`, `arc`, else euclidean NURBS), as JSON values.
/// An EDGE is one loop holding itself; `nurbs_only` writes every edge as NURBS.
pub fn face_loops(face: &[u8], nurbs_only: bool) -> Result<serde_json::Value, Refusal> {
    use serde_json::json;
    let mut stream: Vec<f64> = Vec::new();
    let status = unsafe {
        narwhal_occt_adapter_face_loops(
            face.as_ptr(),
            face.len(),
            u32::from(nurbs_only),
            (&mut stream as *mut Vec<f64>).cast(),
            collect,
        )
    };
    if status != ADAPTER_OK {
        return Err(Refusal {
            code: adapter_error(status),
            detail: "the face loops could not be read".into(),
        });
    }
    let mut at = 0usize;
    let point = |r: std::ops::Range<usize>| json!(stream[r].to_vec());
    let loops = count(stream[take(&stream, &mut at, 1)?.start])?;
    let mut out = Vec::with_capacity(loops.min(1 << 16));
    for _ in 0..loops {
        let edges = count(stream[take(&stream, &mut at, 1)?.start])?;
        let mut walk = Vec::with_capacity(edges.min(1 << 16));
        for _ in 0..edges {
            let kind = stream[take(&stream, &mut at, 1)?.start];
            walk.push(if kind == 0.0 {
                let (a, b) = (take(&stream, &mut at, 3)?, take(&stream, &mut at, 3)?);
                json!({"ctype": "line", "a": point(a), "b": point(b)})
            } else if kind == 1.0 {
                let center = take(&stream, &mut at, 3)?;
                let normal = take(&stream, &mut at, 3)?;
                let xaxis = take(&stream, &mut at, 3)?;
                let r = take(&stream, &mut at, 3)?;
                json!({"ctype": "arc", "center": point(center), "normal": point(normal),
                       "xaxis": point(xaxis), "radius": stream[r.start],
                       "start": stream[r.start + 1], "end": stream[r.start + 2]})
            } else {
                let h = take(&stream, &mut at, 3)?;
                let degree = count(stream[h.start])?;
                let (n, nk) = (count(stream[h.start + 1])?, count(stream[h.start + 2])?);
                let poles = take(&stream, &mut at, n.saturating_mul(3))?;
                let weights = take(&stream, &mut at, n)?;
                let knots = take(&stream, &mut at, nk)?;
                let poles: Vec<[f64; 3]> = stream[poles]
                    .chunks_exact(3)
                    .map(|p| [p[0], p[1], p[2]])
                    .collect();
                json!({"ctype": "nurbs", "degree": degree, "poles": poles,
                       "weights": stream[weights].to_vec(), "knots": stream[knots].to_vec(),
                       "periodic": false})
            });
        }
        out.push(serde_json::Value::Array(walk));
    }
    Ok(serde_json::Value::Array(out))
}

/// [`face_loops`] as UTF-8 JSON. Returns the byte count, copying when `capacity` holds it;
/// negative with a NUL `detail` on failure (a shape that is not one FACE is invalid).
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `capacity` bytes,
/// `detail` for `detail_capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_loops_v1(
    input: *const u8,
    input_length: usize,
    nurbs_only: u32,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        write_detail(detail, detail_capacity, "");
        if input_length == 0
            || nurbs_only > 1
            || !span_metadata_is_valid(input, input_length)
            || (capacity != 0 && !span_metadata_is_valid(output.cast_const(), capacity))
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let face = unsafe { std::slice::from_raw_parts(input, input_length) };
        match face_loops(face, nurbs_only == 1).and_then(|v| {
            serde_json::to_vec(&v).map_err(|_| Refusal {
                code: ERROR_KERNEL_FAILURE,
                detail: "the face loops could not be encoded".into(),
            })
        }) {
            Err(refusal) => {
                write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
            Ok(json) => {
                if capacity >= json.len() {
                    unsafe { ptr::copy_nonoverlapping(json.as_ptr(), output, json.len()) };
                }
                json.len() as i64
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_detmath::DetMath;

    #[test]
    fn exact_face_part_matches_the_ordered_native_map() {
        let cylinder = replayed(r#"{"kind":"cylinder","radius":2,"height":4}"#);
        let expected = subshapes(&cylinder, 1).unwrap();
        let mut count = 0;
        let mut query = |index, out, cap| unsafe {
            narwhal_geometry_core_exact_face_part_v1(
                cylinder.as_ptr(),
                cylinder.len(),
                index,
                out,
                cap,
                &mut count,
            )
        };
        for (i, bytes) in expected.iter().enumerate() {
            let index = i as u32 + 1;
            assert_eq!(query(index, ptr::null_mut(), 0), bytes.len() as i64);
            let mut out = vec![0; bytes.len()];
            assert_eq!(
                query(index, out.as_mut_ptr(), out.len()),
                bytes.len() as i64
            );
            assert_eq!(out, *bytes, "face {index} retains map order");
        }
        assert_eq!(query(4, ptr::null_mut(), 0), 0);
        assert_eq!(count, 3);
    }

    fn replayed(json: &str) -> Vec<u8> {
        crate::recipe::replay_recipe(json.as_bytes(), 0).expect("the recipe replays")
    }

    fn signed_volume(mesh: &DisplayMesh, o: [f64; 3]) -> f64 {
        mesh.triangles
            .iter()
            .map(|&[a, b, c]| {
                let [p, q, r] = [a, b, c].map(|k| {
                    let v = mesh.vertices[k];
                    [v[0] - o[0], v[1] - o[1], v[2] - o[2]]
                });
                (p[0] * (q[1] * r[2] - q[2] * r[1]) - p[1] * (q[0] * r[2] - q[2] * r[0])
                    + p[2] * (q[0] * r[1] - q[1] * r[0]))
                    / 6.0
            })
            .sum()
    }

    #[test]
    fn located_faces_are_meshed_where_their_location_puts_them() {
        // Surface-family fixture 281: a radius-2, height-6 cylinder on axis (1, 2, 3) from
        // (3, -2, 1), MOVED by (20, -5, 11) through its TopLoc_Location.
        let (mut required, mut selected) = (0usize, 0u64);
        let mut bytes = Vec::new();
        for _ in 0..2 {
            bytes.resize(required, 0);
            let status = unsafe {
                crate::narwhal_occt_adapter_make_surface_family_fixture(
                    281,
                    bytes.as_mut_ptr(),
                    bytes.len(),
                    &mut required,
                    &mut selected,
                )
            };
            if status == ADAPTER_OK && required == bytes.len() {
                break;
            }
        }
        assert_eq!(bytes.len(), required);
        let mesh = display_mesh(&bytes, 0.02, 0.3, true, 0).expect("meshes");
        let n = 14f64.sqrt();
        let axis = [1.0 / n, 2.0 / n, 3.0 / n];
        for v in &mesh.vertices {
            let d = [v[0] - 23.0, v[1] + 7.0, v[2] - 12.0];
            let t = d[0] * axis[0] + d[1] * axis[1] + d[2] * axis[2];
            let r2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2] - t * t;
            assert!((-1e-6..=6.0 + 1e-6).contains(&t), "node not moved: {v:?}");
            assert!(r2.sqrt() < 2.0 + 1e-6, "node off the cylinder: {v:?}");
        }
    }

    #[test]
    fn cylinder_mesh_is_closed_outward_and_draws_only_real_edges() {
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        let mesh = display_mesh(&cylinder, 0.02, 0.3, true, 0).expect("meshes");
        assert!(!mesh.triangles.is_empty());
        // Outward winding: the signed volume, taken about a point OUTSIDE the solid so every
        // face counts, is close to pi r^2 h (an unflipped REVERSED face cancels its part).
        let volume = signed_volume(&mesh, [-7.0, 2.0, -3.0]);
        let exact = std::f64::consts::PI * 9.0 * 5.0;
        assert!((volume - exact).abs() < 0.01 * exact, "{volume} vs {exact}");
        // Only the two circles are drawn: every edge pair lies on one rim (z = 0 or 5); the
        // vertical periodic seam (z 0 -> 5) is hidden.
        assert!(!mesh.edges.is_empty());
        for &[a, b] in &mesh.edges {
            let (za, zb) = (mesh.vertices[a][2], mesh.vertices[b][2]);
            assert!((za - zb).abs() < 1e-9, "seam drawn: z {za} -> {zb}");
            assert!(
                za.abs() < 1e-9 || (za - 5.0).abs() < 1e-9,
                "edge off the rims at z={za}"
            );
        }
        // Without edges: same triangles count source, no edge pairs.
        let plain = display_mesh(&cylinder, 0.02, 0.3, false, 0).unwrap();
        assert!(plain.edges.is_empty());
        // Coarser deflection gives a coarser mesh (no stale triangulation reuse); a large
        // radius so the deflection, not the angle, decides.
        let big = replayed(r#"{"kind":"cylinder","radius":300,"height":5}"#);
        let fine = display_mesh(&big, 0.02, 0.3, false, 0).unwrap();
        let coarse = display_mesh(&big, 0.5, 0.3, false, 0).unwrap();
        assert!(coarse.vertices.len() < fine.vertices.len());
    }

    /// Start and end of one serialized curve, in its walking direction.
    fn ends(curve: &serde_json::Value) -> ([f64; 3], [f64; 3]) {
        let v = |x: &serde_json::Value| -> [f64; 3] {
            [
                x[0].as_f64().unwrap(),
                x[1].as_f64().unwrap(),
                x[2].as_f64().unwrap(),
            ]
        };
        match curve["ctype"].as_str().unwrap() {
            "line" => (v(&curve["a"]), v(&curve["b"])),
            "arc" => {
                let (c, n, x) = (v(&curve["center"]), v(&curve["normal"]), v(&curve["xaxis"]));
                let y = [
                    n[1] * x[2] - n[2] * x[1],
                    n[2] * x[0] - n[0] * x[2],
                    n[0] * x[1] - n[1] * x[0],
                ];
                let r = curve["radius"].as_f64().unwrap();
                let at = |t: f64| [0, 1, 2].map(|k| c[k] + r * (t.dcos() * x[k] + t.dsin() * y[k]));
                (
                    at(curve["start"].as_f64().unwrap()),
                    at(curve["end"].as_f64().unwrap()),
                )
            }
            _ => {
                let poles = curve["poles"].as_array().unwrap();
                (v(&poles[0]), v(poles.last().unwrap()))
            }
        }
    }

    #[test]
    fn wire_samples_and_outer_wires() {
        // An L polyline: parameter 0..1 on the first edge (length 2), 1..2 on the second (3).
        let wire = crate::recipe_profiles::wire_bytes(
            br#"{"ctype":"polyline","points":[[0,0,0],[2,0,0],[2,3,0]]}"#,
            false,
        )
        .unwrap();
        let points = wire_samples(&wire, 4).unwrap();
        let close = |a: &[f64], b: [f64; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-12);
        assert!(close(&points[0..3], [0.5, 0.0, 0.0]), "{points:?}");
        assert!(close(&points[3..6], [1.5, 0.0, 0.0]), "{points:?}");
        assert!(close(&points[6..9], [2.0, 0.75, 0.0]), "{points:?}");
        assert!(close(&points[9..12], [2.0, 2.25, 0.0]), "{points:?}");
        assert_eq!(wire_samples(&wire, 0), Err(ERROR_INVALID_ARGUMENT));
        let cube = replayed(r#"{"kind":"box","dx":1,"dy":2,"dz":3}"#);
        assert_eq!(wire_samples(&cube, 4), Err(ERROR_INVALID_ARGUMENT));
        // A drilled face's OUTER wire is its 4-edge rectangle, never the hole's circle.
        let drilled = replayed(
            r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":4,"dy":4,"dz":1},"b":{"kind":"cylinder","radius":1,"height":3,"xform":[1,0,0,2, 0,1,0,2, 0,0,1,-1, 0,0,0,1]}}"#,
        );
        let holed: Vec<Vec<u8>> = subshapes(&drilled, 1)
            .unwrap()
            .into_iter()
            .filter(|f| subshapes(f, 2).unwrap().len() == 5)
            .collect();
        assert_eq!(
            holed.len(),
            2,
            "top and bottom: a rectangle and a circle each"
        );
        for face in &holed {
            let outer = subshapes(face, 6).unwrap();
            assert_eq!(outer.len(), 1);
            assert_eq!(subshapes(&outer[0], 2).unwrap().len(), 4);
        }
        assert_eq!(subshapes(&cube, 6).unwrap_err().code, ERROR_POLICY_REFUSED);
    }

    #[test]
    fn edge_ends_follow_the_edge_walking_direction() {
        // A degree-1 polyline wire: its two edges walk (0,0,0)->(2,0,0)->(2,3,0).
        let wire = crate::recipe_profiles::wire_bytes(
            br#"{"ctype":"polyline","points":[[0,0,0],[2,0,0],[2,3,0]]}"#,
            false,
        )
        .unwrap();
        let mut ends: Vec<[f64; 6]> = (1..=2).map(|e| edge_ends(&wire, e).unwrap()).collect();
        ends.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[4].total_cmp(&b[4])));
        assert_eq!(
            ends,
            vec![
                [0.0, 0.0, 0.0, 2.0, 0.0, 0.0],
                [2.0, 0.0, 0.0, 2.0, 3.0, 0.0]
            ]
        );
        assert_eq!(edge_ends(&wire, 3), Err((ERROR_INVALID_ARGUMENT, 2)));
        assert_eq!(edge_ends(&wire, 0), Err((ERROR_INVALID_ARGUMENT, 2)));
        // Each box face walks one closed loop: its edges' starts are exactly their ends. Half
        // of the edges run reversed in their face, so ignoring orientation breaks the loop.
        let cube = replayed(r#"{"kind":"box","dx":1,"dy":2,"dz":3}"#);
        for face in subshapes(&cube, 1).unwrap() {
            let ends: Vec<[f64; 6]> = (1..=4).map(|e| edge_ends(&face, e).unwrap()).collect();
            let key = |p: &[f64]| p.iter().map(|v| v.to_bits()).collect::<Vec<u64>>();
            let mut starts: Vec<Vec<u64>> = ends.iter().map(|e| key(&e[..3])).collect();
            let mut stops: Vec<Vec<u64>> = ends.iter().map(|e| key(&e[3..])).collect();
            starts.sort();
            stops.sort();
            assert_eq!(starts, stops, "a face loop does not close");
            starts.dedup();
            assert_eq!(starts.len(), 4, "four distinct corners");
        }
        // A cone's apex edge is degenerated: no usable ends.
        let cone = replayed(r#"{"kind":"cone","radius":2,"height":3}"#);
        let refused = (1..=3)
            .filter(|&e| matches!(edge_ends(&cone, e), Err((ERROR_POLICY_REFUSED, 3))))
            .count();
        assert_eq!(refused, 1);
    }

    #[test]
    fn exact_extrusion_kinks_distinguish_stationary_spans() {
        use serde_json::json;
        extern "C" {
            fn narwhal_occt_adapter_stationary_derivative_orders(
                data: *const u8,
                length: usize,
                knot: f64,
                orders: *mut u32,
            ) -> i32;
        }
        let p = |x, y| [x, y, 0];
        let z = p(0, 0);
        let left2 = [p(-2, 0), p(-1, 0), z, z];
        let left3 = [p(-2, 0), z, z, z];
        let right2 = [z, p(1, 0), p(2, 0)];
        let right3 = [z, z, p(2, 0)];
        for [start, mid, end] in [[2.0, 5.0, 8.0], [-8.0, -5.0, -2.0]] {
            let query = |degree, multiplicity, poles: &[[i32; 3]], expected_orders| {
                let knots = [
                    vec![start; degree],
                    vec![mid; multiplicity],
                    vec![end; degree],
                ]
                .concat();
                let profile = json!({
                    "ctype": "nurbs", "degree": degree, "poles": poles,
                    "knots": knots, "weights": vec![1.0; poles.len()],
                });
                let wire =
                    crate::recipe_profiles::wire_bytes(profile.to_string().as_bytes(), false)
                        .expect("exact stationary profile");
                let mut orders = [u32::MAX; 2];
                assert_eq!(
                    unsafe {
                        narwhal_occt_adapter_stationary_derivative_orders(
                            wire.as_ptr(),
                            wire.len(),
                            mid,
                            orders.as_mut_ptr(),
                        )
                    },
                    ADAPTER_OK
                );
                assert_eq!(
                    orders, expected_orders,
                    "independent LocalDN orders at {mid}"
                );
                kink_parameters(&wire)
            };
            for (label, left, right, kink, orders) in [
                ("smooth order 2", left2, right2, false, [2, 2]),
                ("kink order 2", left2, [z, p(0, 1), p(0, 2)], true, [2, 2]),
                (
                    "cusp order 2",
                    [p(2, 0), p(1, 0), z, z],
                    right2,
                    true,
                    [2, 2],
                ),
                ("smooth order 3", left3, right3, false, [3, 3]),
                ("kink order 3", left3, [z, z, p(0, 2)], true, [3, 3]),
                ("mixed orders", left2, right3, false, [2, 3]),
            ] {
                let expected = if kink { vec![mid] } else { vec![] };
                assert_eq!(
                    query(3, 3, &[&left[..], &right[..]].concat(), orders),
                    Ok(expected),
                    "{label}"
                );
            }
            // The simple knots are C1/C2, but the zero derivative still matters.
            assert_eq!(
                query(2, 1, &[p(1, 0), z, z, p(1, 0)], [2, 2]),
                Ok(vec![mid])
            );
            assert_eq!(
                query(3, 1, &[p(-1, 0), z, z, z, p(1, 0)], [3, 3]),
                Ok(vec![])
            );
            assert_eq!(
                query(3, 3, &[z, z, z, z, z, p(1, 0), p(2, 0)], [0, 2]),
                Err(ERROR_POLICY_REFUSED),
            );
        }
    }

    #[test]
    fn kink_parameters_find_the_exact_g1_breaks_of_one_edge() {
        let wire = |json: &str| crate::recipe_profiles::wire_bytes(json.as_bytes(), false).unwrap();
        // A degree-1 corner at knot 1, a 45-degree bend at 2 and a straight knot at 3.
        let corner = wire(
            r#"{"ctype":"nurbs","degree":1,"poles":[[0,0,0],[1,0,0],[1,1,0],[2,2,0],[3,3,0]],"knots":[0,1,2,3,4]}"#,
        );
        assert_eq!(kink_parameters(&corner).unwrap(), vec![1.0, 2.0]);
        // A smooth quadratic has no break; a circle is not a B-spline.
        let smooth = wire(
            r#"{"ctype":"nurbs","degree":2,"poles":[[0,0,0],[1,0,0],[2,1,0],[3,3,0]],"knots":[0,0,1,2,2]}"#,
        );
        assert_eq!(kink_parameters(&smooth).unwrap(), Vec::<f64>::new());
        let circle = wire(r#"{"ctype":"circle","center":[0,0,0],"normal":[0,0,1],"radius":2}"#);
        assert_eq!(kink_parameters(&circle).unwrap(), Vec::<f64>::new());
        // A whole box is not ONE edge.
        let cube = replayed(r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#);
        assert_eq!(kink_parameters(&cube), Err(ERROR_INVALID_ARGUMENT));
        let mut none = [0.0f64; 0];
        let count = unsafe {
            narwhal_geometry_core_kink_parameters_v1(
                corner.as_ptr(),
                corner.len(),
                none.as_mut_ptr(),
                0,
            )
        };
        assert_eq!(count, 2);
    }

    #[test]
    fn schema1_volume_format_and_threads() {
        let cone = replayed(r#"{"kind":"cone","radius":2,"height":3}"#);
        let v = schema1_volume(&cone).unwrap();
        assert!((v - std::f64::consts::PI * 4.0).abs() < 1e-9, "{v}");
        assert!(schema1_volume(b"not a brep").is_err());
        assert_eq!(narwhal_geometry_core_binary_format_v1(), 4);
        // OCCT refuses Init while another test's parallel work holds the shared default pool
        // (ERROR_UNEXPECTED_FAILURE); a worker bounds it at startup, before any such work.
        let bound = |threads: u32| {
            for _ in 0..500 {
                let status = narwhal_geometry_core_validation_threads_v1(threads);
                if status != ERROR_UNEXPECTED_FAILURE {
                    return status;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            ERROR_UNEXPECTED_FAILURE
        };
        assert_eq!(bound(2), 2);
        assert_eq!(bound(3), 3);
        assert_eq!(bound(0), 3, "0 reads the pool without changing it");
        assert_eq!(bound(2), 2);
        assert_eq!(bound(0), 2);
        assert_eq!(
            narwhal_geometry_core_validation_threads_v1(u32::MAX),
            ERROR_INVALID_ARGUMENT
        );
    }

    #[test]
    fn part_info_reads_types_points_and_midpoints() {
        let cone = replayed(r#"{"kind":"cone","radius":2,"height":3}"#);
        // Faces: GeomAbs_Cone (2) and GeomAbs_Plane (0).
        let mut types: Vec<f64> = (1..=2)
            .map(|f| part_info(&cone, 1, f).unwrap()[0])
            .collect();
        types.sort_by(f64::total_cmp);
        assert_eq!(types, vec![0.0, 2.0]);
        // Edges: the base circle, the seam line and the degenerated apex (which OCCT also
        // reads as a zero-radius circle, so the base circle is the non-degenerated one).
        let edges: Vec<[f64; 5]> = (1..=3).map(|e| part_info(&cone, 2, e).unwrap()).collect();
        assert_eq!(edges.iter().filter(|e| e[1] == 1.0).count(), 1, "{edges:?}");
        let circle = edges
            .iter()
            .find(|e| e[0] == 1.0 && e[1] == 0.0)
            .expect("a GeomAbs_Circle edge");
        // The base circle's parameter midpoint is at angle pi on the radius-2 circle.
        assert!(
            (circle[2] + 2.0).abs() < 1e-12 && circle[3].abs() < 1e-12,
            "{circle:?}"
        );
        let points: Vec<[f64; 5]> = (1..=2).map(|v| part_info(&cone, 3, v).unwrap()).collect();
        assert!(points
            .iter()
            .any(|p| (p[4] - 3.0).abs() < 1e-12 && p[2].abs() < 1e-12));
        assert_eq!(
            part_info(&cone, 2, 4).unwrap_err(),
            (ERROR_INVALID_ARGUMENT, 3)
        );
        assert_eq!(part_info(&cone, 2, 0).unwrap_err().1, 3);
    }

    #[test]
    fn subshapes_traverse_solids_and_compound_children_in_order() {
        let cube = replayed(r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#);
        let cylinder = replayed(r#"{"kind":"cylinder","radius":1,"height":2}"#);
        let packed = pack_subshapes(&[cylinder.clone(), cube.clone()]);
        let n = unsafe {
            crate::exact_conversion::narwhal_geometry_core_compound_v1(
                packed.as_ptr(),
                packed.len(),
                ptr::null_mut(),
                0,
            )
        };
        assert!(n > 0, "{n}");
        let mut group = vec![0u8; n as usize];
        let wrote = unsafe {
            crate::exact_conversion::narwhal_geometry_core_compound_v1(
                packed.as_ptr(),
                packed.len(),
                group.as_mut_ptr(),
                group.len(),
            )
        };
        assert_eq!(wrote, n);
        // Children and solids come back in order: the cylinder (3 faces), then the box (6).
        for kind in [4, 5] {
            let faces: Vec<usize> = subshapes(&group, kind)
                .unwrap()
                .iter()
                .map(|part| subshapes(part, 1).unwrap().len())
                .collect();
            assert_eq!(faces, vec![3, 6], "kind {kind}");
        }
        // A group of a face and a solid: two children, one solid.
        let face = subshapes(&cylinder, 1).unwrap().remove(0);
        let mixed_packed = pack_subshapes(&[face, cube.clone()]);
        let mut mixed = vec![0u8; 1 << 16];
        let m = unsafe {
            crate::exact_conversion::narwhal_geometry_core_compound_v1(
                mixed_packed.as_ptr(),
                mixed_packed.len(),
                mixed.as_mut_ptr(),
                mixed.len(),
            )
        };
        assert!(m > 0, "{m}");
        mixed.truncate(m as usize);
        let faces_of = |kind| -> Vec<usize> {
            subshapes(&mixed, kind)
                .unwrap()
                .iter()
                .map(|part| subshapes(part, 1).unwrap().len())
                .collect()
        };
        assert_eq!(faces_of(5), vec![1, 6]);
        assert_eq!(faces_of(4), vec![6]);
        // A lone solid is one solid, but not a group compound.
        assert_eq!(subshapes(&cube, 4).unwrap().len(), 1);
        assert_eq!(subshapes(&cube, 5).unwrap_err().code, ERROR_POLICY_REFUSED);
        assert_eq!(
            subshapes(&cube, 7).unwrap_err().code,
            ERROR_INVALID_ARGUMENT
        );
    }

    #[test]
    fn subshapes_and_incidence_follow_the_unique_maps() {
        let cylinder = replayed(r#"{"kind":"cylinder","radius":1,"height":2}"#);
        let counts: Vec<usize> = (1..=3)
            .map(|k| subshapes(&cylinder, k).unwrap().len())
            .collect();
        assert_eq!(
            counts,
            vec![3, 3, 2],
            "faces, edges (2 circles + seam), vertices"
        );
        // Each face blob is a FACE whose own faces are just itself.
        for blob in subshapes(&cylinder, 1).unwrap() {
            assert_eq!(subshapes(&blob, 1).unwrap().len(), 1);
        }
        let packed = pack_subshapes(&subshapes(&cylinder, 3).unwrap());
        // Two vertex blobs: the first length prefix leaves room for the second.
        assert!(u64::from_le_bytes(packed[..8].try_into().unwrap()) as usize + 8 < packed.len());
        // The lateral face holds all 3 edges (the seam once) and both vertices; a cap holds one
        // circle and one vertex. A circle lies on the wall and one cap.
        let lateral = (1..=3)
            .find(|&f| incidence(&cylinder, 1, f, 2).unwrap().len() == 3)
            .expect("a face with three edges");
        assert_eq!(incidence(&cylinder, 1, lateral, 3).unwrap().len(), 2);
        let seam = (1..=3)
            .find(|&e| incidence(&cylinder, 2, e, 1).unwrap() == vec![lateral])
            .expect("the seam lies on the wall only");
        for e in (1..=3).filter(|&e| e != seam) {
            let faces = incidence(&cylinder, 2, e, 1).unwrap();
            assert_eq!(faces.len(), 2, "{faces:?}");
            assert!(faces.windows(2).all(|w| w[0] < w[1]));
            assert_eq!(incidence(&cylinder, 2, e, 3).unwrap().len(), 1);
        }
        assert_eq!(incidence(&cylinder, 3, 1, 3).unwrap(), vec![1]);
        let err = incidence(&cylinder, 1, 4, 2).unwrap_err();
        assert_eq!(err.detail, "face 4 is out of range; this shape has 3 faces");
        assert!(incidence(&cylinder, 0, 1, 2).is_err());
        assert!(subshapes(b"not a brep", 1).is_err());
    }

    #[test]
    fn planar_normalized_types_label_by_type_and_recognise_flat_bsplines() {
        let drilled = replayed(
            r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":40,"dy":30,"dz":10},
            "b":{"kind":"cylinder","radius":6,"height":25,
                 "xform":[1,0,0,20, 0,1,0,15, 0,0,1,-5, 0,0,0,1]}}"#,
        );
        let labels: serde_json::Value =
            serde_json::from_slice(&planar_normalized_types(&drilled, 1e-7).unwrap()).unwrap();
        assert_eq!(
            labels,
            serde_json::json!({"PLANE": 6, "GeomAbs_SurfaceType.GeomAbs_Cylinder": 1})
        );
        // A flat square converted to NURBS is a B-spline face; recognition calls it a plane.
        let square = replayed(
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline",
            "points":[[0,0,0],[4,0,0],[4,3,0],[0,3,0],[0,0,0]]}]]}"#,
        );
        let mut nurbs = vec![0u8; 0];
        let need = unsafe {
            crate::exact_conversion::narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                square.as_ptr(),
                square.len(),
                ptr::null_mut(),
                0,
            )
        };
        assert!(need > 0, "{need}");
        nurbs.resize(need as usize, 0);
        let wrote = unsafe {
            crate::exact_conversion::narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                square.as_ptr(),
                square.len(),
                nurbs.as_mut_ptr(),
                nurbs.len(),
            )
        };
        assert_eq!(wrote, need);
        let flat: serde_json::Value =
            serde_json::from_slice(&planar_normalized_types(&nurbs, 1e-7).unwrap()).unwrap();
        assert_eq!(flat, serde_json::json!({"PLANE": 1}));
        assert!(planar_normalized_types(&nurbs, -1.0).is_err());
    }

    #[test]
    fn face_uv_reads_bounds_periods_and_projects_points() {
        // An open cylindrical surface: a quarter arc of radius 2 extruded 3 along z.
        let wall = replayed(
            r#"{"kind":"extrusion","profile":{"ctype":"arc","center":[0,0,0],"normal":[0,0,1],
            "xaxis":[1,0,0],"radius":2,"start":0,"end":1.5707963267948966},"dir":[0,0,3],
            "solid":false}"#,
        );
        let half_pi = std::f64::consts::FRAC_PI_2;
        let probe = [[0.0, 2.0, 1.0], [2.0f64.sqrt(), 2.0f64.sqrt(), 2.5]];
        let uv = face_uv(&wall, &probe, 1e-7).unwrap();
        assert_eq!(uv.len(), 10);
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(close(uv[0], 0.0) && close(uv[1], half_pi), "{uv:?}");
        assert!(close(uv[3] - uv[2], 3.0), "{uv:?}");
        assert!(
            close(uv[4], 2.0 * std::f64::consts::PI) && uv[5] == 0.0,
            "U periodic only: {uv:?}"
        );
        assert!(close(uv[6], half_pi), "(0,2,z) is at angle pi/2: {uv:?}");
        assert!(
            close(uv[8], half_pi / 2.0) && close((uv[9] - uv[7]).abs(), 1.5),
            "{uv:?}"
        );
        // The same wall moved 10 along x: the projection must use the LOCATED surface.
        let moved = replayed(
            r#"{"kind":"extrusion","profile":{"ctype":"arc","center":[0,0,0],"normal":[0,0,1],
            "xaxis":[1,0,0],"radius":2,"start":0,"end":1.5707963267948966},"dir":[0,0,3],
            "solid":false,"xform":[1,0,0,10, 0,1,0,0, 0,0,1,0, 0,0,0,1]}"#,
        );
        let shifted = probe.map(|p| [p[0] + 10.0, p[1], p[2]]);
        let uv_moved = face_uv(&moved, &shifted, 1e-7).unwrap();
        assert!(
            uv.iter().zip(&uv_moved).all(|(a, b)| close(*a, *b)),
            "{uv:?} vs {uv_moved:?}"
        );
        assert!(face_uv(&wall, &probe, 0.0).is_err());
        assert!(face_uv(b"not a brep", &[], 1e-7).is_err());
    }

    #[test]
    fn face_plane_gives_the_outward_normal_of_left_handed_planes() {
        let square = |xform: &str| {
            replayed(&format!(
                r#"{{"kind":"planar_face","loops":[[{{"ctype":"polyline",
                "points":[[0,0,0],[4,0,0],[4,3,0],[0,3,0],[0,0,0]]}}]]{xform}}}"#
            ))
        };
        let plain = face_plane(&square("")).unwrap().unwrap();
        assert_eq!(
            plain,
            [2.0, 1.5, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
        );
        // Mirrored in x the plane is left-handed: its Direction() is not x cross y, and the
        // normal must still be x cross y (MEASURED from the retired Python).
        let mirrored = square(r#","xform":[-1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]"#);
        let m = face_plane(&mirrored).unwrap().unwrap();
        assert_eq!(&m[..3], &[-2.0, 1.5, 0.0]);
        assert_eq!(&m[9..], &[0.0, 0.0, -1.0]);
        let cylinder = replayed(r#"{"kind":"cylinder","radius":1,"height":2}"#);
        assert!(face_plane(&cylinder).is_err(), "a solid is not one face");
        assert!(face_plane(b"not a brep").is_err());
    }

    #[test]
    fn face_loops_walk_closed_loops_with_their_holes() {
        let drilled = r#"{"kind":"boolean","op":"DIFFERENCE",
            "a":{"kind":"box","dx":40,"dy":30,"dz":10},
            "b":{"kind":"cylinder","radius":6,"height":25,
                 "xform":[1,0,0,20, 0,1,0,15, 0,0,1,-5, 0,0,0,1]}}"#;
        let shape = replayed(drilled);
        for nurbs_only in [false, true] {
            let loops = face_loops(&shape, nurbs_only).unwrap();
            let loops = loops.as_array().unwrap();
            // 7 faces (6 planes, 1 cylinder): the top and bottom faces each carry a hole.
            assert_eq!(loops.len(), 9, "nurbs_only={nurbs_only}");
            let mut kinds = std::collections::BTreeSet::new();
            for walk in loops {
                let walk = walk.as_array().unwrap();
                for (i, curve) in walk.iter().enumerate() {
                    kinds.insert(curve["ctype"].as_str().unwrap().to_string());
                    let end = ends(curve).1;
                    let next = ends(&walk[(i + 1) % walk.len()]).0;
                    let gap = (0..3).map(|k| (end[k] - next[k]).abs()).fold(0.0, f64::max);
                    assert!(
                        gap < 1e-9,
                        "a loop must join end to start (gap {gap}, nurbs_only={nurbs_only})"
                    );
                }
            }
            let expected: &[&str] = if nurbs_only {
                &["nurbs"]
            } else {
                &["arc", "line"]
            };
            assert_eq!(
                kinds.iter().map(String::as_str).collect::<Vec<_>>(),
                expected
            );
        }
        // A notch cut into the side, walked reversed on one of each arc's faces. The off-centre,
        // turned cutter gives 240-degree arcs starting on their x axis, so an arc whose angles or
        // normal are not flipped together no longer meets its neighbours.
        let notched = replayed(
            r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":40,"dy":30,"dz":10},
            "b":{"kind":"cylinder","radius":6,"height":25,
                 "xform":[0.8660254037844387,-0.5,0,3, 0.5,0.8660254037844387,0,15, 0,0,1,-5, 0,0,0,1]}}"#,
        );
        let loops = face_loops(&notched, false).unwrap();
        let mut partial = 0;
        for walk in loops.as_array().unwrap() {
            let walk = walk.as_array().unwrap();
            for (i, curve) in walk.iter().enumerate() {
                if curve["ctype"] == "arc" {
                    let sweep = curve["end"].as_f64().unwrap() - curve["start"].as_f64().unwrap();
                    partial += usize::from(sweep < 6.0);
                }
                let end = ends(curve).1;
                let next = ends(&walk[(i + 1) % walk.len()]).0;
                let gap = (0..3).map(|k| (end[k] - next[k]).abs()).fold(0.0, f64::max);
                assert!(
                    gap < 1e-9,
                    "a notched loop must join end to start (gap {gap})"
                );
            }
        }
        assert!(
            partial >= 4,
            "the notch has partial arcs on its top, bottom and wall ({partial})"
        );
        assert!(face_loops(b"not a brep", false).is_err());
    }

    #[test]
    fn subobjects_follow_the_unique_maps_and_skip_degenerated_edges() {
        // A cone to a point: 2 faces (side, base); 3 edges, the first the degenerated apex.
        let cone = replayed(r#"{"kind":"cone","radius":4,"height":6}"#);
        let parts = subobject_topology(&cone, 0.02, 0.3).expect("parts");
        let facts = {
            let mut f = [0u64; 15];
            let s = unsafe {
                crate::exact_conversion::narwhal_geometry_core_shape_facts_v1(
                    cone.as_ptr(),
                    cone.len(),
                    f.as_mut_ptr(),
                )
            };
            assert_eq!(s, 0);
            f
        };
        assert_eq!(parts.faces.len() as u64, facts[3]);
        assert!(parts.faces.iter().all(|t| !t.is_empty()));
        // Edge ids are positions in the edge map; the degenerated apex is absent, the ids of
        // the rest do not shift.
        let ids: Vec<usize> = parts.edges.iter().map(|e| e.0).collect();
        assert_eq!(ids, vec![2, 3], "edge 1 is the degenerated apex");
        // The base circle is sampled densely enough to follow the curve exactly.
        let rim = parts
            .edges
            .iter()
            .find(|(_, pts)| pts.len() > 8)
            .expect("a sampled circle");
        for p in &rim.1 {
            assert!(((p[0] * p[0] + p[1] * p[1]).sqrt() - 4.0).abs() < 1e-9 && p[2].abs() < 1e-9);
        }
        // The deflection drives the sampling when the angle is loose: 0.002 on r = 4 needs
        // ~100 points around the circle.
        let fine = subobject_topology(&cone, 0.002, 3.0).unwrap();
        let most = fine.edges.iter().map(|e| e.1.len()).max().unwrap();
        assert!(most > 50, "{most} points: the deflection is not applied");
        // Outward triangles: about a point outside, the signed volume ~ pi r^2 h / 3.
        let mesh = DisplayMesh {
            vertices: parts.faces.iter().flatten().flatten().copied().collect(),
            triangles: (0..parts.faces.iter().map(Vec::len).sum::<usize>())
                .map(|t| [3 * t, 3 * t + 1, 3 * t + 2])
                .collect(),
            edges: Vec::new(),
        };
        let exact = std::f64::consts::PI * 16.0 * 6.0 / 3.0;
        let v = signed_volume(&mesh, [-9.0, 3.0, -2.0]);
        assert!((v - exact).abs() < 0.01 * exact, "{v} vs {exact}");
        // Vertices: the apex and the base seam vertex.
        assert_eq!(parts.vertices.len(), 2);
        assert!(parts.vertices.iter().any(|p| (p[2] - 6.0).abs() < 1e-9));
    }

    #[test]
    fn planar_polyhedron_walks_outward_loops_and_refuses_curves_by_name() {
        let cube = replayed(r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#);
        let p = planar_polyhedron(&cube).expect("a box is a polyhedron");
        assert_eq!((p.vertices.len(), p.edges.len(), p.faces.len()), (8, 12, 6));
        // Every outer loop's Newell normal points away from the centre (1, 1.5, 2).
        for loops in &p.faces {
            assert_eq!(loops.len(), 1);
            let l = &loops[0];
            let (mut n, mut c) = ([0.0f64; 3], [0.0f64; 3]);
            for (k, &a) in l.iter().enumerate() {
                let (p0, p1) = (p.vertices[a - 1], p.vertices[l[(k + 1) % l.len()] - 1]);
                n[0] += (p0[1] - p1[1]) * (p0[2] + p1[2]);
                n[1] += (p0[2] - p1[2]) * (p0[0] + p1[0]);
                n[2] += (p0[0] - p1[0]) * (p0[1] + p1[1]);
                for i in 0..3 {
                    c[i] += p0[i] / l.len() as f64;
                }
            }
            let out = [c[0] - 1.0, c[1] - 1.5, c[2] - 2.0];
            assert!(
                n[0] * out[0] + n[1] * out[1] + n[2] * out[2] > 0.0,
                "{l:?} winds inward"
            );
        }
        // Edge ends are the edge's own vertices.
        for &[a, b] in &p.edges {
            let (pa, pb) = (p.vertices[a - 1], p.vertices[b - 1]);
            let moved = (0..3).filter(|&i| (pa[i] - pb[i]).abs() > 1e-12).count();
            assert_eq!(moved, 1, "a box edge runs along one axis");
        }
        // A plate with a square hole: the top and bottom faces carry an inner loop.
        let plate = replayed(
            r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":10,"dy":10,"dz":4},"b":{"kind":"box","dx":4,"dy":4,"dz":6,"xform":[1,0,0,3, 0,1,0,3, 0,0,1,-1, 0,0,0,1]}}"#,
        );
        let holed = planar_polyhedron(&plate).expect("a holed plate is a polyhedron");
        assert_eq!(holed.faces.iter().filter(|f| f.len() == 2).count(), 2);
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        let err = planar_polyhedron(&cylinder).unwrap_err();
        assert!(err.detail.contains("is CURVED"), "{}", err.detail);
        assert!(err.detail.starts_with("edge "), "{}", err.detail);
        let face = replayed(
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[4,0,0],[4,3,0],[0,0,0]]}]]}"#,
        );
        assert_eq!(
            planar_polyhedron(&face).unwrap_err().detail,
            "the object is not one closed solid"
        );
    }

    #[test]
    fn ruled_wall_is_zipped_into_rungs_between_its_rows() {
        // A unit-square wall ruled in v (d = 1): rows at v = 0 and v = 1 plus one interior
        // node that OCCT fanned to. The strip drops the interior node and alternates rows.
        let uv = [
            [0.0, 0.0],
            [0.5, 0.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [1.0, 1.0],
            [0.5, 0.5],
        ];
        let nodes: Vec<[f64; 3]> = uv.iter().map(|p| [p[0], 0.0, p[1]]).collect();
        let occt = [[1, 2, 6], [2, 3, 6], [3, 5, 6], [5, 4, 6], [4, 1, 6]];
        let zipped = ruled_strip(1, &uv, &nodes, &occt).expect("a two-row wall");
        assert_eq!(zipped, vec![[1, 2, 4], [2, 3, 4], [4, 3, 5]]);
        // Same side as OCCT's triangles.
        let (o, z) = (normal_sum(&occt, &nodes), normal_sum(&zipped, &nodes));
        assert!(o[1] * z[1] > 0.0);
        // A trimmed wall (one row has a single node) keeps OCCT's triangles.
        let trimmed = [[0.0, 0.0], [1.0, 0.0], [0.5, 1.0]];
        let tn: Vec<[f64; 3]> = trimmed.iter().map(|p| [p[0], 0.0, p[1]]).collect();
        assert!(ruled_strip(1, &trimmed, &tn, &[[1, 2, 3]]).is_none());
        // Rows spanning different profile ranges keep OCCT's triangles.
        let skew = [[0.0, 0.0], [1.0, 0.0], [0.2, 1.0], [1.0, 1.0]];
        let sn: Vec<[f64; 3]> = skew.iter().map(|p| [p[0], 0.0, p[1]]).collect();
        assert!(ruled_strip(1, &skew, &sn, &[[1, 2, 4], [1, 4, 3]]).is_none());
    }

    #[test]
    fn document_codecs_are_frozen_and_a_bad_request_is_refused() {
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        let c1 = display_mesh(&cylinder, 123.0, 9.0, false, 1).unwrap();
        let live = display_mesh(&cylinder, 0.02, 0.3, false, 0).unwrap();
        assert_eq!(
            c1, live,
            "codec 1 is the 0.02 / 0.3 mesher whatever is passed"
        );
        let big = replayed(r#"{"kind":"cylinder","radius":300,"height":5}"#);
        let b1 = display_mesh(&big, 0.0, 0.0, false, 1).unwrap();
        let b3 = display_mesh(&big, 0.0, 0.0, false, 3).unwrap();
        assert!(
            b3.vertices.len() < b1.vertices.len(),
            "codec 3 meshes at 0.08"
        );
        assert_eq!(
            display_mesh(&cylinder, 0.02, 0.3, false, 5)
                .unwrap_err()
                .code,
            ERROR_INVALID_ARGUMENT
        );
        let mut detail = [0u8; 64];
        let n = unsafe {
            narwhal_geometry_core_display_mesh_v1(
                cylinder.as_ptr(),
                cylinder.len(),
                0.02,
                0.3,
                1,
                0,
                ptr::null_mut(),
                0,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        assert!(n > DISPLAY_MESH_HEADER as i64);
        let mut out = vec![0f64; n as usize];
        let again = unsafe {
            narwhal_geometry_core_display_mesh_v1(
                cylinder.as_ptr(),
                cylinder.len(),
                0.02,
                0.3,
                1,
                0,
                out.as_mut_ptr(),
                out.len(),
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        assert_eq!(again, n);
        let full = display_mesh(&cylinder, 0.02, 0.3, true, 0).unwrap();
        assert_eq!(out, flatten(&full));
    }
}
