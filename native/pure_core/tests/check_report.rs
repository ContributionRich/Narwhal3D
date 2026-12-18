//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration acceptance tests for `narwhal_pure_core::check_report` (#976).

use std::collections::HashSet;

use narwhal_pure_core::check_report::{
    check_object, check_objects, make_exact_box_brep, make_exact_cylinder_brep, BrepEdgeInput,
    BrepFaceInput, BrepInput, CheckObjectInput, CheckOptions, ControlPoint, KnotAxis,
    LoopOrientation, MeshInput, NurbsCurveInput, NurbsSurfaceInput, ObjectGeometryInput,
    ProblemKind, ProblemLocation, TrimEdgeInput, TrimLoopInput, DEFAULT_TOLERANCE,
};

/// Build an exact closed 10-face filleted box: a `[0, 4] x [0, 4] x [0, 2]` box
/// with its 4 vertical edges filleted at radius `1.0`.
///
/// Faces:
/// - 0: bottom planar cap (z = 0)
/// - 1: top planar cap (z = 2)
/// - 2..=5: 4 planar side walls
/// - 6..=9: 4 exact degree-(2,1) rational quarter-cylinder fillet walls
fn make_exact_filleted_box_brep() -> BrepInput {
    let s = std::f64::consts::FRAC_1_SQRT_2;
    let h = 2.0;

    // 8 loop vertices on bottom (z=0) and 8 on top (z=h) around the rounded-rectangle boundary:
    // corners are [1..3] x [1..3] expanded by fillet radius 1:
    // v0=(1,0), v1=(3,0), v2=(4,1), v3=(4,3), v4=(3,4), v5=(1,4), v6=(0,3), v7=(0,1)
    let xy: [[f64; 2]; 8] = [
        [1.0, 0.0],
        [3.0, 0.0],
        [4.0, 1.0],
        [4.0, 3.0],
        [3.0, 4.0],
        [1.0, 4.0],
        [0.0, 3.0],
        [0.0, 1.0],
    ];
    // Corner control point and weight for each of the 8 boundary segments (even=line, odd=quarter arc).
    let arc_mid_xy: [[f64; 2]; 4] = [[4.0, 0.0], [4.0, 4.0], [0.0, 4.0], [0.0, 0.0]];

    let line_curve = |a: [f64; 3], b: [f64; 3]| NurbsCurveInput {
        degree: 1,
        rational: false,
        knots: vec![0.0, 1.0],
        control_points: vec![ControlPoint::non_rational(a), ControlPoint::non_rational(b)],
    };

    let arc_curve = |a: [f64; 3], mid: [f64; 3], b: [f64; 3]| NurbsCurveInput {
        degree: 2,
        rational: true,
        knots: vec![0.0, 0.0, 1.0, 1.0],
        control_points: vec![
            ControlPoint::rational(a, 1.0),
            ControlPoint::rational(mid, s),
            ControlPoint::rational(b, 1.0),
        ],
    };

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

    let fillet_surface = |a0: [f64; 2], m: [f64; 2], b0: [f64; 2]| NurbsSurfaceInput {
        degree_u: 2,
        degree_v: 1,
        count_u: 3,
        count_v: 2,
        rational: true,
        knots_u: vec![0.0, 0.0, 1.0, 1.0],
        knots_v: vec![0.0, 1.0],
        control_points: vec![
            ControlPoint::rational([a0[0], a0[1], 0.0], 1.0),
            ControlPoint::rational([a0[0], a0[1], h], 1.0),
            ControlPoint::rational([m[0], m[1], 0.0], s),
            ControlPoint::rational([m[0], m[1], h], s),
            ControlPoint::rational([b0[0], b0[1], 0.0], 1.0),
            ControlPoint::rational([b0[0], b0[1], h], 1.0),
        ],
    };

    // Edges:
    // 0..8: bottom 8 boundary segments
    // 8..16: top 8 boundary segments
    // 16..24: 8 vertical edges at xy[0..8]
    let mut edges = Vec::with_capacity(24);
    for seg in 0..8 {
        let next = (seg + 1) % 8;
        let a = [xy[seg][0], xy[seg][1], 0.0];
        let b = [xy[next][0], xy[next][1], 0.0];
        let curve = if seg % 2 == 0 {
            line_curve(a, b)
        } else {
            let m = arc_mid_xy[seg / 2];
            arc_curve(a, [m[0], m[1], 0.0], b)
        };
        let wall_face = if seg % 2 == 0 {
            2 + seg / 2
        } else {
            6 + seg / 2
        };
        edges.push(BrepEdgeInput {
            edge_index: seg,
            adjacent_faces: vec![0, wall_face],
            curve_3d: Some(curve),
            tolerance: DEFAULT_TOLERANCE,
        });
    }
    for seg in 0..8 {
        let next = (seg + 1) % 8;
        let a = [xy[seg][0], xy[seg][1], h];
        let b = [xy[next][0], xy[next][1], h];
        let curve = if seg % 2 == 0 {
            line_curve(a, b)
        } else {
            let m = arc_mid_xy[seg / 2];
            arc_curve(a, [m[0], m[1], h], b)
        };
        let wall_face = if seg % 2 == 0 {
            2 + seg / 2
        } else {
            6 + seg / 2
        };
        edges.push(BrepEdgeInput {
            edge_index: 8 + seg,
            adjacent_faces: vec![1, wall_face],
            curve_3d: Some(curve),
            tolerance: DEFAULT_TOLERANCE,
        });
    }
    for (v, pt) in xy.iter().enumerate() {
        let a = [pt[0], pt[1], 0.0];
        let b = [pt[0], pt[1], h];
        // Each vertical vertex connects one planar wall and one fillet wall:
        let f_prev = if v == 0 {
            9
        } else if v % 2 == 1 {
            2 + (v - 1) / 2
        } else {
            6 + (v / 2 - 1)
        };
        let f_curr = if v % 2 == 0 { 2 + v / 2 } else { 6 + v / 2 };
        edges.push(BrepEdgeInput {
            edge_index: 16 + v,
            adjacent_faces: vec![f_prev, f_curr],
            curve_3d: Some(line_curve(a, b)),
            tolerance: DEFAULT_TOLERANCE,
        });
    }

    let mut faces = Vec::with_capacity(10);

    // Face 0: bottom cap (outward normal -Z; loop traverses 7->6->...->0, reversed: true, CCW in flipped UV)
    let bot_trims: Vec<TrimEdgeInput> = (0..8)
        .rev()
        .map(|seg| {
            let next = (seg + 1) % 8;
            let a = [xy[seg][0], xy[seg][1], 0.0];
            let b = [xy[next][0], xy[next][1], 0.0];
            TrimEdgeInput {
                edge_index: seg,
                reversed: true,
                start_3d: b,
                end_3d: a,
                start_uv: [xy[next][0] * 0.25, (4.0 - xy[next][1]) * 0.25],
                end_uv: [xy[seg][0] * 0.25, (4.0 - xy[seg][1]) * 0.25],
                tolerance: DEFAULT_TOLERANCE,
                curve_3d: edges[seg].curve_3d.clone(),
            }
        })
        .collect();
    faces.push(BrepFaceInput {
        face_index: 0,
        surface: plane_surface(
            [0.0, 4.0, 0.0],
            [4.0, 4.0, 0.0],
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
        ),
        loops: vec![TrimLoopInput {
            loop_index: 0,
            orientation: LoopOrientation::Outer,
            trims: bot_trims,
            tolerance: None,
            uv_signed_area: None,
        }],
        face_tolerance: None,
    });

    // Face 1: top cap
    let top_trims: Vec<TrimEdgeInput> = (0..8)
        .map(|seg| {
            let next = (seg + 1) % 8;
            let a = [xy[seg][0], xy[seg][1], h];
            let b = [xy[next][0], xy[next][1], h];
            TrimEdgeInput {
                edge_index: 8 + seg,
                reversed: false,
                start_3d: a,
                end_3d: b,
                start_uv: [xy[seg][0] * 0.25, xy[seg][1] * 0.25],
                end_uv: [xy[next][0] * 0.25, xy[next][1] * 0.25],
                tolerance: DEFAULT_TOLERANCE,
                curve_3d: edges[8 + seg].curve_3d.clone(),
            }
        })
        .collect();
    faces.push(BrepFaceInput {
        face_index: 1,
        surface: plane_surface([0.0, 0.0, h], [4.0, 0.0, h], [0.0, 4.0, h], [4.0, 4.0, h]),
        loops: vec![TrimLoopInput {
            loop_index: 0,
            orientation: LoopOrientation::Outer,
            trims: top_trims,
            tolerance: None,
            uv_signed_area: None,
        }],
        face_tolerance: None,
    });

    let side_loop = |seg: usize| {
        let next = (seg + 1) % 8;
        let b0 = [xy[seg][0], xy[seg][1], 0.0];
        let b1 = [xy[next][0], xy[next][1], 0.0];
        let t0 = [xy[seg][0], xy[seg][1], h];
        let t1 = [xy[next][0], xy[next][1], h];
        vec![
            TrimEdgeInput {
                edge_index: seg,
                reversed: false,
                start_3d: b0,
                end_3d: b1,
                start_uv: [0.0, 0.0],
                end_uv: [1.0, 0.0],
                tolerance: DEFAULT_TOLERANCE,
                curve_3d: None,
            },
            TrimEdgeInput {
                edge_index: 16 + next,
                reversed: false,
                start_3d: b1,
                end_3d: t1,
                start_uv: [1.0, 0.0],
                end_uv: [1.0, 1.0],
                tolerance: DEFAULT_TOLERANCE,
                curve_3d: None,
            },
            TrimEdgeInput {
                edge_index: 8 + seg,
                reversed: true,
                start_3d: t1,
                end_3d: t0,
                start_uv: [1.0, 1.0],
                end_uv: [0.0, 1.0],
                tolerance: DEFAULT_TOLERANCE,
                curve_3d: None,
            },
            TrimEdgeInput {
                edge_index: 16 + seg,
                reversed: true,
                start_3d: t0,
                end_3d: b0,
                start_uv: [0.0, 1.0],
                end_uv: [0.0, 0.0],
                tolerance: DEFAULT_TOLERANCE,
                curve_3d: None,
            },
        ]
    };

    // Faces 2..=5: 4 planar side walls (segments 0, 2, 4, 6)
    for k in 0..4 {
        let seg = k * 2;
        let next = (seg + 1) % 8;
        let p00 = [xy[seg][0], xy[seg][1], 0.0];
        let p10 = [xy[next][0], xy[next][1], 0.0];
        let p01 = [xy[seg][0], xy[seg][1], h];
        let p11 = [xy[next][0], xy[next][1], h];
        faces.push(BrepFaceInput {
            face_index: 2 + k,
            surface: plane_surface(p00, p10, p01, p11),
            loops: vec![TrimLoopInput {
                loop_index: 0,
                orientation: LoopOrientation::Outer,
                trims: side_loop(seg),
                tolerance: None,
                uv_signed_area: None,
            }],
            face_tolerance: None,
        });
    }

    // Faces 6..=9: 4 cylindrical fillet walls (segments 1, 3, 5, 7)
    for (k, &mid) in arc_mid_xy.iter().enumerate() {
        let seg = k * 2 + 1;
        let next = (seg + 1) % 8;
        faces.push(BrepFaceInput {
            face_index: 6 + k,
            surface: fillet_surface(xy[seg], mid, xy[next]),
            loops: vec![TrimLoopInput {
                loop_index: 0,
                orientation: LoopOrientation::Outer,
                trims: side_loop(seg),
                tolerance: None,
                uv_signed_area: None,
            }],
            face_tolerance: None,
        });
    }

    BrepInput {
        claimed_closed: true,
        faces,
        edges,
    }
}

