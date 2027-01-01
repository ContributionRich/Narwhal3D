// SPDX-License-Identifier: GPL-3.0-or-later
//! ExtractLineTypeSegments (#1888) through the real host.
use super::super::super::tests::{app, last, typed};
use super::*;

fn undos(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}

/// The curves of the display, in order.
fn curves(a: &App) -> Vec<NurbsCurve> {
    a.scene
        .doc
        .objects
        .iter()
        .filter_map(|o| match &o.geometry {
            Geometry::Curve(c) => Some(c.clone()),
            _ => None,
        })
        .collect()
}

fn ends(c: &NurbsCurve) -> ([f64; 3], [f64; 3]) {
    let p = |i: usize| {
        let w = if c.rational { c.cvs[i * 4 + 3] } else { 1.0 };
        [c.cvs[i * 4] / w, c.cvs[i * 4 + 1] / w, c.cvs[i * 4 + 2] / w]
    };
    (p(0), p(c.cvs.len() / 4 - 1))
}

fn length(c: &NurbsCurve) -> f64 {
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
    ArcLengthTable::new(&n).unwrap().total()
}

/// A line 10 long on the X axis, its object linetype 1 on 1 off; its id.
fn dashed_line(a: &mut App, x0: f64) -> hd::Id {
    typed(a, &format!("Line\n{x0},0,0\n{},0,0\n", x0 + 10.0));
    let auth = a.history.authority.as_mut().unwrap();
    let id = *auth.doc.object_ids().last().unwrap();
    let lt = match auth.doc.linetypes().iter().find(|l| l.name == "Dash1") {
        Some(l) => l.id,
        None => {
            let mut tx = auth.doc.begin("linetype fixture");
            let lt = tx
                .add_linetype("Dash1", vec![(1.0, true), (1.0, false)])
                .unwrap();
            tx.commit();
            lt
        }
    };
    auth.set_object_linetype(&[id], hd::SOURCE_OBJECT, lt)
        .unwrap();
    a.sync();
    id
}

/// The issue's acceptance test: a line of length 10 with a 1-on 1-off pattern gives 5
/// exact segments of length 1 at 0-1, 2-3 ... 8-9, as ONE Undo step; they keep the line's
/// attributes but are by object Continuous; the input stays (DeleteInput=No); Undo
/// removes all five.
#[test]
fn a_ten_long_line_gives_five_unit_dashes_in_one_undo() {
    let mut a = app();
    let id = dashed_line(&mut a, 0.0);
    let auth = a.history.authority.as_mut().unwrap();
    auth.set_object_names(&[id], &["Dashed line".to_string()])
        .unwrap();
    a.sync();
    let source = doc(&a).object(id).unwrap().attributes.clone();
    let n = undos(&a);
    a.scene.selected = vec![0];
    typed(&mut a, "ExtractLineTypeSegments\n");
    assert_eq!(
        last(&a),
        "ExtractLineTypeSegments: extracted 5 curve segment(s)",
        "{:?}",
        a.hud.cmd.transcript()
    );
    assert_eq!(undos(&a), n + 1, "one Undo step");
    let c = curves(&a);
    assert_eq!(c.len(), 6, "the input stays");
    for (k, piece) in c[1..].iter().enumerate() {
        let (p, q) = ends(piece);
        let x = 2.0 * k as f64;
        assert!(
            (p[0] - x).abs() < 1e-12 && (q[0] - x - 1.0).abs() < 1e-12,
            "{k}: {p:?} {q:?}"
        );
        assert!((length(piece) - 1.0).abs() < 1e-12);
        assert_eq!(piece.order, c[0].order, "the line's own NURBS, trimmed");
    }
    let d = doc(&a);
    for oid in d.object_ids().iter().filter(|o| **o != id) {
        let at = &d.object(*oid).unwrap().attributes;
        assert_eq!(
            (at.linetype_source, at.linetype),
            (hd::SOURCE_OBJECT, hd::Id::NIL)
        );
        assert_eq!(
            (&at.name, at.layer, at.color),
            (&source.name, source.layer, source.color)
        );
    }
    typed(&mut a, "Undo\n");
    assert_eq!(curves(&a).len(), 1);
}

