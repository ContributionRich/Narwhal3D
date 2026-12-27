// SPDX-License-Identifier: GPL-3.0-or-later
//! Split, Trim and Join of surfaces through OCCT (geometry_core surface_split_v1 and
//! join_mapped_v1): exact pieces on the source surface, refused by name otherwise.
mod common;
use common::require_opennurbs;
use narwhal_host_document::display::DisplayGeometry;
use narwhal_host_document::{build, geometry_core_available, geometry_facts, Document, Id};

fn ready() -> bool {
    if !require_opennurbs() {
        return false;
    }
    if !geometry_core_available() {
        assert!(
            std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_none(),
            "geometry_core required"
        );
        eprintln!("skipped: geometry_core not linked");
        return false;
    }
    true
}

/// A planar degree-1 surface over [x0, x1] x [0, 10] at z = 0.
fn plane(x0: f64, x1: f64) -> std::sync::Arc<[u8]> {
    let cv = [x0, 0.0, 0.0, x0, 10.0, 0.0, x1, 0.0, 0.0, x1, 10.0, 0.0];
    build::nurbs_surface(false, [2, 2], [2, 2], &cv, &[0.0, 1.0], &[0.0, 1.0]).unwrap()
}

fn line(a: [f64; 3], b: [f64; 3]) -> std::sync::Arc<[u8]> {
    build::nurbs_curve(
        3,
        false,
        2,
        2,
        &[a[0], a[1], a[2], b[0], b[1], b[2]],
        &[0.0, 1.0],
    )
    .unwrap()
}

fn add(doc: &mut Document, archive: std::sync::Arc<[u8]>) -> Id {
    let o = doc.new_object(archive, doc.current_layer()).unwrap();
    let id = o.id;
    let mut tx = doc.begin("Add");
    tx.add_object(o).unwrap();
    tx.commit();
    id
}

/// [xmin, xmax] of an object's exact form.
fn xs(o: &narwhal_host_document::Object, doc: &Document) -> ([f64; 2], u32) {
    let (b, faces, _) = geometry_facts(&doc_archive(o, doc)).unwrap();
    ([b[0], b[3]], faces)
}

/// [xmin, xmax] over the exact edge curves' control points of a piece (added to `doc`).
fn edge_xs(doc: &mut Document, o: &narwhal_host_document::Object) -> [f64; 2] {
    edge_box(doc, o)[0]
}

/// [min, max] per axis over the exact edge curves' control points of a piece (added to `doc`).
fn edge_box(doc: &mut Document, o: &narwhal_host_document::Object) -> [[f64; 2]; 3] {
    let mut tx = doc.begin("Piece");
    tx.add_object(o.clone()).unwrap();
    tx.commit();
    match doc.display(o.id).unwrap() {
        DisplayGeometry::Brep { edges, .. } => [0, 1, 2].map(|axis| {
            let x: Vec<f64> = edges
                .iter()
                .flat_map(|e| e.cvs.chunks(4).map(|h| h[axis] / h[3]).collect::<Vec<_>>())
                .collect();
            [
                x.iter().copied().fold(f64::MAX, f64::min),
                x.iter().copied().fold(f64::MIN, f64::max),
            ]
        }),
        g => panic!("{g:?}"),
    }
}

fn doc_archive(o: &narwhal_host_document::Object, _: &Document) -> Vec<u8> {
    match &o.geometry.payload {
        narwhal_host_document::Payload::Archive(b) => b.to_vec(),
        p => panic!("{p:?}"),
    }
}

#[test]
fn split_and_trim_a_surface_by_a_curve_exactly() {
    if !ready() {
        return;
    }
    let mut doc = Document::new().unwrap();
    let s = add(&mut doc, plane(0.0, 10.0));
    let cut = add(&mut doc, line([4.0, -1.0, 0.0], [4.0, 11.0, 0.0]));
    let pieces = doc.split_surface(s, &[cut], None).unwrap();
    assert_eq!(pieces.len(), 2);
    let mut spans: Vec<[f64; 2]> = pieces.iter().map(|p| edge_xs(&mut doc, p)).collect();
    spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
    assert!(
        spans[0][0].abs() < 1e-9 && (spans[0][1] - 4.0).abs() < 1e-9,
        "{spans:?}"
    );
    assert!(
        (spans[1][0] - 4.0).abs() < 1e-9 && (spans[1][1] - 10.0).abs() < 1e-9,
        "{spans:?}"
    );
    // Trim: the piece under the pick goes, the other stays.
    let kept = doc.split_surface(s, &[cut], Some([8.0, 5.0, 0.0])).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(xs(&kept[0], &doc).1, 1, "one face");
    let [a, b] = edge_xs(&mut doc, &kept[0]);
    assert!(a.abs() < 1e-9 && (b - 4.0).abs() < 1e-9, "{a} {b}");
    // a cutter that misses is refused by name
    let far = add(&mut doc, line([40.0, -1.0, 0.0], [40.0, 11.0, 0.0]));
    let e = doc.split_surface(s, &[far], None).unwrap_err();
    assert!(e.message().contains("do not separate"), "{}", e.message());
}

