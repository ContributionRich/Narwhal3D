//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for exact linear dimension math, exact curve/edge
//! endpoint extraction, annotation style formatting, and lossless round-trip (#958).

use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::FRAC_PI_4;

use narwhal_pure_core::dim_linear::{
    compute_linear_dimension, decode_document_table, decode_record, encode_document_table,
    encode_record, extract_exact_endpoints, AnnotationStyle, AnnotationStyleTable, DimLinearError,
    DimOrientation, DimPlane, ExactObjectSource,
};
use narwhal_pure_core::unitformat::DisplayMode;

#[test]
fn points_above_and_right_decide_horizontal_and_vertical() {
    let style = AnnotationStyle::default_style();

    let horiz = compute_linear_dimension(
        &DimPlane::WORLD_TOP,
        [0.0, 0.0, 0.0],
        [30.0, 40.0, 0.0],
        [15.0, 60.0, 0.0],
        &style,
        "Default",
    )
    .expect("horizontal linear dimension");
    assert_eq!(horiz.orientation, DimOrientation::Horizontal);
    assert_eq!(horiz.measured_value, 30.0);
    assert_eq!(horiz.formatted_text().expect("format"), "30.00");

    let vert = compute_linear_dimension(
        &DimPlane::WORLD_TOP,
        [0.0, 0.0, 0.0],
        [30.0, 40.0, 0.0],
        [50.0, 20.0, 0.0],
        &style,
        "Default",
    )
    .expect("vertical linear dimension");
    assert_eq!(vert.orientation, DimOrientation::Vertical);
    assert_eq!(vert.measured_value, 40.0);
    assert_eq!(vert.formatted_text().expect("format"), "40.00");
}

#[test]
fn exact_line_object_measures_12_point_5() {
    let (p1, p2) = extract_exact_endpoints(&ExactObjectSource::Line {
        start: [0.0, 0.0, 0.0],
        end: [12.5, 0.0, 0.0],
    })
    .expect("line endpoints");
    let mut style = AnnotationStyle::default_style();
    style.precision = 1;
    let dim = compute_linear_dimension(
        &DimPlane::WORLD_TOP,
        p1,
        p2,
        [6.25, 5.0, 0.0],
        &style,
        "Default",
    )
    .expect("line dimension");
    assert_eq!(dim.orientation, DimOrientation::Horizontal);
    assert_eq!(dim.measured_value, 12.5);
    assert_eq!(dim.formatted_text().expect("format"), "12.5");
}

#[test]
fn exact_nurbs_and_analytic_arc_edges_never_use_mesh_proxy() {
    // Cubic Bezier NURBS curve from (1, 2, 0) to (13.75, 6.25, 0)
    let nurbs_src = ExactObjectSource::NurbsCurve {
        order: 4,
        knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        cvs: vec![
            1.0, 2.0, 0.0, 1.0, 4.0, 8.0, 0.0, 1.0, 10.0, -3.0, 0.0, 1.0, 13.75, 6.25, 0.0, 1.0,
        ],
        rational: false,
        trim_domain: None,
    };
    let (n1, n2) = extract_exact_endpoints(&nurbs_src).expect("exact NURBS endpoints");
    assert!((n1[0] - 1.0).abs() <= 1e-12);
    assert!((n1[1] - 2.0).abs() <= 1e-12);
    assert!((n2[0] - 13.75).abs() <= 1e-12);
    assert!((n2[1] - 6.25).abs() <= 1e-12);

    let style = AnnotationStyle::default_style();
    let nurbs_dim = compute_linear_dimension(
        &DimPlane::WORLD_TOP,
        n1,
        n2,
        [7.0, 12.0, 0.0],
        &style,
        "Default",
    )
    .expect("NURBS horizontal dim");
    assert_eq!(nurbs_dim.orientation, DimOrientation::Horizontal);
    assert!((nurbs_dim.measured_value - 12.75).abs() <= 1e-12);

    // Analytic circular arc of radius 10 from 0 to pi/3
    let arc_src = ExactObjectSource::CircularArc {
        plane: DimPlane::WORLD_TOP,
        radius: 10.0,
        start_angle: 0.0,
        end_angle: std::f64::consts::FRAC_PI_3,
    };
    let (a1, a2) = extract_exact_endpoints(&arc_src).expect("analytic arc endpoints");
    let arc_dim = compute_linear_dimension(
        &DimPlane::WORLD_TOP,
        a1,
        a2,
        [15.0, 4.0, 0.0],
        &style,
        "Default",
    )
    .expect("arc vertical dim");
    assert_eq!(arc_dim.orientation, DimOrientation::Vertical);
    let expected_dy = 10.0 * (std::f64::consts::FRAC_PI_3).dsin();
    let rel = (arc_dim.measured_value - expected_dy).abs() / expected_dy;
    assert!(rel <= 1e-12);

    // Mesh proxy must fail explicitly
    let err = extract_exact_endpoints(&ExactObjectSource::DisplayMeshProxy)
        .expect_err("tessellation proxy must be rejected");
    assert_eq!(err, DimLinearError::TessellationNotAllowed);

    // Trimmed B-rep edge on a backing NURBS curve from x=0..100 with trim [0.25, 0.75] measures 50
    let trimmed_edge = ExactObjectSource::NurbsCurve {
        order: 2,
        knots: vec![0.0, 1.0],
        cvs: vec![0.0, 0.0, 0.0, 1.0, 100.0, 0.0, 0.0, 1.0],
        rational: false,
        trim_domain: Some([0.25, 0.75]),
    };
    let (t1, t2) = extract_exact_endpoints(&trimmed_edge).expect("trimmed edge endpoints");
    let trimmed_dim = compute_linear_dimension(
        &DimPlane::WORLD_TOP,
        t1,
        t2,
        [50.0, 10.0, 0.0],
        &style,
        "Default",
    )
    .expect("trimmed edge dim");
    assert!((trimmed_dim.measured_value - 50.0).abs() <= 1e-12);
}

