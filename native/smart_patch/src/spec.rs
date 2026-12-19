//! Public data model for the Smart Patch tool: inputs, settings, results,
//! warnings and typed errors.  Everything here is serde-serialisable so the popup
//! can persist settings, the CLI can read batch specs, and the FFI can exchange
//! JSON without leaking core types.

use crate::math::Vec3;
use crate::nurbs::{NurbsCurve, NurbsSurface};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Requested continuity from the patch edge to a neighbouring surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Continuity {
    /// Position only (match the boundary curve).
    #[default]
    G0,
    /// Position + tangent plane (match first cross-boundary derivative).
    G1,
    /// Position + tangent plane + normal curvature (second cross derivative).
    G2,
    /// Position + tangent plane + curvature + curvature derivative (optional).
    G3,
}

impl Continuity {
    pub fn order(self) -> usize {
        match self {
            Continuity::G0 => 0,
            Continuity::G1 => 1,
            Continuity::G2 => 2,
            Continuity::G3 => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Continuity::G0 => "G0 (position)",
            Continuity::G1 => "G1 (tangent)",
            Continuity::G2 => "G2 (curvature)",
            Continuity::G3 => "G3 (curvature rate)",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Continuity::G0 => "G0",
            Continuity::G1 => "G1",
            Continuity::G2 => "G2",
            Continuity::G3 => "G3",
        }
    }
}

/// One boundary curve.  Boundary edges are listed in loop order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoundaryEdge {
    #[serde(default)]
    pub name: String,
    pub curve: NurbsCurve,
    /// Reverse the curve's parameter direction before using it.
    #[serde(default)]
    pub flip: bool,
    /// Index into [`PatchSpec::neighbours`] used for continuity matching.
    #[serde(default)]
    pub neighbour: Option<usize>,
    /// When true and `neighbour` is set, take the neighbour's exact boundary
    /// curve as this edge (an existing "natural edge").
    #[serde(default)]
    pub natural: bool,
    #[serde(default)]
    pub continuity: Continuity,
}

impl BoundaryEdge {
    pub fn free(curve: NurbsCurve) -> Self {
        Self {
            name: String::new(),
            curve,
            flip: false,
            neighbour: None,
            natural: false,
            continuity: Continuity::G0,
        }
    }

    pub fn matched(curve: NurbsCurve, neighbour: usize, continuity: Continuity) -> Self {
        Self {
            name: String::new(),
            curve,
            flip: false,
            neighbour: Some(neighbour),
            natural: false,
            continuity,
        }
    }

    pub fn natural(curve: NurbsCurve, neighbour: usize, continuity: Continuity) -> Self {
        Self::matched(curve, neighbour, continuity).with_natural(true)
    }

    pub fn with_natural(mut self, natural: bool) -> Self {
        self.natural = natural;
        self
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

/// How a guide curve constrains the patch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuideMode {
    /// Constrain positions along the guide.
    #[default]
    Position,
    /// Constrain positions and first derivative (implemented as dense
    /// position samples along the tangent-clamped guide).
    Tangent,
    /// Constrain positions through curvature-clamped samples.
    Curvature,
}

/// Interior guide curve.  Samples are projected onto the patch domain and used
/// as hard or soft position constraints; `Tangent`/`Curvature` add dense
/// clamped samples to approximate first/second derivative control.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InteriorCurve {
    #[serde(default)]
    pub name: String,
    pub curve: NurbsCurve,
    #[serde(default)]
    pub mode: GuideMode,
    /// Soft-constraint weight (scaled by the number of samples).
    #[serde(default = "one")]
    pub weight: f64,
    /// Hard constraints are enforced exactly (subject to conflict detection).
    #[serde(default)]
    pub hard: bool,
}

impl InteriorCurve {
    pub fn soft(curve: NurbsCurve, weight: f64) -> Self {
        Self {
            name: String::new(),
            curve,
            mode: GuideMode::Position,
            weight,
            hard: false,
        }
    }
    pub fn hard(curve: NurbsCurve) -> Self {
        Self {
            name: String::new(),
            curve,
            mode: GuideMode::Position,
            weight: 1.0,
            hard: true,
        }
    }
    pub fn with_mode(mut self, mode: GuideMode) -> Self {
        self.mode = mode;
        self
    }
}

