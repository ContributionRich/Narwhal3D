//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `narwhal_pure_core::audit_3dm` (#965).
//!
//! Exercises valid 64-bit (v70/v80) and 32-bit (v4) `.3dm` archives, custom
//! units, all table categories, all object categories, truncated headers and
//! chunks, corrupt/negative/oversized chunk lengths, bad CRC-32 records,
//! missing EOF/EOT markers, empty/invalid-magic inputs, and formatting options.

use narwhal_pure_core::audit_3dm::{
    audit_3dm_bytes, audit_3dm_bytes_with_options, AuditErrorKind, AuditOptions, ModelUnitSystem,
    TableKind, TCODE_BITMAP_TABLE, TCODE_COMMENTBLOCK, TCODE_DIMSTYLE_TABLE, TCODE_ENDOFFILE,
    TCODE_ENDOFTABLE, TCODE_FONT_TABLE, TCODE_GROUP_TABLE, TCODE_HATCHPATTERN_TABLE,
    TCODE_HISTORYRECORD_TABLE, TCODE_INSTANCE_DEFINITION_TABLE, TCODE_LAYER_TABLE,
    TCODE_LIGHT_TABLE, TCODE_LINETYPE_TABLE, TCODE_MATERIAL_TABLE, TCODE_OBJECT_RECORD,
    TCODE_OBJECT_RECORD_ATTRIBUTES, TCODE_OBJECT_RECORD_END, TCODE_OBJECT_RECORD_TYPE,
    TCODE_OBJECT_TABLE, TCODE_OPENNURBS_CLASS, TCODE_OPENNURBS_CLASS_DATA,
    TCODE_OPENNURBS_CLASS_END, TCODE_OPENNURBS_CLASS_UUID, TCODE_PROPERTIES_APPLICATION,
    TCODE_PROPERTIES_OPENNURBS_VERSION, TCODE_PROPERTIES_TABLE, TCODE_SETTINGS_TABLE,
    TCODE_SETTINGS_UNITSANDTOLS, TCODE_TEXTURE_MAPPING_TABLE, TCODE_USER_RECORD, TCODE_USER_TABLE,
    TCODE_USER_TABLE_RECORD_HEADER, TCODE_USER_TABLE_UUID,
};

const NURBS_CURVE_UUID: [u8; 16] = [
    0xdd, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        CRC_TABLE[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8)
    })
}

fn push_chunk(dst: &mut Vec<u8>, wide: bool, tcode: u32, payload: &[u8]) {
    dst.extend_from_slice(&tcode.to_le_bytes());
    if wide {
        dst.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    } else {
        dst.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    }
    dst.extend_from_slice(payload);
}

fn push_short(dst: &mut Vec<u8>, wide: bool, tcode: u32, value: i64) {
    dst.extend_from_slice(&tcode.to_le_bytes());
    if wide {
        dst.extend_from_slice(&value.to_le_bytes());
    } else {
        dst.extend_from_slice(&(value as i32).to_le_bytes());
    }
}

fn push_crc_chunk(dst: &mut Vec<u8>, wide: bool, tcode: u32, payload: &[u8]) {
    let mut body = payload.to_vec();
    body.extend_from_slice(&crc32(payload).to_le_bytes());
    push_chunk(dst, wide, tcode, &body);
}

fn build_units_payload(unit_raw: u32, scale_m: f64, custom_name: &str) -> Vec<u8> {
    let mut data = 102i32.to_le_bytes().to_vec();
    data.extend_from_slice(&unit_raw.to_le_bytes());
    for tol in [0.001_f64, 0.017_453_292_519_943_295, 0.01] {
        data.extend_from_slice(&tol.to_le_bytes());
    }
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&3u32.to_le_bytes());
    data.extend_from_slice(&scale_m.to_le_bytes());
    let utf16: Vec<u16> = if custom_name.is_empty() {
        Vec::new()
    } else {
        custom_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    };
    data.extend_from_slice(&(utf16.len() as u32).to_le_bytes());
    for unit in utf16 {
        data.extend_from_slice(&unit.to_le_bytes());
    }
    data
}

