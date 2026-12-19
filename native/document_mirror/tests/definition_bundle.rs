// SPDX-License-Identifier: GPL-3.0-or-later
//! #670 exact block-definition/member closure bundles: literal acceptance & lifecycle tests.
//!
//! Expected values are fixture literals and independent byte-offset record reads,
//! never the producer's own serializer/constants.

use narwhal_document_mirror::definition_bundle::{
    narwhal_definition_bundle_abi, narwhal_definition_bundle_cancel_v1,
    narwhal_definition_bundle_extract_v1, narwhal_definition_bundle_lease_acquire_v1,
    narwhal_definition_bundle_lease_release_v1, narwhal_definition_bundle_read_v1,
    narwhal_definition_bundle_release_v1, narwhal_definition_bundle_replace_v1, DefinitionInputV1,
    ExtractRequestV1, ObjectInputV1, ReplaceRequestV1, ABSENT, BUSY, CANCELLED, CLOSED, CORRUPT,
    CYCLE, INVALID, LIMIT, MISSING_MEMBER, OBJ_FLAG_INSTANCE_REF, OK, REPLACE_FLAG_ALL, STALE,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

const DEF_D: [u8; 16] = [
    0xdd, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];
const DEF_D2: [u8; 16] = [
    0xdd, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
];
const CURVE_A: [u8; 16] = [
    0xaa, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];
const MEMBER_REF_D: [u8; 16] = [
    0xbb, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];
const INST_I: [u8; 16] = [
    0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];
const INST_I2: [u8; 16] = [
    0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
];
const MISSING_M: [u8; 16] = [
    0xee, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x99,
];
const SENTINEL_TOKEN: u64 = 0xfeed_face_cafe_beef;

const IDENTITY_XFORM: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0, //
];

const TRANSLATE_10_XFORM: [f64; 16] = [
    1.0, 0.0, 0.0, 10.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0, //
];

const TRANSLATE_Y5_XFORM: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 5.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0, //
];

const TRANSLATE_123_XFORM: [f64; 16] = [
    1.0, 0.0, 0.0, 1.0, //
    0.0, 1.0, 0.0, 2.0, //
    0.0, 0.0, 1.0, 3.0, //
    0.0, 0.0, 0.0, 1.0, //
];

/// Literal NURBS curve A fixture payload: order=3, 4 literal control points,
/// plus explicit userdata tag bytes preserved opaquely.
fn curve_a_geometry_literal() -> Vec<u8> {
    let mut out = b"NRW_CURVE_A_V1".to_vec();
    for coord in [
        0.0f64, 0.0, 0.0, // CV0
        1.25, 2.5, 0.0, // CV1
        3.5, -1.75, 0.5, // CV2
        5.0, 0.0, 1.0, // CV3
    ] {
        out.extend_from_slice(&coord.to_le_bytes());
    }
    out.extend_from_slice(b"USERDATA:curve_a=exact");
    out
}

fn def_input(
    id: [u8; 16],
    index: i32,
    name: &[u8],
    member_ids_flat: &[u8],
    archive: &[u8],
) -> DefinitionInputV1 {
    DefinitionInputV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<DefinitionInputV1>() as u32,
        id,
        index,
        flags: 0,
        name: name.as_ptr(),
        name_len: name.len() as u64,
        member_ids: member_ids_flat.as_ptr(),
        member_count: (member_ids_flat.len() / 16) as u64,
        member_byte_len: member_ids_flat.len() as u64,
        archive: archive.as_ptr(),
        archive_len: archive.len() as u64,
    }
}

#[allow(clippy::too_many_arguments)]
fn obj_input(
    id: [u8; 16],
    ref_def_id: [u8; 16],
    index: i32,
    layer_index: i32,
    mode: u32,
    flags: u32,
    xform: [f64; 16],
    geometry: &[u8],
    attributes: &[u8],
) -> ObjectInputV1 {
    ObjectInputV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ObjectInputV1>() as u32,
        id,
        ref_def_id,
        index,
        layer_index,
        mode,
        flags,
        xform,
        geometry: geometry.as_ptr(),
        geometry_len: geometry.len() as u64,
        attributes: attributes.as_ptr(),
        attributes_len: attributes.len() as u64,
    }
}

fn read_all(token: u64) -> Vec<u8> {
    let required = unsafe { narwhal_definition_bundle_read_v1(token, null_mut(), 0) };
    assert!(required > 0, "expected positive length, got {required}");
    let mut buf = vec![0u8; required as usize];
    let got = unsafe { narwhal_definition_bundle_read_v1(token, buf.as_mut_ptr(), buf.len()) };
    assert_eq!(got, required);
    buf
}

#[derive(Debug, PartialEq)]
struct DecodedDef {
    id: [u8; 16],
    index: i32,
    member_ids: Vec<[u8; 16]>,
    name: Vec<u8>,
    archive: Vec<u8>,
}

#[derive(Debug, PartialEq)]
struct DecodedObj {
    kind: u32,
    flags: u32,
    id: [u8; 16],
    ref_def_id: [u8; 16],
    index: i32,
    layer_index: i32,
    mode: u32,
    xform: [f64; 16],
    geometry: Vec<u8>,
    attributes: Vec<u8>,
}

#[derive(Debug, PartialEq)]
struct DecodedBundle {
    token: u64,
    definitions: Vec<DecodedDef>,
    members: Vec<DecodedObj>,
    instances: Vec<DecodedObj>,
}

