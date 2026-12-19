// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for A1 IO exact selected-object 3DM dependency-closure writer (#665).
//!
//! Exercises the Rust admission/closure engine, C ABI boundary (capacities, aliasing,
//! malformed inputs, stale revision, emitter callbacks, close-and-drain BUSY/cancel),
//! literal fixture acceptance, and refusal invariants.

use narwhal_document_mirror::selected_archive::{
    narwhal_selected_archive_diagnostics_v1, narwhal_selected_archive_prepare_v1,
    narwhal_selected_archive_release_v1, narwhal_selected_archive_write_v1, ComponentInputV1,
    IdefMemberV1, LayerInputV1, ObjectGroupV1, ObjectInputV1, PrepareRequestV1, Uuid16,
    WriteRequestV1, ABI_VERSION, ABSENT, AUTHORITY_BINTOOLS_ONLY, AUTHORITY_EXACT_3DM_SOLID,
    AUTHORITY_NONE, AUTHORITY_SDK_ARCHIVE, BUSY, CANCELLED, CORRUPT, INVALID,
    OBJ_HAS_AUTHORITY_SHA256, OBJ_HAS_DIMSTYLE_OVERRIDE, OBJ_HAS_PROXY_MARKER,
    OBJ_HAS_UNRESOLVED_RECIPE_REF, OBJ_HAS_VALID_RECIPE, OBJ_IS_IDEF_MEMBER,
    OBJ_IS_SYSTEM_DIMSTYLE, OK, OUT_HAS_AUTHORITY, OUT_HAS_DIMSTYLE_OVERRIDE, OUT_IS_IDEF_MEMBER,
    OUT_KEEP_RECIPE, REASON_BINTOOLS_ONLY, REASON_CYCLE, REASON_INVALID_PAIRING,
    REASON_MISSING_MASTER, REASON_PROXY_MARKER, REASON_UNKNOWN_SELECTION, REASON_UNRESOLVED_RECIPE,
    REASON_UNSUPPORTED_REPR, REC_COMPONENT, REC_LAYER, REC_OBJECT, REC_REFUSED, REFUSED,
    REPR_MASTER_PROXY, REPR_MESH_PROXY_ONLY, REPR_SDK_GEOMETRY, STALE, TABLE_DIM_STYLE,
    TABLE_EMBEDDED_FILE, TABLE_GROUP, TABLE_HATCH_PATTERN, TABLE_IMAGE, TABLE_INSTANCE_DEFINITION,
    TABLE_LINE_PATTERN, TABLE_RENDER_CONTENT, TABLE_RENDER_MATERIAL, TABLE_SECTION_STYLE,
    TABLE_TEXTURE_MAPPING, WRITE_CHECK_REVISION,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

fn uuid(tag: u8, n: u8) -> Uuid16 {
    [tag, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, n]
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn valid_3dm_bytes(tag: &[u8]) -> Vec<u8> {
    let mut out = b"3D Geometry File Format       80".to_vec();
    out.extend_from_slice(tag);
    out
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "narwhal-selected-archive-{}-{}-{}",
        name,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct TempCleanup(PathBuf);
impl Drop for TempCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug)]
struct ParsedRefusal {
    reason_code: u32,
    uuid: Uuid16,
    reason: String,
}

#[derive(Debug)]
struct ParsedLayer {
    source_index: i32,
    uuid: Uuid16,
    remapped_index: i32,
    remapped_parent_index: i32,
    remapped_material_index: i32,
    remapped_linetype_index: i32,
}

#[derive(Debug)]
struct ParsedComp {
    table_kind: u32,
    uuid: Uuid16,
    source_index: i32,
    remapped_index: i32,
}

#[derive(Debug)]
struct ParsedObj {
    flags: u32,
    uuid: Uuid16,
    representation: u32,
    authority_kind: u32,
    remapped_layer_index: i32,
    remapped_material_index: i32,
    remapped_linetype_index: i32,
    remapped_groups: Vec<i32>,
    master_generation: u64,
    master_key: Vec<u8>,
    recipe_json: Vec<u8>,
    authority_bytes: Vec<u8>,
}

#[derive(Debug)]
struct ParsedDiagnostics {
    token: u64,
    status: i32,
    source_revision: u64,
    refusals: Vec<ParsedRefusal>,
    layers: Vec<ParsedLayer>,
    components: Vec<ParsedComp>,
    objects: Vec<ParsedObj>,
}

fn u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}
fn i32_le(b: &[u8]) -> i32 {
    i32::from_le_bytes(b[..4].try_into().unwrap())
}
fn u64_le(b: &[u8]) -> u64 {
    u64::from_le_bytes(b[..8].try_into().unwrap())
}