/// Interior point constraint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InteriorPoint {
    #[serde(default)]
    pub name: String,
    pub point: Vec3,
    /// Soft-constraint weight.
    #[serde(default = "one")]
    pub weight: f64,
    #[serde(default)]
    pub hard: bool,
}

impl InteriorPoint {
    pub fn soft(point: Vec3, weight: f64) -> Self {
        Self {
            name: String::new(),
            point,
            weight,
            hard: false,
        }
    }
    pub fn hard(point: Vec3) -> Self {
        Self {
            name: String::new(),
            point,
            weight: 1.0,
            hard: true,
        }
    }
}

/// Existing surface adjacent to one or more boundary edges.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NeighbourSurface {
    #[serde(default)]
    pub name: String,
    pub surface: NurbsSurface,
}

/// Point cloud the patch should stay close to (soft proximity term).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReferenceCloud {
    #[serde(default)]
    pub points: Vec<Vec3>,
    #[serde(default = "one")]
    pub weight: f64,
}

/// Projection applied to interior constraints before solving.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ProjectionMode {
    #[default]
    None,
    /// Project onto the target surface along its normal (closest point).
    Normal,
    /// Project onto the target surface along a fixed direction.
    Directional { direction: Vec3 },
}

impl ProjectionMode {
    pub fn label(&self) -> &'static str {
        match self {
            ProjectionMode::None => "Off",
            ProjectionMode::Normal => "Normal",
            ProjectionMode::Directional { .. } => "Directional",
        }
    }
}

/// Project / trim settings exposed in the popup.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectionSettings {
    #[serde(default)]
    pub mode: ProjectionMode,
    /// Neighbour surface index used as projection target; `None` uses the first
    /// neighbour if one exists.
    #[serde(default)]
    pub target: Option<usize>,
    /// Project interior curves / points onto the target before constraining.
    #[serde(default)]
    pub apply_to_interior: bool,
    /// Treat projected interior curves as trim boundaries on the patch.
    #[serde(default)]
    pub use_as_trim: bool,
}

impl Default for ProjectionSettings {
    fn default() -> Self {
        Self {
            mode: ProjectionMode::None,
            target: None,
            apply_to_interior: false,
            use_as_trim: false,
        }
    }
}

/// Closed loop in patch parameter space (u, v) used to trim the display mesh.
/// The underlying untrimmed surface always remains valid in the result.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrimLoop {
    #[serde(default)]
    pub points: Vec<(f64, f64)>,
}

/// Locked control vertex: the solver holds `(i, j)` at `value`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CvLock {
    pub i: usize,
    pub j: usize,
    pub value: Vec3,
}

/// Analysis toggles used by the preview.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnalysisOptions {
    #[serde(default)]
    pub curvature_comb: bool,
    #[serde(default)]
    pub zebra: bool,
    #[serde(default)]
    pub gaussian_map: bool,
    #[serde(default = "default_true")]
    pub show_deviation: bool,
    #[serde(default = "default_comb_scale")]
    pub comb_scale: f64,
}

impl Default for AnalysisOptions {
    fn default() -> Self {
        Self {
            curvature_comb: false,
            zebra: false,
            gaussian_map: false,
            show_deviation: true,
            comb_scale: 1.0,
        }
    }
}

