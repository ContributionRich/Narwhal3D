//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal, and transactional C ABI tests for
//! `preview_compute_mesh_tree` (Issue #760).

use std::mem::{offset_of, size_of, MaybeUninit};
use std::ptr;

use narwhal_pure_core::preview_compute_mesh_tree::{
    build_packet, narwhal_pure_core_mesh_tree_packet_v1, ChildEdge, LeafData, MeshPart,
    MeshTreeEdgeInput, MeshTreeError, MeshTreeNodeInput, MeshTreeOutputBuffers, MeshTreePacketMeta,
    NodeSpec, MAX_DEPTH, OP_DISSOLVE_FLAT, OP_FRAME_UV, OP_RECALC_NORMALS, OP_SHADE_SMOOTH,
    OP_SPLIT_LISTED, OP_SPLIT_SHARP, OP_WELD, PART_GROUP, PART_VERSION, STATUS_CAPACITY,
    STATUS_INVALID_INPUT, STATUS_OK, STATUS_POINTER_ERROR,
};

const TRANSLATE_G: [f32; 16] = [
    1.0, 0.0, 0.0, 10.0, // row 0: +10 translation
    0.0, 1.0, 0.0, -2.0, // row 1: -2 translation
    0.0, 0.0, 1.0, 1.0, // row 2: +1 translation
    0.0, 0.0, 0.0, 1.0, // row 3
];

fn zero_part() -> MeshPart {
    MeshPart {
        version: 0,
        size: 0,
        positions: ptr::null(),
        face_offsets: ptr::null(),
        face_indices: ptr::null(),
        loose_edges: ptr::null(),
        split_edges: ptr::null(),
        uv_frame: ptr::null(),
        matrix: ptr::null(),
        program: ptr::null(),
        vertex_count: 0,
        face_count: 0,
        loose_edge_count: 0,
        split_edge_count: 0,
        program_length: 0,
        flags: 0,
        descendants: 0,
        reserved: 0,
        weld_distance: 0.0,
        sharp_angle: 0.0,
        dissolve_angle: 0.0,
    }
}

