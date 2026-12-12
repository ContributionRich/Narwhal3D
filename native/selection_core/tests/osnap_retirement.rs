// SPDX-License-Identifier: GPL-3.0-or-later
//! Boundary parity and FFI safety tests for retired osnap NumPy paths (#75).

use std::mem::MaybeUninit;

#[test]
fn fused_aabb_reach_matches_two_step_screen_rects_and_reach() {
    let matrices: [[f64; 16]; 3] = [
        // Identity orthographic
        [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0, //
        ],
        // Perspective w = z
        [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
        ],
        // Skewed perspective
        [
            1.2, 0.1, 0.0, 0.2, //
            0.0, 1.1, 0.1, -0.1, //
            0.0, 0.0, 1.0, 0.0, //
            0.15, -0.05, 0.2, 1.0, //
        ],
    ];
    let lower: [f64; 18] = [
        -1.0, -1.0, 1.0, // front full
        -1.0, -1.0, -2.0, // behind eye (for w=z)
        -1.0, -1.0, -1.0, // eye-straddling (for w=z)
        0.0, 0.0, 1.0, // small front box
        -0.5, -0.5, 0.5, // overlapping center
        5.0, 5.0, 2.0, // far offscreen
    ];
    let upper: [f64; 18] = [
        1.0, 1.0, 1.0, //
        1.0, 1.0, -1.0, //
        1.0, 1.0, 1.0, //
        0.1, 0.1, 1.0, //
        0.5, 0.5, 1.5, //
        6.0, 6.0, 3.0, //
    ];
    let box_count = 6usize;
    let width = 800.0;
    let height = 600.0;

    for matrix in &matrices {
        let mut rects = vec![f64::NAN; box_count * 4];
        let mut unbounded = vec![255_u8; box_count];
        let mut all_behind = vec![255_u8; box_count];
        let rc = unsafe {
            narwhal_selection_core::narwhal_screen_rects_from_aabbs_f64(
                matrix.as_ptr(),
                lower.as_ptr(),
                upper.as_ptr(),
                box_count,
                width,
                height,
                rects.as_mut_ptr(),
                unbounded.as_mut_ptr(),
                all_behind.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);

        let x0: Vec<f64> = (0..box_count).map(|i| rects[i * 4]).collect();
        let y0: Vec<f64> = (0..box_count).map(|i| rects[i * 4 + 1]).collect();
        let x1: Vec<f64> = (0..box_count).map(|i| rects[i * 4 + 2]).collect();
        let y1: Vec<f64> = (0..box_count).map(|i| rects[i * 4 + 3]).collect();
        let has_extent = vec![1_u8; box_count];

        for mouse in [
            [400.0, 300.0],
            [0.0, 0.0],
            [415.0, 300.0],
            [799.0, 599.0],
            [-50.0, 300.0],
        ] {
            for (radius, margin) in [(0.0, 0.0), (1.0, 4.0), (10.0, 4.0), (24.0, 4.0)] {
                let mut two_step = vec![u64::MAX; box_count];
                let mut two_count = u64::MAX;
                let r1 = unsafe {
                    narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
                        x0.as_ptr(),
                        y0.as_ptr(),
                        x1.as_ptr(),
                        y1.as_ptr(),
                        unbounded.as_ptr(),
                        all_behind.as_ptr(),
                        has_extent.as_ptr(),
                        box_count,
                        mouse.as_ptr(),
                        radius,
                        margin,
                        two_step.as_mut_ptr(),
                        box_count,
                        &mut two_count,
                    )
                };
                assert_eq!(r1, 0);

                let mut fused = vec![MaybeUninit::<u64>::uninit(); box_count];
                let mut fused_count = MaybeUninit::<u64>::uninit();
                let r2 = unsafe {
                    narwhal_selection_core::narwhal_reached_aabb_indices_f64(
                        matrix.as_ptr(),
                        lower.as_ptr(),
                        upper.as_ptr(),
                        box_count,
                        width,
                        height,
                        mouse.as_ptr(),
                        radius,
                        margin,
                        fused.as_mut_ptr().cast(),
                        box_count,
                        fused_count.as_mut_ptr(),
                    )
                };
                assert_eq!(r2, 0);
                let fc = unsafe { fused_count.assume_init() } as usize;
                let fused_vec: Vec<u64> =
                    (0..fc).map(|i| unsafe { fused[i].assume_init() }).collect();
                assert_eq!(fused_vec, two_step[..two_count as usize]);
            }
        }
    }
}

