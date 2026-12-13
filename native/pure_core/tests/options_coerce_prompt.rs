//! Issue #479 — Rust option value coercion, prompt formatting, 20 command prompt
//! goldens, and fail-closed FFI safety tests.
//!
//! # Golden Provenance
//!
//! All 20 command prompt goldens in `twenty_command_prompt_goldens_match_baseline`
//! were captured from unmodified `narwhal3d/options.py` at commit `dbd19c2e`
//! (`upstream/main`) using:
//!
//! ```text
//! NARWHAL_PURE_CORE=<release/narwhal_pure_core.dll> python -B -c "<golden capture>"
//! ```
//!
//! covering `TOGGLE`, `ENUM`, `VALUE` (number/int/float `%g`/text/None), `MODE`,
//! active-mode underline (`key_split`), `format_option`, `format_prompt`,
//! `prompt_segments`, `value_prompt`, and `value_prompt_segments`.

use std::mem::MaybeUninit;

use narwhal_pure_core::options_coerce::{
    self, coerce, format_bool, format_option, key_split, parse_bool, CoerceRequest, CoercedValue,
    OptionKind, OptionValue, ValueKind, MAX_JSON_BYTES, MAX_OUT_BYTES, MAX_TEXT_BYTES,
};
use narwhal_pure_core::options_ffi::{
    narwhal_pure_core_options_coerce, narwhal_pure_core_options_format_bool,
    narwhal_pure_core_options_format_option, narwhal_pure_core_options_key_split,
    narwhal_pure_core_options_parse_bool, OPTIONS_BOUND, OPTIONS_MALFORMED, OPTIONS_OK,
    OPTIONS_SHORT_OUTPUT,
};
use narwhal_pure_core::options_prompt;

