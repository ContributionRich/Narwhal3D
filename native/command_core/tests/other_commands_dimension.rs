//! End-to-end behaviour of the Smart Dimension core: inference, local driving
//! solve, graceful degradation and tolerance/convergence properties.

use narwhal_pure_core::detmath::DetMath;

use narwhal_command_core::other_commands::dimension::{
    infer, measure, Candidate, DimError, DimKind, DimSpec, DimState, Entity, EntityKind, Inference,
    Point2, Selection,
};
use narwhal_command_core::other_commands::dimension_solve::{
    edited_entities, plan_candidate, solve, ArcEnds, SolveFailure, SolveRequest, SolverSettings,
};

const TOL: f64 = 1.0e-9;

fn point(x: f64, y: f64) -> Point2 {
    Point2::new(x, y)
}

fn selection(entities: &[Entity]) -> Selection {
    Selection::new(entities).expect("selection")
}

fn two_points(a: (f64, f64), b: (f64, f64)) -> Selection {
    selection(&[
        Entity::Point(point(a.0, a.1)),
        Entity::Point(point(b.0, b.1)),
    ])
}

fn solve_two(
    points: [(f64, f64); 2],
    constraints: Vec<DimSpec>,
) -> narwhal_command_core::other_commands::dimension_solve::SolveReport {
    let request = SolveRequest::new(
        vec![
            point(points[0].0, points[0].1),
            point(points[1].0, points[1].1),
        ],
        constraints,
    );
    solve(&request, SolverSettings::default()).expect("solve")
}

// ---------------------------------------------------------------- inference

#[test]
fn infer_two_points_offers_distance_and_axis_alternatives() {
    let inference = infer(&two_points((0.0, 0.0), (3.0, 4.0))).expect("inference");
    assert_eq!(inference.primary.kind, DimKind::Distance);
    assert!((inference.primary.value - 5.0).abs() <= TOL);
    let kinds: Vec<DimKind> = inference.alternatives.iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        vec![
            DimKind::HorizontalDistance,
            DimKind::VerticalDistance,
            DimKind::Horizontal,
            DimKind::Vertical,
            DimKind::Coincident,
        ]
    );
    let horizontal = &inference.alternatives[0];
    assert!((horizontal.value - 3.0).abs() <= TOL);
    let vertical = &inference.alternatives[1];
    assert!((vertical.value - 4.0).abs() <= TOL);
}

#[test]
fn infer_line_length_circle_radius_and_diameter() {
    let line = selection(&[Entity::Line {
        start: point(0.0, 0.0),
        end: point(2.0, 0.0),
    }]);
    let inference = infer(&line).expect("line inference");
    assert_eq!(inference.primary.kind, DimKind::Distance);
    assert_eq!(inference.primary.label, "Length");
    assert!((inference.primary.value - 2.0).abs() <= TOL);

    let circle = selection(&[Entity::Circle {
        center: point(1.0, 1.0),
        radius: 2.5,
    }]);
    let inference = infer(&circle).expect("circle inference");
    assert_eq!(inference.primary.kind, DimKind::Radius);
    assert!((inference.primary.value - 2.5).abs() <= TOL);
    assert_eq!(inference.alternatives[0].kind, DimKind::Diameter);
    assert!((inference.alternatives[0].value - 5.0).abs() <= TOL);
}

#[test]
fn infer_arc_offers_radius_diameter_and_chord() {
    let arc = selection(&[Entity::Arc {
        center: point(0.0, 0.0),
        radius: 2.0,
        start: point(2.0, 0.0),
        end: point(0.0, 2.0),
    }]);
    let inference = infer(&arc).expect("arc inference");
    assert_eq!(inference.primary.kind, DimKind::Radius);
    assert_eq!(inference.alternatives[0].kind, DimKind::Diameter);
    assert_eq!(inference.alternatives[1].kind, DimKind::Distance);
    assert!((inference.alternatives[1].value - 8.0f64.sqrt()).abs() <= TOL);
}

