// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for A1 native view discriminated SDK geometry and
//! exact-master pages (`geometry_records.rs` + C ABI v1).

use narwhal_document_mirror::geometry_records::{
    acquire_page_lease, close_view, format_uuid, narwhal_geometry_records_abi,
    narwhal_geometry_records_close_v1, narwhal_geometry_records_next_v1,
    narwhal_geometry_records_open_v1, open_view, DisplayProxyInput, GeometryReprInput,
    NarwhalGeometryRecordInputV1, NarwhalGeometryRecordsOpenRequestV1,
    NarwhalGeometryRecordsPageInfoV1, NarwhalGeometryRecordsRefusalV1, ABI_VERSION, ABSENT,
    BUFFER_TOO_SMALL, BUSY, CANCELLED, CANONICAL_ARCHIVE_VERSION, CORRUPT, FLAG_HAS_DISPLAY_PROXY,
    FLAG_HAS_RECIPE, GENERATION_MISMATCH, INVALID, LIMIT, OK, PAGE_HEADER_SIZE,
    PAGE_RECORD_HEADER_SIZE, REPR_OCCT_MASTER, REPR_SDK_GEOMETRY, SPAN_DISPLAY_PROXY, SPAN_NONE,
    SPAN_OCCT_BINTOOLS, SPAN_SDK_ARCHIVE,
};
use sha2::{Digest, Sha256};
use std::ptr::{null, null_mut};

const UUID_A: [u8; 16] = *b"\x10\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x0a";
const UUID_B: [u8; 16] = *b"\x10\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x0b";
const UUID_P: [u8; 16] = *b"\x10\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x0c";
const UUID_UNKNOWN: [u8; 16] = *b"\x99\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x99";

// Independent synthetic literal payloads representing:
// - Cylinder A: exact openNURBS 3DM brep archive payload (3 faces: 2 planes, 1 cylinder)
// - Circle B: exact openNURBS 3DM rational degree-2 / 9-CV curve archive payload
// - Master P: exact OCCT BinTools cylinder payload + deliberately faceted display proxy
const SDK_CYLINDER_A_BYTES: &[u8] =
    b"3D Geometry File Format 80\0ON_Brep:cylinder_r2_h5:faces=3:planes=2:cylinders=1";
const SDK_CIRCLE_B_BYTES: &[u8] =
    b"3D Geometry File Format 80\0ON_NurbsCurve:circle_r3:degree=2:rational=1:cvs=9";
const OCCT_BINTOOLS_P_BYTES: &[u8] =
    b"DBRep_DrawableShape\nCASCADE_BREP_V1\nCYLINDER_R2_H5_FACES_3_PLANES_2_CYLINDER_1\n";
const FACETED_PROXY_P_BYTES: &[u8] =
    b"3D Geometry File Format 80\0ON_Mesh:faceted_display_proxy:tris=24";
const KEY_P: &str = "m-11111111-1111-1111-1111-111111111111";
const WRAPPER_P: &str = "TopoDS_Solid";
const RECIPE_P: &str = r#"{"kind":"cylinder","radius":2.0,"height":5.0}"#;
const GEN_P: u64 = 7;

fn test_sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

fn read_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedPageHeader {
    abi_version: u32,
    record_size: u32,
    view_token: u64,
    cursor_start: u64,
    page_bytes: u64,
    record_count: u32,
    total_records: u32,
    remaining_records: u32,
    flags: u32,
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedPageRecord {
    abi_version: u32,
    record_size: u32,
    repr_kind: u32,
    flags: u32,
    uuid: [u8; 16],
    primary_span_tag: u32,
    proxy_span_tag: u32,
    sdk_archive_version: u32,
    reserved: u32,
    generation: u64,
    primary_sha256: [u8; 32],
    proxy_sha256: [u8; 32],
    primary: Vec<u8>,
    key: Vec<u8>,
    wrapper: Vec<u8>,
    recipe: Vec<u8>,
    proxy: Vec<u8>,
}

/// Independent binary decoder derived directly from `narwhal_geometry_records.h`
/// wire-offset definitions.
fn decode_page_independently(page: &[u8]) -> (DecodedPageHeader, Vec<DecodedPageRecord>) {
    assert!(page.len() >= PAGE_HEADER_SIZE);
    let hdr = DecodedPageHeader {
        abi_version: read_u32(page, 0),
        record_size: read_u32(page, 4),
        view_token: read_u64(page, 8),
        cursor_start: read_u64(page, 16),
        page_bytes: read_u64(page, 24),
        record_count: read_u32(page, 32),
        total_records: read_u32(page, 36),
        remaining_records: read_u32(page, 40),
        flags: read_u32(page, 44),
    };
    assert_eq!(hdr.abi_version, ABI_VERSION);
    assert_eq!(hdr.record_size as usize, PAGE_HEADER_SIZE);
    assert_eq!(hdr.page_bytes as usize, page.len());

    let mut records = Vec::with_capacity(hdr.record_count as usize);
    let mut at = PAGE_HEADER_SIZE;
    for _ in 0..hdr.record_count {
        assert!(page.len() - at >= PAGE_RECORD_HEADER_SIZE);
        let r = &page[at..];
        let rec_abi = read_u32(r, 0);
        let rec_size = read_u32(r, 4) as usize;
        assert_eq!(rec_abi, ABI_VERSION);
        assert!(rec_size >= PAGE_RECORD_HEADER_SIZE && rec_size <= page.len() - at);
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&r[16..32]);
        let primary_len = read_u64(r, 56) as usize;
        let key_len = read_u64(r, 64) as usize;
        let wrapper_len = read_u64(r, 72) as usize;
        let recipe_len = read_u64(r, 80) as usize;
        let proxy_len = read_u64(r, 88) as usize;
        assert_eq!(
            PAGE_RECORD_HEADER_SIZE + primary_len + key_len + wrapper_len + recipe_len + proxy_len,
            rec_size
        );
        let mut primary_sha256 = [0u8; 32];
        primary_sha256.copy_from_slice(&r[96..128]);
        let mut proxy_sha256 = [0u8; 32];
        proxy_sha256.copy_from_slice(&r[128..160]);
        let mut body = PAGE_RECORD_HEADER_SIZE;
        let primary = r[body..body + primary_len].to_vec();
        body += primary_len;
        let key = r[body..body + key_len].to_vec();
        body += key_len;
        let wrapper = r[body..body + wrapper_len].to_vec();
        body += wrapper_len;
        let recipe = r[body..body + recipe_len].to_vec();
        body += recipe_len;
        let proxy = r[body..body + proxy_len].to_vec();
        body += proxy_len;
        assert_eq!(body, rec_size);
        records.push(DecodedPageRecord {
            abi_version: rec_abi,
            record_size: rec_size as u32,
            repr_kind: read_u32(r, 8),
            flags: read_u32(r, 12),
            uuid,
            primary_span_tag: read_u32(r, 32),
            proxy_span_tag: read_u32(r, 36),
            sdk_archive_version: read_u32(r, 40),
            reserved: read_u32(r, 44),
            generation: read_u64(r, 48),
            primary_sha256,
            proxy_sha256,
            primary,
            key,
            wrapper,
            recipe,
            proxy,
        });
        at += rec_size;
    }
    assert_eq!(at, page.len());
    (hdr, records)
}