/// Build a closed triangular mesh of a unit cube (used as a deceptive closed display proxy).
fn make_closed_cube_proxy_mesh() -> MeshInput {
    MeshInput {
        vertices: vec![
            [0.0, 0.0, 0.0], // 0
            [1.0, 0.0, 0.0], // 1
            [1.0, 1.0, 0.0], // 2
            [0.0, 1.0, 0.0], // 3
            [0.0, 0.0, 1.0], // 4
            [1.0, 0.0, 1.0], // 5
            [1.0, 1.0, 1.0], // 6
            [0.0, 1.0, 1.0], // 7
        ],
        faces: vec![
            // bottom (-Z)
            vec![0, 3, 2],
            vec![0, 2, 1],
            // top (+Z)
            vec![4, 5, 6],
            vec![4, 6, 7],
            // -Y
            vec![0, 1, 5],
            vec![0, 5, 4],
            // +X
            vec![1, 2, 6],
            vec![1, 6, 5],
            // +Y
            vec![2, 3, 7],
            vec![2, 7, 6],
            // -X
            vec![3, 0, 4],
            vec![3, 4, 7],
        ],
    }
}

#[test]
fn acceptance_valid_box_cylinder_and_filleted_box_are_valid() {
    let master_box = [1u8; 16];
    let master_cyl = [2u8; 16];
    let master_fillet = [3u8; 16];
    let masters: HashSet<[u8; 16]> = [master_box, master_cyl, master_fillet]
        .into_iter()
        .collect();

    let objects = vec![
        CheckObjectInput {
            object_id: Some([10u8; 16]),
            name: "ValidBox".to_string(),
            geometry: ObjectGeometryInput::Brep(make_exact_box_brep(
                [0.0, 0.0, 0.0],
                [1.0, 1.0, 1.0],
            )),
            claimed_master_id: Some(master_box),
            expected_master_id: Some(master_box),
            display_proxy: Some(make_closed_cube_proxy_mesh()),
        },
        CheckObjectInput {
            object_id: Some([11u8; 16]),
            name: "ValidCylinder3Faces".to_string(),
            geometry: ObjectGeometryInput::Brep(make_exact_cylinder_brep(2.0, 5.0)),
            claimed_master_id: Some(master_cyl),
            expected_master_id: Some(master_cyl),
            display_proxy: None,
        },
        CheckObjectInput {
            object_id: Some([12u8; 16]),
            name: "ValidFilletedBox".to_string(),
            geometry: ObjectGeometryInput::Brep(make_exact_filleted_box_brep()),
            claimed_master_id: Some(master_fillet),
            expected_master_id: Some(master_fillet),
            display_proxy: None,
        },
    ];

    let report = check_objects(&objects, &masters, &CheckOptions::default());
    let text = report.format_text();
    assert!(report.is_all_valid(), "expected all valid:\n{text}");
    assert_eq!(report.valid_count, 3);
    assert_eq!(report.invalid_count, 0);
    assert!(text.contains("ValidBox: valid"));
    assert!(text.contains("ValidCylinder3Faces: valid"));
    assert!(text.contains("ValidFilletedBox: valid"));
}

