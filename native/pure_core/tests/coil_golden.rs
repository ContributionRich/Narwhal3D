//! Independent frozen CPython 3.13 original answers; exact IEEE754, not geometric tolerance.
mod portable;

use narwhal_pure_core::coil::{
    coil_curve, narwhal_pure_core_coil_plan, narwhal_pure_core_coil_preview,
};
use narwhal_pure_core::detmath::DetMath;

// Actual original CPython/MSVC capture; admission runs on every platform.
fn capture_fingerprint(text: &str) -> u64 {
    text.lines()
        .flat_map(|line| line.bytes().chain(std::iter::once(b'\n')))
        .fold(0xcbf29ce484222325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        })
}
fn platform_coil_rows() -> Vec<&'static str> {
    fn rows(text: &'static str) -> impl Iterator<Item = &'static str> {
        text.lines()
            .filter(|row| !row.is_empty() && !row.starts_with('#'))
    }
    let linux = include_str!("fixtures/coil_numeric.txt");
    let windows = include_str!("fixtures/coil_windows_msvc.txt");
    let provenance = include_str!("fixtures/coil_windows_msvc_provenance.txt");
    assert_eq!(capture_fingerprint(linux), 0xcc0dc814d56a2008);
    assert_eq!(capture_fingerprint(windows), 0xf3b1dcbe64702ec4);
    assert_eq!(capture_fingerprint(provenance), 0xa1a1336474f739b1);
    let originals: std::collections::BTreeMap<_, _> = rows(linux)
        .map(|row| (row.split('|').next().unwrap(), row))
        .collect();
    assert_eq!(originals.len(), 33);
    assert_eq!(
        originals.len(),
        rows(linux).count(),
        "duplicate original coil ID"
    );
    let mut overrides = std::collections::BTreeMap::new();
    for row in rows(windows) {
        let id = row.split('|').next().unwrap();
        let original = originals.get(id).expect("unknown Windows coil ID");
        let old: Vec<_> = original.split('|').collect();
        let new: Vec<_> = row.split('|').collect();
        assert_eq!(old.len(), new.len());
        for column in 0..old.len() {
            if ![3, 6].contains(&column) {
                assert_eq!(
                    old[column], new[column],
                    "coil input/status/structure {id} column {column}"
                );
            }
        }
        assert_ne!(*original, row, "vacuous Windows coil override {id}");
        assert!(
            overrides.insert(id, row).is_none(),
            "duplicate Windows coil ID {id}"
        );
    }
    assert_eq!(overrides.len(), 19);
    // The original captures above stay as recorded; every platform now checks
    // the one portable answer (the Linux capture plus portable-math overrides).
    let selected: Vec<_> =
        portable::apply(linux, include_str!("fixtures/coil_numeric.portable"), '|')
            .into_iter()
            .filter(|row| !row.is_empty() && !row.starts_with('#'))
            .collect();
    assert_eq!(selected.len(), 33);
    assert!(selected
        .iter()
        .map(|row| row.split('|').next().unwrap())
        .eq(rows(linux).map(|row| row.split('|').next().unwrap())));
    selected
}