fn empty_refusal() -> NarwhalGeometryRecordsRefusalV1 {
    NarwhalGeometryRecordsRefusalV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsRefusalV1>() as u32,
        status: 0,
        message_len: 0,
        object_uuid: [0u8; 16],
        message: [0u8; 256],
    }
}

fn empty_page_info() -> NarwhalGeometryRecordsPageInfoV1 {
    NarwhalGeometryRecordsPageInfoV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsPageInfoV1>() as u32,
        records_written: 0,
        remaining_records: 0,
        bytes_written: 0,
        required_bytes: 0,
        cursor_before: 0,
        cursor_after: 0,
    }
}

fn c_sdk_record(uuid: [u8; 16], archive: &[u8]) -> NarwhalGeometryRecordInputV1 {
    NarwhalGeometryRecordInputV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordInputV1>() as u32,
        repr_kind: REPR_SDK_GEOMETRY,
        flags: 0,
        uuid,
        master_uuid: [0u8; 16],
        sdk_archive_version: CANONICAL_ARCHIVE_VERSION,
        reserved: 0,
        generation: 0,
        read_generation: 0,
        expected_primary_len: archive.len() as u64,
        primary_ptr: archive.as_ptr(),
        primary_len: archive.len() as u64,
        primary_sha256: test_sha256(archive),
        key_ptr: null(),
        key_len: 0,
        wrapper_ptr: null(),
        wrapper_len: 0,
        recipe_ptr: null(),
        recipe_len: 0,
        proxy_ptr: null(),
        proxy_len: 0,
        proxy_sha256: [0u8; 32],
    }
}

fn c_master_record(
    uuid: [u8; 16],
    bintools: &[u8],
    key: &[u8],
    wrapper: &[u8],
    recipe: &[u8],
    proxy: Option<&[u8]>,
) -> NarwhalGeometryRecordInputV1 {
    let (proxy_ptr, proxy_len, proxy_sha256, flags, sdk_archive_version) = match proxy {
        Some(p) => (
            p.as_ptr(),
            p.len() as u64,
            test_sha256(p),
            FLAG_HAS_DISPLAY_PROXY,
            CANONICAL_ARCHIVE_VERSION,
        ),
        None => (null(), 0, [0u8; 32], 0, 0),
    };
    NarwhalGeometryRecordInputV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordInputV1>() as u32,
        repr_kind: REPR_OCCT_MASTER,
        flags,
        uuid,
        master_uuid: uuid,
        sdk_archive_version,
        reserved: 0,
        generation: GEN_P,
        read_generation: GEN_P,
        expected_primary_len: bintools.len() as u64,
        primary_ptr: bintools.as_ptr(),
        primary_len: bintools.len() as u64,
        primary_sha256: test_sha256(bintools),
        key_ptr: if key.is_empty() { null() } else { key.as_ptr() },
        key_len: key.len() as u64,
        wrapper_ptr: if wrapper.is_empty() {
            null()
        } else {
            wrapper.as_ptr()
        },
        wrapper_len: wrapper.len() as u64,
        recipe_ptr: if recipe.is_empty() {
            null()
        } else {
            recipe.as_ptr()
        },
        recipe_len: recipe.len() as u64,
        proxy_ptr,
        proxy_len,
        proxy_sha256,
    }
}

fn refusal_message(r: &NarwhalGeometryRecordsRefusalV1) -> &str {
    let len = (r.message_len as usize).min(r.message.len());
    std::str::from_utf8(&r.message[..len]).unwrap()
}

