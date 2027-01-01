//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Smart Dimension core, part 1: planar selection flattening, the dimension
//! data model and type inference.
//!
//! The host maps its picked document entities (rhino3dm / OCCT objects) to
//! [`Entity`] values. This module assigns every picked point a stable index,
//! measures a candidate dimension exactly from those points, and offers the
//! alternative interpretations the UI can cycle through. Nothing here reads or
//! writes a document: [`crate::other_commands::dimension_solve`] consumes the
//! same point indices to drive geometry locally.
//!
//! Naming split (OURS): the `Dim*` commands MEASURE (annotation objects for
//! points, curves, surfaces and solids) and never move geometry. Driving a
//! sketch value is [`crate::other_commands::sketch_constraint::Session`]
//! (`SketchConstraint`), which owns the prompt/toggle/apply flow over this
//! inference and that solver.
//!
//! Public source authority: `narwhal3d/commands.py` (prompt/option style of the
//! planar commands) and `native/command_core/src/protocol.rs` (`CPlane`). The
//! drafting command family is tracked by issues #98 and #953-#961; see
//! `docs/DIMENSION_DRIVING.md` for the unified-command design.
//!
//! OURS, not reference-application behaviour: the inference priority order and
//! the alternative lists.

use narwhal_pure_core::detmath::DetMath;

use std::fmt;

/// Maximum picked entities admitted by [`Selection::new`].
pub const MAX_ENTITIES: usize = 64;

/// Maximum flattened points admitted by [`Selection::new`].
pub const MAX_SELECTION_POINTS: usize = 256;

/// Default tolerance used by [`Selection::new`] when the host has no document
/// tolerance to pass to [`Selection::with_tolerance`]. It is an absolute length
/// in model units.
pub const DEFAULT_SELECTION_TOLERANCE: f64 = 1.0e-9;

/// A point in the active construction plane, in model units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point2 {
    /// X coordinate along the construction-plane X axis.
    pub x: f64,
    /// Y coordinate along the construction-plane Y axis.
    pub y: f64,
}

impl Point2 {
    /// Construct a point from its construction-plane coordinates.
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// True when both coordinates are finite.
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    pub(crate) fn distance(self, other: Self) -> f64 {
        (other.x - self.x).dhypot(other.y - self.y)
    }
}

/// One picked entity, in pick order.
///
/// `Circle` and `Arc` carry a radius so the host's exact value can be checked
/// against the picked points instead of silently trusting a sampled rim.
#[derive(Clone, Debug, PartialEq)]
pub enum Entity {
    /// A single picked point.
    Point(Point2),
    /// A line or straight edge with its two endpoints.
    Line {
        /// First endpoint.
        start: Point2,
        /// Second endpoint.
        end: Point2,
    },
    /// A circle: its center and exact radius.
    Circle {
        /// Circle center.
        center: Point2,
        /// Circle radius in model units.
        radius: f64,
    },
    /// An arc: its center, exact radius, and both endpoint picks.
    Arc {
        /// Arc center.
        center: Point2,
        /// Arc radius in model units.
        radius: f64,
        /// Arc start point.
        start: Point2,
        /// Arc end point.
        end: Point2,
    },
    /// A curve represented by its endpoints. Closed curves have no chord.
    Curve {
        /// Curve start point.
        start: Point2,
        /// Curve end point.
        end: Point2,
        /// Whether the curve is closed.
        closed: bool,
    },
}

impl Entity {
    fn validate(&self, tolerance: f64) -> Result<(), DimError> {
        match *self {
            Self::Point(p) => finite(p),
            Self::Line { start, end } => {
                finite(start)?;
                finite(end)?;
                non_degenerate(start, end)
            }
            Self::Circle { center, radius } => {
                finite(center)?;
                positive_radius(radius)
            }
            Self::Arc {
                center,
                radius,
                start,
                end,
            } => {
                finite(center)?;
                positive_radius(radius)?;
                finite(start)?;
                finite(end)?;
                // The exact radius is authoritative; a picked endpoint that is
                // not on the arc (within the caller's document tolerance) is a
                // host mapping error, not a dimension.
                on_radius(center, start, radius, tolerance)?;
                on_radius(center, end, radius, tolerance)
            }
            Self::Curve { start, end, .. } => {
                finite(start)?;
                finite(end)
            }
        }
    }
}