fn build_object_record(
    wide: bool,
    on_object_type: Option<u32>,
    uuid: &[u8; 16],
    payload: &[u8],
    with_outer_crc: bool,
) -> Vec<u8> {
    let mut inner_class = Vec::new();
    push_crc_chunk(&mut inner_class, wide, TCODE_OPENNURBS_CLASS_UUID, uuid);
    push_crc_chunk(&mut inner_class, wide, TCODE_OPENNURBS_CLASS_DATA, payload);
    push_short(&mut inner_class, wide, TCODE_OPENNURBS_CLASS_END, 0);

    let mut rec = Vec::new();
    if let Some(ot) = on_object_type {
        push_short(&mut rec, wide, TCODE_OBJECT_RECORD_TYPE, i64::from(ot));
    }
    push_chunk(&mut rec, wide, TCODE_OPENNURBS_CLASS, &inner_class);
    push_crc_chunk(&mut rec, wide, TCODE_OBJECT_RECORD_ATTRIBUTES, b"attrs");
    push_short(&mut rec, wide, TCODE_OBJECT_RECORD_END, 0);
    if with_outer_crc {
        rec.extend_from_slice(&crc32(&[]).to_le_bytes());
    }
    rec
}

fn build_simple_table(wide: bool, table_tcode: u32, rec_tcode: u32, count: usize) -> Vec<u8> {
    let mut body = Vec::new();
    for i in 0..count {
        push_chunk(&mut body, wide, rec_tcode, format!("rec-{i}-ok").as_bytes());
    }
    push_short(&mut body, wide, TCODE_ENDOFTABLE, 0);
    let mut out = Vec::new();
    push_chunk(&mut out, wide, table_tcode, &body);
    out
}

fn finalize_eof(archive: &mut Vec<u8>, wide: bool) {
    let size_field = if wide { 8 } else { 4 };
    let total = archive.len() + 4 + 2 * size_field;
    if wide {
        push_chunk(
            archive,
            wide,
            TCODE_ENDOFFILE,
            &(total as u64).to_le_bytes(),
        );
    } else {
        push_chunk(
            archive,
            wide,
            TCODE_ENDOFFILE,
            &(total as u32).to_le_bytes(),
        );
    }
}