#[test]
fn sdk_geometry_and_occt_master_c_abi_round_trip_preserves_exact_discriminators_and_bytes() {
    assert_eq!(narwhal_geometry_records_abi(), ABI_VERSION);
    let inputs = [
        c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES),
        c_sdk_record(UUID_B, SDK_CIRCLE_B_BYTES),
        c_master_record(
            UUID_P,
            OCCT_BINTOOLS_P_BYTES,
            KEY_P.as_bytes(),
            WRAPPER_P.as_bytes(),
            RECIPE_P.as_bytes(),
            Some(FACETED_PROXY_P_BYTES),
        ),
    ];
    let req = NarwhalGeometryRecordsOpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        record_count: inputs.len() as u64,
        records: inputs.as_ptr(),
        filter_count: 0,
        filter_byte_len: 0,
        filter_uuids: null(),
    };
    let mut token: u64 = 0;
    let mut refusal = empty_refusal();
    let status = unsafe { narwhal_geometry_records_open_v1(&req, &mut token, &mut refusal) };
    assert_eq!(status, OK);
    assert_ne!(token, 0);

    let mut buf = vec![0u8; 64 * 1024];
    let mut info = empty_page_info();
    let mut required = 0u64;
    let next_status = unsafe {
        narwhal_geometry_records_next_v1(
            token,
            0,
            buf.as_mut_ptr(),
            buf.len(),
            &mut info,
            &mut required,
        )
    };
    assert_eq!(next_status, OK);
    assert_eq!(info.records_written, 3);
    assert_eq!(info.remaining_records, 0);
    assert_eq!(info.cursor_before, 0);
    assert_eq!(info.cursor_after, 3);
    assert_eq!(info.bytes_written, required);

    let (hdr, recs) = decode_page_independently(&buf[..info.bytes_written as usize]);
    assert_eq!(hdr.view_token, token);
    assert_eq!(hdr.total_records, 3);
    assert_eq!(hdr.remaining_records, 0);
    assert_eq!(recs.len(), 3);

    // Record 0: SDK_GEOMETRY cylinder A
    assert_eq!(recs[0].repr_kind, REPR_SDK_GEOMETRY);
    assert_eq!(recs[0].flags, 0);
    assert_eq!(recs[0].uuid, UUID_A);
    assert_eq!(recs[0].primary_span_tag, SPAN_SDK_ARCHIVE);
    assert_eq!(recs[0].proxy_span_tag, SPAN_NONE);
    assert_eq!(recs[0].sdk_archive_version, CANONICAL_ARCHIVE_VERSION);
    assert_eq!(recs[0].generation, 0);
    assert_eq!(recs[0].primary_sha256, test_sha256(SDK_CYLINDER_A_BYTES));
    assert_eq!(recs[0].primary, SDK_CYLINDER_A_BYTES);
    assert!(
        recs[0].key.is_empty()
            && recs[0].wrapper.is_empty()
            && recs[0].recipe.is_empty()
            && recs[0].proxy.is_empty()
    );

    // Record 1: SDK_GEOMETRY circle B
    assert_eq!(recs[1].repr_kind, REPR_SDK_GEOMETRY);
    assert_eq!(recs[1].uuid, UUID_B);
    assert_eq!(recs[1].primary_span_tag, SPAN_SDK_ARCHIVE);
    assert_eq!(recs[1].proxy_span_tag, SPAN_NONE);
    assert_eq!(recs[1].primary_sha256, test_sha256(SDK_CIRCLE_B_BYTES));
    assert_eq!(recs[1].primary, SDK_CIRCLE_B_BYTES);

    // Record 2: OCCT_MASTER P (exact BinTools + wrapper + recipe + key + DISPLAY_PROXY)
    assert_eq!(recs[2].repr_kind, REPR_OCCT_MASTER);
    assert_eq!(recs[2].flags, FLAG_HAS_DISPLAY_PROXY | FLAG_HAS_RECIPE);
    assert_eq!(recs[2].uuid, UUID_P);
    assert_eq!(recs[2].primary_span_tag, SPAN_OCCT_BINTOOLS);
    assert_eq!(recs[2].proxy_span_tag, SPAN_DISPLAY_PROXY);
    assert_eq!(recs[2].sdk_archive_version, CANONICAL_ARCHIVE_VERSION);
    assert_eq!(recs[2].generation, GEN_P);
    assert_eq!(recs[2].primary_sha256, test_sha256(OCCT_BINTOOLS_P_BYTES));
    assert_eq!(recs[2].proxy_sha256, test_sha256(FACETED_PROXY_P_BYTES));
    assert_eq!(recs[2].primary, OCCT_BINTOOLS_P_BYTES);
    assert_eq!(recs[2].key, KEY_P.as_bytes());
    assert_eq!(recs[2].wrapper, WRAPPER_P.as_bytes());
    assert_eq!(recs[2].recipe, RECIPE_P.as_bytes());
    assert_eq!(recs[2].proxy, FACETED_PROXY_P_BYTES);

    assert_eq!(narwhal_geometry_records_close_v1(token), OK);
    assert_eq!(narwhal_geometry_records_close_v1(token), ABSENT);
}

#[test]
fn missing_occt_master_bintools_refuses_p_uuid_even_with_proxy_key_and_recipe() {
    // Include valid A and B before missing-master P to prove zero partial page / token!
    let mut rec_p = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        KEY_P.as_bytes(),
        WRAPPER_P.as_bytes(),
        RECIPE_P.as_bytes(),
        Some(FACETED_PROXY_P_BYTES),
    );
    rec_p.primary_ptr = null();
    rec_p.primary_len = 0;
    rec_p.expected_primary_len = 0;

    let inputs = [
        c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES),
        c_sdk_record(UUID_B, SDK_CIRCLE_B_BYTES),
        rec_p,
    ];
    let req = NarwhalGeometryRecordsOpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        record_count: inputs.len() as u64,
        records: inputs.as_ptr(),
        filter_count: 0,
        filter_byte_len: 0,
        filter_uuids: null(),
    };
    let sentinel_token: u64 = 0xDEAD_BEEF_CAFE_BABEu64;
    let mut token = sentinel_token;
    let mut refusal = empty_refusal();
    let status = unsafe { narwhal_geometry_records_open_v1(&req, &mut token, &mut refusal) };
    assert_eq!(status, ABSENT);
    assert_eq!(
        token, sentinel_token,
        "view_token must stay untouched on refusal"
    );
    assert_eq!(refusal.status, ABSENT);
    assert_eq!(refusal.object_uuid, UUID_P);
    let msg = refusal_message(&refusal);
    assert!(
        msg.contains(&format_uuid(&UUID_P)),
        "refusal message {msg:?} must name P UUID"
    );
    assert!(
        msg.contains("BinTools"),
        "refusal message {msg:?} must name BinTools"
    );

    // Also prove safe Rust API refuses P UUID identically.
    let rust_err = open_view(
        &[
            GeometryReprInput::SdkGeometry {
                uuid: UUID_A,
                archive_version: CANONICAL_ARCHIVE_VERSION,
                archive: SDK_CYLINDER_A_BYTES.to_vec(),
                archive_sha256: test_sha256(SDK_CYLINDER_A_BYTES),
                expected_len: Some(SDK_CYLINDER_A_BYTES.len() as u64),
            },
            GeometryReprInput::OcctMaster {
                uuid: UUID_P,
                master_uuid: UUID_P,
                generation: GEN_P,
                read_generation: GEN_P,
                expected_bintools_len: 0,
                bintools: Vec::new(),
                bintools_sha256: test_sha256(OCCT_BINTOOLS_P_BYTES),
                key: KEY_P.to_string(),
                wrapper: WRAPPER_P.to_string(),
                recipe: RECIPE_P.to_string(),
                display_proxy: Some(DisplayProxyInput {
                    archive_version: CANONICAL_ARCHIVE_VERSION,
                    archive: FACETED_PROXY_P_BYTES.to_vec(),
                    sha256: test_sha256(FACETED_PROXY_P_BYTES),
                }),
            },
        ],
        None,
    )
    .unwrap_err();
    assert_eq!(rust_err.status, ABSENT);
    assert_eq!(rust_err.object_uuid, Some(UUID_P));
}

