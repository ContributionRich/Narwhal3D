//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact curve-length live-field annotation engine for `DimCurveLength`.
//!
//! Computes exact unrounded `f64` arc lengths of analytic curves, NURBS curves,
//! composite polycurves, openNURBS encoded curve records, and analytic/NURBS
//! master solid edges by reusing `arclength.rs` 24-point Gauss-Legendre
//! adaptive quadrature. Any attached viewport display proxy polyline or proxy
//! triangle edge is ignored during measurement.
//!
//! Formatted text is produced only at render time through `unitformat.rs`.
//! Live fields link to a target curve or edge identity (`CurveTargetRef`) and
//! support `recompute(lookup)` so geometry edits update the exact length and
//! deleted curves transition cleanly to `FieldStatus::Missing`.

use crate::detmath::DetMath;
use std::f64::consts::TAU;
use std::fmt;

use crate::arclength::{
    gauss_legendre_24, gauss_span_with, validate_nurbs_inputs, CurveLengthRefusal,
};
use crate::nearest::Nurbs;
use crate::nearest_record::{shape_from_record, Shape};
use crate::nurbs_record::{read_polycurve, without_user_data};
use crate::python_norm::dist3;
use crate::unitformat::{format_checked, DisplayMode, UnitFormatError};

/// Clear marker rendered when a linked curve or edge has been deleted.
pub const MISSING_FIELD_MARKER: &str = "[missing]";
/// Clear marker rendered when a linked curve or edge cannot be evaluated.
pub const INVALID_FIELD_MARKER: &str = "[invalid]";

/// Maximum adaptive bisection depth per smooth knot/parameter span.
pub const MAX_ADAPTIVE_DEPTH: usize = 12;
/// Maximum nested polycurve record depth.
const MAX_RECORD_NESTING: usize = 8;
/// Relative convergence tolerance for adaptive Gauss-Legendre refinement.
pub const ADAPTIVE_REL_TOL: f64 = 1e-12;
/// Maximum byte length of style names, prefixes, or suffixes.
pub const MAX_STYLE_TEXT_BYTES: usize = 16_384;
/// Maximum number of vertices allowed in a leader polyline.
pub const MAX_LEADER_POINTS: usize = 4_096;

/// Stable 16-byte object identity. All-zero is nil and invalid.
pub type CurveId = [u8; 16];
/// World point in model units.
pub type Point3 = [f64; 3];

/// Reference to a curve object or to a specific master edge on an owner object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CurveTargetRef {
    pub object_id: CurveId,
    pub edge_index: Option<u32>,
}

impl CurveTargetRef {
    /// Target a whole curve object.
    pub const fn curve(object_id: CurveId) -> Self {
        Self {
            object_id,
            edge_index: None,
        }
    }

    /// Target a specific master edge on an owner solid or polysurface.
    pub const fn master_edge(owner_id: CurveId, edge_index: u32) -> Self {
        Self {
            object_id: owner_id,
            edge_index: Some(edge_index),
        }
    }

    /// Validate that the referenced object identity is non-nil.
    pub fn validate(&self) -> Result<(), DimCurveLengthError> {
        if self.object_id == [0; 16] {
            return Err(DimCurveLengthError::NilIdentity);
        }
        Ok(())
    }
}

/// Exact curve geometry supported for exact arc-length measurement.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactCurve {
    /// Exact line segment between two 3-D world points.
    Line { start: Point3, end: Point3 },
    /// Exact circular arc with positive radius and positive sweep angle in radians.
    Arc { radius: f64, sweep_radians: f64 },
    /// Exact circular helix with positive radius, axial pitch per turn, and positive turns.
    Helix { radius: f64, pitch: f64, turns: f64 },
    /// Exact openNURBS NURBS curve (`knots.len() == cv_count + order - 2`,
    /// homogeneous control points `[x*w, y*w, z*w, w]`).
    Nurbs {
        order: usize,
        knots: Vec<f64>,
        cvs: Vec<f64>,
        rational: bool,
    },
    /// Composite exact curve of one or more exact segments.
    PolyCurve { segments: Vec<ExactCurve> },
    /// Exact master edge owned by a solid/B-Rep (never a proxy triangle edge).
    MasterEdge {
        owner_id: CurveId,
        edge_index: u32,
        curve: Box<ExactCurve>,
    },
    /// OpenNURBS encoded 3-D curve record (`Encode()` bytes).
    EncodedRecord { bytes: Vec<u8> },
}

