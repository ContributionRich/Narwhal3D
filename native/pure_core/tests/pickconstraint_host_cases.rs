//! Frozen differential corpus and FFI contract cases retired from
//! `spike/test_native_pickconstraint.py`.
use narwhal_pure_core::pickconstraint::{
    narwhal_pure_core_pickconstraint_event_v1,
    narwhal_pure_core_pickconstraint_event_v1_capability, narwhal_pure_core_pickconstraint_v1,
    narwhal_pure_core_pickconstraint_v1_capability, PickEventV1,
};

fn hex_f64s(s: &str) -> Vec<f64> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(',')
        .map(|w| f64::from_bits(u64::from_str_radix(w, 16).unwrap()))
        .collect()
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325_u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn is_close(a: f64, b: f64) -> bool {
    (a - b).abs() <= (2e-12 * a.abs().max(b.abs())).max(2e-10)
}

#[test]
fn frozen_differential_corpus_v1_and_event_packets() {
    let raw = include_str!("fixtures/pickconstraint_host_cases.tsv");
    let lines: Vec<&str> = raw.lines().collect();
    assert_eq!(
        lines.len(),
        5700,
        "expected 5700 frozen pickconstraint rows"
    );
    // Pin exact fixture digest to detect accidental edits.
    assert_eq!(fnv1a_64(raw.as_bytes()), 0x9e49e6aeef65b40b_u64);

    let mut counts = [0_usize; 5];
    for (idx, line) in lines.iter().enumerate() {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 4, "row {idx}");
        let op: u32 = fields[0].parse().unwrap();
        let want_status: i32 = fields[1].parse().unwrap();
        let input_vec = hex_f64s(fields[2]);
        assert_eq!(input_vec.len(), 32, "row {idx}");
        let input: [f64; 32] = input_vec.try_into().unwrap();
        let expected = hex_f64s(fields[3]);
        counts[op as usize] += 1;

        let mut out = [12345.0_f64; 4];
        let status = unsafe {
            narwhal_pure_core_pickconstraint_v1(op, input.as_ptr(), 32, out.as_mut_ptr(), 4)
        };
        assert_eq!(
            status, want_status,
            "v1 status mismatch at row {idx} op {op}"
        );

        let mut event = PickEventV1 {
            byte_size: std::mem::size_of::<PickEventV1>() as u32,
            operation: op,
            input,
            output: [12345.0_f64; 4],
        };
        let ev_status = unsafe { narwhal_pure_core_pickconstraint_event_v1(&mut event) };
        assert_eq!(
            ev_status, want_status,
            "event status mismatch at row {idx} op {op}"
        );

        if want_status == 0 {
            assert_eq!(expected.len(), 4, "row {idx}");
            // Event packet and legacy v1 must be bit-identical.
            assert_eq!(
                out.map(f64::to_bits),
                event.output.map(f64::to_bits),
                "v1 vs event bit mismatch at row {idx}"
            );
            let check_indices: &[usize] = if op == 3 { &[3] } else { &[0, 1, 2] };
            for &k in check_indices {
                assert!(
                    is_close(out[k], expected[k]),
                    "row {idx} op {op} lane {k}: got {} expected {}",
                    out[k],
                    expected[k]
                );
            }
        } else {
            assert_eq!(
                out, [12345.0; 4],
                "v1 wrote on status {want_status} row {idx}"
            );
            assert_eq!(
                event.output, [12345.0; 4],
                "event wrote on status {want_status} row {idx}"
            );
        }
    }
    assert_eq!(counts, [1140, 1860, 900, 600, 1200]);
}