#[test]
fn wrong_generation_digest_uuid_pairing_and_metadata_are_refused_by_uuid() {
    let base_open = |rec: NarwhalGeometryRecordInputV1| -> (i32, NarwhalGeometryRecordsRefusalV1) {
        let inputs = [rec];
        let req = NarwhalGeometryRecordsOpenRequestV1 {
            abi_version: ABI_VERSION,
            record_size: std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32,
            flags: 0,
            reserved: 0,
            record_count: 1,
            records: inputs.as_ptr(),
            filter_count: 0,
            filter_byte_len: 0,
            filter_uuids: null(),
        };
        let mut token = 0x1234_5678u64;
        let mut refusal = empty_refusal();
        let st = unsafe { narwhal_geometry_records_open_v1(&req, &mut token, &mut refusal) };
        assert_eq!(token, 0x1234_5678u64);
        (st, refusal)
    };

    // Zero generation
    let mut zero_gen = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        KEY_P.as_bytes(),
        WRAPPER_P.as_bytes(),
        RECIPE_P.as_bytes(),
        None,
    );
    zero_gen.generation = 0;
    zero_gen.read_generation = 0;
    let (st, r) = base_open(zero_gen);
    assert_eq!(st, GENERATION_MISMATCH);
    assert_eq!(r.object_uuid, UUID_P);

    // Mismatched read_generation vs info generation
    let mut mismatched_gen = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        KEY_P.as_bytes(),
        WRAPPER_P.as_bytes(),
        RECIPE_P.as_bytes(),
        None,
    );
    mismatched_gen.read_generation = GEN_P + 1;
    let (st, r) = base_open(mismatched_gen);
    assert_eq!(st, GENERATION_MISMATCH);
    assert_eq!(r.object_uuid, UUID_P);

    // Wrong primary SHA-256 digest
    let mut bad_sha = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        KEY_P.as_bytes(),
        WRAPPER_P.as_bytes(),
        RECIPE_P.as_bytes(),
        None,
    );
    bad_sha.primary_sha256[0] ^= 0xFF;
    let (st, r) = base_open(bad_sha);
    assert_eq!(st, CORRUPT);
    assert_eq!(r.object_uuid, UUID_P);

    // Wrong proxy SHA-256 digest
    let mut bad_proxy_sha = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        KEY_P.as_bytes(),
        WRAPPER_P.as_bytes(),
        RECIPE_P.as_bytes(),
        Some(FACETED_PROXY_P_BYTES),
    );
    bad_proxy_sha.proxy_sha256[0] ^= 0xFF;
    let (st, r) = base_open(bad_proxy_sha);
    assert_eq!(st, CORRUPT);
    assert_eq!(r.object_uuid, UUID_P);

    // Wrong UUID pairing (master_uuid != uuid)
    let mut bad_pair = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        KEY_P.as_bytes(),
        WRAPPER_P.as_bytes(),
        RECIPE_P.as_bytes(),
        None,
    );
    bad_pair.master_uuid = UUID_A;
    let (st, r) = base_open(bad_pair);
    assert_eq!(st, INVALID);
    assert_eq!(r.object_uuid, UUID_P);

    // Non-object recipe JSON
    let bad_recipe = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        KEY_P.as_bytes(),
        WRAPPER_P.as_bytes(),
        b"[1,2]",
        None,
    );
    let (st, r) = base_open(bad_recipe);
    assert_eq!(st, INVALID);
    assert_eq!(r.object_uuid, UUID_P);

    // Empty recipe
    let empty_recipe = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        KEY_P.as_bytes(),
        WRAPPER_P.as_bytes(),
        b"",
        None,
    );
    let (st, r) = base_open(empty_recipe);
    assert_eq!(st, INVALID);
    assert_eq!(r.object_uuid, UUID_P);

    // Invalid key (space in key)
    let bad_key = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        b"bad key",
        WRAPPER_P.as_bytes(),
        RECIPE_P.as_bytes(),
        None,
    );
    let (st, r) = base_open(bad_key);
    assert_eq!(st, INVALID);
    assert_eq!(r.object_uuid, UUID_P);

    // Unsupported SDK archive version
    let mut bad_ver = c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES);
    bad_ver.sdk_archive_version = 79;
    let (st, r) = base_open(bad_ver);
    assert_eq!(st, INVALID);
    assert_eq!(r.object_uuid, UUID_A);

    // SDK_GEOMETRY smuggling master fields
    let mut smuggle = c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES);
    smuggle.generation = 1;
    let (st, r) = base_open(smuggle);
    assert_eq!(st, INVALID);
    assert_eq!(r.object_uuid, UUID_A);

    // Unknown representation discriminator
    let mut bad_repr = c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES);
    bad_repr.repr_kind = 99;
    let (st, r) = base_open(bad_repr);
    assert_eq!(st, INVALID);
    assert_eq!(r.object_uuid, UUID_A);
}

