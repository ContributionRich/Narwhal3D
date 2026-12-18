// SPDX-License-Identifier: GPL-3.0-or-later
//! #681 typed Rust IO format/default models: literal acceptance, C ABI v1,
//! MaybeUninit soundness, and close-and-drain lifecycle tests.
//!
//! Expected values come from literal specifications and an independent binary
//! decoder over literal header offsets, never from producer constants.

use narwhal_application_core::file_option_models::*;
use std::mem::{MaybeUninit, align_of, offset_of, size_of};
use std::ptr::{null, null_mut};
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

const SENTINEL_TOKEN: u64 = 0xDEAD_BEEF_CAFE_BABEu64;
const DOC_UUID: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];

#[derive(Default)]
struct OptionFields {
    flags: u32,
    tolerance: f64,
    angle_deg: f64,
    document_tolerance: f64,
    hairline: u8,
    cdr_version: u32,
}

fn make_request(route: u32, path: &[u8], opts: OptionFields) -> FileOptionResolveRequestV1 {
    FileOptionResolveRequestV1 {
        abi_version: 1,
        record_size: 80,
        route,
        flags: opts.flags,
        document_id: DOC_UUID,
        path_ptr: path.as_ptr(),
        path_len: path.len() as u64,
        tolerance: opts.tolerance,
        angle_deg: opts.angle_deg,
        document_tolerance: opts.document_tolerance,
        hairline: opts.hairline,
        reserved: [0, 0, 0],
        cdr_version: opts.cdr_version,
    }
}

fn default_request(route: u32, path: &[u8]) -> FileOptionResolveRequestV1 {
    make_request(route, path, OptionFields::default())
}

#[derive(Debug)]
struct DecodedRecord {
    token: u64,
    document_id: [u8; 16],
    route: u32,
    format: u32,
    active_path_policy: u32,
    option_sources: u32,
    resolved_tolerance: f64,
    resolved_angle_deg: f64,
    resolved_document_tolerance: f64,
    resolved_cdr_version: u32,
    resolved_hairline: u8,
    route_tag: String,
    format_tag: String,
    canonical_ext: String,
    matched_ext: String,
    diagnostic: String,
}

/// Independent decoder using literal byte offsets from `narwhal_file_option_models.h`.
fn decode_record(bytes: &[u8]) -> DecodedRecord {
    assert!(bytes.len() >= 104, "record shorter than 104-byte header");
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());

    assert_eq!(u32_at(0), 1, "record abi_version");
    let record_size = u32_at(4) as usize;
    assert_eq!(record_size, bytes.len(), "record_size matches slice len");

    let token = u64_at(8);
    assert_ne!(token, 0, "token must be nonzero");
    let document_id: [u8; 16] = bytes[16..32].try_into().unwrap();
    let route = u32_at(32);
    let format = u32_at(36);
    let active_path_policy = u32_at(40);
    let option_sources = u32_at(44);
    let resolved_tolerance = f64_at(48);
    let resolved_angle_deg = f64_at(56);
    let resolved_document_tolerance = f64_at(64);
    let resolved_cdr_version = u32_at(72);
    let resolved_hairline = bytes[76];
    assert_eq!(&bytes[77..80], &[0, 0, 0], "reserved[3] must be zero");

    let route_tag_len = u32_at(80) as usize;
    let format_tag_len = u32_at(84) as usize;
    let canonical_ext_len = u32_at(88) as usize;
    let matched_ext_len = u32_at(92) as usize;
    let diagnostic_len = u32_at(96) as usize;
    assert_eq!(u32_at(100), 0, "reserved2 must be zero");

    assert_eq!(
        104 + route_tag_len + format_tag_len + canonical_ext_len + matched_ext_len + diagnostic_len,
        bytes.len()
    );

    let mut pos = 104usize;
    let mut take_str = |len: usize| -> String {
        let s = std::str::from_utf8(&bytes[pos..pos + len])
            .expect("UTF-8 string field")
            .to_owned();
        pos += len;
        s
    };

    let route_tag = take_str(route_tag_len);
    let format_tag = take_str(format_tag_len);
    let canonical_ext = take_str(canonical_ext_len);
    let matched_ext = take_str(matched_ext_len);
    let diagnostic = take_str(diagnostic_len);
    assert_eq!(pos, bytes.len());

    DecodedRecord {
        token,
        document_id,
        route,
        format,
        active_path_policy,
        option_sources,
        resolved_tolerance,
        resolved_angle_deg,
        resolved_document_tolerance,
        resolved_cdr_version,
        resolved_hairline,
        route_tag,
        format_tag,
        canonical_ext,
        matched_ext,
        diagnostic,
    }
}

