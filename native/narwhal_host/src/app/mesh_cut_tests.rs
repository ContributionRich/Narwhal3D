// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshBooleanSplit, SplitMeshWithCurve and MeshSelfIntersect (#1678-#1680), typed as a
//! user types them.
use super::*;
use crate::app::tests::{app, typed};
use narwhal_pure_core::mesh_boolean::{closed_problem, volume};

type Q = [u32; 4];

fn needs_opennurbs() {
    assert!(
        hd::opennurbs_available(),
        "this test needs the openNURBS document and must not skip"
    );
}

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}

fn steps(a: &App) -> usize {
    doc(a).undo_count()
}

fn said(a: &App) -> String {
    a.hud.cmd.transcript().join("\n")
}

fn ids(a: &App) -> Vec<hd::Id> {
    doc(a).object_ids().to_vec()
}

fn cube(lo: P3, hi: P3) -> (Vec<P3>, Vec<Q>) {
    let v = (0..8)
        .map(|i| {
            [
                if i & 1 == 0 { lo[0] } else { hi[0] },
                if i & 2 == 0 { lo[1] } else { hi[1] },
                if i & 4 == 0 { lo[2] } else { hi[2] },
            ]
        })
        .collect();
    let f = vec![
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    (v, f)
}

fn add(a: &mut App, (vertices, faces): &(Vec<P3>, Vec<Q>)) -> hd::Id {
    a.ensure_authority().unwrap();
    a.history.authority.as_mut().unwrap().pending_archive =
        Some(hd::build::mesh(vertices, faces).unwrap());
    let g = Geometry::Mesh {
        vertices: vertices.clone(),
        triangles: crate::app::meshcmds::drawn(faces),
    };
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    a.scene.selected.clear();
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}

fn select(a: &mut App, which: &[hd::Id]) {
    a.scene.selected = a
        .scene
        .doc
        .objects
        .iter()
        .enumerate()
        .filter(|(_, o)| which.iter().any(|w| w.0 == o.id))
        .map(|(k, _)| k as u32)
        .collect();
}

fn newest(a: &App) -> hd::Id {
    *ids(a).last().unwrap()
}

/// Box split by an overlapping box: inside + outside volumes sum to the box's (1e-9) in
/// ONE Undo step, the cutter stays; apart boxes change nothing and record nothing.
#[test]
fn mesh_boolean_split_box_by_box() {
    needs_opennurbs();
    let mut a = app();
    let target = add(&mut a, &cube([0.0; 3], [2.0, 3.0, 4.0]));
    let cutter = add(&mut a, &cube([1.0, -1.0, 1.5], [5.0, 5.0, 3.0]));
    let far = add(&mut a, &cube([10.0; 3], [11.0; 3]));
    let before = steps(&a);
    select(&mut a, &[target]);
    typed(&mut a, "MeshBooleanSplit\n");
    assert_eq!(
        a.pick_for_prompt().as_deref(),
        Some("Select cutting meshes:")
    );
    select(&mut a, &[far]);
    typed(&mut a, "\n");
    assert!(
        said(&a).ends_with("do not split the meshes; nothing changed"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before);
    select(&mut a, &[target]);
    typed(&mut a, "MeshBooleanSplit\n");
    select(&mut a, &[cutter]);
    typed(&mut a, "\n");
    assert_eq!(steps(&a), before + 1, "{}", said(&a));
    let now = ids(&a);
    assert_eq!(now.len(), 4, "{}", said(&a));
    assert!(now.contains(&cutter) && !now.contains(&target));
    let mut vols = Vec::new();
    for id in &now[2..] {
        let (v, f) = doc(&a).mesh_faces(*id).unwrap();
        assert!(closed_problem(&v, &f).is_none());
        vols.push(volume(&v, &f));
    }
    vols.sort_by(f64::total_cmp);
    assert!((vols[0] - 4.5).abs() < 1e-9, "{vols:?}");
    assert!((vols[0] + vols[1] - 24.0).abs() < 1e-9, "{vols:?}");
    typed(&mut a, "Undo\n");
    assert_eq!(ids(&a), [target, cutter, far]);
    // Not a mesh, and an unknown option, refused by name.
    typed(&mut a, "Line\n0,0,0\n1,1,1\n");
    let line = newest(&a);
    select(&mut a, &[target]);
    typed(&mut a, "MeshBooleanSplit\n");
    select(&mut a, &[line]);
    typed(&mut a, "\n");
    assert!(said(&a).contains("is not a mesh"), "{}", said(&a));
    typed(&mut a, "MeshBooleanSplit Bogus=1\n");
    assert!(said(&a).ends_with("unknown option 'Bogus=1'; nothing changed"));
}

/// Square plane split by a straight line: two meshes whose areas sum to the square's,
/// ONE Undo step; a curved cutter is refused as not implemented.
#[test]
fn split_mesh_with_curve_square_by_line() {
    needs_opennurbs();
    let mut a = app();
    let sq = add(
        &mut a,
        &(
            vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 2.0, 0.0],
                [0.0, 2.0, 0.0],
            ],
            vec![[0, 1, 2, 3]],
        ),
    );
    typed(&mut a, "Circle\n1,1,3\n0.5\n");
    let circle = newest(&a);
    typed(&mut a, "Line\n0.7,-1,5\n0.7,3,5\n");
    let line = newest(&a);
    let before = steps(&a);
    select(&mut a, &[sq]);
    typed(&mut a, "SplitMeshWithCurve Direction=Z\n");
    assert_eq!(
        a.pick_for_prompt().as_deref(),
        Some("Select cutting curves:")
    );
    select(&mut a, &[circle]);
    typed(&mut a, "\n");
    assert!(said(&a).contains("is not implemented yet"), "{}", said(&a));
    assert_eq!(steps(&a), before);
    select(&mut a, &[sq]);
    typed(&mut a, "SplitMeshWithCurve Direction=Z\n");
    select(&mut a, &[line]);
    typed(&mut a, "\n");
    assert_eq!(steps(&a), before + 1, "{}", said(&a));
    let now = ids(&a);
    assert!(!now.contains(&sq) && now.contains(&line));
    let areas: Vec<f64> = now[2..]
        .iter()
        .map(|id| {
            let (v, f) = doc(&a).mesh_faces(*id).unwrap();
            let t: Vec<[u32; 3]> = f.iter().map(|f| [f[0], f[1], f[2]]).collect();
            narwhal_pure_core::mesh_split::area(&v, &t)
        })
        .collect();
    assert_eq!(areas.len(), 2, "{}", said(&a));
    assert!((areas.iter().sum::<f64>() - 4.0).abs() < 1e-9, "{areas:?}");
    typed(&mut a, "SplitMeshWithCurve Direction=Diagonal\n");
    assert!(said(&a).ends_with("Direction must be View, X, Y or Z; nothing changed"));
}

