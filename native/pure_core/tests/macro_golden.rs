//! Both ORIGINAL Python engines captured together, no native-generated answers.
//! Fixed emitter-order JSON framing preserves original dict/tuple semantics.
//! Only fixture decoding here: no tokenizer/planner or JSON-parser dependency.
use narwhal_pure_core::{
    macro_parse::{narwhal_pure_core_macro_encode as encode, narwhal_pure_core_macro_size as size},
    macro_plan::narwhal_pure_core_macro_plan_checked as checked,
};
use std::{collections::BTreeMap, ptr::null_mut};
fn hex(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 2, 0);
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}
fn planner(text: &[u8], status: i32, payload: &[u8]) {
    let mut needed = -99;
    let query = unsafe { checked(text.as_ptr(), text.len(), null_mut(), 0, &mut needed) };
    assert_eq!(needed, payload.len() as i64);
    assert_eq!(query, if status == -5 { -5 } else { 1 });
    let mut out = vec![0xa5; payload.len() + 2];
    if !payload.is_empty() {
        needed = -99;
        assert_eq!(
            unsafe {
                checked(
                    text.as_ptr(),
                    text.len(),
                    out.as_mut_ptr(),
                    payload.len() - 1,
                    &mut needed,
                )
            },
            1
        );
        assert_eq!(needed, payload.len() as i64);
        assert!(out.iter().all(|v| *v == 0xa5));
    }
    needed = -99;
    assert_eq!(
        unsafe {
            checked(
                text.as_ptr(),
                text.len(),
                out.as_mut_ptr(),
                payload.len(),
                &mut needed,
            )
        },
        status
    );
    assert_eq!(needed, payload.len() as i64);
    assert_eq!(&out[..payload.len()], payload);
    assert_eq!(&out[payload.len()..], &[0xa5, 0xa5]);
}
#[test]
fn all_original_curated_seeded_unicode_casefold_long_and_first_errors() {
    assert_eq!(narwhal_pure_core::narwhal_pure_core_abi_version(), 1);
    let mut groups = BTreeMap::new();
    let mut modes = BTreeMap::new();
    let mut errors = BTreeMap::new();
    for (index, row) in include_str!("fixtures/macro_golden.txt")
        .lines()
        .enumerate()
    {
        let r: Vec<_> = row.split('|').collect();
        assert_eq!(r.len(), 10);
        assert_eq!(r[0].parse::<usize>().unwrap(), index);
        *groups.entry(r[1]).or_insert(0usize) += 1;
        *modes.entry((r[2], r[3])).or_insert(0usize) += 1;
        let text = hex(r[4]);
        let status: i32 = r[5].parse().unwrap();
        let payload = hex(r[6]);
        if r[2] == "T" {
            assert_eq!(status, 0);
            assert!(r[7..].iter().all(|s| s.is_empty()));
            let flag = r[3].parse().unwrap();
            assert_eq!(
                unsafe { size(text.as_ptr(), text.len(), flag) },
                payload.len() as i64,
                "case {}",
                r[0]
            );
            let mut out = vec![0xa5; payload.len() + 2];
            for capacity in [payload.len() - 1, payload.len() + 1] {
                assert_eq!(
                    unsafe { encode(text.as_ptr(), text.len(), flag, out.as_mut_ptr(), capacity) },
                    -3
                );
                assert!(out.iter().all(|v| *v == 0xa5));
            }
            assert_eq!(
                unsafe {
                    encode(
                        text.as_ptr(),
                        text.len(),
                        flag,
                        out.as_mut_ptr(),
                        payload.len(),
                    )
                },
                0
            );
            assert_eq!(
                &out[..payload.len()],
                &payload,
                "case {} origin {}",
                r[0],
                r[1]
            );
            assert_eq!(&out[payload.len()..], &[0xa5, 0xa5]);
        } else {
            assert_eq!((r[2], r[3]), ("P", "0"));
            if status != 0 {
                *errors.entry(status).or_insert(0usize) += 1;
                assert!(!hex(r[8]).is_empty());
                if status == -4 {
                    assert_eq!(r[7], "NonNestableCommandError");
                    assert!(!hex(r[9]).is_empty());
                } else {
                    assert_eq!(status, -5);
                    assert_eq!(r[7], "MacroPlanError");
                    assert!(payload.is_empty() && r[9].is_empty());
                }
            } else {
                assert!(r[7..].iter().all(|s| s.is_empty()));
            }
            planner(&text, status, &payload);
        }
    }
    assert_eq!(groups.values().sum::<usize>(), 6573);
    assert_eq!(modes[&("T", "0")], 2191);
    assert_eq!(modes[&("T", "1")], 2191);
    assert_eq!(modes[&("P", "0")], 2191);
    for (name, count) in [
        ("option_cancel18", 36),
        ("token_owned_STANDARD", 138),
        ("token_owned_ADVERSARIAL", 48),
        ("token_owned_EMPTY_NAME_OPTIONS", 12),
        ("token_owned_UNICODE_ALPHA_BOUNDARY", 12),
        ("token_owned_UNICODE_WS_BOUNDARY", 12),
        ("token_owned_TEXT_CANCEL", 12),
        ("token_owned_LONG_MACRO", 3),
        ("token_owned_BIG_MACRO", 3),
        ("token_owned_seeded", 1200),
        ("plan_owned_test_complete_independent_corpus", 300),
        ("plan_owned_test_seeded_and_long_macros", 4509),
    ] {
        assert_eq!(groups[name], count, "{name}");
    }
    assert_eq!(errors[&-4], 577);
    assert_eq!(errors[&-5], 496);
    assert_eq!(modes[&("P", "0")] - errors.values().sum::<usize>(), 1118);
}
#[test]
fn original_byte_limit_and_utf8_refusals_no_partial_writes() {
    let fixture = include_str!("fixtures/macro_limits.txt");
    assert_eq!(fixture.lines().count(), 6);
    for row in fixture.lines() {
        let r: Vec<_> = row.split('|').collect();
        assert_eq!(r.len(), 6);
        let mut text = hex(r[2]).repeat(r[3].parse().unwrap());
        text.extend(hex(r[4]));
        let expected: i32 = r[5].parse().unwrap();
        let mut out = [0xa5; 64];
        let mut needed = -99;
        if r[0] == "T" {
            let flag = r[1].parse().unwrap();
            assert_eq!(
                unsafe { size(text.as_ptr(), text.len(), flag) },
                expected as i64
            );
            assert_eq!(
                unsafe { encode(text.as_ptr(), text.len(), flag, out.as_mut_ptr(), out.len()) },
                expected
            );
        } else {
            assert_eq!(
                unsafe {
                    checked(
                        text.as_ptr(),
                        text.len(),
                        out.as_mut_ptr(),
                        out.len(),
                        &mut needed,
                    )
                },
                expected
            );
            assert_eq!(needed, 0);
        }
        assert_eq!(out, [0xa5; 64]);
    }
    assert_eq!(include_str!("fixtures/macro_host.txt").lines().count(), 606);
}
#[test]
fn raw_transport_and_typed_refusal_contract() {
    let mut out = [0xa5; 64];
    let mut needed = 123;
    assert_eq!(
        unsafe { checked(std::ptr::null(), 1, out.as_mut_ptr(), 64, &mut needed) },
        -1
    );
    assert_eq!(needed, 0);
    assert_eq!(out, [0xa5; 64]);
    assert_eq!(
        unsafe { checked(b"_Zoom".as_ptr(), 5, out.as_mut_ptr(), 64, null_mut()) },
        -1
    );
    assert_eq!(
        unsafe { encode(b"_Zoom".as_ptr(), 5, 0, null_mut(), unsafe_size_zoom()) },
        -1
    );
    assert_eq!(unsafe { size(std::ptr::null(), 1, 0) }, -1);
    planner(b"'_Box", -4, b"\"Box\"");
    planner(b"=value", -5, b"");
    planner(b"=value '_Box", -5, b"");
    planner(b"'_Box =value", -4, b"\"Box\"");
}
fn unsafe_size_zoom() -> usize {
    unsafe { size(b"_Zoom".as_ptr(), 5, 0) as usize }
}

