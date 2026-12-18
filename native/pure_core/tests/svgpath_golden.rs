//! Lossless answers captured from the original independent Python oracle.
//! No parser, arc algorithm, native-generated answers, or extra dependencies.
mod portable;

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::svgpath::{
    narwhal_pure_core_svgpath_owned as owned, narwhal_pure_core_svgpath_owned_version, PathError,
};
use std::ptr::null_mut;

const GOLDEN: &str = include_str!("fixtures/svgpath_golden.txt");

// Captured from the original CPython implementation on actual Windows MSVC.
// Data admission also runs on Linux; only the qualified target selects the rows.
fn windows_capture_fingerprint(text: &str) -> u64 {
    text.lines()
        .flat_map(|line| line.bytes().chain(std::iter::once(b'\n')))
        .fold(0xcbf29ce484222325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        })
}
fn platform_golden_rows() -> Vec<&'static str> {
    let linux = GOLDEN;
    let windows = include_str!("fixtures/svgpath_windows_msvc.txt");
    let provenance = include_str!("fixtures/windows_msvc_provenance.txt");
    assert_eq!(windows_capture_fingerprint(provenance), 0x6a2078aadd664451);
    assert_eq!(windows_capture_fingerprint(linux), 0xc5a59725cbc18140);
    assert_eq!(windows_capture_fingerprint(windows), 0x061091739e1e1eb8);
    let originals: std::collections::BTreeMap<_, _> = linux
        .lines()
        .map(|row| (row.split('|').next().unwrap(), row))
        .collect();
    assert_eq!(originals.len(), 3124);
    assert_eq!(
        originals.len(),
        linux.lines().count(),
        "duplicate original ID"
    );
    let mut overrides = std::collections::BTreeMap::new();
    for row in windows.lines() {
        let id = row.split('|').next().unwrap();
        let original = originals
            .get(id)
            .expect("Windows ID absent from original corpus");
        let old: Vec<_> = original.split('|').collect();
        let new: Vec<_> = row.split('|').collect();
        assert_eq!(old.len(), new.len(), "Windows framing {id}");
        for column in 0..old.len() {
            if ![6].contains(&column) {
                assert_eq!(
                    old[column], new[column],
                    "Windows input/metadata {id} column {column}"
                );
            }
        }
        assert_ne!(*original, row, "vacuous Windows override {id}");
        assert!(
            overrides.insert(id, row).is_none(),
            "duplicate Windows ID {id}"
        );
    }
    assert_eq!(overrides.len(), 356);
    // The original captures above stay as recorded; every platform now checks
    // the one portable answer (the Linux capture plus portable-math overrides).
    //
    // Segment-count noise, kept deliberately. For an arc whose radii only just
    // fit the chord (a half turn), the centre offset is sqrt(num/den) with num a
    // rounding residue near zero, so the sweep lands about 2e-8 rad either side
    // of pi. Past pi, the arc gains a third ~2e-8 rad segment; 242 original
    // answers carry it. Rows 90, 340 and 630 differ only because the C
    // library's last bit of cos/sin(rotation) flipped the residue's sign. With
    // `detmath` the residue, and so the count, is identical on every platform.
    // A slack rule would remove the dependence but rewrite those 242 recorded
    // answers, so it is not applied.
    let selected = portable::apply(linux, include_str!("fixtures/svgpath_golden.portable"), '|');
    assert_eq!(selected.len(), 3124);
    assert!(
        selected
            .iter()
            .map(|row| row.split('|').next().unwrap())
            .eq(linux.lines().map(|row| row.split('|').next().unwrap())),
        "selected row set/order changed"
    );
    selected
}