#[derive(Debug, PartialEq)]
struct DecodedReplacePlan {
    token: u64,
    flags: u32,
    removals: Vec<(u32, [u8; 16])>,
    members: Vec<DecodedObj>,
    definitions: Vec<DecodedDef>,
    instances: Vec<DecodedObj>,
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
fn i32_at(bytes: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}
fn f64_at(bytes: &[u8], at: usize) -> f64 {
    f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn decode_def(bytes: &[u8], at: &mut usize) -> DecodedDef {
    assert_eq!(u32_at(bytes, *at), 1);
    let rec_size = u32_at(bytes, *at + 4) as usize;
    assert_eq!(u32_at(bytes, *at + 8), 2);
    assert_eq!(u32_at(bytes, *at + 12), 0);
    let id: [u8; 16] = bytes[*at + 16..*at + 32].try_into().unwrap();
    let index = i32_at(bytes, *at + 32);
    assert_eq!(u32_at(bytes, *at + 36), 0);
    let member_count = u64_at(bytes, *at + 40) as usize;
    let name_len = u64_at(bytes, *at + 48) as usize;
    let archive_len = u64_at(bytes, *at + 56) as usize;
    assert_eq!(rec_size, 64 + member_count * 16 + name_len + archive_len);
    let mut p = *at + 64;
    let mut member_ids = Vec::with_capacity(member_count);
    for _ in 0..member_count {
        member_ids.push(bytes[p..p + 16].try_into().unwrap());
        p += 16;
    }
    let name = bytes[p..p + name_len].to_vec();
    p += name_len;
    let archive = bytes[p..p + archive_len].to_vec();
    p += archive_len;
    assert_eq!(p, *at + rec_size);
    *at = p;
    DecodedDef {
        id,
        index,
        member_ids,
        name,
        archive,
    }
}

fn decode_obj(bytes: &[u8], at: &mut usize, expected_kind: u32) -> DecodedObj {
    assert_eq!(u32_at(bytes, *at), 1);
    let rec_size = u32_at(bytes, *at + 4) as usize;
    let kind = u32_at(bytes, *at + 8);
    assert_eq!(kind, expected_kind);
    let flags = u32_at(bytes, *at + 12);
    let id: [u8; 16] = bytes[*at + 16..*at + 32].try_into().unwrap();
    let ref_def_id: [u8; 16] = bytes[*at + 32..*at + 48].try_into().unwrap();
    let index = i32_at(bytes, *at + 48);
    let layer_index = i32_at(bytes, *at + 52);
    let mode = u32_at(bytes, *at + 56);
    assert_eq!(u32_at(bytes, *at + 60), 0);
    let mut xform = [0.0f64; 16];
    for (i, slot) in xform.iter_mut().enumerate() {
        *slot = f64_at(bytes, *at + 64 + i * 8);
    }
    let geom_len = u64_at(bytes, *at + 192) as usize;
    let attr_len = u64_at(bytes, *at + 200) as usize;
    assert_eq!(rec_size, 208 + geom_len + attr_len);
    let mut p = *at + 208;
    let geometry = bytes[p..p + geom_len].to_vec();
    p += geom_len;
    let attributes = bytes[p..p + attr_len].to_vec();
    p += attr_len;
    assert_eq!(p, *at + rec_size);
    *at = p;
    DecodedObj {
        kind,
        flags,
        id,
        ref_def_id,
        index,
        layer_index,
        mode,
        xform,
        geometry,
        attributes,
    }
}

/// Independent decoder using literal offsets from `narwhal_definition_bundle.h`.
fn decode_bundle(bytes: &[u8]) -> DecodedBundle {
    assert_eq!(u32_at(bytes, 0), 1);
    assert_eq!(u32_at(bytes, 4), 88);
    assert_eq!(u32_at(bytes, 8), 1);
    assert_eq!(u32_at(bytes, 12), 0);
    let token = u64_at(bytes, 16);
    let def_count = u64_at(bytes, 24) as usize;
    let mem_count = u64_at(bytes, 32) as usize;
    let inst_count = u64_at(bytes, 40) as usize;
    let total_bytes = u64_at(bytes, 48) as usize;
    assert_eq!(total_bytes, bytes.len());
    let sha: [u8; 32] = Sha256::digest(&bytes[88..]).into();
    assert_eq!(&bytes[56..88], sha.as_slice());

    let mut at = 88;
    let mut definitions = Vec::with_capacity(def_count);
    for _ in 0..def_count {
        definitions.push(decode_def(bytes, &mut at));
    }
    let mut members = Vec::with_capacity(mem_count);
    for _ in 0..mem_count {
        members.push(decode_obj(bytes, &mut at, 3));
    }
    let mut instances = Vec::with_capacity(inst_count);
    for _ in 0..inst_count {
        instances.push(decode_obj(bytes, &mut at, 4));
    }
    assert_eq!(at, bytes.len());
    DecodedBundle {
        token,
        definitions,
        members,
        instances,
    }
}

fn decode_replace_plan(bytes: &[u8]) -> DecodedReplacePlan {
    assert_eq!(u32_at(bytes, 0), 1);
    assert_eq!(u32_at(bytes, 4), 96);
    assert_eq!(u32_at(bytes, 8), 10);
    let flags = u32_at(bytes, 12);
    let token = u64_at(bytes, 16);
    let remove_count = u64_at(bytes, 24) as usize;
    let mem_count = u64_at(bytes, 32) as usize;
    let def_count = u64_at(bytes, 40) as usize;
    let inst_count = u64_at(bytes, 48) as usize;
    let total_bytes = u64_at(bytes, 56) as usize;
    assert_eq!(total_bytes, bytes.len());
    let sha: [u8; 32] = Sha256::digest(&bytes[96..]).into();
    assert_eq!(&bytes[64..96], sha.as_slice());

    let mut at = 96;
    let mut removals = Vec::with_capacity(remove_count);
    for _ in 0..remove_count {
        assert_eq!(u32_at(bytes, at), 1);
        assert_eq!(u32_at(bytes, at + 4), 32);
        assert_eq!(u32_at(bytes, at + 8), 5);
        let target_kind = u32_at(bytes, at + 12);
        let id: [u8; 16] = bytes[at + 16..at + 32].try_into().unwrap();
        removals.push((target_kind, id));
        at += 32;
    }
    let mut members = Vec::with_capacity(mem_count);
    for _ in 0..mem_count {
        members.push(decode_obj(bytes, &mut at, 3));
    }
    let mut definitions = Vec::with_capacity(def_count);
    for _ in 0..def_count {
        definitions.push(decode_def(bytes, &mut at));
    }
    let mut instances = Vec::with_capacity(inst_count);
    for _ in 0..inst_count {
        instances.push(decode_obj(bytes, &mut at, 4));
    }
    assert_eq!(at, bytes.len());
    DecodedReplacePlan {
        token,
        flags,
        removals,
        members,
        definitions,
        instances,
    }
}

#[test]
fn literal_d_curve_a_and_instance_i_translate_10_roundtrip_and_replace() {
    let _g = serial();
    assert_eq!(narwhal_definition_bundle_abi(), 1);

    let geom_a = curve_a_geometry_literal();
    let attr_a = b"ATTR_A_USERDATA:key=curve_a".to_vec();
    let def_archive_d = b"IDEF_D_ARCHIVE:userdata=def_d".to_vec();
    let inst_geom_i = b"IREF_I_GEOM:userdata=inst_i".to_vec();
    let inst_attr_i = b"IREF_I_ATTR:userdata=inst_i_attr".to_vec();

    let defs = [def_input(DEF_D, 0, b"BlockD", &CURVE_A, &def_archive_d)];
    let members = [obj_input(
        CURVE_A,
        [0u8; 16],
        0,
        2,
        3, // idef_object
        0,
        IDENTITY_XFORM,
        &geom_a,
        &attr_a,
    )];
    let instances = [obj_input(
        INST_I,
        DEF_D,
        1,
        0,
        0, // normal_object
        OBJ_FLAG_INSTANCE_REF,
        TRANSLATE_10_XFORM,
        &inst_geom_i,
        &inst_attr_i,
    )];

    let req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        definitions: defs.as_ptr(),
        definition_count: defs.len() as u64,
        members: members.as_ptr(),
        member_count: members.len() as u64,
        instances: instances.as_ptr(),
        instance_count: instances.len() as u64,
        root_def_ids: null(),
        root_def_count: 0,
        root_def_byte_len: 0,
        error_out: null_mut(),
        error_capacity: 0,
        error_len: null_mut(),
        offending_id: null_mut(),
    };

    let mut token = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&req, &mut token) },
        OK
    );
    assert_ne!(token, 0);
    assert_ne!(token, SENTINEL_TOKEN);

    let bundle_bytes = read_all(token);
    let decoded = decode_bundle(&bundle_bytes);
    assert_eq!(decoded.token, token);
    assert_eq!(decoded.definitions.len(), 1);
    assert_eq!(decoded.definitions[0].id, DEF_D);
    assert_eq!(decoded.definitions[0].name, b"BlockD");
    assert_eq!(decoded.definitions[0].member_ids, vec![CURVE_A]);
    assert_eq!(decoded.definitions[0].archive, def_archive_d);

    assert_eq!(decoded.members.len(), 1);
    assert_eq!(decoded.members[0].id, CURVE_A);
    assert_eq!(decoded.members[0].mode, 3);
    assert_eq!(decoded.members[0].layer_index, 2);
    assert_eq!(decoded.members[0].geometry, geom_a);
    assert_eq!(decoded.members[0].attributes, attr_a);
    // Verify original NURBS control points inside literal geometry payload:
    let cv_start = b"NRW_CURVE_A_V1".len();
    let expected_cvs = [
        [0.0f64, 0.0, 0.0],
        [1.25, 2.5, 0.0],
        [3.5, -1.75, 0.5],
        [5.0, 0.0, 1.0],
    ];
    for (idx, pt) in expected_cvs.iter().enumerate() {
        for (axis, &coord) in pt.iter().enumerate() {
            let off = cv_start + (idx * 3 + axis) * 8;
            assert_eq!(f64_at(&decoded.members[0].geometry, off), coord);
        }
    }

    assert_eq!(decoded.instances.len(), 1);
    assert_eq!(decoded.instances[0].id, INST_I);
    assert_eq!(decoded.instances[0].ref_def_id, DEF_D);
    // Specific literal matrix[0,3] == 10.0 check (target of producer mutation).
    assert_eq!(decoded.instances[0].xform[3], 10.0);
    assert_eq!(decoded.instances[0].xform, TRANSLATE_10_XFORM);
    assert_eq!(decoded.instances[0].geometry, inst_geom_i);
    assert_eq!(decoded.instances[0].attributes, inst_attr_i);

    assert_eq!(narwhal_definition_bundle_release_v1(token), OK);

    // Replace into a private fixture table holding an unrelated object + colliding DEF_D/CURVE_A/INST_I.
    let unrelated = [0x99u8; 16];
    let existing_defs = [DEF_D];
    let existing_objs = [CURVE_A, INST_I, unrelated];
    let existing_defs_flat: Vec<u8> = existing_defs.into_iter().flatten().collect();
    let existing_objs_flat: Vec<u8> = existing_objs.into_iter().flatten().collect();
    let replace_req = ReplaceRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        bundle_token: 0,
        bundle_bytes: bundle_bytes.as_ptr(),
        bundle_len: bundle_bytes.len() as u64,
        existing_def_ids: existing_defs_flat.as_ptr(),
        existing_def_count: existing_defs.len() as u64,
        existing_def_byte_len: existing_defs_flat.len() as u64,
        existing_obj_ids: existing_objs_flat.as_ptr(),
        existing_obj_count: existing_objs.len() as u64,
        existing_obj_byte_len: existing_objs_flat.len() as u64,
        error_out: null_mut(),
        error_capacity: 0,
        error_len: null_mut(),
        offending_id: null_mut(),
    };
    let mut plan_token = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_definition_bundle_replace_v1(&replace_req, &mut plan_token) },
        OK
    );
    let plan_bytes = read_all(plan_token);
    let plan = decode_replace_plan(&plan_bytes);
    assert_eq!(plan.removals, vec![(1, CURVE_A), (1, INST_I), (2, DEF_D)]);
    assert_eq!(plan.members.len(), 1);
    assert_eq!(plan.definitions.len(), 1);
    assert_eq!(plan.instances.len(), 1);
    assert_eq!(plan.instances[0].xform[3], 10.0);
    assert_eq!(plan.instances[0].xform, TRANSLATE_10_XFORM);

    // Apply plan to a private model fixture and verify unrelated object survives while D/A/I restore.
    let mut private_defs: HashMap<[u8; 16], DecodedDef> = HashMap::new();
    let mut private_objs: HashMap<[u8; 16], DecodedObj> = HashMap::new();
    private_objs.insert(
        unrelated,
        DecodedObj {
            kind: 3,
            flags: 0,
            id: unrelated,
            ref_def_id: [0u8; 16],
            index: 99,
            layer_index: 0,
            mode: 0,
            xform: IDENTITY_XFORM,
            geometry: b"keep".to_vec(),
            attributes: b"keep".to_vec(),
        },
    );
    for (target_kind, id) in plan.removals {
        if target_kind == 1 {
            private_objs.remove(&id);
        } else {
            private_defs.remove(&id);
        }
    }
    for m in plan.members {
        private_objs.insert(m.id, m);
    }
    for d in plan.definitions {
        private_defs.insert(d.id, d);
    }
    for i in plan.instances {
        private_objs.insert(i.id, i);
    }
    assert!(private_objs.contains_key(&unrelated));
    assert_eq!(private_defs[&DEF_D].member_ids, vec![CURVE_A]);
    assert_eq!(private_objs[&CURVE_A].geometry, geom_a);
    assert_eq!(private_objs[&INST_I].ref_def_id, DEF_D);
    assert_eq!(private_objs[&INST_I].xform[3], 10.0);

    assert_eq!(narwhal_definition_bundle_release_v1(plan_token), OK);
}

