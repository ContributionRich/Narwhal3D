//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `narwhal_pure_core::text_annotation` (Issue #964).

use narwhal_pure_core::text_annotation::{
    parse_height_in_model_units, parse_scriptable_text, resolve_font, CPlaneFrame,
    ExportRepresentationKind, MaskColor, TextAnnotation, TextAnnotationError, TextAnnotationSpec,
    TextFrame, TextMask, TextStyle, PACKAGED_DEFAULT_FONT, TEXT_ANNOTATION_SCHEMA_VERSION,
};

fn default_spec(raw_text: &str) -> TextAnnotationSpec {
    TextAnnotationSpec {
        raw_text: raw_text.to_owned(),
        style: TextStyle::default(),
        height_override: None,
        requested_font: PACKAGED_DEFAULT_FONT.to_owned(),
        mask: TextMask::default(),
        frame: TextFrame::None,
        cplane: CPlaneFrame::WORLD_TOP,
        location: [0.0, 0.0, 0.0],
        model_unit: "Millimeters".to_owned(),
    }
}

#[test]
fn multiline_a_newline_b_produces_two_lines() {
    let ann = TextAnnotation::build(default_spec("A\nB"), &[]).expect("valid multi-line text");
    assert_eq!(ann.lines.len(), 2);
    assert_eq!(ann.lines, vec!["A".to_owned(), "B".to_owned()]);
    assert_eq!(ann.layout.lines, vec!["A".to_owned(), "B".to_owned()]);
    assert_eq!(ann.layout.line_widths.len(), 2);
}

