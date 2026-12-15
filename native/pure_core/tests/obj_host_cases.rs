//! OBJ writer/reader format, round-trip, negative-index, face-form, continuation,
//! ignored-kind and refusal cases retired from `spike/test_obj_writer.py`,
//! `spike/test_obj_reader.py`, and computational checks in `spike/test_native_obj.py`.

use std::collections::BTreeMap;

use narwhal_pure_core::obj::{
    narwhal_pure_core_obj_decode, narwhal_pure_core_obj_decode_error,
    narwhal_pure_core_obj_decode_size, narwhal_pure_core_obj_encode_into,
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

/// `(code, line, token)` from the located-error export, with a 4-byte token cap.
fn decode_error(data: &[u8]) -> (i32, i64, Vec<u8>, i64) {
    let mut line = -7_i64;
    let mut token = [0xAA_u8; 4];
    let mut token_len = -7_i64;
    let code = unsafe {
        narwhal_pure_core_obj_decode_error(
            data.as_ptr(),
            data.len(),
            &mut line,
            token.as_mut_ptr(),
            token.len(),
            &mut token_len,
        )
    };
    let copied = usize::try_from(token_len).unwrap_or(0).min(token.len());
    (code, line, token[..copied].to_vec(), token_len)
}

#[test]
fn reader_errors_name_the_physical_line_and_token() {
    // Hand-derived: the bad index 99 is on line 3.
    assert_eq!(
        decode_error(b"v 0 0 0\nv 1 0 0\nf 1 2 99\n"),
        (-10, 3, b"99".to_vec(), 2)
    );
    // A continuation: the logical face line starts on physical line 4 (CRLF and a
    // comment before it), and its bad token sits on physical line 5.
    assert_eq!(
        decode_error(b"v 0 0 0\r\n# c\r\nv 1 0 0\r\nf 1 2 \\\r\n -9/1/1\r\n"),
        (-10, 4, b"-9/1".to_vec(), 6)
    );
    // A short `v` and a non-numeric coordinate both name their line.
    assert_eq!(
        decode_error(b"v 0 0 0\n\nv 0 0\n"),
        (-11, 3, b"v".to_vec(), 1)
    );
    assert_eq!(
        decode_error(b"v 0 0 0\nv 0 x 1\n"),
        (-11, 2, b"x".to_vec(), 1)
    );
    // A short face and a non-integer face token.
    assert_eq!(
        decode_error(b"v 0 0 0\nf 1 1\n"),
        (-12, 2, b"f".to_vec(), 1)
    );
    assert_eq!(
        decode_error(b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 two 3\n"),
        (-12, 4, b"two".to_vec(), 3)
    );
    // A file that decodes reports 0 and zeroed outputs; the size query agrees.
    assert_eq!(
        decode_error(b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"),
        (0, 0, Vec::new(), 0)
    );
    let bad = b"v 0 0 0\nv 1 0 0\nf 1 2 99\n";
    let size = unsafe { narwhal_pure_core_obj_decode_size(bad.as_ptr(), bad.len()) };
    assert_eq!(size, -10);
    // Null outputs are refused.
    let code = unsafe {
        narwhal_pure_core_obj_decode_error(
            bad.as_ptr(),
            bad.len(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(code, -1);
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

#[test]
fn test_22_writer_small_latin1_and_empty_bytes() {
    // Exact Latin-1 single-mesh writer output (retired from spike/test_native_obj.py).
    let tri_v = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let bytes = encode_obj(&[(b"caf\xe9", &tri_v, &[&[0, 1, 2]])]).expect("latin1 encode");
    assert_eq!(
        bytes,
        b"# Narwhal 3D\no caf\xe9\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"
    );

    // Empty mesh list produces only the 13-byte header.
    let empty = encode_obj(&[]).expect("empty encode");
    assert_eq!(empty.len(), 13);
    assert_eq!(empty, b"# Narwhal 3D\n");
}

#[test]
fn test_22_writer_refuses_invalid_faces_and_nonfinite_vertices() {
    let tri_v = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    for bad_face in [
        [0, 1].as_slice(),     // short face (arity < 3)
        [-1, 1, 2].as_slice(), // negative local index
        [0, 1, 3].as_slice(),  // exact upper bound out-of-range index
    ] {
        assert_eq!(
            encode_obj(&[(b"x", &tri_v, &[bad_face])]),
            Err(-2),
            "expected domain refusal for face {bad_face:?}"
        );
    }

    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            encode_obj(&[(b"x", &[[bad, 0.0, 0.0]], &[])]),
            Err(-2),
            "expected domain refusal for nonfinite vertex {bad:?}"
        );
    }
}

#[test]
fn test_22_reader_independent_negative_indices_four_face_forms_and_coordinates() {
    // Minimal 4-vertex literal object with relative face `f -3 -2 -1` so an
    // off-by-one vertex base resolves to valid-but-wrong vertices [0, 1, 2]
    // instead of [1, 2, 3] and trips the resolved coordinate/face assertions.
    let rel_only = decode_obj(
        b"v 1 0 0\n\
          v 2 0 0\n\
          v 3 0 0\n\
          v 4 0 0\n\
          f -3 -2 -1\n",
    )
    .expect("relative-index literal decode");
    assert_eq!(rel_only.meshes.len(), 1);
    let rel_m = &rel_only.meshes[0];
    assert_eq!(rel_m.faces, vec![vec![1, 2, 3]]);
    let rel_coords: Vec<[f64; 3]> = rel_m.faces[0]
        .iter()
        .map(|&idx| rel_m.verts[idx as usize])
        .collect();
    assert_eq!(
        rel_coords,
        vec![[2.0, 0.0, 0.0], [3.0, 0.0, 0.0], [4.0, 0.0, 0.0]]
    );

    // Independently authored OBJ bytes (not generated by encode_obj) exercising:
    // - distinct o / g groups
    // - all four face forms (v, v/vt, v//vn, v/vt/vn)
    // - first/second mesh positive index continuation
    // - negative (relative) face indices in both first and second meshes
    // - ignored-kind counters
    let data = b"# independent calibration fixture\n\
                 o first\n\
                 v 10 20 30\n\
                 v 11 21 31\n\
                 v 12 22 32\n\
                 f -3 -2 -1\n\
                 f 1 2 3\n\
                 f 1/10 2/20 3/30\n\
                 f 1//10 2//20 3//30\n\
                 f 1/10/100 2/20/200 3/30/300\n\
                 g second\n\
                 v 50 60 70\n\
                 v 51 61 71\n\
                 v 52 62 72\n\
                 v 53 63 73\n\
                 f 4 5 6 7\n\
                 f -4 -3 -2 -1\n\
                 f -4/1 -3//2 -2/3/4\n\
                 mtllib m.mtl\n\
                 vt 0 0\n\
                 vn 0 0 1\n\
                 s 1\n";

    let decoded = decode_obj(data).expect("independent literal decode");
    assert_eq!(decoded.meshes.len(), 2);

    // Mesh 1: literal name, vertices, local face indices, and resolved coordinates.
    let m0 = &decoded.meshes[0];
    assert_eq!(m0.name, b"first");
    let want_v0 = [[10.0, 20.0, 30.0], [11.0, 21.0, 31.0], [12.0, 22.0, 32.0]];
    assert_eq!(m0.verts, want_v0);
    assert_eq!(
        m0.faces,
        vec![
            vec![0, 1, 2],
            vec![0, 1, 2],
            vec![0, 1, 2],
            vec![0, 1, 2],
            vec![0, 1, 2],
        ]
    );
    for (fi, face) in m0.faces.iter().enumerate() {
        let resolved: Vec<[f64; 3]> = face.iter().map(|&idx| m0.verts[idx as usize]).collect();
        assert_eq!(resolved, want_v0, "mesh 0 face {fi} resolved coordinates");
    }

    // Mesh 2: positive continuation + negative relative indices resolved to literal coordinates.
    let m1 = &decoded.meshes[1];
    assert_eq!(m1.name, b"second");
    let want_v1 = [
        [50.0, 60.0, 70.0],
        [51.0, 61.0, 71.0],
        [52.0, 62.0, 72.0],
        [53.0, 63.0, 73.0],
    ];
    assert_eq!(m1.verts, want_v1);
    assert_eq!(
        m1.faces,
        vec![vec![0, 1, 2, 3], vec![0, 1, 2, 3], vec![0, 1, 2]]
    );
    let resolved_pos: Vec<[f64; 3]> = m1.faces[0]
        .iter()
        .map(|&idx| m1.verts[idx as usize])
        .collect();
    let resolved_neg_quad: Vec<[f64; 3]> = m1.faces[1]
        .iter()
        .map(|&idx| m1.verts[idx as usize])
        .collect();
    let resolved_neg_slash: Vec<[f64; 3]> = m1.faces[2]
        .iter()
        .map(|&idx| m1.verts[idx as usize])
        .collect();
    assert_eq!(resolved_pos, want_v1);
    assert_eq!(resolved_neg_quad, want_v1);
    assert_eq!(resolved_neg_slash, &want_v1[..3]);

    // Ignored-kind counters.
    let want_ignored: BTreeMap<Vec<u8>, i64> = [
        (b"mtllib".to_vec(), 1),
        (b"vt".to_vec(), 1),
        (b"vn".to_vec(), 1),
        (b"s".to_vec(), 1),
    ]
    .into_iter()
    .collect();
    assert_eq!(decoded.ignored, want_ignored);

    // Source invalid vertex/face refusals.
    for (label, bad) in [
        (
            "short vertex",
            b"v 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".as_slice(),
        ),
        (
            "non-numeric vertex",
            b"v x 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
        ),
        ("short face", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2\n"),
        ("zero face index", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\n"),
        ("positive oob", b"v 0 0 0\nv 1 0 0\nf 1 2 99\n"),
        ("negative oob", b"v 0 0 0\nv 1 0 0\nf -3 -2 -1\n"),
        (
            "cross-mesh previous vertex ref",
            b"o A\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\ng B\nv 5 5 5\nv 6 5 5\nv 5 6 5\nf 1 2 3\n",
        ),
    ] {
        assert!(
            decode_obj(bad).is_err(),
            "expected decode refusal for {label}"
        );
    }
}
