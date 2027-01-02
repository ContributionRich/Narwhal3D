// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact OCCT solids (masters and recipes) and their DISPLAY data.
//!
//! The solid's geometry is the exact source: a geometry_core recipe tree (JSON) or an OCCT
//! BinTools master blob. `native/host_scene` replays/decodes it in OCCT and tessellates
//! trimmed faces (holes included), unique edges and trimmed isocurves for the current
//! view scale. Those meshes and polylines only draw, pick and depth-test; they are never
//! saved, measured or used as the solid (the exact-geometry rule).
//!
//! Built without the `exact` feature (no OCCT), every solid refuses by name instead of
//! drawing something else.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::document::{Document, Geometry};

pub type P3 = [f64; 3];

/// The exact source of a solid.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// A geometry_core recipe tree (`{"kind": ..., "xform": [16]}`), replayed exactly.
    Recipe(String),
    /// An OCCT BinTools master.
    Master(Vec<u8>),
}

/// OURS: on-screen display deflection, in pixels.
pub const TOLERANCE_PX: f64 = 0.75;
/// OURS (the reference application's default surface isocurve density shows one interior iso per span on
/// simple surfaces): interior isocurves per UV direction.
pub const ISOS_PER_DIRECTION: u32 = 1;
/// Re-tessellate when the view scale moves by more than this factor.
pub const RETESS_FACTOR: f64 = 1.5;

/// One face's display triangles (world space).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FaceMesh {
    /// OCCT `GeomAbs_SurfaceType` (PLANE=0, CYLINDER=1, ...).
    pub surface_type: u32,
    pub vertices: Vec<P3>,
    pub triangles: Vec<[u32; 3]>,
}

/// Display data of one solid at one view scale.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Display {
    pub faces: Vec<FaceMesh>,
    pub edges: Vec<Vec<P3>>,
    /// Each drawn edge's `TopExp::MapShapes` index (degenerate edges are not drawn).
    pub edge_ids: Vec<u32>,
    /// Per edge: OCCT says it is a periodic surface's seam (drawn by no display mode).
    pub edge_seams: Vec<bool>,
    pub isos: Vec<Vec<P3>>,
    /// Topological vertices in `TopExp::MapShapes` order.
    pub vertices: Vec<P3>,
}

/// Tessellates one solid for display at `units_per_pixel` (a conservative lower bound
/// over the solid's visible extent).
pub fn tessellate(id: &str, source: &Source, units_per_pixel: f64) -> Result<Display, String> {
    tessellate_with(id, source, None, units_per_pixel)
}

/// The exact bytes of `source`: `built` when its master is at hand (the document's
/// [`Document::masters`]), else a recipe is replayed.
fn bytes_of<'a>(source: &'a Source, built: Option<&'a [u8]>) -> Result<Cow<'a, [u8]>, String> {
    match (source, built) {
        (Source::Master(b), _) => Ok(Cow::Borrowed(b)),
        (Source::Recipe(_), Some(b)) => Ok(Cow::Borrowed(b)),
        (Source::Recipe(json), None) => replay(json).map(Cow::Owned),
    }
}

/// The master `doc` holds for `source`, if it is a recipe with one.
fn built_in(doc: &Document, source: &Source) -> Option<Arc<[u8]>> {
    match source {
        Source::Recipe(json) => doc.masters.get(json).cloned(),
        Source::Master(_) => None,
    }
}

#[cfg(feature = "exact")]
fn tessellate_with(
    id: &str,
    source: &Source,
    built: Option<&[u8]>,
    units_per_pixel: f64,
) -> Result<Display, String> {
    use narwhal_host_scene::{Master, Scene, View};
    count_tessellation();
    let bytes = bytes_of(source, built)?;
    let begun = Instant::now();
    let master = Master::from_bytes(id, &bytes).map_err(|e| e.0)?;
    let mut scene = Scene::load(vec![master]).map_err(|e| e.0)?;
    let objects = scene
        .tess(
            View {
                min_world_units_per_pixel: units_per_pixel,
            },
            TOLERANCE_PX,
            ISOS_PER_DIRECTION,
        )
        .map_err(|e| e.0)?;
    let o = objects.first().ok_or("OCCT returned no display")?;
    let display = Display {
        faces: o
            .faces
            .iter()
            .map(|f| FaceMesh {
                surface_type: f.surface_type,
                vertices: f.vertices.clone(),
                triangles: f.triangles.clone(),
            })
            .collect(),
        edges: o.boundary_wires().map(|e| e.points.clone()).collect(),
        edge_ids: o.boundary_wires().map(|e| e.topology_index).collect(),
        edge_seams: o.boundary_wires().map(|e| e.seam).collect(),
        isos: o.isos.iter().map(|e| e.points.clone()).collect(),
        vertices: o.vertices.clone(),
    };
    count_work(|w| {
        w.meshes += 1;
        w.meshing += begun.elapsed();
    });
    Ok(display)
}

/// Replays a recipe tree to its exact OCCT BinTools bytes (no triangulation). A tree that
/// geometry_core builds only under supervision runs in the supervised worker.
#[cfg(feature = "exact")]
pub fn replay(json: &str) -> Result<Vec<u8>, String> {
    let begun = Instant::now();
    let built = if crate::supervised::needs_supervision(json) {
        count_measure();
        crate::supervised::replay(json)
    } else {
        replay_flags(json, 0)
    };
    count_work(|w| {
        w.replays += 1;
        w.replaying += begun.elapsed();
    });
    built
}