#[test]
fn empty_inputs_and_min_distances2_zero_count_succeed() {
    let identity = [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0, //
    ];
    let mouse = [400.0, 300.0];
    let mut out_count = u64::MAX;
    let rc = unsafe {
        narwhal_selection_core::narwhal_reached_aabb_indices_f64(
            identity.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            800.0,
            600.0,
            mouse.as_ptr(),
            10.0,
            4.0,
            std::ptr::null_mut(),
            0,
            &mut out_count,
        )
    };
    assert_eq!((rc, out_count), (0, 0));

    let rc2 = unsafe {
        narwhal_selection_core::narwhal_min_screen_rect_distances2_f64(
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            mouse.as_ptr(),
            1,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(rc2, 0);
}

#[test]
fn reach_handles_underflow_overflow_and_nonfinite_front_corner() {
    let identity = [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0, //
    ];
    // 1. Sub-pixel gap (1e-200) with reach=0 must NOT underflow to 0 <= 0.
    let x0 = [0.0_f64, 0.0_f64];
    let y0 = [0.0_f64, 0.0_f64];
    let x1 = [10.0_f64, 1.0e200_f64];
    let y1 = [10.0_f64, 1.0e200_f64];
    let u = [0_u8, 0_u8];
    let b = [0_u8, 0_u8];
    let h = [1_u8, 1_u8];
    let tiny_miss_mouse = [10.0 + 1.0e-200_f64, 5.0_f64];
    // wait: 10.0 + 1e-200 rounds to 10.0 in f64; put box edge at 0 and mouse at 1e-200!
    let x0_tiny = [1.0e-200_f64];
    let y0_tiny = [0.0_f64];
    let x1_tiny = [10.0_f64];
    let y1_tiny = [10.0_f64];
    let mut out = [u64::MAX; 2];
    let mut count = u64::MAX;
    let rc_tiny = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            x0_tiny.as_ptr(),
            y0_tiny.as_ptr(),
            x1_tiny.as_ptr(),
            y1_tiny.as_ptr(),
            u.as_ptr(),
            b.as_ptr(),
            h.as_ptr(),
            1,
            [0.0_f64, 5.0_f64].as_ptr(),
            0.0,
            0.0,
            out.as_mut_ptr(),
            2,
            &mut count,
        )
    };
    assert_eq!((rc_tiny, count), (0, 0));
    let _ = tiny_miss_mouse;

    // 2. Overflow: dx = 1e200, dy = 1e200 => distance ~ 1.414e200 > reach 1e200.
    let rc_huge = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            [0.0_f64].as_ptr(),
            [0.0_f64].as_ptr(),
            [0.0_f64].as_ptr(),
            [0.0_f64].as_ptr(),
            u.as_ptr(),
            b.as_ptr(),
            h.as_ptr(),
            1,
            [1.0e200_f64, 1.0e200_f64].as_ptr(),
            1.0e200,
            0.0,
            out.as_mut_ptr(),
            2,
            &mut count,
        )
    };
    assert_eq!((rc_huge, count), (0, 0));
    let _ = (x0, y0, x1, y1);

    // 3. Front corner dividing by tiny w producing non-finite pixels marks box unbounded.
    let tiny_w_matrix = [
        1.0e200, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0e-200, //
    ];
    let mut rect = [f64::NAN; 4];
    let mut unbounded = [255_u8];
    let mut behind = [255_u8];
    let rc_inf = unsafe {
        narwhal_selection_core::narwhal_screen_rects_from_aabbs_f64(
            tiny_w_matrix.as_ptr(),
            [0.0, 0.0, 0.0].as_ptr(),
            [1.0, 1.0, 1.0].as_ptr(),
            1,
            800.0,
            600.0,
            rect.as_mut_ptr(),
            unbounded.as_mut_ptr(),
            behind.as_mut_ptr(),
        )
    };
    assert_eq!((rc_inf, unbounded[0], behind[0]), (0, 1, 0));

    // 4. Scaled subtraction when reach overflows: (-1e308, 0) to (1e308, 0) <= 1.1e308 + 1.1e308.
    let rc_scaled = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            [-1.0e308_f64].as_ptr(),
            [0.0_f64].as_ptr(),
            [-1.0e308_f64].as_ptr(),
            [0.0_f64].as_ptr(),
            u.as_ptr(),
            b.as_ptr(),
            h.as_ptr(),
            1,
            [1.0e308_f64, 0.0_f64].as_ptr(),
            1.1e308,
            1.1e308,
            out.as_mut_ptr(),
            2,
            &mut count,
        )
    };
    assert_eq!((rc_scaled, count), (0, 1));

    // 5. w=0 box is unbounded (not clearly behind), while w<0 box is clearly behind.
    let w_is_z = [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
    ];
    let mut rects_w0 = [f64::NAN; 8];
    let mut unb_w0 = [255_u8; 2];
    let mut beh_w0 = [255_u8; 2];
    let rc_w0 = unsafe {
        narwhal_selection_core::narwhal_screen_rects_from_aabbs_f64(
            w_is_z.as_ptr(),
            [-1.0, -1.0, 0.0, -1.0, -1.0, -2.0].as_ptr(),
            [1.0, 1.0, 0.0, 1.0, 1.0, -1.0].as_ptr(),
            2,
            800.0,
            600.0,
            rects_w0.as_mut_ptr(),
            unb_w0.as_mut_ptr(),
            beh_w0.as_mut_ptr(),
        )
    };
    assert_eq!((rc_w0, unb_w0, beh_w0), (0, [1, 1], [0, 1]));
    let _ = identity;
}

