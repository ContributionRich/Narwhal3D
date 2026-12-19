// SPDX-License-Identifier: GPL-3.0-or-later
//! #673 SDK-only document-state snapshot archive: literal & lifecycle acceptance.
//!
//! Expected values and record decoding below use fixture literals and literal
//! header offsets rather than producer constants.

use narwhal_document_mirror::document_state_archive::*;
use sha2::{Digest, Sha256};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

const SENTINEL_TOKEN: u64 = 0xDEAD_BEEF_CAFE_BABE;
const DOC_ID: [u8; 16] = [
    0x67, 0x30, 0x00, 0x01, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC,
];
const LAYER_L_ID: [u8; 16] = [
    0x4C, 0x4C, 0x4C, 0x4C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];

fn build_nwdsnap1(
    version: u32,
    wchar_size: u32,
    archive_version: u32,
    sections: &[(u32, &[u8])],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"NWDSNAP1");
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&wchar_size.to_le_bytes());
    out.extend_from_slice(&archive_version.to_le_bytes());
    out.extend_from_slice(&(sections.len() as u32).to_le_bytes());
    for (tag, payload) in sections {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        out.extend_from_slice(payload);
    }
    out
}

fn fixture_properties_revision0() -> Vec<u8> {
    // Literal synthetic properties payload recording revision = 0.
    let mut out = b"PROPS_V80_REV=".to_vec();
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

fn fixture_settings_tol_layer() -> Vec<u8> {
    // Literal synthetic settings payload encoding tolerance 0.125 and current layer L.
    let mut out = b"SETTINGS_V80_TOL=".to_vec();
    out.extend_from_slice(&0.125f64.to_le_bytes());
    out.extend_from_slice(b";LAYER=");
    out.extend_from_slice(&LAYER_L_ID);
    out
}

fn fixture_doc_strings_kv() -> Vec<u8> {
    b"DOCSTR_V80:k=v".to_vec()
}

fn fixture_rdk_xml_w32() -> Vec<u8> {
    let text = "<rdk><sun enabled=\"1\"/></rdk>";
    let mut out = Vec::with_capacity(text.len() * 4);
    for ch in text.chars() {
        out.extend_from_slice(&(ch as u32).to_le_bytes());
    }
    out
}

fn extract_raw(
    abi_version: u32,
    record_size: u32,
    wchar_size: u32,
    flags: u32,
    doc_id: [u8; 16],
    snapshot: &[u8],
) -> (i32, u64) {
    let req = DocumentStateArchiveExtractV1 {
        abi_version,
        record_size,
        wchar_size,
        flags,
        document_id: doc_id,
        snapshot_bytes: snapshot.as_ptr(),
        snapshot_len: snapshot.len() as u64,
    };
    let mut token = SENTINEL_TOKEN;
    // SAFETY: `req` and `token` are distinct live stack locals.
    let status = unsafe { narwhal_document_state_archive_extract_v1(&req, &mut token) };
    (status, token)
}

fn extract_ok(wchar_size: u32, doc_id: [u8; 16], snapshot: &[u8]) -> u64 {
    let (status, token) = extract_raw(1, 48, wchar_size, 0, doc_id, snapshot);
    assert_eq!(status, 0);
    assert_ne!(token, 0);
    assert_ne!(token, SENTINEL_TOKEN);
    token
}

fn read_all(token: u64) -> Vec<u8> {
    // SAFETY: null/0 is the documented required-length query.
    let required = unsafe { narwhal_document_state_archive_read_v1(token, null_mut(), 0) };
    assert!(required > 96, "unexpected required length {required}");
    let mut buf = vec![0u8; required as usize];
    // SAFETY: `buf` has `required` writable bytes.
    let got = unsafe { narwhal_document_state_archive_read_v1(token, buf.as_mut_ptr(), buf.len()) };
    assert_eq!(got, required);
    buf
}

struct DecodedSection {
    tag: u32,
    original_offset: u64,
    payload: Vec<u8>,
}

struct DecodedArchive {
    token: u64,
    generation: u64,
    document_id: [u8; 16],
    wchar_size: u32,
    snapshot_len: u64,
    sha256: [u8; 32],
    sections: Vec<DecodedSection>,
}

/// Independent decoder using literal byte offsets from narwhal_document_state_archive.h.
fn decode_archive(bytes: &[u8]) -> Result<DecodedArchive, String> {
    let u32_at = |at: usize| -> Result<u32, String> {
        let slice = bytes
            .get(at..at + 4)
            .ok_or_else(|| format!("truncated u32 at {at}"))?;
        let arr: [u8; 4] = slice.try_into().map_err(|_| "u32 slice".to_string())?;
        Ok(u32::from_le_bytes(arr))
    };
    let u64_at = |at: usize| -> Result<u64, String> {
        let slice = bytes
            .get(at..at + 8)
            .ok_or_else(|| format!("truncated u64 at {at}"))?;
        let arr: [u8; 8] = slice.try_into().map_err(|_| "u64 slice".to_string())?;
        Ok(u64::from_le_bytes(arr))
    };

    if bytes.len() < 96 {
        return Err(format!(
            "archive shorter than 96-byte header: {}",
            bytes.len()
        ));
    }
    if u32_at(0)? != 1 {
        return Err("header abi_version != 1".into());
    }
    if u32_at(4)? != 96 {
        return Err("header record_size != 96".into());
    }
    let token = u64_at(8)?;
    let generation = u64_at(16)?;
    let document_id: [u8; 16] = bytes[24..40]
        .try_into()
        .map_err(|_| "document_id".to_string())?;
    let wchar_size = u32_at(40)?;
    let section_count = u32_at(44)?;
    let total_bytes = u64_at(48)?;
    let snapshot_len = u64_at(56)?;
    let sha256: [u8; 32] = bytes[64..96].try_into().map_err(|_| "sha256".to_string())?;
    if total_bytes as usize != bytes.len() {
        return Err(format!("total_bytes {total_bytes} != {}", bytes.len()));
    }
    if section_count < 2 {
        return Err(format!("section_count {section_count} < 2"));
    }

    let mut at = 96usize;
    let mut sections = Vec::with_capacity((section_count as usize).min(64));
    for _ in 0..section_count {
        if bytes.len() - at < 32 {
            return Err("truncated section prefix".into());
        }
        if u32_at(at)? != 1 {
            return Err("section abi_version != 1".into());
        }
        let rec_size = usize::try_from(u32_at(at + 4)?).map_err(|_| "rec_size".to_string())?;
        let tag = u32_at(at + 8)?;
        if u32_at(at + 12)? != 0 {
            return Err("section flags != 0".into());
        }
        let payload_len =
            usize::try_from(u64_at(at + 16)?).map_err(|_| "payload_len overflow".to_string())?;
        let original_offset = u64_at(at + 24)?;
        let expected_rec_size = payload_len
            .checked_add(32)
            .ok_or_else(|| "record size overflow".to_string())?;
        if rec_size != expected_rec_size {
            return Err("section record_size mismatch".into());
        }
        if rec_size > bytes.len() - at {
            return Err("section exceeds archive".into());
        }
        let payload_start = at + 32;
        let payload_end = payload_start + payload_len;
        let payload = bytes
            .get(payload_start..payload_end)
            .ok_or_else(|| "truncated section payload".to_string())?
            .to_vec();
        sections.push(DecodedSection {
            tag,
            original_offset,
            payload,
        });
        at = payload_end;
    }
    if at != bytes.len() {
        return Err("trailing bytes in archive".into());
    }
    Ok(DecodedArchive {
        token,
        generation,
        document_id,
        wchar_size,
        snapshot_len,
        sha256,
        sections,
    })
}

#[derive(Default)]
struct PrivateModelState {
    revision: u32,
    tolerance: f64,
    current_layer_id: [u8; 16],
    doc_strings: Vec<u8>,
    rdk_xml: Vec<u8>,
    callback_calls: usize,
    force_fail: bool,
    decode_error: Option<String>,
}

unsafe extern "C" fn test_apply_cb(
    ctx: *mut c_void,
    archive_bytes: *const u8,
    archive_len: usize,
) -> i32 {
    if ctx.is_null() || archive_bytes.is_null() {
        return -1;
    }
    // SAFETY: caller passes valid `&mut PrivateModelState` and pinned archive bytes.
    let state = unsafe { &mut *(ctx as *mut PrivateModelState) };
    state.callback_calls += 1;
    if state.force_fail {
        return -2;
    }
    let slice = unsafe { std::slice::from_raw_parts(archive_bytes, archive_len) };
    let decoded = match decode_archive(slice) {
        Ok(d) => d,
        Err(err) => {
            state.decode_error = Some(err);
            return -4;
        }
    };
    state.doc_strings.clear();
    state.rdk_xml.clear();
    for sec in &decoded.sections {
        match sec.tag {
            1 => {
                if sec.payload.starts_with(b"PROPS_V80_REV=") && sec.payload.len() >= 18 {
                    state.revision = u32::from_le_bytes(sec.payload[14..18].try_into().unwrap());
                }
            }
            2 => {
                // SETTINGS_V80_TOL=<f64>;LAYER=<16B>
                if sec.payload.starts_with(b"SETTINGS_V80_TOL=")
                    && sec.payload.len() >= 17 + 8 + 7 + 16
                {
                    state.tolerance = f64::from_le_bytes(sec.payload[17..25].try_into().unwrap());
                    state.current_layer_id = sec.payload[32..48].try_into().unwrap();
                }
            }
            3 => state.doc_strings.extend_from_slice(&sec.payload),
            4 => state.rdk_xml.extend_from_slice(&sec.payload),
            _ => return -3,
        }
    }
    0
}

#[test]
fn abi_sizes_and_literal_round_trip_restore_private_model() {
    let _g = serial();
    assert_eq!(narwhal_document_state_archive_abi(), 1);
    assert_eq!(std::mem::size_of::<DocumentStateArchiveExtractV1>(), 48);
    assert_eq!(
        std::mem::size_of::<DocumentStateArchiveRestorePrivateV1>(),
        64
    );

    let props = fixture_properties_revision0();
    let settings = fixture_settings_tol_layer();
    let strings = fixture_doc_strings_kv();
    let rdk = fixture_rdk_xml_w32();
    let snap = build_nwdsnap1(
        1,
        4,
        80,
        &[(1, &props), (2, &settings), (3, &strings), (4, &rdk)],
    );
    let snap_copy = snap.clone();

    // Repeated extraction keeps input snapshot untouched and yields independent tokens.
    let token1 = extract_ok(4, DOC_ID, &snap);
    let token2 = extract_ok(4, DOC_ID, &snap);
    assert_ne!(token1, token2);
    assert_eq!(snap, snap_copy);

    let bytes1 = read_all(token1);
    let decoded = decode_archive(&bytes1).unwrap();
    assert_eq!(decoded.token, token1);
    assert!(decoded.generation >= 1);
    assert_eq!(decoded.document_id, DOC_ID);
    assert_eq!(decoded.wchar_size, 4);
    assert_eq!(decoded.snapshot_len, snap.len() as u64);
    let expected_sha: [u8; 32] = Sha256::digest(&snap).into();
    assert_eq!(decoded.sha256, expected_sha);
    assert_eq!(decoded.sections.len(), 4);
    assert_eq!(decoded.sections[0].tag, 1);
    assert_eq!(decoded.sections[0].original_offset, 36);
    assert_eq!(decoded.sections[0].payload, props);
    assert_eq!(decoded.sections[1].tag, 2);
    assert_eq!(
        decoded.sections[1].original_offset,
        36 + props.len() as u64 + 12
    );
    assert_eq!(decoded.sections[1].payload, settings);
    assert_eq!(decoded.sections[2].tag, 3);
    assert_eq!(
        decoded.sections[2].original_offset,
        36 + props.len() as u64 + 12 + settings.len() as u64 + 12
    );
    assert_eq!(decoded.sections[2].payload, strings);
    assert_eq!(decoded.sections[3].tag, 4);
    assert_eq!(
        decoded.sections[3].original_offset,
        36 + props.len() as u64 + 12 + settings.len() as u64 + 12 + strings.len() as u64 + 12
    );
    assert_eq!(decoded.sections[3].payload, rdk);

    let bytes2 = read_all(token2);
    let decoded2 = decode_archive(&bytes2).unwrap();
    assert_eq!(decoded2.token, token2);
    assert!(decoded2.generation > decoded.generation);
    assert_eq!(decoded2.sha256, expected_sha);

    // Restore onto a dirty private model state and check independent restored values.
    let mut model = PrivateModelState {
        revision: 9,
        tolerance: 0.5,
        current_layer_id: [0xFF; 16],
        doc_strings: b"stale=drop".to_vec(),
        rdk_xml: b"old".to_vec(),
        callback_calls: 0,
        force_fail: false,
        decode_error: None,
    };
    let req = DocumentStateArchiveRestorePrivateV1 {
        abi_version: 1,
        record_size: 64,
        token: token1,
        expected_generation: decoded.generation,
        expected_wchar_size: 4,
        flags: RESTORE_FLAG_CHECK_DOCUMENT_ID | RESTORE_FLAG_CHECK_GENERATION,
        expected_document_id: DOC_ID,
        apply_cb: Some(test_apply_cb),
        apply_ctx: (&mut model as *mut PrivateModelState).cast(),
    };
    let rc = unsafe { narwhal_document_state_archive_restore_private_v1(&req) };
    assert_eq!(rc, 0);
    assert_eq!(model.decode_error, None);
    assert_eq!(model.callback_calls, 1);
    assert_eq!(model.revision, 0);
    assert_eq!(model.tolerance, 0.125);
    assert_eq!(model.current_layer_id, LAYER_L_ID);
    assert_eq!(model.doc_strings, strings);
    assert_eq!(model.rdk_xml, rdk);

    assert_eq!(narwhal_document_state_archive_release_v1(token1), 0);
    assert_eq!(narwhal_document_state_archive_release_v1(token2), 0);

    // wchar_size = 2 (UTF-16) and multiple document string sections in order.
    let rdk_u16: Vec<u8> = "<rdk/>"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let snap_u16 = build_nwdsnap1(
        1,
        2,
        80,
        &[
            (1, &props),
            (2, &settings),
            (3, b"s1"),
            (3, b"s2"),
            (4, &rdk_u16),
        ],
    );
    let token_u16 = extract_ok(2, [0u8; 16], &snap_u16);
    let decoded_u16 = decode_archive(&read_all(token_u16)).unwrap();
    assert_eq!(decoded_u16.wchar_size, 2);
    assert_eq!(decoded_u16.document_id, [0u8; 16]);
    assert_eq!(decoded_u16.sections.len(), 5);
    assert_eq!(decoded_u16.sections[2].payload, b"s1");
    assert_eq!(decoded_u16.sections[3].payload, b"s2");
    assert_eq!(decoded_u16.sections[4].payload, rdk_u16);
    assert_eq!(narwhal_document_state_archive_release_v1(token_u16), 0);
}

#[test]
fn read_insufficient_capacity_and_bad_descriptors_leave_output_untouched() {
    let _g = serial();
    let props = fixture_properties_revision0();
    let settings = fixture_settings_tol_layer();
    let snap = build_nwdsnap1(1, 4, 80, &[(1, &props), (2, &settings)]);
    let token = extract_ok(4, DOC_ID, &snap);

    let required = unsafe { narwhal_document_state_archive_read_v1(token, null_mut(), 0) };
    assert!(required > 96);

    for cap in [0usize, 1, 32, 96, (required as usize) - 1] {
        let mut buf = vec![0xA5u8; cap.max(16)];
        let got = unsafe { narwhal_document_state_archive_read_v1(token, buf.as_mut_ptr(), cap) };
        assert_eq!(
            got, required,
            "capacity {cap} should report required length"
        );
        assert!(
            buf.iter().all(|b| *b == 0xA5),
            "capacity {cap} must leave output bytes untouched"
        );
    }

    // Tail bytes beyond `required` also stay untouched when capacity > required.
    let mut big = vec![0x5Au8; (required as usize) + 17];
    let got = unsafe { narwhal_document_state_archive_read_v1(token, big.as_mut_ptr(), big.len()) };
    assert_eq!(got, required);
    assert!(big[required as usize..].iter().all(|b| *b == 0x5A));

    // Invalid descriptors and unknown/zero tokens return negated status without touching output.
    assert_eq!(
        unsafe { narwhal_document_state_archive_read_v1(token, null_mut(), 8) },
        -3
    );
    assert_eq!(
        unsafe {
            narwhal_document_state_archive_read_v1(
                token,
                big.as_mut_ptr(),
                (isize::MAX as usize) + 1,
            )
        },
        -3
    );
    let mut sentinel_buf = [0xC3u8; 32];
    assert_eq!(
        unsafe { narwhal_document_state_archive_read_v1(0, sentinel_buf.as_mut_ptr(), 32) },
        -1
    );
    assert_eq!(
        unsafe {
            narwhal_document_state_archive_read_v1(999_999_999, sentinel_buf.as_mut_ptr(), 32)
        },
        -1
    );
    assert!(sentinel_buf.iter().all(|b| *b == 0xC3));

    assert_eq!(narwhal_document_state_archive_release_v1(token), 0);
    assert_eq!(
        unsafe { narwhal_document_state_archive_read_v1(token, sentinel_buf.as_mut_ptr(), 32) },
        -1
    );
    assert!(sentinel_buf.iter().all(|b| *b == 0xC3));
}

#[test]
fn framing_and_abi_malformed_inputs_refuse_without_output() {
    let _g = serial();
    let props = fixture_properties_revision0();
    let settings = fixture_settings_tol_layer();
    let valid_snap = build_nwdsnap1(1, 4, 80, &[(1, &props), (2, &settings)]);

    // 1. Bad ABI version / record_size / flags / wchar_size / pointers / overlap.
    assert_eq!(
        extract_raw(2, 48, 4, 0, DOC_ID, &valid_snap),
        (2, SENTINEL_TOKEN)
    );
    assert_eq!(
        extract_raw(1, 40, 4, 0, DOC_ID, &valid_snap),
        (3, SENTINEL_TOKEN)
    );
    assert_eq!(
        extract_raw(1, 48, 8, 0, DOC_ID, &valid_snap),
        (3, SENTINEL_TOKEN)
    );
    assert_eq!(
        extract_raw(1, 48, 4, 1, DOC_ID, &valid_snap),
        (3, SENTINEL_TOKEN)
    );

    let req = DocumentStateArchiveExtractV1 {
        abi_version: 1,
        record_size: 48,
        wchar_size: 4,
        flags: 0,
        document_id: DOC_ID,
        snapshot_bytes: valid_snap.as_ptr(),
        snapshot_len: valid_snap.len() as u64,
    };
    let mut tok = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_document_state_archive_extract_v1(null(), &mut tok) },
        3
    );
    assert_eq!(tok, SENTINEL_TOKEN);
    assert_eq!(
        unsafe { narwhal_document_state_archive_extract_v1(&req, null_mut()) },
        3
    );
    let overlap_req = DocumentStateArchiveExtractV1 {
        abi_version: 1,
        record_size: 48,
        wchar_size: 4,
        flags: 0,
        document_id: DOC_ID,
        snapshot_bytes: (&tok as *const u64).cast::<u8>(),
        snapshot_len: 8,
    };
    assert_eq!(
        unsafe { narwhal_document_state_archive_extract_v1(&overlap_req, &mut tok) },
        3
    );
    assert_eq!(tok, SENTINEL_TOKEN);

    // 2. Missing properties -> CORRUPT (4).
    let missing_props = build_nwdsnap1(1, 4, 80, &[(2, &settings)]);
    assert_eq!(
        extract_raw(1, 48, 4, 0, DOC_ID, &missing_props),
        (4, SENTINEL_TOKEN)
    );

    // 3. Duplicate settings -> CORRUPT (4).
    let dup_settings = build_nwdsnap1(1, 4, 80, &[(1, &props), (2, &settings), (2, &settings)]);
    assert_eq!(
        extract_raw(1, 48, 4, 0, DOC_ID, &dup_settings),
        (4, SENTINEL_TOKEN)
    );

    // 4. Wrong wchar width (snapshot says 2, request says 4) -> CORRUPT (4).
    let wrong_wchar = build_nwdsnap1(1, 2, 80, &[(1, &props), (2, &settings)]);
    assert_eq!(
        extract_raw(1, 48, 4, 0, DOC_ID, &wrong_wchar),
        (4, SENTINEL_TOKEN)
    );

    // 5. Trailing sections after RDK XML -> CORRUPT (4).
    let rdk = fixture_rdk_xml_w32();
    let doc_str = fixture_doc_strings_kv();
    let trailing_section = build_nwdsnap1(
        1,
        4,
        80,
        &[(1, &props), (2, &settings), (4, &rdk), (3, &doc_str)],
    );
    assert_eq!(
        extract_raw(1, 48, 4, 0, DOC_ID, &trailing_section),
        (4, SENTINEL_TOKEN)
    );

    // 6. Trailing bytes after final section -> CORRUPT (4).
    let mut trailing_bytes = valid_snap.clone();
    trailing_bytes.push(0x99);
    assert_eq!(
        extract_raw(1, 48, 4, 0, DOC_ID, &trailing_bytes),
        (4, SENTINEL_TOKEN)
    );

    // 7. Unsupported snapshot version -> VERSION_MISMATCH (2).
    let bad_ver = build_nwdsnap1(2, 4, 80, &[(1, &props), (2, &settings)]);
    assert_eq!(
        extract_raw(1, 48, 4, 0, DOC_ID, &bad_ver),
        (2, SENTINEL_TOKEN)
    );

    // 8. Empty snapshot -> CORRUPT (4), null snapshot_bytes with nonzero len -> INVALID (3),
    //    declared section count > MAX_SECTIONS -> LIMIT (5).
    assert_eq!(extract_raw(1, 48, 4, 0, DOC_ID, &[]), (4, SENTINEL_TOKEN));
    let mut too_many_sections = Vec::new();
    too_many_sections.extend_from_slice(b"NWDSNAP1");
    too_many_sections.extend_from_slice(&1u32.to_le_bytes());
    too_many_sections.extend_from_slice(&4u32.to_le_bytes());
    too_many_sections.extend_from_slice(&80u32.to_le_bytes());
    too_many_sections.extend_from_slice(&((MAX_SECTIONS as u32) + 1).to_le_bytes());
    assert_eq!(
        extract_raw(1, 48, 4, 0, DOC_ID, &too_many_sections),
        (5, SENTINEL_TOKEN)
    );
    let null_snap_req = DocumentStateArchiveExtractV1 {
        abi_version: 1,
        record_size: 48,
        wchar_size: 4,
        flags: 0,
        document_id: DOC_ID,
        snapshot_bytes: null(),
        snapshot_len: 32,
    };
    assert_eq!(
        unsafe { narwhal_document_state_archive_extract_v1(&null_snap_req, &mut tok) },
        3
    );
    assert_eq!(tok, SENTINEL_TOKEN);
}

