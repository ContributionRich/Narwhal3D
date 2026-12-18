//! Host/contract test cases retired from `spike/test_aci_colors.py` and
//! `spike/portfolio_review/test_metadata.py` into `pure_core` Rust tests.
use narwhal_pure_core::detmath::DetMath;

use narwhal_pure_core::aci_colors::{aci_to_rgb, rgb_to_aci, AciError, Rgb, RgbError, Value};

const STANDARD: [(u8, [u8; 3]); 9] = [
    (1, [255, 0, 0]),
    (2, [255, 255, 0]),
    (3, [0, 255, 0]),
    (4, [0, 255, 255]),
    (5, [0, 0, 255]),
    (6, [255, 0, 255]),
    (7, [255, 255, 255]),
    (8, [128, 128, 128]),
    (9, [192, 192, 192]),
];

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

fn msg_to_string(codepoints: &[u32]) -> String {
    codepoints
        .iter()
        .map(|&cp| char::from_u32(cp).expect("valid Unicode scalar"))
        .collect()
}

#[test]
fn aci_to_rgb_standard_nine_colors_exact() {
    for (idx, rgb) in STANDARD {
        assert_eq!(aci_to_rgb(Value::Int(i128::from(idx))), Ok(rgb));
    }
}

#[test]
fn aci_to_rgb_10_to_255_refused_not_implemented() {
    for idx in [10, 11, 200, 255] {
        let err = aci_to_rgb(Value::Int(idx)).unwrap_err();
        assert_eq!(err, AciError::NotImplemented);
        assert_eq!(
            msg_to_string(&err.message()),
            "ACI 10-255 not implemented yet"
        );
    }
}

#[test]
fn aci_to_rgb_byblock_and_bylayer_refused_by_name() {
    let by_block = aci_to_rgb(Value::Int(0)).unwrap_err();
    assert_eq!(by_block, AciError::ByBlock);
    assert_eq!(
        msg_to_string(&by_block.message()),
        "ACI 0 is ByBlock, not a concrete colour"
    );

    let by_layer = aci_to_rgb(Value::Int(256)).unwrap_err();
    assert_eq!(by_layer, AciError::ByLayer);
    assert_eq!(
        msg_to_string(&by_layer.message()),
        "ACI 256 is ByLayer, not a concrete colour"
    );
}

#[test]
fn aci_to_rgb_out_of_range_and_non_integer_refused() {
    for bad in [257, 300, -1] {
        let err = aci_to_rgb(Value::Int(bad)).unwrap_err();
        assert_eq!(err, AciError::OutOfRange(bad.to_string()));
        assert_eq!(
            msg_to_string(&err.message()),
            format!("ACI index out of range (0-256): {bad}")
        );
    }

    let big = "10000000000000000000000000000000000000000";
    let err = aci_to_rgb(Value::BigInt(big)).unwrap_err();
    assert_eq!(err, AciError::OutOfRange(big.to_string()));

    let str_name = cps("str");
    let none_name = cps("NoneType");
    let list_name = cps("list");
    for (val, expected_type) in [
        (Value::Float(1.5), "float"),
        (Value::Float(9.0), "float"),
        (Value::Bool(true), "bool"),
        (Value::Other(&str_name), "str"),
        (Value::Other(&none_name), "NoneType"),
        (Value::Other(&list_name), "list"),
    ] {
        let err = aci_to_rgb(val).unwrap_err();
        assert_eq!(
            msg_to_string(&err.message()),
            format!("ACI index must be an integer, got {expected_type}")
        );
    }
}

#[test]
fn rgb_to_aci_exact_matches_and_float_form() {
    for (idx, [r, g, b]) in STANDARD {
        let int_items = [
            Value::Int(i128::from(r)),
            Value::Int(i128::from(g)),
            Value::Int(i128::from(b)),
        ];
        assert_eq!(rgb_to_aci(Rgb::Items(&int_items)), Ok((idx, true)));

        let float_items = [
            Value::Float(f64::from(r)),
            Value::Float(f64::from(g)),
            Value::Float(f64::from(b)),
        ];
        assert_eq!(rgb_to_aci(Rgb::Items(&float_items)), Ok((idx, true)));
    }
}

#[test]
fn rgb_to_aci_nearest_non_exact_and_ties() {
    let cases = [
        ([10.0, 10.0, 10.0], 8u8),
        ([200.0, 200.0, 200.0], 9),
        ([250.0, 10.0, 10.0], 1),
        ([250.0, 250.0, 250.0], 7),
        ([0.0, 0.0, 0.0], 8),
        ([127.0, 127.0, 127.0], 8),
        ([160.0, 160.0, 160.0], 8),
        ([255.0, 127.5, 0.0], 1), // tie between red (1) and yellow (2) -> lowest index
        ([0.0, 127.5, 255.0], 4), // tie between cyan (4) and blue (5) -> lowest index
    ];
    for (rgb, want) in cases {
        let items = rgb.map(Value::Float);
        assert_eq!(rgb_to_aci(Rgb::Items(&items)), Ok((want, false)), "{rgb:?}");
    }
}

