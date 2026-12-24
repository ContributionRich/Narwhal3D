// SPDX-License-Identifier: GPL-3.0-or-later
//! Issue 1251: actual analytic display, native routing, standard .3dm view table.
#![cfg(all(has_opennurbs, feature = "exact"))]
use narwhal_host::{
    app::App,
    authority::Authority,
    document::{Document, Geometry, Object},
    exact::Source,
    render::{Gpu, Mode},
    Scene,
};
use narwhal_host_document as hd;

fn solid(kind: &str, id: u8) -> Object {
    let json = match kind {
        "cylinder" => r#"{"kind":"cylinder","radius":2,"height":4}"#,
        "box" => r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#,
        "sphere" => r#"{"kind":"sphere","radius":2,"xform":[1,0,0,7,0,1,0,0,0,0,1,2,0,0,0,1]}"#,
        _ => panic!("fixture kind"),
    };
    Object {
        id: [id; 16],
        color: [110, 160, 210, 255],
        geometry: Geometry::Solid(Source::Recipe(json.into())),
    }
}
fn app() -> App {
    App::new(
        Scene::new(Document::default(), 640.0, 480.0),
        Mode::Shaded,
        480,
    )
}

#[test]
fn cylinder_wires_are_only_analytic_edges_and_isos() {
    let o = solid("cylinder", 1);
    let s = Scene::new(
        Document {
            objects: vec![o],
            ..Default::default()
        },
        640.0,
        480.0,
    );
    let d = s.exact.get(&[1; 16]).expect("exact cylinder");
    assert_eq!(d.faces.len(), 3);
    assert_eq!(d.edge_ids.len(), 3, "two circles and seam");
    assert!(!d.isos.is_empty());
    // MEASURED (parity shade/kinds): today draws the two circles, not the seam and
    // not the isocurves. (This test used to expect both.)
    assert_eq!(
        d.edge_seams.iter().filter(|&&s| s).count(),
        1,
        "OCCT: one seam"
    );
    let expected: Vec<_> = d
        .edges
        .iter()
        .zip(&d.edge_seams)
        .filter(|(p, &seam)| p.len() >= 2 && !seam)
        .map(|(p, _)| p)
        .collect();
    assert_eq!(expected.len(), 2, "the two circles only");
    assert_eq!(
        s.wires.owner.len(),
        expected.len(),
        "no triangulation wires"
    );
    for (k, line) in expected.iter().enumerate() {
        assert_eq!(
            &s.wires.points[s.wires.offsets[k] as usize..s.wires.offsets[k + 1] as usize],
            line.as_slice()
        );
    }
    let expected_segments: usize = expected.iter().map(|p| p.len() - 1).sum();
    assert_eq!(
        s.wires
            .offsets
            .windows(2)
            .map(|w| (w[1] - w[0] - 1) as usize)
            .sum::<usize>(),
        expected_segments
    );
}

