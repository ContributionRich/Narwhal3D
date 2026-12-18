//! #678 native STL/OBJ mesh export job admission and file worker tests.
//!
//! Expected values come from fixture literals and independent STL/OBJ decoders
//! (plus `narwhal_pure_core` reference queries), never from the worker's own
//! internal state.

use narwhal_application_core::master_store::{
    narwhal_master_store_bind_object_v1, narwhal_master_store_clear_v1,
    narwhal_master_store_object_v1, narwhal_master_store_put_v1,
    narwhal_master_store_set_recipe_v1, narwhal_master_store_stats_v1,
};
use narwhal_application_core::mesh_export_job::*;
use narwhal_pure_core::obj::{narwhal_pure_core_obj_encode, narwhal_pure_core_obj_size};
use narwhal_pure_core::stl::{narwhal_pure_core_stl_file_decode, narwhal_pure_core_stl_file_size};
use std::fs;
use std::mem::{MaybeUninit, size_of};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

static MASTER_SERIAL: Mutex<()> = Mutex::new(());
static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn serial() -> MutexGuard<'static, ()> {
    MASTER_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "nw-mesh-export-test-{tag}-{}-{}",
            std::process::id(),
            DIR_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[repr(align(16))]
struct AlignedBuf<const N: usize>([u8; N]);

const UUID_M: [u8; 16] = [
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x40, 0x16, 0x80, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d,
];
const UUID_M2: [u8; 16] = [
    0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x40, 0x26, 0x80, 0x27, 0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x2d,
];
const UUID_Q: [u8; 16] = [
    0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x40, 0x11, 0x80, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
];

const QUAD_VERTS: [f64; 12] = [
    0.0, 0.0, 0.0, // v0
    1.0, 0.0, 0.0, // v1
    1.0, 1.0, 0.0, // v2
    0.0, 1.0, 0.0, // v3
];
const QUAD_ARITIES: [u32; 1] = [4];
const QUAD_INDICES: [i32; 4] = [0, 1, 2, 3];

fn mesh_obj(
    uuid: [u8; 16],
    name: &[u8],
    verts: &[f64],
    arities: &[u32],
    indices: &[i32],
) -> NarwhalMeshExportObjectV1 {
    NarwhalMeshExportObjectV1 {
        abi_version: 1,
        record_size: size_of::<NarwhalMeshExportObjectV1>() as u32,
        kind: OBJECT_KIND_MESH,
        flags: 0,
        uuid,
        name: if name.is_empty() {
            null()
        } else {
            name.as_ptr()
        },
        name_len: name.len(),
        vertices: if verts.is_empty() {
            null()
        } else {
            verts.as_ptr()
        },
        vertex_count: verts.len() / 3,
        face_arities: if arities.is_empty() {
            null()
        } else {
            arities.as_ptr()
        },
        face_count: arities.len(),
        face_indices: if indices.is_empty() {
            null()
        } else {
            indices.as_ptr()
        },
        face_index_count: indices.len(),
    }
}

fn solid_obj(uuid: [u8; 16], name: &[u8]) -> NarwhalMeshExportObjectV1 {
    NarwhalMeshExportObjectV1 {
        abi_version: 1,
        record_size: size_of::<NarwhalMeshExportObjectV1>() as u32,
        kind: OBJECT_KIND_EXACT_SOLID,
        flags: 0,
        uuid,
        name: if name.is_empty() {
            null()
        } else {
            name.as_ptr()
        },
        name_len: name.len(),
        vertices: null(),
        vertex_count: 0,
        face_arities: null(),
        face_count: 0,
        face_indices: null(),
        face_index_count: 0,
    }
}

fn start_req(
    format: u32,
    tolerance: f64,
    angle_deg: f64,
    output_path: &[u8],
    unit_name: &[u8],
    objects: &[NarwhalMeshExportObjectV1],
) -> NarwhalMeshExportJobStartV1 {
    NarwhalMeshExportJobStartV1 {
        abi_version: 1,
        record_size: size_of::<NarwhalMeshExportJobStartV1>() as u32,
        format,
        flags: 0,
        tolerance,
        angle_deg,
        output_path: if output_path.is_empty() {
            null()
        } else {
            output_path.as_ptr()
        },
        output_path_len: output_path.len(),
        unit_name: if unit_name.is_empty() {
            null()
        } else {
            unit_name.as_ptr()
        },
        unit_name_len: unit_name.len(),
        objects: if objects.is_empty() {
            null()
        } else {
            objects.as_ptr()
        },
        object_count: objects.len(),
    }
}

