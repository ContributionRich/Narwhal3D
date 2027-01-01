//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact curve data the host feeds a session (`nc_session_feed_curve`,
//! `NC_INPUT_NURBS_CURVE`): one document object, by name, as its NURBS form (degree,
//! rational flag, knots in openNURBS form and homogeneous control points `x*w, y*w, z*w,
//! w`). A session that measures curves reads them here instead of asking the host for
//! sampled answers. OURS: the record, its bounds and the refusal names.
//!
//! Validation is complete before a family sees the curve: a malformed record is refused
//! by name ([`CurveRefusal`]) and never reaches the session.

use narwhal_pure_core::nearest::Nurbs;

/// `NC_CURVE_CLOSED`: the host reports the curve closed (start meets end).
pub const CURVE_CLOSED: u32 = 1;
/// `NC_CURVE_NOT_A_CURVE`: the named object is not a curve (no arrays).
pub const CURVE_NOT_A_CURVE: u32 = 2;
/// `NC_CURVE_NO_NURBS`: the object is a curve with no NURBS form (no arrays).
pub const CURVE_NO_NURBS: u32 = 4;
/// `NC_CURVE_MISSING`: no object has that name (no arrays). Extend refuses it by name.
pub const CURVE_MISSING: u32 = 8;
/// `NC_CURVE_KIND_POLYLINE` / `NC_CURVE_KIND_ARC`: the host's class read of the curve (a line
/// or polyline; an arc). Only a hint: Extend still reads every value from the NURBS data.
pub const CURVE_KIND_POLYLINE: u32 = 16;
pub const CURVE_KIND_ARC: u32 = 32;
/// `NC_CURVE_SEGMENT_START` / `NC_CURVE_SEGMENT_END`: the first or last segment of the
/// polycurve fed next under the same name (Extend: the end segment decides Natural).
pub const CURVE_SEGMENT_START: u32 = 64;
pub const CURVE_SEGMENT_END: u32 = 128;
/// `NC_CURVE_SINGLE_SURFACE`: with `NC_CURVE_NOT_A_CURVE`, the object is one single surface
/// (Split's Isocurve mode splits only those; polysurfaces and solids are refused by name).
pub const CURVE_SINGLE_SURFACE: u32 = 256;
/// `NC_CURVE_HOST_SPLITS_EXACT`: with `NC_CURVE_NOT_A_CURVE`, the host splits and trims this
/// polysurface or solid exactly itself, so Split (Curve mode) and Trim plan it instead of
/// refusing it. A host without an exact splitter never sets it and keeps the refusal.
pub const CURVE_HOST_SPLITS_EXACT: u32 = 512;
/// `NC_CURVE_PICKED_NEAR_END`: the curve was picked nearer its end than its start
/// (reference help, Divide: "Click the curve to start measuring from the other end").
pub const CURVE_PICKED_NEAR_END: u32 = 1024;
const KNOWN_FLAGS: u32 = CURVE_CLOSED
    | CURVE_NOT_A_CURVE
    | CURVE_NO_NURBS
    | CURVE_MISSING
    | CURVE_KIND_POLYLINE
    | CURVE_KIND_ARC
    | CURVE_SEGMENT_START
    | CURVE_SEGMENT_END
    | CURVE_SINGLE_SURFACE
    | CURVE_HOST_SPLITS_EXACT
    | CURVE_PICKED_NEAR_END;

/// Highest accepted degree (openNURBS order 32).
pub const MAX_DEGREE: u32 = 31;
/// Most control points one fed curve may carry.
pub const MAX_CURVE_CVS: usize = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveRefusal {
    EmptyName,
    UnknownFlags,
    /// `NOT_A_CURVE` / `NO_NURBS` records carry no geometry.
    UnexpectedData,
    Degree,
    RationalFlag,
    TooManyControlPoints,
    ControlPointCount,
    KnotCount,
    NonFiniteKnot,
    DecreasingKnots,
    DegenerateDomain,
    NonFiniteControlPoint,
    NonPositiveWeight,
    /// A curve marked non-rational whose weights are not all 1.
    WeightedNonRational,
}

impl CurveRefusal {
    pub const fn message(self) -> &'static str {
        match self {
            Self::EmptyName => "the curve has no name",
            Self::UnknownFlags => "unknown curve flags",
            Self::UnexpectedData => "a curve without NURBS data carries arrays",
            Self::Degree => "degree out of range",
            Self::RationalFlag => "rational flag is not 0 or 1",
            Self::TooManyControlPoints => "too many control points",
            Self::ControlPointCount => "fewer control points than the order",
            Self::KnotCount => "knot count is not control points + degree - 1",
            Self::NonFiniteKnot => "non-finite knot",
            Self::DecreasingKnots => "knots decrease",
            Self::DegenerateDomain => "degenerate domain",
            Self::NonFiniteControlPoint => "non-finite control point",
            Self::NonPositiveWeight => "non-positive weight",
            Self::WeightedNonRational => "non-rational curve with a weight other than 1",
        }
    }
}

