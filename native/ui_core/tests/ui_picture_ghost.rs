//! Independent literal controls and C ABI boundary tests for Picture ghost
//! placement snapshots (#823).

use narwhal_ui_core::ui_picture_ghost::{
    narwhal_ui_picture_ghost_abi, narwhal_ui_picture_ghost_layout, picture_ghost_empty,
    picture_ghost_layout, picture_ghost_snapshot, NarwhalPictureGhostInput,
    NarwhalPictureGhostSnapshot, PictureGhostFrame, TextureAvailability, UiError, FLAG_HAS_PREVIEW,
    FLAG_TEXTURE_AVAILABLE, STATUS_ERR_ARG, STATUS_ERR_CAPACITY, STATUS_ERR_NONFINITE, STATUS_OK,
    TEXTURE_STATUS_AVAILABLE, TEXTURE_STATUS_NOT_APPLICABLE, TEXTURE_STATUS_UNAVAILABLE,
};

fn sentinel_snapshot() -> NarwhalPictureGhostSnapshot {
    NarwhalPictureGhostSnapshot {
        revision: 0xDEAD_BEEF_CAFE_BABE,
        has_preview: 99,
        texture_status: 77,
        corner_count: 55,
        triangle_index_count: 44,
        triangle_vertex_count: 33,
        outline_endpoint_count: 22,
        triangle_indices: [9, 8, 7, 6, 5, 4],
        corners: [[42.0; 3]; 4],
        triangle_vertices: [[-13.5; 3]; 6],
        triangle_uvs: [[7.25; 2]; 6],
        outline_endpoints: [[99.75; 3]; 8],
    }
}

#[test]
fn literal_axis_aligned_quad_corners_six_vertices_six_uvs_and_eight_outline_endpoints() {
    let snap = picture_ghost_layout([1.0, 2.0, 3.0], [2.0, 0.0, 0.0], [0.0, 4.0, 0.0], 7)
        .expect("valid axis-aligned placement frame must succeed");

    assert_eq!(snap.revision, 7);
    assert!(!snap.is_empty());
    assert_eq!(
        snap.corners,
        vec![
            [1.0, 2.0, 3.0],
            [3.0, 2.0, 3.0],
            [3.0, 6.0, 3.0],
            [1.0, 6.0, 3.0],
        ]
    );
    assert_eq!(snap.triangle_indices, vec![0, 1, 2, 0, 2, 3]);
    assert_eq!(
        snap.triangle_vertices,
        vec![
            [1.0, 2.0, 3.0],
            [3.0, 2.0, 3.0],
            [3.0, 6.0, 3.0],
            [1.0, 2.0, 3.0],
            [3.0, 6.0, 3.0],
            [1.0, 6.0, 3.0],
        ]
    );
    assert_eq!(
        snap.triangle_uvs,
        vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
        ]
    );
    assert_eq!(
        snap.outline_endpoints,
        vec![
            [1.0, 2.0, 3.0],
            [3.0, 2.0, 3.0],
            [3.0, 2.0, 3.0],
            [3.0, 6.0, 3.0],
            [3.0, 6.0, 3.0],
            [1.0, 6.0, 3.0],
            [1.0, 6.0, 3.0],
            [1.0, 2.0, 3.0],
        ]
    );
}

#[test]
fn literal_non_axis_aligned_yz_plane_and_skewed_3d_frame() {
    let snap = picture_ghost_layout([0.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 3.0], 11)
        .expect("valid YZ-plane frame must succeed");

    assert_eq!(snap.revision, 11);
    assert_eq!(
        snap.corners,
        vec![
            [0.0, 0.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 2.0, 3.0],
            [0.0, 0.0, 3.0],
        ]
    );
    assert_eq!(
        snap.triangle_vertices,
        vec![
            [0.0, 0.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 2.0, 3.0],
            [0.0, 0.0, 0.0],
            [0.0, 2.0, 3.0],
            [0.0, 0.0, 3.0],
        ]
    );
    assert_eq!(
        snap.triangle_uvs,
        vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
        ]
    );
    assert_eq!(
        snap.outline_endpoints,
        vec![
            [0.0, 0.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 2.0, 3.0],
            [0.0, 2.0, 3.0],
            [0.0, 0.0, 3.0],
            [0.0, 0.0, 3.0],
            [0.0, 0.0, 0.0],
        ]
    );

    let skewed = picture_ghost_layout([-1.5, 2.5, 0.5], [1.0, 2.0, -0.5], [0.5, -1.0, 3.0], 12)
        .expect("skewed 3D frame must succeed");
    assert_eq!(
        skewed.corners,
        vec![
            [-1.5, 2.5, 0.5],
            [-0.5, 4.5, 0.0],
            [0.0, 3.5, 3.0],
            [-1.0, 1.5, 3.5],
        ]
    );
}