fn wait_terminal(token: u64) -> NarwhalMeshExportJobStatusV1 {
    let mut st = MaybeUninit::<NarwhalMeshExportJobStatusV1>::uninit();
    for _ in 0..1000 {
        // SAFETY: aligned uninitialized output slot.
        let rc = unsafe { narwhal_mesh_export_job_poll_v1(token, st.as_mut_ptr()) };
        assert_eq!(rc, OK);
        // SAFETY: poll_v1 returned OK so it wrote the entire struct.
        let val = unsafe { st.assume_init() };
        assert_eq!(val.abi_version, 1);
        assert_eq!(
            val.record_size,
            size_of::<NarwhalMeshExportJobStatusV1>() as u32
        );
        if matches!(val.state, STATE_COMPLETED | STATE_FAILED | STATE_CANCELLED) {
            return val;
        }
        thread::sleep(Duration::from_millis(1));
    }
    panic!("job {token} timed out");
}

struct DecodedResult {
    token: u64,
    state: u32,
    result_status: i32,
    format: u32,
    object_count: u64,
    triangle_count: u64,
    refused_uuids: Vec<[u8; 16]>,
    message: String,
    payload: Vec<u8>,
}

fn read_and_decode(token: u64) -> DecodedResult {
    // SAFETY: documented (null, 0) length query.
    let required = unsafe { narwhal_mesh_export_job_read_v1(token, null_mut(), 0) };
    assert!(required >= 72, "unexpected required length: {required}");
    let n = required as usize;

    // Capacity control: short buffer must be left byte-for-byte untouched.
    let mut short = vec![0xA5u8; n - 1];
    // SAFETY: short buffer is writable for n - 1 bytes.
    let short_rc =
        unsafe { narwhal_mesh_export_job_read_v1(token, short.as_mut_ptr(), short.len()) };
    assert_eq!(short_rc, required);
    assert!(
        short.iter().all(|&b| b == 0xA5),
        "insufficient capacity wrote bytes"
    );

    // Sentinel-filled buffer verifies read_v1 actually writes the header/body.
    let mut bytes = vec![0x5Au8; n];
    // SAFETY: bytes addresses `n` writable bytes.
    let got = unsafe { narwhal_mesh_export_job_read_v1(token, bytes.as_mut_ptr(), n) };
    assert_eq!(got, required);

    // Also verify MaybeUninit<u8> output buffer works cleanly.
    let mut uninit_buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); n];
    let got_uninit =
        unsafe { narwhal_mesh_export_job_read_v1(token, uninit_buf.as_mut_ptr().cast::<u8>(), n) };
    assert_eq!(got_uninit, required);
    let uninit_bytes: Vec<u8> = uninit_buf
        .into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(uninit_bytes, bytes);

    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let i32_at = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());

    assert_eq!(u32_at(0), 1);
    assert_eq!(u32_at(4), 72);
    let rec_token = u64_at(8);
    let state = u32_at(16);
    let result_status = i32_at(20);
    let format = u32_at(24);
    assert_eq!(u32_at(28), 0);
    let object_count = u64_at(32);
    let triangle_count = u64_at(40);
    let refused_count = u64_at(48) as usize;
    let message_len = u64_at(56) as usize;
    let payload_len = u64_at(64) as usize;

    let mut at = 72usize;
    let mut refused_uuids = Vec::with_capacity(refused_count);
    for _ in 0..refused_count {
        refused_uuids.push(bytes[at..at + 16].try_into().unwrap());
        at += 16;
    }
    let message = String::from_utf8(bytes[at..at + message_len].to_vec()).unwrap();
    at += message_len;
    let payload = bytes[at..at + payload_len].to_vec();
    at += payload_len;
    assert_eq!(at, bytes.len());

    DecodedResult {
        token: rec_token,
        state,
        result_status,
        format,
        object_count,
        triangle_count,
        refused_uuids,
        message,
        payload,
    }
}

fn decode_stl_independently(data: &[u8]) -> Vec<[f64; 9]> {
    let mut diag = [0i64; 3];
    let n_coords =
        unsafe { narwhal_pure_core_stl_file_size(data.as_ptr(), data.len(), 0, diag.as_mut_ptr()) };
    assert!(
        n_coords >= 0 && n_coords % 9 == 0,
        "bad stl size {n_coords}"
    );
    let mut coords = vec![0.0f64; n_coords as usize];
    let rc = unsafe {
        narwhal_pure_core_stl_file_decode(
            data.as_ptr(),
            data.len(),
            0,
            coords.as_mut_ptr(),
            coords.len(),
        )
    };
    assert_eq!(rc, 0);
    coords
        .chunks_exact(9)
        .map(|c| c.try_into().unwrap())
        .collect()
}

