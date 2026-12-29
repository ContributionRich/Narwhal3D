//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `SketchConstraint` command core: the DRIVING half of sketch dimensioning.
//!
//! Split of responsibilities (OURS):
//!
//! - The `Dim` family (`dim`, `dim_aligned`, `dim_area`, ...) MEASURES. It
//!   creates annotation objects - for points, curves, surfaces and solids -
//!   and never moves geometry. `Dim` stays the measurement command.
//! - `SketchConstraint` DRIVES. It infers a planar constraint from the picked
//!   curves (see [`super::dimension`]), lets the user toggle the interpretation
//!   or type a value, and solves it locally (see [`super::dimension_solve`]).
//!   The host applies the returned [`EntityEdit`]s inside its own Undo step;
//!   this module never touches a document.
//!
//! A refused solve (conflict, redundancy, no freedom, non-convergence or an
//! edit that is not exact in this version) comes back as a Reference
//! dimension with a non-modal message and no geometry change for that
//! dimension: constraints assist the user, they never block the command.
//!
//! Angles are radians in this module; hosts convert degrees at the prompt.

use super::dimension::{infer, Candidate, DimError, DimSpec, DimState, Inference, Selection};
use super::dimension_solve::{
    edited_entities, plan_candidate, EntityEdit, SolveReport, SolverSettings,
};

/// One running `SketchConstraint` command: an inferred candidate, the
/// quick-toggle position, and everything [`Session::apply`] needs to solve.
#[derive(Clone, Debug)]
pub struct Session {
    selection: Selection,
    inference: Inference,
    index: usize,
    locked: Vec<bool>,
    existing: Vec<DimSpec>,
    settings: SolverSettings,
}

/// The outcome of applying one typed value.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    /// The new dimension, with the state the solve left it in: Driving when
    /// applied, Reference when it was refused (see `message`).
    pub spec: DimSpec,
    /// The full solve report (existing dimensions plus this one).
    pub report: SolveReport,
    /// Entities whose points the solve moved, in selection order. Empty when
    /// the value already matched or the dimension was refused.
    pub edits: Vec<EntityEdit>,
    /// Non-modal refusal explanation, when `spec` degraded to Reference.
    pub message: Option<String>,
}

impl Session {
    /// Begin on a selection.
    ///
    /// `locked` is one flag per selection point; pass an empty slice for
    /// [`Session::default_locked`], which pins circle and arc centres (the
    /// usual sketch intent: a radius edit grows the rim, not the centre).
    /// `existing` dimensions are re-solved first, in order, exactly as the
    /// host left them; the new dimension is appended after them.
    pub fn begin(
        selection: Selection,
        locked: &[bool],
        existing: Vec<DimSpec>,
    ) -> Result<Self, DimError> {
        let inference = infer(&selection)?;
        let locked = if locked.is_empty() {
            Self::default_locked(&selection)
        } else if locked.len() == selection.points().len() {
            locked.to_vec()
        } else {
            return Err(DimError::InvalidSettings);
        };
        Ok(Self {
            selection,
            inference,
            index: 0,
            locked,
            existing,
            settings: SolverSettings::default(),
        })
    }

    /// Lock flags pinning every circle/arc centre in `selection`.
    pub fn default_locked(selection: &Selection) -> Vec<bool> {
        use super::dimension::EntityKind;
        let mut locked = vec![false; selection.points().len()];
        for span in selection.spans() {
            if matches!(span.kind, EntityKind::Circle | EntityKind::Arc) {
                if let Some(flag) = locked.get_mut(span.first) {
                    *flag = true;
                }
            }
        }
        locked
    }

    /// The candidate the prompt currently shows.
    pub fn candidate(&self) -> &Candidate {
        self.inference
            .candidate(self.index)
            .expect("index wraps inside inference")
    }

    /// The full inference (primary plus toggle alternatives).
    pub fn inference(&self) -> &Inference {
        &self.inference
    }

    /// The picked selection, flattened.
    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// Cycle to the next interpretation (the quick toggle).
    pub fn toggle(&mut self) -> &Candidate {
        self.index = self.inference.next_index(self.index);
        self.candidate()
    }

    /// True when the current candidate is a pure geometric constraint
    /// (Horizontal, Vertical, Coincident, Tangent) rather than a value.
    pub fn is_constraint(&self) -> bool {
        self.candidate().kind.is_constraint()
    }

    /// Apply the current candidate at `value` (model units; radians for an
    /// angle). For constraint kinds the value is ignored and the constraint
    /// itself (target zero) is solved.
    pub fn apply(&self, value: f64) -> Result<Outcome, DimError> {
        let candidate = self.candidate();
        if !value.is_finite() {
            return Err(DimError::NonFiniteValue);
        }
        let target = if candidate.kind.is_constraint() {
            0.0
        } else {
            value
        };
        let report = plan_candidate(
            &self.selection,
            candidate,
            target,
            &self.existing,
            &self.locked,
            self.settings,
        )?;
        let new_index = self.existing.len();
        let spec = report
            .constraints
            .get(new_index)
            .cloned()
            .unwrap_or_else(|| {
                DimSpec::reference(candidate.kind, candidate.points.clone(), target)
            });
        let message = report
            .failures
            .iter()
            .find(|f| f.constraint() == new_index)
            .map(|f| f.message());
        let edits = if spec.state == DimState::Driving {
            edited_entities(&self.selection, &report)
        } else {
            Vec::new()
        };
        Ok(Outcome {
            spec,
            report,
            edits,
            message,
        })
    }

