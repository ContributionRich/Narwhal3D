mod common;

use common::*;
use narwhal_subd_core::{Cage, CageError, EdgeTag, VertexTag};

const SQUARE: [[f64; 3]; 5] = [
    [0.0, 0.0, 0.0],
    [1.0, 0.0, 0.0],
    [1.0, 1.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.5, 0.5, 1.0],
];

#[test]
fn box_cage_topology() {
    let cage = cube();
    assert_eq!(
        (cage.vertex_count(), cage.edge_count(), cage.face_count()),
        (8, 12, 6)
    );
    for v in cage.vertex_ids() {
        assert_eq!(cage.vertex_edges(v).unwrap().len(), 3);
        assert_eq!(cage.vertex_tag(v), Ok(VertexTag::Smooth));
    }
    for e in cage.edge_ids() {
        assert!(!cage.is_boundary(e).unwrap());
        assert_eq!(cage.edge_tag(e), Ok(EdgeTag::Smooth));
    }
}

#[test]
fn halfedges_walk_faces_and_cross_edges() {
    let cage = cube();
    for e in cage.edge_ids() {
        for h in cage.edge_halfedges(e).unwrap() {
            let next = cage.next(h).unwrap();
            let twin = cage.twin(h).unwrap().expect("closed cage");
            assert_ne!(twin.face, h.face);
            assert_eq!(cage.twin(twin), Ok(Some(h)));
            assert_eq!(cage.halfedge_edge(twin), Ok(e));
            assert_eq!(cage.origin(twin), cage.origin(next));
            assert_eq!(cage.prev(next), Ok(h));
            assert_eq!(cage.next(cage.prev(h).unwrap()), Ok(h));
        }
    }
    let face = cage.face_ids().next().unwrap();
    let edges = cage.face_edges(face).unwrap();
    let vertices = cage.face_vertices(face).unwrap();
    for i in 0..4 {
        assert_eq!(
            cage.edge_between(vertices[i], vertices[(i + 1) % 4]),
            Some(edges[i])
        );
    }
    let open = grid(1, 1);
    let h = open.edge_halfedges(edge(&open, 0, 1)).unwrap()[0];
    assert_eq!(open.twin(h), Ok(None));
}

#[test]
fn ngon_cage_with_mixed_face_sizes() {
    // A pentagonal prism: two pentagons and five quads.
    let mut points = Vec::new();
    for z in [0.0, 1.0] {
        for p in [[0.0, 0.0], [2.0, 0.0], [3.0, 2.0], [1.0, 3.0], [-1.0, 2.0]] {
            points.push([p[0], p[1], z]);
        }
    }
    let mut faces: Vec<Vec<usize>> = vec![vec![4, 3, 2, 1, 0], vec![5, 6, 7, 8, 9]];
    for i in 0..5 {
        let j = (i + 1) % 5;
        faces.push(vec![i, j, j + 5, i + 5]);
    }
    let cage = Cage::from_faces(&points, &faces).unwrap();
    assert_eq!(
        (cage.vertex_count(), cage.edge_count(), cage.face_count()),
        (10, 15, 7)
    );
    let cap = cage.face_ids().next().unwrap();
    assert_eq!(cage.face_vertices(cap).unwrap().len(), 5);
}