#[test]
fn acceptance_nurbs_decreasing_knots_nan_weights_and_bounds() {
    let masters = HashSet::new();
    let opts = CheckOptions::default();

    // 1. Hand-built NURBS with decreasing knot at index 4 (1.5 < 2.0)
    let decreasing_curve = CheckObjectInput {
        object_id: None,
        name: "DecreasingKnotCurve".to_string(),
        geometry: ObjectGeometryInput::NurbsCurve(NurbsCurveInput {
            degree: 3,
            rational: false,
            knots: vec![0.0, 0.0, 0.0, 2.0, 1.5, 3.0, 3.0, 3.0],
            control_points: vec![
                ControlPoint::non_rational([0.0, 0.0, 0.0]),
                ControlPoint::non_rational([1.0, 1.0, 0.0]),
                ControlPoint::non_rational([2.0, 0.0, 0.0]),
                ControlPoint::non_rational([3.0, 1.0, 0.0]),
                ControlPoint::non_rational([4.0, 0.0, 0.0]),
                ControlPoint::non_rational([5.0, 1.0, 0.0]),
            ],
        }),
        claimed_master_id: None,
        expected_master_id: None,
        display_proxy: None,
    };
    let report = check_object(&decreasing_curve, &masters, &opts);
    assert!(!report.valid);
    assert!(report.problems.iter().any(|p| {
        p.kind == ProblemKind::DecreasingKnot && p.location == ProblemLocation::Knot { index: 4 }
    }));

    // 2. Multiple simultaneous NURBS errors: degree 0, NaN CV, non-positive weight, bad knot count
    let multi_bad_curve = CheckObjectInput {
        object_id: None,
        name: "MultiBadCurve".to_string(),
        geometry: ObjectGeometryInput::NurbsCurve(NurbsCurveInput {
            degree: 0,
            rational: true,
            knots: vec![0.0, 1.0],
            control_points: vec![
                ControlPoint::rational([f64::NAN, 0.0, 0.0], 1.0),
                ControlPoint::rational([1.0, 0.0, 0.0], 0.0),
            ],
        }),
        claimed_master_id: None,
        expected_master_id: None,
        display_proxy: None,
    };
    let report = check_object(&multi_bad_curve, &masters, &opts);
    assert!(!report.valid);
    assert!(report
        .problems
        .iter()
        .any(|p| p.kind == ProblemKind::InvalidDegree));
    assert!(report.problems.iter().any(|p| {
        p.kind == ProblemKind::NonFiniteCoordinate
            && p.location == ProblemLocation::ControlPoint { index: 0 }
    }));
    assert!(report.problems.iter().any(|p| {
        p.kind == ProblemKind::NonPositiveWeight
            && p.location == ProblemLocation::ControlPoint { index: 1 }
    }));

    // 3. NURBS surface decreasing V knot at index 2
    let bad_surface = CheckObjectInput {
        object_id: None,
        name: "BadSurfaceKnots".to_string(),
        geometry: ObjectGeometryInput::NurbsSurface(NurbsSurfaceInput {
            degree_u: 1,
            degree_v: 1,
            count_u: 2,
            count_v: 3,
            rational: false,
            knots_u: vec![0.0, 1.0],
            knots_v: vec![0.0, 2.0, 1.0],
            control_points: vec![ControlPoint::non_rational([0.0, 0.0, 0.0]); 6],
        }),
        claimed_master_id: None,
        expected_master_id: None,
        display_proxy: None,
    };
    let report = check_object(&bad_surface, &masters, &opts);
    assert!(!report.valid);
    assert!(report.problems.iter().any(|p| {
        p.kind == ProblemKind::DecreasingKnot
            && p.location
                == ProblemLocation::SurfaceKnot {
                    axis: KnotAxis::V,
                    index: 2,
                }
    }));
}