fn nums(s: &str) -> Vec<usize> {
    s.split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap())
        .collect()
}
fn hex(s: &str) -> Vec<u64> {
    s.split(',')
        .filter(|s| !s.is_empty())
        .map(|s| u64::from_str_radix(s, 16).unwrap())
        .collect()
}
fn fields(e: &PathError) -> [u64; 7] {
    [
        e.kind as u64,
        e.command as u64,
        e.expected as u64,
        e.actual as u64,
        e.start as u64,
        e.end as u64,
        e.value.to_bits(),
    ]
}
unsafe fn call(
    text: &[u32],
    p: &mut [f64],
    o: &mut [usize],
    f: &mut [u8],
    counts: &mut [usize; 2],
    error: &mut PathError,
) -> i32 {
    unsafe {
        owned(
            text.as_ptr(),
            text.len(),
            p.as_mut_ptr(),
            p.len(),
            o.as_mut_ptr(),
            o.len(),
            f.as_mut_ptr(),
            f.len(),
            counts.as_mut_ptr(),
            error,
        )
    }
}

#[test]
fn original_python_all_cases_bits_errors_and_capacity() {
    assert_eq!(narwhal_pure_core_svgpath_owned_version(), 14);
    let mut groups = std::collections::BTreeMap::new();
    for line in platform_golden_rows() {
        let row: Vec<_> = line.split('|').collect();
        assert_eq!(row.len(), 7);
        *groups.entry(row[1]).or_insert(0usize) += 1;
        let text: Vec<u32> = hex(row[2]).into_iter().map(|v| v as u32).collect();
        let mut counts = [usize::MAX; 2];
        let mut error = PathError {
            kind: 99,
            ..PathError::default()
        };
        let status = unsafe { call(&text, &mut [], &mut [], &mut [], &mut counts, &mut error) };
        if row[3] == "ERR" {
            assert_eq!(row[4], "ValueError", "{}", row[0]);
            let v: Vec<_> = row[6].split(',').collect();
            let expected = [
                v[0].parse().unwrap(),
                v[1].parse().unwrap(),
                v[2].parse().unwrap(),
                v[3].parse().unwrap(),
                v[4].parse().unwrap(),
                v[5].parse().unwrap(),
                u64::from_str_radix(v[6], 16).unwrap(),
            ];
            assert_eq!(status, 2, "case {}", row[0]);
            assert_eq!(counts, [0, 0], "case {}", row[0]);
            assert_eq!(fields(&error), expected, "case {}", row[0]);
            // Typed errors are independent of supplied output capacity and never write geometry.
            let (mut p, mut o, mut f) = ([123.0; 8], [123; 1], [123; 1]);
            assert_eq!(
                unsafe { call(&text, &mut p, &mut o, &mut f, &mut counts, &mut error) },
                2
            );
            assert_eq!(fields(&error), expected);
            assert_eq!(counts, [0, 0]);
            assert_eq!(p, [123.0; 8]);
            assert_eq!(o, [123]);
            assert_eq!(f, [123]);
            continue;
        }
        assert_eq!(row[3], "OK");
        let offsets = nums(row[4]);
        let flags: Vec<u8> = nums(row[5]).into_iter().map(|v| v as u8).collect();
        let expected = hex(row[6]);
        let sizes = [expected.len(), offsets.len()];
        assert_eq!(counts, sizes, "case {}", row[0]);
        assert_eq!(
            status,
            if sizes == [0, 0] { 0 } else { 1 },
            "case {}",
            row[0]
        );
        assert_eq!(fields(&error), [0; 7]);
        let mut points = vec![123.0; sizes[0]];
        let mut out = vec![123; sizes[1]];
        let mut closed = vec![123; sizes[1]];
        // Each independently insufficient buffer must leave ALL three buffers untouched.
        for which in 0..3 {
            if (which == 0 && points.is_empty()) || (which != 0 && out.is_empty()) {
                continue;
            }
            let pc = points.len() - usize::from(which == 0);
            let oc = out.len() - usize::from(which == 1);
            let fc = closed.len() - usize::from(which == 2);
            assert_eq!(
                unsafe {
                    call(
                        &text,
                        &mut points[..pc],
                        &mut out[..oc],
                        &mut closed[..fc],
                        &mut counts,
                        &mut error,
                    )
                },
                1,
                "case {}",
                row[0]
            );
            assert_eq!(counts, sizes);
            assert_eq!(fields(&error), [0; 7]);
            assert!(points.iter().all(|v| *v == 123.0));
            assert!(out.iter().all(|v| *v == 123));
            assert!(closed.iter().all(|v| *v == 123));
        }
        assert_eq!(
            unsafe {
                call(
                    &text,
                    &mut points,
                    &mut out,
                    &mut closed,
                    &mut counts,
                    &mut error,
                )
            },
            0,
            "case {}",
            row[0]
        );
        assert_eq!(counts, sizes);
        assert_eq!(fields(&error), [0; 7]);
        assert_eq!(
            points.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected,
            "case {}",
            row[0]
        );
        assert_eq!(out, offsets, "case {}", row[0]);
        assert_eq!(closed, flags, "case {}", row[0]);
    }
    assert_eq!(groups.values().sum::<usize>(), 3124);
    assert_eq!(groups["test_generated_arcs_exact_bits"], 2000);
    assert_eq!(groups["test_generated_cubics_exact_bits"], 1000);
    assert_eq!(groups["test_generated_errors"], 62);
    assert_eq!(groups["test_standard"], 32);
    assert_eq!(groups["test_finite_extremes"], 4);
    assert_eq!(groups["valid"], 13);
    assert_eq!(groups["anchor"], 13);
}