#[test]
fn nested_d2_to_d_orders_dependencies_and_root_scoping_works() {
    let _g = serial();
    let geom_a = curve_a_geometry_literal();
    let defs = [
        // Deliberately supply D2 before D to verify topological dependency ordering (D before D2).
        def_input(DEF_D2, 1, b"OuterD2", &MEMBER_REF_D, b"archive-d2"),
        def_input(DEF_D, 0, b"InnerD", &CURVE_A, b"archive-d"),
    ];
    let members = [
        obj_input(
            CURVE_A,
            [0u8; 16],
            0,
            0,
            3,
            0,
            IDENTITY_XFORM,
            &geom_a,
            b"attr-a",
        ),
        obj_input(
            MEMBER_REF_D,
            DEF_D,
            1,
            0,
            3,
            OBJ_FLAG_INSTANCE_REF,
            TRANSLATE_Y5_XFORM,
            b"ref-geom",
            b"ref-attr",
        ),
    ];
    let instances = [
        obj_input(
            INST_I,
            DEF_D,
            2,
            0,
            0,
            OBJ_FLAG_INSTANCE_REF,
            TRANSLATE_10_XFORM,
            b"i1-g",
            b"i1-a",
        ),
        obj_input(
            INST_I2,
            DEF_D2,
            3,
            0,
            0,
            OBJ_FLAG_INSTANCE_REF,
            TRANSLATE_123_XFORM,
            b"i2-g",
            b"i2-a",
        ),
    ];

    // Root = DEF_D2 -> pulls in DEF_D transitively, excludes INST_I (which references DEF_D directly? wait:
    // DEF_D is in closure so both INST_I and INST_I2 reference admitted definitions;
    // when Root = DEF_D, DEF_D2 and INST_I2 are excluded!).
    let req_d2 = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        definitions: defs.as_ptr(),
        definition_count: defs.len() as u64,
        members: members.as_ptr(),
        member_count: members.len() as u64,
        instances: instances.as_ptr(),
        instance_count: instances.len() as u64,
        root_def_ids: DEF_D2.as_ptr(),
        root_def_count: 1,
        root_def_byte_len: 16,
        error_out: null_mut(),
        error_capacity: 0,
        error_len: null_mut(),
        offending_id: null_mut(),
    };
    let mut tok2 = 0u64;
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&req_d2, &mut tok2) },
        OK
    );
    let b2 = decode_bundle(&read_all(tok2));
    // Topological order: DEF_D must appear before DEF_D2.
    assert_eq!(
        b2.definitions.iter().map(|d| d.id).collect::<Vec<_>>(),
        vec![DEF_D, DEF_D2]
    );
    assert_eq!(b2.members.len(), 2);
    assert_eq!(b2.members[1].id, CURVE_A);
    assert_eq!(b2.members[0].id, MEMBER_REF_D);
    assert_eq!(b2.members[0].ref_def_id, DEF_D);
    assert_eq!(b2.members[0].xform, TRANSLATE_Y5_XFORM);

    // Root = DEF_D -> excludes DEF_D2, MEMBER_REF_D, INST_I2.
    let req_d = ExtractRequestV1 {
        root_def_ids: DEF_D.as_ptr(),
        ..req_d2
    };
    let mut tok1 = 0u64;
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&req_d, &mut tok1) },
        OK
    );
    let b1 = decode_bundle(&read_all(tok1));
    assert_eq!(
        b1.definitions.iter().map(|d| d.id).collect::<Vec<_>>(),
        vec![DEF_D]
    );
    assert_eq!(
        b1.members.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![CURVE_A]
    );
    assert_eq!(
        b1.instances.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![INST_I]
    );

    // Replace via live bundle_token with REPLACE_FLAG_ALL.
    let mut replace_tok = 0u64;
    let existing = [INST_I2];
    let rreq = ReplaceRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: REPLACE_FLAG_ALL,
        reserved: 0,
        bundle_token: tok2,
        bundle_bytes: null(),
        bundle_len: 0,
        existing_def_ids: null(),
        existing_def_count: 0,
        existing_def_byte_len: 0,
        existing_obj_ids: existing.as_ptr().cast(),
        existing_obj_count: 1,
        existing_obj_byte_len: 16,
        error_out: null_mut(),
        error_capacity: 0,
        error_len: null_mut(),
        offending_id: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_replace_v1(&rreq, &mut replace_tok) },
        OK
    );
    let plan = decode_replace_plan(&read_all(replace_tok));
    assert_eq!(plan.removals, vec![(1, INST_I2)]);
    assert_eq!(
        plan.definitions.iter().map(|d| d.id).collect::<Vec<_>>(),
        vec![DEF_D, DEF_D2]
    );

    assert_eq!(narwhal_definition_bundle_release_v1(tok2), OK);
    assert_eq!(narwhal_definition_bundle_release_v1(tok1), OK);
    assert_eq!(narwhal_definition_bundle_release_v1(replace_tok), OK);
}