fn to_cps(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

fn from_cps(cps: &[u32]) -> String {
    cps.iter()
        .map(|&cp| char::from_u32(cp).expect("valid scalar"))
        .collect()
}

fn assemble_prompt(
    base: &str,
    opts: &[(OptionKind, &str, OptionValue<'_>)],
) -> (String, Vec<(String, Option<String>)>) {
    let fields: Vec<Vec<u32>> = opts
        .iter()
        .map(|&(k, name, val)| to_cps(&format_option(k, name, val)))
        .collect();
    let segs = options_prompt::assemble(&to_cps(base), &fields, 0).expect("assemble");
    let mapped: Vec<(String, Option<String>)> = segs
        .iter()
        .map(|s| (from_cps(&s.text), s.field.map(|i| opts[i].1.to_string())))
        .collect();
    let joined: String = mapped.iter().map(|(t, _)| t.as_str()).collect();
    (joined, mapped)
}

fn assemble_value_prompt(
    kind: OptionKind,
    name: &str,
    choices: &[&str],
) -> (String, Vec<(String, Option<String>)>) {
    if kind != OptionKind::Enum {
        let text = format!("{name}:");
        return (text.clone(), vec![(text, None)]);
    }
    let fields: Vec<Vec<u32>> = choices.iter().map(|c| to_cps(c)).collect();
    let segs = options_prompt::assemble(&to_cps(name), &fields, 1).expect("assemble enum");
    let mapped: Vec<(String, Option<String>)> = segs
        .iter()
        .map(|s| (from_cps(&s.text), s.field.map(|i| choices[i].to_string())))
        .collect();
    let joined: String = mapped.iter().map(|(t, _)| t.as_str()).collect();
    (joined, mapped)
}

fn seg_vec(items: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
    items
        .iter()
        .map(|&(t, l)| (t.to_string(), l.map(str::to_string)))
        .collect()
}

// ---------------------------------------------------------------------------
// 20 representative command prompt goldens (pinned from commit dbd19c2e)
// ---------------------------------------------------------------------------

#[test]
fn twenty_command_prompt_goldens_match_baseline() {
    // 01: Circle default prompt (TOGGLE=No + 3 MODEs)
    let circle_false = [
        (OptionKind::Toggle, "Deformable", OptionValue::Bool(false)),
        (OptionKind::Mode, "2Point", OptionValue::None),
        (OptionKind::Mode, "3Point", OptionValue::None),
        (OptionKind::Mode, "Vertical", OptionValue::None),
    ];
    let (p01, s01) = assemble_prompt("Radius:", &circle_false);
    assert_eq!(p01, "Radius ( Deformable=No  2Point  3Point  Vertical ):");
    assert_eq!(
        s01,
        seg_vec(&[
            ("Radius ( ", None),
            ("Deformable=No", Some("Deformable")),
            ("  ", None),
            ("2Point", Some("2Point")),
            ("  ", None),
            ("3Point", Some("3Point")),
            ("  ", None),
            ("Vertical", Some("Vertical")),
            (" ):", None),
        ])
    );

    // 02: Circle with TOGGLE=Yes
    let circle_true = [
        (OptionKind::Toggle, "Deformable", OptionValue::Bool(true)),
        (OptionKind::Mode, "2Point", OptionValue::None),
        (OptionKind::Mode, "3Point", OptionValue::None),
        (OptionKind::Mode, "Vertical", OptionValue::None),
    ];
    let (p02, s02) = assemble_prompt("Radius:", &circle_true);
    assert_eq!(p02, "Radius ( Deformable=Yes  2Point  3Point  Vertical ):");
    assert_eq!(s02[1], ("Deformable=Yes".into(), Some("Deformable".into())));

    // 03: Offset mixed prompt (VALUE float + ENUM + MODE + ENUM + TOGGLE)
    let offset_mixed = [
        (OptionKind::Value, "Distance", OptionValue::Float(2.5)),
        (OptionKind::Enum, "Corner", OptionValue::Text("Round")),
        (OptionKind::Mode, "ThroughPoint", OptionValue::None),
        (OptionKind::Enum, "Cap", OptionValue::Text("Flat")),
        (OptionKind::Toggle, "BothSides", OptionValue::Bool(true)),
    ];
    let (p03, s03) = assemble_prompt("Point on side to offset:", &offset_mixed);
    assert_eq!(
        p03,
        "Point on side to offset ( Distance=2.5  Corner=Round  ThroughPoint  Cap=Flat  BothSides=Yes ):"
    );
    assert_eq!(
        s03,
        seg_vec(&[
            ("Point on side to offset ( ", None),
            ("Distance=2.5", Some("Distance")),
            ("  ", None),
            ("Corner=Round", Some("Corner")),
            ("  ", None),
            ("ThroughPoint", Some("ThroughPoint")),
            ("  ", None),
            ("Cap=Flat", Some("Cap")),
            ("  ", None),
            ("BothSides=Yes", Some("BothSides")),
            (" ):", None),
        ])
    );

    // 04: Offset with whole-number float formatted via %g (1.0 -> "1")
    let offset_whole = [
        (OptionKind::Value, "Distance", OptionValue::Float(1.0)),
        (OptionKind::Enum, "Corner", OptionValue::Text("Sharp")),
        (OptionKind::Mode, "ThroughPoint", OptionValue::None),
        (OptionKind::Enum, "Cap", OptionValue::Text("None")),
        (OptionKind::Toggle, "BothSides", OptionValue::Bool(false)),
    ];
    let (p04, _) = assemble_prompt("Point on side to offset:", &offset_whole);
    assert_eq!(
        p04,
        "Point on side to offset ( Distance=1  Corner=Sharp  ThroughPoint  Cap=None  BothSides=No ):"
    );

    // 05: Polygon prompt (VALUE int + 3 MODEs)
    let polygon = [
        (OptionKind::Value, "NumSides", OptionValue::Int(6)),
        (OptionKind::Mode, "Inscribed", OptionValue::None),
        (OptionKind::Mode, "Circumscribed", OptionValue::None),
        (OptionKind::Mode, "Edge", OptionValue::None),
    ];
    let (p05, _) = assemble_prompt("Center of polygon:", &polygon);
    assert_eq!(
        p05,
        "Center of polygon ( NumSides=6  Inscribed  Circumscribed  Edge ):"
    );

    // 06: Hatch prompt (VALUE text, VALUE scientific float, VALUE None)
    let hatch = [
        (OptionKind::Value, "Color", OptionValue::Text("#ff00aa")),
        (OptionKind::Value, "Tolerance", OptionValue::Float(1e-5)),
        (OptionKind::Value, "Offset", OptionValue::None),
    ];
    let (p06, _) = assemble_prompt("Select boundary:", &hatch);
    assert_eq!(
        p06,
        "Select boundary ( Color=#ff00aa  Tolerance=1e-05  Offset ):"
    );

    // 07: No trailing colon
    let no_colon = [
        (OptionKind::Mode, "All", OptionValue::None),
        (OptionKind::Toggle, "Join", OptionValue::Bool(true)),
    ];
    let (p07, s07) = assemble_prompt("Select curves", &no_colon);
    assert_eq!(p07, "Select curves ( All  Join=Yes )");
    assert_eq!(
        s07,
        seg_vec(&[
            ("Select curves ( ", None),
            ("All", Some("All")),
            ("  ", None),
            ("Join=Yes", Some("Join")),
            (" )", None),
        ])
    );

    // 08: Trailing colon with whitespace
    let (p08, s08) = assemble_prompt(
        "  Start :  ",
        &[(OptionKind::Mode, "Diagonal", OptionValue::None)],
    );
    assert_eq!(p08, "Start ( Diagonal ):");
    assert_eq!(
        s08,
        seg_vec(&[
            ("Start ( ", None),
            ("Diagonal", Some("Diagonal")),
            (" ):", None),
        ])
    );

    // 09: Empty options with non-empty base
    let (p09, s09) = assemble_prompt("Select objects:", &[]);
    assert_eq!(p09, "Select objects:");
    assert_eq!(s09, seg_vec(&[("Select objects:", None)]));

    // 10: Whitespace-only base with empty options
    let (p10, s10) = assemble_prompt("   ", &[]);
    assert_eq!(p10, "");
    assert!(s10.is_empty());

    // 11: format_option TOGGLE true
    assert_eq!(
        format_option(OptionKind::Toggle, "Deformable", OptionValue::Bool(true)),
        "Deformable=Yes"
    );

    // 12: format_option TOGGLE false
    assert_eq!(
        format_option(OptionKind::Toggle, "Deformable", OptionValue::Bool(false)),
        "Deformable=No"
    );

    // 13: format_option ENUM
    assert_eq!(
        format_option(OptionKind::Enum, "Scale", OptionValue::Text("3D")),
        "Scale=3D"
    );

    // 14: format_option VALUE float %g
    assert_eq!(
        format_option(OptionKind::Value, "Distance", OptionValue::Float(0.00001)),
        "Distance=1e-05"
    );

    // 15: format_option MODE ignores any value
    assert_eq!(
        format_option(OptionKind::Mode, "3Point", OptionValue::Text("ignored")),
        "3Point"
    );

    // 16: value_prompt & value_prompt_segments for ENUM
    let (p16, s16) = assemble_value_prompt(OptionKind::Enum, "Scale", &["No", "1D", "3D"]);
    assert_eq!(p16, "Scale ( No  1D  3D ):");
    assert_eq!(
        s16,
        seg_vec(&[
            ("Scale ( ", None),
            ("No", Some("No")),
            ("  ", None),
            ("1D", Some("1D")),
            ("  ", None),
            ("3D", Some("3D")),
            (" ):", None),
        ])
    );

    // 17: value_prompt & value_prompt_segments for VALUE and TOGGLE
    let (p17a, s17a) = assemble_value_prompt(OptionKind::Value, "Distance", &[]);
    let (p17b, s17b) = assemble_value_prompt(OptionKind::Toggle, "Deformable", &[]);
    assert_eq!(p17a, "Distance:");
    assert_eq!(p17b, "Deformable:");
    assert_eq!(s17a, seg_vec(&[("Distance:", None)]));
    assert_eq!(s17b, seg_vec(&[("Deformable:", None)]));

    // 18: key_split first-letter activation (active-mode underline)
    assert_eq!(
        key_split("Vertical", "V"),
        Some(("".into(), "V".into(), "ertical".into()))
    );
    assert_eq!(
        key_split("Deformable=Yes", "D"),
        Some(("".into(), "D".into(), "eformable=Yes".into()))
    );

    // 19: key_split mid-word & case-insensitive match
    assert_eq!(
        key_split("3Point", "o"),
        Some(("3P".into(), "o".into(), "int".into()))
    );
    assert_eq!(
        key_split("Vertical", "v"),
        Some(("".into(), "V".into(), "ertical".into()))
    );

    // 20: key_split absent key and empty key
    assert_eq!(key_split("Rounded", "z"), None);
    assert_eq!(key_split("Rounded", ""), None);
}

// ---------------------------------------------------------------------------
// Coercion tests (bool, units via numparse, int, bounds, enum, mode, text)
// ---------------------------------------------------------------------------

#[test]
fn parse_bool_accepts_all_case_variants_and_rejects_unknown() {
    for truthy in [
        "yes",
        "YES",
        "Yes",
        "y",
        "Y",
        "on",
        "ON",
        "On",
        "true",
        "TRUE",
        "True",
        "1",
        "  Yes \t",
        "\u{2003}On\u{2003}",
    ] {
        assert_eq!(
            parse_bool(truthy),
            Some(true),
            "expected true for {truthy:?}"
        );
    }
    for falsy in [
        "no",
        "NO",
        "No",
        "n",
        "N",
        "off",
        "OFF",
        "Off",
        "false",
        "FALSE",
        "False",
        "0",
        "  Off \n",
        "\u{2003}No\u{2003}",
    ] {
        assert_eq!(
            parse_bool(falsy),
            Some(false),
            "expected false for {falsy:?}"
        );
    }
    for bad in ["", "   ", "maybe", "2", "-1", "yes!", "on1", "truee"] {
        assert_eq!(parse_bool(bad), None, "expected None for {bad:?}");
    }
    assert_eq!(format_bool(true), "Yes");
    assert_eq!(format_bool(false), "No");
}

#[test]
fn coerce_toggle_enum_value_units_bounds_and_mode() {
    // Toggle valid & invalid
    let toggle_ok = coerce(&CoerceRequest {
        name: "Deformable".into(),
        kind: OptionKind::Toggle,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "  Off  ".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(toggle_ok, Ok(CoercedValue::Bool(false)));

    let toggle_bad = coerce(&CoerceRequest {
        name: "Deformable".into(),
        kind: OptionKind::Toggle,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "maybe".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(
        toggle_bad,
        Err("Deformable expects Yes or No (got 'maybe')".into())
    );

    // Enum exact, prefix, ambiguous, out-of-range
    let enum_choices = vec!["Sharp".into(), "Smooth".into(), "Round".into()];
    let enum_ok = coerce(&CoerceRequest {
        name: "Corner".into(),
        kind: OptionKind::Enum,
        value_kind: ValueKind::Number,
        choices: enum_choices.clone(),
        raw: "r".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(enum_ok, Ok(CoercedValue::EnumIndex(2)));

    let enum_ambig = coerce(&CoerceRequest {
        name: "Corner".into(),
        kind: OptionKind::Enum,
        value_kind: ValueKind::Number,
        choices: enum_choices.clone(),
        raw: "s".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(
        enum_ambig,
        Err("Corner='s' is ambiguous (Sharp, Smooth)".into())
    );

    let enum_bad = coerce(&CoerceRequest {
        name: "Corner".into(),
        kind: OptionKind::Enum,
        value_kind: ValueKind::Number,
        choices: enum_choices,
        raw: "Bevel".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(
        enum_bad,
        Err("Corner must be one of Sharp, Smooth, Round (got 'Bevel')".into())
    );

    // VALUE number refuses unit suffixes when no model_unit is supplied
    // (preserving pre-retirement behavior; never silently assumes Millimeters)
    let cm_without_unit = coerce(&CoerceRequest {
        name: "Radius".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "2.5cm".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(
        cm_without_unit,
        Err("Radius expects a number (got '2.5cm')".into())
    );

    let inch_without_unit = coerce(&CoerceRequest {
        name: "Radius".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "1in".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(
        inch_without_unit,
        Err("Radius expects a number (got '1in')".into())
    );

    let angle_with_suffix = coerce(&CoerceRequest {
        name: "DraftAngle".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "45cm".into(),
        model_unit: None,
        min: Some(0.0),
        max: Some(90.0),
    });
    assert_eq!(
        angle_with_suffix,
        Err("DraftAngle expects a number (got '45cm')".into())
    );

    // VALUE number converts units only when an explicit model_unit is supplied
    let cm_to_mm = coerce(&CoerceRequest {
        name: "Distance".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "2.5cm".into(),
        model_unit: Some("Millimeters".into()),
        min: None,
        max: None,
    });
    assert_eq!(cm_to_mm, Ok(CoercedValue::Float(25.0)));

    let inch_in_inch_doc = coerce(&CoerceRequest {
        name: "Radius".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "1in".into(),
        model_unit: Some("Inches".into()),
        min: None,
        max: None,
    });
    assert_eq!(inch_in_inch_doc, Ok(CoercedValue::Float(1.0)));

    let mm_to_meters = coerce(&CoerceRequest {
        name: "Distance".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "250mm".into(),
        model_unit: Some("Meters".into()),
        min: None,
        max: None,
    });
    assert_eq!(mm_to_meters, Ok(CoercedValue::Float(0.25)));

    let frac = coerce(&CoerceRequest {
        name: "Distance".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "1-3/4".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(frac, Ok(CoercedValue::Float(1.75)));

    // VALUE number out-of-range refusal
    let out_of_range = coerce(&CoerceRequest {
        name: "DraftAngle".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "120".into(),
        model_unit: None,
        min: Some(0.0),
        max: Some(90.0),
    });
    assert_eq!(
        out_of_range,
        Err("DraftAngle must be between 0 and 90 (got '120')".into())
    );

    // VALUE invalid number exact refusal
    let bad_num = coerce(&CoerceRequest {
        name: "Distance".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "5xyz".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(
        bad_num,
        Err("Distance expects a number (got '5xyz')".into())
    );

    // VALUE int & text
    let int_ok = coerce(&CoerceRequest {
        name: "NumSides".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Int,
        choices: vec![],
        raw: " 8 ".into(),
        model_unit: None,
        min: Some(3.0),
        max: Some(100.0),
    });
    assert_eq!(int_ok, Ok(CoercedValue::Int(8)));

    let int_bad = coerce(&CoerceRequest {
        name: "NumSides".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Int,
        choices: vec![],
        raw: "3.5".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(
        int_bad,
        Err("NumSides expects an integer (got '3.5')".into())
    );

    let text_ok = coerce(&CoerceRequest {
        name: "Color".into(),
        kind: OptionKind::Value,
        value_kind: ValueKind::Text,
        choices: vec![],
        raw: "  #ffffff  ".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(text_ok, Ok(CoercedValue::Text("#ffffff".into())));

    // MODE refusal
    let mode_bad = coerce(&CoerceRequest {
        name: "3Point".into(),
        kind: OptionKind::Mode,
        value_kind: ValueKind::Number,
        choices: vec![],
        raw: "5".into(),
        model_unit: None,
        min: None,
        max: None,
    });
    assert_eq!(mode_bad, Err("3Point takes no value".into()));
}

// ---------------------------------------------------------------------------
// FFI safety (#393): MaybeUninit, overlap, null, short-capacity, UTF-8, JSON
// ---------------------------------------------------------------------------

#[test]
fn ffi_maybe_uninit_roundtrips() {
    // parse_bool with MaybeUninit<i32>
    let mut val = MaybeUninit::<i32>::uninit();
    let txt = b"Off";
    let rc =
        unsafe { narwhal_pure_core_options_parse_bool(txt.as_ptr(), txt.len(), val.as_mut_ptr()) };
    assert_eq!(rc, OPTIONS_OK);
    assert_eq!(unsafe { val.assume_init() }, 0);

    // format_bool with MaybeUninit<[u8; 8]> and MaybeUninit<usize>
    let mut buf = [MaybeUninit::<u8>::uninit(); 8];
    let mut len = MaybeUninit::<usize>::uninit();
    let rc = unsafe {
        narwhal_pure_core_options_format_bool(
            1,
            buf.as_mut_ptr().cast::<u8>(),
            buf.len(),
            len.as_mut_ptr(),
        )
    };
    assert_eq!(rc, OPTIONS_OK);
    let n = unsafe { len.assume_init() };
    let out: Vec<u8> = buf[..n]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(out, b"Yes");

    // key_split with MaybeUninit outputs
    let mut s = MaybeUninit::<usize>::uninit();
    let mut e = MaybeUninit::<usize>::uninit();
    let mut found = MaybeUninit::<i32>::uninit();
    let rc = unsafe {
        narwhal_pure_core_options_key_split(
            b"3Point".as_ptr(),
            6,
            b"o".as_ptr(),
            1,
            s.as_mut_ptr(),
            e.as_mut_ptr(),
            found.as_mut_ptr(),
        )
    };
    assert_eq!(rc, OPTIONS_OK);
    assert_eq!(
        unsafe { (s.assume_init(), e.assume_init(), found.assume_init()) },
        (2, 3, 1)
    );

    // format_option with MaybeUninit
    let mut fbuf = [MaybeUninit::<u8>::uninit(); 64];
    let mut flen = MaybeUninit::<usize>::uninit();
    let rc = unsafe {
        narwhal_pure_core_options_format_option(
            3,
            b"Distance".as_ptr(),
            8,
            3,
            0,
            2.5,
            std::ptr::null(),
            0,
            fbuf.as_mut_ptr().cast::<u8>(),
            fbuf.len(),
            flen.as_mut_ptr(),
        )
    };
    assert_eq!(rc, OPTIONS_OK);
    let fn_len = unsafe { flen.assume_init() };
    let fout: Vec<u8> = fbuf[..fn_len]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(fout, b"Distance=2.5");

    // coerce with MaybeUninit: plain number succeeds, unit suffix without model_unit is refused
    let req = br#"{"name":"Distance","kind":"value","value_kind":"number","raw":"2.5"}"#;
    let mut cbuf = [MaybeUninit::<u8>::uninit(); 128];
    let mut clen = MaybeUninit::<usize>::uninit();
    let rc = unsafe {
        narwhal_pure_core_options_coerce(
            req.as_ptr(),
            req.len(),
            cbuf.as_mut_ptr().cast::<u8>(),
            cbuf.len(),
            clen.as_mut_ptr(),
        )
    };
    assert_eq!(rc, OPTIONS_OK);
    let cn_len = unsafe { clen.assume_init() };
    let cout: Vec<u8> = cbuf[..cn_len]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(
        std::str::from_utf8(&cout).unwrap(),
        r#"{"ok":true,"kind":"float","value":2.5}"#
    );

    let req_suffix = br#"{"name":"Radius","kind":"value","value_kind":"number","raw":"2.5cm"}"#;
    let mut sbuf = [MaybeUninit::<u8>::uninit(); 128];
    let mut slen = MaybeUninit::<usize>::uninit();
    let rc = unsafe {
        narwhal_pure_core_options_coerce(
            req_suffix.as_ptr(),
            req_suffix.len(),
            sbuf.as_mut_ptr().cast::<u8>(),
            sbuf.len(),
            slen.as_mut_ptr(),
        )
    };
    assert_eq!(rc, OPTIONS_OK);
    let sn_len = unsafe { slen.assume_init() };
    let sout: Vec<u8> = sbuf[..sn_len]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(
        std::str::from_utf8(&sout).unwrap(),
        r#"{"ok":false,"error":"Radius expects a number (got '2.5cm')"}"#
    );
}

#[test]
fn ffi_rejects_null_overlap_short_capacity_bad_utf8_and_bad_json_with_zero_writes() {
    // 1. parse_bool: null text with nonzero len, invalid UTF-8, overlap, bound -> zero writes
    let mut sentinel_i32: i32 = 0x5555_1234;
    assert_eq!(
        unsafe { narwhal_pure_core_options_parse_bool(std::ptr::null(), 3, &mut sentinel_i32) },
        OPTIONS_MALFORMED
    );
    assert_eq!(sentinel_i32, 0x5555_1234);

    let bad_utf8 = [0xffu8, 0xfe];
    assert_eq!(
        unsafe {
            narwhal_pure_core_options_parse_bool(
                bad_utf8.as_ptr(),
                bad_utf8.len(),
                &mut sentinel_i32,
            )
        },
        OPTIONS_MALFORMED
    );
    assert_eq!(sentinel_i32, 0x5555_1234);

    assert_eq!(
        unsafe {
            narwhal_pure_core_options_parse_bool(
                b"yes".as_ptr(),
                MAX_TEXT_BYTES + 1,
                &mut sentinel_i32,
            )
        },
        OPTIONS_BOUND
    );
    assert_eq!(sentinel_i32, 0x5555_1234);

    // Overlap: text aliases out_value
    let mut alias_word: i32 = 0x0073_6579; // "yes\0" on little-endian
    let rc = unsafe {
        narwhal_pure_core_options_parse_bool(
            (&alias_word as *const i32).cast::<u8>(),
            3,
            &mut alias_word,
        )
    };
    assert_eq!(rc, OPTIONS_MALFORMED);
    assert_eq!(alias_word, 0x0073_6579);

    // 2. format_bool: short capacity, null out with nonzero cap, null out_len, overlap -> zero writes
    let mut small = [0xAAu8; 2];
    let mut sentinel_len: usize = 999;
    assert_eq!(
        unsafe {
            narwhal_pure_core_options_format_bool(1, small.as_mut_ptr(), 2, &mut sentinel_len)
        },
        OPTIONS_SHORT_OUTPUT
    );
    assert_eq!(small, [0xAA, 0xAA]);
    assert_eq!(sentinel_len, 999);

    assert_eq!(
        unsafe {
            narwhal_pure_core_options_format_bool(1, std::ptr::null_mut(), 4, &mut sentinel_len)
        },
        OPTIONS_MALFORMED
    );
    assert_eq!(sentinel_len, 999);

    assert_eq!(
        unsafe {
            narwhal_pure_core_options_format_bool(
                1,
                small.as_mut_ptr(),
                MAX_OUT_BYTES + 1,
                &mut sentinel_len,
            )
        },
        OPTIONS_BOUND
    );
    assert_eq!(sentinel_len, 999);

    // 3. key_split: output-output overlap and input-output overlap -> zero writes
    let mut s = 77usize;
    let mut e = 88usize;
    let mut f = 99i32;
    assert_eq!(
        unsafe {
            narwhal_pure_core_options_key_split(
                b"Vertical".as_ptr(),
                8,
                b"V".as_ptr(),
                1,
                &mut s,
                &mut s as *mut usize,
                &mut f,
            )
        },
        OPTIONS_MALFORMED
    );
    assert_eq!((s, e, f), (77, 88, 99));

    assert_eq!(
        unsafe {
            narwhal_pure_core_options_key_split(
                bad_utf8.as_ptr(),
                2,
                b"V".as_ptr(),
                1,
                &mut s,
                &mut e,
                &mut f,
            )
        },
        OPTIONS_MALFORMED
    );
    assert_eq!((s, e, f), (77, 88, 99));

    // 4. coerce: malformed JSON, invalid UTF-8, short capacity, overlap, bound -> zero writes
    let mut out_buf = [0xCCu8; 64];
    let mut out_len: usize = 12345;
    for bad_json in [
        b"" as &[u8],
        b"{",
        b"{}",
        br#"{"name":"X","kind":"unknown","raw":"1"}"#,
        br#"{"name":"X","kind":"toggle","raw":"1","extra":1}"#,
        br#"{"name":"X","kind":"toggle","raw":"1"} trailing"#,
        &[0xff, 0xfe],
    ] {
        assert_eq!(
            unsafe {
                narwhal_pure_core_options_coerce(
                    bad_json.as_ptr(),
                    bad_json.len(),
                    out_buf.as_mut_ptr(),
                    out_buf.len(),
                    &mut out_len,
                )
            },
            OPTIONS_MALFORMED,
            "expected OPTIONS_MALFORMED for {bad_json:?}"
        );
        assert!(out_buf.iter().all(|&b| b == 0xCC));
        assert_eq!(out_len, 12345);
    }

    // Bound check on coerce
    let valid_req = br#"{"name":"Deformable","kind":"toggle","raw":"Yes"}"#;
    assert_eq!(
        unsafe {
            narwhal_pure_core_options_coerce(
                valid_req.as_ptr(),
                MAX_JSON_BYTES + 1,
                out_buf.as_mut_ptr(),
                out_buf.len(),
                &mut out_len,
            )
        },
        OPTIONS_BOUND
    );
    assert_eq!(out_len, 12345);

    // Short capacity on coerce -> zero writes
    let mut tiny = [0xDDu8; 4];
    assert_eq!(
        unsafe {
            narwhal_pure_core_options_coerce(
                valid_req.as_ptr(),
                valid_req.len(),
                tiny.as_mut_ptr(),
                tiny.len(),
                &mut out_len,
            )
        },
        OPTIONS_SHORT_OUTPUT
    );
    assert_eq!(tiny, [0xDD; 4]);
    assert_eq!(out_len, 12345);

    // Overlap: req_json aliases out
    let mut shared = valid_req.to_vec();
    shared.resize(128, 0);
    let orig_prefix = shared[..valid_req.len()].to_vec();
    assert_eq!(
        unsafe {
            narwhal_pure_core_options_coerce(
                shared.as_ptr(),
                valid_req.len(),
                shared.as_mut_ptr(),
                shared.len(),
                &mut out_len,
            )
        },
        OPTIONS_MALFORMED
    );
    assert_eq!(&shared[..valid_req.len()], orig_prefix.as_slice());
    assert_eq!(out_len, 12345);

    // Suppress unused import warning on options_coerce module alias
    let _ = options_coerce::format_bool(false);
}
