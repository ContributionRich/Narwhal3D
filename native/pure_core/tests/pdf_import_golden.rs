// SPDX-License-Identifier: GPL-3.0-or-later
//! Native PDF vector import: fixtures are generated here, byte by byte, so every
//! expected coordinate is the PDF operand mapped through the CTM by hand.

use narwhal_pure_core::pdf_import::{plan_pdf, PdfImportError, PT_MM};
use narwhal_pure_core::svg_import::PlanGeometry;
use std::io::Write;

/// A classic-xref PDF from object bodies (object i+1 = bodies[i]).
fn pdf(bodies: &[Vec<u8>], trailer_extra: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offs = Vec::new();
    for (i, b) in bodies.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(b);
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes(),
    );
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R {trailer_extra} >>\nstartxref\n{x}\n%%EOF\n",
            bodies.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut v = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    v.extend_from_slice(data);
    v.extend_from_slice(b"\nendstream");
    v
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

fn one_page(content: &[u8], page_extra: &str, extra_objs: &[Vec<u8>]) -> Vec<u8> {
    let mut bodies = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 100] >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R {page_extra} >>").into_bytes(),
        stream("", content),
    ];
    bodies.extend_from_slice(extra_objs);
    pdf(&bodies, "")
}

fn pts(g: &PlanGeometry) -> Vec<(f64, f64)> {
    match g {
        PlanGeometry::Polyline(p) => p.clone(),
        PlanGeometry::CubicBezier { ctrl, .. } => ctrl.clone(),
        other => panic!("unexpected {other:?}"),
    }
}

const K: f64 = PT_MM; // model unit = mm

#[test]
fn lines_curves_and_rectangles_are_exact_operand_coordinates() {
    let p = plan_pdf(&one_page(b"10 20 m 30 40 l S\n1 2 m 3 7 5 -4 9 6 c 11 12 13 14 v 15 16 17 18 y S\n50 60 7 8 re f\n", "", &[]), 1.0, (0.0, 0.0)).unwrap();
    assert_eq!(p.page_count, 1);
    let it = &p.plan.items;
    assert_eq!(it.len(), 3);
    assert!(matches!(it[0].geom, PlanGeometry::Polyline(_)));
    assert_eq!(
        pts(&it[0].geom),
        vec![(10.0 * K, 20.0 * K), (30.0 * K, 40.0 * K)]
    );
    // c, v (first handle = current point), y (second handle = end point)
    let PlanGeometry::CubicBezier { closed, ctrl } = &it[1].geom else {
        panic!()
    };
    assert!(!closed);
    let want: Vec<(f64, f64)> = [
        (1., 2.),
        (3., 7.),
        (5., -4.),
        (9., 6.),
        (9., 6.),
        (11., 12.),
        (13., 14.),
        (15., 16.),
        (17., 18.),
        (17., 18.),
    ]
    .iter()
    .map(|&(x, y)| (x * K, y * K))
    .collect();
    assert_eq!(ctrl, &want, "bit-exact control points");
    assert_eq!(
        pts(&it[2].geom),
        vec![
            (50.0 * K, 60.0 * K),
            (57.0 * K, 60.0 * K),
            (57.0 * K, 68.0 * K),
            (50.0 * K, 68.0 * K),
            (50.0 * K, 60.0 * K)
        ]
    );
    assert_eq!(p.plan.page_size, Some((200.0 * K, 100.0 * K)));
}

#[test]
fn ctm_and_nested_save_restore_compose_in_pdf_order() {
    // cm pre-multiplies: inner point p -> p * M2 * M1.
    let c = b"q 2 0 0 3 10 20 cm q 1 0 0 1 5 6 cm 1 1 m 2 2 l S Q 1 1 m 2 2 l S Q 1 1 m 2 2 l S";
    let p = plan_pdf(&one_page(c, "", &[]), 1.0, (0.0, 0.0)).unwrap();
    let got: Vec<_> = p.plan.items.iter().map(|i| pts(&i.geom)[0]).collect();
    // (1,1) -> translate(5,6) -> (6,7) -> scale(2,3)+(10,20) -> (22, 41)
    assert_eq!(got[0], (22.0 * K, 41.0 * K));
    assert_eq!(got[1], (12.0 * K, 23.0 * K)); // inner Q restored
    assert_eq!(got[2], (1.0 * K, 1.0 * K)); // outer Q restored
}

