//! Protocol, golden-fixture, security-bound, and FFI safety tests for clipboard_envelope ABI1.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use flate2::{Compression, write::ZlibEncoder};
use narwhal_application_core::clipboard_envelope::{
    self, FORMAT, PREFIX, VERSION, decode_envelope, decode_envelope_with_limit, encode_envelope,
};
use narwhal_application_core::{narwhal_clipboard_envelope_abi, narwhal_clipboard_envelope_json};
use serde_json::{Value, json};
use std::io::Write;
use std::mem::MaybeUninit;

/// Golden fixture produced by the unmodified Python encoder
/// (`narwhal3d/document_clipboard.py::encode_fragment`) at upstream commit `dbd19c2e`.
///
/// Provenance command (run on commit `dbd19c2e` before modifying `narwhal3d/document_clipboard.py`):
///   python -c "... dc.encode_fragment(file, [obj]) ..."
/// with 1 object ("Part", layer:1, material:0, group:0, all 8 ObjectAttributes fields including
/// ObjectColorSource/ObjectMode/ObjectMaterialSource enums, user_strings=[["object-key","object-value"]]),
/// 2 layers (layer:1 -> parent layer:0 -> material:0), 1 material, 1 group.
const GOLDEN_PYTHON_ENVELOPE_DBD19C2E: &str = "application/x-narwhal3d-document-fragment;version=1+zlib+base64,eNqlU8FqwzAM/Rdda0PSUhi57jRYt8FglxKKE7upV8cuTtytlPz7ZDdJk7G2G9NJkZ/0nl/kI6yNLVkNCWhmPzZMzTjlJnel0DVdW1b4BAgU1rhdBcnxlCWRT5nNN3IvZryE5C4iwFnNcNIkQKIJtm2l5lgJBfw0O6G1sxkOojGBvbCVNBqSOMJoGgKKHbDmZ4dsRHONMaCHjKFwk5EA3l1YyRS2dCmSEtgx6y+eaKdUpyuJ/6Im/pcaz3tW0bvRDEDBpoHoK4I61NChnusXv8Vk7yKv8XiJHHVtZeZqEfjXUigesnujjH01zubBG6EdioDn0Dk8w/lMOcTEOPjR3+tBc/GJ3wQWraa2Ep0rFwZ/Ox7NXhj+Q4MvjmBPrMQMXpj1ez7Qi7eNYzKdktmMTOfzlMCbrGSmEL1G9wX2ukrYVYV+6MKbs2yNoltxgM41euJKU8QXwpSitoerjwcxo7fT9dxen+6RLvtHmrar269QDJd3vgomrqRnZW3QDIPmGJRjUDEIaNKhiOYLl3tp6Q==";

const GOLDEN_PYTHON_JSON_DBD19C2E: &str = r#"{"format":"narwhal3d-document-fragment","groups":{"group:0":{"archive3dm":80,"data":"+group0+","kind":"group","opennurbs":-1,"version":10000}},"layers":{"layer:0":{"archive":{"archive3dm":80,"data":"+layer0+","kind":"layer","opennurbs":-1,"version":10000},"material":"material:0","parent":null},"layer:1":{"archive":{"archive3dm":80,"data":"+layer1+","kind":"layer","opennurbs":-1,"version":10000},"material":null,"parent":"layer:0"}},"materials":{"material:0":{"archive3dm":80,"data":"+material0+","kind":"material","opennurbs":-1,"version":10000}},"objects":[{"attributes":{"fields":{"ColorSource":{"enum":"ObjectColorSource","value":1},"LayerIndex":1,"MaterialIndex":0,"MaterialSource":{"enum":"ObjectMaterialSource","value":1},"Mode":{"enum":"ObjectMode","value":1},"Name":"Part","ObjectColor":[11,22,33,255],"Visible":false},"user_strings":[["object-key","object-value"]]},"geometry":{"archive3dm":80,"data":"+geom0+","kind":"geometry","opennurbs":-1,"version":10000},"groups":["group:0"],"layer":"layer:1","material":"material:0","source_id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"}],"version":1}"#;

fn pack_raw_json(value: &Value) -> String {
    let raw = serde_json::to_vec(value).expect("serialize test json");
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&raw).expect("write zlib");
    let compressed = enc.finish().expect("finish zlib");
    format!("{PREFIX}{}", BASE64_STANDARD.encode(&compressed))
}

fn call_ffi(request: &[u8], capacity: usize) -> (isize, Vec<u8>) {
    let mut out = vec![MaybeUninit::<u8>::uninit(); capacity];
    let n = unsafe {
        narwhal_clipboard_envelope_json(
            request.as_ptr(),
            request.len(),
            out.as_mut_ptr().cast::<u8>(),
            capacity,
        )
    };
    if n >= 0 && (n as usize) <= capacity {
        let len = n as usize;
        let bytes: Vec<u8> = out[..len]
            .iter()
            .map(|slot| unsafe { slot.assume_init() })
            .collect();
        (n, bytes)
    } else {
        (n, Vec::new())
    }
}