#[test]
fn acceptance_broken_trim_loop_reports_face_and_loop_index() {
    let mut brep = make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    // Introduce an open closure gap on face 2, loop 0, trim 1 (in both 3D and UV).
    brep.faces[2].loops[0].trims[1].end_3d[2] += 0.05;
    brep.faces[2].loops[0].trims[1].end_uv[0] += 0.05;

    let obj = CheckObjectInput {
        object_id: None,
        name: "BrokenTrimBox".to_string(),
        geometry: ObjectGeometryInput::Brep(brep),
        claimed_master_id: None,
        expected_master_id: None,
        display_proxy: None,
    };
    let report = check_object(&obj, &HashSet::new(), &CheckOptions::default());
    assert!(!report.valid);
    assert!(report.problems.iter().any(|p| {
        p.kind == ProblemKind::TrimLoopGap
            && matches!(
                p.location,
                ProblemLocation::Trim {
                    face_index: 2,
                    loop_index: 0,
                    trim_index: 1,
                    ..
                }
            )
    }));

    // Also test reversed UV loop orientation (CW outer loop on face 0).
    let mut cw_brep = make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    for trim in &mut cw_brep.faces[0].loops[0].trims {
        std::mem::swap(&mut trim.start_uv, &mut trim.end_uv);
    }
    cw_brep.faces[0].loops[0].trims.reverse();
    // Re-reverse 3D endpoints to keep 3D closed, or swap UV coordinates across Y axis:
    let mut cw_brep2 = make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    for trim in &mut cw_brep2.faces[0].loops[0].trims {
        trim.start_uv = [trim.start_uv[1], trim.start_uv[0]];
        trim.end_uv = [trim.end_uv[1], trim.end_uv[0]];
    }
    let cw_obj = CheckObjectInput {
        object_id: None,
        name: "ReversedTrimLoopBox".to_string(),
        geometry: ObjectGeometryInput::Brep(cw_brep2),
        claimed_master_id: None,
        expected_master_id: None,
        display_proxy: None,
    };
    let cw_report = check_object(&cw_obj, &HashSet::new(), &CheckOptions::default());
    assert!(!cw_report.valid);
    assert!(cw_report.problems.iter().any(|p| {
        p.kind == ProblemKind::InvalidTrimLoopOrientation
            && p.location
                == ProblemLocation::TrimLoop {
                    face_index: 0,
                    loop_index: 0,
                }
    }));
}

