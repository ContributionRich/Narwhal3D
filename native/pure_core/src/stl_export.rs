//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact-geometry STL tessellation, closedness checking, and binary/ASCII
//! encoding for the `STLExport` workflow (#973).
//!
//! # Invariants
//!
//! * Export meshes are ALWAYS generated from the exact analytic or NURBS
//!   surface geometry using the requested chordal tolerance and detailed mesh
//!   controls. Attached coarse display/viewport meshes are NEVER substituted
//!   for exact surfaces.
//! * Source document geometry is borrowed immutably and never mutated.
//! * Every output mesh is checked for boundary (naked) and non-manifold edges
//!   so open objects trigger an explicit warning before writing.
//! * Binary and ASCII STL byte streams are produced via `crate::stl` with the
//!   model unit label recorded in the header comment.

use crate::detmath::DetMath;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::{PI, TAU};
use std::fmt;

use crate::nurbs_record::{read_surface, without_user_data, SurfaceRecord};
use crate::stl;
use crate::surface_display::surface_is_closed;
use crate::surface_offset::{
    domain as nurbs_domain, normal_at as nurbs_normal_at, point_at as nurbs_point_at,
    surface_is_valid,
};
use crate::surface_record::{self, Analytic};

/// Maximum number of triangles allowed in a single STL export operation.
pub const MAX_EXPORT_TRIANGLES: usize = 2_000_000;

/// Maximum number of objects admitted in a single STL export operation.
pub const MAX_EXPORT_OBJECTS: usize = 65_536;

/// Maximum byte length of a `units_label` so `"Narwhal 3D STL; units=<label>"`
/// always fits inside the 80-byte binary STL header without truncation.
pub const MAX_UNITS_LABEL_BYTES: usize = 48;

/// Maximum adaptive UV grid dimension per axis for general NURBS/analytic surfaces.
const MAX_UV_GRID_DIM: usize = 512;

/// Maximum adaptive refinement rounds for general NURBS/analytic surfaces.
const MAX_REFINE_ROUNDS: usize = 10;

/// Maximum icosahedral subdivision factor for analytic spheres (`20 * 256^2 = 1_310_720`).
const MAX_ICOSPHERE_SUBDIV: usize = 256;

/// Default maximum angle between adjacent normals in degrees.
pub const DEFAULT_MAX_ANGLE_DEG: f64 = 15.0;

/// Output STL file dialect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StlFileType {
    #[default]
    Binary,
    Ascii,
}

/// User-configurable STL export tessellation and format options.
#[derive(Clone, Debug, PartialEq)]
pub struct StlExportOptions {
    /// Maximum allowed chordal deviation between the exact surface and any output triangle.
    pub tolerance: f64,
    /// Optional maximum angle (in degrees) between adjacent surface normals across a facet.
    pub max_angle_deg: Option<f64>,
    /// Optional maximum edge aspect ratio (`longest_edge / shortest_edge`) per cell/triangle.
    pub max_aspect_ratio: Option<f64>,
    /// Optional minimum edge length floor (stops subdivision below this length).
    pub min_edge_length: Option<f64>,
    /// Optional maximum edge length ceiling (forces subdivision above this length).
    pub max_edge_length: Option<f64>,
    /// Binary or ASCII STL dialect.
    pub file_type: StlFileType,
    /// When `false`, open meshes stop at an explicit warning/confirmation step.
    pub export_open_objects: bool,
    /// Model unit name written into the STL header comment (e.g. `"millimeters"`).
    pub units_label: String,
}

impl Default for StlExportOptions {
    fn default() -> Self {
        Self {
            tolerance: 0.01,
            max_angle_deg: Some(DEFAULT_MAX_ANGLE_DEG),
            max_aspect_ratio: None,
            min_edge_length: None,
            max_edge_length: None,
            file_type: StlFileType::Binary,
            export_open_objects: false,
            units_label: String::from("millimeters"),
        }
    }
}

impl StlExportOptions {
    /// Build the STL header comment carrying the project tag and unit label.
    pub fn header_comment(&self) -> String {
        format!("Narwhal 3D STL; units={}", self.units_label)
    }

    /// Validate all option ranges and invariants.
    pub fn validate(&self) -> Result<(), StlExportError> {
        if !self.tolerance.is_finite() || self.tolerance <= 0.0 {
            return Err(StlExportError::InvalidOptions(
                "tolerance must be finite and greater than zero",
            ));
        }
        if let Some(angle) = self.max_angle_deg {
            if !angle.is_finite() || angle <= 0.0 || angle > 180.0 {
                return Err(StlExportError::InvalidOptions(
                    "max_angle_deg must be finite and in (0, 180]",
                ));
            }
        }
        if let Some(ratio) = self.max_aspect_ratio {
            if !ratio.is_finite() || ratio < 1.0 {
                return Err(StlExportError::InvalidOptions(
                    "max_aspect_ratio must be finite and at least 1.0",
                ));
            }
        }
        if let Some(min_e) = self.min_edge_length {
            if !min_e.is_finite() || min_e <= 0.0 {
                return Err(StlExportError::InvalidOptions(
                    "min_edge_length must be finite and greater than zero",
                ));
            }
        }
        if let Some(max_e) = self.max_edge_length {
            if !max_e.is_finite() || max_e <= 0.0 {
                return Err(StlExportError::InvalidOptions(
                    "max_edge_length must be finite and greater than zero",
                ));
            }
            if let Some(min_e) = self.min_edge_length {
                if max_e < min_e {
                    return Err(StlExportError::InvalidOptions(
                        "max_edge_length must be at least min_edge_length",
                    ));
                }
            }
        }
        if self.units_label.is_empty()
            || self.units_label.len() > MAX_UNITS_LABEL_BYTES
            || !self
                .units_label
                .bytes()
                .all(|b| b.is_ascii_graphic() || b == b' ')
        {
            return Err(StlExportError::InvalidOptions(
                "units_label must be 1..=48 printable ASCII characters",
            ));
        }
        Ok(())
    }
}

/// Indexed triangle mesh used for tessellated outputs and optional viewport display proxies.
#[derive(Clone, Debug, PartialEq)]
pub struct TriangleMesh {
    pub vertices: Vec<[f64; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

impl TriangleMesh {
    /// Convert indexed triangles into packed `9 * triangle_count` `f64` coordinates.
    pub fn to_flat_coords(&self) -> Result<Vec<f64>, StlExportError> {
        let mut flat = Vec::with_capacity(self.triangles.len().saturating_mul(9));
        for &[a, b, c] in &self.triangles {
            for idx in [a, b, c] {
                let p = self
                    .vertices
                    .get(idx as usize)
                    .ok_or(StlExportError::InvalidGeometry(
                        "triangle vertex index out of bounds",
                    ))?;
                if !p.iter().all(|v| v.is_finite() && (*v as f32).is_finite()) {
                    return Err(StlExportError::InvalidGeometry(
                        "mesh vertex coordinate is non-finite or overflows float32",
                    ));
                }
                flat.extend_from_slice(p);
            }
        }
        Ok(flat)
    }
}

/// Authoritative exact geometry representations supported for STL export.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactGeometry {
    /// Exact analytic sphere.
    Sphere { center: [f64; 3], radius: f64 },
    /// Exact oriented hexahedral box.
    Box {
        origin: [f64; 3],
        x_axis: [f64; 3],
        y_axis: [f64; 3],
        z_axis: [f64; 3],
        size: [f64; 3],
    },
    /// Exact analytic cylinder (open or capped).
    Cylinder {
        base_center: [f64; 3],
        axis: [f64; 3],
        radius: f64,
        height: f64,
        capped: bool,
    },
    /// Exact open planar patch (`origin + u * u_axis + v * v_axis` for `u, v in [0, 1]`).
    PlanePatch {
        origin: [f64; 3],
        u_axis: [f64; 3],
        v_axis: [f64; 3],
    },
    /// Exact NURBS surface.
    NurbsSurface {
        order: [usize; 2],
        count: [usize; 2],
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        cvs: Vec<f64>,
        rational: bool,
    },
    /// Exact openNURBS encoded surface record (`ON_NurbsSurface`, `ON_PlaneSurface`,
    /// `ON_RevSurface`, or `ON_Extrusion`).
    EncodedSurfaceRecord { bytes: Vec<u8> },
    /// Explicit document mesh object (not a viewport proxy on a solid/surface).
    DocumentMesh(TriangleMesh),
}

impl ExactGeometry {
    /// Construct an axis-aligned exact box from `[min, max]` bounds.
    pub fn axis_aligned_box(min: [f64; 3], max: [f64; 3]) -> Self {
        Self::Box {
            origin: min,
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
            size: [max[0] - min[0], max[1] - min[1], max[2] - min[2]],
        }
    }
}

/// One object selected for STL export.
///
/// `viewport_mesh` represents an attached coarse display proxy on the document
/// object; exact surfaces ignore it completely at export time.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportObject {
    pub name: String,
    pub geometry: ExactGeometry,
    pub viewport_mesh: Option<TriangleMesh>,
}

/// Closedness and size report for one exported object mesh.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectMeshReport {
    pub name: String,
    pub triangle_count: usize,
    pub vertex_count: usize,
    pub open_edge_count: usize,
    pub non_manifold_edge_count: usize,
    pub is_closed: bool,
}

/// Prepared STL export batch before final confirmation/encoding.
#[derive(Clone, Debug, PartialEq)]
pub struct StlExportPlan {
    pub header_comment: String,
    pub units_label: String,
    pub file_type: StlFileType,
    pub object_reports: Vec<ObjectMeshReport>,
    pub has_open_meshes: bool,
    pub total_open_edge_count: usize,
    pub total_non_manifold_edge_count: usize,
    pub total_triangles: usize,
    flat_coords: Vec<f64>,
}

impl StlExportPlan {
    /// List names of all open (non-watertight) objects in this export batch.
    pub fn open_object_names(&self) -> Vec<&str> {
        self.object_reports
            .iter()
            .filter(|r| !r.is_closed)
            .map(|r| r.name.as_str())
            .collect()
    }

    /// Encode the prepared triangles into the final binary or ASCII STL bytes.
    pub fn encode(&self) -> Result<StlExportResult, StlExportError> {
        let binary = matches!(self.file_type, StlFileType::Binary);
        let stl_bytes =
            stl::encode_owned_stl(&self.flat_coords, self.header_comment.as_bytes(), binary)
                .map_err(StlExportError::EncodeFailed)?;
        Ok(StlExportResult {
            stl_bytes,
            header_comment: self.header_comment.clone(),
            units_label: self.units_label.clone(),
            file_type: self.file_type,
            total_triangles: self.total_triangles,
            object_reports: self.object_reports.clone(),
            has_open_meshes: self.has_open_meshes,
            total_open_edge_count: self.total_open_edge_count,
            total_non_manifold_edge_count: self.total_non_manifold_edge_count,
        })
    }
}

/// Final encoded STL output along with per-object closedness reports.
#[derive(Clone, Debug, PartialEq)]
pub struct StlExportResult {
    pub stl_bytes: Vec<u8>,
    pub header_comment: String,
    pub units_label: String,
    pub file_type: StlFileType,
    pub total_triangles: usize,
    pub object_reports: Vec<ObjectMeshReport>,
    pub has_open_meshes: bool,
    pub total_open_edge_count: usize,
    pub total_non_manifold_edge_count: usize,
}

/// Exact-surface deviation summary for a triangle mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviationReport {
    pub max_vertex_error: f64,
    pub max_chord_deviation: f64,
}