/// Solver and display settings, shared by the popup, CLI and FFI.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// ON: choose spans automatically to meet `fit_tolerance`.
    /// OFF: use the explicit degree / span counts below.
    #[serde(default)]
    pub auto_fit: bool,
    #[serde(default = "default_degree")]
    pub degree_u: usize,
    #[serde(default = "default_degree")]
    pub degree_v: usize,
    #[serde(default = "default_spans")]
    pub spans_u: usize,
    #[serde(default = "default_spans")]
    pub spans_v: usize,
    #[serde(default = "default_max_spans")]
    pub max_spans_u: usize,
    #[serde(default = "default_max_spans")]
    pub max_spans_v: usize,
    /// 0 = membrane (minimal area), 1 = thin plate (minimal bending).
    #[serde(default = "half")]
    pub fairness: f64,
    /// Maximum allowed boundary / interior position deviation (model units).
    #[serde(default = "default_tolerance")]
    pub fit_tolerance: f64,
    /// G1 pass threshold in degrees.
    #[serde(default = "default_angle_tol")]
    pub angle_tolerance_deg: f64,
    /// G2 pass threshold on the normal curvature mismatch (1/model unit).
    #[serde(default = "default_curvature_tol")]
    pub curvature_tolerance: f64,
    /// Endpoint gap accepted (and closed) when assembling a boundary loop.
    #[serde(default = "default_gap_tol")]
    pub gap_tolerance: f64,
    /// Relative tolerance for hard-constraint residual checks.
    #[serde(default = "default_conflict_tol")]
    pub conflict_tolerance: f64,
    /// Relative diagonal regularisation added to the energy Hessian.
    #[serde(default = "default_regularization")]
    pub regularization: f64,
    /// Upper bound on hard constraints accepted by the Schur complement.
    #[serde(default = "default_max_constraints")]
    pub max_constraints: usize,
    /// Display the control net in the preview and allow CV editing.
    #[serde(default)]
    pub show_cv_net: bool,
    /// Closed seam in u for a sweep between two closed curves.
    #[serde(default)]
    pub periodic_u: bool,
    /// When continuity > G0 is requested without a neighbour, downgrade to G0
    /// and warn instead of refusing.
    #[serde(default)]
    pub allow_continuity_fallback: bool,
    /// Pinned CVs held fixed during the solve.
    #[serde(default)]
    pub locks: Vec<CvLock>,
    /// Optional soft proximity target.
    #[serde(default)]
    pub reference: Option<ReferenceCloud>,
    /// Explicit U knot vector (set when an auto result is converted to an
    /// editable explicit patch).  `None` means uniform knots from `spans_u`.
    #[serde(default)]
    pub fixed_knots_u: Option<Vec<f64>>,
    /// Explicit V knot vector; see `fixed_knots_u`.
    #[serde(default)]
    pub fixed_knots_v: Option<Vec<f64>>,
    /// Hard cap on automatic refinement iterations.
    #[serde(default = "default_max_refinements")]
    pub max_refinements: usize,
    #[serde(default)]
    pub projection: ProjectionSettings,
    /// Trim loops in (u, v) parameter space applied to preview meshes.
    #[serde(default)]
    pub trim_loops: Vec<TrimLoop>,
    #[serde(default)]
    pub analysis: AnalysisOptions,
    /// Samples per interior curve (more for Tangent/Curvature modes).
    #[serde(default = "default_guide_samples")]
    pub guide_sample_count: usize,
    /// Samples per boundary edge used for reports.
    #[serde(default = "default_boundary_samples")]
    pub boundary_samples: usize,
    /// Energy assembly parallel threshold in control points (kept for
    /// forward-compatible settings files; solve is currently serial).
    #[serde(default)]
    pub parallel_threshold: usize,
    /// Include G2 curvature terms in the analysis even when G1 is requested.
    #[serde(default = "default_true")]
    pub report_curvature: bool,
}

fn one() -> f64 {
    1.0
}
fn half() -> f64 {
    0.5
}
fn default_true() -> bool {
    true
}
fn default_degree() -> usize {
    3
}
fn default_spans() -> usize {
    4
}
fn default_max_spans() -> usize {
    16
}
fn default_tolerance() -> f64 {
    1e-3
}
fn default_angle_tol() -> f64 {
    0.5
}
fn default_curvature_tol() -> f64 {
    1e-2
}
fn default_gap_tol() -> f64 {
    1e-3
}
fn default_conflict_tol() -> f64 {
    1e-7
}
fn default_regularization() -> f64 {
    1e-9
}
fn default_max_constraints() -> usize {
    512
}
fn default_comb_scale() -> f64 {
    1.0
}
fn default_guide_samples() -> usize {
    16
}
fn default_boundary_samples() -> usize {
    32
}
fn default_max_refinements() -> usize {
    64
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_fit: false,
            degree_u: 3,
            degree_v: 3,
            spans_u: 4,
            spans_v: 4,
            max_spans_u: 16,
            max_spans_v: 16,
            fairness: 0.5,
            fit_tolerance: 1e-3,
            angle_tolerance_deg: 0.5,
            curvature_tolerance: 1e-2,
            gap_tolerance: 1e-3,
            conflict_tolerance: 1e-7,
            regularization: 1e-9,
            max_constraints: 512,
            show_cv_net: false,
            periodic_u: false,
            allow_continuity_fallback: false,
            locks: Vec::new(),
            reference: None,
            fixed_knots_u: None,
            fixed_knots_v: None,
            max_refinements: 64,
            projection: ProjectionSettings::default(),
            trim_loops: Vec::new(),
            analysis: AnalysisOptions::default(),
            guide_sample_count: 16,
            boundary_samples: 32,
            parallel_threshold: 0,
            report_curvature: true,
        }
    }
}

