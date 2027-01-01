// SPDX-License-Identifier: GPL-3.0-or-later
//! Text, leaders, dimensions and hatches: created and edited as one Undo record each,
//! kept exact, saved and reopened.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::annotation::{
    AnnotationKind, AnnotationPlane, DimensionKind, HatchSettings, TextMask, ALIGN_LEFT, ALIGN_TOP,
    DEFAULT_DIM_STYLE, SOLID_PATTERN,
};
use narwhal_host_document::testing::write_structures_fixture;
use narwhal_host_document::{build, Document, Id};
use std::sync::Arc;

fn square(x0: f64, y0: f64, side: f64, z: f64) -> Arc<[u8]> {
    let (x1, y1) = (x0 + side, y0 + side);
    build::nurbs_curve(
        3,
        false,
        2,
        5,
        &[x0, y0, z, x1, y0, z, x1, y1, z, x0, y1, z, x0, y0, z],
        &[0.0, 1.0, 2.0, 3.0, 4.0],
    )
    .unwrap()
}

fn circle(cx: f64, cy: f64, r: f64) -> Arc<[u8]> {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let mut cv = Vec::new();
    for (i, (x, y)) in [
        (1.0, 0.0),
        (1.0, 1.0),
        (0.0, 1.0),
        (-1.0, 1.0),
        (-1.0, 0.0),
        (-1.0, -1.0),
        (0.0, -1.0),
        (1.0, -1.0),
        (1.0, 0.0),
    ]
    .iter()
    .enumerate()
    {
        let wt = if i % 2 == 1 { w } else { 1.0 };
        cv.extend_from_slice(&[(cx + r * x) * wt, (cy + r * y) * wt, 0.0, wt]);
    }
    build::nurbs_curve(
        3,
        true,
        3,
        9,
        &cv,
        &[0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
    )
    .unwrap()
}

fn one(
    doc: &mut Document,
    name: &str,
    f: impl FnOnce(&mut narwhal_host_document::Transaction) -> Id,
) -> Id {
    let before = doc.undo_count();
    let mut t = doc.begin(name);
    let id = f(&mut t);
    assert!(t.commit());
    assert_eq!(doc.undo_count(), before + 1, "{name} is one Undo record");
    id
}

fn reopen(doc: &mut Document, s: &Scratch, name: &str) -> Document {
    let path = s.file(name);
    doc.save_3dm(&path).unwrap();
    Document::open_3dm(&path).unwrap()
}

#[test]
fn text_dot_preserves_anchor_and_text_after_reopen() {
    use narwhal_host_document::display::{AnnotationKind, DisplayGeometry};
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("text-dot");
    let mut doc = Document::new().unwrap();
    let id = one(&mut doc, "EvaluatePt", |t| {
        t.add_text_dot([1.5, -2., 3.], "1.5,-2,3").unwrap()
    });
    let again = reopen(&mut doc, &s, "dot.3dm");
    for d in [&doc, &again] {
        let DisplayGeometry::Annotation(dot) = d.display(id).unwrap() else {
            panic!("missing dot");
        };
        assert_eq!(dot.kind, AnnotationKind::TextDot);
        assert_eq!(dot.text, "1.5,-2,3");
        assert_eq!(dot.points, [[1.5, -2., 3.]]);
    }
}

#[test]
fn text_and_leader_use_the_current_style_left_top_and_edit_with_undo() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-text");
    let mut doc = Document::new().unwrap();
    let plane = AnnotationPlane {
        origin: [1.0, 2.0, 3.0],
        ..AnnotationPlane::WORLD_XY
    };
    let text = one(&mut doc, "Text", |t| {
        t.add_text("Hello", None, &plane).unwrap()
    });
    let leader = one(&mut doc, "Leader", |t| {
        t.add_leader(
            &[[0.0; 3], [5.0, 5.0, 0.0], [10.0, 5.0, 0.0]],
            "Note",
            &plane,
        )
        .unwrap()
    });
    let info = doc.annotation_info(text).unwrap();
    assert_eq!(
        (info.kind, info.text.as_str()),
        (AnnotationKind::Text, "Hello")
    );
    assert_eq!(
        doc.current_dim_style(),
        Id::NIL,
        "a new document has no style of its own"
    );
    assert_eq!(
        info.dim_style, DEFAULT_DIM_STYLE,
        "so a text uses openNURBS' default style"
    );
    assert_eq!(info.alignment, (ALIGN_LEFT, ALIGN_TOP));
    assert_eq!(
        doc.annotation_info(leader).unwrap().kind,
        AnnotationKind::Leader
    );

    let mut t = doc.begin("EditText");
    t.set_annotation_text(text, "World").unwrap();
    assert!(t.commit());
    assert_eq!(doc.annotation_info(text).unwrap().text, "World");
    let again = reopen(&mut doc, &s, "text.3dm");
    assert_eq!(again.annotation_info(text).unwrap().text, "World");
    assert_eq!(again.annotation_info(leader).unwrap().text, "Note");
    doc.undo().unwrap();
    assert_eq!(
        doc.annotation_info(text).unwrap().text,
        "Hello",
        "Undo restores the text"
    );

    // A file's current style (Mech, text height 3.5) is the one a new text uses.
    let fixture = s.file("structures.3dm");
    write_structures_fixture(&fixture).unwrap();
    let mut styled = Document::open_3dm(&fixture).unwrap();
    let mech = styled.current_dim_style();
    assert_eq!(
        styled
            .dim_styles()
            .iter()
            .find(|d| d.id == mech)
            .unwrap()
            .text_height,
        3.5
    );
    let t2 = one(&mut styled, "Text", |t| {
        t.add_text("Shop", None, &AnnotationPlane::WORLD_XY)
            .unwrap()
    });
    let reopened = reopen(&mut styled, &s, "styled.3dm");
    assert_eq!(reopened.annotation_info(t2).unwrap().dim_style, mech);

    let mut t = doc.begin("Text");
    assert!(
        t.add_text("", None, &plane).is_err(),
        "an empty text is refused"
    );
    assert!(t.set_annotation_text(leader, "x").is_ok());
    assert!(
        t.add_leader(&[[0.0; 3]], "x", &plane).is_err(),
        "a leader needs two points"
    );
}

