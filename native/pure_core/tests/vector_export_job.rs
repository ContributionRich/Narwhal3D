//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration and C ABI soundness tests for `narwhal_pure_core::vector_export_job`.
//!
//! Expected coordinates, page sizes, colors, and framing are derived from
//! fixture literals and independent byte parsing, never from the producer under test.

use narwhal_pure_core::vector_export::{
    narwhal_pure_core_vector_validate_v1, VectorBytesV1, VectorDoublesV1, VectorFlagsV1,
    VectorIntsV1, VectorRequestV1,
};
use narwhal_pure_core::vector_export_job::{
    narwhal_vector_export_job_cancel_v1, narwhal_vector_export_job_poll_v1,
    narwhal_vector_export_job_release_v1, narwhal_vector_export_job_start_v1,
    VectorExportJobStartV1, VectorExportJobStatusV1, ERR_BUSY, ERR_CAPACITY, ERR_EMPTY_SEGMENTS,
    ERR_INVALID, ERR_LIMIT, ERR_NONFINITE, ERR_NULL, ERR_PERSPECTIVE, ERR_TOKEN, ERR_UNIT,
    ERR_UNSUPPORTED_FORMAT, FLAG_AI_ALIAS, FLAG_PERSPECTIVE, OK, STATE_CANCELLED, STATE_PENDING,
    STATE_READY, VECTOR_EXPORT_JOB_ABI_VERSION, VECTOR_EXPORT_JOB_MAX_ACTIVE,
};
use std::mem::{size_of, MaybeUninit};
use std::ptr;
use std::sync::{Arc, Barrier, RwLock};
use std::thread;

static REGISTRY_GATE: RwLock<()> = RwLock::new(());

struct FixtureSpans {
    beziers: Vec<f64>,
    counts: Vec<i64>,
    closed: Vec<i32>,
    rgb: Vec<f64>,
    widths: Vec<f64>,
    layers: Vec<u8>,
    layer_lengths: Vec<i64>,
    title: Vec<u8>,
    unit: Vec<u8>,
    title_parts: Vec<i64>,
}

impl FixtureSpans {
    fn sample_25_4x50_8() -> Self {
        let layers = b"CutLine".to_vec();
        let layer_lengths = vec![layers.len() as i64];
        Self {
            // Single cubic from (0, 0) to (25.4, 50.8) mm.
            beziers: vec![0.0, 0.0, 8.0, 16.0, 17.0, 34.0, 25.4, 50.8],
            counts: vec![1],
            closed: vec![0],
            rgb: vec![1.0, 0.0, 0.0],
            widths: vec![0.5],
            layers,
            layer_lengths,
            title: b"PlateA".to_vec(),
            unit: b"mm".to_vec(),
            title_parts: Vec::new(),
        }
    }

    fn as_request(&self, format: u32) -> VectorRequestV1 {
        VectorRequestV1 {
            size: size_of::<VectorRequestV1>(),
            format,
            digits: 4,
            page_w_mm: 25.4,
            page_h_mm: 50.8,
            unit_mm: 1.0,
            segments: self.counts.iter().map(|&c| c as usize).sum(),
            beziers: VectorDoublesV1 {
                data: self.beziers.as_ptr(),
                len: self.beziers.len(),
            },
            counts: VectorIntsV1 {
                data: self.counts.as_ptr(),
                len: self.counts.len(),
            },
            closed: VectorFlagsV1 {
                data: self.closed.as_ptr(),
                len: self.closed.len(),
            },
            rgb: VectorDoublesV1 {
                data: self.rgb.as_ptr(),
                len: self.rgb.len(),
            },
            widths: VectorDoublesV1 {
                data: self.widths.as_ptr(),
                len: self.widths.len(),
            },
            layers: VectorBytesV1 {
                data: self.layers.as_ptr(),
                len: self.layers.len(),
            },
            layer_lengths: VectorIntsV1 {
                data: self.layer_lengths.as_ptr(),
                len: self.layer_lengths.len(),
            },
            title: VectorBytesV1 {
                data: self.title.as_ptr(),
                len: self.title.len(),
            },
            unit: VectorBytesV1 {
                data: self.unit.as_ptr(),
                len: self.unit.len(),
            },
            title_parts: VectorIntsV1 {
                data: self.title_parts.as_ptr(),
                len: self.title_parts.len(),
            },
        }
    }
}