/// Two crossing triangles in one mesh: one polyline in ONE Undo step; a clean box gives
/// none and no Undo record.
#[test]
fn mesh_self_intersect_crossing_and_clean() {
    needs_opennurbs();
    let mut a = app();
    let crossing = add(
        &mut a,
        &(
            vec![
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [0.0, 4.0, 0.0],
                [1.0, 1.0, -1.0],
                [1.0, 1.0, 1.0],
                [5.0, 1.0, 0.0],
            ],
            vec![[0, 1, 2, 2], [3, 4, 5, 5]],
        ),
    );
    let clean = add(&mut a, &cube([10.0; 3], [11.0; 3]));
    let before = steps(&a);
    select(&mut a, &[clean]);
    typed(&mut a, "MeshSelfIntersect\n");
    assert!(
        said(&a).ends_with("no self-intersections found; nothing changed"),
        "{}",
        said(&a)
    );
    assert_eq!((steps(&a), ids(&a).len()), (before, 2));
    select(&mut a, &[crossing]);
    typed(&mut a, "MeshSelfIntersect\n");
    assert!(said(&a).ends_with("made 1 polyline(s)"), "{}", said(&a));
    assert_eq!((steps(&a), ids(&a).len()), (before + 1, 3));
    let o = a.scene.doc.objects.last().unwrap();
    let Geometry::Curve(c) = &o.geometry else {
        panic!("a polyline")
    };
    assert_eq!((c.order, c.cvs.len()), (2, 8));
    let mut xs: Vec<f64> = c.cvs.chunks(4).map(|p| p[0]).collect();
    xs.sort_by(f64::total_cmp);
    assert!(
        (xs[0] - 1.0).abs() < 1e-12 && (xs[1] - 3.0).abs() < 1e-12,
        "{xs:?}"
    );
    typed(&mut a, "Undo\n");
    assert_eq!(ids(&a).len(), 2);
    typed(&mut a, "MeshSelfIntersect Bogus=1\n");
    assert!(said(&a).ends_with("unknown option 'Bogus=1'; nothing changed"));
}