#[test]
fn dimensions_measure_their_defining_points_and_survive_save() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-dim");
    let mut doc = Document::new().unwrap();
    let p = AnnotationPlane::WORLD_XY;
    let cases = [
        (
            DimensionKind::Linear,
            [
                [0.0, 0.0, 0.0],
                [30.0, 4.0, 0.0],
                [15.0, 8.0, 0.0],
                [0.0; 3],
            ],
            30.0,
        ),
        (
            DimensionKind::Aligned,
            [[0.0, 0.0, 0.0], [3.0, 4.0, 0.0], [0.0, 5.0, 0.0], [0.0; 3]],
            5.0,
        ),
        (
            DimensionKind::Radius,
            [[1.0, 1.0, 0.0], [3.0, 1.0, 0.0], [4.0, 2.0, 0.0], [0.0; 3]],
            2.0,
        ),
        (
            DimensionKind::Diameter,
            [[1.0, 1.0, 0.0], [3.0, 1.0, 0.0], [4.0, 2.0, 0.0], [0.0; 3]],
            4.0,
        ),
        (
            DimensionKind::Angular,
            [
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [0.0, 10.0, 0.0],
                [5.0, 5.0, 0.0],
            ],
            std::f64::consts::FRAC_PI_2,
        ),
    ];
    let ids: Vec<Id> = cases
        .iter()
        .map(|(k, pts, _)| one(&mut doc, "Dim", |t| t.add_dimension(*k, pts, &p).unwrap()))
        .collect();
    let again = reopen(&mut doc, &s, "dims.3dm");
    for ((kind, _, expected), id) in cases.iter().zip(&ids) {
        for d in [&doc, &again] {
            let info = d.annotation_info(*id).unwrap();
            assert_eq!(info.kind, AnnotationKind::Dimension(*kind));
            assert!(
                (info.measurement - expected).abs() < 1e-9,
                "{kind:?}: {} != {expected}",
                info.measurement
            );
        }
    }
    let mut t = doc.begin("Dim");
    assert!(
        t.add_dimension(
            DimensionKind::Radius,
            &[[0.0; 3], [0.0; 3], [1.0, 0.0, 0.0], [0.0; 3]],
            &p
        )
        .is_err(),
        "a zero radius is refused"
    );
}