/// One validated, owned fed curve.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveData {
    pub name: String,
    pub flags: u32,
    pub degree: usize,
    pub rational: bool,
    pub knots: Vec<f64>,
    /// Homogeneous `x*w, y*w, z*w, w` per control point.
    pub cvs: Vec<f64>,
}

impl CurveData {
    /// Validate and copy. `cvs` holds four doubles per control point.
    pub fn new(
        name: &str,
        flags: u32,
        degree: u32,
        rational: u32,
        knots: &[f64],
        cvs: &[f64],
    ) -> Result<Self, CurveRefusal> {
        if name.is_empty() {
            return Err(CurveRefusal::EmptyName);
        }
        if flags & !KNOWN_FLAGS != 0 {
            return Err(CurveRefusal::UnknownFlags);
        }
        if flags & (CURVE_NOT_A_CURVE | CURVE_NO_NURBS | CURVE_MISSING) != 0 {
            if degree != 0 || rational != 0 || !knots.is_empty() || !cvs.is_empty() {
                return Err(CurveRefusal::UnexpectedData);
            }
            return Ok(Self {
                name: name.into(),
                flags,
                degree: 0,
                rational: false,
                knots: Vec::new(),
                cvs: Vec::new(),
            });
        }
        if !(1..=MAX_DEGREE).contains(&degree) {
            return Err(CurveRefusal::Degree);
        }
        if rational > 1 {
            return Err(CurveRefusal::RationalFlag);
        }
        if !cvs.len().is_multiple_of(4) || cvs.len() / 4 > MAX_CURVE_CVS {
            return Err(CurveRefusal::TooManyControlPoints);
        }
        let count = cvs.len() / 4;
        let order = degree as usize + 1;
        if count < order {
            return Err(CurveRefusal::ControlPointCount);
        }
        if knots.len() != count + order - 2 {
            return Err(CurveRefusal::KnotCount);
        }
        if knots.iter().any(|k| !k.is_finite()) {
            return Err(CurveRefusal::NonFiniteKnot);
        }
        if knots.windows(2).any(|w| w[1] < w[0]) {
            return Err(CurveRefusal::DecreasingKnots);
        }
        if knots[count - 1] - knots[order - 2] <= 0.0 {
            return Err(CurveRefusal::DegenerateDomain);
        }
        if cvs.iter().any(|v| !v.is_finite()) {
            return Err(CurveRefusal::NonFiniteControlPoint);
        }
        if cvs.chunks_exact(4).any(|cv| cv[3] <= 0.0) {
            return Err(CurveRefusal::NonPositiveWeight);
        }
        if rational == 0 && cvs.chunks_exact(4).any(|cv| cv[3] != 1.0) {
            return Err(CurveRefusal::WeightedNonRational);
        }
        let out = Self {
            name: name.into(),
            flags,
            degree: degree as usize,
            rational: rational == 1,
            knots: knots.to_vec(),
            cvs: cvs.to_vec(),
        };
        // Every structural rule above is also pure_core's; this keeps the two in step.
        if out.nurbs().is_none() {
            return Err(CurveRefusal::KnotCount);
        }
        Ok(out)
    }

    /// The exact curve for evaluation; `None` for a record with no geometry.
    pub fn nurbs(&self) -> Option<Nurbs<'_>> {
        if self.knots.is_empty() {
            return None;
        }
        Nurbs::new(self.degree + 1, &self.knots, &self.cvs, self.rational)
    }

    pub fn is_curve(&self) -> bool {
        self.flags & (CURVE_NOT_A_CURVE | CURVE_MISSING) == 0
    }

    pub fn exists(&self) -> bool {
        self.flags & CURVE_MISSING == 0
    }

    pub fn closed(&self) -> bool {
        self.flags & CURVE_CLOSED != 0
    }

    pub fn picked_near_end(&self) -> bool {
        self.flags & CURVE_PICKED_NEAR_END != 0
    }

    /// The same curve with its direction reversed (`t -> t0 + t1 - t`), exactly.
    pub fn reversed(&self) -> Self {
        let mut out = self.clone();
        if let (Some(&a), Some(&b)) = (self.knots.first(), self.knots.last()) {
            out.knots = self.knots.iter().rev().map(|k| a + b - k).collect();
        }
        out.cvs = self.cvs.chunks_exact(4).rev().flatten().copied().collect();
        out
    }
}
