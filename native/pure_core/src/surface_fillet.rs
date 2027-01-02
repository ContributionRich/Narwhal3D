//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `SurfaceFillet` policy and section geometry for a chain fillet between two
//! SETS of surfaces (docs/gaps.md "Blend/fillet/match/connect").
//!
//! The exact fillet surface itself is built by OCCT in `native/geometry_core`
//! (`BRepFilletAPI` over the shared edges of a sewn shell); this module owns
//! every portable decision around it:
//!
//! * option validation (radius, G1/G2, conic sharpness, output, trim, ends);
//! * two-set selection validation (each side connected, sides disjoint, gaps
//!   reported with the offending pairs);
//! * tangent-chain propagation across sampled shared edges (G1 angle + gap);
//! * the conic fillet cross-section (circular by default, sharpness-parametrised)
//!   and the exact rational fillet patch it rules out along a straight edge;
//! * the quintic G2 section selected by `CONTINUITY_G2`: an exact polynomial
//!   Bezier section whose end tangents and zero end curvatures are G1/G2
//!   against the neighbouring surfaces (measured, never claimed);
//! * measured continuity (max angle deviation for G1, max curvature difference
//!   for G2) -- a continuity level is only reported when it was measured;
//! * single-span Bezier output policy from the knot structure;
//! * start/end condition planning (natural, extent, trim-to-boundary).
//!
//! Every function is a pure numeric policy: it never creates or changes
//! document geometry, and it never samples or tessellates a surface.
// Input guards read as one negated condition per argument; keep that form.
#![allow(clippy::nonminimal_bool)]

use crate::detmath::DetMath;
use crate::{checked_slice, checked_slice_mut};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Result codes.
// ---------------------------------------------------------------------------

/// The call succeeded with no refusal.
pub const FIL_OK: i32 = 0;
/// The call ran, but the chain has a refusal (details in the summary/report).
pub const FIL_REFUSED: i32 = 1;
/// A pointer, count or length is malformed.
pub const FIL_ERR_INPUT: i32 = -2;
/// An output buffer is smaller than the required fixed size.
pub const FIL_ERR_CAPACITY: i32 = -3;
/// The section is degenerate (coincident contacts or collinear tangents).
pub const FIL_ERR_GEOMETRY: i32 = -4;
/// The fillet radius is not finite and positive.
pub const FIL_ERR_RADIUS: i32 = -11;
/// The requested continuity is neither G1 nor G2.
pub const FIL_ERR_CONTINUITY: i32 = -12;
/// The sharpness (conic shape parameter) is not finite.
pub const FIL_ERR_SHARPNESS: i32 = -13;
/// The output type is unknown.
pub const FIL_ERR_OUTPUT: i32 = -14;
/// The trim mode is unknown.
pub const FIL_ERR_TRIM: i32 = -15;
/// An end condition kind or distance is invalid.
pub const FIL_ERR_END: i32 = -16;
/// A tolerance is out of range.
pub const FIL_ERR_TOLERANCE: i32 = -17;

// ---------------------------------------------------------------------------
// Bounds.
// ---------------------------------------------------------------------------

/// Upper bound on surfaces in one SurfaceFillet selection.
pub const MAX_SURFACES: usize = 4_096;
/// Upper bound on adjacency/fillet pairs.
pub const MAX_PAIRS: usize = 65_536;
/// Upper bound on edge samples.
pub const MAX_SAMPLES: usize = 1 << 20;

// ---------------------------------------------------------------------------
// Option values.
// ---------------------------------------------------------------------------

/// Tangent continuity: position and tangent direction match.
pub const CONTINUITY_G1: u32 = 1;
/// Curvature continuity: position, tangent and curvature match.
pub const CONTINUITY_G2: u32 = 2;

/// Default B-spline output (the kernel surface as built).
pub const OUTPUT_BSPLINE: u32 = 0;
/// Single-span Bezier output, split at the selected-surface boundaries.
pub const OUTPUT_BEZIER: u32 = 1;

/// Leave the input surfaces untouched.
pub const TRIM_NONE: u32 = 0;
/// Trim the inputs to the fillet and keep them.
pub const TRIM_KEEP_INPUT: u32 = 1;
/// Trim the inputs to the fillet and delete them.
pub const TRIM_DELETE_INPUT: u32 = 2;

/// Natural termination of the fillet.
pub const END_NATURAL: u32 = 0;
/// Extend (positive distance) or cut back (negative distance) the fillet end.
pub const END_EXTENT: u32 = 1;
/// End the fillet exactly at the input surface boundary.
pub const END_TRIM_TO_BOUNDARY: u32 = 2;

/// Smallest accepted conic shape parameter (exclusive limit, clamped to this).
pub const MIN_SHARPNESS: f64 = 1.0e-3;
/// Largest accepted conic shape parameter (exclusive limit, clamped to this).
pub const MAX_SHARPNESS: f64 = 1.0 - 1.0e-3;
/// Default fillet radius.
pub const DEFAULT_RADIUS: f64 = 1.0;
/// Default tangency tolerance for chain propagation, in degrees.
pub const DEFAULT_ANGLE_TOLERANCE_DEG: f64 = 1.0;
/// Angle tolerance may not exceed a quarter turn.
pub const MAX_ANGLE_TOLERANCE_DEG: f64 = 90.0;
/// The circular section is the default.
pub const DEFAULT_SHARPNESS: Option<f64> = None;

/// Pair status bit: a same-side pair breaks tangent continuity.
pub const PAIR_ANGLE: u32 = 1;
/// Pair status bit: the sampled edges are farther apart than the gap tolerance.
pub const PAIR_GAP: u32 = 2;
/// Pair status bit: the two cross-side surfaces are tangent (no corner to fillet).
pub const PAIR_TANGENT: u32 = 4;

/// Summary code bit: side A is not connected.
pub const CODE_DISCONNECTED_A: u32 = 1;
/// Summary code bit: side B is not connected.
pub const CODE_DISCONNECTED_B: u32 = 2;
/// Summary code bit: a surface id appears on both sides.
pub const CODE_OVERLAP: u32 = 4;
/// Summary code bit: a cross-side pair exceeds the gap tolerance.
pub const CODE_GAP: u32 = 8;
/// Summary code bit: a cross-side pair is tangent.
pub const CODE_TANGENT: u32 = 16;

/// Below this corner angle (degrees) two cross-side surfaces count as tangent.
const TANGENT_EPS_DEG: f64 = 1.0e-6;

// ---------------------------------------------------------------------------
// Options.
// ---------------------------------------------------------------------------

/// One end condition: a kind plus the extent distance (ignored otherwise).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EndCondition {
    pub kind: u32,
    pub distance: f64,
}

impl EndCondition {
    /// A natural end.
    #[must_use]
    pub const fn natural() -> Self {
        Self {
            kind: END_NATURAL,
            distance: 0.0,
        }
    }
}

/// All fillet options as the command shows them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FilletOptions {
    pub radius: f64,
    pub continuity: u32,
    /// `None` is the circular section; `Some(rho)` is an explicit conic.
    pub sharpness: Option<f64>,
    pub output: u32,
    pub trim: u32,
    pub start: EndCondition,
    pub end: EndCondition,
    pub chain: bool,
    pub angle_tolerance_deg: f64,
    pub gap_tolerance: f64,
}

impl Default for FilletOptions {
    fn default() -> Self {
        Self {
            radius: DEFAULT_RADIUS,
            continuity: CONTINUITY_G1,
            sharpness: DEFAULT_SHARPNESS,
            output: OUTPUT_BSPLINE,
            trim: TRIM_KEEP_INPUT,
            start: EndCondition::natural(),
            end: EndCondition::natural(),
            chain: false,
            angle_tolerance_deg: DEFAULT_ANGLE_TOLERANCE_DEG,
            gap_tolerance: 0.0,
        }
    }
}

/// Validated options, with the sharpness actually used.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalizedOptions {
    pub radius: f64,
    pub continuity: u32,
    pub sharpness: Option<f64>,
    /// The requested sharpness was outside the valid open interval and was clamped.
    pub sharpness_clamped: bool,
    pub output: u32,
    pub trim: u32,
    pub start: EndCondition,
    pub end: EndCondition,
    pub chain: bool,
    pub angle_tolerance_deg: f64,
    pub gap_tolerance: f64,
}

fn normalize_end(condition: EndCondition) -> Result<EndCondition, i32> {
    if condition.kind > END_TRIM_TO_BOUNDARY {
        return Err(FIL_ERR_END);
    }
    if !condition.distance.is_finite() {
        return Err(FIL_ERR_END);
    }
    match condition.kind {
        END_EXTENT => Ok(condition),
        // A kind that ignores the distance normalizes it away, so the stored
        // option can never imply an extent that is not applied.
        _ => Ok(EndCondition {
            kind: condition.kind,
            distance: 0.0,
        }),
    }
}

/// Validate every option and clamp the conic sharpness into its open range.
///
/// Returns the normalized options, or the named error code:
/// [`FIL_ERR_RADIUS`], [`FIL_ERR_CONTINUITY`], [`FIL_ERR_SHARPNESS`],
/// [`FIL_ERR_OUTPUT`], [`FIL_ERR_TRIM`], [`FIL_ERR_END`], [`FIL_ERR_TOLERANCE`].
pub fn normalize_options(options: FilletOptions) -> Result<NormalizedOptions, i32> {
    if !(options.radius.is_finite() && options.radius > 0.0) {
        return Err(FIL_ERR_RADIUS);
    }
    if options.continuity != CONTINUITY_G1 && options.continuity != CONTINUITY_G2 {
        return Err(FIL_ERR_CONTINUITY);
    }
    let (sharpness, sharpness_clamped) = match options.sharpness {
        None => (None, false),
        Some(value) => {
            if !value.is_finite() {
                return Err(FIL_ERR_SHARPNESS);
            }
            let clamped = value.clamp(MIN_SHARPNESS, MAX_SHARPNESS);
            (Some(clamped), clamped != value)
        }
    };
    if options.output != OUTPUT_BSPLINE && options.output != OUTPUT_BEZIER {
        return Err(FIL_ERR_OUTPUT);
    }
    if options.trim != TRIM_NONE
        && options.trim != TRIM_KEEP_INPUT
        && options.trim != TRIM_DELETE_INPUT
    {
        return Err(FIL_ERR_TRIM);
    }
    let start = normalize_end(options.start)?;
    let end = normalize_end(options.end)?;
    if !(options.angle_tolerance_deg.is_finite()
        && (0.0..=MAX_ANGLE_TOLERANCE_DEG).contains(&options.angle_tolerance_deg))
    {
        return Err(FIL_ERR_TOLERANCE);
    }
    if !(options.gap_tolerance.is_finite() && options.gap_tolerance >= 0.0) {
        return Err(FIL_ERR_TOLERANCE);
    }
    Ok(NormalizedOptions {
        radius: options.radius,
        continuity: options.continuity,
        sharpness,
        sharpness_clamped,
        output: options.output,
        trim: options.trim,
        start,
        end,
        chain: options.chain,
        angle_tolerance_deg: options.angle_tolerance_deg,
        gap_tolerance: options.gap_tolerance,
    })
}

/// Option record slots for the C ABI: radius, continuity, sharpness (-1 is
/// circular), output, trim, start kind, start distance, end kind, end
/// distance, chain, angle tolerance, gap tolerance.
pub const OPTION_INPUT_SLOTS: usize = 12;
/// Normalized option record slots: the input record, then clamped and
/// reserved flags.
pub const OPTION_OUTPUT_SLOTS: usize = 16;

/// A record slot that must be an exact non-negative integer no larger than `limit`.
fn slot_index(value: f64, limit: u32) -> Option<u32> {
    if value >= 0.0 && value <= f64::from(limit) && value.fract() == 0.0 {
        Some(value as u32)
    } else {
        None
    }
}

fn options_from_slots(slots: &[f64]) -> Result<FilletOptions, i32> {
    if slots.len() != OPTION_INPUT_SLOTS {
        return Err(FIL_ERR_INPUT);
    }
    if slots.iter().any(|value| !value.is_finite()) {
        return Err(FIL_ERR_INPUT);
    }
    let flag = |value: f64| value != 0.0;
    Ok(FilletOptions {
        radius: slots[0],
        continuity: slot_index(slots[1], 2)
            .filter(|code| *code >= 1)
            .ok_or(FIL_ERR_CONTINUITY)?,
        sharpness: if slots[2] < 0.0 { None } else { Some(slots[2]) },
        output: slot_index(slots[3], 1).ok_or(FIL_ERR_OUTPUT)?,
        trim: slot_index(slots[4], 2).ok_or(FIL_ERR_TRIM)?,
        start: EndCondition {
            kind: slot_index(slots[5], 2).ok_or(FIL_ERR_END)?,
            distance: slots[6],
        },
        end: EndCondition {
            kind: slot_index(slots[7], 2).ok_or(FIL_ERR_END)?,
            distance: slots[8],
        },
        chain: flag(slots[9]),
        angle_tolerance_deg: slots[10],
        gap_tolerance: slots[11],
    })
}

/// Write normalized options into `out` as [`OPTION_OUTPUT_SLOTS`] doubles.
fn options_to_slots(normalized: &NormalizedOptions, out: &mut [f64]) {
    out[0] = normalized.radius;
    out[1] = f64::from(normalized.continuity);
    out[2] = normalized.sharpness.unwrap_or(-1.0);
    out[3] = f64::from(normalized.output);
    out[4] = f64::from(normalized.trim);
    out[5] = f64::from(normalized.start.kind);
    out[6] = normalized.start.distance;
    out[7] = f64::from(normalized.end.kind);
    out[8] = normalized.end.distance;
    out[9] = f64::from(normalized.chain);
    out[10] = normalized.angle_tolerance_deg;
    out[11] = normalized.gap_tolerance;
    out[12] = f64::from(normalized.sharpness_clamped);
}

// ---------------------------------------------------------------------------
// Small vector helpers.
// ---------------------------------------------------------------------------

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(a: [f64; 3]) -> f64 {
    // Scale before squaring: a raw dot product overflows for coordinates near
    // the float limit and underflows for tiny ones.
    let largest = a[0].abs().max(a[1].abs()).max(a[2].abs());
    if largest == 0.0 || !largest.is_finite() {
        return largest;
    }
    let scaled = [a[0] / largest, a[1] / largest, a[2] / largest];
    largest * dot(scaled, scaled).sqrt()
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm(sub(a, b))
}

fn finite3(p: [f64; 3]) -> bool {
    p.iter().all(|value| value.is_finite())
}

/// The angle between two vectors in degrees, or `None` for a zero/non-finite one.
fn angle_deg(a: [f64; 3], b: [f64; 3]) -> Option<f64> {
    let (la, lb) = (norm(a), norm(b));
    if !(la.is_finite() && lb.is_finite()) || la <= 0.0 || lb <= 0.0 {
        return None;
    }
    Some(
        (dot(a, b) / (la * lb))
            .clamp(-1.0, 1.0)
            .dacos()
            .to_degrees(),
    )
}

// ---------------------------------------------------------------------------
// Pair measurement and chain validation.
// ---------------------------------------------------------------------------

/// One sampled station of a shared edge: the point and normal on each side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairSample {
    pub p_i: [f64; 3],
    pub n_i: [f64; 3],
    pub p_j: [f64; 3],
    pub n_j: [f64; 3],
}

/// One adjacency or fillet pair.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairInput {
    /// First surface index (global: `0..a_count` is side A).
    pub i: usize,
    /// Second surface index.
    pub j: usize,
    /// 0 for a same-side adjacency, 1 for a cross-side fillet link.
    pub kind: u32,
    /// The two junction end points of the shared edge.
    pub ends: [[f64; 3]; 2],
    /// First sample in the flat sample array.
    pub first_sample: usize,
    pub sample_count: usize,
}

/// The measured result of one pair.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairMeasurement {
    pub max_gap: f64,
    pub max_angle_deg: f64,
    pub status: u32,
}

/// Measure one pair: largest sampled gap, largest sampled normal angle, and
/// the status bits ([`PAIR_ANGLE`], [`PAIR_GAP`], [`PAIR_TANGENT`]).
///
/// `cross` distinguishes a fillet link from a same-side adjacency: a fillet
/// link is *expected* to meet at an angle, so only its gap is a failure, while
/// two tangent cross-side surfaces have no corner to fillet.
pub fn measure_pair(
    samples: &[PairSample],
    angle_tolerance_deg: f64,
    gap_tolerance: f64,
    cross: bool,
) -> Result<PairMeasurement, i32> {
    if samples.is_empty() {
        return Err(FIL_ERR_INPUT);
    }
    if !(angle_tolerance_deg.is_finite()
        && (0.0..=MAX_ANGLE_TOLERANCE_DEG).contains(&angle_tolerance_deg))
        || !(gap_tolerance.is_finite() && gap_tolerance >= 0.0)
    {
        return Err(FIL_ERR_INPUT);
    }
    let mut max_gap = 0.0f64;
    let mut max_angle = 0.0f64;
    for sample in samples {
        if !finite3(sample.p_i)
            || !finite3(sample.p_j)
            || !finite3(sample.n_i)
            || !finite3(sample.n_j)
        {
            return Err(FIL_ERR_INPUT);
        }
        max_gap = max_gap.max(dist(sample.p_i, sample.p_j));
        let angle = angle_deg(sample.n_i, sample.n_j).ok_or(FIL_ERR_INPUT)?;
        max_angle = max_angle.max(angle);
    }
    let mut status = 0;
    if max_gap > gap_tolerance {
        status |= PAIR_GAP;
    }
    // A same-side pair is G1 when the tangent PLANES agree: two adjacent faces of
    // one Brep may carry opposite normal orientation, so a 180 degree normal
    // angle is still smooth.
    let corner = max_angle.min(180.0 - max_angle);
    if !cross && corner > angle_tolerance_deg {
        status |= PAIR_ANGLE;
    }
    if cross && corner < TANGENT_EPS_DEG {
        status |= PAIR_TANGENT;
    }
    Ok(PairMeasurement {
        max_gap,
        max_angle_deg: max_angle,
        status,
    })
}

/// One pair's report row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairReport {
    pub status: u32,
    pub max_gap: f64,
    pub max_angle_deg: f64,
    /// Connected component of the whole adjacency graph (topology).
    pub topology_component: usize,
    /// Connected component across G1-accepted same-side pairs (chain propagation).
    pub g1_component: usize,
    /// Position in the ordered fillet chain, or -1 outside a cross-side chain.
    pub chain_position: i64,
    /// Which fillet chain, or -1.
    pub chain_component: i64,
}