#[test]
fn cycle_and_missing_member_refuse_by_id_without_token_or_replacement() {
    let _g = serial();
    let m_d_to_d2 = [
        0xcc, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x01,
    ];
    let m_d2_to_d = [
        0xcc, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x02,
    ];
    let defs = [
        def_input(DEF_D, 0, b"D", &m_d_to_d2, b"ad"),
        def_input(DEF_D2, 1, b"D2", &m_d2_to_d, b"ad2"),
    ];
    let members = [
        obj_input(
            m_d_to_d2,
            DEF_D2,
            0,
            0,
            3,
            OBJ_FLAG_INSTANCE_REF,
            IDENTITY_XFORM,
            b"g",
            b"a",
        ),
        obj_input(
            m_d2_to_d,
            DEF_D,
            1,
            0,
            3,
            OBJ_FLAG_INSTANCE_REF,
            IDENTITY_XFORM,
            b"g",
            b"a",
        ),
    ];

    let mut err_buf = vec![0u8; 256];
    let mut err_len = 0u64;
    let mut offending = [0u8; 16];
    let mut token = SENTINEL_TOKEN;

    let cycle_req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        definitions: defs.as_ptr(),
        definition_count: defs.len() as u64,
        members: members.as_ptr(),
        member_count: members.len() as u64,
        instances: null(),
        instance_count: 0,
        root_def_ids: null(),
        root_def_count: 0,
        root_def_byte_len: 0,
        error_out: err_buf.as_mut_ptr(),
        error_capacity: err_buf.len() as u64,
        error_len: &mut err_len,
        offending_id: offending.as_mut_ptr(),
    };

    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&cycle_req, &mut token) },
        CYCLE
    );
    assert_eq!(
        token, SENTINEL_TOKEN,
        "failed extract must leave token untouched"
    );
    assert_eq!(offending, DEF_D);
    let msg = std::str::from_utf8(&err_buf[..err_len as usize]).unwrap();
    assert!(
        msg.contains("dd000000-0000-0000-0000-000000000001"),
        "expected cyclic UUID in message, got {msg:?}"
    );

    // Missing member refusal by ID.
    let defs_missing = [def_input(DEF_D, 0, b"D", &MISSING_M, b"ad")];
    err_len = 0;
    offending = [0u8; 16];
    let missing_req = ExtractRequestV1 {
        definitions: defs_missing.as_ptr(),
        definition_count: 1,
        members: null(),
        member_count: 0,
        ..cycle_req
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&missing_req, &mut token) },
        MISSING_MEMBER
    );
    assert_eq!(token, SENTINEL_TOKEN);
    assert_eq!(offending, MISSING_M);
    let msg = std::str::from_utf8(&err_buf[..err_len as usize]).unwrap();
    assert!(
        msg.contains("ee000000-0000-0000-0000-000000000099"),
        "expected missing member UUID in message, got {msg:?}"
    );

    // Also prove replace_v1 refuses a tampered bundle whose cycle was injected with updated SHA-256.
    let good_defs = [def_input(DEF_D, 0, b"D", &CURVE_A, b"ad")];
    let good_members = [obj_input(
        CURVE_A,
        [0u8; 16],
        0,
        0,
        3,
        0,
        IDENTITY_XFORM,
        b"g",
        b"a",
    )];
    let good_req = ExtractRequestV1 {
        definitions: good_defs.as_ptr(),
        definition_count: 1,
        members: good_members.as_ptr(),
        member_count: 1,
        ..missing_req
    };
    let mut good_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&good_req, &mut good_tok) },
        OK
    );
    let mut tampered = read_all(good_tok);
    assert_eq!(narwhal_definition_bundle_release_v1(good_tok), OK);
    // Tamper member CURVE_A in the bundle into a self-referencing instance ref DEF_D -> DEF_D
    // and recompute the bundle payload SHA-256 so framing passes and graph admission catches the cycle!
    let def_rec_size = u32_at(&tampered, 88 + 4) as usize;
    let mem_off = 88 + def_rec_size;
    tampered[mem_off + 12..mem_off + 16].copy_from_slice(&OBJ_FLAG_INSTANCE_REF.to_le_bytes());
    tampered[mem_off + 32..mem_off + 48].copy_from_slice(&DEF_D);
    let new_sha: [u8; 32] = Sha256::digest(&tampered[88..]).into();
    tampered[56..88].copy_from_slice(&new_sha);

    err_len = 0;
    offending = [0u8; 16];
    let mut replace_tok = SENTINEL_TOKEN;
    let rreq = ReplaceRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        bundle_token: 0,
        bundle_bytes: tampered.as_ptr(),
        bundle_len: tampered.len() as u64,
        existing_def_ids: null(),
        existing_def_count: 0,
        existing_def_byte_len: 0,
        existing_obj_ids: null(),
        existing_obj_count: 0,
        existing_obj_byte_len: 0,
        error_out: err_buf.as_mut_ptr(),
        error_capacity: err_buf.len() as u64,
        error_len: &mut err_len,
        offending_id: offending.as_mut_ptr(),
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_replace_v1(&rreq, &mut replace_tok) },
        CYCLE
    );
    assert_eq!(
        replace_tok, SENTINEL_TOKEN,
        "no replacement on cycle refusal"
    );
    assert_eq!(offending, DEF_D);
}