#[test]
fn acceptance_missing_face_with_closed_display_proxy_reports_naked_edges_and_not_closed() {
    let mut brep = make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    // Remove face 1 (top face) and update edge adjacency so the only defect is the open shell.
    brep.faces.remove(1);
    for edge in &mut brep.edges {
        edge.adjacent_faces.retain(|&f| f != 1);
    }

    let master_id = [9u8; 16];
    let masters: HashSet<[u8; 16]> = [master_id].into_iter().collect();

    // Attach a CLOSED faceted display proxy mesh to prove exact B-rep is checked, NEVER the proxy!
    let obj = CheckObjectInput {
        object_id: Some([42u8; 16]),
        name: "OpenBoxWithClosedProxy".to_string(),
        geometry: ObjectGeometryInput::Brep(brep),
        claimed_master_id: Some(master_id),
        expected_master_id: Some(master_id),
        display_proxy: Some(make_closed_cube_proxy_mesh()),
    };

    let report = check_object(&obj, &masters, &CheckOptions::default());
    assert!(!report.valid);
    let naked_edges: Vec<usize> = report
        .problems
        .iter()
        .filter_map(|p| match (p.kind, p.location) {
            (ProblemKind::NakedEdge, ProblemLocation::Edge { edge_index }) => Some(edge_index),
            _ => None,
        })
        .collect();
    assert_eq!(naked_edges, vec![4, 5, 6, 7]);
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.kind == ProblemKind::NotClosed),
        "expected NotClosed problem, got {:?}",
        report.problems
    );
}

#[test]
fn acceptance_proxy_claiming_unregistered_master_is_reported_incoherent() {
    let registered_master = [1u8; 16];
    let unregistered_master = [99u8; 16];
    let masters: HashSet<[u8; 16]> = [registered_master].into_iter().collect();

    let obj = CheckObjectInput {
        object_id: Some([2u8; 16]),
        name: "UnregisteredMasterProxy".to_string(),
        geometry: ObjectGeometryInput::Brep(make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])),
        claimed_master_id: Some(unregistered_master),
        expected_master_id: Some(registered_master),
        display_proxy: Some(make_closed_cube_proxy_mesh()),
    };

    let report = check_object(&obj, &masters, &CheckOptions::default());
    assert!(!report.valid);
    assert!(report
        .problems
        .iter()
        .any(|p| p.kind == ProblemKind::IncoherentMasterProxy));
}