/// Errors returned by STL export validation, tessellation, encoding, or decoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StlExportError {
    InvalidOptions(&'static str),
    InvalidGeometry(&'static str),
    EmptySelection,
    OpenObjectsDisallowed {
        open_objects: Vec<String>,
        total_open_edges: usize,
    },
    UnsupportedSurfaceRecord,
    LimitExceeded(&'static str),
    EncodeFailed(i32),
    DecodeFailed(i32),
}

impl fmt::Display for StlExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidOptions(msg) => write!(f, "invalid STL export options: {msg}"),
            Self::InvalidGeometry(msg) => write!(f, "invalid geometry for STL export: {msg}"),
            Self::EmptySelection => write!(f, "no objects selected for STL export"),
            Self::OpenObjectsDisallowed {
                open_objects,
                total_open_edges,
            } => write!(
                f,
                "open mesh warning: {} object(s) have {} open edge(s) ({})",
                open_objects.len(),
                total_open_edges,
                open_objects.join(", ")
            ),
            Self::UnsupportedSurfaceRecord => {
                write!(f, "unsupported or invalid encoded surface record")
            }
            Self::LimitExceeded(msg) => write!(f, "STL export limit exceeded: {msg}"),
            Self::EncodeFailed(code) => write!(f, "STL encoding failed (code {code})"),
            Self::DecodeFailed(code) => write!(f, "STL decoding failed (code {code})"),
        }
    }
}

impl std::error::Error for StlExportError {}

// ---------------------------------------------------------------------------
// Vector / geometry helpers
// ---------------------------------------------------------------------------

type P3 = [f64; 3];

fn finite_p3(p: P3) -> bool {
    p.iter().all(|v| v.is_finite())
}

fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(v: P3, s: f64) -> P3 {
    [v[0] * s, v[1] * s, v[2] * s]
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

fn norm_sq(v: P3) -> f64 {
    dot(v, v)
}

fn norm(v: P3) -> f64 {
    norm_sq(v).sqrt()
}

fn dist(a: P3, b: P3) -> f64 {
    norm(sub(a, b))
}

fn normalize(v: P3) -> Option<P3> {
    if !finite_p3(v) {
        return None;
    }
    let len = norm(v);
    if !len.is_finite() || len <= 1e-15 {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

fn point_to_segment_dist(p: P3, a: P3, b: P3) -> f64 {
    let ab = sub(b, a);
    let len_sq = norm_sq(ab);
    if len_sq <= 1e-30 {
        return dist(p, a);
    }
    let t = (dot(sub(p, a), ab) / len_sq).clamp(0.0, 1.0);
    dist(p, add(a, scale(ab, t)))
}

/// Closest point on triangle `(a, b, c)` to point `p` (Ericson Voronoi regions).
pub(crate) fn closest_point_on_triangle(p: P3, a: P3, b: P3, c: P3) -> P3 {
    let ab = sub(b, a);
    let ac = sub(c, a);
    let ap = sub(p, a);

    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = sub(p, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return add(a, scale(ab, v));
    }

    let cp = sub(p, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return add(a, scale(ac, w));
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return add(b, scale(sub(c, b), w));
    }

    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    add(a, add(scale(ab, v), scale(ac, w)))
}

// ---------------------------------------------------------------------------
// Closedness / naked edge analysis
// ---------------------------------------------------------------------------

/// Compute `(open_edge_count, non_manifold_edge_count, is_closed)` for a mesh.
///
/// Coincident vertex positions (canonicalizing `-0.0` to `0.0`) are unified
/// before counting undirected edge incidences so split-vertex representations
/// are checked geometrically as well as topologically.
pub fn analyze_mesh_closedness(
    mesh: &TriangleMesh,
) -> Result<(usize, usize, bool), StlExportError> {
    if mesh.triangles.is_empty() {
        return Ok((0, 0, false));
    }
    let key = |p: P3| -> (u64, u64, u64) {
        let canon = |v: f64| if v == 0.0 { 0u64 } else { v.to_bits() };
        (canon(p[0]), canon(p[1]), canon(p[2]))
    };

    let mut point_to_id: HashMap<(u64, u64, u64), u32> =
        HashMap::with_capacity(mesh.vertices.len());
    let mut remap = Vec::with_capacity(mesh.vertices.len());
    let mut next_id = 0u32;
    for &p in &mesh.vertices {
        if !finite_p3(p) {
            return Err(StlExportError::InvalidGeometry(
                "non-finite vertex during closedness check",
            ));
        }
        let k = key(p);
        let id = match point_to_id.get(&k) {
            Some(&existing) => existing,
            None => {
                let assigned = next_id;
                next_id = next_id
                    .checked_add(1)
                    .ok_or(StlExportError::LimitExceeded("vertex index overflow"))?;
                point_to_id.insert(k, assigned);
                assigned
            }
        };
        remap.push(id);
    }

    let mut edge_counts: HashMap<(u32, u32), usize> =
        HashMap::with_capacity(mesh.triangles.len() * 2);
    let mut seen_tris: HashSet<[u32; 3]> = HashSet::with_capacity(mesh.triangles.len());
    let mut duplicate_facets = 0usize;
    for &[ia, ib, ic] in &mesh.triangles {
        let a = *remap
            .get(ia as usize)
            .ok_or(StlExportError::InvalidGeometry(
                "triangle index a out of bounds",
            ))?;
        let b = *remap
            .get(ib as usize)
            .ok_or(StlExportError::InvalidGeometry(
                "triangle index b out of bounds",
            ))?;
        let c = *remap
            .get(ic as usize)
            .ok_or(StlExportError::InvalidGeometry(
                "triangle index c out of bounds",
            ))?;
        if a == b || b == c || c == a {
            continue;
        }
        let mut tri_key = [a, b, c];
        tri_key.sort_unstable();
        if !seen_tris.insert(tri_key) {
            duplicate_facets += 1;
        }
        for (u, v) in [(a, b), (b, c), (c, a)] {
            let edge = if u < v { (u, v) } else { (v, u) };
            *edge_counts.entry(edge).or_insert(0) += 1;
        }
    }

    if edge_counts.is_empty() {
        return Ok((0, 0, false));
    }

    let mut open_edges = 0usize;
    let mut non_manifold_edges = 0usize;
    for &count in edge_counts.values() {
        if count == 1 {
            open_edges += 1;
        } else if count != 2 {
            non_manifold_edges += 1;
        }
    }
    if duplicate_facets > 0 && non_manifold_edges == 0 {
        non_manifold_edges = duplicate_facets.saturating_mul(3);
    }
    let is_closed = open_edges == 0 && non_manifold_edges == 0 && duplicate_facets == 0;
    Ok((open_edges, non_manifold_edges, is_closed))
}

// ---------------------------------------------------------------------------
// Exact Sphere tessellation (geodesic icosahedron)
// ---------------------------------------------------------------------------

fn build_icosphere(center: P3, radius: f64, subdiv: usize) -> Result<TriangleMesh, StlExportError> {
    let tri_count = 20usize
        .checked_mul(subdiv)
        .and_then(|n| n.checked_mul(subdiv))
        .ok_or(StlExportError::LimitExceeded(
            "sphere triangle count overflow",
        ))?;
    if tri_count > MAX_EXPORT_TRIANGLES {
        return Err(StlExportError::LimitExceeded(
            "sphere tessellation exceeds MAX_EXPORT_TRIANGLES",
        ));
    }

    let phi = (1.0 + 5.0_f64.sqrt()) * 0.5;
    let raw_verts: [P3; 12] = [
        [-1.0, phi, 0.0],
        [1.0, phi, 0.0],
        [-1.0, -phi, 0.0],
        [1.0, -phi, 0.0],
        [0.0, -1.0, phi],
        [0.0, 1.0, phi],
        [0.0, -1.0, -phi],
        [0.0, 1.0, -phi],
        [phi, 0.0, -1.0],
        [phi, 0.0, 1.0],
        [-phi, 0.0, -1.0],
        [-phi, 0.0, 1.0],
    ];
    let mut unit_verts = Vec::with_capacity(12);
    for v in raw_verts {
        let u = normalize(v).ok_or(StlExportError::InvalidGeometry("degenerate icosphere"))?;
        unit_verts.push(u);
    }

    let base_faces: [[usize; 3]; 20] = [
        [0, 11, 5],
        [0, 5, 1],
        [0, 1, 7],
        [0, 7, 10],
        [0, 10, 11],
        [1, 5, 9],
        [5, 11, 4],
        [11, 10, 2],
        [10, 7, 6],
        [7, 1, 8],
        [3, 9, 4],
        [3, 4, 2],
        [3, 2, 6],
        [3, 6, 8],
        [3, 8, 9],
        [4, 9, 5],
        [2, 4, 11],
        [6, 2, 10],
        [8, 6, 7],
        [9, 8, 1],
    ];

    let mut vertices: Vec<P3> = Vec::with_capacity(10 * subdiv * subdiv + 2);
    for &u in &unit_verts {
        vertices.push(add(center, scale(u, radius)));
    }

    // Shared edge interior vertices indexed by ordered `(min_v, max_v)`.
    let mut edge_cache: BTreeMap<(usize, usize), Vec<u32>> = BTreeMap::new();
    let mut get_edge_points =
        |u_idx: usize, v_idx: usize, verts: &mut Vec<P3>| -> Result<Vec<u32>, StlExportError> {
            let key = if u_idx < v_idx {
                (u_idx, v_idx)
            } else {
                (v_idx, u_idx)
            };
            if let Some(cached) = edge_cache.get(&key) {
                let mut out = cached.clone();
                if u_idx > v_idx {
                    out.reverse();
                }
                return Ok(out);
            }
            let p0 = *unit_verts
                .get(key.0)
                .ok_or(StlExportError::InvalidGeometry("icosphere edge index"))?;
            let p1 = *unit_verts
                .get(key.1)
                .ok_or(StlExportError::InvalidGeometry("icosphere edge index"))?;
            let mut ids = Vec::with_capacity(subdiv.saturating_sub(1));
            for step in 1..subdiv {
                let t = step as f64 / subdiv as f64;
                let dir = add(scale(p0, 1.0 - t), scale(p1, t));
                let unit = normalize(dir)
                    .ok_or(StlExportError::InvalidGeometry("degenerate sphere edge"))?;
                let id = u32::try_from(verts.len())
                    .map_err(|_| StlExportError::LimitExceeded("vertex index overflow"))?;
                verts.push(add(center, scale(unit, radius)));
                ids.push(id);
            }
            edge_cache.insert(key, ids.clone());
            if u_idx > v_idx {
                ids.reverse();
            }
            Ok(ids)
        };

    let mut triangles = Vec::with_capacity(tri_count);
    for face in base_faces {
        let a = face[0];
        let mut b = face[1];
        let mut c = face[2];
        let va = *unit_verts
            .get(a)
            .ok_or(StlExportError::InvalidGeometry("icosphere vertex"))?;
        let vb = *unit_verts
            .get(b)
            .ok_or(StlExportError::InvalidGeometry("icosphere vertex"))?;
        let vc = *unit_verts
            .get(c)
            .ok_or(StlExportError::InvalidGeometry("icosphere vertex"))?;
        if dot(cross(sub(vb, va), sub(vc, va)), va) < 0.0 {
            std::mem::swap(&mut b, &mut c);
        }
        let va = *unit_verts
            .get(a)
            .ok_or(StlExportError::InvalidGeometry("icosphere vertex"))?;
        let vb = *unit_verts
            .get(b)
            .ok_or(StlExportError::InvalidGeometry("icosphere vertex"))?;
        let vc = *unit_verts
            .get(c)
            .ok_or(StlExportError::InvalidGeometry("icosphere vertex"))?;

        let ab_edge = get_edge_points(a, b, &mut vertices)?;
        let ac_edge = get_edge_points(a, c, &mut vertices)?;
        let bc_edge = get_edge_points(b, c, &mut vertices)?;

        let mut grid: Vec<Vec<u32>> = Vec::with_capacity(subdiv + 1);
        for r in 0..=subdiv {
            let row_len = subdiv + 1 - r;
            let mut row = Vec::with_capacity(row_len);
            for col in 0..row_len {
                let id = if r == 0 && col == 0 {
                    a as u32
                } else if r == subdiv && col == 0 {
                    b as u32
                } else if r == 0 && col == subdiv {
                    c as u32
                } else if col == 0 {
                    *ab_edge
                        .get(r - 1)
                        .ok_or(StlExportError::InvalidGeometry("missing ab edge point"))?
                } else if r == 0 {
                    *ac_edge
                        .get(col - 1)
                        .ok_or(StlExportError::InvalidGeometry("missing ac edge point"))?
                } else if r + col == subdiv {
                    *bc_edge
                        .get(col - 1)
                        .ok_or(StlExportError::InvalidGeometry("missing bc edge point"))?
                } else {
                    let w0 = (subdiv - r - col) as f64 / subdiv as f64;
                    let w1 = r as f64 / subdiv as f64;
                    let w2 = col as f64 / subdiv as f64;
                    let dir = add(scale(va, w0), add(scale(vb, w1), scale(vc, w2)));
                    let unit = normalize(dir).ok_or(StlExportError::InvalidGeometry(
                        "degenerate sphere interior",
                    ))?;
                    let new_id = u32::try_from(vertices.len())
                        .map_err(|_| StlExportError::LimitExceeded("vertex index overflow"))?;
                    vertices.push(add(center, scale(unit, radius)));
                    new_id
                };
                row.push(id);
            }
            grid.push(row);
        }

        for r in 0..subdiv {
            let row_len = subdiv - r;
            for col in 0..row_len {
                let v00 = *grid
                    .get(r)
                    .and_then(|row| row.get(col))
                    .ok_or(StlExportError::InvalidGeometry("grid v00"))?;
                let v10 = *grid
                    .get(r + 1)
                    .and_then(|row| row.get(col))
                    .ok_or(StlExportError::InvalidGeometry("grid v10"))?;
                let v01 = *grid
                    .get(r)
                    .and_then(|row| row.get(col + 1))
                    .ok_or(StlExportError::InvalidGeometry("grid v01"))?;
                triangles.push([v00, v10, v01]);

                if r + col + 1 < subdiv {
                    let v11 = *grid
                        .get(r + 1)
                        .and_then(|row| row.get(col + 1))
                        .ok_or(StlExportError::InvalidGeometry("grid v11"))?;
                    triangles.push([v10, v11, v01]);
                }
            }
        }
    }

    Ok(TriangleMesh {
        vertices,
        triangles,
    })
}

fn measure_sphere_mesh(
    center: P3,
    radius: f64,
    mesh: &TriangleMesh,
) -> Result<DeviationReport, StlExportError> {
    let mut max_vertex_error = 0.0_f64;
    for &v in &mesh.vertices {
        let err = (dist(v, center) - radius).abs();
        if err > max_vertex_error {
            max_vertex_error = err;
        }
    }
    let mut max_chord_deviation = 0.0_f64;
    for &[ia, ib, ic] in &mesh.triangles {
        let a = *mesh
            .vertices
            .get(ia as usize)
            .ok_or(StlExportError::InvalidGeometry("triangle index a"))?;
        let b = *mesh
            .vertices
            .get(ib as usize)
            .ok_or(StlExportError::InvalidGeometry("triangle index b"))?;
        let c = *mesh
            .vertices
            .get(ic as usize)
            .ok_or(StlExportError::InvalidGeometry("triangle index c"))?;
        let closest = closest_point_on_triangle(center, a, b, c);
        let d_closest = (radius - dist(closest, center)).abs();
        if d_closest > max_chord_deviation {
            max_chord_deviation = d_closest;
        }
        // Also sample edge midpoints and centroid explicitly.
        let ab_mid = scale(add(a, b), 0.5);
        let bc_mid = scale(add(b, c), 0.5);
        let ca_mid = scale(add(c, a), 0.5);
        let centroid = scale(add(a, add(b, c)), 1.0 / 3.0);
        for p in [ab_mid, bc_mid, ca_mid, centroid] {
            let d = (radius - dist(p, center)).abs();
            if d > max_chord_deviation {
                max_chord_deviation = d;
            }
        }
    }
    Ok(DeviationReport {
        max_vertex_error,
        max_chord_deviation,
    })
}

fn sphere_max_edge_len(
    center: P3,
    radius: f64,
    mesh: &TriangleMesh,
) -> Result<(f64, f64), StlExportError> {
    let _ = center;
    let mut max_edge = 0.0_f64;
    for &[ia, ib, ic] in &mesh.triangles {
        let a = *mesh
            .vertices
            .get(ia as usize)
            .ok_or(StlExportError::InvalidGeometry("triangle index a"))?;
        let b = *mesh
            .vertices
            .get(ib as usize)
            .ok_or(StlExportError::InvalidGeometry("triangle index b"))?;
        let c = *mesh
            .vertices
            .get(ic as usize)
            .ok_or(StlExportError::InvalidGeometry("triangle index c"))?;
        max_edge = max_edge.max(dist(a, b)).max(dist(b, c)).max(dist(c, a));
    }
    let half_chord = (max_edge / (2.0 * radius)).clamp(0.0, 1.0);
    let max_angle_deg = (2.0 * half_chord.dasin()).to_degrees();
    Ok((max_edge, max_angle_deg))
}

fn bounded_subdiv_from_f64(val: f64, limit: usize) -> Result<usize, StlExportError> {
    if !val.is_finite() || val > limit as f64 {
        return Err(StlExportError::LimitExceeded(
            "requested tessellation exceeds subdivision budget",
        ));
    }
    Ok((val.ceil() as usize).max(1))
}

fn tessellate_sphere(
    center: P3,
    radius: f64,
    options: &StlExportOptions,
) -> Result<TriangleMesh, StlExportError> {
    if !finite_p3(center) || !radius.is_finite() || radius <= 0.0 {
        return Err(StlExportError::InvalidGeometry(
            "sphere requires finite center and positive finite radius",
        ));
    }

    // Regular icosahedron edge central angle = acos(1 / sqrt(5)).
    let alpha_0 = (1.0_f64 / 5.0_f64.sqrt()).dacos();
    let min_floor_k = options
        .min_edge_length
        .map(|min_e| ((radius * alpha_0) / min_e).floor().max(1.0) as usize);

    let k_tol_f = alpha_0 * (radius / (6.0 * options.tolerance)).sqrt();
    let mut k = if min_floor_k.is_some() {
        if k_tol_f.is_finite() {
            (k_tol_f.ceil() as usize).max(1)
        } else {
            MAX_ICOSPHERE_SUBDIV
        }
    } else {
        bounded_subdiv_from_f64(k_tol_f, MAX_ICOSPHERE_SUBDIV)?
    };
    if options.tolerance < radius {
        k = k.max(2);
    }

    if let Some(angle_deg) = options.max_angle_deg {
        let k_angle_f = alpha_0 / angle_deg.to_radians();
        let k_angle = if min_floor_k.is_some() {
            if k_angle_f.is_finite() {
                (k_angle_f.ceil() as usize).max(1)
            } else {
                MAX_ICOSPHERE_SUBDIV
            }
        } else {
            bounded_subdiv_from_f64(k_angle_f, MAX_ICOSPHERE_SUBDIV)?
        };
        k = k.max(k_angle);
    }
    if let Some(max_e) = options.max_edge_length {
        let k_edge_f = (radius * alpha_0) / max_e;
        let k_edge = if min_floor_k.is_some() {
            if k_edge_f.is_finite() {
                (k_edge_f.ceil() as usize).max(1)
            } else {
                MAX_ICOSPHERE_SUBDIV
            }
        } else {
            bounded_subdiv_from_f64(k_edge_f, MAX_ICOSPHERE_SUBDIV)?
        };
        k = k.max(k_edge);
    }
    if let Some(cap_k) = min_floor_k {
        k = k.min(cap_k).max(1);
    }

    if k > MAX_ICOSPHERE_SUBDIV {
        return Err(StlExportError::LimitExceeded(
            "requested tolerance requires too many sphere subdivisions",
        ));
    }

    let mut mesh = build_icosphere(center, radius, k)?;
    if min_floor_k.is_none() {
        loop {
            let report = measure_sphere_mesh(center, radius, &mesh)?;
            let (max_edge, max_edge_angle_deg) = sphere_max_edge_len(center, radius, &mesh)?;
            let tol_ok = report.max_chord_deviation <= options.tolerance;
            let angle_ok = options
                .max_angle_deg
                .is_none_or(|lim| max_edge_angle_deg <= lim);
            let edge_ok = options.max_edge_length.is_none_or(|lim| max_edge <= lim);
            if tol_ok && angle_ok && edge_ok {
                break;
            }
            if k >= MAX_ICOSPHERE_SUBDIV {
                return Err(StlExportError::LimitExceeded(
                    "sphere tessellation exceeded MAX_ICOSPHERE_SUBDIV before meeting constraints",
                ));
            }
            let next_k = k + 1;
            let tri_next = 20usize
                .checked_mul(next_k)
                .and_then(|n| n.checked_mul(next_k))
                .unwrap_or(usize::MAX);
            if tri_next > MAX_EXPORT_TRIANGLES {
                return Err(StlExportError::LimitExceeded(
                    "requested sphere constraints exceed MAX_EXPORT_TRIANGLES",
                ));
            }
            k = next_k;
            mesh = build_icosphere(center, radius, k)?;
        }
    }
    Ok(mesh)
}

// ---------------------------------------------------------------------------
// Exact Box tessellation
// ---------------------------------------------------------------------------

fn validate_box_frame(
    origin: P3,
    x_axis: P3,
    y_axis: P3,
    z_axis: P3,
    size: P3,
) -> Result<(P3, P3, P3), StlExportError> {
    if !finite_p3(origin) || !finite_p3(size) || size.iter().any(|&s| s <= 0.0) {
        return Err(StlExportError::InvalidGeometry(
            "box requires finite origin and positive finite extents",
        ));
    }
    let ux = normalize(x_axis).ok_or(StlExportError::InvalidGeometry("box x_axis is invalid"))?;
    let uy = normalize(y_axis).ok_or(StlExportError::InvalidGeometry("box y_axis is invalid"))?;
    let uz = normalize(z_axis).ok_or(StlExportError::InvalidGeometry("box z_axis is invalid"))?;
    if dot(ux, uy).abs() > 1e-6 || dot(uy, uz).abs() > 1e-6 || dot(uz, ux).abs() > 1e-6 {
        return Err(StlExportError::InvalidGeometry(
            "box axes must be orthogonal",
        ));
    }
    if dot(cross(ux, uy), uz) <= 0.0 {
        return Err(StlExportError::InvalidGeometry(
            "box axes must form a right-handed frame",
        ));
    }
    Ok((ux, uy, uz))
}

fn box_tri_count(nx: usize, ny: usize, nz: usize) -> Option<usize> {
    let xy = nx.checked_mul(ny)?;
    let yz = ny.checked_mul(nz)?;
    let zx = nz.checked_mul(nx)?;
    4usize.checked_mul(xy.checked_add(yz)?.checked_add(zx)?)
}

fn tessellate_box(
    origin: P3,
    x_axis: P3,
    y_axis: P3,
    z_axis: P3,
    size: P3,
    options: &StlExportOptions,
) -> Result<TriangleMesh, StlExportError> {
    let (ux, uy, uz) = validate_box_frame(origin, x_axis, y_axis, z_axis, size)?;

    let floor_for = |len: f64| -> Option<usize> {
        options.min_edge_length.map(|min_e| {
            (len / min_e)
                .floor()
                .max(1.0)
                .min(MAX_EXPORT_TRIANGLES as f64) as usize
        })
    };
    let initial_segs = |len: f64| -> Result<usize, StlExportError> {
        let mut n = 1usize;
        if let Some(max_e) = options.max_edge_length {
            let need = bounded_subdiv_from_f64(len / max_e, MAX_EXPORT_TRIANGLES)?;
            n = n.max(need);
        }
        if let Some(cap) = floor_for(len) {
            n = n.min(cap).max(1);
        }
        Ok(n)
    };

    let mut nx = initial_segs(size[0])?;
    let mut ny = initial_segs(size[1])?;
    let mut nz = initial_segs(size[2])?;

    let can_grow = |n: usize, len: f64| -> bool { floor_for(len).is_none_or(|cap| n < cap) };

    // Enforce diagonal max_edge_length and max_aspect_ratio across all 6 faces.
    if options.max_edge_length.is_some() || options.max_aspect_ratio.is_some() {
        for _ in 0..MAX_EXPORT_TRIANGLES {
            let dx = size[0] / nx as f64;
            let dy = size[1] / ny as f64;
            let dz = size[2] / nz as f64;
            let mut changed = false;
            if let Some(max_e) = options.max_edge_length {
                for (da, db, axis_flag) in [(dx, dy, 0usize), (dy, dz, 1usize), (dz, dx, 2usize)] {
                    if da.dhypot(db) > max_e {
                        let split_first = da >= db;
                        match (axis_flag, split_first) {
                            (0, true) | (2, false) if can_grow(nx, size[0]) => {
                                nx += 1;
                                changed = true;
                            }
                            (0, false) | (1, true) if can_grow(ny, size[1]) => {
                                ny += 1;
                                changed = true;
                            }
                            (1, false) | (2, true) if can_grow(nz, size[2]) => {
                                nz += 1;
                                changed = true;
                            }
                            _ => {}
                        }
                    }
                }
            }
            if let Some(max_ar) = options.max_aspect_ratio {
                let check_pair = |da: f64, db: f64| -> bool {
                    let short = da.min(db);
                    short > 1e-15 && (da.dhypot(db) / short) > max_ar
                };
                if check_pair(dx, dy) {
                    if dx >= dy && can_grow(nx, size[0]) {
                        nx += 1;
                        changed = true;
                    } else if dy > dx && can_grow(ny, size[1]) {
                        ny += 1;
                        changed = true;
                    }
                }
                if check_pair(dy, dz) {
                    if dy >= dz && can_grow(ny, size[1]) {
                        ny += 1;
                        changed = true;
                    } else if dz > dy && can_grow(nz, size[2]) {
                        nz += 1;
                        changed = true;
                    }
                }
                if check_pair(dz, dx) {
                    if dz >= dx && can_grow(nz, size[2]) {
                        nz += 1;
                        changed = true;
                    } else if dx > dz && can_grow(nx, size[0]) {
                        nx += 1;
                        changed = true;
                    }
                }
            }
            let total = box_tri_count(nx, ny, nz).unwrap_or(usize::MAX);
            if total > MAX_EXPORT_TRIANGLES {
                return Err(StlExportError::LimitExceeded(
                    "box tessellation exceeds MAX_EXPORT_TRIANGLES",
                ));
            }
            if !changed {
                break;
            }
        }
    }

    let tri_total = box_tri_count(nx, ny, nz)
        .ok_or(StlExportError::LimitExceeded("box triangle count overflow"))?;
    if tri_total > MAX_EXPORT_TRIANGLES {
        return Err(StlExportError::LimitExceeded(
            "box tessellation exceeds MAX_EXPORT_TRIANGLES",
        ));
    }

    // Fast exact 8-vertex, 12-triangle box when unsplit.
    if nx == 1 && ny == 1 && nz == 1 {
        let p = |ix: f64, iy: f64, iz: f64| -> P3 {
            add(
                origin,
                add(
                    scale(ux, ix * size[0]),
                    add(scale(uy, iy * size[1]), scale(uz, iz * size[2])),
                ),
            )
        };
        let vertices = vec![
            p(0.0, 0.0, 0.0), // 0
            p(1.0, 0.0, 0.0), // 1
            p(1.0, 1.0, 0.0), // 2
            p(0.0, 1.0, 0.0), // 3
            p(0.0, 0.0, 1.0), // 4
            p(1.0, 0.0, 1.0), // 5
            p(1.0, 1.0, 1.0), // 6
            p(0.0, 1.0, 1.0), // 7
        ];
        let triangles = vec![
            // -Z
            [0, 3, 2],
            [0, 2, 1],
            // +Z
            [4, 5, 6],
            [4, 6, 7],
            // -Y
            [0, 1, 5],
            [0, 5, 4],
            // +Y
            [3, 7, 6],
            [3, 6, 2],
            // -X
            [0, 4, 7],
            [0, 7, 3],
            // +X
            [1, 2, 6],
            [1, 6, 5],
        ];
        return Ok(TriangleMesh {
            vertices,
            triangles,
        });
    }

    // Watertight subdivided box sharing boundary lattice vertices via `(ix, iy, iz)`.
    let mut lattice: HashMap<(usize, usize, usize), u32> = HashMap::new();
    let mut vertices = Vec::new();
    let mut get_vertex = |ix: usize, iy: usize, iz: usize| -> Result<u32, StlExportError> {
        if let Some(&id) = lattice.get(&(ix, iy, iz)) {
            return Ok(id);
        }
        let fx = ix as f64 / nx as f64;
        let fy = iy as f64 / ny as f64;
        let fz = iz as f64 / nz as f64;
        let pt = add(
            origin,
            add(
                scale(ux, fx * size[0]),
                add(scale(uy, fy * size[1]), scale(uz, fz * size[2])),
            ),
        );
        let id = u32::try_from(vertices.len())
            .map_err(|_| StlExportError::LimitExceeded("vertex index overflow"))?;
        vertices.push(pt);
        lattice.insert((ix, iy, iz), id);
        Ok(id)
    };

    let mut triangles = Vec::with_capacity(tri_total);
    let mut push_quad = |a: u32, b: u32, c: u32, d: u32| {
        triangles.push([a, b, c]);
        triangles.push([a, c, d]);
    };

    // -Z (iz = 0): outward -Z -> as i increases (+X), j increases (+Y), CCW for -Z is (i,j+1) -> (i+1,j)
    for ix in 0..nx {
        for iy in 0..ny {
            let a = get_vertex(ix, iy, 0)?;
            let b = get_vertex(ix, iy + 1, 0)?;
            let c = get_vertex(ix + 1, iy + 1, 0)?;
            let d = get_vertex(ix + 1, iy, 0)?;
            push_quad(a, b, c, d);
        }
    }
    // +Z (iz = nz)
    for ix in 0..nx {
        for iy in 0..ny {
            let a = get_vertex(ix, iy, nz)?;
            let b = get_vertex(ix + 1, iy, nz)?;
            let c = get_vertex(ix + 1, iy + 1, nz)?;
            let d = get_vertex(ix, iy + 1, nz)?;
            push_quad(a, b, c, d);
        }
    }
    // -Y (iy = 0)
    for ix in 0..nx {
        for iz in 0..nz {
            let a = get_vertex(ix, 0, iz)?;
            let b = get_vertex(ix + 1, 0, iz)?;
            let c = get_vertex(ix + 1, 0, iz + 1)?;
            let d = get_vertex(ix, 0, iz + 1)?;
            push_quad(a, b, c, d);
        }
    }
    // +Y (iy = ny)
    for ix in 0..nx {
        for iz in 0..nz {
            let a = get_vertex(ix, ny, iz)?;
            let b = get_vertex(ix, ny, iz + 1)?;
            let c = get_vertex(ix + 1, ny, iz + 1)?;
            let d = get_vertex(ix + 1, ny, iz)?;
            push_quad(a, b, c, d);
        }
    }
    // -X (ix = 0)
    for iy in 0..ny {
        for iz in 0..nz {
            let a = get_vertex(0, iy, iz)?;
            let b = get_vertex(0, iy, iz + 1)?;
            let c = get_vertex(0, iy + 1, iz + 1)?;
            let d = get_vertex(0, iy + 1, iz)?;
            push_quad(a, b, c, d);
        }
    }
    // +X (ix = nx)
    for iy in 0..ny {
        for iz in 0..nz {
            let a = get_vertex(nx, iy, iz)?;
            let b = get_vertex(nx, iy + 1, iz)?;
            let c = get_vertex(nx, iy + 1, iz + 1)?;
            let d = get_vertex(nx, iy, iz + 1)?;
            push_quad(a, b, c, d);
        }
    }

    Ok(TriangleMesh {
        vertices,
        triangles,
    })
}

// ---------------------------------------------------------------------------
// Exact Cylinder tessellation
// ---------------------------------------------------------------------------

fn orthonormal_basis_from_z(z: P3) -> Option<(P3, P3, P3)> {
    let uz = normalize(z)?;
    let seed = if uz[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let ux = normalize(cross(seed, uz))?;
    let uy = normalize(cross(uz, ux))?;
    Some((ux, uy, uz))
}

fn tessellate_cylinder(
    base_center: P3,
    axis: P3,
    radius: f64,
    height: f64,
    capped: bool,
    options: &StlExportOptions,
) -> Result<TriangleMesh, StlExportError> {
    if !finite_p3(base_center)
        || !radius.is_finite()
        || radius <= 0.0
        || !height.is_finite()
        || height <= 0.0
    {
        return Err(StlExportError::InvalidGeometry(
            "cylinder requires finite base_center and positive finite radius/height",
        ));
    }
    let (ux, uy, uz) = orthonormal_basis_from_z(axis).ok_or(StlExportError::InvalidGeometry(
        "cylinder axis is degenerate",
    ))?;

    // Exact half-angle chord formula: tol = R * (1 - cos(dtheta/2)) = 2 * R * sin^2(dtheta/4),
    // avoiding catastrophic cancellation when tol << R.
    let min_floor_rad = options.min_edge_length.map(|min_e| {
        (TAU * radius / min_e)
            .floor()
            .max(3.0)
            .min(MAX_EXPORT_TRIANGLES as f64) as usize
    });
    let min_floor_h = options.min_edge_length.map(|min_e| {
        (height / min_e)
            .floor()
            .max(1.0)
            .min(MAX_EXPORT_TRIANGLES as f64) as usize
    });

    let sin_q = (options.tolerance / (2.0 * radius)).min(1.0).sqrt();
    let dtheta = 4.0 * sin_q.dasin();
    let n_rad_tol_f = if dtheta > 0.0 && dtheta.is_finite() {
        TAU / dtheta
    } else {
        f64::INFINITY
    };
    let mut n_rad = if min_floor_rad.is_some() {
        if n_rad_tol_f.is_finite() && n_rad_tol_f <= MAX_EXPORT_TRIANGLES as f64 {
            (n_rad_tol_f.ceil() as usize).max(8)
        } else {
            MAX_EXPORT_TRIANGLES
        }
    } else {
        bounded_subdiv_from_f64(n_rad_tol_f, MAX_EXPORT_TRIANGLES)?.max(8)
    };
    if let Some(angle_deg) = options.max_angle_deg {
        let need = bounded_subdiv_from_f64(360.0 / angle_deg, MAX_EXPORT_TRIANGLES)?;
        n_rad = n_rad.max(need);
    }
    if let Some(max_e) = options.max_edge_length {
        let need_f = (TAU * radius) / max_e;
        let need = if min_floor_rad.is_some() {
            if need_f.is_finite() && need_f <= MAX_EXPORT_TRIANGLES as f64 {
                (need_f.ceil() as usize).max(3)
            } else {
                MAX_EXPORT_TRIANGLES
            }
        } else {
            bounded_subdiv_from_f64(need_f, MAX_EXPORT_TRIANGLES)?
        };
        n_rad = n_rad.max(need);
    }
    if let Some(cap) = min_floor_rad {
        n_rad = n_rad.min(cap).max(3);
    }

    let mut n_h = 1usize;
    if let Some(max_e) = options.max_edge_length {
        let need_f = height / max_e;
        let need = if min_floor_h.is_some() {
            if need_f.is_finite() && need_f <= MAX_EXPORT_TRIANGLES as f64 {
                (need_f.ceil() as usize).max(1)
            } else {
                MAX_EXPORT_TRIANGLES
            }
        } else {
            bounded_subdiv_from_f64(need_f, MAX_EXPORT_TRIANGLES)?
        };
        n_h = n_h.max(need);
    }
    if let Some(max_ar) = options.max_aspect_ratio {
        let arc_e = TAU * radius / n_rad as f64;
        if arc_e > 0.0 {
            let need_f = height / (arc_e * max_ar);
            let need = if min_floor_h.is_some() {
                if need_f.is_finite() && need_f <= MAX_EXPORT_TRIANGLES as f64 {
                    (need_f.ceil() as usize).max(1)
                } else {
                    MAX_EXPORT_TRIANGLES
                }
            } else {
                bounded_subdiv_from_f64(need_f, MAX_EXPORT_TRIANGLES)?
            };
            n_h = n_h.max(need);
        }
    }
    // Enforce cell diagonal <= max_edge_length as well.
    if let Some(max_e) = options.max_edge_length {
        for _ in 0..MAX_EXPORT_TRIANGLES {
            let chord_r = 2.0 * radius * (PI / n_rad as f64).dsin();
            let dz = height / n_h as f64;
            if chord_r.dhypot(dz) <= max_e {
                break;
            }
            let can_rad = min_floor_rad.is_none_or(|c| n_rad < c);
            let can_h = min_floor_h.is_none_or(|c| n_h < c);
            if chord_r >= dz && can_rad {
                n_rad += 1;
            } else if can_h {
                n_h += 1;
            } else if can_rad {
                n_rad += 1;
            } else {
                break;
            }
            let check = n_h
                .checked_mul(2)
                .and_then(|v| v.checked_add(if capped { 2 } else { 0 }))
                .and_then(|v| v.checked_mul(n_rad))
                .unwrap_or(usize::MAX);
            if check > MAX_EXPORT_TRIANGLES {
                return Err(StlExportError::LimitExceeded(
                    "cylinder tessellation exceeds MAX_EXPORT_TRIANGLES",
                ));
            }
        }
    }
    if let Some(cap) = min_floor_h {
        n_h = n_h.min(cap).max(1);
    }

    let tri_count = n_h
        .checked_mul(2)
        .and_then(|v| v.checked_add(if capped { 2 } else { 0 }))
        .and_then(|v| v.checked_mul(n_rad))
        .ok_or(StlExportError::LimitExceeded(
            "cylinder triangle count overflow",
        ))?;
    if tri_count > MAX_EXPORT_TRIANGLES {
        return Err(StlExportError::LimitExceeded(
            "cylinder tessellation exceeds MAX_EXPORT_TRIANGLES",
        ));
    }

    let mut vertices = Vec::with_capacity((n_h + 1) * n_rad + if capped { 2 } else { 0 });
    for ih in 0..=n_h {
        let z = height * (ih as f64 / n_h as f64);
        let ring_center = add(base_center, scale(uz, z));
        for ir in 0..n_rad {
            let ang = TAU * (ir as f64 / n_rad as f64);
            let radial = add(
                scale(ux, radius * ang.dcos()),
                scale(uy, radius * ang.dsin()),
            );
            vertices.push(add(ring_center, radial));
        }
    }

    let mut triangles = Vec::with_capacity(tri_count);
    for ih in 0..n_h {
        let r0 = ih * n_rad;
        let r1 = (ih + 1) * n_rad;
        for ir in 0..n_rad {
            let next = (ir + 1) % n_rad;
            let v00 = (r0 + ir) as u32;
            let v10 = (r0 + next) as u32;
            let v01 = (r1 + ir) as u32;
            let v11 = (r1 + next) as u32;
            triangles.push([v00, v10, v11]);
            triangles.push([v00, v11, v01]);
        }
    }

    if capped {
        let bottom_center = u32::try_from(vertices.len())
            .map_err(|_| StlExportError::LimitExceeded("vertex index overflow"))?;
        vertices.push(base_center);
        let top_center = u32::try_from(vertices.len())
            .map_err(|_| StlExportError::LimitExceeded("vertex index overflow"))?;
        vertices.push(add(base_center, scale(uz, height)));
        let top_ring = n_h * n_rad;
        for ir in 0..n_rad {
            let next = (ir + 1) % n_rad;
            triangles.push([bottom_center, next as u32, ir as u32]);
            triangles.push([top_center, (top_ring + ir) as u32, (top_ring + next) as u32]);
        }
    }

    Ok(TriangleMesh {
        vertices,
        triangles,
    })
}

// ---------------------------------------------------------------------------
// Exact PlanePatch tessellation
// ---------------------------------------------------------------------------

fn tessellate_plane_patch(
    origin: P3,
    u_axis: P3,
    v_axis: P3,
    options: &StlExportOptions,
) -> Result<TriangleMesh, StlExportError> {
    if !finite_p3(origin) || !finite_p3(u_axis) || !finite_p3(v_axis) {
        return Err(StlExportError::InvalidGeometry(
            "plane patch requires finite origin and axes",
        ));
    }
    if norm(cross(u_axis, v_axis)) <= 1e-15 {
        return Err(StlExportError::InvalidGeometry(
            "plane patch axes must not be collinear or zero",
        ));
    }

    let len_u = norm(u_axis);
    let len_v = norm(v_axis);
    let floor_for = |len: f64| -> Option<usize> {
        options.min_edge_length.map(|min_e| {
            (len / min_e)
                .floor()
                .max(1.0)
                .min(MAX_EXPORT_TRIANGLES as f64) as usize
        })
    };
    let initial_segs = |len: f64| -> Result<usize, StlExportError> {
        let mut n = 1usize;
        if let Some(max_e) = options.max_edge_length {
            let need = bounded_subdiv_from_f64(len / max_e, MAX_EXPORT_TRIANGLES)?;
            n = n.max(need);
        }
        if let Some(cap) = floor_for(len) {
            n = n.min(cap).max(1);
        }
        Ok(n)
    };
    let mut nu = initial_segs(len_u)?;
    let mut nv = initial_segs(len_v)?;
    if let Some(max_e) = options.max_edge_length {
        for _ in 0..MAX_EXPORT_TRIANGLES {
            let du = len_u / nu as f64;
            let dv = len_v / nv as f64;
            if du.dhypot(dv) <= max_e {
                break;
            }
            let can_u = floor_for(len_u).is_none_or(|c| nu < c);
            let can_v = floor_for(len_v).is_none_or(|c| nv < c);
            if du >= dv && can_u {
                nu += 1;
            } else if can_v {
                nv += 1;
            } else if can_u {
                nu += 1;
            } else {
                break;
            }
            if nu
                .checked_mul(nv)
                .and_then(|n| n.checked_mul(2))
                .unwrap_or(usize::MAX)
                > MAX_EXPORT_TRIANGLES
            {
                return Err(StlExportError::LimitExceeded(
                    "plane patch tessellation exceeds MAX_EXPORT_TRIANGLES",
                ));
            }
        }
    }
    if let Some(max_ar) = options.max_aspect_ratio {
        for _ in 0..MAX_EXPORT_TRIANGLES {
            let du = len_u / nu as f64;
            let dv = len_v / nv as f64;
            let short = du.min(dv);
            if short <= 1e-15 || (du.dhypot(dv) / short) <= max_ar {
                break;
            }
            let can_u = floor_for(len_u).is_none_or(|c| nu < c);
            let can_v = floor_for(len_v).is_none_or(|c| nv < c);
            if du >= dv && can_u {
                nu += 1;
            } else if can_v {
                nv += 1;
            } else {
                break;
            }
            if nu
                .checked_mul(nv)
                .and_then(|n| n.checked_mul(2))
                .unwrap_or(usize::MAX)
                > MAX_EXPORT_TRIANGLES
            {
                return Err(StlExportError::LimitExceeded(
                    "plane patch tessellation exceeds MAX_EXPORT_TRIANGLES",
                ));
            }
        }
    }

    let tri_count =
        nu.checked_mul(nv)
            .and_then(|n| n.checked_mul(2))
            .ok_or(StlExportError::LimitExceeded(
                "plane patch triangle count overflow",
            ))?;
    if tri_count > MAX_EXPORT_TRIANGLES {
        return Err(StlExportError::LimitExceeded(
            "plane patch tessellation exceeds MAX_EXPORT_TRIANGLES",
        ));
    }

    let mut vertices = Vec::with_capacity((nu + 1) * (nv + 1));
    for iv in 0..=nv {
        let fv = iv as f64 / nv as f64;
        for iu in 0..=nu {
            let fu = iu as f64 / nu as f64;
            vertices.push(add(origin, add(scale(u_axis, fu), scale(v_axis, fv))));
        }
    }
    let stride = nu + 1;
    let mut triangles = Vec::with_capacity(tri_count);
    for iv in 0..nv {
        for iu in 0..nu {
            let v00 = (iv * stride + iu) as u32;
            let v10 = (iv * stride + iu + 1) as u32;
            let v01 = ((iv + 1) * stride + iu) as u32;
            let v11 = ((iv + 1) * stride + iu + 1) as u32;
            triangles.push([v00, v10, v11]);
            triangles.push([v00, v11, v01]);
        }
    }

    Ok(TriangleMesh {
        vertices,
        triangles,
    })
}

// ---------------------------------------------------------------------------
// General parametric / NURBS / openNURBS surface record tessellation
// ---------------------------------------------------------------------------

trait ParametricSurface {
    fn domain(&self, dir: usize) -> Result<(f64, f64), StlExportError>;
    fn is_closed(&self, dir: usize) -> Result<bool, StlExportError>;
    fn knots(&self, dir: usize) -> Vec<f64>;
    fn point(&self, u: f64, v: f64) -> Result<P3, StlExportError>;
    fn normal(&self, u: f64, v: f64) -> Result<P3, StlExportError>;
}

struct NurbsAdapter(SurfaceRecord);

impl ParametricSurface for NurbsAdapter {
    fn domain(&self, dir: usize) -> Result<(f64, f64), StlExportError> {
        Ok(nurbs_domain(&self.0, dir))
    }

    fn is_closed(&self, dir: usize) -> Result<bool, StlExportError> {
        Ok(surface_is_closed(&self.0, dir))
    }

    fn knots(&self, dir: usize) -> Vec<f64> {
        self.0.knots[dir].clone()
    }

    fn point(&self, u: f64, v: f64) -> Result<P3, StlExportError> {
        nurbs_point_at(&self.0, u, v)
            .map_err(|_| StlExportError::InvalidGeometry("NURBS surface evaluation declined"))
    }

    fn normal(&self, u: f64, v: f64) -> Result<P3, StlExportError> {
        nurbs_normal_at(&self.0, u, v)
            .map_err(|_| StlExportError::InvalidGeometry("NURBS surface normal declined"))
    }
}

struct AnalyticAdapter(Analytic);

impl ParametricSurface for AnalyticAdapter {
    fn domain(&self, dir: usize) -> Result<(f64, f64), StlExportError> {
        self.0
            .domain(dir)
            .map_err(|_| StlExportError::UnsupportedSurfaceRecord)
    }

    fn is_closed(&self, dir: usize) -> Result<bool, StlExportError> {
        self.0
            .is_closed(dir)
            .map_err(|_| StlExportError::UnsupportedSurfaceRecord)
    }

    fn knots(&self, _dir: usize) -> Vec<f64> {
        Vec::new()
    }

    fn point(&self, u: f64, v: f64) -> Result<P3, StlExportError> {
        self.0
            .point(u, v)
            .map_err(|_| StlExportError::InvalidGeometry("analytic surface evaluation declined"))
    }

    fn normal(&self, u: f64, v: f64) -> Result<P3, StlExportError> {
        self.0
            .normal(u, v)
            .map_err(|_| StlExportError::InvalidGeometry("analytic surface normal declined"))
    }
}

fn initial_param_grid(
    dom: (f64, f64),
    knots: &[f64],
    min_spans: usize,
) -> Result<Vec<f64>, StlExportError> {
    let (d0, d1) = dom;
    let span = d1 - d0;
    let sep_tol = 1e-12 * span;
    let mut interior = Vec::new();
    for &k in knots {
        if k.is_finite() && k > d0 + sep_tol && k < d1 - sep_tol {
            interior.push(k);
        }
    }
    interior.sort_by(|a, b| a.total_cmp(b));
    interior.dedup_by(|a, b| (*a - *b).abs() <= sep_tol);

    let mut params = Vec::with_capacity(interior.len() + 2);
    params.push(d0);
    params.extend(interior);
    params.push(d1);

    if params.len() > MAX_UV_GRID_DIM {
        return Err(StlExportError::LimitExceeded(
            "initial surface knot grid exceeds MAX_UV_GRID_DIM",
        ));
    }

    while params.len() <= min_spans {
        let needed = params.len().saturating_mul(2).saturating_sub(1);
        if needed > MAX_UV_GRID_DIM {
            break;
        }
        let mut next = Vec::with_capacity(needed);
        let mut grew = false;
        for w in params.windows(2) {
            if let [a, b] = *w {
                next.push(a);
                let mid = 0.5 * (a + b);
                if mid > a && mid < b {
                    next.push(mid);
                    grew = true;
                }
            }
        }
        if let Some(&last) = params.last() {
            next.push(last);
        }
        if !grew {
            break;
        }
        params = next;
    }
    Ok(params)
}

fn check_uv_grid_budget(nu: usize, nv: usize) -> Result<(), StlExportError> {
    let tris =
        nu.checked_mul(nv)
            .and_then(|c| c.checked_mul(2))
            .ok_or(StlExportError::LimitExceeded(
                "surface grid triangle count overflow",
            ))?;
    if tris > MAX_EXPORT_TRIANGLES {
        return Err(StlExportError::LimitExceeded(
            "surface tessellation exceeds MAX_EXPORT_TRIANGLES",
        ));
    }
    Ok(())
}

fn tessellate_parametric(
    surf: &dyn ParametricSurface,
    options: &StlExportOptions,
) -> Result<TriangleMesh, StlExportError> {
    let du = surf.domain(0)?;
    let dv = surf.domain(1)?;
    if !du.0.is_finite()
        || !du.1.is_finite()
        || !dv.0.is_finite()
        || !dv.1.is_finite()
        || du.0 >= du.1
        || dv.0 >= dv.1
    {
        return Err(StlExportError::InvalidGeometry(
            "surface parameter domain is invalid",
        ));
    }
    let closed_u = surf.is_closed(0)?;
    let closed_v = surf.is_closed(1)?;

    let mut us = initial_param_grid(du, &surf.knots(0), 4)?;
    let mut vs = initial_param_grid(dv, &surf.knots(1), 4)?;
    check_uv_grid_budget(us.len().saturating_sub(1), vs.len().saturating_sub(1))?;

    let max_angle_rad = options.max_angle_deg.map(|d| d.to_radians());
    let mut converged = false;

    for _round in 0..MAX_REFINE_ROUNDS {
        let nu = us.len().saturating_sub(1);
        let nv = vs.len().saturating_sub(1);
        check_uv_grid_budget(nu, nv)?;
        let mut pts = Vec::with_capacity((nu + 1) * (nv + 1));
        let mut nrms = Vec::with_capacity((nu + 1) * (nv + 1));
        for &v in &vs {
            for &u in &us {
                pts.push(surf.point(u, v)?);
                nrms.push(surf.normal(u, v)?);
            }
        }
        let stride = nu + 1;
        let mut split_u = vec![false; nu];
        let mut split_v = vec![false; nv];

        for j in 0..nv {
            let v0 = *vs.get(j).ok_or(StlExportError::InvalidGeometry("v0"))?;
            let v1 = *vs.get(j + 1).ok_or(StlExportError::InvalidGeometry("v1"))?;
            let vm = 0.5 * (v0 + v1);
            for i in 0..nu {
                let u0 = *us.get(i).ok_or(StlExportError::InvalidGeometry("u0"))?;
                let u1 = *us.get(i + 1).ok_or(StlExportError::InvalidGeometry("u1"))?;
                let um = 0.5 * (u0 + u1);

                let idx00 = j * stride + i;
                let idx10 = j * stride + i + 1;
                let idx01 = (j + 1) * stride + i;
                let idx11 = (j + 1) * stride + i + 1;

                let p00 = *pts
                    .get(idx00)
                    .ok_or(StlExportError::InvalidGeometry("p00"))?;
                let p10 = *pts
                    .get(idx10)
                    .ok_or(StlExportError::InvalidGeometry("p10"))?;
                let p01 = *pts
                    .get(idx01)
                    .ok_or(StlExportError::InvalidGeometry("p01"))?;
                let p11 = *pts
                    .get(idx11)
                    .ok_or(StlExportError::InvalidGeometry("p11"))?;

                let edge_u = dist(p00, p10).max(dist(p01, p11));
                let edge_v = dist(p00, p01).max(dist(p10, p11));

                let can_split_u = options.min_edge_length.is_none_or(|min_e| edge_u > min_e);
                let can_split_v = options.min_edge_length.is_none_or(|min_e| edge_v > min_e);

                if can_split_u {
                    let pm_bottom = surf.point(um, v0)?;
                    let pm_top = surf.point(um, v1)?;
                    let dev_u = point_to_segment_dist(pm_bottom, p00, p10)
                        .max(point_to_segment_dist(pm_top, p01, p11));
                    if dev_u > options.tolerance {
                        if let Some(flag) = split_u.get_mut(i) {
                            *flag = true;
                        }
                    }
                    if let Some(max_e) = options.max_edge_length {
                        if edge_u > max_e {
                            if let Some(flag) = split_u.get_mut(i) {
                                *flag = true;
                            }
                        }
                    }
                }

                if can_split_v {
                    let pm_left = surf.point(u0, vm)?;
                    let pm_right = surf.point(u1, vm)?;
                    let dev_v = point_to_segment_dist(pm_left, p00, p01)
                        .max(point_to_segment_dist(pm_right, p10, p11));
                    if dev_v > options.tolerance {
                        if let Some(flag) = split_v.get_mut(j) {
                            *flag = true;
                        }
                    }
                    if let Some(max_e) = options.max_edge_length {
                        if edge_v > max_e {
                            if let Some(flag) = split_v.get_mut(j) {
                                *flag = true;
                            }
                        }
                    }
                }

                if can_split_u || can_split_v {
                    let pc = surf.point(um, vm)?;
                    let diag1 = dist(p00, p11);
                    let diag2 = dist(p10, p01);
                    let sel_diag = diag1.min(diag2);
                    let (c0, c1) = if diag1 <= diag2 {
                        (
                            closest_point_on_triangle(pc, p00, p10, p11),
                            closest_point_on_triangle(pc, p00, p11, p01),
                        )
                    } else {
                        (
                            closest_point_on_triangle(pc, p00, p10, p01),
                            closest_point_on_triangle(pc, p10, p11, p01),
                        )
                    };
                    let center_dev = dist(pc, c0).min(dist(pc, c1));
                    let diag_exceeded = options
                        .max_edge_length
                        .is_some_and(|max_e| sel_diag > max_e);
                    if center_dev > options.tolerance || diag_exceeded {
                        if can_split_u {
                            if let Some(flag) = split_u.get_mut(i) {
                                *flag = true;
                            }
                        }
                        if can_split_v {
                            if let Some(flag) = split_v.get_mut(j) {
                                *flag = true;
                            }
                        }
                    }
                }

                if let Some(max_rad) = max_angle_rad {
                    let n00 = *nrms
                        .get(idx00)
                        .ok_or(StlExportError::InvalidGeometry("n00"))?;
                    let n10 = *nrms
                        .get(idx10)
                        .ok_or(StlExportError::InvalidGeometry("n10"))?;
                    let n01 = *nrms
                        .get(idx01)
                        .ok_or(StlExportError::InvalidGeometry("n01"))?;
                    let n11 = *nrms
                        .get(idx11)
                        .ok_or(StlExportError::InvalidGeometry("n11"))?;
                    let cos_lim = max_rad.dcos();
                    let angle_exceeded = |na: P3, nb: P3| -> bool {
                        norm_sq(na) > 1e-24 && norm_sq(nb) > 1e-24 && dot(na, nb) < cos_lim
                    };
                    if can_split_u && (angle_exceeded(n00, n10) || angle_exceeded(n01, n11)) {
                        if let Some(flag) = split_u.get_mut(i) {
                            *flag = true;
                        }
                    }
                    if can_split_v && (angle_exceeded(n00, n01) || angle_exceeded(n10, n11)) {
                        if let Some(flag) = split_v.get_mut(j) {
                            *flag = true;
                        }
                    }
                }

                if let Some(max_ar) = options.max_aspect_ratio {
                    if can_split_u && edge_v > 1e-12 && edge_u > edge_v * max_ar {
                        if let Some(flag) = split_u.get_mut(i) {
                            *flag = true;
                        }
                    }
                    if can_split_v && edge_u > 1e-12 && edge_v > edge_u * max_ar {
                        if let Some(flag) = split_v.get_mut(j) {
                            *flag = true;
                        }
                    }
                }
            }
        }

        let u_splits = split_u.iter().filter(|&&b| b).count();
        let v_splits = split_v.iter().filter(|&&b| b).count();
        if u_splits == 0 && v_splits == 0 {
            converged = true;
            break;
        }

        if u_splits > 0 {
            let next_len = us
                .len()
                .checked_add(u_splits)
                .ok_or(StlExportError::LimitExceeded("u grid size overflow"))?;
            if next_len > MAX_UV_GRID_DIM {
                return Err(StlExportError::LimitExceeded(
                    "surface U refinement exceeds MAX_UV_GRID_DIM before meeting constraints",
                ));
            }
            let mut next_u = Vec::with_capacity(next_len);
            for (i, &u) in us.iter().enumerate() {
                next_u.push(u);
                if i < nu && split_u.get(i).copied().unwrap_or(false) {
                    if let Some(&u_next) = us.get(i + 1) {
                        let mid = 0.5 * (u + u_next);
                        if !(mid > u && mid < u_next) {
                            return Err(StlExportError::LimitExceeded(
                                "surface U span cannot be subdivided further in f64",
                            ));
                        }
                        next_u.push(mid);
                    }
                }
            }
            us = next_u;
        }
        if v_splits > 0 {
            let next_len = vs
                .len()
                .checked_add(v_splits)
                .ok_or(StlExportError::LimitExceeded("v grid size overflow"))?;
            if next_len > MAX_UV_GRID_DIM {
                return Err(StlExportError::LimitExceeded(
                    "surface V refinement exceeds MAX_UV_GRID_DIM before meeting constraints",
                ));
            }
            let mut next_v = Vec::with_capacity(next_len);
            for (j, &v) in vs.iter().enumerate() {
                next_v.push(v);
                if j < nv && split_v.get(j).copied().unwrap_or(false) {
                    if let Some(&v_next) = vs.get(j + 1) {
                        let mid = 0.5 * (v + v_next);
                        if !(mid > v && mid < v_next) {
                            return Err(StlExportError::LimitExceeded(
                                "surface V span cannot be subdivided further in f64",
                            ));
                        }
                        next_v.push(mid);
                    }
                }
            }
            vs = next_v;
        }
    }

    if !converged {
        return Err(StlExportError::LimitExceeded(
            "surface tessellation did not converge within MAX_REFINE_ROUNDS",
        ));
    }

    let nu = us.len().saturating_sub(1);
    let nv = vs.len().saturating_sub(1);
    check_uv_grid_budget(nu, nv)?;
    let eff_u = if closed_u && nu >= 3 { nu } else { nu + 1 };
    let eff_v = if closed_v && nv >= 3 { nv } else { nv + 1 };

    // Sample all unique grid points before assigning pole/seam vertex IDs.
    let mut grid_pts: Vec<Vec<P3>> = Vec::with_capacity(nv + 1);
    for &v in &vs {
        let mut row = Vec::with_capacity(nu + 1);
        for &u in &us {
            let p = surf.point(u, v)?;
            if !finite_p3(p) {
                return Err(StlExportError::InvalidGeometry(
                    "surface point evaluated to non-finite coordinates",
                ));
            }
            row.push(p);
        }
        grid_pts.push(row);
    }

    let row_is_pole = |row_idx: usize| -> bool {
        let Some(row) = grid_pts.get(row_idx) else {
            return false;
        };
        let Some(&p0) = row.first() else {
            return false;
        };
        row.iter().all(|&p| dist(p, p0) <= 1e-10)
    };
    let col_is_pole = |col_idx: usize| -> bool {
        let Some(&p0) = grid_pts.first().and_then(|r| r.get(col_idx)) else {
            return false;
        };
        grid_pts
            .iter()
            .all(|r| r.get(col_idx).is_some_and(|&p| dist(p, p0) <= 1e-10))
    };

    let pole_v0 = row_is_pole(0);
    let pole_v1 = row_is_pole(nv);
    let pole_u0 = col_is_pole(0);
    let pole_u1 = col_is_pole(nu);

    let mut vertices: Vec<P3> = Vec::with_capacity(eff_u * eff_v);
    let bit_key = |p: P3| -> (u64, u64, u64) {
        let canon = |v: f64| if v == 0.0 { 0u64 } else { v.to_bits() };
        (canon(p[0]), canon(p[1]), canon(p[2]))
    };
    let mut point_ids: HashMap<(u64, u64, u64), u32> = HashMap::new();
    let mut grid_ids: Vec<Vec<u32>> = vec![vec![0; nu + 1]; nv + 1];

    for j in 0..=nv {
        for i in 0..=nu {
            let j_eff = if pole_v0 && j == 0 {
                0
            } else if pole_v1 && j == nv {
                nv
            } else if closed_v && nv >= 3 && j == nv {
                0
            } else {
                j
            };
            let i_eff = if pole_u0 && i == 0 {
                0
            } else if pole_u1 && i == nu {
                nu
            } else if closed_u && nu >= 3 && i == nu {
                0
            } else {
                i
            };
            let pole_reuse = (pole_v0 && j == 0 && i > 0)
                || (pole_v1 && j == nv && i > 0)
                || (pole_u0 && i == 0 && j > 0)
                || (pole_u1 && i == nu && j > 0);
            if pole_reuse {
                let ref_j = if (pole_u0 && i == 0) || (pole_u1 && i == nu) {
                    0
                } else {
                    j
                };
                let ref_i = if (pole_v0 && j == 0) || (pole_v1 && j == nv) {
                    0
                } else {
                    i
                };
                let existing = *grid_ids
                    .get(ref_j)
                    .and_then(|row| row.get(ref_i))
                    .ok_or(StlExportError::InvalidGeometry("pole index"))?;
                if let Some(cell) = grid_ids.get_mut(j).and_then(|row| row.get_mut(i)) {
                    *cell = existing;
                }
                continue;
            }
            if j_eff < j || i_eff < i {
                let existing = *grid_ids
                    .get(j_eff)
                    .and_then(|row| row.get(i_eff))
                    .ok_or(StlExportError::InvalidGeometry("seam index"))?;
                if let Some(cell) = grid_ids.get_mut(j).and_then(|row| row.get_mut(i)) {
                    *cell = existing;
                }
                continue;
            }
            let p = *grid_pts
                .get(j)
                .and_then(|row| row.get(i))
                .ok_or(StlExportError::InvalidGeometry("grid point"))?;
            let bk = bit_key(p);
            let vid = match point_ids.get(&bk) {
                Some(&existing) => existing,
                None => {
                    let id = u32::try_from(vertices.len())
                        .map_err(|_| StlExportError::LimitExceeded("vertex index overflow"))?;
                    vertices.push(p);
                    point_ids.insert(bk, id);
                    id
                }
            };
            if let Some(cell) = grid_ids.get_mut(j).and_then(|row| row.get_mut(i)) {
                *cell = vid;
            }
        }
    }

    let mut triangles = Vec::with_capacity(nu * nv * 2);
    for j in 0..nv {
        for i in 0..nu {
            let a = *grid_ids
                .get(j)
                .and_then(|r| r.get(i))
                .ok_or(StlExportError::InvalidGeometry("grid a"))?;
            let b = *grid_ids
                .get(j)
                .and_then(|r| r.get(i + 1))
                .ok_or(StlExportError::InvalidGeometry("grid b"))?;
            let c = *grid_ids
                .get(j + 1)
                .and_then(|r| r.get(i + 1))
                .ok_or(StlExportError::InvalidGeometry("grid c"))?;
            let d = *grid_ids
                .get(j + 1)
                .and_then(|r| r.get(i))
                .ok_or(StlExportError::InvalidGeometry("grid d"))?;

            let pa = *vertices
                .get(a as usize)
                .ok_or(StlExportError::InvalidGeometry("pa"))?;
            let pb = *vertices
                .get(b as usize)
                .ok_or(StlExportError::InvalidGeometry("pb"))?;
            let pc = *vertices
                .get(c as usize)
                .ok_or(StlExportError::InvalidGeometry("pc"))?;
            let pd = *vertices
                .get(d as usize)
                .ok_or(StlExportError::InvalidGeometry("pd"))?;

            let mut push_tri = |x: u32, y: u32, z: u32| {
                if x != y && y != z && z != x {
                    triangles.push([x, y, z]);
                }
            };

            if dist(pa, pc) <= dist(pb, pd) {
                push_tri(a, b, c);
                push_tri(a, c, d);
            } else {
                push_tri(a, b, d);
                push_tri(b, c, d);
            }
        }
    }

    if triangles.len() > MAX_EXPORT_TRIANGLES {
        return Err(StlExportError::LimitExceeded(
            "surface tessellation exceeds MAX_EXPORT_TRIANGLES",
        ));
    }

    Ok(TriangleMesh {
        vertices,
        triangles,
    })
}

fn tessellate_nurbs(
    order: [usize; 2],
    count: [usize; 2],
    knots_u: &[f64],
    knots_v: &[f64],
    cvs: &[f64],
    rational: bool,
    options: &StlExportOptions,
) -> Result<TriangleMesh, StlExportError> {
    if order[0] < 2 || order[1] < 2 || count[0] < order[0] || count[1] < order[1] {
        return Err(StlExportError::InvalidGeometry("invalid NURBS order/count"));
    }
    let expected_ku = order[0]
        .checked_add(count[0])
        .and_then(|n| n.checked_sub(2))
        .ok_or(StlExportError::LimitExceeded("knot count overflow"))?;
    let expected_kv = order[1]
        .checked_add(count[1])
        .and_then(|n| n.checked_sub(2))
        .ok_or(StlExportError::LimitExceeded("knot count overflow"))?;
    let cv_dim = if rational { 4 } else { 3 };
    let expected_cvs = count[0]
        .checked_mul(count[1])
        .and_then(|n| n.checked_mul(cv_dim))
        .ok_or(StlExportError::LimitExceeded("CV count overflow"))?;
    if knots_u.len() != expected_ku || knots_v.len() != expected_kv || cvs.len() != expected_cvs {
        return Err(StlExportError::InvalidGeometry(
            "NURBS knot or CV array length mismatch",
        ));
    }
    let record = SurfaceRecord {
        order,
        count,
        rational,
        knots: [knots_u.to_vec(), knots_v.to_vec()],
        cvs: cvs.to_vec(),
    };
    if !surface_is_valid(&record) {
        return Err(StlExportError::InvalidGeometry(
            "NURBS surface failed validity check",
        ));
    }
    let adapter = NurbsAdapter(record);
    tessellate_parametric(&adapter, options)
}

fn tessellate_encoded_record(
    bytes: &[u8],
    options: &StlExportOptions,
) -> Result<TriangleMesh, StlExportError> {
    let cleaned = without_user_data(bytes).ok_or(StlExportError::UnsupportedSurfaceRecord)?;
    if let Some(analytic) = surface_record::read(&cleaned) {
        let adapter = AnalyticAdapter(analytic);
        return tessellate_parametric(&adapter, options);
    }
    if let Some(nurbs) = read_surface(&cleaned) {
        if !surface_is_valid(&nurbs) {
            return Err(StlExportError::InvalidGeometry(
                "decoded NURBS surface is invalid",
            ));
        }
        let adapter = NurbsAdapter(nurbs);
        return tessellate_parametric(&adapter, options);
    }
    Err(StlExportError::UnsupportedSurfaceRecord)
}

fn validate_document_mesh(mesh: &TriangleMesh) -> Result<TriangleMesh, StlExportError> {
    if mesh.triangles.is_empty() {
        return Err(StlExportError::InvalidGeometry(
            "document mesh has no triangles",
        ));
    }
    if mesh.triangles.len() > MAX_EXPORT_TRIANGLES {
        return Err(StlExportError::LimitExceeded(
            "document mesh exceeds MAX_EXPORT_TRIANGLES",
        ));
    }
    for &p in &mesh.vertices {
        if !finite_p3(p) || !p.iter().all(|v| (*v as f32).is_finite()) {
            return Err(StlExportError::InvalidGeometry(
                "document mesh has non-finite or out-of-range f32 vertex",
            ));
        }
    }
    for &[a, b, c] in &mesh.triangles {
        if a as usize >= mesh.vertices.len()
            || b as usize >= mesh.vertices.len()
            || c as usize >= mesh.vertices.len()
        {
            return Err(StlExportError::InvalidGeometry(
                "document mesh triangle index out of bounds",
            ));
        }
    }
    Ok(mesh.clone())
}

// ---------------------------------------------------------------------------
// Public tessellation, export, round-trip, and deviation API
// ---------------------------------------------------------------------------

/// Tessellate one exact geometry object at the requested tolerances and controls.
///
/// Notice that this takes `&ExactGeometry`, never any attached `viewport_mesh`:
/// export tessellation is structurally decoupled from display proxies.
pub fn tessellate_exact(
    geometry: &ExactGeometry,
    options: &StlExportOptions,
) -> Result<TriangleMesh, StlExportError> {
    options.validate()?;
    match geometry {
        ExactGeometry::Sphere { center, radius } => tessellate_sphere(*center, *radius, options),
        ExactGeometry::Box {
            origin,
            x_axis,
            y_axis,
            z_axis,
            size,
        } => tessellate_box(*origin, *x_axis, *y_axis, *z_axis, *size, options),
        ExactGeometry::Cylinder {
            base_center,
            axis,
            radius,
            height,
            capped,
        } => tessellate_cylinder(*base_center, *axis, *radius, *height, *capped, options),
        ExactGeometry::PlanePatch {
            origin,
            u_axis,
            v_axis,
        } => tessellate_plane_patch(*origin, *u_axis, *v_axis, options),
        ExactGeometry::NurbsSurface {
            order,
            count,
            knots_u,
            knots_v,
            cvs,
            rational,
        } => tessellate_nurbs(*order, *count, knots_u, knots_v, cvs, *rational, options),
        ExactGeometry::EncodedSurfaceRecord { bytes } => tessellate_encoded_record(bytes, options),
        ExactGeometry::DocumentMesh(mesh) => validate_document_mesh(mesh),
    }
}

/// Prepare an STL export plan by tessellating every object from exact geometry
/// and analyzing closedness of each resulting mesh.
pub fn prepare_export(
    objects: &[ExportObject],
    options: &StlExportOptions,
) -> Result<StlExportPlan, StlExportError> {
    options.validate()?;
    if objects.is_empty() {
        return Err(StlExportError::EmptySelection);
    }
    if objects.len() > MAX_EXPORT_OBJECTS {
        return Err(StlExportError::LimitExceeded(
            "selected object count exceeds MAX_EXPORT_OBJECTS",
        ));
    }

    let mut object_reports = Vec::with_capacity(objects.len());
    let mut flat_coords = Vec::new();
    let mut total_triangles = 0usize;
    let mut total_open_edge_count = 0usize;
    let mut total_non_manifold_edge_count = 0usize;
    let mut has_open_meshes = false;

    for obj in objects {
        let _ignored_proxy = &obj.viewport_mesh;
        let mesh = tessellate_exact(&obj.geometry, options)?;
        let (f64_open, f64_nm, f64_closed) = analyze_mesh_closedness(&mesh)?;
        let (open_edge_count, non_manifold_edge_count, is_closed) = if matches!(
            options.file_type,
            StlFileType::Binary
        ) {
            let quantized_verts: Vec<P3> = mesh
                .vertices
                .iter()
                .map(|&[x, y, z]| [x as f32 as f64, y as f32 as f64, z as f32 as f64])
                .collect();
            for &p in &quantized_verts {
                if !finite_p3(p) {
                    return Err(StlExportError::InvalidGeometry(
                        "mesh vertex overflows binary STL float32 range",
                    ));
                }
            }
            let qmesh = TriangleMesh {
                vertices: quantized_verts,
                triangles: mesh.triangles.clone(),
            };
            let (q_open, q_nm, q_closed) = analyze_mesh_closedness(&qmesh)?;
            if f64_closed && !q_closed {
                return Err(StlExportError::InvalidGeometry(
                    "mesh loses closedness at binary STL float32 precision",
                ));
            }
            let any_collapsed = mesh.triangles.iter().any(|&[a, b, c]| {
                    let va = mesh.vertices.get(a as usize);
                    let vb = mesh.vertices.get(b as usize);
                    let vc = mesh.vertices.get(c as usize);
                    let qa = qmesh.vertices.get(a as usize);
                    let qb = qmesh.vertices.get(b as usize);
                    let qc = qmesh.vertices.get(c as usize);
                    matches!((va, vb, vc, qa, qb, qc), (Some(va), Some(vb), Some(vc), Some(qa), Some(qb), Some(qc)) if va != vb && vb != vc && vc != va && (qa == qb || qb == qc || qc == qa))
                });
            if any_collapsed {
                return Err(StlExportError::InvalidGeometry(
                    "mesh facets collapse at binary STL float32 precision",
                ));
            }
            (
                q_open.max(f64_open),
                q_nm.max(f64_nm),
                q_closed && f64_closed,
            )
        } else {
            (f64_open, f64_nm, f64_closed)
        };
        let tri_count = mesh.triangles.len();
        total_triangles =
            total_triangles
                .checked_add(tri_count)
                .ok_or(StlExportError::LimitExceeded(
                    "total triangle count overflow",
                ))?;
        if total_triangles > MAX_EXPORT_TRIANGLES {
            return Err(StlExportError::LimitExceeded(
                "combined export exceeds MAX_EXPORT_TRIANGLES",
            ));
        }
        if !is_closed {
            has_open_meshes = true;
            total_open_edge_count = total_open_edge_count.saturating_add(open_edge_count);
            total_non_manifold_edge_count =
                total_non_manifold_edge_count.saturating_add(non_manifold_edge_count);
        }
        let coords = mesh.to_flat_coords()?;
        flat_coords.extend_from_slice(&coords);
        object_reports.push(ObjectMeshReport {
            name: obj.name.clone(),
            triangle_count: tri_count,
            vertex_count: mesh.vertices.len(),
            open_edge_count,
            non_manifold_edge_count,
            is_closed,
        });
    }

    Ok(StlExportPlan {
        header_comment: options.header_comment(),
        units_label: options.units_label.clone(),
        file_type: options.file_type,
        object_reports,
        has_open_meshes,
        total_open_edge_count,
        total_non_manifold_edge_count,
        total_triangles,
        flat_coords,
    })
}

/// Tessellate selected exact objects, enforce `export_open_objects`, and encode STL bytes.
pub fn export_stl(
    objects: &[ExportObject],
    options: &StlExportOptions,
) -> Result<StlExportResult, StlExportError> {
    let plan = prepare_export(objects, options)?;
    if plan.has_open_meshes && !options.export_open_objects {
        return Err(StlExportError::OpenObjectsDisallowed {
            open_objects: plan
                .open_object_names()
                .into_iter()
                .map(str::to_owned)
                .collect(),
            total_open_edges: plan.total_open_edge_count,
        });
    }
    plan.encode()
}

/// Decode binary or ASCII STL bytes back into triangles via `crate::stl`.
pub fn round_trip_read_stl(stl_bytes: &[u8]) -> Result<Vec<[P3; 3]>, StlExportError> {
    let flat = stl::decode_stl_triangles(stl_bytes).map_err(StlExportError::DecodeFailed)?;
    if !flat.len().is_multiple_of(9) {
        return Err(StlExportError::DecodeFailed(-2));
    }
    let mut tris = Vec::with_capacity(flat.len() / 9);
    for chunk in flat.chunks_exact(9) {
        if let &[ax, ay, az, bx, by, bz, cx, cy, cz] = chunk {
            tris.push([[ax, ay, az], [bx, by, bz], [cx, cy, cz]]);
        }
    }
    Ok(tris)
}

/// Extract the trimmed header comment from either a binary or ASCII STL buffer.
pub fn extract_stl_header_comment(stl_bytes: &[u8]) -> Option<String> {
    if stl_bytes.len() >= 84 {
        let count = u32::from_le_bytes(stl_bytes[80..84].try_into().ok()?) as usize;
        if count.checked_mul(50).and_then(|n| 84usize.checked_add(n)) == Some(stl_bytes.len()) {
            let hdr = stl_bytes.get(..80)?;
            let text = String::from_utf8_lossy(hdr).trim().to_owned();
            return Some(text);
        }
    }
    let first_line = stl_bytes
        .split(|&b| b == b'\n' || b == b'\r')
        .find(|line| !line.trim_ascii().is_empty())?;
    let trimmed = first_line.trim_ascii();
    if trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case(b"solid") {
        let rest = trimmed[5..].trim_ascii();
        return Some(String::from_utf8_lossy(rest).into_owned());
    }
    None
}

/// Measure vertex and chordal deviation of a triangle list against an exact surface.
pub fn measure_exact_deviation(
    geometry: &ExactGeometry,
    triangles: &[[P3; 3]],
) -> Result<DeviationReport, StlExportError> {
    if triangles.is_empty() {
        return Err(StlExportError::InvalidGeometry("no triangles to measure"));
    }
    match geometry {
        ExactGeometry::Sphere { center, radius } => {
            if !finite_p3(*center) || !radius.is_finite() || *radius <= 0.0 {
                return Err(StlExportError::InvalidGeometry("invalid sphere"));
            }
            let mut max_vertex_error = 0.0_f64;
            let mut max_chord_deviation = 0.0_f64;
            for &[a, b, c] in triangles {
                for v in [a, b, c] {
                    let verr = (dist(v, *center) - *radius).abs();
                    if verr > max_vertex_error {
                        max_vertex_error = verr;
                    }
                }
                let closest = closest_point_on_triangle(*center, a, b, c);
                let d_closest = (*radius - dist(closest, *center)).abs();
                if d_closest > max_chord_deviation {
                    max_chord_deviation = d_closest;
                }
                let ab_mid = scale(add(a, b), 0.5);
                let bc_mid = scale(add(b, c), 0.5);
                let ca_mid = scale(add(c, a), 0.5);
                let centroid = scale(add(a, add(b, c)), 1.0 / 3.0);
                for p in [ab_mid, bc_mid, ca_mid, centroid] {
                    let d = (*radius - dist(p, *center)).abs();
                    if d > max_chord_deviation {
                        max_chord_deviation = d;
                    }
                }
            }
            Ok(DeviationReport {
                max_vertex_error,
                max_chord_deviation,
            })
        }
        ExactGeometry::PlanePatch {
            origin,
            u_axis,
            v_axis,
        } => {
            let normal = normalize(cross(*u_axis, *v_axis))
                .ok_or(StlExportError::InvalidGeometry("degenerate plane"))?;
            let mut max_vertex_error = 0.0_f64;
            let mut max_chord_deviation = 0.0_f64;
            for &[a, b, c] in triangles {
                for v in [a, b, c] {
                    let d = dot(sub(v, *origin), normal).abs();
                    max_vertex_error = max_vertex_error.max(d);
                    max_chord_deviation = max_chord_deviation.max(d);
                }
            }
            Ok(DeviationReport {
                max_vertex_error,
                max_chord_deviation,
            })
        }
        _ => Err(StlExportError::InvalidGeometry(
            "exact analytical deviation measurement is implemented for Sphere and PlanePatch",
        )),
    }
}