#[test]
fn closed_form_straddling_and_bounded_aabb_projection_and_reach() {
    // Perspective matrix with w = z, width = 800, height = 600:
    // px = 400 + 400 * (x / z), py = 300 + 300 * (y / z) for z > 0.
    let w_is_z = [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
    ];
    // Row 0: bounded asymmetric box at z = 2:
    //   x in [-0.5, 0.75] -> x/z in [-0.25, 0.375] -> px in [300.0, 550.0]
    //   y in [-0.25, 0.5] -> y/z in [-0.125, 0.25] -> py in [262.5, 375.0]
    // Row 1: wholly behind eye (z in [-2, -1]):
    //   no front corners -> [inf, inf, -inf, -inf], unbounded = 1, all_behind = 1
    // Row 2: eye-straddling asymmetric box (z in [-1, 2]):
    //   4 corners at z = -1 are behind (unbounded = 1, all_behind = 0),
    //   4 front corners at z = 2 project to [300.0, 262.5, 550.0, 375.0].
    let lower = [
        -0.5, -0.25, 2.0, //
        -1.0, -1.0, -2.0, //
        -0.5, -0.25, -1.0, //
    ];
    let upper = [
        0.75, 0.5, 2.0, //
        1.0, 1.0, -1.0, //
        0.75, 0.5, 2.0, //
    ];
    let mut rects = [f64::NAN; 12];
    let mut unbounded = [255_u8; 3];
    let mut all_behind = [255_u8; 3];
    let rc = unsafe {
        narwhal_selection_core::narwhal_screen_rects_from_aabbs_f64(
            w_is_z.as_ptr(),
            lower.as_ptr(),
            upper.as_ptr(),
            3,
            800.0,
            600.0,
            rects.as_mut_ptr(),
            unbounded.as_mut_ptr(),
            all_behind.as_mut_ptr(),
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(unbounded, [0, 1, 1]);
    assert_eq!(all_behind, [0, 1, 0]);
    assert_eq!(&rects[0..4], &[300.0, 262.5, 550.0, 375.0]);
    assert_eq!(
        &rects[4..8],
        &[
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY
        ]
    );
    assert_eq!(&rects[8..12], &[300.0, 262.5, 550.0, 375.0]);

    // 3-4-5 diagonal reach boundary against Row 0's lower-left corner (300.0, 262.5):
    // Mouse at (297.0, 258.5) => dx = 3.0, dy = 4.0 => exact distance = 5.0.
    // Row 1 is all_behind => excluded; Row 2 is eye-straddling => always included.
    let mouse = [297.0, 258.5];
    let mut out = [u64::MAX; 3];
    let mut count = u64::MAX;
    let rc_hit = unsafe {
        narwhal_selection_core::narwhal_reached_aabb_indices_f64(
            w_is_z.as_ptr(),
            lower.as_ptr(),
            upper.as_ptr(),
            3,
            800.0,
            600.0,
            mouse.as_ptr(),
            2.0,
            3.0,
            out.as_mut_ptr(),
            3,
            &mut count,
        )
    };
    assert_eq!(rc_hit, 0);
    assert_eq!(&out[..count as usize], &[0, 2]);

    // 1 ULP below exact distance 5.0 excludes Row 0 while keeping straddling Row 2.
    let rc_miss = unsafe {
        narwhal_selection_core::narwhal_reached_aabb_indices_f64(
            w_is_z.as_ptr(),
            lower.as_ptr(),
            upper.as_ptr(),
            3,
            800.0,
            600.0,
            mouse.as_ptr(),
            5.0_f64.next_down(),
            0.0,
            out.as_mut_ptr(),
            3,
            &mut count,
        )
    };
    assert_eq!(rc_miss, 0);
    assert_eq!(&out[..count as usize], &[2]);
}

#[test]
fn reached_screen_rect_pins_exact_squared_distance_boundary_from_numpy_capture() {
    // Expected values frozen from pre-deletion `narwhal3d/osnap.py::rects_reach`
    // in `tests/data/osnap_aabb_numpy_capture.json` (`sq_vs_hypot_sqrt13` and
    // `sq_vs_hypot_sqrt13_up`).
    // For dx = 2.0, dy = 3.0, r = sqrt(13.0) = 3.605551275463989_f64:
    //   dx*dx + dy*dy = 13.0 > r*r = 12.999999999999998 -> EXCLUDED under squared rule
    //   (whereas hypot(2.0, 3.0) <= r would return true).
    // Stepping r up by 1 ULP includes the rectangle.
    let capture = include_str!("data/osnap_aabb_numpy_capture.json");
    assert!(capture.contains("\"sq_vs_hypot_sqrt13\""));
    assert!(capture.contains("\"sq_vs_hypot_sqrt13_up\""));

    let x0 = [100.0_f64];
    let y0 = [200.0_f64];
    let x1 = [150.0_f64];
    let y1 = [250.0_f64];
    let unbounded = [0_u8];
    let all_behind = [0_u8];
    let has_extent = [1_u8];
    let mouse = [152.0_f64, 253.0_f64];
    let r = 13.0_f64.sqrt();
    let mut out = [u64::MAX; 1];
    let mut count = u64::MAX;

    let rc_exact = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            x0.as_ptr(),
            y0.as_ptr(),
            x1.as_ptr(),
            y1.as_ptr(),
            unbounded.as_ptr(),
            all_behind.as_ptr(),
            has_extent.as_ptr(),
            1,
            mouse.as_ptr(),
            r,
            0.0,
            out.as_mut_ptr(),
            1,
            &mut count,
        )
    };
    assert_eq!(rc_exact, 0);
    assert_eq!(count, 0, "dx*dx + dy*dy <= r*r excludes r = sqrt(13.0)");

    let rc_up = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            x0.as_ptr(),
            y0.as_ptr(),
            x1.as_ptr(),
            y1.as_ptr(),
            unbounded.as_ptr(),
            all_behind.as_ptr(),
            has_extent.as_ptr(),
            1,
            mouse.as_ptr(),
            r.next_up(),
            0.0,
            out.as_mut_ptr(),
            1,
            &mut count,
        )
    };
    assert_eq!(rc_up, 0);
    assert_eq!(&out[..count as usize], &[0]);
}

// ---------------------------------------------------------------------------
// Issue #763: compact AABB/reach numeric fixture orchestration retired from
// `spike/test_native_selection.py` with independent SHA-256/schema calibration.
// ---------------------------------------------------------------------------

const OSNAP_AABB_CAPTURE_BYTES: &[u8] = include_bytes!("data/osnap_aabb_numpy_capture.json");
const OSNAP_AABB_CAPTURE_EXPECTED_LEN: usize = 30_524;
const OSNAP_AABB_CAPTURE_EXPECTED_SHA256: &str =
    "f55ef455a0bf863750611cd4828530aee7587fb77f3b260ff9f08ad2fbad897f";
const OSNAP_AABB_CANONICAL_BOX_COUNT: usize = 3;
const OSNAP_AABB_BOUNDARY_RECT_COUNT: usize = 8;
const OSNAP_AABB_BOUNDARY_CASE_COUNT: usize = 6;
const OSNAP_AABB_SEEDED_BATCH_COUNT: usize = 12;
const OSNAP_AABB_SEEDED_BATCH_BOX_COUNT: usize = 8;

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