#[test]
fn paging_boundaries_never_split_records_and_short_capacity_writes_nothing() {
    let inputs = [
        c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES),
        c_sdk_record(UUID_B, SDK_CIRCLE_B_BYTES),
        c_master_record(
            UUID_P,
            OCCT_BINTOOLS_P_BYTES,
            KEY_P.as_bytes(),
            WRAPPER_P.as_bytes(),
            RECIPE_P.as_bytes(),
            Some(FACETED_PROXY_P_BYTES),
        ),
    ];
    let req = NarwhalGeometryRecordsOpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        record_count: inputs.len() as u64,
        records: inputs.as_ptr(),
        filter_count: 0,
        filter_byte_len: 0,
        filter_uuids: null(),
    };
    let mut token = 0u64;
    let mut refusal = empty_refusal();
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req, &mut token, &mut refusal) },
        OK
    );

    // Too small capacity (0 bytes, and 47 bytes < header, and header + A - 1):
    // must leave output sentinel and info sentinel untouched and NOT advance cursor!
    let mut sentinel_info = NarwhalGeometryRecordsPageInfoV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsPageInfoV1>() as u32,
        records_written: 777,
        remaining_records: 888,
        bytes_written: 999,
        required_bytes: 111,
        cursor_before: 222,
        cursor_after: 333,
    };
    let rec_a_size = PAGE_RECORD_HEADER_SIZE + SDK_CYLINDER_A_BYTES.len();
    let rec_b_size = PAGE_RECORD_HEADER_SIZE + SDK_CIRCLE_B_BYTES.len();
    let rec_p_size = PAGE_RECORD_HEADER_SIZE
        + OCCT_BINTOOLS_P_BYTES.len()
        + KEY_P.len()
        + WRAPPER_P.len()
        + RECIPE_P.len()
        + FACETED_PROXY_P_BYTES.len();

    let mut req_bytes = 0u64;
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                null_mut(),
                0,
                &mut sentinel_info,
                &mut req_bytes,
            )
        },
        BUFFER_TOO_SMALL
    );
    assert_eq!(req_bytes as usize, PAGE_HEADER_SIZE + rec_a_size);
    assert_eq!(sentinel_info.records_written, 777);
    assert_eq!(sentinel_info.cursor_after, 333);

    let mut small_buf = vec![0xA5u8; PAGE_HEADER_SIZE + rec_a_size - 1];
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                small_buf.as_mut_ptr(),
                small_buf.len(),
                &mut sentinel_info,
                &mut req_bytes,
            )
        },
        BUFFER_TOO_SMALL
    );
    assert!(
        small_buf.iter().all(|&b| b == 0xA5),
        "short capacity must never touch output"
    );
    assert_eq!(sentinel_info.cursor_before, 222);

    // Capacity fits A + half of B: must emit ONLY A (never split B!).
    let cap_a_plus_half_b = PAGE_HEADER_SIZE + rec_a_size + (rec_b_size / 2);
    let mut page1 = vec![0xA5u8; cap_a_plus_half_b];
    let mut info1 = empty_page_info();
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                page1.as_mut_ptr(),
                page1.len(),
                &mut info1,
                &mut req_bytes,
            )
        },
        OK
    );
    assert_eq!(info1.records_written, 1);
    assert_eq!(info1.remaining_records, 2);
    assert_eq!(info1.cursor_before, 0);
    assert_eq!(info1.cursor_after, 1);
    assert_eq!(info1.bytes_written as usize, PAGE_HEADER_SIZE + rec_a_size);
    // Trailing unused bytes in caller buffer stay untouched.
    assert!(page1[info1.bytes_written as usize..]
        .iter()
        .all(|&b| b == 0xA5));
    let (_, recs1) = decode_page_independently(&page1[..info1.bytes_written as usize]);
    assert_eq!(recs1[0].uuid, UUID_A);

    // Capacity fits B + half of P: must emit ONLY B.
    let cap_b_plus_half_p = PAGE_HEADER_SIZE + rec_b_size + (rec_p_size / 2);
    let mut page2 = vec![0x5Au8; cap_b_plus_half_p];
    let mut info2 = empty_page_info();
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                page2.as_mut_ptr(),
                page2.len(),
                &mut info2,
                null_mut(),
            )
        },
        OK
    );
    assert_eq!(info2.records_written, 1);
    assert_eq!(info2.remaining_records, 1);
    assert_eq!(info2.cursor_before, 1);
    assert_eq!(info2.cursor_after, 2);
    let (_, recs2) = decode_page_independently(&page2[..info2.bytes_written as usize]);
    assert_eq!(recs2[0].uuid, UUID_B);

    // Page 3 emits P.
    let mut page3 = vec![0u8; PAGE_HEADER_SIZE + rec_p_size];
    let mut info3 = empty_page_info();
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                page3.as_mut_ptr(),
                page3.len(),
                &mut info3,
                &mut req_bytes,
            )
        },
        OK
    );
    assert_eq!(info3.records_written, 1);
    assert_eq!(info3.remaining_records, 0);
    assert_eq!(info3.cursor_before, 2);
    assert_eq!(info3.cursor_after, 3);
    let (_, recs3) = decode_page_independently(&page3[..info3.bytes_written as usize]);
    assert_eq!(recs3[0].uuid, UUID_P);

    // EOF call returns empty page header with 0 records.
    let mut eof_buf = vec![0u8; PAGE_HEADER_SIZE];
    let mut eof_info = empty_page_info();
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                eof_buf.as_mut_ptr(),
                eof_buf.len(),
                &mut eof_info,
                &mut req_bytes,
            )
        },
        OK
    );
    assert_eq!(eof_info.records_written, 0);
    assert_eq!(eof_info.remaining_records, 0);
    assert_eq!(eof_info.bytes_written as usize, PAGE_HEADER_SIZE);

    assert_eq!(narwhal_geometry_records_close_v1(token), OK);
}

#[test]
fn unknown_filter_uuid_refuses_with_no_partial_result_and_valid_filter_orders() {
    let inputs = [
        c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES),
        c_sdk_record(UUID_B, SDK_CIRCLE_B_BYTES),
    ];
    let bad_filter = [UUID_A, UUID_UNKNOWN];
    let req_bad = NarwhalGeometryRecordsOpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        record_count: inputs.len() as u64,
        records: inputs.as_ptr(),
        filter_count: bad_filter.len() as u64,
        filter_byte_len: (bad_filter.len() * 16) as u64,
        filter_uuids: bad_filter.as_ptr().cast::<u8>(),
    };
    let mut token = 42u64;
    let mut refusal = empty_refusal();
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req_bad, &mut token, &mut refusal) },
        ABSENT
    );
    assert_eq!(token, 42);
    assert_eq!(refusal.object_uuid, UUID_UNKNOWN);
    assert!(refusal_message(&refusal).contains(&format_uuid(&UUID_UNKNOWN)));

    // Valid filter selects B only.
    let good_filter = [UUID_B];
    let req_good = NarwhalGeometryRecordsOpenRequestV1 {
        filter_count: 1,
        filter_byte_len: 16,
        filter_uuids: good_filter.as_ptr().cast::<u8>(),
        ..req_bad
    };
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req_good, &mut token, &mut refusal) },
        OK
    );
    let mut buf = vec![0u8; 4096];
    let mut info = empty_page_info();
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                buf.as_mut_ptr(),
                buf.len(),
                &mut info,
                null_mut(),
            )
        },
        OK
    );
    assert_eq!(info.records_written, 1);
    let (_, recs) = decode_page_independently(&buf[..info.bytes_written as usize]);
    assert_eq!(recs[0].uuid, UUID_B);
    assert_eq!(recs[0].primary, SDK_CIRCLE_B_BYTES);
    assert_eq!(narwhal_geometry_records_close_v1(token), OK);
}