#[test]
fn literal_control_root_a_g_b_c_safe_and_c_abi() {
    // Independent literal control from Issue #760:
    // root children [leaf A, group G with leaves B, C]
    // => preorder [root, A, G, B, C]
    // => flags [1, 0, 1, 0, 0]
    // => descendants [4, 0, 2, 0, 0]
    // A: 3 vertices, 1 triangle; B: empty; C: 2 vertices, 1 loose edge.
    // Row-major 4x4 translation (+10, -2, +1) attached to G only.
    let pos_a = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let foff_a = [0u32, 3u32];
    let fidx_a = [0u32, 1u32, 2u32];
    let prog_a = [OP_RECALC_NORMALS, OP_SHADE_SMOOTH];

    let pos_c = [2.0, 0.0, 0.0, 3.0, 0.0, 0.0];
    let loose_c = [0u32, 1u32];

    let root_children = [
        ChildEdge {
            child: 1,
            matrix: None,
        },
        ChildEdge {
            child: 2,
            matrix: Some(TRANSLATE_G),
        },
    ];
    let g_children = [
        ChildEdge {
            child: 3,
            matrix: None,
        },
        ChildEdge {
            child: 4,
            matrix: None,
        },
    ];

    let nodes = [
        NodeSpec::Group {
            children: &root_children,
        },
        NodeSpec::Leaf(LeafData {
            positions: &pos_a,
            face_offsets: &foff_a,
            face_indices: &fidx_a,
            program: &prog_a,
            ..LeafData::default()
        }),
        NodeSpec::Group {
            children: &g_children,
        },
        NodeSpec::Leaf(LeafData::default()),
        NodeSpec::Leaf(LeafData {
            positions: &pos_c,
            loose_edges: &loose_c,
            ..LeafData::default()
        }),
    ];

    let packet = build_packet(&nodes, 0).expect("valid literal control tree");
    assert_eq!(packet.parts.len(), 5);

    let flags: Vec<u32> = packet.parts.iter().map(|p| p.flags).collect();
    let descendants: Vec<u32> = packet.parts.iter().map(|p| p.descendants).collect();
    assert_eq!(flags, vec![1, 0, 1, 0, 0]);
    assert_eq!(descendants, vec![4, 0, 2, 0, 0]);

    // Check A (index 1)
    assert_eq!(packet.parts[1].vertex_count, 3);
    assert_eq!(packet.parts[1].face_count, 1);
    assert_eq!(packet.parts[1].loose_edge_count, 0);
    assert_eq!(packet.parts[1].positions_offset, 0);
    assert_eq!(packet.parts[1].face_offsets_offset, 0);
    assert_eq!(packet.parts[1].face_indices_offset, 0);
    assert_eq!(packet.parts[1].program_length, 2);
    assert_eq!(packet.parts[1].matrix_offset, None);

    // Check G (index 2): matrix attached ONLY to G
    assert_eq!(packet.parts[0].matrix_offset, None);
    assert_eq!(packet.parts[2].matrix_offset, Some(0));
    assert_eq!(packet.parts[3].matrix_offset, None);
    assert_eq!(packet.parts[4].matrix_offset, None);
    assert_eq!(packet.matrices.as_slice(), &TRANSLATE_G);

    // Check B (index 3): empty leaf
    assert_eq!(packet.parts[3].vertex_count, 0);
    assert_eq!(packet.parts[3].face_count, 0);
    assert_eq!(packet.parts[3].loose_edge_count, 0);

    // Check C (index 4): 2 vertices, 1 loose edge, offset after A's 9 position floats
    assert_eq!(packet.parts[4].vertex_count, 2);
    assert_eq!(packet.parts[4].face_count, 0);
    assert_eq!(packet.parts[4].loose_edge_count, 1);
    assert_eq!(packet.parts[4].positions_offset, 9);
    assert_eq!(packet.parts[4].loose_edges_offset, 0);
    assert_eq!(&packet.positions[9..15], &pos_c);
    assert_eq!(&packet.loose_edges[0..2], &loose_c);

    // Now verify the exact same fixture through the two-pass C ABI.
    let c_edges = [
        MeshTreeEdgeInput {
            child_node: 1,
            has_matrix: 0,
            matrix: [0.0; 16],
        },
        MeshTreeEdgeInput {
            child_node: 2,
            has_matrix: 1,
            matrix: TRANSLATE_G,
        },
        MeshTreeEdgeInput {
            child_node: 3,
            has_matrix: 0,
            matrix: [0.0; 16],
        },
        MeshTreeEdgeInput {
            child_node: 4,
            has_matrix: 0,
            matrix: [0.0; 16],
        },
    ];
    let c_nodes = [
        MeshTreeNodeInput {
            flags: PART_GROUP,
            child_offset: 0,
            child_count: 2,
            ..MeshTreeNodeInput::default()
        },
        MeshTreeNodeInput {
            positions: pos_a.as_ptr(),
            positions_len: pos_a.len() as u64,
            face_offsets: foff_a.as_ptr(),
            face_offsets_len: foff_a.len() as u64,
            face_indices: fidx_a.as_ptr(),
            face_indices_len: fidx_a.len() as u64,
            program: prog_a.as_ptr(),
            program_len: prog_a.len() as u32,
            ..MeshTreeNodeInput::default()
        },
        MeshTreeNodeInput {
            flags: PART_GROUP,
            child_offset: 2,
            child_count: 2,
            ..MeshTreeNodeInput::default()
        },
        MeshTreeNodeInput::default(),
        MeshTreeNodeInput {
            positions: pos_c.as_ptr(),
            positions_len: pos_c.len() as u64,
            loose_edges: loose_c.as_ptr(),
            loose_edges_len: loose_c.len() as u64,
            ..MeshTreeNodeInput::default()
        },
    ];

    // Pass 1: size query
    let zero_out = MeshTreeOutputBuffers::default();
    let mut meta = MeshTreePacketMeta::default();
    let status = unsafe {
        narwhal_pure_core_mesh_tree_packet_v1(
            c_nodes.as_ptr(),
            c_nodes.len(),
            c_edges.as_ptr(),
            c_edges.len(),
            0,
            &zero_out,
            &mut meta,
        )
    };
    assert_eq!(status, STATUS_CAPACITY);
    assert_eq!(
        meta,
        MeshTreePacketMeta {
            part_count: 5,
            positions_len: 15,
            face_offsets_len: 2,
            face_indices_len: 3,
            loose_edges_len: 2,
            split_edges_len: 0,
            uv_frames_len: 0,
            matrices_len: 16,
            programs_len: 2,
        }
    );

    // Pass 2: allocate caller buffers and write
    let mut out_parts = vec![zero_part(); meta.part_count];
    let mut out_pos = vec![0.0f64; meta.positions_len];
    let mut out_foff = vec![0u32; meta.face_offsets_len];
    let mut out_fidx = vec![0u32; meta.face_indices_len];
    let mut out_loose = vec![0u32; meta.loose_edges_len];
    let mut out_mat = vec![0.0f32; meta.matrices_len];
    let mut out_prog = vec![0u8; meta.programs_len];
    let out_bufs = MeshTreeOutputBuffers {
        parts: out_parts.as_mut_ptr(),
        parts_cap: out_parts.len(),
        positions: out_pos.as_mut_ptr(),
        positions_cap: out_pos.len(),
        face_offsets: out_foff.as_mut_ptr(),
        face_offsets_cap: out_foff.len(),
        face_indices: out_fidx.as_mut_ptr(),
        face_indices_cap: out_fidx.len(),
        loose_edges: out_loose.as_mut_ptr(),
        loose_edges_cap: out_loose.len(),
        split_edges: ptr::null_mut(),
        split_edges_cap: 0,
        uv_frames: ptr::null_mut(),
        uv_frames_cap: 0,
        matrices: out_mat.as_mut_ptr(),
        matrices_cap: out_mat.len(),
        programs: out_prog.as_mut_ptr(),
        programs_cap: out_prog.len(),
    };
    let mut meta2 = MeshTreePacketMeta::default();
    let status2 = unsafe {
        narwhal_pure_core_mesh_tree_packet_v1(
            c_nodes.as_ptr(),
            c_nodes.len(),
            c_edges.as_ptr(),
            c_edges.len(),
            0,
            &out_bufs,
            &mut meta2,
        )
    };
    assert_eq!(status2, STATUS_OK);
    assert_eq!(meta2, meta);

    // Verify MeshPart fields and pointers
    for p in &out_parts {
        assert_eq!(p.version, PART_VERSION);
        assert_eq!(p.size, size_of::<MeshPart>() as u32);
        assert_eq!(p.reserved, 0);
    }
    let c_flags: Vec<u32> = out_parts.iter().map(|p| p.flags).collect();
    let c_desc: Vec<u32> = out_parts.iter().map(|p| p.descendants).collect();
    assert_eq!(c_flags, vec![1, 0, 1, 0, 0]);
    assert_eq!(c_desc, vec![4, 0, 2, 0, 0]);

    // Matrix pointer ONLY on G (index 2), pointing into caller-owned out_mat
    assert!(out_parts[0].matrix.is_null());
    assert!(out_parts[1].matrix.is_null());
    assert_eq!(out_parts[2].matrix, out_mat.as_ptr());
    assert!(out_parts[3].matrix.is_null());
    assert!(out_parts[4].matrix.is_null());
    let g_mat = unsafe { std::slice::from_raw_parts(out_parts[2].matrix, 16) };
    assert_eq!(g_mat, &TRANSLATE_G);

    // Leaf A pointers point into caller-owned buffers
    assert_eq!(out_parts[1].positions, out_pos.as_ptr());
    assert_eq!(out_parts[1].face_offsets, out_foff.as_ptr());
    assert_eq!(out_parts[1].face_indices, out_fidx.as_ptr());
    assert_eq!(out_parts[1].program, out_prog.as_ptr());
    assert!(out_parts[1].loose_edges.is_null());
    assert!(out_parts[1].split_edges.is_null());
    assert!(out_parts[1].uv_frame.is_null());

    // Leaf B empty -> all payload pointers null
    assert!(out_parts[3].positions.is_null());
    assert!(out_parts[3].face_offsets.is_null());
    assert!(out_parts[3].face_indices.is_null());
    assert!(out_parts[3].loose_edges.is_null());
    assert!(out_parts[3].program.is_null());

    // Leaf C pointers point into caller-owned buffers at exact offsets
    assert_eq!(out_parts[4].positions, unsafe { out_pos.as_ptr().add(9) });
    assert!(out_parts[4].face_offsets.is_null());
    assert!(out_parts[4].face_indices.is_null());
    assert_eq!(out_parts[4].loose_edges, out_loose.as_ptr());
    let c_pos_read = unsafe { std::slice::from_raw_parts(out_parts[4].positions, 6) };
    assert_eq!(c_pos_read, &pos_c);
    let c_loose_read = unsafe { std::slice::from_raw_parts(out_parts[4].loose_edges, 2) };
    assert_eq!(c_loose_read, &loose_c);
}