#[derive(Debug)]
enum JsonVal {
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    fn get(&self, key: &str) -> Result<&JsonVal, String> {
        match self {
            JsonVal::Obj(entries) => entries
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v)
                .ok_or_else(|| format!("missing key `{key}`")),
            _ => Err(format!("expected object for key `{key}`")),
        }
    }

    fn as_arr(&self) -> Result<&[JsonVal], String> {
        match self {
            JsonVal::Arr(v) => Ok(v),
            _ => Err("expected array".into()),
        }
    }

    fn as_bool(&self) -> Result<bool, String> {
        match self {
            JsonVal::Bool(b) => Ok(*b),
            _ => Err("expected bool".into()),
        }
    }

    fn as_str(&self) -> Result<&str, String> {
        match self {
            JsonVal::Str(s) => Ok(s),
            _ => Err("expected string".into()),
        }
    }

    fn as_f64_special(&self) -> Result<f64, String> {
        match self {
            JsonVal::Num(n) => Ok(*n),
            JsonVal::Str(s) => match s.as_str() {
                "inf" | "Infinity" => Ok(f64::INFINITY),
                "-inf" | "-Infinity" => Ok(f64::NEG_INFINITY),
                "nan" | "NaN" => Ok(f64::NAN),
                other => Err(format!("unexpected float string `{other}`")),
            },
            _ => Err("expected float or special float string".into()),
        }
    }

    fn as_u64(&self) -> Result<u64, String> {
        match self {
            JsonVal::Num(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => Ok(*n as u64),
            _ => Err("expected non-negative integer".into()),
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        let ch = *self
            .bytes
            .get(self.pos)
            .ok_or_else(|| "unexpected EOF".to_string())?;
        match ch {
            b'{' => self.parse_obj(),
            b'[' => self.parse_arr(),
            b'"' => self.parse_str().map(JsonVal::Str),
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Ok(JsonVal::Bool(true))
                } else {
                    Err("invalid literal".into())
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Ok(JsonVal::Bool(false))
                } else {
                    Err("invalid literal".into())
                }
            }
            b'-' | b'0'..=b'9' => self.parse_num(),
            other => Err(format!("unexpected byte `{other}` at {}", self.pos)),
        }
    }

    fn parse_str(&mut self) -> Result<String, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err("expected `\"`".into());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| "unterminated escape".to_string())?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        other => return Err(format!("unsupported escape `\\{other}`")),
                    }
                }
                _ => out.push(b as char),
            }
        }
        Err("unterminated string".into())
    }

    fn parse_num(&mut self) -> Result<JsonVal, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid utf8 in number".to_string())?;
        let val = slice
            .parse::<f64>()
            .map_err(|e| format!("invalid number `{slice}`: {e}"))?;
        Ok(JsonVal::Num(val))
    }

    fn parse_arr(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            if self.bytes.get(self.pos) == Some(&b']') {
                self.pos += 1;
                return Ok(JsonVal::Arr(items));
            }
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(items));
                }
                _ => return Err(format!("expected `,` or `]` at {}", self.pos)),
            }
        }
    }

    fn parse_obj(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        loop {
            self.skip_ws();
            if self.bytes.get(self.pos) == Some(&b'}') {
                self.pos += 1;
                return Ok(JsonVal::Obj(entries));
            }
            let key = self.parse_str()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(format!("expected `:` at {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(entries));
                }
                _ => return Err(format!("expected `,` or `}}` at {}", self.pos)),
            }
        }
    }
}

fn verify_capture_hash_and_len(raw: &[u8]) -> Result<(), String> {
    if raw.len() != OSNAP_AABB_CAPTURE_EXPECTED_LEN {
        return Err(format!(
            "capture byte length {} != pinned {}",
            raw.len(),
            OSNAP_AABB_CAPTURE_EXPECTED_LEN
        ));
    }
    let digest = sha256_hex(raw);
    if digest != OSNAP_AABB_CAPTURE_EXPECTED_SHA256 {
        return Err(format!(
            "capture sha256 `{digest}` != pinned `{OSNAP_AABB_CAPTURE_EXPECTED_SHA256}`"
        ));
    }
    Ok(())
}

fn parse_and_validate_capture_schema(raw: &[u8]) -> Result<JsonVal, String> {
    let text = std::str::from_utf8(raw).map_err(|e| format!("capture utf8 error: {e}"))?;
    let mut parser = JsonParser::new(text);
    let root = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(format!("trailing bytes at {}", parser.pos));
    }
    let _about = root.get("about")?.as_str()?;
    let canon = root.get("canonical_three")?;
    if canon.get("lower")?.as_arr()?.len() != OSNAP_AABB_CANONICAL_BOX_COUNT
        || canon.get("upper")?.as_arr()?.len() != OSNAP_AABB_CANONICAL_BOX_COUNT
    {
        return Err("canonical_three box count mismatch".into());
    }
    let bnd_rects = root.get("boundary_rects")?;
    for field in ["x0", "y0", "x1", "y1", "unbounded", "all_behind"] {
        if bnd_rects.get(field)?.as_arr()?.len() != OSNAP_AABB_BOUNDARY_RECT_COUNT {
            return Err(format!("boundary_rects.{field} count mismatch"));
        }
    }
    let bnd_cases = root.get("boundary_cases")?.as_arr()?;
    if bnd_cases.len() != OSNAP_AABB_BOUNDARY_CASE_COUNT {
        return Err(format!(
            "boundary_cases count {} != pinned {}",
            bnd_cases.len(),
            OSNAP_AABB_BOUNDARY_CASE_COUNT
        ));
    }
    let batches = root.get("seeded_batches")?.as_arr()?;
    if batches.len() != OSNAP_AABB_SEEDED_BATCH_COUNT {
        return Err(format!(
            "seeded_batches count {} != pinned {}",
            batches.len(),
            OSNAP_AABB_SEEDED_BATCH_COUNT
        ));
    }
    for (idx, batch) in batches.iter().enumerate() {
        if batch.get("lower")?.as_arr()?.len() != OSNAP_AABB_SEEDED_BATCH_BOX_COUNT
            || batch.get("upper")?.as_arr()?.len() != OSNAP_AABB_SEEDED_BATCH_BOX_COUNT
        {
            return Err(format!("seeded_batches[{idx}] box count mismatch"));
        }
    }
    Ok(root)
}