fn resolve_and_read(req: &FileOptionResolveRequestV1) -> DecodedRecord {
    let mut tok = MaybeUninit::<u64>::uninit();
    // SAFETY: `req` is an initialized local, `tok` is an exclusive `MaybeUninit<u64>`.
    let status = unsafe { narwhal_file_option_models_resolve_v1(req, tok.as_mut_ptr()) };
    assert_eq!(status, 0, "expected OK status");
    // SAFETY: `resolve_v1` initialized `*tok` upon returning 0.
    let token = unsafe { tok.assume_init() };
    assert_ne!(token, 0);

    // SAFETY: null/0 query returns required length with zero writes.
    let needed = unsafe { narwhal_file_option_models_read_v1(token, null_mut(), 0) };
    assert!(needed >= 104);
    let mut buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); needed as usize];
    // SAFETY: `buf` has `needed` exclusive writable bytes.
    let got = unsafe {
        narwhal_file_option_models_read_v1(token, buf.as_mut_ptr().cast::<u8>(), buf.len())
    };
    assert_eq!(got, needed);
    // SAFETY: `read_v1` initialized all `needed` bytes when returning `needed`.
    let init_bytes: Vec<u8> = buf
        .into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    let rec = decode_record(&init_bytes);
    assert_eq!(rec.token, token);
    assert_eq!(rec.document_id, DOC_UUID);
    assert_eq!(narwhal_file_option_models_release_v1(token), 0);
    rec
}

#[test]
fn c_abi_header_constants_and_struct_layout() {
    assert_eq!(narwhal_file_option_models_abi(), 1);
    assert_eq!(size_of::<FileOptionResolveRequestV1>(), 80);
    assert_eq!(align_of::<FileOptionResolveRequestV1>(), 8);
    assert_eq!(offset_of!(FileOptionResolveRequestV1, abi_version), 0);
    assert_eq!(offset_of!(FileOptionResolveRequestV1, record_size), 4);
    assert_eq!(offset_of!(FileOptionResolveRequestV1, route), 8);
    assert_eq!(offset_of!(FileOptionResolveRequestV1, flags), 12);
    assert_eq!(offset_of!(FileOptionResolveRequestV1, document_id), 16);
    assert_eq!(offset_of!(FileOptionResolveRequestV1, path_ptr), 32);
    assert_eq!(offset_of!(FileOptionResolveRequestV1, path_len), 40);
    assert_eq!(offset_of!(FileOptionResolveRequestV1, tolerance), 48);
    assert_eq!(offset_of!(FileOptionResolveRequestV1, angle_deg), 56);
    assert_eq!(
        offset_of!(FileOptionResolveRequestV1, document_tolerance),
        64
    );
    assert_eq!(offset_of!(FileOptionResolveRequestV1, hairline), 72);
    assert_eq!(offset_of!(FileOptionResolveRequestV1, reserved), 73);
    assert_eq!(offset_of!(FileOptionResolveRequestV1, cdr_version), 76);
}

#[test]
fn step_and_stp_share_identical_route_across_import_open_export() {
    let _guard = serial();

    for (route, expected_tag, expected_policy) in [
        (1u32, "import_step", 1u32), // Import -> PreserveActivePath
        (2u32, "open_step", 3u32),   // Open -> ClearToUntitledWithSuggestedNarwhal
        (3u32, "export_step", 1u32), // Export -> PreserveActivePath
    ] {
        let a = resolve_and_read(&default_request(route, b"  \"C:\\cad\\Part.STEP\"  "));
        let b = resolve_and_read(&default_request(route, b"/tmp/part.stp"));
        assert_eq!(a.route, route);
        assert_eq!(b.route, route);
        assert_eq!(a.format, 3);
        assert_eq!(b.format, 3);
        assert_eq!(a.route_tag, expected_tag);
        assert_eq!(b.route_tag, expected_tag);
        assert_eq!(a.format_tag, "step");
        assert_eq!(b.format_tag, "step");
        assert_eq!(a.canonical_ext, ".step");
        assert_eq!(b.canonical_ext, ".step");
        assert_eq!(a.matched_ext, ".step");
        assert_eq!(b.matched_ext, ".stp");
        assert_eq!(a.active_path_policy, expected_policy);
        assert_eq!(b.active_path_policy, expected_policy);
    }
}