#[test]
fn rgb_to_aci_total_and_never_0_or_256() {
    for rgb in [[0, 0, 0], [255, 255, 255], [128, 128, 128], [1, 2, 3]] {
        let items = rgb.map(|v| Value::Int(i128::from(v)));
        let (idx, _exact) = rgb_to_aci(Rgb::Items(&items)).unwrap();
        assert!(
            (1..=9).contains(&idx),
            "index {idx} out of 1..=9 for {rgb:?}"
        );
    }
}

#[test]
fn rgb_to_aci_invalid_inputs_refused_with_exact_messages() {
    let none_name = cps("NoneType");
    let str_name = cps("str");
    let bool_name = cps("bool");

    assert_eq!(
        msg_to_string(&rgb_to_aci(Rgb::Other(&none_name)).unwrap_err().message()),
        "rgb must be a 3-tuple, got NoneType"
    );
    assert_eq!(
        msg_to_string(&rgb_to_aci(Rgb::Other(&str_name)).unwrap_err().message()),
        "rgb must be a 3-tuple, got str"
    );
    assert_eq!(
        msg_to_string(&rgb_to_aci(Rgb::Other(&bool_name)).unwrap_err().message()),
        "rgb must be a 3-tuple, got bool"
    );

    assert_eq!(
        rgb_to_aci(Rgb::Items(&[])).unwrap_err(),
        RgbError::WrongArity(0)
    );
    assert_eq!(
        msg_to_string(&rgb_to_aci(Rgb::Items(&[])).unwrap_err().message()),
        "rgb must have exactly 3 components, got 0"
    );
    assert_eq!(
        rgb_to_aci(Rgb::Items(&[Value::Int(255), Value::Int(0)])).unwrap_err(),
        RgbError::WrongArity(2)
    );
    assert_eq!(
        rgb_to_aci(Rgb::Items(&[
            Value::Int(255),
            Value::Int(0),
            Value::Int(0),
            Value::Int(1)
        ]))
        .unwrap_err(),
        RgbError::WrongArity(4)
    );

    let bool_comp = [Value::Bool(true), Value::Int(2), Value::Int(3)];
    assert_eq!(
        msg_to_string(&rgb_to_aci(Rgb::Items(&bool_comp)).unwrap_err().message()),
        "rgb components must be numbers, got bool"
    );

    let str_comp = [Value::Int(1), Value::Int(2), Value::Other(&str_name)];
    assert_eq!(
        msg_to_string(&rgb_to_aci(Rgb::Items(&str_comp)).unwrap_err().message()),
        "rgb components must be numbers, got str"
    );

    let none_comp = [Value::Int(255), Value::Int(0), Value::Other(&none_name)];
    assert_eq!(
        msg_to_string(&rgb_to_aci(Rgb::Items(&none_comp)).unwrap_err().message()),
        "rgb components must be numbers, got NoneType"
    );

    let nan_comp = [Value::Float(f64::NAN), Value::Int(0), Value::Int(0)];
    assert_eq!(
        msg_to_string(&rgb_to_aci(Rgb::Items(&nan_comp)).unwrap_err().message()),
        "rgb component out of range (0-255): nan"
    );

    let neg_comp = [Value::Int(0), Value::Int(0), Value::Int(-1)];
    assert_eq!(
        msg_to_string(&rgb_to_aci(Rgb::Items(&neg_comp)).unwrap_err().message()),
        "rgb component out of range (0-255): -1"
    );

    let big = format!("1{}", "0".repeat(80));
    let big_comp = [Value::BigInt(&big), Value::Int(0), Value::Int(0)];
    assert_eq!(
        msg_to_string(&rgb_to_aci(Rgb::Items(&big_comp)).unwrap_err().message()),
        format!("rgb component out of range (0-255): {big}")
    );

    // Component check order: range check on component 0 fires before type check on component 1.
    let order_comp = [Value::Int(256), Value::Other(&str_name), Value::Int(0)];
    assert_eq!(
        msg_to_string(&rgb_to_aci(Rgb::Items(&order_comp)).unwrap_err().message()),
        "rgb component out of range (0-255): 256"
    );
}