fn call_ffi_json(request: &Value) -> Value {
    let input = serde_json::to_vec(request).expect("serialize request");
    let (n, bytes) = call_ffi(&input, 16 * 1024);
    assert!(n > 0, "expected positive reply length, got {n}");
    let bytes = if (n as usize) > bytes.len() {
        let (n2, resized) = call_ffi(&input, n as usize);
        assert_eq!(n2, n);
        resized
    } else {
        bytes
    };
    serde_json::from_slice(&bytes).expect("valid json reply")
}

fn fixture_payload() -> Value {
    serde_json::from_str(GOLDEN_PYTHON_JSON_DBD19C2E).expect("golden json")
}

#[test]
fn golden_python_fixture_decodes_identically() {
    let expected: Value = fixture_payload();
    let decoded = decode_envelope(GOLDEN_PYTHON_ENVELOPE_DBD19C2E)
        .expect("golden Python fixture must decode cleanly");
    assert_eq!(decoded, expected);

    // Also verify via C ABI.
    let reply = call_ffi_json(&json!({
        "op": "decode",
        "text": GOLDEN_PYTHON_ENVELOPE_DBD19C2E,
    }));
    assert_eq!(reply["status"], "ok");
    assert_eq!(reply["document"], expected);
}

#[test]
fn round_trip_fixture_fragment() {
    let expected = fixture_payload();
    let encoded = encode_envelope(
        expected["objects"].clone(),
        expected["layers"].clone(),
        expected["materials"].clone(),
        expected["groups"].clone(),
    )
    .expect("encode fixture");
    assert!(encoded.starts_with(PREFIX));
    let decoded = decode_envelope(&encoded).expect("decode round-trip");
    assert_eq!(decoded, expected);

    // Also verify round-trip through C ABI.
    let enc_reply = call_ffi_json(&json!({
        "op": "encode",
        "objects": expected["objects"],
        "layers": expected["layers"],
        "materials": expected["materials"],
        "groups": expected["groups"],
    }));
    assert_eq!(enc_reply["status"], "ok");
    let text = enc_reply["text"].as_str().expect("encoded text");
    assert!(text.starts_with(PREFIX));
    let dec_reply = call_ffi_json(&json!({
        "op": "decode",
        "text": text,
    }));
    assert_eq!(dec_reply["status"], "ok");
    assert_eq!(dec_reply["document"], expected);
}

/// Extra top-level keys (the native host's lossless payload) travel beside the format's
/// own and never replace one of them.
#[test]
fn extra_keys_travel_and_reserved_keys_are_refused() {
    let expected = fixture_payload();
    let tables = || {
        (
            expected["objects"].clone(),
            expected["layers"].clone(),
            expected["materials"].clone(),
            expected["groups"].clone(),
        )
    };
    let mut extra = serde_json::Map::new();
    extra.insert("narwhal".into(), json!("payload"));
    let (o, l, m, g) = tables();
    let text = clipboard_envelope::encode_envelope_with(o, l, m, g, extra).expect("encode");
    let mut decoded = decode_envelope(&text).expect("decode");
    assert_eq!(decoded["narwhal"], "payload");
    decoded.as_object_mut().unwrap().remove("narwhal");
    assert_eq!(decoded, expected, "the format's own keys unchanged");
    for key in ["format", "objects", "version"] {
        let mut extra = serde_json::Map::new();
        extra.insert(key.into(), json!(2));
        let (o, l, m, g) = tables();
        let e = clipboard_envelope::encode_envelope_with(o, l, m, g, extra).unwrap_err();
        assert_eq!(e.code, "reserved_key", "{key}");
    }
}

#[test]
fn wrong_prefix_is_refused_by_name() {
    for bad in [
        "",
        "ordinary clipboard text",
        "application/x-narwhal3d-document-fragment;version=2+zlib+base64,eJw=",
        "application/octet-stream,",
    ] {
        let err = decode_envelope(bad).expect_err("wrong prefix must fail");
        assert_eq!(err.code, "wrong_prefix");
        assert!(err.message.contains("text and images are not implemented"));
    }
}

#[test]
fn unknown_version_is_refused_by_name() {
    for bad_version in [json!(2), json!(0), json!("1"), json!(true), Value::Null] {
        let mut doc = fixture_payload();
        doc["version"] = bad_version;
        let text = pack_raw_json(&doc);
        let err = decode_envelope(&text).expect_err("unknown version must fail");
        assert_eq!(err.code, "unsupported_version");
        assert!(err.message.contains("is not supported"));
    }
}