/// Measured curve or edge carrying exact geometry and any optional viewport
/// display proxy polyline. Exact measurement ignores `display_polyline`.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveTarget {
    pub exact: ExactCurve,
    pub display_polyline: Option<Vec<Point3>>,
}

impl CurveTarget {
    /// Construct a target from exact geometry with no attached display proxy.
    pub fn exact_only(exact: ExactCurve) -> Self {
        Self {
            exact,
            display_polyline: None,
        }
    }

    /// Construct a target from exact geometry alongside a viewport display polyline.
    pub fn with_display_polyline(exact: ExactCurve, display_polyline: Vec<Point3>) -> Self {
        Self {
            exact,
            display_polyline: Some(display_polyline),
        }
    }
}

/// Placement mode for `DimCurveLength` (`Type=Leader|Text`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DimCurveLengthType {
    Leader,
    Text,
}

impl DimCurveLengthType {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Leader => "Leader",
            Self::Text => "Text",
        }
    }
}

/// Annotation placement geometry in world coordinates.
#[derive(Clone, Debug, PartialEq)]
pub enum AnnotationPlacement {
    Text { position: Point3 },
    Leader { points: Vec<Point3> },
}

impl AnnotationPlacement {
    pub fn placement_type(&self) -> DimCurveLengthType {
        match self {
            Self::Text { .. } => DimCurveLengthType::Text,
            Self::Leader { .. } => DimCurveLengthType::Leader,
        }
    }

    pub fn validate(&self) -> Result<(), DimCurveLengthError> {
        match self {
            Self::Text { position } => {
                if !position.iter().all(|v| v.is_finite()) {
                    return Err(DimCurveLengthError::NonFiniteGeometry);
                }
                Ok(())
            }
            Self::Leader { points } => {
                if points.len() < 2 || points.len() > MAX_LEADER_POINTS {
                    return Err(DimCurveLengthError::InvalidPlacement);
                }
                for pt in points {
                    if !pt.iter().all(|v| v.is_finite()) {
                        return Err(DimCurveLengthError::NonFiniteGeometry);
                    }
                }
                Ok(())
            }
        }
    }
}

/// Annotation style and display-formatting rules applied only at render time.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyleSpec {
    pub style_name: String,
    pub display_mode: DisplayMode,
    pub precision: i64,
    pub prefix: String,
    pub suffix: String,
    pub text_height: f64,
    pub arrow_size: f64,
}

impl Default for AnnotationStyleSpec {
    fn default() -> Self {
        Self {
            style_name: "Default".to_owned(),
            display_mode: DisplayMode::Decimal,
            precision: 2,
            prefix: String::new(),
            suffix: String::new(),
            text_height: 1.0,
            arrow_size: 1.0,
        }
    }
}

impl AnnotationStyleSpec {
    /// Validate style metadata, precision bounds for the chosen display mode, and scale sizes.
    pub fn validate(&self) -> Result<(), DimCurveLengthError> {
        if self.style_name.is_empty()
            || self.style_name.len() > MAX_STYLE_TEXT_BYTES
            || self.prefix.len() > MAX_STYLE_TEXT_BYTES
            || self.suffix.len() > MAX_STYLE_TEXT_BYTES
        {
            return Err(DimCurveLengthError::InvalidStyle);
        }
        if !self.text_height.is_finite()
            || self.text_height <= 0.0
            || !self.arrow_size.is_finite()
            || self.arrow_size <= 0.0
        {
            return Err(DimCurveLengthError::InvalidStyle);
        }
        let precision_ok = match self.display_mode {
            DisplayMode::Decimal => (0..=12).contains(&self.precision),
            DisplayMode::Fractional | DisplayMode::FeetInch => (1..=1024).contains(&self.precision),
        };
        if !precision_ok {
            return Err(DimCurveLengthError::InvalidStyle);
        }
        Ok(())
    }
}

/// Classified error for exact curve-length calculation and live-field management.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimCurveLengthError {
    NilIdentity,
    NonFiniteGeometry,
    InvalidCurveParameters,
    EmptyCompositeCurve,
    UnrecognizedRecord,
    CurveLengthRefusal(CurveLengthRefusal),
    InvalidPlacement,
    InvalidStyle,
    TargetNotFound,
    TargetMismatch,
    NonConvergentQuadrature,
    FormatError(UnitFormatError),
}