/// The chain-wide summary, also written to the C ABI as 20 doubles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChainSummary {
    /// Bit set of `CODE_*` flags; 0 means the selection is valid.
    pub code: u32,
    pub a_count: usize,
    pub b_count: usize,
    pub pair_count: usize,
    pub a_components: usize,
    pub b_components: usize,
    pub cross_pairs: usize,
    pub overlaps: usize,
    pub gap_failures: usize,
    pub angle_failures: usize,
    pub worst_gap: f64,
    pub worst_gap_pair: usize,
    pub worst_angle_deg: f64,
    pub worst_angle_pair: usize,
    /// Every fillet chain component is a closed loop.
    pub closed_chain: bool,
    pub chain_length: usize,
    pub chain_components: usize,
    pub tangent_pairs: usize,
    /// Junction vertices where more than two fillet segments meet.
    pub branches: usize,
    pub reserved: f64,
}

impl ChainSummary {
    /// Fill 20 doubles for the C ABI.
    fn write(&self, out: &mut [f64]) {
        let values = [
            f64::from(self.code),
            self.a_count as f64,
            self.b_count as f64,
            self.pair_count as f64,
            self.a_components as f64,
            self.b_components as f64,
            self.cross_pairs as f64,
            self.overlaps as f64,
            self.gap_failures as f64,
            self.angle_failures as f64,
            self.worst_gap,
            self.worst_gap_pair as f64,
            self.worst_angle_deg,
            self.worst_angle_pair as f64,
            f64::from(self.closed_chain),
            self.chain_length as f64,
            self.chain_components as f64,
            self.tangent_pairs as f64,
            self.branches as f64,
            self.reserved,
        ];
        out[..values.len()].copy_from_slice(&values);
    }
}

/// Number of doubles in one pair report row.
pub const PAIR_REPORT_SLOTS: usize = 6;
/// Number of doubles in the chain summary.
pub const CHAIN_SUMMARY_SLOTS: usize = 20;

struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(count: usize) -> Self {
        Self {
            parent: (0..count).collect(),
            rank: vec![0; count],
        }
    }

    fn find(&mut self, mut index: usize) -> usize {
        while self.parent[index] != index {
            self.parent[index] = self.parent[self.parent[index]];
            index = self.parent[index];
        }
        index
    }

    fn union(&mut self, a: usize, b: usize) {
        let (mut ra, mut rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        if self.rank[ra] < self.rank[rb] {
            std::mem::swap(&mut ra, &mut rb);
        }
        self.parent[rb] = ra;
        if self.rank[ra] == self.rank[rb] {
            self.rank[ra] += 1;
        }
    }

    /// Dense labels `0..count` for the roots plus the number of roots.
    fn labels(&mut self) -> (Vec<usize>, usize) {
        let mut map = HashMap::new();
        let mut labels = Vec::with_capacity(self.parent.len());
        for index in 0..self.parent.len() {
            let root = self.find(index);
            let next = map.len();
            labels.push(*map.entry(root).or_insert(next));
        }
        (labels, map.len())
    }
}

/// Merge edge end points that are within `tolerance` of each other and return
/// one dense vertex id per end point.
fn merge_endpoints(endpoints: &[[f64; 3]], tolerance: f64) -> (Vec<usize>, usize) {
    let mut union = UnionFind::new(endpoints.len());
    let cell = tolerance.max(1.0e-12);
    let mut grid: HashMap<(i64, i64, i64), Vec<usize>> = HashMap::new();
    let key = |p: [f64; 3]| {
        (
            (p[0] / cell).floor() as i64,
            (p[1] / cell).floor() as i64,
            (p[2] / cell).floor() as i64,
        )
    };
    for (index, point) in endpoints.iter().enumerate() {
        let (kx, ky, kz) = key(*point);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(bucket) = grid.get(&(kx + dx, ky + dy, kz + dz)) {
                        for other in bucket {
                            if dist(*point, endpoints[*other]) <= tolerance {
                                union.union(index, *other);
                            }
                        }
                    }
                }
            }
        }
        grid.entry((kx, ky, kz)).or_default().push(index);
    }
    union.labels()
}

/// The ordered chain result: per cross pair, its chain component and position.
#[derive(Debug, Default)]
struct ChainOrder {
    component: Vec<i64>,
    position: Vec<i64>,
    components: usize,
    closed: bool,
    branches: usize,
}

/// Order the cross-side fillet segments into chains through shared junction
/// vertices (ends closer than the gap tolerance are one junction).
fn order_chain(pairs: &[PairInput], gap_tolerance: f64) -> Result<ChainOrder, i32> {
    let cross: Vec<usize> = pairs
        .iter()
        .enumerate()
        .filter(|(_, pair)| pair.kind == 1)
        .map(|(index, _)| index)
        .collect();
    let mut order = ChainOrder {
        component: vec![-1; pairs.len()],
        position: vec![-1; pairs.len()],
        ..ChainOrder::default()
    };
    if cross.is_empty() {
        order.closed = false;
        return Ok(order);
    }
    let mut endpoints = Vec::with_capacity(cross.len() * 2);
    for index in &cross {
        let pair = pairs[*index];
        if !finite3(pair.ends[0]) || !finite3(pair.ends[1]) {
            return Err(FIL_ERR_INPUT);
        }
        endpoints.push(pair.ends[0]);
        endpoints.push(pair.ends[1]);
    }
    let (labels, vertex_count) = merge_endpoints(&endpoints, gap_tolerance);
    // edge e is cross[e]; its ends are labels[2e] and labels[2e+1].
    let mut adjacency: Vec<Vec<(usize, usize)>> = vec![Vec::new(); vertex_count];
    let mut degrees = vec![0usize; vertex_count];
    for (edge, _) in cross.iter().enumerate() {
        let (u, v) = (labels[2 * edge], labels[2 * edge + 1]);
        adjacency[u].push((edge, v));
        adjacency[v].push((edge, u));
        degrees[u] += 1;
        degrees[v] += 1;
    }
    let mut used = vec![false; cross.len()];
    let mut component_edges: Vec<Vec<usize>> = Vec::new();
    let mut component_index = 0;
    // Seed components from edges in index order so the output is deterministic.
    for start_edge in 0..cross.len() {
        if used[start_edge] {
            continue;
        }
        // Collect one connected component of edges first, so a walk that starts
        // in the middle of an open chain still emits the whole chain in order.
        let mut stack = vec![start_edge];
        let mut component = Vec::new();
        while let Some(edge) = stack.pop() {
            if used[edge] {
                continue;
            }
            used[edge] = true;
            component.push(edge);
            for vertex in [labels[2 * edge], labels[2 * edge + 1]] {
                for (other, _) in &adjacency[vertex] {
                    if !used[*other] {
                        stack.push(*other);
                    }
                }
            }
        }
        component.sort_unstable();
        let mut vertices = std::collections::BTreeSet::new();
        for edge in &component {
            vertices.insert(labels[2 * edge]);
            vertices.insert(labels[2 * edge + 1]);
        }
        let is_cycle = vertices.iter().all(|vertex| degrees[*vertex] == 2);
        let start_vertex = if is_cycle {
            *vertices.iter().next().expect("a component has a vertex")
        } else {
            vertices
                .iter()
                .copied()
                .find(|vertex| degrees[*vertex] % 2 == 1)
                .unwrap_or_else(|| *vertices.iter().next().expect("a component has a vertex"))
        };
        let mut local_used = std::collections::BTreeSet::new();
        let mut path = Vec::with_capacity(component.len());
        let mut vertex = start_vertex;
        loop {
            let next = adjacency[vertex]
                .iter()
                .find(|(edge, _)| !local_used.contains(edge))
                .copied();
            let Some((edge, other)) = next else { break };
            local_used.insert(edge);
            order.component[cross[edge]] = component_index as i64;
            order.position[cross[edge]] = path.len() as i64;
            path.push(edge);
            vertex = other;
        }
        // A branched junction can end a walk early; every remaining edge of
        // the component still gets a deterministic position.
        for edge in &component {
            if !local_used.contains(edge) {
                local_used.insert(*edge);
                order.component[cross[*edge]] = component_index as i64;
                order.position[cross[*edge]] = path.len() as i64;
                path.push(*edge);
            }
        }
        debug_assert_eq!(path.len(), component.len());
        component_edges.push(path);
        component_index += 1;
    }
    order.components = component_edges.len();
    order.closed = !component_edges.is_empty()
        && component_edges.iter().all(|edges| {
            let mut vertices = std::collections::BTreeSet::new();
            for edge in edges {
                vertices.insert(labels[2 * edge]);
                vertices.insert(labels[2 * edge + 1]);
            }
            vertices.iter().all(|vertex| degrees[*vertex] == 2)
        });
    order.branches = degrees.iter().filter(|degree| **degree > 2).count();
    Ok(order)
}

/// The two-set validation result: pair reports, topology components, G1
/// components and the chain summary.
pub type ChainValidation = (Vec<PairReport>, Vec<usize>, Vec<usize>, ChainSummary);

/// Validate a two-set selection, propagate tangent chains and measure every pair.
///
/// `surface_ids` has one stable id per surface (`0..a_count` is side A), so an
/// object selected on both sides is detected as an overlap even though it has
/// two indices. `pairs` carries same-side adjacencies and cross-side fillet
/// links; `samples` is the flat station list each pair indexes into.
pub fn validate_chain(
    a_count: usize,
    b_count: usize,
    surface_ids: &[u64],
    pairs: &[PairInput],
    samples: &[PairSample],
    angle_tolerance_deg: f64,
    gap_tolerance: f64,
) -> Result<ChainValidation, i32> {
    let total = a_count.checked_add(b_count).ok_or(FIL_ERR_INPUT)?;
    if total == 0 || total > MAX_SURFACES || surface_ids.len() != total {
        return Err(FIL_ERR_INPUT);
    }
    // SurfaceFillet is a fillet between two sets; one empty side is incomplete.
    if a_count == 0 || b_count == 0 {
        return Err(FIL_ERR_INPUT);
    }
    if pairs.len() > MAX_PAIRS || samples.len() > MAX_SAMPLES {
        return Err(FIL_ERR_INPUT);
    }
    if !(angle_tolerance_deg.is_finite()
        && (0.0..=MAX_ANGLE_TOLERANCE_DEG).contains(&angle_tolerance_deg))
        || !(gap_tolerance.is_finite() && gap_tolerance >= 0.0)
    {
        return Err(FIL_ERR_INPUT);
    }

    // Overlap: the same stable id on both sides.
    let side_b: std::collections::HashSet<u64> = surface_ids[a_count..].iter().copied().collect();
    let overlaps = surface_ids[..a_count]
        .iter()
        .filter(|id| side_b.contains(id))
        .count();

    let mut topology = UnionFind::new(total);
    let mut within = UnionFind::new(total);
    let mut g1 = UnionFind::new(total);
    let mut reports = Vec::with_capacity(pairs.len());
    let mut gap_failures = 0;
    let mut angle_failures = 0;
    let mut tangent_pairs = 0;
    let mut worst_gap = 0.0f64;
    let mut worst_gap_pair = 0usize;
    let mut worst_angle = 0.0f64;
    let mut worst_angle_pair = 0usize;

    for (index, pair) in pairs.iter().enumerate() {
        if pair.i >= total || pair.j >= total || pair.i == pair.j || pair.kind > 1 {
            return Err(FIL_ERR_INPUT);
        }
        let end = pair
            .first_sample
            .checked_add(pair.sample_count)
            .ok_or(FIL_ERR_INPUT)?;
        if end > samples.len() {
            return Err(FIL_ERR_INPUT);
        }
        let measurement = measure_pair(
            &samples[pair.first_sample..end],
            angle_tolerance_deg,
            gap_tolerance,
            pair.kind == 1,
        )?;
        topology.union(pair.i, pair.j);
        if pair.kind == 0 {
            within.union(pair.i, pair.j);
            if measurement.status & (PAIR_ANGLE | PAIR_GAP) == 0 {
                g1.union(pair.i, pair.j);
            }
            if measurement.status & PAIR_ANGLE != 0 {
                angle_failures += 1;
            }
        } else {
            if measurement.status & PAIR_GAP != 0 {
                gap_failures += 1;
            }
            if measurement.status & PAIR_TANGENT != 0 {
                tangent_pairs += 1;
            }
        }
        if measurement.max_gap > worst_gap {
            worst_gap = measurement.max_gap;
            worst_gap_pair = index;
        }
        if pair.kind == 0 && measurement.max_angle_deg > worst_angle {
            worst_angle = measurement.max_angle_deg;
            worst_angle_pair = index;
        }
        reports.push(PairReport {
            status: measurement.status,
            max_gap: measurement.max_gap,
            max_angle_deg: measurement.max_angle_deg,
            topology_component: 0,
            g1_component: 0,
            chain_position: -1,
            chain_component: -1,
        });
    }

    let (topology_labels, _) = topology.labels();
    let (within_labels, _) = within.labels();
    let (g1_labels, _) = g1.labels();
    // Side connectivity is the side's own surface set, never a path through
    // the other side: two A islands joined only through one B surface are two
    // components.
    let side_a: std::collections::BTreeSet<usize> =
        within_labels[..a_count].iter().copied().collect();
    let side_b_components: std::collections::BTreeSet<usize> =
        within_labels[a_count..].iter().copied().collect();
    for (index, report) in reports.iter_mut().enumerate() {
        report.topology_component = topology_labels[pairs[index].i];
        report.g1_component = g1_labels[pairs[index].i];
    }

    let order = order_chain(pairs, gap_tolerance)?;
    for (index, report) in reports.iter_mut().enumerate() {
        report.chain_component = order.component[index];
        report.chain_position = order.position[index];
    }

    let mut code = 0;
    if a_count > 0 && side_a.len() != 1 {
        code |= CODE_DISCONNECTED_A;
    }
    if b_count > 0 && side_b_components.len() != 1 {
        code |= CODE_DISCONNECTED_B;
    }
    if overlaps > 0 {
        code |= CODE_OVERLAP;
    }
    if gap_failures > 0 {
        code |= CODE_GAP;
    }
    if tangent_pairs > 0 {
        code |= CODE_TANGENT;
    }

    let summary = ChainSummary {
        code,
        a_count,
        b_count,
        pair_count: pairs.len(),
        a_components: side_a.len(),
        b_components: side_b_components.len(),
        cross_pairs: order.component.iter().filter(|value| **value >= 0).count(),
        overlaps,
        gap_failures,
        angle_failures,
        worst_gap,
        worst_gap_pair,
        worst_angle_deg: worst_angle,
        worst_angle_pair,
        closed_chain: order.closed,
        chain_length: order.position.iter().filter(|value| **value >= 0).count(),
        chain_components: order.components,
        tangent_pairs,
        branches: order.branches,
        reserved: 0.0,
    };
    Ok((reports, topology_labels, g1_labels, summary))
}

// ---------------------------------------------------------------------------
// Continuity measurement.
// ---------------------------------------------------------------------------

/// One station across a junction: point, tangent and curvature vector on each side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContinuityStation {
    pub p1: [f64; 3],
    pub t1: [f64; 3],
    pub k1: [f64; 3],
    pub p2: [f64; 3],
    pub t2: [f64; 3],
    pub k2: [f64; 3],
}

/// The measured continuity of a junction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContinuityReport {
    pub max_gap: f64,
    pub max_angle_rad: f64,
    pub max_curvature_difference: f64,
    pub g1_pass: bool,
    pub g2_pass: bool,
    pub worst_gap_station: usize,
    pub worst_angle_station: usize,
    pub worst_curvature_station: usize,
}

/// Measure G0/G1/G2 at every station.
///
/// The tangent deviation is measured between the tangent LINES (the smaller of
/// the angle and its supplement), because adjacent patches may run in opposite
/// parameter directions along the same junction; the curvature vector itself is
/// invariant under a parameter reversal.
pub fn measure_continuity(
    stations: &[ContinuityStation],
    g1_tolerance_rad: f64,
    g2_tolerance: f64,
) -> Result<ContinuityReport, i32> {
    if stations.is_empty() {
        return Err(FIL_ERR_INPUT);
    }
    if !(g1_tolerance_rad.is_finite() && g1_tolerance_rad >= 0.0)
        || !(g2_tolerance.is_finite() && g2_tolerance >= 0.0)
    {
        return Err(FIL_ERR_INPUT);
    }
    let mut report = ContinuityReport {
        max_gap: 0.0,
        max_angle_rad: 0.0,
        max_curvature_difference: 0.0,
        g1_pass: true,
        g2_pass: true,
        worst_gap_station: 0,
        worst_angle_station: 0,
        worst_curvature_station: 0,
    };
    for (index, station) in stations.iter().enumerate() {
        if !finite3(station.p1)
            || !finite3(station.p2)
            || !finite3(station.t1)
            || !finite3(station.t2)
            || !finite3(station.k1)
            || !finite3(station.k2)
        {
            return Err(FIL_ERR_INPUT);
        }
        let gap = dist(station.p1, station.p2);
        if gap > report.max_gap {
            report.max_gap = gap;
            report.worst_gap_station = index;
        }
        let raw = angle_deg(station.t1, station.t2).ok_or(FIL_ERR_INPUT)?;
        let deviation = raw.min(180.0 - raw).to_radians();
        if deviation > report.max_angle_rad {
            report.max_angle_rad = deviation;
            report.worst_angle_station = index;
        }
        let curvature = norm(sub(station.k1, station.k2));
        if curvature > report.max_curvature_difference {
            report.max_curvature_difference = curvature;
            report.worst_curvature_station = index;
        }
    }
    report.g1_pass = report.max_angle_rad <= g1_tolerance_rad;
    report.g2_pass = report.g1_pass && report.max_curvature_difference <= g2_tolerance;
    Ok(report)
}

/// Number of doubles in the continuity report.
pub const CONTINUITY_REPORT_SLOTS: usize = 9;
/// Number of doubles in one continuity station.
pub const CONTINUITY_STATION_SLOTS: usize = 18;

// ---------------------------------------------------------------------------
// Conic section.
// ---------------------------------------------------------------------------

/// The section is the circular rolling-ball arc (the default).
pub const SECTION_CIRCULAR: u32 = 0;
/// The section is a conic with an explicit shape parameter.
pub const SECTION_CONIC: u32 = 1;
/// The section is the quintic Bezier G2 blend (see [`g2_section`]), selected
/// when the fillet continuity is [`CONTINUITY_G2`].
pub const SECTION_G2_QUINTIC: u32 = 2;