#[test]
fn valid_v80_fixture_matches_all_tables_objects_version_and_units_literally() {
    let wide = true;
    let mut archive = format!("3D Geometry File Format {:>8}", 80).into_bytes();
    push_chunk(&mut archive, wide, TCODE_COMMENTBLOCK, b"audit fixture\x1a");

    let mut props = Vec::new();
    push_short(
        &mut props,
        wide,
        TCODE_PROPERTIES_OPENNURBS_VERSION,
        2425133316,
    );
    push_crc_chunk(&mut props, wide, TCODE_PROPERTIES_APPLICATION, b"Narwhal3D");
    push_short(&mut props, wide, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, wide, TCODE_PROPERTIES_TABLE, &props);

    let mut settings = Vec::new();
    push_crc_chunk(
        &mut settings,
        wide,
        TCODE_SETTINGS_UNITSANDTOLS,
        &build_units_payload(8, 0.0254, ""),
    );
    push_short(&mut settings, wide, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, wide, TCODE_SETTINGS_TABLE, &settings);

    archive.extend(build_simple_table(wide, TCODE_BITMAP_TABLE, 0x2000_8090, 1));
    archive.extend(build_simple_table(
        wide,
        TCODE_TEXTURE_MAPPING_TABLE,
        0x2000_8079,
        0,
    ));
    archive.extend(build_simple_table(
        wide,
        TCODE_MATERIAL_TABLE,
        0x2000_8040,
        3,
    ));
    archive.extend(build_simple_table(
        wide,
        TCODE_LINETYPE_TABLE,
        0x2000_8078,
        2,
    ));
    archive.extend(build_simple_table(wide, TCODE_LAYER_TABLE, 0x2000_8050, 4));
    archive.extend(build_simple_table(wide, TCODE_GROUP_TABLE, 0x2000_8073, 2));
    archive.extend(build_simple_table(wide, TCODE_FONT_TABLE, 0x2000_8074, 1));
    archive.extend(build_simple_table(
        wide,
        TCODE_DIMSTYLE_TABLE,
        0x2000_8075,
        2,
    ));
    archive.extend(build_simple_table(wide, TCODE_LIGHT_TABLE, 0x2000_8060, 1));
    archive.extend(build_simple_table(
        wide,
        TCODE_HATCHPATTERN_TABLE,
        0x2000_8077,
        1,
    ));
    archive.extend(build_simple_table(
        wide,
        TCODE_INSTANCE_DEFINITION_TABLE,
        0x2000_8076,
        2,
    ));
    archive.extend(build_simple_table(
        wide,
        TCODE_HISTORYRECORD_TABLE,
        0x2000_807B,
        1,
    ));
    archive.extend(build_simple_table(wide, TCODE_USER_TABLE, 0x2000_0081, 1));

    let mut objects = Vec::new();
    let specs: &[(Option<u32>, [u8; 16], bool)] = &[
        (Some(0x0000_0001), [1; 16], true),  // Point
        (Some(0x0000_0004), [2; 16], true),  // Curve
        (Some(0x0000_0004), [3; 16], true),  // Curve
        (Some(0x0000_0008), [4; 16], true),  // Surface
        (Some(0x0000_0010), [5; 16], true),  // Brep
        (Some(0x0000_0010), [6; 16], true),  // Brep
        (Some(0x0000_0010), [7; 16], true),  // Brep
        (Some(0x0000_0020), [8; 16], true),  // Mesh
        (Some(0x4000_0000), [9; 16], true),  // Extrusion
        (Some(0x0000_0200), [10; 16], true), // Annotation
        (Some(0x0000_1000), [11; 16], true), // InstanceRef
        (Some(0x0004_0000), [12; 16], true), // Other (SubD)
        (Some(0), NURBS_CURVE_UUID, true),   // Unknown type 0 falls back to UUID -> Curve
    ];
    for (ot, uuid, outer_crc) in specs {
        let rec = build_object_record(wide, *ot, uuid, b"geom", *outer_crc);
        push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &rec);
    }
    push_short(&mut objects, wide, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, wide, TCODE_OBJECT_TABLE, &objects);

    finalize_eof(&mut archive, wide);

    let report = audit_3dm_bytes(&archive);
    assert!(
        report.errors.is_empty(),
        "expected 0 errors, got: {:?}",
        report.errors
    );
    assert_eq!(report.archive_version, Some(80));
    assert_eq!(report.opennurbs_version, Some(2425133316));
    assert_eq!(report.length_size, Some(8));
    assert_eq!(
        report.units.as_ref().map(|u| u.unit_system),
        Some(ModelUnitSystem::Inches)
    );
    assert_eq!(report.table_count(TableKind::Bitmap), 1);
    assert_eq!(report.table_count(TableKind::TextureMapping), 0);
    assert_eq!(report.table_count(TableKind::Material), 3);
    assert_eq!(report.table_count(TableKind::Linetype), 2);
    assert_eq!(report.table_count(TableKind::Layer), 4);
    assert_eq!(report.table_count(TableKind::Group), 2);
    assert_eq!(report.table_count(TableKind::Font), 1);
    assert_eq!(report.table_count(TableKind::DimStyle), 2);
    assert_eq!(report.table_count(TableKind::Light), 1);
    assert_eq!(report.table_count(TableKind::HatchPattern), 1);
    assert_eq!(report.table_count(TableKind::InstanceDefinition), 2);
    assert_eq!(report.table_count(TableKind::HistoryRecord), 1);
    assert_eq!(report.table_count(TableKind::User), 1);
    assert_eq!(report.table_count(TableKind::Object), 13);

    assert_eq!(report.objects.point, 1);
    assert_eq!(report.objects.curve, 3);
    assert_eq!(report.objects.surface, 1);
    assert_eq!(report.objects.brep, 3);
    assert_eq!(report.objects.mesh, 1);
    assert_eq!(report.objects.extrusion, 1);
    assert_eq!(report.objects.annotation, 1);
    assert_eq!(report.objects.instance_ref, 1);
    assert_eq!(report.objects.other, 1);
    assert_eq!(report.objects.total(), 13);

    let summary = report.format_summary(AuditOptions::default());
    assert!(summary.contains("Version: 80 (openNURBS 2425133316)"));
    assert!(summary.contains("Units: Inches"));
    assert!(summary.contains("Layer: 4 record(s)"));
    assert!(summary.contains("Brep: 3"));
    assert!(summary.contains("Errors: 0"));

    let compact = report.format_summary(AuditOptions {
        verify_crc: true,
        include_empty_tables: false,
        include_object_breakdown: false,
    });
    assert!(!compact.contains("TextureMapping"));
    assert!(!compact.contains("Brep: 3"));
}