#[test]
fn source_buffer_overwrite_and_release_cannot_invalidate_owned_pages() {
    let mut src_a = SDK_CYLINDER_A_BYTES.to_vec();
    let mut src_p_bin = OCCT_BINTOOLS_P_BYTES.to_vec();
    let mut src_p_key = KEY_P.as_bytes().to_vec();
    let mut src_p_wrap = WRAPPER_P.as_bytes().to_vec();
    let mut src_p_recipe = RECIPE_P.as_bytes().to_vec();
    let mut src_p_proxy = FACETED_PROXY_P_BYTES.to_vec();

    let inputs = [
        c_sdk_record(UUID_A, &src_a),
        c_master_record(
            UUID_P,
            &src_p_bin,
            &src_p_key,
            &src_p_wrap,
            &src_p_recipe,
            Some(&src_p_proxy),
        ),
    ];
    let req = NarwhalGeometryRecordsOpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        record_count: inputs.len() as u64,
        records: inputs.as_ptr(),
        filter_count: 0,
        filter_byte_len: 0,
        filter_uuids: null(),
    };
    let mut token = 0u64;
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req, &mut token, null_mut()) },
        OK
    );

    // Mutate and drop every source buffer after open_v1!
    src_a.fill(0xFF);
    src_p_bin.fill(0xFF);
    src_p_key.fill(b'X');
    src_p_wrap.fill(b'Y');
    src_p_recipe.fill(b'Z');
    src_p_proxy.fill(0xEE);
    drop((
        src_a,
        src_p_bin,
        src_p_key,
        src_p_wrap,
        src_p_recipe,
        src_p_proxy,
    ));

    let mut page = vec![0u8; 64 * 1024];
    let mut info = empty_page_info();
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                page.as_mut_ptr(),
                page.len(),
                &mut info,
                null_mut(),
            )
        },
        OK
    );
    let (_, recs) = decode_page_independently(&page[..info.bytes_written as usize]);
    assert_eq!(recs.len(), 2);
    assert_eq!(recs[0].primary, SDK_CYLINDER_A_BYTES);
    assert_eq!(recs[1].primary, OCCT_BINTOOLS_P_BYTES);
    assert_eq!(recs[1].key, KEY_P.as_bytes());
    assert_eq!(recs[1].wrapper, WRAPPER_P.as_bytes());
    assert_eq!(recs[1].recipe, RECIPE_P.as_bytes());
    assert_eq!(recs[1].proxy, FACETED_PROXY_P_BYTES);

    assert_eq!(narwhal_geometry_records_close_v1(token), OK);
}

#[test]
fn close_and_drain_enforces_busy_retain_retry_and_rejects_new_acquisitions() {
    let token = open_view(
        &[
            GeometryReprInput::SdkGeometry {
                uuid: UUID_A,
                archive_version: CANONICAL_ARCHIVE_VERSION,
                archive: SDK_CYLINDER_A_BYTES.to_vec(),
                archive_sha256: test_sha256(SDK_CYLINDER_A_BYTES),
                expected_len: None,
            },
            GeometryReprInput::SdkGeometry {
                uuid: UUID_B,
                archive_version: CANONICAL_ARCHIVE_VERSION,
                archive: SDK_CIRCLE_B_BYTES.to_vec(),
                archive_sha256: test_sha256(SDK_CIRCLE_B_BYTES),
                expected_len: None,
            },
        ],
        None,
    )
    .unwrap();

    // Hold an active lease while close_v1 is called.
    let lease = acquire_page_lease(token).unwrap();

    // While leased (before closing): another next_v1 reports BUSY and leaves output/cursor untouched.
    let mut buf = vec![0xA5u8; 4096];
    let mut info = empty_page_info();
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                buf.as_mut_ptr(),
                buf.len(),
                &mut info,
                null_mut(),
            )
        },
        BUSY
    );
    assert!(buf.iter().all(|&b| b == 0xA5));

    // close_v1 initiates closing/cancellation, sees active lease -> BUSY (retains view!).
    assert_eq!(narwhal_geometry_records_close_v1(token), BUSY);

    // New acquisitions and next_v1 calls are now rejected with CANCELLED.
    assert_eq!(acquire_page_lease(token).err(), Some(CANCELLED));
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                buf.as_mut_ptr(),
                buf.len(),
                &mut info,
                null_mut(),
            )
        },
        CANCELLED
    );
    assert!(buf.iter().all(|&b| b == 0xA5));

    // Release lease, retry close_v1 -> drains and frees (OK).
    lease.release().unwrap();
    assert_eq!(narwhal_geometry_records_close_v1(token), OK);
    assert_eq!(close_view(token), Err(ABSENT));
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                buf.as_mut_ptr(),
                buf.len(),
                &mut info,
                null_mut(),
            )
        },
        ABSENT
    );
}

