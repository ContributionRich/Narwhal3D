//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact structural, topological, and mesh validity diagnostics for `Check` (#976).
//!
//! All NURBS curve/surface, trim loop, and B-rep topology checks execute strictly
//! on the exact geometric and topological model supplied in [`ObjectGeometryInput`].
//! A viewport `display_proxy` mesh attached to an exact object is NEVER used to
//! evaluate or mask exact geometry validity; it participates only in
//! master/proxy identity coherence verification.

use crate::detmath::DetMath;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

/// Maximum supported NURBS degree (matches `nearest::MAX_ORDER - 1`).
pub const MAX_DEGREE: usize = 31;
/// Maximum control points accepted for a single NURBS curve.
pub const MAX_CURVE_CVS: usize = 1 << 20;
/// Maximum control points (`count_u * count_v`) accepted for a single NURBS surface.
pub const MAX_SURFACE_CVS: usize = crate::nurbs_record::MAX_SURFACE_CVS;
/// Maximum vertices accepted in a single mesh check.
pub const MAX_MESH_VERTICES: usize = 1_000_000;
/// Maximum faces accepted in a single mesh check.
pub const MAX_MESH_FACES: usize = 1_000_000;
/// Default geometric tolerance for loop closure, degeneracy, and area checks.
pub const DEFAULT_TOLERANCE: f64 = 1.0e-6;

/// UV surface parameter axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KnotAxis {
    U,
    V,
}

/// Exact location of a reported structural problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProblemLocation {
    Object,
    ControlPoint {
        index: usize,
    },
    SurfaceControlPoint {
        u: usize,
        v: usize,
    },
    Knot {
        index: usize,
    },
    SurfaceKnot {
        axis: KnotAxis,
        index: usize,
    },
    Face {
        face_index: usize,
    },
    TrimLoop {
        face_index: usize,
        loop_index: usize,
    },
    Trim {
        face_index: usize,
        loop_index: usize,
        trim_index: usize,
        edge_index: usize,
    },
    Edge {
        edge_index: usize,
    },
    MeshVertex {
        vertex_index: usize,
    },
    MeshFace {
        face_index: usize,
    },
    MeshEdge {
        v0: usize,
        v1: usize,
    },
    Mesh,
}

impl ProblemLocation {
    /// Format the location concisely for readable text reports.
    pub fn format_label(self) -> String {
        match self {
            Self::Object => "object".to_string(),
            Self::ControlPoint { index } => format!("control_point[{index}]"),
            Self::SurfaceControlPoint { u, v } => format!("control_point[{u},{v}]"),
            Self::Knot { index } => format!("knot[{index}]"),
            Self::SurfaceKnot {
                axis: KnotAxis::U,
                index,
            } => format!("u_knot[{index}]"),
            Self::SurfaceKnot {
                axis: KnotAxis::V,
                index,
            } => format!("v_knot[{index}]"),
            Self::Face { face_index } => format!("face[{face_index}]"),
            Self::TrimLoop {
                face_index,
                loop_index,
            } => format!("face[{face_index}].loop[{loop_index}]"),
            Self::Trim {
                face_index,
                loop_index,
                trim_index,
                edge_index,
            } => format!(
                "face[{face_index}].loop[{loop_index}].trim[{trim_index}] (edge[{edge_index}])"
            ),
            Self::Edge { edge_index } => format!("edge[{edge_index}]"),
            Self::MeshVertex { vertex_index } => format!("vertex[{vertex_index}]"),
            Self::MeshFace { face_index } => format!("face[{face_index}]"),
            Self::MeshEdge { v0, v1 } => format!("edge[{v0}->{v1}]"),
            Self::Mesh => "mesh".to_string(),
        }
    }
}

/// Classification of a structural, topological, coherence, or mesh defect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProblemKind {
    InvalidDegree,
    InvalidControlPointCount,
    InvalidKnotCount,
    InvalidKnotMultiplicity,
    NonFiniteKnot,
    DecreasingKnot,
    DegenerateDomain,
    NonFiniteCoordinate,
    NonPositiveWeight,
    EmptyBrep,
    EmptyTrimLoop,
    InvalidTolerance,
    InvalidEdgeReference,
    InvalidFaceReference,
    TrimLoopGap,
    InvalidTrimLoopOrientation,
    DegenerateTrimLoop,
    NakedEdge,
    NonManifoldEdge,
    OrphanEdge,
    InconsistentEdgeAdjacency,
    NotClosed,
    IncoherentMasterProxy,
    DegenerateMeshFace,
    InvalidMeshVertexIndex,
    DuplicateMeshFace,
    MeshNakedEdge,
    MeshNonManifoldEdge,
    InconsistentMeshNormals,
    DisjointMeshComponents,
    UnusedVertex,
    ResourceLimitExceeded,
}

/// One detected structural problem on an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructuralProblem {
    pub kind: ProblemKind,
    pub location: ProblemLocation,
    pub message: String,
}

/// A NURBS control point in Euclidean coordinates plus rational weight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlPoint {
    pub xyz: [f64; 3],
    pub weight: f64,
}

impl ControlPoint {
    /// Construct a non-rational control point with unit weight.
    pub const fn non_rational(xyz: [f64; 3]) -> Self {
        Self { xyz, weight: 1.0 }
    }

    /// Construct a rational control point with explicit Euclidean coordinates and weight.
    pub const fn rational(xyz: [f64; 3], weight: f64) -> Self {
        Self { xyz, weight }
    }
}

/// Exact NURBS curve payload in openNURBS knot convention (`cv_count + degree - 1` knots).
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsCurveInput {
    pub degree: usize,
    pub rational: bool,
    pub knots: Vec<f64>,
    pub control_points: Vec<ControlPoint>,
}

/// Exact NURBS surface payload in openNURBS knot convention (`count + degree - 1` knots per axis).
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsSurfaceInput {
    pub degree_u: usize,
    pub degree_v: usize,
    pub count_u: usize,
    pub count_v: usize,
    pub rational: bool,
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    /// Row-major `count_u * count_v` control points, index `(i * count_v + j)`.
    pub control_points: Vec<ControlPoint>,
}

/// Intended topological orientation of a trim loop in face UV parameter space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopOrientation {
    /// Counter-clockwise in UV parameter space (positive signed area).
    Outer,
    /// Clockwise in UV parameter space (negative signed area).
    Inner,
    /// Orientation sign unconstrained, though area must remain non-degenerate.
    Unspecified,
}

/// One oriented trim segment within a [`TrimLoopInput`].
///
/// `start_3d`/`end_3d` and `start_uv`/`end_uv` are the oriented start and end points
/// along the loop traversal direction.
#[derive(Clone, Debug, PartialEq)]
pub struct TrimEdgeInput {
    pub edge_index: usize,
    pub reversed: bool,
    pub start_3d: [f64; 3],
    pub end_3d: [f64; 3],
    pub start_uv: [f64; 2],
    pub end_uv: [f64; 2],
    pub tolerance: f64,
    pub curve_3d: Option<NurbsCurveInput>,
}

/// One closed trim loop on a [`BrepFaceInput`].
#[derive(Clone, Debug, PartialEq)]
pub struct TrimLoopInput {
    pub loop_index: usize,
    pub orientation: LoopOrientation,
    pub trims: Vec<TrimEdgeInput>,
    pub tolerance: Option<f64>,
    /// Optional exact 2D UV signed area computed from curved pcurves.
    /// When `None`, the straight chord shoelace area over trim endpoints is used.
    pub uv_signed_area: Option<f64>,
}

/// One exact face of a [`BrepInput`].
#[derive(Clone, Debug, PartialEq)]
pub struct BrepFaceInput {
    pub face_index: usize,
    pub surface: NurbsSurfaceInput,
    pub loops: Vec<TrimLoopInput>,
    pub face_tolerance: Option<f64>,
}

/// One exact topological edge of a [`BrepInput`].
#[derive(Clone, Debug, PartialEq)]
pub struct BrepEdgeInput {
    pub edge_index: usize,
    pub adjacent_faces: Vec<usize>,
    pub curve_3d: Option<NurbsCurveInput>,
    pub tolerance: f64,
}

/// Exact B-rep model payload.
#[derive(Clone, Debug, PartialEq)]
pub struct BrepInput {
    pub claimed_closed: bool,
    pub faces: Vec<BrepFaceInput>,
    pub edges: Vec<BrepEdgeInput>,
}

/// Polygonal mesh payload (for actual mesh objects, or as an ignored display proxy).
#[derive(Clone, Debug, PartialEq)]
pub struct MeshInput {
    pub vertices: Vec<[f64; 3]>,
    pub faces: Vec<Vec<usize>>,
}