/// Complete smart-patch problem definition.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PatchSpec {
    #[serde(default)]
    pub edges: Vec<BoundaryEdge>,
    #[serde(default)]
    pub interior_curves: Vec<InteriorCurve>,
    #[serde(default)]
    pub interior_points: Vec<InteriorPoint>,
    #[serde(default)]
    pub neighbours: Vec<NeighbourSurface>,
    #[serde(default)]
    pub settings: Settings,
}

/// Typed solver errors.  Nothing in the core panics on bad input; the FFI adds
/// a `catch_unwind` as a second line of defence.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum PatchError {
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("at least two boundary edges are required (got {0})")]
    TooFewEdges(usize),
    #[error(
        "boundary loop is open at corner {corner}: gap {gap:.4e} exceeds tolerance {tolerance:.4e}"
    )]
    OpenLoop {
        corner: usize,
        gap: f64,
        tolerance: f64,
    },
    #[error("boundary edge {edge} is degenerate (length {length:.3e})")]
    DegenerateEdge { edge: usize, length: f64 },
    #[error(
        "boundary edge {edge} ('{name}') is a rational curve; exact rational boundary edges are not supported yet (refusing rather than approximating a non-matching G0 edge)"
    )]
    RationalBoundaryEdge { edge: usize, name: String },
    #[error("conflicting constraints: {detail} (max violation {max_violation:.4e})")]
    ConflictingConstraints {
        detail: String,
        max_violation: f64,
        constraints: Vec<usize>,
    },
    #[error("rank-deficient system: {0}")]
    RankDeficient(String),
    #[error("solver failed: {0}")]
    SolverFailed(String),
    #[error("continuity {continuity:?} requires a neighbour surface on edge {edge}")]
    MissingNeighbour { edge: usize, continuity: Continuity },
    #[error("tolerance not met: max deviation {max:.4e} exceeds {tolerance:.4e}")]
    ToleranceNotMet { max: f64, tolerance: f64 },
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("non-finite result: {0}")]
    NonFinite(String),
    #[error("limit exceeded: {0}")]
    LimitExceeded(String),
    #[error("internal error: {0}")]
    Internal(String),
}

/// Non-fatal diagnostics surfaced in the popup status area and result JSON.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Warning {
    AutoJoined {
        corner: usize,
        gap: f64,
    },
    ReorientedEdge {
        edge: usize,
    },
    ContinuityFallback {
        edge: usize,
        requested: Continuity,
    },
    TwistConflict {
        corner: usize,
        angle_deg: f64,
    },
    SpanCapReached {
        spans_u: usize,
        spans_v: usize,
        max_error: f64,
        tolerance: f64,
    },
    DegenerateCorner {
        corner: usize,
    },
    PoorParameterization {
        note: String,
    },
    ProjectionUnavailable {
        reason: String,
    },
    TrimLoopInvalid {
        loop_index: usize,
        reason: String,
    },
    SoftConstraintNotMet {
        label: String,
        deviation: f64,
    },
    AllCvsFixed {
        note: String,
    },
    SeamClosedByConstraints {
        periodic_u: bool,
    },
}