fn make_start_spec(req: VectorRequestV1, flags: u32, job_uuid: [u8; 16]) -> VectorExportJobStartV1 {
    VectorExportJobStartV1 {
        abi_version: VECTOR_EXPORT_JOB_ABI_VERSION,
        record_size: size_of::<VectorExportJobStartV1>() as u32,
        flags,
        reserved0: 0,
        job_uuid,
        request: req,
    }
}

fn poll_until_ready(token: u64) -> VectorExportJobStatusV1 {
    for _ in 0..1000 {
        let mut status = MaybeUninit::<VectorExportJobStatusV1>::uninit();
        let rc = unsafe {
            narwhal_vector_export_job_poll_v1(
                token,
                VECTOR_EXPORT_JOB_ABI_VERSION,
                size_of::<VectorExportJobStatusV1>() as u32,
                status.as_mut_ptr(),
                ptr::null_mut(),
                0,
            )
        };
        assert!(
            rc == OK || rc == ERR_CAPACITY,
            "unexpected poll status: {rc}"
        );
        let st = unsafe { status.assume_init() };
        assert_eq!(st.abi_version, VECTOR_EXPORT_JOB_ABI_VERSION);
        assert_eq!(st.record_size, size_of::<VectorExportJobStatusV1>() as u32);
        if st.job_state != STATE_PENDING {
            return st;
        }
        thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("job {token} timed out waiting for READY");
}

fn read_job_bytes_with_capacity_probe(token: u64, expected_uuid: [u8; 16]) -> Vec<u8> {
    let st = poll_until_ready(token);
    assert_eq!(st.job_state, STATE_READY);
    assert_eq!(st.failure_code, 0);
    assert_eq!(st.job_uuid, expected_uuid);
    assert_eq!(st.written_bytes, 0);
    let need = st.required_bytes as usize;
    assert!(need > 0);

    // Insufficient capacity with initialized sentinel must leave all bytes untouched.
    let mut short_buf = vec![0xA5u8; need - 1];
    let mut short_st = MaybeUninit::<VectorExportJobStatusV1>::uninit();
    let short_rc = unsafe {
        narwhal_vector_export_job_poll_v1(
            token,
            VECTOR_EXPORT_JOB_ABI_VERSION,
            size_of::<VectorExportJobStatusV1>() as u32,
            short_st.as_mut_ptr(),
            short_buf.as_mut_ptr(),
            short_buf.len(),
        )
    };
    assert_eq!(short_rc, ERR_CAPACITY);
    let short_st_val = unsafe { short_st.assume_init() };
    assert_eq!(short_st_val.required_bytes as usize, need);
    assert_eq!(short_st_val.written_bytes, 0);
    assert!(short_buf.iter().all(|&b| b == 0xA5));

    // Exact capacity using uninitialized MaybeUninit<u8> buffer.
    let mut uninit_buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); need];
    let mut ok_st = MaybeUninit::<VectorExportJobStatusV1>::uninit();
    let ok_rc = unsafe {
        narwhal_vector_export_job_poll_v1(
            token,
            VECTOR_EXPORT_JOB_ABI_VERSION,
            size_of::<VectorExportJobStatusV1>() as u32,
            ok_st.as_mut_ptr(),
            uninit_buf.as_mut_ptr().cast::<u8>(),
            need,
        )
    };
    assert_eq!(ok_rc, OK);
    let ok_st_val = unsafe { ok_st.assume_init() };
    assert_eq!(ok_st_val.job_state, STATE_READY);
    assert_eq!(ok_st_val.required_bytes as usize, need);
    assert_eq!(ok_st_val.written_bytes as usize, need);
    uninit_buf
        .into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect()
}

