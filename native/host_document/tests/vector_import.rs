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
    check_except(file, app, message, layers, &[]);
}

/// [`check`], except that items in `exact` are NOT compared with the app's curve (the
/// app approximated them); they are returned for the caller's own exactness witness.
fn check_except(
    file: &str,
    app: &str,
    message: &str,
    layers: &[Option<(&str, [u8; 3])>],
    exact: &[usize],
) -> Vec<(
    narwhal_host_document::display::NurbsCurve,
    narwhal_host_document::display::NurbsCurve,
)> {
    use narwhal_host_document::display::DisplayGeometry;
    let mut kept = Vec::new();
    let mut doc = Document::new().unwrap();
    let current = doc.current_layer();
    let mut tx = doc.begin("Import");
    let (ids, msg) = tx.import_foreign(&fixture(file), current).unwrap();
    tx.commit();
    assert_eq!(msg, message);
    let want = Document::open_3dm(&fixture(app)).unwrap();
    assert_eq!(ids.len(), want.object_ids().len());
    for (i, (g, w)) in ids.iter().zip(want.object_ids()).enumerate() {
        if exact.contains(&i) {
            let (Ok(DisplayGeometry::Curve(a)), Ok(DisplayGeometry::Curve(b))) =
                (doc.display(*g), want.display(*w))
            else {
                panic!("{file} item {i}: not curves");
            };
            kept.push((a, b));
            continue;
        }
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
    kept
}

const RED: Option<(&str, [u8; 3])> = Some(("Vector #FF0000", [255, 0, 0]));
const BLUE: Option<(&str, [u8; 3])> = Some(("Vector #0000FF", [0, 0, 255]));
const PDF_NOTES: &str = "text objects were not imported; text converted to curves/outlines is \
    imported; PDF fills import as their boundary paths; hatch fills are not implemented; PDF \
    layer hierarchy and bitmap Pictures are not implemented";

/// Every curve but the elliptical-arc path equals the app's. The arc path is EXACT here
/// (the app's is a cubic approximation within 3e-4 of the radius): independently, every
/// sampled point maps back onto the SVG ellipse (centre (35, 90), radii 15 x 10 in user
/// units under `translate(5,5) rotate(15)`, 0.5 mm per unit, y flipped over 50 mm) to
/// 1e-12, while the app's approximation is measurably off that ellipse; both share ends.
#[test]
fn svg_import_builds_the_apps_curves() {
    if !require_opennurbs() {
        return;
    }
    let kept = check_except(
        "mixed.svg",
        "mixed_svg.app.3dm",
        "Imported 8 object(s) from mixed.svg: 1 circle, 3 curves, 1 ellipse, 1 line, 1 \
         polyline, 1 rectangle. user unit = 0.5 mm (width 100mm / viewBox 200); 1 path(s) \
         with elliptical arcs came in as exact rational curves; NOT imported: 1 \
         text/image/unresolved-use element(s)",
        &[RED, RED, RED, BLUE, BLUE, BLUE, BLUE, None],
        &[6],
    );
    let (ours, app) = &kept[0];
    let off = |c: &narwhal_host_document::display::NurbsCurve| {
        let n = c.cvs.len() / 4;
        let mut worst = 0.0f64;
        for s in 0..(n - 1) / 3 {
            let p = &c.cvs[12 * s..12 * s + 16];
            for k in 0..=32 {
                let t = f64::from(k) / 32.0;
                let u = 1.0 - t;
                let b = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                let (mut x, mut y, mut w) = (0.0, 0.0, 0.0);
                for j in 0..4 {
                    x += b[j] * p[4 * j];
                    y += b[j] * p[4 * j + 1];
                    w += b[j] * p[4 * j + 3];
                }
                let (mx, my) = (x / w, y / w);
                let (uu, vv) = (mx / 0.5 - 5.0, (50.0 - my) / 0.5 - 5.0);
                let (c15, s15) = (15f64.to_radians().cos(), 15f64.to_radians().sin());
                let (px, py) = (c15 * uu + s15 * vv, -s15 * uu + c15 * vv);
                worst = worst
                    .max((((px - 35.0) / 15.0).powi(2) + ((py - 90.0) / 10.0).powi(2) - 1.0).abs());
            }
        }
        worst
    };
    assert_eq!(ours.order, 4);
    assert!(ours.rational, "exact arcs are rational");
    let (e_ours, e_app) = (off(ours), off(app));
    assert!(e_ours < 1e-12, "exact arc off the ellipse by {e_ours}");
    assert!(
        e_app > 1e-6,
        "witness cannot see the app's approximation ({e_app})"
    );
    let end = |c: &narwhal_host_document::display::NurbsCurve, i: usize| {
        let h = &c.cvs[4 * i..4 * i + 4];
        [h[0] / h[3], h[1] / h[3]]
    };
    for (a, b) in [(0, 0), (ours.cvs.len() / 4 - 1, app.cvs.len() / 4 - 1)] {
        let (p, q) = (end(ours, a), end(app, b));
        assert!(
            (p[0] - q[0]).abs() < 1e-9 && (p[1] - q[1]).abs() < 1e-9,
            "{p:?} {q:?}"
        );
    }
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

fn polynomial_document(inches: bool) -> (Document, Vec<narwhal_host_document::Id>) {
    use narwhal_host_document::build;
    let mut doc = Document::new().unwrap();
    if inches {
        let mut tx = doc.begin("Units");
        tx.set_units(narwhal_host_document::UNITS_INCHES, false)
            .unwrap();
        tx.commit();
    }
    let mut ids = Vec::new();
    // Independent literal line, quadratic and cubic polynomial control nets.
    for (order, cv, knots) in [
        (2, vec![1.0, 2.0, 0.0, 7.0, 5.0, 0.0], vec![0.0, 1.0]),
        (
            3,
            vec![2.0, 3.0, 0.0, 4.0, 9.0, 0.0, 8.0, 4.0, 0.0],
            vec![0.0, 0.0, 1.0, 1.0],
        ),
        (
            4,
            vec![
                1.123456789,
                2.0,
                0.0,
                3.0,
                8.987654321,
                0.0,
                6.0,
                1.0,
                0.0,
                9.0,
                5.0,
                0.0,
            ],
            vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        ),
    ] {
        let geom = build::nurbs_curve(3, false, order, order, &cv, &knots).unwrap();
        let object = doc.new_object(geom, doc.current_layer()).unwrap();
        let mut tx = doc.begin("Create");
        ids.push(tx.add_object(object).unwrap());
        tx.commit();
    }
    (doc, ids)
}

#[test]
fn exact_vector_roundtrip_polynomials_have_independent_bernstein_geometry_and_units() {
    if !require_opennurbs() {
        return;
    }
    use narwhal_host_document::display::{decode, DisplayGeometry};
    let scratch = common::Scratch::new("vector-exact");
    for inches in [false, true] {
        let (doc, ids) = polynomial_document(inches);
        let original: Vec<_> = ids
            .iter()
            .map(|id| doc.geometry_archive(*id).unwrap())
            .collect();
        for ext in ["svg", "pdf", "ai"] {
            let out = scratch.file(&format!("curves.{ext}"));
            assert!(doc
                .export_vector_exact(&ids, &out)
                .unwrap()
                .contains("3 exact polynomial"));
            let bytes = std::fs::read(&out).unwrap();
            assert!(if ext == "svg" {
                bytes.starts_with(b"<?xml")
            } else {
                bytes.starts_with(b"%PDF-")
            });
            // Use actual host importer and existing document history, not encoder self-inspection.
            let mut again = Document::new().unwrap();
            let layer = again.current_layer();
            let mut tx = again.begin("Import");
            let (got, _) = tx.import_foreign(&out, layer).unwrap();
            tx.commit();
            assert_eq!(got.len(), 3, "{ext}");
            let k = if inches { 25.4 } else { 1.0 };
            let controls: [&[[f64; 2]]; 3] = [
                &[[1.0, 2.0], [7.0, 5.0]],
                &[[2.0, 3.0], [4.0, 9.0], [8.0, 4.0]],
                &[
                    [1.123456789, 2.0],
                    [3.0, 8.987654321],
                    [6.0, 1.0],
                    [9.0, 5.0],
                ],
            ];
            for (index, &id) in got.iter().enumerate() {
                let DisplayGeometry::Curve(c) =
                    decode(&again.geometry_archive(id).unwrap()).unwrap()
                else {
                    panic!()
                };
                assert_eq!(
                    (c.order, c.cv_count(), c.rational),
                    if index == 0 {
                        (2, 2, false)
                    } else {
                        (4, 4, false)
                    },
                    "{ext}"
                );
                for sample in 0..=32 {
                    let t = sample as f64 / 32.0;
                    let u = 1.0 - t;
                    let cubic = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                    let basis = match index {
                        0 => vec![u, t],
                        1 => vec![u * u, 2.0 * u * t, t * t],
                        _ => cubic.to_vec(),
                    };
                    for axis in [0, 1] {
                        let want = controls[index]
                            .iter()
                            .zip(&basis)
                            .map(|(p, b)| p[axis] * b * k)
                            .sum::<f64>();
                        let actual_basis = if index == 0 {
                            vec![u, t]
                        } else {
                            cubic.to_vec()
                        };
                        let actual = (0..c.cv_count())
                            .map(|i| actual_basis[i] * c.cvs[4 * i + axis] / c.cvs[4 * i + 3])
                            .sum::<f64>();
                        assert!(
                            (want - actual).abs() < 1e-10,
                            "{ext} inches={inches} path={index} t={t}: {actual} != {want}"
                        );
                    }
                }
            }
            again.undo().unwrap();
            assert!(again.object_ids().is_empty());
            again.redo().unwrap();
            assert_eq!(again.object_ids().len(), 3);
            for (&id, want) in ids.iter().zip(&original) {
                assert_eq!(&doc.geometry_archive(id).unwrap(), want);
            }
        }
    }
}

#[test]
fn exact_vector_rational_nonplanar_and_nonbezier_refuse_without_replacing_file() {
    if !require_opennurbs() {
        return;
    }
    use narwhal_host_document::build;
    let scratch = common::Scratch::new("vector-refusal");
    for (order, count, rational, cv, knots, reason) in [
        (
            3,
            3,
            true,
            vec![0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0, 0.5, 3.0, 0.0, 0.0, 1.0],
            vec![0.0, 0.0, 1.0, 1.0],
            "rational curve",
        ),
        (
            2,
            2,
            false,
            vec![0.0, 0.0, 1.0, 2.0, 3.0, 1.0],
            vec![0.0, 1.0],
            "non-World-XY",
        ),
        (
            3,
            4,
            false,
            vec![0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 2.0, 3.0, 0.0, 4.0, 0.0, 0.0],
            vec![0.0, 0.0, 0.5, 1.0, 1.0],
            "non-Bezier",
        ),
    ] {
        let mut doc = Document::new().unwrap();
        let geom = build::nurbs_curve(3, rational, order, count, &cv, &knots).unwrap();
        let object = doc.new_object(geom, doc.current_layer()).unwrap();
        let mut tx = doc.begin("Create");
        let id = tx.add_object(object).unwrap();
        tx.commit();
        for ext in ["svg", "pdf", "ai"] {
            let file = scratch.file(&format!("existing.{ext}"));
            std::fs::write(&file, b"unchanged").unwrap();
            let error = doc.export_vector_exact(&[id], &file).unwrap_err();
            assert!(error.message().contains(reason), "{error}");
            assert_eq!(std::fs::read(&file).unwrap(), b"unchanged");
        }
    }
}

#[test]
fn cdr_fixed_grid_roundtrip_is_actual_cubic_geometry_with_units_and_one_undo() {
    if !require_opennurbs() {
        return;
    }
    use narwhal_host_document::{
        build,
        display::{decode, DisplayGeometry},
    };
    let scratch = common::Scratch::new("cdr-exact");
    for inches in [false, true] {
        let mut doc = Document::new().unwrap();
        if inches {
            let mut tx = doc.begin("Units");
            tx.set_units(narwhal_host_document::UNITS_INCHES, false)
                .unwrap();
            tx.commit();
        }
        // Multiples of five inches are integer millimetres. The line's exact
        // cubic elevation is (0,0),(5,5),(10,10),(15,15); no grid quantization.
        let controls = [
            vec![[0.0, 0.0], [15.0, 15.0]],
            vec![[0.0, 0.0], [5.0, 15.0], [10.0, 0.0], [15.0, 5.0]],
            vec![[5.0, 5.0], [10.0, 15.0], [15.0, 0.0], [5.0, 5.0]],
        ];
        let mut ids = Vec::new();
        for p in &controls {
            let order = p.len() as i32;
            let knots = if order == 2 {
                vec![0.0, 1.0]
            } else {
                vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
            };
            let cv: Vec<f64> = p.iter().flat_map(|p| [p[0], p[1], 0.0]).collect();
            let geometry = build::nurbs_curve(3, false, order, order, &cv, &knots).unwrap();
            let object = doc.new_object(geometry, doc.current_layer()).unwrap();
            let mut tx = doc.begin("Create");
            ids.push(tx.add_object(object).unwrap());
            tx.commit();
        }
        let originals: Vec<_> = ids
            .iter()
            .map(|id| doc.geometry_archive(*id).unwrap())
            .collect();
        let out = scratch.file("actual.cdr");
        assert!(doc
            .export_cdr_exact(&ids, &out)
            .unwrap()
            .contains("CDR v15 fixed-grid subset"));
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"));
        let decoded = narwhal_cdr_core::decode_v15_subset(&bytes).unwrap();
        assert_eq!((decoded.width_mm, decoded.height_mm), (210.0, 297.0));
        let source_scale = if inches { 25.4 } else { 1.0 };
        assert!((decoded.objects[1].paths[0].beziers[0][1][0] - 5.0 * source_scale).abs() < 1e-10);
        let mut corrupt = bytes.clone();
        let eocd = corrupt.len() - 22;
        let central =
            u32::from_le_bytes(corrupt[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
        corrupt[14] ^= 1;
        corrupt[central + 16] ^= 1;
        let crc_file = scratch.file("crc.cdr");
        std::fs::write(&crc_file, &corrupt).unwrap();
        let mut again = Document::new().unwrap();
        assert!(again
            .read_cdr(&crc_file)
            .unwrap_err()
            .message()
            .contains("CRC"));
        if inches {
            let mut tx = again.begin("Units");
            tx.set_units(narwhal_host_document::UNITS_INCHES, false)
                .unwrap();
            tx.commit();
        }
        let layer = again.current_layer();
        let mut tx = again.begin("Import");
        let (got, msg) = tx.import_foreign(&out, layer).unwrap();
        tx.commit();
        assert!(msg.contains("CDR v15 polynomial curve subset"));
        assert_eq!(got.len(), 3);
        let scale = 1.0;
        for (index, &id) in got.iter().enumerate() {
            let DisplayGeometry::Curve(c) = decode(&again.geometry_archive(id).unwrap()).unwrap()
            else {
                panic!()
            };
            assert_eq!((c.order, c.cv_count(), c.rational), (4, 4, false));
            for sample in 0..=32 {
                let t = sample as f64 / 32.0;
                let u = 1.0 - t;
                let b = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                let expected_basis = if index == 0 { vec![u, t] } else { b.to_vec() };
                for axis in [0, 1] {
                    let want = controls[index]
                        .iter()
                        .zip(&expected_basis)
                        .map(|(p, b)| p[axis] * b * scale)
                        .sum::<f64>();
                    let actual = (0..4).map(|i| b[i] * c.cvs[4 * i + axis]).sum::<f64>();
                    assert!(
                        (want - actual).abs() < 1e-10,
                        "CDR inches={inches} path={index} t={t}: {actual} != {want}"
                    );
                }
            }
        }
        again.undo().unwrap();
        assert!(again.object_ids().is_empty());
        again.redo().unwrap();
        assert_eq!(again.object_ids().len(), 3);
        for (&id, original) in ids.iter().zip(originals) {
            assert_eq!(doc.geometry_archive(id).unwrap(), original);
        }
        // The input parser's format and ZIP bounds are exercised on actual output,
        // not a mocked decoder. Every damaged prefix refuses before publication.
        for end in (0..64).chain([bytes.len() / 2, bytes.len() - 1]) {
            let bad = scratch.file("bad.cdr");
            std::fs::write(&bad, &bytes[..end]).unwrap();
            let before = again.object_ids().to_vec();
            let layer = again.current_layer();
            let mut tx = again.begin("Bad import");
            let error = tx.import_foreign(&bad, layer).unwrap_err();
            assert!(error.message().contains("CDR import refused"), "{error}");
            tx.cancel();
            assert_eq!(again.object_ids(), before);
        }
    }
}

#[test]
fn cdr_exact_export_refuses_quantization_and_rational_curves() {
    if !require_opennurbs() {
        return;
    }
    let scratch = common::Scratch::new("cdr-quantization");
    let (doc, ids) = polynomial_document(false);
    let out = scratch.file("existing.cdr");
    std::fs::write(&out, b"unchanged").unwrap();
    let error = doc.export_cdr_exact(&ids, &out).unwrap_err();
    assert!(error.message().contains("fixed grid"), "{error}");
    assert_eq!(std::fs::read(&out).unwrap(), b"unchanged");
    let mut circle = Document::new().unwrap();
    let layer = circle.current_layer();
    let mut tx = circle.begin("Import");
    let (ids, _) = tx.import_foreign(&fixture("mixed.svg"), layer).unwrap();
    tx.commit();
    let error = circle.export_cdr_exact(&[ids[3]], &out).unwrap_err();
    assert!(error.message().contains("rational curve"), "{error}");
    assert_eq!(std::fs::read(&out).unwrap(), b"unchanged");
}