/// DimOrdinate (#1429): the X or Y distance of the feature from the base point, always
/// positive, kept as an ordinate dimension through save and reopen.
#[test]
fn ordinate_dimensions_measure_along_one_axis_and_survive_save() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-ord");
    let mut doc = Document::new().unwrap();
    let p = AnnotationPlane {
        origin: [1.0, 1.0, 0.0],
        ..AnnotationPlane::WORLD_XY
    };
    let base = [1.0, 1.0, 0.0];
    let cases = [
        (true, [8.0, 4.0, 0.0], [8.0, 9.0, 0.0], 7.0),
        (false, [8.0, 4.0, 0.0], [12.0, 4.0, 0.0], 3.0),
        (true, [-6.0, -2.0, 0.0], [-6.0, -9.0, 0.0], 7.0),
        // The axis given wins over the one the leader implies.
        (true, [8.0, 4.0, 0.0], [12.0, 4.0, 0.0], 7.0),
        (false, [8.0, 4.0, 0.0], [8.0, 9.0, 0.0], 3.0),
    ];
    let ids: Vec<Id> = cases
        .iter()
        .map(|(x, f, l, _)| {
            one(&mut doc, "DimOrdinate", |t| {
                t.add_ordinate_dimension(*x, [base, *f, *l], (1.0, 1.0), &p)
                    .unwrap()
            })
        })
        .collect();
    let again = reopen(&mut doc, &s, "ord.3dm");
    for ((_, f, _, expected), id) in cases.iter().zip(&ids) {
        for d in [&doc, &again] {
            let info = d.annotation_info(*id).unwrap();
            assert_eq!(
                info.kind,
                AnnotationKind::Dimension(DimensionKind::Ordinate)
            );
            assert!(
                (info.measurement - expected).abs() < 1e-12,
                "{} != {expected}",
                info.measurement
            );
            let q = info.points[1];
            assert!((0..3).all(|k| (q[k] - f[k]).abs() < 1e-12), "{q:?}");
        }
    }
}

#[test]
fn hatch_keeps_exact_boundaries_and_edits_pattern_scale_rotation() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-hatch");
    let fixture = s.file("structures.3dm");
    write_structures_fixture(&fixture).unwrap();
    let mut doc = Document::open_3dm(&fixture).unwrap();
    let (outer, hole) = (square(0.0, 0.0, 10.0, 0.0), circle(5.0, 5.0, 2.0));
    let h = one(&mut doc, "Hatch", |t| {
        t.add_hatch(&[&outer, &hole], &HatchSettings::default())
            .unwrap()
    });
    let info = doc.annotation_info(h).unwrap();
    assert_eq!(
        info.hatch,
        Some(HatchSettings {
            pattern: SOLID_PATTERN,
            rotation: 0.0,
            scale: 1.0
        })
    );
    assert_eq!(
        info.loop_classes,
        ["ON_NurbsCurve", "ON_NurbsCurve"],
        "boundaries stay exact curves"
    );
    let solid_again = reopen(&mut doc, &s, "solid.3dm");
    assert_eq!(
        solid_again
            .annotation_info(h)
            .unwrap()
            .hatch
            .unwrap()
            .pattern,
        SOLID_PATTERN
    );

    let grid = doc
        .hatch_patterns()
        .iter()
        .find(|p| p.name == "Grid")
        .unwrap()
        .id;
    let edited = HatchSettings {
        pattern: grid,
        rotation: 0.5,
        scale: 2.0,
    };
    let before = doc.undo_count();
    let mut t = doc.begin("HatchEdit");
    t.set_hatch(h, &edited).unwrap();
    assert!(t.commit());
    assert_eq!(doc.undo_count(), before + 1);
    let again = reopen(&mut doc, &s, "grid.3dm");
    assert_eq!(again.annotation_info(h).unwrap().hatch, Some(edited));
    assert_eq!(again.annotation_info(h).unwrap().loop_classes.len(), 2);
    doc.undo().unwrap();
    assert_eq!(
        doc.annotation_info(h).unwrap().hatch.unwrap().pattern,
        SOLID_PATTERN
    );

    let open =
        build::nurbs_curve(3, false, 2, 2, &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], &[0.0, 1.0]).unwrap();
    let lifted = square(2.0, 2.0, 1.0, 5.0);
    let mut t = doc.begin("Hatch");
    let d = HatchSettings::default();
    assert!(
        t.add_hatch(&[&open], &d).is_err(),
        "an open boundary is refused"
    );
    assert!(
        t.add_hatch(&[&outer, &open], &d).is_err(),
        "an open inner boundary is refused"
    );
    assert!(
        t.add_hatch(&[&outer, &lifted], &d).is_err(),
        "boundaries off the plane are refused"
    );
    assert!(
        t.add_hatch(
            &[&outer],
            &HatchSettings {
                pattern: Id([7; 16]),
                ..d
            }
        )
        .is_err(),
        "unknown pattern"
    );
    assert!(
        t.add_hatch(&[&outer], &HatchSettings { scale: 0.0, ..d })
            .is_err(),
        "zero scale"
    );
    assert!(t.set_hatch(h, &HatchSettings { scale: -1.0, ..d }).is_err());
}

