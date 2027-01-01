//! The per-owner outline cache ([`super::OutlineCache`]): solids arriving one at a time
//! build each object's edges once (O(N) work, not O(N^2)), and the edges equal the
//! all-triangles [`super::outline_edges`].

use super::{outline_edges, owner_groups, OutlineCache, OutlineEdge, Vertex};

/// A closed box's 12 triangles at `at` (face normals), scale `s`.
fn cube(at: [f32; 3], s: f32) -> Vec<[Vertex; 3]> {
    let p =
        |i: usize| -> [f32; 3] { [0, 1, 2].map(|k| at[k] + if i >> k & 1 == 1 { s } else { 0.0 }) };
    // (corner quad, outward normal) per face
    let faces: [([usize; 4], [f32; 3]); 6] = [
        ([0, 2, 3, 1], [0., 0., -1.]),
        ([4, 5, 7, 6], [0., 0., 1.]),
        ([0, 1, 5, 4], [0., -1., 0.]),
        ([2, 6, 7, 3], [0., 1., 0.]),
        ([0, 4, 6, 2], [-1., 0., 0.]),
        ([1, 3, 7, 5], [1., 0., 0.]),
    ];
    let v = |i, n| Vertex {
        pos: p(i),
        normal: n,
        color: [1.0; 4],
        render: [255; 4],
        exempt: 0,
    };
    faces
        .iter()
        .flat_map(|&(q, n)| {
            [
                [v(q[0], n), v(q[1], n), v(q[2], n)],
                [v(q[0], n), v(q[2], n), v(q[3], n)],
            ]
        })
        .collect()
}

/// Edge buffers compared as the lines they draw (draw order does not change a frame).
fn lines<'a>(e: impl Iterator<Item = &'a OutlineEdge>) -> Vec<Vec<u32>> {
    let mut v: Vec<Vec<u32>> = e
        .map(|g| {
            let mut w: Vec<u32> = g.ends.iter().flatten().map(|x| x.to_bits()).collect();
            w.extend(g.normals.iter().flatten().map(|x| x.to_bits()));
            w.extend(g.centres.iter().flatten().map(|x| x.to_bits()));
            w.push(g.crease as u32);
            w
        })
        .collect();
    v.sort();
    v
}

/// Uploads `scene` (owners with their triangles, flattened in order) to `cache` and
/// compares its edges with the all-triangles build.
fn check(cache: &mut OutlineCache, scene: &[(u32, Vec<[Vertex; 3]>)]) {
    let all: Vec<[Vertex; 3]> = scene.iter().flat_map(|(_, t)| t.iter().copied()).collect();
    let owners: Vec<u32> = scene
        .iter()
        .flat_map(|(o, t)| std::iter::repeat_n(*o, t.len()))
        .collect();
    cache.rebuild(&owner_groups(&owners), |i| &all[i]);
    let want = outline_edges(all.iter());
    assert!(!want.is_empty());
    assert_eq!(cache.len(), want.len());
    assert_eq!(
        lines(cache.edges()),
        lines(want.iter()),
        "the edge buffer differs"
    );
}

/// N solids arriving one at a time (one upload each): every object's edges are built
/// exactly once, and each upload's edges equal the all-triangles rebuild.
#[test]
fn arriving_solids_cost_linear_edge_work() {
    const N: u32 = 60;
    let mut cache = OutlineCache::default();
    let mut scene = Vec::new();
    for k in 0..N {
        scene.push((k, cube([k as f32 * 3.0, 0.0, 0.0], 1.0)));
        check(&mut cache, &scene);
    }
    // the all-triangles rebuild per arrival would be 12 * N(N+1)/2 = 21960 triangles
    assert_eq!(cache.edge_work, 12 * N as u64, "edge work is not O(N)");
}

/// A changed owner (moved, retessellated) is rebuilt and only it; a removed object's
/// edges go; owners sharing edges (touching open pieces) still match across owners.
#[test]
fn changed_owners_rebuild_and_shared_edges_match() {
    let mut cache = OutlineCache::default();
    let mut scene: Vec<_> = (0..5u32)
        .map(|k| (k, cube([k as f32 * 3.0, 0.0, 0.0], 1.0)))
        .collect();
    check(&mut cache, &scene);
    let w = cache.edge_work;
    scene[2].1 = cube([6.0, 0.5, 0.0], 1.5);
    check(&mut cache, &scene);
    assert_eq!(cache.edge_work, w + 12, "only the changed owner");
    scene.remove(1);
    check(&mut cache, &scene);
    assert_eq!(cache.edge_work, w + 12, "a removal rebuilds nothing");
    // two halves of one cube, as two owners: their seam edges close across owners
    let c = cube([20.0, 0.0, 0.0], 1.0);
    scene.push((7, c[..6].to_vec()));
    scene.push((8, c[6..].to_vec()));
    check(&mut cache, &scene);
}

/// Silhouettes found on threads ([`super::silhouette_vertices`]) are the single-threaded
/// scan exactly: the same vertices in the same order, over groups split across threads.
#[test]
fn threaded_silhouettes_are_the_single_threaded_scan() {
    use super::{silhouette_vertices, silhouettes_into, Rims, SILHOUETTE_CHUNK};
    let mut seed = 12345u32;
    let mut r = move || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    };
    let mut edge = |crease: bool| OutlineEdge {
        ends: [[r(), r(), r()], [r(), r(), r()]],
        normals: [[r(), r(), r()], [r(), r(), r()]],
        centres: [[r(), r(), r()], [r(), r(), r()]],
        crease,
    };
    let owned: Vec<Rims> = [7, SILHOUETTE_CHUNK * 3 + 5, 1, SILHOUETTE_CHUNK + 9, 0]
        .iter()
        .map(|&n| Rims::new((0..n).map(|k| edge(k % 11 == 0))))
        .collect();
    let groups: Vec<_> = owned
        .iter()
        .enumerate()
        .map(|(k, e)| e.group([k as f32, 0.5, 0.25, 1.0], k % 2 == 1))
        .collect();
    for (eye, parallel) in [([3.0, -2.0, 5.0], false), ([0.0; 3], true)] {
        let f = [0.3, -0.8, 0.52];
        let mut want = Vec::new();
        for &(e, p, k, c, lift) in &groups {
            silhouettes_into(&mut want, e, p, k, c, lift, eye, f, parallel);
        }
        let got = silhouette_vertices(&groups, eye, f, parallel);
        assert!(want.len() > 1000, "fixture: silhouettes found");
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&got),
            bytemuck::cast_slice::<_, u8>(&want)
        );
    }
}