#[test]
fn refusals_are_named() {
    let bad = |faces: &[&[usize]]| Cage::from_faces(&SQUARE, faces).unwrap_err();
    assert_eq!(bad(&[&[0, 1]]), CageError::FaceTooSmall);
    assert_eq!(
        bad(&[&[0, 1, 0]]),
        CageError::RepeatedFaceVertex { vertex: 0 }
    );
    assert_eq!(bad(&[&[0, 1, 9]]), CageError::VertexOutOfRange { index: 9 });
    // Three faces on edge 0-1.
    let fin = bad(&[&[0, 1, 2], &[1, 0, 3], &[0, 1, 4]]);
    assert_eq!(fin, CageError::NonManifoldEdge { a: 0, b: 1 });
    assert!(fin.to_string().contains("non-manifold edge"));
    let flipped = bad(&[&[0, 1, 2], &[0, 1, 3]]);
    assert_eq!(flipped, CageError::InconsistentOrientation { a: 0, b: 1 });
    assert!(flipped.to_string().contains("orientation"));
    let lonely = bad(&[&[0, 1, 2, 3]]);
    assert_eq!(lonely, CageError::IsolatedVertex { vertex: 4 });
    assert!(lonely.to_string().contains("isolated vertex"));

    // Two triangles meeting only at vertex 2.
    let points = [SQUARE[0], SQUARE[1], SQUARE[2], SQUARE[3], SQUARE[4]];
    let bowtie = Cage::from_faces(&points, &[[0, 1, 2], [2, 3, 4]]).unwrap_err();
    assert_eq!(bowtie, CageError::NonManifoldVertex { vertex: 2 });
    assert!(bowtie.to_string().contains("non-manifold vertex"));

    let mut nan = SQUARE;
    nan[0][1] = f64::NAN;
    assert_eq!(
        Cage::from_faces(&nan, &[[0, 1, 2]]).unwrap_err(),
        CageError::NonFinitePoint
    );
    let mut cage = cube();
    let v = vertex(&cage, 0);
    assert_eq!(
        cage.set_point(v, [f64::INFINITY, 0.0, 0.0]),
        Err(CageError::NonFinitePoint)
    );
    assert_eq!(cage.point(v), Ok([0.0; 3]));
}

#[test]
fn a_refused_face_changes_nothing() {
    let mut cage = grid(1, 1);
    let before = cage.encode().unwrap();
    let v: Vec<_> = cage.vertex_ids().collect();
    // Edge 2-0 would be new, edge 0-1 runs the wrong way.
    assert!(cage.add_face(&[v[2], v[0], v[1]]).is_err());
    assert_eq!(cage.edge_count(), 4);
    assert_eq!(cage.encode().unwrap(), before);
}

#[test]
fn tag_derivation_table() {
    // Interior vertex 4 of a 2x2 sheet, by crease count and pin.
    let spokes = [1, 3, 5, 7];
    let table = [
        (0, false, VertexTag::Smooth),
        (1, false, VertexTag::Dart),
        (2, false, VertexTag::Crease),
        (3, false, VertexTag::Corner),
        (4, false, VertexTag::Corner),
        (0, true, VertexTag::Corner),
        (1, true, VertexTag::Corner),
        (2, true, VertexTag::Corner),
    ];
    for (creases, pinned, want) in table {
        let mut cage = grid(2, 2);
        for &other in &spokes[..creases] {
            cage.set_edge_crease(edge(&cage, 4, other), true).unwrap();
        }
        let v = vertex(&cage, 4);
        cage.set_corner(v, pinned).unwrap();
        assert_eq!(
            cage.vertex_tag(v),
            Ok(want),
            "{creases} creases, pinned {pinned}"
        );
        assert_eq!(cage.is_pinned(v), Ok(pinned));
    }
    // Boundary: the sheet corner and mid-side are both crease vertices until
    // pinned; an interior crease into a boundary vertex makes it a corner.
    let mut cage = grid(2, 2);
    for n in [0, 1] {
        assert_eq!(cage.vertex_tag(vertex(&cage, n)), Ok(VertexTag::Crease));
    }
    cage.set_edge_crease(edge(&cage, 1, 4), true).unwrap();
    assert_eq!(cage.vertex_tag(vertex(&cage, 1)), Ok(VertexTag::Corner));
}

#[test]
fn edge_tags_boundary_and_smooth_x() {
    let mut cage = grid(2, 2);
    let rim = edge(&cage, 0, 1);
    let spoke = edge(&cage, 1, 4);
    assert!(cage.is_boundary(rim).unwrap());
    assert_eq!(cage.edge_tag(rim), Ok(EdgeTag::Crease));
    assert_eq!(cage.set_edge_crease(rim, true), Ok(()));
    assert_eq!(
        cage.set_edge_crease(rim, false),
        Err(CageError::BoundaryEdgeIsAlwaysCrease)
    );
    // Only one end of the spoke is tagged.
    assert_eq!(cage.edge_tag(spoke), Ok(EdgeTag::Smooth));
    assert_eq!(cage.is_smooth_x(spoke), Ok(false));
    // Pin the other end: both ends are now non-smooth.
    cage.set_corner(vertex(&cage, 4), true).unwrap();
    assert_eq!(cage.is_smooth_x(spoke), Ok(true));
    assert_eq!(cage.is_smooth_x(rim), Ok(false));
    cage.set_edge_crease(spoke, true).unwrap();
    assert_eq!(cage.edge_tag(spoke), Ok(EdgeTag::Crease));
    assert_eq!(cage.is_smooth_x(spoke), Ok(false));
    cage.set_edge_crease(spoke, false).unwrap();
    assert_eq!(cage.edge_tag(spoke), Ok(EdgeTag::Smooth));
}