fn release_with_busy_retry(token: u64) {
    for _ in 0..500 {
        let rc = unsafe { narwhal_vector_export_job_release_v1(token) };
        if rc == OK {
            return;
        }
        assert_eq!(rc, ERR_BUSY, "unexpected release error {rc}");
        thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("release_v1 remained BUSY");
}

#[test]
fn parallel_25_4x50_8mm_page_produces_exact_svg_mm_and_pdf_72x144_pt_and_ai_alias() {
    let _guard = REGISTRY_GATE.read().unwrap();
    let spans = FixtureSpans::sample_25_4x50_8();
    let pdf_uuid = [0x01u8; 16];
    let pdf_spec = make_start_spec(spans.as_request(0), 0, pdf_uuid);

    let mut pdf_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&pdf_spec, &mut pdf_tok) },
        OK
    );
    assert_ne!(pdf_tok, 0);
    let pdf_bytes = read_job_bytes_with_capacity_probe(pdf_tok, pdf_uuid);
    // Immutable second read must return identical bytes.
    let pdf_bytes_2 = read_job_bytes_with_capacity_probe(pdf_tok, pdf_uuid);
    assert_eq!(pdf_bytes, pdf_bytes_2);
    assert_eq!(
        unsafe { narwhal_pure_core_vector_validate_v1(0, pdf_bytes.as_ptr(), pdf_bytes.len()) },
        0
    );
    let pdf_text = String::from_utf8_lossy(&pdf_bytes);
    // Independently computed: 25.4mm * 72 / 25.4 = 72pt; 50.8mm * 72 / 25.4 = 144pt.
    assert!(
        pdf_text.contains("/MediaBox [0 0 72.0000 144.0000]"),
        "unexpected PDF MediaBox: {pdf_text}"
    );
    assert!(pdf_text.contains("/Title (PlateA)"));
    assert!(pdf_text.contains("/Name (CutLine)"));
    assert!(pdf_text.contains("0.0000 0.0000 m"));
    assert!(pdf_text.contains("72.0000 144.0000 c"));
    assert_eq!(unsafe { narwhal_vector_export_job_release_v1(pdf_tok) }, OK);
    assert_eq!(
        unsafe { narwhal_vector_export_job_release_v1(pdf_tok) },
        ERR_TOKEN
    );

    // AI deliberately uses PDF format 0.
    let ai_uuid = [0x02u8; 16];
    let ai_spec = make_start_spec(spans.as_request(0), FLAG_AI_ALIAS, ai_uuid);
    let mut ai_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&ai_spec, &mut ai_tok) },
        OK
    );
    let ai_st = poll_until_ready(ai_tok);
    assert_eq!(ai_st.format, 0);
    assert_eq!(ai_st.flags, FLAG_AI_ALIAS);
    let ai_bytes = read_job_bytes_with_capacity_probe(ai_tok, ai_uuid);
    assert_eq!(ai_bytes, pdf_bytes);
    assert_eq!(unsafe { narwhal_vector_export_job_release_v1(ai_tok) }, OK);

    // SVG format 1 with 25.4 x 50.8 mm page and Y-flip.
    let svg_uuid = [0x03u8; 16];
    let svg_spec = make_start_spec(spans.as_request(1), 0, svg_uuid);
    let mut svg_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&svg_spec, &mut svg_tok) },
        OK
    );
    let svg_bytes = read_job_bytes_with_capacity_probe(svg_tok, svg_uuid);
    assert_eq!(
        unsafe { narwhal_pure_core_vector_validate_v1(1, svg_bytes.as_ptr(), svg_bytes.len()) },
        0
    );
    let svg_text = std::str::from_utf8(&svg_bytes).expect("valid SVG UTF-8");
    assert!(
        svg_text.contains(r#"width="25.4000mm" height="50.8000mm""#),
        "unexpected SVG dimensions: {svg_text}"
    );
    assert!(svg_text.contains(r#"viewBox="0 0 25.4000 50.8000""#));
    assert!(svg_text.contains(r#"inkscape:label="CutLine""#));
    assert!(svg_text.contains(r#"stroke="rgb(255,0,0)""#));
    assert!(svg_text.contains(r#"stroke-width="0.5000""#));
    // Y-flipped endpoints: (0, 50.8 - 0 = 50.8) and (25.4, 50.8 - 50.8 = 0).
    assert!(
        svg_text.contains("M 0.0000 50.8000 C ") && svg_text.contains(" 25.4000 0.0000\""),
        "unexpected SVG path coordinates: {svg_text}"
    );
    assert_eq!(unsafe { narwhal_vector_export_job_release_v1(svg_tok) }, OK);
}

#[test]
fn caller_spans_mutated_and_freed_immediately_after_admission_preserve_frozen_literals() {
    let _guard = REGISTRY_GATE.read().unwrap();
    for format in [0u32, 1u32] {
        let mut spans = FixtureSpans::sample_25_4x50_8();
        let req = spans.as_request(format);
        let uuid = [0x04u8; 16];
        let spec = make_start_spec(req, 0, uuid);
        let mut token = 0u64;
        assert_eq!(
            unsafe { narwhal_vector_export_job_start_v1(&spec, &mut token) },
            OK
        );

        // Immediately corrupt and drop ALL caller-owned spans.
        spans.beziers.fill(9999.0);
        spans.counts.fill(0);
        spans.closed.fill(1);
        spans.rgb.fill(0.0);
        spans.widths.fill(99.0);
        spans.layers.fill(b'X');
        spans.layer_lengths.fill(0);
        spans.title.fill(b'Z');
        spans.unit.fill(b'k');
        drop(spans);

        let bytes = read_job_bytes_with_capacity_probe(token, uuid);
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("9999"), "mutated coordinate leaked: {text}");
        assert!(!text.contains("XXXX"), "mutated layer leaked: {text}");
        assert!(!text.contains("ZZZZ"), "mutated title leaked: {text}");
        if format == 0 {
            assert!(text.contains("/Title (PlateA)"));
            assert!(text.contains("/Name (CutLine)"));
            assert!(text.contains("72.0000 144.0000 c"));
        } else {
            assert!(text.contains(r#"width="25.4000mm" height="50.8000mm""#));
            assert!(text.contains(r#"inkscape:label="CutLine""#));
            assert!(text.contains(" 25.4000 0.0000\""));
        }
        assert_eq!(unsafe { narwhal_vector_export_job_release_v1(token) }, OK);
    }
}

#[test]
fn perspective_flag_refuses_before_job_creation_and_publishes_no_token() {
    let spans = FixtureSpans::sample_25_4x50_8();
    for flags in [FLAG_PERSPECTIVE, FLAG_PERSPECTIVE | FLAG_AI_ALIAS] {
        let spec = make_start_spec(spans.as_request(0), flags, [0x05u8; 16]);
        let mut token = 0xDEAD_BEEF_CAFE_BABEu64;
        let rc = unsafe { narwhal_vector_export_job_start_v1(&spec, &mut token) };
        assert_eq!(rc, ERR_PERSPECTIVE, "perspective must refuse");
        assert_eq!(
            token, 0xDEAD_BEEF_CAFE_BABEu64,
            "refusal must leave out_job_token untouched"
        );
    }
}

#[test]
fn unsupported_format_tags_refuse_and_never_route_cdr() {
    let spans = FixtureSpans::sample_25_4x50_8();
    for bad_format in [2u32, 3u32, 15u32, 17u32, u32::MAX] {
        let spec = make_start_spec(spans.as_request(bad_format), 0, [0x06u8; 16]);
        let mut token = 0x1111_2222_3333_4444u64;
        let rc = unsafe { narwhal_vector_export_job_start_v1(&spec, &mut token) };
        assert_eq!(
            rc, ERR_UNSUPPORTED_FORMAT,
            "format {bad_format} must refuse"
        );
        assert_eq!(token, 0x1111_2222_3333_4444u64);
    }

    // AI alias paired with SVG format (1) must refuse as invalid.
    let bad_ai = make_start_spec(spans.as_request(1), FLAG_AI_ALIAS, [0x07u8; 16]);
    let mut token = 0x5555_6666_7777_8888u64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&bad_ai, &mut token) },
        ERR_INVALID
    );
    assert_eq!(token, 0x5555_6666_7777_8888u64);
}

#[test]
fn empty_segments_and_zero_strokes_are_refused() {
    // 1. Zero strokes and zero segments.
    let empty_req = VectorRequestV1 {
        size: size_of::<VectorRequestV1>(),
        format: 0,
        digits: 4,
        page_w_mm: 25.4,
        page_h_mm: 50.8,
        unit_mm: 1.0,
        segments: 0,
        beziers: VectorDoublesV1 {
            data: ptr::null(),
            len: 0,
        },
        counts: VectorIntsV1 {
            data: ptr::null(),
            len: 0,
        },
        closed: VectorFlagsV1 {
            data: ptr::null(),
            len: 0,
        },
        rgb: VectorDoublesV1 {
            data: ptr::null(),
            len: 0,
        },
        widths: VectorDoublesV1 {
            data: ptr::null(),
            len: 0,
        },
        layers: VectorBytesV1 {
            data: ptr::null(),
            len: 0,
        },
        layer_lengths: VectorIntsV1 {
            data: ptr::null(),
            len: 0,
        },
        title: VectorBytesV1 {
            data: ptr::null(),
            len: 0,
        },
        unit: VectorBytesV1 {
            data: ptr::null(),
            len: 0,
        },
        title_parts: VectorIntsV1 {
            data: ptr::null(),
            len: 0,
        },
    };
    let spec1 = make_start_spec(empty_req, 0, [0x08u8; 16]);
    let mut tok1 = 99u64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&spec1, &mut tok1) },
        ERR_EMPTY_SEGMENTS
    );
    assert_eq!(tok1, 99u64);

    // 2. One stroke with count == 0 (total segments == 0).
    let cnt = [0i64];
    let cls = [0i32];
    let rgb = [0.0, 0.0, 0.0];
    let w = [0.25];
    let ll = [0i64];
    let zero_seg_req = VectorRequestV1 {
        counts: VectorIntsV1 {
            data: cnt.as_ptr(),
            len: 1,
        },
        closed: VectorFlagsV1 {
            data: cls.as_ptr(),
            len: 1,
        },
        rgb: VectorDoublesV1 {
            data: rgb.as_ptr(),
            len: 3,
        },
        widths: VectorDoublesV1 {
            data: w.as_ptr(),
            len: 1,
        },
        layer_lengths: VectorIntsV1 {
            data: ll.as_ptr(),
            len: 1,
        },
        ..empty_req
    };
    let spec2 = make_start_spec(zero_seg_req, 0, [0x09u8; 16]);
    let mut tok2 = 100u64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&spec2, &mut tok2) },
        ERR_EMPTY_SEGMENTS
    );
    assert_eq!(tok2, 100u64);
}

#[test]
fn malformed_abi_pointers_aliasing_utf8_and_nonfinite_leave_outputs_untouched() {
    let _guard = REGISTRY_GATE.read().unwrap();
    let spans = FixtureSpans::sample_25_4x50_8();
    let base_spec = make_start_spec(spans.as_request(0), 0, [0x0Au8; 16]);

    // Null spec / null out_job_token / overlap.
    let mut tok = 0xAABB_CCDDu64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(ptr::null(), &mut tok) },
        ERR_NULL
    );
    assert_eq!(tok, 0xAABB_CCDDu64);
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&base_spec, ptr::null_mut()) },
        ERR_NULL
    );

    // Wrong abi_version, record_size, reserved0, unknown flags, request.size.
    for mutate in [
        (|s: &mut VectorExportJobStartV1| s.abi_version = 2) as fn(&mut VectorExportJobStartV1),
        |s| s.abi_version = 0,
        |s| s.record_size -= 4,
        |s| s.record_size += 8,
        |s| s.reserved0 = 1,
        |s| s.flags = 1 << 7,
        |s| s.request.size = 0,
    ] {
        let mut s = base_spec;
        mutate(&mut s);
        let mut sentinel = 0x9988_7766u64;
        assert_eq!(
            unsafe { narwhal_vector_export_job_start_v1(&s, &mut sentinel) },
            ERR_INVALID
        );
        assert_eq!(sentinel, 0x9988_7766u64);
    }

    // Overlap between output token and spec / span.
    let mut overlapping_req = spans.as_request(0);
    let mut aligned_token = 0x1234_5678u64;
    overlapping_req.counts = VectorIntsV1 {
        data: (&aligned_token as *const u64).cast::<i64>(),
        len: 1,
    };
    let overlap_spec = make_start_spec(overlapping_req, 0, [0x0Bu8; 16]);
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&overlap_spec, &mut aligned_token) },
        ERR_INVALID
    );
    assert_eq!(aligned_token, 0x1234_5678u64);

    // Non-UTF-8 SVG unit and layer.
    let mut bad_unit_spans = FixtureSpans::sample_25_4x50_8();
    bad_unit_spans.unit = vec![0xFF, 0xFE];
    let bad_unit_spec = make_start_spec(bad_unit_spans.as_request(1), 0, [0x0Cu8; 16]);
    let mut sentinel = 77u64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&bad_unit_spec, &mut sentinel) },
        ERR_INVALID
    );
    assert_eq!(sentinel, 77u64);

    let mut bad_layer_spans = FixtureSpans::sample_25_4x50_8();
    bad_layer_spans.layers = vec![0xFF, 0x80];
    bad_layer_spans.layer_lengths = vec![2];
    let bad_layer_spec = make_start_spec(bad_layer_spans.as_request(1), 0, [0x0Du8; 16]);
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&bad_layer_spec, &mut sentinel) },
        ERR_INVALID
    );

    // Nonfinite coordinate & nonpositive unit_mm.
    let mut nan_spans = FixtureSpans::sample_25_4x50_8();
    nan_spans.beziers[0] = f64::NAN;
    let nan_spec = make_start_spec(nan_spans.as_request(0), 0, [0x0Eu8; 16]);
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&nan_spec, &mut sentinel) },
        ERR_NONFINITE
    );

    let mut zero_unit_req = spans.as_request(1);
    zero_unit_req.unit_mm = 0.0;
    let zero_unit_spec = make_start_spec(zero_unit_req, 0, [0x0Fu8; 16]);
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&zero_unit_spec, &mut sentinel) },
        ERR_UNIT
    );
    assert_eq!(sentinel, 77u64);

    // poll_v1 malformed ABI / null / overlap / stale token controls.
    let mut valid_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&base_spec, &mut valid_tok) },
        OK
    );
    let _ = poll_until_ready(valid_tok);

    let mut st = MaybeUninit::<VectorExportJobStatusV1>::uninit();
    assert_eq!(
        unsafe {
            narwhal_vector_export_job_poll_v1(
                valid_tok,
                2,
                size_of::<VectorExportJobStatusV1>() as u32,
                st.as_mut_ptr(),
                ptr::null_mut(),
                0,
            )
        },
        ERR_INVALID
    );
    assert_eq!(
        unsafe {
            narwhal_vector_export_job_poll_v1(
                valid_tok,
                VECTOR_EXPORT_JOB_ABI_VERSION,
                4,
                st.as_mut_ptr(),
                ptr::null_mut(),
                0,
            )
        },
        ERR_INVALID
    );
    assert_eq!(
        unsafe {
            narwhal_vector_export_job_poll_v1(
                valid_tok,
                VECTOR_EXPORT_JOB_ABI_VERSION,
                size_of::<VectorExportJobStatusV1>() as u32,
                ptr::null_mut(),
                ptr::null_mut(),
                0,
            )
        },
        ERR_NULL
    );
    assert_eq!(
        unsafe {
            narwhal_vector_export_job_poll_v1(
                valid_tok,
                VECTOR_EXPORT_JOB_ABI_VERSION,
                size_of::<VectorExportJobStatusV1>() as u32,
                st.as_mut_ptr(),
                ptr::null_mut(),
                16,
            )
        },
        ERR_NULL
    );
    // Overlap between out_status and out_buf.
    assert_eq!(
        unsafe {
            narwhal_vector_export_job_poll_v1(
                valid_tok,
                VECTOR_EXPORT_JOB_ABI_VERSION,
                size_of::<VectorExportJobStatusV1>() as u32,
                st.as_mut_ptr(),
                st.as_mut_ptr().cast::<u8>(),
                size_of::<VectorExportJobStatusV1>(),
            )
        },
        ERR_INVALID
    );
    // Invalid & zero tokens.
    for bad_tok in [0u64, 0xFFFF_FFFF_FFFF_FFFFu64, valid_tok ^ 0x1000_0000] {
        assert_eq!(
            unsafe {
                narwhal_vector_export_job_poll_v1(
                    bad_tok,
                    VECTOR_EXPORT_JOB_ABI_VERSION,
                    size_of::<VectorExportJobStatusV1>() as u32,
                    st.as_mut_ptr(),
                    ptr::null_mut(),
                    0,
                )
            },
            ERR_TOKEN
        );
        assert_eq!(
            unsafe { narwhal_vector_export_job_cancel_v1(bad_tok) },
            ERR_TOKEN
        );
        assert_eq!(
            unsafe { narwhal_vector_export_job_release_v1(bad_tok) },
            ERR_TOKEN
        );
    }
    assert_eq!(
        unsafe { narwhal_vector_export_job_release_v1(valid_tok) },
        OK
    );
}