fn parse_diagnostics(bytes: &[u8]) -> ParsedDiagnostics {
    assert!(bytes.len() >= 64, "header truncated");
    assert_eq!(u32_le(&bytes[0..4]), ABI_VERSION);
    assert_eq!(u32_le(&bytes[4..8]), 64);
    let token = u64_le(&bytes[8..16]);
    let status = i32_le(&bytes[16..20]);
    let source_revision = u64_le(&bytes[24..32]);
    let n_obj = u64_le(&bytes[32..40]) as usize;
    let n_layer = u64_le(&bytes[40..48]) as usize;
    let n_comp = u64_le(&bytes[48..56]) as usize;
    let n_ref = u64_le(&bytes[56..64]) as usize;
    let mut at = 64usize;

    let mut refusals = Vec::with_capacity(n_ref);
    for _ in 0..n_ref {
        assert_eq!(u32_le(&bytes[at..at + 4]), ABI_VERSION);
        let rec_size = u32_le(&bytes[at + 4..at + 8]) as usize;
        assert_eq!(u32_le(&bytes[at + 8..at + 12]), REC_REFUSED);
        let reason_code = u32_le(&bytes[at + 12..at + 16]);
        let mut id = [0u8; 16];
        id.copy_from_slice(&bytes[at + 16..at + 32]);
        let rlen = u64_le(&bytes[at + 32..at + 40]) as usize;
        assert_eq!(rec_size, 40 + rlen);
        let reason = std::str::from_utf8(&bytes[at + 40..at + 40 + rlen])
            .unwrap()
            .to_string();
        refusals.push(ParsedRefusal {
            reason_code,
            uuid: id,
            reason,
        });
        at += rec_size;
    }

    let mut layers = Vec::with_capacity(n_layer);
    for _ in 0..n_layer {
        assert_eq!(u32_le(&bytes[at..at + 4]), ABI_VERSION);
        assert_eq!(u32_le(&bytes[at + 4..at + 8]), 48);
        assert_eq!(u32_le(&bytes[at + 8..at + 12]), REC_LAYER);
        let mut id = [0u8; 16];
        id.copy_from_slice(&bytes[at + 16..at + 32]);
        layers.push(ParsedLayer {
            source_index: i32_le(&bytes[at + 12..at + 16]),
            uuid: id,
            remapped_index: i32_le(&bytes[at + 32..at + 36]),
            remapped_parent_index: i32_le(&bytes[at + 36..at + 40]),
            remapped_material_index: i32_le(&bytes[at + 40..at + 44]),
            remapped_linetype_index: i32_le(&bytes[at + 44..at + 48]),
        });
        at += 48;
    }

    let mut components = Vec::with_capacity(n_comp);
    for _ in 0..n_comp {
        assert_eq!(u32_le(&bytes[at..at + 4]), ABI_VERSION);
        assert_eq!(u32_le(&bytes[at + 4..at + 8]), 48);
        assert_eq!(u32_le(&bytes[at + 8..at + 12]), REC_COMPONENT);
        let mut id = [0u8; 16];
        id.copy_from_slice(&bytes[at + 16..at + 32]);
        components.push(ParsedComp {
            table_kind: u32_le(&bytes[at + 12..at + 16]),
            uuid: id,
            source_index: i32_le(&bytes[at + 32..at + 36]),
            remapped_index: i32_le(&bytes[at + 36..at + 40]),
        });
        at += 48;
    }

    let mut objects = Vec::with_capacity(n_obj);
    for _ in 0..n_obj {
        assert_eq!(u32_le(&bytes[at..at + 4]), ABI_VERSION);
        let rec_size = u32_le(&bytes[at + 4..at + 8]) as usize;
        assert_eq!(u32_le(&bytes[at + 8..at + 12]), REC_OBJECT);
        let mut id = [0u8; 16];
        id.copy_from_slice(&bytes[at + 16..at + 32]);
        let grp_count = u32_le(&bytes[at + 52..at + 56]) as usize;
        let master_generation = u64_le(&bytes[at + 56..at + 64]);
        let mk_len = u64_le(&bytes[at + 64..at + 72]) as usize;
        let rc_len = u64_le(&bytes[at + 72..at + 80]) as usize;
        let au_len = u64_le(&bytes[at + 80..at + 88]) as usize;
        let mut cursor = at + 88;
        let mut remapped_groups = Vec::with_capacity(grp_count);
        for _ in 0..grp_count {
            remapped_groups.push(i32_le(&bytes[cursor..cursor + 4]));
            cursor += 4;
        }
        let master_key = bytes[cursor..cursor + mk_len].to_vec();
        cursor += mk_len;
        let recipe_json = bytes[cursor..cursor + rc_len].to_vec();
        cursor += rc_len;
        let authority_bytes = bytes[cursor..cursor + au_len].to_vec();
        cursor += au_len;
        assert_eq!(cursor, at + rec_size);
        objects.push(ParsedObj {
            flags: u32_le(&bytes[at + 12..at + 16]),
            uuid: id,
            representation: u32_le(&bytes[at + 32..at + 36]),
            authority_kind: u32_le(&bytes[at + 36..at + 40]),
            remapped_layer_index: i32_le(&bytes[at + 40..at + 44]),
            remapped_material_index: i32_le(&bytes[at + 44..at + 48]),
            remapped_linetype_index: i32_le(&bytes[at + 48..at + 52]),
            remapped_groups,
            master_generation,
            master_key,
            recipe_json,
            authority_bytes,
        });
        at += rec_size;
    }

    assert_eq!(at, bytes.len());
    ParsedDiagnostics {
        token,
        status,
        source_revision,
        refusals,
        layers,
        components,
        objects,
    }
}

fn default_obj(id: Uuid16, layer_uuid: Uuid16) -> ObjectInputV1 {
    ObjectInputV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ObjectInputV1>() as u32,
        uuid: id,
        layer_uuid,
        material_uuid: [0; 16],
        linetype_uuid: [0; 16],
        dimstyle_uuid: [0; 16],
        instance_def_uuid: [0; 16],
        hatch_pattern_uuid: [0; 16],
        texture_mapping_uuid: [0; 16],
        section_style_uuid: [0; 16],
        source_layer_index: 0,
        source_material_index: -1,
        source_linetype_index: -1,
        representation: REPR_SDK_GEOMETRY,
        authority_kind: AUTHORITY_NONE,
        flags: 0,
        master_generation: 0,
        paired_object_uuid: [0; 16],
        authority_sha256: [0; 32],
        master_key: null(),
        master_key_len: 0,
        recipe_json: null(),
        recipe_json_len: 0,
        authority_bytes: null(),
        authority_bytes_len: 0,
        user_strings_utf8: null(),
        user_strings_len: 0,
    }
}

fn default_layer(id: Uuid16, source_index: i32) -> LayerInputV1 {
    LayerInputV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<LayerInputV1>() as u32,
        uuid: id,
        parent_layer_uuid: [0; 16],
        material_uuid: [0; 16],
        linetype_uuid: [0; 16],
        section_style_uuid: [0; 16],
        source_index,
        source_linetype_index: -1,
        name_utf8: null(),
        name_len: 0,
    }
}

fn default_comp(table_kind: u32, id: Uuid16, source_index: i32) -> ComponentInputV1 {
    ComponentInputV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ComponentInputV1>() as u32,
        table_kind,
        source_index,
        uuid: id,
        parent_uuid: [0; 16],
        extra_uuid: [0; 16],
        name_utf8: null(),
        name_len: 0,
    }
}

fn make_prepare_req(
    source_revision: u64,
    selected: &[Uuid16],
    objects: &[ObjectInputV1],
    layers: &[LayerInputV1],
    components: &[ComponentInputV1],
    object_groups: &[ObjectGroupV1],
    idef_members: &[IdefMemberV1],
) -> PrepareRequestV1 {
    PrepareRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<PrepareRequestV1>() as u32,
        source_revision,
        selected_uuids: if selected.is_empty() {
            null()
        } else {
            selected.as_ptr().cast::<u8>()
        },
        selected_count: selected.len() as u64,
        selected_byte_len: (selected.len() * 16) as u64,
        objects: if objects.is_empty() {
            null()
        } else {
            objects.as_ptr()
        },
        object_count: objects.len() as u64,
        object_byte_len: std::mem::size_of_val(objects) as u64,
        layers: if layers.is_empty() {
            null()
        } else {
            layers.as_ptr()
        },
        layer_count: layers.len() as u64,
        layer_byte_len: std::mem::size_of_val(layers) as u64,
        components: if components.is_empty() {
            null()
        } else {
            components.as_ptr()
        },
        component_count: components.len() as u64,
        component_byte_len: std::mem::size_of_val(components) as u64,
        object_groups: if object_groups.is_empty() {
            null()
        } else {
            object_groups.as_ptr()
        },
        object_group_count: object_groups.len() as u64,
        object_group_byte_len: std::mem::size_of_val(object_groups) as u64,
        idef_members: if idef_members.is_empty() {
            null()
        } else {
            idef_members.as_ptr()
        },
        idef_member_count: idef_members.len() as u64,
        idef_member_byte_len: std::mem::size_of_val(idef_members) as u64,
    }
}

#[allow(clippy::too_many_arguments)]
fn call_prepare(
    source_revision: u64,
    selected: &[Uuid16],
    objects: &[ObjectInputV1],
    layers: &[LayerInputV1],
    components: &[ComponentInputV1],
    object_groups: &[ObjectGroupV1],
    idef_members: &[IdefMemberV1],
    token: &mut u64,
    diag_buf: Option<&mut [u8]>,
    diag_required: Option<&mut usize>,
) -> i32 {
    let req = make_prepare_req(
        source_revision,
        selected,
        objects,
        layers,
        components,
        object_groups,
        idef_members,
    );
    let (diag_ptr, diag_cap) = match diag_buf {
        Some(buf) => (buf.as_mut_ptr(), buf.len()),
        None => (null_mut(), 0),
    };
    let req_ptr = match diag_required {
        Some(r) => r as *mut usize,
        None => null_mut(),
    };
    unsafe { narwhal_selected_archive_prepare_v1(&req, token, diag_ptr, diag_cap, req_ptr) }
}