#[test]
fn acceptance_non_manifold_brep_edge_is_reported() {
    let mut brep = make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    // Add an extra fin face sharing edge 0 (making edge 0 non-manifold with 3 trim uses).
    let fin_face = BrepFaceInput {
        face_index: 6,
        surface: brep.faces[0].surface.clone(),
        loops: vec![TrimLoopInput {
            loop_index: 0,
            orientation: LoopOrientation::Outer,
            trims: vec![
                TrimEdgeInput {
                    edge_index: 0,
                    reversed: false,
                    start_3d: [0.0, 0.0, 0.0],
                    end_3d: [1.0, 0.0, 0.0],
                    start_uv: [0.0, 0.0],
                    end_uv: [1.0, 0.0],
                    tolerance: DEFAULT_TOLERANCE,
                    curve_3d: None,
                },
                TrimEdgeInput {
                    edge_index: 12,
                    reversed: false,
                    start_3d: [1.0, 0.0, 0.0],
                    end_3d: [0.5, -1.0, 0.0],
                    start_uv: [1.0, 0.0],
                    end_uv: [0.5, 1.0],
                    tolerance: DEFAULT_TOLERANCE,
                    curve_3d: None,
                },
                TrimEdgeInput {
                    edge_index: 13,
                    reversed: false,
                    start_3d: [0.5, -1.0, 0.0],
                    end_3d: [0.0, 0.0, 0.0],
                    start_uv: [0.5, 1.0],
                    end_uv: [0.0, 0.0],
                    tolerance: DEFAULT_TOLERANCE,
                    curve_3d: None,
                },
            ],
            tolerance: None,
            uv_signed_area: None,
        }],
        face_tolerance: None,
    };
    brep.faces.push(fin_face);
    brep.edges[0].adjacent_faces.push(6);
    brep.edges.push(BrepEdgeInput {
        edge_index: 12,
        adjacent_faces: vec![6],
        curve_3d: None,
        tolerance: DEFAULT_TOLERANCE,
    });
    brep.edges.push(BrepEdgeInput {
        edge_index: 13,
        adjacent_faces: vec![6],
        curve_3d: None,
        tolerance: DEFAULT_TOLERANCE,
    });

    let obj = CheckObjectInput {
        object_id: None,
        name: "NonManifoldBrep".to_string(),
        geometry: ObjectGeometryInput::Brep(brep),
        claimed_master_id: None,
        expected_master_id: None,
        display_proxy: None,
    };
    let report = check_object(&obj, &HashSet::new(), &CheckOptions::default());
    assert!(!report.valid);
    assert!(report.problems.iter().any(|p| {
        p.kind == ProblemKind::NonManifoldEdge
            && p.location == ProblemLocation::Edge { edge_index: 0 }
    }));
}

#[test]
fn acceptance_mesh_defects_all_detected() {
    // Construct a mesh with ALL 7 defect classes:
    // - Degenerate face (collinear zero-area triangle + repeated vertex)
    // - Duplicate face (face 0 and face 1 use vertices {0, 1, 2})
    // - Non-manifold edge (edge (0, 1) shared by faces 0, 1, 2, 3 -> 4 faces)
    // - Naked edge (outer edges of single triangles)
    // - Inconsistent normals (face 4 and face 5 share edge (4, 5) with same traversal direction)
    // - Disjoint components (component A on vertices 0..3, component B on vertices 4..7)
    // - Unused vertex (vertex 8 is unreferenced)
    let mesh = MeshInput {
        vertices: vec![
            [0.0, 0.0, 0.0], // 0
            [1.0, 0.0, 0.0], // 1
            [0.0, 1.0, 0.0], // 2
            [0.0, 0.0, 1.0], // 3
            [5.0, 0.0, 0.0], // 4 (component B)
            [6.0, 0.0, 0.0], // 5
            [5.0, 1.0, 0.0], // 6
            [5.5, 0.0, 0.0], // 7 (collinear on edge 4-5)
            [9.0, 9.0, 9.0], // 8 (unused vertex)
        ],
        faces: vec![
            vec![0, 1, 2], // 0: component A
            vec![0, 2, 1], // 1: duplicate of face 0!
            vec![0, 1, 3], // 2: shares edge (0,1) -> 3rd face on edge (0,1) (non-manifold)
            vec![4, 5, 6], // 3: component B
            vec![4, 5, 7], // 4: collinear degenerate (4,5,7) AND shares (4,5) in SAME direction as face 3 (inconsistent normal!)
        ],
    };

    let obj = CheckObjectInput {
        object_id: None,
        name: "DefectiveMesh".to_string(),
        geometry: ObjectGeometryInput::Mesh(mesh),
        claimed_master_id: None,
        expected_master_id: None,
        display_proxy: None,
    };

    let report = check_object(&obj, &HashSet::new(), &CheckOptions::default());
    assert!(!report.valid);
    let kinds: HashSet<ProblemKind> = report.problems.iter().map(|p| p.kind).collect();
    assert!(
        kinds.contains(&ProblemKind::DegenerateMeshFace),
        "{kinds:?}"
    );
    assert!(kinds.contains(&ProblemKind::DuplicateMeshFace), "{kinds:?}");
    assert!(
        kinds.contains(&ProblemKind::MeshNonManifoldEdge),
        "{kinds:?}"
    );
    assert!(kinds.contains(&ProblemKind::MeshNakedEdge), "{kinds:?}");
    assert!(
        kinds.contains(&ProblemKind::InconsistentMeshNormals),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&ProblemKind::DisjointMeshComponents),
        "{kinds:?}"
    );
    assert!(kinds.contains(&ProblemKind::UnusedVertex), "{kinds:?}");

    // Verify valid closed cube mesh reports valid!
    let valid_mesh_obj = CheckObjectInput {
        object_id: None,
        name: "ValidMeshCube".to_string(),
        geometry: ObjectGeometryInput::Mesh(make_closed_cube_proxy_mesh()),
        claimed_master_id: None,
        expected_master_id: None,
        display_proxy: None,
    };
    let valid_report = check_object(&valid_mesh_obj, &HashSet::new(), &CheckOptions::default());
    assert!(valid_report.valid, "{:?}", valid_report.problems);
}