#[test]
fn option_cancel18_original_oracle_witnesses() {
    let mut count = 0;
    for row in include_str!("fixtures/macro_golden.txt").lines() {
        let r: Vec<_> = row.split('|').collect();
        if r[1] != "option_cancel18" {
            continue;
        }
        let text = hex(r[4]);
        let payload = hex(r[6]);
        if r[2] == "T" {
            let flag = r[3].parse().unwrap();
            let mut out = vec![0xa5; payload.len()];
            assert_eq!(
                unsafe { size(text.as_ptr(), text.len(), flag) },
                payload.len() as i64,
                "original oracle {} lossless={flag}",
                String::from_utf8_lossy(&text)
            );
            assert_eq!(
                unsafe { encode(text.as_ptr(), text.len(), flag, out.as_mut_ptr(), out.len()) },
                0
            );
            assert_eq!(out, payload);
        } else {
            planner(&text, r[5].parse().unwrap(), &payload);
        }
        count += 1;
    }
    assert_eq!(count, 36);
}

fn tokenize_json(text: &str, lossless: bool) -> String {
    let bytes = text.as_bytes();
    let flag = u8::from(lossless);
    let len = unsafe { size(bytes.as_ptr(), bytes.len(), flag) };
    assert!(len >= 0, "tokenize size failed ({len}) for {text:?}");
    let mut out = vec![0u8; len as usize];
    let rc = unsafe {
        encode(
            bytes.as_ptr(),
            bytes.len(),
            flag,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(rc, 0, "tokenize encode failed ({rc}) for {text:?}");
    String::from_utf8(out).expect("utf-8 json")
}

fn plan_checked_result(text: &str) -> (i32, String) {
    let bytes = text.as_bytes();
    let mut needed = -99i64;
    let query = unsafe { checked(bytes.as_ptr(), bytes.len(), null_mut(), 0, &mut needed) };
    if query == -5 {
        assert_eq!(needed, 0);
        return (-5, String::new());
    }
    assert_eq!(
        query, 1,
        "unexpected size query status {query} for {text:?}"
    );
    let mut out = vec![0u8; needed as usize];
    let status = unsafe {
        checked(
            bytes.as_ptr(),
            bytes.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut needed,
        )
    };
    assert_eq!(needed, out.len() as i64);
    (status, String::from_utf8(out).expect("utf-8 json"))
}

#[test]
fn macro_host_fixture_all_string_rows_match_abi() {
    let mut tok_rows = 0usize;
    let mut plan_ok_rows = 0usize;
    let mut plan_refusal_rows = 0usize;
    for (idx, line) in include_str!("fixtures/macro_host.txt").lines().enumerate() {
        let r: Vec<_> = line.split('|').collect();
        assert_eq!(r.len(), 8, "macro_host line {idx}");
        if !r[2].starts_with('S') {
            continue;
        }
        let text = hex(&r[2][1..]);
        let status: i32 = r[3].parse().unwrap();
        let payload = hex(r[4]);
        if r[0] == "T" {
            if status != 0 {
                continue;
            }
            let flag: u8 = r[1].parse().unwrap();
            let got_size = unsafe { size(text.as_ptr(), text.len(), flag) };
            assert_eq!(got_size, payload.len() as i64, "macro_host line {idx}");
            let mut out = vec![0xa5; payload.len() + 2];
            assert_eq!(
                unsafe {
                    encode(
                        text.as_ptr(),
                        text.len(),
                        flag,
                        out.as_mut_ptr(),
                        payload.len(),
                    )
                },
                0,
                "macro_host line {idx}"
            );
            assert_eq!(&out[..payload.len()], &payload, "macro_host line {idx}");
            assert_eq!(&out[payload.len()..], &[0xa5, 0xa5]);
            tok_rows += 1;
        } else {
            assert_eq!((r[0], r[1]), ("P", "0"));
            if status == -2 {
                // Unpaired surrogate / non-UTF-8 input captured from Python host.
                let mut needed = -99i64;
                let mut out = [0xa5; 16];
                assert_eq!(
                    unsafe {
                        checked(
                            text.as_ptr(),
                            text.len(),
                            out.as_mut_ptr(),
                            out.len(),
                            &mut needed,
                        )
                    },
                    -2,
                    "macro_host line {idx}"
                );
                assert_eq!(needed, 0);
                assert_eq!(out, [0xa5; 16]);
                continue;
            }
            if status == 0 {
                plan_ok_rows += 1;
            } else {
                plan_refusal_rows += 1;
                if status == -4 {
                    assert_eq!(r[5], "NonNestableCommandError");
                    let name = String::from_utf8(hex(r[7])).unwrap();
                    assert_eq!(
                        String::from_utf8(payload.clone()).unwrap(),
                        format!("\"{name}\"")
                    );
                } else {
                    assert_eq!(status, -5);
                    assert_eq!(r[5], "MacroPlanError");
                    assert!(payload.is_empty());
                }
            }
            planner(&text, status, &payload);
        }
    }
    assert!(tok_rows >= 300, "unexpected tok_rows={tok_rows}");
    assert!(
        plan_ok_rows >= 100,
        "unexpected plan_ok_rows={plan_ok_rows}"
    );
    assert_eq!(plan_refusal_rows, 62);
}

#[test]
fn macro_documented_examples_flags_quotes_comments_and_text_cancel() {
    assert_eq!(
        tokenize_json("! _Line _Pause 0,0 _Enter", false),
        r#"[{"kind":"cancel"},{"kind":"command","name":"Line","dash":false,"underscore":true,"transparent":false},{"kind":"pause"},{"kind":"text","value":"0,0"},{"kind":"enter"}]"#
    );
    assert_eq!(
        tokenize_json("-_SetDisplayMode _Mode=_Shaded", false),
        r#"[{"kind":"command","name":"SetDisplayMode","dash":true,"underscore":true,"transparent":false},{"kind":"option","name":"Mode","value":"Shaded"}]"#
    );
    assert_eq!(
        tokenize_json("'_Zoom", false),
        r#"[{"kind":"command","name":"Zoom","dash":false,"underscore":true,"transparent":true}]"#
    );
    assert_eq!(
        tokenize_json("!&_Delete", false),
        r#"[{"kind":"cancel"},{"kind":"command","name":"Delete","dash":false,"underscore":true,"transparent":false,"history_lock_off":true}]"#
    );
    assert_eq!(
        tokenize_json("*_Circle", false),
        r#"[{"kind":"command","name":"Circle","dash":false,"underscore":true,"transparent":false,"repeat":true}]"#
    );
    assert_eq!(
        tokenize_json("~_Circle", false),
        r#"[{"kind":"command","name":"Circle","dash":false,"underscore":true,"transparent":false,"suppress_options":true}]"#
    );
    assert_eq!(
        tokenize_json("#Circle", false),
        r#"[{"kind":"command","name":"Circle","dash":false,"underscore":false,"transparent":false,"history_on":true}]"#
    );
    assert_eq!(
        tokenize_json("%Circle", false),
        r#"[{"kind":"command","name":"Circle","dash":false,"underscore":false,"transparent":false,"history_off":true}]"#
    );
    // Flagged word starting with a digit stays text; '=' makes an option.
    assert_eq!(
        tokenize_json("_3Point", false),
        r#"[{"kind":"text","value":"_3Point"}]"#
    );
    assert_eq!(
        tokenize_json("-15,0,0", false),
        r#"[{"kind":"text","value":"-15,0,0"}]"#
    );
    assert_eq!(
        tokenize_json("_Points=10", false),
        r#"[{"kind":"option","name":"Points","value":"10"}]"#
    );
    // Quotes, option values, comments, specials, and standalone '!'.
    assert_eq!(
        tokenize_json(r#"_-SelName "Table 01""#, false),
        r#"[{"kind":"command","name":"SelName","dash":true,"underscore":true,"transparent":false},{"kind":"text","value":"Table 01"}]"#
    );
    assert_eq!(
        tokenize_json(r#"_Mode="Shaded""#, false),
        r#"[{"kind":"option","name":"Mode","value":"Shaded"}]"#
    );
    assert_eq!(
        tokenize_json("_Line 0,0,0 pause ;15,0,0", false),
        r#"[{"kind":"command","name":"Line","dash":false,"underscore":true,"transparent":false},{"kind":"text","value":"0,0,0"},{"kind":"pause"}]"#
    );
    assert_eq!(
        tokenize_json("; This is a test macro\n_Circle 0,0,0 15", false),
        r#"[{"kind":"command","name":"Circle","dash":false,"underscore":true,"transparent":false},{"kind":"text","value":"0,0,0"},{"kind":"text","value":"15"}]"#
    );
    for (src, kind) in [
        ("_Pause", "pause"),
        ("_MultiPause", "pause"),
        ("_Enter", "enter"),
        ("_EnterEnd", "enter"),
    ] {
        assert_eq!(
            tokenize_json(src, false),
            format!(r#"[{{"kind":"{kind}"}}]"#)
        );
    }
    for name in ["NoEcho", "Echo", "SetRedrawOff", "SetRedrawOn", "Run"] {
        assert_eq!(
            tokenize_json(name, false),
            format!(
                r#"[{{"kind":"command","name":"{name}","dash":false,"underscore":false,"transparent":false}}]"#
            )
        );
    }
    assert_eq!(tokenize_json("", false), "[]");
    assert_eq!(tokenize_json("   \n\t ", false), "[]");
    assert_eq!(tokenize_json("!", false), r#"[{"kind":"cancel"}]"#);
    assert_eq!(
        tokenize_json("!_Move", false),
        r#"[{"kind":"cancel"},{"kind":"command","name":"Move","dash":false,"underscore":true,"transparent":false}]"#
    );
    // Leading '!' non-commands remain text with no spurious cancel.
    for text in ["!123", "!3Point", "!&", "!-15"] {
        assert_eq!(
            tokenize_json(text, false),
            format!(r#"[{{"kind":"text","value":"{text}"}}]"#)
        );
    }
}

#[test]
fn macro_plan_documented_contract_casefold_and_raw_abi() {
    let (status, json) = plan_checked_result("! '-_Zoom");
    assert_eq!(status, 0);
    assert_eq!(
        json,
        r#"[{"action":"cancel","prefixes":["!"]},{"action":"command","name":"Zoom","prefixes":["'","-","_"],"dash":true,"underscore":true,"transparent":true}]"#
    );
    let (status, json) = plan_checked_result("'_Zoom '_CPlane");
    assert_eq!(status, 0);
    assert!(json.contains(r#""name":"Zoom""#) && json.contains(r#""name":"CPlane""#));

    let (status, json) = plan_checked_result("_Pause _MultiPause _Enter _EnterEnd");
    assert_eq!(status, 0);
    assert_eq!(
        json,
        r#"[{"action":"pause","special":"Pause","prefixes":["_"]},{"action":"pause","special":"MultiPause","prefixes":["_"]},{"action":"enter","special":"Enter","prefixes":["_"]},{"action":"enter","special":"EnterEnd","prefixes":["_"]}]"#
    );

    let (status, json) = plan_checked_result(r#"_-_SetDisplayMode _Mode=_Shaded "My Mode""#);
    assert_eq!(status, 0);
    assert_eq!(
        json,
        r#"[{"action":"command","name":"SetDisplayMode","prefixes":["_","-","_"],"dash":true,"underscore":true,"transparent":false},{"action":"option","name":"Mode","value":"Shaded","prefixes":["_"]},{"action":"text","value":"My Mode"}]"#
    );

    // Unicode casefold transparent nestable commands.
    for text in [
        "'_ſnap",
        "'_selcroßing",
        "'_selcroẞing",
        "'_curvaturegraphoﬀ",
    ] {
        let (status, json) = plan_checked_result(text);
        assert_eq!(status, 0, "casefold accept {text}");
        assert!(json.contains(r#""transparent":true"#), "casefold {text}");
    }

    // Typed refusals and first-error order.
    assert_eq!(plan_checked_result("'_Box"), (-4, r#""Box""#.to_string()));
    assert_eq!(
        plan_checked_result("'_Circle 5,5 10"),
        (-4, r#""Circle""#.to_string())
    );
    assert_eq!(plan_checked_result("=value"), (-5, String::new()));
    assert_eq!(plan_checked_result("_Zoom =value"), (-5, String::new()));
    assert_eq!(plan_checked_result("=value '_Box"), (-5, String::new()));
    assert_eq!(
        plan_checked_result("'_Box =value"),
        (-4, r#""Box""#.to_string())
    );

    // Invalid UTF-8 raw ABI refusal leaves output untouched.
    let mut out = [0xa5u8; 32];
    let mut needed = -1i64;
    let bad = [0xffu8];
    assert_eq!(
        unsafe {
            checked(
                bad.as_ptr(),
                bad.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut needed,
            )
        },
        -2
    );
    assert_eq!(needed, 0);
    assert_eq!(out, [0xa5u8; 32]);
}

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
    let bit_len = (data.len() as u64) * 8;
    let mut buf = Vec::with_capacity((data.len() + 9 + 63) & !63);
    buf.extend_from_slice(data);
    buf.push(0x80);
    while (buf.len() % 64) != 56 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in buf.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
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
    let mut hex_out = String::with_capacity(64);
    for word in h {
        hex_out.push_str(&format!("{word:08x}"));
    }
    hex_out
}

fn canonical_lf_bytes(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for line in text.lines() {
        out.extend_from_slice(line.as_bytes());
        out.push(b'\n');
    }
    out
}

fn verify_fixture_pin(
    name: &str,
    text: &str,
    expected_rows: usize,
    expected_fields: usize,
    expected_sha256: &str,
) -> Result<(), String> {
    let mut rows = 0usize;
    for (idx, line) in text.lines().enumerate() {
        let fields = line.split('|').count();
        if fields != expected_fields {
            return Err(format!(
                "{name} row {idx}: expected {expected_fields} fields, got {fields}"
            ));
        }
        rows += 1;
    }
    if rows != expected_rows {
        return Err(format!("{name}: expected {expected_rows} rows, got {rows}"));
    }
    let got_hash = sha256_hex(&canonical_lf_bytes(text));
    if got_hash != expected_sha256 {
        return Err(format!(
            "{name}: expected sha256 {expected_sha256}, got {got_hash}"
        ));
    }
    Ok(())
}

#[test]
fn test_11_fixture_pins_counts_schema_hashes_and_rejects_edits() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let golden = include_str!("fixtures/macro_golden.txt");
    let limits = include_str!("fixtures/macro_limits.txt");
    let host = include_str!("fixtures/macro_host.txt");

    verify_fixture_pin(
        "macro_golden.txt",
        golden,
        6573,
        10,
        "b96dfb60abf3c6f4f7b494dfb5d4237f1c469d3d34bc17f97526e5c9e3c811b7",
    )
    .expect("tracked macro_golden.txt pin must match");
    verify_fixture_pin(
        "macro_limits.txt",
        limits,
        6,
        6,
        "d02d624d7f0533f4cd43e1824d39266efa2f83efb4747ba9adb6f3c368a461ce",
    )
    .expect("tracked macro_limits.txt pin must match");
    verify_fixture_pin(
        "macro_host.txt",
        host,
        606,
        8,
        "c17fdedeb53c653575dda0a34135761b00b53ed6f9d33dd63af8a577087da50a",
    )
    .expect("tracked macro_host.txt pin must match");

    // Truncated copy must fail calibration.
    let truncated: String = limits.lines().take(5).map(|l| format!("{l}\n")).collect();
    assert!(
        verify_fixture_pin(
            "macro_limits.txt (truncated)",
            &truncated,
            6,
            6,
            "d02d624d7f0533f4cd43e1824d39266efa2f83efb4747ba9adb6f3c368a461ce",
        )
        .is_err(),
        "truncated fixture must fail calibration"
    );

    // Same row count and schema, edited byte must fail hash calibration.
    let edited = limits.replacen("-2", "-3", 1);
    assert_ne!(edited, limits);
    assert!(
        verify_fixture_pin(
            "macro_limits.txt (edited)",
            &edited,
            6,
            6,
            "d02d624d7f0533f4cd43e1824d39266efa2f83efb4747ba9adb6f3c368a461ce",
        )
        .is_err(),
        "edited fixture must fail hash calibration"
    );

    // Schema-broken copy (extra pipe column) must fail schema calibration.
    let broken_schema = format!("{limits}|extra\n");
    assert!(
        verify_fixture_pin(
            "macro_limits.txt (schema)",
            &broken_schema,
            6,
            6,
            "d02d624d7f0533f4cd43e1824d39266efa2f83efb4747ba9adb6f3c368a461ce",
        )
        .is_err(),
        "schema-broken fixture must fail calibration"
    );
}

#[test]
fn test_11_string_planner_literal_prefixes_empty_and_long_rows() {
    // Literal controls retired from spike/test_native_macro_plan.py L118-146.
    planner(b"", 0, b"[]");
    planner(
        b"_Line",
        0,
        br#"[{"action":"command","name":"Line","prefixes":["_"],"dash":false,"underscore":true,"transparent":false}]"#,
    );
    planner(
        b"! '-_Zoom",
        0,
        br#"[{"action":"cancel","prefixes":["!"]},{"action":"command","name":"Zoom","prefixes":["'","-","_"],"dash":true,"underscore":true,"transparent":true}]"#,
    );
    planner(
        "'_ſnap".as_bytes(),
        0,
        r#"[{"action":"command","name":"ſnap","prefixes":["'","_"],"dash":false,"underscore":true,"transparent":true}]"#
            .as_bytes(),
    );

    // Repeated multi-action macro preserving literal prefix tuples on every action.
    let long_macro = "! _Line _Pause 0,0 _Enter ".repeat(8);
    let long_macro = long_macro.trim();
    let unit = concat!(
        r#"{"action":"cancel","prefixes":["!"]},"#,
        r#"{"action":"command","name":"Line","prefixes":["_"],"dash":false,"underscore":true,"transparent":false},"#,
        r#"{"action":"pause","special":"Pause","prefixes":["_"]},"#,
        r#"{"action":"text","value":"0,0"},"#,
        r#"{"action":"enter","special":"Enter","prefixes":["_"]}"#,
    );
    let expected_long = format!("[{}]", [unit; 8].join(","));
    planner(long_macro.as_bytes(), 0, expected_long.as_bytes());

    // Over-ceiling (>4096-byte first-read buffer) macro: verifies two-pass size query and exact payload.
    let over_ceiling = "_Line ".repeat(1000);
    let line_unit = r#"{"action":"command","name":"Line","prefixes":["_"],"dash":false,"underscore":true,"transparent":false}"#;
    let expected_over = format!("[{}]", vec![line_unit; 1000].join(","));
    assert!(
        expected_over.len() > 4096,
        "over-ceiling control must exceed the 4096-byte first-read buffer"
    );
    planner(over_ceiling.as_bytes(), 0, expected_over.as_bytes());
}

#[test]
fn test_11_checked_planner_four_source_error_order_controls() {
    // Four independent source controls from spike/test_native_macro_plan.py L153-162:
    //   transparent Box           => (-4, "Box")
    //   =value                    => (-5, None)
    //   =value followed by Box    => (-5, None)
    //   Box followed by =value    => (-4, "Box")
    let controls: [(&str, i32, &str); 4] = [
        ("'_Box", -4, r#""Box""#),
        ("=value", -5, ""),
        ("=value '_Box", -5, ""),
        ("'_Box =value", -4, r#""Box""#),
    ];
    for (text, expected_status, expected_payload) in controls {
        planner(
            text.as_bytes(),
            expected_status,
            expected_payload.as_bytes(),
        );
        let (status, payload) = plan_checked_result(text);
        assert_eq!(
            (status, payload.as_str()),
            (expected_status, expected_payload),
            "checked planner error-order control failed for {text:?}"
        );
    }
}