#[test]
fn malformed_abi_overflow_and_aliasing_are_rejected_without_writes() {
    let inputs = [c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES)];
    let mut req = NarwhalGeometryRecordsOpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        record_count: 1,
        records: inputs.as_ptr(),
        filter_count: 0,
        filter_byte_len: 0,
        filter_uuids: null(),
    };
    let mut token = 55u64;
    let mut refusal = empty_refusal();

    // Null pointers
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(null(), &mut token, &mut refusal) },
        INVALID
    );
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req, null_mut(), &mut refusal) },
        INVALID
    );
    assert_eq!(token, 55);

    // Wrong request ABI version & record_size
    req.abi_version = 2;
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req, &mut token, &mut refusal) },
        INVALID
    );
    assert_eq!(refusal.status, INVALID);
    req.abi_version = ABI_VERSION;
    req.record_size -= 4;
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req, &mut token, &mut refusal) },
        INVALID
    );
    req.record_size = std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32;

    // Filter overflow & byte mismatch
    req.filter_count = u64::MAX;
    req.filter_byte_len = 0;
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req, &mut token, &mut refusal) },
        LIMIT
    );
    req.filter_count = 1;
    req.filter_byte_len = 8;
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req, &mut token, &mut refusal) },
        INVALID
    );
    req.filter_count = 0;
    req.filter_byte_len = 0;

    // Pointer aliasing: token overlapping request
    let mut aliased_req = req;
    let aliased_token =
        (&mut aliased_req as *mut NarwhalGeometryRecordsOpenRequestV1).cast::<u64>();
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&aliased_req, aliased_token, null_mut()) },
        INVALID
    );

    // Output aliasing in next_v1
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req, &mut token, &mut refusal) },
        OK
    );
    let mut bad_info = empty_page_info();
    bad_info.abi_version = 99;
    let mut buf = vec![0xA5u8; 4096];
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                buf.as_mut_ptr(),
                buf.len(),
                &mut bad_info,
                null_mut(),
            )
        },
        INVALID
    );
    assert!(buf.iter().all(|&b| b == 0xA5));

    let mut info = empty_page_info();
    let info_as_out = (&mut info as *mut NarwhalGeometryRecordsPageInfoV1).cast::<u8>();
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                info_as_out,
                std::mem::size_of::<NarwhalGeometryRecordsPageInfoV1>(),
                &mut info,
                null_mut(),
            )
        },
        INVALID
    );

    assert_eq!(narwhal_geometry_records_close_v1(token), OK);
}

#[test]
fn nil_and_duplicate_uuids_and_max_records_per_page_work() {
    // Nil UUID refused
    let nil_inputs = [c_sdk_record([0u8; 16], SDK_CYLINDER_A_BYTES)];
    let req_nil = NarwhalGeometryRecordsOpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        record_count: 1,
        records: nil_inputs.as_ptr(),
        filter_count: 0,
        filter_byte_len: 0,
        filter_uuids: null(),
    };
    let mut token = 11u64;
    let mut refusal = empty_refusal();
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req_nil, &mut token, &mut refusal) },
        INVALID
    );
    assert_eq!(token, 11);

    // Duplicate UUID refused
    let dup_inputs = [
        c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES),
        c_sdk_record(UUID_A, SDK_CIRCLE_B_BYTES),
    ];
    let req_dup = NarwhalGeometryRecordsOpenRequestV1 {
        record_count: 2,
        records: dup_inputs.as_ptr(),
        ..req_nil
    };
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req_dup, &mut token, &mut refusal) },
        INVALID
    );
    assert_eq!(refusal.object_uuid, UUID_A);
    assert_eq!(token, 11);

    // max_records = 1 pages one record at a time even in a large buffer
    let ok_inputs = [
        c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES),
        c_sdk_record(UUID_B, SDK_CIRCLE_B_BYTES),
    ];
    let req_ok = NarwhalGeometryRecordsOpenRequestV1 {
        record_count: 2,
        records: ok_inputs.as_ptr(),
        ..req_nil
    };
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req_ok, &mut token, &mut refusal) },
        OK
    );
    let mut buf = vec![0u8; 64 * 1024];
    let mut info = empty_page_info();
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                1,
                buf.as_mut_ptr(),
                buf.len(),
                &mut info,
                null_mut(),
            )
        },
        OK
    );
    assert_eq!(info.records_written, 1);
    assert_eq!(info.remaining_records, 1);
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                1,
                buf.as_mut_ptr(),
                buf.len(),
                &mut info,
                null_mut(),
            )
        },
        OK
    );
    assert_eq!(info.records_written, 1);
    assert_eq!(info.remaining_records, 0);
    assert_eq!(narwhal_geometry_records_close_v1(token), OK);
}

#[test]
fn concurrent_close_drains_after_worker_releases_lease() {
    use std::sync::{Arc, Barrier};
    let token = open_view(
        &[GeometryReprInput::SdkGeometry {
            uuid: UUID_A,
            archive_version: CANONICAL_ARCHIVE_VERSION,
            archive: SDK_CYLINDER_A_BYTES.to_vec(),
            archive_sha256: test_sha256(SDK_CYLINDER_A_BYTES),
            expected_len: None,
        }],
        None,
    )
    .unwrap();

    let lease = acquire_page_lease(token).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let b2 = barrier.clone();

    let handle = std::thread::spawn(move || {
        b2.wait();
        lease.release().unwrap();
    });

    assert_eq!(narwhal_geometry_records_close_v1(token), BUSY);
    barrier.wait();
    handle.join().unwrap();

    assert_eq!(narwhal_geometry_records_close_v1(token), OK);
    assert_eq!(narwhal_geometry_records_close_v1(token), ABSENT);
}

#[test]
fn expected_len_mismatch_and_record_count_limit_are_refused() {
    use narwhal_document_mirror::geometry_records::MAX_RECORDS;

    // expected_primary_len mismatch on OCCT_MASTER -> CORRUPT
    let mut bad_len = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        KEY_P.as_bytes(),
        WRAPPER_P.as_bytes(),
        RECIPE_P.as_bytes(),
        None,
    );
    bad_len.expected_primary_len += 1;
    let inputs = [bad_len];
    let req = NarwhalGeometryRecordsOpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        record_count: 1,
        records: inputs.as_ptr(),
        filter_count: 0,
        filter_byte_len: 0,
        filter_uuids: null(),
    };
    let mut token = 99u64;
    let mut refusal = empty_refusal();
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req, &mut token, &mut refusal) },
        CORRUPT
    );
    assert_eq!(refusal.object_uuid, UUID_P);
    assert_eq!(token, 99);

    // record_count > MAX_RECORDS -> LIMIT
    let over_req = NarwhalGeometryRecordsOpenRequestV1 {
        record_count: (MAX_RECORDS + 1) as u64,
        ..req
    };
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&over_req, &mut token, &mut refusal) },
        LIMIT
    );
    assert_eq!(token, 99);

    // Pre-copy cumulative MAX_VIEW_BYTES check: 20 records referencing one 32 MiB
    // payload (640 MiB > 512 MiB) must refuse LIMIT before allocating copies or hashing!
    let big_payload = vec![0x42u8; 32 * 1024 * 1024];
    let big_sha = [0x11u8; 32];
    let mut many_records = Vec::with_capacity(20);
    for idx in 0..20u8 {
        let mut uuid = UUID_A;
        uuid[15] = idx + 1;
        let mut rec = c_sdk_record(uuid, &big_payload);
        rec.primary_sha256 = big_sha;
        many_records.push(rec);
    }
    let big_req = NarwhalGeometryRecordsOpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        record_count: many_records.len() as u64,
        records: many_records.as_ptr(),
        filter_count: 0,
        filter_byte_len: 0,
        filter_uuids: null(),
    };
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&big_req, &mut token, &mut refusal) },
        LIMIT
    );
    assert_eq!(token, 99);
}