fn finite(p: Point2) -> Result<(), DimError> {
    if p.is_finite() {
        Ok(())
    } else {
        Err(DimError::NonFinitePoint)
    }
}

fn positive_radius(radius: f64) -> Result<(), DimError> {
    if radius.is_finite() && radius > 0.0 {
        Ok(())
    } else {
        Err(DimError::InvalidRadius)
    }
}

fn non_degenerate(a: Point2, b: Point2) -> Result<(), DimError> {
    if a.distance(b) > 0.0 {
        Ok(())
    } else {
        Err(DimError::DegenerateGeometry)
    }
}

fn on_radius(center: Point2, p: Point2, radius: f64, tolerance: f64) -> Result<(), DimError> {
    // `tolerance` is the document's absolute linear tolerance in model units.
    // Endpoints evaluated from a real arc can miss an exact radius by far more
    // than a machine-epsilon relative check, so that check is not used here.
    if (center.distance(p) - radius).abs() <= tolerance {
        Ok(())
    } else {
        Err(DimError::DegenerateGeometry)
    }
}

/// Entity kind recorded in a [`EntitySpan`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityKind {
    /// A single point.
    Point,
    /// A line or straight edge.
    Line,
    /// A circle.
    Circle,
    /// An arc.
    Arc,
    /// A curve.
    Curve,
}

/// Where one picked entity's points live in [`Selection::points`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntitySpan {
    /// Kind of the picked entity.
    pub kind: EntityKind,
    /// Index of the entity's first point.
    pub first: usize,
    /// Number of points the entity contributes.
    pub count: usize,
    /// Whether a curve pick was closed.
    pub closed: bool,
}

/// Picked entities flattened to an indexed point array.
#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    points: Vec<Point2>,
    spans: Vec<EntitySpan>,
}

impl Selection {
    /// Flatten picks in order with [`DEFAULT_SELECTION_TOLERANCE`].
    ///
    /// Hosts with a document tolerance should call [`Selection::with_tolerance`]
    /// so endpoints evaluated from real arcs are not refused as degenerate.
    pub fn new(entities: &[Entity]) -> Result<Self, DimError> {
        Self::with_tolerance(entities, DEFAULT_SELECTION_TOLERANCE)
    }

    /// Flatten picks in order, validating every coordinate, radius and arc
    /// endpoint within `tolerance` (an absolute length in model units) before
    /// allocating the point array.
    pub fn with_tolerance(entities: &[Entity], tolerance: f64) -> Result<Self, DimError> {
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return Err(DimError::InvalidTolerance);
        }
        if entities.is_empty() {
            return Err(DimError::EmptySelection);
        }
        if entities.len() > MAX_ENTITIES {
            return Err(DimError::TooManyEntities);
        }
        let mut points = Vec::new();
        let mut spans = Vec::with_capacity(entities.len());
        for entity in entities {
            entity.validate(tolerance)?;
            let first = points.len();
            let (kind, closed) = match *entity {
                Entity::Point(p) => {
                    points.push(p);
                    (EntityKind::Point, false)
                }
                Entity::Line { start, end } => {
                    points.push(start);
                    points.push(end);
                    (EntityKind::Line, false)
                }
                Entity::Circle { center, radius } => {
                    points.push(center);
                    points.push(Point2::new(center.x + radius, center.y));
                    (EntityKind::Circle, true)
                }
                Entity::Arc {
                    center,
                    radius,
                    start,
                    end,
                } => {
                    let _ = radius;
                    points.push(center);
                    points.push(start);
                    points.push(end);
                    (EntityKind::Arc, false)
                }
                Entity::Curve { start, end, closed } => {
                    points.push(start);
                    points.push(end);
                    (EntityKind::Curve, closed)
                }
            };
            spans.push(EntitySpan {
                kind,
                first,
                count: points.len() - first,
                closed,
            });
            if points.len() > MAX_SELECTION_POINTS {
                return Err(DimError::TooManyPoints);
            }
        }
        Ok(Self { points, spans })
    }

    /// The flattened points, indexed by the values stored in [`DimSpec::points`].
    pub fn points(&self) -> &[Point2] {
        &self.points
    }

    /// One span per pick, in pick order.
    pub fn spans(&self) -> &[EntitySpan] {
        &self.spans
    }

    /// The picked entity that owns `point`, if any.
    pub fn entity_of_point(&self, point: usize) -> Option<EntitySpan> {
        self.spans
            .iter()
            .copied()
            .find(|span| point >= span.first && point < span.first + span.count)
    }
}