fn read_token_diag(token: u64) -> ParsedDiagnostics {
    let required = unsafe { narwhal_selected_archive_diagnostics_v1(token, null_mut(), 0) };
    assert!(
        required > 0,
        "expected positive diag length, got {required}"
    );
    let mut buf = vec![0u8; required as usize];
    let got =
        unsafe { narwhal_selected_archive_diagnostics_v1(token, buf.as_mut_ptr(), buf.len()) };
    assert_eq!(got, required);
    parse_diagnostics(&buf)
}

#[test]
fn literal_exact_sdk_a_on_layer2_material3_group1_excludes_unrelated_b() {
    let dir = temp_dir("exact-a");
    let _cleanup = TempCleanup(dir.clone());

    let l0 = uuid(0x10, 0);
    let l1 = uuid(0x10, 1);
    let l2 = uuid(0x10, 2);
    let m0 = uuid(0x20, 0);
    let m1 = uuid(0x20, 1);
    let m2 = uuid(0x20, 2);
    let m3 = uuid(0x20, 3);
    let g0 = uuid(0x30, 0);
    let g1 = uuid(0x30, 1);
    let a = uuid(0xAA, 1);
    let b = uuid(0xBB, 2);

    let recipe_a = br#"{"kind":"cylinder","exact":true}"#;
    let sdk_archive_a = b"ON_BREP_EXACT_A";

    let layers = [
        default_layer(l0, 0),
        default_layer(l1, 1),
        default_layer(l2, 2),
    ];
    let components = [
        default_comp(TABLE_RENDER_MATERIAL, m0, 0),
        default_comp(TABLE_RENDER_MATERIAL, m1, 1),
        default_comp(TABLE_RENDER_MATERIAL, m2, 2),
        default_comp(TABLE_RENDER_MATERIAL, m3, 3),
        default_comp(TABLE_GROUP, g0, 0),
        default_comp(TABLE_GROUP, g1, 1),
    ];

    let mut obj_a = default_obj(a, l2);
    obj_a.material_uuid = m3;
    obj_a.source_layer_index = 2;
    obj_a.source_material_index = 3;
    obj_a.authority_kind = AUTHORITY_SDK_ARCHIVE;
    obj_a.flags = OBJ_HAS_VALID_RECIPE | OBJ_HAS_AUTHORITY_SHA256;
    obj_a.authority_sha256 = sha256(sdk_archive_a);
    obj_a.recipe_json = recipe_a.as_ptr();
    obj_a.recipe_json_len = recipe_a.len() as u64;
    obj_a.authority_bytes = sdk_archive_a.as_ptr();
    obj_a.authority_bytes_len = sdk_archive_a.len() as u64;

    let mut obj_b = default_obj(b, l0);
    obj_b.material_uuid = m0;
    obj_b.source_layer_index = 0;
    obj_b.source_material_index = 0;

    let objects = [obj_a, obj_b];
    let groups = [
        ObjectGroupV1 {
            abi_version: ABI_VERSION,
            record_size: std::mem::size_of::<ObjectGroupV1>() as u32,
            object_uuid: a,
            group_uuid: g1,
        },
        ObjectGroupV1 {
            abi_version: ABI_VERSION,
            record_size: std::mem::size_of::<ObjectGroupV1>() as u32,
            object_uuid: b,
            group_uuid: g0,
        },
    ];
    let selected = [a];
    let req = make_prepare_req(42, &selected, &objects, &layers, &components, &groups, &[]);

    let mut token = 0u64;
    let status =
        unsafe { narwhal_selected_archive_prepare_v1(&req, &mut token, null_mut(), 0, null_mut()) };
    assert_eq!(status, OK);
    assert_ne!(token, 0);

    let diag = read_token_diag(token);
    assert_eq!(diag.token, token);
    assert_eq!(diag.status, OK);
    assert_eq!(diag.source_revision, 42);
    assert!(diag.refusals.is_empty());

    // Only layer2, material3, group1, and object A are included; loose B & l0/l1/m0..2/g0 excluded.
    assert_eq!(diag.layers.len(), 1);
    assert_eq!(diag.layers[0].uuid, l2);
    assert_eq!(diag.layers[0].source_index, 2);
    assert_eq!(diag.layers[0].remapped_index, 0);
    assert_eq!(diag.layers[0].remapped_material_index, -1);
    assert_eq!(diag.layers[0].remapped_linetype_index, -1);

    assert_eq!(diag.components.len(), 2);
    let mat = diag
        .components
        .iter()
        .find(|c| c.table_kind == TABLE_RENDER_MATERIAL)
        .expect("material3 must be carried in closure");
    assert_eq!(mat.uuid, m3);
    assert_eq!(mat.source_index, 3);
    assert_eq!(mat.remapped_index, 0);

    let grp = diag
        .components
        .iter()
        .find(|c| c.table_kind == TABLE_GROUP)
        .expect("group1 must be carried in closure");
    assert_eq!(grp.uuid, g1);
    assert_eq!(grp.source_index, 1);
    assert_eq!(grp.remapped_index, 0);

    assert_eq!(diag.objects.len(), 1);
    assert_eq!(diag.objects[0].uuid, a);
    assert_eq!(diag.objects[0].representation, REPR_SDK_GEOMETRY);
    assert_eq!(diag.objects[0].authority_kind, AUTHORITY_SDK_ARCHIVE);
    assert_eq!(diag.objects[0].remapped_layer_index, 0);
    assert_eq!(diag.objects[0].remapped_material_index, 0);
    assert_eq!(diag.objects[0].remapped_linetype_index, -1);
    assert_eq!(diag.objects[0].remapped_groups, vec![0]);
    assert_eq!(diag.objects[0].recipe_json, recipe_a);
    assert_eq!(diag.objects[0].authority_bytes, sdk_archive_a);
    assert_ne!(diag.objects[0].flags & OUT_KEEP_RECIPE, 0);
    assert_ne!(diag.objects[0].flags & OUT_HAS_AUTHORITY, 0);

    // Atomic write to disk
    let out_path = dir.join("selected_a.3dm");
    let out_str = out_path.to_string_lossy().into_owned();
    let payload = valid_3dm_bytes(b"SELECTED_A_ARCHIVE");
    let wreq = WriteRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<WriteRequestV1>() as u32,
        expected_source_revision: 42,
        flags: WRITE_CHECK_REVISION,
        reserved: 0,
        destination_path: out_str.as_ptr(),
        destination_path_len: out_str.len() as u64,
        archive_bytes: payload.as_ptr(),
        archive_bytes_len: payload.len() as u64,
        emitter: None,
        emitter_ctx: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_selected_archive_write_v1(token, &wreq) },
        OK
    );
    assert_eq!(fs::read(&out_path).unwrap(), payload);
    assert_eq!(narwhal_selected_archive_release_v1(token), OK);
}

