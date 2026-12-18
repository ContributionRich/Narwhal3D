//! #684 3DM import resource/remap preflight: literal & FFI soundness acceptance.
//!
//! Expected values are derived from fixture literals and independent record
//! decoding at the documented C header offsets, never the producer's output.

use narwhal_application_core::fragment_import_preflight::{
    FragmentImportPreflightPrepareV1, MISSING_LAYER, narwhal_fragment_import_preflight_abi,
    narwhal_fragment_import_preflight_prepare_v1, narwhal_fragment_import_preflight_read_v1,
    narwhal_fragment_import_preflight_release_v1,
};
use narwhal_application_core::master_store::{
    ABSENT, INVALID, LIMIT, OK, narwhal_master_store_clear_v1, narwhal_master_store_put_v1,
    narwhal_master_store_stats_v1,
};
use narwhal_application_core::{narwhal_history_json, narwhal_session_json};
use serde_json::{Value, json};
use std::mem::MaybeUninit;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

const SENTINEL: u64 = 0xDEAD_BEEF_CAFE_BABEu64;
const REQ_SIZE: u32 = std::mem::size_of::<FragmentImportPreflightPrepareV1>() as u32;

const UUID_1: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const UUID_2: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
const UUID_3: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3];
const UUID_4: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4];
const UUID_5: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5];
const UUID_6: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6];
const UUID_ZERO: [u8; 16] = [0; 16];

// Independent little-endian payload builder using exact C-header offsets.
struct LayerSpec<'a> {
    index: u32,
    render_material: i32,
    linetype: i32,
    user_strings: u32,
    parent_id: [u8; 16],
    name: &'a [u8],
    full_path: &'a [u8],
}

struct MaterialSpec<'a> {
    index: u32,
    name: &'a [u8],
    bitmap: &'a [u8],
}

struct GroupSpec<'a> {
    index: u32,
    user_strings: u32,
    name: &'a [u8],
}

struct ObjectSpec<'a> {
    flags: u32,
    id: [u8; 16],
    layer: i32,
    material: i32,
    linetype: i32,
    groups: &'a [i32],
    attrs_name: &'a [u8],
    app_name: &'a [u8],
    type_name: &'a [u8],
}