#[test]
fn infer_two_lines_gives_the_angle() {
    let lines = selection(&[
        Entity::Line {
            start: point(0.0, 0.0),
            end: point(1.0, 0.0),
        },
        Entity::Line {
            start: point(0.0, 0.0),
            end: point(1.0, 1.0),
        },
    ]);
    let inference = infer(&lines).expect("angle inference");
    assert_eq!(inference.primary.kind, DimKind::Angle);
    assert!((inference.primary.value - std::f64::consts::FRAC_PI_4).abs() <= TOL);
}

#[test]
fn infer_line_and_circle_is_tangent_whatever_the_pick_order() {
    let reversed = selection(&[
        Entity::Circle {
            center: point(0.0, 2.0),
            radius: 2.0,
        },
        Entity::Line {
            start: point(-3.0, 0.0),
            end: point(3.0, 0.0),
        },
    ]);
    let inference = infer(&reversed).expect("tangent inference");
    assert_eq!(inference.primary.kind, DimKind::Tangent);
    // Line points come first regardless of pick order.
    assert_eq!(inference.primary.points, vec![2, 3, 0, 1]);
}

#[test]
fn infer_curve_chord_and_refuse_a_closed_curve() {
    let open = selection(&[Entity::Curve {
        start: point(0.0, 0.0),
        end: point(3.0, 4.0),
        closed: false,
    }]);
    let inference = infer(&open).expect("curve inference");
    assert_eq!(inference.primary.label, "Chord");
    assert!((inference.primary.value - 5.0).abs() <= TOL);

    let closed = selection(&[Entity::Curve {
        start: point(0.0, 0.0),
        end: point(0.0, 0.0),
        closed: true,
    }]);
    assert_eq!(infer(&closed), Err(DimError::UnsupportedSelection));
}

#[test]
fn inference_refuses_empty_degenerate_and_unsupported_picks() {
    assert_eq!(Selection::new(&[]), Err(DimError::EmptySelection));
    let degenerate = Selection::new(&[Entity::Line {
        start: point(1.0, 1.0),
        end: point(1.0, 1.0),
    }]);
    assert_eq!(degenerate, Err(DimError::DegenerateGeometry));
    let non_finite = Selection::new(&[Entity::Point(point(f64::NAN, 0.0))]);
    assert_eq!(non_finite, Err(DimError::NonFinitePoint));
    let bad_radius = Selection::new(&[Entity::Circle {
        center: point(0.0, 0.0),
        radius: 0.0,
    }]);
    assert_eq!(bad_radius, Err(DimError::InvalidRadius));
    let point_only = selection(&[Entity::Point(point(0.0, 0.0))]);
    assert_eq!(infer(&point_only), Err(DimError::UnsupportedSelection));
}

#[test]
fn quick_toggle_cycles_primary_and_alternatives() {
    let inference: Inference = infer(&two_points((0.0, 0.0), (1.0, 1.0))).expect("inference");
    let mut index = 0;
    let mut seen = Vec::new();
    for _ in 0..=inference.alternatives.len() {
        seen.push(index);
        index = inference.next_index(index);
    }
    assert_eq!(index, 0, "toggle wraps to the primary");
    assert_eq!(seen[0], 0);
    assert_eq!(seen[1], 1);
}

// ------------------------------------------------------------- driving solve