/// A rational quadratic cross-section from contact to contact.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConicSection {
    pub p0: [f64; 3],
    /// Tangent intersection (the middle control point).
    pub p1: [f64; 3],
    pub p2: [f64; 3],
    /// Middle weight of the rational quadratic.
    pub weight: f64,
    /// The effective conic shape parameter `weight / (1 + weight)`.
    pub sharpness: f64,
    pub kind: u32,
}

impl ConicSection {
    /// Evaluate the rational quadratic at `t` (0..1 is the section).
    #[must_use]
    pub fn point(&self, t: f64) -> [f64; 3] {
        let u = 1.0 - t;
        let b0 = u * u;
        let b1 = 2.0 * u * t * self.weight;
        let b2 = t * t;
        let denominator = b0 + b1 + b2;
        [
            (b0 * self.p0[0] + b1 * self.p1[0] + b2 * self.p2[0]) / denominator,
            (b0 * self.p0[1] + b1 * self.p1[1] + b2 * self.p2[1]) / denominator,
            (b0 * self.p0[2] + b1 * self.p1[2] + b2 * self.p2[2]) / denominator,
        ]
    }

    /// The first derivative at `t` (not normalized; the parameter is the
    /// section's own).
    #[must_use]
    pub fn derivative(&self, t: f64) -> [f64; 3] {
        let u = 1.0 - t;
        let w = self.weight;
        let d0 = -2.0 * u;
        let d1 = 2.0 * w * (u - t);
        let d2 = 2.0 * t;
        let b0 = u * u;
        let b1 = 2.0 * u * t * w;
        let b2 = t * t;
        let denominator = b0 + b1 + b2;
        let numerator = [
            d0 * self.p0[0] + d1 * self.p1[0] + d2 * self.p2[0],
            d0 * self.p0[1] + d1 * self.p1[1] + d2 * self.p2[1],
            d0 * self.p0[2] + d1 * self.p1[2] + d2 * self.p2[2],
        ];
        let value = self.point(t);
        let denominator_derivative = d0 + d1 + d2;
        [
            (numerator[0] - denominator_derivative * value[0]) / denominator,
            (numerator[1] - denominator_derivative * value[1]) / denominator,
            (numerator[2] - denominator_derivative * value[2]) / denominator,
        ]
    }
}

/// Build the fillet cross-section through the two contact points `p0`, `p2`
/// whose tangents meet at `p1`.
///
/// `sharpness` is `None` for the circular section (the standard rolling-ball
/// arc) or `Some(rho)` for an explicit conic shape parameter, clamped into
/// `[MIN_SHARPNESS, MAX_SHARPNESS]`.
pub fn conic_section(
    p0: [f64; 3],
    p1: [f64; 3],
    p2: [f64; 3],
    sharpness: Option<f64>,
) -> Result<ConicSection, i32> {
    if !finite3(p0) || !finite3(p1) || !finite3(p2) {
        return Err(FIL_ERR_INPUT);
    }
    let u = sub(p0, p1);
    let v = sub(p2, p1);
    let (lu, lv) = (norm(u), norm(v));
    if !lu.is_finite() || !lv.is_finite() {
        return Err(FIL_ERR_INPUT);
    }
    if lu <= 0.0 || lv <= 0.0 {
        return Err(FIL_ERR_GEOMETRY);
    }
    // Work with unit tangents: raw coordinates near the float limit would
    // overflow the cross product and turn the collinearity test into NaN.
    let un = [u[0] / lu, u[1] / lu, u[2] / lu];
    let vn = [v[0] / lv, v[1] / lv, v[2] / lv];
    let sine = norm(cross(un, vn));
    if !sine.is_finite() || sine <= 1.0e-12 {
        return Err(FIL_ERR_GEOMETRY);
    }
    let cosine = dot(un, vn).clamp(-1.0, 1.0);
    let half_angle = cosine.dacos() * 0.5;
    let circular = half_angle.dcos();
    let (weight, kind) = match sharpness {
        None => (circular, SECTION_CIRCULAR),
        Some(value) => {
            if !value.is_finite() {
                return Err(FIL_ERR_SHARPNESS);
            }
            let rho = value.clamp(MIN_SHARPNESS, MAX_SHARPNESS);
            (rho / (1.0 - rho), SECTION_CONIC)
        }
    };
    Ok(ConicSection {
        p0,
        p1,
        p2,
        weight,
        sharpness: weight / (1.0 + weight),
        kind,
    })
}

/// Number of doubles in the section record.
pub const SECTION_SLOTS: usize = 12;

// ---------------------------------------------------------------------------
// Exact fillet surface.
// ---------------------------------------------------------------------------

/// An exact rational tensor-product fillet patch.
///
/// The patch is the ruled extension of a [`ConicSection`] along a straight
/// edge: degree 2 in `u` (the section) and degree 1 in `v` (the edge). It is one
/// clamped Bezier span in each direction, so it is an exact NURBS surface --
/// the section is never sampled or faceted.
#[derive(Debug, Clone, PartialEq)]
pub struct FilletSurface {
    /// `3 x 2` homogeneous control points `[x*w, y*w, z*w, w]`, section row
    /// first: `control[i * 2 + j]` is section point `i` at edge end `j`.
    pub control: [[f64; 4]; 6],
}

impl FilletSurface {
    /// Section degree (the rational quadratic conic).
    pub const DEGREE_U: u32 = 2;
    /// Edge degree (the straight ruling).
    pub const DEGREE_V: u32 = 1;
    /// Section knots: one clamped quadratic span.
    pub const KNOTS_U: [f64; 6] = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    /// Edge knots: one clamped linear span.
    pub const KNOTS_V: [f64; 4] = [0.0, 0.0, 1.0, 1.0];

    /// Evaluate the surface exactly at `(u, v)` in `[0, 1]^2`.
    ///
    /// Returns `None` outside the parameter square, for a non-finite value, or
    /// when the rational denominator is not positive.
    #[must_use]
    pub fn point(&self, u: f64, v: f64) -> Option<[f64; 3]> {
        if !(u.is_finite() && v.is_finite() && (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v))
        {
            return None;
        }
        let bu = [(1.0 - u) * (1.0 - u), 2.0 * u * (1.0 - u), u * u];
        let bv = [1.0 - v, v];
        let mut numerator = [0.0; 3];
        let mut denominator = 0.0;
        for (row, controls) in self.control.as_chunks::<2>().0.iter().enumerate() {
            for (column, control) in controls.iter().enumerate() {
                let basis = bu[row] * bv[column];
                denominator += basis * control[3];
                for (axis, value) in numerator.iter_mut().enumerate() {
                    *value += basis * control[axis];
                }
            }
        }
        if !(denominator.is_finite() && denominator > 0.0) {
            return None;
        }
        Some([
            numerator[0] / denominator,
            numerator[1] / denominator,
            numerator[2] / denominator,
        ])
    }
}

/// Build the exact fillet surface for `section` swept along the straight edge
/// from `start` to `end`.
///
/// A straight edge keeps the cross-section constant, so the exact surface is
/// the rational Bezier patch with the section as its `u` rows and the edge
/// translation as its `v` direction. No station is sampled.
pub fn fillet_surface(
    section: &ConicSection,
    start: [f64; 3],
    end: [f64; 3],
) -> Result<FilletSurface, i32> {
    if !finite3(start) || !finite3(end) {
        return Err(FIL_ERR_INPUT);
    }
    let axis = sub(end, start);
    if norm(axis) <= 0.0 {
        return Err(FIL_ERR_GEOMETRY);
    }
    let points = [section.p0, section.p1, section.p2];
    let weights = [1.0, section.weight, 1.0];
    let mut control = [[0.0; 4]; 6];
    for (i, (point, weight)) in points.iter().zip(weights).enumerate() {
        for (j, shift) in [[0.0; 3], axis].into_iter().enumerate() {
            let swept = [
                point[0] + shift[0],
                point[1] + shift[1],
                point[2] + shift[2],
            ];
            control[i * 2 + j] = [
                swept[0] * weight,
                swept[1] * weight,
                swept[2] * weight,
                weight,
            ];
        }
    }
    Ok(FilletSurface { control })
}

// ---------------------------------------------------------------------------
// G2 quintic section.
// ---------------------------------------------------------------------------

/// An exact polynomial quintic Bezier cross-section from contact to contact.
///
/// One clamped span (degree 5, weights 1), so it is an exact NURBS section --
/// never sampled or faceted. [`g2_section`] chooses its six control points so
/// both ends are tangent to their contact directions with zero curvature.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuinticSection {
    /// Bezier control points `P0..P5`, contact to contact.
    pub control: [[f64; 3]; 6],
}

impl QuinticSection {
    /// Section degree.
    pub const DEGREE: u32 = 5;
    /// Flat (rhino3dm) knots of the one clamped span: five of each end value,
    /// which the kernel expands to multiplicity `DEGREE + 1` at both ends.
    pub const FLAT_KNOTS: [f64; 10] = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0];

    /// Evaluate the Bezier section at `t` (0..1 is the section).
    #[must_use]
    pub fn point(&self, t: f64) -> [f64; 3] {
        let u = 1.0 - t;
        let basis = [
            u * u * u * u * u,
            5.0 * u * u * u * u * t,
            10.0 * u * u * u * t * t,
            10.0 * u * u * t * t * t,
            5.0 * u * t * t * t * t,
            t * t * t * t * t,
        ];
        let mut out = [0.0; 3];
        for (weight, point) in basis.iter().zip(&self.control) {
            for (out_axis, point_axis) in out.iter_mut().zip(point) {
                *out_axis += weight * point_axis;
            }
        }
        out
    }

    /// The first derivative at `t` (not normalized).
    #[must_use]
    pub fn derivative(&self, t: f64) -> [f64; 3] {
        let u = 1.0 - t;
        let basis = [
            -5.0 * u * u * u * u,
            5.0 * (u * u * u * u - 4.0 * u * u * u * t),
            10.0 * (2.0 * u * u * u * t - 3.0 * u * u * t * t),
            10.0 * (3.0 * u * u * t * t - 2.0 * u * t * t * t),
            5.0 * (4.0 * u * t * t * t - t * t * t * t),
            5.0 * t * t * t * t,
        ];
        let mut out = [0.0; 3];
        for (weight, point) in basis.iter().zip(&self.control) {
            for (out_axis, point_axis) in out.iter_mut().zip(point) {
                *out_axis += weight * point_axis;
            }
        }
        out
    }

    /// The second derivative at `t` (not normalized).
    #[must_use]
    pub fn second_derivative(&self, t: f64) -> [f64; 3] {
        let u = 1.0 - t;
        // 20 * sum_i (P_{i+2} - 2 P_{i+1} + P_i) * B_i^3(t).
        let basis = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        let mut out = [0.0; 3];
        for (weight, i) in basis.iter().zip(0..4) {
            for (axis, out_axis) in out.iter_mut().enumerate() {
                let second = self.control[i + 2][axis] - 2.0 * self.control[i + 1][axis]
                    + self.control[i][axis];
                *out_axis += 20.0 * weight * second;
            }
        }
        out
    }

    /// The curvature vector at `t`: `c''/|c'|^2` with its tangential part
    /// removed, so a straight or inflection end has curvature zero.
    #[must_use]
    pub fn curvature(&self, t: f64) -> [f64; 3] {
        let first = self.derivative(t);
        let second = self.second_derivative(t);
        let speed2 = dot(first, first);
        if !(speed2.is_finite() && speed2 > 0.0) {
            return [0.0; 3];
        }
        let tangential = dot(second, first) / speed2;
        [
            (second[0] - tangential * first[0]) / speed2,
            (second[1] - tangential * first[1]) / speed2,
            (second[2] - tangential * first[2]) / speed2,
        ]
    }
}

/// Build the G2 fillet cross-section through the two contact points `p0`, `p2`
/// whose tangents meet at `p1` (the same corner data as [`conic_section`]).
///
/// Selected when the fillet continuity is [`CONTINUITY_G2`]. The six control
/// points lie on the two contact segments at thirds:
///
/// ```text
/// P0 = p0, P1 = p0 + (p1-p0)/3, P2 = p0 + 2(p1-p0)/3,
/// P3 = p2 + 2(p1-p2)/3, P4 = p2 + (p1-p2)/3, P5 = p2
/// ```
///
/// Then `P2 - 2 P1 + P0` and `P5 - 2 P4 + P3` are exactly zero, so the second
/// derivative -- and with it the curvature -- vanishes at both contacts: the
/// section is G1 (end tangents along the contact segments) and G2 (zero
/// curvature difference) against any neighbour whose curvature there is zero
/// in the section direction, e.g. a plane. Every control point is a convex
/// combination on the corner triangle, so the exact curve stays inside it.
pub fn g2_section(p0: [f64; 3], p1: [f64; 3], p2: [f64; 3]) -> Result<QuinticSection, i32> {
    if !finite3(p0) || !finite3(p1) || !finite3(p2) {
        return Err(FIL_ERR_INPUT);
    }
    let u = sub(p1, p0);
    let v = sub(p1, p2);
    let (lu, lv) = (norm(u), norm(v));
    if !lu.is_finite() || !lv.is_finite() {
        return Err(FIL_ERR_INPUT);
    }
    if lu <= 0.0 || lv <= 0.0 {
        return Err(FIL_ERR_GEOMETRY);
    }
    // Unit tangents before the cross product, as in `conic_section`: raw
    // coordinates near the float limit would overflow it into NaN.
    let un = [u[0] / lu, u[1] / lu, u[2] / lu];
    let vn = [v[0] / lv, v[1] / lv, v[2] / lv];
    let sine = norm(cross(un, vn));
    if !sine.is_finite() || sine <= 1.0e-12 {
        return Err(FIL_ERR_GEOMETRY);
    }
    let at = |start: [f64; 3], toward: [f64; 3], third: f64| {
        [
            start[0] + third * (toward[0] - start[0]),
            start[1] + third * (toward[1] - start[1]),
            start[2] + third * (toward[2] - start[2]),
        ]
    };
    Ok(QuinticSection {
        control: [
            p0,
            at(p0, p1, 1.0 / 3.0),
            at(p0, p1, 2.0 / 3.0),
            at(p2, p1, 2.0 / 3.0),
            at(p2, p1, 1.0 / 3.0),
            p2,
        ],
    })
}

// ---------------------------------------------------------------------------
// Bezier span policy.
// ---------------------------------------------------------------------------

/// One knot span and what a Bezier output needs at its ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KnotSpan {
    pub start: f64,
    pub end: f64,
    /// Knot insertions at `start` to reach multiplicity `degree`.
    pub inserts_at_start: u32,
    /// Knot insertions at `end` to reach multiplicity `degree`.
    pub inserts_at_end: u32,
    /// The span is already a clamped Bezier (no insertions needed).
    pub is_bezier: bool,
}

/// Number of doubles in one span row.
pub const SPAN_SLOTS: usize = 5;

/// Largest supported surface degree.
pub const MAX_DEGREE: u32 = 32;

/// Split a knot vector into spans and report the exact knot insertions that
/// turn each span into a clamped Bezier patch.
///
/// Knot insertion is an exact NURBS operation, so a Bezier output built this
/// way has zero representation deviation; a non-NURBS (analytic) input surface
/// must first be converted exactly by the kernel.
pub fn bezier_spans(knots: &[f64], degree: u32) -> Result<Vec<KnotSpan>, i32> {
    if degree == 0 || degree > MAX_DEGREE {
        return Err(FIL_ERR_INPUT);
    }
    let p = degree as usize;
    if knots.len() < 2 * (p + 1) {
        return Err(FIL_ERR_INPUT);
    }
    if knots.iter().any(|value| !value.is_finite()) {
        return Err(FIL_ERR_INPUT);
    }
    if knots.windows(2).any(|pair| pair[1] < pair[0]) {
        return Err(FIL_ERR_INPUT);
    }
    // NURBS multiplicity: at most degree inside, degree + 1 at the ends.
    let mut index = 0;
    while index < knots.len() {
        let mut end = index + 1;
        while end < knots.len() && knots[end] == knots[index] {
            end += 1;
        }
        let multiplicity = end - index;
        let interior = knots[index] > knots[0] && knots[index] < knots[knots.len() - 1];
        let limit = if interior { p } else { p + 1 };
        if multiplicity > limit {
            return Err(FIL_ERR_INPUT);
        }
        index = end;
    }
    let mut spans = Vec::new();
    let mut start = 0;
    while start < knots.len() {
        let mut end = start + 1;
        while end < knots.len() && knots[end] == knots[start] {
            end += 1;
        }
        if end == knots.len() {
            break;
        }
        let value = knots[start];
        let next = knots[end];
        let multiplicity_start = end - start;
        let mut after = end;
        while after < knots.len() && knots[after] == next {
            after += 1;
        }
        let multiplicity_end = after - end;
        let inserts_at_start = p.saturating_sub(multiplicity_start) as u32;
        let inserts_at_end = p.saturating_sub(multiplicity_end) as u32;
        spans.push(KnotSpan {
            start: value,
            end: next,
            inserts_at_start,
            inserts_at_end,
            is_bezier: inserts_at_start == 0 && inserts_at_end == 0,
        });
        start = end;
    }
    if spans.is_empty() {
        return Err(FIL_ERR_INPUT);
    }
    Ok(spans)
}

// ---------------------------------------------------------------------------
// End conditions.
// ---------------------------------------------------------------------------

/// End-condition refusals.
pub const END_REFUSAL_NONE: u32 = 0;
/// The extension is longer than the surface remains beyond the fillet.
pub const END_REFUSAL_EXTENT: u32 = 1;
/// The cut-back removes the whole fillet.
pub const END_REFUSAL_LENGTH: u32 = 2;
/// Both ends together remove the whole fillet.
pub const END_REFUSAL_COMBINED: u32 = 3;

/// The planned end trims.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EndPlan {
    pub start_kind: u32,
    pub start_trim: f64,
    pub end_kind: u32,
    pub end_trim: f64,
    pub closed_ignored: bool,
    pub start_refusal: u32,
    pub end_refusal: u32,
    pub combined_refusal: u32,
}

impl EndPlan {
    /// No refusal anywhere.
    #[must_use]
    pub const fn accepted(&self) -> bool {
        self.start_refusal == END_REFUSAL_NONE
            && self.end_refusal == END_REFUSAL_NONE
            && self.combined_refusal == END_REFUSAL_NONE
    }
}