#[test]
fn proxy_p_missing_master_and_bintools_refuse_by_uuid_and_keep_destination() {
    let dir = temp_dir("proxy-refuse");
    let _cleanup = TempCleanup(dir.clone());
    let dest = dir.join("existing.3dm");
    fs::write(&dest, b"KEEP").unwrap();

    let l0 = uuid(0x10, 0);
    let p_missing = uuid(0xD0, 1);
    let p_bintools = uuid(0xD0, 2);
    let key = b"master-key-P";
    let recipe = br#"{"kind":"native_master_ref","sha256":"deadbeef"}"#;
    let bintools = b"OCCT_BINTOOLS_RAW_PAYLOAD";

    let layers = [default_layer(l0, 0)];

    // Case 1: Proxy P with unavailable master even with key + recipe
    let mut obj_p = default_obj(p_missing, l0);
    obj_p.representation = REPR_MASTER_PROXY;
    obj_p.authority_kind = AUTHORITY_NONE;
    obj_p.master_key = key.as_ptr();
    obj_p.master_key_len = key.len() as u64;
    obj_p.recipe_json = recipe.as_ptr();
    obj_p.recipe_json_len = recipe.len() as u64;

    let mut token = 0x1234_5678u64;
    let mut diag_buf = vec![0u8; 4096];
    let mut diag_req = 0usize;
    let rc1 = call_prepare(
        1,
        &[p_missing],
        &[obj_p],
        &layers,
        &[],
        &[],
        &[],
        &mut token,
        Some(&mut diag_buf),
        Some(&mut diag_req),
    );
    assert_eq!(rc1, REFUSED);
    assert_eq!(
        token, 0x1234_5678u64,
        "failed prepare must leave token untouched"
    );
    let parsed1 = parse_diagnostics(&diag_buf[..diag_req]);
    assert_eq!(parsed1.status, REFUSED);
    assert_eq!(parsed1.refusals.len(), 1);
    assert_eq!(parsed1.refusals[0].uuid, p_missing);
    assert_eq!(parsed1.refusals[0].reason_code, REASON_MISSING_MASTER);
    assert!(parsed1.refusals[0]
        .reason
        .contains("d0000000-0000-0000-0000-000000000001"));
    assert_eq!(fs::read(&dest).unwrap(), b"KEEP");

    // Case 2: Supplying BinTools bytes without qualified exact 3DM conversion must refuse
    let mut obj_bt = default_obj(p_bintools, l0);
    obj_bt.representation = REPR_MASTER_PROXY;
    obj_bt.authority_kind = AUTHORITY_BINTOOLS_ONLY;
    obj_bt.master_generation = 9;
    obj_bt.paired_object_uuid = p_bintools;
    obj_bt.authority_sha256 = sha256(bintools);
    obj_bt.master_key = key.as_ptr();
    obj_bt.master_key_len = key.len() as u64;
    obj_bt.authority_bytes = bintools.as_ptr();
    obj_bt.authority_bytes_len = bintools.len() as u64;

    let mut diag_req2 = 0usize;
    let rc2 = call_prepare(
        1,
        &[p_bintools],
        &[obj_bt],
        &layers,
        &[],
        &[],
        &[],
        &mut token,
        Some(&mut diag_buf),
        Some(&mut diag_req2),
    );
    assert_eq!(rc2, REFUSED);
    let parsed2 = parse_diagnostics(&diag_buf[..diag_req2]);
    assert_eq!(parsed2.refusals.len(), 1);
    assert_eq!(parsed2.refusals[0].uuid, p_bintools);
    assert_eq!(parsed2.refusals[0].reason_code, REASON_BINTOOLS_ONLY);
    assert_eq!(fs::read(&dest).unwrap(), b"KEEP");
}

#[test]
fn master_proxy_pairing_and_sdk_marker_cross_checks() {
    let l0 = uuid(0x10, 0);
    let layers = [default_layer(l0, 0)];
    let key = b"exact-key";
    let recipe = br#"{"kind":"native_master","exact":true}"#;
    let exact_payload = b"EXACT_3DM_BREP_BYTES";
    let p = uuid(0xE0, 1);

    // 1. Valid qualified EXACT_3DM_SOLID paired to UUID/key/generation/SHA-256 -> OK
    {
        let mut obj = default_obj(p, l0);
        obj.representation = REPR_MASTER_PROXY;
        obj.authority_kind = AUTHORITY_EXACT_3DM_SOLID;
        obj.flags = OBJ_HAS_VALID_RECIPE | OBJ_HAS_AUTHORITY_SHA256;
        obj.master_generation = 5;
        obj.paired_object_uuid = p;
        obj.authority_sha256 = sha256(exact_payload);
        obj.master_key = key.as_ptr();
        obj.master_key_len = key.len() as u64;
        obj.recipe_json = recipe.as_ptr();
        obj.recipe_json_len = recipe.len() as u64;
        obj.authority_bytes = exact_payload.as_ptr();
        obj.authority_bytes_len = exact_payload.len() as u64;

        let mut token = 0u64;
        assert_eq!(
            call_prepare(
                7,
                &[p],
                &[obj],
                &layers,
                &[],
                &[],
                &[],
                &mut token,
                None,
                None
            ),
            OK
        );
        let d = read_token_diag(token);
        assert_eq!(d.objects.len(), 1);
        assert_eq!(d.objects[0].authority_bytes, exact_payload);
        assert_eq!(d.objects[0].master_key, key);
        assert_eq!(d.objects[0].master_generation, 5);
        assert_eq!(d.objects[0].recipe_json, recipe);
        assert_eq!(narwhal_selected_archive_release_v1(token), OK);
    }

    // 2. Bad paired UUID, zero generation, bad SHA-256, proxy marker on SDK_GEOMETRY, unresolved ref, unsupported repr
    let mut bad_cases: Vec<(ObjectInputV1, u32)> = Vec::new();

    let mut wrong_pair = default_obj(p, l0);
    wrong_pair.representation = REPR_MASTER_PROXY;
    wrong_pair.authority_kind = AUTHORITY_EXACT_3DM_SOLID;
    wrong_pair.master_generation = 5;
    wrong_pair.paired_object_uuid = uuid(0xE0, 99);
    wrong_pair.authority_sha256 = sha256(exact_payload);
    wrong_pair.master_key = key.as_ptr();
    wrong_pair.master_key_len = key.len() as u64;
    wrong_pair.authority_bytes = exact_payload.as_ptr();
    wrong_pair.authority_bytes_len = exact_payload.len() as u64;
    bad_cases.push((wrong_pair, REASON_INVALID_PAIRING));

    let mut zero_gen = wrong_pair;
    zero_gen.paired_object_uuid = p;
    zero_gen.master_generation = 0;
    bad_cases.push((zero_gen, REASON_INVALID_PAIRING));

    let mut bad_sha = wrong_pair;
    bad_sha.paired_object_uuid = p;
    bad_sha.authority_sha256[0] ^= 0xFF;
    bad_sha.master_generation = 5;
    bad_cases.push((bad_sha, REASON_INVALID_PAIRING));

    let mut proxy_marker = default_obj(p, l0);
    proxy_marker.representation = REPR_SDK_GEOMETRY;
    proxy_marker.flags = OBJ_HAS_PROXY_MARKER;
    bad_cases.push((proxy_marker, REASON_PROXY_MARKER));

    let mut unresolved_ref = default_obj(p, l0);
    unresolved_ref.representation = REPR_SDK_GEOMETRY;
    unresolved_ref.flags = OBJ_HAS_UNRESOLVED_RECIPE_REF;
    bad_cases.push((unresolved_ref, REASON_UNRESOLVED_RECIPE));

    let mut mesh_proxy = default_obj(p, l0);
    mesh_proxy.representation = REPR_MESH_PROXY_ONLY;
    bad_cases.push((mesh_proxy, REASON_UNSUPPORTED_REPR));

    for (obj, expected_reason) in bad_cases {
        let mut token = 0u64;
        let mut diag_buf = vec![0u8; 4096];
        let mut diag_req = 0usize;
        let rc = call_prepare(
            7,
            &[p],
            &[obj],
            &layers,
            &[],
            &[],
            &[],
            &mut token,
            Some(&mut diag_buf),
            Some(&mut diag_req),
        );
        assert_eq!(rc, REFUSED);
        assert_eq!(token, 0);
        let parsed = parse_diagnostics(&diag_buf[..diag_req]);
        assert_eq!(parsed.refusals[0].reason_code, expected_reason);
    }
}

