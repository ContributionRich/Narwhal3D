//! Parity and independent closed-form verification for ui_core Theme ABI 1 (#386).

#[path = "support/golden27_sha256.rs"]
mod sha256;

use serde_json::Value;
use std::path::PathBuf;

extern "C" {
    fn narwhal_ui_theme_abi() -> u32;
    fn narwhal_ui_scale_compute(
        op: u32,
        a: f64,
        b: f64,
        c: f64,
        i_arg: i64,
        out_value: *mut f64,
        out_flag: *mut u32,
    ) -> u32;
    fn narwhal_ui_color_convert(
        op: u32,
        r: f64,
        g: f64,
        b: f64,
        alpha: f64,
        out_rgba: *mut f64,
        out_len: usize,
    ) -> u32;
    fn narwhal_ui_theme_query(
        op: u32,
        input: *const u8,
        input_len: usize,
        output: *mut u8,
        output_capacity: usize,
        output_needed: *mut usize,
    ) -> u32;
}

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data")
}

fn query_json(op: u32, input: &[u8]) -> Value {
    let mut needed = 0usize;
    let s1 = unsafe {
        narwhal_ui_theme_query(
            op,
            input.as_ptr(),
            input.len(),
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    assert_eq!(s1, 0, "sizing query failed for op {op}");
    let mut buf = vec![0u8; needed];
    let mut got = 0usize;
    let s2 = unsafe {
        narwhal_ui_theme_query(
            op,
            input.as_ptr(),
            input.len(),
            buf.as_mut_ptr(),
            buf.len(),
            &mut got,
        )
    };
    assert_eq!(s2, 0, "read query failed for op {op}");
    assert_eq!(got, needed);
    serde_json::from_slice(&buf).expect("valid JSON from narwhal_ui_theme_query")
}

/// The axis orientation gizmo's AXIS_Z colour token is part of both shipped
/// palettes (checked in Rust, not by extending spike/test_v4_assets.py).
#[test]
fn axis_z_theme_token_is_declared_in_both_palettes() {
    let golden: Value = serde_json::from_slice(
        &std::fs::read(data_dir().join("theme_parity_golden.json")).unwrap(),
    )
    .unwrap();
    let palettes = query_json(0, b"");
    for (name, expected) in [("light", [58, 120, 212]), ("dark", [74, 143, 232])] {
        assert_eq!(
            palettes[name]["AXIS_Z"],
            serde_json::json!(expected),
            "{name} AXIS_Z"
        );
        assert_eq!(
            golden["themes"][name]["tokens"]["AXIS_Z"],
            serde_json::json!(expected),
            "{name} golden AXIS_Z"
        );
    }
}

#[test]
fn golden_fixture_provenance_and_full_abi_parity() {
    assert_eq!(narwhal_ui_core::narwhal_editor_abi(), 1);
    assert_eq!(unsafe { narwhal_ui_theme_abi() }, 1);

    let golden_bytes = std::fs::read(data_dir().join("theme_parity_golden.json")).unwrap();
    let prov_bytes = std::fs::read(data_dir().join("theme_parity_provenance.json")).unwrap();
    let prov: Value = serde_json::from_slice(&prov_bytes).unwrap();
    let expected_hash = prov["golden_sha256"].as_str().unwrap();
    assert_eq!(
        sha256::hash(&golden_bytes),
        expected_hash,
        "theme_parity_golden.json SHA-256 mismatch against provenance"
    );

    let golden: Value = serde_json::from_slice(&golden_bytes).unwrap();

    // 1. All 256 sRGB -> linear values via FFI
    let srgb_expected = golden["srgb_to_linear"].as_array().unwrap();
    assert_eq!(srgb_expected.len(), 256);
    for (byte, exp_val) in srgb_expected.iter().enumerate() {
        let mut out = 0.0f64;
        let st = unsafe { narwhal_ui_color_convert(0, byte as f64, 0.0, 0.0, 0.0, &mut out, 1) };
        assert_eq!(st, 0);
        let exp = exp_val.as_f64().unwrap();
        assert!(
            (out - exp).abs() < 1e-15,
            "srgb_to_linear({byte}) mismatch: got {out}, expected {exp}"
        );
        // Independent IEC 61966-2-1 round-trip within 1e-12
        let srgb_back = if out <= 0.0031308 {
            out * 12.92
        } else {
            1.055 * out.powf(1.0 / 2.4) - 0.055
        };
        assert!(
            (srgb_back - (byte as f64) / 255.0).abs() < 1e-12,
            "IEC 61966-2-1 round-trip failed at {byte}"
        );
    }

    // 2. Color samples (rgb01 and linear)
    for sample in golden["color_samples"].as_array().unwrap() {
        let rgb = sample["rgb"].as_array().unwrap();
        let r = rgb[0].as_f64().unwrap();
        let g = rgb[1].as_f64().unwrap();
        let b = rgb[2].as_f64().unwrap();
        let alpha = sample["alpha"].as_f64().unwrap();

        let mut out_rgb01 = [0.0f64; 4];
        assert_eq!(
            unsafe { narwhal_ui_color_convert(1, r, g, b, alpha, out_rgb01.as_mut_ptr(), 4) },
            0
        );
        let exp_rgb01 = sample["rgb01"].as_array().unwrap();
        for i in 0..4 {
            assert!((out_rgb01[i] - exp_rgb01[i].as_f64().unwrap()).abs() < 1e-15);
        }

        let mut out_lin = [0.0f64; 4];
        assert_eq!(
            unsafe { narwhal_ui_color_convert(2, r, g, b, alpha, out_lin.as_mut_ptr(), 4) },
            0
        );
        let exp_lin = sample["linear"].as_array().unwrap();
        for i in 0..4 {
            assert!((out_lin[i] - exp_lin[i].as_f64().unwrap()).abs() < 1e-15);
        }
    }

    // 3. auto_scale cases
    for case in golden["auto_scale_cases"].as_array().unwrap() {
        let w = case["w"].as_f64().unwrap();
        let h = case["h"].as_f64().unwrap();
        let exp = case["scale"].as_f64().unwrap();
        let (mut val, mut flag) = (0.0f64, 0u32);
        assert_eq!(
            unsafe { narwhal_ui_scale_compute(0, w, h, 0.0, 0, &mut val, &mut flag) },
            0
        );
        assert_eq!(val, exp, "auto_scale({w}, {h})");
    }

    // 4. blender_view_scale cases (DPI 72, 96, 144, 192 + edge cases)
    for case in golden["blender_view_scale_cases"].as_array().unwrap() {
        let target = case["target"].as_f64().unwrap();
        let eff = case["effective_now"].as_f64().unwrap();
        let vn = case["view_now"].as_f64().unwrap();
        let exp = case["result"].as_f64().unwrap();
        let (mut val, mut flag) = (0.0f64, 0u32);
        assert_eq!(
            unsafe { narwhal_ui_scale_compute(1, target, eff, vn, 0, &mut val, &mut flag) },
            0
        );
        assert_eq!(val, exp, "blender_view_scale({target}, {eff}, {vn})");
    }

    // 5. valid_percent & chosen_scale cases
    for case in golden["valid_percent_cases"].as_array().unwrap() {
        let p = case["percent"].as_i64().unwrap();
        let exp = case["valid"].as_bool().unwrap();
        let (mut val, mut flag) = (0.0f64, 0u32);
        assert_eq!(
            unsafe { narwhal_ui_scale_compute(2, 0.0, 0.0, 0.0, p, &mut val, &mut flag) },
            0
        );
        assert_eq!(flag != 0, exp, "valid_percent({p})");
    }
    for case in golden["chosen_scale_cases"].as_array().unwrap() {
        let p = case["percent"].as_i64().unwrap();
        let w = case["w"].as_f64().unwrap();
        let h = case["h"].as_f64().unwrap();
        let exp = case["scale"].as_f64().unwrap();
        let (mut val, mut flag) = (0.0f64, 0u32);
        assert_eq!(
            unsafe { narwhal_ui_scale_compute(3, w, h, 1.0, p, &mut val, &mut flag) },
            0
        );
        assert_eq!(val, exp, "chosen_scale({p}, {w}, {h})");
    }

    // 6. Palettes, grid_blend, blender_theme, space_colours, and blender_theme_plan
    let palettes = query_json(0, b"");
    for name in ["light", "dark"] {
        let expected_theme = &golden["themes"][name];
        assert_eq!(palettes[name], expected_theme["tokens"], "{name} tokens");

        let bt = query_json(2, name.as_bytes());
        assert_eq!(bt, expected_theme["blender_theme"], "{name} blender_theme");

        let sc = query_json(3, name.as_bytes());
        assert_eq!(sc, expected_theme["space_colours"], "{name} space_colours");

        let gb_in = serde_json::json!({
            "grid_minor": expected_theme["tokens"]["GRID_MINOR"],
            "viewport_bg": expected_theme["tokens"]["VIEWPORT_BG"],
        });
        let gb = query_json(4, gb_in.to_string().as_bytes());
        assert_eq!(gb, expected_theme["grid_blend"], "{name} grid_blend");

        let plan = query_json(5, name.as_bytes());
        assert_eq!(plan["widgets"], expected_theme["blender_theme"]);
        assert_eq!(plan["menu_shadow_fac"], 0.25);
        assert_eq!(plan["menu_shadow_width"], 4);
        assert!(plan["spaces"]["topbar"]["header"].is_array());
        assert!(plan["editor_border"].is_array());
        assert!(plan["editor_outline"].is_array());
    }
}