/// Number of doubles in the end plan.
pub const END_PLAN_SLOTS: usize = 8;

fn plan_one_end(kind: u32, distance: f64, margin: f64, length: f64) -> Result<(f64, u32), i32> {
    match kind {
        END_NATURAL => Ok((0.0, END_REFUSAL_NONE)),
        END_EXTENT => {
            if distance > 0.0 {
                if distance > margin {
                    Ok((distance, END_REFUSAL_EXTENT))
                } else {
                    Ok((distance, END_REFUSAL_NONE))
                }
            } else if -distance >= length {
                Ok((distance, END_REFUSAL_LENGTH))
            } else {
                Ok((distance, END_REFUSAL_NONE))
            }
        }
        END_TRIM_TO_BOUNDARY => {
            if margin >= 0.0 {
                Ok((margin, END_REFUSAL_NONE))
            } else if -margin >= length {
                Ok((margin, END_REFUSAL_LENGTH))
            } else {
                Ok((margin, END_REFUSAL_NONE))
            }
        }
        _ => Err(FIL_ERR_END),
    }
}

/// Plan the start/end conditions along one open fillet chain.
///
/// `margin` is how much input surface remains beyond the fillet end: positive
/// inside the surface, zero exactly at the boundary, negative when the fillet
/// already crosses the boundary. `closed` ignores both conditions (a closed
/// chain has no ends).
pub fn plan_ends(
    start: EndCondition,
    end: EndCondition,
    closed: bool,
    fillet_length: f64,
    start_margin: f64,
    end_margin: f64,
) -> Result<EndPlan, i32> {
    if !(fillet_length.is_finite() && fillet_length > 0.0)
        || !start_margin.is_finite()
        || !end_margin.is_finite()
        || !start.distance.is_finite()
        || !end.distance.is_finite()
    {
        return Err(FIL_ERR_INPUT);
    }
    if closed {
        return Ok(EndPlan {
            start_kind: END_NATURAL,
            start_trim: 0.0,
            end_kind: END_NATURAL,
            end_trim: 0.0,
            closed_ignored: true,
            start_refusal: END_REFUSAL_NONE,
            end_refusal: END_REFUSAL_NONE,
            combined_refusal: END_REFUSAL_NONE,
        });
    }
    let (start_trim, start_refusal) =
        plan_one_end(start.kind, start.distance, start_margin, fillet_length)?;
    let (end_trim, end_refusal) = plan_one_end(end.kind, end.distance, end_margin, fillet_length)?;
    let combined = fillet_length + start_trim + end_trim;
    let combined_refusal = if combined <= 0.0 {
        END_REFUSAL_COMBINED
    } else {
        END_REFUSAL_NONE
    };
    Ok(EndPlan {
        start_kind: start.kind,
        start_trim,
        end_kind: end.kind,
        end_trim,
        closed_ignored: false,
        start_refusal,
        end_refusal,
        combined_refusal,
    })
}

// ---------------------------------------------------------------------------
// C ABI entry points.
// ---------------------------------------------------------------------------

/// Read `count` xyz points from a flat span.
unsafe fn read_points(ptr: *const f64, count: usize) -> Option<Vec<[f64; 3]>> {
    let flat = unsafe { checked_slice(ptr, count.checked_mul(3)?) }?;
    if flat.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let (points, _) = flat.as_chunks::<3>();
    Some(points.iter().map(|v| [v[0], v[1], v[2]]).collect())
}

/// Validate and normalize fillet options.
///
/// `input` is [`OPTION_INPUT_SLOTS`] doubles; `out` is [`OPTION_OUTPUT_SLOTS`].
/// Returns 0 on success or a `FIL_ERR_*` code; on failure `out` is untouched.
///
/// # Safety
/// `input` is readable for `input_len` doubles and `out` writable for `out_len`.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_surface_fillet_options_v1(
    input: *const f64,
    input_len: usize,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if out_len != OPTION_OUTPUT_SLOTS {
        return FIL_ERR_CAPACITY;
    }
    let Some(slots) = (unsafe { checked_slice(input, input_len) }) else {
        return FIL_ERR_INPUT;
    };
    if slots.len() != OPTION_INPUT_SLOTS {
        return FIL_ERR_INPUT;
    }
    let options = match options_from_slots(slots) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let normalized = match normalize_options(options) {
        Ok(normalized) => normalized,
        Err(code) => return code,
    };
    let Some(out_slots) = (unsafe { checked_slice_mut(out, out_len) }) else {
        return FIL_ERR_CAPACITY;
    };
    options_to_slots(&normalized, out_slots);
    FIL_OK
}

/// Validate a two-set selection, propagate tangent chains and measure pairs.
///
/// `surface_ids` has `a_count + b_count` entries; `pair_i`, `pair_j`,
/// `pair_kind`, `pair_first`, `pair_sample_count` and `pair_ends` (6 doubles per
/// pair) describe `pair_count` pairs; `samples` holds 12 doubles per station.
/// `out_pairs` is [`PAIR_REPORT_SLOTS`] doubles per pair, `out_components` and
/// `out_g1_components` one u32 per surface (topology and G1-propagated
/// components) and `out_summary` [`CHAIN_SUMMARY_SLOTS`] doubles.
///
/// Returns [`FIL_OK`] for a valid chain, [`FIL_REFUSED`] when the summary code
/// has a refusal bit, or a `FIL_ERR_*` code. Outputs are written only when the
/// call is not an input error.
///
/// # Safety
/// Every input span is readable for its stated length and every output span is
/// writable for its capacity.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_surface_fillet_chain_v1(
    a_count: usize,
    b_count: usize,
    surface_ids: *const u64,
    pair_i: *const u32,
    pair_j: *const u32,
    pair_kind: *const u32,
    pair_first: *const u32,
    pair_sample_count: *const u32,
    pair_ends: *const f64,
    samples: *const f64,
    pair_count: usize,
    angle_tolerance_deg: f64,
    gap_tolerance: f64,
    out_pairs: *mut f64,
    pair_capacity: usize,
    out_components: *mut u32,
    component_capacity: usize,
    out_g1_components: *mut u32,
    g1_capacity: usize,
    out_summary: *mut f64,
    summary_capacity: usize,
) -> i32 {
    let total = match a_count.checked_add(b_count) {
        Some(total) if total > 0 && total <= MAX_SURFACES => total,
        _ => return FIL_ERR_INPUT,
    };
    if pair_count > MAX_PAIRS
        || pair_capacity != pair_count.saturating_mul(PAIR_REPORT_SLOTS)
        || component_capacity != total
        || g1_capacity != total
        || summary_capacity != CHAIN_SUMMARY_SLOTS
    {
        return FIL_ERR_CAPACITY;
    }
    let Some(ids) = (unsafe { checked_slice(surface_ids, total) }) else {
        return FIL_ERR_INPUT;
    };
    let read_u32 = |ptr: *const u32| unsafe { checked_slice(ptr, pair_count) };
    let (Some(is), Some(js), Some(kinds), Some(firsts), Some(counts)) = (
        read_u32(pair_i),
        read_u32(pair_j),
        read_u32(pair_kind),
        read_u32(pair_first),
        read_u32(pair_sample_count),
    ) else {
        return FIL_ERR_INPUT;
    };
    let Some(ends) = (unsafe { checked_slice(pair_ends, pair_count.saturating_mul(6)) }) else {
        return FIL_ERR_INPUT;
    };
    // The caller passes the sample count through the pair ranges, so the span
    // length is their maximum end, never a caller-claimed total.
    let mut sample_total = 0usize;
    for index in 0..pair_count {
        let end = match (firsts[index] as usize).checked_add(counts[index] as usize) {
            Some(end) => end,
            None => return FIL_ERR_INPUT,
        };
        sample_total = sample_total.max(end);
    }
    if sample_total > MAX_SAMPLES {
        return FIL_ERR_INPUT;
    }
    let Some(flat) = (unsafe { checked_slice(samples, sample_total.saturating_mul(12)) }) else {
        return FIL_ERR_INPUT;
    };
    if flat.iter().any(|value| !value.is_finite()) {
        return FIL_ERR_INPUT;
    }
    let (sample_rows, _) = flat.as_chunks::<12>();
    let samples_vec: Vec<PairSample> = sample_rows
        .iter()
        .map(|s| PairSample {
            p_i: [s[0], s[1], s[2]],
            n_i: [s[3], s[4], s[5]],
            p_j: [s[6], s[7], s[8]],
            n_j: [s[9], s[10], s[11]],
        })
        .collect();
    let mut pairs = Vec::with_capacity(pair_count);
    for index in 0..pair_count {
        pairs.push(PairInput {
            i: is[index] as usize,
            j: js[index] as usize,
            kind: kinds[index],
            ends: [
                [ends[index * 6], ends[index * 6 + 1], ends[index * 6 + 2]],
                [
                    ends[index * 6 + 3],
                    ends[index * 6 + 4],
                    ends[index * 6 + 5],
                ],
            ],
            first_sample: firsts[index] as usize,
            sample_count: counts[index] as usize,
        });
    }
    let (reports, components, g1_components, summary) = match validate_chain(
        a_count,
        b_count,
        ids,
        &pairs,
        &samples_vec,
        angle_tolerance_deg,
        gap_tolerance,
    ) {
        Ok(result) => result,
        Err(code) => return code,
    };
    let Some(out_pair_slots) = (unsafe { checked_slice_mut(out_pairs, pair_capacity) }) else {
        return FIL_ERR_CAPACITY;
    };
    for (index, report) in reports.iter().enumerate() {
        let row = &mut out_pair_slots[index * PAIR_REPORT_SLOTS..(index + 1) * PAIR_REPORT_SLOTS];
        row[0] = f64::from(report.status);
        row[1] = report.max_gap;
        row[2] = report.max_angle_deg;
        row[3] = report.topology_component as f64;
        row[4] = report.g1_component as f64;
        row[5] = report.chain_position as f64;
    }
    let Some(out_component_slots) =
        (unsafe { checked_slice_mut(out_components, component_capacity) })
    else {
        return FIL_ERR_CAPACITY;
    };
    for (slot, value) in out_component_slots.iter_mut().zip(&components) {
        *slot = *value as u32;
    }
    let Some(out_g1_slots) = (unsafe { checked_slice_mut(out_g1_components, g1_capacity) }) else {
        return FIL_ERR_CAPACITY;
    };
    for (slot, value) in out_g1_slots.iter_mut().zip(&g1_components) {
        *slot = *value as u32;
    }
    let Some(out_summary_slots) = (unsafe { checked_slice_mut(out_summary, summary_capacity) })
    else {
        return FIL_ERR_CAPACITY;
    };
    summary.write(out_summary_slots);
    if summary.code == 0 {
        FIL_OK
    } else {
        FIL_REFUSED
    }
}

/// Measure junction continuity: 18 doubles per station (point, tangent,
/// curvature for each side) and a 9-double report.
///
/// # Safety
/// `stations` is readable for `station_count * 18` doubles and `out` writable
/// for `out_len`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_surface_fillet_continuity_v1(
    stations: *const f64,
    station_count: usize,
    g1_tolerance_rad: f64,
    g2_tolerance: f64,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if out_len != CONTINUITY_REPORT_SLOTS || station_count == 0 {
        return FIL_ERR_INPUT;
    }
    let Some(flat) = (unsafe {
        checked_slice(
            stations,
            match station_count.checked_mul(CONTINUITY_STATION_SLOTS) {
                Some(len) => len,
                None => return FIL_ERR_INPUT,
            },
        )
    }) else {
        return FIL_ERR_INPUT;
    };
    let (station_rows, _) = flat.as_chunks::<CONTINUITY_STATION_SLOTS>();
    let parsed: Vec<ContinuityStation> = station_rows
        .iter()
        .map(|s| ContinuityStation {
            p1: [s[0], s[1], s[2]],
            t1: [s[3], s[4], s[5]],
            k1: [s[6], s[7], s[8]],
            p2: [s[9], s[10], s[11]],
            t2: [s[12], s[13], s[14]],
            k2: [s[15], s[16], s[17]],
        })
        .collect();
    let report = match measure_continuity(&parsed, g1_tolerance_rad, g2_tolerance) {
        Ok(report) => report,
        Err(code) => return code,
    };
    let Some(out_slots) = (unsafe { checked_slice_mut(out, out_len) }) else {
        return FIL_ERR_INPUT;
    };
    out_slots[0] = report.max_gap;
    out_slots[1] = report.max_angle_rad;
    out_slots[2] = report.max_angle_rad.to_degrees();
    out_slots[3] = report.max_curvature_difference;
    out_slots[4] = f64::from(report.g1_pass);
    out_slots[5] = f64::from(report.g2_pass);
    out_slots[6] = report.worst_gap_station as f64;
    out_slots[7] = report.worst_angle_station as f64;
    out_slots[8] = report.worst_curvature_station as f64;
    FIL_OK
}

/// Build the conic cross-section from two contacts and their tangent
/// intersection.
///
/// `use_sharpness` selects an explicit conic; otherwise the section is the
/// circular rolling-ball arc. `out` is [`SECTION_SLOTS`] doubles: the three
/// points, the weight, the effective sharpness and the kind.
///
/// # Safety
/// Each point is readable for 3 doubles and `out` is writable for `out_len`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_surface_fillet_section_v1(
    p0: *const f64,
    p1: *const f64,
    p2: *const f64,
    sharpness: f64,
    use_sharpness: u32,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if out_len != SECTION_SLOTS {
        return FIL_ERR_CAPACITY;
    }
    let (Some(a), Some(b), Some(c)) = (
        unsafe { read_points(p0, 1) },
        unsafe { read_points(p1, 1) },
        unsafe { read_points(p2, 1) },
    ) else {
        return FIL_ERR_INPUT;
    };
    if use_sharpness > 1 {
        return FIL_ERR_INPUT;
    }
    let section = match conic_section(
        a[0],
        b[0],
        c[0],
        if use_sharpness == 1 {
            Some(sharpness)
        } else {
            None
        },
    ) {
        Ok(section) => section,
        Err(code) => return code,
    };
    let Some(out_slots) = (unsafe { checked_slice_mut(out, out_len) }) else {
        return FIL_ERR_CAPACITY;
    };
    out_slots[..3].copy_from_slice(&section.p0);
    out_slots[3..6].copy_from_slice(&section.p1);
    out_slots[6..9].copy_from_slice(&section.p2);
    out_slots[9] = section.weight;
    out_slots[10] = section.sharpness;
    out_slots[11] = f64::from(section.kind);
    FIL_OK
}

/// Split a knot vector into spans and report Bezier insertions.
///
/// `out` holds [`SPAN_SLOTS`] doubles per span and `out_count` receives the
/// span count. A capacity that is too small returns [`FIL_ERR_CAPACITY`] with
/// `out_count` set to the required span count.
///
/// # Safety
/// `knots` is readable for `knot_count` doubles, `out` writable for
/// `capacity` doubles and `out_count` for one usize.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_surface_fillet_spans_v1(
    knots: *const f64,
    knot_count: usize,
    degree: u32,
    out: *mut f64,
    capacity: usize,
    out_count: *mut usize,
) -> i32 {
    let Some(knot_slice) = (unsafe { checked_slice(knots, knot_count) }) else {
        return FIL_ERR_INPUT;
    };
    let spans = match bezier_spans(knot_slice, degree) {
        Ok(spans) => spans,
        Err(code) => return code,
    };
    let Some(count_slot) = (unsafe { checked_slice_mut(out_count, 1) }) else {
        return FIL_ERR_INPUT;
    };
    count_slot[0] = spans.len();
    if capacity < spans.len() * SPAN_SLOTS {
        return FIL_ERR_CAPACITY;
    }
    let Some(out_slots) = (unsafe { checked_slice_mut(out, capacity) }) else {
        return FIL_ERR_CAPACITY;
    };
    for (index, span) in spans.iter().enumerate() {
        let row = &mut out_slots[index * SPAN_SLOTS..(index + 1) * SPAN_SLOTS];
        row[0] = span.start;
        row[1] = span.end;
        row[2] = f64::from(span.inserts_at_start);
        row[3] = f64::from(span.inserts_at_end);
        row[4] = f64::from(span.is_bezier);
    }
    FIL_OK
}

/// Plan the start/end conditions along one open fillet chain: 8 doubles
/// (`start_kind`, `start_trim`, `end_kind`, `end_trim`, `closed_ignored`,
/// `start_refusal`, `end_refusal`, `combined_refusal`).
///
/// # Safety
/// `out` is writable for `out_len` doubles.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_surface_fillet_ends_v1(
    start_kind: u32,
    start_distance: f64,
    end_kind: u32,
    end_distance: f64,
    closed: u32,
    fillet_length: f64,
    start_margin: f64,
    end_margin: f64,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if out_len != END_PLAN_SLOTS || closed > 1 {
        return FIL_ERR_INPUT;
    }
    let plan = match plan_ends(
        EndCondition {
            kind: start_kind,
            distance: start_distance,
        },
        EndCondition {
            kind: end_kind,
            distance: end_distance,
        },
        closed == 1,
        fillet_length,
        start_margin,
        end_margin,
    ) {
        Ok(plan) => plan,
        Err(code) => return code,
    };
    let Some(out_slots) = (unsafe { checked_slice_mut(out, out_len) }) else {
        return FIL_ERR_INPUT;
    };
    out_slots[0] = f64::from(plan.start_kind);
    out_slots[1] = plan.start_trim;
    out_slots[2] = f64::from(plan.end_kind);
    out_slots[3] = plan.end_trim;
    out_slots[4] = f64::from(plan.closed_ignored);
    out_slots[5] = f64::from(plan.start_refusal);
    out_slots[6] = f64::from(plan.end_refusal);
    out_slots[7] = f64::from(plan.combined_refusal);
    if plan.accepted() {
        FIL_OK
    } else {
        FIL_REFUSED
    }
}

// ---------------------------------------------------------------------------
// Soft fillet sections: one Bezier span, G2 (degree 5) or G3 (degree 7) to
// both faces, whose curvature ramps from the faces' own up to a peak of
// exactly 1/R in the middle.
//
// The ideal corner is a circular arc of radius R between two curvature ramps
// (a clothoid, kappa rising linearly with arc length, for G2; a smoothstep
// ramp, kappa' = 0 at the face too, for G3). Smoothing is the share of the
// turn taken by the ramps: 0 is a plain circle, 1 has no arc left. The
// section is the single span closest to that ideal with its first cont + 1
// CVs on each face's tangent line (spacings along the line are the only
// unknowns, mirror symmetric). Its own peak curvature then sets the size:
// with the contacts at distance L from where the two tangent lines meet, the
// peak is g / L, so L = g * R gives a minimum radius of exactly R. On planes
// this is exact; on curved faces the same spacings are used per section,
// measured on that section's own L, with the faces' normal curvature (and,
// G3, its rate) added on CVs 2 and 3 in [`soft_section_cvs`].
// ---------------------------------------------------------------------------