#[test]
fn a_hatch_off_the_world_plane_stays_where_its_boundary_is() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-lift");
    let mut doc = Document::new().unwrap();
    let outer = square(20.0, 0.0, 10.0, 5.0);
    let h = one(&mut doc, "Hatch", |t| {
        t.add_hatch(&[&outer], &HatchSettings::default()).unwrap()
    });
    let again = reopen(&mut doc, &s, "lift.3dm");
    let (bbox, _, _) =
        narwhal_host_document::geometry_facts(&again.geometry_archive(h).unwrap()).unwrap();
    for (got, want) in bbox.iter().zip([20.0, 0.0, 5.0, 30.0, 10.0, 5.0]) {
        assert!((got - want).abs() < 1e-9, "hatch box {bbox:?}");
    }
}

#[test]
fn dimension_text_keeps_the_measurement_placeholder() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-dimtext");
    let mut doc = Document::new().unwrap();
    let pts = [[0.0; 3], [12.0, 0.0, 0.0], [6.0, 3.0, 0.0], [0.0; 3]];
    let d = one(&mut doc, "Dim", |t| {
        t.add_dimension(DimensionKind::Linear, &pts, &AnnotationPlane::WORLD_XY)
            .unwrap()
    });
    assert_eq!(
        doc.annotation_info(d).unwrap().text,
        "<>",
        "a new dimension shows its measurement"
    );
    one(&mut doc, "EditText", |t| {
        t.set_annotation_text(d, "<> TYP").unwrap();
        d
    });
    let again = reopen(&mut doc, &s, "dimtext.3dm");
    let info = again.annotation_info(d).unwrap();
    assert_eq!(info.text, "<> TYP");
    assert!(
        (info.measurement - 12.0).abs() < 1e-9,
        "the placeholder still measures"
    );
    doc.undo().unwrap();
    assert_eq!(doc.annotation_info(d).unwrap().text, "<>");
}

#[test]
fn text_starting_with_a_brace_is_plain_text() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-brace");
    let mut doc = Document::new().unwrap();
    let samples = ["{a}", "{\\rtf1 bold}", "{\\b x}", "x {y} \\par z"];
    let ids: Vec<Id> = samples
        .iter()
        .map(|t| {
            one(&mut doc, "Text", |tx| {
                tx.add_text(t, None, &AnnotationPlane::WORLD_XY).unwrap()
            })
        })
        .collect();
    let again = reopen(&mut doc, &s, "brace.3dm");
    for (t, id) in samples.iter().zip(&ids) {
        assert_eq!(
            again.annotation_info(*id).unwrap().text,
            *t,
            "kept as typed"
        );
    }
}

