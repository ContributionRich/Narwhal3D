use narwhal_host_scene::{Master, Scene, View};
#[test]
fn external_consumer_blob_reload_refinement_and_locations() {
    let master = Master::from_recipe("uuid-1", br#"{"kind":"cylinder","radius":2,"height":4,"xform":[1,0,0,20,0,1,0,30,0,0,1,40,0,0,0,1]}"#).unwrap();
    let bytes = master.bytes().to_vec();
    let mut scene = Scene::load(vec![Master::from_bytes("uuid-1", &bytes).unwrap()]).unwrap();
    let coarse = scene
        .tess(
            View {
                min_world_units_per_pixel: 1.0,
            },
            1.0,
            1,
        )
        .unwrap()[0]
        .clone();
    let fine = scene
        .tess(
            View {
                min_world_units_per_pixel: 0.001,
            },
            1.0,
            1,
        )
        .unwrap()[0]
        .clone();
    assert!(
        fine.faces.iter().map(|f| f.triangles.len()).sum::<usize>()
            > coarse
                .faces
                .iter()
                .map(|f| f.triangles.len())
                .sum::<usize>()
    );
    for p in fine.faces.iter().flat_map(|f| &f.vertices) {
        assert!((18. - 1e-8..=22. + 1e-8).contains(&p[0]));
        assert!((28. - 1e-8..=32. + 1e-8).contains(&p[1]));
        assert!((40. - 1e-8..=44. + 1e-8).contains(&p[2]));
    }
    for edge in &fine.edges {
        for p in &edge.points {
            assert!(((p[0] - 20.).hypot(p[1] - 30.) - 2.).abs() < 1e-8);
        }
    }
    assert_eq!(scene.masters()[0].bytes(), bytes);
    assert!(Scene::load(vec![master.clone(), master.clone()]).is_err());
    let mut invalid_id = master;
    invalid_id.id.clear();
    assert!(Scene::load(vec![invalid_id]).is_err());
}