/// Authoritative geometry carried by an object being checked.
#[derive(Clone, Debug, PartialEq)]
pub enum ObjectGeometryInput {
    NurbsCurve(NurbsCurveInput),
    NurbsSurface(NurbsSurfaceInput),
    Brep(BrepInput),
    Mesh(MeshInput),
}

/// Complete input describing one object to validate.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckObjectInput {
    pub object_id: Option<[u8; 16]>,
    pub name: String,
    pub geometry: ObjectGeometryInput,
    /// Master ID claimed by a viewport display proxy, if present.
    pub claimed_master_id: Option<[u8; 16]>,
    /// Authoritative master ID expected for this object, if present.
    pub expected_master_id: Option<[u8; 16]>,
    /// Optional viewport display proxy mesh. NEVER used to validate exact geometry.
    pub display_proxy: Option<MeshInput>,
}

/// Options controlling which check categories run and at what tolerance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CheckOptions {
    pub check_nurbs: bool,
    pub check_trims: bool,
    pub check_brep_topology: bool,
    pub check_master_coherence: bool,
    pub check_mesh: bool,
    pub tolerance: f64,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            check_nurbs: true,
            check_trims: true,
            check_brep_topology: true,
            check_master_coherence: true,
            check_mesh: true,
            tolerance: DEFAULT_TOLERANCE,
        }
    }
}

/// Validity report for a single checked object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectCheckReport {
    pub object_id: Option<[u8; 16]>,
    pub name: String,
    pub valid: bool,
    pub problems: Vec<StructuralProblem>,
}

/// Aggregate validity report across all checked objects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckReport {
    pub objects: Vec<ObjectCheckReport>,
    pub valid_count: usize,
    pub invalid_count: usize,
}

impl CheckReport {
    /// True when every checked object has zero structural problems.
    pub fn is_all_valid(&self) -> bool {
        self.invalid_count == 0
    }

    /// Format a readable plain-text report suitable for display, clipboard copy, or saving.
    pub fn format_text(&self) -> String {
        let mut out = String::new();
        let total = self.objects.len();
        let _ = writeln!(
            out,
            "Check Report: {total} object(s) checked ({} valid, {} invalid)",
            self.valid_count, self.invalid_count
        );
        for obj in &self.objects {
            let status = if obj.valid { "valid" } else { "invalid" };
            let display_name = if obj.name.is_empty() {
                "<unnamed>"
            } else {
                obj.name.as_str()
            };
            if obj.valid {
                let _ = writeln!(out, "- {display_name}: {status}");
            } else {
                let _ = writeln!(
                    out,
                    "- {display_name}: {status} ({} problem(s))",
                    obj.problems.len()
                );
                for problem in &obj.problems {
                    let _ = writeln!(
                        out,
                        "    [{}] {}",
                        problem.location.format_label(),
                        problem.message
                    );
                }
            }
        }
        out
    }
}