#[test]
fn a_text_keeps_its_own_height_through_save_edit_and_undo() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-height");
    let fixture = s.file("structures.3dm");
    write_structures_fixture(&fixture).unwrap();
    let mut doc = Document::open_3dm(&fixture).unwrap();
    let mech = doc.current_dim_style();
    let p = AnnotationPlane::WORLD_XY;
    let tall = one(&mut doc, "Text", |t| {
        t.add_text("Tall", Some(7.0), &p).unwrap()
    });
    let same = one(&mut doc, "Text", |t| {
        t.add_text("Same", Some(3.5), &p).unwrap()
    });
    let fresh = one(&mut doc, "Text", |t| {
        t.add_text("Fresh", Some(2.0), &p).unwrap()
    });
    one(&mut doc, "EditText", |t| {
        t.set_annotation_text(fresh, "Edited").unwrap();
        fresh
    });
    let again = reopen(&mut doc, &s, "height.3dm");
    let info = again.annotation_info(tall).unwrap();
    assert_eq!(
        (info.text_height_override, info.dim_style),
        (Some(7.0), mech),
        "own height over its style"
    );
    assert_eq!(
        again.annotation_info(same).unwrap().text_height_override,
        None,
        "the style's height is no override"
    );
    let edited = again.annotation_info(fresh).unwrap();
    assert_eq!(
        (edited.text.as_str(), edited.text_height_override),
        ("Edited", Some(2.0)),
        "an edit keeps the height"
    );
    // and survives a second save of the reopened file
    let mut again = again;
    let twice = reopen(&mut again, &s, "height2.3dm");
    assert_eq!(
        twice.annotation_info(tall).unwrap().text_height_override,
        Some(7.0)
    );
    let mut t = doc.begin("Text");
    assert!(t.add_text("x", Some(0.0), &p).is_err());
    assert!(t.add_text("x", Some(f64::NAN), &p).is_err());
}

#[test]
fn dimension_text_starting_with_a_brace_is_kept() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-dimbrace");
    let mut doc = Document::new().unwrap();
    let pts = [[0.0; 3], [12.0, 0.0, 0.0], [6.0, 3.0, 0.0], [0.0; 3]];
    let d = one(&mut doc, "Dim", |t| {
        t.add_dimension(DimensionKind::Linear, &pts, &AnnotationPlane::WORLD_XY)
            .unwrap()
    });
    one(&mut doc, "EditText", |t| {
        t.set_annotation_text(d, "{x} <>").unwrap();
        d
    });
    let again = reopen(&mut doc, &s, "dimbrace.3dm");
    let info = again.annotation_info(d).unwrap();
    assert_eq!(info.text, "{x} <>");
    assert!(
        info.display_text.starts_with("{x} 12"),
        "shown as typed: {:?}",
        info.display_text
    );
}

fn near(p: [f64; 3], q: [f64; 3]) -> bool {
    (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9)
}