#[test]
fn cancel_stale_release_bounded_admission_and_concurrent_drain() {
    let _guard = REGISTRY_GATE.write().unwrap();
    let spans = FixtureSpans::sample_25_4x50_8();
    let spec = make_start_spec(spans.as_request(0), 0, [0x10u8; 16]);

    // 1. Cancel after READY -> poll reports STATE_CANCELLED -> release retires token.
    let mut tok = 0u64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&spec, &mut tok) },
        OK
    );
    assert_eq!(poll_until_ready(tok).job_state, STATE_READY);
    assert_eq!(unsafe { narwhal_vector_export_job_cancel_v1(tok) }, OK);
    let mut st = MaybeUninit::<VectorExportJobStatusV1>::uninit();
    assert_eq!(
        unsafe {
            narwhal_vector_export_job_poll_v1(
                tok,
                VECTOR_EXPORT_JOB_ABI_VERSION,
                size_of::<VectorExportJobStatusV1>() as u32,
                st.as_mut_ptr(),
                ptr::null_mut(),
                0,
            )
        },
        OK
    );
    let st_val = unsafe { st.assume_init() };
    assert_eq!(st_val.job_state, STATE_CANCELLED);
    assert_eq!(st_val.required_bytes, 0);
    assert_eq!(st_val.written_bytes, 0);
    assert_eq!(unsafe { narwhal_vector_export_job_release_v1(tok) }, OK);
    assert_eq!(
        unsafe { narwhal_vector_export_job_cancel_v1(tok) },
        ERR_TOKEN
    );

    // 2. Concurrent poll + release stress across multiple jobs (handling ERR_BUSY retry).
    for iter_idx in 0..8u8 {
        let mut t = 0u64;
        let iter_spec =
            make_start_spec(spans.as_request(u32::from(iter_idx % 2)), 0, [iter_idx; 16]);
        assert_eq!(
            unsafe { narwhal_vector_export_job_start_v1(&iter_spec, &mut t) },
            OK
        );
        let start_barrier = Arc::new(Barrier::new(3));
        let b1 = Arc::clone(&start_barrier);
        let h1 = thread::spawn(move || {
            b1.wait();
            let mut s = MaybeUninit::<VectorExportJobStatusV1>::uninit();
            let mut buf = vec![0u8; 4096];
            for _ in 0..20 {
                let rc = unsafe {
                    narwhal_vector_export_job_poll_v1(
                        t,
                        VECTOR_EXPORT_JOB_ABI_VERSION,
                        size_of::<VectorExportJobStatusV1>() as u32,
                        s.as_mut_ptr(),
                        buf.as_mut_ptr(),
                        buf.len(),
                    )
                };
                if rc == ERR_TOKEN {
                    break;
                }
                assert!(rc == OK || rc == ERR_CAPACITY);
            }
        });
        let b2 = Arc::clone(&start_barrier);
        let h2 = thread::spawn(move || {
            b2.wait();
            release_with_busy_retry(t);
        });
        start_barrier.wait();
        h1.join().unwrap();
        h2.join().unwrap();
        assert_eq!(
            unsafe { narwhal_vector_export_job_release_v1(t) },
            ERR_TOKEN
        );
    }

    // 3. Bounded admission ceiling (MAX_ACTIVE = 64).
    let mut tokens = Vec::with_capacity(VECTOR_EXPORT_JOB_MAX_ACTIVE);
    for i in 0..VECTOR_EXPORT_JOB_MAX_ACTIVE {
        let mut t = 0u64;
        let s = make_start_spec(spans.as_request(0), 0, [i as u8; 16]);
        assert_eq!(
            unsafe { narwhal_vector_export_job_start_v1(&s, &mut t) },
            OK
        );
        tokens.push(t);
    }
    let mut overflow_tok = 0xCAFEu64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&spec, &mut overflow_tok) },
        ERR_LIMIT
    );
    assert_eq!(overflow_tok, 0xCAFEu64);
    // Releasing one frees a slot for admission.
    let popped = tokens.pop().unwrap();
    release_with_busy_retry(popped);
    let mut replacement = 0u64;
    assert_eq!(
        unsafe { narwhal_vector_export_job_start_v1(&spec, &mut replacement) },
        OK
    );
    tokens.push(replacement);
    for t in tokens {
        release_with_busy_retry(t);
    }
}

#[test]
fn task_local_header_declares_abi_version_structs_and_all_four_exports() {
    let header = include_str!("vector_export_job.h");
    for needle in [
        "NARWHAL_VECTOR_EXPORT_JOB_ABI_VERSION 1u",
        "NarwhalVectorExportJobStartV1",
        "NarwhalVectorExportJobStatusV1",
        "narwhal_vector_export_job_start_v1",
        "narwhal_vector_export_job_poll_v1",
        "narwhal_vector_export_job_cancel_v1",
        "narwhal_vector_export_job_release_v1",
        "NARWHAL_VECTOR_EXPORT_JOB_ERR_BUSY",
        "NARWHAL_VECTOR_EXPORT_JOB_ERR_PERSPECTIVE",
        "NARWHAL_VECTOR_EXPORT_JOB_ERR_UNSUPPORTED_FORMAT",
        "NARWHAL_VECTOR_EXPORT_JOB_ERR_EMPTY_SEGMENTS",
    ] {
        assert!(header.contains(needle), "header missing {needle}");
    }
}