fn push_problem(
    problems: &mut Vec<StructuralProblem>,
    kind: ProblemKind,
    location: ProblemLocation,
    message: impl Into<String>,
) {
    problems.push(StructuralProblem {
        kind,
        location,
        message: message.into(),
    });
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> Option<f64> {
    if !a.iter().chain(b.iter()).all(|v| v.is_finite()) {
        return None;
    }
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    let d = (dx * dx + dy * dy + dz * dz).sqrt();
    d.is_finite().then_some(d)
}

fn dist2(a: [f64; 2], b: [f64; 2]) -> Option<f64> {
    if !a.iter().chain(b.iter()).all(|v| v.is_finite()) {
        return None;
    }
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let d = dx.dhypot(dy);
    d.is_finite().then_some(d)
}

fn check_knot_vector(
    knots: &[f64],
    degree: usize,
    cv_count: usize,
    axis: Option<KnotAxis>,
    context_prefix: &str,
    problems: &mut Vec<StructuralProblem>,
) {
    let make_loc = |index: usize| match axis {
        Some(ax) => ProblemLocation::SurfaceKnot { axis: ax, index },
        None => ProblemLocation::Knot { index },
    };
    let axis_label = match axis {
        Some(KnotAxis::U) => "U ",
        Some(KnotAxis::V) => "V ",
        None => "",
    };

    let valid_degree = (1..=MAX_DEGREE).contains(&degree);
    if valid_degree && cv_count > degree {
        if let Some(expected) = cv_count.checked_add(degree).and_then(|v| v.checked_sub(1)) {
            if knots.len() != expected {
                push_problem(
                    problems,
                    ProblemKind::InvalidKnotCount,
                    make_loc(0),
                    format!(
                        "{context_prefix}{axis_label}knot count mismatch: expected {expected}, got {}",
                        knots.len()
                    ),
                );
            }
        } else {
            push_problem(
                problems,
                ProblemKind::ResourceLimitExceeded,
                make_loc(0),
                format!("{context_prefix}{axis_label}knot count overflow"),
            );
        }
    }

    let mut all_finite = true;
    for (idx, &k) in knots.iter().enumerate() {
        if !k.is_finite() {
            all_finite = false;
            push_problem(
                problems,
                ProblemKind::NonFiniteKnot,
                make_loc(idx),
                format!("{context_prefix}{axis_label}knot at index {idx} is non-finite"),
            );
        }
    }

    let mut all_non_decreasing = true;
    for (idx, window) in knots.windows(2).enumerate() {
        let [prev, curr] = [window[0], window[1]];
        let knot_idx = idx + 1;
        if prev.is_finite() && curr.is_finite() && curr < prev {
            all_non_decreasing = false;
            push_problem(
                problems,
                ProblemKind::DecreasingKnot,
                make_loc(knot_idx),
                format!(
                    "{context_prefix}{axis_label}knot vector decreases at knot index {knot_idx}: {curr} < {prev}"
                ),
            );
        }
    }

    if valid_degree && cv_count > degree && all_finite && all_non_decreasing {
        if let Some(expected) = cv_count.checked_add(degree).and_then(|v| v.checked_sub(1)) {
            if knots.len() == expected {
                // Check knot multiplicities (openNURBS max multiplicity is `degree`).
                let mut run_start = 0usize;
                while let Some(&val) = knots.get(run_start) {
                    let mut run_end = run_start + 1;
                    while knots.get(run_end).is_some_and(|&v| v == val) {
                        run_end += 1;
                    }
                    let mult = run_end - run_start;
                    if mult > degree {
                        push_problem(
                            problems,
                            ProblemKind::InvalidKnotMultiplicity,
                            make_loc(run_start + degree),
                            format!(
                                "{context_prefix}{axis_label}knot value {val} at index {} has multiplicity {mult} exceeding degree {degree}",
                                run_start + degree
                            ),
                        );
                    }
                    run_start = run_end;
                }

                // Check non-empty domain and non-empty boundary spans.
                if let (Some(&d0), Some(&d1)) = (knots.get(degree - 1), knots.get(cv_count - 1)) {
                    if d1 <= d0 {
                        push_problem(
                            problems,
                            ProblemKind::DegenerateDomain,
                            make_loc(degree - 1),
                            format!(
                                "{context_prefix}{axis_label}parameter domain is degenerate: [{d0}, {d1}]"
                            ),
                        );
                    } else {
                        if let Some(&first_next) = knots.get(degree) {
                            if first_next <= d0 {
                                push_problem(
                                    problems,
                                    ProblemKind::DegenerateDomain,
                                    make_loc(degree),
                                    format!(
                                        "{context_prefix}{axis_label}first active knot span is empty at knot index {degree}"
                                    ),
                                );
                            }
                        }
                        if let Some(&last_prev) = knots.get(cv_count - 2) {
                            if d1 <= last_prev {
                                push_problem(
                                    problems,
                                    ProblemKind::DegenerateDomain,
                                    make_loc(cv_count - 1),
                                    format!(
                                        "{context_prefix}{axis_label}last active knot span is empty at knot index {}",
                                        cv_count - 1
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

fn check_control_point(
    cp: &ControlPoint,
    location: ProblemLocation,
    context_prefix: &str,
    problems: &mut Vec<StructuralProblem>,
) {
    if !cp.xyz.iter().all(|v| v.is_finite()) {
        push_problem(
            problems,
            ProblemKind::NonFiniteCoordinate,
            location,
            format!("{context_prefix}control point has non-finite coordinates"),
        );
    }
    if !cp.weight.is_finite() || cp.weight <= 0.0 {
        push_problem(
            problems,
            ProblemKind::NonPositiveWeight,
            location,
            format!(
                "{context_prefix}control point has invalid non-positive or non-finite weight {}",
                cp.weight
            ),
        );
    }
}

fn check_nurbs_curve_with_prefix(
    curve: &NurbsCurveInput,
    context_prefix: &str,
    problems: &mut Vec<StructuralProblem>,
) {
    let degree_valid = (1..=MAX_DEGREE).contains(&curve.degree);
    if !degree_valid {
        push_problem(
            problems,
            ProblemKind::InvalidDegree,
            ProblemLocation::Object,
            format!(
                "{context_prefix}NURBS degree {} is outside valid bounds [1, {MAX_DEGREE}]",
                curve.degree
            ),
        );
    }
    let cv_count = curve.control_points.len();
    let max_knots = MAX_CURVE_CVS.saturating_add(MAX_DEGREE);
    if cv_count > MAX_CURVE_CVS || curve.knots.len() > max_knots {
        push_problem(
            problems,
            ProblemKind::ResourceLimitExceeded,
            ProblemLocation::Object,
            format!(
                "{context_prefix}curve payload exceeds resource limits (cvs={cv_count}, knots={})",
                curve.knots.len()
            ),
        );
        return;
    }
    if degree_valid && cv_count <= curve.degree {
        let min_req = curve.degree + 1;
        push_problem(
            problems,
            ProblemKind::InvalidControlPointCount,
            ProblemLocation::Object,
            format!(
                "{context_prefix}control point count {cv_count} is below minimum {min_req} for degree {}",
                curve.degree
            ),
        );
    }

    for (idx, cp) in curve.control_points.iter().enumerate() {
        check_control_point(
            cp,
            ProblemLocation::ControlPoint { index: idx },
            context_prefix,
            problems,
        );
    }

    check_knot_vector(
        &curve.knots,
        curve.degree,
        cv_count,
        None,
        context_prefix,
        problems,
    );
}

fn check_nurbs_surface_with_prefix(
    surface: &NurbsSurfaceInput,
    face_index: Option<usize>,
    problems: &mut Vec<StructuralProblem>,
) {
    let prefix = match face_index {
        Some(f) => format!("face[{f}]: "),
        None => String::new(),
    };
    let obj_loc = match face_index {
        Some(face_index) => ProblemLocation::Face { face_index },
        None => ProblemLocation::Object,
    };

    let degree_u_valid = (1..=MAX_DEGREE).contains(&surface.degree_u);
    let degree_v_valid = (1..=MAX_DEGREE).contains(&surface.degree_v);
    if !degree_u_valid {
        push_problem(
            problems,
            ProblemKind::InvalidDegree,
            obj_loc,
            format!(
                "{prefix}surface U degree {} is outside valid bounds [1, {MAX_DEGREE}]",
                surface.degree_u
            ),
        );
    }
    if !degree_v_valid {
        push_problem(
            problems,
            ProblemKind::InvalidDegree,
            obj_loc,
            format!(
                "{prefix}surface V degree {} is outside valid bounds [1, {MAX_DEGREE}]",
                surface.degree_v
            ),
        );
    }

    let max_knots = MAX_SURFACE_CVS.saturating_add(MAX_DEGREE);
    if surface.control_points.len() > MAX_SURFACE_CVS
        || surface.knots_u.len() > max_knots
        || surface.knots_v.len() > max_knots
    {
        push_problem(
            problems,
            ProblemKind::ResourceLimitExceeded,
            obj_loc,
            format!(
                "{prefix}surface payload exceeds resource limits (cvs={}, knots_u={}, knots_v={})",
                surface.control_points.len(),
                surface.knots_u.len(),
                surface.knots_v.len()
            ),
        );
        return;
    }

    if degree_u_valid && surface.count_u <= surface.degree_u {
        let min_req = surface.degree_u + 1;
        push_problem(
            problems,
            ProblemKind::InvalidControlPointCount,
            obj_loc,
            format!(
                "{prefix}surface U control point count {} is below minimum {min_req} for degree {}",
                surface.count_u, surface.degree_u
            ),
        );
    }
    if degree_v_valid && surface.count_v <= surface.degree_v {
        let min_req = surface.degree_v + 1;
        push_problem(
            problems,
            ProblemKind::InvalidControlPointCount,
            obj_loc,
            format!(
                "{prefix}surface V control point count {} is below minimum {min_req} for degree {}",
                surface.count_v, surface.degree_v
            ),
        );
    }

    match surface.count_u.checked_mul(surface.count_v) {
        Some(expected_grid) => {
            if expected_grid > MAX_SURFACE_CVS {
                push_problem(
                    problems,
                    ProblemKind::ResourceLimitExceeded,
                    obj_loc,
                    format!(
                        "{prefix}surface control point grid {expected_grid} exceeds {MAX_SURFACE_CVS}"
                    ),
                );
                return;
            }
            if surface.control_points.len() != expected_grid {
                push_problem(
                    problems,
                    ProblemKind::InvalidControlPointCount,
                    obj_loc,
                    format!(
                        "{prefix}surface control point count {} does not match grid {}x{} ({expected_grid})",
                        surface.control_points.len(),
                        surface.count_u,
                        surface.count_v
                    ),
                );
            }
        }
        None => {
            push_problem(
                problems,
                ProblemKind::ResourceLimitExceeded,
                obj_loc,
                format!("{prefix}surface control point grid count overflows"),
            );
            return;
        }
    }

    for (idx, cp) in surface.control_points.iter().enumerate() {
        let (u, v) = match idx.checked_div(surface.count_v) {
            Some(row) => (row, idx % surface.count_v),
            None => (idx, 0),
        };
        let loc = match face_index {
            Some(face_index) => ProblemLocation::Face { face_index },
            None => ProblemLocation::SurfaceControlPoint { u, v },
        };
        check_control_point(cp, loc, &prefix, problems);
    }

    check_knot_vector(
        &surface.knots_u,
        surface.degree_u,
        surface.count_u,
        Some(KnotAxis::U),
        &prefix,
        problems,
    );
    check_knot_vector(
        &surface.knots_v,
        surface.degree_v,
        surface.count_v,
        Some(KnotAxis::V),
        &prefix,
        problems,
    );
}

fn check_trim_loop(
    face_index: usize,
    trim_loop: &TrimLoopInput,
    edge_ids: &HashMap<usize, usize>,
    face_tol: f64,
    options: &CheckOptions,
    problems: &mut Vec<StructuralProblem>,
) {
    let check_trims = options.check_trims;
    let check_brep_topology = options.check_brep_topology;
    let check_nurbs = options.check_nurbs;
    let loop_index = trim_loop.loop_index;
    let loop_loc = ProblemLocation::TrimLoop {
        face_index,
        loop_index,
    };

    let eff_tol = match trim_loop.tolerance {
        Some(t) => {
            if !t.is_finite() || t <= 0.0 {
                if check_trims {
                    push_problem(
                        problems,
                        ProblemKind::InvalidTolerance,
                        loop_loc,
                        format!("face[{face_index}] loop[{loop_index}] has invalid tolerance {t}"),
                    );
                }
                face_tol
            } else {
                t
            }
        }
        None => face_tol,
    };

    if trim_loop.trims.is_empty() {
        if check_trims {
            push_problem(
                problems,
                ProblemKind::EmptyTrimLoop,
                loop_loc,
                format!("face[{face_index}] loop[{loop_index}] contains no trims"),
            );
        }
        return;
    }

    for (t_idx, trim) in trim_loop.trims.iter().enumerate() {
        let trim_loc = ProblemLocation::Trim {
            face_index,
            loop_index,
            trim_index: t_idx,
            edge_index: trim.edge_index,
        };
        if (check_trims || check_brep_topology) && !edge_ids.contains_key(&trim.edge_index) {
            push_problem(
                problems,
                ProblemKind::InvalidEdgeReference,
                trim_loc,
                format!(
                    "face[{face_index}] loop[{loop_index}] trim[{t_idx}] references missing edge {}",
                    trim.edge_index
                ),
            );
        }
        if check_trims {
            if !trim.tolerance.is_finite() || trim.tolerance < 0.0 {
                push_problem(
                    problems,
                    ProblemKind::InvalidTolerance,
                    trim_loc,
                    format!(
                        "face[{face_index}] loop[{loop_index}] trim[{t_idx}] has invalid tolerance {}",
                        trim.tolerance
                    ),
                );
            }
            if !trim.start_3d.iter().all(|v| v.is_finite())
                || !trim.end_3d.iter().all(|v| v.is_finite())
            {
                push_problem(
                    problems,
                    ProblemKind::NonFiniteCoordinate,
                    trim_loc,
                    format!(
                        "face[{face_index}] loop[{loop_index}] trim[{t_idx}] has non-finite 3D endpoints"
                    ),
                );
            }
            if !trim.start_uv.iter().all(|v| v.is_finite())
                || !trim.end_uv.iter().all(|v| v.is_finite())
            {
                push_problem(
                    problems,
                    ProblemKind::NonFiniteCoordinate,
                    trim_loc,
                    format!(
                        "face[{face_index}] loop[{loop_index}] trim[{t_idx}] has non-finite UV endpoints"
                    ),
                );
            }
        }
        if check_nurbs {
            if let Some(curve) = &trim.curve_3d {
                let prefix = format!("face[{face_index}] loop[{loop_index}] trim[{t_idx}]: ");
                check_nurbs_curve_with_prefix(curve, &prefix, problems);
            }
        }
    }

    if !check_trims {
        return;
    }

    // Check trim loop closure gaps in both 3D and UV parameter space.
    let n = trim_loop.trims.len();
    for (t_idx, curr) in trim_loop.trims.iter().enumerate() {
        let Some(next) = trim_loop.trims.get((t_idx + 1) % n) else {
            continue;
        };
        let trim_loc = ProblemLocation::Trim {
            face_index,
            loop_index,
            trim_index: t_idx,
            edge_index: curr.edge_index,
        };
        let gap_tol = eff_tol;
        if let Some(gap_3d) = dist3(curr.end_3d, next.start_3d) {
            if gap_3d > gap_tol {
                push_problem(
                    problems,
                    ProblemKind::TrimLoopGap,
                    trim_loc,
                    format!(
                        "face[{face_index}] loop[{loop_index}] trim[{t_idx}] has 3D closure gap {gap_3d:.6e} exceeding tolerance {gap_tol:.6e}"
                    ),
                );
            }
        }
        if let Some(gap_uv) = dist2(curr.end_uv, next.start_uv) {
            if gap_uv > gap_tol {
                push_problem(
                    problems,
                    ProblemKind::TrimLoopGap,
                    trim_loc,
                    format!(
                        "face[{face_index}] loop[{loop_index}] trim[{t_idx}] has UV closure gap {gap_uv:.6e} exceeding tolerance {gap_tol:.6e}"
                    ),
                );
            }
        }
    }

    // Check UV parameter-space signed area and orientation.
    if let Some(exact_area) = trim_loop.uv_signed_area {
        if !exact_area.is_finite() {
            push_problem(
                problems,
                ProblemKind::DegenerateTrimLoop,
                loop_loc,
                format!(
                    "face[{face_index}] loop[{loop_index}] has non-finite UV area ({exact_area})"
                ),
            );
        } else {
            check_uv_area_sign(
                face_index,
                loop_index,
                loop_loc,
                trim_loop.orientation,
                exact_area,
                eff_tol,
                true,
                problems,
            );
        }
        return;
    }

    let mut area2 = 0.0_f64;
    let mut all_uv_finite = true;
    for trim in &trim_loop.trims {
        if !trim.start_uv.iter().all(|v| v.is_finite())
            || !trim.end_uv.iter().all(|v| v.is_finite())
        {
            all_uv_finite = false;
            break;
        }
        area2 += trim.start_uv[0] * trim.end_uv[1] - trim.end_uv[0] * trim.start_uv[1];
    }
    if all_uv_finite && area2.is_finite() {
        let signed_area = 0.5 * area2;
        let straight_polygon = trim_loop.trims.len() >= 3
            && !trim_loop
                .trims
                .iter()
                .any(|t| t.curve_3d.as_ref().is_some_and(|c| c.degree > 1));
        check_uv_area_sign(
            face_index,
            loop_index,
            loop_loc,
            trim_loop.orientation,
            signed_area,
            eff_tol,
            straight_polygon,
            problems,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn check_uv_area_sign(
    face_index: usize,
    loop_index: usize,
    loop_loc: ProblemLocation,
    orientation: LoopOrientation,
    signed_area: f64,
    eff_tol: f64,
    flag_zero_area: bool,
    problems: &mut Vec<StructuralProblem>,
) {
    if signed_area.abs() <= eff_tol * eff_tol {
        if flag_zero_area {
            push_problem(
                problems,
                ProblemKind::DegenerateTrimLoop,
                loop_loc,
                format!(
                    "face[{face_index}] loop[{loop_index}] has degenerate UV area ({signed_area:.6e})"
                ),
            );
        }
    } else {
        match orientation {
            LoopOrientation::Outer if signed_area <= 0.0 => {
                push_problem(
                    problems,
                    ProblemKind::InvalidTrimLoopOrientation,
                    loop_loc,
                    format!(
                        "face[{face_index}] loop[{loop_index}] outer loop is clockwise in UV (signed area {signed_area:.6e})"
                    ),
                );
            }
            LoopOrientation::Inner if signed_area >= 0.0 => {
                push_problem(
                    problems,
                    ProblemKind::InvalidTrimLoopOrientation,
                    loop_loc,
                    format!(
                        "face[{face_index}] loop[{loop_index}] inner hole loop is counter-clockwise in UV (signed area {signed_area:.6e})"
                    ),
                );
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
struct TrimUseRecord {
    face_index: usize,
    canon_start_3d: [f64; 3],
    canon_end_3d: [f64; 3],
}

fn check_brep(
    brep: &BrepInput,
    options: &CheckOptions,
    model_tol: f64,
    problems: &mut Vec<StructuralProblem>,
) {
    if brep.faces.is_empty() {
        push_problem(
            problems,
            ProblemKind::EmptyBrep,
            ProblemLocation::Object,
            "B-rep contains zero faces",
        );
    }

    let mut face_pos_by_id: HashMap<usize, usize> = HashMap::with_capacity(brep.faces.len());
    for (pos, face) in brep.faces.iter().enumerate() {
        face_pos_by_id.entry(face.face_index).or_insert(pos);
    }

    let mut edge_pos_by_id: HashMap<usize, usize> = HashMap::with_capacity(brep.edges.len());
    for (pos, edge) in brep.edges.iter().enumerate() {
        edge_pos_by_id.entry(edge.edge_index).or_insert(pos);
    }

    let mut edge_trim_uses: BTreeMap<usize, Vec<TrimUseRecord>> = BTreeMap::new();

    for face in &brep.faces {
        let face_idx = face.face_index;
        let face_tol = match face.face_tolerance {
            Some(t) => {
                if !t.is_finite() || t <= 0.0 {
                    push_problem(
                        problems,
                        ProblemKind::InvalidTolerance,
                        ProblemLocation::Face {
                            face_index: face_idx,
                        },
                        format!("face[{face_idx}] has invalid tolerance {t}"),
                    );
                    model_tol
                } else {
                    t
                }
            }
            None => model_tol,
        };

        if options.check_nurbs {
            check_nurbs_surface_with_prefix(&face.surface, Some(face_idx), problems);
        }

        if face.loops.is_empty() && options.check_trims {
            push_problem(
                problems,
                ProblemKind::EmptyTrimLoop,
                ProblemLocation::Face {
                    face_index: face_idx,
                },
                format!("face[{face_idx}] has no trim loops"),
            );
        }

        for trim_loop in &face.loops {
            for trim in &trim_loop.trims {
                let (canon_start_3d, canon_end_3d) = if trim.reversed {
                    (trim.end_3d, trim.start_3d)
                } else {
                    (trim.start_3d, trim.end_3d)
                };
                edge_trim_uses
                    .entry(trim.edge_index)
                    .or_default()
                    .push(TrimUseRecord {
                        face_index: face_idx,
                        canon_start_3d,
                        canon_end_3d,
                    });
            }
            check_trim_loop(
                face_idx,
                trim_loop,
                &edge_pos_by_id,
                face_tol,
                options,
                problems,
            );
        }
    }

    if options.check_nurbs {
        for edge in &brep.edges {
            if let Some(curve) = &edge.curve_3d {
                let prefix = format!("edge[{}]: ", edge.edge_index);
                check_nurbs_curve_with_prefix(curve, &prefix, problems);
            }
        }
    }

    if options.check_brep_topology {
        let mut naked_edges: Vec<(usize, usize)> = Vec::new();
        let mut non_manifold_edges: Vec<(usize, usize)> = Vec::new();
        let mut mismatched_edges = 0usize;

        for edge in &brep.edges {
            let edge_idx = edge.edge_index;
            let edge_loc = ProblemLocation::Edge {
                edge_index: edge_idx,
            };

            if !edge.tolerance.is_finite() || edge.tolerance < 0.0 {
                push_problem(
                    problems,
                    ProblemKind::InvalidTolerance,
                    edge_loc,
                    format!("edge[{edge_idx}] has invalid tolerance {}", edge.tolerance),
                );
            }

            for &adj_face in &edge.adjacent_faces {
                if !face_pos_by_id.contains_key(&adj_face) {
                    push_problem(
                        problems,
                        ProblemKind::InvalidFaceReference,
                        edge_loc,
                        format!(
                            "edge[{edge_idx}] claims adjacent face {adj_face} which is missing from B-rep faces"
                        ),
                    );
                }
            }

            let trim_uses = edge_trim_uses
                .get(&edge_idx)
                .map(Vec::as_slice)
                .unwrap_or(&[]);

            if !edge.adjacent_faces.is_empty() {
                let mut declared_sorted = edge.adjacent_faces.clone();
                declared_sorted.sort_unstable();
                let mut trim_face_ids: Vec<usize> =
                    trim_uses.iter().map(|u| u.face_index).collect();
                trim_face_ids.sort_unstable();
                if declared_sorted != trim_face_ids {
                    push_problem(
                        problems,
                        ProblemKind::InconsistentEdgeAdjacency,
                        edge_loc,
                        format!(
                            "edge[{edge_idx}] adjacent face list {declared_sorted:?} disagrees with face trims {trim_face_ids:?}"
                        ),
                    );
                }
            }

            if trim_uses.len() >= 2 {
                let edge_tol = if edge.tolerance.is_finite() && edge.tolerance > 0.0 {
                    edge.tolerance.max(model_tol)
                } else {
                    model_tol
                };
                if let Some(first) = trim_uses.first() {
                    for other in &trim_uses[1..] {
                        let d_start = dist3(first.canon_start_3d, other.canon_start_3d);
                        let d_end = dist3(first.canon_end_3d, other.canon_end_3d);
                        let coincides = match (d_start, d_end) {
                            (Some(ds), Some(de)) => ds <= edge_tol && de <= edge_tol,
                            _ => false,
                        };
                        if !coincides {
                            mismatched_edges += 1;
                            push_problem(
                                problems,
                                ProblemKind::InconsistentEdgeAdjacency,
                                edge_loc,
                                format!(
                                    "edge[{edge_idx}] incident trims on face[{}] and face[{}] do not coincide in 3D within tolerance {edge_tol:.6e}",
                                    first.face_index, other.face_index
                                ),
                            );
                            break;
                        }
                    }
                }
            }

            let use_count = if !trim_uses.is_empty() {
                trim_uses.len()
            } else {
                edge.adjacent_faces
                    .iter()
                    .filter(|&&adj| face_pos_by_id.contains_key(&adj))
                    .count()
            };

            match use_count {
                0 => {
                    push_problem(
                        problems,
                        ProblemKind::OrphanEdge,
                        edge_loc,
                        format!("edge[{edge_idx}] has no adjacent faces"),
                    );
                }
                1 => {
                    let only_face = trim_uses
                        .first()
                        .map(|u| u.face_index)
                        .or_else(|| {
                            edge.adjacent_faces
                                .iter()
                                .copied()
                                .find(|&adj| face_pos_by_id.contains_key(&adj))
                        })
                        .unwrap_or(0);
                    naked_edges.push((edge_idx, only_face));
                    push_problem(
                        problems,
                        ProblemKind::NakedEdge,
                        edge_loc,
                        format!("edge[{edge_idx}] is naked (adjacent only to face[{only_face}])"),
                    );
                }
                2 => {
                    // Valid manifold shared edge (including seam edge used twice by one periodic face).
                }
                n => {
                    non_manifold_edges.push((edge_idx, n));
                    push_problem(
                        problems,
                        ProblemKind::NonManifoldEdge,
                        edge_loc,
                        format!("edge[{edge_idx}] is non-manifold ({n} adjacent trim uses)"),
                    );
                }
            }
        }

        if brep.claimed_closed
            && (!naked_edges.is_empty()
                || !non_manifold_edges.is_empty()
                || mismatched_edges > 0
                || brep.faces.is_empty())
        {
            push_problem(
                problems,
                ProblemKind::NotClosed,
                ProblemLocation::Object,
                format!(
                    "B-rep claims to be closed but is not airtight ({} naked edge(s), {} non-manifold edge(s), {mismatched_edges} disconnected edge(s))",
                    naked_edges.len(),
                    non_manifold_edges.len()
                ),
            );
        }
    }
}

fn check_master_coherence(
    object: &CheckObjectInput,
    registered_masters: &HashSet<[u8; 16]>,
    problems: &mut Vec<StructuralProblem>,
) {
    if let Some(claimed_id) = object.claimed_master_id {
        if claimed_id == [0u8; 16] {
            push_problem(
                problems,
                ProblemKind::IncoherentMasterProxy,
                ProblemLocation::Object,
                "display proxy claims a nil master ID",
            );
        } else if !registered_masters.contains(&claimed_id) {
            push_problem(
                problems,
                ProblemKind::IncoherentMasterProxy,
                ProblemLocation::Object,
                "display proxy claims a master ID that is not registered",
            );
        } else if let Some(expected_id) = object.expected_master_id {
            if claimed_id != expected_id {
                push_problem(
                    problems,
                    ProblemKind::IncoherentMasterProxy,
                    ProblemLocation::Object,
                    "display proxy master ID disagrees with exact object master ID",
                );
            }
        }
    }

    if let Some(expected_id) = object.expected_master_id {
        if expected_id == [0u8; 16] {
            push_problem(
                problems,
                ProblemKind::IncoherentMasterProxy,
                ProblemLocation::Object,
                "object carries a nil master ID",
            );
        } else if !registered_masters.contains(&expected_id) {
            push_problem(
                problems,
                ProblemKind::IncoherentMasterProxy,
                ProblemLocation::Object,
                "object references a master ID that is not registered",
            );
        }
    }
}

fn mesh_face_newell_area(vertices: &[[f64; 3]], face: &[usize]) -> Option<f64> {
    let n = face.len();
    if n < 3 {
        return None;
    }
    let mut nx = 0.0_f64;
    let mut ny = 0.0_f64;
    let mut nz = 0.0_f64;
    for i in 0..n {
        let v0 = *face.get(i)?;
        let v1 = *face.get((i + 1) % n)?;
        let p0 = *vertices.get(v0)?;
        let p1 = *vertices.get(v1)?;
        if !p0.iter().chain(p1.iter()).all(|c| c.is_finite()) {
            return None;
        }
        nx += (p0[1] - p1[1]) * (p0[2] + p1[2]);
        ny += (p0[2] - p1[2]) * (p0[0] + p1[0]);
        nz += (p0[0] - p1[0]) * (p0[1] + p1[1]);
    }
    let len = (nx * nx + ny * ny + nz * nz).sqrt();
    len.is_finite().then_some(0.5 * len)
}

fn check_mesh(mesh: &MeshInput, tol: f64, problems: &mut Vec<StructuralProblem>) {
    let vertex_count = mesh.vertices.len();
    let face_count = mesh.faces.len();

    if vertex_count > MAX_MESH_VERTICES {
        push_problem(
            problems,
            ProblemKind::ResourceLimitExceeded,
            ProblemLocation::Mesh,
            format!("mesh vertex count {vertex_count} exceeds {MAX_MESH_VERTICES}"),
        );
        return;
    }
    if face_count > MAX_MESH_FACES {
        push_problem(
            problems,
            ProblemKind::ResourceLimitExceeded,
            ProblemLocation::Mesh,
            format!("mesh face count {face_count} exceeds {MAX_MESH_FACES}"),
        );
        return;
    }

    for (v_idx, v) in mesh.vertices.iter().enumerate() {
        if !v.iter().all(|c| c.is_finite()) {
            push_problem(
                problems,
                ProblemKind::NonFiniteCoordinate,
                ProblemLocation::MeshVertex {
                    vertex_index: v_idx,
                },
                format!("mesh vertex {v_idx} has non-finite coordinates"),
            );
        }
    }

    let mut used_vertices = vec![false; vertex_count];
    let mut seen_faces: HashMap<Vec<usize>, usize> = HashMap::new();
    let mut edge_uses: BTreeMap<(usize, usize), Vec<(usize, bool)>> = BTreeMap::new();
    let mut vertex_to_faces: Vec<Vec<usize>> = vec![Vec::new(); vertex_count];
    let mut valid_topology_faces = vec![false; face_count];

    for (f_idx, face) in mesh.faces.iter().enumerate() {
        let face_loc = ProblemLocation::MeshFace { face_index: f_idx };
        if face.len() < 3 {
            push_problem(
                problems,
                ProblemKind::DegenerateMeshFace,
                face_loc,
                format!(
                    "mesh face {f_idx} is degenerate (fewer than 3 vertices: {})",
                    face.len()
                ),
            );
            continue;
        }

        let mut all_in_bounds = true;
        for &vi in face {
            if let Some(used) = used_vertices.get_mut(vi) {
                *used = true;
            } else {
                all_in_bounds = false;
                push_problem(
                    problems,
                    ProblemKind::InvalidMeshVertexIndex,
                    face_loc,
                    format!(
                        "mesh face {f_idx} references out-of-range vertex {vi} (vertex_count={vertex_count})"
                    ),
                );
            }
        }
        if !all_in_bounds {
            continue;
        }

        let mut sorted = face.clone();
        sorted.sort_unstable();
        let has_repeated_vertex = sorted.windows(2).any(|w| w[0] == w[1]);
        if has_repeated_vertex {
            push_problem(
                problems,
                ProblemKind::DegenerateMeshFace,
                face_loc,
                format!("mesh face {f_idx} is degenerate (repeated vertex index)"),
            );
        } else {
            if let Some(&first_face) = seen_faces.get(&sorted) {
                push_problem(
                    problems,
                    ProblemKind::DuplicateMeshFace,
                    face_loc,
                    format!("mesh face {f_idx} duplicates mesh face {first_face}"),
                );
            } else {
                seen_faces.insert(sorted, f_idx);
            }

            if let Some(area) = mesh_face_newell_area(&mesh.vertices, face) {
                if area <= tol * tol {
                    push_problem(
                        problems,
                        ProblemKind::DegenerateMeshFace,
                        face_loc,
                        format!("mesh face {f_idx} is degenerate (zero/near-zero area {area:.6e})"),
                    );
                }
            }
        }

        if let Some(slot) = valid_topology_faces.get_mut(f_idx) {
            *slot = true;
        }
        for &vi in face {
            if let Some(list) = vertex_to_faces.get_mut(vi) {
                list.push(f_idx);
            }
        }

        let n = face.len();
        for k in 0..n {
            let Some(&u) = face.get(k) else {
                continue;
            };
            let Some(&v) = face.get((k + 1) % n) else {
                continue;
            };
            if u == v {
                continue;
            }
            let key = if u < v { (u, v) } else { (v, u) };
            let forward = u < v;
            edge_uses.entry(key).or_default().push((f_idx, forward));
        }
    }

    for (v_idx, &used) in used_vertices.iter().enumerate() {
        if !used {
            push_problem(
                problems,
                ProblemKind::UnusedVertex,
                ProblemLocation::MeshVertex {
                    vertex_index: v_idx,
                },
                format!("mesh vertex {v_idx} is unused"),
            );
        }
    }

    for ((v0, v1), uses) in &edge_uses {
        let edge_loc = ProblemLocation::MeshEdge { v0: *v0, v1: *v1 };
        match uses.len() {
            1 => {
                if let Some(&(face_index, _)) = uses.first() {
                    push_problem(
                        problems,
                        ProblemKind::MeshNakedEdge,
                        edge_loc,
                        format!("mesh edge ({v0}, {v1}) on face {face_index} is naked"),
                    );
                }
            }
            2 => {
                if let (Some(&(fa, dir_a)), Some(&(fb, dir_b))) = (uses.first(), uses.get(1)) {
                    if dir_a == dir_b {
                        push_problem(
                            problems,
                            ProblemKind::InconsistentMeshNormals,
                            edge_loc,
                            format!(
                                "mesh faces {fa} and {fb} have inconsistent normals across shared edge ({v0}, {v1})"
                            ),
                        );
                    }
                }
            }
            n => {
                push_problem(
                    problems,
                    ProblemKind::MeshNonManifoldEdge,
                    edge_loc,
                    format!("mesh edge ({v0}, {v1}) is non-manifold ({n} adjacent faces)"),
                );
            }
        }
    }

    // Check disjoint connected components across valid faces (sharing at least one vertex).
    let mut visited = vec![false; face_count];
    let mut expanded_vertices = vec![false; vertex_count];
    let mut components = 0usize;
    let mut stack = Vec::new();
    for start_face in 0..face_count {
        if !valid_topology_faces
            .get(start_face)
            .copied()
            .unwrap_or(false)
            || visited.get(start_face).copied().unwrap_or(true)
        {
            continue;
        }
        components += 1;
        if let Some(slot) = visited.get_mut(start_face) {
            *slot = true;
        }
        stack.push(start_face);
        while let Some(f) = stack.pop() {
            let Some(face_verts) = mesh.faces.get(f) else {
                continue;
            };
            for &vi in face_verts {
                let Some(expanded) = expanded_vertices.get_mut(vi) else {
                    continue;
                };
                if *expanded {
                    continue;
                }
                *expanded = true;
                let Some(adj_faces) = vertex_to_faces.get(vi) else {
                    continue;
                };
                for &nf in adj_faces {
                    if let Some(slot) = visited.get_mut(nf) {
                        if !*slot {
                            *slot = true;
                            stack.push(nf);
                        }
                    }
                }
            }
        }
    }

    if components > 1 {
        push_problem(
            problems,
            ProblemKind::DisjointMeshComponents,
            ProblemLocation::Mesh,
            format!("mesh has {components} disjoint connected components"),
        );
    }
}

/// Validate one object strictly from its exact geometry and master/proxy metadata.
///
/// The `display_proxy` field is never inspected for exact NURBS/B-rep validity.
pub fn check_object(
    object: &CheckObjectInput,
    registered_masters: &HashSet<[u8; 16]>,
    options: &CheckOptions,
) -> ObjectCheckReport {
    let mut problems = Vec::new();

    let model_tol = if !options.tolerance.is_finite() || options.tolerance <= 0.0 {
        push_problem(
            &mut problems,
            ProblemKind::InvalidTolerance,
            ProblemLocation::Object,
            format!("invalid check tolerance {}", options.tolerance),
        );
        DEFAULT_TOLERANCE
    } else {
        options.tolerance
    };

    if options.check_master_coherence {
        check_master_coherence(object, registered_masters, &mut problems);
    }

    match &object.geometry {
        ObjectGeometryInput::NurbsCurve(curve) => {
            if options.check_nurbs {
                check_nurbs_curve_with_prefix(curve, "", &mut problems);
            }
        }
        ObjectGeometryInput::NurbsSurface(surface) => {
            if options.check_nurbs {
                check_nurbs_surface_with_prefix(surface, None, &mut problems);
            }
        }
        ObjectGeometryInput::Brep(brep) => {
            check_brep(brep, options, model_tol, &mut problems);
        }
        ObjectGeometryInput::Mesh(mesh) => {
            if options.check_mesh {
                check_mesh(mesh, model_tol, &mut problems);
            }
        }
    }

    let valid = problems.is_empty();
    ObjectCheckReport {
        object_id: object.object_id,
        name: object.name.clone(),
        valid,
        problems,
    }
}

/// Validate a slice of objects and aggregate their per-object validity reports.
pub fn check_objects(
    objects: &[CheckObjectInput],
    registered_masters: &HashSet<[u8; 16]>,
    options: &CheckOptions,
) -> CheckReport {
    let mut reports = Vec::with_capacity(objects.len());
    let mut valid_count = 0usize;
    let mut invalid_count = 0usize;

    for obj in objects {
        let report = check_object(obj, registered_masters, options);
        if report.valid {
            valid_count += 1;
        } else {
            invalid_count += 1;
        }
        reports.push(report);
    }

    CheckReport {
        objects: reports,
        valid_count,
        invalid_count,
    }
}

/// Build a canonical exact axis-aligned box B-rep (6 faces, 12 edges, claimed closed).
pub fn make_exact_box_brep(min: [f64; 3], max: [f64; 3]) -> BrepInput {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let corners = [
        [x0, y0, z0], // 0
        [x1, y0, z0], // 1
        [x1, y1, z0], // 2
        [x0, y1, z0], // 3
        [x0, y0, z1], // 4
        [x1, y0, z1], // 5
        [x1, y1, z1], // 6
        [x0, y1, z1], // 7
    ];

    let plane_surface =
        |p00: [f64; 3], p10: [f64; 3], p01: [f64; 3], p11: [f64; 3]| NurbsSurfaceInput {
            degree_u: 1,
            degree_v: 1,
            count_u: 2,
            count_v: 2,
            rational: false,
            knots_u: vec![0.0, 1.0],
            knots_v: vec![0.0, 1.0],
            control_points: vec![
                ControlPoint::non_rational(p00),
                ControlPoint::non_rational(p01),
                ControlPoint::non_rational(p10),
                ControlPoint::non_rational(p11),
            ],
        };

    // 12 edges between corner pairs.
    let edge_pairs: [(usize, usize); 12] = [
        (0, 1), // 0: bottom -Y
        (1, 2), // 1: bottom +X
        (2, 3), // 2: bottom +Y
        (3, 0), // 3: bottom -X
        (4, 5), // 4: top -Y
        (5, 6), // 5: top +X
        (6, 7), // 6: top +Y
        (7, 4), // 7: top -X
        (0, 4), // 8: vertical (-X,-Y)
        (1, 5), // 9: vertical (+X,-Y)
        (2, 6), // 10: vertical (+X,+Y)
        (3, 7), // 11: vertical (-X,+Y)
    ];

    // 6 faces: (surface, [(edge_index, a, b, reversed), ...], adjacent edges)
    // Face 0: bottom (z=z0), outward normal -Z: loop 0->3->2->1
    // Face 1: top (z=z1), outward normal +Z: loop 4->5->6->7
    // Face 2: -Y (y=y0): loop 0->1->5->4
    // Face 3: +X (x=x1): loop 1->2->6->5
    // Face 4: +Y (y=y1): loop 2->3->7->6
    // Face 5: -X (x=x0): loop 3->0->4->7
    type BoxFaceSpec = (usize, usize, usize, usize, [(usize, bool); 4]);
    let face_specs: [BoxFaceSpec; 6] = [
        (0, 3, 1, 2, [(3, true), (2, true), (1, true), (0, true)]),
        (4, 5, 7, 6, [(4, false), (5, false), (6, false), (7, false)]),
        (0, 1, 4, 5, [(0, false), (9, false), (4, true), (8, true)]),
        (1, 2, 5, 6, [(1, false), (10, false), (5, true), (9, true)]),
        (2, 3, 6, 7, [(2, false), (11, false), (6, true), (10, true)]),
        (3, 0, 7, 4, [(3, false), (8, false), (7, true), (11, true)]),
    ];

    let mut edge_faces: Vec<Vec<usize>> = vec![Vec::new(); 12];
    let mut faces = Vec::with_capacity(6);
    let uv_corners = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];

    for (f_idx, &(c00, c10, c01, c11, edge_refs)) in face_specs.iter().enumerate() {
        let mut trims = Vec::with_capacity(4);
        for (t_idx, &(e_idx, rev)) in edge_refs.iter().enumerate() {
            let Some(&(a, b)) = edge_pairs.get(e_idx) else {
                continue;
            };
            let (s_idx, e_corner) = if rev { (b, a) } else { (a, b) };
            let Some(&p_start) = corners.get(s_idx) else {
                continue;
            };
            let Some(&p_end) = corners.get(e_corner) else {
                continue;
            };
            let Some(&start_uv) = uv_corners.get(t_idx) else {
                continue;
            };
            let Some(&end_uv) = uv_corners.get((t_idx + 1) % 4) else {
                continue;
            };
            if let Some(ef) = edge_faces.get_mut(e_idx) {
                ef.push(f_idx);
            }
            trims.push(TrimEdgeInput {
                edge_index: e_idx,
                reversed: rev,
                start_3d: p_start,
                end_3d: p_end,
                start_uv,
                end_uv,
                tolerance: DEFAULT_TOLERANCE,
                curve_3d: Some(NurbsCurveInput {
                    degree: 1,
                    rational: false,
                    knots: vec![0.0, 1.0],
                    control_points: vec![
                        ControlPoint::non_rational(p_start),
                        ControlPoint::non_rational(p_end),
                    ],
                }),
            });
        }
        let (Some(&p00), Some(&p10), Some(&p01), Some(&p11)) = (
            corners.get(c00),
            corners.get(c10),
            corners.get(c01),
            corners.get(c11),
        ) else {
            continue;
        };
        faces.push(BrepFaceInput {
            face_index: f_idx,
            surface: plane_surface(p00, p10, p01, p11),
            loops: vec![TrimLoopInput {
                loop_index: 0,
                orientation: LoopOrientation::Outer,
                trims,
                tolerance: None,
                uv_signed_area: None,
            }],
            face_tolerance: None,
        });
    }

    let edges = edge_pairs
        .iter()
        .enumerate()
        .filter_map(|(e_idx, &(a, b))| {
            let p_a = *corners.get(a)?;
            let p_b = *corners.get(b)?;
            let adj = edge_faces.get(e_idx)?.clone();
            Some(BrepEdgeInput {
                edge_index: e_idx,
                adjacent_faces: adj,
                curve_3d: Some(NurbsCurveInput {
                    degree: 1,
                    rational: false,
                    knots: vec![0.0, 1.0],
                    control_points: vec![
                        ControlPoint::non_rational(p_a),
                        ControlPoint::non_rational(p_b),
                    ],
                }),
                tolerance: DEFAULT_TOLERANCE,
            })
        })
        .collect();

    BrepInput {
        claimed_closed: true,
        faces,
        edges,
    }
}

/// Build a canonical closed 3-face exact cylinder B-rep (bottom cap, top cap, cylindrical wall).
pub fn make_exact_cylinder_brep(radius: f64, height: f64) -> BrepInput {
    let s = std::f64::consts::FRAC_1_SQRT_2;
    let ring_pts = |z: f64| -> Vec<ControlPoint> {
        vec![
            ControlPoint::rational([radius, 0.0, z], 1.0),
            ControlPoint::rational([radius, radius, z], s),
            ControlPoint::rational([0.0, radius, z], 1.0),
            ControlPoint::rational([-radius, radius, z], s),
            ControlPoint::rational([-radius, 0.0, z], 1.0),
            ControlPoint::rational([-radius, -radius, z], s),
            ControlPoint::rational([0.0, -radius, z], 1.0),
            ControlPoint::rational([radius, -radius, z], s),
            ControlPoint::rational([radius, 0.0, z], 1.0),
        ]
    };
    let circle_knots = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];

    let quarter_arc_curve =
        |p0: [f64; 2], corner: [f64; 2], p1: [f64; 2], z: f64| NurbsCurveInput {
            degree: 2,
            rational: true,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            control_points: vec![
                ControlPoint::rational([p0[0], p0[1], z], 1.0),
                ControlPoint::rational([corner[0], corner[1], z], s),
                ControlPoint::rational([p1[0], p1[1], z], 1.0),
            ],
        };
    let seam_line = NurbsCurveInput {
        degree: 1,
        rational: false,
        knots: vec![0.0, 1.0],
        control_points: vec![
            ControlPoint::non_rational([radius, 0.0, 0.0]),
            ControlPoint::non_rational([radius, 0.0, height]),
        ],
    };

    let bottom_cap_surface = NurbsSurfaceInput {
        degree_u: 1,
        degree_v: 1,
        count_u: 2,
        count_v: 2,
        rational: false,
        knots_u: vec![0.0, 1.0],
        knots_v: vec![0.0, 1.0],
        control_points: vec![
            ControlPoint::non_rational([-radius, radius, 0.0]),
            ControlPoint::non_rational([-radius, -radius, 0.0]),
            ControlPoint::non_rational([radius, radius, 0.0]),
            ControlPoint::non_rational([radius, -radius, 0.0]),
        ],
    };
    let top_cap_surface = NurbsSurfaceInput {
        degree_u: 1,
        degree_v: 1,
        count_u: 2,
        count_v: 2,
        rational: false,
        knots_u: vec![0.0, 1.0],
        knots_v: vec![0.0, 1.0],
        control_points: vec![
            ControlPoint::non_rational([-radius, -radius, height]),
            ControlPoint::non_rational([-radius, radius, height]),
            ControlPoint::non_rational([radius, -radius, height]),
            ControlPoint::non_rational([radius, radius, height]),
        ],
    };

    let mut wall_cvs = Vec::with_capacity(18);
    let bot = ring_pts(0.0);
    let top = ring_pts(height);
    for (b, t) in bot.iter().zip(top.iter()) {
        wall_cvs.push(*b);
        wall_cvs.push(*t);
    }
    let wall_surface = NurbsSurfaceInput {
        degree_u: 2,
        degree_v: 1,
        count_u: 9,
        count_v: 2,
        rational: true,
        knots_u: circle_knots,
        knots_v: vec![0.0, 1.0],
        control_points: wall_cvs,
    };

    let seam_bot = [radius, 0.0, 0.0];
    let seam_top = [radius, 0.0, height];

    // 4 quarter arcs around +Z: (start_xy, corner_xy, end_xy, top_uv_start, top_uv_end)
    let quarters = [
        (
            [radius, 0.0],
            [radius, radius],
            [0.0, radius],
            [1.0, 0.5],
            [0.5, 1.0],
        ),
        (
            [0.0, radius],
            [-radius, radius],
            [-radius, 0.0],
            [0.5, 1.0],
            [0.0, 0.5],
        ),
        (
            [-radius, 0.0],
            [-radius, -radius],
            [0.0, -radius],
            [0.0, 0.5],
            [0.5, 0.0],
        ),
        (
            [0.0, -radius],
            [radius, -radius],
            [radius, 0.0],
            [0.5, 0.0],
            [1.0, 0.5],
        ),
    ];

    let mut edges = Vec::with_capacity(9);
    // Edges 0..4: bottom circle quarter arcs (adjacent to face 0 and face 2).
    for (q, &(p0, corner, p1, _, _)) in quarters.iter().enumerate() {
        edges.push(BrepEdgeInput {
            edge_index: q,
            adjacent_faces: vec![0, 2],
            curve_3d: Some(quarter_arc_curve(p0, corner, p1, 0.0)),
            tolerance: DEFAULT_TOLERANCE,
        });
    }
    // Edges 4..8: top circle quarter arcs (adjacent to face 1 and face 2).
    for (q, &(p0, corner, p1, _, _)) in quarters.iter().enumerate() {
        edges.push(BrepEdgeInput {
            edge_index: 4 + q,
            adjacent_faces: vec![1, 2],
            curve_3d: Some(quarter_arc_curve(p0, corner, p1, height)),
            tolerance: DEFAULT_TOLERANCE,
        });
    }
    // Edge 8: seam edge (adjacent twice to face 2).
    edges.push(BrepEdgeInput {
        edge_index: 8,
        adjacent_faces: vec![2, 2],
        curve_3d: Some(seam_line.clone()),
        tolerance: DEFAULT_TOLERANCE,
    });

    // Face 0: bottom cap (outward normal -Z; loop traverses 3->2->1->0, reversed: true, CCW in cap UV).
    let bot_trims: Vec<TrimEdgeInput> = quarters
        .iter()
        .enumerate()
        .rev()
        .map(|(q, &(p0, corner, p1, uv0, uv1))| TrimEdgeInput {
            edge_index: q,
            reversed: true,
            start_3d: [p1[0], p1[1], 0.0],
            end_3d: [p0[0], p0[1], 0.0],
            start_uv: [uv1[0], 1.0 - uv1[1]],
            end_uv: [uv0[0], 1.0 - uv0[1]],
            tolerance: DEFAULT_TOLERANCE,
            curve_3d: Some(quarter_arc_curve(p1, corner, p0, 0.0)),
        })
        .collect();

    // Face 1: top cap (outward normal +Z; loop traverses 0->1->2->3, reversed: false, CCW in cap UV).
    let top_trims: Vec<TrimEdgeInput> = quarters
        .iter()
        .enumerate()
        .map(|(q, &(p0, corner, p1, uv0, uv1))| TrimEdgeInput {
            edge_index: 4 + q,
            reversed: false,
            start_3d: [p0[0], p0[1], height],
            end_3d: [p1[0], p1[1], height],
            start_uv: uv0,
            end_uv: uv1,
            tolerance: DEFAULT_TOLERANCE,
            curve_3d: Some(quarter_arc_curve(p0, corner, p1, height)),
        })
        .collect();

    // Face 2: cylindrical wall (u in [0, 4], v in [0, 1]), CCW in UV:
    // bottom u: 0->4 (reversed: false), seam up v: 0->1 at u=4, top u: 4->0 (reversed: true), seam down v: 1->0 at u=0.
    let mut wall_trims = Vec::with_capacity(10);
    for (q, &(p0, corner, p1, _, _)) in quarters.iter().enumerate() {
        wall_trims.push(TrimEdgeInput {
            edge_index: q,
            reversed: false,
            start_3d: [p0[0], p0[1], 0.0],
            end_3d: [p1[0], p1[1], 0.0],
            start_uv: [q as f64, 0.0],
            end_uv: [(q + 1) as f64, 0.0],
            tolerance: DEFAULT_TOLERANCE,
            curve_3d: Some(quarter_arc_curve(p0, corner, p1, 0.0)),
        });
    }
    wall_trims.push(TrimEdgeInput {
        edge_index: 8,
        reversed: false,
        start_3d: seam_bot,
        end_3d: seam_top,
        start_uv: [4.0, 0.0],
        end_uv: [4.0, 1.0],
        tolerance: DEFAULT_TOLERANCE,
        curve_3d: Some(seam_line.clone()),
    });
    for (q, &(p0, corner, p1, _, _)) in quarters.iter().enumerate().rev() {
        wall_trims.push(TrimEdgeInput {
            edge_index: 4 + q,
            reversed: true,
            start_3d: [p1[0], p1[1], height],
            end_3d: [p0[0], p0[1], height],
            start_uv: [(q + 1) as f64, 1.0],
            end_uv: [q as f64, 1.0],
            tolerance: DEFAULT_TOLERANCE,
            curve_3d: Some(quarter_arc_curve(p1, corner, p0, height)),
        });
    }
    wall_trims.push(TrimEdgeInput {
        edge_index: 8,
        reversed: true,
        start_3d: seam_top,
        end_3d: seam_bot,
        start_uv: [0.0, 1.0],
        end_uv: [0.0, 0.0],
        tolerance: DEFAULT_TOLERANCE,
        curve_3d: Some(NurbsCurveInput {
            degree: 1,
            rational: false,
            knots: vec![0.0, 1.0],
            control_points: vec![
                ControlPoint::non_rational(seam_top),
                ControlPoint::non_rational(seam_bot),
            ],
        }),
    });

    BrepInput {
        claimed_closed: true,
        faces: vec![
            BrepFaceInput {
                face_index: 0,
                surface: bottom_cap_surface,
                loops: vec![TrimLoopInput {
                    loop_index: 0,
                    orientation: LoopOrientation::Outer,
                    trims: bot_trims,
                    tolerance: None,
                    uv_signed_area: None,
                }],
                face_tolerance: None,
            },
            BrepFaceInput {
                face_index: 1,
                surface: top_cap_surface,
                loops: vec![TrimLoopInput {
                    loop_index: 0,
                    orientation: LoopOrientation::Outer,
                    trims: top_trims,
                    tolerance: None,
                    uv_signed_area: None,
                }],
                face_tolerance: None,
            },
            BrepFaceInput {
                face_index: 2,
                surface: wall_surface,
                loops: vec![TrimLoopInput {
                    loop_index: 0,
                    orientation: LoopOrientation::Outer,
                    trims: wall_trims,
                    tolerance: None,
                    uv_signed_area: None,
                }],
                face_tolerance: None,
            },
        ],
        edges,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_box_and_cylinder_report_valid() {
        let masters = HashSet::new();
        let opts = CheckOptions::default();

        let box_obj = CheckObjectInput {
            object_id: None,
            name: "Box01".to_string(),
            geometry: ObjectGeometryInput::Brep(make_exact_box_brep(
                [0.0, 0.0, 0.0],
                [2.0, 3.0, 4.0],
            )),
            claimed_master_id: None,
            expected_master_id: None,
            display_proxy: None,
        };
        let cyl_obj = CheckObjectInput {
            object_id: None,
            name: "Cyl01".to_string(),
            geometry: ObjectGeometryInput::Brep(make_exact_cylinder_brep(1.5, 5.0)),
            claimed_master_id: None,
            expected_master_id: None,
            display_proxy: None,
        };

        let report = check_objects(&[box_obj, cyl_obj], &masters, &opts);
        assert!(report.is_all_valid(), "{}", report.format_text());
        assert_eq!(report.valid_count, 2);
        assert_eq!(report.invalid_count, 0);
    }

    #[test]
    fn decreasing_knot_reports_exact_knot_index() {
        let masters = HashSet::new();
        let opts = CheckOptions::default();
        let bad_curve = CheckObjectInput {
            object_id: None,
            name: "BadKnots".to_string(),
            geometry: ObjectGeometryInput::NurbsCurve(NurbsCurveInput {
                degree: 2,
                rational: false,
                knots: vec![0.0, 0.0, 2.0, 1.0, 3.0, 3.0],
                control_points: vec![
                    ControlPoint::non_rational([0.0, 0.0, 0.0]),
                    ControlPoint::non_rational([1.0, 1.0, 0.0]),
                    ControlPoint::non_rational([2.0, 0.0, 0.0]),
                    ControlPoint::non_rational([3.0, 1.0, 0.0]),
                    ControlPoint::non_rational([4.0, 0.0, 0.0]),
                ],
            }),
            claimed_master_id: None,
            expected_master_id: None,
            display_proxy: None,
        };
        let res = check_object(&bad_curve, &masters, &opts);
        assert!(!res.valid);
        assert!(res.problems.iter().any(|p| {
            p.kind == ProblemKind::DecreasingKnot
                && p.location == ProblemLocation::Knot { index: 3 }
        }));
    }
}