/// The interpretation of a picked set: a measurable dimension or a geometric
/// constraint that a driving solve can enforce.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DimKind {
    /// True distance between two points, including a line's length.
    Distance,
    /// Chord of an open curve. Measurable, but display-only in v1: there is no
    /// exact way to move a NURBS curve from two changed endpoints, so a driving
    /// edit is degraded to Reference by the solver.
    CurveChord,
    /// Absolute X separation between two points.
    HorizontalDistance,
    /// Absolute Y separation between two points.
    VerticalDistance,
    /// Angle between two lines, in radians.
    Angle,
    /// Radius of a circle or arc.
    Radius,
    /// Diameter of a circle or arc.
    Diameter,
    /// Constraint: both points share a Y coordinate.
    Horizontal,
    /// Constraint: both points share an X coordinate.
    Vertical,
    /// Constraint: two points occupy the same location.
    Coincident,
    /// Constraint: a line is tangent to a circle.
    Tangent,
}

impl DimKind {
    /// Number of point indices the kind reads.
    pub const fn required_points(self) -> usize {
        match self {
            Self::Angle | Self::Tangent => 4,
            Self::Distance
            | Self::CurveChord
            | Self::HorizontalDistance
            | Self::VerticalDistance
            | Self::Radius
            | Self::Diameter
            | Self::Horizontal
            | Self::Vertical
            | Self::Coincident => 2,
        }
    }

    /// True for a geometric constraint rather than a measurable dimension.
    pub const fn is_constraint(self) -> bool {
        matches!(
            self,
            Self::Horizontal | Self::Vertical | Self::Coincident | Self::Tangent
        )
    }

    /// Stable user-facing name, used in command prompts and messages.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Distance => "Distance",
            Self::CurveChord => "Chord",
            Self::HorizontalDistance => "Horizontal distance",
            Self::VerticalDistance => "Vertical distance",
            Self::Angle => "Angle",
            Self::Radius => "Radius",
            Self::Diameter => "Diameter",
            Self::Horizontal => "Horizontal",
            Self::Vertical => "Vertical",
            Self::Coincident => "Coincident",
            Self::Tangent => "Tangent",
        }
    }

    /// True when [`DimSpec::value`] is an angle in radians.
    pub const fn is_angular(self) -> bool {
        matches!(self, Self::Angle)
    }
}

/// Whether a dimension drives geometry, only displays, or is kept but ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DimState {
    /// Edited geometry: the value is solved.
    Driving,
    /// Display only: the value is measured, never solved.
    Reference,
    /// Kept but ignored: no solve and no display value.
    Suspended,
}

impl DimState {
    /// True for [`DimState::Driving`].
    pub const fn is_driving(self) -> bool {
        matches!(self, Self::Driving)
    }
}

/// One dimension or constraint over indexed selection points.
#[derive(Clone, Debug, PartialEq)]
pub struct DimSpec {
    /// Interpretation of the measurement.
    pub kind: DimKind,
    /// Driving, reference or suspended.
    pub state: DimState,
    /// Indices into [`Selection::points`].
    pub points: Vec<usize>,
    /// Target in model units, or radians for an angular kind.
    pub value: f64,
}

impl DimSpec {
    /// A driving dimension with the given target.
    pub fn driving(kind: DimKind, points: Vec<usize>, value: f64) -> Self {
        Self {
            kind,
            state: DimState::Driving,
            points,
            value,
        }
    }