#[test]
fn save_as_3dm_interchange_preserves_active_path_and_save_obj_dwg_refuse() {
    let _guard = serial();

    // SaveAs .3dm -> interchange route, preserves active project path (policy == 1).
    let save_as_3dm = resolve_and_read(&default_request(5, b"assembly.3dm"));
    assert_eq!(save_as_3dm.route, 5);
    assert_eq!(save_as_3dm.format, 2);
    assert_eq!(save_as_3dm.route_tag, "save_interchange_3dm");
    assert_eq!(save_as_3dm.format_tag, "3dm");
    assert_eq!(save_as_3dm.canonical_ext, ".3dm");
    assert_eq!(save_as_3dm.active_path_policy, 1);
    assert_ne!(save_as_3dm.option_sources & (1 << 10), 0);

    // Save .3dm -> same interchange route.
    let save_3dm = resolve_and_read(&default_request(4, b"assembly.3DM"));
    assert_eq!(save_3dm.route_tag, "save_interchange_3dm");
    assert_eq!(save_3dm.active_path_policy, 1);

    // Save / SaveAs .narwhal or no-ext -> adopts target path (policy == 2).
    let save_narwhal = resolve_and_read(&default_request(4, b"project"));
    assert_eq!(save_narwhal.route_tag, "save_narwhal");
    assert_eq!(save_narwhal.format_tag, "narwhal");
    assert_eq!(save_narwhal.canonical_ext, ".narwhal");
    assert_eq!(save_narwhal.matched_ext, "");
    assert_eq!(save_narwhal.active_path_policy, 2);
    assert_ne!(save_narwhal.option_sources & (1 << 5), 0);

    // Open with no extension -> defaults to .narwhal and adopts target path.
    let open_default = resolve_and_read(&default_request(2, b"project"));
    assert_eq!(open_default.route_tag, "open_narwhal");
    assert_eq!(open_default.active_path_policy, 2);
    assert_ne!(open_default.option_sources & (1 << 5), 0);

    // Open .3dm -> ClearToUntitledWithSuggestedNarwhal (policy == 3) + interchange.
    let open_3dm = resolve_and_read(&default_request(2, b"part.3dm"));
    assert_eq!(open_3dm.route_tag, "open_3dm");
    assert_eq!(open_3dm.active_path_policy, 3);
    assert_ne!(open_3dm.option_sources & (1 << 10), 0);

    // Save .obj, Export .narwhal, Unknown .dwg, Import/Export without extension -> NOT_IMPLEMENTED (15).
    for (route, path) in [
        (4u32, b"mesh.obj".as_slice()),
        (5u32, b"mesh.obj".as_slice()),
        (4u32, b"model.step".as_slice()),
        (3u32, b"project.narwhal".as_slice()),
        (1u32, b"unknown.dwg".as_slice()),
        (2u32, b"unknown.dwg".as_slice()),
        (3u32, b"unknown.dwg".as_slice()),
        (4u32, b"unknown.dwg".as_slice()),
        (1u32, b"noext".as_slice()),
        (3u32, b"noext".as_slice()),
        (1u32, b"/tmp/.narwhal".as_slice()),
    ] {
        let req = default_request(route, path);
        let mut tok = SENTINEL_TOKEN;
        // SAFETY: `req` and `tok` are valid non-overlapping locals.
        let status = unsafe { narwhal_file_option_models_resolve_v1(&req, &mut tok) };
        assert_eq!(
            status,
            15,
            "route={route} path={}",
            String::from_utf8_lossy(path)
        );
        assert_eq!(tok, SENTINEL_TOKEN, "failed resolve must not write token");
    }
}