impl fmt::Display for DimCurveLengthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NilIdentity => write!(f, "target identity must not be nil"),
            Self::NonFiniteGeometry => write!(f, "geometry coordinates must be finite"),
            Self::InvalidCurveParameters => write!(f, "curve parameters are invalid or degenerate"),
            Self::EmptyCompositeCurve => {
                write!(f, "composite curve must contain at least one segment")
            }
            Self::UnrecognizedRecord => write!(f, "unrecognized encoded curve record"),
            Self::CurveLengthRefusal(r) => write!(f, "{}", r.reason()),
            Self::InvalidPlacement => write!(f, "invalid annotation placement"),
            Self::InvalidStyle => write!(f, "invalid annotation style"),
            Self::TargetNotFound => write!(f, "target curve or edge was not found"),
            Self::TargetMismatch => {
                write!(f, "target geometry identity disagrees with field reference")
            }
            Self::NonConvergentQuadrature => {
                write!(f, "arc-length quadrature did not converge")
            }
            Self::FormatError(err) => write!(f, "unit formatting failed: {err:?}"),
        }
    }
}

impl From<CurveLengthRefusal> for DimCurveLengthError {
    fn from(value: CurveLengthRefusal) -> Self {
        Self::CurveLengthRefusal(value)
    }
}

impl From<UnitFormatError> for DimCurveLengthError {
    fn from(value: UnitFormatError) -> Self {
        Self::FormatError(value)
    }
}

/// Live evaluation state of a `CurveLengthField`.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldStatus {
    Resolved { exact_length: f64 },
    Missing,
    Invalid(DimCurveLengthError),
}

/// Live curve-length annotation field linking a curve/edge target to its exact length.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveLengthField {
    target: CurveTargetRef,
    style: AnnotationStyleSpec,
    placement: AnnotationPlacement,
    status: FieldStatus,
}

impl CurveLengthField {
    /// Create a live curve-length field and resolve its initial exact arc length.
    /// Returns `TargetNotFound` if the target curve/edge does not exist at creation time.
    pub fn new<F>(
        target: CurveTargetRef,
        style: AnnotationStyleSpec,
        placement: AnnotationPlacement,
        mut lookup: F,
    ) -> Result<Self, DimCurveLengthError>
    where
        F: FnMut(&CurveTargetRef) -> Option<CurveTarget>,
    {
        target.validate()?;
        style.validate()?;
        placement.validate()?;
        let Some(curve_target) = lookup(&target) else {
            return Err(DimCurveLengthError::TargetNotFound);
        };
        Self::from_target(target, style, placement, &curve_target)
    }

    /// Create a live curve-length field directly from an already-resolved `CurveTarget`.
    pub fn from_target(
        target_ref: CurveTargetRef,
        style: AnnotationStyleSpec,
        placement: AnnotationPlacement,
        curve_target: &CurveTarget,
    ) -> Result<Self, DimCurveLengthError> {
        target_ref.validate()?;
        style.validate()?;
        placement.validate()?;
        validate_target_match(&target_ref, curve_target)?;
        let exact_length = exact_target_length(curve_target)?;
        Ok(Self {
            target: target_ref,
            style,
            placement,
            status: FieldStatus::Resolved { exact_length },
        })
    }

    /// Recompute the live field against the current document state.
    /// When the target curve/edge was deleted (`None`), transitions cleanly to `FieldStatus::Missing`.
    pub fn recompute<F>(&mut self, mut lookup: F) -> &FieldStatus
    where
        F: FnMut(&CurveTargetRef) -> Option<CurveTarget>,
    {
        self.status = match lookup(&self.target) {
            None => FieldStatus::Missing,
            Some(curve_target) => match validate_target_match(&self.target, &curve_target)
                .and_then(|()| exact_target_length(&curve_target))
            {
                Ok(exact_length) => FieldStatus::Resolved { exact_length },
                Err(err) => FieldStatus::Invalid(err),
            },
        };
        &self.status
    }

    /// Validate all structural invariants of the live field.
    pub fn validate(&self) -> Result<(), DimCurveLengthError> {
        self.target.validate()?;
        self.style.validate()?;
        self.placement.validate()?;
        if let FieldStatus::Resolved { exact_length } = self.status {
            if !exact_length.is_finite() || exact_length < 0.0 {
                return Err(DimCurveLengthError::InvalidCurveParameters);
            }
        }
        Ok(())
    }

    pub fn target(&self) -> &CurveTargetRef {
        &self.target
    }