/// What a display needs to draw an annotation: its id, plane, text height, the style's
/// arrow size and the definition points in world coordinates.
#[test]
fn annotations_describe_their_plane_sizes_and_definition_points() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-points");
    let mut doc = Document::new().unwrap();
    let p = AnnotationPlane::WORLD_XY;
    let angular = one(&mut doc, "Dim", |t| {
        t.add_dimension(
            DimensionKind::Angular,
            &[
                [1.0, 2.0, 0.0],
                [11.0, 2.0, 0.0],
                [1.0, 12.0, 0.0],
                [6.0, 7.0, 0.0],
            ],
            &p,
        )
        .unwrap()
    });
    let radius = one(&mut doc, "Dim", |t| {
        t.add_dimension(
            DimensionKind::Radius,
            &[[1.0, 1.0, 0.0], [3.0, 1.0, 0.0], [4.0, 2.0, 0.0], [0.0; 3]],
            &p,
        )
        .unwrap()
    });
    let linear = one(&mut doc, "Dim", |t| {
        t.add_dimension(
            DimensionKind::Linear,
            &[[0.0; 3], [30.0, 4.0, 0.0], [15.0, 8.0, 0.0], [0.0; 3]],
            &p,
        )
        .unwrap()
    });
    let tilted = AnnotationPlane {
        origin: [5.0, 6.0, 7.0],
        x_axis: [0.0, 1.0, 0.0],
        y_axis: [0.0, 0.0, 1.0],
    };
    let leader = one(&mut doc, "Leader", |t| {
        t.add_leader(&[[5.0, 6.0, 7.0], [5.0, 9.0, 9.0]], "L", &tilted)
            .unwrap()
    });
    let again = reopen(&mut doc, &s, "points.3dm");
    for d in [&doc, &again] {
        let a = d.annotation_info(angular).unwrap();
        assert_eq!(a.id, angular);
        assert_eq!(a.points.len(), 7, "{:?}", a.points);
        assert!(near(a.points[0], [1.0, 2.0, 0.0]), "centre {:?}", a.points);
        assert!(near(a.points[1], [11.0, 2.0, 0.0]) && near(a.points[2], [1.0, 12.0, 0.0]));
        assert!(a.arrow_size > 0.0 && a.text_height > 0.0);
        let r = d.annotation_info(radius).unwrap();
        assert_eq!(r.points.len(), 4);
        assert!(near(r.points[0], [1.0, 1.0, 0.0]) && near(r.points[1], [3.0, 1.0, 0.0]));
        let l = d.annotation_info(linear).unwrap();
        assert_eq!(l.points.len(), 6);
        assert!(near(l.points[0], [0.0; 3]) && near(l.points[1], [30.0, 4.0, 0.0]));
        let q = d.annotation_info(leader).unwrap();
        assert!(near(q.plane.origin, [5.0, 6.0, 7.0]) && near(q.plane.x_axis, [0.0, 1.0, 0.0]));
        assert_eq!(q.points.len(), 2);
        assert!(near(q.points[1], [5.0, 9.0, 9.0]), "{:?}", q.points);
    }
    // The display description carries the same facts.
    let narwhal_host_document::display::DisplayGeometry::Annotation(shown) =
        doc.display(angular).unwrap()
    else {
        panic!("not an annotation")
    };
    let info = shown.info.expect("the document's description");
    assert_eq!((info.id, info.points.len()), (angular, 7));
    // The style's own arrow size and text height are what draws.
    let src = s.file("structures.3dm");
    write_structures_fixture(&src).unwrap();
    let mut styled = Document::open_3dm(&src).unwrap();
    let style = styled.dim_styles()[0].id;
    let dim = one(&mut styled, "Dim", |t| {
        t.edit_dim_style(style, 2.5, 0.75).unwrap();
        t.set_current_dim_style(style).unwrap();
        t.add_dimension(
            DimensionKind::Linear,
            &[[0.0; 3], [30.0, 4.0, 0.0], [15.0, 8.0, 0.0], [0.0; 3]],
            &p,
        )
        .unwrap()
    });
    let i = styled.annotation_info(dim).unwrap();
    assert_eq!((i.text_height, i.arrow_size), (2.5, 0.75));
    let mut t = doc.begin("Ordinate");
    assert!(
        t.add_dimension(DimensionKind::Ordinate, &[[0.0; 3]; 4], &p)
            .unwrap_err()
            .to_string()
            .contains("not implemented"),
        "an ordinate dimension is refused by name"
    );
}