#[test]
fn quad_stl_binary_and_ascii_and_obj_produce_literal_triangles() {
    assert_eq!(narwhal_mesh_export_job_abi(), 1);
    let tmp = TempDir::new("quad");

    // 1. Binary STL
    let stl_bin_path = tmp.0.join("quad_bin.stl");
    let stl_bin_str = stl_bin_path.to_string_lossy().into_owned();
    let obj = mesh_obj(
        UUID_M,
        b"quad_mesh",
        &QUAD_VERTS,
        &QUAD_ARITIES,
        &QUAD_INDICES,
    );
    let bin_objs = [obj];
    let req = start_req(
        FORMAT_STL_BINARY,
        0.01,
        15.0,
        stl_bin_str.as_bytes(),
        b"Millimeters",
        &bin_objs,
    );
    let mut tok = MaybeUninit::<u64>::uninit();
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req, tok.as_mut_ptr()) },
        OK
    );
    let token = unsafe { tok.assume_init() };
    assert_ne!(token, 0);

    let st = wait_terminal(token);
    assert_eq!(st.state, STATE_COMPLETED);
    assert_eq!(st.result_status, OK);
    assert_eq!(st.object_count, 1);
    assert_eq!(st.triangle_count, 2);
    assert_eq!(st.refused_count, 0);

    let res = read_and_decode(token);
    assert_eq!(res.token, token);
    assert_eq!(res.format, FORMAT_STL_BINARY);
    assert_eq!(res.object_count, 1);
    assert_eq!(res.triangle_count, 2);
    assert!(res.message.contains("STL"));
    assert!(res.message.contains("2 triangles"));
    assert!(res.message.contains("millimeters"));

    let disk_bin = fs::read(&stl_bin_path).unwrap();
    assert_eq!(disk_bin, res.payload);
    assert_eq!(disk_bin.len(), 84 + 50 * 2);
    assert_eq!(
        u32::from_le_bytes(disk_bin[80..84].try_into().unwrap()),
        2,
        "binary STL facet count must be 2"
    );
    assert!(disk_bin[..9] == *b"quad_mesh");

    let tris = decode_stl_independently(&disk_bin);
    assert_eq!(tris.len(), 2);
    assert_eq!(tris[0], [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0]);
    assert_eq!(tris[1], [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0]);

    assert_eq!(narwhal_mesh_export_job_release_v1(token), OK);
    assert_eq!(narwhal_mesh_export_job_release_v1(token), ABSENT);

    // 2. ASCII STL
    let stl_ascii_path = tmp.0.join("quad_ascii.stl");
    let stl_ascii_str = stl_ascii_path.to_string_lossy().into_owned();
    let req_ascii = start_req(
        FORMAT_STL_ASCII,
        0.05,
        10.0,
        stl_ascii_str.as_bytes(),
        b"",
        &bin_objs,
    );
    let mut tok2 = MaybeUninit::<u64>::uninit();
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req_ascii, tok2.as_mut_ptr()) },
        OK
    );
    let token2 = unsafe { tok2.assume_init() };
    let st2 = wait_terminal(token2);
    assert_eq!(st2.state, STATE_COMPLETED);
    assert_eq!(st2.triangle_count, 2);
    let res2 = read_and_decode(token2);
    let disk_ascii = fs::read(&stl_ascii_path).unwrap();
    assert_eq!(disk_ascii, res2.payload);
    let ascii_text = std::str::from_utf8(&disk_ascii).unwrap();
    assert!(ascii_text.starts_with("solid quad_mesh\n"));
    assert!(ascii_text.ends_with("endsolid quad_mesh\n"));
    assert_eq!(ascii_text.matches("facet normal ").count(), 2);
    let tris_ascii = decode_stl_independently(&disk_ascii);
    assert_eq!(tris_ascii.len(), 2);
    assert_eq!(tris_ascii[0], [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0]);
    assert_eq!(tris_ascii[1], [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0]);
    assert_eq!(narwhal_mesh_export_job_release_v1(token2), OK);

    // 3. OBJ (single quad mesh + second mesh to verify cumulative 1-based indexing)
    let obj_path = tmp.0.join("quads.obj");
    let obj_path_str = obj_path.to_string_lossy().into_owned();
    let tri_verts: [f64; 9] = [2.0, 0.0, 0.0, 3.0, 0.0, 0.0, 2.0, 1.0, 0.0];
    let tri_arities: [u32; 1] = [3];
    let tri_indices: [i32; 3] = [0, 1, 2];
    let obj2 = mesh_obj(
        UUID_M2,
        b"second_tri",
        &tri_verts,
        &tri_arities,
        &tri_indices,
    );
    let objs = [obj, obj2];
    let req_obj = start_req(
        FORMAT_OBJ,
        0.01,
        15.0,
        obj_path_str.as_bytes(),
        b"Meters",
        &objs,
    );
    let mut tok3 = MaybeUninit::<u64>::uninit();
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req_obj, tok3.as_mut_ptr()) },
        OK
    );
    let token3 = unsafe { tok3.assume_init() };
    let st3 = wait_terminal(token3);
    assert_eq!(st3.state, STATE_COMPLETED);
    assert_eq!(st3.object_count, 2);
    assert_eq!(st3.triangle_count, 3);
    let res3 = read_and_decode(token3);
    assert!(res3.message.contains("OBJ"));
    assert!(res3.message.contains("3 triangles"));
    assert!(res3.message.contains("meters"));

    let disk_obj = fs::read(&obj_path).unwrap();
    assert_eq!(disk_obj, res3.payload);
    let obj_text = std::str::from_utf8(&disk_obj).unwrap();
    assert_eq!(
        obj_text,
        "# Narwhal 3D\n\
         o quad_mesh\n\
         v 0 0 0\n\
         v 1 0 0\n\
         v 1 1 0\n\
         v 0 1 0\n\
         f 1 2 3\n\
         f 1 3 4\n\
         o second_tri\n\
         v 2 0 0\n\
         v 3 0 0\n\
         v 2 1 0\n\
         f 5 6 7\n"
    );

    // Cross-check against pure_core obj_size / obj_encode directly.
    let all_verts: Vec<f64> = QUAD_VERTS.iter().chain(tri_verts.iter()).copied().collect();
    let names = b"quad_meshsecond_tri";
    let name_lens = [9i64, 10i64];
    let vcounts = [4i64, 3i64];
    let fcounts = [2i64, 1i64];
    let face_arity = [3i64, 3i64, 3i64];
    let face_idx = [0i32, 1, 2, 0, 2, 3, 0, 1, 2];
    let ref_len = unsafe {
        narwhal_pure_core_obj_size(
            all_verts.as_ptr(),
            7,
            names.as_ptr(),
            names.len() as i64,
            name_lens.as_ptr(),
            vcounts.as_ptr(),
            fcounts.as_ptr(),
            face_arity.as_ptr(),
            3,
            face_idx.as_ptr(),
            9,
            2,
        )
    };
    assert_eq!(ref_len as usize, disk_obj.len());
    let mut ref_bytes = vec![0u8; ref_len as usize];
    assert_eq!(
        unsafe {
            narwhal_pure_core_obj_encode(
                all_verts.as_ptr(),
                7,
                names.as_ptr(),
                names.len() as i64,
                name_lens.as_ptr(),
                vcounts.as_ptr(),
                fcounts.as_ptr(),
                face_arity.as_ptr(),
                3,
                face_idx.as_ptr(),
                9,
                2,
                ref_bytes.as_mut_ptr(),
                ref_bytes.len(),
            )
        },
        0
    );
    assert_eq!(disk_obj, ref_bytes);
    assert_eq!(narwhal_mesh_export_job_release_v1(token3), OK);
}

