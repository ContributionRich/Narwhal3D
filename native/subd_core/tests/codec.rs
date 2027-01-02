mod common;

use common::*;
use narwhal_subd_core::{Cage, CageError, CodecError, CODEC_VERSION};

/// A cage using every record field: pin, crease, n-gon-free boundary and dead
/// slots in all three tables.
fn worked_cage() -> Cage {
    let mut cage = grid(3, 2);
    let first = cage.face_ids().next().unwrap();
    cage.remove_faces(&[first]).unwrap();
    let pinned = cage.vertex_ids().last().unwrap();
    cage.set_corner(pinned, true).unwrap();
    let inner = cage
        .edge_ids()
        .find(|&e| !cage.is_boundary(e).unwrap())
        .unwrap();
    cage.set_edge_crease(inner, true).unwrap();
    cage
}

#[test]
fn round_trip_keeps_ids_tags_and_dead_slots() {
    for cage in [cube(), grid(1, 1), worked_cage(), Cage::new()] {
        let bytes = cage.encode().unwrap();
        let back = Cage::decode(&bytes).unwrap();
        assert_eq!(back.encode().unwrap(), bytes);
        assert_eq!(back.content_hash(), cage.content_hash());
        assert!(back.vertex_ids().eq(cage.vertex_ids()));
        assert!(back.edge_ids().eq(cage.edge_ids()));
        assert!(back.face_ids().eq(cage.face_ids()));
        for v in cage.vertex_ids() {
            assert_eq!(back.point(v), cage.point(v));
            assert_eq!(back.is_pinned(v), cage.is_pinned(v));
            assert_eq!(back.vertex_tag(v), cage.vertex_tag(v));
        }
        for e in cage.edge_ids() {
            assert_eq!(back.edge_tag(e), cage.edge_tag(e));
            assert_eq!(back.edge_vertices(e), cage.edge_vertices(e));
        }
        for f in cage.face_ids() {
            assert_eq!(back.face_vertices(f), cage.face_vertices(f));
            assert_eq!(back.face_edges(f), cage.face_edges(f));
        }
    }
    // Dead slots keep their generations, so both copies hand out the same id.
    let mut a = worked_cage();
    let mut b = Cage::decode(&a.encode().unwrap()).unwrap();
    let ida = a.add_vertex([9.0, 9.0, 9.0]).unwrap();
    assert_eq!(ida.generation, 1);
    assert_eq!(b.add_vertex([9.0, 9.0, 9.0]), Ok(ida));
}

#[test]
fn an_invalid_cage_is_not_written() {
    let mut cage = cube();
    cage.add_vertex([5.0, 5.0, 5.0]).unwrap();
    assert_eq!(cage.encode(), Err(CageError::IsolatedVertex { vertex: 8 }));
}

#[test]
fn content_hash_follows_content_not_ids() {
    let base = cube().content_hash();
    assert_eq!(cube().content_hash(), base);

    let mut moved = cube();
    moved.set_point(vertex(&moved, 7), [1.0, 1.0, 2.0]).unwrap();
    let mut pinned = cube();
    pinned.set_corner(vertex(&pinned, 7), true).unwrap();
    let mut creased = cube();
    creased.set_edge_crease(edge(&creased, 0, 1), true).unwrap();
    let mut other_crease = cube();
    other_crease
        .set_edge_crease(edge(&other_crease, 0, 2), true)
        .unwrap();
    let mut turned = CUBE_FACES;
    turned[0].rotate_left(1);
    let turned = Cage::from_faces(&cube_points(), &turned).unwrap();
    let hashes = [
        base,
        moved.content_hash(),
        pinned.content_hash(),
        creased.content_hash(),
        other_crease.content_hash(),
        turned.content_hash(),
    ];
    for i in 0..hashes.len() {
        for j in 0..i {
            assert_ne!(hashes[i], hashes[j], "{i} and {j}");
        }
    }

    // Same content under other ids: remove a face and put it back, which
    // leaves a new generation but the same slot order.
    let mut refilled = cube();
    let last = refilled.face_ids().last().unwrap();
    let loop_ids = refilled.face_vertices(last).unwrap();
    refilled.remove_faces(&[last]).unwrap();
    refilled.add_face(&loop_ids).unwrap();
    assert_ne!(refilled.encode().unwrap(), cube().encode().unwrap());
    assert_eq!(refilled.content_hash(), base);

    // A leading dead vertex slot shifts raw indices but not the content.
    let mut shifted = Cage::new();
    let spare = shifted.add_vertex([7.0, 7.0, 7.0]).unwrap();
    let points = cube_points();
    let tri = [points[0], points[1], points[2]];
    let ids: Vec<_> = tri.map(|p| shifted.add_vertex(p).unwrap()).to_vec();
    let lead = shifted.add_face(&[spare, ids[1], ids[0]]).unwrap();
    let kept = shifted.add_face(&ids).unwrap();
    shifted.remove_faces(&[lead]).unwrap();
    assert!(shifted.face_vertices(kept).is_ok());
    let plain = Cage::from_faces(&tri, &[[0, 1, 2]]).unwrap();
    assert_ne!(shifted.vertex_ids().next(), plain.vertex_ids().next());
    assert_eq!(shifted.content_hash(), plain.content_hash());
}