    /// A display-only dimension.
    pub fn reference(kind: DimKind, points: Vec<usize>, value: f64) -> Self {
        Self {
            kind,
            state: DimState::Reference,
            points,
            value,
        }
    }

    /// A kept but ignored dimension.
    pub fn suspended(kind: DimKind, points: Vec<usize>, value: f64) -> Self {
        Self {
            kind,
            state: DimState::Suspended,
            points,
            value,
        }
    }

    /// Return this dimension in another state.
    pub fn with_state(mut self, state: DimState) -> Self {
        self.state = state;
        self
    }
}

/// Reasons a selection or dimension cannot be interpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DimError {
    /// Nothing was picked.
    EmptySelection,
    /// More picks than [`MAX_ENTITIES`].
    TooManyEntities,
    /// More flattened points than [`MAX_SELECTION_POINTS`].
    TooManyPoints,
    /// A coordinate was NaN or infinite.
    NonFinitePoint,
    /// A radius was not finite and positive.
    InvalidRadius,
    /// A tolerance was not finite and positive.
    InvalidTolerance,
    /// Two coincident endpoints, or an arc endpoint off its radius.
    DegenerateGeometry,
    /// The picked combination has no dimension in this version.
    UnsupportedSelection,
    /// A dimension's point count does not match its kind.
    WrongPointCount {
        /// Kind that was checked.
        kind: DimKind,
        /// Required count.
        expected: usize,
        /// Supplied count.
        got: usize,
    },
    /// A point index is outside the point array.
    IndexOutOfRange,
    /// A target value was NaN or infinite.
    NonFiniteValue,
    /// More constraints than the solver admits.
    TooManyConstraints,
    /// A solver setting was invalid.
    InvalidSettings,
}

impl fmt::Display for DimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySelection => write!(f, "nothing is selected"),
            Self::TooManyEntities => write!(f, "too many entities selected"),
            Self::TooManyPoints => write!(f, "too many points selected"),
            Self::NonFinitePoint => write!(f, "a picked point is not finite"),
            Self::InvalidRadius => write!(f, "a radius is not finite and positive"),
            Self::InvalidTolerance => write!(f, "a tolerance is not finite and positive"),
            Self::DegenerateGeometry => write!(f, "the picked geometry is degenerate"),
            Self::UnsupportedSelection => write!(f, "this selection has no dimension"),
            Self::WrongPointCount {
                kind,
                expected,
                got,
            } => write!(f, "{} needs {expected} points, got {got}", kind.name()),
            Self::IndexOutOfRange => write!(f, "a point index is out of range"),
            Self::NonFiniteValue => write!(f, "a dimension value is not finite"),
            Self::TooManyConstraints => write!(f, "too many dimensions in one solve"),
            Self::InvalidSettings => write!(f, "the solver settings are invalid"),
        }
    }
}

impl std::error::Error for DimError {}

/// One interpretation offered for a selection.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    /// Interpretation.
    pub kind: DimKind,
    /// Short UI label ("Length", "Radius", "Angle", ...).
    pub label: &'static str,
    /// Point indices the interpretation reads.
    pub points: Vec<usize>,
    /// Exact measured value right now.
    pub value: f64,
}

/// The primary interpretation and the alternatives a quick toggle cycles.
#[derive(Clone, Debug, PartialEq)]
pub struct Inference {
    /// What Dimension does if the user accepts immediately.
    pub primary: Candidate,
    /// Other interpretations, in toggle order.
    pub alternatives: Vec<Candidate>,
}

impl Inference {
    /// Candidate at `index`, where 0 is the primary and 1.. are alternatives.
    pub fn candidate(&self, index: usize) -> Option<&Candidate> {
        match index {
            0 => Some(&self.primary),
            n => self.alternatives.get(n - 1),
        }
    }

    /// Next candidate index, wrapping: the quick toggle.
    pub fn next_index(&self, index: usize) -> usize {
        if index + 1 < 1 + self.alternatives.len() {
            index + 1
        } else {
            0
        }
    }
}