#[test]
fn restore_stale_cancel_and_apply_error_controls() {
    let _g = serial();
    let props = fixture_properties_revision0();
    let settings = fixture_settings_tol_layer();
    let snap = build_nwdsnap1(1, 4, 80, &[(1, &props), (2, &settings)]);
    let token = extract_ok(4, DOC_ID, &snap);
    let decoded = decode_archive(&read_all(token)).unwrap();

    let mut model = PrivateModelState::default();
    let base_req = DocumentStateArchiveRestorePrivateV1 {
        abi_version: 1,
        record_size: 64,
        token,
        expected_generation: decoded.generation,
        expected_wchar_size: 4,
        flags: RESTORE_FLAG_CHECK_DOCUMENT_ID | RESTORE_FLAG_CHECK_GENERATION,
        expected_document_id: DOC_ID,
        apply_cb: Some(test_apply_cb),
        apply_ctx: (&mut model as *mut PrivateModelState).cast(),
    };

    // Wrong ABI version / record_size / flags / wchar / NULL cb / stale gen / stale doc_id.
    let mut bad_abi = base_req;
    bad_abi.abi_version = 2;
    assert_eq!(
        unsafe { narwhal_document_state_archive_restore_private_v1(&bad_abi) },
        2
    );

    let mut bad_size = base_req;
    bad_size.record_size = 32;
    assert_eq!(
        unsafe { narwhal_document_state_archive_restore_private_v1(&bad_size) },
        3
    );

    let mut bad_flags = base_req;
    bad_flags.flags = 0x80;
    assert_eq!(
        unsafe { narwhal_document_state_archive_restore_private_v1(&bad_flags) },
        3
    );

    let mut null_cb = base_req;
    null_cb.apply_cb = None;
    assert_eq!(
        unsafe { narwhal_document_state_archive_restore_private_v1(&null_cb) },
        3
    );

    let mut bad_wchar = base_req;
    bad_wchar.expected_wchar_size = 2;
    assert_eq!(
        unsafe { narwhal_document_state_archive_restore_private_v1(&bad_wchar) },
        4
    );

    let mut stale_gen = base_req;
    stale_gen.expected_generation = decoded.generation + 1;
    assert_eq!(
        unsafe { narwhal_document_state_archive_restore_private_v1(&stale_gen) },
        10
    );

    let mut stale_doc = base_req;
    stale_doc.expected_document_id[0] ^= 1;
    assert_eq!(
        unsafe { narwhal_document_state_archive_restore_private_v1(&stale_doc) },
        10
    );
    assert_eq!(model.callback_calls, 0);

    // Callback failure maps to APPLY_FAILED (12).
    model.force_fail = true;
    assert_eq!(
        unsafe { narwhal_document_state_archive_restore_private_v1(&base_req) },
        12
    );
    assert_eq!(model.callback_calls, 1);
    model.force_fail = false;

    // Cancel rejects subsequent restore/read with CANCELLED (11), release frees once.
    assert_eq!(narwhal_document_state_archive_cancel_v1(token), 0);
    assert_eq!(narwhal_document_state_archive_cancel_v1(token), 0);
    assert_eq!(
        unsafe { narwhal_document_state_archive_restore_private_v1(&base_req) },
        11
    );
    assert_eq!(
        unsafe { narwhal_document_state_archive_read_v1(token, null_mut(), 0) },
        -11
    );
    assert_eq!(model.callback_calls, 1);

    assert_eq!(narwhal_document_state_archive_release_v1(token), 0);
    assert_eq!(narwhal_document_state_archive_release_v1(token), 1);
    assert_eq!(narwhal_document_state_archive_cancel_v1(token), 1);
}