fn load_pinned_osnap_aabb_capture(raw: &[u8]) -> Result<JsonVal, String> {
    verify_capture_hash_and_len(raw)?;
    parse_and_validate_capture_schema(raw)
}

fn decode_f64_vec(v: &JsonVal) -> Vec<f64> {
    v.as_arr()
        .unwrap()
        .iter()
        .map(|item| item.as_f64_special().unwrap())
        .collect()
}

fn decode_u8_bool_vec(v: &JsonVal) -> Vec<u8> {
    v.as_arr()
        .unwrap()
        .iter()
        .map(|item| u8::from(item.as_bool().unwrap()))
        .collect()
}

fn decode_u64_vec(v: &JsonVal) -> Vec<u64> {
    v.as_arr()
        .unwrap()
        .iter()
        .map(|item| item.as_u64().unwrap())
        .collect()
}

fn decode_matrix4x4(v: &JsonVal) -> [f64; 16] {
    let rows = v.as_arr().unwrap();
    assert_eq!(rows.len(), 4);
    let mut out = [0.0_f64; 16];
    for (r, row) in rows.iter().enumerate() {
        let cols = row.as_arr().unwrap();
        assert_eq!(cols.len(), 4);
        for (c, val) in cols.iter().enumerate() {
            out[r * 4 + c] = val.as_f64_special().unwrap();
        }
    }
    out
}

fn decode_vec3_list(v: &JsonVal) -> Vec<f64> {
    let mut out = Vec::new();
    for pt in v.as_arr().unwrap() {
        let coords = pt.as_arr().unwrap();
        assert_eq!(coords.len(), 3);
        for c in coords {
            out.push(c.as_f64_special().unwrap());
        }
    }
    out
}

fn assert_f64_allclose(actual: f64, expected: f64, rtol: f64, atol: f64, label: &str) {
    if expected.is_nan() {
        assert!(actual.is_nan(), "{label}: expected NaN, got {actual}");
    } else if expected.is_infinite() {
        assert_eq!(
            actual, expected,
            "{label}: expected {expected}, got {actual}"
        );
    } else {
        let tol = atol + rtol * expected.abs();
        assert!(
            (actual - expected).abs() <= tol,
            "{label}: actual={actual} expected={expected} diff={} tol={tol}",
            (actual - expected).abs()
        );
    }
}

#[test]
fn test_01_compact_screen_rect_reach_explicit_six_array_fixture() {
    // Retired from `spike/test_native_selection.py` L72-84:
    // Row 0: bounded [0,0,10,10], mouse (15,5), radius=1, margin=4 => dx=5, dy=0, reach=5 (exact inclusive boundary -> HIT)
    // Row 1: unbounded [100,100,110,110], unbounded=1, all_behind=0 => HIT
    // Row 2: no-extent [NaN,NaN,NaN,NaN], has_extent=0 => HIT without ERR_INPUT
    // Row 3: behind [200,200,210,210], unbounded=1, all_behind=1 => EXCLUDED (all_behind beats unbounded)
    let x0 = [0.0_f64, 100.0, f64::NAN, 200.0];
    let y0 = [0.0_f64, 100.0, f64::NAN, 200.0];
    let x1 = [10.0_f64, 110.0, f64::NAN, 210.0];
    let y1 = [10.0_f64, 110.0, f64::NAN, 210.0];
    let unbounded = [0_u8, 1, 0, 1];
    let all_behind = [0_u8, 0, 0, 1];
    let has_extent = [1_u8, 1, 0, 1];
    let mouse = [15.0_f64, 5.0];
    let mut out = [u64::MAX; 4];
    let mut count = u64::MAX;

    let rc = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            x0.as_ptr(),
            y0.as_ptr(),
            x1.as_ptr(),
            y1.as_ptr(),
            unbounded.as_ptr(),
            all_behind.as_ptr(),
            has_extent.as_ptr(),
            4,
            mouse.as_ptr(),
            1.0,
            4.0,
            out.as_mut_ptr(),
            4,
            &mut count,
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(
        &out[..count as usize],
        &[0, 1, 2],
        "compact snap reach must preserve exact boundary (0), unbounded (1), and no-extent (2) rows"
    );

    // 1 ULP past the exact distance 5.0 boundary excludes Row 0 while keeping unbounded (1) and no-extent (2).
    let mouse_outside = [15.0_f64.next_up(), 5.0];
    let rc_below = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            x0.as_ptr(),
            y0.as_ptr(),
            x1.as_ptr(),
            y1.as_ptr(),
            unbounded.as_ptr(),
            all_behind.as_ptr(),
            has_extent.as_ptr(),
            4,
            mouse_outside.as_ptr(),
            1.0,
            4.0,
            out.as_mut_ptr(),
            4,
            &mut count,
        )
    };
    assert_eq!(rc_below, 0);
    assert_eq!(&out[..count as usize], &[1, 2]);
}