#[test]
fn malformed_abi_capacity_output_no_write_and_aliasing_refusals() {
    let _g = serial();
    let defs = [def_input(DEF_D, 0, b"BlockD", &CURVE_A, b"arch")];
    let members = [obj_input(
        CURVE_A,
        [0u8; 16],
        0,
        0,
        3,
        0,
        IDENTITY_XFORM,
        b"geom",
        b"attr",
    )];
    let base_req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        definitions: defs.as_ptr(),
        definition_count: 1,
        members: members.as_ptr(),
        member_count: 1,
        instances: null(),
        instance_count: 0,
        root_def_ids: null(),
        root_def_count: 0,
        root_def_byte_len: 0,
        error_out: null_mut(),
        error_capacity: 0,
        error_len: null_mut(),
        offending_id: null_mut(),
    };

    // Wrong ABI version and record size.
    let mut token = SENTINEL_TOKEN;
    assert_eq!(
        unsafe {
            narwhal_definition_bundle_extract_v1(
                &ExtractRequestV1 {
                    abi_version: 2,
                    ..base_req
                },
                &mut token,
            )
        },
        INVALID
    );
    assert_eq!(token, SENTINEL_TOKEN);

    assert_eq!(
        unsafe {
            narwhal_definition_bundle_extract_v1(
                &ExtractRequestV1 {
                    record_size: 4,
                    ..base_req
                },
                &mut token,
            )
        },
        INVALID
    );
    assert_eq!(token, SENTINEL_TOKEN);

    // Invalid UTF-8 name + error_out insufficient capacity leaves canary untouched.
    let bad_utf8_defs = [def_input(DEF_D, 0, b"\xff\xfe", &CURVE_A, b"arch")];
    let mut short_err = [0xA5u8; 8];
    let mut req_len = 0u64;
    let err_req = ExtractRequestV1 {
        definitions: bad_utf8_defs.as_ptr(),
        error_out: short_err.as_mut_ptr(),
        error_capacity: short_err.len() as u64,
        error_len: &mut req_len,
        ..base_req
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&err_req, &mut token) },
        INVALID
    );
    assert!(req_len > 8);
    assert!(short_err.iter().all(|&b| b == 0xA5));

    // Non-finite transform refused.
    let nan_members = [obj_input(
        CURVE_A,
        [0u8; 16],
        0,
        0,
        3,
        0,
        [f64::NAN; 16],
        b"geom",
        b"attr",
    )];
    assert_eq!(
        unsafe {
            narwhal_definition_bundle_extract_v1(
                &ExtractRequestV1 {
                    members: nan_members.as_ptr(),
                    ..base_req
                },
                &mut token,
            )
        },
        INVALID
    );

    // Aliasing output buffer with input span refused before writes (including
    // when an earlier input would otherwise fail with an error diagnostic).
    let mut alias_buf = [0u8; 64];
    alias_buf[..16].copy_from_slice(&DEF_D);
    let alias_req = ExtractRequestV1 {
        root_def_ids: alias_buf.as_ptr(),
        root_def_count: 1,
        root_def_byte_len: 16,
        error_out: alias_buf.as_mut_ptr(),
        error_capacity: 64,
        ..base_req
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&alias_req, &mut token) },
        INVALID
    );
    assert_eq!(&alias_buf[..16], &DEF_D);
    assert!(alias_buf[16..].iter().all(|&b| b == 0));

    let earlier_invalid_alias_req = ExtractRequestV1 {
        definitions: bad_utf8_defs.as_ptr(),
        ..alias_req
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&earlier_invalid_alias_req, &mut token) },
        INVALID
    );
    assert_eq!(&alias_buf[..16], &DEF_D);
    assert!(alias_buf[16..].iter().all(|&b| b == 0));

    // Valid extract -> check read_v1 insufficient capacity leaves canary untouched!
    let mut valid_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&base_req, &mut valid_tok) },
        OK
    );
    let req_bytes = unsafe { narwhal_definition_bundle_read_v1(valid_tok, null_mut(), 0) };
    assert!(req_bytes > 88);
    let mut canary = vec![0x5Au8; (req_bytes as usize) - 1];
    let got_len =
        unsafe { narwhal_definition_bundle_read_v1(valid_tok, canary.as_mut_ptr(), canary.len()) };
    assert_eq!(got_len, req_bytes);
    assert!(canary.iter().all(|&b| b == 0x5A));
    assert_eq!(
        unsafe { narwhal_definition_bundle_read_v1(valid_tok, null_mut(), 16) },
        -(INVALID as i64)
    );

    // Corrupt SHA-256 in replace_v1 refused with CORRUPT.
    let mut bundle_bytes = read_all(valid_tok);
    bundle_bytes[88] ^= 0x01;
    let rreq = ReplaceRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        bundle_token: 0,
        bundle_bytes: bundle_bytes.as_ptr(),
        bundle_len: bundle_bytes.len() as u64,
        existing_def_ids: null(),
        existing_def_count: 0,
        existing_def_byte_len: 0,
        existing_obj_ids: null(),
        existing_obj_count: 0,
        existing_obj_byte_len: 0,
        error_out: null_mut(),
        error_capacity: 0,
        error_len: null_mut(),
        offending_id: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_replace_v1(&rreq, &mut token) },
        CORRUPT
    );
    assert_eq!(narwhal_definition_bundle_release_v1(valid_tok), OK);
}