#[test]
fn form_xobjects_apply_their_matrix_and_skip_images_and_text() {
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Matrix [1 0 0 1 100 0]",
        b"0 0 m 1 0 l S",
    );
    let img = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"\x00");
    let c = b"BT /F1 12 Tf (hello) Tj ET q 1 0 0 1 0 10 cm /Fm1 Do Q /Im1 Do 0 0 m 5 5 l n";
    let p = plan_pdf(
        &one_page(
            c,
            "/Resources << /XObject << /Fm1 5 0 R /Im1 6 0 R >> >>",
            &[form, img],
        ),
        1.0,
        (0.0, 0.0),
    )
    .unwrap();
    assert_eq!(p.plan.items.len(), 1, "unpainted `n` path is not imported");
    assert_eq!(
        pts(&p.plan.items[0].geom),
        vec![(100.0 * K, 10.0 * K), (101.0 * K, 10.0 * K)]
    );
    assert_eq!((p.counters.text_objects, p.counters.images), (1, 1));
    assert_eq!(p.plan.skipped, 2);
}

#[test]
fn xref_streams_object_streams_and_flate_with_png_predictor() {
    // Objects 1-3 live in an object stream (4); content (5) is Flate-compressed;
    // the cross-reference is a compressed stream with PNG Up predictor.
    let content = zlib(b"0.5 0 0 0.5 0 0 cm 10 10 m 20 10 l 20 30 25 35 40 40 c h S");
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 5 0 R >>",
    ];
    let mut hdr = String::new();
    let mut body = String::new();
    for (i, o) in objs.iter().enumerate() {
        hdr.push_str(&format!("{} {} ", i + 1, body.len()));
        body.push_str(o);
        body.push('\n');
    }
    let objstm = format!("{hdr}\n{body}");
    let first = hdr.len() + 1;
    let mut out = b"%PDF-1.5\n".to_vec();
    let off4 = out.len();
    out.extend_from_slice(b"4 0 obj\n");
    out.extend_from_slice(&stream(
        &format!("/Type /ObjStm /N 3 /First {first} /Filter /FlateDecode"),
        &zlib(objstm.as_bytes()),
    ));
    out.extend_from_slice(b"\nendobj\n");
    let off5 = out.len();
    out.extend_from_slice(b"5 0 obj\n");
    out.extend_from_slice(&stream("/Filter /FlateDecode", &content));
    out.extend_from_slice(b"\nendobj\n");
    let off6 = out.len();
    // rows: type(1) f2(4) f3(2); PNG Up predictor on 7 columns.
    let rows: Vec<[u8; 7]> = vec![
        [0, 0, 0, 0, 0, 0xff, 0xff],
        [2, 0, 0, 0, 4, 0, 0],
        [2, 0, 0, 0, 4, 0, 1],
        [2, 0, 0, 0, 4, 0, 2],
        [1, 0, 0, (off4 >> 8) as u8, off4 as u8, 0, 0],
        [1, 0, 0, (off5 >> 8) as u8, off5 as u8, 0, 0],
        [1, 0, 0, (off6 >> 8) as u8, off6 as u8, 0, 0],
    ];
    let mut raw = Vec::new();
    let mut prev = [0u8; 7];
    for r in &rows {
        raw.push(2u8);
        for i in 0..7 {
            raw.push(r[i].wrapping_sub(prev[i]));
        }
        prev = *r;
    }
    out.extend_from_slice(b"6 0 obj\n");
    out.extend_from_slice(&stream("/Type /XRef /Size 7 /W [1 4 2] /Root 1 0 R /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 7 >>", &zlib(&raw)));
    out.extend_from_slice(format!("\nendobj\nstartxref\n{off6}\n%%EOF\n").as_bytes());
    let p = plan_pdf(&out, 1.0, (0.0, 0.0)).unwrap();
    assert_eq!(p.plan.items.len(), 1);
    let PlanGeometry::CubicBezier { closed, ctrl } = &p.plan.items[0].geom else {
        panic!("{:?}", p.plan.items)
    };
    assert!(*closed);
    let h = |x: f64, y: f64| (0.5 * x * K, 0.5 * y * K);
    // line 10,10 -> 20,10 is an exact degree-3 span (thirds handles); the h close adds a span back.
    assert_eq!(ctrl.len(), 10);
    assert_eq!(ctrl[0], h(10.0, 10.0));
    assert_eq!(&ctrl[4..7], &[h(20.0, 30.0), h(25.0, 35.0), h(40.0, 40.0)]);
    assert_eq!(ctrl[9], h(10.0, 10.0));
}