/// An arc: every dash is an exact sub-curve of the arc (rational, on the circle), each
/// pattern length long along it.
#[test]
fn an_arc_gives_exact_arc_pieces_by_arc_length() {
    let mut a = app();
    let id = dashed_line(&mut a, 0.0);
    typed(&mut a, "Arc\n0,0,0\n5,0,0\n90\n");
    let auth = a.history.authority.as_mut().unwrap();
    let arc = *auth.doc.object_ids().last().unwrap();
    let lt = auth.doc.object(id).unwrap().attributes.linetype;
    auth.set_object_linetype(&[arc], hd::SOURCE_OBJECT, lt)
        .unwrap();
    a.sync();
    a.scene.selected = vec![1];
    typed(&mut a, "ExtractLineTypeSegments\n");
    // A quarter circle r=5 is 7.854 long: dashes at 0, 2, 4, 6 (the last cut at 7).
    assert_eq!(
        last(&a),
        "ExtractLineTypeSegments: extracted 4 curve segment(s)"
    );
    let c = curves(&a);
    for (k, piece) in c[2..].iter().enumerate() {
        assert!(piece.rational, "an exact arc piece");
        assert!((length(piece) - 1.0).abs() < 1e-9, "{k}: {}", length(piece));
        let (p, q) = ends(piece);
        for e in [p, q] {
            assert!(
                ((e[0] * e[0] + e[1] * e[1]).sqrt() - 5.0).abs() < 1e-12,
                "{e:?}"
            );
        }
        let start = (p[1].atan2(p[0])) * 5.0;
        assert!(
            (start - 2.0 * k as f64).abs() < 1e-9,
            "{k}: starts at {start}"
        );
    }
}

/// A continuous curve is reported and nothing changes (no Undo step); a mix runs only
/// the dashed one.
#[test]
fn a_continuous_curve_is_reported_and_nothing_changes() {
    let mut a = app();
    typed(&mut a, "Line\n0,5,0\n10,5,0\n");
    let n = undos(&a);
    a.scene.selected = vec![0];
    typed(&mut a, "ExtractLineTypeSegments\n");
    assert_eq!(
        last(&a),
        "ExtractLineTypeSegments: 1 curve has a continuous linetype\n\
         ExtractLineTypeSegments: no dashed curve; nothing changed"
    );
    assert_eq!(undos(&a), n);
    assert_eq!(curves(&a).len(), 1);
    // With a dashed line too: only the dashed one is cut, the other is reported.
    dashed_line(&mut a, 0.0);
    a.scene.selected = vec![0, 1];
    typed(&mut a, "ExtractLineTypeSegments\n");
    assert_eq!(
        last(&a),
        "ExtractLineTypeSegments: 1 curve has a continuous linetype\n\
         ExtractLineTypeSegments: extracted 5 curve segment(s)"
    );
    assert_eq!(curves(&a).len(), 7);
}

/// DeleteInput=Yes removes the input in the same Undo step; GroupOutput=Yes groups each
/// curve's pieces; OutputLayer=CurrentLayer puts them on the current layer.
#[test]
fn options_delete_group_and_layer() {
    let mut a = app();
    let id = dashed_line(&mut a, 0.0);
    let auth = a.history.authority.as_mut().unwrap();
    let source_layer = auth.doc.object(id).unwrap().attributes.layer;
    let mut other = auth.doc.layers()[0].clone();
    other.id = hd::Id::new_random();
    other.name = "Other".into();
    let other = auth.step("layer", |t| t.add_layer(other)).unwrap();
    auth.set_properties(&[id], None, Some(other)).unwrap();
    a.sync();
    let n = undos(&a);
    let name = a.scene.doc.objects[0].id_string();
    typed(
        &mut a,
        &format!(
            "ExtractLineTypeSegments\nDeleteInput=Yes\nGroupOutput=Yes\nOutputLayer=CurrentLayer\n{name}\n"
        ),
    );
    assert_eq!(
        last(&a),
        "ExtractLineTypeSegments: extracted 5 curve segment(s)",
        "{:?}",
        a.hud.cmd.transcript()
    );
    assert_eq!(undos(&a), n + 1);
    let d = doc(&a);
    assert!(d.object(id).is_none(), "the input is deleted");
    let ids = d.object_ids();
    assert_eq!(ids.len(), 5);
    let g = d.object(ids[0]).unwrap().attributes.groups.clone();
    assert_eq!(g.len(), 1, "one new group");
    for o in ids {
        let at = &d.object(*o).unwrap().attributes;
        assert_eq!(at.groups, g);
        assert_eq!(at.layer, source_layer, "the current layer, not the input's");
    }
    typed(&mut a, "Undo\n");
    assert!(doc(&a).object(id).is_some());
    assert_eq!(doc(&a).object_ids().len(), 1);
    assert!(doc(&a).groups().is_empty());
}