#[test]
fn public_contract_closed_form_cases() {
    let call = |op: u32, input: &[f64; 32]| -> (i32, [f64; 4]) {
        let mut out = [0.0_f64; 4];
        let code = unsafe {
            narwhal_pure_core_pickconstraint_v1(op, input.as_ptr(), 32, out.as_mut_ptr(), 4)
        };
        (code, out)
    };
    let set_world_front = |a: &mut [f64; 32]| {
        // WORLD_FRONT: origin=(0,0,0), xaxis=(1,0,0), yaxis=(0,0,1), zaxis=(0,-1,0)
        a[9] = 1.0;
        a[14] = 1.0;
        a[16] = -1.0;
    };
    let set_world_top = |a: &mut [f64; 32]| {
        a[9] = 1.0;
        a[13] = 1.0;
        a[17] = 1.0;
    };

    // Angle 90 + distance 4 on WORLD_FRONT from (1,2,3) -> fixed (1,2,7)
    let mut a = [0.0; 32];
    set_world_front(&mut a);
    a[0..3].copy_from_slice(&[1.0, 2.0, 3.0]);
    a[3..6].copy_from_slice(&[-80.0, 50.0, -9.0]);
    a[23] = 4.0;
    a[24] = 1.0;
    a[25] = 90.0;
    a[26] = 1.0;
    let (code, out) = call(1, &a);
    assert_eq!(code, 0);
    for (x, y) in out[..3].iter().zip([1.0, 2.0, 7.0]) {
        assert!(is_close(*x, y), "{out:?}");
    }
    let (code, out) = call(0, &a);
    assert_eq!(code, 0);
    for (x, y) in out[..3].iter().zip([1.0, 2.0, 7.0]) {
        assert!(is_close(*x, y), "{out:?}");
    }

    // Tab direction (3,0,4) on WORLD_FRONT -> unit (0.6, 0, 0.8), apply (8,0,1) -> (3.36, 0, 4.48)
    let mut a = [0.0; 32];
    set_world_front(&mut a);
    a[3..6].copy_from_slice(&[3.0, 0.0, 4.0]);
    let (code, unit_dir) = call(2, &a);
    assert_eq!(code, 0);
    assert!(is_close(unit_dir[0], 0.6) && is_close(unit_dir[1], 0.0) && is_close(unit_dir[2], 0.8));
    a[3..6].copy_from_slice(&[8.0, 0.0, 1.0]);
    a[18..21].copy_from_slice(&unit_dir[..3]);
    a[28] = 1.0;
    let (code, out) = call(0, &a);
    assert_eq!(code, 0);
    for (x, y) in out[..3].iter().zip([3.36, 0.0, 4.48]) {
        assert!(is_close(*x, y), "{out:?}");
    }

    // Tab circle (6,0,8) -> radius 10, apply (3,9,4) -> (6,0,8)
    a[3..6].copy_from_slice(&[6.0, 0.0, 8.0]);
    let (code, rad) = call(3, &a);
    assert_eq!(code, 0);
    assert!(is_close(rad[3], 10.0));
    a[3..6].copy_from_slice(&[3.0, 9.0, 4.0]);
    a[28] = 2.0;
    a[29] = rad[3];
    let (code, out) = call(0, &a);
    assert_eq!(code, 0);
    for (x, y) in out[..3].iter().zip([6.0, 0.0, 8.0]) {
        assert!(is_close(*x, y), "{out:?}");
    }

    // Incremental distance 2: cursor (5,0,0) -> (4,0,0), cursor (7,0,0) -> (8,0,0) (round-half-even)
    let mut a = [0.0; 32];
    set_world_front(&mut a);
    a[23] = 2.0;
    a[24] = 1.0;
    a[27] = 1.0;
    a[3..6].copy_from_slice(&[5.0, 0.0, 0.0]);
    let (code, out) = call(0, &a);
    assert_eq!(code, 0);
    assert_eq!(&out[..3], &[4.0, 0.0, 0.0]);
    a[3..6].copy_from_slice(&[7.0, 0.0, 0.0]);
    let (code, out) = call(0, &a);
    assert_eq!(code, 0);
    assert_eq!(&out[..3], &[8.0, 0.0, 0.0]);

    // Ortho constrain (2,3,5) -> (3,10,99) on WORLD_TOP = (2,10,5), and diagonal tie-breaking
    let mut a = [0.0; 32];
    set_world_top(&mut a);
    a[0..3].copy_from_slice(&[2.0, 3.0, 5.0]);
    a[3..6].copy_from_slice(&[3.0, 10.0, 99.0]);
    a[30] = 90.0;
    let (code, out) = call(4, &a);
    assert_eq!(code, 0);
    assert_eq!(&out[..3], &[2.0, 10.0, 5.0]);
    for (x, y) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
        a[0..3].copy_from_slice(&[0.0, 0.0, 0.0]);
        a[3..6].copy_from_slice(&[x, y, 0.0]);
        let (code, out) = call(4, &a);
        assert_eq!(code, 0);
        assert_eq!(&out[..3], &[x, 0.0, 0.0]);
    }

    // Circle lock + distance on axis (0,0,8) returns (0,0,8) unchanged
    let mut a = [0.0; 32];
    set_world_top(&mut a);
    a[3..6].copy_from_slice(&[0.0, 0.0, 8.0]);
    a[23] = 2.0;
    a[24] = 1.0;
    a[28] = 2.0;
    a[29] = 3.0;
    let (code, out) = call(0, &a);
    assert_eq!(code, 0);
    assert_eq!(&out[..3], &[0.0, 0.0, 8.0]);

    // Distance with cursor == base returns base unchanged
    let mut a = [0.0; 32];
    set_world_front(&mut a);
    a[0..3].copy_from_slice(&[1.0, 2.0, 3.0]);
    a[3..6].copy_from_slice(&[1.0, 2.0, 3.0]);
    a[23] = 2.0;
    a[24] = 1.0;
    let (code, out) = call(0, &a);
    assert_eq!(code, 0);
    assert_eq!(&out[..3], &[1.0, 2.0, 3.0]);
}

