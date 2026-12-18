//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact mathematical and round-trip tests for `narwhal_pure_core::leader`.

use narwhal_pure_core::leader::{
    build_leader, decode_leader_record_v1, encode_leader_record_v1, evaluate_polyline_at,
    leader_text_lines, ArrowType, LandingMode, LeaderError, LeaderPlane, LeaderStyle,
};

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[test]
fn leader_three_points_produces_two_segments_arrow_at_first_and_text_at_last_plus_gap() {
    let points = [[0.0, 0.0, 0.0], [10.0, 10.0, 0.0], [20.0, 10.0, 0.0]];
    let gap = 1.5;
    let style = LeaderStyle {
        text_gap: gap,
        ..LeaderStyle::default()
    };

    let leader =
        build_leader(&points, "Part A\nRev 2", LeaderPlane::WORLD_TOP, &style).expect("valid");

    assert_eq!(leader.segments.len(), 2);
    assert_eq!(leader.arrow_tip, [0.0, 0.0, 0.0]);
    assert_eq!(leader.arrow_head.tip, [0.0, 0.0, 0.0]);
    assert_eq!(leader.last_point, [20.0, 10.0, 0.0]);

    assert_eq!(leader.segments[0].start, [0.0, 0.0, 0.0]);
    assert_eq!(leader.segments[0].end, [10.0, 10.0, 0.0]);
    assert!((leader.segments[0].length - (200.0_f64).sqrt()).abs() < 1e-12);

    assert_eq!(leader.segments[1].start, [10.0, 10.0, 0.0]);
    assert_eq!(leader.segments[1].end, [20.0, 10.0, 0.0]);
    assert!((leader.segments[1].length - 10.0).abs() < 1e-12);
    assert_eq!(leader.last_unit_dir, [1.0, 0.0, 0.0]);

    // Text attaches at last point + last_unit_dir * text_gap = (20 + gap, 10, 0).
    assert!(
        dist3(leader.text_attachment_point, [20.0 + gap, 10.0, 0.0]) < 1e-12,
        "unexpected text_attachment_point: {:?}",
        leader.text_attachment_point
    );

    // Arrow shaft points from points[1] toward points[0] = (-1/sqrt(2), -1/sqrt(2), 0).
    let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
    assert!(dist3(leader.arrow_head.shaft_dir, [-inv_sqrt2, -inv_sqrt2, 0.0]) < 1e-12);

    assert_eq!(leader_text_lines(&leader.text), vec!["Part A", "Rev 2"]);
}

#[test]
fn landing_modes_and_tilted_plane_attachment() {
    // Angled last segment: (0,0,0) -> (3,4,0) has unit dir (0.6, 0.8, 0).
    let points = [[0.0, 0.0, 0.0], [3.0, 4.0, 0.0]];
    let aligned_style = LeaderStyle {
        text_gap: 2.0,
        landing_mode: LandingMode::Aligned,
        landing_length: 1.0,
        ..LeaderStyle::default()
    };
    let aligned =
        build_leader(&points, "Angled", LeaderPlane::WORLD_TOP, &aligned_style).expect("aligned");
    assert!(dist3(aligned.landing_end, [3.6, 4.8, 0.0]) < 1e-12);
    assert!(dist3(aligned.text_attachment_point, [4.8, 6.4, 0.0]) < 1e-12);

    let horizontal_style = LeaderStyle {
        text_gap: 2.0,
        landing_mode: LandingMode::Horizontal,
        landing_length: 1.0,
        ..LeaderStyle::default()
    };
    let horiz = build_leader(&points, "Horiz", LeaderPlane::WORLD_TOP, &horizontal_style)
        .expect("horizontal");
    assert!(dist3(horiz.landing_end, [4.0, 4.0, 0.0]) < 1e-12);
    assert!(dist3(horiz.text_attachment_point, [6.0, 4.0, 0.0]) < 1e-12);

    // Leftward segment in Horizontal mode goes along -X.
    let left_horiz = build_leader(
        &[[0.0, 0.0, 0.0], [-3.0, 4.0, 0.0]],
        "Left",
        LeaderPlane::WORLD_TOP,
        &horizontal_style,
    )
    .expect("left horizontal");
    assert!(dist3(left_horiz.landing_end, [-4.0, 4.0, 0.0]) < 1e-12);
    assert!(dist3(left_horiz.text_attachment_point, [-6.0, 4.0, 0.0]) < 1e-12);

    // Zero text_gap attaches directly at landing_end (= last_point when landing_length == 0).
    let zero_gap_style = LeaderStyle {
        text_gap: 0.0,
        landing_length: 0.0,
        ..LeaderStyle::default()
    };
    let zero_gap =
        build_leader(&points, "ZeroGap", LeaderPlane::WORLD_TOP, &zero_gap_style).expect("zero");
    assert!(dist3(zero_gap.text_attachment_point, [3.0, 4.0, 0.0]) < 1e-12);

    // Tilted Front plane (X = +X, Y = +Z, Z = -Y).
    let front_plane = LeaderPlane {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 0.0, 1.0],
        z_axis: [0.0, -1.0, 0.0],
    };
    let front = build_leader(
        &[[1.0, 0.0, 2.0], [4.0, 0.0, 6.0]],
        "Front",
        front_plane,
        &LeaderStyle {
            text_gap: 0.5,
            ..LeaderStyle::default()
        },
    )
    .expect("front plane");
    assert!(dist3(front.text_attachment_point, [4.3, 0.0, 6.4]) < 1e-12);
}