#[test]
fn lifecycle_lease_busy_close_and_drain_cancel_and_stale() {
    let _g = serial();
    let defs = [def_input(DEF_D, 0, b"BlockD", &CURVE_A, b"arch")];
    let members = [obj_input(
        CURVE_A,
        [0u8; 16],
        0,
        0,
        3,
        0,
        IDENTITY_XFORM,
        b"geom",
        b"attr",
    )];
    let req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        definitions: defs.as_ptr(),
        definition_count: 1,
        members: members.as_ptr(),
        member_count: 1,
        instances: null(),
        instance_count: 0,
        root_def_ids: null(),
        root_def_count: 0,
        root_def_byte_len: 0,
        error_out: null_mut(),
        error_capacity: 0,
        error_len: null_mut(),
        offending_id: null_mut(),
    };

    let mut tok = 0u64;
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&req, &mut tok) },
        OK
    );

    // Acquire lease -> release returns BUSY (retains token, marks Closing).
    let mut lease = 0u64;
    assert_eq!(
        unsafe { narwhal_definition_bundle_lease_acquire_v1(tok, &mut lease) },
        OK
    );
    assert_ne!(lease, 0);
    assert_eq!(narwhal_definition_bundle_release_v1(tok), BUSY);

    // Closing rejects new lease acquisitions, reads, and token-based replacements.
    let mut lease2 = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_definition_bundle_lease_acquire_v1(tok, &mut lease2) },
        CLOSED
    );
    assert_eq!(lease2, SENTINEL_TOKEN);
    assert_eq!(
        unsafe { narwhal_definition_bundle_read_v1(tok, null_mut(), 0) },
        -(CLOSED as i64)
    );
    let mut rep_tok = SENTINEL_TOKEN;
    let rreq = ReplaceRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        bundle_token: tok,
        bundle_bytes: null(),
        bundle_len: 0,
        existing_def_ids: null(),
        existing_def_count: 0,
        existing_def_byte_len: 0,
        existing_obj_ids: null(),
        existing_obj_count: 0,
        existing_obj_byte_len: 0,
        error_out: null_mut(),
        error_capacity: 0,
        error_len: null_mut(),
        offending_id: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_replace_v1(&rreq, &mut rep_tok) },
        CLOSED
    );
    assert_eq!(rep_tok, SENTINEL_TOKEN);

    // Release lease -> retry release_v1 succeeds and drains.
    assert_eq!(narwhal_definition_bundle_lease_release_v1(lease), OK);
    assert_eq!(narwhal_definition_bundle_lease_release_v1(lease), ABSENT);
    assert_eq!(narwhal_definition_bundle_release_v1(tok), OK);
    assert_eq!(narwhal_definition_bundle_release_v1(tok), ABSENT);
    assert_eq!(narwhal_definition_bundle_release_v1(0), ABSENT);
    assert_eq!(
        unsafe { narwhal_definition_bundle_read_v1(tok, null_mut(), 0) },
        -(ABSENT as i64)
    );

    // Cancel flow + stale generation detection when slot is reused.
    let mut tok_c = 0u64;
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&req, &mut tok_c) },
        OK
    );
    // Slot was reused with higher generation -> old `tok` now reports STALE!
    assert_eq!(narwhal_definition_bundle_release_v1(tok), STALE);
    assert_eq!(
        unsafe { narwhal_definition_bundle_read_v1(tok, null_mut(), 0) },
        -(STALE as i64)
    );

    assert_eq!(narwhal_definition_bundle_cancel_v1(tok_c), OK);
    assert_eq!(narwhal_definition_bundle_cancel_v1(tok_c), OK);
    assert_eq!(
        unsafe { narwhal_definition_bundle_read_v1(tok_c, null_mut(), 0) },
        -(CANCELLED as i64)
    );
    assert_eq!(
        unsafe {
            narwhal_definition_bundle_replace_v1(
                &ReplaceRequestV1 {
                    bundle_token: tok_c,
                    ..rreq
                },
                &mut rep_tok,
            )
        },
        CANCELLED
    );
    assert_eq!(narwhal_definition_bundle_release_v1(tok_c), OK);
}