#[derive(Default)]
struct SyncFlags {
    entered: bool,
    proceed: bool,
    finished: bool,
}

struct BlockingApplyState {
    token: u64,
    sync: (Mutex<SyncFlags>, Condvar),
    results: Mutex<BlockingResults>,
}

#[derive(Default)]
struct BlockingResults {
    reentrant_release_rc: i32,
    reentrant_stats_rc: i32,
    reentrant_leases: u64,
    decode_error: Option<String>,
}

unsafe extern "C" fn blocking_apply_cb(
    ctx: *mut c_void,
    archive_bytes: *const u8,
    archive_len: usize,
) -> i32 {
    let state = unsafe { &*(ctx as *const BlockingApplyState) };
    let slice = unsafe { std::slice::from_raw_parts(archive_bytes, archive_len) };
    let decode_err = decode_archive(slice).err();

    // Prove no Rust locks are held across callback by calling stats_v1 and release_v1 re-entrantly.
    let mut leases = 0u64;
    let stats_rc = unsafe {
        narwhal_document_state_archive_stats_v1(null_mut(), &mut leases, null_mut(), null_mut())
    };
    let release_rc = narwhal_document_state_archive_release_v1(state.token);

    if let Ok(mut res) = state.results.lock() {
        res.reentrant_stats_rc = stats_rc;
        res.reentrant_leases = leases;
        res.reentrant_release_rc = release_rc;
        res.decode_error = decode_err;
    }

    let (lock, cv) = &state.sync;
    let mut flags = lock.lock().unwrap_or_else(|e| e.into_inner());
    flags.entered = true;
    cv.notify_all();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !flags.proceed {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return -5;
        }
        let (next, _) = cv
            .wait_timeout(flags, remaining)
            .unwrap_or_else(|e| e.into_inner());
        flags = next;
    }
    0
}