fn values(s: &str) -> Vec<f64> {
    s.split(',')
        .map(|v| f64::from_bits(u64::from_str_radix(v, 16).unwrap()))
        .collect()
}
#[test]
fn original_coil_answers_are_bit_exact() {
    for line in platform_coil_rows() {
        let f: Vec<_> = line.split('|').collect();
        let a = values(f[1]);
        let mut poles = vec![0.; 60000];
        let mut knots = vec![0.; 20002];
        let (mut np, mut nk, mut ns, mut dev) = (0, 0, 0, 0.);
        let code = unsafe {
            narwhal_pure_core_coil_plan(
                a.as_ptr(),
                a[3..].as_ptr(),
                a[6..].as_ptr(),
                a[9],
                a[10],
                a[11],
                a[12] as u8,
                a[13],
                a[14] as u8,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut np,
                &mut nk,
                &mut ns,
                &mut dev,
            )
        };
        if f[2] == "error" {
            assert_eq!(
                code,
                if f[3] == "requested coil tolerance was not achieved" {
                    -4
                } else {
                    -2
                },
                "{}",
                f[0]
            );
            assert_eq!((np, nk, ns, dev), (0, 0, 0, 0.));
            continue;
        }
        assert_eq!(code, 0, "{}", f[0]);
        for (label, actual, expected) in [
            ("poles", &poles[..np as usize], values(f[3])),
            ("knots", &knots[..nk as usize], values(f[4])),
        ] {
            assert_eq!(actual.len(), expected.len(), "{} {label}", f[0]);
            for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
                assert_eq!(a.to_bits(), b.to_bits(), "{} {label}[{i}]", f[0]);
            }
        }
        assert_eq!(ns, f[5].parse::<u64>().unwrap(), "{} spans", f[0]);
        assert_eq!(
            dev.to_bits(),
            values(f[6])[0].to_bits(),
            "{} deviation",
            f[0]
        );
    }
}