#[test]
fn degenerate_quad_third_equals_fourth_emits_one_triangle() {
    let arities = [4u32];
    let indices = [0i32, 1, 2, 2];
    let objs = [mesh_obj(
        UUID_M,
        b"tri_in_quad",
        &QUAD_VERTS,
        &arities,
        &indices,
    )];
    let req = start_req(FORMAT_STL_BINARY, 0.01, 15.0, b"", b"", &objs);
    let mut token = 0u64;
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req, &mut token) },
        OK
    );
    let st = wait_terminal(token);
    assert_eq!(st.state, STATE_COMPLETED);
    assert_eq!(st.triangle_count, 1);
    let res = read_and_decode(token);
    assert_eq!(decode_stl_independently(&res.payload).len(), 1);
    assert_eq!(narwhal_mesh_export_job_release_v1(token), OK);
}

#[test]
fn source_arrays_can_be_mutated_and_dropped_immediately_after_admission() {
    let mut verts = QUAD_VERTS.to_vec();
    let mut arities = QUAD_ARITIES.to_vec();
    let mut indices = QUAD_INDICES.to_vec();
    let mut name = b"frozen_quad".to_vec();
    let mut unit = b"Inches".to_vec();
    let mut objects = vec![mesh_obj(UUID_M, &name, &verts, &arities, &indices)];
    let req = start_req(FORMAT_OBJ, 0.01, 15.0, b"", &unit, &objects);
    let mut token = 0u64;
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req, &mut token) },
        OK
    );

    // Overwrite and drop all caller source buffers immediately after start_v1.
    verts.fill(999.0);
    arities.fill(0);
    indices.fill(-99);
    name.fill(b'X');
    unit.fill(b'Z');
    objects[0].uuid = [0xff; 16];
    drop(verts);
    drop(arities);
    drop(indices);
    drop(name);
    drop(unit);
    drop(objects);
    let _ = req;

    let st = wait_terminal(token);
    assert_eq!(st.state, STATE_COMPLETED);
    assert_eq!(st.triangle_count, 2);
    let res = read_and_decode(token);
    assert!(res.message.contains("inches"));
    assert_eq!(
        std::str::from_utf8(&res.payload).unwrap(),
        "# Narwhal 3D\no frozen_quad\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1 2 3\nf 1 3 4\n"
    );
    assert_eq!(narwhal_mesh_export_job_release_v1(token), OK);
}