/// [`replay`] in this process with geometry_core replay `flags` (the worker passes
/// `REPLAY_FLAG_SUPERVISED`; nothing else may).
#[cfg(feature = "exact")]
pub fn replay_flags(json: &str, flags: u32) -> Result<Vec<u8>, String> {
    count_measure();
    extern "C" {
        fn narwhal_geometry_core_recipe_replay_v1(
            input: *const u8,
            len: usize,
            flags: u32,
            output: *mut u8,
            capacity: usize,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
    }
    let mut detail = [0u8; 2048];
    let mut call = |out: *mut u8, cap: usize| unsafe {
        narwhal_geometry_core_recipe_replay_v1(
            json.as_ptr(),
            json.len(),
            flags,
            out,
            cap,
            detail.as_mut_ptr(),
            detail.len(),
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 || n > 256 * 1024 * 1024 {
        let why = String::from_utf8_lossy(&detail);
        return Err(format!(
            "the recipe does not replay: {}",
            why.trim_end_matches('\0')
        ));
    }
    let mut bytes = vec![0; n as usize];
    if call(bytes.as_mut_ptr(), bytes.len()) != n {
        return Err("the recipe replay changed size".into());
    }
    Ok(bytes)
}

/// geometry_core's `bevel_edge_targets`: for `{"a": operand, "edges": [ids]}`, the
/// `edge_targets` signatures and `edge_endpoints` (start first) a variable fillet needs.
#[cfg(feature = "exact")]
pub fn bevel_edge_targets(query: &str) -> Result<serde_json::Value, String> {
    count_measure();
    extern "C" {
        fn narwhal_geometry_core_bevel_edge_targets_v1(
            input: *const u8,
            len: usize,
            output: *mut u8,
            capacity: usize,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
    }
    let mut detail = [0u8; 2048];
    let mut call = |out: *mut u8, cap: usize| unsafe {
        narwhal_geometry_core_bevel_edge_targets_v1(
            query.as_ptr(),
            query.len(),
            out,
            cap,
            detail.as_mut_ptr(),
            detail.len(),
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 || n > 64 * 1024 * 1024 {
        let why = String::from_utf8_lossy(&detail);
        return Err(why.trim_end_matches('\0').to_string());
    }
    let mut bytes = vec![0; n as usize];
    if call(bytes.as_mut_ptr(), bytes.len()) != n {
        return Err("the edge-target query changed size".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

/// One face's boundary (geometry_core `face_edge_descriptors_v2`): the solid's edge count
/// and `(edge id, EDGE_FLAG_* flags)` per boundary edge of the 1-based `face`, tangent up
/// to `angle` radians. `None` when the solid has no such face.
#[cfg(feature = "exact")]
pub fn face_edges(source: &Source, face: u32, angle: f64) -> Result<FaceEdges, String> {
    let bytes = match source {
        Source::Recipe(json) => replay(json)?,
        Source::Master(b) => b.clone(),
    };
    extern "C" {
        fn narwhal_geometry_core_face_edge_descriptors_v2(
            data: *const u8,
            length: usize,
            face_index: u32,
            angle_radians: f64,
            out: *mut i64,
            capacity: usize,
        ) -> i64;
    }
    let call = |out: *mut i64, cap: usize| unsafe {
        narwhal_geometry_core_face_edge_descriptors_v2(
            bytes.as_ptr(),
            bytes.len(),
            face,
            angle,
            out,
            cap,
        )
    };
    let rows = call(std::ptr::null_mut(), 0);
    if !(0..=1_000_000).contains(&rows) {
        return Err(format!("the face's edges could not be read ({rows})"));
    }
    if rows == 0 {
        return Ok(None);
    }
    let mut out = vec![0i64; 2 + 2 * rows as usize];
    if call(out.as_mut_ptr(), out.len()) != rows {
        return Err("the face's edges changed size".into());
    }
    let pairs = out[2..].chunks(2).map(|p| (p[0] as u32, p[1] as u32));
    Ok(Some((out[1] as u32, pairs.collect())))
}

/// [`face_edges`]' answer.
pub type FaceEdges = Option<(u32, Vec<(u32, u32)>)>;

#[cfg(not(feature = "exact"))]
pub fn face_edges(_: &Source, _: u32, _: f64) -> Result<FaceEdges, String> {
    Err("exact OCCT solids need a native host built with the `exact` feature".into())
}

/// Every unique edge of a solid as its EXACT NURBS curve (geometry_core
/// `edge_curves_v1` on the replayed BinTools shape), in openNURBS conventions
/// (homogeneous CVs, `order + count - 2` knots). What object snaps use on solids.
#[cfg(feature = "exact")]
pub fn edge_curves(source: &Source) -> Result<Vec<crate::document::NurbsCurve>, String> {
    let bytes = match source {
        Source::Recipe(json) => replay(json)?,
        Source::Master(b) => b.clone(),
    };
    edge_curves_of(&bytes)
}

/// [`edge_curves`] of exact BinTools bytes.
#[cfg(feature = "exact")]
pub fn edge_curves_of(bytes: &[u8]) -> Result<Vec<crate::document::NurbsCurve>, String> {
    count_tessellation();
    extern "C" {
        fn narwhal_geometry_core_edge_curves_v1(
            data: *const u8,
            length: usize,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }
    let call = |out: *mut u8, cap: usize| unsafe {
        narwhal_geometry_core_edge_curves_v1(bytes.as_ptr(), bytes.len(), out, cap)
    };
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        return Err(format!("the solid's edges cannot be read ({n})"));
    }
    let mut out = vec![0u8; n as usize];
    if call(out.as_mut_ptr(), out.len()) != n {
        return Err("the edge query changed size".into());
    }
    Ok(edge_curves_indexed_of(&out)?
        .into_iter()
        .map(|(_, c)| c)
        .collect())
}

/// ExtractWireframe's isocurves of a solid: on every non-planar face, the
/// [`ISOS_PER_DIRECTION`] isocurves per direction the display draws, as the surface's own
/// EXACT isocurves clipped to the face (geometry_core `wireframe_isocurves_v1`).
#[cfg(feature = "exact")]
pub fn wireframe_isocurves(source: &Source) -> Result<Vec<crate::document::NurbsCurve>, String> {
    let bytes = brep_bytes(source)?;
    count_tessellation();
    extern "C" {
        fn narwhal_geometry_core_wireframe_isocurves_v1(
            data: *const u8,
            length: usize,
            count: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }
    let call = |out: *mut u8, cap: usize| unsafe {
        narwhal_geometry_core_wireframe_isocurves_v1(
            bytes.as_ptr(),
            bytes.len(),
            ISOS_PER_DIRECTION,
            out,
            cap,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        return Err(format!("the solid's isocurves cannot be read ({n})"));
    }
    let mut out = vec![0u8; n as usize];
    if call(out.as_mut_ptr(), out.len()) != n {
        return Err("the isocurve query changed size".into());
    }
    Ok(edge_curves_indexed_of(&out)?
        .into_iter()
        .map(|(_, c)| c)
        .collect())
}

#[cfg(not(feature = "exact"))]
pub fn wireframe_isocurves(_source: &Source) -> Result<Vec<crate::document::NurbsCurve>, String> {
    Err("exact OCCT solids need a native host built with the `exact` feature".into())
}

/// Every unique edge of a solid as `(edge id, exact curve)`: the id is the edge's 1-based
/// unique-map position, the same id [`face_edges`] reports (DupBorder's naked edges).
#[cfg(feature = "exact")]
pub fn edge_curves_indexed(
    source: &Source,
) -> Result<Vec<(u32, crate::document::NurbsCurve)>, String> {
    let bytes = brep_bytes(source)?;
    count_tessellation();
    extern "C" {
        fn narwhal_geometry_core_edge_curves_v1(
            data: *const u8,
            length: usize,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }
    let call = |out: *mut u8, cap: usize| unsafe {
        narwhal_geometry_core_edge_curves_v1(bytes.as_ptr(), bytes.len(), out, cap)
    };
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        return Err(format!("the solid's edges cannot be read ({n})"));
    }
    let mut out = vec![0u8; n as usize];
    if call(out.as_mut_ptr(), out.len()) != n {
        return Err("the edge query changed size".into());
    }
    edge_curves_indexed_of(&out)
}

/// The `edge_curves_v1` JSON records as `(index, curve)`.
#[cfg(feature = "exact")]
fn edge_curves_indexed_of(out: &[u8]) -> Result<Vec<(u32, crate::document::NurbsCurve)>, String> {
    let list: Vec<serde_json::Value> = serde_json::from_slice(out).map_err(|e| e.to_string())?;
    list.iter()
        .map(|e| {
            let f = |k: &str| -> Result<Vec<f64>, String> {
                e[k].as_array()
                    .ok_or(format!("edge without {k}"))?
                    .iter()
                    .map(|v| v.as_f64().ok_or_else(|| format!("bad {k}")))
                    .collect()
            };
            let degree = e["degree"].as_u64().ok_or("edge without degree")? as usize;
            let weights = f("weights")?;
            let poles = e["poles"].as_array().ok_or("edge without poles")?;
            let mut cvs = Vec::with_capacity(4 * poles.len());
            for (p, w) in poles.iter().zip(&weights) {
                for k in 0..3 {
                    cvs.push(p[k].as_f64().ok_or("bad pole")? * w);
                }
                cvs.push(*w);
            }
            let index = e["index"].as_u64().ok_or("edge without index")? as u32;
            Ok((
                index,
                crate::document::NurbsCurve {
                    order: degree + 1,
                    knots: f("knots")?,
                    rational: weights.iter().any(|w| (w - 1.0).abs() > 1e-15),
                    cvs,
                },
            ))
        })
        .collect()
}

#[cfg(not(feature = "exact"))]
pub fn edge_curves_indexed(
    _source: &Source,
) -> Result<Vec<(u32, crate::document::NurbsCurve)>, String> {
    Err("exact OCCT solids need a native host built with the `exact` feature".into())
}

/// DupBorder's naked edge ids of a solid: edges bounding exactly ONE face that are not a
/// seam or degenerate (a closed solid has none; an open cylinder's seam is not a border).
pub fn naked_edge_ids(source: &Source) -> Result<Vec<u32>, String> {
    let source = Source::Master(brep_bytes(source)?);
    let mut uses: HashMap<u32, (usize, bool)> = HashMap::new();
    let mut face = 1;
    while let Some((_, rows)) = face_edges(&source, face, 1e-10)? {
        let mut seen = std::collections::HashSet::new();
        for (id, flags) in rows {
            let e = uses.entry(id).or_insert((0, false));
            if seen.insert(id) {
                e.0 += 1;
            }
            e.1 |= flags & 1 != 0;
        }
        face += 1;
    }
    let mut ids: Vec<u32> = uses
        .into_iter()
        .filter(|&(_, (faces, seam))| faces == 1 && !seam)
        .map(|(id, _)| id)
        .collect();
    ids.sort_unstable();
    Ok(ids)
}

/// A solid's exact axis-aligned bounds from its OCCT shape (geometry_core
/// `tight_bbox_v1`: the true extremes of curved faces, not of a display mesh).
/// Measured bounds per exact source (a source is one object revision: any edit makes a
/// new one), so gumball and selection frames do not replay a recipe on every call.
/// Cleared when it passes [`BOUNDS_CACHE_LIMIT`] entries.
static BOUNDS: std::sync::Mutex<Option<HashMap<Source, (P3, P3)>>> = std::sync::Mutex::new(None);
/// OURS: entries before the bounds cache is cleared.
pub const BOUNDS_CACHE_LIMIT: usize = 512;
/// How many times bounds were measured in OCCT (tests: a cached call measures nothing).
pub static BOUNDS_MEASURED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A solid's exact bounds ([`measure_bounds`]), cached per source.
pub fn tight_bounds(source: &Source) -> Result<(P3, P3), String> {
    cached_bounds(source, || measure_bounds(source))
}

/// [`tight_bounds`]' cache: `measure` runs only for a source not seen yet.
fn cached_bounds(
    source: &Source,
    measure: impl FnOnce() -> Result<(P3, P3), String>,
) -> Result<(P3, P3), String> {
    let mut lock = BOUNDS.lock().unwrap_or_else(|e| e.into_inner());
    let map = lock.get_or_insert_with(HashMap::new);
    if let Some(b) = map.get(source) {
        return Ok(*b);
    }
    drop(lock);
    let b = measure()?;
    let mut lock = BOUNDS.lock().unwrap_or_else(|e| e.into_inner());
    let map = lock.get_or_insert_with(HashMap::new);
    if map.len() >= BOUNDS_CACHE_LIMIT {
        map.clear();
    }
    map.insert(source.clone(), b);
    Ok(b)
}

#[cfg(feature = "exact")]
fn measure_bounds(source: &Source) -> Result<(P3, P3), String> {
    let bytes = match source {
        Source::Recipe(json) => replay(json)?,
        Source::Master(b) => b.clone(),
    };
    bounds_of(&bytes)
}

/// The exact tight bounds of BinTools bytes ([`tight_bounds`] without its cache).
#[cfg(feature = "exact")]
fn bounds_of(bytes: &[u8]) -> Result<(P3, P3), String> {
    count_measure();
    BOUNDS_MEASURED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    extern "C" {
        fn narwhal_geometry_core_tight_bbox_v1(
            data: *const u8,
            length: usize,
            parallel: u32,
            out: *mut f64,
        ) -> i64;
    }
    let mut b = [0f64; 6];
    let status = unsafe {
        narwhal_geometry_core_tight_bbox_v1(bytes.as_ptr(), bytes.len(), 0, b.as_mut_ptr())
    };
    if status != 0 {
        return Err(format!("the solid's bounds cannot be measured ({status})"));
    }
    Ok(([b[0], b[1], b[2]], [b[3], b[4], b[5]]))
}

#[cfg(not(feature = "exact"))]
fn measure_bounds(_source: &Source) -> Result<(P3, P3), String> {
    Err("exact solids need the exact build".into())
}

#[cfg(not(feature = "exact"))]
fn bounds_of(_: &[u8]) -> Result<(P3, P3), String> {
    Err("exact solids need the exact build".into())
}

#[cfg(not(feature = "exact"))]
pub fn edge_curves_of(_: &[u8]) -> Result<Vec<crate::document::NurbsCurve>, String> {
    Err("exact solids need the exact build".into())
}

/// The BinTools bytes of a solid (a recipe replayed exactly).
#[cfg(feature = "exact")]
pub fn brep_bytes(source: &Source) -> Result<Vec<u8>, String> {
    match source {
        Source::Recipe(json) => replay(json),
        Source::Master(b) => Ok(b.clone()),
    }
}

/// Exact points and outward unit normals on every face of a solid at the `fu` x `fv`
/// grid of each face's UV bounds, untrimmed samples dropped (geometry_core
/// `face_normal_samples_v1`, Python `occt_backend.face_normal_samples`; Dir's arrows).
#[cfg(feature = "exact")]
pub fn face_normal_samples(
    source: &Source,
    fu: &[f64],
    fv: &[f64],
) -> Result<Vec<(P3, P3)>, String> {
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
    count_measure();
    let bytes = brep_bytes(source)?;
    let call = |out: *mut f64, cap: usize| unsafe {
        narwhal_geometry_core_face_normal_samples_v1(
            bytes.as_ptr(),
            bytes.len(),
            fu.as_ptr(),
            fu.len(),
            fv.as_ptr(),
            fv.len(),
            out,
            cap,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        return Err(format!("the solid's faces cannot be sampled ({n})"));
    }
    let mut out = vec![0f64; n as usize];
    if call(out.as_mut_ptr(), out.len()) != n {
        return Err("the face sample query changed size".into());
    }
    let faces = out[0] as usize;
    let rows: usize = out
        .get(1..1 + faces)
        .ok_or("bad face sample header")?
        .iter()
        .map(|c| *c as usize)
        .sum();
    let body = &out[1 + faces..];
    if body.len() != rows * 6 {
        return Err("bad face sample layout".into());
    }
    Ok(body
        .chunks_exact(6)
        .map(|c| ([c[0], c[1], c[2]], [c[3], c[4], c[5]]))
        .collect())
}

#[cfg(not(feature = "exact"))]
pub fn face_normal_samples(_: &Source, _: &[f64], _: &[f64]) -> Result<Vec<(P3, P3)>, String> {
    Err("exact solids need the exact build".into())
}

/// Exact outward unit normals at `points` on the faces of exact BinTools `bytes`: face `i`
/// takes the next `counts[i]` points (geometry_core `face_point_normals_v1`); (0, 0, 0)
/// where the surface has no normal.
#[cfg(feature = "exact")]
pub fn face_point_normals(bytes: &[u8], counts: &[u64], points: &[P3]) -> Result<Vec<P3>, String> {
    extern "C" {
        fn narwhal_geometry_core_face_point_normals_v1(
            data: *const u8,
            length: usize,
            counts: *const u64,
            nf: usize,
            points: *const f64,
            n: usize,
            out: *mut f64,
        ) -> i64;
    }
    count_measure();
    let mut out = vec![[0.0; 3]; points.len()];
    let status = unsafe {
        narwhal_geometry_core_face_point_normals_v1(
            bytes.as_ptr(),
            bytes.len(),
            counts.as_ptr(),
            counts.len(),
            points.as_ptr().cast(),
            points.len(),
            out.as_mut_ptr().cast(),
        )
    };
    if status != 0 {
        return Err(format!("native face normals refused ({status})"));
    }
    Ok(out)
}

#[cfg(not(feature = "exact"))]
pub fn face_point_normals(_: &[u8], _: &[u64], _: &[P3]) -> Result<Vec<P3>, String> {
    Err("exact solids need the exact build".into())
}

/// DraftAnglePoint (geometry_core `draft_angle_point_v1`): the point of the face of exact
/// BinTools `bytes` nearest `near` where the draft angle asin(outward normal . `pull`) is
/// `angle` degrees, solved on the exact surface; the point, and the face (0-based). Err: the
/// reason, in words.
#[cfg(feature = "exact")]
pub fn draft_angle_point(
    bytes: &[u8],
    near: P3,
    pull: P3,
    angle: f64,
) -> Result<(P3, usize), String> {
    extern "C" {
        fn narwhal_geometry_core_draft_angle_point_v1(
            data: *const u8,
            length: usize,
            near: *const f64,
            pull: *const f64,
            angle: f64,
            report: *mut f64,
        ) -> i64;
    }
    count_measure();
    let mut r = [0.0f64; 6];
    let status = unsafe {
        narwhal_geometry_core_draft_angle_point_v1(
            bytes.as_ptr(),
            bytes.len(),
            near.as_ptr(),
            pull.as_ptr(),
            angle,
            r.as_mut_ptr(),
        )
    };
    match (status, r[5] as u32) {
        (0, _) => Ok(([r[0], r[1], r[2]], r[3] as usize)),
        (-7, 1) => Err("it has no faces".into()),
        (-7, 3) => Err("the surface has no normal there".into()),
        (-7, _) => Err("the surface does not reach that draft angle near the pick".into()),
        (s, _) => Err(format!("the exact kernel refused ({s})")),
    }
}

#[cfg(not(feature = "exact"))]
pub fn draft_angle_point(_: &[u8], _: P3, _: P3, _: f64) -> Result<(P3, usize), String> {
    Err("exact solids need the exact build".into())
}

/// ThicknessAnalysis: the distance from each point on the boundary of the closed solid
/// `bytes` along its direction to where the ray next meets the boundary (geometry_core
/// `wall_thickness_v1`, exact faces); +inf where it meets nothing. Err: "not a closed solid"
/// or the kernel's refusal.
#[cfg(feature = "exact")]
pub fn wall_thickness(bytes: &[u8], rays: &[(P3, P3)]) -> Result<Vec<f64>, String> {
    extern "C" {
        fn narwhal_geometry_core_wall_thickness_v1(
            data: *const u8,
            length: usize,
            points: *const f64,
            directions: *const f64,
            count: usize,
            out: *mut f64,
            reason: *mut i32,
        ) -> i32;
    }
    count_measure();
    let points: Vec<P3> = rays.iter().map(|r| r.0).collect();
    let directions: Vec<P3> = rays.iter().map(|r| r.1).collect();
    let (mut out, mut reason) = (vec![f64::INFINITY; rays.len()], 0);
    let status = unsafe {
        narwhal_geometry_core_wall_thickness_v1(
            bytes.as_ptr(),
            bytes.len(),
            points.as_ptr().cast(),
            directions.as_ptr().cast(),
            rays.len(),
            out.as_mut_ptr(),
            &mut reason,
        )
    };
    match (status, reason) {
        (0, _) => Ok(out),
        (_, 1) => Err("not a closed solid".into()),
        _ => Err(format!("native wall thickness refused ({status})")),
    }
}

#[cfg(not(feature = "exact"))]
pub fn wall_thickness(_: &[u8], _: &[(P3, P3)]) -> Result<Vec<f64>, String> {
    Err("exact solids need the exact build".into())
}

/// One ray's hit on an exact face: its distance along the (unit) ray, the point, and the
/// face's unit normal there.
pub type RayHit = (f64, P3, P3);

/// Bounce: for each ray `(start, unit direction)` the nearest hit farther than `skip` on any
/// exact face of `bytes` (open surfaces too; geometry_core `ray_hits_v1`); `None` where it
/// meets nothing.
#[cfg(feature = "exact")]
pub fn ray_hits(bytes: &[u8], rays: &[(P3, P3)], skip: f64) -> Result<Vec<Option<RayHit>>, String> {
    extern "C" {
        fn narwhal_geometry_core_ray_hits_v1(
            data: *const u8,
            length: usize,
            points: *const f64,
            directions: *const f64,
            count: usize,
            skip: f64,
            out: *mut f64,
        ) -> i32;
    }
    count_measure();
    let points: Vec<P3> = rays.iter().map(|r| r.0).collect();
    let directions: Vec<P3> = rays.iter().map(|r| r.1).collect();
    let mut out = vec![0f64; 7 * rays.len()];
    let status = unsafe {
        narwhal_geometry_core_ray_hits_v1(
            bytes.as_ptr(),
            bytes.len(),
            points.as_ptr().cast(),
            directions.as_ptr().cast(),
            rays.len(),
            skip,
            out.as_mut_ptr(),
        )
    };
    if status != 0 {
        return Err(format!("the exact ray query was refused ({status})"));
    }
    Ok(out
        .chunks_exact(7)
        .map(|r| {
            r[0].is_finite()
                .then(|| (r[0], [r[1], r[2], r[3]], [r[4], r[5], r[6]]))
        })
        .collect())
}

#[cfg(not(feature = "exact"))]
pub fn ray_hits(_: &[u8], _: &[(P3, P3)], _: f64) -> Result<Vec<Option<RayHit>>, String> {
    Err("exact solids need the exact build".into())
}

/// The parameter box `[[u0, u1], [v0, v1]]` of every face of exact `bytes` (unique map
/// order; the face's own bounds, geometry_core `probe_face_facts_v1`).
#[cfg(feature = "exact")]
pub fn face_domains(bytes: &[u8]) -> Result<Vec<[[f64; 2]; 2]>, String> {
    extern "C" {
        fn narwhal_geometry_core_probe_face_facts_v1(
            data: *const u8,
            length: usize,
            out: *mut f64,
            capacity: usize,
        ) -> i64;
    }
    count_measure();
    let call = |out: *mut f64, cap: usize| unsafe {
        narwhal_geometry_core_probe_face_facts_v1(bytes.as_ptr(), bytes.len(), out, cap)
    };
    let n = call(std::ptr::null_mut(), 0);
    if n < 0 {
        return Err(format!("the faces cannot be read ({n})"));
    }
    let mut out = vec![0f64; n as usize];
    if n > 0 && call(out.as_mut_ptr(), out.len()) != n {
        return Err("the face query changed size".into());
    }
    Ok(out
        .chunks_exact(16)
        .map(|r| [[r[1], r[2]], [r[3], r[4]]])
        .collect())
}

#[cfg(not(feature = "exact"))]
pub fn face_domains(_: &[u8]) -> Result<Vec<[[f64; 2]; 2]>, String> {
    Err("exact solids need the exact build".into())
}

/// The point of face `index` (0-based, unique map order) of exact `bytes` at the absolute
/// parameters `(u, v)` (geometry_core `probe_face_eval_v1`, the exact surface).
#[cfg(feature = "exact")]
pub fn face_point(bytes: &[u8], index: usize, u: f64, v: f64) -> Result<P3, String> {
    extern "C" {
        fn narwhal_geometry_core_probe_face_eval_v1(
            data: *const u8,
            length: usize,
            index: u32,
            uv: *const f64,
            count: usize,
            out: *mut f64,
            capacity: usize,
        ) -> i64;
    }
    count_measure();
    let mut out = [0f64; 14];
    let uv = [u, v];
    let n = unsafe {
        narwhal_geometry_core_probe_face_eval_v1(
            bytes.as_ptr(),
            bytes.len(),
            index as u32 + 1,
            uv.as_ptr(),
            1,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    if n != 14 {
        return Err(format!("the surface cannot be evaluated there ({n})"));
    }
    Ok([out[0], out[1], out[2]])
}

#[cfg(not(feature = "exact"))]
pub fn face_point(_: &[u8], _: usize, _: f64, _: f64) -> Result<P3, String> {
    Err("exact solids need the exact build".into())
}

/// SphereTangentToThreeSurfaces: the centre of the sphere of `radius` tangent to the face
/// of each shape nearest its pick, and the three tangent points (geometry_core
/// `sphere_tangent_v1`). Err: why there is none.
#[cfg(feature = "exact")]
pub fn sphere_tangent(shapes: [&[u8]; 3], picks: [P3; 3], radius: f64) -> Result<[P3; 4], String> {
    extern "C" {
        fn narwhal_geometry_core_sphere_tangent_v1(
            shapes: *const u8,
            shapes_length: usize,
            lengths: *const usize,
            picks: *const f64,
            radius: f64,
            out: *mut f64,
            reason: *mut i32,
        ) -> i32;
    }
    count_measure();
    let lengths = shapes.map(<[u8]>::len);
    let data = shapes.concat();
    let (mut out, mut reason) = ([0.0f64; 12], 0);
    let status = unsafe {
        narwhal_geometry_core_sphere_tangent_v1(
            data.as_ptr(),
            data.len(),
            lengths.as_ptr(),
            picks.as_ptr().cast(),
            radius,
            out.as_mut_ptr(),
            &mut reason,
        )
    };
    if status == 0 {
        return Ok([0, 1, 2, 3].map(|k| [out[3 * k], out[3 * k + 1], out[3 * k + 2]]));
    }
    Err(match reason {
        2 => "the surfaces do not meet around such a sphere (parallel?)".into(),
        3 => "no sphere of that radius was found near the picks".into(),
        4 => "a tangent point lies off its surface's trimmed face".into(),
        5 => "no face near a pick".into(),
        _ => format!("the kernel refused ({status})"),
    })
}

#[cfg(not(feature = "exact"))]
pub fn sphere_tangent(_: [&[u8]; 3], _: [P3; 3], _: f64) -> Result<[P3; 4], String> {
    Err("exact solids need the exact build".into())
}

/// The face of a solid nearest `point`, read as Python `occt_backend.nearest_face_radius`
/// (geometry_core `nearest_face_v1` mode 0): the face's surface type code (the
/// `shape_facts` order: plane, cylinder, cone, sphere, torus, ...), the distance, the foot
/// ON the face, the analytic radius (`inf` for a plane, `None` where the face has no
/// single radius; a cone's is its section's through the foot) and, for a cylinder / cone /
/// sphere, the centre and (cylinder / cone) axis of the circle through the foot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceRadius {
    pub kind: u32,
    pub distance: f64,
    pub foot: P3,
    pub radius: Option<f64>,
    pub center: Option<P3>,
    pub axis: Option<P3>,
}

/// `_SUMMARY_FACE_TYPES` in Python's order.
pub const FACE_TYPES: [&str; 11] = [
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

#[cfg(feature = "exact")]
pub fn nearest_face_radius(source: &Source, point: P3) -> Result<Option<FaceRadius>, String> {
    extern "C" {
        fn narwhal_geometry_core_nearest_face_v1(
            data: *const u8,
            length: usize,
            mode: u32,
            point: *const f64,
            out: *mut f64,
        ) -> i64;
    }
    let bytes = brep_bytes(source)?;
    let mut r = [0f64; 13];
    let status = unsafe {
        narwhal_geometry_core_nearest_face_v1(
            bytes.as_ptr(),
            bytes.len(),
            0,
            point.as_ptr(),
            r.as_mut_ptr(),
        )
    };
    if status < 0 {
        return Err(format!("native nearest face refused ({status})"));
    }
    if status != 1 {
        return Ok(None);
    }
    let kind = r[0] as u32;
    let foot = [r[2], r[3], r[4]];
    let extras = r[12] as u32;
    let center = (extras != 0).then_some([r[6], r[7], r[8]]);
    let axis = (extras == 1).then_some([r[9], r[10], r[11]]);
    let radius = match (kind, center) {
        // CONE: the circular section through the foot (exact: the foot lies on the cone).
        (2, Some(c)) => Some(
            ((foot[0] - c[0]).powi(2) + (foot[1] - c[1]).powi(2) + (foot[2] - c[2]).powi(2)).sqrt(),
        ),
        (2, None) => None,
        _ if r[5].is_nan() => None,
        _ => Some(r[5]),
    };
    Ok(Some(FaceRadius {
        kind,
        distance: r[1],
        foot,
        radius,
        center,
        axis,
    }))
}

/// `occt_backend.nearest_face_frame`: on the face of exact BinTools `bytes` nearest
/// `point` (trim-aware BRepExtrema, geometry_core `nearest_face_v1` mode 1) the foot,
/// `du`, `dv` and the outward normal, or `None` when no face query completes.
#[cfg(feature = "exact")]
pub fn nearest_face_frame(bytes: &[u8], point: P3) -> Result<Option<[P3; 4]>, String> {
    face_frame(bytes, 1, point)
}

/// The same on the WHOLE surface of that nearest face, also outside its trims (mode 3; of
/// faces that share the nearest border, the one whose whole surface is nearest).
#[cfg(feature = "exact")]
pub fn nearest_surface_frame(bytes: &[u8], point: P3) -> Result<Option<[P3; 4]>, String> {
    face_frame(bytes, 3, point)
}

#[cfg(feature = "exact")]
fn face_frame(bytes: &[u8], mode: u32, point: P3) -> Result<Option<[P3; 4]>, String> {
    extern "C" {
        fn narwhal_geometry_core_nearest_face_v1(
            data: *const u8,
            length: usize,
            mode: u32,
            point: *const f64,
            out: *mut f64,
        ) -> i64;
    }
    let mut r = [0f64; 13];
    let status = unsafe {
        narwhal_geometry_core_nearest_face_v1(
            bytes.as_ptr(),
            bytes.len(),
            mode,
            point.as_ptr(),
            r.as_mut_ptr(),
        )
    };
    if status < 0 {
        return Err(format!("native nearest face refused ({status})"));
    }
    if status != 1 {
        return Ok(None);
    }
    let v = |i: usize| [r[i], r[i + 1], r[i + 2]];
    Ok(Some([v(0), v(3), v(6), v(9)]))
}

/// EvaluateUVPt on an exact shape: on the face of BinTools `bytes` nearest `point`
/// (geometry_core `nearest_face_v1` mode 4) the point at the foot's (u, v), that (u, v),
/// the face's underlying surface domain `[u0, u1, v0, v1]` and the distance, or `None`
/// when no face query completes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceUv {
    pub point: P3,
    pub uv: [f64; 2],
    pub domain: [f64; 4],
    pub distance: f64,
}

#[cfg(feature = "exact")]
pub fn nearest_face_uv(bytes: &[u8], point: P3) -> Result<Option<FaceUv>, String> {
    extern "C" {
        fn narwhal_geometry_core_nearest_face_v1(
            data: *const u8,
            length: usize,
            mode: u32,
            point: *const f64,
            out: *mut f64,
        ) -> i64;
    }
    let mut r = [0f64; 13];
    let status = unsafe {
        narwhal_geometry_core_nearest_face_v1(
            bytes.as_ptr(),
            bytes.len(),
            4,
            point.as_ptr(),
            r.as_mut_ptr(),
        )
    };
    if status < 0 {
        return Err(format!("native nearest face refused ({status})"));
    }
    if status != 1 {
        return Ok(None);
    }
    Ok(Some(FaceUv {
        point: [r[0], r[1], r[2]],
        uv: [r[3], r[4]],
        domain: [r[5], r[6], r[7], r[8]],
        distance: r[9],
    }))
}

#[cfg(not(feature = "exact"))]
pub fn nearest_face_uv(_: &[u8], _: P3) -> Result<Option<FaceUv>, String> {
    Err("exact solids need the exact build".into())
}

#[cfg(not(feature = "exact"))]
pub fn nearest_face_frame(_: &[u8], _: P3) -> Result<Option<[P3; 4]>, String> {
    Err("exact solids need the exact build".into())
}

#[cfg(not(feature = "exact"))]
pub fn nearest_surface_frame(_: &[u8], _: P3) -> Result<Option<[P3; 4]>, String> {
    Err("exact solids need the exact build".into())
}

#[cfg(not(feature = "exact"))]
pub fn nearest_face_radius(_: &Source, _: P3) -> Result<Option<FaceRadius>, String> {
    Err("exact solids need the exact build".into())
}

/// geometry_core component kinds (`COMPONENT_FACE` / `COMPONENT_EDGE`).
pub const COMPONENT_FACE: u32 = 1;
pub const COMPONENT_EDGE: u32 = 2;
pub const COMPONENT_VERTEX: u32 = 3;

/// Moves one face, edge or vertex (`index` 0-based, in `TopExp::MapShapes` order as displayed)
/// of a solid by `v` through geometry_core's exact topology-local reconstruction; the
/// result is an OCCT master (the recipe no longer describes it). Refusals by name.
#[cfg(feature = "exact")]
pub fn move_component(source: &Source, kind: u32, index: u32, v: P3) -> Result<Source, String> {
    extern "C" {
        fn narwhal_geometry_core_move_component_brep(
            input: *const u8,
            input_length: usize,
            component_kind: u32,
            component_index: u64,
            dx: f64,
            dy: f64,
            dz: f64,
            output: *mut u8,
            capacity: usize,
            certificate: *mut u64,
        ) -> i64;
    }
    let input = brep_bytes(source)?;
    // NarwhalLocalMoveCertificateV3: 248 bytes; status at 8, refusal reason at 12.
    let mut cert = [0u64; 31];
    let call = |out: *mut u8, cap: usize, cert: &mut [u64; 31]| unsafe {
        narwhal_geometry_core_move_component_brep(
            input.as_ptr(),
            input.len(),
            kind,
            u64::from(index) + 1,
            v[0],
            v[1],
            v[2],
            out,
            cap,
            cert.as_mut_ptr(),
        )
    };
    let why = |n: i64, cert: &[u64; 31]| -> String {
        let reason = (cert[1] >> 32) as u32;
        let what = match reason {
            1 => "the solid is not airtight",
            2 => "no such face or edge",
            3 => "the move would make it degenerate",
            4 => "its boundary is not supported by the exact local move",
            5 | 6 => "the move would change the solid's topology",
            7 | 8 => "the neighbouring surfaces cannot be rebuilt unambiguously",
            9 => "the result would not stay smooth",
            10 => "the result would leave the modelling tolerance",
            _ => "the exact local move failed",
        };
        format!("refused: {what} (code {n}, reason {reason})")
    };
    let n = call(std::ptr::null_mut(), 0, &mut cert);
    if n <= 0 || n > 256 * 1024 * 1024 {
        return Err(why(n, &cert));
    }
    let mut out = vec![0u8; n as usize];
    let m = call(out.as_mut_ptr(), out.len(), &mut cert);
    if m != n {
        return Err(why(m, &cert));
    }
    Ok(Source::Master(out))
}

#[cfg(not(feature = "exact"))]
pub fn move_component(_: &Source, _: u32, _: u32, _: P3) -> Result<Source, String> {
    Err("exact OCCT solids need a native host built with the `exact` feature".into())
}

#[cfg(not(feature = "exact"))]
pub fn edge_curves(_source: &Source) -> Result<Vec<crate::document::NurbsCurve>, String> {
    Err("exact OCCT solids need a native host built with the `exact` feature".into())
}

#[cfg(not(feature = "exact"))]
pub fn bevel_edge_targets(_query: &str) -> Result<serde_json::Value, String> {
    Err("exact OCCT solids need a native host built with the `exact` feature".into())
}

/// Whether `recipe` rebuilds exactly the master `bintools` (byte-identical replay).
/// Without the exact kernel nothing can be checked: false (the master wins).
pub fn rebuilds(recipe: &str, bintools: &[u8]) -> bool {
    replay(recipe).is_ok_and(|b| b == bintools)
}

#[cfg(not(feature = "exact"))]
pub fn replay_flags(_json: &str, _flags: u32) -> Result<Vec<u8>, String> {
    Err("exact OCCT solids need a native host built with the `exact` feature".into())
}

#[cfg(not(feature = "exact"))]
pub fn brep_bytes(_source: &Source) -> Result<Vec<u8>, String> {
    Err("exact solids need the exact build".into())
}

#[cfg(not(feature = "exact"))]
pub fn replay(_json: &str) -> Result<Vec<u8>, String> {
    Err("exact OCCT solids need a native host built with the `exact` feature".into())
}

#[cfg(not(feature = "exact"))]
fn tessellate_with(
    _id: &str,
    _source: &Source,
    _built: Option<&[u8]>,
    _units_per_pixel: f64,
) -> Result<Display, String> {
    Err("exact OCCT solids need a native host built with the `exact` feature".into())
}

thread_local! {
    static TESSELLATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static MEASURES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static BOOLEANS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static WORK: std::cell::Cell<Work> = const { std::cell::Cell::new(Work::NONE) };
}

/// What exact solids cost in the kernel (the `open_solids` benchmark and its tests).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Work {
    /// Recipes replayed ([`replay`]), and the time that took.
    pub replays: u64,
    pub replaying: Duration,
    /// Displays tessellated ([`tessellate`]) without the replay, and the time that took.
    pub meshes: u64,
    pub meshing: Duration,
    /// Time for edge curves, bounds and topology ([`solid_facts`]) without the replay.
    pub facts: Duration,
}

impl Work {
    const NONE: Work = Work {
        replays: 0,
        replaying: Duration::ZERO,
        meshes: 0,
        meshing: Duration::ZERO,
        facts: Duration::ZERO,
    };
}

#[cfg_attr(not(feature = "exact"), allow(dead_code))]
fn count_work(add: impl FnOnce(&mut Work)) {
    WORK.with(|c| {
        let mut w = c.get();
        add(&mut w);
        c.set(w);
    });
}

/// The [`Work`] done on THIS thread so far.
pub fn work_on_this_thread() -> Work {
    WORK.with(|c| c.get())
}

#[cfg_attr(not(feature = "exact"), allow(dead_code))]
fn count_tessellation() {
    TESSELLATIONS.with(|c| c.set(c.get() + 1));
}

#[cfg_attr(not(feature = "exact"), allow(dead_code))]
pub(crate) fn count_measure() {
    MEASURES.with(|c| c.set(c.get() + 1));
}

/// How many exact OCCT measurements of a solid (tight bounds, a master transformed in
/// OCCT, a topology inspection, a recipe replay) ran on THIS thread: the regression
/// check that a selection change measures nothing on the UI thread.
pub fn measures_on_this_thread() -> u64 {
    MEASURES.with(|c| c.get())
}

/// How many exact Booleans ([`boolean`]) were composed or run on THIS thread: the
/// regression check that a live session's Boolean runs on its worker.
pub fn booleans_on_this_thread() -> u64 {
    BOOLEANS.with(|c| c.get())
}

/// A solid's exact facts the UI reads on every selection change (OURS: kept with its
/// edge curves, made once per source wherever the edges are -- on the display worker in
/// a live session -- so selecting never measures on the UI thread). MEASURED kk: two
/// copies cost ~0.55 s of OCCT transforms + bounds per `sync` for the gumball box and
/// ~0.12 s of topology inspection for Properties.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    /// Exact edge curves (object snaps); empty when they could not be read.
    pub curves: Vec<crate::document::NurbsCurve>,
    /// [`tight_bounds`] in world coordinates.
    pub bounds: Option<(P3, P3)>,
    /// [`inspect_brep`] of the exact shape, or why it could not be inspected.
    pub topology: Result<Inspection, String>,
}

impl Facts {
    /// Nothing known (a member whose facts were dropped meanwhile).
    pub fn unknown() -> Facts {
        Facts {
            curves: Vec::new(),
            bounds: None,
            topology: Err("not measured".into()),
        }
    }
}

impl Default for Inspection {
    fn default() -> Self {
        Inspection {
            struct_size: std::mem::size_of::<Inspection>() as u32,
            abi_version: 1,
            valid: 0,
            airtight: 0,
            face_count: 0,
            edge_count: 0,
            vertex_count: 0,
            volume: 0.0,
            kinds: [0; 11],
        }
    }
}

/// Measures [`Facts`] (for the thread that keeps them: the display worker, or the UI
/// thread only where displays are made synchronously).
pub fn solid_facts(source: &Source) -> Facts {
    solid_facts_with(source, None)
}

/// [`solid_facts`] from the bytes `built` when the master of `source` is at hand.
fn solid_facts_with(source: &Source, built: Option<&[u8]>) -> Facts {
    // One replay of a recipe serves all three (MEASURED kk union: ~0.7 s per replay).
    let bytes = match bytes_of(source, built) {
        Ok(b) => b,
        Err(e) => {
            return Facts {
                curves: Vec::new(),
                bounds: tight_bounds(source).ok(),
                topology: Err(e),
            }
        }
    };
    let begun = Instant::now();
    let curves = edge_curves_of(&bytes).unwrap_or_default();
    let bounds = cached_bounds(source, || bounds_of(&bytes)).ok();
    let topology = inspect_brep(&bytes);
    count_work(|w| w.facts += begun.elapsed());
    Facts {
        curves,
        bounds,
        topology,
    }
}

/// geometry_core `inspect_brep` counts of one exact shape.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Inspection {
    struct_size: u32,
    abi_version: u32,
    pub valid: u32,
    pub airtight: u32,
    pub face_count: u64,
    pub edge_count: u64,
    pub vertex_count: u64,
    pub volume: f64,
    /// Faces per surface type: plane, cylinder, cone, sphere, torus, bezier, bspline,
    /// revolution, extrusion, offset, other.
    pub kinds: [u64; 11],
}

#[cfg(feature = "exact")]
extern "C" {
    fn narwhal_geometry_core_inspect_brep(p: *const u8, n: usize, out: *mut Inspection) -> i32;
}

/// OCCT topology inspection of BinTools bytes.
#[cfg(feature = "exact")]
pub fn inspect_brep(bytes: &[u8]) -> Result<Inspection, String> {
    count_measure();
    let mut i = Inspection::default();
    let status = unsafe { narwhal_geometry_core_inspect_brep(bytes.as_ptr(), bytes.len(), &mut i) };
    if status != 0 {
        return Err(format!("Shell: BRep inspection failed ({status})"));
    }
    Ok(i)
}

#[cfg(not(feature = "exact"))]
pub fn inspect_brep(_: &[u8]) -> Result<Inspection, String> {
    Err("exact solids need the exact build".into())
}

/// How many exact OCCT display tessellations / edge-curve reads ran on THIS thread (the
/// regression check that a committed Library drop tessellates on its worker, not the UI).
pub fn tessellations_on_this_thread() -> u64 {
    TESSELLATIONS.with(|c| c.get())
}

/// Display data a WORKER tessellated ahead for solids about to enter the document, at one
/// cache scale ([`Cache::target_units_per_pixel`]); [`Cache::prefill`] hands it to the
/// next [`Cache::update`], which uses an entry only for the identical source at that exact
/// scale (anything else tessellates as before). Display only: the sources are untouched.
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    units_per_pixel: f64,
    solids: Vec<(Source, Shown, Arc<Facts>)>,
    members: Vec<(Source, Shown, Arc<Facts>)>,
}

impl Prepared {
    /// Tessellates every exact solid of `doc` (objects and block-instance members) at
    /// `units_per_pixel`, exactly as [`Cache::update`] would. For a worker thread.
    pub fn build(doc: &Document, units_per_pixel: f64) -> Prepared {
        let mut p = Prepared {
            units_per_pixel,
            ..Default::default()
        };
        for o in &doc.objects {
            match &o.geometry {
                Geometry::Solid(source) => {
                    let built = built_in(doc, source);
                    let built = built.as_deref();
                    let edges = Arc::new(solid_facts_with(source, built));
                    let d = tessellate_with(&o.id_string(), source, built, units_per_pixel);
                    let d = d.map(Arc::new);
                    p.solids.push((source.clone(), d, edges));
                }
                Geometry::Instance(parts) => {
                    for (g, _) in parts {
                        let Geometry::Solid(source) = g else { continue };
                        let edges = Arc::new(solid_facts(source));
                        let id = format!("{}-member", o.id_string());
                        let d = tessellate(&id, source, units_per_pixel).map(Arc::new);
                        p.members.push((source.clone(), d, edges));
                    }
                }
                _ => {}
            }
        }
        p
    }
}

/// A solid's display, or why it could not be displayed.
type Shown = Result<Arc<Display>, String>;

/// What a background display job is for: a document object, or a block-instance member
/// solid (keyed by its exact source, as [`Cache`] keys members).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Object([u8; 16]),
    Member(Source),
}

struct Job {
    key: Key,
    name: String,
    source: Source,
    /// The master of `source`, when the document holds it.
    built: Option<Arc<[u8]>>,
    units_per_pixel: f64,
    generation: u64,
    edges: bool,
}

struct Done {
    key: Key,
    source: Source,
    units_per_pixel: f64,
    generation: u64,
    display: Shown,
    edges: Option<Arc<Facts>>,
}

static NEXT_JOB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A display-tessellation thread for [`Cache::update_in`]: the event loop never
/// tessellates an exact solid itself (an edit's result, an Undo, a view rescale); it keeps
/// drawing the previous display until [`Cache::poll`] swaps the prepared one in. Runs the
/// same [`tessellate`] / [`edge_curves`] at the same scale, so the result is bit-equal to
/// the synchronous path. Display only: exact sources are untouched.
pub struct Worker {
    send: std::sync::mpsc::Sender<Job>,
    done: std::sync::mpsc::Receiver<Done>,
    /// The live job generation per key: a superseded job is skipped unrun.
    wanted: Arc<std::sync::Mutex<HashMap<Key, u64>>>,
}

impl Worker {
    pub fn spawn() -> Result<Worker, String> {
        let (send, jobs) = std::sync::mpsc::channel::<Job>();
        let (finished, done) = std::sync::mpsc::channel();
        let wanted: Arc<std::sync::Mutex<HashMap<Key, u64>>> = Default::default();
        let live = wanted.clone();
        std::thread::Builder::new()
            .name("exact-display".into())
            .spawn(move || {
                while let Ok(job) = jobs.recv() {
                    let current = live.lock().ok().and_then(|w| w.get(&job.key).copied());
                    if current != Some(job.generation) {
                        continue;
                    }
                    let built = job.built.as_deref();
                    let edges = job
                        .edges
                        .then(|| Arc::new(solid_facts_with(&job.source, built)));
                    let display =
                        tessellate_with(&job.name, &job.source, built, job.units_per_pixel)
                            .map(Arc::new);
                    let d = Done {
                        key: job.key,
                        source: job.source,
                        units_per_pixel: job.units_per_pixel,
                        generation: job.generation,
                        display,
                        edges,
                    };
                    if finished.send(d).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| format!("could not start the display worker: {e}"))?;
        Ok(Worker { send, done, wanted })
    }
}

fn union(a: (P3, P3), b: (P3, P3)) -> (P3, P3) {
    (
        [0, 1, 2].map(|i| a.0[i].min(b.0[i])),
        [0, 1, 2].map(|i| a.1[i].max(b.1[i])),
    )
}

/// Display data per solid object, keyed by object id, for one view scale.
#[derive(Clone, Debug, Default)]
pub struct Cache {
    units_per_pixel: f64,
    /// Per object: the source and scale (`f64` bits) its display was made from.
    map: HashMap<[u8; 16], (Source, Shown, u64)>,
    /// Exact edge curves per solid (for object snaps); kept across view-scale changes.
    edges: HashMap<[u8; 16], (Source, Arc<Facts>)>,
    /// Exact solids that are block-instance members (already carried by the instance
    /// placement), keyed by their exact source: display, exact edge curves, scale bits.
    members: HashMap<Source, (Shown, Arc<Facts>, u64)>,
    /// Worker-tessellated displays for the next update ([`Cache::prefill`]).
    prepared: Option<Prepared>,
    /// Background jobs in flight: the source, scale bits and generation each will fill.
    pending: HashMap<Key, (Source, u64, u64)>,
    /// Facts read before the first display ([`Cache::measure`]), for the next update.
    measured: HashMap<Source, Arc<Facts>>,
}

impl Cache {
    /// The scale the cached displays were made at.
    pub fn units_per_pixel(&self) -> f64 {
        self.units_per_pixel
    }

    /// The scale [`Cache::update`] at `units_per_pixel` tessellates new solids at: the
    /// cache's own scale unless that call rescales.
    pub fn target_units_per_pixel(&self, units_per_pixel: f64) -> f64 {
        let ratio = units_per_pixel / self.units_per_pixel;
        if (1.0 / RETESS_FACTOR..=RETESS_FACTOR).contains(&ratio) {
            self.units_per_pixel
        } else {
            units_per_pixel
        }
    }

    /// The bounds of everything `doc` draws, from the stored geometry and without a display
    /// mesh: what the scale of its exact solids depends on. `None` when it holds no exact
    /// solid, whose display alone needs them. The facts read here serve the next
    /// [`Cache::update`], so a recipe is not replayed again.
    pub fn measure(&mut self, doc: &Document) -> Option<(P3, P3)> {
        fn solids<'a>(g: &'a Geometry, out: &mut Vec<&'a Source>) {
            match g {
                Geometry::Solid(s) => out.push(s),
                Geometry::Instance(parts) => parts.iter().for_each(|(p, _)| solids(p, out)),
                _ => {}
            }
        }
        let mut sources = Vec::new();
        doc.objects
            .iter()
            .for_each(|o| solids(&o.geometry, &mut sources));
        if sources.is_empty() {
            return None;
        }
        for s in sources {
            if !self.measured.contains_key(s) {
                let built = built_in(doc, s);
                let facts = Arc::new(solid_facts_with(s, built.as_deref()));
                self.measured.insert(s.clone(), facts);
            }
        }
        doc.objects
            .iter()
            .filter_map(|o| self.measured_bounds(&o.geometry))
            .reduce(union)
    }

    fn measured_bounds(&self, g: &Geometry) -> Option<(P3, P3)> {
        match g {
            Geometry::Solid(s) => self.measured.get(s).and_then(|f| f.bounds),
            Geometry::Instance(parts) => parts
                .iter()
                .filter_map(|(p, _)| self.measured_bounds(p))
                .reduce(union),
            _ => crate::geom::bounds(g),
        }
    }

    /// The facts of `source`: those [`Cache::measure`] read, else read now.
    fn facts_of(&self, source: &Source, built: Option<&[u8]>) -> Arc<Facts> {
        self.measured
            .get(source)
            .cloned()
            .unwrap_or_else(|| Arc::new(solid_facts_with(source, built)))
    }

    /// Hands worker-tessellated displays to the next [`Cache::update`] (one use).
    pub fn prefill(&mut self, p: Prepared) {
        self.prepared = Some(p);
    }

    fn take_prepared(&mut self, member: bool, source: &Source) -> Option<(Shown, Arc<Facts>)> {
        let p = self.prepared.as_mut()?;
        if p.units_per_pixel.to_bits() != self.units_per_pixel.to_bits() {
            return None;
        }
        let list = if member {
            &mut p.members
        } else {
            &mut p.solids
        };
        let k = list.iter().position(|(s, _, _)| s == source)?;
        let (_, d, e) = list.swap_remove(k);
        Some((d, e))
    }

    /// The exact [`Facts`] of object `id` while they were made from `source` (`None`:
    /// not made yet, or made for another source -- a display still being prepared).
    pub fn facts(&self, id: &[u8; 16], source: &Source) -> Option<&Facts> {
        self.edges
            .get(id)
            .filter(|(s, _)| s == source)
            .map(|(_, f)| f.as_ref())
    }

    /// RefreshShade / ClearAllMeshes (#1529, #1530): drops the displays (and exact edge
    /// facts) of these objects, so the next update tessellates them again from their exact
    /// source. The number of objects that had a display.
    pub fn forget(&mut self, ids: &[[u8; 16]]) -> usize {
        let mut n = 0;
        for id in ids {
            n += usize::from(self.map.remove(id).is_some());
            self.edges.remove(id);
        }
        n
    }

    /// A solid's exact edge curves (empty when they could not be read).
    pub fn edges(&self, id: &[u8; 16]) -> &[crate::document::NurbsCurve] {
        self.edges.get(id).map_or(&[], |(_, e)| e.curves.as_slice())
    }

    /// An instance member solid's exact edge curves (empty when unknown).
    pub fn member_edges(&self, source: &Source) -> &[crate::document::NurbsCurve] {
        self.members
            .get(source)
            .map_or(&[], |(_, e, _)| e.curves.as_slice())
    }

    /// An instance member solid's display.
    pub fn member(&self, source: &Source) -> Option<&Display> {
        self.members
            .get(source)
            .and_then(|(d, _, _)| d.as_ref().ok().map(|d| d.as_ref()))
    }

    /// [`Cache::get`], shared (a display snapshot for the display worker).
    pub fn get_shared(&self, id: &[u8; 16]) -> Option<Arc<Display>> {
        self.map
            .get(id)
            .and_then(|(_, d, _)| d.as_ref().ok().cloned())
    }

    /// [`Cache::member`], shared.
    pub fn member_shared(&self, source: &Source) -> Option<Arc<Display>> {
        self.members
            .get(source)
            .and_then(|(d, _, _)| d.as_ref().ok().cloned())
    }

    pub fn get(&self, id: &[u8; 16]) -> Option<&Display> {
        self.map
            .get(id)
            .and_then(|(_, d, _)| d.as_ref().ok().map(|d| d.as_ref()))
    }

    /// Refusals (object id string, reason) for solids that could not be displayed.
    pub fn errors(&self, doc: &Document) -> Vec<(String, String)> {
        doc.objects
            .iter()
            .filter_map(|o| match self.map.get(&o.id) {
                Some((_, Err(e), _)) => Some((o.id_string(), e.clone())),
                _ => None,
            })
            .collect()
    }

    /// Carries object `id`'s display and facts from `from` to `to`, a copy of it moved by
    /// the pure translation `v` (OURS): the display is a VIEWPORT mesh only, so moving its
    /// points is the moved solid's display at the same scale; the exact source `to` is
    /// untouched. Edge curves move with their control points, the tight bounds by `v`;
    /// topology and volume are unchanged. MEASURED 200 solids: re-tessellating every moved
    /// solid after a Gumball move landed as ~10 display swaps, each a full re-upload and
    /// silhouette rebuild, frames up to 34 ms. False (nothing carried) when `from` is not
    /// what the cache holds for `id`.
    pub fn carry_translated(&mut self, id: [u8; 16], from: &Source, to: &Source, v: P3) -> bool {
        let Some((s, Ok(d), bits)) = self.map.get(&id) else {
            return false;
        };
        if s != from {
            return false;
        }
        let shift = |p: &P3| [p[0] + v[0], p[1] + v[1], p[2] + v[2]];
        let shift_all = |ps: &[P3]| ps.iter().map(shift).collect::<Vec<P3>>();
        let moved = Display {
            faces: d
                .faces
                .iter()
                .map(|f| FaceMesh {
                    surface_type: f.surface_type,
                    vertices: shift_all(&f.vertices),
                    triangles: f.triangles.clone(),
                })
                .collect(),
            edges: d.edges.iter().map(|e| shift_all(e)).collect(),
            edge_ids: d.edge_ids.clone(),
            edge_seams: d.edge_seams.clone(),
            isos: d.isos.iter().map(|e| shift_all(e)).collect(),
            vertices: shift_all(&d.vertices),
        };
        let bits = *bits;
        if let Some((s, f)) = self.edges.get(&id) {
            if s == from {
                let curves = f
                    .curves
                    .iter()
                    .map(|c| {
                        let mut c = c.clone();
                        for cv in c.cvs.chunks_exact_mut(4) {
                            let w = cv[3];
                            for k in 0..3 {
                                cv[k] += v[k] * w;
                            }
                        }
                        c
                    })
                    .collect();
                let facts = Facts {
                    curves,
                    bounds: f.bounds.map(|(a, b)| (shift(&a), shift(&b))),
                    topology: f.topology.clone(),
                };
                self.edges.insert(id, (to.clone(), Arc::new(facts)));
            }
        }
        self.map.insert(id, (to.clone(), Ok(Arc::new(moved)), bits));
        true
    }

    /// Background displays still being prepared ([`Cache::update_in`]).
    pub fn busy(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Brings the cache up to date with the document at `units_per_pixel`; true when any
    /// display changed. Every solid re-tessellates when the scale moved by more than
    /// [`RETESS_FACTOR`]; otherwise only new or edited solids do.
    pub fn update(&mut self, doc: &Document, units_per_pixel: f64) -> bool {
        self.update_in(doc, units_per_pixel, None)
    }

    fn submit(
        &mut self,
        w: &Worker,
        key: Key,
        name: String,
        (source, built): (&Source, Option<Arc<[u8]>>),
        edges: bool,
    ) {
        let bits = self.units_per_pixel.to_bits();
        if matches!(self.pending.get(&key), Some((s, b, _)) if s == source && *b == bits) {
            return;
        }
        let generation = NEXT_JOB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut live) = w.wanted.lock() {
            live.insert(key.clone(), generation);
        }
        self.pending
            .insert(key.clone(), (source.clone(), bits, generation));
        let _ = w.send.send(Job {
            key,
            name,
            source: source.clone(),
            built,
            units_per_pixel: self.units_per_pixel,
            generation,
            edges,
        });
    }

    fn cancel(&mut self, w: Option<&Worker>, key: &Key) {
        if let Some((_, _, g)) = self.pending.remove(key) {
            if let Some(Ok(mut live)) = w.map(|w| w.wanted.lock()) {
                if live.get(key) == Some(&g) {
                    live.remove(key);
                }
            }
        }
    }

    /// [`Cache::update`], with `worker` doing every tessellation off this thread: a solid
    /// keeps its previous display (none, if new) until [`Cache::poll`] takes the prepared
    /// one; a rescale re-tessellates progressively while the old displays still draw.
    pub fn update_in(
        &mut self,
        doc: &Document,
        units_per_pixel: f64,
        worker: Option<&Worker>,
    ) -> bool {
        let ratio = units_per_pixel / self.units_per_pixel;
        let rescale = !(1.0 / RETESS_FACTOR..=RETESS_FACTOR).contains(&ratio);
        if rescale {
            self.units_per_pixel = units_per_pixel;
        }
        let bits = self.units_per_pixel.to_bits();
        let mut changed = false;
        let mut live = Vec::new();
        let mut live_members = std::collections::HashSet::new();
        for o in &doc.objects {
            if let Geometry::Instance(parts) = &o.geometry {
                for (g, _) in parts {
                    let Geometry::Solid(source) = g else { continue };
                    if !live_members.insert(source.clone()) {
                        continue;
                    }
                    let key = Key::Member(source.clone());
                    if matches!(self.members.get(source), Some((_, _, b)) if *b == bits) {
                        self.cancel(worker, &key);
                        continue;
                    }
                    if let Some((display, edges)) = self.take_prepared(true, source) {
                        self.cancel(worker, &key);
                        let edges = match self.members.get(source) {
                            Some((_, e, _)) => e.clone(),
                            None => edges,
                        };
                        self.members.insert(source.clone(), (display, edges, bits));
                        changed = true;
                        continue;
                    }
                    let id = format!("{}-member", o.id_string());
                    if let Some(w) = worker {
                        let edges = !self.members.contains_key(source);
                        self.submit(w, key, id, (source, None), edges);
                        continue;
                    }
                    let edges = match self.members.get(source) {
                        Some((_, e, _)) => e.clone(),
                        None => self.facts_of(source, None),
                    };
                    crate::tess::count_built(&o.id);
                    let display = tessellate(&id, source, self.units_per_pixel).map(Arc::new);
                    self.members.insert(source.clone(), (display, edges, bits));
                    changed = true;
                }
            }
            let Geometry::Solid(source) = &o.geometry else {
                continue;
            };
            live.push(o.id);
            let key = Key::Object(o.id);
            let fresh = matches!(self.map.get(&o.id), Some((s, _, b)) if s == source && *b == bits);
            if fresh {
                self.cancel(worker, &key);
                continue;
            }
            if let Some((display, edges)) = self.take_prepared(false, source) {
                self.cancel(worker, &key);
                if !matches!(self.edges.get(&o.id), Some((s, _)) if s == source) {
                    self.edges.insert(o.id, (source.clone(), edges));
                }
                self.map.insert(o.id, (source.clone(), display, bits));
                changed = true;
                continue;
            }
            let stale_edges = !matches!(self.edges.get(&o.id), Some((s, _)) if s == source);
            if let Some(w) = worker {
                let solid = (source, built_in(doc, source));
                self.submit(w, key, o.id_string(), solid, stale_edges);
                continue;
            }
            let built = built_in(doc, source);
            let built = built.as_deref();
            if stale_edges {
                let facts = self.facts_of(source, built);
                self.edges.insert(o.id, (source.clone(), facts));
            }
            crate::tess::count_built(&o.id);
            let display = tessellate_with(&o.id_string(), source, built, self.units_per_pixel);
            let display = display.map(Arc::new);
            self.map.insert(o.id, (source.clone(), display, bits));
            changed = true;
        }
        self.prepared = None;
        self.measured.clear();
        let before = self.map.len();
        self.map.retain(|id, _| live.contains(id));
        self.edges.retain(|id, _| live.contains(id));
        let members = self.members.len();
        self.members.retain(|s, _| live_members.contains(s));
        let dead: Vec<Key> = self
            .pending
            .keys()
            .filter(|k| match k {
                Key::Object(id) => !live.contains(id),
                Key::Member(s) => !live_members.contains(s),
            })
            .cloned()
            .collect();
        for k in dead {
            self.cancel(worker, &k);
        }
        changed || self.map.len() != before || self.members.len() != members
    }

    /// Takes every display `worker` finished for a job still wanted (a superseded or
    /// cancelled one is dropped); true when any display changed. Never waits.
    pub fn poll(&mut self, worker: &Worker) -> bool {
        let mut changed = false;
        while let Ok(d) = worker.done.try_recv() {
            if !matches!(self.pending.get(&d.key), Some((_, _, g)) if *g == d.generation) {
                continue;
            }
            self.cancel(Some(worker), &d.key);
            let bits = d.units_per_pixel.to_bits();
            match d.key {
                Key::Object(id) => {
                    if let Some(e) = d.edges {
                        self.edges.insert(id, (d.source.clone(), e));
                    }
                    self.map.insert(id, (d.source, d.display, bits));
                }
                Key::Member(source) => {
                    let edges = d
                        .edges
                        .or_else(|| self.members.get(&source).map(|(_, e, _)| e.clone()))
                        .unwrap_or_else(|| Arc::new(Facts::unknown()));
                    self.members.insert(source, (d.display, edges, bits));
                }
            }
            changed = true;
        }
        changed
    }

    /// Waits (tests) until every pending background display arrived and was taken.
    pub fn wait(&mut self, worker: &Worker) -> bool {
        let mut changed = false;
        let start = std::time::Instant::now();
        while self.busy() && start.elapsed() < std::time::Duration::from_secs(120) {
            changed |= self.poll(worker);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        changed
    }
}

fn parse(json: &str) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    match serde_json::from_str(json) {
        Ok(serde_json::Value::Object(m)) => Ok(m),
        _ => Err("the recipe is not a JSON object".into()),
    }
}

/// Translates a solid exactly: a recipe's outer `xform` becomes `T(v) * xform` (only its
/// translation column changes); an OCCT master (no recipe) moves in OCCT
/// ([`transform_master`]).
pub fn translate(source: &Source, v: P3) -> Result<Source, String> {
    let json = match source {
        Source::Recipe(json) => json,
        Source::Master(bytes) => {
            let mut m = [0.0; 16];
            for k in 0..4 {
                m[5 * k] = 1.0;
            }
            for (k, d) in v.iter().enumerate() {
                m[4 * k + 3] = *d;
            }
            return transform_master(bytes, &m).map(Source::Master);
        }
    };
    let mut m = parse(json)?;
    let mut x: Vec<f64> = match m.get("xform") {
        None | Some(serde_json::Value::Null) => {
            vec![
                1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
            ]
        }
        Some(serde_json::Value::Array(a)) if a.len() == 16 => a
            .iter()
            .map(|v| v.as_f64().ok_or("the recipe xform is not numeric"))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("the recipe xform is malformed".into()),
    };
    // Row-major 4x4 with [0, 0, 0, 1] last: T(v) * M adds v * M[3][3] to the translation.
    for (k, &d) in v.iter().enumerate() {
        x[4 * k + 3] += d * x[15];
    }
    m.insert("xform".into(), serde_json::json!(x));
    Ok(Source::Recipe(serde_json::Value::Object(m).to_string()))
}

/// The solid under the row-major affine `t`: a recipe's `xform` becomes `t * xform`; an
/// OCCT master (no recipe) is transformed in OCCT ([`transform_master`]) -- no recipe is
/// invented for it.
pub fn transform(source: &Source, t: &[f64; 16]) -> Result<Source, String> {
    let json = match source {
        Source::Recipe(json) => json,
        Source::Master(bytes) => return transform_master(bytes, t).map(Source::Master),
    };
    let mut m = parse(json)?;
    let x: Vec<f64> = match m.get("xform") {
        None | Some(serde_json::Value::Null) => vec![
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ],
        Some(serde_json::Value::Array(a)) if a.len() == 16 => a
            .iter()
            .map(|v| v.as_f64().ok_or("the recipe xform is not numeric"))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("the recipe xform is malformed".into()),
    };
    let mut out = [0.0; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[4 * r + c] = (0..4).map(|k| t[4 * r + k] * x[4 * k + c]).sum();
        }
    }
    m.insert("xform".into(), serde_json::json!(out.to_vec()));
    Ok(Source::Recipe(serde_json::Value::Object(m).to_string()))
}

/// The exact Boolean of solids (`op`: UNION, DIFFERENCE or INTERSECTION), folded left to
/// right as geometry_core's boolean node composes. Recipe operands give a recipe tree.
/// With an OCCT master operand (no recipe) the same tree, the master as its exact BinTools
/// bytes (`native_master`), is replayed by OCCT NOW and the result is a master: the solid
/// had no recipe, so its result gets none either.
pub fn boolean(op: &str, operands: &[&Source]) -> Result<Source, String> {
    BOOLEANS.with(|c| c.set(c.get() + 1));
    let masters = operands.iter().any(|s| matches!(s, Source::Master(_)));
    let mut tree: Option<serde_json::Value> = None;
    for s in operands {
        let node = match s {
            Source::Recipe(json) => serde_json::Value::Object(parse(json)?),
            Source::Master(bytes) => {
                use base64::Engine as _;
                let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                serde_json::json!({"kind": "native_master", "data": data})
            }
        };
        tree = Some(match tree {
            None => node,
            Some(a) => serde_json::json!({"kind": "boolean", "op": op, "a": a, "b": node}),
        });
    }
    match tree {
        Some(t) if operands.len() >= 2 && masters => replay(&t.to_string()).map(Source::Master),
        Some(t) if operands.len() >= 2 => Ok(Source::Recipe(t.to_string())),
        _ => Err("a Boolean needs at least two solids".into()),
    }
}

/// An OCCT master moved by the row-major affine `m` in OCCT (geometry_core
/// `transform_brep_v1`: a similarity through gp_Trsf, a non-uniform scale or shear through
/// gp_GTrsf to exact B-spline faces), as BinTools at the document's default format.
#[cfg(feature = "exact")]
pub fn transform_master(bytes: &[u8], m: &[f64; 16]) -> Result<Vec<u8>, String> {
    count_measure();
    extern "C" {
        fn narwhal_geometry_core_transform_brep_v1(
            input: *const u8,
            length: usize,
            matrix: *const f64,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }
    let format = narwhal_host_document::DEFAULT_BINTOOLS_FORMAT;
    let call = |out: *mut u8, cap: usize| unsafe {
        narwhal_geometry_core_transform_brep_v1(
            bytes.as_ptr(),
            bytes.len(),
            m.as_ptr(),
            format,
            out,
            cap,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        return Err(match n {
            -1 => "the transform is singular or not affine".to_string(),
            _ => format!("OCCT could not transform the solid ({n})"),
        });
    }
    let mut out = vec![0u8; n as usize];
    if call(out.as_mut_ptr(), out.len()) != n {
        return Err("the transformed solid changed size".into());
    }
    Ok(out)
}

#[cfg(not(feature = "exact"))]
pub fn transform_master(_: &[u8], _: &[f64; 16]) -> Result<Vec<u8>, String> {
    Err("transforming OCCT master solids needs a native host built with the `exact` feature".into())
}

/// A conservative lower bound on world units per pixel over `lo..hi` for a perspective
/// camera: the nearest positive depth of the bounds sets the finest scale (OURS).
pub fn units_per_pixel(cam: &crate::camera::Camera, lo: P3, hi: P3) -> f64 {
    let c = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
    let r = (0..3).map(|i| (hi[i] - lo[i]).powi(2)).sum::<f64>().sqrt() / 2.0;
    let e = cam.eye();
    let d = (0..3).map(|i| (c[i] - e[i]).powi(2)).sum::<f64>().sqrt();
    // Clip the nearest depth at the camera's near plane.
    let near = (d - r).max(cam.distance * 1e-3);
    cam.units_per_pixel_at(near)
}

/// Exact planar face frame, indexed by OCCT topology, never inferred from render triangles.
#[cfg(feature = "exact")]
pub fn face_plane(source: &Source, index: u32) -> Result<Option<[P3; 4]>, String> {
    let bytes = brep_bytes(source)?;
    narwhal_host_scene::Master::from_bytes("cplane", &bytes)
        .and_then(|m| m.face_plane(index))
        .map_err(|e| e.to_string())
}
#[cfg(not(feature = "exact"))]
pub fn face_plane(_: &Source, _: u32) -> Result<Option<[P3; 4]>, String> {
    Err("the plane of a face needs the exact build".into())
}

/// FilletSrf (#1588) between two one-face surfaces of any kind (geometry_core
/// `surface_fillet_v1`: OCCT General Fuse + rolling-ball `BRepFilletAPI_MakeFillet`), each
/// kept on the side of its pick. The parts as BinTools: Join `[polysurface]`, Trim
/// `[first trimmed, second trimmed, fillet]`, else `[fillet]`. Refusals are named.
#[cfg(feature = "exact")]
pub fn surface_fillet(
    a: &[u8],
    b: &[u8],
    picks: [P3; 2],
    radius: f64,
    trim: bool,
    join: bool,
    extend: bool,
) -> Result<Vec<Vec<u8>>, String> {
    extern "C" {
        fn narwhal_geometry_core_surface_fillet_v1(
            a: *const u8,
            a_length: usize,
            b: *const u8,
            b_length: usize,
            picks: *const f64,
            radius: f64,
            flags: u32,
            format: u32,
            output: *mut u8,
            capacity: usize,
            reason: *mut i32,
        ) -> i64;
        fn narwhal_geometry_core_compound_part_v1(
            input: *const u8,
            length: usize,
            index: u32,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }
    let p = [
        picks[0][0],
        picks[0][1],
        picks[0][2],
        picks[1][0],
        picks[1][1],
        picks[1][2],
    ];
    let flags = u32::from(trim) | (u32::from(join) << 1) | (u32::from(extend) << 2);
    // geometry_core's current BinTools format (host_document `DEFAULT_BINTOOLS_FORMAT`).
    let format = 4;
    let mut reason = 0i32;
    let call = |o: *mut u8, c: usize, reason: &mut i32| unsafe {
        narwhal_geometry_core_surface_fillet_v1(
            a.as_ptr(),
            a.len(),
            b.as_ptr(),
            b.len(),
            p.as_ptr(),
            radius,
            flags,
            format,
            o,
            c,
            reason,
        )
    };
    let refused = |status: i64, reason: i32| -> String {
        match (status, reason) {
            (-7, 11) => "the first pick is not a single surface (polysurfaces are not \
                         implemented yet)"
                .into(),
            (-7, 12) => "the second pick is not a single surface (polysurfaces are not \
                         implemented yet)"
                .into(),
            (-7, 3) => "the surfaces do not meet (filleting surfaces that do not \
                        intersect is not implemented yet)"
                .into(),
            (-7, 13) => "Extend on this kind of surface is not implemented yet".into(),
            (-7, 14) => "the extended fillet could not cut the shorter surface back".into(),
            (-7, 5 | 7 | 8) => {
                "OCCT could not build a valid exact fillet for these surfaces".into()
            }
            (-7, _) => format!(
                "the radius {} is too large for the corner, or the surfaces are tangent",
                narwhal_pure_core::coords_message::py_format_g(radius)
            ),
            (s, _) => format!("the exact fillet failed ({s})"),
        }
    };
    let n = call(std::ptr::null_mut(), 0, &mut reason);
    if n < 0 {
        return Err(refused(n, reason));
    }
    let mut out = vec![0u8; n as usize];
    let m = call(out.as_mut_ptr(), out.len(), &mut reason);
    if m < 0 {
        return Err(refused(m, reason));
    }
    out.truncate(m as usize);
    let mut parts = Vec::new();
    for index in 0u32.. {
        let part = |o: *mut u8, c: usize| unsafe {
            narwhal_geometry_core_compound_part_v1(out.as_ptr(), out.len(), index, format, o, c)
        };
        let n = part(std::ptr::null_mut(), 0);
        if n == -7 {
            break;
        }
        if n < 0 {
            return Err(format!("the exact fillet's part {index} failed ({n})"));
        }
        let mut bytes = vec![0u8; n as usize];
        let m = part(bytes.as_mut_ptr(), bytes.len());
        if m < 0 {
            return Err(format!("the exact fillet's part {index} failed ({m})"));
        }
        bytes.truncate(m as usize);
        parts.push(bytes);
    }
    Ok(parts)
}
/// VariableFilletSrf (#1716): as [`surface_fillet`] with an EVOLVING radius -- `radii`
/// (2 or more) evenly spaced along the one shared edge, the first at the end nearer the
/// first pick (geometry_core `surface_fillet_variable_v1`). Like FilletSrf (#1588) between two one-face surfaces of any kind (geometry_core
/// `surface_fillet_v1`: OCCT General Fuse + rolling-ball `BRepFilletAPI_MakeFillet`), each
/// kept on the side of its pick. The parts as BinTools: Join `[polysurface]`, Trim
/// `[first trimmed, second trimmed, fillet]`, else `[fillet]`. Refusals are named.
#[cfg(feature = "exact")]
pub fn surface_fillet_variable(
    a: &[u8],
    b: &[u8],
    picks: [P3; 2],
    radii: &[f64],
    at: Option<&[f64]>,
    trim: bool,
    join: bool,
) -> Result<Vec<Vec<u8>>, String> {
    extern "C" {
        fn narwhal_geometry_core_surface_fillet_variable_v1(
            a: *const u8,
            a_length: usize,
            b: *const u8,
            b_length: usize,
            picks: *const f64,
            radii: *const f64,
            count: usize,
            flags: u32,
            format: u32,
            output: *mut u8,
            capacity: usize,
            reason: *mut i32,
        ) -> i64;
        fn narwhal_geometry_core_compound_part_v1(
            input: *const u8,
            length: usize,
            index: u32,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }
    let p = [
        picks[0][0],
        picks[0][1],
        picks[0][2],
        picks[1][0],
        picks[1][1],
        picks[1][2],
    ];
    // geometry_core FILLET_AT (8): the handles' places along the edge, then the radii.
    let (flags_at, buf) = match at {
        Some(t) if t.len() == radii.len() => (8u32, [t, radii].concat()),
        Some(_) => return Err("VariableFilletSrf: one place per radius is needed".into()),
        None => (0, radii.to_vec()),
    };
    let flags = u32::from(trim) | (u32::from(join) << 1) | flags_at;
    // geometry_core's current BinTools format (host_document `DEFAULT_BINTOOLS_FORMAT`).
    let format = 4;
    let mut reason = 0i32;
    let call = |o: *mut u8, c: usize, reason: &mut i32| unsafe {
        narwhal_geometry_core_surface_fillet_variable_v1(
            a.as_ptr(),
            a.len(),
            b.as_ptr(),
            b.len(),
            p.as_ptr(),
            buf.as_ptr(),
            radii.len(),
            flags,
            format,
            o,
            c,
            reason,
        )
    };
    let refused = |status: i64, reason: i32| -> String {
        match (status, reason) {
            (-7, 11) => "the first pick is not a single surface (polysurfaces are not \
                         implemented yet)"
                .into(),
            (-7, 12) => "the second pick is not a single surface (polysurfaces are not \
                         implemented yet)"
                .into(),
            (-7, 3) => "the surfaces do not meet (filleting surfaces that do not \
                        intersect is not implemented yet)"
                .into(),
            (-7, 13) => "Extend on this kind of surface is not implemented yet".into(),
            (-7, 14) => "the extended fillet could not cut the shorter surface back".into(),
            (-7, 5 | 7 | 8) => {
                "OCCT could not build a valid exact fillet for these surfaces".into()
            }
            (-7, 15) => "the surfaces meet along more than one edge (a variable fillet \
                         over several edges is not implemented yet)"
                .into(),
            (-7, 16) => "Extend with a variable radius is not implemented yet".into(),
            (-7, _) => "a radius is too large for the corner, or the surfaces are tangent".into(),
            (-1, _) => "every radius must be a positive number".into(),
            (s, _) => format!("the exact fillet failed ({s})"),
        }
    };
    let n = call(std::ptr::null_mut(), 0, &mut reason);
    if n < 0 {
        return Err(refused(n, reason));
    }
    let mut out = vec![0u8; n as usize];
    let m = call(out.as_mut_ptr(), out.len(), &mut reason);
    if m < 0 {
        return Err(refused(m, reason));
    }
    out.truncate(m as usize);
    let mut parts = Vec::new();
    for index in 0u32.. {
        let part = |o: *mut u8, c: usize| unsafe {
            narwhal_geometry_core_compound_part_v1(out.as_ptr(), out.len(), index, format, o, c)
        };
        let n = part(std::ptr::null_mut(), 0);
        if n == -7 {
            break;
        }
        if n < 0 {
            return Err(format!("the exact fillet's part {index} failed ({n})"));
        }
        let mut bytes = vec![0u8; n as usize];
        let m = part(bytes.as_mut_ptr(), bytes.len());
        if m < 0 {
            return Err(format!("the exact fillet's part {index} failed ({m})"));
        }
        bytes.truncate(m as usize);
        parts.push(bytes);
    }
    Ok(parts)
}
#[cfg(not(feature = "exact"))]
pub fn surface_fillet_variable(
    _: &[u8],
    _: &[u8],
    _: [P3; 2],
    _: &[f64],
    _: Option<&[f64]>,
    _: bool,
    _: bool,
) -> Result<Vec<Vec<u8>>, String> {
    Err("VariableFilletSrf needs the exact (OCCT) build of the native host".into())
}

#[cfg(not(feature = "exact"))]
pub fn surface_fillet(
    _: &[u8],
    _: &[u8],
    _: [P3; 2],
    _: f64,
    _: bool,
    _: bool,
    _: bool,
) -> Result<Vec<Vec<u8>>, String> {
    Err("FilletSrf needs the exact (OCCT) build of the native host".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// User report (2026-12-21): a cylinder's circle edges looked polygonal next to
    /// today's app. 0.75 px deflection alone gave ~10 degree segments on a 200 px circle;
    /// display edges now also turn at most 5 degrees per segment (display only).
    #[cfg(feature = "exact")]
    #[test]
    fn circular_solid_edges_turn_at_most_five_degrees_per_segment() {
        let s = Source::Recipe(r#"{"kind":"cylinder","radius":10,"height":4}"#.into());
        // A 200 px radius: 10 units at 0.05 units per pixel.
        let d = tessellate("c", &s, 0.05).unwrap();
        let mut circles = 0;
        for (i, e) in d.edges.iter().enumerate() {
            if d.edge_seams[i] || e.len() < 3 {
                continue;
            }
            circles += 1;
            for w in e.windows(3) {
                let u = [w[1][0] - w[0][0], w[1][1] - w[0][1]];
                let v = [w[2][0] - w[1][0], w[2][1] - w[1][1]];
                let turn = (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1]);
                assert!(
                    turn.abs().to_degrees() <= 5.0 + 1e-6,
                    "{} deg",
                    turn.to_degrees()
                );
            }
        }
        assert_eq!(circles, 2, "both circle edges sampled");
    }

    #[test]
    fn translate_composes_into_the_outer_xform_exactly() {
        let s = Source::Recipe(r#"{"kind":"cylinder","radius":2,"height":4}"#.into());
        let Source::Recipe(j) = translate(&s, [1.0, -2.0, 0.5]).unwrap() else {
            panic!()
        };
        let m = parse(&j).unwrap();
        let x: Vec<f64> = serde_json::from_value(m["xform"].clone()).unwrap();
        assert_eq!(
            x,
            vec![1., 0., 0., 1., 0., 1., 0., -2., 0., 0., 1., 0.5, 0., 0., 0., 1.]
        );
        assert_eq!(m["radius"], 2);
        // Rotation is kept; only the translation column moves.
        let r = Source::Recipe(
            r#"{"kind":"box","dx":1,"dy":1,"dz":1,"xform":[0,-1,0,5,1,0,0,6,0,0,1,7,0,0,0,1]}"#
                .into(),
        );
        let Source::Recipe(j) = translate(&r, [1.0, 1.0, 1.0]).unwrap() else {
            panic!()
        };
        let x: Vec<f64> = serde_json::from_value(parse(&j).unwrap()["xform"].clone()).unwrap();
        assert_eq!(
            x,
            vec![0., -1., 0., 6., 1., 0., 0., 7., 0., 0., 1., 8., 0., 0., 0., 1.]
        );
        // Not BinTools: OCCT refuses (no fallback); without OCCT it refuses by name.
        assert!(translate(&Source::Master(vec![1]), [1.0; 3]).is_err());
    }

    #[test]
    fn boolean_nests_recipes_left_to_right_and_replays_masters() {
        let a = Source::Recipe(r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#.into());
        let b = Source::Recipe(r#"{"kind":"sphere","radius":1}"#.into());
        let c = Source::Recipe(r#"{"kind":"cylinder","radius":1,"height":1}"#.into());
        let Source::Recipe(j) = boolean("DIFFERENCE", &[&a, &b, &c]).unwrap() else {
            panic!()
        };
        let t = parse(&j).unwrap();
        assert_eq!(t["op"], "DIFFERENCE");
        assert_eq!(t["b"]["kind"], "cylinder");
        assert_eq!(t["a"]["a"]["kind"], "box");
        assert_eq!(t["a"]["b"]["kind"], "sphere");
        assert!(boolean("UNION", &[&a]).is_err());
        // A master operand replays now: bytes that are not BinTools are refused.
        assert!(boolean("UNION", &[&a, &Source::Master(vec![0])]).is_err());
    }

    /// A master (no recipe) moves in OCCT: Move's translation is the same exact transform.
    #[cfg(feature = "exact")]
    #[test]
    fn a_master_translates_through_the_occt_transform() {
        let bytes = replay(r#"{"kind":"box","dx":1,"dy":2,"dz":3}"#).unwrap();
        let Source::Master(moved) =
            translate(&Source::Master(bytes.clone()), [4.0, 0.0, 0.0]).unwrap()
        else {
            panic!("stays a master")
        };
        let m = [
            1., 0., 0., 4., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ];
        assert_eq!(moved, transform_master(&bytes, &m).unwrap());
        assert_ne!(moved, bytes);
        let d = tessellate("t", &Source::Master(moved), 0.01).unwrap();
        let lo = d
            .faces
            .iter()
            .flat_map(|f| f.vertices.iter().map(|v| v[0]))
            .fold(f64::MAX, f64::min);
        assert_eq!(lo, 4.0);
        // A singular map is refused by name, never approximated.
        let flat = [
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 0., 0., 0., 0., 0., 1.,
        ];
        assert!(transform(&Source::Master(bytes), &flat).is_err());
    }

    #[cfg(not(feature = "exact"))]
    #[test]
    fn without_occt_a_solid_is_refused_by_name_not_drawn() {
        let mut doc = Document::default();
        doc.objects.push(crate::document::Object {
            id: [7; 16],
            color: [0; 4],
            geometry: Geometry::Solid(Source::Recipe(r#"{"kind":"box"}"#.into())),
        });
        let mut c = Cache::default();
        c.update(&doc, 1.0);
        assert!(c.get(&[7; 16]).is_none());
        let e = c.errors(&doc);
        assert_eq!(e.len(), 1);
        assert!(e[0].1.contains("`exact` feature"), "{}", e[0].1);
    }
}