#[test]
fn value_edit_moves_both_points_symmetrically_to_the_target() {
    let original_midpoint = point(1.0, 0.0);
    let report = solve_two(
        [(0.0, 0.0), (2.0, 0.0)],
        vec![DimSpec::driving(DimKind::Distance, vec![0, 1], 4.0)],
    );
    assert!(report.is_complete());
    let a = report.points[0];
    let b = report.points[1];
    assert!(((b.x - a.x).dhypot(b.y - a.y) - 4.0).abs() <= 1.0e-8);
    let midpoint = point((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
    assert!((midpoint.x - original_midpoint.x).abs() <= 1.0e-6);
    assert!((midpoint.y - original_midpoint.y).abs() <= 1.0e-6);
    assert!((a.x - (-1.0)).abs() <= 1.0e-4, "a = {a:?}");
}

#[test]
fn a_locked_point_stays_and_the_other_moves() {
    let mut request = SolveRequest::new(
        vec![point(0.0, 0.0), point(2.0, 0.0)],
        vec![DimSpec::driving(DimKind::Distance, vec![0, 1], 5.0)],
    );
    request.locked[0] = true;
    let report = solve(&request, SolverSettings::default()).expect("solve");
    assert!(report.is_complete());
    assert_eq!(report.points[0], point(0.0, 0.0));
    assert!((report.points[1].x - 5.0).abs() <= 1.0e-8);
}

#[test]
fn radius_edit_leaves_a_locked_center_in_place() {
    let mut request = SolveRequest::new(
        vec![point(0.0, 0.0), point(1.0, 0.0)],
        vec![DimSpec::driving(DimKind::Radius, vec![0, 1], 3.0)],
    );
    request.locked[0] = true;
    let report = solve(&request, SolverSettings::default()).expect("solve");
    assert!(report.is_complete());
    assert_eq!(report.points[0], point(0.0, 0.0));
    assert!((report.points[1].x - 3.0).abs() <= 1.0e-8);
}

#[test]
fn horizontal_then_vertical_constraints_meet_in_the_middle() {
    let report = solve_two(
        [(0.0, 0.0), (2.0, 4.0)],
        vec![
            DimSpec::driving(DimKind::Horizontal, vec![0, 1], 0.0),
            DimSpec::driving(DimKind::Vertical, vec![0, 1], 0.0),
        ],
    );
    assert!(report.is_complete(), "{:?}", report.failures);
    let a = report.points[0];
    let b = report.points[1];
    assert!((a.x - b.x).abs() <= 1.0e-8);
    assert!((a.y - b.y).abs() <= 1.0e-8);
}

#[test]
fn angle_edit_rotates_to_the_typed_value() {
    let request = SolveRequest::new(
        vec![
            point(0.0, 0.0),
            point(2.0, 0.0),
            point(0.0, 0.0),
            point(1.0, 1.0),
        ],
        vec![DimSpec::driving(
            DimKind::Angle,
            vec![0, 1, 2, 3],
            std::f64::consts::FRAC_PI_2,
        )],
    );
    let report = solve(&request, SolverSettings::default()).expect("solve");
    assert!(report.is_complete(), "{:?}", report.failures);
    let measured = measure(DimKind::Angle, &report.points, &[0, 1, 2, 3]).expect("measure");
    assert!(
        (measured - std::f64::consts::FRAC_PI_2).abs() <= 1.0e-7,
        "measured {measured}"
    );
}

#[test]
fn coincident_constraint_brings_points_together() {
    let report = solve_two(
        [(0.0, 0.0), (3.0, 4.0)],
        vec![DimSpec::driving(DimKind::Coincident, vec![0, 1], 0.0)],
    );
    assert!(report.is_complete(), "{:?}", report.failures);
    let distance =
        (report.points[1].x - report.points[0].x).dhypot(report.points[1].y - report.points[0].y);
    assert!(distance <= 1.0e-8, "distance {distance}");
}

#[test]
fn tangent_constraint_makes_the_line_touch_the_circle() {
    let request = SolveRequest::new(
        vec![
            point(-5.0, 0.0),
            point(5.0, 0.0),
            point(0.0, 3.0),
            point(1.0, 3.0),
        ],
        vec![DimSpec::driving(DimKind::Tangent, vec![0, 1, 2, 3], 0.0)],
    );
    let report = solve(&request, SolverSettings::default()).expect("solve");
    assert!(report.is_complete(), "{:?}", report.failures);
    let violation = measure(DimKind::Tangent, &report.points, &[0, 1, 2, 3]).expect("measure");
    assert!(violation <= 1.0e-8, "violation {violation}");
}

// -------------------------------------------------------------- degradation

#[test]
fn conflicting_dimension_becomes_reference_and_keeps_geometry() {
    let report = solve_two(
        [(0.0, 0.0), (2.0, 0.0)],
        vec![
            DimSpec::driving(DimKind::Distance, vec![0, 1], 4.0),
            DimSpec::driving(DimKind::Distance, vec![0, 1], 6.0),
        ],
    );
    assert_eq!(report.failures.len(), 1);
    assert!(matches!(
        report.failures[0],
        SolveFailure::DuplicateConflict { constraint: 1, .. }
    ));
    assert_eq!(report.constraints[0].state, DimState::Driving);
    assert_eq!(report.constraints[1].state, DimState::Reference);
    let distance =
        (report.points[1].x - report.points[0].x).dhypot(report.points[1].y - report.points[0].y);
    assert!((distance - 4.0).abs() <= 1.0e-8, "distance {distance}");
    let message = report.failures[0].message();
    assert!(message.contains("conflicts"), "{message}");
    assert!(message.contains("reference dimension"), "{message}");
}

#[test]
fn redundant_dimension_becomes_reference() {
    let report = solve_two(
        [(0.0, 0.0), (2.0, 0.0)],
        vec![
            DimSpec::driving(DimKind::Distance, vec![0, 1], 4.0),
            DimSpec::driving(DimKind::Distance, vec![1, 0], 4.0),
        ],
    );
    assert!(matches!(
        report.failures[0],
        SolveFailure::Redundant { constraint: 1, .. }
    ));
    assert_eq!(report.constraints[1].state, DimState::Reference);
}

#[test]
fn an_inconsistent_dimension_degrades_to_reference_without_moving_geometry() {
    let points = vec![point(0.0, 0.0), point(1.0, 0.0), point(0.0, 1.0)];
    let accepted = vec![
        DimSpec::driving(DimKind::Distance, vec![0, 1], 1.0),
        DimSpec::driving(DimKind::Distance, vec![0, 2], 1.0),
    ];
    let baseline = solve(
        &SolveRequest::new(points.clone(), accepted.clone()),
        SolverSettings::default(),
    )
    .expect("baseline");

    let mut with_impossible = accepted;
    with_impossible.push(DimSpec::driving(DimKind::Distance, vec![1, 2], 10.0));
    let report = solve(
        &SolveRequest::new(points, with_impossible),
        SolverSettings::default(),
    )
    .expect("solve");
    assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
    assert!(matches!(
        report.failures[0],
        SolveFailure::NonConvergent { constraint: 2, .. }
    ));
    assert_eq!(report.constraints[2].state, DimState::Reference);
    assert_eq!(
        report.points, baseline.points,
        "failed solve must not move geometry"
    );
    assert!(report.failures[0].message().contains("did not converge"));
}

#[test]
fn locked_everything_degrades_with_no_freedom_and_keeps_geometry() {
    let mut request = SolveRequest::new(
        vec![point(0.0, 0.0), point(2.0, 0.0)],
        vec![DimSpec::driving(DimKind::Distance, vec![0, 1], 5.0)],
    );
    request.locked = vec![true, true];
    let report = solve(&request, SolverSettings::default()).expect("solve");
    assert!(matches!(
        report.failures[0],
        SolveFailure::NoFreedom { constraint: 0, .. }
    ));
    assert_eq!(report.points, request.points);
    assert_eq!(report.constraints[0].state, DimState::Reference);
}

#[test]
fn reference_and_suspended_dimensions_never_move_geometry() {
    let points = vec![point(0.0, 0.0), point(2.0, 0.0)];
    let request = SolveRequest::new(
        points.clone(),
        vec![
            DimSpec::reference(DimKind::Distance, vec![0, 1], 10.0),
            DimSpec::suspended(DimKind::Distance, vec![0, 1], 10.0),
        ],
    );
    let report = solve(&request, SolverSettings::default()).expect("solve");
    assert!(report.is_complete());
    assert_eq!(report.points, points);
    assert_eq!(report.measured(0), Some(2.0));
    assert_eq!(report.measured(1), None);
}

// ----------------------------------------------------------------- contract

#[test]
fn malformed_requests_are_refused() {
    let nan_point = SolveRequest::new(vec![point(f64::NAN, 0.0)], vec![]);
    assert_eq!(
        solve(&nan_point, SolverSettings::default()).unwrap_err(),
        DimError::NonFinitePoint
    );
    let wrong_count = SolveRequest::new(
        vec![point(0.0, 0.0), point(1.0, 0.0)],
        vec![DimSpec::driving(DimKind::Distance, vec![0], 1.0)],
    );
    assert!(matches!(
        solve(&wrong_count, SolverSettings::default()).unwrap_err(),
        DimError::WrongPointCount { .. }
    ));
    let out_of_range = SolveRequest::new(
        vec![point(0.0, 0.0), point(1.0, 0.0)],
        vec![DimSpec::driving(DimKind::Distance, vec![0, 9], 1.0)],
    );
    assert_eq!(
        solve(&out_of_range, SolverSettings::default()).unwrap_err(),
        DimError::IndexOutOfRange
    );
    let bad_settings = SolverSettings {
        tolerance: 0.0,
        max_iterations: 10,
    };
    let ok = SolveRequest::new(vec![point(0.0, 0.0)], vec![]);
    assert_eq!(
        solve(&ok, bad_settings).unwrap_err(),
        DimError::InvalidSettings
    );
}

#[test]
fn solve_is_deterministic() {
    let request = SolveRequest::new(
        vec![point(0.3, -1.2), point(2.1, 0.7), point(-0.4, 1.9)],
        vec![
            DimSpec::driving(DimKind::Distance, vec![0, 1], 3.5),
            DimSpec::driving(DimKind::Distance, vec![1, 2], 2.5),
        ],
    );
    let first = solve(&request, SolverSettings::default()).expect("solve");
    let second = solve(&request, SolverSettings::default()).expect("solve");
    assert_eq!(first, second);
}

// ------------------------------------------------------------- properties

/// Deterministic xorshift so the property tests need no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn range(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.unit()
    }
}