#[test]
fn removing_faces_keeps_ids_stable() {
    let mut cage = cube();
    let faces: Vec<_> = cage.face_ids().collect();
    let loop_ids = cage.face_vertices(faces[1]).unwrap();
    let rim = cage.face_edges(faces[1]).unwrap()[0];
    let keep = cage.face_edges(faces[0]).unwrap();
    cage.set_edge_crease(rim, true).unwrap();
    cage.remove_faces(&[faces[1]]).unwrap();
    assert_eq!(
        (cage.vertex_count(), cage.edge_count(), cage.face_count()),
        (8, 12, 5)
    );
    assert_eq!(cage.face_vertices(faces[1]), Err(CageError::StaleId));
    assert_eq!(cage.face_edges(faces[0]), Ok(keep));
    assert!(cage.is_boundary(rim).unwrap());
    assert_eq!(cage.validate(), Ok(()));

    // Refilling reuses the slot under a new generation; the old crease mark
    // went away with the boundary.
    let refill = cage.add_face(&loop_ids).unwrap();
    assert_eq!(refill.index, faces[1].index);
    assert_ne!(refill.generation, faces[1].generation);
    assert_eq!(cage.face_vertices(faces[1]), Err(CageError::StaleId));
    assert_eq!(cage.edge_tag(rim), Ok(EdgeTag::Smooth));

    // A face that takes its own edges and vertices with it.
    let mut sheet = grid(2, 1);
    let first = sheet.face_ids().next().unwrap();
    let gone = vertex(&sheet, 0);
    let dead_edge = edge(&sheet, 0, 1);
    sheet.remove_faces(&[first, first]).unwrap();
    assert_eq!(
        (sheet.vertex_count(), sheet.edge_count(), sheet.face_count()),
        (4, 4, 1)
    );
    assert_eq!(sheet.point(gone), Err(CageError::StaleId));
    assert_eq!(sheet.edge_tag(dead_edge), Err(CageError::StaleId));
    let reused = sheet.add_vertex([9.0, 9.0, 9.0]).unwrap();
    assert_eq!(reused.index, gone.index);
    assert_eq!(sheet.point(gone), Err(CageError::StaleId));

    // An edge can vanish while both its ends stay: its pair is forgotten.
    let mut cage = cube();
    let faces: Vec<_> = cage.face_ids().collect();
    let (front, left) = (faces[2], faces[4]);
    let [a, b] = [vertex(&cage, 0), vertex(&cage, 4)];
    let loops = [front, left].map(|f| cage.face_vertices(f).unwrap());
    cage.remove_faces(&[front, left]).unwrap();
    assert_eq!((cage.vertex_count(), cage.edge_count()), (8, 11));
    assert_eq!(cage.edge_between(a, b), None);
    for loop_ids in &loops {
        cage.add_face(loop_ids).unwrap();
    }
    assert!(cage.edge_between(a, b).is_some());
    assert_eq!(cage.edge_count(), 12);
    assert_eq!(cage.validate(), Ok(()));
}

#[test]
fn removal_that_would_pinch_a_vertex_is_refused() {
    // Removing two opposite quads around the middle of a 2x2 sheet leaves two
    // quads touching at that vertex only.
    let mut cage = grid(2, 2);
    let faces: Vec<_> = cage.face_ids().collect();
    let before = cage.encode().unwrap();
    assert_eq!(
        cage.remove_faces(&[faces[1], faces[2]]),
        Err(CageError::NonManifoldVertex { vertex: 4 })
    );
    assert_eq!(cage.encode().unwrap(), before);
}