#[test]
fn ffi_no_partial_output_and_capabilities() {
    assert_eq!(narwhal_pure_core_pickconstraint_v1_capability(), 1);
    assert_eq!(
        narwhal_pure_core_pickconstraint_event_v1_capability() as usize,
        std::mem::size_of::<PickEventV1>()
    );

    let mut a = [0.0_f64; 32];
    let mut out = [12345.0_f64; 4];
    let bad_calls = [
        (99_u32, a.as_ptr(), 32_usize, out.as_mut_ptr(), 4_usize),
        (0, std::ptr::null(), 32, out.as_mut_ptr(), 4),
        (0, a.as_ptr(), 31, out.as_mut_ptr(), 4),
        (0, a.as_ptr(), 32, out.as_mut_ptr(), 3),
        (0, a.as_ptr(), 32, std::ptr::null_mut(), 4),
    ];
    for (op, inp, ilen, outp, olen) in bad_calls {
        assert!(unsafe { narwhal_pure_core_pickconstraint_v1(op, inp, ilen, outp, olen) } < 0);
        assert_eq!(out, [12345.0; 4]);
    }
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        a[3] = value;
        assert!(
            unsafe { narwhal_pure_core_pickconstraint_v1(0, a.as_ptr(), 32, out.as_mut_ptr(), 4) }
                < 0
        );
        assert_eq!(out, [12345.0; 4]);
    }
    a[3] = 0.0;
    assert_eq!(
        unsafe { narwhal_pure_core_pickconstraint_v1(2, a.as_ptr(), 32, out.as_mut_ptr(), 4) },
        1
    );
    assert_eq!(out, [12345.0; 4]);
    a[24] = 5.0;
    assert!(
        unsafe { narwhal_pure_core_pickconstraint_v1(0, a.as_ptr(), 32, out.as_mut_ptr(), 4) } < 0
    );
    assert_eq!(out, [12345.0; 4]);
    a[24] = 1.0;
    a[23] = 1e308;
    a[28] = 1.0;
    a[18] = 1e308;
    assert!(
        unsafe { narwhal_pure_core_pickconstraint_v1(1, a.as_ptr(), 32, out.as_mut_ptr(), 4) } < 0
    );
    assert_eq!(out, [12345.0; 4]);
}

#[test]
fn ffi_alias_alignment_and_event_packet() {
    let mut a = [0.0_f64; 32];
    for (i, slot) in a.iter_mut().enumerate() {
        *slot = i as f64;
    }
    let before = a;
    let mut out = [12345.0_f64; 4];

    assert_eq!(
        unsafe { narwhal_pure_core_pickconstraint_v1(0, a.as_ptr(), 32, a.as_mut_ptr(), 4) },
        -1
    );
    assert_eq!(a, before);

    let overlap = unsafe { a.as_mut_ptr().add(3) };
    assert_eq!(
        unsafe { narwhal_pure_core_pickconstraint_v1(0, a.as_ptr(), 32, overlap, 4) },
        -1
    );
    assert_eq!(a, before);

    let mut raw = [0_u8; 264];
    let misaligned_const = unsafe { raw.as_ptr().add(1) as *const f64 };
    let misaligned_mut = unsafe { raw.as_mut_ptr().add(1) as *mut f64 };
    assert_eq!(
        unsafe {
            narwhal_pure_core_pickconstraint_v1(0, misaligned_const, 32, out.as_mut_ptr(), 4)
        },
        -1
    );
    assert_eq!(
        unsafe { narwhal_pure_core_pickconstraint_v1(0, a.as_ptr(), 32, misaligned_mut, 4) },
        -1
    );

    let overflow = (usize::MAX - 7) as *const f64;
    assert_eq!(
        unsafe { narwhal_pure_core_pickconstraint_v1(0, overflow, 32, out.as_mut_ptr(), 4) },
        -1
    );
    assert_eq!(out, [12345.0; 4]);

    let mut event = PickEventV1 {
        byte_size: 0,
        operation: 0,
        input: [0.0; 32],
        output: [12345.0; 4],
    };
    assert_eq!(
        unsafe { narwhal_pure_core_pickconstraint_event_v1(std::ptr::null_mut()) },
        -1
    );
    assert_eq!(
        unsafe { narwhal_pure_core_pickconstraint_event_v1(&mut event) },
        -1
    );
    event.byte_size = std::mem::size_of::<PickEventV1>() as u32;
    event.operation = 99;
    assert_eq!(
        unsafe { narwhal_pure_core_pickconstraint_event_v1(&mut event) },
        -1
    );
    event.operation = 2;
    assert_eq!(
        unsafe { narwhal_pure_core_pickconstraint_event_v1(&mut event) },
        1
    );
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        event.input[3] = value;
        assert_eq!(
            unsafe { narwhal_pure_core_pickconstraint_event_v1(&mut event) },
            -2
        );
        assert_eq!(event.output, [12345.0; 4]);
    }
    event.input[3] = 1.0;
    assert_eq!(
        unsafe { narwhal_pure_core_pickconstraint_event_v1(&mut event) },
        0
    );
    assert_eq!(event.output, [1.0, 0.0, 0.0, 0.0]);

    let misaligned_event = unsafe { raw.as_mut_ptr().add(1) as *mut PickEventV1 };
    assert_eq!(
        unsafe { narwhal_pure_core_pickconstraint_event_v1(misaligned_event) },
        -1
    );
}