    pub fn style(&self) -> &AnnotationStyleSpec {
        &self.style
    }

    pub fn set_style(&mut self, style: AnnotationStyleSpec) -> Result<(), DimCurveLengthError> {
        style.validate()?;
        self.style = style;
        Ok(())
    }

    pub fn placement(&self) -> &AnnotationPlacement {
        &self.placement
    }

    pub fn placement_type(&self) -> DimCurveLengthType {
        self.placement.placement_type()
    }

    pub fn status(&self) -> &FieldStatus {
        &self.status
    }

    /// Unrounded exact `f64` arc length when resolved, or `None` when missing/invalid.
    pub fn exact_length(&self) -> Option<f64> {
        match self.status {
            FieldStatus::Resolved { exact_length } => Some(exact_length),
            FieldStatus::Missing | FieldStatus::Invalid(_) => None,
        }
    }

    /// Format the live field text at render time through `unitformat.rs`.
    /// Missing fields return `MISSING_FIELD_MARKER`; invalid fields return `INVALID_FIELD_MARKER`.
    pub fn format_text(&self) -> Result<String, DimCurveLengthError> {
        match &self.status {
            FieldStatus::Resolved { exact_length } => {
                let formatted =
                    format_checked(*exact_length, self.style.display_mode, self.style.precision)?;
                Ok(format!(
                    "{}{}{}",
                    self.style.prefix, formatted, self.style.suffix
                ))
            }
            FieldStatus::Missing => Ok(MISSING_FIELD_MARKER.to_owned()),
            FieldStatus::Invalid(_) => Ok(INVALID_FIELD_MARKER.to_owned()),
        }
    }

    /// Render the live field text, falling back to `INVALID_FIELD_MARKER` only on a formatting error.
    pub fn render_text(&self) -> String {
        self.format_text()
            .unwrap_or_else(|_| INVALID_FIELD_MARKER.to_owned())
    }
}

/// Validate that explicit `MasterEdge` geometry matches `CurveTargetRef`, and that
/// master-edge references carry `ExactCurve::MasterEdge` provenance.
pub fn validate_target_match(
    target_ref: &CurveTargetRef,
    curve_target: &CurveTarget,
) -> Result<(), DimCurveLengthError> {
    match (&target_ref.edge_index, &curve_target.exact) {
        (
            Some(ref_edge),
            ExactCurve::MasterEdge {
                owner_id,
                edge_index,
                ..
            },
        ) => {
            if *owner_id == [0; 16] {
                return Err(DimCurveLengthError::NilIdentity);
            }
            if *owner_id != target_ref.object_id || *edge_index != *ref_edge {
                return Err(DimCurveLengthError::TargetMismatch);
            }
        }
        (Some(_), _) => return Err(DimCurveLengthError::TargetMismatch),
        (
            None,
            ExactCurve::MasterEdge {
                owner_id,
                edge_index,
                ..
            },
        ) => {
            if *owner_id == [0; 16] {
                return Err(DimCurveLengthError::NilIdentity);
            }
            if *target_ref != CurveTargetRef::master_edge(*owner_id, *edge_index) {
                return Err(DimCurveLengthError::TargetMismatch);
            }
        }
        (None, _) => {}
    }
    Ok(())
}

/// Adaptive 24-point Gauss-Legendre quadrature over a smooth interval `[lo, hi]`,
/// reusing `arclength::gauss_legendre_24` and `arclength::gauss_span_with`.
pub fn adaptive_quadrature_span<F: Fn(f64) -> Option<f64>>(
    lo: f64,
    hi: f64,
    rel_tol: f64,
    speed: &F,
) -> Option<f64> {
    adaptive_quadrature_impl(lo, hi, rel_tol, false, speed)
}

fn adaptive_quadrature_strict<F: Fn(f64) -> Option<f64>>(
    lo: f64,
    hi: f64,
    rel_tol: f64,
    speed: &F,
) -> Option<f64> {
    adaptive_quadrature_impl(lo, hi, rel_tol, true, speed)
}