#[test]
fn test_01_osnap_aabb_capture_hash_schema_and_full_replay() {
    // 1. Pin full capture byte length, SHA-256 digest, schema, and case counts.
    let root = load_pinned_osnap_aabb_capture(OSNAP_AABB_CAPTURE_BYTES)
        .expect("tracked osnap_aabb_numpy_capture.json must satisfy pinned hash and schema");

    // 2. Canonical three-box fixture (retired from `spike/test_native_selection.py` L432-465).
    //    Compare literal expectations from the frozen capture before invoking the producer.
    let canon = root.get("canonical_three").unwrap();
    let canon_reached_expected = decode_u64_vec(canon.get("reached_indices").unwrap());
    assert_eq!(
        canon_reached_expected,
        vec![0_u64, 2_u64],
        "canonical_three literal reached_indices must remain [0, 2]"
    );
    let canon_rects = canon.get("rects").unwrap();
    let exp_x0 = decode_f64_vec(canon_rects.get("x0").unwrap());
    let exp_y0 = decode_f64_vec(canon_rects.get("y0").unwrap());
    let exp_x1 = decode_f64_vec(canon_rects.get("x1").unwrap());
    let exp_y1 = decode_f64_vec(canon_rects.get("y1").unwrap());
    let exp_unb = decode_u8_bool_vec(canon_rects.get("unbounded").unwrap());
    let exp_beh = decode_u8_bool_vec(canon_rects.get("all_behind").unwrap());
    assert_eq!(exp_x0, vec![0.0, f64::INFINITY, 0.0]);
    assert_eq!(exp_y0, vec![0.0, f64::INFINITY, 0.0]);
    assert_eq!(exp_x1, vec![800.0, f64::NEG_INFINITY, 800.0]);
    assert_eq!(exp_y1, vec![600.0, f64::NEG_INFINITY, 600.0]);
    assert_eq!(exp_unb, vec![0, 1, 1]);
    assert_eq!(exp_beh, vec![0, 1, 0]);

    let canon_matrix = decode_matrix4x4(canon.get("matrix").unwrap());
    let canon_lower = decode_vec3_list(canon.get("lower").unwrap());
    let canon_upper = decode_vec3_list(canon.get("upper").unwrap());
    let canon_width = canon.get("width").unwrap().as_f64_special().unwrap();
    let canon_height = canon.get("height").unwrap().as_f64_special().unwrap();
    let mut act_rects = [f64::NAN; OSNAP_AABB_CANONICAL_BOX_COUNT * 4];
    let mut act_unb = [255_u8; OSNAP_AABB_CANONICAL_BOX_COUNT];
    let mut act_beh = [255_u8; OSNAP_AABB_CANONICAL_BOX_COUNT];
    let rc_proj = unsafe {
        narwhal_selection_core::narwhal_screen_rects_from_aabbs_f64(
            canon_matrix.as_ptr(),
            canon_lower.as_ptr(),
            canon_upper.as_ptr(),
            OSNAP_AABB_CANONICAL_BOX_COUNT,
            canon_width,
            canon_height,
            act_rects.as_mut_ptr(),
            act_unb.as_mut_ptr(),
            act_beh.as_mut_ptr(),
        )
    };
    assert_eq!(rc_proj, 0);
    for i in 0..OSNAP_AABB_CANONICAL_BOX_COUNT {
        assert_eq!(act_rects[i * 4], exp_x0[i], "canonical_three x0[{i}]");
        assert_eq!(act_rects[i * 4 + 1], exp_y0[i], "canonical_three y0[{i}]");
        assert_eq!(act_rects[i * 4 + 2], exp_x1[i], "canonical_three x1[{i}]");
        assert_eq!(act_rects[i * 4 + 3], exp_y1[i], "canonical_three y1[{i}]");
    }
    assert_eq!(act_unb.as_slice(), exp_unb.as_slice());
    assert_eq!(act_beh.as_slice(), exp_beh.as_slice());

    let canon_mouse = decode_f64_vec(canon.get("mouse").unwrap());
    let canon_radius = canon.get("radius").unwrap().as_f64_special().unwrap();
    let canon_margin = canon.get("margin").unwrap().as_f64_special().unwrap();
    let mut out_idx = [u64::MAX; OSNAP_AABB_CANONICAL_BOX_COUNT];
    let mut out_count = u64::MAX;
    let rc_reach = unsafe {
        narwhal_selection_core::narwhal_reached_aabb_indices_f64(
            canon_matrix.as_ptr(),
            canon_lower.as_ptr(),
            canon_upper.as_ptr(),
            OSNAP_AABB_CANONICAL_BOX_COUNT,
            canon_width,
            canon_height,
            canon_mouse.as_ptr(),
            canon_radius,
            canon_margin,
            out_idx.as_mut_ptr(),
            OSNAP_AABB_CANONICAL_BOX_COUNT,
            &mut out_count,
        )
    };
    assert_eq!(rc_reach, 0);
    assert_eq!(
        &out_idx[..out_count as usize],
        canon_reached_expected.as_slice()
    );

    let d2_probe_mouse = decode_f64_vec(canon.get("d2_probe_mouse").unwrap());
    let d2_probe_expected = decode_f64_vec(canon.get("d2_probe").unwrap());
    let canon_x0: Vec<f64> = (0..3).map(|i| act_rects[i * 4]).collect();
    let canon_y0: Vec<f64> = (0..3).map(|i| act_rects[i * 4 + 1]).collect();
    let canon_x1: Vec<f64> = (0..3).map(|i| act_rects[i * 4 + 2]).collect();
    let canon_y1: Vec<f64> = (0..3).map(|i| act_rects[i * 4 + 3]).collect();
    let canon_indices: [u64; OSNAP_AABB_CANONICAL_BOX_COUNT] = [0, 1, 2];
    let mut d2_out = [f64::NAN; OSNAP_AABB_CANONICAL_BOX_COUNT];
    let rc_d2 = unsafe {
        narwhal_selection_core::narwhal_min_screen_rect_distances2_f64(
            canon_x0.as_ptr(),
            canon_y0.as_ptr(),
            canon_x1.as_ptr(),
            canon_y1.as_ptr(),
            OSNAP_AABB_CANONICAL_BOX_COUNT,
            canon_indices.as_ptr(),
            OSNAP_AABB_CANONICAL_BOX_COUNT,
            d2_probe_mouse.as_ptr(),
            1,
            d2_out.as_mut_ptr(),
        )
    };
    assert_eq!(rc_d2, 0);
    for i in 0..OSNAP_AABB_CANONICAL_BOX_COUNT {
        assert_f64_allclose(
            d2_out[i],
            d2_probe_expected[i],
            0.0,
            1e-12,
            &format!("canonical_three d2_probe[{i}]"),
        );
    }

    // 3. All 6 boundary_cases against boundary_rects.
    let bnd = root.get("boundary_rects").unwrap();
    let bnd_x0 = decode_f64_vec(bnd.get("x0").unwrap());
    let bnd_y0 = decode_f64_vec(bnd.get("y0").unwrap());
    let bnd_x1 = decode_f64_vec(bnd.get("x1").unwrap());
    let bnd_y1 = decode_f64_vec(bnd.get("y1").unwrap());
    let bnd_unb = decode_u8_bool_vec(bnd.get("unbounded").unwrap());
    let bnd_beh = decode_u8_bool_vec(bnd.get("all_behind").unwrap());
    let bnd_has_extent = [1_u8; OSNAP_AABB_BOUNDARY_RECT_COUNT];
    for case in root.get("boundary_cases").unwrap().as_arr().unwrap() {
        let name = case.get("name").unwrap().as_str().unwrap();
        let mouse = decode_f64_vec(case.get("mouse").unwrap());
        let radius = case.get("radius").unwrap().as_f64_special().unwrap();
        let margin = case.get("margin").unwrap().as_f64_special().unwrap();
        let exp_reached = decode_u64_vec(case.get("reached_indices").unwrap());
        let exp_d2_first = case.get("d2_first").unwrap().as_f64_special().unwrap();
        let mut bnd_out = [u64::MAX; OSNAP_AABB_BOUNDARY_RECT_COUNT];
        let mut bnd_count = u64::MAX;
        let rc_bnd = unsafe {
            narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
                bnd_x0.as_ptr(),
                bnd_y0.as_ptr(),
                bnd_x1.as_ptr(),
                bnd_y1.as_ptr(),
                bnd_unb.as_ptr(),
                bnd_beh.as_ptr(),
                bnd_has_extent.as_ptr(),
                OSNAP_AABB_BOUNDARY_RECT_COUNT,
                mouse.as_ptr(),
                radius,
                margin,
                bnd_out.as_mut_ptr(),
                OSNAP_AABB_BOUNDARY_RECT_COUNT,
                &mut bnd_count,
            )
        };
        assert_eq!(rc_bnd, 0, "boundary_case `{name}` rc");
        assert_eq!(
            &bnd_out[..bnd_count as usize],
            exp_reached.as_slice(),
            "boundary_case `{name}` reached_indices"
        );
        let bnd_first_index: [u64; 1] = [0];
        let mut bnd_d2 = [f64::NAN; 1];
        let rc_bnd_d2 = unsafe {
            narwhal_selection_core::narwhal_min_screen_rect_distances2_f64(
                bnd_x0.as_ptr(),
                bnd_y0.as_ptr(),
                bnd_x1.as_ptr(),
                bnd_y1.as_ptr(),
                OSNAP_AABB_BOUNDARY_RECT_COUNT,
                bnd_first_index.as_ptr(),
                1,
                mouse.as_ptr(),
                1,
                bnd_d2.as_mut_ptr(),
            )
        };
        assert_eq!(rc_bnd_d2, 0, "boundary_case `{name}` d2 rc");
        assert_f64_allclose(
            bnd_d2[0],
            exp_d2_first,
            0.0,
            1e-12,
            &format!("boundary_case `{name}` d2_first"),
        );
    }

    // 4. All 12 seeded_batches (96 boxes total).
    for (batch_idx, batch) in root
        .get("seeded_batches")
        .unwrap()
        .as_arr()
        .unwrap()
        .iter()
        .enumerate()
    {
        let matrix = decode_matrix4x4(batch.get("matrix").unwrap());
        let lower = decode_vec3_list(batch.get("lower").unwrap());
        let upper = decode_vec3_list(batch.get("upper").unwrap());
        let width = batch.get("width").unwrap().as_f64_special().unwrap();
        let height = batch.get("height").unwrap().as_f64_special().unwrap();
        let mouse = decode_f64_vec(batch.get("mouse").unwrap());
        let radius = batch.get("radius").unwrap().as_f64_special().unwrap();
        let margin = batch.get("margin").unwrap().as_f64_special().unwrap();
        let exp_rects = batch.get("rects").unwrap();
        let bx0 = decode_f64_vec(exp_rects.get("x0").unwrap());
        let by0 = decode_f64_vec(exp_rects.get("y0").unwrap());
        let bx1 = decode_f64_vec(exp_rects.get("x1").unwrap());
        let by1 = decode_f64_vec(exp_rects.get("y1").unwrap());
        let bunb = decode_u8_bool_vec(exp_rects.get("unbounded").unwrap());
        let bbeh = decode_u8_bool_vec(exp_rects.get("all_behind").unwrap());
        let exp_reached = decode_u64_vec(batch.get("reached_indices").unwrap());
        let exp_min_d2 = decode_f64_vec(batch.get("min_d2").unwrap());

        let mut rects = [f64::NAN; OSNAP_AABB_SEEDED_BATCH_BOX_COUNT * 4];
        let mut unb = [255_u8; OSNAP_AABB_SEEDED_BATCH_BOX_COUNT];
        let mut beh = [255_u8; OSNAP_AABB_SEEDED_BATCH_BOX_COUNT];
        let rc = unsafe {
            narwhal_selection_core::narwhal_screen_rects_from_aabbs_f64(
                matrix.as_ptr(),
                lower.as_ptr(),
                upper.as_ptr(),
                OSNAP_AABB_SEEDED_BATCH_BOX_COUNT,
                width,
                height,
                rects.as_mut_ptr(),
                unb.as_mut_ptr(),
                beh.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0, "seeded_batch[{batch_idx}] proj rc");
        for i in 0..OSNAP_AABB_SEEDED_BATCH_BOX_COUNT {
            assert_f64_allclose(
                rects[i * 4],
                bx0[i],
                1e-12,
                1e-12,
                &format!("batch[{batch_idx}].x0[{i}]"),
            );
            assert_f64_allclose(
                rects[i * 4 + 1],
                by0[i],
                1e-12,
                1e-12,
                &format!("batch[{batch_idx}].y0[{i}]"),
            );
            assert_f64_allclose(
                rects[i * 4 + 2],
                bx1[i],
                1e-12,
                1e-12,
                &format!("batch[{batch_idx}].x1[{i}]"),
            );
            assert_f64_allclose(
                rects[i * 4 + 3],
                by1[i],
                1e-12,
                1e-12,
                &format!("batch[{batch_idx}].y1[{i}]"),
            );
        }
        assert_eq!(unb.as_slice(), bunb.as_slice(), "batch[{batch_idx}] unb");
        assert_eq!(beh.as_slice(), bbeh.as_slice(), "batch[{batch_idx}] beh");

        let mut reached = [u64::MAX; OSNAP_AABB_SEEDED_BATCH_BOX_COUNT];
        let mut rcount = u64::MAX;
        let rc_r = unsafe {
            narwhal_selection_core::narwhal_reached_aabb_indices_f64(
                matrix.as_ptr(),
                lower.as_ptr(),
                upper.as_ptr(),
                OSNAP_AABB_SEEDED_BATCH_BOX_COUNT,
                width,
                height,
                mouse.as_ptr(),
                radius,
                margin,
                reached.as_mut_ptr(),
                OSNAP_AABB_SEEDED_BATCH_BOX_COUNT,
                &mut rcount,
            )
        };
        assert_eq!(rc_r, 0, "batch[{batch_idx}] reach rc");
        assert_eq!(
            &reached[..rcount as usize],
            exp_reached.as_slice(),
            "batch[{batch_idx}] reached_indices"
        );

        let mut pts = Vec::new();
        pts.extend_from_slice(&mouse);
        for tip in batch.get("tips").unwrap().as_arr().unwrap() {
            pts.extend_from_slice(&decode_f64_vec(tip));
        }
        let point_count = pts.len() / 2;
        let rx0: Vec<f64> = (0..OSNAP_AABB_SEEDED_BATCH_BOX_COUNT)
            .map(|i| rects[i * 4])
            .collect();
        let ry0: Vec<f64> = (0..OSNAP_AABB_SEEDED_BATCH_BOX_COUNT)
            .map(|i| rects[i * 4 + 1])
            .collect();
        let rx1: Vec<f64> = (0..OSNAP_AABB_SEEDED_BATCH_BOX_COUNT)
            .map(|i| rects[i * 4 + 2])
            .collect();
        let ry1: Vec<f64> = (0..OSNAP_AABB_SEEDED_BATCH_BOX_COUNT)
            .map(|i| rects[i * 4 + 3])
            .collect();
        let batch_indices: [u64; OSNAP_AABB_SEEDED_BATCH_BOX_COUNT] = [0, 1, 2, 3, 4, 5, 6, 7];
        let mut min_d2 = [f64::NAN; OSNAP_AABB_SEEDED_BATCH_BOX_COUNT];
        let rc_d = unsafe {
            narwhal_selection_core::narwhal_min_screen_rect_distances2_f64(
                rx0.as_ptr(),
                ry0.as_ptr(),
                rx1.as_ptr(),
                ry1.as_ptr(),
                OSNAP_AABB_SEEDED_BATCH_BOX_COUNT,
                batch_indices.as_ptr(),
                OSNAP_AABB_SEEDED_BATCH_BOX_COUNT,
                pts.as_ptr(),
                point_count,
                min_d2.as_mut_ptr(),
            )
        };
        assert_eq!(rc_d, 0, "batch[{batch_idx}] min_d2 rc");
        for i in 0..OSNAP_AABB_SEEDED_BATCH_BOX_COUNT {
            assert_f64_allclose(
                min_d2[i],
                exp_min_d2[i],
                1e-12,
                1e-12,
                &format!("batch[{batch_idx}].min_d2[{i}]"),
            );
        }
    }
}