/// The exact surfaces of an object's faces, as displayed from its exact form.
fn face_surfaces(doc: &Document, id: Id) -> Vec<narwhal_host_document::display::NurbsSurface> {
    match doc.display(id).unwrap() {
        DisplayGeometry::Brep { faces, .. } => faces.into_iter().map(|f| f.surface).collect(),
        g => panic!("{g:?}"),
    }
}

/// Join sews existing boundaries only: adjacent NURBS surfaces become one polysurface whose
/// faces keep their exact surfaces; inputs that touch nothing join nothing.
#[test]
fn join_surfaces_sews_exactly_and_keeps_the_surfaces() {
    if !ready() {
        return;
    }
    let mut doc = Document::new().unwrap();
    let a = add(&mut doc, plane(0.0, 5.0));
    let b = add(&mut doc, plane(5.0, 10.0));
    let c = add(&mut doc, plane(50.0, 60.0));
    assert_eq!(
        doc.join_surfaces(&[a, c], join_tol(&doc)).unwrap().len(),
        0,
        "apart: nothing joins"
    );
    let joined = doc.join_surfaces(&[a, b], join_tol(&doc)).unwrap();
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].0, vec![a, b]);
    assert_eq!(xs(&joined[0].1, &doc).1, 2, "one polysurface of two faces");
    // two pieces of one split surface join back, each face on its own unchanged surface
    let s = add(&mut doc, plane(0.0, 10.0));
    let cut = add(&mut doc, line([4.0, -1.0, 0.0], [4.0, 11.0, 0.0]));
    let pieces = doc.split_surface(s, &[cut], None).unwrap();
    let ids: Vec<Id> = pieces.iter().map(|p| p.id).collect();
    let mut tx = doc.begin("Pieces");
    for p in pieces {
        tx.add_object(p).unwrap();
    }
    tx.commit();
    let mut before: Vec<_> = ids.iter().flat_map(|i| face_surfaces(&doc, *i)).collect();
    let joined = doc.join_surfaces(&ids, join_tol(&doc)).unwrap();
    assert_eq!(joined.len(), 1);
    let o = joined[0].1.clone();
    let id = o.id;
    let mut tx = doc.begin("Join");
    tx.add_object(o).unwrap();
    tx.commit();
    let mut after = face_surfaces(&doc, id);
    let key = |s: &narwhal_host_document::display::NurbsSurface| format!("{:?}", s.cvs);
    before.sort_by_key(key);
    after.sort_by_key(key);
    assert_eq!(after, before, "the sewn faces keep their exact surfaces");
}

/// A polysurface splits as one shape: the piece the cut leaves connected stays ONE
/// polysurface; Trim drops the piece under the pick.
#[test]
fn split_and_trim_a_polysurface_keep_connected_faces_together() {
    if !ready() {
        return;
    }
    let mut doc = Document::new().unwrap();
    let a = add(&mut doc, plane(0.0, 5.0));
    let b = add(&mut doc, plane(5.0, 10.0));
    let (_, joined) = doc
        .join_surfaces(&[a, b], join_tol(&doc))
        .unwrap()
        .remove(0);
    let p = joined.id;
    let mut tx = doc.begin("Join");
    tx.add_object(joined).unwrap();
    tx.commit();
    let cut = add(&mut doc, line([7.0, -1.0, 0.0], [7.0, 11.0, 0.0]));
    let pieces = doc.split_surface(p, &[cut], None).unwrap();
    let mut faces: Vec<u32> = pieces.iter().map(|o| xs(o, &doc).1).collect();
    faces.sort();
    assert_eq!(
        faces,
        vec![1, 2],
        "[0,7] stays one 2-face polysurface, [7,10] one face"
    );
    let kept = doc.split_surface(p, &[cut], Some([9.0, 5.0, 0.0])).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(xs(&kept[0], &doc).1, 2);
}

