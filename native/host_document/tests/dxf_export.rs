// SPDX-License-Identifier: GPL-3.0-or-later
//! DXF export parity with the app (export_commands._export_dxf). `fixtures/dxf_export`:
//! `curves.3dm` (a line, a 3-D closed polyline on layer Cuts, a circle, a clockwise arc, an
//! arc out of World XY, a cubic spline, a line+arc polycurve and a box) and the bytes the app
//! wrote for all eight at tolerance 0.01 mm (rhino3dm 8.35.0, Linux x86_64).
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::dxf::CurvePart;
use narwhal_host_document::Document;
use std::path::Path;

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/dxf_export")
        .join(name)
}

#[test]
fn dxf_export_matches_the_app_byte_for_byte() {
    if !require_opennurbs() {
        return;
    }
    let doc = Document::open_3dm(&fixture("curves.3dm")).unwrap();
    let s = Scratch::new("dxf");
    let out = s.0.join("p.py.dxf");
    let ids = doc.object_ids().to_vec();
    let msg = doc.export_dxf(&ids, &out, Some(0.01)).unwrap();
    assert_eq!(
        msg.replace(&out.display().to_string(), "<path>"),
        "Exported 8 DXF entities to <path> (in millimeters, $INSUNITS 4). APPROXIMATE \
         (polyline within 0.01 millimeters): tilted, spline. NOT written (DXF export \
         writes curves only): box"
    );
    let want = std::fs::read(fixture("curves.app.dxf")).unwrap();
    let got = std::fs::read(&out).unwrap();
    assert!(got == want, "{}", String::from_utf8_lossy(&got));
}

#[test]
fn curves_classify_as_the_app_reads_them() {
    if !require_opennurbs() {
        return;
    }
    let doc = Document::open_3dm(&fixture("curves.3dm")).unwrap();
    let kinds: Vec<String> = doc
        .object_ids()
        .iter()
        .map(|&id| match doc.curve_dxf_parts(id).unwrap() {
            None => "none".into(),
            Some(parts) => parts
                .iter()
                .map(|p| match p {
                    CurvePart::Line(..) => "line",
                    CurvePart::Polyline { .. } => "polyline",
                    CurvePart::Arc { circle: true, .. } => "circle",
                    CurvePart::Arc { .. } => "arc",
                    CurvePart::Other { .. } => "other",
                })
                .collect::<Vec<_>>()
                .join("+"),
        })
        .collect();
    assert_eq!(
        kinds,
        ["line", "polyline", "circle", "arc", "other", "other", "line+arc", "none"]
    );
}

#[test]
fn nothing_exportable_is_refused_with_the_plan_message() {
    if !require_opennurbs() {
        return;
    }
    let doc = Document::open_3dm(&fixture("curves.3dm")).unwrap();
    let s = Scratch::new("dxf-none");
    let out = s.0.join("x.dxf");
    let box_id = *doc.object_ids().last().unwrap();
    let err = doc.export_dxf(&[box_id], &out, Some(0.01)).unwrap_err();
    assert_eq!(
        err.message(),
        "nothing to export -- DXF export writes curves, and no curve was selected \
         (surfaces and solids are not written to DXF yet)"
    );
    assert!(!out.exists());
}