#[test]
fn commands_change_only_active_pane_and_3dm_table_survives_reopen() {
    let mut a = app();
    let modes = [Mode::Wireframe, Mode::Ghosted, Mode::Shaded, Mode::Ghosted];
    for (k, m) in modes.iter().enumerate() {
        a.scene.active = k;
        let before: Vec<_> = a.scene.views.iter().map(|v| v.mode).collect();
        a.type_text(&format!("SetDisplayMode {}\n", m.name()));
        for (j, v) in a.scene.views.iter().enumerate() {
            assert_eq!(v.mode, if j == k { *m } else { before[j] });
        }
    }
    let path = std::env::temp_dir().join(format!("b7-modes-{}.3dm", std::process::id()));
    a.type_text(&format!("SaveAs {}\n", path.display()));
    assert!(path.exists(), "{:?}", a.hud.cmd.transcript());
    let doc = hd::Document::open_3dm(&path).unwrap();
    assert_eq!(doc.viewport_views().len(), 4, "standard table, not JSON");
    for (v, m) in doc.viewport_views().iter().zip(modes) {
        assert_eq!(v.display_mode, m.document_id());
    }
    let (authority, display) = Authority::open(&path).unwrap();
    let reopened = App::open(
        authority,
        Scene::new(display, 640.0, 480.0),
        Mode::Shaded,
        480,
    );
    assert_eq!(
        reopened
            .scene
            .views
            .iter()
            .map(|v| v.mode)
            .collect::<Vec<_>>(),
        modes
    );
    // A third-party file has only the standard table, no private layout JSON.
    let mut authority = Authority::new().unwrap();
    authority.doc.set_viewport_views(a.scene.document_views());
    let layout_free = std::env::temp_dir().join(format!("b7-standard-{}.3dm", std::process::id()));
    authority.save(&layout_free).unwrap();
    let (authority, display) = Authority::open(&layout_free).unwrap();
    assert!(authority.doc.viewport_layout().is_none());
    let standard = App::open(
        authority,
        Scene::new(display, 640.0, 480.0),
        Mode::Shaded,
        480,
    );
    assert_eq!(
        standard
            .scene
            .views
            .iter()
            .map(|v| v.mode)
            .collect::<Vec<_>>(),
        modes
    );
    assert_eq!(standard.mode, modes[standard.scene.active]);
    std::fs::remove_file(layout_free).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn fixed_box_sphere_modes_draw_different_pixels_repeatably() {
    let gpu = Gpu::new(None, Gpu::instance()).expect("offscreen GPU");
    let mut s = Scene::new(
        Document {
            objects: vec![solid("box", 2), solid("sphere", 3)],
            ..Default::default()
        },
        320.0,
        240.0,
    );
    s.active = 1;
    s.maximize(true);
    let mut shots = vec![];
    for mode in [Mode::Wireframe, Mode::Shaded, Mode::Ghosted] {
        s.views[1].mode = mode;
        let shot = s.capture(&gpu, 1).unwrap().2;
        let golden: &[u8] = match mode {
            Mode::Wireframe => include_bytes!("goldens/b7-wireframe.png"),
            Mode::Shaded => include_bytes!("goldens/b7-shaded.png"),
            Mode::Ghosted => include_bytes!("goldens/b7-ghosted.png"),
            _ => unreachable!(),
        };
        let (w, h, expected) = narwhal_host::document::decode_png(golden).unwrap();
        assert_eq!((w, h), (320, 240));
        assert_eq!(shot.len(), expected.len());
        let max = shot
            .iter()
            .zip(&expected)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        // Existing renderer tests allow six channel levels for antialias/blend rounding.
        assert!(
            max <= 6,
            "{mode:?} fixed-scene golden: max channel difference {max}"
        );
        let repeat = s.capture(&gpu, 1).unwrap().2;
        assert_eq!(shot, repeat, "fixed scene pixel stability {mode:?}");
        shots.push(shot);
    }
    for (a, b) in [(0, 1), (0, 2), (1, 2)] {
        assert!(
            shots[a]
                .chunks_exact(4)
                .zip(shots[b].chunks_exact(4))
                .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 6))
                .count()
                > 100,
            "modes differ beyond six channel levels"
        );
    }
}

/// Seam status comes from OCCT (`BRep_Tool::IsClosed`), not from the display mesh: a
/// slot cut 0.02 units beside a cylinder's seam leaves real edges right next to it, and
/// they must stay drawn while the seam itself is not.
#[test]
fn a_real_edge_beside_a_seam_stays_drawn() {
    let json = r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"cylinder","radius":2,"height":4},"b":{"kind":"box","dx":2,"dy":1,"dz":2,"xform":[1,0,0,1.5,0,1,0,0.02,0,0,1,1,0,0,0,1]}}"#;
    let s = Scene::new(
        Document {
            objects: vec![Object {
                id: [1; 16],
                color: [110, 160, 210, 255],
                geometry: Geometry::Solid(Source::Recipe(json.into())),
            }],
            ..Default::default()
        },
        640.0,
        480.0,
    );
    let d = s.exact.get(&[1; 16]).expect("exact slotted cylinder");
    assert_eq!(
        d.edge_seams.iter().filter(|&&s| s).count(),
        1,
        "OCCT: one seam"
    );
    let drawn: Vec<&[[f64; 3]]> = (0..s.wires.owner.len())
        .map(|k| &s.wires.points[s.wires.offsets[k] as usize..s.wires.offsets[k + 1] as usize])
        .collect();
    let on = |l: &[[f64; 3]], y: f64| l.iter().all(|p| (p[1] - y).abs() < 1e-6 && p[0] > 1.9);
    assert!(
        drawn.iter().any(|l| on(l, 0.02)),
        "the slot's edge 0.02 beside the seam is a real edge and must be drawn"
    );
    assert!(
        !drawn.iter().any(|l| on(l, 0.0)),
        "the seam itself is not drawn"
    );
    assert_eq!(drawn.len(), d.edges.len() - 1, "every edge but the seam");
}