#[test]
fn valid_v4_32bit_archive_with_custom_units_matches_fixture() {
    let wide = false;
    let mut archive = format!("3D Geometry File Format {:>8}", 4).into_bytes();

    let mut settings = Vec::new();
    push_crc_chunk(
        &mut settings,
        wide,
        TCODE_SETTINGS_UNITSANDTOLS,
        &build_units_payload(11, 201.168, "furlongs"),
    );
    push_short(&mut settings, wide, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, wide, TCODE_SETTINGS_TABLE, &settings);

    archive.extend(build_simple_table(wide, TCODE_LAYER_TABLE, 0x2000_8050, 2));

    let mut objects = Vec::new();
    let rec_pt = build_object_record(wide, Some(0x01), &[1; 16], b"pt", true);
    let rec_mesh = build_object_record(wide, Some(0x20), &[2; 16], b"mesh", true);
    push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &rec_pt);
    push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &rec_mesh);
    push_short(&mut objects, wide, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, wide, TCODE_OBJECT_TABLE, &objects);

    finalize_eof(&mut archive, wide);

    let report = audit_3dm_bytes(&archive);
    assert!(
        report.errors.is_empty(),
        "unexpected errors: {:?}",
        report.errors
    );
    assert_eq!(report.archive_version, Some(4));
    assert_eq!(report.length_size, Some(4));
    let units = report.units.as_ref().expect("units decoded");
    assert_eq!(units.unit_system, ModelUnitSystem::CustomUnits);
    assert_eq!(units.custom_name.as_deref(), Some("furlongs"));
    assert_eq!(units.custom_meters_per_unit, Some(201.168));
    assert_eq!(report.table_count(TableKind::Layer), 2);
    assert_eq!(report.objects.point, 1);
    assert_eq!(report.objects.mesh, 1);
    assert_eq!(report.objects.total(), 2);
}

#[test]
fn truncated_inside_object_table_reports_exact_failing_chunk_offset() {
    let wide = true;
    let mut archive = format!("3D Geometry File Format {:>8}", 70).into_bytes();
    archive.extend(build_simple_table(wide, TCODE_LAYER_TABLE, 0x2000_8050, 1));

    let obj_table_offset = archive.len();
    let mut objects = Vec::new();
    let rec1 = build_object_record(wide, Some(0x04), &[1; 16], b"first-curve", true);
    let rec2 = build_object_record(
        wide,
        Some(0x10),
        &[2; 16],
        b"second-brep-with-longer-payload",
        true,
    );
    push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &rec1);
    let rec2_rel_offset = objects.len();
    push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &rec2);
    push_short(&mut objects, wide, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, wide, TCODE_OBJECT_TABLE, &objects);
    finalize_eof(&mut archive, wide);

    // Absolute offset of the second object record inside the object table (after 12-byte table header).
    let rec2_abs_offset = obj_table_offset + 12 + rec2_rel_offset;
    // Truncate in the middle of rec2's payload.
    let truncated = &archive[..rec2_abs_offset + 20];
    let report = audit_3dm_bytes(truncated);

    assert!(report.has_errors());
    assert_eq!(
        report.objects.curve, 1,
        "first complete object still counted"
    );
    assert!(
        report.errors.iter().any(|e| {
            e.offset == rec2_abs_offset
                && e.typecode == Some(TCODE_OBJECT_RECORD)
                && e.kind == AuditErrorKind::TruncatedChunk
        }),
        "expected exact failing chunk offset {rec2_abs_offset}, got {:?}",
        report.errors
    );
}