#[test]
fn truncated_and_invalid_base64_is_refused_by_name() {
    let valid_b64 = &GOLDEN_PYTHON_ENVELOPE_DBD19C2E[PREFIX.len()..];
    let truncated = format!("{PREFIX}{}", &valid_b64[..valid_b64.len() - 3]);
    for bad in [
        format!("{PREFIX}not-base64"),
        format!("{PREFIX}!!!@@@###"),
        format!("{PREFIX}eJw\n"),
        format!("{PREFIX}é"),
        truncated,
    ] {
        let err = decode_envelope(&bad).expect_err("invalid base64 must fail");
        assert_eq!(err.code, "invalid_base64");
        assert!(
            err.message
                .contains("malformed Narwhal3D document fragment")
        );
    }
}

#[test]
fn zlib_bomb_is_refused_before_unbounded_allocation() {
    // 8 MiB of zeros compresses to ~8 KiB with zlib (1000:1 bomb ratio).
    let bomb_raw = vec![0u8; 8 * 1024 * 1024];
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&bomb_raw).expect("compress bomb");
    let compressed = enc.finish().expect("finish bomb");
    assert!(
        compressed.len() < 32 * 1024,
        "bomb payload should stay tiny compressed"
    );
    let bomb_text = format!("{PREFIX}{}", BASE64_STANDARD.encode(&compressed));

    // With a 64 KiB cap, streaming take(limit + 1) refuses immediately with `too_large`
    // without ever allocating 8 MiB.
    let err =
        decode_envelope_with_limit(&bomb_text, 64 * 1024).expect_err("zlib bomb must be refused");
    assert_eq!(err.code, "too_large");
    assert!(err.message.contains("too large"));

    // Also verify via C ABI with max_uncompressed_bytes.
    let reply = call_ffi_json(&json!({
        "op": "decode",
        "text": bomb_text,
        "max_uncompressed_bytes": 65536,
    }));
    assert_eq!(reply["status"], "error");
    assert_eq!(reply["code"], "too_large");
}

#[test]
fn truncated_zlib_and_trailing_garbage_are_refused() {
    let raw = serde_json::to_vec(&fixture_payload()).unwrap();
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&raw).unwrap();
    let compressed = enc.finish().unwrap();

    // Truncated zlib stream.
    let truncated_zlib = format!(
        "{PREFIX}{}",
        BASE64_STANDARD.encode(&compressed[..compressed.len() - 6])
    );
    let err = decode_envelope(&truncated_zlib).expect_err("truncated zlib must fail");
    assert_eq!(err.code, "malformed_zlib");

    // Trailing unused bytes after valid zlib EOF.
    let mut with_trailing = compressed.clone();
    with_trailing.extend_from_slice(b"junk");
    let trailing_text = format!("{PREFIX}{}", BASE64_STANDARD.encode(&with_trailing));
    let err2 = decode_envelope(&trailing_text).expect_err("trailing bytes must fail");
    assert_eq!(err2.code, "malformed_zlib");
}

#[test]
fn schema_and_layer_cycle_validation() {
    // Wrong format.
    let mut wrong_fmt = fixture_payload();
    wrong_fmt["format"] = json!("other-format");
    assert_eq!(
        decode_envelope(&pack_raw_json(&wrong_fmt))
            .unwrap_err()
            .code,
        "wrong_format"
    );

    // Empty objects.
    let mut empty_objs = fixture_payload();
    empty_objs["objects"] = json!([]);
    assert_eq!(
        decode_envelope(&pack_raw_json(&empty_objs))
            .unwrap_err()
            .code,
        "empty_objects"
    );

    // Layer parent cycle.
    let mut cyclic = fixture_payload();
    cyclic["layers"]["layer:0"]["parent"] = json!("layer:1");
    let err = decode_envelope(&pack_raw_json(&cyclic)).expect_err("cycle must fail");
    assert_eq!(err.code, "layer_parent_cycle");
    assert!(err.message.contains("parent cycle"));

    // Missing layer reference from object.
    let mut missing_layer = fixture_payload();
    missing_layer["objects"][0]["layer"] = json!("layer:999");
    assert_eq!(
        decode_envelope(&pack_raw_json(&missing_layer))
            .unwrap_err()
            .code,
        "missing_object_layer"
    );

    // Missing required attribute field.
    let mut missing_attr = fixture_payload();
    missing_attr["objects"][0]["attributes"]["fields"]
        .as_object_mut()
        .unwrap()
        .remove("ObjectColor");
    assert_eq!(
        decode_envelope(&pack_raw_json(&missing_attr))
            .unwrap_err()
            .code,
        "malformed_attributes"
    );

    // Unknown attribute enum.
    let mut bad_enum = fixture_payload();
    bad_enum["objects"][0]["attributes"]["fields"]["Mode"] =
        json!({"enum": "UnknownEnum", "value": 1});
    assert_eq!(
        decode_envelope(&pack_raw_json(&bad_enum)).unwrap_err().code,
        "malformed_attributes"
    );

    // Verify constants match contract.
    assert_eq!(FORMAT, "narwhal3d-document-fragment");
    assert_eq!(VERSION, 1);
    assert_eq!(
        clipboard_envelope::MAX_UNCOMPRESSED_BYTES,
        256 * 1024 * 1024
    );
}