/// The solved shape of a soft section for one turn angle.
#[derive(Clone, Debug, PartialEq)]
pub struct SoftShape {
    /// Bezier degree of the span (5 for G2, 7 for G3).
    pub degree: usize,
    /// Continuity held at the faces (2 or 3).
    pub cont: usize,
    /// CV-to-CV spacings along each tangent line, as fractions of L.
    pub spacing: Vec<f64>,
    /// Peak curvature times L: the setback for minimum radius R is g * R.
    pub g: f64,
    /// Largest distance from the fitted span to the ideal corner, over R.
    pub err: f64,
    /// Curvature rises steadily to the middle (no dip, no bump).
    pub monotone: bool,
    /// The middle was held flat (kappa'' = 0 there) because the span alone
    /// would overshoot the arc's plateau into two peaks.
    pub flat: bool,
    /// Spacings positive and summing under 1: the span fits between contacts.
    pub ok: bool,
}

fn sf_bern(n: usize, u: f64) -> Vec<f64> {
    let mut binom = 1.0f64;
    let mut out = Vec::with_capacity(n + 1);
    for k in 0..=n {
        if k > 0 {
            binom = binom * (n - k + 1) as f64 / k as f64;
        }
        out.push(binom * u.powi(k as i32) * (1.0 - u).powi((n - k) as i32));
    }
    out
}

/// Derivative control rows of a Bezier span: row `d` is the `d`-th derivative's CVs.
fn sf_deriv_rows(cvs: &[[f64; 2]]) -> Vec<Vec<[f64; 2]>> {
    let m = cvs.len() - 1;
    let mut rows = vec![cvs.to_vec()];
    for d in 0..m {
        let prev = &rows[d];
        let f = (m - d) as f64;
        rows.push(
            prev.windows(2)
                .map(|w| [f * (w[1][0] - w[0][0]), f * (w[1][1] - w[0][1])])
                .collect(),
        );
    }
    rows
}

fn sf_eval_rows(rows: &[Vec<[f64; 2]>], u: f64, upto: usize) -> Vec<[f64; 2]> {
    let m = rows[0].len() - 1;
    (0..=upto)
        .map(|d| {
            let b = sf_bern(m - d, u);
            let mut p = [0.0, 0.0];
            for (w, c) in b.iter().zip(&rows[d]) {
                p[0] += w * c[0];
                p[1] += w * c[1];
            }
            p
        })
        .collect()
}

/// Signed curvature of a planar Bezier span at `u`.
fn sf_curvature2(rows: &[Vec<[f64; 2]>], u: f64) -> f64 {
    let d = sf_eval_rows(rows, u, 2);
    let sp2 = d[1][0] * d[1][0] + d[1][1] * d[1][1];
    if sp2 <= 0.0 {
        return 0.0;
    }
    (d[1][0] * d[2][1] - d[1][1] * d[2][0]) / sp2.sqrt().powi(3)
}

