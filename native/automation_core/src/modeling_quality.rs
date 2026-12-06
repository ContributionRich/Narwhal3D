//! OURS: independent modeling-quality fixture validation and scoring beyond
//! primitive or face counts.
//!
//! Inputs are supplied observation records, not measured or authenticated CAD
//! evidence. Consistency checks here do not certify a host shape, its analytic
//! master or recipe, or the provenance of provider/human claims.
//!
//! This module validates and scores deterministic CAD modeling fixtures across
//! four independent axes:
//! 1. Geometric validity (exactness, finite bounds, planar 2D / usable loops).
//! 2. Manufacturing validity (airtight solids, no open boolean operands,
//!    no mesh proxies, no assemblies mislabeled as unified solids).
//! 3. Requested feature completeness (e.g., clock plate thickness, through-bore
//!    void clearance, uniform raised marker ring, curve refit deviation).
//! 4. Assembly integrity (pairwise exact gaps and unintended intersections).
//!
//! Visual recognizability is strictly separated from geometric validity: canned
//! prose, face counts, primitive counts, or object names may NEVER mark a
//! design visually accepted. Paid/live provider or human visual evaluations are
//! optional, separately labeled evidence that never prove geometric validity.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_FIXTURE_OBJECTS: usize = 64;
const MAX_PAIRWISE_RELATIONS: usize = 2048;
const MAX_CYLINDERS_PER_OBJECT: usize = 64;
const MAX_RAISED_CANDIDATES: usize = 20;
const MAX_COORD: f64 = 1e9;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixtureCategory {
    ClockFace,
    #[serde(rename = "planar_2d")]
    Planar2d,
    VolumetricAssembly,
    ShellAndBoolean,
    CurveRefit,
    VisualSeparation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Solid,
    Surface,
    Curve,
    Point,
    MeshProxy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationExpectation {
    MustMeet,
    MustNotIntersect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualEvidenceSource {
    None,
    CannedProse,
    FaceCountMetric,
    PrimitiveCountMetric,
    ObjectNameLabel,
    LiveProviderVisual,
    HumanVisualReview,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityFailure {
    InvalidFixtureSpec,
    NonExactOrMeshProxy,
    InvalidBounds,
    #[serde(rename = "unexpected_solid_for_2d_request")]
    UnexpectedSolidFor2dRequest,
    #[serde(rename = "non_planar_2d_geometry")]
    NonPlanar2dGeometry,
    CrossingOrUnusableProfile,
    OpenOrNonAirtightBody,
    MissingRequiredSolidBody,
    OpenBooleanOperand,
    AssemblyClaimedAsUnifiedSolid,
    InvalidAssemblyReference,
    MissingAssemblyPairwiseEvidence,
    AssemblyGapDetected,
    UnintendedIntersectionDetected,
    DisconnectedAssemblyPart,
    PlateThicknessMismatch,
    MissingThroughBore,
    MissingOrMisalignedMarkers,
    MarkerSearchBudgetExceeded,
    MissingCurveComparison,
    InvalidCertifiedGlobalClaim,
    CurvePointCountMismatch,
    CurvePointCountNotReduced,
    CurveDeviationExceeded,
    CannedOrMetricVisualAcceptanceRejected,
    InvalidVisualEvidenceLabel,
    VisualRecognizabilityUnverified,
    VisualRecognizabilityRejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualStatus {
    Unverified,
    RejectedCannedOrMetric,
    InvalidLabel,
    SeparatelyLabeledAccepted,
    SeparatelyLabeledRejected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockFeatureSpec {
    pub plate_thickness: f64,
    pub bore_min_radius: f64,
    pub bore_max_radius: f64,
    pub marker_count: usize,
    pub ring_radius_tolerance: f64,
    pub angular_tolerance_rad: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurveFitSpec {
    pub source_control_points: usize,
    pub max_sampled_deviation: f64,
    pub require_reduced_points: bool,
    #[serde(default)]
    pub target_object_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestedRequirements {
    pub require_2d_planar: bool,
    pub require_manufacturing_valid: bool,
    pub require_solid_bodies: bool,
    pub allow_multi_object_assembly: bool,
    #[serde(default)]
    pub require_all_parts_connected: bool,
    pub max_assembly_gap: Option<f64>,
    pub min_disjoint_clearance: Option<f64>,
    #[serde(default)]
    pub clearance_exempt_pairs: Vec<[String; 2]>,
    pub clock_spec: Option<ClockFeatureSpec>,
    pub curve_fit_spec: Option<CurveFitSpec>,
    pub require_visual_recognizability: bool,
}

/// Supplied full world-Z cylindrical envelope, not an arbitrary trimmed patch.
/// For clock clearance, non-void features raised from the plate top are treated
/// conservatively as occupied disk envelopes; other shapes/placements are not
/// evaluated for obstruction. A passing check is not a CAD passage proof.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CylinderFeature {
    pub center: [f64; 2],
    pub radius: f64,
    pub z_low: f64,
    pub z_high: f64,
    pub is_through_void: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedObject {
    pub id: String,
    pub kind: ObjectKind,
    pub exact: bool,
    pub airtight: bool,
    pub solid: bool,
    pub planar: Option<bool>,
    pub closed: Option<bool>,
    pub profile_usable_for_solid: Option<bool>,
    pub volume: Option<f64>,
    pub face_count: u32,
    pub bounds: [[f64; 3]; 2],
    #[serde(default)]
    pub cylinders: Vec<CylinderFeature>,
    pub control_point_count: Option<usize>,
    #[serde(default)]
    pub base_z_high: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairwiseRelation {
    pub left: String,
    pub right: String,
    pub relation: RelationExpectation,
    pub measured_distance: f64,
    pub intersects: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedCurveComparison {
    pub source_points: usize,
    pub candidate_points: usize,
    pub maximum_sampled_distance: f64,
    pub certified_global_maximum: bool,
    #[serde(default)]
    pub candidate_object_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualEvidenceClaim {
    pub source: VisualEvidenceSource,
    pub claimed_accepted: bool,
    pub prose_or_label: Option<String>,
    pub provider_run_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedDesign {
    pub objects: Vec<ObservedObject>,
    #[serde(default)]
    pub pairwise_relations: Vec<PairwiseRelation>,
    #[serde(default)]
    pub boolean_operands_open: bool,
    #[serde(default)]
    pub claimed_unified_solid: bool,
    pub curve_comparison: Option<ObservedCurveComparison>,
    pub visual_claim: VisualEvidenceClaim,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedOutcome {
    pub geometric_valid: bool,
    pub manufacturing_valid: bool,
    pub features_complete: bool,
    pub assembly_valid: bool,
    pub visual_accepted: bool,
    pub overall_passed: bool,
    pub expected_failures: Vec<QualityFailure>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualityFixture {
    pub id: String,
    pub category: FixtureCategory,
    pub description: String,
    pub units: String,
    pub tolerance: f64,
    pub requirements: RequestedRequirements,
    pub observed: ObservedDesign,
    pub expected: ExpectedOutcome,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureCatalog {
    pub version: u8,
    pub provenance: String,
    pub fixtures: Vec<QualityFixture>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VisualRecognizabilityVerdict {
    pub status: VisualStatus,
    pub accepted: bool,
    pub separately_labeled_evidence: bool,
    pub canned_or_metric_rejected: bool,
    pub authoritative_geometry_proof: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct QualityScore {
    pub geometric_valid: bool,
    pub manufacturing_valid: bool,
    pub features_complete: bool,
    pub assembly_valid: bool,
    pub visual_recognizability: VisualRecognizabilityVerdict,
    pub geometry_score_bps: u16,
    pub manufacturing_score_bps: u16,
    pub feature_score_bps: u16,
    pub assembly_score_bps: u16,
    pub overall_passed: bool,
    pub failures: Vec<QualityFailure>,
}

fn valid_label(s: &str, max_len: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max_len && !s.chars().any(char::is_control)
}

fn valid_bounds(bounds: &[[f64; 3]; 2]) -> bool {
    bounds
        .iter()
        .flatten()
        .all(|v| v.is_finite() && v.abs() <= MAX_COORD)
        && (0..3).all(|i| bounds[0][i] <= bounds[1][i])
}

/// Exact Euclidean distance between two axis-aligned bounding boxes.
/// Any exact shape minimum distance must be at least `aabb_distance(a, b)`.
pub fn aabb_distance(a: &[[f64; 3]; 2], b: &[[f64; 3]; 2]) -> f64 {
    let mut sum_sq = 0.0_f64;
    for i in 0..3 {
        let gap = if a[1][i] < b[0][i] {
            b[0][i] - a[1][i]
        } else if b[1][i] < a[0][i] {
            a[0][i] - b[1][i]
        } else {
            0.0
        };
        sum_sq += gap * gap;
    }
    sum_sq.sqrt()
}

fn cylinder_fits_bounds(cyl: &CylinderFeature, bounds: &[[f64; 3]; 2], tol: f64) -> bool {
    (0..2).all(|axis| {
        cyl.center[axis] - cyl.radius >= bounds[0][axis] - tol
            && cyl.center[axis] + cyl.radius <= bounds[1][axis] + tol
    }) && cyl.z_low >= bounds[0][2] - tol
        && cyl.z_high <= bounds[1][2] + tol
}

fn validate_fixture_spec(fixture: &QualityFixture) -> bool {
    if !valid_label(&fixture.id, 96)
        || !valid_label(&fixture.description, 512)
        || !crate::plan::fixed_scale_unit(&fixture.units)
        || !fixture.tolerance.is_finite()
        || fixture.tolerance <= 0.0
        || fixture.tolerance > 1.0
        || fixture.observed.objects.is_empty()
        || fixture.observed.objects.len() > MAX_FIXTURE_OBJECTS
        || fixture.observed.pairwise_relations.len() > MAX_PAIRWISE_RELATIONS
    {
        return false;
    }
    if let Some(gap) = fixture.requirements.max_assembly_gap
        && (!gap.is_finite() || gap < 0.0)
    {
        return false;
    }
    if let Some(clearance) = fixture.requirements.min_disjoint_clearance
        && (!clearance.is_finite() || clearance < 0.0)
    {
        return false;
    }
    if fixture.requirements.clearance_exempt_pairs.len() > MAX_PAIRWISE_RELATIONS {
        return false;
    }
    if let Some(spec) = &fixture.requirements.clock_spec
        && (!spec.plate_thickness.is_finite()
            || spec.plate_thickness <= 0.0
            || !spec.bore_min_radius.is_finite()
            || spec.bore_min_radius <= 0.0
            || !spec.bore_max_radius.is_finite()
            || spec.bore_max_radius < spec.bore_min_radius
            || !(3..=MAX_RAISED_CANDIDATES).contains(&spec.marker_count)
            || !spec.ring_radius_tolerance.is_finite()
            || spec.ring_radius_tolerance <= 0.0
            || !spec.angular_tolerance_rad.is_finite()
            || spec.angular_tolerance_rad <= 0.0)
    {
        return false;
    }
    if let Some(spec) = &fixture.requirements.curve_fit_spec
        && (spec.source_control_points < 2
            || !spec.max_sampled_deviation.is_finite()
            || spec.max_sampled_deviation <= 0.0
            || spec
                .target_object_id
                .as_deref()
                .is_some_and(|id| !valid_label(id, 96)))
    {
        return false;
    }
    let mut seen_ids = BTreeSet::new();
    for obj in &fixture.observed.objects {
        if !valid_label(&obj.id, 96)
            || !seen_ids.insert(obj.id.as_str())
            || obj.cylinders.len() > MAX_CYLINDERS_PER_OBJECT
            || obj
                .base_z_high
                .is_some_and(|z| !z.is_finite() || z < obj.bounds[0][2] || z > obj.bounds[1][2])
        {
            return false;
        }
        for cyl in &obj.cylinders {
            if !cyl.center[0].is_finite()
                || !cyl.center[1].is_finite()
                || !cyl.radius.is_finite()
                || cyl.radius <= 0.0
                || !cyl.z_low.is_finite()
                || !cyl.z_high.is_finite()
                || cyl.z_low >= cyl.z_high
                || cyl.center.iter().any(|v| v.abs() > MAX_COORD)
                || cyl.radius > MAX_COORD
                || cyl.z_low.abs() > MAX_COORD
                || cyl.z_high.abs() > MAX_COORD
                // These records describe full world-Z cylindrical envelopes, not
                // arbitrary trimmed patches. This is input consistency only, not
                // a measurement or certification of the underlying CAD shape.
                || (valid_bounds(&obj.bounds)
                    && !cylinder_fits_bounds(cyl, &obj.bounds, fixture.tolerance))
            {
                return false;
            }
        }
    }
    true
}

fn record_failure(failures: &mut BTreeSet<QualityFailure>, ok: &mut bool, failure: QualityFailure) {
    failures.insert(failure);
    *ok = false;
}

fn check_geometry_and_2d(
    fixture: &QualityFixture,
    failures: &mut BTreeSet<QualityFailure>,
) -> bool {
    let mut ok = true;
    for obj in &fixture.observed.objects {
        if !valid_bounds(&obj.bounds) {
            record_failure(failures, &mut ok, QualityFailure::InvalidBounds);
        }
        if !obj.exact || obj.kind == ObjectKind::MeshProxy {
            record_failure(failures, &mut ok, QualityFailure::NonExactOrMeshProxy);
        }
        if fixture.requirements.require_2d_planar {
            if obj.kind == ObjectKind::Solid || obj.solid {
                record_failure(
                    failures,
                    &mut ok,
                    QualityFailure::UnexpectedSolidFor2dRequest,
                );
            }
            if obj.kind != ObjectKind::Point && obj.planar != Some(true) {
                record_failure(failures, &mut ok, QualityFailure::NonPlanar2dGeometry);
            }
            if obj.closed == Some(true) && obj.profile_usable_for_solid != Some(true) {
                record_failure(failures, &mut ok, QualityFailure::CrossingOrUnusableProfile);
            }
        }
    }
    ok
}

fn check_manufacturing(fixture: &QualityFixture, failures: &mut BTreeSet<QualityFailure>) -> bool {
    let mut ok = true;
    let obs = &fixture.observed;
    if obs.boolean_operands_open {
        record_failure(failures, &mut ok, QualityFailure::OpenBooleanOperand);
    }
    if obs.objects.len() > 1 && obs.claimed_unified_solid {
        record_failure(
            failures,
            &mut ok,
            QualityFailure::AssemblyClaimedAsUnifiedSolid,
        );
    }
    let mut has_valid_solid = false;
    for obj in &obs.objects {
        if !obj.exact || obj.kind == ObjectKind::MeshProxy {
            record_failure(failures, &mut ok, QualityFailure::NonExactOrMeshProxy);
        }
        if fixture.requirements.require_manufacturing_valid {
            let needs_solid = fixture.requirements.require_solid_bodies
                && matches!(obj.kind, ObjectKind::Solid | ObjectKind::Surface);
            if obj.kind == ObjectKind::Solid || needs_solid {
                let valid_volume = obj.volume.is_some_and(|v| v.is_finite() && v > 0.0);
                if !obj.airtight || !obj.solid || !valid_volume {
                    record_failure(failures, &mut ok, QualityFailure::OpenOrNonAirtightBody);
                } else if obj.kind == ObjectKind::Solid {
                    has_valid_solid = true;
                }
            }
        } else if obj.kind == ObjectKind::Solid && obj.solid {
            has_valid_solid = true;
        }
    }
    if fixture.requirements.require_solid_bodies && !has_valid_solid {
        record_failure(failures, &mut ok, QualityFailure::MissingRequiredSolidBody);
    }
    ok
}

fn ordered_pair<'a>(a: &'a str, b: &'a str) -> (&'a str, &'a str) {
    if a <= b { (a, b) } else { (b, a) }
}

fn check_assembly(fixture: &QualityFixture, failures: &mut BTreeSet<QualityFailure>) -> bool {
    let mut ok = true;
    let tol = fixture.tolerance;
    let objects: BTreeMap<&str, &ObservedObject> = fixture
        .observed
        .objects
        .iter()
        .map(|o| (o.id.as_str(), o))
        .collect();

    if fixture.observed.objects.len() > 1 && !fixture.requirements.allow_multi_object_assembly {
        record_failure(
            failures,
            &mut ok,
            QualityFailure::AssemblyClaimedAsUnifiedSolid,
        );
    }

    let mut exempt_pairs: BTreeSet<(&str, &str)> = BTreeSet::new();
    for pair in &fixture.requirements.clearance_exempt_pairs {
        let a = pair[0].as_str();
        let b = pair[1].as_str();
        if a == b || !objects.contains_key(a) || !objects.contains_key(b) {
            record_failure(failures, &mut ok, QualityFailure::InvalidAssemblyReference);
        } else {
            exempt_pairs.insert(ordered_pair(a, b));
        }
    }

    let max_gap = fixture.requirements.max_assembly_gap.unwrap_or(tol);
    let min_clearance = fixture.requirements.min_disjoint_clearance.unwrap_or(tol);
    let mut connected_adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut observed_pairs: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut saw_must_meet = false;

    for rel in &fixture.observed.pairwise_relations {
        let Some(left_obj) = objects.get(rel.left.as_str()) else {
            record_failure(failures, &mut ok, QualityFailure::InvalidAssemblyReference);
            continue;
        };
        let Some(right_obj) = objects.get(rel.right.as_str()) else {
            record_failure(failures, &mut ok, QualityFailure::InvalidAssemblyReference);
            continue;
        };
        if rel.left == rel.right || !rel.measured_distance.is_finite() {
            record_failure(failures, &mut ok, QualityFailure::InvalidAssemblyReference);
            continue;
        }
        if !observed_pairs.insert(ordered_pair(left_obj.id.as_str(), right_obj.id.as_str())) {
            record_failure(failures, &mut ok, QualityFailure::InvalidAssemblyReference);
            continue;
        }
        match rel.relation {
            RelationExpectation::MustMeet => {
                saw_must_meet = true;
                let effective_distance = rel
                    .measured_distance
                    .max(aabb_distance(&left_obj.bounds, &right_obj.bounds));
                if rel.measured_distance < 0.0 || effective_distance > max_gap {
                    record_failure(failures, &mut ok, QualityFailure::AssemblyGapDetected);
                } else {
                    connected_adj
                        .entry(left_obj.id.as_str())
                        .or_default()
                        .push(right_obj.id.as_str());
                    connected_adj
                        .entry(right_obj.id.as_str())
                        .or_default()
                        .push(left_obj.id.as_str());
                }
            }
            RelationExpectation::MustNotIntersect => {
                if rel.intersects || rel.measured_distance < min_clearance {
                    record_failure(
                        failures,
                        &mut ok,
                        QualityFailure::UnintendedIntersectionDetected,
                    );
                }
            }
        }
    }

    if fixture.observed.objects.len() >= 2 {
        if fixture.requirements.min_disjoint_clearance.is_some() {
            let n = fixture.observed.objects.len();
            let mut missing_pair = false;
            for i in 0..n {
                for j in (i + 1)..n {
                    let pair = ordered_pair(
                        fixture.observed.objects[i].id.as_str(),
                        fixture.observed.objects[j].id.as_str(),
                    );
                    if !observed_pairs.contains(&pair) && !exempt_pairs.contains(&pair) {
                        missing_pair = true;
                        break;
                    }
                }
                if missing_pair {
                    break;
                }
            }
            if missing_pair {
                record_failure(
                    failures,
                    &mut ok,
                    QualityFailure::MissingAssemblyPairwiseEvidence,
                );
            }
        }
        if fixture.requirements.max_assembly_gap.is_some() && !saw_must_meet {
            record_failure(
                failures,
                &mut ok,
                QualityFailure::MissingAssemblyPairwiseEvidence,
            );
        }
    }

    if fixture.requirements.require_all_parts_connected && fixture.observed.objects.len() > 1 {
        let mut visited = BTreeSet::new();
        let mut stack = vec![fixture.observed.objects[0].id.as_str()];
        while let Some(node) = stack.pop() {
            if visited.insert(node)
                && let Some(neighbors) = connected_adj.get(node)
            {
                for next in neighbors {
                    if !visited.contains(next) {
                        stack.push(next);
                    }
                }
            }
        }
        if visited.len() != fixture.observed.objects.len() {
            record_failure(failures, &mut ok, QualityFailure::DisconnectedAssemblyPart);
        }
    }

    ok
}

enum RingSearchResult {
    Found([f64; 2]),
    NotFound,
    BudgetExceeded,
}

fn find_marker_ring_matching(
    raised: &[&CylinderFeature],
    target_count: usize,
    tol: f64,
    radius_tol: f64,
    angular_tol: f64,
    prefer: &dyn Fn([f64; 2]) -> bool,
) -> RingSearchResult {
    if raised.len() < target_count {
        return RingSearchResult::NotFound;
    }
    if raised.len() > MAX_RAISED_CANDIDATES {
        return RingSearchResult::BudgetExceeded;
    }

    fn verify_group(
        group: &[&CylinderFeature],
        tol: f64,
        radius_tol: f64,
        angular_tol: f64,
    ) -> Option<[f64; 2]> {
        let mut min_cyl_r = f64::INFINITY;
        let mut max_cyl_r = f64::NEG_INFINITY;
        let mut min_z_high = f64::INFINITY;
        let mut max_z_high = f64::NEG_INFINITY;
        for c in group {
            min_cyl_r = min_cyl_r.min(c.radius);
            max_cyl_r = max_cyl_r.max(c.radius);
            min_z_high = min_z_high.min(c.z_high);
            max_z_high = max_z_high.max(c.z_high);
        }
        if (max_cyl_r - min_cyl_r) > tol || (max_z_high - min_z_high) > tol {
            return None;
        }
        let n = group.len() as f64;
        let cx = group.iter().map(|c| c.center[0]).sum::<f64>() / n;
        let cy = group.iter().map(|c| c.center[1]).sum::<f64>() / n;
        let mut min_r = f64::INFINITY;
        let mut max_r = 0.0_f64;
        let mut angles = Vec::with_capacity(group.len());
        for c in group {
            let dx = c.center[0] - cx;
            let dy = c.center[1] - cy;
            let r = dx.hypot(dy);
            min_r = min_r.min(r);
            max_r = max_r.max(r);
            angles.push(dy.atan2(dx));
        }
        if min_r < tol || (max_r - min_r) > radius_tol {
            return None;
        }
        angles.sort_by(f64::total_cmp);
        let expected_step = std::f64::consts::TAU / n;
        for i in 0..group.len() {
            let next = angles[(i + 1) % group.len()];
            let gap = (next - angles[i]).rem_euclid(std::f64::consts::TAU);
            if (gap - expected_step).abs() > angular_tol {
                return None;
            }
        }
        Some([cx, cy])
    }

    struct RingSearch<'a> {
        target: usize,
        tol: f64,
        radius_tol: f64,
        angular_tol: f64,
        prefer: &'a dyn Fn([f64; 2]) -> bool,
    }

    fn search<'a>(
        cfg: &RingSearch<'_>,
        raised: &[&'a CylinderFeature],
        start: usize,
        chosen: &mut Vec<&'a CylinderFeature>,
        fallback: &mut Option<[f64; 2]>,
    ) -> Option<[f64; 2]> {
        if chosen.len() == cfg.target {
            if let Some(center) = verify_group(chosen, cfg.tol, cfg.radius_tol, cfg.angular_tol) {
                if (cfg.prefer)(center) {
                    return Some(center);
                }
                if fallback.is_none() {
                    *fallback = Some(center);
                }
            }
            return None;
        }
        let needed = cfg.target - chosen.len();
        if start + needed > raised.len() {
            return None;
        }
        for i in start..=raised.len() - needed {
            chosen.push(raised[i]);
            if let Some(center) = search(cfg, raised, i + 1, chosen, fallback) {
                return Some(center);
            }
            chosen.pop();
        }
        None
    }

    let cfg = RingSearch {
        target: target_count,
        tol,
        radius_tol,
        angular_tol,
        prefer,
    };
    let mut chosen = Vec::with_capacity(target_count);
    let mut fallback = None;
    if let Some(center) = search(&cfg, raised, 0, &mut chosen, &mut fallback) {
        return RingSearchResult::Found(center);
    }
    match fallback {
        Some(center) => RingSearchResult::Found(center),
        None => RingSearchResult::NotFound,
    }
}

fn find_marker_ring_bucketed(
    raised: &[&CylinderFeature],
    target_count: usize,
    tol: f64,
    radius_tol: f64,
    angular_tol: f64,
    prefer: &dyn Fn([f64; 2]) -> bool,
) -> RingSearchResult {
    if raised.len() < target_count {
        return RingSearchResult::NotFound;
    }
    // Group order-independently around each distinct (radius, z_high) anchor so an
    // earlier decorative cylinder cannot steal a compatible marker from a valid ring.
    let mut anchors: Vec<(f64, f64)> = Vec::new();
    let mut seen_bits = BTreeSet::new();
    for &c in raised {
        if seen_bits.insert((c.radius.to_bits(), c.z_high.to_bits())) {
            anchors.push((c.radius, c.z_high));
        }
    }
    anchors.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));

    let mut fallback: Option<[f64; 2]> = None;
    let mut budget_exceeded = false;
    for (anchor_r, anchor_z) in anchors {
        let group: Vec<&CylinderFeature> = raised
            .iter()
            .copied()
            .filter(|c| (c.radius - anchor_r).abs() <= tol && (c.z_high - anchor_z).abs() <= tol)
            .collect();
        match find_marker_ring_matching(&group, target_count, tol, radius_tol, angular_tol, prefer)
        {
            RingSearchResult::Found(center) => {
                if prefer(center) {
                    return RingSearchResult::Found(center);
                }
                if fallback.is_none() {
                    fallback = Some(center);
                }
            }
            RingSearchResult::BudgetExceeded => budget_exceeded = true,
            RingSearchResult::NotFound => {}
        }
    }
    if budget_exceeded {
        return RingSearchResult::BudgetExceeded;
    }
    if let Some(center) = fallback {
        return RingSearchResult::Found(center);
    }
    RingSearchResult::NotFound
}

fn check_clock_features(
    fixture: &QualityFixture,
    spec: &ClockFeatureSpec,
    failures: &mut BTreeSet<QualityFailure>,
    ok: &mut bool,
) {
    let tol = fixture.tolerance;
    let plate = fixture
        .observed
        .objects
        .iter()
        .filter(|o| o.kind == ObjectKind::Solid && o.airtight)
        .max_by(|a, b| {
            let area = |o: &ObservedObject| {
                (o.bounds[1][0] - o.bounds[0][0]).max(0.0)
                    * (o.bounds[1][1] - o.bounds[0][1]).max(0.0)
            };
            area(a)
                .total_cmp(&area(b))
                .then_with(|| a.volume.unwrap_or(0.0).total_cmp(&b.volume.unwrap_or(0.0)))
        });

    let Some(plate) = plate else {
        record_failure(failures, ok, QualityFailure::PlateThicknessMismatch);
        record_failure(failures, ok, QualityFailure::MissingThroughBore);
        record_failure(failures, ok, QualityFailure::MissingOrMisalignedMarkers);
        return;
    };

    let plate_bottom = plate.bounds[0][2];
    let plate_span_x = plate.bounds[1][0] - plate.bounds[0][0];
    let plate_span_y = plate.bounds[1][1] - plate.bounds[0][1];
    let outer_base_cyl = plate.cylinders.iter().find(|c| {
        let dia = 2.0 * c.radius;
        !c.is_through_void
            && (c.z_low - plate_bottom).abs() <= tol
            && dia <= plate_span_x.min(plate_span_y) + tol
            && dia >= 0.85 * plate_span_x.max(plate_span_y)
    });
    let plate_top = plate
        .base_z_high
        .or_else(|| outer_base_cyl.map(|c| c.z_high))
        .unwrap_or(plate.bounds[1][2]);
    let actual_thickness = plate_top - plate_bottom;
    if (actual_thickness - spec.plate_thickness).abs() > tol {
        record_failure(failures, ok, QualityFailure::PlateThicknessMismatch);
    }

    let bores: Vec<&CylinderFeature> = plate
        .cylinders
        .iter()
        .filter(|c| {
            c.is_through_void
                && (c.z_low - plate_bottom).abs() <= tol
                && (c.z_high - plate_top).abs() <= tol
                && c.radius >= spec.bore_min_radius - tol
                && c.radius <= spec.bore_max_radius + tol
                // Supported clearance scope: full world-Z raised cylindrical
                // features starting at the plate top (including separate objects).
                // Their occupied disk envelopes must leave this bore's full disk
                // clear. This does not test arbitrary CAD shapes or certify an
                // unbounded passage above the model from supplied observations.
                && !fixture.observed.objects.iter().any(|obj| {
                    obj.cylinders.iter().any(|raised| {
                        !raised.is_through_void
                            && (raised.z_low - plate_top).abs() <= tol
                            && raised.z_high > plate_top + tol
                            && (raised.center[0] - c.center[0])
                                .hypot(raised.center[1] - c.center[1])
                                < raised.radius + c.radius - tol
                    })
                })
        })
        .collect();

    let has_plate_contact = |obj: &ObservedObject| {
        if std::ptr::eq(obj, plate) {
            return true;
        }
        if aabb_distance(&obj.bounds, &plate.bounds) > tol {
            return false;
        }
        fixture.observed.pairwise_relations.iter().any(|rel| {
            let matches_pair = (rel.left == obj.id && rel.right == plate.id)
                || (rel.left == plate.id && rel.right == obj.id);
            matches_pair
                && rel.relation == RelationExpectation::MustMeet
                && rel.measured_distance.is_finite()
                && rel.measured_distance >= 0.0
                && rel.measured_distance <= tol
        })
    };

    let raised: Vec<&CylinderFeature> = fixture
        .observed
        .objects
        .iter()
        .filter(|o| has_plate_contact(o))
        .flat_map(|o| o.cylinders.iter())
        .filter(|c| {
            let in_plate_bbox = c.center[0] >= plate.bounds[0][0] - tol
                && c.center[0] <= plate.bounds[1][0] + tol
                && c.center[1] >= plate.bounds[0][1] - tol
                && c.center[1] <= plate.bounds[1][1] + tol;
            let in_outer_circle = outer_base_cyl.is_none_or(|outer| {
                (c.center[0] - outer.center[0]).hypot(c.center[1] - outer.center[1]) + c.radius
                    <= outer.radius + tol
            });
            !c.is_through_void
                && in_plate_bbox
                && in_outer_circle
                && (c.z_low - plate_top).abs() <= tol
                && c.z_high > plate_top + tol
        })
        .collect();

    let aligns_with_bore = |center: [f64; 2]| {
        bores
            .iter()
            .any(|b| (b.center[0] - center[0]).hypot(b.center[1] - center[1]) <= tol)
    };

    let ring_center = match find_marker_ring_bucketed(
        &raised,
        spec.marker_count,
        tol,
        spec.ring_radius_tolerance,
        spec.angular_tolerance_rad,
        &aligns_with_bore,
    ) {
        RingSearchResult::Found(center) => Some(center),
        RingSearchResult::NotFound => {
            record_failure(failures, ok, QualityFailure::MissingOrMisalignedMarkers);
            None
        }
        RingSearchResult::BudgetExceeded => {
            record_failure(failures, ok, QualityFailure::MarkerSearchBudgetExceeded);
            None
        }
    };

    let bore_ok = match ring_center {
        Some(center) => aligns_with_bore(center),
        None => !bores.is_empty(),
    };
    if !bore_ok {
        record_failure(failures, ok, QualityFailure::MissingThroughBore);
    }
}

fn check_curve_fit(
    spec: &CurveFitSpec,
    objects: &[ObservedObject],
    comparison: Option<&ObservedCurveComparison>,
    failures: &mut BTreeSet<QualityFailure>,
    ok: &mut bool,
) {
    let Some(cmp) = comparison else {
        record_failure(failures, ok, QualityFailure::MissingCurveComparison);
        return;
    };
    if cmp.certified_global_maximum {
        record_failure(failures, ok, QualityFailure::InvalidCertifiedGlobalClaim);
    }
    let candidate_id_ok = match (&spec.target_object_id, &cmp.candidate_object_id) {
        (Some(target), Some(obs_id)) => target == obs_id,
        _ => true,
    };
    let required_id = spec
        .target_object_id
        .as_deref()
        .or(cmp.candidate_object_id.as_deref());
    let curve_objects: Vec<&ObservedObject> = objects
        .iter()
        .filter(|obj| obj.kind == ObjectKind::Curve)
        .collect();
    let observed_candidate_matches = cmp.candidate_points >= 2
        && candidate_id_ok
        && match required_id {
            Some(id) => curve_objects
                .iter()
                .any(|obj| obj.id == id && obj.control_point_count == Some(cmp.candidate_points)),
            None => {
                curve_objects.len() == 1
                    && curve_objects[0].control_point_count == Some(cmp.candidate_points)
            }
        };
    if cmp.source_points != spec.source_control_points || !observed_candidate_matches {
        record_failure(failures, ok, QualityFailure::CurvePointCountMismatch);
    }
    if spec.require_reduced_points
        && (cmp.candidate_points >= spec.source_control_points
            || cmp.candidate_points >= cmp.source_points)
    {
        record_failure(failures, ok, QualityFailure::CurvePointCountNotReduced);
    }
    if !cmp.maximum_sampled_distance.is_finite()
        || cmp.maximum_sampled_distance < 0.0
        || cmp.maximum_sampled_distance > spec.max_sampled_deviation
    {
        record_failure(failures, ok, QualityFailure::CurveDeviationExceeded);
    }
}

fn check_features(fixture: &QualityFixture, failures: &mut BTreeSet<QualityFailure>) -> bool {
    let mut ok = true;
    if let Some(spec) = &fixture.requirements.clock_spec {
        check_clock_features(fixture, spec, failures, &mut ok);
    }
    if let Some(spec) = &fixture.requirements.curve_fit_spec {
        check_curve_fit(
            spec,
            &fixture.observed.objects,
            fixture.observed.curve_comparison.as_ref(),
            failures,
            &mut ok,
        );
    }
    ok
}

fn evaluate_visual_claim(
    fixture: &QualityFixture,
    failures: &mut BTreeSet<QualityFailure>,
) -> VisualRecognizabilityVerdict {
    let claim = &fixture.observed.visual_claim;
    match claim.source {
        VisualEvidenceSource::CannedProse
        | VisualEvidenceSource::FaceCountMetric
        | VisualEvidenceSource::PrimitiveCountMetric
        | VisualEvidenceSource::ObjectNameLabel => {
            if claim.claimed_accepted {
                failures.insert(QualityFailure::CannedOrMetricVisualAcceptanceRejected);
            }
            if fixture.requirements.require_visual_recognizability && !claim.claimed_accepted {
                failures.insert(QualityFailure::VisualRecognizabilityUnverified);
            }
            VisualRecognizabilityVerdict {
                status: VisualStatus::RejectedCannedOrMetric,
                accepted: false,
                separately_labeled_evidence: false,
                canned_or_metric_rejected: true,
                authoritative_geometry_proof: false,
            }
        }
        VisualEvidenceSource::None => {
            if fixture.requirements.require_visual_recognizability {
                failures.insert(QualityFailure::VisualRecognizabilityUnverified);
            }
            VisualRecognizabilityVerdict {
                status: VisualStatus::Unverified,
                accepted: false,
                separately_labeled_evidence: false,
                canned_or_metric_rejected: false,
                authoritative_geometry_proof: false,
            }
        }
        VisualEvidenceSource::LiveProviderVisual | VisualEvidenceSource::HumanVisualReview => {
            let valid_run_label = claim
                .provider_run_label
                .as_deref()
                .is_some_and(|label| valid_label(label, 128));
            if !valid_run_label {
                failures.insert(QualityFailure::InvalidVisualEvidenceLabel);
                return VisualRecognizabilityVerdict {
                    status: VisualStatus::InvalidLabel,
                    accepted: false,
                    separately_labeled_evidence: false,
                    canned_or_metric_rejected: false,
                    authoritative_geometry_proof: false,
                };
            }
            if !claim.claimed_accepted && fixture.requirements.require_visual_recognizability {
                failures.insert(QualityFailure::VisualRecognizabilityRejected);
            }
            VisualRecognizabilityVerdict {
                status: if claim.claimed_accepted {
                    VisualStatus::SeparatelyLabeledAccepted
                } else {
                    VisualStatus::SeparatelyLabeledRejected
                },
                accepted: claim.claimed_accepted,
                separately_labeled_evidence: true,
                canned_or_metric_rejected: false,
                authoritative_geometry_proof: false,
            }
        }
    }
}

/// Evaluate and score a single modeling-quality fixture deterministically.
pub fn evaluate(fixture: &QualityFixture) -> QualityScore {
    let mut failures = BTreeSet::new();
    if !validate_fixture_spec(fixture) {
        failures.insert(QualityFailure::InvalidFixtureSpec);
        return QualityScore {
            geometric_valid: false,
            manufacturing_valid: false,
            features_complete: false,
            assembly_valid: false,
            visual_recognizability: VisualRecognizabilityVerdict {
                status: VisualStatus::Unverified,
                accepted: false,
                separately_labeled_evidence: false,
                canned_or_metric_rejected: false,
                authoritative_geometry_proof: false,
            },
            geometry_score_bps: 0,
            manufacturing_score_bps: 0,
            feature_score_bps: 0,
            assembly_score_bps: 0,
            overall_passed: false,
            failures: failures.into_iter().collect(),
        };
    }

    let geometric_valid = check_geometry_and_2d(fixture, &mut failures);
    let manufacturing_valid = check_manufacturing(fixture, &mut failures);
    let assembly_valid = check_assembly(fixture, &mut failures);
    let features_complete = check_features(fixture, &mut failures);
    let visual_recognizability = evaluate_visual_claim(fixture, &mut failures);

    let score_of = |ok: bool| if ok { 10_000 } else { 0 };
    let failures: Vec<_> = failures.into_iter().collect();

    QualityScore {
        geometric_valid,
        manufacturing_valid,
        features_complete,
        assembly_valid,
        visual_recognizability,
        geometry_score_bps: score_of(geometric_valid),
        manufacturing_score_bps: score_of(manufacturing_valid),
        feature_score_bps: score_of(features_complete),
        assembly_score_bps: score_of(assembly_valid),
        overall_passed: failures.is_empty(),
        failures,
    }
}

/// Verify that a fixture's evaluated outcome matches its independently declared
/// expectations (including exact expected failure codes).
pub fn verify_expectation(fixture: &QualityFixture) -> Result<QualityScore, String> {
    let score = evaluate(fixture);
    let expected_failures: BTreeSet<_> =
        fixture.expected.expected_failures.iter().copied().collect();
    let actual_failures: BTreeSet<_> = score.failures.iter().copied().collect();

    if score.geometric_valid != fixture.expected.geometric_valid
        || score.manufacturing_valid != fixture.expected.manufacturing_valid
        || score.features_complete != fixture.expected.features_complete
        || score.assembly_valid != fixture.expected.assembly_valid
        || score.visual_recognizability.accepted != fixture.expected.visual_accepted
        || score.overall_passed != fixture.expected.overall_passed
        || actual_failures != expected_failures
    {
        return Err(format!(
            "fixture `{}` expectation mismatch: actual={score:?}, expected={:?}",
            fixture.id, fixture.expected
        ));
    }
    Ok(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cylinder(x: f64, y: f64, r: f64, z_low: f64, z_high: f64, void: bool) -> CylinderFeature {
        CylinderFeature {
            center: [x, y],
            radius: r,
            z_low,
            z_high,
            is_through_void: void,
        }
    }

    fn base_visual() -> VisualEvidenceClaim {
        VisualEvidenceClaim {
            source: VisualEvidenceSource::None,
            claimed_accepted: false,
            prose_or_label: None,
            provider_run_label: None,
        }
    }

    fn clock_fixture(with_bore: bool, marker_count: usize, shift_last_mm: f64) -> QualityFixture {
        let mut cyls = vec![cylinder(0.0, 0.0, 40.0, 0.0, 12.0, false)];
        if with_bore {
            cyls.push(cylinder(0.0, 0.0, 2.5, 0.0, 12.0, true));
        }
        for i in 0..marker_count {
            let angle = (i as f64) * std::f64::consts::PI / 6.0;
            let shift = if i + 1 == marker_count {
                shift_last_mm
            } else {
                0.0
            };
            cyls.push(cylinder(
                26.0 * angle.cos() + shift,
                26.0 * angle.sin(),
                2.0,
                12.0,
                14.0,
                false,
            ));
        }
        QualityFixture {
            id: "unit-clock".into(),
            category: FixtureCategory::ClockFace,
            description: "Synthetic clock unit fixture".into(),
            units: "Millimeters".into(),
            tolerance: 0.01,
            requirements: RequestedRequirements {
                require_2d_planar: false,
                require_manufacturing_valid: true,
                require_solid_bodies: true,
                allow_multi_object_assembly: false,
                require_all_parts_connected: false,
                max_assembly_gap: None,
                min_disjoint_clearance: None,
                clearance_exempt_pairs: vec![],
                clock_spec: Some(ClockFeatureSpec {
                    plate_thickness: 12.0,
                    bore_min_radius: 1.5,
                    bore_max_radius: 4.0,
                    marker_count: 12,
                    ring_radius_tolerance: 0.05,
                    angular_tolerance_rad: 0.005,
                }),
                curve_fit_spec: None,
                require_visual_recognizability: false,
            },
            observed: ObservedDesign {
                objects: vec![ObservedObject {
                    id: "plate".into(),
                    kind: ObjectKind::Solid,
                    exact: true,
                    airtight: true,
                    solid: true,
                    planar: None,
                    closed: None,
                    profile_usable_for_solid: None,
                    volume: Some(60000.0),
                    face_count: 28,
                    bounds: [[-40.0, -40.0, 0.0], [40.0, 40.0, 14.0]],
                    cylinders: cyls,
                    control_point_count: None,
                    base_z_high: None,
                }],
                pairwise_relations: vec![],
                boolean_operands_open: false,
                claimed_unified_solid: false,
                curve_comparison: None,
                visual_claim: base_visual(),
            },
            expected: ExpectedOutcome {
                geometric_valid: true,
                manufacturing_valid: true,
                features_complete: true,
                assembly_valid: true,
                visual_accepted: false,
                overall_passed: true,
                expected_failures: vec![],
            },
        }
    }

    #[test]
    fn clock_ring_and_bore_reject_missing_and_shifted_features() {
        let valid = clock_fixture(true, 12, 0.0);
        let score = verify_expectation(&valid).unwrap();
        assert!(score.overall_passed);
        assert!(!score.visual_recognizability.accepted);

        let missing_bore = clock_fixture(false, 12, 0.0);
        let score = evaluate(&missing_bore);
        assert!(!score.features_complete);
        assert_eq!(score.failures, vec![QualityFailure::MissingThroughBore]);

        let missing_marker = clock_fixture(true, 11, 0.0);
        let score = evaluate(&missing_marker);
        assert!(!score.features_complete);
        assert_eq!(
            score.failures,
            vec![QualityFailure::MissingOrMisalignedMarkers]
        );

        let shifted_marker = clock_fixture(true, 12, 1.0);
        let score = evaluate(&shifted_marker);
        assert!(!score.features_complete);
        assert_eq!(
            score.failures,
            vec![QualityFailure::MissingOrMisalignedMarkers]
        );
    }

    #[test]
    fn aabb_distance_computes_exact_gap_and_overlap() {
        let a = [[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]];
        let touching = [[10.0, 0.0, 0.0], [20.0, 10.0, 10.0]];
        let gapped = [[13.0, 4.0, 0.0], [20.0, 10.0, 10.0]];
        let corner_gap = [[13.0, 14.0, 0.0], [20.0, 20.0, 10.0]];
        assert_eq!(aabb_distance(&a, &touching), 0.0);
        assert!((aabb_distance(&a, &gapped) - 3.0).abs() < 1e-12);
        assert!((aabb_distance(&a, &corner_gap) - 5.0).abs() < 1e-12);
    }

    #[test]
    fn canned_prose_and_face_count_never_accept_visual_recognizability() {
        let mut fixture = clock_fixture(true, 12, 0.0);
        fixture.observed.visual_claim = VisualEvidenceClaim {
            source: VisualEvidenceSource::FaceCountMetric,
            claimed_accepted: true,
            prose_or_label: Some("face_count=28 looks like whale".into()),
            provider_run_label: None,
        };
        let score = evaluate(&fixture);
        assert!(score.geometric_valid);
        assert!(score.manufacturing_valid);
        assert!(!score.visual_recognizability.accepted);
        assert!(score.visual_recognizability.canned_or_metric_rejected);
        assert_eq!(
            score.failures,
            vec![QualityFailure::CannedOrMetricVisualAcceptanceRejected]
        );
    }
}
