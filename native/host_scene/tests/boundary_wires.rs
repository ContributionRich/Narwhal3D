use narwhal_host_scene::{Master, Scene, View};
use std::collections::BTreeSet;

// Trusted, bounded test recipe. Fillet replay is explicitly supervised-policy
// flagged here; this is not an application entry point for untrusted recipes.
fn filleted_box() -> Master {
    extern "C" {
        fn narwhal_geometry_core_recipe_replay_v1(
            input: *const u8,
            len: usize,
            flags: u32,
            output: *mut u8,
            capacity: usize,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
    }
    let recipe = br#"{"kind":"fillet","a":{"kind":"box","dx":10,"dy":10,"dz":10},"size":1,"edges":[1,2,3,4,5,6,7,8,9,10,11,12]}"#;
    let mut detail = [0u8; 2048];
    let mut call = |out, cap| unsafe {
        narwhal_geometry_core_recipe_replay_v1(
            recipe.as_ptr(),
            recipe.len(),
            1,
            out,
            cap,
            detail.as_mut_ptr(),
            detail.len(),
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    assert!(n > 0, "{}", String::from_utf8_lossy(&detail));
    let mut bytes = vec![0; n as usize];
    assert_eq!(call(bytes.as_mut_ptr(), bytes.len()), n);
    Master::from_bytes("rounded-box", &bytes).unwrap()
}

#[test]
fn filleted_box_draws_each_exact_boundary_once_not_display_triangles() {
    let master = filleted_box();
    let before = master.bytes().to_vec();
    let mut scene = Scene::load(vec![master]).unwrap();
    for scale in [0.1, 0.01] {
        let object = &scene
            .tess(
                View {
                    min_world_units_per_pixel: scale,
                },
                1.0,
                0,
            )
            .unwrap()[0];
        assert_eq!(object.faces.len(), 26);
        for (kind, count) in [(0, 6), (1, 12), (3, 8)] {
            assert_eq!(
                object
                    .faces
                    .iter()
                    .filter(|f| f.surface_type == kind)
                    .count(),
                count
            );
        }
        // Independent closed-form topology of a fully filleted box: 24 vertices,
        // 26 faces and 48 drawable edges (Euler=2). Degenerate pole edges are
        // not drawable; their OCCT indices can leave gaps.
        assert_eq!(object.vertices.len(), 24);
        let drawn: Vec<_> = object.boundary_wires().collect();
        assert_eq!(drawn.len(), 48);
        assert_eq!(
            drawn
                .iter()
                .map(|e| e.topology_index)
                .collect::<BTreeSet<_>>()
                .len(),
            48
        );
        assert!(drawn.iter().all(|e| e.points.len() >= 2));
        assert!(
            object
                .faces
                .iter()
                .map(|f| f.triangles.len())
                .sum::<usize>()
                > 48
        );
        assert!(object.isos.is_empty());
    }
    assert_eq!(scene.masters()[0].bytes(), before);
}