fn parsed(text: &str) -> (Vec<f64>, Vec<usize>, Vec<u8>) {
    let text: Vec<u32> = text.chars().map(u32::from).collect();
    let mut counts = [0; 2];
    let mut error = PathError::default();
    let status = unsafe { call(&text, &mut [], &mut [], &mut [], &mut counts, &mut error) };
    assert!(status == 0 || status == 1);
    let (mut p, mut o, mut f) = (vec![0.0; counts[0]], vec![0; counts[1]], vec![0; counts[1]]);
    assert_eq!(
        unsafe { call(&text, &mut p, &mut o, &mut f, &mut counts, &mut error) },
        0
    );
    (p, o, f)
}

#[test]
fn transferred_structure_and_off_origin_circle_assertions() {
    let (p, o, f) = parsed("M 0 0 10 0 10 10");
    assert_eq!(o, [0]);
    assert_eq!(f, [0]);
    assert_eq!(p.len(), 16);
    assert_eq!(&p[..2], &[0.0, 0.0]);
    assert_eq!(&p[6..8], &[10.0, 0.0]);
    assert!((p[2] - 10.0 / 3.0).abs() < 1e-12);
    assert!((p[4] - 20.0 / 3.0).abs() < 1e-12);
    let (p, _, f) = parsed("M 0 0 L 10 0 L 10 10 Z");
    assert_eq!(f, [1]);
    assert_eq!(p.len(), 24);
    assert_eq!(&p[16..18], &[10.0, 10.0]);
    assert_eq!(&p[22..24], &[0.0, 0.0]);
    let (p, _, _) = parsed("M 1 0 A 1 1 0 0 1 0 1");
    assert_eq!(p.len(), 8);
    let cubic = |axis: usize, t: f64| {
        let u = 1.0 - t;
        u * u * u * p[axis]
            + 3.0 * u * u * t * p[axis + 2]
            + 3.0 * u * t * t * p[axis + 4]
            + t * t * t * p[axis + 6]
    };
    for t in [0.25, 0.5, 0.75] {
        let (x, y) = (cubic(0, t), cubic(1, t));
        assert!((x.dhypot(y) - 1.0).abs() <= 3e-4);
        assert!(x > 0.3 && x < 1.0 && y > 0.3 && y < 1.0);
    }
    assert!(cubic(0, 0.5) > 0.5 && cubic(1, 0.5) > 0.5);
}

fn eval_cubic(seg: &[f64], t: f64) -> (f64, f64) {
    let u = 1.0 - t;
    let x = u * u * u * seg[0]
        + 3.0 * u * u * t * seg[2]
        + 3.0 * u * t * t * seg[4]
        + t * t * t * seg[6];
    let y = u * u * u * seg[1]
        + 3.0 * u * u * t * seg[3]
        + 3.0 * u * t * t * seg[5]
        + t * t * t * seg[7];
    (x, y)
}

