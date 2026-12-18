//! Exact NURBS curves a session hands back to the host (`nc_session_effect_curve`).
//!
//! A pending effect, or the session's live preview, may carry curves the host must build:
//! each is the exact NURBS form (validated by the same rules as fed curves,
//! `curve_input::CurveData`) plus two hints the NURBS data cannot carry:
//! * `kind` -- which class the host rebuilds (`LINE`, `ARC`, `POLYLINE` or plain `NURBS`), so a
//!   line extended by a line stays a line object and an arc stays an arc;
//! * `join` + `group` -- how the curve enters the document: `NEW` (a new object), `MERGE`
//!   (replaces the effect's source curve), or `JOINED` (one segment of a joined curve; every
//!   curve with the same `group` is one joined object, in index order).
//!
//! A `SOURCE` curve carries no data: it stands for the effect's source curve, unchanged, at that
//! place in its group (Join=Yes keeps the original segments exactly as the document has them).

use crate::curve_input::{CurveData, CurveRefusal};

/// `NC_OUT_CURVE_NURBS`: build a NURBS curve.
pub const KIND_NURBS: u32 = 0;
/// `NC_OUT_CURVE_LINE`: degree 1, two control points; build a line curve.
pub const KIND_LINE: u32 = 1;
/// `NC_OUT_CURVE_ARC`: an exact rational arc; build an arc curve.
pub const KIND_ARC: u32 = 2;
/// `NC_OUT_CURVE_POLYLINE`: degree 1, full-multiplicity knots; build a polyline curve.
pub const KIND_POLYLINE: u32 = 3;

/// `NC_OUT_JOIN_NEW`: a new object.
pub const JOIN_NEW: u32 = 0;
/// `NC_OUT_JOIN_MERGE`: replaces the source curve (one longer curve).
pub const JOIN_MERGE: u32 = 1;
/// `NC_OUT_JOIN_JOINED`: one segment of the joined curve named by `group`.
pub const JOIN_JOINED: u32 = 2;

/// `NC_OUT_CURVE_SOURCE`: no data; the effect's source curve itself.
pub const FLAG_SOURCE: u32 = 1;

/// `index` value that asks only for the count.
pub const COUNT_ONLY: u32 = u32::MAX;

/// One curve for the host to build.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputCurve {
    pub kind: u32,
    pub join: u32,
    pub group: u32,
    pub flags: u32,
    /// `None` exactly when `flags` has `FLAG_SOURCE`.
    pub data: Option<CurveData>,
}

impl OutputCurve {
    /// A curve with exact data, validated like a fed curve; a line must be two control points
    /// and a polyline degree 1, so the class hint never contradicts the geometry.
    pub fn new(
        kind: u32,
        join: u32,
        group: u32,
        degree: u32,
        rational: bool,
        knots: &[f64],
        cvs: &[f64],
    ) -> Result<Self, CurveRefusal> {
        if kind > KIND_POLYLINE || join > JOIN_JOINED {
            return Err(CurveRefusal::UnknownFlags);
        }
        let data = CurveData::new("output", 0, degree, u32::from(rational), knots, cvs)?;
        let linear = data.degree == 1 && !data.rational;
        if (kind == KIND_LINE && !(linear && data.cvs.len() == 8))
            || (kind == KIND_POLYLINE && !linear)
            || (kind == KIND_ARC && data.degree != 2)
        {
            return Err(CurveRefusal::Degree);
        }
        Ok(Self {
            kind,
            join,
            group,
            flags: 0,
            data: Some(data),
        })
    }

    /// The effect's source curve, unchanged, as one segment of joined `group`.
    pub fn source(group: u32) -> Self {
        Self {
            kind: KIND_NURBS,
            join: JOIN_JOINED,
            group,
            flags: FLAG_SOURCE,
            data: None,
        }
    }

    pub fn degree(&self) -> u32 {
        self.data.as_ref().map_or(0, |d| d.degree as u32)
    }

    pub fn rational(&self) -> bool {
        self.data.as_ref().is_some_and(|d| d.rational)
    }

    pub fn knots(&self) -> &[f64] {
        self.data.as_ref().map_or(&[], |d| &d.knots)
    }

    /// Four doubles per control point.
    pub fn cvs(&self) -> &[f64] {
        self.data.as_ref().map_or(&[], |d| &d.cvs)
    }
}