#[test]
fn binary_record_round_trip_preserves_exact_geometry_and_rejects_corruption() {
    let style = LeaderStyle {
        style_name: "Millimeter Architectural".to_owned(),
        font_name: "Liberation Sans".to_owned(),
        text_height: 3.5,
        text_gap: 0.75,
        arrow_size: 2.25,
        arrow_type: ArrowType::OpenArrow,
        landing_mode: LandingMode::Horizontal,
        landing_length: 1.5,
    };
    let leader = build_leader(
        &[[0.0, 0.0, 0.0], [10.0, 10.0, 0.0], [20.0, 10.0, 0.0]],
        "Line 1\nLine 2\n\nLine 4",
        LeaderPlane::WORLD_TOP,
        &style,
    )
    .expect("valid leader");

    let encoded = encode_leader_record_v1(&leader).expect("encode");
    let decoded = decode_leader_record_v1(&encoded).expect("decode");
    assert_eq!(decoded, leader);
    assert_eq!(
        leader_text_lines(&decoded.text),
        vec!["Line 1", "Line 2", "", "Line 4"]
    );

    // Bit flip in payload fails CRC check cleanly.
    let mut corrupted = encoded.clone();
    corrupted[20] ^= 0x01;
    assert_eq!(
        decode_leader_record_v1(&corrupted),
        Err(LeaderError::InvalidRecord)
    );

    // Truncated and trailing bytes fail cleanly.
    assert_eq!(
        decode_leader_record_v1(&encoded[..encoded.len() - 1]),
        Err(LeaderError::InvalidRecord)
    );
    let mut trailing = encoded.clone();
    trailing.push(0);
    assert_eq!(
        decode_leader_record_v1(&trailing),
        Err(LeaderError::InvalidRecord)
    );
}

#[test]
fn exact_polyline_evaluation_interpolates_without_mesh_approximation() {
    let pts = [[0.0, 0.0, 0.0], [10.0, 10.0, 0.0], [20.0, 10.0, 0.0]];
    assert_eq!(
        evaluate_polyline_at(&pts, 0, 0.5).expect("midpoint"),
        [5.0, 5.0, 0.0]
    );
    assert_eq!(
        evaluate_polyline_at(&pts, 1, 0.25).expect("quarter"),
        [12.5, 10.0, 0.0]
    );
    assert_eq!(
        evaluate_polyline_at(&pts, 2, 0.5),
        Err(LeaderError::InvalidSegmentIndex)
    );
    assert_eq!(
        evaluate_polyline_at(&pts, 0, -0.1),
        Err(LeaderError::InvalidParameter)
    );
}