#[test]
fn hardened_nurbs_and_brep_edge_cases() {
    let masters = HashSet::new();
    let opts = CheckOptions::default();

    // 1. Extreme degree usize::MAX does not panic or overflow.
    let max_deg_curve = CheckObjectInput {
        object_id: None,
        name: "MaxDegCurve".to_string(),
        geometry: ObjectGeometryInput::NurbsCurve(NurbsCurveInput {
            degree: usize::MAX,
            rational: false,
            knots: vec![0.0, 1.0],
            control_points: vec![ControlPoint::non_rational([0.0, 0.0, 0.0]); 2],
        }),
        claimed_master_id: None,
        expected_master_id: None,
        display_proxy: None,
    };
    let r_deg = check_object(&max_deg_curve, &masters, &opts);
    assert!(!r_deg.valid);
    assert!(r_deg
        .problems
        .iter()
        .any(|p| p.kind == ProblemKind::InvalidDegree));

    // 2. Excess knot multiplicity & empty boundary span are rejected.
    let bad_mult = CheckObjectInput {
        object_id: None,
        name: "BadMultCurve".to_string(),
        geometry: ObjectGeometryInput::NurbsCurve(NurbsCurveInput {
            degree: 2,
            rational: false,
            knots: vec![0.0, 1.0, 1.0, 1.0, 2.0, 2.0],
            control_points: vec![ControlPoint::non_rational([0.0, 0.0, 0.0]); 5],
        }),
        claimed_master_id: None,
        expected_master_id: None,
        display_proxy: None,
    };
    let r_mult = check_object(&bad_mult, &masters, &opts);
    assert!(!r_mult.valid);
    assert!(r_mult
        .problems
        .iter()
        .any(|p| p.kind == ProblemKind::InvalidKnotMultiplicity));
    assert!(r_mult
        .problems
        .iter()
        .any(|p| p.kind == ProblemKind::DegenerateDomain));

    // 3. Cylinder fixture quarter-arc endpoints agree with curve_3d control endpoints.
    let cyl = make_exact_cylinder_brep(2.0, 5.0);
    for face in &cyl.faces {
        for lp in &face.loops {
            for trim in &lp.trims {
                let c = trim.curve_3d.as_ref().expect("cylinder trim has curve_3d");
                let first = c.control_points.first().unwrap().xyz;
                let last = c.control_points.last().unwrap().xyz;
                assert_eq!(first, trim.start_3d);
                assert_eq!(last, trim.end_3d);
            }
        }
    }

    // 4. Reordering Brep edges preserves validity via ID-based lookup.
    let mut reordered_box = make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    reordered_box.edges.swap(0, 1);
    let r_reordered = check_object(
        &CheckObjectInput {
            object_id: None,
            name: "ReorderedBox".to_string(),
            geometry: ObjectGeometryInput::Brep(reordered_box),
            claimed_master_id: None,
            expected_master_id: None,
            display_proxy: None,
        },
        &masters,
        &opts,
    );
    assert!(r_reordered.valid, "{:?}", r_reordered.problems);

    // 5. Moving top face upward while keeping edge indices flags disconnected shared edges.
    let mut shifted_box = make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    for trim in &mut shifted_box.faces[1].loops[0].trims {
        trim.start_3d[2] += 1.0;
        trim.end_3d[2] += 1.0;
    }
    let r_shifted = check_object(
        &CheckObjectInput {
            object_id: None,
            name: "ShiftedTopBox".to_string(),
            geometry: ObjectGeometryInput::Brep(shifted_box),
            claimed_master_id: None,
            expected_master_id: None,
            display_proxy: None,
        },
        &masters,
        &opts,
    );
    assert!(!r_shifted.valid);
    assert!(r_shifted
        .problems
        .iter()
        .any(|p| p.kind == ProblemKind::InconsistentEdgeAdjacency));
    assert!(r_shifted
        .problems
        .iter()
        .any(|p| p.kind == ProblemKind::NotClosed));

    // 6. Check B-rep NURBS curves independently of check_trims / check_brep_topology toggles.
    let mut bad_edge_box = make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    bad_edge_box.edges[0].curve_3d.as_mut().unwrap().degree = 0;
    bad_edge_box.faces[0].loops[0].trims[0]
        .curve_3d
        .as_mut()
        .unwrap()
        .degree = 0;
    let nurbs_only = CheckOptions {
        check_nurbs: true,
        check_trims: false,
        check_brep_topology: false,
        check_master_coherence: false,
        check_mesh: false,
        tolerance: DEFAULT_TOLERANCE,
    };
    let r_nurbs_only = check_object(
        &CheckObjectInput {
            object_id: None,
            name: "NurbsOnlyToggle".to_string(),
            geometry: ObjectGeometryInput::Brep(bad_edge_box),
            claimed_master_id: None,
            expected_master_id: None,
            display_proxy: None,
        },
        &masters,
        &nurbs_only,
    );
    assert!(!r_nurbs_only.valid);
    assert!(
        r_nurbs_only
            .problems
            .iter()
            .filter(|p| p.kind == ProblemKind::InvalidDegree)
            .count()
            >= 2
    );

    // 7. With check_trims=false, check_brep_topology=true still catches invalid trim edge_index=99.
    let mut bad_ref_box = make_exact_box_brep([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    bad_ref_box.faces[0].loops[0].trims[0].edge_index = 99;
    let topo_only = CheckOptions {
        check_nurbs: false,
        check_trims: false,
        check_brep_topology: true,
        check_master_coherence: false,
        check_mesh: false,
        tolerance: DEFAULT_TOLERANCE,
    };
    let r_topo_only = check_object(
        &CheckObjectInput {
            object_id: None,
            name: "TopoOnlyBadEdgeRef".to_string(),
            geometry: ObjectGeometryInput::Brep(bad_ref_box),
            claimed_master_id: None,
            expected_master_id: None,
            display_proxy: None,
        },
        &masters,
        &topo_only,
    );
    assert!(!r_topo_only.valid);
    assert!(r_topo_only
        .problems
        .iter()
        .any(|p| p.kind == ProblemKind::InvalidEdgeReference));

    // 8. Closed single-trim circular UV loop without uv_signed_area is not falsely flagged degenerate.
    let s = std::f64::consts::FRAC_1_SQRT_2;
    let circle_curve = NurbsCurveInput {
        degree: 2,
        rational: true,
        knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
        control_points: vec![
            ControlPoint::rational([1.0, 0.0, 0.0], 1.0),
            ControlPoint::rational([1.0, 1.0, 0.0], s),
            ControlPoint::rational([0.0, 1.0, 0.0], 1.0),
            ControlPoint::rational([-1.0, 1.0, 0.0], s),
            ControlPoint::rational([-1.0, 0.0, 0.0], 1.0),
            ControlPoint::rational([-1.0, -1.0, 0.0], s),
            ControlPoint::rational([0.0, -1.0, 0.0], 1.0),
            ControlPoint::rational([1.0, -1.0, 0.0], s),
            ControlPoint::rational([1.0, 0.0, 0.0], 1.0),
        ],
    };
    let single_trim_face = BrepInput {
        claimed_closed: false,
        faces: vec![BrepFaceInput {
            face_index: 0,
            surface: NurbsSurfaceInput {
                degree_u: 1,
                degree_v: 1,
                count_u: 2,
                count_v: 2,
                rational: false,
                knots_u: vec![0.0, 1.0],
                knots_v: vec![0.0, 1.0],
                control_points: vec![
                    ControlPoint::non_rational([-1.0, -1.0, 0.0]),
                    ControlPoint::non_rational([-1.0, 1.0, 0.0]),
                    ControlPoint::non_rational([1.0, -1.0, 0.0]),
                    ControlPoint::non_rational([1.0, 1.0, 0.0]),
                ],
            },
            loops: vec![TrimLoopInput {
                loop_index: 0,
                orientation: LoopOrientation::Outer,
                trims: vec![TrimEdgeInput {
                    edge_index: 0,
                    reversed: false,
                    start_3d: [1.0, 0.0, 0.0],
                    end_3d: [1.0, 0.0, 0.0],
                    start_uv: [1.0, 0.5],
                    end_uv: [1.0, 0.5],
                    tolerance: DEFAULT_TOLERANCE,
                    curve_3d: Some(circle_curve.clone()),
                }],
                tolerance: None,
                uv_signed_area: None,
            }],
            face_tolerance: None,
        }],
        edges: vec![BrepEdgeInput {
            edge_index: 0,
            adjacent_faces: vec![0],
            curve_3d: Some(circle_curve),
            tolerance: DEFAULT_TOLERANCE,
        }],
    };
    let r_circle_cap = check_object(
        &CheckObjectInput {
            object_id: None,
            name: "CircleCap".to_string(),
            geometry: ObjectGeometryInput::Brep(single_trim_face),
            claimed_master_id: None,
            expected_master_id: None,
            display_proxy: None,
        },
        &masters,
        &CheckOptions {
            check_brep_topology: false,
            ..opts
        },
    );
    assert!(r_circle_cap.valid, "{:?}", r_circle_cap.problems);
}