#[test]
fn exact_solid_q_refuses_by_uuid_leaves_keep_and_preserves_master_store() {
    let _guard = serial();
    assert_eq!(narwhal_master_store_clear_v1(), OK);

    // Seed master_store with a bound exact master for Q to verify worker never mutates it.
    let (mut gen_q, mut sha_q) = (0u64, [0u8; 32]);
    let data_q = b"OCCT_BINTOOLS_EXACT_Q";
    let recipe_q = br#"{"kind":"cylinder","r":5,"h":10}"#;
    assert_eq!(
        unsafe {
            narwhal_master_store_put_v1(
                b"m-q".as_ptr(),
                3,
                data_q.as_ptr(),
                data_q.len(),
                b"TopoDS_Solid".as_ptr(),
                12,
                &mut gen_q,
                sha_q.as_mut_ptr(),
            )
        },
        OK
    );
    assert_eq!(
        unsafe {
            narwhal_master_store_set_recipe_v1(
                b"m-q".as_ptr(),
                3,
                gen_q,
                recipe_q.as_ptr(),
                recipe_q.len(),
            )
        },
        OK
    );
    assert_eq!(
        unsafe { narwhal_master_store_bind_object_v1(UUID_Q.as_ptr(), b"m-q".as_ptr(), 3, gen_q) },
        OK
    );
    let stats_before = {
        let (mut entries, mut snaps, mut bytes) = (0u64, 0u64, 0u64);
        assert_eq!(
            unsafe { narwhal_master_store_stats_v1(&mut entries, &mut snaps, &mut bytes) },
            OK
        );
        (entries, snaps, bytes)
    };

    let tmp = TempDir::new("exact_refuse");
    let target = tmp.0.join("existing.stl");
    let target_str = target.to_string_lossy().into_owned();
    fs::write(&target, b"KEEP_EXACT_SENTINEL").unwrap();

    // Mix valid owned mesh M and exact solid Q: whole export must refuse Q before target replace.
    let m = mesh_obj(UUID_M, b"mesh_m", &QUAD_VERTS, &QUAD_ARITIES, &QUAD_INDICES);
    let q = solid_obj(UUID_Q, b"exact_q");
    let objs = [m, q];
    let req = start_req(
        FORMAT_STL_BINARY,
        0.01,
        15.0,
        target_str.as_bytes(),
        b"Millimeters",
        &objs,
    );
    let mut token = 0u64;
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req, &mut token) },
        OK
    );
    let st = wait_terminal(token);
    assert_eq!(st.state, STATE_FAILED);
    assert_eq!(st.result_status, REFUSED);
    assert_eq!(st.refused_count, 1);
    assert_eq!(st.object_count, 0);
    assert_eq!(st.triangle_count, 0);
    assert_eq!(st.payload_bytes, 0);

    let res = read_and_decode(token);
    assert_eq!(res.state, STATE_FAILED);
    assert_eq!(res.result_status, REFUSED);
    assert_eq!(res.refused_uuids, vec![UUID_Q]);
    assert!(res.message.contains("REFUSED"));
    assert!(res.message.contains("aabbccdd-eeff-4011-8022-334455667788"));
    assert!(res.payload.is_empty());

    // Destination file must be byte-for-byte preserved (KEEP) and no leftover temp files.
    assert_eq!(fs::read(&target).unwrap(), b"KEEP_EXACT_SENTINEL");
    let entries: Vec<_> = fs::read_dir(&tmp.0).unwrap().collect();
    assert_eq!(entries.len(), 1);

    // Master/recipe store must be untouched.
    let stats_after = {
        let (mut entries, mut snaps, mut bytes) = (0u64, 0u64, 0u64);
        assert_eq!(
            unsafe { narwhal_master_store_stats_v1(&mut entries, &mut snaps, &mut bytes) },
            OK
        );
        (entries, snaps, bytes)
    };
    assert_eq!(stats_after, stats_before);
    let mut out_gen = 0u64;
    let mut key_buf = [0u8; 16];
    let klen = unsafe {
        narwhal_master_store_object_v1(UUID_Q.as_ptr(), &mut out_gen, key_buf.as_mut_ptr(), 16)
    };
    assert_eq!(
        (klen, out_gen, &key_buf[..3]),
        (3, gen_q, b"m-q".as_slice())
    );

    assert_eq!(narwhal_mesh_export_job_release_v1(token), OK);
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[test]
fn invalid_tolerance_geometry_and_abi_inputs_refuse_without_writing_token_or_file() {
    let tmp = TempDir::new("refuse_invalid");
    let target = tmp.0.join("never_created.stl");
    let target_bytes = target.to_string_lossy().into_owned();
    let sentinel: u64 = 0xDEAD_BEEF_CAFE_BABEu64;

    let valid_obj = mesh_obj(UUID_M, b"m", &QUAD_VERTS, &QUAD_ARITIES, &QUAD_INDICES);

    // 1. Tolerance / angle / format / flags / empty object list
    for (fmt, flags, tol, ang, objs) in [
        (FORMAT_STL_BINARY, 0, 0.0, 15.0, vec![valid_obj]),
        (FORMAT_STL_BINARY, 0, -0.01, 15.0, vec![valid_obj]),
        (FORMAT_STL_BINARY, 0, f64::NAN, 15.0, vec![valid_obj]),
        (FORMAT_STL_BINARY, 0, f64::INFINITY, 15.0, vec![valid_obj]),
        (FORMAT_STL_BINARY, 0, 0.01, 0.0, vec![valid_obj]),
        (FORMAT_STL_BINARY, 0, 0.01, 181.0, vec![valid_obj]),
        (FORMAT_STL_BINARY, 0, 0.01, f64::NAN, vec![valid_obj]),
        (99, 0, 0.01, 15.0, vec![valid_obj]),
        (FORMAT_STL_BINARY, 1, 0.01, 15.0, vec![valid_obj]),
        (FORMAT_STL_BINARY, 0, 0.01, 15.0, vec![]),
    ] {
        let mut req = start_req(fmt, tol, ang, target_bytes.as_bytes(), b"", &objs);
        req.flags = flags;
        let mut token = sentinel;
        assert_eq!(
            unsafe { narwhal_mesh_export_job_start_v1(&req, &mut token) },
            INVALID
        );
        assert_eq!(token, sentinel);
    }

    // 2. Non-finite coordinates, binary f32 overflow, invalid arity, bad index, nil/dup UUID, bad name
    let nan_verts = [0.0, f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let inf_verts = [0.0, f64::INFINITY, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let big_verts = [0.0, 1e39, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let tri_arity = [3u32];
    let bad_arity_2 = [2u32];
    let bad_arity_5 = [5u32];
    let tri_idx = [0i32, 1, 2];
    let neg_idx = [0i32, -1, 2];
    let oob_idx = [0i32, 1, 4];
    let idx5 = [0i32, 1, 2, 3, 0];

    let bad_objs = [
        (
            FORMAT_STL_ASCII,
            vec![mesh_obj(UUID_M, b"m", &nan_verts, &tri_arity, &tri_idx)],
        ),
        (
            FORMAT_OBJ,
            vec![mesh_obj(UUID_M, b"m", &inf_verts, &tri_arity, &tri_idx)],
        ),
        (
            FORMAT_STL_BINARY,
            vec![mesh_obj(UUID_M, b"m", &big_verts, &tri_arity, &tri_idx)],
        ),
        (
            FORMAT_OBJ,
            vec![mesh_obj(UUID_M, b"m", &QUAD_VERTS, &bad_arity_2, &[0, 1])],
        ),
        (
            FORMAT_OBJ,
            vec![mesh_obj(UUID_M, b"m", &QUAD_VERTS, &bad_arity_5, &idx5)],
        ),
        (
            FORMAT_STL_BINARY,
            vec![mesh_obj(UUID_M, b"m", &QUAD_VERTS, &tri_arity, &neg_idx)],
        ),
        (
            FORMAT_STL_BINARY,
            vec![mesh_obj(UUID_M, b"m", &QUAD_VERTS, &tri_arity, &oob_idx)],
        ),
        (
            FORMAT_OBJ,
            vec![mesh_obj(
                [0; 16],
                b"m",
                &QUAD_VERTS,
                &QUAD_ARITIES,
                &QUAD_INDICES,
            )],
        ),
        (
            FORMAT_OBJ,
            vec![
                mesh_obj(UUID_M, b"a", &QUAD_VERTS, &QUAD_ARITIES, &QUAD_INDICES),
                mesh_obj(UUID_M, b"b", &QUAD_VERTS, &QUAD_ARITIES, &QUAD_INDICES),
            ],
        ),
        (
            FORMAT_OBJ,
            vec![mesh_obj(
                UUID_M,
                b"bad\nname",
                &QUAD_VERTS,
                &QUAD_ARITIES,
                &QUAD_INDICES,
            )],
        ),
        (
            FORMAT_OBJ,
            vec![mesh_obj(
                UUID_M,
                "bad€".as_bytes(),
                &QUAD_VERTS,
                &QUAD_ARITIES,
                &QUAD_INDICES,
            )],
        ),
    ];
    for (fmt, objs) in bad_objs {
        let req = start_req(fmt, 0.01, 15.0, target_bytes.as_bytes(), b"", &objs);
        let mut token = sentinel;
        assert_eq!(
            unsafe { narwhal_mesh_export_job_start_v1(&req, &mut token) },
            INVALID
        );
        assert_eq!(token, sentinel);
    }

    // Exact solid with non-zero vertex count is refused as INVALID.
    let mut bad_solid = solid_obj(UUID_Q, b"q");
    bad_solid.vertex_count = 1;
    let bad_solid_objs = [bad_solid];
    let req_bad_solid = start_req(FORMAT_OBJ, 0.01, 15.0, b"", b"", &bad_solid_objs);
    let mut token = sentinel;
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req_bad_solid, &mut token) },
        INVALID
    );
    assert_eq!(token, sentinel);
    assert!(!target.exists());
}