#[test]
fn rgb_to_aci_deterministic_differential_5000_samples() {
    fn reference_rgb(r: f64, g: f64, b: f64) -> (u8, bool) {
        for (idx, [tr, tg, tb]) in STANDARD {
            if (r, g, b) == (f64::from(tr), f64::from(tg), f64::from(tb)) {
                return (idx, true);
            }
        }
        let mut best_idx = 1u8;
        let mut best_dist = f64::INFINITY;
        for (idx, [tr, tg, tb]) in STANDARD {
            let sq = |x: f64| x.dpowf(std::hint::black_box(2.0));
            let d = sq(r - f64::from(tr)) + sq(g - f64::from(tg)) + sq(b - f64::from(tb));
            if d < best_dist {
                best_dist = d;
                best_idx = idx;
            }
        }
        (best_idx, false)
    }

    // Deterministic SplitMix64 stream generating 5000 triples in [0, 255].
    let mut state: u64 = 9081;
    let mut next_unit = || {
        state = state.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        let bits = z ^ (z >> 31);
        ((bits >> 11) as f64) * (1.0 / ((1u64 << 53) as f64)) * 255.0
    };

    for _ in 0..5000 {
        let (r, g, b) = (next_unit(), next_unit(), next_unit());
        let items = [Value::Float(r), Value::Float(g), Value::Float(b)];
        assert_eq!(
            rgb_to_aci(Rgb::Items(&items)).unwrap(),
            reference_rgb(r, g, b),
            "mismatch for ({r}, {g}, {b})"
        );
    }
}

#[cfg(feature = "c-abi")]
#[test]
fn rgb_to_aci_c_abi_exact_nearest_ties_and_refusals() {
    extern "C" {
        fn narwhal_pure_core_rgb_to_aci(r: f64, g: f64, b: f64) -> u32;
    }
    for (idx, [r, g, b]) in STANDARD {
        let packed =
            unsafe { narwhal_pure_core_rgb_to_aci(f64::from(r), f64::from(g), f64::from(b)) };
        assert_eq!(packed, u32::from(idx) | (1 << 8));
    }
    unsafe {
        assert_eq!(narwhal_pure_core_rgb_to_aci(160.0, 160.0, 160.0), 8);
        assert_eq!(narwhal_pure_core_rgb_to_aci(255.0, 127.5, 0.0), 1);
        assert_eq!(narwhal_pure_core_rgb_to_aci(0.0, 127.5, 255.0), 4);
        assert_eq!(narwhal_pure_core_rgb_to_aci(256.0, 0.0, 0.0), 0);
        assert_eq!(narwhal_pure_core_rgb_to_aci(-0.1, 0.0, 0.0), 0);
        assert_eq!(narwhal_pure_core_rgb_to_aci(f64::NAN, 0.0, 0.0), 0);
        assert_eq!(narwhal_pure_core_rgb_to_aci(f64::INFINITY, 0.0, 0.0), 0);
    }
}

#[test]
fn full_aci_display_palette_for_a_light_background() {
    use narwhal_pure_core::aci_colors::{aci_display_rgb, ACI_LIGHT_BACKGROUND};
    // ACI 1-9 are the standard colours, except OURS: 7 is drawn black on a light background.
    for (idx, rgb) in STANDARD {
        let want = if idx == 7 { [0, 0, 0] } else { rgb };
        assert_eq!(aci_display_rgb(i64::from(idx)), Some(want), "ACI {idx}");
    }
    assert_eq!(
        aci_display_rgb(9),
        Some([192, 192, 192]),
        "ACI 9 is the light grey"
    );
    assert_eq!(
        aci_display_rgb(8),
        Some([128, 128, 128]),
        "ACI 8 is the dark grey"
    );
    // Hand-pinned reference values across the 10-249 hue/shade block and the 250-255 greys.
    for (idx, rgb) in [
        (10, [255, 0, 0]),
        (11, [255, 127, 127]),
        (12, [165, 0, 0]),
        (30, [255, 127, 0]),
        (40, [255, 191, 0]),
        (140, [0, 191, 255]),
        (200, [191, 0, 255]),
        (249, [38, 19, 23]),
        (250, [0, 0, 0]),
        (251, [45, 45, 45]),
        (255, [179, 179, 179]),
    ] {
        assert_eq!(aci_display_rgb(idx), Some(rgb), "ACI {idx}");
    }
    // A switched-off layer stores a negative ACI; its colour is the absolute value's.
    assert_eq!(aci_display_rgb(-9), Some([192, 192, 192]));
    for idx in [0, 256, 257, -256, 1 << 40, i64::MIN] {
        assert_eq!(
            aci_display_rgb(idx),
            None,
            "ACI {idx} is not a concrete colour"
        );
    }
    // Every concrete index resolves.
    assert!((1..=255).all(|i| aci_display_rgb(i).is_some()));
    assert_eq!(ACI_LIGHT_BACKGROUND.len(), 256);
}

#[cfg(feature = "c-abi")]
#[test]
fn aci_display_rgb_c_abi_packs_presence_bit_and_rgb() {
    extern "C" {
        fn narwhal_pure_core_aci_display_rgb(index: i64) -> u32;
    }
    unsafe {
        assert_eq!(narwhal_pure_core_aci_display_rgb(9), 1 << 24 | 0xC0C0C0);
        assert_eq!(
            narwhal_pure_core_aci_display_rgb(7),
            1 << 24,
            "black, still present"
        );
        assert_eq!(narwhal_pure_core_aci_display_rgb(-1), 1 << 24 | 0xFF0000);
        assert_eq!(narwhal_pure_core_aci_display_rgb(0), 0);
        assert_eq!(narwhal_pure_core_aci_display_rgb(256), 0);
    }
}