/// Split Isocurve: the surface's own isocurves through the point; U runs along u (x here,
/// so it cuts at the point's y), V along v (cuts at its x), Both makes four pieces.
#[test]
fn split_isocurve_cuts_along_the_surfaces_own_isocurves() {
    if !ready() {
        return;
    }
    let mut doc = Document::new().unwrap();
    let s = add(&mut doc, plane(0.0, 10.0));
    let boxes = |pieces: &[narwhal_host_document::Object], doc: &mut Document| {
        let mut b: Vec<[i64; 4]> = pieces
            .iter()
            .map(|o| {
                assert_eq!(xs(o, doc).1, 1, "one face");
                let [[x0, x1], [y0, y1], _] = edge_box(doc, o);
                [x0, x1, y0, y1].map(|x| (x * 1e6).round() as i64)
            })
            .collect();
        b.sort();
        b
    };
    let m = 1_000_000;
    let u = doc.split_isocurve(s, &[[4.0, 6.0, 0.0]], 0).unwrap();
    assert_eq!(
        boxes(&u, &mut doc),
        vec![[0, 10 * m, 0, 6 * m], [0, 10 * m, 6 * m, 10 * m]]
    );
    let v = doc.split_isocurve(s, &[[4.0, 6.0, 0.0]], 1).unwrap();
    assert_eq!(
        boxes(&v, &mut doc),
        vec![[0, 4 * m, 0, 10 * m], [4 * m, 10 * m, 0, 10 * m]]
    );
    assert_eq!(
        doc.split_isocurve(s, &[[4.0, 6.0, 0.0]], 2).unwrap().len(),
        4
    );
    let e = doc.split_isocurve(s, &[[4.0, 6.0, 3.0]], 0).unwrap_err();
    assert!(
        e.message().contains("not on the surface"),
        "{}",
        e.message()
    );
}

/// The app's Join tolerance: twice the document's absolute tolerance
/// (narwhal_host effects_curves `join_surfaces(.., 2.0 * tol)`; a new document is 0.01).
fn join_tol(doc: &Document) -> f64 {
    2.0 * doc.units().1
}

/// Two unit squares that share an edge, as one brep; a description that does not hold
/// together is an error.
#[test]
fn a_brep_is_built_from_its_description() {
    if !require_opennurbs() {
        return;
    }
    let mut text = String::from("ONBREP 1 tol 1e-6 vertices 6");
    let v = [[0, 0], [1, 0], [2, 0], [0, 1], [1, 1], [2, 1]];
    for [x, y] in v {
        text += &format!(" {x} {y} 0");
    }
    text += " edges 7";
    for [a, b] in [[0, 1], [1, 2], [0, 3], [1, 4], [2, 5], [3, 4], [4, 5]] {
        let ([x, y], [z, w]) = (v[a], v[b]);
        text += &format!(" {a} {b} 3 0 2 2 {x} {y} 0 {z} {w} 0 0 1");
    }
    text += " faces 2";
    for (x, edges) in [(0, [0, 3, 5, 2]), (1, [1, 4, 6, 3])] {
        let z = x + 1;
        text += &format!(" 0 0 2 2 2 2 {x} 0 0 {x} 1 0 {z} 0 0 {z} 1 0 0 1 0 1 1 1 4");
        let sides = ["0 0 1 0", "1 0 1 1", "1 1 0 1", "0 1 0 0"];
        for (k, (edge, side)) in edges.iter().zip(sides).enumerate() {
            text += &format!(" {edge} {} -1 2 0 2 2 {side} 0 1", usize::from(k > 1));
        }
    }
    let brep = build::brep_from_description(&text).unwrap();
    match narwhal_host_document::display::decode(&brep).unwrap() {
        DisplayGeometry::Brep { faces, edges } => assert_eq!((faces.len(), edges.len()), (2, 7)),
        other => panic!("{other:?}"),
    }
    // The first side of a face runs along its edge the wrong way.
    let turned = text.replacen(" 0 0 -1 2", " 0 1 -1 2", 1);
    assert_ne!(turned, text);
    assert!(build::brep_from_description(&turned).is_err());
}