#[test]
fn transitive_closure_annotations_blocks_parents_and_cycles() {
    // Layers: l_root <- l_mid <- l_child (selected) + l_unused
    // Materials: m_layer (on l_root), m_member (on member), m_unused
    // DimStyle: ds_parent <- ds_child (on annotation), ds_unused
    // RenderMaterial -> RenderContent -> Image -> EmbeddedFile
    // Block: idef1 -> [m_obj1 (Hatch -> hp1), m_obj2 (nested idef2 -> m_obj3)] + idef_unused -> m_unused
    let l_root = uuid(0x11, 1);
    let l_mid = uuid(0x11, 2);
    let l_child = uuid(0x11, 3);
    let l_unused = uuid(0x11, 9);

    let m_layer = uuid(0x21, 1);
    let m_member = uuid(0x21, 2);
    let m_unused = uuid(0x21, 9);
    let lt1 = uuid(0x22, 1);
    let lt_unused = uuid(0x22, 9);

    let ds_parent = uuid(0x23, 1);
    let ds_child = uuid(0x23, 2);
    let ds_unused = uuid(0x23, 9);

    let hp1 = uuid(0x24, 1);
    let tm1 = uuid(0x25, 1);
    let ss1 = uuid(0x26, 1);
    let rc1 = uuid(0x27, 1);
    let img1 = uuid(0x28, 1);
    let ef1 = uuid(0x29, 1);

    let idef1 = uuid(0x31, 1);
    let idef2 = uuid(0x31, 2);
    let idef_unused = uuid(0x31, 9);

    let o_ann = uuid(0x41, 1);
    let o_iref = uuid(0x41, 2);
    let o_m1 = uuid(0x41, 3);
    let o_m2 = uuid(0x41, 4);
    let o_m3 = uuid(0x41, 5);
    let o_unused = uuid(0x41, 9);

    let mut lay_root = default_layer(l_root, 0);
    lay_root.material_uuid = m_layer;
    let mut lay_mid = default_layer(l_mid, 1);
    lay_mid.parent_layer_uuid = l_root;
    let mut lay_child = default_layer(l_child, 2);
    lay_child.parent_layer_uuid = l_mid;
    let lay_unused = default_layer(l_unused, 3);
    let layers = [lay_root, lay_mid, lay_child, lay_unused];

    let mut comp_m_layer = default_comp(TABLE_RENDER_MATERIAL, m_layer, 0);
    comp_m_layer.parent_uuid = rc1;
    let mut comp_rc1 = default_comp(TABLE_RENDER_CONTENT, rc1, 0);
    comp_rc1.parent_uuid = img1;
    comp_rc1.extra_uuid = ef1;
    let comp_ds_parent = default_comp(TABLE_DIM_STYLE, ds_parent, 0);
    let mut comp_ds_child = default_comp(TABLE_DIM_STYLE, ds_child, 1);
    comp_ds_child.parent_uuid = ds_parent;

    let components = [
        comp_m_layer,
        default_comp(TABLE_RENDER_MATERIAL, m_member, 1),
        default_comp(TABLE_RENDER_MATERIAL, m_unused, 2),
        default_comp(TABLE_LINE_PATTERN, lt1, 0),
        default_comp(TABLE_LINE_PATTERN, lt_unused, 1),
        comp_ds_parent,
        comp_ds_child,
        default_comp(TABLE_DIM_STYLE, ds_unused, 2),
        default_comp(TABLE_HATCH_PATTERN, hp1, 0),
        default_comp(TABLE_TEXTURE_MAPPING, tm1, 0),
        default_comp(TABLE_SECTION_STYLE, ss1, 0),
        comp_rc1,
        default_comp(TABLE_IMAGE, img1, 0),
        default_comp(TABLE_EMBEDDED_FILE, ef1, 0),
        default_comp(TABLE_INSTANCE_DEFINITION, idef1, 0),
        default_comp(TABLE_INSTANCE_DEFINITION, idef2, 1),
        default_comp(TABLE_INSTANCE_DEFINITION, idef_unused, 2),
    ];

    let mut obj_ann = default_obj(o_ann, l_child);
    obj_ann.dimstyle_uuid = ds_child;
    obj_ann.flags = OBJ_HAS_DIMSTYLE_OVERRIDE;

    let mut obj_iref = default_obj(o_iref, l_child);
    obj_iref.instance_def_uuid = idef1;

    let mut obj_m1 = default_obj(o_m1, l_mid);
    obj_m1.flags = OBJ_IS_IDEF_MEMBER;
    obj_m1.hatch_pattern_uuid = hp1;
    obj_m1.texture_mapping_uuid = tm1;
    obj_m1.section_style_uuid = ss1;

    let mut obj_m2 = default_obj(o_m2, l_mid);
    obj_m2.flags = OBJ_IS_IDEF_MEMBER;
    obj_m2.instance_def_uuid = idef2;

    let mut obj_m3 = default_obj(o_m3, l_root);
    obj_m3.flags = OBJ_IS_IDEF_MEMBER;
    obj_m3.material_uuid = m_member;
    obj_m3.linetype_uuid = lt1;

    let mut obj_unused = default_obj(o_unused, l_unused);
    obj_unused.flags = OBJ_IS_IDEF_MEMBER;
    obj_unused.material_uuid = m_unused;
    obj_unused.linetype_uuid = lt_unused;
    obj_unused.dimstyle_uuid = ds_unused;

    let objects = [obj_ann, obj_iref, obj_m1, obj_m2, obj_m3, obj_unused];
    let idef_members = [
        IdefMemberV1 {
            abi_version: ABI_VERSION,
            record_size: std::mem::size_of::<IdefMemberV1>() as u32,
            instance_def_uuid: idef1,
            member_object_uuid: o_m1,
        },
        IdefMemberV1 {
            abi_version: ABI_VERSION,
            record_size: std::mem::size_of::<IdefMemberV1>() as u32,
            instance_def_uuid: idef1,
            member_object_uuid: o_m2,
        },
        IdefMemberV1 {
            abi_version: ABI_VERSION,
            record_size: std::mem::size_of::<IdefMemberV1>() as u32,
            instance_def_uuid: idef2,
            member_object_uuid: o_m3,
        },
        IdefMemberV1 {
            abi_version: ABI_VERSION,
            record_size: std::mem::size_of::<IdefMemberV1>() as u32,
            instance_def_uuid: idef_unused,
            member_object_uuid: o_unused,
        },
    ];

    let mut token = 0u64;
    assert_eq!(
        call_prepare(
            10,
            &[o_ann, o_iref],
            &objects,
            &layers,
            &components,
            &[],
            &idef_members,
            &mut token,
            None,
            None,
        ),
        OK
    );
    let diag = read_token_diag(token);
    assert_eq!(
        diag.objects.iter().map(|o| o.uuid).collect::<Vec<_>>(),
        vec![o_ann, o_iref, o_m1, o_m2, o_m3]
    );
    assert_ne!(diag.objects[0].flags & OUT_HAS_DIMSTYLE_OVERRIDE, 0);
    assert_ne!(diag.objects[2].flags & OUT_IS_IDEF_MEMBER, 0);
    assert_eq!(
        diag.layers.iter().map(|l| l.uuid).collect::<Vec<_>>(),
        vec![l_root, l_mid, l_child]
    );
    assert_eq!(diag.layers[1].remapped_parent_index, 0);
    assert_eq!(diag.layers[2].remapped_parent_index, 1);
    assert_eq!(diag.layers[0].remapped_material_index, 0);
    assert_eq!(diag.objects[4].remapped_linetype_index, 0);

    let comp_uuids: Vec<Uuid16> = diag.components.iter().map(|c| c.uuid).collect();
    for want in [
        m_layer, m_member, lt1, ds_parent, ds_child, hp1, tm1, ss1, rc1, img1, ef1, idef1, idef2,
    ] {
        assert!(
            comp_uuids.contains(&want),
            "missing closure component {want:?}"
        );
    }
    for unwanted in [m_unused, lt_unused, ds_unused, idef_unused] {
        assert!(
            !comp_uuids.contains(&unwanted),
            "leaked unrelated {unwanted:?}"
        );
    }
    assert_eq!(narwhal_selected_archive_release_v1(token), OK);

    // Unbacked proxy inside selected InstanceDefinition must refuse by member UUID!
    let mut bad_objects = objects;
    bad_objects[4].representation = REPR_MASTER_PROXY;
    bad_objects[4].authority_kind = AUTHORITY_NONE;
    let mut diag_buf = vec![0u8; 4096];
    let mut diag_req = 0usize;
    let mut bad_token = 0u64;
    assert_eq!(
        call_prepare(
            10,
            &[o_iref],
            &bad_objects,
            &layers,
            &components,
            &[],
            &idef_members,
            &mut bad_token,
            Some(&mut diag_buf),
            Some(&mut diag_req),
        ),
        REFUSED
    );
    let parsed = parse_diagnostics(&diag_buf[..diag_req]);
    assert_eq!(parsed.refusals[0].uuid, o_m3);
    assert_eq!(parsed.refusals[0].reason_code, REASON_MISSING_MASTER);

    // System dimstyle without table entry is admitted when flagged
    let mut sys_ann = default_obj(o_ann, l_root);
    sys_ann.dimstyle_uuid = uuid(0x99, 1);
    sys_ann.flags = OBJ_HAS_DIMSTYLE_OVERRIDE | OBJ_IS_SYSTEM_DIMSTYLE;
    let mut sys_token = 0u64;
    assert_eq!(
        call_prepare(
            1,
            &[o_ann],
            &[sys_ann],
            &[layers[0]],
            &components,
            &[],
            &[],
            &mut sys_token,
            None,
            None,
        ),
        OK
    );
    assert_eq!(narwhal_selected_archive_release_v1(sys_token), OK);

    // Cycle in layer parent chain -> CORRUPT (REASON_CYCLE)
    let mut cyc_l1 = default_layer(l_root, 0);
    cyc_l1.parent_layer_uuid = l_mid;
    let mut cyc_l2 = default_layer(l_mid, 1);
    cyc_l2.parent_layer_uuid = l_root;
    let cyc_obj = default_obj(o_ann, l_root);
    let mut cyc_token = 0u64;
    assert_eq!(
        call_prepare(
            1,
            &[o_ann],
            &[cyc_obj],
            &[cyc_l1, cyc_l2],
            &[],
            &[],
            &[],
            &mut cyc_token,
            Some(&mut diag_buf),
            Some(&mut diag_req),
        ),
        CORRUPT
    );
    assert_eq!(
        parse_diagnostics(&diag_buf[..diag_req]).refusals[0].reason_code,
        REASON_CYCLE
    );

    // Cycle in InstanceDefinition nesting -> CORRUPT (REASON_CYCLE)
    let mut m_loop = default_obj(o_m3, l_root);
    m_loop.instance_def_uuid = idef1;
    let mut idef_cyc_token = 0u64;
    assert_eq!(
        call_prepare(
            1,
            &[o_iref],
            &[objects[1], objects[3], m_loop],
            &[layers[0], layers[1], layers[2]],
            &components,
            &[],
            &[idef_members[1], idef_members[2]],
            &mut idef_cyc_token,
            Some(&mut diag_buf),
            Some(&mut diag_req),
        ),
        CORRUPT
    );
    assert_eq!(
        parse_diagnostics(&diag_buf[..diag_req]).refusals[0].reason_code,
        REASON_CYCLE
    );

    // Missing component dependency (RenderMaterial -> missing RenderContent) -> CORRUPT
    let mut broken_mat = default_comp(TABLE_RENDER_MATERIAL, m_layer, 0);
    broken_mat.parent_uuid = uuid(0x27, 99);
    let mut broken_obj = default_obj(o_ann, l_root);
    broken_obj.material_uuid = m_layer;
    let mut broken_token = 0u64;
    assert_eq!(
        call_prepare(
            1,
            &[o_ann],
            &[broken_obj],
            &[default_layer(l_root, 0)],
            &[broken_mat],
            &[],
            &[],
            &mut broken_token,
            Some(&mut diag_buf),
            Some(&mut diag_req),
        ),
        CORRUPT
    );

    // Cycle in component parent chain (DimStyle A <-> DimStyle B) -> CORRUPT (REASON_CYCLE)
    let mut cyc_ds_a = default_comp(TABLE_DIM_STYLE, ds_parent, 0);
    cyc_ds_a.parent_uuid = ds_child;
    let mut cyc_ds_b = default_comp(TABLE_DIM_STYLE, ds_child, 1);
    cyc_ds_b.parent_uuid = ds_parent;
    let mut ds_cyc_obj = default_obj(o_ann, l_root);
    ds_cyc_obj.dimstyle_uuid = ds_parent;
    let mut ds_cyc_token = 0u64;
    assert_eq!(
        call_prepare(
            1,
            &[o_ann],
            &[ds_cyc_obj],
            &[default_layer(l_root, 0)],
            &[cyc_ds_a, cyc_ds_b],
            &[],
            &[],
            &mut ds_cyc_token,
            Some(&mut diag_buf),
            Some(&mut diag_req),
        ),
        CORRUPT
    );
    assert_eq!(
        parse_diagnostics(&diag_buf[..diag_req]).refusals[0].reason_code,
        REASON_CYCLE
    );

    // Built-in negative linetype indices (< -1) are preserved on objects and layers
    let mut neg_layer = default_layer(l_root, 0);
    neg_layer.source_linetype_index = -5;
    let mut neg_obj = default_obj(o_ann, l_root);
    neg_obj.source_linetype_index = -5;
    let mut neg_token = 0u64;
    assert_eq!(
        call_prepare(
            1,
            &[o_ann],
            &[neg_obj],
            &[neg_layer],
            &[],
            &[],
            &[],
            &mut neg_token,
            None,
            None,
        ),
        OK
    );
    let neg_diag = read_token_diag(neg_token);
    assert_eq!(neg_diag.layers[0].remapped_linetype_index, -5);
    assert_eq!(neg_diag.objects[0].remapped_linetype_index, -5);
    assert_eq!(narwhal_selected_archive_release_v1(neg_token), OK);
}