#[test]
fn preserves_program_order_split_edges_and_uv_frame() {
    let pos = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let foff = [0u32, 3u32];
    let fidx = [0u32, 1u32, 2u32];
    let split = [0u32, 1u32];
    let prog = [
        OP_SPLIT_LISTED,
        OP_RECALC_NORMALS,
        OP_WELD,
        OP_SPLIT_SHARP,
        OP_DISSOLVE_FLAT,
        OP_SHADE_SMOOTH,
        OP_FRAME_UV,
    ];
    let uv = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let nodes = [NodeSpec::Leaf(LeafData {
        positions: &pos,
        face_offsets: &foff,
        face_indices: &fidx,
        split_edges: &split,
        program: &prog,
        uv_frame: Some(uv),
        weld_distance: 1e-4,
        sharp_angle: 0.5,
        dissolve_angle: 0.01,
        ..LeafData::default()
    })];
    let packet = build_packet(&nodes, 0).expect("valid full-program leaf");
    assert_eq!(packet.parts.len(), 1);
    assert_eq!(packet.parts[0].flags, 0);
    assert_eq!(packet.parts[0].descendants, 0);
    assert_eq!(packet.parts[0].split_edge_count, 1);
    assert_eq!(packet.parts[0].program_length, prog.len() as u32);
    assert_eq!(packet.parts[0].uv_frame_offset, Some(0));
    assert_eq!(packet.programs.as_slice(), &prog);
    assert_eq!(packet.split_edges.as_slice(), &split);
    assert_eq!(packet.uv_frames.as_slice(), &uv);
    assert_eq!(packet.parts[0].weld_distance, 1e-4);
    assert_eq!(packet.parts[0].sharp_angle, 0.5);
    assert_eq!(packet.parts[0].dissolve_angle, 0.01);
}