fn adaptive_quadrature_impl<F: Fn(f64) -> Option<f64>>(
    lo: f64,
    hi: f64,
    rel_tol: f64,
    require_converge: bool,
    speed: &F,
) -> Option<f64> {
    fn recurse<F: Fn(f64) -> Option<f64>>(
        lo: f64,
        hi: f64,
        whole: f64,
        depth: usize,
        cfg: (f64, bool),
        rule: (&[f64], &[f64]),
        speed: &F,
    ) -> Option<f64> {
        let (rel_tol, require_converge) = cfg;
        let mid = 0.5 * (lo + hi);
        if !(lo < mid && mid < hi) {
            return (!require_converge || whole == 0.0).then_some(whole);
        }
        let (nodes, weights) = rule;
        let left = gauss_span_with(lo, mid, nodes, weights, speed)?;
        let right = gauss_span_with(mid, hi, nodes, weights, speed)?;
        let split = left + right;
        if !split.is_finite() {
            return None;
        }
        let err = (whole - split).abs();
        let scale = split.abs().max(1.0);
        if err <= rel_tol * scale {
            return Some(split);
        }
        if depth >= MAX_ADAPTIVE_DEPTH {
            return (!require_converge).then_some(split);
        }
        let l = recurse(
            lo,
            mid,
            left,
            depth + 1,
            (rel_tol * 0.5, require_converge),
            rule,
            speed,
        )?;
        let r = recurse(
            mid,
            hi,
            right,
            depth + 1,
            (rel_tol * 0.5, require_converge),
            rule,
            speed,
        )?;
        let total = l + r;
        total.is_finite().then_some(total)
    }

    if !lo.is_finite() || !hi.is_finite() || !rel_tol.is_finite() || rel_tol <= 0.0 {
        return None;
    }
    if hi <= lo {
        return (hi == lo).then_some(0.0);
    }
    let (nodes, weights) = gauss_legendre_24();
    let whole = gauss_span_with(lo, hi, nodes, weights, speed)?;
    recurse(
        lo,
        hi,
        whole,
        0,
        (rel_tol, require_converge),
        (nodes, weights),
        speed,
    )
}

/// Measure the exact unrounded `f64` arc length of a `CurveTarget`.
/// Any attached `display_polyline` is strictly ignored.
pub fn exact_target_length(target: &CurveTarget) -> Result<f64, DimCurveLengthError> {
    exact_curve_length(&target.exact)
}

/// Neumaier compensated summation for accurate multi-span arc-length accumulation.
fn neumaier_add(sum: &mut f64, comp: &mut f64, term: f64) {
    let t = *sum + term;
    if sum.abs() >= term.abs() {
        *comp += (*sum - t) + term;
    } else {
        *comp += (term - t) + *sum;
    }
    *sum = t;
}

/// Measure the exact unrounded `f64` arc length of an `ExactCurve`.
pub fn exact_curve_length(curve: &ExactCurve) -> Result<f64, DimCurveLengthError> {
    match curve {
        ExactCurve::Line { start, end } => {
            if !start.iter().chain(end.iter()).all(|v| v.is_finite()) {
                return Err(DimCurveLengthError::NonFiniteGeometry);
            }
            let len = dist3(*start, *end);
            if !len.is_finite() || len < 0.0 {
                return Err(DimCurveLengthError::InvalidCurveParameters);
            }
            Ok(len)
        }
        ExactCurve::Arc {
            radius,
            sweep_radians,
        } => {
            if !radius.is_finite() || !sweep_radians.is_finite() {
                return Err(DimCurveLengthError::NonFiniteGeometry);
            }
            if *radius <= 0.0 || *sweep_radians <= 0.0 {
                return Err(DimCurveLengthError::InvalidCurveParameters);
            }
            let len = *radius * *sweep_radians;
            if !len.is_finite() || len <= 0.0 {
                return Err(DimCurveLengthError::InvalidCurveParameters);
            }
            Ok(len)
        }
        ExactCurve::Helix {
            radius,
            pitch,
            turns,
        } => helix_exact_length(*radius, *pitch, *turns),
        ExactCurve::Nurbs {
            order,
            knots,
            cvs,
            rational,
        } => nurbs_exact_length(*order, knots, cvs, *rational),
        ExactCurve::PolyCurve { segments } => {
            if segments.is_empty() {
                return Err(DimCurveLengthError::EmptyCompositeCurve);
            }
            let mut sum = 0.0_f64;
            let mut comp = 0.0_f64;
            for seg in segments {
                let seg_len = exact_curve_length(seg)?;
                neumaier_add(&mut sum, &mut comp, seg_len);
            }
            let total = sum + comp;
            if !total.is_finite() || total < 0.0 {
                return Err(DimCurveLengthError::InvalidCurveParameters);
            }
            Ok(total)
        }
        ExactCurve::MasterEdge {
            owner_id,
            edge_index: _,
            curve,
        } => {
            if *owner_id == [0; 16] {
                return Err(DimCurveLengthError::NilIdentity);
            }
            exact_curve_length(curve)
        }
        ExactCurve::EncodedRecord { bytes } => encoded_record_exact_length(bytes),
    }
}