fn assert_near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a:?} != {b:?} (tol {tol})");
}

#[test]
fn svgpath_command_semantics_and_geometry() {
    // M 0 0 10 0 10 10 -> M then two implicit L segments
    let (p, o, f) = parsed("M 0 0 10 0 10 10");
    assert_eq!(o, [0]);
    assert_eq!(f, [0]);
    assert_eq!(p.len(), 16);
    assert_near(p[0], 0.0, 1e-9);
    assert_near(p[1], 0.0, 1e-9);
    assert_near(p[2], 10.0 / 3.0, 1e-9);
    assert_near(p[4], 20.0 / 3.0, 1e-9);
    assert_near(p[6], 10.0, 1e-9);
    assert_near(p[7], 0.0, 1e-9);
    assert_near(p[8], 10.0, 1e-9);
    assert_near(p[9], 0.0, 1e-9);
    assert_near(p[14], 10.0, 1e-9);
    assert_near(p[15], 10.0, 1e-9);

    // H and V: horizontal / vertical lines as cubics
    let (p, o, _) = parsed("M 0 0 H 5 V 10");
    assert_eq!(o, [0]);
    assert_eq!(p.len(), 16);
    assert_near(p[0], 0.0, 1e-9);
    assert_near(p[1], 0.0, 1e-9);
    assert_near(p[6], 5.0, 1e-9);
    assert_near(p[7], 0.0, 1e-9);
    assert_near(p[8], 5.0, 1e-9);
    assert_near(p[9], 0.0, 1e-9);
    assert_near(p[14], 5.0, 1e-9);
    assert_near(p[15], 10.0, 1e-9);

    // C: cubic stored directly
    let (p, _, _) = parsed("M 0 0 C 1 2 3 4 5 6");
    assert_eq!(p, [0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);

    // Q elevates EXACTLY to a cubic: P0 + 2/3(Q - P0), P2 + 2/3(Q - P2)
    let (p, _, _) = parsed("M 0 0 Q 2 2 4 0");
    assert_eq!(&p[..2], &[0.0, 0.0]);
    assert_near(p[2], (2.0 / 3.0) * 2.0, 1e-9);
    assert_near(p[3], (2.0 / 3.0) * 2.0, 1e-9);
    assert_near(p[4], 4.0 + (2.0 / 3.0) * (2.0 - 4.0), 1e-9);
    assert_near(p[5], (2.0 / 3.0) * 2.0, 1e-9);
    assert_eq!(&p[6..8], &[4.0, 0.0]);

    // S reflects the previous C's second control point
    let (p, _, _) = parsed("M 0 0 C 1 2 3 4 5 6 S 7 8 9 10");
    assert_eq!(p.len(), 16);
    assert_near(p[8], 5.0, 1e-9);
    assert_near(p[9], 6.0, 1e-9);
    assert_near(p[10], 7.0, 1e-9);
    assert_near(p[11], 8.0, 1e-9);
    assert_near(p[12], 7.0, 1e-9);
    assert_near(p[13], 8.0, 1e-9);
    assert_near(p[14], 9.0, 1e-9);
    assert_near(p[15], 10.0, 1e-9);

    // S after a non-curve uses the current point as c1
    let (p, _, _) = parsed("M 0 0 L 2 0 S 3 1 4 0");
    assert_eq!(p.len(), 16);
    assert_near(p[8], 2.0, 1e-9);
    assert_near(p[9], 0.0, 1e-9);
    assert_near(p[10], 2.0, 1e-9);
    assert_near(p[11], 0.0, 1e-9);
    assert_near(p[12], 3.0, 1e-9);
    assert_near(p[13], 1.0, 1e-9);
    assert_near(p[14], 4.0, 1e-9);
    assert_near(p[15], 0.0, 1e-9);

    // T reflects the previous Q's control point
    let (p, _, _) = parsed("M 0 0 Q 2 2 4 0 T 8 0");
    assert_eq!(p.len(), 16);
    assert_near(p[8], 4.0, 1e-9);
    assert_near(p[9], 0.0, 1e-9);
    assert_near(p[10], 4.0 + (2.0 / 3.0) * (6.0 - 4.0), 1e-9);
    assert_near(p[11], (2.0 / 3.0) * -2.0, 1e-9);
    assert_near(p[12], 8.0 + (2.0 / 3.0) * (6.0 - 8.0), 1e-9);
    assert_near(p[13], (2.0 / 3.0) * -2.0, 1e-9);
    assert_near(p[14], 8.0, 1e-9);
    assert_near(p[15], 0.0, 1e-9);

    // T after a non-curve uses the current point as control
    let (p, _, _) = parsed("M 0 0 L 2 0 T 4 0");
    assert_eq!(p.len(), 16);
    assert_near(p[8], 2.0, 1e-9);
    assert_near(p[9], 0.0, 1e-9);
    assert_near(p[10], 2.0, 1e-9);
    assert_near(p[11], 0.0, 1e-9);
    assert_near(p[12], 8.0 / 3.0, 1e-9);
    assert_near(p[13], 0.0, 1e-9);
    assert_near(p[14], 4.0, 1e-9);
    assert_near(p[15], 0.0, 1e-9);
}

#[test]
fn svgpath_relative_and_multi_subpath_geometry() {
    // Relative vs absolute: L, H, V, C, Q give the same geometry
    let (abs_p, abs_o, abs_f) = parsed("M 0 0 L 10 0 H 20 V 10 C 30 20 40 30 50 40 Q 60 50 70 60");
    let (rel_p, rel_o, rel_f) = parsed("m 0 0 l 10 0 h 10 v 10 c 10 10 20 20 30 30 q 10 10 20 20");
    assert_eq!(abs_o, [0]);
    assert_eq!(rel_o, [0]);
    assert_eq!(abs_f, rel_f);
    assert_eq!(abs_p.len(), rel_p.len());
    for (a, b) in abs_p.iter().zip(rel_p.iter()) {
        assert_near(*a, *b, 1e-9);
    }

    // Relative M offsets from current point; extra pair is implicit relative L
    let (p, o, _) = parsed("M 0 0 L 1 0 m 10 10 5 5");
    assert_eq!(o, [0, 1]);
    assert_eq!(p.len(), 16);
    assert_eq!(&p[0..2], &[0.0, 0.0]);
    assert_eq!(&p[6..8], &[1.0, 0.0]);
    assert_eq!(&p[8..10], &[11.0, 10.0]);
    assert_eq!(&p[14..16], &[16.0, 15.0]);
}

#[test]
fn svgpath_arc_geometry_and_flags() {
    // Full circle from two A commands stays within 3e-4 r at 50 samples per segment
    let r = 10.0_f64;
    let (p, o, _) = parsed("M 10 0 A 10 10 0 1 1 -10 0 A 10 10 0 1 1 10 0");
    assert_eq!(o, [0]);
    assert_eq!(p.len(), 32, "expected 4 arc beziers");
    let mut worst = 0.0_f64;
    for seg in p.chunks_exact(8) {
        for k in 0..=50 {
            let (x, y) = eval_cubic(seg, f64::from(k) / 50.0);
            worst = worst.max((x.dhypot(y) - r).abs());
        }
    }
    assert!(worst <= 3e-4 * r, "max radial deviation {worst}");

    // A large/sweep flags pick the correct arc
    let (up, _, _) = parsed("M 1 0 A 1 1 0 0 1 -1 0");
    let (low, _, _) = parsed("M 1 0 A 1 1 0 0 0 -1 0");
    assert_near(up[6], 0.0, 1e-9);
    assert_near(up[7], 1.0, 1e-9);
    assert_near(low[6], 0.0, 1e-9);
    assert_near(low[7], -1.0, 1e-9);
    assert!((up[6].dhypot(up[7]) - 1.0).abs() <= 3e-4);
    assert!((low[6].dhypot(low[7]) - 1.0).abs() <= 3e-4);

    // Off-origin quarter circle sweep=0 is the opposite quarter (off unit circle)
    let (other, _, _) = parsed("M 1 0 A 1 1 0 0 0 0 1");
    let (ox, oy) = eval_cubic(&other[0..8], 0.5);
    assert!((ox.dhypot(oy) - 1.0).abs() > 0.1);

    // Zero-radius arc degenerates to a line with control points at 1/3 and 2/3
    let (p, _, _) = parsed("M 0 0 A 0 0 0 0 0 4 3");
    assert_eq!(&p[0..2], &[0.0, 0.0]);
    assert_near(p[2], 4.0 / 3.0, 1e-9);
    assert_near(p[3], 3.0 / 3.0, 1e-9);
    assert_near(p[4], 8.0 / 3.0, 1e-9);
    assert_near(p[5], 6.0 / 3.0, 1e-9);
    assert_eq!(&p[6..8], &[4.0, 3.0]);
}

#[test]
fn svgpath_number_formats_and_closure() {
    // Number formats: -1.5e-3, .5.5.5, 1e5, commas optional
    let (p, _, _) = parsed("M -1.5e-3 .5.5.5 L 1e5 2.5");
    assert_eq!(p.len(), 16);
    assert_near(p[0], -0.0015, 1e-9);
    assert_near(p[1], 0.5, 1e-9);
    assert_near(p[6], 0.5, 1e-9);
    assert_near(p[7], 0.5, 1e-9);
    assert_near(p[14], 100000.0, 1e-9);
    assert_near(p[15], 2.5, 1e-9);

    // Comma and space are interchangeable separators
    let (a, _, _) = parsed("M 0 0 L 10 0");
    let (b, _, _) = parsed("M0,0L10,0");
    let (c, _, _) = parsed("M 0,0 L 10,0");
    for other in [&b, &c] {
        assert_eq!(a.len(), other.len());
        assert_near(a[6], other[6], 1e-9);
        assert_near(a[7], other[7], 1e-9);
    }

    // Path ending at its start without Z is NOT closed
    let (p, _, f) = parsed("M 0 0 L 10 0 L 10 10 L 0 0");
    assert_eq!(f, [0]);
    assert_eq!(p.len(), 24);

    // New M after Z starts a fresh subpath
    let (p, o, f) = parsed("M 0 0 L 10 0 Z M 20 0 L 30 0");
    assert_eq!(o.len(), 2);
    assert_eq!(f, [1, 0]);
    let second_start = o[1] * 8;
    assert_eq!(&p[second_start..second_start + 2], &[20.0, 0.0]);
}

#[test]
fn svgpath_error_and_safety_refusals() {
    // Under-parametrized L before moveto reports command L (kind 2)
    let text: Vec<u32> = "L 10".chars().map(u32::from).collect();
    let mut counts = [usize::MAX; 2];
    let mut err = PathError::default();
    assert_eq!(
        unsafe { call(&text, &mut [], &mut [], &mut [], &mut counts, &mut err) },
        2
    );
    assert_eq!(counts, [0, 0]);
    assert_eq!(err.kind, 2);
    assert_eq!(err.command, u32::from(b'L'));

    // Under-parametrized L after moveto reports arity error (kind 3)
    let text: Vec<u32> = "M 0 0 L 10".chars().map(u32::from).collect();
    let mut err = PathError::default();
    assert_eq!(
        unsafe { call(&text, &mut [], &mut [], &mut [], &mut counts, &mut err) },
        2
    );
    assert_eq!(counts, [0, 0]);
    assert_eq!(err.kind, 3);
    assert_eq!(err.command, u32::from(b'L'));
    assert_eq!(err.expected, 2);
    assert_eq!(err.actual, 1);

    // Safety bounds refusals (OURS): non-finite/overflow and > 1 MiB input (kind 5)
    for case in [
        "M1e999 0",
        "M0 0L1e308 0L-1e308 0",
        "M0 0A1e308 1e308 1e308 1 1 2 3",
    ] {
        let text: Vec<u32> = case.chars().map(u32::from).collect();
        let mut err = PathError::default();
        assert_eq!(
            unsafe { call(&text, &mut [], &mut [], &mut [], &mut counts, &mut err) },
            2,
            "case {case}"
        );
        assert_eq!(counts, [0, 0]);
        assert_eq!(err.kind, 5, "case {case}");
    }
    let huge = vec![u32::from(b'M'); (1 << 20) + 1];
    let mut err = PathError::default();
    assert_eq!(
        unsafe { call(&huge, &mut [], &mut [], &mut [], &mut counts, &mut err) },
        -2
    );
    assert_eq!(counts, [0, 0]);
    assert_eq!(err.kind, 0);
}

#[test]
fn abi_invalid_pointers_and_budget() {
    let text: Vec<u32> = "M0 0L2 3Z".chars().map(u32::from).collect();
    let mut counts = [0; 2];
    let mut error = PathError::default();
    let invoke = |t, n, p, pc, oc, fc, report, e| unsafe {
        owned(t, n, p, pc, null_mut(), oc, null_mut(), fc, report, e)
    };
    assert_eq!(
        invoke(
            std::ptr::null(),
            1,
            null_mut(),
            0,
            0,
            0,
            counts.as_mut_ptr(),
            &mut error
        ),
        -1
    );
    let bad = unsafe { text.as_ptr().cast::<u8>().add(1).cast::<u32>() };
    assert_eq!(
        invoke(bad, 1, null_mut(), 0, 0, 0, counts.as_mut_ptr(), &mut error),
        -1
    );
    assert_eq!(
        invoke(
            text.as_ptr(),
            text.len(),
            null_mut(),
            64 * (1 << 20) + 1,
            0,
            0,
            counts.as_mut_ptr(),
            &mut error
        ),
        -2
    );
    assert_eq!(
        invoke(
            text.as_ptr(),
            text.len(),
            null_mut(),
            (64 << 20) / 8,
            1,
            1,
            counts.as_mut_ptr(),
            &mut error
        ),
        -2
    );
    assert_eq!(
        invoke(
            text.as_ptr(),
            text.len(),
            text.as_ptr() as *mut f64,
            1,
            0,
            0,
            counts.as_mut_ptr(),
            &mut error
        ),
        -2
    );
    assert_eq!(
        invoke(
            text.as_ptr(),
            text.len(),
            null_mut(),
            0,
            0,
            0,
            null_mut(),
            &mut error
        ),
        -1
    );
}

#[test]
fn retired_python_host_smoke_values_at_the_abi() {
    // The exact live values the deleted spike/test_native_svgpath.py asserted through the
    // deleted narwhal3d/svgpath.py wrapper, pinned here at the C ABI instead.
    let (p, o, f) = parsed("M 0 0 L 10 0 Z");
    assert_eq!((o, f, p.len()), (vec![0], vec![1], 16));
    let error = |case: &str| {
        let text: Vec<u32> = case.chars().map(u32::from).collect();
        let mut counts = [usize::MAX; 2];
        let mut err = PathError::default();
        let status = unsafe { call(&text, &mut [], &mut [], &mut [], &mut counts, &mut err) };
        assert_eq!((status, counts), (2, [0, 0]), "{case}");
        err
    };
    let e = error("1");
    assert_eq!((e.kind, e.value), (1, 1.0));
    let e = error("M 0 0 5 L 1 2");
    assert_eq!(
        (e.kind, e.command, e.expected, e.actual),
        (3, u32::from(b'M'), 2, 1)
    );
    let e = error("+");
    assert_eq!((e.kind, e.start, e.end), (4, 0, 1));
    let e = error("M0 0L\u{b2} 1");
    assert_eq!((e.kind, e.start, e.end), (4, 5, 6));
}