struct WorkerGuard {
    state: Arc<BlockingApplyState>,
    handle: Option<thread::JoinHandle<i32>>,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        {
            let (lock, cv) = &self.state.sync;
            let mut flags = lock.lock().unwrap_or_else(|e| e.into_inner());
            flags.proceed = true;
            cv.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let _ = narwhal_document_state_archive_release_v1(self.state.token);
        let _ = narwhal_document_state_archive_close_v1();
        let _ = narwhal_document_state_archive_reopen_v1();
    }
}

#[test]
fn close_and_release_return_busy_until_active_lease_drains() {
    let _g = serial();
    let props = fixture_properties_revision0();
    let settings = fixture_settings_tol_layer();
    let snap = build_nwdsnap1(1, 4, 80, &[(1, &props), (2, &settings)]);
    let active_token = extract_ok(4, DOC_ID, &snap);
    let idle_token = extract_ok(4, DOC_ID, &snap);

    let shared = Arc::new(BlockingApplyState {
        token: active_token,
        sync: (Mutex::new(SyncFlags::default()), Condvar::new()),
        results: Mutex::new(BlockingResults {
            reentrant_release_rc: -1,
            reentrant_stats_rc: -1,
            reentrant_leases: 0,
            decode_error: None,
        }),
    });

    let worker_state = Arc::clone(&shared);
    let handle = thread::spawn(move || {
        let req = DocumentStateArchiveRestorePrivateV1 {
            abi_version: 1,
            record_size: 64,
            token: worker_state.token,
            expected_generation: 0,
            expected_wchar_size: 4,
            flags: 0,
            expected_document_id: [0; 16],
            apply_cb: Some(blocking_apply_cb),
            apply_ctx: Arc::as_ptr(&worker_state) as *mut c_void,
        };
        let rc = unsafe { narwhal_document_state_archive_restore_private_v1(&req) };
        let (lock, cv) = &worker_state.sync;
        let mut flags = lock.lock().unwrap_or_else(|e| e.into_inner());
        flags.finished = true;
        cv.notify_all();
        rc
    });
    let mut worker = WorkerGuard {
        state: Arc::clone(&shared),
        handle: Some(handle),
    };

    // Bounded wait until callback is entered or worker terminates early.
    {
        let (lock, cv) = &shared.sync;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !st.entered && !st.finished {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for restore callback entry"
            );
            let (next, _) = cv
                .wait_timeout(st, remaining)
                .unwrap_or_else(|e| e.into_inner());
            st = next;
        }
        assert!(st.entered, "worker exited before entering apply callback");
    }

    // While leased: release returns BUSY (6), close drains idle_token and returns BUSY (6),
    // new acquisitions are rejected with CLOSED (9).
    assert_eq!(narwhal_document_state_archive_release_v1(active_token), 6);
    assert_eq!(narwhal_document_state_archive_cancel_v1(active_token), 6);
    assert_eq!(narwhal_document_state_archive_close_v1(), 6);
    assert_eq!(extract_raw(1, 48, 4, 0, DOC_ID, &snap), (9, SENTINEL_TOKEN));
    assert_eq!(
        unsafe { narwhal_document_state_archive_read_v1(active_token, null_mut(), 0) },
        -9
    );

    let (mut live, mut leases, mut bytes, mut closed) = (0u64, 0u64, 0u64, 0u32);
    assert_eq!(
        unsafe {
            narwhal_document_state_archive_stats_v1(&mut live, &mut leases, &mut bytes, &mut closed)
        },
        0
    );
    assert_eq!(live, 1);
    assert_eq!(leases, 1);
    assert!(bytes > 0);
    assert_eq!(closed, 1);
    // idle_token was already drained by close_v1.
    assert_eq!(narwhal_document_state_archive_release_v1(idle_token), 1);

    // Unblock worker and verify drain completes cleanly.
    {
        let (lock, cv) = &shared.sync;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.proceed = true;
        cv.notify_all();
    }
    assert_eq!(worker.handle.take().unwrap().join().unwrap(), 0);
    let res = shared.results.lock().unwrap();
    assert_eq!(res.decode_error, None);
    assert_eq!(res.reentrant_stats_rc, 0);
    assert_eq!(res.reentrant_leases, 1);
    assert_eq!(res.reentrant_release_rc, 6);
    drop(res);

    // Retry release & close after lease drained -> OK, and store is empty.
    assert_eq!(narwhal_document_state_archive_release_v1(active_token), 0);
    assert_eq!(narwhal_document_state_archive_release_v1(active_token), 1);
    assert_eq!(narwhal_document_state_archive_close_v1(), 0);
    assert_eq!(
        unsafe {
            narwhal_document_state_archive_stats_v1(&mut live, &mut leases, &mut bytes, &mut closed)
        },
        0
    );
    assert_eq!((live, leases, bytes, closed), (0, 0, 0, 1));
    assert_eq!(narwhal_document_state_archive_reopen_v1(), 0);
}