#[test]
fn all_supported_route_tags_match_literal_expectations() {
    let _guard = serial();

    let import_cases: &[(&[u8], &str, &str)] = &[
        (b"a.narwhal", "import_narwhal", "narwhal"),
        (b"a.3dm", "import_3dm", "3dm"),
        (b"a.step", "import_step", "step"),
        (b"a.stp", "import_step", "step"),
        (b"a.dxf", "import_dxf", "dxf"),
        (b"a.svg", "import_svg", "svg"),
        (b"a.cdr", "import_cdr", "cdr"),
        (b"a.pdf", "import_pdf_ai", "pdf"),
        (b"a.ai", "import_pdf_ai", "ai"),
        (b"a.obj", "import_obj", "obj"),
        (b"a.stl", "import_stl", "stl"),
    ];
    for (path, want_route, want_fmt) in import_cases {
        let rec = resolve_and_read(&default_request(1, path));
        assert_eq!(rec.route_tag, *want_route);
        assert_eq!(rec.format_tag, *want_fmt);
        assert_eq!(rec.active_path_policy, 1);
    }

    let export_cases: &[(&[u8], &str, &str)] = &[
        (b"a.3dm", "export_3dm", "3dm"),
        (b"a.step", "export_step", "step"),
        (b"a.stp", "export_step", "step"),
        (b"a.stl", "export_stl", "stl"),
        (b"a.obj", "export_obj", "obj"),
        (b"a.dxf", "export_dxf", "dxf"),
        (b"a.cdr", "export_cdr", "cdr"),
        (b"a.ai", "export_ai", "ai"),
        (b"a.pdf", "export_pdf", "pdf"),
        (b"a.svg", "export_svg", "svg"),
    ];
    for (path, want_route, want_fmt) in export_cases {
        let rec = resolve_and_read(&default_request(3, path));
        assert_eq!(rec.route_tag, *want_route);
        assert_eq!(rec.format_tag, *want_fmt);
        assert_eq!(rec.active_path_policy, 1);
    }
}