#[test]
fn mode_mismatch_and_aggregate_input_budget_refusals() {
    let _g = serial();
    let mut token = SENTINEL_TOKEN;

    // 1. Member with mode = 0 (normal_object instead of idef_object=3) refused on extract.
    let defs = [def_input(DEF_D, 0, b"D", &CURVE_A, b"ad")];
    let bad_mode_member = [obj_input(
        CURVE_A,
        [0u8; 16],
        0,
        0,
        0, // invalid for Member: must be 3 (idef_object)
        0,
        IDENTITY_XFORM,
        b"g",
        b"a",
    )];
    let mut err_buf = [0u8; 256];
    let mut err_len = 0u64;
    let mut offending = [0u8; 16];
    let req_bad_mem = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        definitions: defs.as_ptr(),
        definition_count: 1,
        members: bad_mode_member.as_ptr(),
        member_count: 1,
        instances: null(),
        instance_count: 0,
        root_def_ids: null(),
        root_def_count: 0,
        root_def_byte_len: 0,
        error_out: err_buf.as_mut_ptr(),
        error_capacity: err_buf.len() as u64,
        error_len: &mut err_len,
        offending_id: offending.as_mut_ptr(),
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&req_bad_mem, &mut token) },
        INVALID
    );
    assert_eq!(token, SENTINEL_TOKEN);
    assert_eq!(offending, CURVE_A);

    // 2. Top-level instance with mode = 3 (idef_object) refused on extract.
    let good_member = [obj_input(
        CURVE_A,
        [0u8; 16],
        0,
        0,
        3,
        0,
        IDENTITY_XFORM,
        b"g",
        b"a",
    )];
    let bad_mode_inst = [obj_input(
        INST_I,
        DEF_D,
        1,
        0,
        3, // invalid for top-level Instance: must be <= 2
        OBJ_FLAG_INSTANCE_REF,
        TRANSLATE_10_XFORM,
        b"ig",
        b"ia",
    )];
    offending = [0u8; 16];
    let req_bad_inst = ExtractRequestV1 {
        members: good_member.as_ptr(),
        instances: bad_mode_inst.as_ptr(),
        instance_count: 1,
        ..req_bad_mem
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&req_bad_inst, &mut token) },
        INVALID
    );
    assert_eq!(token, SENTINEL_TOKEN);
    assert_eq!(offending, INST_I);

    // 3. Valid extract -> tamper member mode to 0 in bundle bytes + update SHA-256 -> replace_v1 refuses INVALID.
    let mut valid_tok = 0u64;
    let valid_req = ExtractRequestV1 {
        members: good_member.as_ptr(),
        ..req_bad_mem
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&valid_req, &mut valid_tok) },
        OK
    );
    let mut tampered = read_all(valid_tok);
    assert_eq!(narwhal_definition_bundle_release_v1(valid_tok), OK);
    let def_rec_size = u32_at(&tampered, 88 + 4) as usize;
    let mem_off = 88 + def_rec_size;
    tampered[mem_off + 56..mem_off + 60].copy_from_slice(&0u32.to_le_bytes());
    let new_sha: [u8; 32] = Sha256::digest(&tampered[88..]).into();
    tampered[56..88].copy_from_slice(&new_sha);
    offending = [0u8; 16];
    let rreq = ReplaceRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        bundle_token: 0,
        bundle_bytes: tampered.as_ptr(),
        bundle_len: tampered.len() as u64,
        existing_def_ids: null(),
        existing_def_count: 0,
        existing_def_byte_len: 0,
        existing_obj_ids: null(),
        existing_obj_count: 0,
        existing_obj_byte_len: 0,
        error_out: err_buf.as_mut_ptr(),
        error_capacity: err_buf.len() as u64,
        error_len: &mut err_len,
        offending_id: offending.as_mut_ptr(),
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_replace_v1(&rreq, &mut token) },
        INVALID
    );
    assert_eq!(offending, CURVE_A);

    // 4. Nine 64 MiB archives (576 MiB > 512 MiB) hit aggregate input LIMIT before copying 576 MiB.
    let chunk_64mib = vec![0u8; 64 * 1024 * 1024];
    let mut big_defs = Vec::with_capacity(9);
    for idx in 1u8..=9u8 {
        let mut did = DEF_D;
        did[15] = idx;
        big_defs.push(def_input(did, idx as i32, b"Big", &CURVE_A, &chunk_64mib));
    }
    let big_req = ExtractRequestV1 {
        definitions: big_defs.as_ptr(),
        definition_count: big_defs.len() as u64,
        members: good_member.as_ptr(),
        member_count: 1,
        ..req_bad_mem
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&big_req, &mut token) },
        LIMIT
    );

    // 5. Oversized archive span overlapping error_out returns INVALID silently (no clobber).
    let mut alias_big = [0x3Cu8; 32];
    let mut oversized_def = def_input(DEF_D, 0, b"D", &CURVE_A, b"a");
    oversized_def.archive = alias_big.as_ptr();
    oversized_def.archive_len = (64 * 1024 * 1024) + 1;
    let alias_big_req = ExtractRequestV1 {
        definitions: &oversized_def,
        definition_count: 1,
        error_out: alias_big.as_mut_ptr(),
        error_capacity: alias_big.len() as u64,
        ..big_req
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_extract_v1(&alias_big_req, &mut token) },
        INVALID
    );
    assert!(alias_big.iter().all(|&b| b == 0x3C));

    // 6. Header-only bundle claiming maximum record counts with empty payload is rejected as CORRUPT.
    let mut hdr_only = [0u8; 88];
    hdr_only[0..4].copy_from_slice(&1u32.to_le_bytes());
    hdr_only[4..8].copy_from_slice(&88u32.to_le_bytes());
    hdr_only[8..12].copy_from_slice(&1u32.to_le_bytes());
    hdr_only[24..32].copy_from_slice(&65_536u64.to_le_bytes());
    hdr_only[32..40].copy_from_slice(&262_144u64.to_le_bytes());
    hdr_only[48..56].copy_from_slice(&88u64.to_le_bytes());
    let empty_sha: [u8; 32] = Sha256::digest([]).into();
    hdr_only[56..88].copy_from_slice(&empty_sha);
    let hdr_rreq = ReplaceRequestV1 {
        bundle_bytes: hdr_only.as_ptr(),
        bundle_len: hdr_only.len() as u64,
        ..rreq
    };
    assert_eq!(
        unsafe { narwhal_definition_bundle_replace_v1(&hdr_rreq, &mut token) },
        CORRUPT
    );
}