#[test]
fn property_distance_targets_converge_for_random_point_pairs() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for case in 0..200 {
        let a = point(rng.range(-10.0, 10.0), rng.range(-10.0, 10.0));
        let b = point(a.x + rng.range(0.5, 8.0), a.y + rng.range(-8.0, 8.0));
        let target = rng.range(0.25, 12.0);
        let request = SolveRequest::new(
            vec![a, b],
            vec![DimSpec::driving(DimKind::Distance, vec![0, 1], target)],
        );
        let report = solve(&request, SolverSettings::default()).expect("solve");
        assert!(
            report.is_complete(),
            "case {case}: a {a:?} b {b:?} target {target}: {:?}",
            report.failures
        );
        let got = (report.points[1].x - report.points[0].x)
            .dhypot(report.points[1].y - report.points[0].y);
        assert!(
            (got - target).abs() <= 1.0e-8,
            "case {case}: a {a:?} b {b:?} target {target}, got {got}"
        );
    }
}

#[test]
fn property_angle_targets_converge_for_random_line_pairs() {
    let mut rng = Rng(0xD1B5_4A32_D192_ED03);
    for case in 0..100 {
        let points = vec![
            point(rng.range(-5.0, 5.0), rng.range(-5.0, 5.0)),
            point(rng.range(-5.0, 5.0), rng.range(-5.0, 5.0)),
            point(rng.range(-5.0, 5.0), rng.range(-5.0, 5.0)),
            point(rng.range(-5.0, 5.0), rng.range(-5.0, 5.0)),
        ];
        let first_length = (points[1].x - points[0].x).dhypot(points[1].y - points[0].y);
        let second_length = (points[3].x - points[2].x).dhypot(points[3].y - points[2].y);
        if first_length < 0.5 || second_length < 0.5 {
            continue;
        }
        let target = rng.range(0.2, std::f64::consts::PI - 0.2);
        let request = SolveRequest::new(
            points.clone(),
            vec![DimSpec::driving(DimKind::Angle, vec![0, 1, 2, 3], target)],
        );
        let report = solve(&request, SolverSettings::default()).expect("solve");
        assert!(
            report.is_complete(),
            "case {case}: points {points:?} target {target}: {:?}",
            report.failures
        );
        let got = measure(DimKind::Angle, &report.points, &[0, 1, 2, 3]).expect("measure");
        assert!(
            (got - target).abs() <= 1.0e-6,
            "case {case}: points {points:?} target {target}, got {got}"
        );
    }
}