#[test]
fn rotated_cplane_45_deg_stores_exact_unrounded_cplane_projection() {
    let cplane = DimPlane::rotated_z([0.0, 0.0, 0.0], FRAC_PI_4).expect("45 deg CPlane");
    let style = AnnotationStyle {
        name: "Display2".to_owned(),
        display_mode: DisplayMode::Decimal,
        precision: 2,
        ..AnnotationStyle::default_style()
    };

    // Place dimension line above along CPlane +Y so orientation is Horizontal along CPlane X.
    let loc_above = cplane.unproject([3.5, 5.0, 0.0]).expect("loc above");
    let dim_h = compute_linear_dimension(
        &cplane,
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        loc_above,
        &style,
        "Default",
    )
    .expect("horizontal on rotated CPlane");
    assert_eq!(dim_h.orientation, DimOrientation::Horizontal);

    let expected = 10.0 * FRAC_PI_4.dcos(); // 7.0710678118654755, NOT world 10.0
    let rel_err = (dim_h.measured_value - expected).abs() / expected;
    assert!(
        rel_err <= 1e-9,
        "stored value {} must match exact closed form {} within 1e-9 relative (rel_err={})",
        dim_h.measured_value,
        expected,
        rel_err
    );
    // Display formatting rounds at format time only; stored value stays exact.
    assert_eq!(dim_h.formatted_text().expect("formatted"), "7.07");
    assert!((dim_h.measured_value - 7.07).abs() > 1e-3);

    // Place dimension line to the right along CPlane +X so orientation is Vertical along CPlane Y.
    let loc_right = cplane.unproject([12.0, -3.5, 0.0]).expect("loc right");
    let dim_v = compute_linear_dimension(
        &cplane,
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        loc_right,
        &style,
        "Default",
    )
    .expect("vertical on rotated CPlane");
    assert_eq!(dim_v.orientation, DimOrientation::Vertical);
    let rel_err_v = (dim_v.measured_value - expected).abs() / expected;
    assert!(rel_err_v <= 1e-9);
}

#[test]
fn save_and_reopen_round_trip_keeps_dimension_style_and_exact_value() {
    let cplane = DimPlane::rotated_z([5.0, -3.0, 2.0], FRAC_PI_4).expect("cplane");
    let mut table = AnnotationStyleTable::new();
    let imperial = AnnotationStyle {
        name: "ArchFeetInch".to_owned(),
        display_mode: DisplayMode::FeetInch,
        precision: 16,
        text_height: 3.5,
        dim_scale: 2.0,
        arrow_size: 2.0,
        ext_offset: 0.75,
        ext_extension: 1.25,
        prefix: "".to_owned(),
        suffix: " typ".to_owned(),
    };
    table.insert(imperial.clone()).expect("insert style");

    let loc = cplane.unproject([4.0, 9.0, 0.0]).expect("loc");
    let dim = compute_linear_dimension(
        &cplane,
        [5.0, -3.0, 2.0],
        [15.0, -3.0, 2.0],
        loc,
        &imperial,
        "Drafting",
    )
    .expect("compute dim");

    let single_bytes = encode_record(&dim).expect("encode record");
    let decoded_single = decode_record(&single_bytes).expect("decode record");
    assert_eq!(decoded_single, dim);
    assert_eq!(
        decoded_single.measured_value.to_bits(),
        dim.measured_value.to_bits()
    );

    let table_bytes =
        encode_document_table(&table, std::slice::from_ref(&dim)).expect("encode table");
    let (decoded_table, decoded_dims) = decode_document_table(&table_bytes).expect("decode table");
    assert_eq!(decoded_table, table);
    assert_eq!(decoded_dims.len(), 1);
    assert_eq!(decoded_dims[0], dim);
    assert_eq!(decoded_dims[0].style.name, "ArchFeetInch");
    assert_eq!(
        decoded_dims[0].measured_value.to_bits(),
        dim.measured_value.to_bits()
    );
    assert_eq!(
        decoded_dims[0].formatted_text().expect("fmt"),
        "7 1/16\" typ"
    );

    // Truncated bytes must fail closed
    assert!(decode_record(&single_bytes[..single_bytes.len() - 1]).is_err());
    assert!(decode_document_table(&table_bytes[..table_bytes.len() - 1]).is_err());

    // Tampered measurement must fail validation
    let mut forged = dim.clone();
    forged.measured_value = 1.0;
    assert!(forged.validate().is_err());

    // Unformattable measurement (exceeding 28-digit unitformat limit) must fail at creation
    let overflow = compute_linear_dimension(
        &DimPlane::WORLD_TOP,
        [0.0, 0.0, 0.0],
        [1e27, 0.0, 0.0],
        [1e26, 10.0, 0.0],
        &AnnotationStyle::default_style(),
        "Default",
    );
    assert!(overflow.is_err());

    // Padded style names must be rejected
    let mut padded = AnnotationStyle::default_style();
    padded.name = " Draft ".to_owned();
    assert!(table.insert(padded).is_err());
}