#[test]
fn invalid_and_degenerate_inputs_return_structured_errors() {
    let style = LeaderStyle::default();
    let plane = LeaderPlane::WORLD_TOP;

    // < 2 points
    assert_eq!(
        build_leader(&[], "A", plane, &style),
        Err(LeaderError::TooFewPoints)
    );
    assert_eq!(
        build_leader(&[[0.0, 0.0, 0.0]], "A", plane, &style),
        Err(LeaderError::TooFewPoints)
    );

    // Coincident consecutive points
    assert_eq!(
        build_leader(&[[1.0, 2.0, 3.0], [1.0, 2.0, 3.0]], "A", plane, &style),
        Err(LeaderError::CoincidentConsecutivePoints)
    );
    assert_eq!(
        build_leader(
            &[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 1e-13, 0.0]],
            "A",
            plane,
            &style
        ),
        Err(LeaderError::CoincidentConsecutivePoints)
    );

    // NaN / Inf coordinates
    assert_eq!(
        build_leader(&[[f64::NAN, 0.0, 0.0], [1.0, 0.0, 0.0]], "A", plane, &style),
        Err(LeaderError::NonFiniteCoordinate)
    );
    assert_eq!(
        build_leader(
            &[[0.0, 0.0, 0.0], [1.0, f64::INFINITY, 0.0]],
            "A",
            plane,
            &style
        ),
        Err(LeaderError::NonFiniteCoordinate)
    );

    // Negative / non-finite text_gap
    let pts = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]];
    assert_eq!(
        build_leader(
            &pts,
            "A",
            plane,
            &LeaderStyle {
                text_gap: -0.01,
                ..LeaderStyle::default()
            }
        ),
        Err(LeaderError::InvalidTextGap)
    );
    assert_eq!(
        build_leader(
            &pts,
            "A",
            plane,
            &LeaderStyle {
                text_gap: f64::NAN,
                ..LeaderStyle::default()
            }
        ),
        Err(LeaderError::InvalidTextGap)
    );

    // Invalid height, arrow size, landing length, empty text, empty style/font, bad plane
    assert_eq!(
        build_leader(
            &pts,
            "A",
            plane,
            &LeaderStyle {
                text_height: 0.0,
                ..LeaderStyle::default()
            }
        ),
        Err(LeaderError::InvalidTextHeight)
    );
    assert_eq!(
        build_leader(
            &pts,
            "A",
            plane,
            &LeaderStyle {
                arrow_size: -1.0,
                ..LeaderStyle::default()
            }
        ),
        Err(LeaderError::InvalidArrowSize)
    );
    assert_eq!(
        build_leader(
            &pts,
            "A",
            plane,
            &LeaderStyle {
                landing_length: -0.5,
                ..LeaderStyle::default()
            }
        ),
        Err(LeaderError::InvalidLandingLength)
    );
    assert_eq!(
        build_leader(&pts, "   \n\t ", plane, &style),
        Err(LeaderError::EmptyText)
    );
    assert_eq!(
        build_leader(
            &pts,
            "A",
            plane,
            &LeaderStyle {
                style_name: " ".to_owned(),
                ..LeaderStyle::default()
            }
        ),
        Err(LeaderError::InvalidStyleName)
    );
    assert_eq!(
        build_leader(
            &pts,
            "A",
            plane,
            &LeaderStyle {
                font_name: "".to_owned(),
                ..LeaderStyle::default()
            }
        ),
        Err(LeaderError::InvalidFontName)
    );
    assert_eq!(
        build_leader(
            &pts,
            "A",
            LeaderPlane {
                x_axis: [0.0, 0.0, 0.0],
                ..LeaderPlane::WORLD_TOP
            },
            &style
        ),
        Err(LeaderError::InvalidPlane)
    );
}

#[test]
fn horizontal_small_negative_projection_and_encoder_roundtrip_guards() {
    let horiz = LeaderStyle {
        text_gap: 1.0,
        landing_mode: LandingMode::Horizontal,
        landing_length: 1.0,
        ..LeaderStyle::default()
    };

    // Small negative X component (-5e-13) still points left (-X).
    let neg_x = build_leader(
        &[[0.0, 0.0, 0.0], [-5e-13, 1.0, 0.0]],
        "NegX",
        LeaderPlane::WORLD_TOP,
        &horiz,
    )
    .expect("small negative X");
    assert!(neg_x.landing_end[0] < neg_x.last_point[0]);
    assert!(neg_x.text_attachment_point[0] < neg_x.landing_end[0]);

    // Exact zero X component falls back deterministically to +X.
    let zero_x = build_leader(
        &[[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        "ZeroX",
        LeaderPlane::WORLD_TOP,
        &horiz,
    )
    .expect("zero X");
    assert!(zero_x.landing_end[0] > zero_x.last_point[0]);

    // Tampered derived field cannot be encoded.
    let mut tampered = zero_x.clone();
    tampered.text_attachment_point = [0.0, 0.0, 0.0];
    assert_eq!(
        encode_leader_record_v1(&tampered),
        Err(LeaderError::InvalidRecord)
    );
}