#[test]
fn abi_validation_capacity_unknown_selection_stale_and_release_controls() {
    let dir = temp_dir("abi-controls");
    let _cleanup = TempCleanup(dir.clone());
    let keep = dir.join("keep.3dm");
    fs::write(&keep, b"KEEP").unwrap();

    let l0 = uuid(0x10, 0);
    let a = uuid(0xAA, 1);
    let unknown = uuid(0xFF, 99);
    let layer = default_layer(l0, 0);
    let obj_a = default_obj(a, l0);
    let layers = [layer];
    let objects = [obj_a];

    // 1. Unknown selection produces no file and refuses by unknown UUID
    let absent_out = dir.join("should_not_exist.3dm");
    let mut token = 0u64;
    let mut diag_buf = vec![0u8; 4096];
    let mut diag_req = 0usize;
    assert_eq!(
        call_prepare(
            1,
            &[unknown],
            &objects,
            &layers,
            &[],
            &[],
            &[],
            &mut token,
            Some(&mut diag_buf),
            Some(&mut diag_req),
        ),
        REFUSED
    );
    assert!(!absent_out.exists());
    let parsed_unk = parse_diagnostics(&diag_buf[..diag_req]);
    assert_eq!(parsed_unk.refusals[0].uuid, unknown);
    assert_eq!(parsed_unk.refusals[0].reason_code, REASON_UNKNOWN_SELECTION);

    // 2. Empty selection, malformed ABI version/record size, null pointers, aliasing, nil/duplicate UUID
    assert_eq!(
        call_prepare(
            1,
            &[],
            &objects,
            &layers,
            &[],
            &[],
            &[],
            &mut token,
            None,
            None
        ),
        INVALID
    );
    assert_eq!(
        unsafe {
            narwhal_selected_archive_prepare_v1(null(), &mut token, null_mut(), 0, null_mut())
        },
        INVALID
    );
    let selected_a = [a];
    let valid_req = make_prepare_req(5, &selected_a, &objects, &layers, &[], &[], &[]);
    assert_eq!(
        unsafe {
            narwhal_selected_archive_prepare_v1(&valid_req, null_mut(), null_mut(), 0, null_mut())
        },
        INVALID
    );
    let mut bad_ver = valid_req;
    bad_ver.abi_version = 99;
    assert_eq!(
        unsafe {
            narwhal_selected_archive_prepare_v1(&bad_ver, &mut token, null_mut(), 0, null_mut())
        },
        INVALID
    );
    let mut bad_size = valid_req;
    bad_size.record_size -= 4;
    assert_eq!(
        unsafe {
            narwhal_selected_archive_prepare_v1(&bad_size, &mut token, null_mut(), 0, null_mut())
        },
        INVALID
    );
    let mut bad_len = valid_req;
    bad_len.selected_byte_len = 8;
    let mut stale_req_len = 999usize;
    assert_eq!(
        unsafe {
            narwhal_selected_archive_prepare_v1(
                &bad_len,
                &mut token,
                null_mut(),
                0,
                &mut stale_req_len,
            )
        },
        INVALID
    );
    assert_eq!(stale_req_len, 0);

    // Aliased token / diag_output (8-byte aligned storage guarantees overlap check runs before align check)
    let mut shared_words = [0u64; 32];
    let aliased_token = shared_words.as_mut_ptr();
    assert_eq!(
        unsafe {
            narwhal_selected_archive_prepare_v1(
                &valid_req,
                aliased_token,
                shared_words.as_mut_ptr().cast::<u8>(),
                std::mem::size_of_val(&shared_words),
                null_mut(),
            )
        },
        INVALID
    );

    // Aliased diag_output overlapping an input span must return INVALID WITHOUT writing diagnostics over input
    let mut alias_selected = vec![0x77u8; 256];
    alias_selected[..16].copy_from_slice(&a);
    let mut alias_req = make_prepare_req(5, &selected_a, &objects, &layers, &[], &[], &[]);
    alias_req.selected_uuids = alias_selected.as_ptr();
    alias_req.selected_count = 1;
    alias_req.selected_byte_len = 16;
    let alias_snapshot = alias_selected.clone();
    assert_eq!(
        unsafe {
            narwhal_selected_archive_prepare_v1(
                &alias_req,
                &mut token,
                alias_selected.as_mut_ptr(),
                alias_selected.len(),
                null_mut(),
            )
        },
        INVALID
    );
    assert_eq!(
        alias_selected, alias_snapshot,
        "aliased diag_output must remain untouched on INVALID"
    );

    // 3. Valid prepare -> test insufficient capacity untouched canary, stale revision, invalid 3DM, release
    assert_eq!(
        unsafe {
            narwhal_selected_archive_prepare_v1(&valid_req, &mut token, null_mut(), 0, null_mut())
        },
        OK
    );
    let required = unsafe { narwhal_selected_archive_diagnostics_v1(token, null_mut(), 0) };
    assert!(required > 64);
    let mut short = vec![0xA5u8; (required as usize) - 1];
    let got_short =
        unsafe { narwhal_selected_archive_diagnostics_v1(token, short.as_mut_ptr(), short.len()) };
    assert_eq!(got_short, required);
    assert!(
        short.iter().all(|&b| b == 0xA5),
        "insufficient capacity must leave output bytes untouched"
    );
    assert_eq!(
        unsafe { narwhal_selected_archive_diagnostics_v1(token, null_mut(), 8) },
        -(INVALID as i64)
    );

    // Stale source revision refuses write and keeps KEEP
    let keep_str = keep.to_string_lossy().into_owned();
    let ok_3dm = valid_3dm_bytes(b"PAYLOAD");
    let stale_wreq = WriteRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<WriteRequestV1>() as u32,
        expected_source_revision: 6, // prepared at 5
        flags: WRITE_CHECK_REVISION,
        reserved: 0,
        destination_path: keep_str.as_ptr(),
        destination_path_len: keep_str.len() as u64,
        archive_bytes: ok_3dm.as_ptr(),
        archive_bytes_len: ok_3dm.len() as u64,
        emitter: None,
        emitter_ctx: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_selected_archive_write_v1(token, &stale_wreq) },
        STALE
    );
    assert_eq!(fs::read(&keep).unwrap(), b"KEEP");

    // Non-3DM payload refuses CORRUPT and keeps KEEP
    let bogus = b"NOT_A_3DM_ARCHIVE";
    let bad_wreq = WriteRequestV1 {
        expected_source_revision: 5,
        archive_bytes: bogus.as_ptr(),
        archive_bytes_len: bogus.len() as u64,
        ..stale_wreq
    };
    assert_eq!(
        unsafe { narwhal_selected_archive_write_v1(token, &bad_wreq) },
        CORRUPT
    );
    assert_eq!(fs::read(&keep).unwrap(), b"KEEP");

    // Release -> double release -> diagnostics after release
    assert_eq!(narwhal_selected_archive_release_v1(token), OK);
    assert_eq!(narwhal_selected_archive_release_v1(token), ABSENT);
    assert_eq!(narwhal_selected_archive_release_v1(0), ABSENT);
    assert_eq!(
        unsafe { narwhal_selected_archive_diagnostics_v1(token, null_mut(), 0) },
        -(ABSENT as i64)
    );
}