#[test]
fn omitted_vs_explicit_options_and_zero_nan_refusal() {
    let _guard = serial();

    // 1. Omitted tolerance uses document default 0.01; angle defaults to 15.0; hairline 0; cdr 15.
    let rec = resolve_and_read(&default_request(3, b"mesh.stl"));
    assert_eq!(rec.resolved_tolerance, 0.01);
    assert_eq!(rec.resolved_document_tolerance, 0.01);
    assert_eq!(rec.resolved_angle_deg, 15.0);
    assert_eq!(rec.resolved_hairline, 0);
    assert_eq!(rec.resolved_cdr_version, 15);
    assert_eq!(rec.option_sources & 0b11111, 0, "no explicit flags set");
    assert_ne!(rec.option_sources & (1 << 6), 0, "tolerance applies to stl");
    assert_ne!(rec.option_sources & (1 << 7), 0, "angle applies to stl");
    assert!(rec.diagnostic.contains("tol=0.01(document_default)"));

    // 2. Omitted tolerance with explicit document_tolerance 0.002 uses 0.002.
    let doc_req = make_request(
        3,
        b"curve.dxf",
        OptionFields {
            flags: 1 << 4,
            document_tolerance: 0.002,
            ..Default::default()
        },
    );
    let doc_rec = resolve_and_read(&doc_req);
    assert_eq!(doc_rec.resolved_tolerance, 0.002);
    assert_eq!(doc_rec.resolved_document_tolerance, 0.002);
    assert_ne!(doc_rec.option_sources & (1 << 4), 0);
    assert_eq!(doc_rec.option_sources & (1 << 0), 0);
    assert_ne!(
        doc_rec.option_sources & (1 << 6),
        0,
        "tolerance applies to dxf"
    );
    assert_eq!(
        doc_rec.option_sources & (1 << 7),
        0,
        "angle does not apply to dxf"
    );

    // 3. Explicit options override defaults and record explicit source flags.
    let exp_req = make_request(
        3,
        b"sheet.cdr",
        OptionFields {
            flags: (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4),
            tolerance: 0.025,
            angle_deg: 7.5,
            document_tolerance: 0.005,
            hairline: 1,
            cdr_version: 17,
        },
    );
    let exp_rec = resolve_and_read(&exp_req);
    assert_eq!(exp_rec.resolved_tolerance, 0.025);
    assert_eq!(exp_rec.resolved_angle_deg, 7.5);
    assert_eq!(exp_rec.resolved_document_tolerance, 0.005);
    assert_eq!(exp_rec.resolved_hairline, 1);
    assert_eq!(exp_rec.resolved_cdr_version, 17);
    assert_eq!(exp_rec.option_sources & 0b11111, 0b11111);
    assert_ne!(
        exp_rec.option_sources & (1 << 8),
        0,
        "hairline applies to cdr"
    );
    assert_ne!(
        exp_rec.option_sources & (1 << 9),
        0,
        "cdr_version applies to cdr"
    );

    // 4. Explicit 0.0, -0.0, negative, NaN, inf tolerance MUST refuse with INVALID_TOLERANCE (16).
    for bad_tol in [0.0, -0.0, -0.01, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let req = make_request(
            3,
            b"mesh.stl",
            OptionFields {
                flags: 1 << 0,
                tolerance: bad_tol,
                ..Default::default()
            },
        );
        let mut tok = SENTINEL_TOKEN;
        // SAFETY: valid local pointers.
        let status = unsafe { narwhal_file_option_models_resolve_v1(&req, &mut tok) };
        assert_eq!(
            status, 16,
            "explicit tolerance {bad_tol:?} must refuse with invalid_tolerance (16)"
        );
        assert_eq!(tok, SENTINEL_TOKEN);
    }

    // Invalid explicit document_tolerance also refuses with 16.
    for bad_doc_tol in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let req = make_request(
            3,
            b"mesh.stl",
            OptionFields {
                flags: 1 << 4,
                document_tolerance: bad_doc_tol,
                ..Default::default()
            },
        );
        let mut tok = SENTINEL_TOKEN;
        // SAFETY: valid local pointers.
        let status = unsafe { narwhal_file_option_models_resolve_v1(&req, &mut tok) };
        assert_eq!(status, 16);
        assert_eq!(tok, SENTINEL_TOKEN);
    }

    // 5. Explicit invalid angle refuses with INVALID_ANGLE (17).
    for bad_angle in [0.0, -15.0, 180.001, f64::NAN, f64::INFINITY] {
        let req = make_request(
            3,
            b"mesh.obj",
            OptionFields {
                flags: 1 << 1,
                angle_deg: bad_angle,
                ..Default::default()
            },
        );
        let mut tok = SENTINEL_TOKEN;
        // SAFETY: valid local pointers.
        let status = unsafe { narwhal_file_option_models_resolve_v1(&req, &mut tok) };
        assert_eq!(status, 17);
        assert_eq!(tok, SENTINEL_TOKEN);
    }

    // 6. Explicit invalid hairline refuses with INVALID_HAIRLINE (18).
    let bad_hairline = make_request(
        3,
        b"sheet.cdr",
        OptionFields {
            flags: 1 << 2,
            hairline: 2,
            ..Default::default()
        },
    );
    let mut tok = SENTINEL_TOKEN;
    // SAFETY: valid local pointers.
    assert_eq!(
        unsafe { narwhal_file_option_models_resolve_v1(&bad_hairline, &mut tok) },
        18
    );
    assert_eq!(tok, SENTINEL_TOKEN);

    // 7. Explicit invalid CDR version refuses with INVALID_CDR_VERSION (19).
    for bad_ver in [0u32, 14, 16, 18] {
        let req = make_request(
            3,
            b"sheet.cdr",
            OptionFields {
                flags: 1 << 3,
                cdr_version: bad_ver,
                ..Default::default()
            },
        );
        let mut tok = SENTINEL_TOKEN;
        // SAFETY: valid local pointers.
        assert_eq!(
            unsafe { narwhal_file_option_models_resolve_v1(&req, &mut tok) },
            19
        );
        assert_eq!(tok, SENTINEL_TOKEN);
    }
}