#[test]
fn dag_shared_leaf_succeeds_with_independent_matrices() {
    let pos = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let loose = [0u32, 1u32];
    let m1 = [
        1.0, 0.0, 0.0, 5.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let children = [
        ChildEdge {
            child: 1,
            matrix: Some(m1),
        },
        ChildEdge {
            child: 1,
            matrix: Some(TRANSLATE_G),
        },
    ];
    let nodes = [
        NodeSpec::Group {
            children: &children,
        },
        NodeSpec::Leaf(LeafData {
            positions: &pos,
            loose_edges: &loose,
            ..LeafData::default()
        }),
    ];
    let packet = build_packet(&nodes, 0).expect("DAG reuse without cycle is valid");
    assert_eq!(packet.parts.len(), 3);
    assert_eq!(packet.parts[0].descendants, 2);
    assert_eq!(packet.parts[1].matrix_offset, Some(0));
    assert_eq!(packet.parts[2].matrix_offset, Some(16));
    assert_eq!(&packet.matrices[0..16], &m1);
    assert_eq!(&packet.matrices[16..32], &TRANSLATE_G);
}

#[test]
fn refuses_cycles_and_excessive_depth() {
    // Direct self-cycle: root -> root
    let self_child = [ChildEdge {
        child: 0,
        matrix: None,
    }];
    let self_nodes = [NodeSpec::Group {
        children: &self_child,
    }];
    assert_eq!(
        build_packet(&self_nodes, 0),
        Err(MeshTreeError::CycleDetected)
    );

    // Indirect cycle: root -> G -> root
    let c0 = [ChildEdge {
        child: 1,
        matrix: None,
    }];
    let c1 = [ChildEdge {
        child: 0,
        matrix: None,
    }];
    let cycle_nodes = [
        NodeSpec::Group { children: &c0 },
        NodeSpec::Group { children: &c1 },
    ];
    assert_eq!(
        build_packet(&cycle_nodes, 0),
        Err(MeshTreeError::CycleDetected)
    );

    // Exact depth limit: MAX_DEPTH groups + 1 leaf => exceeds MAX_DEPTH
    let mut edges: Vec<[ChildEdge; 1]> = Vec::new();
    for i in 0..MAX_DEPTH {
        edges.push([ChildEdge {
            child: i + 1,
            matrix: None,
        }]);
    }
    let mut deep_nodes: Vec<NodeSpec<'_>> = edges
        .iter()
        .map(|e| NodeSpec::Group {
            children: e.as_slice(),
        })
        .collect();
    deep_nodes.push(NodeSpec::Leaf(LeafData::default()));
    assert_eq!(
        build_packet(&deep_nodes, 0),
        Err(MeshTreeError::DepthExceeded)
    );

    // One level shallower succeeds (depth MAX_DEPTH - 1)
    assert!(build_packet(&deep_nodes[1..], 0).is_err()); // child indices shifted
    let mut ok_edges: Vec<[ChildEdge; 1]> = Vec::new();
    for i in 0..(MAX_DEPTH - 1) {
        ok_edges.push([ChildEdge {
            child: i + 1,
            matrix: None,
        }]);
    }
    let mut ok_nodes: Vec<NodeSpec<'_>> = ok_edges
        .iter()
        .map(|e| NodeSpec::Group {
            children: e.as_slice(),
        })
        .collect();
    ok_nodes.push(NodeSpec::Leaf(LeafData::default()));
    let ok_packet = build_packet(&ok_nodes, 0).expect("depth MAX_DEPTH - 1 succeeds");
    assert_eq!(ok_packet.parts.len(), MAX_DEPTH);
    assert_eq!(ok_packet.parts[0].descendants, (MAX_DEPTH - 1) as u32);
}

#[test]
fn refuses_malformed_buffers_and_invalid_programs() {
    // Non-multiple-of-3 positions
    assert_eq!(
        build_packet(
            &[NodeSpec::Leaf(LeafData {
                positions: &[0.0, 1.0],
                ..LeafData::default()
            })],
            0
        ),
        Err(MeshTreeError::MalformedBuffer)
    );

    // Non-finite position
    assert_eq!(
        build_packet(
            &[NodeSpec::Leaf(LeafData {
                positions: &[0.0, f64::NAN, 0.0],
                ..LeafData::default()
            })],
            0
        ),
        Err(MeshTreeError::NonFiniteValue)
    );

    // Out-of-f32-range position
    assert_eq!(
        build_packet(
            &[NodeSpec::Leaf(LeafData {
                positions: &[1e300, 0.0, 0.0],
                ..LeafData::default()
            })],
            0
        ),
        Err(MeshTreeError::NonFiniteValue)
    );

    // Non-monotonic face offsets
    let pos = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    assert_eq!(
        build_packet(
            &[NodeSpec::Leaf(LeafData {
                positions: &pos,
                face_offsets: &[0, 3, 2],
                face_indices: &[0, 1],
                ..LeafData::default()
            })],
            0
        ),
        Err(MeshTreeError::MalformedBuffer)
    );

    // Self-loop loose edge (0, 0)
    assert_eq!(
        build_packet(
            &[NodeSpec::Leaf(LeafData {
                positions: &pos,
                loose_edges: &[0, 0],
                ..LeafData::default()
            })],
            0
        ),
        Err(MeshTreeError::MalformedBuffer)
    );

    // OP_WELD before OP_SPLIT_LISTED is invalid
    assert_eq!(
        build_packet(
            &[NodeSpec::Leaf(LeafData {
                positions: &pos,
                program: &[OP_WELD, OP_SPLIT_LISTED],
                ..LeafData::default()
            })],
            0
        ),
        Err(MeshTreeError::InvalidProgram)
    );

    // OP_FRAME_UV without uv_frame
    assert_eq!(
        build_packet(
            &[NodeSpec::Leaf(LeafData {
                positions: &pos,
                program: &[OP_FRAME_UV],
                ..LeafData::default()
            })],
            0
        ),
        Err(MeshTreeError::InvalidProgram)
    );

    // uv_frame without OP_FRAME_UV
    assert_eq!(
        build_packet(
            &[NodeSpec::Leaf(LeafData {
                positions: &pos,
                uv_frame: Some([0.0; 9]),
                ..LeafData::default()
            })],
            0
        ),
        Err(MeshTreeError::InvalidProgram)
    );

    // Non-finite matrix on child
    let mut bad_mat = TRANSLATE_G;
    bad_mat[3] = f32::INFINITY;
    let children = [ChildEdge {
        child: 1,
        matrix: Some(bad_mat),
    }];
    assert_eq!(
        build_packet(
            &[
                NodeSpec::Group {
                    children: &children
                },
                NodeSpec::Leaf(LeafData::default())
            ],
            0
        ),
        Err(MeshTreeError::InvalidMatrix)
    );
}

#[test]
fn c_abi_is_transactional_on_error_and_capacity_refusal() {
    let pos = [1.0, 2.0, 3.0];
    let c_nodes = [MeshTreeNodeInput {
        positions: pos.as_ptr(),
        positions_len: 3,
        ..MeshTreeNodeInput::default()
    }];

    // Null meta -> -1
    let zero_out = MeshTreeOutputBuffers::default();
    assert_eq!(
        unsafe {
            narwhal_pure_core_mesh_tree_packet_v1(
                c_nodes.as_ptr(),
                1,
                ptr::null(),
                0,
                0,
                &zero_out,
                ptr::null_mut(),
            )
        },
        STATUS_POINTER_ERROR
    );

    // Aliasing: out_positions == in_positions -> -1, meta untouched
    let sentinel_meta = MeshTreePacketMeta {
        part_count: 777,
        positions_len: 888,
        ..MeshTreePacketMeta::default()
    };
    let mut meta = sentinel_meta;
    let mut out_parts = [zero_part()];
    let mut alias_pos = [1.0, 2.0, 3.0];
    let alias_nodes = [MeshTreeNodeInput {
        positions: alias_pos.as_ptr(),
        positions_len: 3,
        ..MeshTreeNodeInput::default()
    }];
    let alias_out = MeshTreeOutputBuffers {
        parts: out_parts.as_mut_ptr(),
        parts_cap: 1,
        positions: alias_pos.as_mut_ptr(),
        positions_cap: 3,
        ..MeshTreeOutputBuffers::default()
    };
    assert_eq!(
        unsafe {
            narwhal_pure_core_mesh_tree_packet_v1(
                alias_nodes.as_ptr(),
                1,
                ptr::null(),
                0,
                0,
                &alias_out,
                &mut meta,
            )
        },
        STATUS_POINTER_ERROR
    );
    assert_eq!(meta, sentinel_meta);
    assert_eq!(out_parts[0].version, 0);

    // Undersized positions_cap (2 instead of 3): returns -3, updates meta, zero writes to out_parts or out_pos
    let mut out_pos = [99.0f64; 2];
    let short_out = MeshTreeOutputBuffers {
        parts: out_parts.as_mut_ptr(),
        parts_cap: 1,
        positions: out_pos.as_mut_ptr(),
        positions_cap: 2,
        ..MeshTreeOutputBuffers::default()
    };
    assert_eq!(
        unsafe {
            narwhal_pure_core_mesh_tree_packet_v1(
                c_nodes.as_ptr(),
                1,
                ptr::null(),
                0,
                0,
                &short_out,
                &mut meta,
            )
        },
        STATUS_CAPACITY
    );
    assert_eq!(meta.part_count, 1);
    assert_eq!(meta.positions_len, 3);
    assert_eq!(out_parts[0].version, 0);
    assert_eq!(out_pos, [99.0, 99.0]);

    // Cycle input: returns -2, leaves meta and output buffers completely untouched
    let mut cycle_meta = sentinel_meta;
    let cyc_edges = [MeshTreeEdgeInput {
        child_node: 0,
        has_matrix: 0,
        matrix: [0.0; 16],
    }];
    let cyc_nodes = [MeshTreeNodeInput {
        flags: PART_GROUP,
        child_offset: 0,
        child_count: 1,
        ..MeshTreeNodeInput::default()
    }];
    assert_eq!(
        unsafe {
            narwhal_pure_core_mesh_tree_packet_v1(
                cyc_nodes.as_ptr(),
                1,
                cyc_edges.as_ptr(),
                1,
                0,
                &short_out,
                &mut cycle_meta,
            )
        },
        STATUS_INVALID_INPUT
    );
    assert_eq!(cycle_meta, sentinel_meta);
    assert_eq!(out_parts[0].version, 0);
    assert_eq!(out_pos, [99.0, 99.0]);
}

#[test]
fn mesh_part_layout_matches_host_core_scene_abi() {
    #[cfg(target_pointer_width = "64")]
    {
        assert_eq!(size_of::<MeshPart>(), 144);
        assert_eq!(offset_of!(MeshPart, version), 0);
        assert_eq!(offset_of!(MeshPart, size), 4);
        assert_eq!(offset_of!(MeshPart, positions), 8);
        assert_eq!(offset_of!(MeshPart, face_offsets), 16);
        assert_eq!(offset_of!(MeshPart, face_indices), 24);
        assert_eq!(offset_of!(MeshPart, loose_edges), 32);
        assert_eq!(offset_of!(MeshPart, split_edges), 40);
        assert_eq!(offset_of!(MeshPart, uv_frame), 48);
        assert_eq!(offset_of!(MeshPart, matrix), 56);
        assert_eq!(offset_of!(MeshPart, program), 64);
        assert_eq!(offset_of!(MeshPart, vertex_count), 72);
        assert_eq!(offset_of!(MeshPart, face_count), 80);
        assert_eq!(offset_of!(MeshPart, loose_edge_count), 88);
        assert_eq!(offset_of!(MeshPart, split_edge_count), 96);
        assert_eq!(offset_of!(MeshPart, program_length), 104);
        assert_eq!(offset_of!(MeshPart, flags), 108);
        assert_eq!(offset_of!(MeshPart, descendants), 112);
        assert_eq!(offset_of!(MeshPart, reserved), 116);
        assert_eq!(offset_of!(MeshPart, weld_distance), 120);
        assert_eq!(offset_of!(MeshPart, sharp_angle), 128);
        assert_eq!(offset_of!(MeshPart, dissolve_angle), 136);
    }
}

#[test]
fn c_abi_maybe_uninit_outputs_and_short_error_sentinels() {
    let pos = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let foff = [0u32, 3u32];
    let fidx = [0u32, 1u32, 2u32];
    let loose = [0u32, 1u32];
    let split = [1u32, 2u32];
    let prog = [OP_RECALC_NORMALS, OP_FRAME_UV];
    let uv = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

    let c_edges = [MeshTreeEdgeInput {
        child_node: 1,
        has_matrix: 1,
        matrix: TRANSLATE_G,
    }];
    let c_nodes = [
        MeshTreeNodeInput {
            flags: PART_GROUP,
            child_offset: 0,
            child_count: 1,
            ..MeshTreeNodeInput::default()
        },
        MeshTreeNodeInput {
            positions: pos.as_ptr(),
            positions_len: pos.len() as u64,
            face_offsets: foff.as_ptr(),
            face_offsets_len: foff.len() as u64,
            face_indices: fidx.as_ptr(),
            face_indices_len: fidx.len() as u64,
            loose_edges: loose.as_ptr(),
            loose_edges_len: loose.len() as u64,
            split_edges: split.as_ptr(),
            split_edges_len: split.len() as u64,
            program: prog.as_ptr(),
            program_len: prog.len() as u32,
            has_uv_frame: 1,
            uv_frame: uv.as_ptr(),
            weld_distance: 0.001,
            sharp_angle: 0.5,
            dissolve_angle: 0.02,
            ..MeshTreeNodeInput::default()
        },
    ];

    let expected_meta = MeshTreePacketMeta {
        part_count: 2,
        positions_len: 9,
        face_offsets_len: 2,
        face_indices_len: 3,
        loose_edges_len: 2,
        split_edges_len: 2,
        uv_frames_len: 9,
        matrices_len: 16,
        programs_len: 2,
    };

    // 1. Capacity query into uninitialized meta
    let zero_out = MeshTreeOutputBuffers::default();
    let mut query_meta = MaybeUninit::<MeshTreePacketMeta>::uninit();
    let query_status = unsafe {
        narwhal_pure_core_mesh_tree_packet_v1(
            c_nodes.as_ptr(),
            c_nodes.len(),
            c_edges.as_ptr(),
            c_edges.len(),
            0,
            &zero_out,
            query_meta.as_mut_ptr(),
        )
    };
    assert_eq!(query_status, STATUS_CAPACITY);
    assert_eq!(unsafe { query_meta.assume_init() }, expected_meta);

    // 2. Short capacity control: sentinel output buffers remain completely untouched
    let mut sent_parts = [zero_part(); 2];
    let mut sent_pos = [77.0f64; 9];
    let mut sent_foff = [77u32; 2];
    let mut sent_fidx = [77u32; 3];
    let mut sent_loose = [77u32; 2];
    let mut sent_split = [77u32; 2];
    let mut sent_uv = [77.0f64; 9];
    let mut sent_mat = [77.0f32; 16];
    let mut sent_prog = [0xAAu8; 1]; // short by 1 byte
    let short_out = MeshTreeOutputBuffers {
        parts: sent_parts.as_mut_ptr(),
        parts_cap: sent_parts.len(),
        positions: sent_pos.as_mut_ptr(),
        positions_cap: sent_pos.len(),
        face_offsets: sent_foff.as_mut_ptr(),
        face_offsets_cap: sent_foff.len(),
        face_indices: sent_fidx.as_mut_ptr(),
        face_indices_cap: sent_fidx.len(),
        loose_edges: sent_loose.as_mut_ptr(),
        loose_edges_cap: sent_loose.len(),
        split_edges: sent_split.as_mut_ptr(),
        split_edges_cap: sent_split.len(),
        uv_frames: sent_uv.as_mut_ptr(),
        uv_frames_cap: sent_uv.len(),
        matrices: sent_mat.as_mut_ptr(),
        matrices_cap: sent_mat.len(),
        programs: sent_prog.as_mut_ptr(),
        programs_cap: sent_prog.len(),
    };
    let mut short_meta = MaybeUninit::<MeshTreePacketMeta>::uninit();
    let short_status = unsafe {
        narwhal_pure_core_mesh_tree_packet_v1(
            c_nodes.as_ptr(),
            c_nodes.len(),
            c_edges.as_ptr(),
            c_edges.len(),
            0,
            &short_out,
            short_meta.as_mut_ptr(),
        )
    };
    assert_eq!(short_status, STATUS_CAPACITY);
    assert_eq!(unsafe { short_meta.assume_init() }, expected_meta);
    assert!(sent_parts.iter().all(|p| p.version == 0));
    assert_eq!(sent_pos, [77.0; 9]);
    assert_eq!(sent_foff, [77; 2]);
    assert_eq!(sent_fidx, [77; 3]);
    assert_eq!(sent_loose, [77; 2]);
    assert_eq!(sent_split, [77; 2]);
    assert_eq!(sent_uv, [77.0; 9]);
    assert_eq!(sent_mat, [77.0; 16]);
    assert_eq!(sent_prog, [0xAA]);

    // 3. Output-vs-output overlap error sentinel control -> -1, zero writes to meta or outputs
    let mut sent_prog_full = [0xAAu8; 2];
    let sentinel_meta = MeshTreePacketMeta {
        part_count: 99,
        programs_len: 55,
        ..MeshTreePacketMeta::default()
    };
    let mut err_meta = sentinel_meta;
    let overlap_out = MeshTreeOutputBuffers {
        split_edges: sent_loose.as_mut_ptr(), // aliases loose_edges
        split_edges_cap: sent_loose.len(),
        programs: sent_prog_full.as_mut_ptr(),
        programs_cap: sent_prog_full.len(),
        ..short_out
    };
    assert_eq!(
        unsafe {
            narwhal_pure_core_mesh_tree_packet_v1(
                c_nodes.as_ptr(),
                c_nodes.len(),
                c_edges.as_ptr(),
                c_edges.len(),
                0,
                &overlap_out,
                &mut err_meta,
            )
        },
        STATUS_POINTER_ERROR
    );
    assert_eq!(err_meta, sentinel_meta);
    assert!(sent_parts.iter().all(|p| p.version == 0));
    assert_eq!(sent_loose, [77; 2]);
    assert_eq!(sent_prog_full, [0xAA; 2]);

    // 4. Invalid input sentinel control (OP_FRAME_UV without uv_frame) -> -2, zero writes
    let bad_nodes = [MeshTreeNodeInput {
        positions: pos.as_ptr(),
        positions_len: pos.len() as u64,
        program: prog.as_ptr(),
        program_len: prog.len() as u32,
        has_uv_frame: 0,
        uv_frame: ptr::null(),
        ..MeshTreeNodeInput::default()
    }];
    let valid_sentinel_out = MeshTreeOutputBuffers {
        programs: sent_prog_full.as_mut_ptr(),
        programs_cap: sent_prog_full.len(),
        ..short_out
    };
    let mut bad_meta = sentinel_meta;
    assert_eq!(
        unsafe {
            narwhal_pure_core_mesh_tree_packet_v1(
                bad_nodes.as_ptr(),
                bad_nodes.len(),
                ptr::null(),
                0,
                0,
                &valid_sentinel_out,
                &mut bad_meta,
            )
        },
        STATUS_INVALID_INPUT
    );
    assert_eq!(bad_meta, sentinel_meta);
    assert!(sent_parts.iter().all(|p| p.version == 0));
    assert_eq!(sent_pos, [77.0; 9]);
    assert_eq!(sent_prog_full, [0xAA; 2]);

    // 5. Success with strictly uninitialized (`MaybeUninit`) output storage for all 9 buffers + meta
    let mut uninit_parts = [MaybeUninit::<MeshPart>::uninit(); 2];
    let mut uninit_pos = [MaybeUninit::<f64>::uninit(); 9];
    let mut uninit_foff = [MaybeUninit::<u32>::uninit(); 2];
    let mut uninit_fidx = [MaybeUninit::<u32>::uninit(); 3];
    let mut uninit_loose = [MaybeUninit::<u32>::uninit(); 2];
    let mut uninit_split = [MaybeUninit::<u32>::uninit(); 2];
    let mut uninit_uv = [MaybeUninit::<f64>::uninit(); 9];
    let mut uninit_mat = [MaybeUninit::<f32>::uninit(); 16];
    let mut uninit_prog = [MaybeUninit::<u8>::uninit(); 2];
    let mut uninit_meta = MaybeUninit::<MeshTreePacketMeta>::uninit();

    let uninit_out = MeshTreeOutputBuffers {
        parts: uninit_parts.as_mut_ptr().cast::<MeshPart>(),
        parts_cap: uninit_parts.len(),
        positions: uninit_pos.as_mut_ptr().cast::<f64>(),
        positions_cap: uninit_pos.len(),
        face_offsets: uninit_foff.as_mut_ptr().cast::<u32>(),
        face_offsets_cap: uninit_foff.len(),
        face_indices: uninit_fidx.as_mut_ptr().cast::<u32>(),
        face_indices_cap: uninit_fidx.len(),
        loose_edges: uninit_loose.as_mut_ptr().cast::<u32>(),
        loose_edges_cap: uninit_loose.len(),
        split_edges: uninit_split.as_mut_ptr().cast::<u32>(),
        split_edges_cap: uninit_split.len(),
        uv_frames: uninit_uv.as_mut_ptr().cast::<f64>(),
        uv_frames_cap: uninit_uv.len(),
        matrices: uninit_mat.as_mut_ptr().cast::<f32>(),
        matrices_cap: uninit_mat.len(),
        programs: uninit_prog.as_mut_ptr().cast::<u8>(),
        programs_cap: uninit_prog.len(),
    };

    let ok_status = unsafe {
        narwhal_pure_core_mesh_tree_packet_v1(
            c_nodes.as_ptr(),
            c_nodes.len(),
            c_edges.as_ptr(),
            c_edges.len(),
            0,
            &uninit_out,
            uninit_meta.as_mut_ptr(),
        )
    };
    assert_eq!(ok_status, STATUS_OK);
    assert_eq!(unsafe { uninit_meta.assume_init() }, expected_meta);

    let got_parts: Vec<MeshPart> = uninit_parts
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let got_pos: Vec<f64> = uninit_pos
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let got_foff: Vec<u32> = uninit_foff
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let got_fidx: Vec<u32> = uninit_fidx
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let got_loose: Vec<u32> = uninit_loose
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let got_split: Vec<u32> = uninit_split
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let got_uv: Vec<f64> = uninit_uv
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let got_mat: Vec<f32> = uninit_mat
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let got_prog: Vec<u8> = uninit_prog
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();

    assert_eq!(got_pos, pos);
    assert_eq!(got_foff, foff);
    assert_eq!(got_fidx, fidx);
    assert_eq!(got_loose, loose);
    assert_eq!(got_split, split);
    assert_eq!(got_uv, uv);
    assert_eq!(got_mat, TRANSLATE_G);
    assert_eq!(got_prog, prog);

    // Group root part
    assert_eq!(got_parts[0].version, PART_VERSION);
    assert_eq!(got_parts[0].size, size_of::<MeshPart>() as u32);
    assert_eq!(got_parts[0].flags, PART_GROUP);
    assert_eq!(got_parts[0].descendants, 1);
    assert!(got_parts[0].matrix.is_null());

    // Leaf child part pointers point into initialized MaybeUninit storage
    assert_eq!(got_parts[1].flags, 0);
    assert_eq!(got_parts[1].descendants, 0);
    assert_eq!(got_parts[1].positions, uninit_pos.as_ptr().cast::<f64>());
    assert_eq!(
        got_parts[1].face_offsets,
        uninit_foff.as_ptr().cast::<u32>()
    );
    assert_eq!(
        got_parts[1].face_indices,
        uninit_fidx.as_ptr().cast::<u32>()
    );
    assert_eq!(
        got_parts[1].loose_edges,
        uninit_loose.as_ptr().cast::<u32>()
    );
    assert_eq!(
        got_parts[1].split_edges,
        uninit_split.as_ptr().cast::<u32>()
    );
    assert_eq!(got_parts[1].uv_frame, uninit_uv.as_ptr().cast::<f64>());
    assert_eq!(got_parts[1].matrix, uninit_mat.as_ptr().cast::<f32>());
    assert_eq!(got_parts[1].program, uninit_prog.as_ptr().cast::<u8>());
    assert_eq!(got_parts[1].weld_distance, 0.001);
    assert_eq!(got_parts[1].sharp_angle, 0.5);
    assert_eq!(got_parts[1].dissolve_angle, 0.02);

    // 6. Empty optional buffers (null_mut + 0 cap) mixed with MaybeUninit non-empty parts/positions
    let pos_only_node = [MeshTreeNodeInput {
        positions: pos.as_ptr(),
        positions_len: 3,
        ..MeshTreeNodeInput::default()
    }];
    let mut part_only = [MaybeUninit::<MeshPart>::uninit(); 1];
    let mut pos_only = [MaybeUninit::<f64>::uninit(); 3];
    let mut meta_only = MaybeUninit::<MeshTreePacketMeta>::uninit();
    let sparse_out = MeshTreeOutputBuffers {
        parts: part_only.as_mut_ptr().cast::<MeshPart>(),
        parts_cap: 1,
        positions: pos_only.as_mut_ptr().cast::<f64>(),
        positions_cap: 3,
        ..MeshTreeOutputBuffers::default()
    };
    assert_eq!(
        unsafe {
            narwhal_pure_core_mesh_tree_packet_v1(
                pos_only_node.as_ptr(),
                1,
                ptr::null(),
                0,
                0,
                &sparse_out,
                meta_only.as_mut_ptr(),
            )
        },
        STATUS_OK
    );
    let sparse_part = unsafe { part_only[0].assume_init() };
    let sparse_pos: Vec<f64> = pos_only
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(sparse_pos, vec![0.0, 0.0, 0.0]);
    assert_eq!(sparse_part.vertex_count, 1);
    assert!(sparse_part.face_offsets.is_null());
    assert!(sparse_part.program.is_null());
}