#[test]
fn empty_preview_returns_empty_snapshot_without_error() {
    let empty_direct = picture_ghost_empty(42);
    assert_eq!(empty_direct.revision, 42);
    assert!(empty_direct.is_empty());
    assert!(!empty_direct.has_outline());
    assert!(!empty_direct.is_textured_ready());
    assert_eq!(
        empty_direct.texture_status,
        TextureAvailability::NotApplicable
    );
    assert!(empty_direct.corners.is_empty());
    assert!(empty_direct.triangle_indices.is_empty());
    assert!(empty_direct.triangle_vertices.is_empty());
    assert!(empty_direct.triangle_uvs.is_empty());
    assert!(empty_direct.outline_endpoints.is_empty());

    let empty_via_opt =
        picture_ghost_snapshot(None, true, 42).expect("empty preview is not an error");
    assert_eq!(empty_via_opt, empty_direct);
}

#[test]
fn malformed_nonfinite_and_overflow_frames_refuse_atomically() {
    let bad_cases = [
        ([f64::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, f64::INFINITY, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        (
            [0.0, 0.0, 0.0],
            [f64::NEG_INFINITY, 0.0, 0.0],
            [0.0, 1.0, 0.0],
        ),
        ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, f64::NAN, 0.0]),
    ];
    for (o, u, v) in bad_cases {
        assert_eq!(
            picture_ghost_layout(o, u, v, 1),
            Err(UiError::NonFiniteFrame)
        );
    }

    assert_eq!(
        picture_ghost_layout(
            [f64::MAX, 0.0, 0.0],
            [f64::MAX, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            2
        ),
        Err(UiError::CoordinateOverflow)
    );
}

#[test]
fn outline_remains_available_and_texture_unavailability_is_reported_explicitly() {
    let frame = PictureGhostFrame {
        origin: [1.0, 2.0, 3.0],
        u: [2.0, 0.0, 0.0],
        v: [0.0, 4.0, 0.0],
    };

    let untextured = picture_ghost_snapshot(Some(frame), false, 9).expect("valid frame");
    assert!(!untextured.is_empty());
    assert!(untextured.has_outline());
    assert!(!untextured.is_textured_ready());
    assert_eq!(untextured.texture_status, TextureAvailability::Unavailable);
    assert_eq!(untextured.outline_endpoints.len(), 8);

    let textured = picture_ghost_snapshot(Some(frame), true, 10).expect("valid frame");
    assert!(textured.has_outline());
    assert!(textured.is_textured_ready());
    assert_eq!(textured.texture_status, TextureAvailability::Available);
    assert_eq!(textured.outline_endpoints, untextured.outline_endpoints);
}

#[test]
fn c_abi_layout_sizes_and_valid_round_trip() {
    assert_eq!(narwhal_ui_picture_ghost_abi(), 1);
    assert_eq!(std::mem::size_of::<NarwhalPictureGhostInput>(), 88);
    assert_eq!(std::mem::size_of::<NarwhalPictureGhostSnapshot>(), 584);

    let input = NarwhalPictureGhostInput {
        origin: [1.0, 2.0, 3.0],
        u: [2.0, 0.0, 0.0],
        v: [0.0, 4.0, 0.0],
        revision: 17,
        flags: FLAG_HAS_PREVIEW | FLAG_TEXTURE_AVAILABLE,
        reserved: 0,
    };
    let mut output = sentinel_snapshot();
    let status = unsafe {
        narwhal_ui_picture_ghost_layout(
            &input,
            std::mem::size_of::<NarwhalPictureGhostInput>(),
            &mut output,
            std::mem::size_of::<NarwhalPictureGhostSnapshot>(),
        )
    };
    assert_eq!(status, STATUS_OK);
    assert_eq!(output.revision, 17);
    assert_eq!(output.has_preview, 1);
    assert_eq!(output.texture_status, TEXTURE_STATUS_AVAILABLE);
    assert_eq!(output.corner_count, 4);
    assert_eq!(output.triangle_index_count, 6);
    assert_eq!(output.triangle_vertex_count, 6);
    assert_eq!(output.outline_endpoint_count, 8);
    assert_eq!(output.triangle_indices, [0, 1, 2, 0, 2, 3]);
    assert_eq!(
        output.corners,
        [
            [1.0, 2.0, 3.0],
            [3.0, 2.0, 3.0],
            [3.0, 6.0, 3.0],
            [1.0, 6.0, 3.0],
        ]
    );
    assert_eq!(
        output.triangle_vertices,
        [
            [1.0, 2.0, 3.0],
            [3.0, 2.0, 3.0],
            [3.0, 6.0, 3.0],
            [1.0, 2.0, 3.0],
            [3.0, 6.0, 3.0],
            [1.0, 6.0, 3.0],
        ]
    );
    assert_eq!(
        output.triangle_uvs,
        [
            [0.0, 0.0],
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
        ]
    );
    assert_eq!(
        output.outline_endpoints,
        [
            [1.0, 2.0, 3.0],
            [3.0, 2.0, 3.0],
            [3.0, 2.0, 3.0],
            [3.0, 6.0, 3.0],
            [3.0, 6.0, 3.0],
            [1.0, 6.0, 3.0],
            [1.0, 6.0, 3.0],
            [1.0, 2.0, 3.0],
        ]
    );

    // Unavailable texture over C ABI still returns 8 outline endpoints with explicit status.
    let untextured_in = NarwhalPictureGhostInput {
        flags: FLAG_HAS_PREVIEW,
        revision: 18,
        ..input
    };
    let mut untextured_out = sentinel_snapshot();
    let status = unsafe {
        narwhal_ui_picture_ghost_layout(
            &untextured_in,
            std::mem::size_of::<NarwhalPictureGhostInput>(),
            &mut untextured_out,
            std::mem::size_of::<NarwhalPictureGhostSnapshot>(),
        )
    };
    assert_eq!(status, STATUS_OK);
    assert_eq!(untextured_out.texture_status, TEXTURE_STATUS_UNAVAILABLE);
    assert_eq!(untextured_out.outline_endpoint_count, 8);
    assert_eq!(untextured_out.outline_endpoints, output.outline_endpoints);

    // Empty preview over C ABI yields zero counts and NOT_APPLICABLE status.
    let empty_in = NarwhalPictureGhostInput {
        revision: 19,
        flags: 0,
        reserved: 0,
        ..NarwhalPictureGhostInput::default()
    };
    let mut empty_out = sentinel_snapshot();
    let status = unsafe {
        narwhal_ui_picture_ghost_layout(
            &empty_in,
            std::mem::size_of::<NarwhalPictureGhostInput>(),
            &mut empty_out,
            std::mem::size_of::<NarwhalPictureGhostSnapshot>(),
        )
    };
    assert_eq!(status, STATUS_OK);
    assert_eq!(empty_out.revision, 19);
    assert_eq!(empty_out.has_preview, 0);
    assert_eq!(empty_out.texture_status, TEXTURE_STATUS_NOT_APPLICABLE);
    assert_eq!(empty_out.corner_count, 0);
    assert_eq!(empty_out.triangle_index_count, 0);
    assert_eq!(empty_out.triangle_vertex_count, 0);
    assert_eq!(empty_out.outline_endpoint_count, 0);
}

#[test]
fn c_abi_rejects_bad_pointers_alignment_capacity_overlap_and_nonfinite_without_partial_writes() {
    let valid_in = NarwhalPictureGhostInput {
        origin: [1.0, 2.0, 3.0],
        u: [2.0, 0.0, 0.0],
        v: [0.0, 4.0, 0.0],
        revision: 1,
        flags: FLAG_HAS_PREVIEW,
        reserved: 0,
    };
    let in_size = std::mem::size_of::<NarwhalPictureGhostInput>();
    let out_size = std::mem::size_of::<NarwhalPictureGhostSnapshot>();

    // Null pointers.
    let mut out = sentinel_snapshot();
    assert_eq!(
        unsafe { narwhal_ui_picture_ghost_layout(std::ptr::null(), in_size, &mut out, out_size) },
        STATUS_ERR_ARG
    );
    assert_eq!(out, sentinel_snapshot());

    assert_eq!(
        unsafe {
            narwhal_ui_picture_ghost_layout(&valid_in, in_size, std::ptr::null_mut(), out_size)
        },
        STATUS_ERR_ARG
    );

    // Wrong input size.
    assert_eq!(
        unsafe { narwhal_ui_picture_ghost_layout(&valid_in, in_size - 1, &mut out, out_size) },
        STATUS_ERR_ARG
    );
    assert_eq!(out, sentinel_snapshot());

    // Short output capacity leaves output completely untouched.
    for short in [0usize, 1, 64, out_size - 1] {
        let mut guard = sentinel_snapshot();
        assert_eq!(
            unsafe { narwhal_ui_picture_ghost_layout(&valid_in, in_size, &mut guard, short) },
            STATUS_ERR_CAPACITY
        );
        assert_eq!(guard, sentinel_snapshot());
    }

    // Oversized output capacity is rejected without writing.
    assert_eq!(
        unsafe { narwhal_ui_picture_ghost_layout(&valid_in, in_size, &mut out, out_size + 8) },
        STATUS_ERR_ARG
    );
    assert_eq!(out, sentinel_snapshot());

    // Unaligned pointers are rejected without writing.
    let raw_buf = [0u8; 640];
    let unaligned_in = unsafe { raw_buf.as_ptr().add(1) as *const NarwhalPictureGhostInput };
    assert_eq!(
        unsafe { narwhal_ui_picture_ghost_layout(unaligned_in, in_size, &mut out, out_size) },
        STATUS_ERR_ARG
    );
    assert_eq!(out, sentinel_snapshot());

    let mut raw_out = [0xA5u8; 640];
    let unaligned_out = unsafe { raw_out.as_mut_ptr().add(1) as *mut NarwhalPictureGhostSnapshot };
    assert_eq!(
        unsafe { narwhal_ui_picture_ghost_layout(&valid_in, in_size, unaligned_out, out_size) },
        STATUS_ERR_ARG
    );
    assert!(raw_out.iter().all(|&b| b == 0xA5));

    // Overlapping input/output buffer is rejected without writing.
    let mut shared = sentinel_snapshot();
    let shared_in =
        (&shared as *const NarwhalPictureGhostSnapshot) as *const NarwhalPictureGhostInput;
    assert_eq!(
        unsafe { narwhal_ui_picture_ghost_layout(shared_in, in_size, &mut shared, out_size) },
        STATUS_ERR_ARG
    );
    assert_eq!(shared, sentinel_snapshot());

    // Unknown flags and nonzero reserved are rejected without writing.
    let bad_flags = NarwhalPictureGhostInput {
        flags: 1 << 7,
        ..valid_in
    };
    assert_eq!(
        unsafe { narwhal_ui_picture_ghost_layout(&bad_flags, in_size, &mut out, out_size) },
        STATUS_ERR_ARG
    );
    assert_eq!(out, sentinel_snapshot());

    let bad_reserved = NarwhalPictureGhostInput {
        reserved: 1,
        ..valid_in
    };
    assert_eq!(
        unsafe { narwhal_ui_picture_ghost_layout(&bad_reserved, in_size, &mut out, out_size) },
        STATUS_ERR_ARG
    );
    assert_eq!(out, sentinel_snapshot());

    // Non-finite frame over C ABI refuses atomically without writing.
    let nonfinite = NarwhalPictureGhostInput {
        u: [f64::NAN, 0.0, 0.0],
        ..valid_in
    };
    assert_eq!(
        unsafe { narwhal_ui_picture_ghost_layout(&nonfinite, in_size, &mut out, out_size) },
        STATUS_ERR_NONFINITE
    );
    assert_eq!(out, sentinel_snapshot());
}