#[test]
fn maybe_uninit_and_capacity_no_write_semantics() {
    let _guard = serial();

    let req = default_request(3, b"part.step");
    let mut tok = MaybeUninit::<u64>::uninit();
    // SAFETY: `tok` is uninitialized exclusive caller storage; `resolve_v1` writes via `ptr::write`.
    assert_eq!(
        unsafe { narwhal_file_option_models_resolve_v1(&req, tok.as_mut_ptr()) },
        0
    );
    // SAFETY: initialized on status 0.
    let token = unsafe { tok.assume_init() };

    // Null/0 length query succeeds without writes.
    // SAFETY: documented length query.
    let required = unsafe { narwhal_file_option_models_read_v1(token, null_mut(), 0) };
    assert!(required > 104);

    // Short initialized sentinel buffer is untouched.
    let mut short = vec![0xA5u8; (required as usize) - 1];
    // SAFETY: `short` is valid for `required - 1` bytes.
    let got_short =
        unsafe { narwhal_file_option_models_read_v1(token, short.as_mut_ptr(), short.len()) };
    assert_eq!(got_short, required);
    assert!(
        short.iter().all(|b| *b == 0xA5),
        "short read must leave output untouched"
    );

    // Short MaybeUninit buffer is also sound (no writes).
    let mut short_uninit: Vec<MaybeUninit<u8>> =
        vec![MaybeUninit::uninit(); (required as usize) - 1];
    // SAFETY: `short_uninit` addresses `required - 1` writable bytes.
    let got_uninit_short = unsafe {
        narwhal_file_option_models_read_v1(
            token,
            short_uninit.as_mut_ptr().cast::<u8>(),
            short_uninit.len(),
        )
    };
    assert_eq!(got_uninit_short, required);

    // Null output with nonzero capacity -> -INVALID (-3).
    // SAFETY: documented invalid descriptor probe.
    assert_eq!(
        unsafe { narwhal_file_option_models_read_v1(token, null_mut(), 16) },
        -3
    );

    // Capacity > MAX_OUTPUT_CAPACITY -> -INVALID (-3).
    let mut dummy = 0u8;
    // SAFETY: rejected before any write.
    assert_eq!(
        unsafe { narwhal_file_option_models_read_v1(token, &mut dummy, (512 * 1024 * 1024) + 1) },
        -3
    );

    // Exact MaybeUninit buffer succeeds and decodes cleanly.
    let mut exact: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); required as usize];
    // SAFETY: `exact` addresses `required` writable bytes.
    let got_exact = unsafe {
        narwhal_file_option_models_read_v1(token, exact.as_mut_ptr().cast::<u8>(), exact.len())
    };
    assert_eq!(got_exact, required);
    // SAFETY: initialized by `read_v1`.
    let bytes: Vec<u8> = exact
        .into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    let rec = decode_record(&bytes);
    assert_eq!(rec.route_tag, "export_step");
    assert_eq!(narwhal_file_option_models_release_v1(token), 0);
}

#[repr(align(8))]
struct AlignedStorage([u8; 128]);

