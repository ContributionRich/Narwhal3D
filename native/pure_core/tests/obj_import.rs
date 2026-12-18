//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `narwhal_pure_core::obj_import` (`OBJImport`, #972).

use narwhal_pure_core::obj::narwhal_pure_core_obj_encode_into;
use narwhal_pure_core::obj_import::{
    import_obj, map_y_to_z_import, map_z_to_y_export, parse_mtl, FaceCornerIndex, GroupsAs,
    ImportedGeometryKind, ObjImportError, ObjImportOptions, MAX_INPUT_BYTES,
};

type MeshInput<'a> = (&'a [u8], &'a [[f64; 3]], &'a [&'a [i32]]);

fn encode_with_narwhal_obj(meshes: &[MeshInput<'_>]) -> Vec<u8> {
    let mut verts = Vec::new();
    let mut names = Vec::new();
    let mut name_lens = Vec::new();
    let mut vcounts = Vec::new();
    let mut fcounts = Vec::new();
    let mut arities = Vec::new();
    let mut indices = Vec::new();

    for &(name, mverts, mfaces) in meshes {
        names.extend_from_slice(name);
        name_lens.push(name.len() as i64);
        vcounts.push(mverts.len() as i64);
        for v in mverts {
            verts.extend_from_slice(v);
        }
        fcounts.push(mfaces.len() as i64);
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
    let mut out = vec![0u8; cap];
    let mut written = -1i64;
    let rc = unsafe {
        narwhal_pure_core_obj_encode_into(
            verts.as_ptr(),
            (verts.len() / 3) as i64,
            names.as_ptr(),
            names.len() as i64,
            name_lens.as_ptr(),
            vcounts.as_ptr(),
            fcounts.as_ptr(),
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
    assert_eq!(rc, 0);
    assert!(written > 0);
    out.truncate(written as usize);
    out
}

const TWO_GROUP_OBJ: &[u8] = b"\
v 0 0 0
v 1 0 0
v 0 1 0
v 2 0 0
v 3 0 0
v 2 1 0
g Alpha
f 1 2 3
g Beta
f 4 5 6
";

#[test]
fn two_group_obj_with_groups_as_layers_creates_two_layers() {
    let opts = ObjImportOptions {
        groups_as: GroupsAs::Layers,
        ..Default::default()
    };
    let doc = import_obj(TWO_GROUP_OBJ, &[], &opts).expect("valid two-group OBJ");
    assert_eq!(doc.layers, vec!["Alpha".to_owned(), "Beta".to_owned()]);
    assert!(doc.groups.is_empty());
    assert_eq!(doc.meshes.len(), 2);
    assert_eq!(doc.meshes[0].geometry_kind, ImportedGeometryKind::Mesh);
    assert_eq!(doc.meshes[0].layer_name.as_deref(), Some("Alpha"));
    assert_eq!(doc.meshes[0].group_name, None);
    assert_eq!(doc.meshes[1].geometry_kind, ImportedGeometryKind::Mesh);
    assert_eq!(doc.meshes[1].layer_name.as_deref(), Some("Beta"));
    assert_eq!(doc.meshes[1].group_name, None);
}

#[test]
fn groups_as_modes_nothing_groups_object_names() {
    let nothing = import_obj(
        TWO_GROUP_OBJ,
        &[],
        &ObjImportOptions {
            groups_as: GroupsAs::Nothing,
            ..Default::default()
        },
    )
    .expect("GroupsAs=Nothing");
    assert!(nothing.layers.is_empty());
    assert!(nothing.groups.is_empty());
    assert_eq!(nothing.meshes.len(), 1);
    assert_eq!(nothing.meshes[0].object_name, None);
    assert_eq!(nothing.meshes[0].layer_name, None);
    assert_eq!(nothing.meshes[0].group_name, None);
    assert_eq!(nothing.meshes[0].triangles.len(), 2);

    let groups = import_obj(
        TWO_GROUP_OBJ,
        &[],
        &ObjImportOptions {
            groups_as: GroupsAs::Groups,
            ..Default::default()
        },
    )
    .expect("GroupsAs=Groups");
    assert!(groups.layers.is_empty());
    assert_eq!(groups.groups, vec!["Alpha".to_owned(), "Beta".to_owned()]);
    assert_eq!(groups.meshes.len(), 2);
    assert_eq!(groups.meshes[0].group_name.as_deref(), Some("Alpha"));
    assert_eq!(groups.meshes[1].group_name.as_deref(), Some("Beta"));

    let obj_names = import_obj(
        TWO_GROUP_OBJ,
        &[],
        &ObjImportOptions {
            groups_as: GroupsAs::ObjectNames,
            ..Default::default()
        },
    )
    .expect("GroupsAs=ObjectNames");
    assert!(obj_names.layers.is_empty());
    assert!(obj_names.groups.is_empty());
    assert_eq!(obj_names.meshes.len(), 2);
    assert_eq!(obj_names.meshes[0].object_name.as_deref(), Some("Alpha"));
    assert_eq!(obj_names.meshes[1].object_name.as_deref(), Some("Beta"));
}

#[test]
fn map_y_to_z_round_trip_identity_with_obj_export() {
    let original_verts = [
        [1.25, -3.5, 4.75],
        [-2.0, 0.0, 8.5],
        [3.125, 6.25, -1.5],
        [0.0, 1.0, 2.0],
    ];
    let tri0: &[i32] = &[0, 1, 2];
    let tri1: &[i32] = &[0, 2, 3];
    let faces = [tri0, tri1];

    // 1. Direct export (no axis swap) round-trips with map_y_to_z = false.
    let direct_obj = encode_with_narwhal_obj(&[(b"part", &original_verts, &faces)]);
    let direct_doc = import_obj(
        &direct_obj,
        &[],
        &ObjImportOptions {
            groups_as: GroupsAs::ObjectNames,
            map_y_to_z: false,
            ..Default::default()
        },
    )
    .expect("direct import");
    assert_eq!(direct_doc.meshes.len(), 1);
    assert_eq!(direct_doc.meshes[0].vertices, original_verts);
    assert_eq!(direct_doc.meshes[0].object_name.as_deref(), Some("part"));

    // 2. Z-up -> Y-up export mapping round-trips to exact (x, y, z) under MapYToZ = true.
    let y_up_verts: Vec<[f64; 3]> = original_verts
        .iter()
        .copied()
        .map(map_z_to_y_export)
        .collect();
    let y_up_obj = encode_with_narwhal_obj(&[(b"part", &y_up_verts, &faces)]);
    let mapped_doc = import_obj(
        &y_up_obj,
        &[],
        &ObjImportOptions {
            groups_as: GroupsAs::ObjectNames,
            map_y_to_z: true,
            ..Default::default()
        },
    )
    .expect("MapYToZ import");
    assert_eq!(mapped_doc.meshes.len(), 1);
    assert_eq!(mapped_doc.meshes[0].vertices, original_verts);

    // 3. Algebraic inverse check for arbitrary non-axis-aligned coordinates.
    for p in original_verts {
        assert_eq!(map_y_to_z_import(map_z_to_y_export(p)), p);
        assert_eq!(map_z_to_y_export(map_y_to_z_import(p)), p);
    }
}

#[test]
fn material_colors_and_ignore_textures_options() {
    let obj = b"\
mtllib palette.mtl
v 0 0 0
v 1 0 0
v 0 1 0
v 2 0 0
v 3 0 0
v 2 1 0
g RedPart
usemtl RedMat
f 1 2 3
g BluePart
usemtl BlueMat
f 4 5 6
";
    let mtl = b"\
newmtl RedMat
Kd 1.0 0.25 0.0
d 0.8
map_Kd -s 1 1 1 textures/red_albedo.png

newmtl BlueMat
Kd 0.0 0.5 1.0
Tr 0.25
map_Kd blue_albedo.png
";

    let colored = import_obj(
        obj,
        &[("palette.mtl", mtl)],
        &ObjImportOptions {
            groups_as: GroupsAs::Layers,
            ignore_textures: false,
            color_from_material: true,
            map_y_to_z: false,
        },
    )
    .expect("colored import");
    assert_eq!(colored.textures_ignored, 0);
    assert_eq!(colored.meshes.len(), 2);
    assert_eq!(colored.meshes[0].color_rgb, Some([255, 64, 0]));
    assert_eq!(colored.meshes[0].diffuse_rgb, Some([1.0, 0.25, 0.0]));
    assert!((colored.meshes[0].alpha - 0.8).abs() < 1e-12);
    assert_eq!(
        colored.meshes[0].diffuse_texture.as_deref(),
        Some("textures/red_albedo.png")
    );
    assert_eq!(colored.meshes[1].color_rgb, Some([0, 128, 255]));
    assert!((colored.meshes[1].alpha - 0.75).abs() < 1e-12);
    assert_eq!(
        colored.meshes[1].diffuse_texture.as_deref(),
        Some("blue_albedo.png")
    );

    let no_color_no_tex = import_obj(
        obj,
        &[("palette.mtl", mtl)],
        &ObjImportOptions {
            groups_as: GroupsAs::Layers,
            ignore_textures: true,
            color_from_material: false,
            map_y_to_z: false,
        },
    )
    .expect("no-color no-tex import");
    assert_eq!(no_color_no_tex.textures_ignored, 2);
    assert_eq!(no_color_no_tex.meshes[0].color_rgb, None);
    assert_eq!(no_color_no_tex.meshes[0].diffuse_rgb, None);
    assert_eq!(no_color_no_tex.meshes[0].diffuse_texture, None);
    assert_eq!(no_color_no_tex.meshes[1].color_rgb, None);
    assert_eq!(no_color_no_tex.meshes[1].diffuse_rgb, None);
    assert_eq!(no_color_no_tex.meshes[1].diffuse_texture, None);
}

#[test]
fn parses_relative_indices_all_face_forms_quads_ngons_and_continuations() {
    let obj = b"\xEF\xBB\xBF\
# BOM + CRLF + backslash continuation\r
v 0 0 0\r\n\
v 1 0 0\r\n\
v 1 1 0\r\n\
v 0 1 0\r\n\
v -0.5 0.5 0\r\n\
vt 0 0\r\n\
vt 1 0\r\n\
vt 1 1\r\n\
vn 0 1 0\r\n\
f 1/1/1 2/2/1 \\\r\n\
  3/3/1 4//1 -1\r\n";

    let doc = import_obj(
        obj,
        &[],
        &ObjImportOptions {
            map_y_to_z: true,
            ..Default::default()
        },
    )
    .expect("pentagon OBJ");
    assert_eq!(doc.meshes.len(), 1);
    let m = &doc.meshes[0];
    assert_eq!(m.geometry_kind, ImportedGeometryKind::Mesh);
    assert_eq!(m.faces, vec![vec![0, 1, 2, 3, 4]]);
    // Convex fan triangulation of 5-gon -> 3 triangles: (0,1,2), (0,2,3), (0,3,4).
    assert_eq!(m.triangles, vec![[0, 1, 2], [0, 2, 3], [0, 3, 4]]);
    // Normal (0, 1, 0) under MapYToZ maps to (0, 0, 1).
    assert_eq!(m.normals, vec![[0.0, 0.0, 1.0]]);
}

#[test]
fn rejects_malformed_nan_and_out_of_range_obj_cleanly() {
    let nan_obj = b"v 0 NaN 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
    assert!(matches!(
        import_obj(nan_obj, &[], &ObjImportOptions::default()),
        Err(ObjImportError::NonFiniteCoordinate { line: 1, .. })
    ));

    let short_v = b"v 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
    assert!(matches!(
        import_obj(short_v, &[], &ObjImportOptions::default()),
        Err(ObjImportError::InvalidVertex { line: 1, .. })
    ));

    let four_slash = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1/1/1/1 2 3\n";
    assert!(matches!(
        import_obj(four_slash, &[], &ObjImportOptions::default()),
        Err(ObjImportError::MalformedFace { line: 4, .. })
    ));

    let zero_idx = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 2 3\n";
    assert!(matches!(
        import_obj(zero_idx, &[], &ObjImportOptions::default()),
        Err(ObjImportError::OutOfRangeIndex {
            line: 4,
            kind: "vertex",
            index: 0,
            ..
        })
    ));

    let oob_neg = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf -4 -2 -1\n";
    assert!(matches!(
        import_obj(oob_neg, &[], &ObjImportOptions::default()),
        Err(ObjImportError::OutOfRangeIndex {
            line: 4,
            kind: "vertex",
            index: -4,
            ..
        })
    ));

    let oob_vt = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nf 1/1 2/2 3/1\n";
    assert!(matches!(
        import_obj(oob_vt, &[], &ObjImportOptions::default()),
        Err(ObjImportError::OutOfRangeIndex {
            line: 5,
            kind: "texcoord",
            index: 2,
            ..
        })
    ));

    let short_face = b"v 0 0 0\nv 1 0 0\nf 1 2\n";
    assert!(matches!(
        import_obj(short_face, &[], &ObjImportOptions::default()),
        Err(ObjImportError::MalformedFace { line: 3, .. })
    ));

    let bad_mtl = b"newmtl X\nKd 1.0 inf 0.0\n";
    assert!(matches!(
        parse_mtl(bad_mtl, false),
        Err(ObjImportError::MtlNonFiniteCoordinate { line: 2, .. })
    ));

    let bad_mm = b"newmtl X\nmap_Kd -mm 0 albedo.png fallback.png\n";
    assert!(matches!(
        parse_mtl(bad_mm, false),
        Err(ObjImportError::InvalidMaterial { line: 2, .. })
    ));

    let oversized = vec![b' '; MAX_INPUT_BYTES + 1];
    assert!(matches!(
        import_obj(&oversized, &[], &ObjImportOptions::default()),
        Err(ObjImportError::InputTooLarge { .. })
    ));
}

#[test]
fn preserves_per_corner_uv_and_normal_indices_and_optional_map_kd_offsets() {
    let obj_a = b"\
v 0 0 0\nv 1 0 0\nv 0 1 0
vt 0 0\nvt 1 0\nvt 0 1
vn 0 0 1\nvn 0 1 0\nvn 1 0 0
f 1/3/2 2/1/3 3/2/1
";
    let obj_b = b"\
v 0 0 0\nv 1 0 0\nv 0 1 0
vt 0 0\nvt 1 0\nvt 0 1
vn 0 0 1\nvn 0 1 0\nvn 1 0 0
f 1/1/1 2/2/2 3/3/3
";
    let a = import_obj(obj_a, &[], &ObjImportOptions::default()).expect("obj_a");
    let b = import_obj(obj_b, &[], &ObjImportOptions::default()).expect("obj_b");
    assert_ne!(a.meshes[0].face_corners, b.meshes[0].face_corners);
    assert_eq!(
        a.meshes[0].face_corners[0],
        vec![
            FaceCornerIndex {
                vertex: 0,
                texcoord: Some(2),
                normal: Some(1)
            },
            FaceCornerIndex {
                vertex: 1,
                texcoord: Some(0),
                normal: Some(2)
            },
            FaceCornerIndex {
                vertex: 2,
                texcoord: Some(1),
                normal: Some(0)
            },
        ]
    );

    // 2-component map_Kd -o option must parse cleanly in both ignore_textures modes.
    let mtl = b"newmtl M\nKd 0.5 0.5 0.5\nmap_Kd -o 1 2 albedo.png\n";
    let (mats, ign0) = parse_mtl(mtl, false).expect("2-component -o with textures");
    assert_eq!(ign0, 0);
    assert_eq!(
        mats.get("M").and_then(|m| m.diffuse_texture.as_deref()),
        Some("albedo.png")
    );
    let (mats_ign, ign1) = parse_mtl(mtl, true).expect("2-component -o ignoring textures");
    assert_eq!(ign1, 1);
    assert_eq!(
        mats_ign.get("M").and_then(|m| m.diffuse_texture.as_deref()),
        None
    );
}

#[test]
fn separate_same_name_o_sections_and_mtl_path_resolution_rules() {
    let two_bolts = b"\
o Bolt
v 0 0 0
v 1 0 0
v 0 1 0
f 1 2 3
o Bolt
v 5 0 0
v 6 0 0
v 5 1 0
f 4 5 6
";
    let doc = import_obj(
        two_bolts,
        &[],
        &ObjImportOptions {
            groups_as: GroupsAs::ObjectNames,
            ..Default::default()
        },
    )
    .expect("two Bolt objects");
    assert_eq!(doc.meshes.len(), 2);
    assert_eq!(doc.meshes[0].object_name.as_deref(), Some("Bolt"));
    assert_eq!(doc.meshes[1].object_name.as_deref(), Some("Bolt"));

    // Qualified path a/palette.mtl must not substitute for b/palette.mtl.
    let obj_qual = b"\
mtllib a/palette.mtl b/palette.mtl
v 0 0 0\nv 1 0 0\nv 0 1 0
usemtl BMat
f 1 2 3
";
    let mtl_a = b"newmtl BMat\nKd 1 0 0\nmap_Kd tex.png\n";
    let qual_doc = import_obj(
        obj_qual,
        &[("a/palette.mtl", mtl_a)],
        &ObjImportOptions {
            ignore_textures: true,
            ..Default::default()
        },
    )
    .expect("qualified mtllib");
    assert_eq!(qual_doc.textures_ignored, 1);
    assert_eq!(qual_doc.meshes[0].color_rgb, Some([255, 0, 0]));

    let obj_b_only = b"\
mtllib b/palette.mtl
v 0 0 0\nv 1 0 0\nv 0 1 0
usemtl BMat
f 1 2 3
";
    let b_only_doc = import_obj(
        obj_b_only,
        &[("a/palette.mtl", mtl_a)],
        &ObjImportOptions::default(),
    )
    .expect("unmatched qualified mtllib");
    assert_eq!(b_only_doc.meshes[0].color_rgb, None);
}

#[test]
fn concave_quad_multi_group_first_mtllib_precedence_and_object_sections() {
    // Concave quad: (0,0), (1,1), (3,0), (0,3) -> interior diagonal is 1-3 ([1,2,3], [1,3,0]).
    let concave = b"\
v 0 0 0
v 1 1 0
v 3 0 0
v 0 3 0
f 1 2 3 4
";
    let cdoc = import_obj(concave, &[], &ObjImportOptions::default()).expect("concave quad");
    assert_eq!(cdoc.meshes[0].triangles, vec![[1, 2, 3], [1, 3, 0]]);

    // Scale-robust diagonal selection at 1e-100.
    let tiny_concave = b"\
v 0 0 0
v 1e-100 1e-100 0
v 3e-100 0 0
v 0 3e-100 0
f 1 2 3 4
";
    let tdoc = import_obj(tiny_concave, &[], &ObjImportOptions::default()).expect("tiny concave");
    assert_eq!(tdoc.meshes[0].triangles, vec![[1, 2, 3], [1, 3, 0]]);

    // Missing switch operand on map_Kd -clamp must be rejected, valid -clamp on accepted.
    let bad_clamp = b"newmtl M\nmap_Kd -clamp -o 1 2 albedo.png\n";
    assert!(matches!(
        parse_mtl(bad_clamp, false),
        Err(ObjImportError::InvalidMaterial { line: 2, .. })
    ));
    let good_clamp = b"newmtl M\nmap_Kd -clamp on -o 1 2 albedo.png\n";
    let (gmats, _) = parse_mtl(good_clamp, false).expect("valid -clamp on");
    assert_eq!(
        gmats.get("M").and_then(|m| m.diffuse_texture.as_deref()),
        Some("albedo.png")
    );

    // Multi-group `g Front Body` preserves both memberships in GroupsAs::Groups.
    let multi_g = b"\
v 0 0 0\nv 1 0 0\nv 0 1 0
g Front Body
f 1 2 3
";
    let gdoc = import_obj(
        multi_g,
        &[],
        &ObjImportOptions {
            groups_as: GroupsAs::Groups,
            ..Default::default()
        },
    )
    .expect("multi-group");
    assert_eq!(gdoc.groups, vec!["Front".to_owned(), "Body".to_owned()]);
    assert_eq!(
        gdoc.meshes[0].group_names,
        vec!["Front".to_owned(), "Body".to_owned()]
    );

    // First matching mtllib definition wins (`a.mtl` before `b.mtl`).
    let mtl_obj = b"\
mtllib a.mtl b.mtl
v 0 0 0\nv 1 0 0\nv 0 1 0
usemtl Paint
f 1 2 3
";
    let m_a = b"newmtl Paint\nKd 1 0 0\n";
    let m_b = b"newmtl Paint\nKd 0 0 1\n";
    let mdoc = import_obj(
        mtl_obj,
        &[("a.mtl", m_a), ("b.mtl", m_b)],
        &ObjImportOptions::default(),
    )
    .expect("first mtllib wins");
    assert_eq!(mdoc.meshes[0].color_rgb, Some([255, 0, 0]));

    // Two distinct `o` sections sharing `g Shared` stay distinct in ObjectNames mode.
    let shared_g = b"\
o First
g Shared
v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3
o Second
g Shared
v 2 0 0\nv 3 0 0\nv 2 1 0\nf 4 5 6
";
    let sdoc = import_obj(
        shared_g,
        &[],
        &ObjImportOptions {
            groups_as: GroupsAs::ObjectNames,
            ..Default::default()
        },
    )
    .expect("distinct o sections under shared g");
    assert_eq!(sdoc.meshes.len(), 2);
}