#[test]
fn every_page_is_counted_and_stacked_from_its_crop_box() {
    let bodies = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 100 50] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /CropBox [10 5 90 45] >>".to_vec(),
        stream("", b"20 10 m 30 10 l S"),
    ];
    let p = plan_pdf(&pdf(&bodies, ""), 25.4, (0.0, 0.0)).unwrap();
    assert_eq!(p.page_count, 2);
    let k = PT_MM / 25.4; // inches
    let a = pts(&p.plan.items[0].geom);
    let b = pts(&p.plan.items[1].geom);
    assert_eq!(a[0], (20.0 * k, 10.0 * k));
    // page 2: origin at the crop box corner, placed above page 1 (height 50 pt)
    assert_eq!(b[0], ((20.0 - 10.0) * k, (10.0 - 5.0) * k + 50.0 * k));
    assert_eq!(p.plan.page_size, Some((100.0 * k, 50.0 * k)));
}

#[test]
fn rotate_90_turns_the_page_clockwise() {
    let p = plan_pdf(
        &one_page(b"10 20 m 30 20 l S", "/Rotate 90", &[]),
        1.0,
        (0.0, 0.0),
    )
    .unwrap();
    // MediaBox 200 x 100 rotated: (x, y) -> (y, 200 - x)
    assert_eq!(
        pts(&p.plan.items[0].geom),
        vec![(20.0 * K, 190.0 * K), (20.0 * K, 170.0 * K)]
    );
    assert_eq!(p.plan.page_size, Some((100.0 * K, 200.0 * K)));
}

#[test]
fn colours_become_layers_like_the_svg_route() {
    let p = plan_pdf(
        &one_page(
            b"1 0 0 RG 0 0 m 1 1 l S 0 0 1 rg 0 0 m 1 0 l 1 1 l f 0 G 0 0 m 2 2 l S",
            "",
            &[],
        ),
        1.0,
        (0.0, 0.0),
    )
    .unwrap();
    assert_eq!(
        p.plan.layers,
        vec![
            ("Vector #FF0000".to_string(), (255, 0, 0)),
            ("Vector #0000FF".to_string(), (0, 0, 255))
        ]
    );
    let l: Vec<i32> = p.plan.items.iter().map(|i| i.layer_index).collect();
    assert_eq!(l, vec![0, 1, -1]);
}

#[test]
fn ascii_filters_and_broken_xref_recovery() {
    // An ASCIIHex content stream, and a corrupt startxref that forces recovery.
    let content = stream(
        "/Filter /ASCIIHexDecode",
        b"30 20 30 20 6d 20 33 20 34 20 6c 20 53>",
    );
    let bodies = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 10 10] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec(),
        content,
    ];
    let mut f = pdf(&bodies, "");
    let at = f.windows(9).rposition(|w| w == b"startxref").unwrap();
    f.truncate(at);
    f.extend_from_slice(b"startxref\n999999\n%%EOF\n");
    let p = plan_pdf(&f, 1.0, (0.0, 0.0)).unwrap();
    assert_eq!(
        pts(&p.plan.items[0].geom),
        vec![(0.0, 0.0), (3.0 * K, 4.0 * K)]
    );
}

#[test]
fn encrypted_and_legacy_postscript_are_refused_by_name() {
    let mut bodies = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 10 10] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R >>".to_vec(),
    ];
    bodies.push(b"<< /Filter /Standard /V 2 /R 3 /O <00> /U <00> /P -4 >>".to_vec());
    let enc = pdf(&bodies, "/Encrypt 4 0 R");
    assert_eq!(
        plan_pdf(&enc, 1.0, (0.0, 0.0)).err(),
        Some(PdfImportError::Encrypted)
    );
    let ps = b"%!PS-Adobe-3.0 EPSF-3.0\n%%Creator: Adobe Illustrator(R) 8.0\n0 0 moveto\n";
    assert_eq!(
        plan_pdf(ps, 1.0, (0.0, 0.0)).err(),
        Some(PdfImportError::LegacyPostScript)
    );
    assert_eq!(
        plan_pdf(b"hello", 1.0, (0.0, 0.0)).err(),
        Some(PdfImportError::NotPdf)
    );
}

#[test]
fn hostile_inputs_fail_closed_without_panicking() {
    let good = one_page(b"0 0 m 1 1 l S", "", &[]);
    for cut in (0..good.len()).step_by(7) {
        let _ = plan_pdf(&good[..cut], 1.0, (0.0, 0.0));
    }
    // A form that draws itself recursively is drawn once, not forever.
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /F 5 0 R >> >>",
        b"0 0 m 1 0 l S /F Do",
    );
    let p = plan_pdf(
        &one_page(
            b"/F Do",
            "/Resources << /XObject << /F 5 0 R >> >>",
            &[form],
        ),
        1.0,
        (0.0, 0.0),
    )
    .unwrap();
    assert_eq!(p.plan.items.len(), 1);
}