// ------------------------------------------------------------- command plan

#[test]
fn entity_of_point_maps_back_to_its_pick() {
    let selection = selection(&[
        Entity::Line {
            start: point(0.0, 0.0),
            end: point(2.0, 0.0),
        },
        Entity::Point(point(5.0, 5.0)),
    ]);
    assert_eq!(
        selection.entity_of_point(1).expect("span").kind,
        EntityKind::Line
    );
    assert_eq!(
        selection.entity_of_point(2).expect("span").kind,
        EntityKind::Point
    );
    assert!(selection.entity_of_point(9).is_none());
}

#[test]
fn plan_candidate_drives_the_inferred_dimension_and_maps_edits_back() {
    let selection = selection(&[Entity::Line {
        start: point(0.0, 0.0),
        end: point(2.0, 0.0),
    }]);
    let inference = infer(&selection).expect("inference");
    let report = plan_candidate(
        &selection,
        &inference.primary,
        5.0,
        &[],
        &[false, false],
        SolverSettings::default(),
    )
    .expect("plan");
    assert!(report.is_complete(), "{:?}", report.failures);
    let edits = edited_entities(&selection, &report);
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].span.kind, EntityKind::Line);
    let length = (edits[0].points[1].x - edits[0].points[0].x)
        .dhypot(edits[0].points[1].y - edits[0].points[0].y);
    assert!((length - 5.0).abs() <= 1.0e-8, "length {length}");
}