/// Solve the small dense system `a x = b` by Gaussian elimination with
/// partial pivoting. `None` when a pivot vanishes.
#[allow(clippy::needless_range_loop)]
fn sf_solve(a: &[Vec<f64>], b: &[f64]) -> Option<Vec<f64>> {
    let n = b.len();
    if n == 0 || a.len() != n || a.iter().any(|r| r.len() != n) {
        return None;
    }
    let mut m: Vec<Vec<f64>> = a.to_vec();
    let mut x = b.to_vec();
    for c in 0..n {
        let piv = (c..n).max_by(|&i, &j| {
            m[i][c]
                .abs()
                .partial_cmp(&m[j][c].abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;
        if m[piv][c] == 0.0 || !m[piv][c].is_finite() {
            return None;
        }
        m.swap(c, piv);
        x.swap(c, piv);
        for r in (c + 1)..n {
            let f = m[r][c] / m[c][c];
            for k in c..n {
                m[r][k] -= f * m[c][k];
            }
            x[r] -= f * x[c];
        }
    }
    let mut out = vec![0.0; n];
    for i in (0..n).rev() {
        let mut s = x[i];
        for k in (i + 1)..n {
            s -= m[i][k] * out[k];
        }
        out[i] = s / m[i][i];
    }
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// Least squares for `rows * x ~= rhs` through the normal equations (the
/// systems here have at most 3 unknowns).
fn sf_lstsq(rows: &[Vec<f64>], rhs: &[f64]) -> Option<Vec<f64>> {
    let n = rows.first().map_or(0, Vec::len);
    if n == 0 || rows.len() != rhs.len() {
        return None;
    }
    let mut ata = vec![vec![0.0; n]; n];
    let mut atb = vec![0.0; n];
    for (row, &y) in rows.iter().zip(rhs) {
        for i in 0..n {
            atb[i] += row[i] * y;
            for j in 0..n {
                ata[i][j] += row[i] * row[j];
            }
        }
    }
    let ridge =
        1e-12 * (ata.iter().enumerate().map(|(i, r)| r[i].abs()).sum::<f64>() / n as f64 + 1e-30);
    for (i, row) in ata.iter_mut().enumerate() {
        row[i] += ridge;
    }
    sf_solve(&ata, &atb)
}

/// The ideal soft corner with R = 1 turning by `phi`: 241 points by arc
/// length from the first contact, and the setback L (contact to where the
/// two end tangent lines meet). Starts at the origin heading +x, turns left.
fn sf_ideal(phi: f64, smoothing: f64, cont: usize) -> (Vec<[f64; 2]>, f64) {
    let psi = 0.5 * phi * smoothing.clamp(0.0, 1.0);
    let lr = 2.0 * psi;
    let la = phi - 2.0 * psi;
    let total = 2.0 * lr + la;
    let nodes = 1601usize;
    let ramp = |x: f64| {
        let x = x.clamp(0.0, 1.0);
        if cont >= 3 {
            x * x * (3.0 - 2.0 * x)
        } else {
            x
        }
    };
    let mut kap = Vec::with_capacity(nodes);
    let mut th = Vec::with_capacity(nodes);
    let mut acc = 0.0;
    for i in 0..nodes {
        let s = total * i as f64 / (nodes - 1) as f64;
        let k = if lr > 0.0 {
            if s < lr {
                ramp(s / lr)
            } else if s > lr + la {
                ramp((total - s) / lr)
            } else {
                1.0
            }
        } else {
            1.0
        };
        if i > 0 {
            let ds = total / (nodes - 1) as f64;
            acc += 0.5 * (k + kap[i - 1]) * ds;
        }
        kap.push(k);
        th.push(acc);
    }
    let scale = if th[nodes - 1] > 0.0 {
        phi / th[nodes - 1]
    } else {
        0.0
    };
    let mut pts = vec![[0.0, 0.0]; nodes];
    for i in 1..nodes {
        let t0 = th[i - 1] * scale;
        let t1 = th[i] * scale;
        let ds = total / (nodes - 1) as f64;
        pts[i][0] = pts[i - 1][0] + 0.5 * (t0.cos() + t1.cos()) * ds;
        pts[i][1] = pts[i - 1][1] + 0.5 * (t0.sin() + t1.sin()) * ds;
    }
    let end = pts[nodes - 1];
    let setback = end[0] - end[1] / phi.tan();
    // Resample evenly by arc length.
    let mut seg = vec![0.0; nodes];
    for i in 1..nodes {
        let d = [pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]];
        seg[i] = seg[i - 1] + (d[0] * d[0] + d[1] * d[1]).sqrt();
    }
    let mut out = Vec::with_capacity(241);
    let (mut j, tot) = (1usize, seg[nodes - 1]);
    for i in 0..241 {
        let q = tot * i as f64 / 240.0;
        while j < nodes - 1 && seg[j] < q {
            j += 1;
        }
        let span = seg[j] - seg[j - 1];
        let f = if span > 0.0 {
            (q - seg[j - 1]) / span
        } else {
            0.0
        };
        out.push([
            pts[j - 1][0] + f * (pts[j][0] - pts[j - 1][0]),
            pts[j - 1][1] + f * (pts[j][1] - pts[j - 1][1]),
        ]);
    }
    (out, setback)
}

/// CVs of the symmetric span at setback `l`: contact at the origin, the
/// tangent lines meeting at (l, 0), the second leaving at angle `phi`.
/// `spacing` holds the CV-to-CV distances along each line as fractions of L.
fn sf_planar_cvs(spacing: &[f64], phi: f64, l: f64) -> Vec<[f64; 2]> {
    let mut xs = vec![0.0];
    let mut acc = 0.0;
    for &s in spacing {
        acc += s * l;
        xs.push(acc);
    }
    let (c, sn) = (phi.cos(), phi.sin());
    let mut out: Vec<[f64; 2]> = xs.iter().map(|&x| [x, 0.0]).collect();
    out.extend(xs.iter().rev().map(|&x| [l + (l - x) * c, (l - x) * sn]));
    out
}

/// Clamp a smoothing share: G3 needs at least 0.5 (below, its curvature bumps
/// on the ramp); both continuities keep to [0.1, 1].
pub fn soft_clamp_smoothing(smoothing: f64, cont: usize) -> f64 {
    let lo = if cont >= 3 { 0.5 } else { 0.1 };
    smoothing.clamp(lo, 1.0)
}

/// Solve the soft section for a turn of `phi` radians (clamped to
/// [2°, 178°]) at the given smoothing share and continuity (2 = G2 quintic,
/// 3 = G3 degree 7; anything else is read as G2). `None` for non-finite input
/// or a failed solve.
pub fn soft_shape(phi: f64, smoothing: f64, cont: usize) -> Option<SoftShape> {
    if !phi.is_finite() || !smoothing.is_finite() {
        return None;
    }
    let cont = if cont >= 3 { 3 } else { 2 };
    let degree = if cont >= 3 { 7 } else { 5 };
    let phi = phi.clamp(2f64.to_radians(), 178f64.to_radians());
    let smoothing = soft_clamp_smoothing(smoothing, cont);
    let (ideal, li) = sf_ideal(phi, smoothing, cont);
    if !li.is_finite() || li <= 0.0 {
        return None;
    }
    let q: Vec<[f64; 2]> = ideal.iter().map(|p| [p[0] / li, p[1] / li]).collect();
    let nsp = cont;
    let base = sf_planar_cvs(&vec![0.0; nsp], phi, 1.0);
    let dirs: Vec<Vec<[f64; 2]>> = (0..nsp)
        .map(|j| {
            let mut e = vec![0.0; nsp];
            e[j] = 1.0;
            let p = sf_planar_cvs(&e, phi, 1.0);
            p.iter()
                .zip(&base)
                .map(|(a, b)| [a[0] - b[0], a[1] - b[1]])
                .collect()
        })
        .collect();
    let cvs_of = |x: &[f64]| -> Vec<[f64; 2]> {
        let mut p = base.clone();
        for (j, d) in dirs.iter().enumerate() {
            for (pc, dc) in p.iter_mut().zip(d) {
                pc[0] += x[j] * dc[0];
                pc[1] += x[j] * dc[1];
            }
        }
        p
    };
    let feet = |p: &[[f64; 2]], u: &mut [f64]| {
        let rows = sf_deriv_rows(p);
        for _ in 0..4 {
            for i in 0..u.len() {
                if i == 0 || i + 1 == u.len() {
                    u[i] = if i == 0 { 0.0 } else { 1.0 };
                    continue;
                }
                let d = sf_eval_rows(&rows, u[i], 2);
                let r = [d[0][0] - q[i][0], d[0][1] - q[i][1]];
                let den = d[1][0] * d[1][0] + d[1][1] * d[1][1] + r[0] * d[2][0] + r[1] * d[2][1];
                let du = if den.abs() > 1e-14 {
                    (r[0] * d[1][0] + r[1] * d[1][1]) / den
                } else {
                    0.0
                };
                u[i] = (u[i] - du).clamp(0.0, 1.0);
            }
        }
    };
    let sag = |x: &[f64]| -> f64 {
        let rows = sf_deriv_rows(&cvs_of(x));
        let h = 2e-3;
        let k0 = sf_curvature2(&rows, 0.5 - h).abs();
        let k1 = sf_curvature2(&rows, 0.5).abs();
        let k2 = sf_curvature2(&rows, 0.5 + h).abs();
        (k0 - 2.0 * k1 + k2) / (h * h)
    };
    let mut u: Vec<f64> = (0..q.len())
        .map(|i| i as f64 / (q.len() - 1) as f64)
        .collect();
    let mut x = vec![1.0 / (nsp as f64 + 1.5); nsp];
    let solve_lin = |u: &[f64]| -> Option<Vec<f64>> {
        let mut rows_j: Vec<Vec<f64>> = Vec::with_capacity(2 * u.len());
        let mut rhs = Vec::with_capacity(2 * u.len());
        for (i, &uu) in u.iter().enumerate() {
            let b = sf_bern(degree, uu);
            let eval = |p: &[[f64; 2]]| -> [f64; 2] {
                let mut s = [0.0, 0.0];
                for (w, c) in b.iter().zip(p) {
                    s[0] += w * c[0];
                    s[1] += w * c[1];
                }
                s
            };
            let f0 = eval(&base);
            let mut row = [[0.0; 8], [0.0; 8]];
            for (j, d) in dirs.iter().enumerate() {
                let fj = eval(d);
                row[0][j] = fj[0];
                row[1][j] = fj[1];
            }
            for c in 0..2 {
                rows_j.push(row[c][..nsp].to_vec());
                rhs.push(q[i][c] - f0[c]);
            }
        }
        sf_lstsq(&rows_j, &rhs)
    };
    for _ in 0..30 {
        let xn = solve_lin(&u)?;
        let p = cvs_of(&xn);
        feet(&p, &mut u);
        let done = xn
            .iter()
            .zip(&x)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max)
            < 1e-13;
        x = xn;
        if done {
            break;
        }
    }
    let mut flat = false;
    if sag(&x) > 0.0 {
        // The span cannot hold the arc's plateau: it overshoots and the
        // curvature dips in the middle. Hold the middle flat instead
        // (Gauss-Newton with the sag residual weighted in).
        flat = true;
        let resid = |x: &[f64], u: &[f64]| -> Vec<f64> {
            let p = cvs_of(x);
            let mut r = Vec::with_capacity(2 * u.len() + 1);
            for (i, &uu) in u.iter().enumerate() {
                let b = sf_bern(degree, uu);
                let mut s = [0.0, 0.0];
                for (w, c) in b.iter().zip(&p) {
                    s[0] += w * c[0];
                    s[1] += w * c[1];
                }
                r.push(s[0] - q[i][0]);
                r.push(s[1] - q[i][1]);
            }
            r.push(sag(x));
            r
        };
        for _ in 0..60 {
            let r0 = resid(&x, &u);
            let mut cols: Vec<Vec<f64>> = Vec::with_capacity(nsp);
            for j in 0..nsp {
                let mut xe = x.clone();
                xe[j] += 1e-7;
                let rj = resid(&xe, &u);
                cols.push(rj.iter().zip(&r0).map(|(a, b)| (a - b) / 1e-7).collect());
            }
            let rows_j: Vec<Vec<f64>> = (0..r0.len())
                .map(|i| cols.iter().map(|c| c[i]).collect())
                .collect();
            let neg: Vec<f64> = r0.iter().map(|v| -v).collect();
            let Some(dx) = sf_lstsq(&rows_j, &neg) else {
                break;
            };
            for (v, d) in x.iter_mut().zip(&dx) {
                *v += d;
            }
            let p = cvs_of(&x);
            feet(&p, &mut u);
            if dx.iter().map(|v| v.abs()).fold(0.0f64, f64::max) < 1e-12 {
                break;
            }
        }
    }
    let p = cvs_of(&x);
    let rows = sf_deriv_rows(&p);
    let mut kmax = 0.0f64;
    let mut monotone = true;
    let mut prev = f64::NEG_INFINITY;
    for i in 0..=600 {
        let uu = 0.5 * i as f64 / 600.0;
        let k = sf_curvature2(&rows, uu).abs();
        kmax = kmax.max(k);
        if k < prev - 1e-6 * kmax.max(1e-12) {
            monotone = false;
        }
        prev = k;
    }
    let g = kmax.max(sf_curvature2(&rows, 0.5).abs());
    let err = u
        .iter()
        .zip(&q)
        .map(|(&uu, qi)| {
            let d = sf_eval_rows(&rows, uu, 0)[0];
            ((d[0] - qi[0]).powi(2) + (d[1] - qi[1]).powi(2)).sqrt()
        })
        .fold(0.0f64, f64::max)
        * li;
    Some(SoftShape {
        degree,
        cont,
        ok: x.iter().all(|v| *v > 0.0) && x.iter().sum::<f64>() < 1.0,
        spacing: x,
        g,
        err,
        monotone,
        flat,
    })
}

/// The setback L (contact to tangent-line corner) for a minimum radius `radius`.
pub fn soft_setback(radius: f64, phi: f64, smoothing: f64, cont: usize) -> Option<f64> {
    if !radius.is_finite() || radius < 0.0 {
        return None;
    }
    Some(soft_shape(phi, smoothing, cont)?.g * radius)
}

/// The rolling-ball radius whose contact points are the soft section's:
/// L / tan(phi / 2).
pub fn soft_ball_radius(radius: f64, phi: f64, smoothing: f64, cont: usize) -> Option<f64> {
    let l = soft_setback(radius, phi, smoothing, cont)?;
    let half = (0.5 * phi).max(1e-9);
    let t = half.tan();
    t.is_finite().then_some(l / t)
}

/// Planar CVs of the solved soft span at setback `l` (contact at the origin,
/// tangent lines meeting at (l, 0)). Exposed so callers/tests can rebuild the
/// section a [`SoftShape`] solved.
pub fn soft_planar_cvs(spacing: &[f64], phi: f64, l: f64) -> Vec<[f64; 2]> {
    sf_planar_cvs(spacing, phi, l)
}

/// 3D CVs (degree + 1) of a soft section from contact `pa` to `pb`.
///
/// `t*`: unit tangent at the contact pointing across toward the other rail,
/// `n*`: unit face normal turned toward the fillet's centre, `k*`: the face's
/// normal curvature in direction `t*`, positive when it bends toward `n*`,
/// `k3`: its rate (G3 only). `l`: contact to the tangent-line corner (the
/// same on both sides: symmetric section). `degree` must be `2 * spacing.len() + 1`.
#[allow(clippy::too_many_arguments)]
pub fn soft_section_cvs(
    pa: [f64; 3],
    ta: [f64; 3],
    na: [f64; 3],
    ka: f64,
    pb: [f64; 3],
    tb: [f64; 3],
    nb: [f64; 3],
    kb: f64,
    l: f64,
    spacing: &[f64],
    degree: usize,
    ka3: f64,
    kb3: f64,
) -> Result<Vec<[f64; 3]>, i32> {
    let finite = |v: [f64; 3]| v.iter().all(|x| x.is_finite());
    if !finite(pa)
        || !finite(ta)
        || !finite(na)
        || !finite(pb)
        || !finite(tb)
        || !finite(nb)
        || ![ka, kb, l, ka3, kb3].iter().all(|x| x.is_finite())
        || spacing.iter().any(|x| !x.is_finite())
    {
        return Err(FIL_ERR_INPUT);
    }
    let c = spacing.len();
    if c == 0 || degree != 2 * c + 1 {
        return Err(FIL_ERR_INPUT);
    }
    let m = degree as f64;
    let side = |p: [f64; 3], t: [f64; 3], n: [f64; 3], k: f64, k3: f64| -> Vec<[f64; 3]> {
        let mut d = vec![0.0];
        let mut acc = 0.0;
        for &s in spacing {
            acc += s * l;
            d.push(acc);
        }
        let mut cv: Vec<[f64; 3]> = (0..=c)
            .map(|j| [p[0] + d[j] * t[0], p[1] + d[j] * t[1], p[2] + d[j] * t[2]])
            .collect();
        let a = d[1];
        if c >= 2 {
            // G2: C''(0) . n = m (m - 1) h2 = kappa (m a)^2.
            let h2 = k * m * a * a / (m - 1.0);
            for i in 0..3 {
                cv[2][i] += h2 * n[i];
            }
            if c >= 3 {
                // G3: with v = m a and tau = m (m - 1) (b - a): see the
                // tangency identity in the module notes.
                let b = d[2] - d[1];
                let v = m * a;
                let tau = m * (m - 1.0) * (b - a);
                let h3 =
                    3.0 * h2 + (v.powi(3) * k3 + 3.0 * k * v * tau) / (m * (m - 1.0) * (m - 2.0));
                for i in 0..3 {
                    cv[3][i] += h3 * n[i];
                }
            }
        }
        cv
    };
    let mut out = side(pa, ta, na, ka, ka3);
    let mut other = side(pb, tb, nb, kb, kb3);
    other.reverse();
    out.append(&mut other);
    Ok(out)
}

/// Smallest radius of curvature of a 3D Bezier section: sampled, then refined
/// by golden section around the sharpest sample. Infinity when the section
/// has fewer than 3 CVs or no curvature anywhere.
pub fn section_peak_radius(cvs: &[[f64; 3]]) -> f64 {
    let m = cvs.len().saturating_sub(1);
    if m < 2 {
        return f64::INFINITY;
    }
    let d1rows: Vec<[f64; 3]> = cvs
        .windows(2)
        .map(|w| {
            let f = m as f64;
            [
                f * (w[1][0] - w[0][0]),
                f * (w[1][1] - w[0][1]),
                f * (w[1][2] - w[0][2]),
            ]
        })
        .collect();
    let d2rows: Vec<[f64; 3]> = d1rows
        .windows(2)
        .map(|w| {
            let f = (m - 1) as f64;
            [
                f * (w[1][0] - w[0][0]),
                f * (w[1][1] - w[0][1]),
                f * (w[1][2] - w[0][2]),
            ]
        })
        .collect();
    let eval = |rows: &[[f64; 3]], deg: usize, u: f64| -> [f64; 3] {
        let b = sf_bern(deg, u);
        let mut s = [0.0; 3];
        for (w, c) in b.iter().zip(rows) {
            for i in 0..3 {
                s[i] += w * c[i];
            }
        }
        s
    };
    let curv = |u: f64| -> f64 {
        let d1 = eval(&d1rows, m - 1, u);
        let d2 = eval(&d2rows, m - 2, u);
        let cx = cross(d1, d2);
        let sp = norm(d1);
        if sp <= 0.0 {
            0.0
        } else {
            norm(cx) / sp.powi(3)
        }
    };
    let n = 161usize;
    let mut best = (0usize, 0.0f64);
    for i in 0..n {
        let k = curv(i as f64 / (n - 1) as f64);
        if k > best.1 {
            best = (i, k);
        }
    }
    let (mut lo, mut hi) = (
        ((best.0.saturating_sub(1)) as f64 / (n - 1) as f64),
        (((best.0 + 1).min(n - 1)) as f64 / (n - 1) as f64),
    );
    let gr = 0.5 * (5.0f64.sqrt() - 1.0);
    let (mut a, mut b) = (hi - gr * (hi - lo), lo + gr * (hi - lo));
    let (mut ka, mut kb) = (curv(a), curv(b));
    for _ in 0..40 {
        if ka > kb {
            hi = b;
            b = a;
            kb = ka;
            a = hi - gr * (hi - lo);
            ka = curv(a);
        } else {
            lo = a;
            a = b;
            ka = kb;
            b = lo + gr * (hi - lo);
            kb = curv(b);
        }
    }
    let kmax = best.1.max(ka).max(kb);
    if kmax > 0.0 {
        1.0 / kmax
    } else {
        f64::INFINITY
    }
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(pi: [f64; 3], ni: [f64; 3], pj: [f64; 3], nj: [f64; 3]) -> PairSample {
        PairSample {
            p_i: pi,
            n_i: ni,
            p_j: pj,
            n_j: nj,
        }
    }

    fn pair(i: usize, j: usize, kind: u32, ends: [[f64; 3]; 2]) -> PairInput {
        PairInput {
            i,
            j,
            kind,
            ends,
            first_sample: 0,
            sample_count: 1,
        }
    }

    #[test]
    fn options_accept_defaults_and_normalize_ignored_distances() {
        let normalized = normalize_options(FilletOptions::default()).expect("defaults are valid");
        assert_eq!(normalized.radius, 1.0);
        assert_eq!(normalized.continuity, CONTINUITY_G1);
        assert_eq!(normalized.sharpness, None);
        assert!(!normalized.sharpness_clamped);
        assert_eq!(normalized.trim, TRIM_KEEP_INPUT);
        // A distance on a kind that ignores it is normalized away.
        let normalized = normalize_options(FilletOptions {
            start: EndCondition {
                kind: END_NATURAL,
                distance: 5.0,
            },
            ..FilletOptions::default()
        })
        .expect("natural with a stale distance is still valid");
        assert_eq!(normalized.start.distance, 0.0);
    }

    #[test]
    fn options_refuse_bad_values_by_name() {
        let base = FilletOptions::default();
        assert_eq!(
            normalize_options(FilletOptions {
                radius: 0.0,
                ..base
            }),
            Err(FIL_ERR_RADIUS)
        );
        assert_eq!(
            normalize_options(FilletOptions {
                radius: f64::NAN,
                ..base
            }),
            Err(FIL_ERR_RADIUS)
        );
        assert_eq!(
            normalize_options(FilletOptions {
                continuity: 0,
                ..base
            }),
            Err(FIL_ERR_CONTINUITY)
        );
        assert_eq!(
            normalize_options(FilletOptions {
                sharpness: Some(f64::INFINITY),
                ..base
            }),
            Err(FIL_ERR_SHARPNESS)
        );
        assert_eq!(
            normalize_options(FilletOptions { output: 7, ..base }),
            Err(FIL_ERR_OUTPUT)
        );
        assert_eq!(
            normalize_options(FilletOptions { trim: 9, ..base }),
            Err(FIL_ERR_TRIM)
        );
        assert_eq!(
            normalize_options(FilletOptions {
                angle_tolerance_deg: 120.0,
                ..base
            }),
            Err(FIL_ERR_TOLERANCE)
        );
        assert_eq!(
            normalize_options(FilletOptions {
                gap_tolerance: -1.0,
                ..base
            }),
            Err(FIL_ERR_TOLERANCE)
        );
        assert_eq!(
            normalize_options(FilletOptions {
                start: EndCondition {
                    kind: 9,
                    distance: 0.0
                },
                ..base
            }),
            Err(FIL_ERR_END)
        );
    }

    #[test]
    fn options_clamp_the_sharpness_into_its_open_range() {
        let base = FilletOptions::default();
        let low = normalize_options(FilletOptions {
            sharpness: Some(-3.0),
            ..base
        })
        .expect("a finite sharpness is clamped");
        assert_eq!(low.sharpness, Some(MIN_SHARPNESS));
        assert!(low.sharpness_clamped);
        let high = normalize_options(FilletOptions {
            sharpness: Some(4.0),
            ..base
        })
        .expect("a finite sharpness is clamped");
        assert_eq!(high.sharpness, Some(MAX_SHARPNESS));
        let inside = normalize_options(FilletOptions {
            sharpness: Some(0.5),
            ..base
        })
        .expect("0.5 is valid");
        assert_eq!(inside.sharpness, Some(0.5));
        assert!(!inside.sharpness_clamped);
    }

    #[test]
    fn pair_measurement_reports_gap_and_angle() {
        let samples = [
            sample(
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
            ),
            sample(
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.1, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ),
        ];
        let measured = measure_pair(&samples, 1.0, 0.01, false).expect("valid samples");
        assert!((measured.max_gap - 0.1).abs() < 1e-12);
        assert!((measured.max_angle_deg - 90.0).abs() < 1e-9);
        assert_eq!(measured.status, PAIR_ANGLE | PAIR_GAP);
        // A cross-side pair is expected to meet at an angle: only the gap fails.
        let measured = measure_pair(&samples, 1.0, 0.01, true).expect("valid samples");
        assert_eq!(measured.status, PAIR_GAP);
        // Tangent cross-side surfaces have no corner to fillet.
        let tangent = [sample(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        )];
        let measured = measure_pair(&tangent, 1.0, 0.01, true).expect("valid samples");
        assert_eq!(measured.status, PAIR_TANGENT);
        // Opposite normal orientation is still one tangent plane: a same-side
        // pair with 180 degree normals is G1, not a tangent break.
        let opposing = [sample(
            [0.0; 3],
            [0.0, 0.0, 1.0],
            [0.0; 3],
            [0.0, 0.0, -1.0],
        )];
        let measured = measure_pair(&opposing, 1.0, 0.01, false).expect("valid samples");
        assert_eq!(measured.status, 0);
        assert!((measured.max_angle_deg - 180.0).abs() < 1e-9);
    }

    #[test]
    fn pair_measurement_refuses_malformed_samples() {
        assert_eq!(measure_pair(&[], 1.0, 0.0, false), Err(FIL_ERR_INPUT));
        let zero_normal = [sample([0.0; 3], [0.0; 3], [0.0; 3], [0.0, 0.0, 1.0])];
        assert_eq!(
            measure_pair(&zero_normal, 1.0, 0.0, false),
            Err(FIL_ERR_INPUT)
        );
        let nan = [sample(
            [f64::NAN, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0; 3],
            [0.0, 0.0, 1.0],
        )];
        assert_eq!(measure_pair(&nan, 1.0, 0.0, false), Err(FIL_ERR_INPUT));
    }

    /// A two-surface chain: A0-A1 adjacent at G1, both fillet-linked to B0.
    fn simple_pairs() -> (usize, usize, Vec<u64>, Vec<PairInput>, Vec<PairSample>) {
        let ids = vec![10, 11, 20];
        let mut pairs = vec![
            pair(0, 1, 0, [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]]),
            pair(0, 2, 1, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]),
            pair(1, 2, 1, [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0]]),
        ];
        for (index, pair) in pairs.iter_mut().enumerate() {
            pair.first_sample = index;
        }
        let samples = vec![
            sample([0.0; 3], [0.0, 0.0, 1.0], [0.0; 3], [0.0, 0.0, 1.0]),
            sample([0.0; 3], [0.0, 0.0, 1.0], [0.0; 3], [0.0, 1.0, 0.0]),
            sample(
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ),
        ];
        (2, 1, ids, pairs, samples)
    }

    #[test]
    fn a_connected_two_set_selection_is_valid_and_ordered() {
        let (a, b, ids, pairs, samples) = simple_pairs();
        let (reports, components, g1_components, summary) =
            validate_chain(a, b, &ids, &pairs, &samples, 1.0, 1e-6).expect("valid input");
        assert_eq!(summary.code, 0, "summary: {summary:?}");
        assert_eq!(summary.a_components, 1);
        assert_eq!(summary.b_components, 1);
        assert_eq!(summary.chain_components, 1);
        assert_eq!(summary.chain_length, 2);
        assert!(!summary.closed_chain);
        assert_eq!(components.len(), 3);
        // Every surface is connected across the G1-and-gap-accepted pairs.
        assert_eq!(g1_components.len(), 3);
        assert_eq!(reports[0].g1_component, g1_components[0]);
        assert_eq!(reports[0].g1_component, g1_components[1]);
        assert_eq!(reports[1].chain_position, 0);
        assert_eq!(reports[2].chain_position, 1);
        assert_eq!(reports[1].chain_component, reports[2].chain_component);
        assert_eq!(reports[0].chain_position, -1);
    }

    #[test]
    fn a_gap_beyond_tolerance_is_reported_with_the_pair() {
        let (a, b, ids, mut pairs, mut samples) = simple_pairs();
        pairs[1].first_sample = 1;
        samples[1].p_j = [0.5, 0.0, 0.0];
        let (_, _, _, summary) =
            validate_chain(a, b, &ids, &pairs, &samples, 1.0, 0.01).expect("valid input");
        assert_eq!(summary.code & CODE_GAP, CODE_GAP);
        assert_eq!(summary.gap_failures, 1);
        assert_eq!(summary.worst_gap_pair, 1);
        assert!((summary.worst_gap - 0.5).abs() < 1e-12);
    }

    #[test]
    fn an_overlapping_id_on_both_sides_is_refused() {
        let (a, b, mut ids, pairs, samples) = simple_pairs();
        ids[2] = ids[0];
        let (_, _, _, summary) =
            validate_chain(a, b, &ids, &pairs, &samples, 1.0, 0.01).expect("valid input");
        assert_eq!(summary.code & CODE_OVERLAP, CODE_OVERLAP);
        assert_eq!(summary.overlaps, 1);
    }

    #[test]
    fn a_tangent_break_stops_chain_propagation() {
        let (a, b, ids, pairs, mut samples) = simple_pairs();
        samples[0].n_j = [0.0, 1.0, 0.0]; // 90 degrees across A0-A1
        let (reports, _, _, summary) =
            validate_chain(a, b, &ids, &pairs, &samples, 1.0, 1e-6).expect("valid input");
        assert_eq!(summary.angle_failures, 1);
        // reports[0] is the A0-A1 pair (its i is A0); reports[2] is A1-B0, so
        // it carries A1's G1 component. A 90 degree tangent break leaves them
        // in different components, so a chain pick from A0 stops before A1.
        assert_ne!(reports[0].g1_component, reports[2].g1_component);
        // Control: without the break they are one component.
        let clean = simple_pairs();
        let (reports, _, _, _) =
            validate_chain(clean.0, clean.1, &clean.2, &clean.3, &clean.4, 1.0, 1e-6)
                .expect("valid input");
        assert_eq!(reports[0].g1_component, reports[2].g1_component);
    }

    #[test]
    fn a_closed_chain_is_detected() {
        // Four fillet segments around a ring of four junctions.
        let ids = vec![1, 2];
        let ends = [
            [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
            [[1.0, 1.0, 0.0], [0.0, 1.0, 0.0]],
            [[0.0, 1.0, 0.0], [0.0, 0.0, 0.0]],
        ];
        let pairs: Vec<PairInput> = ends
            .iter()
            .map(|pair_ends| pair(0, 1, 1, *pair_ends))
            .collect();
        let samples = vec![sample([0.0; 3], [0.0, 0.0, 1.0], [0.0; 3], [0.0, 1.0, 0.0])];
        let (_, _, _, summary) =
            validate_chain(1, 1, &ids, &pairs, &samples, 1.0, 1e-6).expect("valid input");
        assert!(summary.closed_chain);
        assert_eq!(summary.chain_length, 4);
        assert_eq!(summary.branches, 0);
    }

    #[test]
    fn chain_input_refusals_are_named() {
        let ids = vec![1];
        assert_eq!(
            validate_chain(1, 0, &ids, &[], &[], 1.0, 0.0).map(|_| ()),
            Err(FIL_ERR_INPUT)
        );
        let ids = vec![1, 2];
        let bad_pair = vec![pair(0, 5, 0, [[0.0; 3], [0.0; 3]])];
        let samples = vec![sample([0.0; 3], [0.0, 0.0, 1.0], [0.0; 3], [0.0, 0.0, 1.0])];
        assert_eq!(
            validate_chain(1, 1, &ids, &bad_pair, &samples, 1.0, 0.0).map(|_| ()),
            Err(FIL_ERR_INPUT)
        );
        let bad_range = vec![PairInput {
            first_sample: 0,
            sample_count: 3,
            ..pair(0, 1, 0, [[0.0; 3], [0.0; 3]])
        }];
        assert_eq!(
            validate_chain(1, 1, &ids, &bad_range, &samples, 1.0, 0.0).map(|_| ()),
            Err(FIL_ERR_INPUT)
        );
    }

    #[test]
    fn continuity_of_identical_rows_is_exact() {
        let station = ContinuityStation {
            p1: [0.0, 0.0, 0.0],
            t1: [1.0, 0.0, 0.0],
            k1: [0.0, 1.0, 0.0],
            p2: [0.0, 0.0, 0.0],
            t2: [1.0, 0.0, 0.0],
            k2: [0.0, 1.0, 0.0],
        };
        let report = measure_continuity(&[station], 1e-9, 1e-9).expect("valid");
        assert_eq!(report.max_gap, 0.0);
        assert_eq!(report.max_angle_rad, 0.0);
        assert_eq!(report.max_curvature_difference, 0.0);
        assert!(report.g1_pass && report.g2_pass);
    }

    #[test]
    fn continuity_measures_angle_and_curvature() {
        let station = ContinuityStation {
            p1: [0.0, 0.0, 0.0],
            t1: [1.0, 0.0, 0.0],
            k1: [0.0, 1.0, 0.0],
            p2: [0.0, 0.0, 0.0],
            // Opposite parameter direction is the same tangent line.
            t2: [-1.0, 0.0, 0.0],
            k2: [0.0, 3.0, 0.0],
        };
        let report = measure_continuity(&[station], 1e-9, 1e-9).expect("valid");
        assert!(
            report.max_angle_rad < 1e-12,
            "a reversed tangent is still G1"
        );
        assert!((report.max_curvature_difference - 2.0).abs() < 1e-12);
        assert!(report.g1_pass);
        assert!(!report.g2_pass);
        // A real tangent break is measured, not rounded away.
        let broken = ContinuityStation {
            t2: [0.0, 1.0, 0.0],
            ..station
        };
        let report = measure_continuity(&[broken], 1e-9, 1e-9).expect("valid");
        assert!((report.max_angle_rad - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
        assert!(!report.g1_pass && !report.g2_pass);
    }

    #[test]
    fn continuity_refuses_degenerate_input() {
        assert_eq!(measure_continuity(&[], 1e-9, 1e-9), Err(FIL_ERR_INPUT));
        let zero_tangent = ContinuityStation {
            p1: [0.0; 3],
            t1: [0.0; 3],
            k1: [0.0; 3],
            p2: [0.0; 3],
            t2: [1.0, 0.0, 0.0],
            k2: [0.0; 3],
        };
        assert_eq!(
            measure_continuity(&[zero_tangent], 1e-9, 1e-9),
            Err(FIL_ERR_INPUT)
        );
    }

    #[test]
    fn circular_section_has_the_classic_weight() {
        // A right-angle corner: half angle 45 degrees, circular weight cos 45.
        let section = conic_section([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0], None)
            .expect("valid corner");
        assert_eq!(section.kind, SECTION_CIRCULAR);
        assert!((section.weight - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        assert!((section.sharpness - section.weight / (1.0 + section.weight)).abs() < 1e-12);
        // The section runs from contact to contact.
        let start = section.point(0.0);
        let end = section.point(1.0);
        for axis in 0..3 {
            assert!((start[axis] - section.p0[axis]).abs() < 1e-12);
            assert!((end[axis] - section.p2[axis]).abs() < 1e-12);
        }
        // A circular arc is tangent to both contact directions.
        let d0 = section.derivative(0.0);
        let d1 = section.derivative(1.0);
        assert!(d0[1] > 0.0 && d0[1].abs() > d0[0].abs());
        assert!(d1[0] > 0.0 && d1[0].abs() > d1[1].abs());
        // The midpoint of the quarter arc is at distance r from the center.
        let mid = section.point(0.5);
        assert!(mid[0] > 0.0 && mid[1] > 0.0);
    }

    #[test]
    fn conic_sharpness_selects_the_weight() {
        let section = conic_section([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0], Some(0.5))
            .expect("valid corner");
        assert_eq!(section.kind, SECTION_CONIC);
        assert!(
            (section.weight - 1.0).abs() < 1e-12,
            "rho 0.5 is a parabola"
        );
        let clamped = conic_section([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0], Some(7.0))
            .expect("clamped");
        assert!((clamped.weight - MAX_SHARPNESS / (1.0 - MAX_SHARPNESS)).abs() < 1e-12);
    }

    #[test]
    fn section_refuses_degenerate_corners() {
        assert_eq!(
            conic_section([0.0; 3], [0.0; 3], [1.0, 0.0, 0.0], None),
            Err(FIL_ERR_GEOMETRY)
        );
        // Collinear tangents: no corner, so no conic.
        assert_eq!(
            conic_section([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0], None),
            Err(FIL_ERR_GEOMETRY)
        );
        assert_eq!(
            conic_section(
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
                Some(f64::NAN)
            ),
            Err(FIL_ERR_SHARPNESS)
        );
    }

    #[test]
    fn spans_report_exact_bezier_insertions() {
        let spans =
            bezier_spans(&[0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0], 3).expect("clamped cubic");
        assert_eq!(spans.len(), 1);
        assert!(spans[0].is_bezier);
        assert_eq!(spans[0].inserts_at_start, 0);
        assert_eq!(spans[0].inserts_at_end, 0);

        let spans = bezier_spans(&[0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0], 3)
            .expect("two cubic spans");
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].inserts_at_end, 2);
        assert_eq!(spans[1].inserts_at_start, 2);
        assert!(!spans[0].is_bezier && !spans[1].is_bezier);

        // A C0 join (multiplicity degree) already needs no insertion.
        let spans =
            bezier_spans(&[0.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0, 1.0], 2).expect("two quadratics");
        assert_eq!(spans.len(), 2);
        assert!(spans.iter().all(|span| span.is_bezier));
    }

    #[test]
    fn spans_refuse_invalid_knot_vectors() {
        assert_eq!(bezier_spans(&[0.0, 1.0], 3), Err(FIL_ERR_INPUT));
        assert_eq!(bezier_spans(&[0.0, 0.0, 1.0, 1.0], 0), Err(FIL_ERR_INPUT));
        assert_eq!(
            bezier_spans(&[0.0, 0.0, 0.0, 2.0, 1.0, 1.0, 1.0], 2),
            Err(FIL_ERR_INPUT),
            "decreasing knots"
        );
        assert_eq!(
            bezier_spans(&[0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0], 2),
            Err(FIL_ERR_INPUT),
            "interior multiplicity above the degree"
        );
        assert_eq!(
            bezier_spans(&[0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0], 3),
            Ok(vec![KnotSpan {
                start: 0.0,
                end: 1.0,
                inserts_at_start: 0,
                inserts_at_end: 0,
                is_bezier: true,
            }])
        );
    }

    #[test]
    fn ends_plan_natural_extent_and_boundary() {
        let natural = plan_ends(
            EndCondition::natural(),
            EndCondition::natural(),
            false,
            10.0,
            5.0,
            5.0,
        )
        .expect("valid");
        assert!(natural.accepted());
        assert_eq!((natural.start_trim, natural.end_trim), (0.0, 0.0));

        let extent = plan_ends(
            EndCondition {
                kind: END_EXTENT,
                distance: 2.0,
            },
            EndCondition {
                kind: END_EXTENT,
                distance: -3.0,
            },
            false,
            10.0,
            5.0,
            5.0,
        )
        .expect("valid");
        assert!(extent.accepted());
        assert_eq!((extent.start_trim, extent.end_trim), (2.0, -3.0));

        // Extension past the remaining surface is refused by name.
        let too_far = plan_ends(
            EndCondition {
                kind: END_EXTENT,
                distance: 6.0,
            },
            EndCondition::natural(),
            false,
            10.0,
            5.0,
            5.0,
        )
        .expect("valid");
        assert_eq!(too_far.start_refusal, END_REFUSAL_EXTENT);

        // Cutting back more than the fillet is refused by name.
        let too_long = plan_ends(
            EndCondition {
                kind: END_EXTENT,
                distance: -10.0,
            },
            EndCondition::natural(),
            false,
            10.0,
            5.0,
            5.0,
        )
        .expect("valid");
        assert_eq!(too_long.start_refusal, END_REFUSAL_LENGTH);

        // Trim to boundary extends by the margin, or cuts back when crossed.
        let boundary = plan_ends(
            EndCondition {
                kind: END_TRIM_TO_BOUNDARY,
                distance: 0.0,
            },
            EndCondition {
                kind: END_TRIM_TO_BOUNDARY,
                distance: 0.0,
            },
            false,
            10.0,
            2.0,
            -2.0,
        )
        .expect("valid");
        assert_eq!((boundary.start_trim, boundary.end_trim), (2.0, -2.0));
        assert!(boundary.accepted());

        // Both ends together may not remove the whole fillet.
        let combined = plan_ends(
            EndCondition {
                kind: END_EXTENT,
                distance: -6.0,
            },
            EndCondition {
                kind: END_EXTENT,
                distance: -6.0,
            },
            false,
            10.0,
            10.0,
            10.0,
        )
        .expect("valid");
        assert_eq!(combined.combined_refusal, END_REFUSAL_COMBINED);
    }

    #[test]
    fn closed_chains_ignore_end_conditions() {
        let plan = plan_ends(
            EndCondition {
                kind: END_EXTENT,
                distance: 3.0,
            },
            EndCondition {
                kind: END_TRIM_TO_BOUNDARY,
                distance: 0.0,
            },
            true,
            10.0,
            0.0,
            0.0,
        )
        .expect("valid");
        assert!(plan.accepted());
        assert!(plan.closed_ignored);
        assert_eq!((plan.start_trim, plan.end_trim), (0.0, 0.0));
    }

    #[test]
    fn options_abi_round_trips_and_refuses() {
        let input = [2.0, 1.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.01];
        let mut out = [99.0f64; OPTION_OUTPUT_SLOTS];
        let code = unsafe {
            narwhal_pure_core_surface_fillet_options_v1(
                input.as_ptr(),
                input.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(code, FIL_OK);
        assert_eq!(out[0], 2.0);
        assert_eq!(out[1], 1.0);
        assert_eq!(out[2], -1.0);
        assert_eq!(out[10], 1.0);
        assert_eq!(out[11], 0.01);

        let bad = [0.0, 1.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.01];
        let mut untouched = [99.0f64; OPTION_OUTPUT_SLOTS];
        let code = unsafe {
            narwhal_pure_core_surface_fillet_options_v1(
                bad.as_ptr(),
                bad.len(),
                untouched.as_mut_ptr(),
                untouched.len(),
            )
        };
        assert_eq!(code, FIL_ERR_RADIUS);
        assert_eq!(untouched, [99.0; OPTION_OUTPUT_SLOTS]);

        let code = unsafe {
            narwhal_pure_core_surface_fillet_options_v1(
                input.as_ptr(),
                input.len(),
                out.as_mut_ptr(),
                out.len() - 1,
            )
        };
        assert_eq!(code, FIL_ERR_CAPACITY);
    }

    #[test]
    fn section_abi_writes_the_rational_quadratic() {
        let p0 = [0.0, 0.0, 0.0];
        let p1 = [0.0, 1.0, 0.0];
        let p2 = [1.0, 1.0, 0.0];
        let mut out = [0.0f64; SECTION_SLOTS];
        let code = unsafe {
            narwhal_pure_core_surface_fillet_section_v1(
                p0.as_ptr(),
                p1.as_ptr(),
                p2.as_ptr(),
                0.5,
                1,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(code, FIL_OK);
        assert_eq!(&out[..3], &p0);
        assert_eq!(&out[3..6], &p1);
        assert_eq!(&out[6..9], &p2);
        assert_eq!(out[9], 1.0);
        assert_eq!(out[10], 0.5);
        assert_eq!(out[11], f64::from(SECTION_CONIC));
    }

    #[test]
    fn spans_abi_reports_the_required_capacity() {
        let knots = [0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0];
        let mut count = 0usize;
        let code = unsafe {
            narwhal_pure_core_surface_fillet_spans_v1(
                knots.as_ptr(),
                knots.len(),
                3,
                std::ptr::null_mut(),
                0,
                &mut count,
            )
        };
        assert_eq!(code, FIL_ERR_CAPACITY);
        assert_eq!(count, 2);
        let mut out = [0.0f64; 2 * SPAN_SLOTS];
        let code = unsafe {
            narwhal_pure_core_surface_fillet_spans_v1(
                knots.as_ptr(),
                knots.len(),
                3,
                out.as_mut_ptr(),
                out.len(),
                &mut count,
            )
        };
        assert_eq!(code, FIL_OK);
        assert_eq!(count, 2);
        assert_eq!(&out[..5], &[0.0, 0.5, 0.0, 2.0, 0.0]);
        assert_eq!(&out[5..10], &[0.5, 1.0, 2.0, 0.0, 0.0]);
    }

    #[test]
    fn ends_abi_reports_refusals() {
        let mut out = [0.0f64; END_PLAN_SLOTS];
        let code = unsafe {
            narwhal_pure_core_surface_fillet_ends_v1(
                1,
                100.0,
                0,
                0.0,
                0,
                10.0,
                1.0,
                1.0,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(code, FIL_REFUSED);
        assert_eq!(out[5], f64::from(END_REFUSAL_EXTENT));
        let code = unsafe {
            narwhal_pure_core_surface_fillet_ends_v1(
                0,
                0.0,
                0,
                0.0,
                0,
                10.0,
                1.0,
                1.0,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(code, FIL_OK);
    }

    #[test]
    fn chain_abi_runs_the_full_pipeline() {
        let (a, b, ids, pairs, samples) = simple_pairs();
        let i: Vec<u32> = pairs.iter().map(|pair| pair.i as u32).collect();
        let j: Vec<u32> = pairs.iter().map(|pair| pair.j as u32).collect();
        let kind: Vec<u32> = pairs.iter().map(|pair| pair.kind).collect();
        let first: Vec<u32> = (0..pairs.len() as u32).collect();
        let count = vec![1u32; pairs.len()];
        let ends: Vec<f64> = pairs
            .iter()
            .flat_map(|pair| pair.ends.iter().flatten().copied())
            .collect();
        let flat_samples: Vec<f64> = samples
            .iter()
            .flat_map(|s| {
                [
                    s.p_i[0], s.p_i[1], s.p_i[2], s.n_i[0], s.n_i[1], s.n_i[2], s.p_j[0], s.p_j[1],
                    s.p_j[2], s.n_j[0], s.n_j[1], s.n_j[2],
                ]
            })
            .collect();
        let mut out_pairs = [0.0f64; 3 * PAIR_REPORT_SLOTS];
        let mut out_components = [0u32; 3];
        let mut out_g1_components = [0u32; 3];
        let mut out_summary = [0.0f64; CHAIN_SUMMARY_SLOTS];
        let code = unsafe {
            narwhal_pure_core_surface_fillet_chain_v1(
                a,
                b,
                ids.as_ptr(),
                i.as_ptr(),
                j.as_ptr(),
                kind.as_ptr(),
                first.as_ptr(),
                count.as_ptr(),
                ends.as_ptr(),
                flat_samples.as_ptr(),
                pairs.len(),
                1.0,
                1e-6,
                out_pairs.as_mut_ptr(),
                out_pairs.len(),
                out_components.as_mut_ptr(),
                out_components.len(),
                out_g1_components.as_mut_ptr(),
                out_g1_components.len(),
                out_summary.as_mut_ptr(),
                out_summary.len(),
            )
        };
        assert_eq!(code, FIL_OK);
        assert_eq!(out_summary[0], 0.0);
        assert_eq!(out_components, [0, 0, 0]);
        // G1 propagation is within a side: A0 and A1 share a component, B0 is its own.
        assert_eq!(out_g1_components, [0, 0, 1]);
        assert_eq!(out_pairs[PAIR_REPORT_SLOTS + 5], 0.0);
        assert_eq!(out_pairs[2 * PAIR_REPORT_SLOTS + 5], 1.0);
    }

    #[test]
    fn options_abi_refuses_non_integer_enum_slots() {
        let base = [2.0, 1.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.01];
        for (slot, expected) in [
            (1, FIL_ERR_CONTINUITY),
            (3, FIL_ERR_OUTPUT),
            (4, FIL_ERR_TRIM),
            (5, FIL_ERR_END),
            (7, FIL_ERR_END),
        ] {
            let mut input = base;
            input[slot] = 1.5;
            let mut out = [99.0f64; OPTION_OUTPUT_SLOTS];
            let code = unsafe {
                narwhal_pure_core_surface_fillet_options_v1(
                    input.as_ptr(),
                    input.len(),
                    out.as_mut_ptr(),
                    out.len(),
                )
            };
            assert_eq!(code, expected, "slot {slot}");
            assert_eq!(
                out, [99.0; OPTION_OUTPUT_SLOTS],
                "slot {slot} must not write"
            );
        }
    }

    #[test]
    fn a_branched_chain_still_orders_every_segment() {
        let ids = vec![1, 2];
        let pairs = vec![
            pair(0, 1, 1, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]),
            pair(0, 1, 1, [[1.0, 0.0, 0.0], [2.0, 0.0, 0.0]]),
            pair(0, 1, 1, [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0]]),
        ];
        let samples = vec![sample([0.0; 3], [0.0, 0.0, 1.0], [0.0; 3], [0.0, 1.0, 0.0])];
        let (_, _, _, summary) =
            validate_chain(1, 1, &ids, &pairs, &samples, 1.0, 1e-6).expect("valid input");
        assert_eq!(summary.branches, 1);
        assert_eq!(summary.chain_length, 3, "a branch must not drop segments");
        assert_eq!(summary.chain_components, 1);
        assert!(!summary.closed_chain);
    }

    #[test]
    fn conic_scale_extremes_do_not_overflow() {
        // Huge but finite tangents are normalized before the cross product.
        let section = conic_section([1e308, 0.0, 0.0], [0.0; 3], [0.0, 1e308, 0.0], None)
            .expect("scaled corner");
        assert!((section.weight - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        // Collinear at the same scale is still refused.
        assert_eq!(
            conic_section([1e308, 0.0, 0.0], [0.0; 3], [5e307, 0.0, 0.0], None),
            Err(FIL_ERR_GEOMETRY)
        );
        // An overflowing tangent length is refused as input.
        assert_eq!(
            conic_section([f64::MAX, f64::MAX, 0.0], [0.0; 3], [0.0, 1.0, 0.0], None),
            Err(FIL_ERR_INPUT)
        );
    }

    #[test]
    fn spans_refuse_a_constant_knot_vector() {
        assert_eq!(bezier_spans(&[1.0, 1.0, 1.0, 1.0], 2), Err(FIL_ERR_INPUT));
    }

    /// Barycentric coordinates of `x` in a test triangle that lies in z = 0.
    fn barycentric(x: [f64; 3], p0: [f64; 3], p1: [f64; 3], p2: [f64; 3]) -> [f64; 3] {
        let a = [p0[0] - p2[0], p0[1] - p2[1]];
        let b = [p1[0] - p2[0], p1[1] - p2[1]];
        let d = [x[0] - p2[0], x[1] - p2[1]];
        let det = a[0] * b[1] - a[1] * b[0];
        let l0 = (d[0] * b[1] - d[1] * b[0]) / det;
        let l1 = (a[0] * d[1] - a[1] * d[0]) / det;
        [l0, l1, 1.0 - l0 - l1]
    }

    #[test]
    fn conic_sections_satisfy_the_exact_rational_invariant() {
        // A point on the rational quadratic has barycentrics with
        // l1^2 = 4 w^2 l0 l2: an exact property of every conic kind.
        let corners = [
            ([0.0, 2.0, 0.0], [0.0, 0.0, 0.0], [2.0, 0.0, 0.0], None),
            ([0.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0], Some(0.5)),
            (
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, 0.0, 0.0],
                Some(0.25),
            ),
        ];
        for (p0, p1, p2, sharpness) in corners {
            let section = conic_section(p0, p1, p2, sharpness).expect("valid conic");
            let four_w2 = 4.0 * section.weight * section.weight;
            for station in 0..=100 {
                let t = f64::from(station) / 100.0;
                let lambda = barycentric(section.point(t), p0, p1, p2);
                let residual = lambda[1] * lambda[1] - four_w2 * lambda[0] * lambda[2];
                assert!(
                    residual.abs() < 1e-10,
                    "station {t}: the point left the exact conic (residual {residual})"
                );
            }
        }
    }

    #[test]
    fn the_circular_section_is_an_exact_circle_not_a_polyline() {
        let radius = 2.0;
        let section = conic_section(
            [0.0, radius, 0.0],
            [0.0, 0.0, 0.0],
            [radius, 0.0, 0.0],
            None,
        )
        .expect("a right-angle corner");
        let centre = [radius, radius, 0.0];
        let mut worst = 0.0f64;
        for station in 0..=64 {
            let t = f64::from(station) / 64.0;
            worst = worst.max((dist(section.point(t), centre) - radius).abs());
        }
        assert!(
            worst < 1e-12,
            "the section must stay on the circle (worst {worst})"
        );
        // The chord a faceted section would use is far outside that tolerance:
        // this is exactly the break the test is meant to catch.
        let chord_mid = [radius / 2.0, radius / 2.0, 0.0];
        assert!((dist(chord_mid, centre) - radius).abs() > 0.25 * radius);
    }

    #[test]
    fn the_fillet_surface_is_an_exact_ruled_cylinder_not_a_mesh() {
        let radius = 1.5;
        let length = 4.0;
        let section = conic_section(
            [0.0, radius, 0.0],
            [0.0, 0.0, 0.0],
            [radius, 0.0, 0.0],
            None,
        )
        .expect("a right-angle corner");
        let surface =
            fillet_surface(&section, [0.0, 0.0, 0.0], [0.0, 0.0, length]).expect("a straight edge");
        let axis = [radius, radius, 0.0];
        let mut worst_radius = 0.0f64;
        let mut worst_rule = 0.0f64;
        for i in 0..=48 {
            let u = f64::from(i) / 48.0;
            let base = surface.point(u, 0.0).expect("inside the patch");
            for j in 0..=8 {
                let v = f64::from(j) / 8.0;
                let point = surface.point(u, v).expect("inside the patch");
                let radial = ((point[0] - axis[0]).dpowi(2) + (point[1] - axis[1]).dpowi(2)).sqrt();
                worst_radius = worst_radius.max((radial - radius).abs());
                worst_rule = worst_rule.max(dist(point, [base[0], base[1], length * v]));
            }
        }
        assert!(
            worst_radius < 1e-12,
            "every point must lie on the exact cylinder (worst {worst_radius})"
        );
        assert!(
            worst_rule < 1e-13,
            "the ruling must be exact translation (worst {worst_rule})"
        );
        // A bilinear mesh of the same corners is far off the cylinder.
        let corner = [radius / 2.0, radius / 2.0, 0.0];
        let radial = ((corner[0] - axis[0]).dpowi(2) + (corner[1] - axis[1]).dpowi(2)).sqrt();
        assert!((radial - radius).abs() > 0.25 * radius);
        // One exact Bezier span in each direction: no approximation spans.
        let spans_u =
            bezier_spans(&FilletSurface::KNOTS_U, FilletSurface::DEGREE_U).expect("valid knots");
        let spans_v =
            bezier_spans(&FilletSurface::KNOTS_V, FilletSurface::DEGREE_V).expect("valid knots");
        assert_eq!(spans_u.len(), 1);
        assert_eq!(spans_v.len(), 1);
        assert!(spans_u[0].is_bezier && spans_v[0].is_bezier);
    }

    #[test]
    fn the_fillet_surface_refuses_a_degenerate_edge() {
        let section = conic_section([0.0, 1.0, 0.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], None)
            .expect("valid corner");
        assert_eq!(
            fillet_surface(&section, [1.0, 2.0, 3.0], [1.0, 2.0, 3.0]).map(|_| ()),
            Err(FIL_ERR_GEOMETRY)
        );
        assert_eq!(
            fillet_surface(&section, [f64::NAN, 0.0, 0.0], [0.0, 0.0, 1.0]).map(|_| ()),
            Err(FIL_ERR_INPUT)
        );
        let surface = fillet_surface(&section, [0.0; 3], [0.0, 0.0, 1.0]).expect("valid edge");
        assert_eq!(surface.point(-0.1, 0.5), None);
        assert_eq!(surface.point(0.5, f64::NAN), None);
    }

    fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
        [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
    }

    fn mul(a: [f64; 3], s: f64) -> [f64; 3] {
        [a[0] * s, a[1] * s, a[2] * s]
    }

    /// Curvature vector of any parametric section at `t`, for continuity stations.
    fn curvature_of(first: [f64; 3], second: [f64; 3]) -> [f64; 3] {
        let speed2 = dot(first, first);
        let tangential = dot(second, first) / speed2;
        [
            (second[0] - tangential * first[0]) / speed2,
            (second[1] - tangential * first[1]) / speed2,
            (second[2] - tangential * first[2]) / speed2,
        ]
    }

    #[test]
    fn the_g2_section_meets_both_contacts_with_zero_curvature() {
        // Right-angle corner, contacts (0,2,0) and (2,0,0) meeting at the origin.
        let (p0, p1, p2) = ([0.0, 2.0, 0.0], [0.0; 3], [2.0, 0.0, 0.0]);
        let section = g2_section(p0, p1, p2).expect("a right-angle corner");
        // Endpoints are the contacts, exactly.
        assert_eq!(section.point(0.0), p0);
        assert_eq!(section.point(1.0), p2);
        // End tangents run along the contact segments toward the corner (G1).
        for (t, toward) in [(0.0, sub(p1, p0)), (1.0, sub(p1, p2))] {
            let tangent = section.derivative(t);
            // The tangent line runs along the contact segment: leaving p0 it
            // heads for the corner, arriving at p2 it heads away from it.
            assert_ne!(dot(tangent, toward), 0.0, "tangent at {t} vanishes");
            assert_eq!(
                dot(tangent, toward) > 0.0,
                t == 0.0,
                "tangent {tangent:?} runs the wrong way along {toward:?} at {t}"
            );
            assert!(
                norm(cross(tangent, toward)) <= 1e-12 * norm(tangent) * norm(toward),
                "tangent at {t} is not along the contact segment"
            );
            // Zero second derivative at each end, so zero curvature (G2 vs a plane).
            assert!(
                norm(section.second_derivative(t)) < 1e-12,
                "second derivative at {t} must vanish: {:?}",
                section.second_derivative(t)
            );
            assert!(norm(section.curvature(t)) < 1e-12);
        }
        // The analytic derivatives agree with the section itself (central differences):
        // a wrong Bernstein coefficient fails here, not silently in the kernel.
        for station in 1..10 {
            let t = station as f64 / 10.0;
            let h = 1e-6;
            let numeric_first = mul(
                sub(section.point(t + h), section.point(t - h)),
                1.0 / (2.0 * h),
            );
            let analytic_first = section.derivative(t);
            for axis in 0..3 {
                assert!(
                    (numeric_first[axis] - analytic_first[axis]).abs() < 1e-4,
                    "derivative at {t}: {analytic_first:?} vs {numeric_first:?}"
                );
            }
            let numeric_second = mul(
                sub(
                    add(section.point(t + h), section.point(t - h)),
                    mul(section.point(t), 2.0),
                ),
                1.0 / (h * h),
            );
            let analytic_second = section.second_derivative(t);
            for axis in 0..3 {
                assert!(
                    (numeric_second[axis] - analytic_second[axis]).abs() < 1e-2,
                    "second derivative at {t}: {analytic_second:?} vs {numeric_second:?}"
                );
            }
        }
    }

    #[test]
    fn the_g2_section_measures_g2_against_planes_and_the_arc_does_not() {
        let (p0, p1, p2) = ([0.0, 2.0, 0.0], [0.0; 3], [2.0, 0.0, 0.0]);
        let section = g2_section(p0, p1, p2).expect("a right-angle corner");
        // Stations: section end vs the neighbouring plane (tangent along the
        // in-plane direction away from the corner, curvature zero).
        let station = |t: f64, plane_tangent: [f64; 3]| ContinuityStation {
            p1: section.point(t),
            t1: section.derivative(t),
            k1: section.curvature(t),
            p2: section.point(t),
            t2: plane_tangent,
            k2: [0.0; 3],
        };
        let report = measure_continuity(
            &[
                station(0.0, [0.0, -1.0, 0.0]),
                station(1.0, [-1.0, 0.0, 0.0]),
            ],
            1e-9,
            1e-9,
        )
        .expect("valid stations");
        assert!(report.g1_pass && report.g2_pass, "measured: {report:?}");
        assert_eq!(report.max_gap, 0.0);
        assert!(report.max_curvature_difference < 1e-12);

        // Negative control: the circular (Arc) section has curvature 1/r at its
        // contacts, so the same measurement must NOT pass G2 against a plane.
        let arc = conic_section(p0, p1, p2, None).expect("valid corner");
        let h = 1e-5;
        for t in [0.0, 1.0] {
            let first = arc.derivative(t);
            // One-sided second difference at the ends (no point outside [0, 1]).
            let second = if t == 0.0 {
                mul(
                    sub(
                        add(arc.point(2.0 * h), arc.point(0.0)),
                        mul(arc.point(h), 2.0),
                    ),
                    1.0 / h.dpowi(2),
                )
            } else {
                mul(
                    sub(
                        add(arc.point(1.0), arc.point(1.0 - 2.0 * h)),
                        mul(arc.point(1.0 - h), 2.0),
                    ),
                    1.0 / h.dpowi(2),
                )
            };
            let curvature = norm(curvature_of(first, second));
            assert!(
                (curvature - 0.5).abs() < 0.05,
                "arc curvature at {t} should be 1/r=0.5, measured {curvature}"
            );
        }
    }

    #[test]
    fn the_g2_section_stays_inside_the_corner_wedge() {
        // 60-degree corner: contacts at distance 2 from the origin along two rays.
        let (c, s) = (0.5f64, 3f64.sqrt() / 2.0);
        let (p0, p1, p2) = ([2.0, 0.0, 0.0], [0.0; 3], [2.0 * c, 2.0 * s, 0.0]);
        let section = g2_section(p0, p1, p2).expect("a 60-degree corner");
        // Every control point is a convex combination on the two contact
        // segments, so every section point is in their triangle: barycentric
        // coordinates against (p0, p1, p2) are all in [0, 1].
        let (a, b) = (
            [p0[0] - p2[0], p0[1] - p2[1]],
            [p1[0] - p2[0], p1[1] - p2[1]],
        );
        let det = a[0] * b[1] - a[1] * b[0];
        for station in 0..=100 {
            let t = station as f64 / 100.0;
            let point = section.point(t);
            let d = [point[0] - p2[0], point[1] - p2[1]];
            let l0 = (d[0] * b[1] - d[1] * b[0]) / det;
            let l1 = (a[0] * d[1] - a[1] * d[0]) / det;
            assert!(
                l0 >= -1e-12 && l1 >= -1e-12 && l0 + l1 <= 1.0 + 1e-12,
                "station {t} left the corner triangle: ({l0}, {l1})"
            );
        }
    }

    #[test]
    fn the_g2_section_refuses_degenerate_corners() {
        assert_eq!(
            g2_section([0.0; 3], [0.0; 3], [1.0, 0.0, 0.0]),
            Err(FIL_ERR_GEOMETRY)
        );
        assert_eq!(
            g2_section([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]),
            Err(FIL_ERR_GEOMETRY),
            "collinear tangents: no corner, so no section"
        );
        assert_eq!(
            g2_section([f64::NAN, 0.0, 0.0], [0.0; 3], [1.0, 0.0, 0.0]),
            Err(FIL_ERR_INPUT)
        );
        // One clamped span: the full knot vector is a valid Bezier vector, and
        // the flat knots handed to the kernel are five of each end value.
        let full = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0];
        let spans = bezier_spans(&full, QuinticSection::DEGREE).expect("one clamped quintic");
        assert_eq!(spans.len(), 1);
        assert!(spans[0].is_bezier);
        assert_eq!(
            QuinticSection::FLAT_KNOTS,
            [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0]
        );
    }

    #[test]
    fn soft_shapes_hold_their_invariants() {
        // Expectations are closed-form invariants of the section
        // construction: degree and segment count by continuity, positive
        // spacings summing under the setback, finite positive g,
        // monotone curvature, and fit error under 1% of R. No recorded
        // values from any earlier solver are pinned.
        let cases: [(f64, f64, usize); 3] = [(90.0, 0.5, 2), (60.0, 0.8, 2), (45.0, 1.0, 3)];
        for (deg, sm, cont) in cases {
            let s = soft_shape(deg.to_radians(), sm, cont).expect("a solved shape");
            assert_eq!(s.degree, if cont >= 3 { 7 } else { 5 });
            assert_eq!(s.cont, cont);
            assert_eq!(s.spacing.len(), cont);
            assert!(
                s.spacing.iter().all(|&x| x > 0.0 && x.is_finite()),
                "{deg}deg: {:?}",
                s.spacing
            );
            let sum: f64 = s.spacing.iter().sum();
            assert!(sum < 1.0, "{deg}deg: spacing sum {sum}");
            assert!(s.g.is_finite() && s.g > 0.0, "{deg}deg: g {}", s.g);
            assert!(s.ok && s.monotone, "{deg}deg: {s:?}");
            assert!(s.err < 0.01, "{deg}deg: err {}", s.err);
        }
    }

    #[test]
    fn soft_setback_gives_the_exact_peak_radius_on_planes() {
        let phi = std::f64::consts::FRAC_PI_2;
        let shape = soft_shape(phi, 0.5, 2).unwrap();
        let l = soft_setback(2.0, phi, 0.5, 2).unwrap();
        let p = soft_planar_cvs(&shape.spacing, phi, l);
        let rows = sf_deriv_rows(&p);
        let mut kmax = 0.0f64;
        for i in 0..=600 {
            kmax = kmax.max(sf_curvature2(&rows, i as f64 / 600.0).abs());
        }
        assert!(
            (kmax - 0.5).abs() < 0.005,
            "peak curvature {kmax}, want 1/R = 0.5"
        );
        // Planar faces: curvature is 0 at both contacts (G2).
        assert!(sf_curvature2(&rows, 0.0).abs() < 1e-9);
        assert!(sf_curvature2(&rows, 1.0).abs() < 1e-9);
    }

    #[test]
    fn soft_section_cvs_holds_the_faces_curvatures() {
        let phi = std::f64::consts::FRAC_PI_2;
        let shape = soft_shape(phi, 0.5, 2).unwrap();
        let l = soft_setback(2.0, phi, 0.5, 2).unwrap();
        let pa = [0.0, 0.0, 0.0];
        let ta = [1.0, 0.0, 0.0];
        let corner = [l, 0.0, 0.0];
        // The second contact is a full L from the corner along the second
        // tangent line (the span's last CV); the spacings place the CVs
        // between corner and contact, not the contact itself.
        let pb = [corner[0], l, 0.0];
        // The second face's tangent points back across the section, toward
        // the corner the two tangent lines meet at.
        let tb = [0.0, -1.0, 0.0];
        let n = [0.0, 0.0, 1.0];
        let cvs = soft_section_cvs(
            pa,
            ta,
            n,
            0.25,
            pb,
            tb,
            n,
            -0.1,
            l,
            &shape.spacing,
            5,
            0.0,
            0.0,
        )
        .unwrap();
        assert_eq!(cvs.len(), 6);
        assert_eq!(cvs[0], pa);
        assert_eq!(cvs[5], pb);
        // First CV step along the face tangent; the section bends toward the
        // face normal with the face's own normal curvature at each contact.
        let d1 = sub(cvs[1], cvs[0]);
        assert!(d1[1].abs() < 1e-12 && d1[2].abs() < 1e-12 && d1[0] > 0.0);
        let m = 5.0;
        let c2 = |a: [f64; 3], b: [f64; 3], c: [f64; 3]| -> [f64; 3] {
            [
                m * (m - 1.0) * (c[0] - 2.0 * b[0] + a[0]),
                m * (m - 1.0) * (c[1] - 2.0 * b[1] + a[1]),
                m * (m - 1.0) * (c[2] - 2.0 * b[2] + a[2]),
            ]
        };
        let d0 = [m * d1[0], m * d1[1], m * d1[2]];
        let kn_a = dot(c2(cvs[0], cvs[1], cvs[2]), n) / dot(d0, d0);
        assert!((kn_a - 0.25).abs() < 1e-9, "start curvature {kn_a}");
        let d1b = sub(cvs[5], cvs[4]);
        let d0b = [m * d1b[0], m * d1b[1], m * d1b[2]];
        let kn_b = dot(c2(cvs[5], cvs[4], cvs[3]), n) / dot(d0b, d0b);
        assert!((kn_b - (-0.1)).abs() < 1e-9, "end curvature {kn_b}");
        // With flat faces the same section's peak radius is the requested R.
        let flat = soft_section_cvs(
            pa,
            ta,
            n,
            0.0,
            pb,
            tb,
            n,
            0.0,
            l,
            &shape.spacing,
            5,
            0.0,
            0.0,
        )
        .unwrap();
        let r = section_peak_radius(&flat);
        assert!((r - 2.0).abs() < 0.02, "peak radius {r}, want 2");
    }

    #[test]
    fn soft_section_refuses_bad_input() {
        assert!(soft_shape(f64::NAN, 0.5, 2).is_none());
        assert!(soft_shape(1.0, f64::INFINITY, 2).is_none());
        assert!(soft_setback(-1.0, 1.0, 0.5, 2).is_none());
        assert_eq!(
            soft_section_cvs(
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                0.0,
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                0.0,
                1.0,
                &[0.3, 0.4],
                7,
                0.0,
                0.0
            ),
            Err(FIL_ERR_INPUT),
            "degree must match the spacing count"
        );
    }
}