    /// Apply the candidate's currently measured value (Enter at the prompt):
    /// a loud no-op for measured kinds, the constraint itself for singular ones.
    pub fn apply_current(&self) -> Result<Outcome, DimError> {
        self.apply(self.candidate().value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::other_commands::dimension::{DimKind, Entity, Point2};

    fn line(a: (f64, f64), b: (f64, f64)) -> Selection {
        Selection::new(&[Entity::Line {
            start: Point2::new(a.0, a.1),
            end: Point2::new(b.0, b.1),
        }])
        .expect("line")
    }

    #[test]
    fn begin_infers_length_and_toggle_cycles() {
        let mut s = Session::begin(line((0.0, 0.0), (2.0, 0.0)), &[], Vec::new()).expect("begin");
        assert_eq!(s.candidate().kind, DimKind::Distance);
        assert_eq!(s.candidate().label, "Length");
        assert_eq!(s.toggle().kind, DimKind::HorizontalDistance);
        assert_eq!(s.toggle().kind, DimKind::VerticalDistance);
        assert_eq!(s.toggle().kind, DimKind::Horizontal);
        assert!(s.is_constraint());
        // Wraps past the alternatives back to the primary.
        assert_eq!(s.toggle().kind, DimKind::Vertical);
        assert_eq!(s.toggle().kind, DimKind::Distance);
    }

    #[test]
    fn apply_a_typed_length_drives_the_line() {
        let s = Session::begin(line((0.0, 0.0), (2.0, 0.0)), &[], Vec::new()).expect("begin");
        let out = s.apply(5.0).expect("apply");
        assert_eq!(out.spec.state, DimState::Driving);
        assert!(out.message.is_none());
        assert_eq!(out.edits.len(), 1);
        let pts = &out.edits[0].points;
        let dx = pts[1].x - pts[0].x;
        let dy = pts[1].y - pts[0].y;
        let len = (dx * dx + dy * dy).sqrt();
        assert!((len - 5.0).abs() <= 1e-9, "length {len}");
    }

    #[test]
    fn a_conflict_degrades_to_reference_without_edits() {
        let existing = vec![DimSpec::driving(DimKind::Distance, vec![0, 1], 2.0)];
        let s = Session::begin(line((0.0, 0.0), (2.0, 0.0)), &[], existing).expect("begin");
        let out = s.apply(5.0).expect("apply");
        assert_eq!(out.spec.state, DimState::Reference);
        assert!(out.edits.is_empty());
        let message = out.message.expect("message");
        assert!(message.contains("reference dimension"), "{message}");
        // Geometry is exactly where the accepted dimension left it.
        assert_eq!(out.report.points[0], Point2::new(0.0, 0.0));
        assert_eq!(out.report.points[1], Point2::new(2.0, 0.0));
    }

    #[test]
    fn constraint_kinds_ignore_the_typed_value() {
        let mut s = Session::begin(line((0.0, 0.0), (2.0, 1.0)), &[], Vec::new()).expect("begin");
        while !s.is_constraint() {
            s.toggle();
        }
        assert_eq!(s.candidate().kind, DimKind::Horizontal);
        let out = s.apply(42.0).expect("apply");
        assert_eq!(out.spec.state, DimState::Driving);
        assert_eq!(out.spec.value, 0.0);
        let pts = &out.edits[0].points;
        assert!(
            (pts[0].y - pts[1].y).abs() <= 1e-9,
            "now horizontal: {:?}",
            pts
        );
    }

    #[test]
    fn default_locks_pin_a_circle_centre() {
        let sel = Selection::new(&[Entity::Circle {
            center: Point2::new(1.0, 1.0),
            radius: 2.0,
        }])
        .expect("circle");
        let s = Session::begin(sel, &[], Vec::new()).expect("begin");
        assert_eq!(s.candidate().kind, DimKind::Radius);
        let out = s.apply(3.0).expect("apply");
        assert_eq!(out.spec.state, DimState::Driving);
        let pts = &out.edits[0].points;
        assert_eq!(pts[0], Point2::new(1.0, 1.0), "centre pinned");
        let dx = pts[1].x - pts[0].x;
        let dy = pts[1].y - pts[0].y;
        let r = (dx * dx + dy * dy).sqrt();
        assert!((r - 3.0).abs() <= 1e-9, "radius {r}");
    }

    #[test]
    fn refused_inputs_are_named() {
        let s = Session::begin(line((0.0, 0.0), (2.0, 0.0)), &[], Vec::new()).expect("begin");
        assert_eq!(s.apply(f64::NAN), Err(DimError::NonFiniteValue));
        // Wrong lock-vector length.
        assert_eq!(
            Session::begin(line((0.0, 0.0), (2.0, 0.0)), &[true], Vec::new()).unwrap_err(),
            DimError::InvalidSettings
        );
        // Two free curves have no inference in v1.
        let two = Selection::new(&[
            Entity::Curve {
                start: Point2::new(0.0, 0.0),
                end: Point2::new(1.0, 0.0),
                closed: false,
            },
            Entity::Curve {
                start: Point2::new(0.0, 1.0),
                end: Point2::new(1.0, 1.0),
                closed: false,
            },
        ])
        .expect("curves");
        assert!(Session::begin(two, &[], Vec::new()).is_err());
    }
}