#[test]
fn plan_candidate_keeps_existing_dimensions_and_degrades_a_conflict() {
    let selection = two_points((0.0, 0.0), (2.0, 0.0));
    let existing = vec![DimSpec::driving(DimKind::Distance, vec![0, 1], 4.0)];
    let candidate = Candidate {
        kind: DimKind::Distance,
        label: "Distance",
        points: vec![0, 1],
        value: 2.0,
    };
    let report = plan_candidate(
        &selection,
        &candidate,
        6.0,
        &existing,
        &[false, false],
        SolverSettings::default(),
    )
    .expect("plan");
    assert!(matches!(
        report.failures[0],
        SolveFailure::DuplicateConflict { constraint: 1, .. }
    ));
    assert_eq!(report.constraints[0].state, DimState::Driving);
    assert_eq!(report.constraints[1].state, DimState::Reference);
    let distance =
        (report.points[1].x - report.points[0].x).dhypot(report.points[1].y - report.points[0].y);
    assert!((distance - 4.0).abs() <= 1.0e-8, "distance {distance}");
}

#[test]
fn edited_entities_skips_entities_the_solve_did_not_move() {
    let selection = selection(&[
        Entity::Line {
            start: point(0.0, 0.0),
            end: point(2.0, 0.0),
        },
        Entity::Point(point(50.0, 50.0)),
    ]);
    let candidate = Candidate {
        kind: DimKind::Distance,
        label: "Length",
        points: vec![0, 1],
        value: 2.0,
    };
    let report = plan_candidate(
        &selection,
        &candidate,
        5.0,
        &[],
        &[false, false, false],
        SolverSettings::default(),
    )
    .expect("plan");
    assert!(report.is_complete());
    let edits = edited_entities(&selection, &report);
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].span.kind, EntityKind::Line);
}

