//! OBJ writer/reader format, round-trip, negative-index, face-form, continuation,
//! ignored-kind and refusal cases retired from `spike/test_obj_writer.py`,
//! `spike/test_obj_reader.py`, and computational checks in `spike/test_native_obj.py`.

use std::collections::BTreeMap;

use narwhal_pure_core::obj::{
    narwhal_pure_core_obj_decode, narwhal_pure_core_obj_decode_size,
    narwhal_pure_core_obj_encode_into,
};

#[derive(Debug, PartialEq)]
struct DecodedMesh {
    name: Vec<u8>,
    verts: Vec<[f64; 3]>,
    faces: Vec<Vec<i64>>,
}

#[derive(Debug, PartialEq)]
struct DecodedObj {
    meshes: Vec<DecodedMesh>,
    ignored: BTreeMap<Vec<u8>, i64>,
}

type MeshInput<'a> = (&'a [u8], &'a [[f64; 3]], &'a [&'a [i32]]);

fn encode_obj(meshes: &[MeshInput<'_>]) -> Result<Vec<u8>, i32> {
    let mut verts = Vec::new();
    let mut names = Vec::new();
    let mut name_lens = Vec::new();
    let mut vert_counts = Vec::new();
    let mut face_counts = Vec::new();
    let mut arities = Vec::new();
    let mut indices = Vec::new();

    for &(name, mverts, mfaces) in meshes {
        names.extend_from_slice(name);
        name_lens.push(name.len() as i64);
        vert_counts.push(mverts.len() as i64);
        for v in mverts {
            verts.extend_from_slice(v);
        }
        face_counts.push(mfaces.len() as i64);
        for &face in mfaces {
            arities.push(face.len() as i64);
            indices.extend_from_slice(face);
        }
    }

    let cap = 64
        + names.len()
        + 8 * name_lens.len()
        + 80 * (verts.len() / 3)
        + 24 * indices.len()
        + 8 * arities.len();
    let mut out = vec![0xa5u8; cap];
    let mut written = -1i64;
    let rc = unsafe {
        narwhal_pure_core_obj_encode_into(
            verts.as_ptr(),
            (verts.len() / 3) as i64,
            names.as_ptr(),
            names.len() as i64,
            name_lens.as_ptr(),
            vert_counts.as_ptr(),
            face_counts.as_ptr(),
            arities.as_ptr(),
            arities.len() as i64,
            indices.as_ptr(),
            indices.len() as i64,
            name_lens.len() as i64,
            out.as_mut_ptr(),
            out.len(),
            &mut written,
        )
    };
    if rc != 0 {
        assert_eq!(written, -1);
        assert!(out.iter().all(|b| *b == 0xa5));
        return Err(rc);
    }
    assert!(written >= 0 && (written as usize) <= out.len());
    out.truncate(written as usize);
    Ok(out)
}

fn decode_obj(data: &[u8]) -> Result<DecodedObj, i64> {
    let size = unsafe { narwhal_pure_core_obj_decode_size(data.as_ptr(), data.len()) };
    if size < 0 {
        return Err(size);
    }
    let mut out = vec![0u8; size as usize];
    let rc = unsafe {
        narwhal_pure_core_obj_decode(data.as_ptr(), data.len(), out.as_mut_ptr(), out.len())
    };
    assert_eq!(rc, 0);

    let read_u32 = |off: usize| u32::from_le_bytes(out[off..off + 4].try_into().unwrap());
    let read_i64 = |off: usize| i64::from_le_bytes(out[off..off + 8].try_into().unwrap());
    let read_f64 = |off: usize| f64::from_le_bytes(out[off..off + 8].try_into().unwrap());

    assert_eq!(read_u32(0), 0x3344_5741); // "AWD3"
    assert_eq!(read_u32(4), 1);
    let mesh_count = read_u32(8) as usize;
    let ignored_count = read_u32(12) as usize;
    assert_eq!(&out[16..24], &[0u8; 8]);
    let mut off = 24usize;

    let mut name_lens = Vec::with_capacity(mesh_count);
    for _ in 0..mesh_count {
        name_lens.push(read_i64(off) as usize);
        off += 8;
    }
    let mut names = Vec::with_capacity(mesh_count);
    for len in name_lens {
        names.push(out[off..off + len].to_vec());
        off += len;
    }
    let mut vcounts = Vec::with_capacity(mesh_count);
    for _ in 0..mesh_count {
        vcounts.push(read_i64(off) as usize);
        off += 8;
    }
    let mut fcounts = Vec::with_capacity(mesh_count);
    for _ in 0..mesh_count {
        fcounts.push(read_i64(off) as usize);
        off += 8;
    }
    let total_faces: usize = fcounts.iter().sum();
    let mut arities = Vec::with_capacity(total_faces);
    for _ in 0..total_faces {
        arities.push(read_i64(off) as usize);
        off += 8;
    }
    let total_vcoords: usize = vcounts.iter().sum();
    let mut flat_verts = Vec::with_capacity(total_vcoords);
    for _ in 0..total_vcoords {
        flat_verts.push(read_f64(off));
        off += 8;
    }
    let mut flat_faces = Vec::with_capacity(total_faces);
    for arity in arities {
        let mut face = Vec::with_capacity(arity);
        for _ in 0..arity {
            face.push(read_i64(off));
            off += 8;
        }
        flat_faces.push(face);
    }

    let mut ign_lens = Vec::with_capacity(ignored_count);
    for _ in 0..ignored_count {
        ign_lens.push(read_i64(off) as usize);
        off += 8;
    }
    let mut ign_names = Vec::with_capacity(ignored_count);
    for len in ign_lens {
        ign_names.push(out[off..off + len].to_vec());
        off += len;
    }
    let mut ignored = BTreeMap::new();
    for name in ign_names {
        let count = read_i64(off);
        off += 8;
        ignored.insert(name, count);
    }
    assert_eq!(off, out.len());

    let mut meshes = Vec::with_capacity(mesh_count);
    let mut v_cursor = 0usize;
    let mut f_cursor = 0usize;
    for i in 0..mesh_count {
        let vc = vcounts[i];
        assert_eq!(vc % 3, 0);
        let verts: Vec<[f64; 3]> = flat_verts[v_cursor..v_cursor + vc]
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        v_cursor += vc;
        let fc = fcounts[i];
        let faces = flat_faces[f_cursor..f_cursor + fc].to_vec();
        f_cursor += fc;
        meshes.push(DecodedMesh {
            name: names[i].clone(),
            verts,
            faces,
        });
    }

    Ok(DecodedObj { meshes, ignored })
}

#[test]
fn writer_header_one_based_indices_and_two_mesh_continuation() {
    let floor_v = [
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [10.0, 10.0, 0.0],
        [0.0, 10.0, 0.0],
    ];
    let roof_v = [
        [0.0, 0.0, 5.0],
        [10.0, 0.0, 5.0],
        [10.0, 10.0, 5.0],
        [0.0, 10.0, 5.0],
    ];
    let floor_f: &[&[i32]] = &[&[0, 1, 2], &[0, 2, 3]];
    let roof_f: &[&[i32]] = &[&[0, 1, 2, 3]];

    let bytes = encode_obj(&[(b"floor", &floor_v, floor_f), (b"roof", &roof_v, roof_f)])
        .expect("two-mesh encode");
    let text = std::str::from_utf8(&bytes).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "# Narwhal 3D");
    assert!(lines.contains(&"f 1 2 3"));
    assert!(lines.contains(&"f 1 3 4"));
    assert!(lines.contains(&"f 5 6 7 8"));
    assert!(!text.contains("f 0 "));

    // Writer -> reader round-trip preserves names, vertices, and local faces.
    let decoded = decode_obj(&bytes).expect("two-mesh decode");
    assert!(decoded.ignored.is_empty());
    assert_eq!(decoded.meshes.len(), 2);
    assert_eq!(decoded.meshes[0].name, b"floor");
    assert_eq!(decoded.meshes[0].verts, floor_v);
    assert_eq!(decoded.meshes[0].faces, vec![vec![0, 1, 2], vec![0, 2, 3]]);
    assert_eq!(decoded.meshes[1].name, b"roof");
    assert_eq!(decoded.meshes[1].verts, roof_v);
    assert_eq!(decoded.meshes[1].faces, vec![vec![0, 1, 2, 3]]);
}

#[test]
fn writer_refuses_out_of_range_index_and_short_face() {
    let two_verts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    assert_eq!(encode_obj(&[(b"m", &two_verts, &[&[0, 1, 5]])]), Err(-2));
    assert_eq!(encode_obj(&[(b"m", &two_verts, &[&[0, 1]])]), Err(-2));
}

#[test]
fn reader_round_trips_quad_and_tri_writer_output() {
    let quad_v = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    let tri_v = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 3.0, 0.0]];
    let bytes = encode_obj(&[
        (b"quad", &quad_v, &[&[0, 1, 2], &[1, 3, 2]]),
        (b"tri", &tri_v, &[&[0, 1, 2]]),
    ])
    .unwrap();
    let decoded = decode_obj(&bytes).unwrap();
    assert_eq!(decoded.meshes.len(), 2);
    assert_eq!(decoded.meshes[0].name, b"quad");
    assert_eq!(decoded.meshes[0].verts, quad_v);
    assert_eq!(decoded.meshes[0].faces, vec![vec![0, 1, 2], vec![1, 3, 2]]);
    assert_eq!(decoded.meshes[1].name, b"tri");
    assert_eq!(decoded.meshes[1].verts, tri_v);
    assert_eq!(decoded.meshes[1].faces, vec![vec![0, 1, 2]]);
}