/// Measure a dimension exactly from indexed points.
///
/// Lengths are in model units, angles in radians. Constraint kinds measure
/// their current violation (zero when satisfied).
pub fn measure(kind: DimKind, points: &[Point2], refs: &[usize]) -> Result<f64, DimError> {
    if refs.len() != kind.required_points() {
        return Err(DimError::WrongPointCount {
            kind,
            expected: kind.required_points(),
            got: refs.len(),
        });
    }
    let mut p = [Point2::new(0.0, 0.0); 4];
    for (slot, &index) in refs.iter().enumerate() {
        let point = points.get(index).ok_or(DimError::IndexOutOfRange)?;
        if !point.is_finite() {
            return Err(DimError::NonFinitePoint);
        }
        if let Some(target) = p.get_mut(slot) {
            *target = *point;
        }
    }
    match kind {
        DimKind::Distance | DimKind::CurveChord => Ok(p[0].distance(p[1])),
        DimKind::HorizontalDistance => Ok((p[1].x - p[0].x).abs()),
        DimKind::VerticalDistance => Ok((p[1].y - p[0].y).abs()),
        DimKind::Radius => Ok(p[0].distance(p[1])),
        DimKind::Diameter => Ok(2.0 * p[0].distance(p[1])),
        DimKind::Angle => angle_between(p[0], p[1], p[2], p[3]),
        DimKind::Horizontal => Ok((p[1].y - p[0].y).abs()),
        DimKind::Vertical => Ok((p[1].x - p[0].x).abs()),
        DimKind::Coincident => Ok(p[0].distance(p[1])),
        DimKind::Tangent => tangent_violation(p[0], p[1], p[2], p[3]),
    }
}

/// Angle between two lines in `[0, pi]` radians.
pub(crate) fn angle_between(
    a0: Point2,
    a1: Point2,
    b0: Point2,
    b1: Point2,
) -> Result<f64, DimError> {
    let u = (a1.x - a0.x, a1.y - a0.y);
    let v = (b1.x - b0.x, b1.y - b0.y);
    let lu = u.0.dhypot(u.1);
    let lv = v.0.dhypot(v.1);
    if lu <= 0.0 || lv <= 0.0 || !lu.is_finite() || !lv.is_finite() {
        return Err(DimError::DegenerateGeometry);
    }
    let cross = u.0 * v.1 - u.1 * v.0;
    let dot = u.0 * v.0 + u.1 * v.1;
    Ok(cross.datan2(dot).abs())
}

fn tangent_violation(l0: Point2, l1: Point2, center: Point2, rim: Point2) -> Result<f64, DimError> {
    let ux = l1.x - l0.x;
    let uy = l1.y - l0.y;
    let len = ux.dhypot(uy);
    if len <= 0.0 || !len.is_finite() {
        return Err(DimError::DegenerateGeometry);
    }
    let radius = center.distance(rim);
    if radius <= 0.0 || !radius.is_finite() {
        return Err(DimError::InvalidRadius);
    }
    let signed = (ux * (center.y - l0.y) - uy * (center.x - l0.x)) / len;
    Ok((signed.abs() - radius).abs())
}

/// Infer the dimension a picked set most likely wants.
///
/// OURS priority, not reference-application behaviour: one entity gives its
/// intrinsic dimension (length, radius, chord); two entities give the
/// relationship (distance, angle, tangency), and points add axis and
/// coincidence alternatives.
pub fn infer(selection: &Selection) -> Result<Inference, DimError> {
    let spans = selection.spans();
    let points = selection.points();
    match spans {
        [one] => infer_one(*one, points),
        [a, b] => infer_pair(*a, *b, points),
        _ => Err(DimError::UnsupportedSelection),
    }
}

fn candidate(
    kind: DimKind,
    label: &'static str,
    points: Vec<usize>,
    all: &[Point2],
) -> Result<Candidate, DimError> {
    let value = measure(kind, all, &points)?;
    Ok(Candidate {
        kind,
        label,
        points,
        value,
    })
}