#[test]
fn filtered_admission_and_uninit_page_buffer_and_refusal_overlap_guard() {
    use std::mem::MaybeUninit;

    // Filter=[A] succeeds even when unselected P has missing BinTools;
    // Filter=[A, P] refuses P's UUID with ABSENT.
    let mut rec_p_missing = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        KEY_P.as_bytes(),
        WRAPPER_P.as_bytes(),
        RECIPE_P.as_bytes(),
        Some(FACETED_PROXY_P_BYTES),
    );
    rec_p_missing.primary_ptr = null();
    rec_p_missing.primary_len = 0;
    rec_p_missing.expected_primary_len = 0;
    let inputs = [c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES), rec_p_missing];

    let filter_a = [UUID_A];
    let req_a = NarwhalGeometryRecordsOpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        record_count: inputs.len() as u64,
        records: inputs.as_ptr(),
        filter_count: 1,
        filter_byte_len: 16,
        filter_uuids: filter_a.as_ptr().cast::<u8>(),
    };
    let mut token = 0u64;
    let mut refusal = empty_refusal();
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req_a, &mut token, &mut refusal) },
        OK
    );

    // Uninitialized MaybeUninit<u8> page buffer via C ABI.
    let mut uninit_buf = vec![MaybeUninit::<u8>::uninit(); 4096];
    let mut info = empty_page_info();
    assert_eq!(
        unsafe {
            narwhal_geometry_records_next_v1(
                token,
                0,
                uninit_buf.as_mut_ptr().cast::<u8>(),
                uninit_buf.len(),
                &mut info,
                null_mut(),
            )
        },
        OK
    );
    assert_eq!(info.records_written, 1);
    let page_bytes: Vec<u8> = uninit_buf[..info.bytes_written as usize]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    let (_, recs) = decode_page_independently(&page_bytes);
    assert_eq!(recs[0].uuid, UUID_A);
    assert_eq!(recs[0].primary, SDK_CYLINDER_A_BYTES);
    assert_eq!(narwhal_geometry_records_close_v1(token), OK);

    let filter_ap = [UUID_A, UUID_P];
    let req_ap = NarwhalGeometryRecordsOpenRequestV1 {
        filter_count: 2,
        filter_byte_len: 32,
        filter_uuids: filter_ap.as_ptr().cast::<u8>(),
        ..req_a
    };
    let mut tok2 = 77u64;
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req_ap, &mut tok2, &mut refusal) },
        ABSENT
    );
    assert_eq!(tok2, 77);
    assert_eq!(refusal.object_uuid, UUID_P);

    // Overlapping refusal.object_uuid with filter_uuids must return INVALID
    // WITHOUT writing refusal diagnostics over filter_uuids!
    let mut overlap_refusal = empty_refusal();
    overlap_refusal.object_uuid = UUID_A;
    let req_overlap = NarwhalGeometryRecordsOpenRequestV1 {
        filter_count: 1,
        filter_byte_len: 16,
        filter_uuids: overlap_refusal.object_uuid.as_ptr(),
        ..req_a
    };
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req_overlap, &mut tok2, &mut overlap_refusal) },
        INVALID
    );
    assert_eq!(
        overlap_refusal.status, 0,
        "aliased refusal must not be written"
    );
    assert_eq!(overlap_refusal.object_uuid, UUID_A);

    // Filter=[A] succeeds even when unselected P has an oversized 257-byte key;
    // selecting P returns LIMIT and writes P's UUID into disjoint refusal.
    let long_key = vec![b'k'; 257];
    let rec_p_long_key = c_master_record(
        UUID_P,
        OCCT_BINTOOLS_P_BYTES,
        &long_key,
        WRAPPER_P.as_bytes(),
        RECIPE_P.as_bytes(),
        None,
    );
    let inputs_long = [c_sdk_record(UUID_A, SDK_CYLINDER_A_BYTES), rec_p_long_key];
    let req_filter_a_long = NarwhalGeometryRecordsOpenRequestV1 {
        records: inputs_long.as_ptr(),
        record_count: inputs_long.len() as u64,
        filter_count: 1,
        filter_byte_len: 16,
        filter_uuids: filter_a.as_ptr().cast::<u8>(),
        ..req_a
    };
    let mut tok_a = 0u64;
    assert_eq!(
        unsafe { narwhal_geometry_records_open_v1(&req_filter_a_long, &mut tok_a, &mut refusal) },
        OK
    );
    assert_eq!(narwhal_geometry_records_close_v1(tok_a), OK);

    let req_filter_ap_long = NarwhalGeometryRecordsOpenRequestV1 {
        filter_count: 2,
        filter_byte_len: 32,
        filter_uuids: filter_ap.as_ptr().cast::<u8>(),
        ..req_filter_a_long
    };
    let mut tok_fail = 88u64;
    let mut refusal_long = empty_refusal();
    assert_eq!(
        unsafe {
            narwhal_geometry_records_open_v1(&req_filter_ap_long, &mut tok_fail, &mut refusal_long)
        },
        LIMIT
    );
    assert_eq!(tok_fail, 88);
    assert_eq!(refusal_long.status, LIMIT);
    assert_eq!(refusal_long.object_uuid, UUID_P);
    assert!(refusal_message(&refusal_long).contains(&format_uuid(&UUID_P)));
}