#[test]
fn test_01_osnap_aabb_capture_pin_rejects_truncated_or_edited_copy() {
    // 1. Truncated byte copy is rejected by length/hash pin.
    let truncated = &OSNAP_AABB_CAPTURE_BYTES[..OSNAP_AABB_CAPTURE_BYTES.len() - 1];
    assert!(
        load_pinned_osnap_aabb_capture(truncated).is_err(),
        "truncated capture bytes must be rejected"
    );

    // 2. Same-length single-byte edit (mutating canonical_three reached_indices [0,2] -> [0,1])
    //    is rejected by the SHA-256 pin.
    let original_text = std::str::from_utf8(OSNAP_AABB_CAPTURE_BYTES).unwrap();
    let needle = "\"reached_indices\":[0,2]";
    let edited_text = original_text.replacen(needle, "\"reached_indices\":[0,1]", 1);
    assert_eq!(edited_text.len(), original_text.len());
    assert_ne!(edited_text, original_text);
    assert!(
        load_pinned_osnap_aabb_capture(edited_text.as_bytes()).is_err(),
        "single-byte edited capture must be rejected by SHA-256 pin"
    );

    // 3. Valid JSON with fewer boundary_cases (truncated from 6 to 5) is rejected by schema pin
    //    even independently of the SHA-256 digest check.
    let trimmed_case = original_text.replacen(
        ",{\"name\":\"zero_reach_1ulp_out\",\"mouse\":[150.00000000000003,250.0],\"radius\":0.0,\"margin\":0.0,\"reached_indices\":[6],\"d2_first\":8.077935669463161e-28}",
        "",
        1,
    );
    assert_ne!(trimmed_case, original_text);
    assert!(
        parse_and_validate_capture_schema(trimmed_case.as_bytes()).is_err(),
        "schema pin must reject a capture missing a boundary_case row"
    );
}