// ------------------------------------------------------ review follow-ups

#[test]
fn arc_radius_edit_keeps_both_endpoints_on_the_solved_circle() {
    let selection = selection(&[Entity::Arc {
        center: point(0.0, 0.0),
        radius: 2.0,
        start: point(2.0, 0.0),
        end: point(0.0, 2.0),
    }]);
    let inference = infer(&selection).expect("inference");
    assert_eq!(inference.primary.kind, DimKind::Radius);
    let report = plan_candidate(
        &selection,
        &inference.primary,
        5.0,
        &[],
        &[false, false, false],
        SolverSettings::default(),
    )
    .expect("plan");
    assert!(report.is_complete(), "{:?}", report.failures);
    let edits = edited_entities(&selection, &report);
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].span.kind, EntityKind::Arc);
    let arc = &edits[0].points;
    assert_eq!(arc.len(), 3, "arc keeps center, start and end");
    let r_start = (arc[1].x - arc[0].x).dhypot(arc[1].y - arc[0].y);
    let r_end = (arc[2].x - arc[0].x).dhypot(arc[2].y - arc[0].y);
    assert!((r_start - 5.0).abs() <= 1.0e-7, "start radius {r_start}");
    assert!((r_end - 5.0).abs() <= 1.0e-7, "end radius {r_end}");
}

#[test]
fn arc_diameter_edit_keeps_both_endpoints_on_the_solved_circle() {
    let selection = selection(&[Entity::Arc {
        center: point(1.0, -1.0),
        radius: 2.0,
        start: point(3.0, -1.0),
        end: point(1.0, 1.0),
    }]);
    let inference = infer(&selection).expect("inference");
    let diameter = &inference.alternatives[0];
    assert_eq!(diameter.kind, DimKind::Diameter);
    let report = plan_candidate(
        &selection,
        diameter,
        10.0,
        &[],
        &[false, false, false],
        SolverSettings::default(),
    )
    .expect("plan");
    assert!(report.is_complete(), "{:?}", report.failures);
    let edits = edited_entities(&selection, &report);
    assert_eq!(edits.len(), 1);
    let arc = &edits[0].points;
    let d_start = 2.0 * (arc[1].x - arc[0].x).dhypot(arc[1].y - arc[0].y);
    let d_end = 2.0 * (arc[2].x - arc[0].x).dhypot(arc[2].y - arc[0].y);
    assert!((d_start - 10.0).abs() <= 1.0e-7, "start diameter {d_start}");
    assert!((d_end - 10.0).abs() <= 1.0e-7, "end diameter {d_end}");
}

#[test]
fn driving_an_arc_through_its_end_also_moves_the_start() {
    let request = SolveRequest::new(
        vec![point(0.0, 0.0), point(2.0, 0.0), point(0.0, 2.0)],
        vec![DimSpec::driving(DimKind::Radius, vec![0, 2], 5.0)],
    )
    .with_arcs(vec![ArcEnds {
        center: 0,
        start: 1,
        end: 2,
    }]);
    let report = solve(&request, SolverSettings::default()).expect("solve");
    assert!(report.is_complete(), "{:?}", report.failures);
    let r_start =
        (report.points[1].x - report.points[0].x).dhypot(report.points[1].y - report.points[0].y);
    let r_end =
        (report.points[2].x - report.points[0].x).dhypot(report.points[2].y - report.points[0].y);
    assert!((r_start - 5.0).abs() <= 1.0e-7, "start radius {r_start}");
    assert!((r_end - 5.0).abs() <= 1.0e-7, "end radius {r_end}");
}