#[test]
fn bad_crc_and_corrupt_chunk_lengths_are_reported_and_scanning_continues() {
    let wide = true;
    let mut archive = format!("3D Geometry File Format {:>8}", 80).into_bytes();

    // Settings table with corrupted CRC on TCODE_SETTINGS_UNITSANDTOLS.
    let mut settings = Vec::new();
    let units_offset_rel = 12;
    let mut units_body = build_units_payload(2, 0.001, "");
    let bad_crc = crc32(&units_body) ^ 0x00FF_0000;
    units_body.extend_from_slice(&bad_crc.to_le_bytes());
    push_chunk(
        &mut settings,
        wide,
        TCODE_SETTINGS_UNITSANDTOLS,
        &units_body,
    );
    push_short(&mut settings, wide, TCODE_ENDOFTABLE, 0);
    let settings_offset = archive.len();
    push_chunk(&mut archive, wide, TCODE_SETTINGS_TABLE, &settings);

    // Object table: object 0 valid, object 1 has bad CRC in class data, object 2 valid.
    let obj_table_offset = archive.len();
    let mut objects = Vec::new();
    let rec0 = build_object_record(wide, Some(0x01), &[1; 16], b"ok0", true);
    push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &rec0);

    let rec1_rel = objects.len();
    let mut rec1_inner = Vec::new();
    push_crc_chunk(
        &mut rec1_inner,
        wide,
        TCODE_OPENNURBS_CLASS_UUID,
        &NURBS_CURVE_UUID,
    );
    let bad_data_rel = rec1_inner.len();
    let mut bad_data = b"corrupt-data".to_vec();
    bad_data.extend_from_slice(&(crc32(&bad_data) ^ 1).to_le_bytes());
    push_chunk(&mut rec1_inner, wide, TCODE_OPENNURBS_CLASS_DATA, &bad_data);
    push_short(&mut rec1_inner, wide, TCODE_OPENNURBS_CLASS_END, 0);
    let mut rec1 = Vec::new();
    push_short(&mut rec1, wide, TCODE_OBJECT_RECORD_TYPE, 0x20);
    let rec1_class_rel = rec1.len();
    push_chunk(&mut rec1, wide, TCODE_OPENNURBS_CLASS, &rec1_inner);
    push_short(&mut rec1, wide, TCODE_OBJECT_RECORD_END, 0);
    rec1.extend_from_slice(&crc32(&[]).to_le_bytes());
    push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &rec1);

    let rec2 = build_object_record(wide, Some(0x04), &[3; 16], b"ok2", true);
    push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &rec2);
    push_short(&mut objects, wide, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, wide, TCODE_OBJECT_TABLE, &objects);

    finalize_eof(&mut archive, wide);

    let report = audit_3dm_bytes(&archive);
    let units_abs = settings_offset + units_offset_rel;
    let bad_class_data_abs =
        obj_table_offset + 12 + rec1_rel + 12 + rec1_class_rel + 12 + bad_data_rel;

    assert!(report.errors.iter().any(|e| {
        e.offset == units_abs
            && e.typecode == Some(TCODE_SETTINGS_UNITSANDTOLS)
            && e.kind == AuditErrorKind::BadCrc
    }));
    assert!(report.errors.iter().any(|e| {
        e.offset == bad_class_data_abs
            && e.typecode == Some(TCODE_OPENNURBS_CLASS_DATA)
            && e.kind == AuditErrorKind::BadCrc
    }));
    assert_eq!(report.objects.point, 1);
    assert_eq!(report.objects.mesh, 1);
    assert_eq!(report.objects.curve, 1);
    assert_eq!(report.objects.total(), 3);

    // Turning off verify_crc reports 0 errors on the same fixture.
    let no_crc = audit_3dm_bytes_with_options(
        &archive,
        AuditOptions {
            verify_crc: false,
            ..AuditOptions::default()
        },
    );
    assert!(no_crc.errors.is_empty());
    assert_eq!(
        no_crc.units.as_ref().map(|u| u.unit_system),
        Some(ModelUnitSystem::Millimeters)
    );
}