/// TextMask: the mask is the annotation's own style override. Text, leader and dimension
/// keep it through .3dm and .narwhal, and it changes nothing else of them.
#[test]
fn a_text_mask_survives_saving_and_changes_nothing_else() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-mask");
    let fixture = s.file("structures.3dm");
    write_structures_fixture(&fixture).unwrap();
    let mut doc = Document::open_3dm(&fixture).unwrap();
    let p = AnnotationPlane::WORLD_XY;
    let text = one(&mut doc, "Text", |t| t.add_text("T", None, &p).unwrap());
    let tall = one(&mut doc, "Text", |t| {
        t.add_text("Tall", Some(7.0), &p).unwrap()
    });
    let leader = one(&mut doc, "Leader", |t| {
        t.add_leader(&[[0.0; 3], [5.0, 5.0, 0.0]], "L", &p).unwrap()
    });
    let dim = one(&mut doc, "Dim", |t| {
        let points = [[0.0; 3], [10.0, 0.0, 0.0], [0.0, 5.0, 0.0], [0.0; 3]];
        t.add_dimension(DimensionKind::Aligned, &points, &p)
            .unwrap()
    });
    let background = TextMask {
        on: true,
        color: None,
        margin: 0.75,
    };
    let red = TextMask {
        on: true,
        color: Some([200, 10, 30]),
        margin: 0.0,
    };
    let ids = [text, tall, leader, dim];
    let plain = ids.map(|id| doc.annotation_info(id).unwrap());
    assert!(plain.iter().all(|i| i.mask == TextMask::default()));
    for (id, mask) in ids.into_iter().zip([background, red, background, red]) {
        one(&mut doc, "TextMask", |t| {
            assert!(t.set_text_mask(id, &mask).unwrap());
            assert!(!t.set_text_mask(id, &mask).unwrap(), "already so");
            id
        });
    }
    let expect = |d: &Document, at: &str| {
        for (was, mask) in plain.iter().zip([background, red, background, red]) {
            let mut want = was.clone();
            want.mask = mask;
            assert_eq!(d.annotation_info(was.id).unwrap(), want, "{at}");
        }
    };
    expect(&doc, "in the document");
    let mut again = reopen(&mut doc, &s, "mask.3dm");
    expect(&again, "after .3dm");
    expect(&reopen(&mut again, &s, "mask2.3dm"), "saved twice");
    let native = s.file("mask.narwhal");
    doc.save_narwhal(&native).unwrap();
    expect(&Document::open_narwhal(&native).unwrap(), "after .narwhal");

    // Off keeps the fill and margin for the next time, and saves as off.
    one(&mut doc, "TextMask", |t| {
        let off = TextMask { on: false, ..red };
        assert!(t.set_text_mask(tall, &off).unwrap());
        assert!(!t.set_text_mask(tall, &TextMask::default()).unwrap());
        tall
    });
    let off = reopen(&mut doc, &s, "off.3dm").annotation_info(tall);
    let off = off.unwrap();
    assert_eq!(off.mask, TextMask { on: false, ..red });
    assert_eq!(off.text_height_override, Some(7.0));
    doc.undo().unwrap();
    assert_eq!(doc.annotation_info(tall).unwrap().mask, red);

    // Refusals change nothing.
    let mut t = doc.begin("TextMask");
    for margin in [-1.0, f64::NAN, f64::INFINITY] {
        let bad = TextMask { margin, ..red };
        assert!(t.set_text_mask(text, &bad).is_err(), "{margin}");
    }
    let dot = t.add_text_dot([0.0; 3], "dot").unwrap();
    assert!(t.set_text_mask(dot, &red).is_err(), "a dot has no mask");
    t.cancel();
    assert_eq!(doc.annotation_info(text).unwrap().mask, background);
}

/// A dimension style of the file can have a mask: its annotations have it, and one of them
/// can go without or have another. Its own mask equal to the style's is no override.
#[test]
fn a_style_s_text_mask_is_its_annotations_mask() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ann-style-mask");
    let fixture = s.file("structures.3dm");
    write_structures_fixture(&fixture).unwrap();
    let mut doc = Document::open_3dm(&fixture).unwrap();
    let arch = doc.dim_styles().iter().find(|d| d.name == "Arch").unwrap();
    let arch = arch.id;
    let mut t = doc.begin("Style");
    t.set_current_dim_style(arch).unwrap();
    t.commit();
    let p = AnnotationPlane::WORLD_XY;
    let id = one(&mut doc, "Text", |t| t.add_text("T", None, &p).unwrap());
    let plain = doc.annotation_info(id).unwrap();
    let of_style = TextMask {
        on: true,
        color: None,
        margin: 0.25,
    };
    assert_eq!((plain.dim_style, plain.mask), (arch, of_style));
    let own = doc.geometry_archive(id).unwrap();
    let off = TextMask {
        on: false,
        ..of_style
    };
    let blue = TextMask {
        color: Some([0, 0, 250]),
        ..of_style
    };
    for (name, mask) in [("off.3dm", off), ("blue.3dm", blue), ("same.3dm", of_style)] {
        one(&mut doc, "TextMask", |t| {
            assert!(t.set_text_mask(id, &mask).unwrap());
            id
        });
        let mut want = plain.clone();
        want.mask = mask;
        assert_eq!(doc.annotation_info(id).unwrap(), want);
        assert_eq!(
            reopen(&mut doc, &s, name).annotation_info(id).unwrap(),
            want
        );
    }
    let now = doc.geometry_archive(id).unwrap();
    assert!(now == own, "as if never changed");
}