fn helix_exact_length(radius: f64, pitch: f64, turns: f64) -> Result<f64, DimCurveLengthError> {
    if !radius.is_finite() || !pitch.is_finite() || !turns.is_finite() {
        return Err(DimCurveLengthError::NonFiniteGeometry);
    }
    if radius <= 0.0 || turns <= 0.0 {
        return Err(DimCurveLengthError::InvalidCurveParameters);
    }
    // Parameterize u in [0, 1] with theta = TAU * turns * u, pulling TAU out of
    // the integrand so short helices (e.g. radius=1e308, turns=0.01) never overflow
    // an intermediate circumference or quadrature sum.
    let turns_radius = turns * radius;
    let turns_pitch_over_tau = turns * (pitch / TAU);
    if !turns_radius.is_finite() || !turns_pitch_over_tau.is_finite() {
        return Err(DimCurveLengthError::InvalidCurveParameters);
    }
    let speed = |u: f64| -> Option<f64> {
        let theta = TAU * turns * u;
        if !theta.is_finite() {
            return None;
        }
        let (sin_t, cos_t) = theta.dsin_cos();
        let s = dist3(
            [0.0, 0.0, 0.0],
            [
                -turns_radius * sin_t,
                turns_radius * cos_t,
                turns_pitch_over_tau,
            ],
        );
        s.is_finite().then_some(s)
    };

    let quarter_steps = (turns * 4.0).ceil();
    let max_spans = 4_096usize;
    let spans = if quarter_steps.is_finite() && quarter_steps >= 1.0 {
        (quarter_steps as usize).clamp(1, max_spans)
    } else {
        max_spans
    };

    let mut sum = 0.0_f64;
    let mut comp = 0.0_f64;
    for idx in 0..spans {
        let lo = (idx as f64) / (spans as f64);
        let hi = ((idx + 1) as f64) / (spans as f64);
        let seg_len = adaptive_quadrature_span(lo, hi, ADAPTIVE_REL_TOL, &speed)
            .ok_or(DimCurveLengthError::InvalidCurveParameters)?;
        neumaier_add(&mut sum, &mut comp, seg_len);
    }
    let total = (sum + comp) * TAU;
    if !total.is_finite() || total < 0.0 {
        return Err(DimCurveLengthError::InvalidCurveParameters);
    }
    Ok(total)
}

fn integrate_log_clustered<F: Fn(f64) -> Option<f64>>(lo: f64, hi: f64, speed: &F) -> Option<f64> {
    // Cluster sub-intervals geometrically toward both endpoints to capture sharp
    // rational boundary layers (e.g. extreme control-point weight ratios).
    let span = hi - lo;
    let mid = 0.5 * (lo + hi);
    if !(lo < mid && mid < hi) {
        return adaptive_quadrature_span(lo, hi, ADAPTIVE_REL_TOL, speed);
    }
    let mut left_cuts = Vec::new();
    let mut cur = mid;
    left_cuts.push(cur);
    for _ in 0..80 {
        let next = lo + 0.25 * (cur - lo);
        if !(lo < next && next < cur) {
            break;
        }
        left_cuts.push(next);
        cur = next;
    }
    left_cuts.push(lo);
    left_cuts.reverse();

    let mut right_cuts = Vec::new();
    let mut cur_r = mid;
    right_cuts.push(cur_r);
    for _ in 0..80 {
        let next = hi - 0.25 * (hi - cur_r);
        if !(cur_r < next && next < hi) {
            break;
        }
        right_cuts.push(next);
        cur_r = next;
    }
    right_cuts.push(hi);

    let mut sum = 0.0_f64;
    let mut comp = 0.0_f64;
    let _ = span;
    for pair in left_cuts.windows(2).chain(right_cuts.windows(2)) {
        if let (Some(&a), Some(&b)) = (pair.first(), pair.get(1)) {
            if b > a {
                let seg = adaptive_quadrature_strict(a, b, ADAPTIVE_REL_TOL, speed)?;
                neumaier_add(&mut sum, &mut comp, seg);
            }
        }
    }
    let total = sum + comp;
    total.is_finite().then_some(total)
}