#[test]
fn malformed_abi_alignment_overlap_and_utf8_refuse_before_writes() {
    let _guard = serial();
    let valid_path = b"part.step";

    // Null request / null token.
    let req = default_request(1, valid_path);
    let mut tok = SENTINEL_TOKEN;
    // SAFETY: documented null probes.
    unsafe {
        assert_eq!(narwhal_file_option_models_resolve_v1(null(), &mut tok), 3);
        assert_eq!(tok, SENTINEL_TOKEN);
        assert_eq!(narwhal_file_option_models_resolve_v1(&req, null_mut()), 3);
    }

    // Misaligned request pointer.
    let mut req_buf = AlignedStorage([0u8; 128]);
    // SAFETY: unaligned write inside 128-byte buffer.
    unsafe {
        std::ptr::write_unaligned(
            req_buf
                .0
                .as_mut_ptr()
                .add(1)
                .cast::<FileOptionResolveRequestV1>(),
            req,
        );
    }
    let mut tok = SENTINEL_TOKEN;
    // SAFETY: deliberately misaligned request pointer; rejected before dereference.
    let status = unsafe {
        narwhal_file_option_models_resolve_v1(
            req_buf
                .0
                .as_ptr()
                .add(1)
                .cast::<FileOptionResolveRequestV1>(),
            &mut tok,
        )
    };
    assert_eq!((status, tok), (3, SENTINEL_TOKEN));

    // Misaligned token pointer.
    let mut out_buf = AlignedStorage([0u8; 128]);
    // SAFETY: write sentinel unaligned at offset 1.
    unsafe {
        std::ptr::copy_nonoverlapping(
            SENTINEL_TOKEN.to_le_bytes().as_ptr(),
            out_buf.0.as_mut_ptr().add(1),
            8,
        );
    }
    // SAFETY: deliberately misaligned token pointer; rejected before write.
    let status = unsafe {
        narwhal_file_option_models_resolve_v1(&req, out_buf.0.as_mut_ptr().add(1).cast::<u64>())
    };
    assert_eq!(status, 3);
    // SAFETY: read sentinel unaligned at offset 1.
    assert_eq!(
        unsafe { std::ptr::read_unaligned(out_buf.0.as_ptr().add(1).cast::<u64>()) },
        SENTINEL_TOKEN
    );

    // Token overlapping request struct.
    let mut overlap_req = default_request(1, valid_path);
    let req_as_tok = (&mut overlap_req as *mut FileOptionResolveRequestV1).cast::<u64>();
    // SAFETY: aligned overlapping pointers; rejected before read/write.
    assert_eq!(
        unsafe { narwhal_file_option_models_resolve_v1(&overlap_req, req_as_tok) },
        3
    );
    assert_eq!(overlap_req.abi_version, 1);
    assert_eq!(overlap_req.record_size, 80);

    // Token overlapping path buffer.
    let mut path_backing = [0x6162_6364_6566_6768u64, 0x2e73_7465_7000_0000u64];
    let overlap_path_req = FileOptionResolveRequestV1 {
        abi_version: 1,
        record_size: 80,
        route: 1,
        flags: 0,
        document_id: DOC_UUID,
        path_ptr: path_backing.as_ptr().cast::<u8>(),
        path_len: 12,
        tolerance: 0.0,
        angle_deg: 0.0,
        document_tolerance: 0.0,
        hairline: 0,
        reserved: [0, 0, 0],
        cdr_version: 0,
    };
    // SAFETY: aligned overlapping pointers; rejected before reading path or writing token.
    assert_eq!(
        unsafe {
            narwhal_file_option_models_resolve_v1(&overlap_path_req, path_backing.as_mut_ptr())
        },
        3
    );
    assert_eq!(
        path_backing,
        [0x6162_6364_6566_6768u64, 0x2e73_7465_7000_0000u64]
    );

    // Bad abi_version, record_size, route, flags, reserved, path_len, UTF-8, NUL, empty path.
    let bad_utf8 = [0xFFu8, 0xFE, b'.', b's', b't', b'p'];
    let bad_cases = [
        FileOptionResolveRequestV1 {
            abi_version: 2,
            ..req
        },
        FileOptionResolveRequestV1 {
            record_size: 79,
            ..req
        },
        FileOptionResolveRequestV1 { route: 0, ..req },
        FileOptionResolveRequestV1 { route: 9, ..req },
        FileOptionResolveRequestV1 {
            flags: 1 << 5,
            ..req
        },
        FileOptionResolveRequestV1 {
            reserved: [1, 0, 0],
            ..req
        },
        FileOptionResolveRequestV1 { path_len: 0, ..req },
        FileOptionResolveRequestV1 {
            path_ptr: null(),
            path_len: 4,
            ..req
        },
        FileOptionResolveRequestV1 {
            path_ptr: usize::MAX as *const u8,
            path_len: 4,
            ..req
        },
        FileOptionResolveRequestV1 {
            path_len: (MAX_PATH_BYTES as u64) + 1,
            ..req
        },
        default_request(1, &bad_utf8),
        default_request(1, b"   "),
        default_request(1, b"part\0.step"),
        default_request(1, b"/tmp/dir/"),
    ];
    for case in bad_cases {
        let mut tok = SENTINEL_TOKEN;
        // SAFETY: invalid cases must refuse with INVALID (3) and leave `tok` untouched.
        let status = unsafe { narwhal_file_option_models_resolve_v1(&case, &mut tok) };
        assert_eq!((status, tok), (3, SENTINEL_TOKEN));
    }
}