#[test]
fn empty_invalid_magic_unsupported_version_and_negative_length_do_not_panic() {
    let empty = audit_3dm_bytes(&[]);
    assert_eq!(empty.errors.len(), 1);
    assert_eq!(empty.errors[0].offset, 0);
    assert_eq!(empty.errors[0].kind, AuditErrorKind::EmptyInput);

    let bad_sig = audit_3dm_bytes(b"Not a 3dm archive at all!!!");
    assert_eq!(bad_sig.errors.len(), 1);
    assert_eq!(bad_sig.errors[0].offset, 0);
    assert_eq!(bad_sig.errors[0].kind, AuditErrorKind::InvalidSignature);

    let bad_ver = audit_3dm_bytes(b"3D Geometry File Format      xyz");
    assert_eq!(bad_ver.errors[0].offset, 24);
    assert_eq!(bad_ver.errors[0].kind, AuditErrorKind::InvalidVersion);

    let v1 = audit_3dm_bytes(b"3D Geometry File Format        1");
    assert_eq!(v1.archive_version, Some(1));
    assert_eq!(v1.errors[0].offset, 24);
    assert_eq!(v1.errors[0].kind, AuditErrorKind::UnsupportedVersion);

    let mut neg_len = format!("3D Geometry File Format {:>8}", 70).into_bytes();
    neg_len.extend_from_slice(&TCODE_LAYER_TABLE.to_le_bytes());
    neg_len.extend_from_slice(&(-5i64).to_le_bytes());
    let neg_report = audit_3dm_bytes(&neg_len);
    assert!(neg_report.errors.iter().any(|e| {
        e.offset == 32
            && e.typecode == Some(TCODE_LAYER_TABLE)
            && e.kind == AuditErrorKind::InvalidChunkLength
    }));
}

#[test]
fn user_table_uuid_excluded_incomplete_units_rejected_and_missing_trailers_reported() {
    let wide = true;
    let mut archive = format!("3D Geometry File Format {:>8}", 80).into_bytes();

    // Incomplete v102 units record (only version + Millimeters, valid CRC) must be rejected.
    let mut settings = Vec::new();
    let mut short_units = Vec::new();
    short_units.extend_from_slice(&102i32.to_le_bytes());
    short_units.extend_from_slice(&2u32.to_le_bytes());
    push_crc_chunk(
        &mut settings,
        wide,
        TCODE_SETTINGS_UNITSANDTOLS,
        &short_units,
    );
    push_short(&mut settings, wide, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, wide, TCODE_SETTINGS_TABLE, &settings);

    // User table: one plugin UUID chunk + one actual user record -> count must be 1.
    let mut user_table = Vec::new();
    push_crc_chunk(&mut user_table, wide, TCODE_USER_TABLE_UUID, &[0x55; 16]);
    push_chunk(&mut user_table, wide, TCODE_USER_RECORD, b"plugin-data");
    push_short(&mut user_table, wide, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, wide, TCODE_USER_TABLE, &user_table);

    // Layer table with a layer record whose inner TCODE_OPENNURBS_CLASS extends past the record.
    let mut layers = Vec::new();
    let mut bad_layer = Vec::new();
    bad_layer.extend_from_slice(&TCODE_OPENNURBS_CLASS.to_le_bytes());
    bad_layer.extend_from_slice(&1000u64.to_le_bytes());
    push_chunk(&mut layers, wide, 0x2000_8050, &bad_layer);
    push_short(&mut layers, wide, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, wide, TCODE_LAYER_TABLE, &layers);

    // Object table: one object missing its outer 4-byte CRC trailer, plus one nil-object class.
    let mut objects = Vec::new();
    let rec_no_trailer = build_object_record(wide, Some(0x04), &NURBS_CURVE_UUID, b"crv", false);
    push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &rec_no_trailer);

    let mut nil_class = Vec::new();
    push_crc_chunk(&mut nil_class, wide, TCODE_OPENNURBS_CLASS_UUID, &[0u8; 16]);
    let mut nil_obj = Vec::new();
    push_short(&mut nil_obj, wide, TCODE_OBJECT_RECORD_TYPE, 0);
    push_chunk(&mut nil_obj, wide, TCODE_OPENNURBS_CLASS, &nil_class);
    push_short(&mut nil_obj, wide, TCODE_OBJECT_RECORD_END, 0);
    nil_obj.extend_from_slice(&crc32(&[]).to_le_bytes());
    push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &nil_obj);

    push_short(&mut objects, wide, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, wide, TCODE_OBJECT_TABLE, &objects);
    finalize_eof(&mut archive, wide);

    let report = audit_3dm_bytes(&archive);
    assert!(
        report.units.is_none(),
        "incomplete v102 units must not be published"
    );
    assert_eq!(report.table_count(TableKind::User), 1);
    assert!(report
        .errors
        .iter()
        .any(|e| e.typecode == Some(TCODE_SETTINGS_UNITSANDTOLS)
            && e.kind == AuditErrorKind::MalformedPayload));
    assert!(report
        .errors
        .iter()
        .any(|e| e.typecode == Some(TCODE_OPENNURBS_CLASS)
            && e.kind == AuditErrorKind::ChunkOutOfBounds));
    assert!(report
        .errors
        .iter()
        .any(|e| e.typecode == Some(TCODE_OBJECT_RECORD)
            && e.kind == AuditErrorKind::MalformedPayload));
    // Nil object without TCODE_OPENNURBS_CLASS_END must NOT produce a missing-marker error.
    assert!(!report
        .errors
        .iter()
        .any(|e| e.message.contains("TCODE_OPENNURBS_CLASS_END")));
}

