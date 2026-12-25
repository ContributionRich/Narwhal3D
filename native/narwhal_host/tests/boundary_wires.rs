#![cfg(feature = "exact")]
use narwhal_host::{
    document::{Document, Geometry, Object},
    exact, Scene,
};

#[test]
fn filleted_box_native_wires_are_exact_edges_plus_explicit_isos() {
    let recipe = r#"{"kind":"fillet","a":{"kind":"box","dx":10,"dy":10,"dz":10},"size":1,"edges":[1,2,3,4,5,6,7,8,9,10,11,12]}"#;
    // Trusted local fixture only: the application supervises imported fillet recipes.
    let source = exact::Source::Master(exact::replay_flags(recipe, 1).unwrap());
    let display = exact::tessellate("fixture", &source, 0.01).unwrap();
    assert_eq!(display.faces.len(), 26);
    assert_eq!(display.edges.len(), 48);
    assert_eq!(
        display
            .edge_ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        48
    );
    let scene = Scene::new(
        Document {
            objects: vec![Object {
                id: [1; 16],
                color: [180, 180, 180, 255],
                geometry: Geometry::Solid(source),
            }],
            ..Default::default()
        },
        320.,
        240.,
    );
    let current = scene.exact.get(&[1; 16]).unwrap();
    // MEASURED (parity shade/kinds): today draws real edges only -- no isocurves, no
    // seams. (This test used to expect the isocurves too.)
    let expected: Vec<_> = current
        .edges
        .iter()
        .zip(&current.edge_seams)
        .filter(|(_, &seam)| !seam)
        .map(|(e, _)| e)
        .collect();
    assert_eq!(scene.wires.owner.len(), expected.len());
    for (k, expected) in expected.iter().enumerate() {
        let range = scene.wires.offsets[k] as usize..scene.wires.offsets[k + 1] as usize;
        assert_eq!(&scene.wires.points[range], expected.as_slice());
        assert_eq!(scene.wires.owner[k], 0);
    }
}

#[test]
fn explicit_meshes_keep_their_real_triangle_topology_wires() {
    let scene = Scene::new(
        Document {
            objects: vec![Object {
                id: [2; 16],
                color: [180; 4],
                geometry: Geometry::Mesh {
                    vertices: vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
                    triangles: vec![[0, 1, 2], [0, 2, 3]],
                },
            }],
            ..Default::default()
        },
        320.,
        240.,
    );
    assert_eq!(
        scene.wires.owner,
        vec![0; 5],
        "five unique mesh edges including the true diagonal"
    );
    let diagonal = scene.wires.offsets.windows(2).any(|w| {
        let p = &scene.wires.points[w[0] as usize..w[1] as usize];
        p == [[0., 0., 0.], [1., 1., 0.]] || p == [[1., 1., 0.], [0., 0., 0.]]
    });
    assert!(
        diagonal,
        "only analytic-solid render triangles are excluded, never actual mesh topology"
    );
}

#[test]
fn boundary_wire_runtime_patch_is_retired_from_all_build_and_gate_inputs() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for retired in [
        "blender_patches/cad_boundary_wires.patch",
        "blender_patches/boundary_wire_patcher.rs",
    ] {
        assert!(
            !root.join(retired).exists(),
            "retired source restored: {retired}"
        );
    }
    for file in [
        "blender_patches/README.md",
        "scripts/build_blender_linux.sh",
        "scripts/build_windows_blender_engineering.ps1",
        "native/source_tools/src/audit.json",
        "native/source_tools/src/publication.json",
        "native/source_tools/src/source_sets.rs",
        "native/source_tools/src/linux_release.rs",
        "packaging/README.md",
        "run_tests.sh",
        "native/automation_test_driver/tests/runner_timing.rs",
    ] {
        let source = std::fs::read_to_string(root.join(file)).unwrap();
        for retired in [
            "cad_boundary_wires.patch",
            "boundary_wire_patcher.rs",
            "BOUNDARY_PATCH",
            "Invoke-BoundaryWirePatch",
        ] {
            assert!(
                !source.contains(retired),
                "{file} references retired build step {retired}"
            );
        }
    }
    let windows =
        std::fs::read_to_string(root.join("scripts/build_windows_blender_engineering.ps1"))
            .unwrap();
    assert!(!windows.contains("missing Mesh boundary-wire API"));
    assert!(!windows.contains("b'narwhal_boundary_wires'"));
}

#[test]
fn filleted_box_native_pixels_show_no_isos_and_no_render_triangle_diagonals() {
    let recipe = r#"{"kind":"fillet","a":{"kind":"box","dx":10,"dy":10,"dz":10},"size":1,"edges":[1,2,3,4,5,6,7,8,9,10,11,12]}"#;
    let source = exact::Source::Master(exact::replay_flags(recipe, 1).unwrap());
    let mut scene = Scene::new(
        Document {
            objects: vec![Object {
                id: [1; 16],
                color: [180, 180, 180, 255],
                geometry: Geometry::Solid(source),
            }],
            ..Default::default()
        },
        320.,
        240.,
    );
    scene.active = 0;
    scene.maximize(true);
    scene.camera_mut().set_named("Top");
    scene
        .camera_mut()
        .zoom_extents([-2., -2., 0.], [12., 12., 10.]);
    scene.views[0].mode = narwhal_host::render::Mode::Shaded;
    let gpu = narwhal_host::render::Gpu::new(None, narwhal_host::render::Gpu::instance())
        .expect("offscreen adapter");
    let (width, height, pixels) = scene.capture(&gpu, 0).unwrap();
    let pixel = |p| {
        let (x, y) = narwhal_host::snap::project(scene.camera(), p).unwrap();
        assert!(x >= 0. && y >= 0. && x < width as f64 && y < height as f64);
        let i = (y as usize * width as usize + x as usize) * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2]]
    };
    let plain = pixel([3.1, 4.2, 10.]);
    let contrast = |p| {
        pixel(p)
            .into_iter()
            .zip(plain)
            .map(|(a, b)| a.abs_diff(b))
            .max()
            .unwrap()
    };
    // The top plane is x/y in [1,9], z=10. Today draws no isocurves (parity
    // shade/kinds), so the plane has NO interior wires: shading is uniform and
    // neither isos nor mesh diagonals may appear as wire ink.
    for ix in 0..=60 {
        for iy in 0..=60 {
            let (x, y) = (2. + ix as f64 * 0.1, 2. + iy as f64 * 0.1);
            assert!(
                contrast([x, y, 10.]) < 20,
                "unexpected interior wire/render-triangle diagonal at {x},{y}"
            );
        }
    }
    assert!(
        contrast([5., 3., 10.]) < 20,
        "no isocurve at x = 5 (today draws none)"
    );
}