impl std::fmt::Display for Warning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Warning::AutoJoined { corner, gap } => {
                write!(f, "auto-joined corner {corner} across a {gap:.3e} gap")
            }
            Warning::ReorientedEdge { edge } => write!(f, "edge {edge} was reoriented to follow the loop"),
            Warning::ContinuityFallback { edge, requested } => {
                write!(f, "edge {edge}: {} requested without a neighbour; fell back to G0", requested.short())
            }
            Warning::TwistConflict { corner, angle_deg } => {
                write!(f, "corner {corner}: twist vectors disagree by {angle_deg:.3} deg")
            }
            Warning::SpanCapReached { spans_u, spans_v, max_error, tolerance } => write!(
                f,
                "span cap reached at {spans_u}x{spans_v}; error {max_error:.3e} > tolerance {tolerance:.3e}"
            ),
            Warning::DegenerateCorner { corner } => write!(f, "corner {corner} is degenerate/collapsed"),
            Warning::PoorParameterization { note } => write!(f, "poor parameterisation: {note}"),
            Warning::ProjectionUnavailable { reason } => write!(f, "projection skipped: {reason}"),
            Warning::TrimLoopInvalid { loop_index, reason } => {
                write!(f, "trim loop {loop_index} is invalid: {reason}")
            }
            Warning::SoftConstraintNotMet { label, deviation } => {
                write!(f, "soft constraint {label} missed by {deviation:.3e}")
            }
            Warning::AllCvsFixed { note } => write!(f, "all control vertices are fixed ({note})"),
            Warning::SeamClosedByConstraints { periodic_u } => {
                write!(f, "closed seam in {} enforced by hard constraints", if *periodic_u { "u" } else { "v" })
            }
        }
    }
}

/// Per-edge continuity / deviation report.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EdgeReport {
    pub edge: usize,
    pub name: String,
    pub continuity: Continuity,
    pub neighbour: Option<usize>,
    /// Maximum / RMS position deviation along the edge.
    pub g0_max: f64,
    pub g0_rms: f64,
    /// Maximum tangent-plane deviation against the neighbour (degrees).
    pub g1_max_deg: f64,
    /// Maximum normal-curvature mismatch against the neighbour.
    pub g2_max: f64,
    /// Maximum curvature-rate mismatch (G3, optional).
    pub g3_max: f64,
    pub pass_g0: bool,
    pub pass_g1: bool,
    pub pass_g2: bool,
    pub pass_g3: bool,
    pub note: String,
}

/// Inside-surface regularity report.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct InternalReport {
    pub c0_max: f64,
    pub c1_max: f64,
    pub c2_max: f64,
    pub c0_pass: bool,
    pub c1_pass: bool,
    pub c2_pass: bool,
    pub min_jacobian: f64,
    pub max_jacobian: f64,
    pub fold_count: usize,
    pub degenerate_span_count: usize,
    pub parameterization_ok: bool,
    pub note: String,
}

/// Aggregate solver metrics shown in the status bar and benchmark tables.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Metrics {
    pub solve_ms: f64,
    pub spans_u: usize,
    pub spans_v: usize,
    pub cv_count: usize,
    pub unknown_count: usize,
    pub constraint_count: usize,
    pub hard_constraint_count: usize,
    pub soft_constraint_count: usize,
    pub max_deviation: f64,
    pub rms_deviation: f64,
    pub max_angle_deg: f64,
    pub max_curvature_error: f64,
    /// Maximum deviation of hard interior constraints (points / curves).
    pub interior_max_error: f64,
    pub interior_rms_error: f64,
    /// Maximum / RMS deviation of soft interior hints (reported, not a
    /// pass/fail criterion).
    #[serde(default)]
    pub interior_soft_max_error: f64,
    #[serde(default)]
    pub interior_soft_rms_error: f64,
    pub hard_residual: f64,
    pub condition_estimate: f64,
    pub refinement_iterations: usize,
    pub pass: bool,
}

/// Free-form solver diagnostics for logs and result JSON.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Diagnostics {
    pub solver: String,
    pub log: Vec<String>,
    pub knot_spans_u: Vec<f64>,
    pub knot_spans_v: Vec<f64>,
    pub energy_membrane: f64,
    pub energy_thin_plate: f64,
}

/// Result of a solve: one untrimmed NURBS surface plus analysis.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatchResult {
    pub surface: NurbsSurface,
    pub edges: Vec<EdgeReport>,
    pub internal: InternalReport,
    pub metrics: Metrics,
    pub warnings: Vec<Warning>,
    pub diagnostics: Diagnostics,
    pub trim_loops: Vec<TrimLoop>,
    pub periodic_u: bool,
}

impl PatchResult {
    pub fn passes(&self) -> bool {
        self.metrics.pass
    }
}