#[test]
fn scriptable_text_parses_quotes_newlines_braces_and_backslashes() {
    let parsed = parse_scriptable_text(r#""Line \"1\"\n\{Braced\}\\End""#)
        .expect("scriptable escapes parse cleanly");
    assert_eq!(parsed, "Line \"1\"\n{Braced}\\End");

    let unquoted = parse_scriptable_text(r#"A\nB\{1\}"#).expect("unquoted escapes parse cleanly");
    assert_eq!(unquoted, "A\nB{1}");

    let ann = TextAnnotation::build(default_spec(&unquoted), &[]).expect("build from scriptable");
    assert_eq!(ann.lines, vec!["A".to_owned(), "B{1}".to_owned()]);

    assert!(matches!(
        parse_scriptable_text(r#""unterminated"#),
        Err(TextAnnotationError::UnterminatedQuote)
    ));
    assert!(matches!(
        parse_scriptable_text(r#"trailing\"#),
        Err(TextAnnotationError::TrailingBackslash)
    ));
    assert!(matches!(
        parse_scriptable_text(r#"bad\xescape"#),
        Err(TextAnnotationError::InvalidEscape { .. })
    ));
}

#[test]
fn height_five_mm_gives_cap_height_five_and_scales_with_model_units() {
    let mm_height = parse_height_in_model_units("5 mm", "Millimeters").expect("5 mm in mm");
    assert!((mm_height - 5.0).abs() < 1e-12);

    let mut spec = default_spec("Height Test");
    spec.style = TextStyle {
        name: "Notes".to_owned(),
        default_height: 2.5,
        default_font: PACKAGED_DEFAULT_FONT.to_owned(),
        line_spacing_factor: 1.25,
    };
    spec.height_override = Some(mm_height);
    let ann = TextAnnotation::build(spec, &[]).expect("override height builds");
    assert!((ann.cap_height - 5.0).abs() < 1e-12);
    assert!((ann.layout.cap_height - 5.0).abs() < 1e-12);

    // Without override, style default height applies.
    let mut default_only = default_spec("Default Height");
    default_only.style.default_height = 3.75;
    default_only.height_override = None;
    let ann_default = TextAnnotation::build(default_only, &[]).expect("style default height");
    assert!((ann_default.cap_height - 3.75).abs() < 1e-12);

    // Model unit scaling: 5 mm in Centimeters is 0.5 cm; 5 mm in Meters is 0.005 m.
    let cm_height = parse_height_in_model_units("5 mm", "Centimeters").expect("5 mm in cm");
    assert!((cm_height - 0.5).abs() < 1e-12);

    let m_height = parse_height_in_model_units("5 mm", "Meters").expect("5 mm in m");
    assert!((m_height - 0.005).abs() < 1e-12);

    let inch_height = parse_height_in_model_units("1 in", "Millimeters").expect("1 in in mm");
    assert!((inch_height - 25.4).abs() < 1e-12);
}

#[test]
fn missing_font_falls_back_to_packaged_default_and_reports_diagnostic() {
    let missing = resolve_font("NonExistent CAD Font", &["Available Host Font"])
        .expect("fallback succeeds without host font");
    assert_eq!(missing.requested_font, "NonExistent CAD Font");
    assert_eq!(missing.resolved_font, PACKAGED_DEFAULT_FONT);
    assert!(missing.used_fallback);
    let diag = missing
        .diagnostic
        .as_deref()
        .expect("fallback must emit diagnostic");
    assert!(diag.contains("NonExistent CAD Font"));
    assert!(diag.contains(PACKAGED_DEFAULT_FONT));

    let available = resolve_font("available host font", &["Available Host Font"])
        .expect("case-insensitive host font match");
    assert_eq!(available.resolved_font, "Available Host Font");
    assert!(!available.used_fallback);
    assert!(available.diagnostic.is_none());

    // Build annotation with empty host font list and missing font name.
    let mut spec = default_spec("Fallback");
    spec.requested_font = "Missing Display Face".to_owned();
    let ann = TextAnnotation::build(spec, &[]).expect("build uses packaged fallback");
    assert!(ann.font_resolution.used_fallback);
    assert_eq!(ann.font_resolution.resolved_font, PACKAGED_DEFAULT_FONT);
    assert!(ann.font_resolution.diagnostic.is_some());
}

#[test]
fn cplane_placement_mask_frame_and_structured_export_invariants() {
    let tilted_plane = CPlaneFrame {
        origin: [10.0, 20.0, 30.0],
        x_axis: [0.0, 1.0, 0.0],
        y_axis: [0.0, 0.0, 1.0],
        z_axis: [1.0, 0.0, 0.0],
    };
    let mut spec = default_spec("A\nB");
    spec.cplane = tilted_plane;
    spec.location = [10.0, 20.0, 30.0];
    spec.height_override = Some(5.0);
    spec.mask = TextMask {
        enabled: true,
        margin: 1.0,
        color: MaskColor::Rgba([255, 250, 230, 255]),
        border: true,
    };
    spec.frame = TextFrame::Capsule;

    let ann = TextAnnotation::build(spec, &[]).expect("valid tilted plane annotation");
    assert_eq!(
        ann.representation,
        ExportRepresentationKind::StructuredTextEntity
    );
    assert!(ann.is_structured_text_entity());
    assert!(ann.layout.mask_bounds_local.is_some());
    assert!(ann.layout.frame_bounds_local.is_some());

    // Verify DXF and PDF exports remain structured text entities (0 exploded curves).
    let dxf = ann.to_dxf_entity();
    assert_eq!(dxf.entity_type, "MTEXT");
    assert_eq!(dxf.exploded_curves, 0);
    assert_eq!(dxf.text, "A\\PB");
    assert!((dxf.cap_height - 5.0).abs() < 1e-12);
    assert_eq!(dxf.normal, [1.0, 0.0, 0.0]);
    assert!(dxf.has_mask);
    assert_eq!(dxf.frame, TextFrame::Capsule);

    let pdf = ann.to_pdf_entity();
    assert_eq!(pdf.operator_kind, "BT_TEXT_ET");
    assert_eq!(pdf.exploded_curves, 0);
    assert_eq!(pdf.lines, vec!["A".to_owned(), "B".to_owned()]);
}

#[test]
fn serialization_roundtrip_keeps_all_properties_intact() {
    let mut spec = default_spec("Line=1\\slash\nLine 2");
    spec.style = TextStyle {
        name: "Callout=Style".to_owned(),
        default_height: 3.0,
        default_font: "Ubuntu Light".to_owned(),
        line_spacing_factor: 1.4,
    };
    spec.height_override = Some(5.0);
    spec.requested_font = "Missing Custom Font".to_owned();
    spec.mask = TextMask {
        enabled: true,
        margin: 1.25,
        color: MaskColor::Rgba([12, 34, 56, 200]),
        border: true,
    };
    spec.frame = TextFrame::Rectangle;
    spec.cplane = CPlaneFrame {
        origin: [1.0, 2.0, 3.0],
        x_axis: [0.0, 1.0, 0.0],
        y_axis: [-1.0, 0.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    spec.location = [4.5, -2.25, 9.0];
    spec.model_unit = "Millimeters".to_owned();

    let original = TextAnnotation::build(spec, &[]).expect("build original");
    assert_eq!(original.schema_version, TEXT_ANNOTATION_SCHEMA_VERSION);
    let wire = original.to_wire_string().expect("serialize");
    let reopened = TextAnnotation::from_wire_string(&wire).expect("deserialize");
    assert_eq!(reopened, original);
    assert_eq!(reopened.lines, original.lines);
    assert_eq!(reopened.style, original.style);
    assert_eq!(reopened.height_override, Some(5.0));
    assert!((reopened.cap_height - 5.0).abs() < 1e-12);
    assert_eq!(reopened.font_resolution, original.font_resolution);
    assert_eq!(reopened.mask, original.mask);
    assert_eq!(reopened.frame, TextFrame::Rectangle);
}

#[test]
fn rejects_degenerate_nonfinite_and_invalid_inputs_without_panicking() {
    // Non-finite location
    let mut bad_loc = default_spec("Hi");
    bad_loc.location = [f64::NAN, 0.0, 0.0];
    assert!(matches!(
        TextAnnotation::build(bad_loc, &[]),
        Err(TextAnnotationError::NonFinite { field: "location" })
    ));

    // Non-positive height override
    let mut bad_h = default_spec("Hi");
    bad_h.height_override = Some(0.0);
    assert!(matches!(
        TextAnnotation::build(bad_h, &[]),
        Err(TextAnnotationError::InvalidHeight { .. })
    ));

    let mut inf_h = default_spec("Hi");
    inf_h.height_override = Some(f64::INFINITY);
    assert!(matches!(
        TextAnnotation::build(inf_h, &[]),
        Err(TextAnnotationError::NonFinite {
            field: "height_override"
        })
    ));

    // Empty / whitespace text
    assert!(matches!(
        TextAnnotation::build(default_spec("   \n  "), &[]),
        Err(TextAnnotationError::EmptyText)
    ));

    // Degenerate / non-orthogonal plane
    let mut bad_plane = default_spec("Hi");
    bad_plane.cplane = CPlaneFrame {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [1.0, 0.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    assert!(matches!(
        TextAnnotation::build(bad_plane, &[]),
        Err(TextAnnotationError::InvalidPlane { .. })
    ));

    let mut zero_plane = default_spec("Hi");
    zero_plane.cplane = CPlaneFrame {
        origin: [0.0; 3],
        x_axis: [0.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    assert!(matches!(
        TextAnnotation::build(zero_plane, &[]),
        Err(TextAnnotationError::InvalidPlane { .. })
    ));

    // Negative mask margin
    let mut bad_margin = default_spec("Hi");
    bad_margin.mask.enabled = true;
    bad_margin.mask.margin = -0.5;
    assert!(matches!(
        TextAnnotation::build(bad_margin, &[]),
        Err(TextAnnotationError::InvalidMargin { .. })
    ));

    // Invalid height specs
    assert!(matches!(
        parse_height_in_model_units("-5 mm", "Millimeters"),
        Err(TextAnnotationError::InvalidHeight { .. })
    ));
    assert!(matches!(
        parse_height_in_model_units("NaN", "Millimeters"),
        Err(TextAnnotationError::NonFinite { field: "height" })
    ));
    assert!(matches!(
        parse_height_in_model_units("5 mm", "BogusUnits"),
        Err(TextAnnotationError::InvalidUnit { .. })
    ));
    assert!(matches!(
        TextAnnotation::from_wire_string("BAD_HEADER\n"),
        Err(TextAnnotationError::MalformedWireData { .. })
    ));
}

#[test]
fn coderabbit_regressions_diagonal_cplane_mtext_escaping_and_wire_guards() {
    // 1. 45-degree diagonal CPlane round-trip is exact without 1-ULP drift, and PDF keeps orientation.
    let mut diag_spec = default_spec("A\\P B\n{C}");
    diag_spec.cplane = CPlaneFrame {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 1.0, 0.0],
        y_axis: [-1.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    let ann = TextAnnotation::build(diag_spec, &[]).expect("45-deg CPlane builds");
    let wire = ann.to_wire_string().expect("serialize");
    let reopened = TextAnnotation::from_wire_string(&wire).expect("reopen");
    assert_eq!(reopened, ann);
    let pdf = ann.to_pdf_entity();
    assert_eq!(pdf.x_direction, ann.cplane.x_axis);
    assert_eq!(pdf.y_direction, ann.cplane.y_axis);
    assert_eq!(pdf.normal, ann.cplane.z_axis);

    // 2. MTEXT escapes literal backslashes and braces before joining lines with \P.
    let dxf = ann.to_dxf_entity();
    assert_eq!(dxf.text, r#"A\\P B\P\{C\}"#);

    // 3. Trailing data after footer is rejected.
    let bad_wire = format!("{wire}extra=line\n");
    assert!(matches!(
        TextAnnotation::from_wire_string(&bad_wire),
        Err(TextAnnotationError::MalformedWireData { .. })
    ));

    // 4. Tampered saved font metadata is rejected.
    let tampered_font = wire.replace("resolved_font=Inter", "resolved_font=Ubuntu Light");
    assert!(matches!(
        TextAnnotation::from_wire_string(&tampered_font),
        Err(TextAnnotationError::MalformedWireData { .. })
    ));

    // 5. Quoted 16,384 escaped backslashes fit MAX_TEXT_BYTES.
    let max_backslashes = format!("\"{}\"", "\\\\".repeat(16_384));
    let decoded = parse_scriptable_text(&max_backslashes).expect("16384 escaped backslashes fit");
    assert_eq!(decoded.len(), 16_384);

    // 6. Exact byte offsets on invalid escape and NUL.
    assert!(matches!(
        parse_scriptable_text("  \"é\\x\""),
        Err(TextAnnotationError::InvalidEscape { position: 5, .. })
    ));
    assert!(matches!(
        parse_scriptable_text("A\0B"),
        Err(TextAnnotationError::InvalidEscape { position: 1, .. })
    ));

    // 7. Nearly perpendicular CPlane returns truly orthogonal Y.
    let near = CPlaneFrame {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [5.0e-7, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    }
    .validated()
    .expect("within tolerance");
    let dot_xy = near.x_axis[0] * near.y_axis[0]
        + near.x_axis[1] * near.y_axis[1]
        + near.x_axis[2] * near.y_axis[2];
    assert!(dot_xy.abs() < 1e-14);
}

#[test]
fn rejects_empty_and_whitespace_style_names_and_checks_wide_glyph_widths() {
    for empty_name in ["", "   \t "] {
        let style = TextStyle {
            name: empty_name.to_owned(),
            ..Default::default()
        };
        assert!(matches!(
            style.validate(),
            Err(TextAnnotationError::InvalidStyleName)
        ));

        let mut spec = default_spec("Sample");
        spec.style = style;
        assert!(matches!(
            TextAnnotation::build(spec, &[]),
            Err(TextAnnotationError::InvalidStyleName)
        ));
    }

    // Empty font names remain allowed and fall back to the packaged default font.
    let mut empty_font_spec = default_spec("Sample");
    empty_font_spec.style.default_font = String::new();
    empty_font_spec.requested_font = String::new();
    let ann_empty_font =
        TextAnnotation::build(empty_font_spec, &[]).expect("empty font falls back");
    assert_eq!(
        ann_empty_font.font_resolution.resolved_font,
        PACKAGED_DEFAULT_FONT
    );
    assert!(ann_empty_font.font_resolution.used_fallback);

    // Wire deserialization refuses an empty resolved_font via the name check.
    let valid_wire = ann_empty_font.to_wire_string().expect("serialize");
    let empty_resolved_wire = valid_wire.replace("resolved_font=Inter", "resolved_font=");
    assert!(matches!(
        TextAnnotation::from_wire_string(&empty_resolved_wire),
        Err(TextAnnotationError::InvalidFontName)
    ));

    // Exact 0.85 * cap_height advance factor for each of m, w, M, W.
    let mut wide_spec = default_spec("m\nw\nM\nW");
    wide_spec.height_override = Some(10.0);
    let wide = TextAnnotation::build(wide_spec, &[]).expect("wide glyphs build");
    assert_eq!(wide.layout.line_widths.len(), 4);
    for (idx, &w) in wide.layout.line_widths.iter().enumerate() {
        assert!(
            (w - 8.5).abs() < 1e-12,
            "line {idx} width expected 8.5, got {w}"
        );
    }
    assert!((wide.layout.text_width - 8.5).abs() < 1e-12);
    assert!((wide.layout.text_bounds_local.max_x - 8.5).abs() < 1e-12);

    let mut combined_spec = default_spec("mwMW");
    combined_spec.height_override = Some(2.0);
    let combined = TextAnnotation::build(combined_spec, &[]).expect("combined wide glyphs build");
    assert!((combined.layout.line_widths[0] - 6.8).abs() < 1e-12);
    assert!((combined.layout.text_width - 6.8).abs() < 1e-12);
}