#[test]
fn solve_refuses_an_arc_with_an_out_of_range_point() {
    let request =
        SolveRequest::new(vec![point(0.0, 0.0), point(1.0, 0.0)], vec![]).with_arcs(vec![
            ArcEnds {
                center: 0,
                start: 1,
                end: 9,
            },
        ]);
    assert_eq!(
        solve(&request, SolverSettings::default()).unwrap_err(),
        DimError::IndexOutOfRange
    );
}

#[test]
fn curve_chord_is_reference_only_and_never_edits_the_curve() {
    let selection = selection(&[Entity::Curve {
        start: point(0.0, 0.0),
        end: point(3.0, 4.0),
        closed: false,
    }]);
    let inference = infer(&selection).expect("inference");
    assert_eq!(inference.primary.kind, DimKind::CurveChord);
    let report = plan_candidate(
        &selection,
        &inference.primary,
        10.0,
        &[],
        &[false, false],
        SolverSettings::default(),
    )
    .expect("plan");
    assert_eq!(report.constraints[0].state, DimState::Reference);
    assert!(matches!(
        report.failures[0],
        SolveFailure::UnsupportedEdit {
            constraint: 0,
            kind: DimKind::CurveChord
        }
    ));
    assert!(report.failures[0].message().contains("reference dimension"));
    assert_eq!(report.points, selection.points().to_vec());
    assert!(
        edited_entities(&selection, &report).is_empty(),
        "a curve chord must never edit the curve"
    );
}

#[test]
fn curve_chord_reference_does_not_block_other_driving_dimensions() {
    let selection = selection(&[
        Entity::Line {
            start: point(0.0, 0.0),
            end: point(2.0, 0.0),
        },
        Entity::Curve {
            start: point(10.0, 0.0),
            end: point(13.0, 4.0),
            closed: false,
        },
    ]);
    let candidate = Candidate {
        kind: DimKind::CurveChord,
        label: "Chord",
        points: vec![2, 3],
        value: 5.0,
    };
    let existing = vec![DimSpec::driving(DimKind::Distance, vec![0, 1], 5.0)];
    let report = plan_candidate(
        &selection,
        &candidate,
        10.0,
        &existing,
        &[false, false, false, false],
        SolverSettings::default(),
    )
    .expect("plan");
    assert_eq!(report.failures.len(), 1);
    assert!(matches!(
        report.failures[0],
        SolveFailure::UnsupportedEdit { constraint: 1, .. }
    ));
    assert_eq!(report.constraints[0].state, DimState::Driving);
    assert_eq!(report.constraints[1].state, DimState::Reference);
    let edits = edited_entities(&selection, &report);
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].span.kind, EntityKind::Line);
    let length = (edits[0].points[1].x - edits[0].points[0].x)
        .dhypot(edits[0].points[1].y - edits[0].points[0].y);
    assert!((length - 5.0).abs() <= 1.0e-8, "length {length}");
}

#[test]
fn arc_pick_accepts_endpoints_within_the_document_tolerance() {
    let center = point(0.0, 0.0);
    let radius = 2.0;
    // Endpoints evaluated from a real arc can sit a few micrometres off it.
    let start = point(radius + 5.0e-6, 0.0);
    let end = point(0.0, radius - 5.0e-6);
    let entity = Entity::Arc {
        center,
        radius,
        start,
        end,
    };
    assert_eq!(
        Selection::new(std::slice::from_ref(&entity)),
        Err(DimError::DegenerateGeometry),
        "the exact default tolerance still refuses a visibly off-circle endpoint"
    );
    let selection = Selection::with_tolerance(&[entity], 1.0e-5).expect("selection");
    assert_eq!(selection.spans().len(), 1);
    assert_eq!(selection.points()[1], start);
    assert_eq!(selection.points()[2], end);
}

#[test]
fn selection_rejects_an_invalid_tolerance() {
    for tolerance in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            Selection::with_tolerance(&[Entity::Point(point(0.0, 0.0))], tolerance),
            Err(DimError::InvalidTolerance)
        );
    }
}