#[test]
fn coil_preview_analytic_helix_spiral_reverse_and_abi_refusals() {
    // 20-turn helix from spike/test_native_coil_preview.py: 481 points along (0,0,0)->(0,0,20),
    // radial (3,0,0), r0 = r1 = 3.0.
    let start = [0.0, 0.0, 0.0];
    let end = [0.0, 0.0, 20.0];
    let radial = [3.0, 0.0, 0.0];
    let count = 481usize;
    let mut out = vec![-9.0; count * 3];
    let mut written = 0u64;
    let status = unsafe {
        narwhal_pure_core_coil_preview(
            start.as_ptr(),
            end.as_ptr(),
            radial.as_ptr(),
            3.0,
            3.0,
            20.0,
            0,
            0,
            count,
            out.as_mut_ptr(),
            out.len(),
            &mut written,
        )
    };
    assert_eq!(status, 0);
    assert_eq!(written as usize, count * 3);
    let mut max_err = 0.0f64;
    for i in 0..count {
        let u = (i as f64) / ((count - 1) as f64);
        let theta = std::f64::consts::TAU * 20.0 * u;
        let want = [3.0 * theta.dcos(), 3.0 * theta.dsin(), 20.0 * u];
        for k in 0..3 {
            max_err = max_err.max((out[3 * i + k] - want[k]).abs());
        }
    }
    assert!(max_err < 1e-12, "helix preview max_err = {max_err}");

    // ReverseTwist winding witness from spike/test_native_coil_preview.py:
    // reverse=1 moves point 1 to y < 0; reverse=0 moves point 1 to y > 0.
    let end5 = [0.0, 0.0, 5.0];
    let rad1 = [1.0, 0.0, 0.0];
    let mut rev_out = vec![-9.0; 17 * 3];
    let mut fwd_out = vec![-9.0; 17 * 3];
    assert_eq!(
        unsafe {
            narwhal_pure_core_coil_preview(
                start.as_ptr(),
                end5.as_ptr(),
                rad1.as_ptr(),
                2.0,
                2.0,
                1.0,
                1,
                0,
                17,
                rev_out.as_mut_ptr(),
                rev_out.len(),
                &mut written,
            )
        },
        0
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_coil_preview(
                start.as_ptr(),
                end5.as_ptr(),
                rad1.as_ptr(),
                2.0,
                2.0,
                1.0,
                0,
                0,
                17,
                fwd_out.as_mut_ptr(),
                fwd_out.len(),
                &mut written,
            )
        },
        0
    );
    assert!(rev_out[4] < 0.0, "reverse twist y1 = {}", rev_out[4]);
    assert!(fwd_out[4] > 0.0, "forward twist y1 = {}", fwd_out[4]);

    // Flat tapered spiral: z stays constant at start.z while radius grows from 1.0 to 5.0.
    let mut flat_out = vec![-9.0; 33 * 3];
    assert_eq!(
        unsafe {
            narwhal_pure_core_coil_preview(
                start.as_ptr(),
                end5.as_ptr(),
                rad1.as_ptr(),
                1.0,
                5.0,
                2.0,
                0,
                1,
                33,
                flat_out.as_mut_ptr(),
                flat_out.len(),
                &mut written,
            )
        },
        0
    );
    for i in 0..33 {
        let u = (i as f64) / 32.0;
        let r = (flat_out[3 * i].dhypot(flat_out[3 * i + 1]) - (1.0 + 4.0 * u)).abs();
        assert!(r < 1e-12, "flat spiral radius err at {i}: {r}");
        assert_eq!(flat_out[3 * i + 2], 0.0, "flat spiral z at {i}");
    }

    // ABI refusals: null pointers (-1), invalid inputs (-2), short buffer (-3), sentinel untouched.
    let mut sentinel = [-9.0; 12];
    let mut out_n = 99u64;
    assert_eq!(
        unsafe {
            narwhal_pure_core_coil_preview(
                start.as_ptr(),
                end5.as_ptr(),
                rad1.as_ptr(),
                2.0,
                2.0,
                1.0,
                0,
                0,
                4,
                sentinel.as_mut_ptr(),
                sentinel.len(),
                std::ptr::null_mut(),
            )
        },
        -1
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_coil_preview(
                std::ptr::null(),
                end5.as_ptr(),
                rad1.as_ptr(),
                2.0,
                2.0,
                1.0,
                0,
                0,
                4,
                sentinel.as_mut_ptr(),
                sentinel.len(),
                &mut out_n,
            )
        },
        -1
    );
    for (label, r0, turns, rev, flat, n) in [
        ("bad reverse", 2.0, 1.0, 2, 0, 4),
        ("bad flat", 2.0, 1.0, 0, 2, 4),
        ("count < 2", 2.0, 1.0, 0, 0, 1),
        ("count > 2049", 2.0, 1.0, 0, 0, 2050),
        ("zero turns", 2.0, 0.0, 0, 0, 4),
        ("nan radius", f64::NAN, 1.0, 0, 0, 4),
    ] {
        let got = unsafe {
            narwhal_pure_core_coil_preview(
                start.as_ptr(),
                end5.as_ptr(),
                rad1.as_ptr(),
                r0,
                2.0,
                turns,
                rev,
                flat,
                n,
                sentinel.as_mut_ptr(),
                sentinel.len(),
                &mut out_n,
            )
        };
        assert_eq!(got, -2, "coil preview refusal: {label}");
        assert_eq!(out_n, 0);
    }
    assert_eq!(
        unsafe {
            narwhal_pure_core_coil_preview(
                start.as_ptr(),
                end5.as_ptr(),
                rad1.as_ptr(),
                2.0,
                2.0,
                1.0,
                0,
                0,
                5,
                sentinel.as_mut_ptr(),
                12, // needs 15
                &mut out_n,
            )
        },
        -3
    );
    assert!(sentinel.iter().all(|&v| v == -9.0));
}

fn assert_poles(label: &str, actual: &[[f64; 3]], expected: &[[f64; 3]]) {
    assert_eq!(actual.len(), expected.len(), "{label} pole count");
    for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
        for axis in 0..3 {
            assert!(
                (a[axis] - b[axis]).abs() < 1e-12,
                "{label} pole {i} axis {axis}: {} is not {}",
                a[axis],
                b[axis]
            );
        }
    }
}

// Half a turn at a loose tolerance is three spans of 60 degrees, so every pole has a closed
// form. A span end sits at angle k * 60 degrees; its handle is a third of the span along
// the derivative: radial (r1 - r0) / 9, tangential r * pi / 9, axial height / 9. The radial
// input leans along the axis, so these poles also need its axial part removed.
const HALF_TURN_KNOTS: [f64; 12] = [
    0.0,
    0.0,
    0.0,
    1.0 / 3.0,
    1.0 / 3.0,
    1.0 / 3.0,
    2.0 / 3.0,
    2.0 / 3.0,
    2.0 / 3.0,
    1.0,
    1.0,
    1.0,
];