fn nurbs_exact_length(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Result<f64, DimCurveLengthError> {
    let (cv_count, _, _) = validate_nurbs_inputs(order, knots, cvs)?;
    let curve = Nurbs::new(order, knots, cvs, rational).ok_or(
        DimCurveLengthError::CurveLengthRefusal(CurveLengthRefusal::InvalidOrderOrCvCount),
    )?;
    let span_count = cv_count + 1 - order;

    let mut sum = 0.0_f64;
    let mut comp = 0.0_f64;
    for span in 0..span_count {
        let (Some(&lo), Some(&hi)) = (knots.get(span + order - 2), knots.get(span + order - 1))
        else {
            return Err(DimCurveLengthError::CurveLengthRefusal(
                CurveLengthRefusal::InvalidKnotCount,
            ));
        };
        if hi <= lo {
            continue;
        }
        let speed = |t: f64| -> Option<f64> {
            let [_, v] = curve.point_and_tangent_in_span(span, t);
            let s = dist3([0.0, 0.0, 0.0], v);
            s.is_finite().then_some(s)
        };
        let mut extreme_weights = false;
        if rational {
            if let Some(span_cvs) = cvs.get(span * 4..(span + order) * 4) {
                let mut w_min = f64::INFINITY;
                let mut w_max = 0.0_f64;
                for cv in span_cvs.chunks_exact(4) {
                    w_min = w_min.min(cv[3]);
                    w_max = w_max.max(cv[3]);
                }
                if w_min > 0.0 && w_max / w_min > 1e4 {
                    extreme_weights = true;
                }
            }
        }
        let mut seg_len = if extreme_weights {
            integrate_log_clustered(lo, hi, &speed)
                .ok_or(DimCurveLengthError::NonConvergentQuadrature)?
        } else {
            adaptive_quadrature_span(lo, hi, ADAPTIVE_REL_TOL, &speed).ok_or(
                DimCurveLengthError::CurveLengthRefusal(CurveLengthRefusal::NonFiniteDerivative),
            )?
        };

        // Multi-sample interior polyline lower bound catches concentrated rational layers
        // even when endpoint chord is zero (e.g. folded spans).
        let mut prev_p = curve.point_in_span(span, lo);
        let mut lower_bound = 0.0_f64;
        for step in 1..=8 {
            let t = if step == 8 {
                hi
            } else {
                lo + (hi - lo) * (step as f64) / 8.0
            };
            let next_p = curve.point_in_span(span, t);
            let seg = dist3(prev_p, next_p);
            if !seg.is_finite() {
                return Err(DimCurveLengthError::NonFiniteGeometry);
            }
            lower_bound += seg;
            prev_p = next_p;
        }
        let bound_tol = 1e-9 * lower_bound.max(1.0);
        if seg_len + bound_tol < lower_bound {
            seg_len = integrate_log_clustered(lo, hi, &speed)
                .ok_or(DimCurveLengthError::NonConvergentQuadrature)?;
            if seg_len + bound_tol < lower_bound {
                return Err(DimCurveLengthError::NonConvergentQuadrature);
            }
        }
        neumaier_add(&mut sum, &mut comp, seg_len);
    }
    let total = sum + comp;
    if !total.is_finite() || total < 0.0 {
        return Err(DimCurveLengthError::CurveLengthRefusal(
            CurveLengthRefusal::NonFiniteLength,
        ));
    }
    Ok(total)
}

fn encoded_record_exact_length(bytes: &[u8]) -> Result<f64, DimCurveLengthError> {
    encoded_record_at_depth(bytes, 0)
}

fn encoded_record_at_depth(bytes: &[u8], depth: usize) -> Result<f64, DimCurveLengthError> {
    if depth > MAX_RECORD_NESTING {
        return Err(DimCurveLengthError::UnrecognizedRecord);
    }
    let stripped = without_user_data(bytes).ok_or(DimCurveLengthError::UnrecognizedRecord)?;
    if let Some(poly) = read_polycurve(&stripped) {
        let t = poly.params();
        if !t.iter().all(|v| v.is_finite())
            || !t.windows(2).all(|w| w.first() < w.get(1))
            || poly.segments.len() + 1 != t.len()
        {
            return Err(DimCurveLengthError::UnrecognizedRecord);
        }
        let mut sum = 0.0_f64;
        let mut comp = 0.0_f64;
        for seg in poly.segments {
            let seg_len = encoded_record_at_depth(seg, depth + 1)?;
            neumaier_add(&mut sum, &mut comp, seg_len);
        }
        let total = sum + comp;
        if !total.is_finite() || total < 0.0 {
            return Err(DimCurveLengthError::InvalidCurveParameters);
        }
        return Ok(total);
    }
    let shape =
        shape_from_record(&stripped, depth).ok_or(DimCurveLengthError::UnrecognizedRecord)?;
    shape_exact_length(&shape)
}

fn shape_exact_length(shape: &Shape) -> Result<f64, DimCurveLengthError> {
    match shape {
        Shape::Line { line, t0: _, t1: _ } => {
            let start = [line[0], line[1], line[2]];
            let end = [line[3], line[4], line[5]];
            exact_curve_length(&ExactCurve::Line { start, end })
        }
        Shape::Arc(arc) => {
            let sweep = (arc.angle.1 - arc.angle.0).abs();
            exact_curve_length(&ExactCurve::Arc {
                radius: arc.radius,
                sweep_radians: sweep,
            })
        }
        Shape::Polyline(poly) => {
            let pts = poly.points();
            if pts.len() < 2 {
                return Err(DimCurveLengthError::InvalidCurveParameters);
            }
            let mut sum = 0.0_f64;
            let mut comp = 0.0_f64;
            for seg in pts.windows(2) {
                let (Some(&a), Some(&b)) = (seg.first(), seg.get(1)) else {
                    return Err(DimCurveLengthError::InvalidCurveParameters);
                };
                if !a.iter().chain(b.iter()).all(|v| v.is_finite()) {
                    return Err(DimCurveLengthError::NonFiniteGeometry);
                }
                neumaier_add(&mut sum, &mut comp, dist3(a, b));
            }
            let total = sum + comp;
            if !total.is_finite() || total < 0.0 {
                return Err(DimCurveLengthError::InvalidCurveParameters);
            }
            Ok(total)
        }
        Shape::Nurbs {
            order,
            rational,
            knots,
            cvs,
        } => nurbs_exact_length(*order, knots, cvs, *rational),
        Shape::Poly { t: _, segments } => {
            if segments.is_empty() {
                return Err(DimCurveLengthError::EmptyCompositeCurve);
            }
            let mut sum = 0.0_f64;
            let mut comp = 0.0_f64;
            for seg in segments {
                let seg_len = shape_exact_length(seg)?;
                neumaier_add(&mut sum, &mut comp, seg_len);
            }
            let total = sum + comp;
            if !total.is_finite() || total < 0.0 {
                return Err(DimCurveLengthError::InvalidCurveParameters);
            }
            Ok(total)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_quadrature_integrates_smooth_polynomial_exactly() {
        // Integral of 3*t^2 over [0, 2] is 8.0.
        let val = adaptive_quadrature_span(0.0, 2.0, 1e-12, &|t| Some(3.0 * t * t)).unwrap();
        assert!((val - 8.0).abs() <= 1e-13);
    }

    #[test]
    fn curve_target_ref_validates_non_nil() {
        assert_eq!(
            CurveTargetRef::curve([0; 16]).validate(),
            Err(DimCurveLengthError::NilIdentity)
        );
        assert!(CurveTargetRef::master_edge([1; 16], 0).validate().is_ok());
    }

    #[test]
    fn style_spec_validates_precision_and_scales() {
        assert!(AnnotationStyleSpec::default().validate().is_ok());
        assert_eq!(
            AnnotationStyleSpec {
                style_name: String::new(),
                ..AnnotationStyleSpec::default()
            }
            .validate(),
            Err(DimCurveLengthError::InvalidStyle)
        );
        assert_eq!(
            AnnotationStyleSpec {
                display_mode: DisplayMode::Decimal,
                precision: 13,
                ..AnnotationStyleSpec::default()
            }
            .validate(),
            Err(DimCurveLengthError::InvalidStyle)
        );
        assert_eq!(
            AnnotationStyleSpec {
                display_mode: DisplayMode::Fractional,
                precision: 0,
                ..AnnotationStyleSpec::default()
            }
            .validate(),
            Err(DimCurveLengthError::InvalidStyle)
        );
    }

    #[test]
    fn exact_length_rejects_unrecognized_encoded_record() {
        assert_eq!(
            exact_curve_length(&ExactCurve::EncodedRecord {
                bytes: vec![1, 2, 3, 4],
            }),
            Err(DimCurveLengthError::UnrecognizedRecord)
        );
    }
}