#[test]
fn pointer_abi_alignment_aliasing_and_stale_controls() {
    let valid_objs = [mesh_obj(
        UUID_M,
        b"m",
        &QUAD_VERTS,
        &QUAD_ARITIES,
        &QUAD_INDICES,
    )];
    let mut req = start_req(FORMAT_STL_BINARY, 0.01, 15.0, b"", b"", &valid_objs);
    let sentinel: u64 = 0x1122_3344_5566_7788u64;

    // Null request / null token / null out_status
    let mut token = sentinel;
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(null(), &mut token) },
        INVALID
    );
    assert_eq!(token, sentinel);
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req, null_mut()) },
        INVALID
    );
    assert_eq!(
        unsafe { narwhal_mesh_export_job_poll_v1(1, null_mut()) },
        INVALID
    );

    // Bad abi_version / record_size
    req.abi_version = 2;
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req, &mut token) },
        INVALID
    );
    assert_eq!(token, sentinel);
    req.abi_version = 1;
    req.record_size -= 1;
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req, &mut token) },
        INVALID
    );
    req.record_size = size_of::<NarwhalMeshExportJobStartV1>() as u32;

    // Misaligned request pointer
    let mut storage = AlignedBuf([0u8; 256]);
    unsafe {
        std::ptr::copy_nonoverlapping(
            &req as *const _ as *const u8,
            storage.0.as_mut_ptr().add(1),
            size_of::<NarwhalMeshExportJobStartV1>(),
        );
        assert_eq!(
            narwhal_mesh_export_job_start_v1(
                storage
                    .0
                    .as_ptr()
                    .add(1)
                    .cast::<NarwhalMeshExportJobStartV1>(),
                &mut token,
            ),
            INVALID
        );
    }
    assert_eq!(token, sentinel);

    // Misaligned token output
    unsafe {
        std::ptr::copy_nonoverlapping(
            sentinel.to_le_bytes().as_ptr(),
            storage.0.as_mut_ptr().add(1),
            8,
        );
        assert_eq!(
            narwhal_mesh_export_job_start_v1(&req, storage.0.as_mut_ptr().add(1).cast::<u64>()),
            INVALID
        );
        assert_eq!(
            std::ptr::read_unaligned(storage.0.as_ptr().add(1).cast::<u64>()),
            sentinel
        );
    }

    // Token aliasing request struct
    let mut aliased_req = req;
    let alias_ptr = (&raw mut aliased_req).cast::<u64>();
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&aliased_req, alias_ptr) },
        INVALID
    );
    assert_eq!(aliased_req.abi_version, 1);

    // Token aliasing input vertex array
    let mut aliased_verts = QUAD_VERTS;
    let obj_aliases = [mesh_obj(
        UUID_M,
        b"m",
        &aliased_verts,
        &QUAD_ARITIES,
        &QUAD_INDICES,
    )];
    let req_alias = start_req(FORMAT_OBJ, 0.01, 15.0, b"", b"", &obj_aliases);
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req_alias, aliased_verts.as_mut_ptr().cast()) },
        INVALID
    );
    assert_eq!(aliased_verts, QUAD_VERTS);

    // Unknown / 0 token controls (aligned output buffer untouched on ABSENT)
    let mut aligned_status = AlignedBuf([0x5Au8; 128]);
    let status_len = size_of::<NarwhalMeshExportJobStatusV1>();
    assert_eq!(
        unsafe {
            narwhal_mesh_export_job_poll_v1(
                0,
                aligned_status
                    .0
                    .as_mut_ptr()
                    .cast::<NarwhalMeshExportJobStatusV1>(),
            )
        },
        ABSENT
    );
    assert!(aligned_status.0[..status_len].iter().all(|&b| b == 0x5A));
    // Misaligned out_status refused with INVALID and zero writes.
    assert_eq!(
        unsafe {
            narwhal_mesh_export_job_poll_v1(
                1,
                aligned_status
                    .0
                    .as_mut_ptr()
                    .add(1)
                    .cast::<NarwhalMeshExportJobStatusV1>(),
            )
        },
        INVALID
    );
    assert!(
        aligned_status.0[..status_len + 1]
            .iter()
            .all(|&b| b == 0x5A)
    );
    assert_eq!(narwhal_mesh_export_job_cancel_v1(999_999_999), ABSENT);
    assert_eq!(narwhal_mesh_export_job_release_v1(999_999_999), ABSENT);
    assert_eq!(
        unsafe { narwhal_mesh_export_job_read_v1(999_999_999, null_mut(), 0) },
        -(ABSENT as i64)
    );
    assert_eq!(
        unsafe { narwhal_mesh_export_job_read_v1(1, null_mut(), 16) },
        -(INVALID as i64)
    );

    // Nonexistent output directory fails cleanly with IO_ERROR and no partial file.
    let tmp = TempDir::new("missing_dir");
    let bad_path = tmp.0.join("does_not_exist").join("out.stl");
    let bad_path_str = bad_path.to_string_lossy().into_owned();
    let req_io = start_req(
        FORMAT_STL_BINARY,
        0.01,
        15.0,
        bad_path_str.as_bytes(),
        b"",
        &valid_objs,
    );
    let mut tok_io = MaybeUninit::<u64>::uninit();
    assert_eq!(
        unsafe { narwhal_mesh_export_job_start_v1(&req_io, tok_io.as_mut_ptr()) },
        OK
    );
    let tok_io = unsafe { tok_io.assume_init() };
    let st_io = wait_terminal(tok_io);
    assert_eq!(st_io.state, STATE_FAILED);
    assert_eq!(st_io.result_status, IO_ERROR);
    let res_io = read_and_decode(tok_io);
    assert_eq!(res_io.result_status, IO_ERROR);
    assert!(res_io.payload.is_empty());
    // Cancelling an already-terminal job leaves terminal state unchanged.
    assert_eq!(narwhal_mesh_export_job_cancel_v1(tok_io), OK);
    assert_eq!(narwhal_mesh_export_job_release_v1(tok_io), OK);
}