#[test]
fn half_turn_helix_poles_and_knots_worked_out_by_hand() {
    // Radius 3, height 6 (pitch 12), counterclockwise about the axis x = 1, y = 2.
    let (poles, knots, deviation) = coil_curve(
        [1.0, 2.0, 3.0],
        [1.0, 2.0, 9.0],
        [5.0, 0.0, 7.0],
        3.0,
        3.0,
        0.5,
        false,
        0.01,
        false,
    )
    .unwrap();
    let expected = [
        [4.0, 2.0, 3.0],
        [4.0, 3.047_197_551_196_597, 3.666_666_666_666_667],
        [
            3.406_899_682_117_109,
            4.074_477_435_755_017,
            4.333_333_333_333_333,
        ],
        [2.5, 4.598_076_211_353_316, 5.0],
        [
            1.593_100_317_882_891,
            5.121_674_986_951_615,
            5.666_666_666_666_667,
        ],
        [
            0.406_899_682_117_109,
            5.121_674_986_951_615,
            6.333_333_333_333_333,
        ],
        [-0.5, 4.598_076_211_353_316, 7.0],
        [
            -1.406_899_682_117_109,
            4.074_477_435_755_017,
            7.666_666_666_666_667,
        ],
        [-2.0, 3.047_197_551_196_597, 8.333_333_333_333_334],
        [-2.0, 2.0, 9.0],
    ];
    assert_poles("helix", &poles, &expected);
    assert_eq!(knots, HALF_TURN_KNOTS);
    // Worst at mid-span, where the cubic is at radius 3 (cos 30 + pi / 24), not 3.
    assert!(
        (deviation - 0.009_224_706_947_960_182).abs() < 1e-12,
        "deviation {deviation}"
    );
}

#[test]
fn half_turn_spiral_poles_and_knots_worked_out_by_hand() {
    // Radius 1 to 4, so the span ends sit at radii 1, 2, 3 and 4.
    let plan = |reverse, flat| {
        coil_curve(
            [1.0, 2.0, 3.0],
            [1.0, 2.0, 12.0],
            [5.0, 0.0, 7.0],
            1.0,
            4.0,
            0.5,
            reverse,
            0.1,
            flat,
        )
        .unwrap()
    };
    // Rising clockwise (reversed) spiral of height 9.
    let rising = [
        [2.0, 2.0, 3.0],
        [2.333_333_333_333_333, 1.650_934_149_601_134, 4.0],
        [2.437_933_121_411_406, 0.905_690_177_424_802, 5.0],
        [2.0, 0.267_949_192_431_123, 6.0],
        [1.562_066_878_588_594, -0.369_791_792_562_556, 7.0],
        [0.573_566_348_783_775, -0.832_999_852_356_802, 8.0],
        [-0.5, -0.598_076_211_353_316, 9.0],
        [-1.573_566_348_783_775, -0.363_152_570_349_83, 10.0],
        [-2.666_666_666_666_667, 0.603_736_598_404_536, 11.0],
        [-3.0, 2.0, 12.0],
    ];
    let (poles, knots, _) = plan(true, false);
    assert_poles("rising spiral", &poles, &rising);
    assert_eq!(knots, HALF_TURN_KNOTS);

    // Flat and counterclockwise: the same curve mirrored in y = 2, all of it at z = 3.
    let flat = rising.map(|[x, y, _]| [x, 4.0 - y, 3.0]);
    let (poles, knots, _) = plan(false, true);
    assert_poles("flat spiral", &poles, &flat);
    assert_eq!(knots, HALF_TURN_KNOTS);
}