/// openNURBS writes a header chunk with its own checksum after the UUID: the record's
/// checksum covers the UUID alone. Damage in either part is found, once.
#[test]
fn user_table_header_chunk_is_not_part_of_the_uuid_records_checksum() {
    for wide in [false, true] {
        let uuid = [0x55u8; 16];
        let mut record = uuid.to_vec();
        push_crc_chunk(
            &mut record,
            wide,
            TCODE_USER_TABLE_RECORD_HEADER,
            &[0, 80, 0, 0, 0, 4, 0x99, 0x8C, 0x90],
        );
        record.extend_from_slice(&crc32(&uuid).to_le_bytes());
        let archive = |record: &[u8]| {
            let version = if wide { 80 } else { 4 };
            let mut archive = format!("3D Geometry File Format {version:>8}").into_bytes();
            let mut table = Vec::new();
            push_chunk(&mut table, wide, TCODE_USER_TABLE_UUID, record);
            push_chunk(&mut table, wide, TCODE_USER_RECORD, b"plugin-data");
            push_short(&mut table, wide, TCODE_ENDOFTABLE, 0);
            push_chunk(&mut archive, wide, TCODE_USER_TABLE, &table);
            finalize_eof(&mut archive, wide);
            audit_3dm_bytes(&archive)
        };
        let good = archive(&record);
        assert!(good.errors.is_empty(), "{:?}", good.errors);
        let header = 16 + 4 + if wide { 8 } else { 4 } + 1;
        for (at, typecode) in [
            (3, TCODE_USER_TABLE_UUID),
            (header, TCODE_USER_TABLE_RECORD_HEADER),
        ] {
            let mut bad = record.clone();
            bad[at] ^= 1;
            let found = archive(&bad).errors;
            assert_eq!(found.len(), 1, "{found:?}");
            assert_eq!(found[0].typecode, Some(typecode));
            assert_eq!(found[0].kind, AuditErrorKind::BadCrc);
        }
        // A header longer than its record is named too.
        let mut long = record.clone();
        long[20] = 200;
        assert!(archive(&long).errors.iter().any(|e| {
            e.typecode == Some(TCODE_USER_TABLE_RECORD_HEADER)
                && e.kind == AuditErrorKind::ChunkOutOfBounds
        }));
    }
}