struct BlockingState {
    entered: bool,
    proceed: bool,
    worker_done: Option<i32>,
}

struct BlockingEmitterCtx {
    sync: Arc<(Mutex<BlockingState>, Condvar)>,
    payload: Vec<u8>,
}

struct UnblockGuard(Arc<(Mutex<BlockingState>, Condvar)>);
impl Drop for UnblockGuard {
    fn drop(&mut self) {
        let (lock, cv) = &*self.0;
        if let Ok(mut s) = lock.lock() {
            s.proceed = true;
            cv.notify_all();
        }
    }
}

unsafe extern "C" fn blocking_emitter(
    emitter_ctx: *mut u8,
    plan_bytes: *const u8,
    plan_len: usize,
    sink: Option<unsafe extern "C" fn(*mut u8, *const u8, usize) -> i32>,
    sink_ctx: *mut u8,
) -> i32 {
    let ctx = &*(emitter_ctx as *const BlockingEmitterCtx);
    assert!(plan_len >= 64 && !plan_bytes.is_null());
    let (lock, cv) = &*ctx.sync;
    {
        let mut s = lock.lock().unwrap();
        s.entered = true;
        cv.notify_all();
        while !s.proceed {
            s = cv.wait(s).unwrap();
        }
    }
    if let Some(sink_fn) = sink {
        sink_fn(sink_ctx, ctx.payload.as_ptr(), ctx.payload.len())
    } else {
        INVALID
    }
}