#[test]
fn ffi_safety_maybeuninit_overlap_null_capacity_and_bad_requests() {
    assert_eq!(narwhal_clipboard_envelope_abi(), 1);

    // 1. Null output and null input -> -1, zero writes.
    let req = br#"{"op":"decode","text":"bad"}"#;
    let mut sentinel = [0xA5u8; 256];
    let n_null_out = unsafe {
        narwhal_clipboard_envelope_json(req.as_ptr(), req.len(), std::ptr::null_mut(), 256)
    };
    assert_eq!(n_null_out, -1);

    let n_null_in = unsafe {
        narwhal_clipboard_envelope_json(std::ptr::null(), req.len(), sentinel.as_mut_ptr(), 256)
    };
    assert_eq!(n_null_in, -1);
    assert!(sentinel.iter().all(|&b| b == 0xA5));

    // 2. Overlapping input/output buffers -> -1, zero writes.
    let mut shared = [0x5Au8; 256];
    shared[..req.len()].copy_from_slice(req);
    let snapshot = shared;
    let n_same = unsafe {
        narwhal_clipboard_envelope_json(
            shared.as_ptr(),
            req.len(),
            shared.as_mut_ptr(),
            shared.len(),
        )
    };
    assert_eq!(n_same, -1);
    assert_eq!(shared, snapshot);

    let n_partial = unsafe {
        narwhal_clipboard_envelope_json(
            shared.as_ptr(),
            req.len(),
            shared.as_mut_ptr().add(4),
            shared.len() - 4,
        )
    };
    assert_eq!(n_partial, -1);
    assert_eq!(shared, snapshot);

    // 3. Oversized capacity -> -1, zero writes.
    let n_over_cap = unsafe {
        narwhal_clipboard_envelope_json(
            req.as_ptr(),
            req.len(),
            sentinel.as_mut_ptr(),
            clipboard_envelope::MAX_OUTPUT_CAPACITY + 1,
        )
    };
    assert_eq!(n_over_cap, -1);
    assert!(sentinel.iter().all(|&b| b == 0xA5));

    // 4. Short capacity -> returns required length (> capacity), zero writes to output.
    let mut short = [0xCCu8; 8];
    let needed = unsafe {
        narwhal_clipboard_envelope_json(req.as_ptr(), req.len(), short.as_mut_ptr(), short.len())
    };
    assert!(needed > short.len() as isize);
    assert!(short.iter().all(|&b| b == 0xCC));

    // Retry with exact required capacity into MaybeUninit buffer succeeds.
    let (written, bytes) = call_ffi(req, needed as usize);
    assert_eq!(written, needed);
    let parsed: Value = serde_json::from_slice(&bytes).expect("valid json error");
    assert_eq!(parsed["status"], "error");
    assert_eq!(parsed["code"], "wrong_prefix");

    // 5. Invalid UTF-8 input -> JSON error `invalid_utf8`.
    let bad_utf8 = [0xFFu8, 0xFE, 0xFD];
    let (n_utf8, utf8_bytes) = call_ffi(&bad_utf8, 1024);
    assert!(n_utf8 > 0);
    let utf8_reply: Value = serde_json::from_slice(&utf8_bytes).unwrap();
    assert_eq!(utf8_reply["status"], "error");
    assert_eq!(utf8_reply["code"], "invalid_utf8");

    // 6. Invalid JSON input -> JSON error `invalid_json`.
    let (n_json, json_bytes) = call_ffi(b"{not-json", 1024);
    assert!(n_json > 0);
    let json_reply: Value = serde_json::from_slice(&json_bytes).unwrap();
    assert_eq!(json_reply["status"], "error");
    assert_eq!(json_reply["code"], "invalid_json");

    // 7. Unknown op -> JSON error `invalid_request`.
    let unknown_reply = call_ffi_json(&json!({"op": "unknown_op"}));
    assert_eq!(unknown_reply["status"], "error");
    assert_eq!(unknown_reply["code"], "invalid_request");
}
