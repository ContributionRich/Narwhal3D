//! The native exact-shape value codec against an independent OCCT construction.
//!
//! `narwhal_geometry_core_shape_value_v1` backs every warm master in the application
//! (`occt_backend.NativeShape`: encode at a historical BinTools version, Move, Location,
//! Reverse), and `narwhal_geometry_core_exact_face_part_v1` backs `occt_backend.face_bytes_at`.
//! Both must write the very bytes OCCT itself writes for the same edit, or a saved master
//! drifts from the one the user sees. (Formerly the `encode_legacy` cross-check in
//! `spike/test_native_master_store.py`, which built the reference through the Python OCP
//! bindings; the oracle is now `narwhal_occt_adapter_master_codec_oracle`.)

use crate::display_mesh::narwhal_geometry_core_exact_face_part_v1;
use crate::document_master::narwhal_geometry_core_shape_value_v1;
use crate::recipe::replay_recipe;
use std::ptr;

extern "C" {
    fn narwhal_occt_adapter_master_codec_oracle(
        data: *const u8,
        length: usize,
        mode: u32,
        format: u32,
        triangles: u32,
        dx: f64,
        face: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

fn oracle(data: &[u8], mode: u32, format: u32, triangles: u32, dx: f64, face: u32) -> Vec<u8> {
    let mut required = 0;
    let call = |out: *mut u8, cap: usize, req: &mut usize| unsafe {
        narwhal_occt_adapter_master_codec_oracle(
            data.as_ptr(),
            data.len(),
            mode,
            format,
            triangles,
            dx,
            face,
            out,
            cap,
            req,
        )
    };
    call(ptr::null_mut(), 0, &mut required);
    assert!(required > 0, "oracle mode {mode} wrote nothing");
    let mut out = vec![0u8; required];
    let mut again = 0;
    assert_eq!(call(out.as_mut_ptr(), out.len(), &mut again), 0);
    assert_eq!(again, required);
    out
}

fn shape_value(
    data: &[u8],
    operation: u32,
    format: u32,
    triangles: u32,
    matrix: &[f64; 12],
) -> (Vec<u8>, [f64; 14]) {
    let mut metadata = [0.0; 14];
    let call = |out: *mut u8, cap: usize, meta: &mut [f64; 14]| unsafe {
        narwhal_geometry_core_shape_value_v1(
            data.as_ptr(),
            data.len(),
            operation,
            format,
            triangles,
            matrix.as_ptr(),
            meta.as_mut_ptr(),
            out,
            cap,
        )
    };
    let n = call(ptr::null_mut(), 0, &mut metadata);
    assert!(n > 0, "shape value operation {operation} refused ({n})");
    let mut out = vec![0u8; n as usize];
    assert_eq!(call(out.as_mut_ptr(), out.len(), &mut metadata), n);
    (out, metadata)
}

fn exact_face(data: &[u8], index: u32) -> Vec<u8> {
    let mut count = u32::MAX;
    let n = unsafe {
        narwhal_geometry_core_exact_face_part_v1(
            data.as_ptr(),
            data.len(),
            index,
            ptr::null_mut(),
            0,
            &mut count,
        )
    };
    assert!(n > 0, "face {index} refused ({n})");
    let mut out = vec![0u8; n as usize];
    let m = unsafe {
        narwhal_geometry_core_exact_face_part_v1(
            data.as_ptr(),
            data.len(),
            index,
            out.as_mut_ptr(),
            out.len(),
            &mut count,
        )
    };
    assert_eq!(m, n);
    out
}

const SHIFT: [f64; 12] = [1., 0., 0., 10., 0., 1., 0., 0., 0., 0., 1., 0.];

#[test]
fn shape_value_codec_matches_direct_occt_at_every_format_and_edit() {
    let data = replay_recipe(br#"{"kind":"cylinder","radius":2,"height":4}"#, 0).unwrap();
    // Encoding: the current format with and without triangles, and every historical one.
    for format in 0..=4 {
        for triangles in 0..=1 {
            let (bytes, metadata) = shape_value(&data, 0, format, triangles, &[0.0; 12]);
            assert_eq!(
                bytes,
                oracle(&data, 0, format, triangles, 0., 0),
                "format {format}, triangles {triangles}"
            );
            assert_eq!(metadata[0], 2.0, "a cylinder is a TopAbs_SOLID");
        }
    }
    // Face 1 by native map ID equals TopExp::MapShapes(FACE) #1, written triangle-free.
    for face in 1..=3 {
        assert_eq!(
            exact_face(&data, face),
            oracle(&data, 4, 0, 0, 0., face),
            "face {face}"
        );
    }
    // In-place edits, chained as the warm master applies them: Move, Location, Reverse.
    let (moved, metadata) = shape_value(&data, 2, 0, 1, &SHIFT);
    let moved_oracle = oracle(&data, 2, 0, 1, 10., 0);
    assert_eq!(moved, moved_oracle, "Move by +10 x");
    assert_eq!(
        metadata[2 + 3],
        10.0,
        "the placement carries the +10 x translation"
    );
    let (located, _) = shape_value(&moved, 3, 0, 1, &SHIFT);
    let located_oracle = oracle(&moved_oracle, 3, 0, 1, 10., 0);
    assert_eq!(located, located_oracle, "Location set to +10 x");
    let (reversed, metadata) = shape_value(&located, 1, 0, 1, &[0.0; 12]);
    assert_eq!(reversed, oracle(&located_oracle, 1, 0, 1, 0., 0), "Reverse");
    assert_eq!(metadata[1], 1.0, "TopAbs_REVERSED after one Reverse");
    assert_ne!(moved, data, "a move must change the written bytes");
}
