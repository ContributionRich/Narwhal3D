// SPDX-License-Identifier: GPL-3.0-or-later
//! DXF Import parity with the app (import_commands._read_dxf). `fixtures/dxf_import`:
//! `mixed.dxf` (inches; a LINE, a CIRCLE and an ARC with its own true colour on layer Cuts, an
//! ARC of another true colour (its own layer "Rgb [#112233]") and a closed
//! LWPOLYLINE with a bulge on true-colour layer Rgb, a 3-D POLYLINE and a
//! rational SPLINE on undeclared layer Paths, a TEXT) and `mixed.app.3dm`, the curves the app's
//! read_foreign built from it into a millimetre model (rhino3dm 8.35.0, Linux x86_64), in order.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::Document;
use std::path::Path;

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/dxf_import")
        .join(name)
}

#[test]
fn dxf_import_builds_the_apps_curves_layers_and_message() {
    if !require_opennurbs() {
        return;
    }
    let mut doc = Document::new().unwrap();
    let current = doc.current_layer();
    let mut tx = doc.begin("Import");
    let (ids, msg) = tx.import_foreign(&fixture("mixed.dxf"), current).unwrap();
    tx.commit();
    assert_eq!(
        msg,
        "Imported 7 object(s) from mixed.dxf: 2 arcs, 1 circle, 1 curve, 1 line, 2 polylines. \
         file units Inches -> Millimeters (x25.4); NOT imported: 1 TEXT, 1 bulge (polyline \
         bulges were dropped: those segments came in STRAIGHT)"
    );
    let want = Document::open_3dm(&fixture("mixed.app.3dm")).unwrap();
    assert_eq!(ids.len(), want.object_ids().len());
    for (got_id, want_id) in ids.iter().zip(want.object_ids()) {
        let (g, w) = (
            doc.display(*got_id).unwrap(),
            want.display(*want_id).unwrap(),
        );
        assert_eq!(g, w, "{:?}", want.object(*want_id).unwrap().attributes.name);
        assert_eq!(
            doc.what(*got_id).unwrap().facts,
            want.what(*want_id).unwrap().facts
        );
    }
    let layer_of = |id| {
        let l = doc.object(id).unwrap().attributes.layer;
        let l = doc.layer(l).unwrap();
        (l.name.clone(), l.color)
    };
    let layers: Vec<_> = ids.iter().map(|&id| layer_of(id)).collect();
    let l = |n: &str, c: [u8; 3]| (n.to_string(), [c[0], c[1], c[2], 255]);
    assert_eq!(
        layers,
        [
            l("0", [0, 0, 0]),
            l("Cuts", [255, 128, 0]),
            l("Cuts", [255, 128, 0]),
            l("Rgb [#112233]", [17, 34, 51]),
            l("Rgb", [51, 102, 153]),
            l("Paths", [0, 0, 0]),
            l("Paths", [0, 0, 0]),
        ]
    );
    // one Undo step removes it all
    doc.undo().unwrap();
    assert!(doc.object_ids().is_empty());
}

#[test]
fn dxf_import_refuses_with_the_apps_words() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("dxf-import");
    let mut doc = Document::new().unwrap();
    let layer = doc.current_layer();
    let mut check = |body: &str, want: &str| {
        let path = s.file("x.dxf");
        std::fs::write(&path, body).unwrap();
        let mut tx = doc.begin("Import");
        let err = tx.import_foreign(&path, layer).unwrap_err();
        tx.cancel();
        assert_eq!(err.message(), want);
    };
    check(
        "0\nSECTION\n2\nENTITIES\n0\nTEXT\n8\n0\n0\nENDSEC\n0\nEOF\n",
        "nothing in x.dxf could be imported. the file declares no units; taken as model \
         units; NOT imported: 1 TEXT",
    );
    check(
        "0\nSECTION\n2\nENTITIES\n0\nLINE\n10\nabc\n0\nENDSEC\n",
        "could not convert string to float: 'abc'",
    );
    check(
        "0\nSECTION\n2\nENTITIES\n0\nARC\n10\n0\n20\n0\n30\n0\n40\n0\n50\n0\n51\n90\n0\nENDSEC\n",
        "the three points are collinear and cannot define an arc",
    );
    check(
        "0\nSECTION\n2\nENTITIES\n0\nLINE\n10\n0\n0\nENDSEC\n",
        "could not import x.dxf: 20",
    );
    assert!(doc.object_ids().is_empty());
}
