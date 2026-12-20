// SPDX-License-Identifier: GPL-3.0-or-later
//! SVG and PDF / AI Import parity with the app (import_commands._read_svg / _read_pdf_ai).
//! `fixtures/vector_import`: `mixed.svg` (mm width over a viewBox; a line, polyline and rect
//! stroked red, a circle, ellipse, cubic path and elliptical-arc path stroked blue under a
//! rotated group, an unstyled black path and a text), `pages.pdf` (two pages: stroked line,
//! rectangle and closed cubic; a filled triangle and a text) and `pages.ai` (page one as AI),
//! with `*.app.3dm`, the curves the app's read_foreign built from each into a millimetre model
//! (rhino3dm 8.35.0, Linux x86_64), in order.
mod common;
use common::require_opennurbs;
use narwhal_host_document::Document;
use std::path::Path;

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/vector_import")
        .join(name)
}

/// Import `file`; assert the app's message, that every curve equals the app's (display NURBS
/// and What facts, same base name) in order, and each layer; one Undo removes everything.
fn check(file: &str, app: &str, message: &str, layers: &[Option<(&str, [u8; 3])>]) {
    let mut doc = Document::new().unwrap();
    let current = doc.current_layer();
    let mut tx = doc.begin("Import");
    let (ids, msg) = tx.import_foreign(&fixture(file), current).unwrap();
    tx.commit();
    assert_eq!(msg, message);
    let want = Document::open_3dm(&fixture(app)).unwrap();
    assert_eq!(ids.len(), want.object_ids().len());
    for (i, (g, w)) in ids.iter().zip(want.object_ids()).enumerate() {
        assert_eq!(
            doc.display(*g).unwrap(),
            want.display(*w).unwrap(),
            "{file} item {i}"
        );
        assert_eq!(
            doc.what(*g).unwrap().facts,
            want.what(*w).unwrap().facts,
            "{file} item {i}"
        );
        let l = doc.layer(doc.object(*g).unwrap().attributes.layer).unwrap();
        let expect = layers[i].map_or(
            (doc.layer(current).unwrap().name.clone(), None),
            |(n, c)| (n.to_string(), Some([c[0], c[1], c[2], 255])),
        );
        assert_eq!(l.name, expect.0, "{file} item {i}");
        if let Some(c) = expect.1 {
            assert_eq!(l.color, c, "{file} item {i}");
        }
    }
    doc.undo().unwrap();
    assert!(doc.object_ids().is_empty());
}

const RED: Option<(&str, [u8; 3])> = Some(("Vector #FF0000", [255, 0, 0]));
const BLUE: Option<(&str, [u8; 3])> = Some(("Vector #0000FF", [0, 0, 255]));
const PDF_NOTES: &str = "text objects were not imported; text converted to curves/outlines is \
    imported; PDF fills import as their boundary paths; hatch fills are not implemented; PDF \
    layer hierarchy and bitmap Pictures are not implemented";

#[test]
fn svg_import_builds_the_apps_curves() {
    if !require_opennurbs() {
        return;
    }
    check(
        "mixed.svg",
        "mixed_svg.app.3dm",
        "Imported 8 object(s) from mixed.svg: 1 circle, 3 curves, 1 ellipse, 1 line, 1 \
         polyline, 1 rectangle. user unit = 0.5 mm (width 100mm / viewBox 200); APPROXIMATE: 1 \
         path(s) with elliptical arcs came in as cubic Beziers within 3e-4 of the radius (SVG \
         arcs are not NURBS-exact through svgpath); NOT imported: 1 text/image/unresolved-use \
         element(s)",
        &[RED, RED, RED, BLUE, BLUE, BLUE, BLUE, None],
    );
}

#[test]
fn pdf_and_ai_import_build_the_apps_curves() {
    if !require_opennurbs() {
        return;
    }
    check(
        "pages.pdf",
        "pages_pdf.app.3dm",
        &format!(
            "Imported 4 object(s) from pages.pdf: 4 curves. user unit = 0.352778 mm (width \
             200pt / viewBox 200); NOT imported: 1 text/image/unresolved-use element(s); \
             {PDF_NOTES}; all 2 pages imported vertically (page-selection dialog not \
             implemented)"
        ),
        &[RED, BLUE, BLUE, None],
    );
    check(
        "pages.ai",
        "pages_ai.app.3dm",
        &format!(
            "Imported 3 object(s) from pages.ai: 3 curves. user unit = 0.352778 mm (width \
             200pt / viewBox 200); PDF-compatible AI imported with PDF options; {PDF_NOTES}"
        ),
        &[RED, BLUE, BLUE],
    );
}

#[test]
fn vector_import_refuses_with_the_apps_words() {
    if !require_opennurbs() {
        return;
    }
    let s = common::Scratch::new("vector-import");
    let mut doc = Document::new().unwrap();
    let layer = doc.current_layer();
    let mut check = |name: &str, body: &[u8], want: &str| {
        let path = s.file(name);
        std::fs::write(&path, body).unwrap();
        let mut tx = doc.begin("Import");
        let err = tx.import_foreign(&path, layer).unwrap_err();
        tx.cancel();
        assert_eq!(err.message(), want);
    };
    check("a.svg", b"<svg", "Malformed SVG XML document");
    check(
        "a.pdf",
        b"hello",
        "the file does not contain a PDF document",
    );
    check(
        "a.ai",
        b"%!PS-Adobe-3.0\n",
        "legacy PostScript Illustrator files are not supported yet",
    );
}