fn infer_one(span: EntitySpan, points: &[Point2]) -> Result<Inference, DimError> {
    let first = span.first;
    match span.kind {
        EntityKind::Line => {
            let refs = vec![first, first + 1];
            let primary = candidate(DimKind::Distance, "Length", refs.clone(), points)?;
            let mut alternatives = Vec::new();
            for (kind, label) in [
                (DimKind::HorizontalDistance, "Horizontal distance"),
                (DimKind::VerticalDistance, "Vertical distance"),
                (DimKind::Horizontal, "Horizontal"),
                (DimKind::Vertical, "Vertical"),
            ] {
                alternatives.push(candidate(kind, label, refs.clone(), points)?);
            }
            Ok(Inference {
                primary,
                alternatives,
            })
        }
        EntityKind::Circle => {
            let refs = vec![first, first + 1];
            Ok(Inference {
                primary: candidate(DimKind::Radius, "Radius", refs.clone(), points)?,
                alternatives: vec![candidate(DimKind::Diameter, "Diameter", refs, points)?],
            })
        }
        EntityKind::Arc => {
            let radius_refs = vec![first, first + 1];
            let chord_refs = vec![first + 1, first + 2];
            Ok(Inference {
                primary: candidate(DimKind::Radius, "Radius", radius_refs.clone(), points)?,
                alternatives: vec![
                    candidate(DimKind::Diameter, "Diameter", radius_refs, points)?,
                    candidate(DimKind::Distance, "Chord", chord_refs, points)?,
                ],
            })
        }
        EntityKind::Curve if !span.closed => {
            let refs = vec![first, first + 1];
            Ok(Inference {
                primary: candidate(DimKind::CurveChord, "Chord", refs, points)?,
                alternatives: Vec::new(),
            })
        }
        EntityKind::Curve | EntityKind::Point => Err(DimError::UnsupportedSelection),
    }
}

fn infer_pair(a: EntitySpan, b: EntitySpan, points: &[Point2]) -> Result<Inference, DimError> {
    match (a.kind, b.kind) {
        (EntityKind::Point, EntityKind::Point) => {
            let refs = vec![a.first, b.first];
            let primary = candidate(DimKind::Distance, "Distance", refs.clone(), points)?;
            let mut alternatives = Vec::new();
            for (kind, label) in [
                (DimKind::HorizontalDistance, "Horizontal distance"),
                (DimKind::VerticalDistance, "Vertical distance"),
                (DimKind::Horizontal, "Horizontal"),
                (DimKind::Vertical, "Vertical"),
                (DimKind::Coincident, "Coincident"),
            ] {
                alternatives.push(candidate(kind, label, refs.clone(), points)?);
            }
            Ok(Inference {
                primary,
                alternatives,
            })
        }
        (EntityKind::Line, EntityKind::Line) => {
            let refs = vec![a.first, a.first + 1, b.first, b.first + 1];
            Ok(Inference {
                primary: candidate(DimKind::Angle, "Angle", refs, points)?,
                alternatives: Vec::new(),
            })
        }
        (EntityKind::Line, EntityKind::Circle) => line_circle(a, b, points),
        (EntityKind::Circle, EntityKind::Line) => line_circle(b, a, points),
        (EntityKind::Circle, EntityKind::Circle) => {
            let refs = vec![a.first, b.first];
            Ok(Inference {
                primary: candidate(DimKind::Distance, "Center distance", refs, points)?,
                alternatives: Vec::new(),
            })
        }
        _ => Err(DimError::UnsupportedSelection),
    }
}

fn line_circle(
    line: EntitySpan,
    circle: EntitySpan,
    points: &[Point2],
) -> Result<Inference, DimError> {
    let refs = vec![line.first, line.first + 1, circle.first, circle.first + 1];
    Ok(Inference {
        primary: candidate(DimKind::Tangent, "Tangent", refs.clone(), points)?,
        alternatives: vec![candidate(
            DimKind::Radius,
            "Radius",
            refs[2..].to_vec(),
            points,
        )?],
    })
}