/// The record of one triangle, assembled by hand to pin the byte layout.
fn triangle_record(
    version: u16,
    first_x: f64,
    pin: u8,
    edges: &[(u32, u32, u8)],
    face: &[u32],
) -> Vec<u8> {
    let mut out = b"NSCG".to_vec();
    out.extend(version.to_le_bytes());
    out.extend(3u32.to_le_bytes());
    for (i, p) in [[first_x, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
        .iter()
        .enumerate()
    {
        out.extend(0u32.to_le_bytes());
        out.push(1);
        for c in p {
            out.extend(c.to_le_bytes());
        }
        out.push(if i == 0 { pin } else { 0 });
    }
    out.extend((edges.len() as u32).to_le_bytes());
    for &(a, b, crease) in edges {
        out.extend(0u32.to_le_bytes());
        out.push(1);
        out.extend(a.to_le_bytes());
        out.extend(b.to_le_bytes());
        out.push(crease);
    }
    out.extend(1u32.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.push(1);
    out.extend((face.len() as u32).to_le_bytes());
    for v in face {
        out.extend(v.to_le_bytes());
    }
    out
}

const EDGES: [(u32, u32, u8); 3] = [(0, 1, 0), (1, 2, 0), (2, 0, 0)];

#[test]
fn record_layout_is_version_1() {
    assert_eq!(CODEC_VERSION, 1);
    let points = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let cage = Cage::from_faces(&points, &[[0, 1, 2]]).unwrap();
    assert_eq!(
        cage.encode().unwrap(),
        triangle_record(1, 0.0, 0, &EDGES, &[0, 1, 2])
    );
}

#[test]
fn damaged_records_are_refused_by_name() {
    let decode = |bytes: &[u8]| Cage::decode(bytes).unwrap_err();
    let good = triangle_record(1, 0.0, 0, &EDGES, &[0, 1, 2]);
    assert!(Cage::decode(&good).is_ok());
    assert_eq!(decode(b"3dm!"), CodecError::NotACageRecord);
    assert_eq!(
        decode(&triangle_record(2, 0.0, 0, &EDGES, &[0, 1, 2])),
        CodecError::UnsupportedVersion(2)
    );
    for cut in 4..good.len() {
        assert_eq!(decode(&good[..cut]), CodecError::Truncated, "cut {cut}");
    }
    let mut long = good.clone();
    long.push(0);
    assert_eq!(decode(&long), CodecError::TrailingBytes);

    let with =
        |edges: &[(u32, u32, u8)], face: &[u32]| decode(&triangle_record(1, 0.0, 0, edges, face));
    let invalid = CodecError::Invalid;
    assert_eq!(
        decode(&triangle_record(1, 0.0, 2, &EDGES, &[0, 1, 2])),
        invalid("flag byte is not 0 or 1")
    );
    assert_eq!(
        decode(&triangle_record(1, f64::NAN, 0, &EDGES, &[0, 1, 2])),
        CodecError::Cage(CageError::NonFinitePoint)
    );
    let face = [0, 1, 2];
    assert_eq!(
        with(&[(0, 0, 0), EDGES[1], EDGES[2]], &face),
        invalid("edge ends are not two live vertices")
    );
    assert_eq!(
        with(&[(0, 9, 0), EDGES[1], EDGES[2]], &face),
        invalid("edge ends are not two live vertices")
    );
    assert_eq!(
        with(&[EDGES[0], EDGES[1], EDGES[2], (1, 0, 0)], &face),
        invalid("two edges join the same vertices")
    );
    assert_eq!(
        with(&EDGES, &[0, 1, 9]),
        invalid("face names a missing vertex")
    );
    assert_eq!(
        with(&EDGES, &[0, 1]),
        CodecError::Cage(CageError::FaceTooSmall)
    );
    assert_eq!(
        with(&EDGES[..2], &face),
        invalid("face side has no edge record")
    );
    assert_eq!(
        with(&[(0, 1, 1), EDGES[1], EDGES[2]], &face),
        invalid("boundary edge carries a crease mark")
    );

    // A fourth vertex on an edge that no face uses.
    let mut stray = good.clone();
    let faces_at = stray.len() - (4 + 4 + 1 + 4 + 12);
    let edges_at = faces_at - 4 - 3 * (4 + 1 + 9);
    let mut vertex = Vec::new();
    vertex.extend(0u32.to_le_bytes());
    vertex.push(1);
    vertex.extend([0u8; 25]);
    stray[6..10].copy_from_slice(&4u32.to_le_bytes());
    let mut edge = Vec::new();
    edge.extend(0u32.to_le_bytes());
    edge.push(1);
    edge.extend(0u32.to_le_bytes());
    edge.extend(3u32.to_le_bytes());
    edge.push(0);
    stray[edges_at..edges_at + 4].copy_from_slice(&4u32.to_le_bytes());
    stray.splice(faces_at..faces_at, edge);
    stray.splice(edges_at..edges_at, vertex);
    assert_eq!(decode(&stray), invalid("edge belongs to no face"));
}