struct NamedSpec<'a> {
    table_kind: u32,
    primary: &'a [u8],
    secondary: &'a [u8],
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}
fn push_i32(buf: &mut Vec<u8>, v: i32) {
    buf.extend_from_slice(&v.to_le_bytes());
}
fn push_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn build_payload(
    layers: &[LayerSpec<'_>],
    materials: &[MaterialSpec<'_>],
    groups: &[GroupSpec<'_>],
    dest_layers: &[&[u8]],
    objects: &[ObjectSpec<'_>],
    linetype_table_count: u64,
    named: &[NamedSpec<'_>],
) -> Vec<u8> {
    let mut inst_defs = 0u64;
    let mut render_content = 0u64;
    let mut named_views = 0u64;
    let mut doc_text = 0u64;
    let mut embedded = 0u64;
    for n in named {
        match n.table_kind {
            1 => inst_defs += 1,
            2 => render_content += 1,
            3 => named_views += 1,
            4 => doc_text += 1,
            5 => embedded += 1,
            _ => {}
        }
    }
    let mut out = Vec::new();
    // InputHeader (104 bytes)
    push_u32(&mut out, 1);
    push_u32(&mut out, 104);
    push_u32(&mut out, 1);
    push_u32(&mut out, 0);
    push_u64(&mut out, layers.len() as u64);
    push_u64(&mut out, materials.len() as u64);
    push_u64(&mut out, groups.len() as u64);
    push_u64(&mut out, dest_layers.len() as u64);
    push_u64(&mut out, objects.len() as u64);
    push_u64(&mut out, linetype_table_count);
    push_u64(&mut out, inst_defs);
    push_u64(&mut out, render_content);
    push_u64(&mut out, named_views);
    push_u64(&mut out, doc_text);
    push_u64(&mut out, embedded);
    assert_eq!(out.len(), 104);

    for l in layers {
        let size = 56 + l.name.len() + l.full_path.len();
        push_u32(&mut out, 1);
        push_u32(&mut out, size as u32);
        push_u32(&mut out, 2);
        push_u32(&mut out, 0);
        push_u32(&mut out, l.index);
        push_i32(&mut out, l.render_material);
        push_i32(&mut out, l.linetype);
        push_u32(&mut out, l.user_strings);
        out.extend_from_slice(&l.parent_id);
        push_u32(&mut out, l.name.len() as u32);
        push_u32(&mut out, l.full_path.len() as u32);
        out.extend_from_slice(l.name);
        out.extend_from_slice(l.full_path);
    }

    for m in materials {
        let size = 32 + m.name.len() + m.bitmap.len();
        push_u32(&mut out, 1);
        push_u32(&mut out, size as u32);
        push_u32(&mut out, 3);
        push_u32(&mut out, 0);
        push_u32(&mut out, m.index);
        push_u32(&mut out, m.name.len() as u32);
        push_u32(&mut out, m.bitmap.len() as u32);
        push_u32(&mut out, 0);
        out.extend_from_slice(m.name);
        out.extend_from_slice(m.bitmap);
    }

    for g in groups {
        let size = 32 + g.name.len();
        push_u32(&mut out, 1);
        push_u32(&mut out, size as u32);
        push_u32(&mut out, 4);
        push_u32(&mut out, 0);
        push_u32(&mut out, g.index);
        push_u32(&mut out, g.user_strings);
        push_u32(&mut out, g.name.len() as u32);
        push_u32(&mut out, 0);
        out.extend_from_slice(g.name);
    }

    for name in dest_layers {
        let size = 24 + name.len();
        push_u32(&mut out, 1);
        push_u32(&mut out, size as u32);
        push_u32(&mut out, 5);
        push_u32(&mut out, 0);
        push_u32(&mut out, name.len() as u32);
        push_u32(&mut out, 0);
        out.extend_from_slice(name);
    }

    for o in objects {
        let size =
            64 + o.groups.len() * 4 + o.attrs_name.len() + o.app_name.len() + o.type_name.len();
        push_u32(&mut out, 1);
        push_u32(&mut out, size as u32);
        push_u32(&mut out, 6);
        push_u32(&mut out, o.flags);
        out.extend_from_slice(&o.id);
        push_i32(&mut out, o.layer);
        push_i32(&mut out, o.material);
        push_i32(&mut out, o.linetype);
        push_u32(&mut out, o.groups.len() as u32);
        push_u32(&mut out, o.attrs_name.len() as u32);
        push_u32(&mut out, o.app_name.len() as u32);
        push_u32(&mut out, o.type_name.len() as u32);
        push_u32(&mut out, 0);
        for &g in o.groups {
            push_i32(&mut out, g);
        }
        out.extend_from_slice(o.attrs_name);
        out.extend_from_slice(o.app_name);
        out.extend_from_slice(o.type_name);
    }

    for n in named {
        let size = 24 + n.primary.len() + n.secondary.len();
        push_u32(&mut out, 1);
        push_u32(&mut out, size as u32);
        push_u32(&mut out, 7);
        push_u32(&mut out, n.table_kind);
        push_u32(&mut out, n.primary.len() as u32);
        push_u32(&mut out, n.secondary.len() as u32);
        out.extend_from_slice(n.primary);
        out.extend_from_slice(n.secondary);
    }

    out
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedObjectPlan {
    flags: u32,
    id: [u8; 16],
    layer_index: i32,
    material_index: i32,
    effective_linetype_source: u32,
    effective_linetype_index: i32,
    groups: Vec<i32>,
    save_name: String,
    display_name: String,
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedUsedLayer {
    flags: u32,
    index: u32,
    effective_material: i32,
    name: String,
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedUnused {
    table_kind: u32,
    index: u32,
    name: String,
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedDiag {
    reason: u32,
    source_index: u32,
    subject: String,
}

struct DecodedOutput {
    token: u64,
    skipped_blocks: u32,
    definition_members: u32,
    objects: Vec<DecodedObjectPlan>,
    used_layers: Vec<DecodedUsedLayer>,
    used_materials: Vec<(u32, String)>,
    used_groups: Vec<(u32, String)>,
    unused: Vec<DecodedUnused>,
    diagnostics: Vec<DecodedDiag>,
}

/// Independent output decoder using exact C-header byte offsets.
fn decode_output(bytes: &[u8]) -> DecodedOutput {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let i32_at = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());

    assert_eq!(u32_at(0), 1, "output header abi_version");
    assert_eq!(u32_at(4), 88, "output header record_size");
    let token = u64_at(8);
    let obj_count = u64_at(16) as usize;
    let used_layer_count = u64_at(24) as usize;
    let used_mat_count = u64_at(32) as usize;
    let used_grp_count = u64_at(40) as usize;
    let unused_layer_count = u64_at(48) as usize;
    let unused_mat_count = u64_at(56) as usize;
    let unused_grp_count = u64_at(64) as usize;
    let diag_count = u64_at(72) as usize;
    let skipped_blocks = u32_at(80);
    let definition_members = u32_at(84);

    let mut at = 88usize;
    let mut objects = Vec::with_capacity(obj_count);
    for _ in 0..obj_count {
        assert_eq!(u32_at(at), 1);
        let size = u32_at(at + 4) as usize;
        assert_eq!(u32_at(at + 8), 1, "OutObjectPlan kind");
        let flags = u32_at(at + 12);
        let id: [u8; 16] = bytes[at + 16..at + 32].try_into().unwrap();
        let layer_index = i32_at(at + 32);
        let material_index = i32_at(at + 36);
        let effective_linetype_source = u32_at(at + 40);
        let effective_linetype_index = i32_at(at + 44);
        let grp_n = u32_at(at + 48) as usize;
        let save_len = u32_at(at + 52) as usize;
        let disp_len = u32_at(at + 56) as usize;
        assert_eq!(u32_at(at + 60), 0);
        assert_eq!(size, 64 + grp_n * 4 + save_len + disp_len);
        let mut p = at + 64;
        let mut groups = Vec::with_capacity(grp_n);
        for _ in 0..grp_n {
            groups.push(i32_at(p));
            p += 4;
        }
        let save_name = String::from_utf8(bytes[p..p + save_len].to_vec()).unwrap();
        p += save_len;
        let display_name = String::from_utf8(bytes[p..p + disp_len].to_vec()).unwrap();
        p += disp_len;
        assert_eq!(p, at + size);
        objects.push(DecodedObjectPlan {
            flags,
            id,
            layer_index,
            material_index,
            effective_linetype_source,
            effective_linetype_index,
            groups,
            save_name,
            display_name,
        });
        at += size;
    }

    let mut used_layers = Vec::with_capacity(used_layer_count);
    for _ in 0..used_layer_count {
        assert_eq!(u32_at(at), 1);
        let size = u32_at(at + 4) as usize;
        assert_eq!(u32_at(at + 8), 2, "OutUsedLayer kind");
        let flags = u32_at(at + 12);
        let index = u32_at(at + 16);
        let effective_material = i32_at(at + 20);
        let name_len = u32_at(at + 24) as usize;
        assert_eq!(u32_at(at + 28), 0);
        assert_eq!(size, 32 + name_len);
        let name = String::from_utf8(bytes[at + 32..at + size].to_vec()).unwrap();
        used_layers.push(DecodedUsedLayer {
            flags,
            index,
            effective_material,
            name,
        });
        at += size;
    }

    let mut used_materials = Vec::with_capacity(used_mat_count);
    for _ in 0..used_mat_count {
        assert_eq!(u32_at(at), 1);
        let size = u32_at(at + 4) as usize;
        assert_eq!(u32_at(at + 8), 3, "OutUsedMaterial kind");
        assert_eq!(u32_at(at + 12), 0);
        let index = u32_at(at + 16);
        let name_len = u32_at(at + 20) as usize;
        assert_eq!(size, 24 + name_len);
        let name = String::from_utf8(bytes[at + 24..at + size].to_vec()).unwrap();
        used_materials.push((index, name));
        at += size;
    }

    let mut used_groups = Vec::with_capacity(used_grp_count);
    for _ in 0..used_grp_count {
        assert_eq!(u32_at(at), 1);
        let size = u32_at(at + 4) as usize;
        assert_eq!(u32_at(at + 8), 4, "OutUsedGroup kind");
        assert_eq!(u32_at(at + 12), 0);
        let index = u32_at(at + 16);
        let name_len = u32_at(at + 20) as usize;
        assert_eq!(size, 24 + name_len);
        let name = String::from_utf8(bytes[at + 24..at + size].to_vec()).unwrap();
        used_groups.push((index, name));
        at += size;
    }

    let unused_total = unused_layer_count + unused_mat_count + unused_grp_count;
    let mut unused = Vec::with_capacity(unused_total);
    for (expected_kind, count) in [
        (1u32, unused_layer_count),
        (2u32, unused_mat_count),
        (3u32, unused_grp_count),
    ] {
        for _ in 0..count {
            assert_eq!(u32_at(at), 1);
            let size = u32_at(at + 4) as usize;
            assert_eq!(u32_at(at + 8), 5, "OutUnusedResource kind");
            let table_kind = u32_at(at + 12);
            assert_eq!(
                table_kind, expected_kind,
                "unused resource bucket order/count must match header"
            );
            let index = u32_at(at + 16);
            let name_len = u32_at(at + 20) as usize;
            assert_eq!(size, 24 + name_len);
            let name = String::from_utf8(bytes[at + 24..at + size].to_vec()).unwrap();
            unused.push(DecodedUnused {
                table_kind,
                index,
                name,
            });
            at += size;
        }
    }

    let mut diagnostics = Vec::with_capacity(diag_count);
    for _ in 0..diag_count {
        assert_eq!(u32_at(at), 1);
        let size = u32_at(at + 4) as usize;
        assert_eq!(u32_at(at + 8), 6, "OutDiagnostic kind");
        let reason = u32_at(at + 12);
        let source_index = u32_at(at + 16);
        let subject_len = u32_at(at + 20) as usize;
        assert_eq!(size, 24 + subject_len);
        let subject = String::from_utf8(bytes[at + 24..at + size].to_vec()).unwrap();
        diagnostics.push(DecodedDiag {
            reason,
            source_index,
            subject,
        });
        at += size;
    }
    assert_eq!(at, bytes.len(), "output records consume exact length");

    DecodedOutput {
        token,
        skipped_blocks,
        definition_members,
        objects,
        used_layers,
        used_materials,
        used_groups,
        unused,
        diagnostics,
    }
}

fn prepare_payload(payload: &[u8]) -> u64 {
    let req = FragmentImportPreflightPrepareV1 {
        abi_version: 1,
        record_size: REQ_SIZE,
        payload: payload.as_ptr(),
        payload_len: payload.len() as u64,
        flags: 0,
    };
    let mut token = MaybeUninit::<u64>::new(SENTINEL);
    // SAFETY: req and token are valid non-overlapping locals.
    let status = unsafe { narwhal_fragment_import_preflight_prepare_v1(&req, token.as_mut_ptr()) };
    assert_eq!(status, OK);
    // SAFETY: prepare_v1 returned OK and wrote token.
    let tok = unsafe { token.assume_init() };
    assert_ne!(tok, 0);
    assert_ne!(tok, SENTINEL);
    tok
}

fn read_all(token: u64) -> Vec<u8> {
    // SAFETY: documented null/0 length query.
    let required = unsafe { narwhal_fragment_import_preflight_read_v1(token, null_mut(), 0) };
    assert!(required >= 88, "expected valid plan length, got {required}");
    let mut out = vec![0u8; required as usize];
    // SAFETY: output addresses `required` writable bytes.
    let got =
        unsafe { narwhal_fragment_import_preflight_read_v1(token, out.as_mut_ptr(), out.len()) };
    assert_eq!(got, required);
    out
}

fn release(token: u64) {
    // SAFETY: caller owns token from prepare_v1.
    assert_eq!(
        unsafe { narwhal_fragment_import_preflight_release_v1(token) },
        OK
    );
}

fn session_call(v: Value) -> Value {
    let input = serde_json::to_vec(&v).unwrap();
    let mut out = vec![0u8; 4096];
    // SAFETY: valid input/output buffers.
    let n = unsafe { narwhal_session_json(input.as_ptr(), input.len(), out.as_mut_ptr(), 4096) };
    assert!(n > 0);
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

fn history_call(v: Value) -> Value {
    let input = serde_json::to_vec(&v).unwrap();
    let mut out = vec![0u8; 4096];
    // SAFETY: valid input/output buffers.
    let n = unsafe { narwhal_history_json(input.as_ptr(), input.len(), out.as_mut_ptr(), 4096) };
    assert!(n > 0);
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

#[test]
fn literal_layer2_material3_groups1_4_unused5_blank_name_and_bylayer_linetype() {
    let _serial = serial();
    assert_eq!(narwhal_fragment_import_preflight_abi(), 1);

    let layers = [
        LayerSpec {
            index: 0,
            render_material: -1,
            linetype: -1,
            user_strings: 0,
            parent_id: UUID_ZERO,
            name: b"Layer0",
            full_path: b"Layer0",
        },
        LayerSpec {
            index: 1,
            render_material: -1,
            linetype: -1,
            user_strings: 0,
            parent_id: UUID_ZERO,
            name: b"Layer1",
            full_path: b"Layer1",
        },
        LayerSpec {
            index: 2,
            render_material: -1,
            linetype: -1,
            user_strings: 0,
            parent_id: UUID_ZERO,
            name: b"Layer2",
            full_path: b"Layer2",
        },
        LayerSpec {
            index: 3,
            render_material: -1,
            linetype: -1,
            user_strings: 0,
            parent_id: UUID_ZERO,
            name: b"Layer3",
            full_path: b"Layer3",
        },
        LayerSpec {
            index: 4,
            render_material: -1,
            linetype: -1,
            user_strings: 0,
            parent_id: UUID_ZERO,
            name: b"Layer4",
            full_path: b"Layer4",
        },
        LayerSpec {
            index: 5,
            render_material: -1,
            linetype: -1,
            user_strings: 0,
            parent_id: UUID_ZERO,
            name: b"unused5_layer",
            full_path: b"unused5_layer",
        },
    ];
    let materials = [
        MaterialSpec {
            index: 0,
            name: b"Mat0",
            bitmap: b"",
        },
        MaterialSpec {
            index: 1,
            name: b"Mat1",
            bitmap: b"",
        },
        MaterialSpec {
            index: 2,
            name: b"Mat2",
            bitmap: b"",
        },
        MaterialSpec {
            index: 3,
            name: b"Mat3",
            bitmap: b"",
        },
        MaterialSpec {
            index: 4,
            name: b"Mat4",
            bitmap: b"",
        },
        MaterialSpec {
            index: 5,
            name: b"unused5_mat",
            bitmap: b"",
        },
    ];
    let groups = [
        GroupSpec {
            index: 0,
            user_strings: 0,
            name: b"Grp0",
        },
        GroupSpec {
            index: 1,
            user_strings: 0,
            name: b"Grp1",
        },
        GroupSpec {
            index: 2,
            user_strings: 0,
            name: b"Grp2",
        },
        GroupSpec {
            index: 3,
            user_strings: 0,
            name: b"Grp3",
        },
        GroupSpec {
            index: 4,
            user_strings: 0,
            name: b"Grp4",
        },
        GroupSpec {
            index: 5,
            user_strings: 0,
            name: b"unused5_grp",
        },
    ];
    let objects = [
        // Object A: layer 2, material 3 (MaterialFromObject), groups [1, 4],
        // original blank name "" (attrs_name == ""), unsupported object linetype (LinetypeFromObject + idx 0)
        ObjectSpec {
            flags: (1 << 2) | (1 << 3),
            id: UUID_1,
            layer: 2,
            material: 3,
            linetype: 0,
            groups: &[1, 4],
            attrs_name: b"",
            app_name: b"",
            type_name: b"Brep",
        },
        // Object B: non-empty attrs_name overridden by blank app_name "" -> stays blank in save-name map!
        ObjectSpec {
            flags: (1 << 4),
            id: UUID_2,
            layer: 2,
            material: -1,
            linetype: -1,
            groups: &[],
            attrs_name: b"Generated (2)",
            app_name: b"",
            type_name: b"Curve",
        },
    ];

    let payload = build_payload(&layers, &materials, &groups, &[], &objects, 0, &[]);
    let token = prepare_payload(&payload);
    let bytes = read_all(token);
    let decoded = decode_output(&bytes);

    assert_eq!(decoded.token, token);
    assert_eq!(decoded.skipped_blocks, 0);
    assert_eq!(decoded.definition_members, 0);

    // Literal used sets: {2}, {3}, {1, 4}
    let used_layer_ids: Vec<u32> = decoded.used_layers.iter().map(|l| l.index).collect();
    assert_eq!(used_layer_ids, vec![2]);
    let used_mat_ids: Vec<u32> = decoded.used_materials.iter().map(|(i, _)| *i).collect();
    assert_eq!(used_mat_ids, vec![3]);
    let used_grp_ids: Vec<u32> = decoded.used_groups.iter().map(|(i, _)| *i).collect();
    assert_eq!(
        used_grp_ids,
        vec![1, 4],
        "used_groups must include exact [1, 4]"
    );

    // Object A memberships & explicit ByLayer & blank save name
    assert_eq!(decoded.objects.len(), 2);
    let obj_a = &decoded.objects[0];
    assert_eq!(obj_a.id, UUID_1);
    assert_eq!(obj_a.layer_index, 2);
    assert_eq!(obj_a.material_index, 3);
    assert_eq!(
        obj_a.groups,
        vec![1, 4],
        "object A group remap must keep [1, 4]"
    );
    assert_eq!(obj_a.save_name, "", "original blank name stays blank");
    assert_eq!(obj_a.display_name, "Brep");
    assert_eq!(
        obj_a.effective_linetype_source, 0,
        "explicit ByLayer source"
    );
    assert_eq!(obj_a.effective_linetype_index, -1, "explicit ByLayer index");
    assert_ne!(
        obj_a.flags & (1 << 1),
        0,
        "LinetypeForcedByLayer flag must be set"
    );

    // Object B blank app_name overrides attrs_name in save-name map
    let obj_b = &decoded.objects[1];
    assert_eq!(obj_b.id, UUID_2);
    assert_eq!(obj_b.save_name, "", "app_names blank stays blank");
    assert_eq!(obj_b.display_name, "Generated (2)");
    assert_eq!(obj_b.flags & (1 << 1), 0);

    // Unused 5 named in every unused table
    assert!(
        decoded
            .unused
            .iter()
            .any(|u| u.table_kind == 1 && u.index == 5 && u.name == "unused5_layer")
    );
    assert!(
        decoded
            .unused
            .iter()
            .any(|u| u.table_kind == 2 && u.index == 5 && u.name == "unused5_mat")
    );
    assert!(
        decoded
            .unused
            .iter()
            .any(|u| u.table_kind == 3 && u.index == 5 && u.name == "unused5_grp")
    );

    // Diagnostics: ObjectLinetypeForcedByLayer (reason=1) + unused5 named (reasons 6,7,8)
    assert!(
        decoded
            .diagnostics
            .iter()
            .any(|d| d.reason == 1 && d.source_index == 0),
        "unsupported object linetype must emit typed ByLayer diagnostic"
    );
    assert!(
        decoded
            .diagnostics
            .iter()
            .any(|d| d.reason == 6 && d.source_index == 5 && d.subject == "unused5_layer")
    );
    assert!(
        decoded
            .diagnostics
            .iter()
            .any(|d| d.reason == 7 && d.source_index == 5 && d.subject == "unused5_mat")
    );
    assert!(
        decoded
            .diagnostics
            .iter()
            .any(|d| d.reason == 8 && d.source_index == 5 && d.subject == "unused5_grp")
    );

    release(token);
}

#[test]
fn full_resource_graph_matches_3dm_import_policy() {
    let _serial = serial();

    // Mirrors spike/test_import_3dm_resources.py resource graph:
    // Layers: 0="Parts" (exists in dest case-insensitively as "parts", render_mat=0),
    //         1="Empty" (unused), 2="Holes" (sublayer of Parts, full="Parts::Holes", linetype=0, user_string=1)
    // Materials: 0="Unused Paint", 1="Red Steel", 2="Photo" (bitmap="photo.png")
    // Groups: 0="Lonely" (unused), 1="Assembly" (user_string=1)
    // Objects: mat ball (layer 0, mat 1, grp 1), mat ball (layer 0, linetype 0, grp 1),
    //          unnamed line (layer 2), picture (layer 0, mat 2, carried picture),
    //          block instance (skipped), def member (skipped)
    let layers = [
        LayerSpec {
            index: 0,
            render_material: 0,
            linetype: -1,
            user_strings: 0,
            parent_id: UUID_ZERO,
            name: b"Parts",
            full_path: b"Parts",
        },
        LayerSpec {
            index: 1,
            render_material: -1,
            linetype: -1,
            user_strings: 0,
            parent_id: UUID_ZERO,
            name: b"Empty",
            full_path: b"Empty",
        },
        LayerSpec {
            index: 2,
            render_material: -1,
            linetype: 0,
            user_strings: 1,
            parent_id: UUID_1,
            name: b"Holes",
            full_path: b"Parts::Holes",
        },
    ];
    let materials = [
        MaterialSpec {
            index: 0,
            name: b"Unused Paint",
            bitmap: b"",
        },
        MaterialSpec {
            index: 1,
            name: b"Red Steel",
            bitmap: b"",
        },
        MaterialSpec {
            index: 2,
            name: b"Photo",
            bitmap: br"C:\tmp\photo.png",
        },
    ];
    let groups = [
        GroupSpec {
            index: 0,
            user_strings: 0,
            name: b"Lonely",
        },
        GroupSpec {
            index: 1,
            user_strings: 1,
            name: b"Assembly",
        },
    ];
    let objects = [
        ObjectSpec {
            flags: 1 << 2,
            id: UUID_1,
            layer: 0,
            material: 1,
            linetype: -1,
            groups: &[1],
            attrs_name: b"mat ball",
            app_name: b"",
            type_name: b"Curve",
        },
        ObjectSpec {
            flags: 1 << 3,
            id: UUID_2,
            layer: 0,
            material: -1,
            linetype: 0,
            groups: &[1],
            attrs_name: b"mat ball",
            app_name: b"",
            type_name: b"Curve",
        },
        ObjectSpec {
            flags: 0,
            id: UUID_3,
            layer: 2,
            material: -1,
            linetype: -1,
            groups: &[],
            attrs_name: b"",
            app_name: b"",
            type_name: b"Line",
        },
        ObjectSpec {
            flags: (1 << 2) | (1 << 5),
            id: UUID_4,
            layer: 0,
            material: 2,
            linetype: -1,
            groups: &[],
            attrs_name: b"",
            app_name: b"",
            type_name: b"Brep",
        },
        // InstanceReference on unused layer 1 & unused group 0 -> skipped, does NOT mark them used!
        ObjectSpec {
            flags: 1 << 0,
            id: UUID_5,
            layer: 1,
            material: 0,
            linetype: -1,
            groups: &[0],
            attrs_name: b"bolt",
            app_name: b"",
            type_name: b"InstanceReference",
        },
        // InstanceDefinitionObject on unused layer 1 -> skipped
        ObjectSpec {
            flags: 1 << 1,
            id: UUID_6,
            layer: 1,
            material: 0,
            linetype: -1,
            groups: &[0],
            attrs_name: b"",
            app_name: b"",
            type_name: b"Curve",
        },
    ];
    let named = [
        NamedSpec {
            table_kind: 1,
            primary: b"Bolt block",
            secondary: b"",
        },
        NamedSpec {
            table_kind: 2,
            primary: b"Sun",
            secondary: b"Environment",
        },
        NamedSpec {
            table_kind: 3,
            primary: b"Iso",
            secondary: b"",
        },
        NamedSpec {
            table_kind: 4,
            primary: b"source-key",
            secondary: b"",
        },
        NamedSpec {
            table_kind: 5,
            primary: b"/tmp/photo.png",
            secondary: b"",
        },
        NamedSpec {
            table_kind: 5,
            primary: b"/tmp/unused.png",
            secondary: b"",
        },
    ];

    let payload = build_payload(
        &layers,
        &materials,
        &groups,
        &[b"parts"],
        &objects,
        1,
        &named,
    );
    let token = prepare_payload(&payload);
    let d = decode_output(&read_all(token));

    assert_eq!(d.objects.len(), 4);
    assert_eq!(d.skipped_blocks, 1);
    assert_eq!(d.definition_members, 1);

    // Layer 0 exists in dest ("parts" == "Parts"), so effective_material is -1 and Material 0 stays unused!
    assert_eq!(
        d.used_layers,
        vec![
            DecodedUsedLayer {
                flags: 1,
                index: 0,
                effective_material: -1,
                name: "Parts".into()
            },
            DecodedUsedLayer {
                flags: 0,
                index: 2,
                effective_material: -1,
                name: "Holes".into()
            },
        ]
    );
    assert_eq!(
        d.used_materials,
        vec![(1, "Red Steel".into()), (2, "Photo".into())]
    );
    assert_eq!(d.used_groups, vec![(1, "Assembly".into())]);
    assert_eq!(
        d.unused,
        vec![
            DecodedUnused {
                table_kind: 1,
                index: 1,
                name: "Empty".into()
            },
            DecodedUnused {
                table_kind: 2,
                index: 0,
                name: "Unused Paint".into()
            },
            DecodedUnused {
                table_kind: 3,
                index: 0,
                name: "Lonely".into()
            },
        ]
    );

    // Verify expected typed diagnostics (reasons 1..15)
    let has = |r: u32, s: &str| {
        d.diagnostics
            .iter()
            .any(|diag| diag.reason == r && diag.subject == s)
    };
    assert!(has(1, "mat ball"));
    assert!(has(2, "Parts::Holes"));
    assert!(has(3, "Holes"));
    assert!(has(4, "Holes"));
    assert!(has(5, "Assembly"));
    assert!(has(6, "Empty"));
    assert!(has(7, "Unused Paint"));
    assert!(has(8, "Lonely"));
    assert!(has(9, "Bolt block"));
    assert!(has(10, "bolt"));
    assert!(d.diagnostics.iter().any(|diag| diag.reason == 11));
    assert!(has(12, "unused.png"));
    assert!(!has(12, "photo.png"));
    assert!(has(13, "Environment Sun"));
    assert!(has(14, "Iso"));
    assert!(has(15, "source-key"));

    release(token);
}

#[test]
fn missing_layer2_refuses_before_mutation_and_preflight_changes_no_revision_or_undo() {
    let _serial = serial();
    assert_eq!(narwhal_master_store_clear_v1(), OK);

    // Seed session, history, and master store state so any mutation would be visible.
    let s_create = session_call(json!({"op":"create","rows":[["k","v"]]}));
    assert_eq!(s_create["status"], "ok");
    let session = s_create["session"].as_u64().unwrap();
    let h_create = history_call(json!({"op":"create","limit":4}));
    assert_eq!(h_create["status"], "ok");
    let history = h_create["result"]["history"].as_u64().unwrap();

    let (mut generation, mut sha) = (0u64, [0u8; 32]);
    // SAFETY: live locals.
    assert_eq!(
        unsafe {
            narwhal_master_store_put_v1(
                b"m0".as_ptr(),
                2,
                b"abc".as_ptr(),
                3,
                b"TopoDS_Shape".as_ptr(),
                12,
                &mut generation,
                sha.as_mut_ptr(),
            )
        },
        OK
    );

    let baseline_stats = || {
        let (mut e, mut s, mut b) = (0u64, 0u64, 0u64);
        // SAFETY: live locals.
        assert_eq!(
            unsafe { narwhal_master_store_stats_v1(&mut e, &mut s, &mut b) },
            OK
        );
        (e, s, b)
    };
    let baseline = (
        session_call(json!({"op":"info","session":session})),
        history_call(json!({"op":"info","history":history})),
        baseline_stats(),
    );

    // Two layers (0, 1); object references missing layer 2 -> must refuse MISSING_LAYER (15)
    let layers = [
        LayerSpec {
            index: 0,
            render_material: -1,
            linetype: -1,
            user_strings: 0,
            parent_id: UUID_ZERO,
            name: b"Default",
            full_path: b"Default",
        },
        LayerSpec {
            index: 1,
            render_material: -1,
            linetype: -1,
            user_strings: 0,
            parent_id: UUID_ZERO,
            name: b"L1",
            full_path: b"L1",
        },
    ];
    let bad_objects = [ObjectSpec {
        flags: 0,
        id: UUID_1,
        layer: 2,
        material: -1,
        linetype: -1,
        groups: &[],
        attrs_name: b"orphan",
        app_name: b"",
        type_name: b"Curve",
    }];
    let bad_payload = build_payload(&layers, &[], &[], &[], &bad_objects, 0, &[]);
    let req = FragmentImportPreflightPrepareV1 {
        abi_version: 1,
        record_size: REQ_SIZE,
        payload: bad_payload.as_ptr(),
        payload_len: bad_payload.len() as u64,
        flags: 0,
    };
    let mut token = MaybeUninit::<u64>::new(SENTINEL);
    // SAFETY: valid locals.
    let status = unsafe { narwhal_fragment_import_preflight_prepare_v1(&req, token.as_mut_ptr()) };
    assert_eq!(status, MISSING_LAYER);
    // SAFETY: token still initialized with sentinel.
    assert_eq!(unsafe { token.assume_init() }, SENTINEL);

    // Negative layer index also refuses MISSING_LAYER.
    let neg_objects = [ObjectSpec {
        flags: 0,
        id: UUID_1,
        layer: -1,
        material: -1,
        linetype: -1,
        groups: &[],
        attrs_name: b"neg",
        app_name: b"",
        type_name: b"Curve",
    }];
    let neg_payload = build_payload(&layers, &[], &[], &[], &neg_objects, 0, &[]);
    let neg_req = FragmentImportPreflightPrepareV1 {
        abi_version: 1,
        record_size: REQ_SIZE,
        payload: neg_payload.as_ptr(),
        payload_len: neg_payload.len() as u64,
        flags: 0,
    };
    // SAFETY: valid locals.
    assert_eq!(
        unsafe { narwhal_fragment_import_preflight_prepare_v1(&neg_req, token.as_mut_ptr()) },
        MISSING_LAYER
    );
    // SAFETY: token untouched.
    assert_eq!(unsafe { token.assume_init() }, SENTINEL);

    assert_eq!(
        (
            session_call(json!({"op":"info","session":session})),
            history_call(json!({"op":"info","history":history})),
            baseline_stats(),
        ),
        baseline,
        "refused preflight must not mutate revision or Undo"
    );

    // Valid preflight prepare/read/release also leaves revision & Undo untouched.
    let ok_objects = [ObjectSpec {
        flags: 0,
        id: UUID_1,
        layer: 1,
        material: -1,
        linetype: -1,
        groups: &[],
        attrs_name: b"ok",
        app_name: b"",
        type_name: b"Curve",
    }];
    let ok_payload = build_payload(&layers, &[], &[], &[], &ok_objects, 0, &[]);
    let ok_token = prepare_payload(&ok_payload);
    let _ = read_all(ok_token);
    release(ok_token);

    assert_eq!(
        (
            session_call(json!({"op":"info","session":session})),
            history_call(json!({"op":"info","history":history})),
            baseline_stats(),
        ),
        baseline,
        "successful preflight must not mutate revision or Undo"
    );

    session_call(json!({"op":"close","session":session}));
    history_call(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[test]
fn maybe_uninit_capacity_and_ok_ffi_and_no_write_on_short_buffer() {
    let _serial = serial();
    let layers = [LayerSpec {
        index: 0,
        render_material: -1,
        linetype: -1,
        user_strings: 0,
        parent_id: UUID_ZERO,
        name: b"Default",
        full_path: b"Default",
    }];
    let objects = [ObjectSpec {
        flags: 0,
        id: UUID_1,
        layer: 0,
        material: -1,
        linetype: -1,
        groups: &[],
        attrs_name: b"obj",
        app_name: b"",
        type_name: b"Curve",
    }];
    let payload = build_payload(&layers, &[], &[], &[], &objects, 0, &[]);

    // Prepare into uninitialized MaybeUninit<u64>.
    let req = FragmentImportPreflightPrepareV1 {
        abi_version: 1,
        record_size: REQ_SIZE,
        payload: payload.as_ptr(),
        payload_len: payload.len() as u64,
        flags: 0,
    };
    let mut token = MaybeUninit::<u64>::uninit();
    // SAFETY: req and uninit token are valid, aligned, non-overlapping.
    assert_eq!(
        unsafe { narwhal_fragment_import_preflight_prepare_v1(&req, token.as_mut_ptr()) },
        OK
    );
    // SAFETY: OK guarantees token was initialized via ptr::write.
    let token = unsafe { token.assume_init() };

    // Length query (null, 0).
    // SAFETY: documented length query.
    let required = unsafe { narwhal_fragment_import_preflight_read_v1(token, null_mut(), 0) };
    assert!(required > 88);
    let required_usize = required as usize;

    // CAPACITY probe: short MaybeUninit buffer stays byte-for-byte sentinel 0xA5.
    let mut short_buf = vec![MaybeUninit::<u8>::new(0xA5); required_usize - 1];
    // SAFETY: short_buf addresses required_usize - 1 writable bytes.
    let got_short = unsafe {
        narwhal_fragment_import_preflight_read_v1(
            token,
            short_buf.as_mut_ptr().cast::<u8>(),
            short_buf.len(),
        )
    };
    assert_eq!(got_short, required);
    for slot in &short_buf {
        // SAFETY: each slot was initialized with 0xA5 and read_v1 must not write on CAPACITY.
        assert_eq!(unsafe { slot.assume_init() }, 0xA5);
    }

    // OK probe: exact-capacity MaybeUninit buffer receives all bytes.
    let mut exact_buf = vec![MaybeUninit::<u8>::uninit(); required_usize];
    // SAFETY: exact_buf addresses required_usize writable bytes.
    let got_ok = unsafe {
        narwhal_fragment_import_preflight_read_v1(
            token,
            exact_buf.as_mut_ptr().cast::<u8>(),
            exact_buf.len(),
        )
    };
    assert_eq!(got_ok, required);
    // SAFETY: exact_buf was completely filled by copy_nonoverlapping.
    let initialized: Vec<u8> = exact_buf
        .into_iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let decoded = decode_output(&initialized);
    assert_eq!(decoded.token, token);
    assert_eq!(decoded.objects.len(), 1);
    assert_eq!(decoded.objects[0].save_name, "obj");

    // Null output with nonzero capacity & wrapping output span refused;
    // valid buffer larger than result succeeds.
    let mut larger_buf = vec![0x5Au8; required_usize + 64];
    // SAFETY: larger_buf addresses required_usize + 64 writable bytes.
    let got_larger = unsafe {
        narwhal_fragment_import_preflight_read_v1(token, larger_buf.as_mut_ptr(), larger_buf.len())
    };
    assert_eq!(got_larger, required);
    assert_eq!(&larger_buf[..required_usize], &initialized[..]);
    assert!(larger_buf[required_usize..].iter().all(|&b| b == 0x5A));
    // SAFETY: documented refusal probes.
    unsafe {
        assert_eq!(
            narwhal_fragment_import_preflight_read_v1(token, null_mut(), 8),
            -(INVALID as i64)
        );
        assert_eq!(
            narwhal_fragment_import_preflight_read_v1(token, usize::MAX as *mut u8, 8),
            -(INVALID as i64)
        );
    }

    release(token);
}

#[repr(align(8))]
struct Aligned64([u8; 64]);

#[test]
fn malformed_abi_version_alignment_overlap_utf8_uuid_and_release_controls() {
    let _serial = serial();
    let layers = [LayerSpec {
        index: 0,
        render_material: -1,
        linetype: -1,
        user_strings: 0,
        parent_id: UUID_ZERO,
        name: b"Default",
        full_path: b"Default",
    }];
    let valid_payload = build_payload(&layers, &[], &[], &[], &[], 0, &[]);

    // Null request / null token.
    let mut token = SENTINEL;
    let valid_req = FragmentImportPreflightPrepareV1 {
        abi_version: 1,
        record_size: REQ_SIZE,
        payload: valid_payload.as_ptr(),
        payload_len: valid_payload.len() as u64,
        flags: 0,
    };
    // SAFETY: documented null pointer probes.
    unsafe {
        assert_eq!(
            narwhal_fragment_import_preflight_prepare_v1(null(), &mut token),
            INVALID
        );
        assert_eq!(token, SENTINEL);
        assert_eq!(
            narwhal_fragment_import_preflight_prepare_v1(&valid_req, null_mut()),
            INVALID
        );
    }

    // Misaligned request and misaligned token.
    let mut req_storage = Aligned64([0u8; 64]);
    // SAFETY: storage holds request at byte offset 1.
    unsafe {
        std::ptr::write_unaligned(
            req_storage
                .0
                .as_mut_ptr()
                .add(1)
                .cast::<FragmentImportPreflightPrepareV1>(),
            valid_req,
        );
        let status = narwhal_fragment_import_preflight_prepare_v1(
            req_storage
                .0
                .as_ptr()
                .add(1)
                .cast::<FragmentImportPreflightPrepareV1>(),
            &mut token,
        );
        assert_eq!(status, INVALID);
        assert_eq!(token, SENTINEL);
    }

    let mut tok_storage = Aligned64([0u8; 64]);
    // SAFETY: sentinel bytes at byte offset 1.
    unsafe {
        std::ptr::copy_nonoverlapping(
            SENTINEL.to_ne_bytes().as_ptr(),
            tok_storage.0.as_mut_ptr().add(1),
            8,
        );
        let status = narwhal_fragment_import_preflight_prepare_v1(
            &FragmentImportPreflightPrepareV1 {
                abi_version: 1,
                record_size: REQ_SIZE,
                payload: valid_payload.as_ptr(),
                payload_len: valid_payload.len() as u64,
                flags: 0,
            },
            tok_storage.0.as_mut_ptr().add(1).cast::<u64>(),
        );
        assert_eq!(status, INVALID);
        assert_eq!(
            std::ptr::read_unaligned(tok_storage.0.as_ptr().add(1).cast::<u64>()),
            SENTINEL
        );
    }

    // Token aliasing request struct or payload buffer -> INVALID before any write.
    let mut aliased_req = FragmentImportPreflightPrepareV1 {
        abi_version: 1,
        record_size: REQ_SIZE,
        payload: valid_payload.as_ptr(),
        payload_len: valid_payload.len() as u64,
        flags: 0,
    };
    let req_alias_tok = (&mut aliased_req as *mut FragmentImportPreflightPrepareV1).cast::<u64>();
    // SAFETY: aligned, intentionally aliased for refusal test.
    assert_eq!(
        unsafe { narwhal_fragment_import_preflight_prepare_v1(&aliased_req, req_alias_tok) },
        INVALID
    );
    assert_eq!(aliased_req.abi_version, 1);

    let mut aliased_payload = [0u64; 32];
    assert!(valid_payload.len() <= 32 * 8);
    // SAFETY: aliased_payload holds 256 writable bytes; valid_payload fits.
    unsafe {
        std::ptr::copy_nonoverlapping(
            valid_payload.as_ptr(),
            aliased_payload.as_mut_ptr().cast::<u8>(),
            valid_payload.len(),
        );
    }
    let p_req = FragmentImportPreflightPrepareV1 {
        abi_version: 1,
        record_size: REQ_SIZE,
        payload: aliased_payload.as_ptr().cast::<u8>(),
        payload_len: valid_payload.len() as u64,
        flags: 0,
    };
    // SAFETY: aligned, intentionally aliased with payload span.
    assert_eq!(
        unsafe {
            narwhal_fragment_import_preflight_prepare_v1(&p_req, aliased_payload.as_mut_ptr())
        },
        INVALID
    );

    // Wrong ABI version / record_size / flags / wrapping payload span.
    for bad_req in [
        FragmentImportPreflightPrepareV1 {
            abi_version: 2,
            record_size: REQ_SIZE,
            payload: valid_payload.as_ptr(),
            payload_len: valid_payload.len() as u64,
            flags: 0,
        },
        FragmentImportPreflightPrepareV1 {
            abi_version: 1,
            record_size: REQ_SIZE - 1,
            payload: valid_payload.as_ptr(),
            payload_len: valid_payload.len() as u64,
            flags: 0,
        },
        FragmentImportPreflightPrepareV1 {
            abi_version: 1,
            record_size: REQ_SIZE,
            payload: valid_payload.as_ptr(),
            payload_len: valid_payload.len() as u64,
            flags: 1,
        },
        FragmentImportPreflightPrepareV1 {
            abi_version: 1,
            record_size: REQ_SIZE,
            payload: null(),
            payload_len: 16,
            flags: 0,
        },
        FragmentImportPreflightPrepareV1 {
            abi_version: 1,
            record_size: REQ_SIZE,
            payload: usize::MAX as *const u8,
            payload_len: 16,
            flags: 0,
        },
    ] {
        let mut t = SENTINEL;
        // SAFETY: documented refusal probes.
        assert_eq!(
            unsafe { narwhal_fragment_import_preflight_prepare_v1(&bad_req, &mut t) },
            INVALID
        );
        assert_eq!(t, SENTINEL);
    }

    // Payload-level invalid cases: bad UTF-8, nil UUID, duplicate UUID, truncated, trailing bytes.
    let bad_utf8_layer = [LayerSpec {
        index: 0,
        render_material: -1,
        linetype: -1,
        user_strings: 0,
        parent_id: UUID_ZERO,
        name: &[0xFF, 0xFE],
        full_path: b"x",
    }];
    let nil_uuid_obj = [ObjectSpec {
        flags: 0,
        id: UUID_ZERO,
        layer: 0,
        material: -1,
        linetype: -1,
        groups: &[],
        attrs_name: b"nil",
        app_name: b"",
        type_name: b"Curve",
    }];
    let dup_uuid_obj = [
        ObjectSpec {
            flags: 0,
            id: UUID_1,
            layer: 0,
            material: -1,
            linetype: -1,
            groups: &[],
            attrs_name: b"a",
            app_name: b"",
            type_name: b"Curve",
        },
        ObjectSpec {
            flags: 0,
            id: UUID_1,
            layer: 0,
            material: -1,
            linetype: -1,
            groups: &[],
            attrs_name: b"b",
            app_name: b"",
            type_name: b"Curve",
        },
    ];
    let mut with_trailing = valid_payload.clone();
    with_trailing.push(0);
    let truncated = valid_payload[..valid_payload.len() - 1].to_vec();

    for bad_payload in [
        Vec::new(),
        build_payload(&bad_utf8_layer, &[], &[], &[], &[], 0, &[]),
        build_payload(&layers, &[], &[], &[], &nil_uuid_obj, 0, &[]),
        build_payload(&layers, &[], &[], &[], &dup_uuid_obj, 0, &[]),
        with_trailing,
        truncated,
    ] {
        let req = FragmentImportPreflightPrepareV1 {
            abi_version: 1,
            record_size: REQ_SIZE,
            payload: bad_payload.as_ptr(),
            payload_len: bad_payload.len() as u64,
            flags: 0,
        };
        let mut t = SENTINEL;
        // SAFETY: valid locals.
        assert_eq!(
            unsafe { narwhal_fragment_import_preflight_prepare_v1(&req, &mut t) },
            INVALID
        );
        assert_eq!(t, SENTINEL);
    }

    // Release / stale controls & multiple independent tokens.
    let t1 = prepare_payload(&valid_payload);
    let t2 = prepare_payload(&valid_payload);
    assert_ne!(t1, t2);
    release(t1);
    // SAFETY: stale/absent token probes.
    unsafe {
        assert_eq!(narwhal_fragment_import_preflight_release_v1(t1), ABSENT);
        assert_eq!(
            narwhal_fragment_import_preflight_read_v1(t1, null_mut(), 0),
            -(ABSENT as i64)
        );
        assert_eq!(narwhal_fragment_import_preflight_release_v1(0), ABSENT);
        assert_eq!(
            narwhal_fragment_import_preflight_read_v1(0, null_mut(), 0),
            -(ABSENT as i64)
        );
        assert_eq!(
            narwhal_fragment_import_preflight_read_v1(u64::MAX, null_mut(), 0),
            -(ABSENT as i64)
        );
    }
    let _ = read_all(t2);
    release(t2);
}

#[test]
fn unicode_casefold_matches_sigma_variants_and_diagnostic_budget_enforced_before_alloc() {
    let _serial = serial();

    // Source layer "Σ" matches destination layer "ς" under full Unicode casefold,
    // so render material 0 is NOT carried and stays in unused_materials.
    let layers = [LayerSpec {
        index: 0,
        render_material: 0,
        linetype: -1,
        user_strings: 0,
        parent_id: UUID_ZERO,
        name: "Σ".as_bytes(),
        full_path: "Σ".as_bytes(),
    }];
    let materials = [MaterialSpec {
        index: 0,
        name: b"SigmaMat",
        bitmap: b"",
    }];
    let objects = [ObjectSpec {
        flags: 0,
        id: UUID_1,
        layer: 0,
        material: -1,
        linetype: -1,
        groups: &[],
        attrs_name: b"sigma_obj",
        app_name: b"",
        type_name: b"Curve",
    }];
    let payload = build_payload(
        &layers,
        &materials,
        &[],
        &["ς".as_bytes()],
        &objects,
        0,
        &[],
    );
    let tok = prepare_payload(&payload);
    let d = decode_output(&read_all(tok));
    assert_eq!(d.used_layers.len(), 1);
    assert_eq!(
        d.used_layers[0].flags, 1,
        "ExistsInDest must be set for Σ vs ς"
    );
    assert_eq!(d.used_layers[0].effective_material, -1);
    assert!(d.used_materials.is_empty());
    assert_eq!(
        d.unused,
        vec![DecodedUnused {
            table_kind: 2,
            index: 0,
            name: "SigmaMat".into(),
        }]
    );
    release(tok);

    // Diagnostic budget overflow: 1 MiB attrs_name * 260 invalid groups > 256 MiB output limit.
    // Must refuse with LIMIT before accumulating 260 MiB of diagnostic strings.
    let big_name = vec![b'x'; 1024 * 1024];
    let bad_groups = vec![99i32; 260];
    let budget_layers = [LayerSpec {
        index: 0,
        render_material: -1,
        linetype: -1,
        user_strings: 0,
        parent_id: UUID_ZERO,
        name: b"Default",
        full_path: b"Default",
    }];
    let budget_objs = [ObjectSpec {
        flags: 0,
        id: UUID_1,
        layer: 0,
        material: -1,
        linetype: -1,
        groups: &bad_groups,
        attrs_name: &big_name,
        app_name: b"",
        type_name: b"Curve",
    }];
    let budget_payload = build_payload(&budget_layers, &[], &[], &[], &budget_objs, 0, &[]);
    let budget_req = FragmentImportPreflightPrepareV1 {
        abi_version: 1,
        record_size: REQ_SIZE,
        payload: budget_payload.as_ptr(),
        payload_len: budget_payload.len() as u64,
        flags: 0,
    };
    let mut t = SENTINEL;
    // SAFETY: valid locals.
    let status = unsafe { narwhal_fragment_import_preflight_prepare_v1(&budget_req, &mut t) };
    assert_eq!(status, LIMIT);
    assert_eq!(t, SENTINEL);
}