#[test]
fn close_and_drain_returns_busy_rejects_new_acquisitions_cancels_and_frees_after_drain() {
    let dir = temp_dir("close-drain");
    let _cleanup = TempCleanup(dir.clone());
    let keep = dir.join("target.3dm");
    fs::write(&keep, b"KEEP").unwrap();

    let l0 = uuid(0x10, 0);
    let a = uuid(0xAA, 1);
    let layers = [default_layer(l0, 0)];
    let objects = [default_obj(a, l0)];
    let mut token = 0u64;
    assert_eq!(
        call_prepare(
            1,
            &[a],
            &objects,
            &layers,
            &[],
            &[],
            &[],
            &mut token,
            None,
            None
        ),
        OK
    );

    let sync = Arc::new((
        Mutex::new(BlockingState {
            entered: false,
            proceed: false,
            worker_done: None,
        }),
        Condvar::new(),
    ));
    let _unblock = UnblockGuard(Arc::clone(&sync));
    let keep_str = keep.to_string_lossy().into_owned();
    let keep_str_bg = keep_str.clone();
    let sync_bg = Arc::clone(&sync);

    struct JoinOnDrop {
        sync: Arc<(Mutex<BlockingState>, Condvar)>,
        handle: Option<thread::JoinHandle<i32>>,
    }
    impl Drop for JoinOnDrop {
        fn drop(&mut self) {
            let (lock, cv) = &*self.sync;
            if let Ok(mut s) = lock.lock() {
                s.proceed = true;
                cv.notify_all();
            }
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    let mut handle_guard = JoinOnDrop {
        sync: Arc::clone(&sync),
        handle: Some(thread::spawn(move || {
            // Keep BlockingEmitterCtx owned on the worker's own stack frame so timeouts/panics cannot dangle pointers.
            let mut ctx = BlockingEmitterCtx {
                sync: Arc::clone(&sync_bg),
                payload: valid_3dm_bytes(b"FROM_CALLBACK"),
            };
            let wreq = WriteRequestV1 {
                abi_version: ABI_VERSION,
                record_size: std::mem::size_of::<WriteRequestV1>() as u32,
                expected_source_revision: 1,
                flags: WRITE_CHECK_REVISION,
                reserved: 0,
                destination_path: keep_str_bg.as_ptr(),
                destination_path_len: keep_str_bg.len() as u64,
                archive_bytes: null(),
                archive_bytes_len: 0,
                emitter: Some(blocking_emitter),
                emitter_ctx: (&mut ctx as *mut BlockingEmitterCtx).cast::<u8>(),
            };
            let rc = unsafe { narwhal_selected_archive_write_v1(token, &wreq) };
            let (lock, cv) = &*sync_bg;
            if let Ok(mut s) = lock.lock() {
                s.worker_done = Some(rc);
                cv.notify_all();
            }
            rc
        })),
    };

    // Bounded wait until worker enters emitter callback (or fail with worker status if exited early).
    {
        let (lock, cv) = &*sync;
        let mut s = lock.lock().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !s.entered && s.worker_done.is_none() {
            let rem = deadline.saturating_duration_since(std::time::Instant::now());
            if rem.is_zero() {
                panic!("timed out waiting for worker to enter emitter");
            }
            let (next, _) = cv.wait_timeout(s, rem).unwrap();
            s = next;
        }
        assert!(
            s.entered,
            "writer exited early before entering emitter: {:?}",
            s.worker_done
        );
    }

    // Closing while lease is active must return BUSY and NOT free the token.
    assert_eq!(narwhal_selected_archive_release_v1(token), BUSY);

    // New acquisitions after close initiated must be rejected!
    assert_eq!(
        unsafe { narwhal_selected_archive_diagnostics_v1(token, null_mut(), 0) },
        -(CANCELLED as i64)
    );
    let instant_bytes = valid_3dm_bytes(b"SHOULD_NOT_WRITE");
    let new_wreq = WriteRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<WriteRequestV1>() as u32,
        expected_source_revision: 1,
        flags: WRITE_CHECK_REVISION,
        reserved: 0,
        destination_path: keep_str.as_ptr(),
        destination_path_len: keep_str.len() as u64,
        archive_bytes: instant_bytes.as_ptr(),
        archive_bytes_len: instant_bytes.len() as u64,
        emitter: None,
        emitter_ctx: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_selected_archive_write_v1(token, &new_wreq) },
        CANCELLED
    );

    // Unblock worker: it sees cancellation, aborts without overwriting KEEP, and drops lease.
    {
        let (lock, cv) = &*sync;
        let mut s = lock.lock().unwrap();
        s.proceed = true;
        cv.notify_all();
    }
    let worker_rc = handle_guard.handle.take().unwrap().join().unwrap();
    assert_eq!(worker_rc, CANCELLED);
    assert_eq!(fs::read(&keep).unwrap(), b"KEEP");

    // Retry release after drain: now succeeds, and subsequent release is ABSENT.
    assert_eq!(narwhal_selected_archive_release_v1(token), OK);
    assert_eq!(narwhal_selected_archive_release_v1(token), ABSENT);
}