/// Bad option values are refused by name and the command keeps asking.
#[test]
fn bad_option_values_are_refused() {
    let mut a = app();
    typed(&mut a, "ExtractLineTypeSegments\nOutputLayer=Elsewhere\n");
    assert_eq!(last(&a), "OutputLayer must be CurrentLayer or InputLayer");
    typed(&mut a, "DeleteInput=Maybe\n");
    assert_eq!(last(&a), "DeleteInput must be Yes or No");
}

/// The pattern converts to model units from the linetype's unit system: in an inch model
/// a 1 mm dash is 1/25.4 inch, unless the linetype is AlwaysModelDistances; the model
/// space scale and the object's pattern scale multiply it.
#[test]
fn pattern_lengths_convert_to_model_units() {
    let dir = std::env::temp_dir().join(format!("nw-ltseg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (model, scale, want) in [(true, 1.0, 5), (true, 2.0, 3), (false, 50.8, 3)] {
        let file = dir.join(format!("lt-{model}-{scale}.3dm"));
        hd::testing::write_linetype_fixture(&file, hd::UNITS_INCHES, model, scale).unwrap();
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", file.display()));
        assert!(last(&a).starts_with("Opened"), "{}", last(&a));
        a.scene.selected = vec![0];
        typed(&mut a, "ExtractLineTypeSegments\n");
        assert_eq!(
            last(&a),
            format!("ExtractLineTypeSegments: extracted {want} curve segment(s)"),
            "AlwaysModelDistances={model} scale={scale}"
        );
        let dash = length(&curves(&a)[1]);
        let unit = if model { 1.0 } else { 1.0 / 25.4 };
        assert!((dash - unit * scale).abs() < 1e-12, "{dash}");
    }
    // The object's pattern scale multiplies too: 2 x 1 inch dashes, 4 inch period.
    let file = dir.join("lt-obj.3dm");
    hd::testing::write_linetype_fixture(&file, hd::UNITS_INCHES, true, 1.0).unwrap();
    let mut a = app();
    typed(&mut a, &format!("Open {}\n", file.display()));
    let auth = a.history.authority.as_mut().unwrap();
    let id = auth.doc.object_ids()[0];
    auth.step("scale", |t| t.set_object_linetype_scale(id, 2.0))
        .unwrap();
    a.sync();
    a.scene.selected = vec![0];
    typed(&mut a, "ExtractLineTypeSegments\n");
    assert_eq!(
        last(&a),
        "ExtractLineTypeSegments: extracted 3 curve segment(s)"
    );
    assert!((length(&curves(&a)[1]) - 2.0).abs() < 1e-12);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A zero-length dash (a dot) is a point ON the curve at its arc length; a dash is the
/// curve's own sub-curve.
#[test]
fn dots_are_points_on_the_curve() {
    let c = crate::edit::line_curve([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    let got = pieces(&c, &[(1.5, 1.5), (2.0, 3.0)]).unwrap();
    match &got[..] {
        [Piece::Dot(p), Piece::Dash(d)] => {
            assert!((p[0] - 1.5).abs() < 1e-12 && p[1] == 0.0, "{p:?}");
            let (s, e) = ends(d);
            assert!((s[0] - 2.0).abs() < 1e-12 && (e[0] - 3.0).abs() < 1e-12);
        }
        _ => panic!("a dot then a dash"),
    }
}