#[test]
fn reader_negative_indices_and_all_four_face_forms() {
    let data = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nv 1 1 0\n\
                 f -4 -3 -2 -1\n\
                 f 1 2 3\n\
                 f 1/2 2/3 3/4\n\
                 f 1//2 2//3 3//4\n\
                 f 1/2/3 2/3/4 3/4/5\n";
    let decoded = decode_obj(data).unwrap();
    assert_eq!(decoded.meshes.len(), 1);
    assert_eq!(decoded.meshes[0].name, b""); // no o/g -> host substitutes filename stem
    assert_eq!(
        decoded.meshes[0].faces,
        vec![
            vec![0, 1, 2, 3],
            vec![0, 1, 2],
            vec![0, 1, 2],
            vec![0, 1, 2],
            vec![0, 1, 2],
        ]
    );
}

#[test]
fn reader_rejects_missing_positive_negative_indices_and_short_vertex() {
    assert!(decode_obj(b"v 0 0 0\nv 1 0 0\nf 1 2 99\n").is_err());
    assert!(decode_obj(b"v 0 0 0\nv 1 0 0\nf -3 -2 -1\n").is_err());
    assert!(decode_obj(b"v 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").is_err());
}

#[test]
fn reader_o_and_g_groups_comments_continuations_w_coord_and_line_endings() {
    // o and g each start a new mesh
    let og = decode_obj(
        b"o A\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n\
          g B\nv 5 5 5\nv 6 5 5\nv 5 6 5\nf 4 5 6\n",
    )
    .unwrap();
    assert_eq!(og.meshes.len(), 2);
    assert_eq!(og.meshes[0].name, b"A");
    assert_eq!(og.meshes[0].faces, vec![vec![0, 1, 2]]);
    assert_eq!(og.meshes[1].name, b"B");
    assert_eq!(og.meshes[1].faces, vec![vec![0, 1, 2]]);

    // comments and blank lines ignored
    let cmt =
        decode_obj(b"# a comment\n\nv 0 0 0\n# another\n\nv 1 0 0\nv 0 1 0\n\nf 1 2 3\n").unwrap();
    assert_eq!(
        cmt.meshes[0].verts,
        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
    );
    assert_eq!(cmt.meshes[0].faces, vec![vec![0, 1, 2]]);

    // backslash line continuation
    let cont = decode_obj(b"v 0 0 0\nv 1 0 0\nv 0 1 0\nv 1 1 0\nf 1 2 \\\n3 4\n").unwrap();
    assert_eq!(cont.meshes[0].faces, vec![vec![0, 1, 2, 3]]);

    // 4th vertex coord (w) ignored
    let w = decode_obj(b"v 0 0 0 1\nv 1 0 0 1\nv 0 1 0 1\nf 1 2 3\n").unwrap();
    assert_eq!(
        w.meshes[0].verts,
        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
    );

    // CRLF and CR line endings
    for data in [
        b"v 0 0 0\r\nv 1 0 0\r\nv 0 1 0\r\nf 1 2 3\r\n".as_slice(),
        b"v 0 0 0\rv 1 0 0\rv 0 1 0\rf 1 2 3\r".as_slice(),
    ] {
        let dec = decode_obj(data).unwrap();
        assert_eq!(
            dec.meshes[0].verts,
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
        );
        assert_eq!(dec.meshes[0].faces, vec![vec![0, 1, 2]]);
    }

    // Empty file yields zero meshes and zero ignored kinds
    let empty = decode_obj(b"").unwrap();
    assert!(empty.meshes.is_empty());
    assert!(empty.ignored.is_empty());
}

#[test]
fn reader_counts_ignored_kinds_accurately() {
    let data = b"mtllib mat.mtl\nusemtl steel\n\
                 v 0 0 0\nv 1 0 0\nv 0 1 0\n\
                 vt 0 0\nvt 1 0\n\
                 vn 0 0 1\n\
                 vp 0 0 0 1\n\
                 s 1\n\
                 f 1 2 3\n";
    let decoded = decode_obj(data).unwrap();
    assert_eq!(decoded.meshes[0].faces, vec![vec![0, 1, 2]]);
    let want: BTreeMap<Vec<u8>, i64> = [
        (b"mtllib".to_vec(), 1),
        (b"usemtl".to_vec(), 1),
        (b"vt".to_vec(), 2),
        (b"vn".to_vec(), 1),
        (b"vp".to_vec(), 1),
        (b"s".to_vec(), 1),
    ]
    .into_iter()
    .collect();
    assert_eq!(decoded.ignored, want);
}