#[test]
fn generation_tagged_tokens_and_close_and_drain_lifecycle() {
    let _guard = serial();

    let req_a = default_request(1, b"a.step");
    let req_b = default_request(3, b"b.stl");
    let (mut t1, mut t2, mut t3) = (0u64, 0u64, 0u64);
    // SAFETY: distinct aligned u64 locals.
    unsafe {
        assert_eq!(narwhal_file_option_models_resolve_v1(&req_a, &mut t1), 0);
        assert_eq!(narwhal_file_option_models_resolve_v1(&req_b, &mut t2), 0);
    }
    assert_ne!(t1, 0);
    assert_ne!(t2, 0);
    assert_ne!(t1, t2);

    // Release t1 once; second release and stale read report ABSENT (1 / -1).
    assert_eq!(narwhal_file_option_models_release_v1(t1), 0);
    assert_eq!(narwhal_file_option_models_release_v1(t1), 1);
    assert_eq!(narwhal_file_option_models_release_v1(0), 1);
    // SAFETY: null/0 read probe on released/zero tokens.
    unsafe {
        assert_eq!(narwhal_file_option_models_read_v1(t1, null_mut(), 0), -1);
        assert_eq!(narwhal_file_option_models_read_v1(0, null_mut(), 0), -1);
    }

    // Reusing freed slot bumps generation so `t3 != t1` and `t1` stays stale.
    // SAFETY: aligned u64 local.
    unsafe {
        assert_eq!(narwhal_file_option_models_resolve_v1(&req_a, &mut t3), 0);
    }
    assert_ne!(t3, t1);
    // SAFETY: null/0 read probes.
    unsafe {
        assert_eq!(narwhal_file_option_models_read_v1(t1, null_mut(), 0), -1);
        assert!(narwhal_file_option_models_read_v1(t3, null_mut(), 0) >= 104);
    }

    // Close while t2 and t3 are leased -> BUSY (21), leases retained, new resolve -> CLOSED (20).
    assert_eq!(narwhal_file_option_models_close_v1(), 21);
    assert_eq!(narwhal_file_option_models_reopen_v1(), 21);

    let mut rejected = SENTINEL_TOKEN;
    // SAFETY: valid locals; store is closing so resolve must refuse CLOSED (20).
    assert_eq!(
        unsafe { narwhal_file_option_models_resolve_v1(&req_a, &mut rejected) },
        20
    );
    assert_eq!(rejected, SENTINEL_TOKEN);

    // Active leases remain readable and releasable while draining.
    // SAFETY: null/0 read probes.
    unsafe {
        assert!(narwhal_file_option_models_read_v1(t2, null_mut(), 0) >= 104);
        assert!(narwhal_file_option_models_read_v1(t3, null_mut(), 0) >= 104);
    }
    assert_eq!(narwhal_file_option_models_release_v1(t2), 0);
    assert_eq!(narwhal_file_option_models_close_v1(), 21);
    assert_eq!(narwhal_file_option_models_release_v1(t3), 0);

    // Once drained, close succeeds with OK (0), new resolve still refused until reopen.
    assert_eq!(narwhal_file_option_models_close_v1(), 0);
    // SAFETY: valid locals.
    assert_eq!(
        unsafe { narwhal_file_option_models_resolve_v1(&req_a, &mut rejected) },
        20
    );
    assert_eq!(narwhal_file_option_models_reopen_v1(), 0);

    // Pre-close tokens remain permanently invalid after reopen.
    // SAFETY: null/0 read probes.
    unsafe {
        assert_eq!(narwhal_file_option_models_read_v1(t2, null_mut(), 0), -1);
        assert_eq!(narwhal_file_option_models_read_v1(t3, null_mut(), 0), -1);
    }
    assert_eq!(narwhal_file_option_models_release_v1(t2), 1);

    // Fresh resolve works after reopen.
    let mut t4 = 0u64;
    // SAFETY: valid locals.
    assert_eq!(
        unsafe { narwhal_file_option_models_resolve_v1(&req_a, &mut t4) },
        0
    );
    assert_ne!(t4, t1);
    assert_ne!(t4, t2);
    assert_ne!(t4, t3);
    assert_eq!(narwhal_file_option_models_release_v1(t4), 0);
}
