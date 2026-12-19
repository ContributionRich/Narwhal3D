// SPDX-License-Identifier: GPL-3.0-or-later
//! #663 CPython-free owned mirror facade: independent literal acceptance,
//! close-and-drain lifecycle, slot-reuse stale-token rejection, and ABI controls.

use narwhal_document_mirror::owned_mirror_facade::*;
use narwhal_document_mirror::{
    parse, KIND_DOCUMENT, KIND_LAYER, KIND_OBJECT, MAGIC, TAG_ATTRIBUTES, TAG_GEOMETRY,
    TAG_GEOMETRY_CLASS, TAG_ID, TAG_INDEX, TAG_LAYER_ARCHIVE, TAG_LAYER_ID, TAG_NAME, TAG_PARENT,
    TAG_PROPERTIES, TAG_RDK_XML, TAG_SETTINGS, TAG_USER_STRINGS,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

const LAYER_UUID_STR: &str = "11111111-0000-0000-0000-000000000001";
const CYL_UUID_STR: &str = "44444444-1111-2222-3333-000000000001";
const CYL_UUID_BYTES: [u8; 16] = [
    0x44, 0x44, 0x44, 0x44, 0x11, 0x11, 0x22, 0x22, 0x33, 0x33, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];
const EMPTY_UUID_BYTES: [u8; 16] = [
    0x11, 0x11, 0x11, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];

fn push_record(out: &mut Vec<u8>, kind: u8, fields: &[(u8, &[u8])]) {
    out.push(kind);
    out.push(fields.len() as u8);
    for (tag, data) in fields {
        out.push(*tag);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
    }
}

fn build_stream(revision: u32, with_cylinder: bool) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let count: u32 = if with_cylinder { 3 } else { 2 };
    out.extend_from_slice(&count.to_le_bytes());

    let props = format!("properties-rev-{revision}");
    push_record(
        &mut out,
        KIND_DOCUMENT,
        &[
            (TAG_SETTINGS, b"settings-v8-metric"),
            (TAG_PROPERTIES, props.as_bytes()),
            (TAG_USER_STRINGS, b""),
            (TAG_RDK_XML, b""),
        ],
    );
    push_record(
        &mut out,
        KIND_LAYER,
        &[
            (TAG_ID, LAYER_UUID_STR.as_bytes()),
            (TAG_NAME, b"Default"),
            (TAG_INDEX, &0i32.to_le_bytes()),
            (TAG_PARENT, b""),
            (TAG_USER_STRINGS, b""),
            (TAG_LAYER_ARCHIVE, b"layer-default-archive"),
        ],
    );
    if with_cylinder {
        // Synthetic 3-face analytic cylinder payload: 2 planar caps + 1 cylindrical wall.
        let geom_payload = b"ON_Brep(faces=3:plane,plane,cylinder)";
        push_record(
            &mut out,
            KIND_OBJECT,
            &[
                (TAG_ID, CYL_UUID_STR.as_bytes()),
                (TAG_NAME, b"ExactCylinder"),
                (TAG_INDEX, &0i32.to_le_bytes()),
                (TAG_LAYER_ID, LAYER_UUID_STR.as_bytes()),
                (TAG_USER_STRINGS, b""),
                (TAG_GEOMETRY_CLASS, b"ON_Brep"),
                (TAG_GEOMETRY, geom_payload),
                (TAG_ATTRIBUTES, b"attrs-cylinder"),
            ],
        );
    }
    out
}

#[derive(Clone)]
struct SyntheticModel {
    revision: u32,
    has_cylinder: bool,
    model_uuid: [u8; 16],
    stream: Vec<u8>,
}

struct ReadBarrier {
    entered: Mutex<bool>,
    entered_cv: Condvar,
    release: Mutex<bool>,
    release_cv: Condvar,
}

impl ReadBarrier {
    fn new() -> Self {
        Self {
            entered: Mutex::new(false),
            entered_cv: Condvar::new(),
            release: Mutex::new(false),
            release_cv: Condvar::new(),
        }
    }

    fn wait_entered(&self) {
        let mut g = self.entered.lock().unwrap();
        while !*g {
            g = self.entered_cv.wait(g).unwrap();
        }
    }

    fn allow_finish(&self) {
        let mut g = self.release.lock().unwrap();
        *g = true;
        self.release_cv.notify_all();
    }
}

struct TestBackendState {
    next_id: u64,
    next_buf: u64,
    models: HashMap<u64, SyntheticModel>,
    files: HashMap<String, SyntheticModel>,
    buffers: HashMap<u64, Vec<u8>>,
    open_calls: AtomicUsize,
    destroy_calls: AtomicUsize,
    read_calls: AtomicUsize,
    write_calls: AtomicUsize,
    barrier: Option<Arc<ReadBarrier>>,
    corrupt_stream: AtomicBool,
}

impl TestBackendState {
    fn new() -> Box<Self> {
        let mut files = HashMap::new();
        files.insert(
            "empty.3dm".to_string(),
            SyntheticModel {
                revision: 1,
                has_cylinder: false,
                model_uuid: EMPTY_UUID_BYTES,
                stream: build_stream(1, false),
            },
        );
        files.insert(
            "cylinder.3dm".to_string(),
            SyntheticModel {
                revision: 1,
                has_cylinder: true,
                model_uuid: CYL_UUID_BYTES,
                stream: build_stream(1, true),
            },
        );
        Box::new(Self {
            next_id: 1,
            next_buf: 1,
            models: HashMap::new(),
            files,
            buffers: HashMap::new(),
            open_calls: AtomicUsize::new(0),
            destroy_calls: AtomicUsize::new(0),
            read_calls: AtomicUsize::new(0),
            write_calls: AtomicUsize::new(0),
            barrier: None,
            corrupt_stream: AtomicBool::new(false),
        })
    }
}

struct LockedState {
    inner: Mutex<TestBackendState>,
}

impl LockedState {
    fn new() -> Box<Self> {
        Box::new(Self {
            inner: Mutex::new(*TestBackendState::new()),
        })
    }
}

unsafe extern "C" fn test_open_model(
    ctx: usize,
    path: *const u8,
    path_len: usize,
    out_sdk_model: *mut u64,
    out_uuid: *mut u8,
) -> i32 {
    let state = unsafe { &*(ctx as *const LockedState) };
    let mut g = state.inner.lock().unwrap();
    g.open_calls.fetch_add(1, Ordering::SeqCst);
    let path_str =
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(path, path_len) }).unwrap();
    let Some(file) = g.files.get(path_str).cloned() else {
        return FAILED;
    };
    let id = g.next_id;
    g.next_id += 1;
    unsafe {
        *out_sdk_model = id;
        std::ptr::copy_nonoverlapping(file.model_uuid.as_ptr(), out_uuid, 16);
    }
    g.models.insert(id, file);
    OK
}

unsafe extern "C" fn test_read_records(
    ctx: usize,
    sdk_model: u64,
    out_bytes: *mut *const u8,
    out_len: *mut usize,
    out_buf_handle: *mut u64,
) -> i32 {
    let state = unsafe { &*(ctx as *const LockedState) };
    let (_stream, barrier) = {
        let state = state.inner.lock().unwrap();
        state.read_calls.fetch_add(1, Ordering::SeqCst);
        let Some(model) = state.models.get(&sdk_model).cloned() else {
            return STALE;
        };
        let bytes = if state.corrupt_stream.load(Ordering::SeqCst) {
            b"NOT_NWMRC01".to_vec()
        } else {
            model.stream
        };
        (bytes, state.barrier.clone())
    };
    let stream = _stream;
    if let Some(b) = barrier {
        {
            let mut entered = b.entered.lock().unwrap();
            *entered = true;
            b.entered_cv.notify_all();
        }
        let mut rel = b.release.lock().unwrap();
        while !*rel {
            rel = b.release_cv.wait(rel).unwrap();
        }
    }
    let mut g = state.inner.lock().unwrap();
    let handle = g.next_buf;
    g.next_buf += 1;
    let ptr = stream.as_ptr();
    let len = stream.len();
    g.buffers.insert(handle, stream);
    unsafe {
        *out_bytes = ptr;
        *out_len = len;
        *out_buf_handle = handle;
    }
    OK
}

unsafe extern "C" fn test_free_buffer(ctx: usize, buf_handle: u64) {
    let state = unsafe { &*(ctx as *const LockedState) };
    let mut g = state.inner.lock().unwrap();
    g.buffers.remove(&buf_handle);
}

unsafe extern "C" fn test_write_copy(
    ctx: usize,
    sdk_model: u64,
    path: *const u8,
    path_len: usize,
    _archive_path: *const u8,
    _archive_path_len: usize,
) -> i32 {
    let state = unsafe { &*(ctx as *const LockedState) };
    let mut g = state.inner.lock().unwrap();
    g.write_calls.fetch_add(1, Ordering::SeqCst);
    let Some(src) = g.models.get(&sdk_model).cloned() else {
        return STALE;
    };
    let dest = std::str::from_utf8(unsafe { std::slice::from_raw_parts(path, path_len) })
        .unwrap()
        .to_string();
    // Private copy increments revision on the written copy ONLY, never on `src`.
    let copy_rev = src.revision + 1;
    let copy_model = SyntheticModel {
        revision: copy_rev,
        has_cylinder: src.has_cylinder,
        model_uuid: src.model_uuid,
        stream: build_stream(copy_rev, src.has_cylinder),
    };
    g.files.insert(dest, copy_model);
    OK
}

unsafe extern "C" fn test_destroy_model(ctx: usize, sdk_model: u64) {
    let state = unsafe { &*(ctx as *const LockedState) };
    let mut g = state.inner.lock().unwrap();
    g.destroy_calls.fetch_add(1, Ordering::SeqCst);
    g.models.remove(&sdk_model);
}

fn make_backend(state: &LockedState) -> BackendV1 {
    BackendV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<BackendV1>() as u32,
        ctx: (state as *const LockedState) as usize,
        open_model: Some(test_open_model),
        read_records: Some(test_read_records),
        free_buffer: Some(test_free_buffer),
        write_copy: Some(test_write_copy),
        destroy_model: Some(test_destroy_model),
        reserved: 0,
    }
}

fn open_raw(path: &str, backend: &BackendV1) -> (i32, OpenResultV1) {
    let req = OpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<OpenRequestV1>() as u32,
        path: path.as_ptr(),
        path_len: path.len() as u64,
        backend,
        reserved: 0,
    };
    let mut res = OpenResultV1 {
        abi_version: 0xAA,
        record_size: 0xBB,
        token: 0xDEAD_BEEF,
        generation: 0xCAFE_BABE,
        model_uuid: [0xA5; 16],
    };
    let rc = unsafe { narwhal_owned_mirror_facade_open_v1(&req, &mut res) };
    (rc, res)
}

fn retain_raw(owner_token: u64) -> (i32, RetainResultV1) {
    let req = RetainRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<RetainRequestV1>() as u32,
        owner_token,
        reserved: 0,
    };
    let mut res = RetainResultV1 {
        abi_version: 0xAA,
        record_size: 0xBB,
        lease_token: 0xDEAD_BEEF,
        generation: 0xCAFE_BABE,
    };
    let rc = unsafe { narwhal_owned_mirror_facade_retain_v1(&req, &mut res) };
    (rc, res)
}

fn read_records_raw(token: u64) -> Result<(RecordsHeaderV1, Vec<u8>), i32> {
    let mut required = 0u64;
    let query = RecordsRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<RecordsRequestV1>() as u32,
        token,
        flags: 0,
        output: null_mut(),
        capacity: 0,
        required_len: &mut required,
    };
    let rc = unsafe { narwhal_owned_mirror_facade_records_v1(&query) };
    if rc != CAPACITY {
        return Err(rc);
    }
    let mut buf = vec![0xA5u8; required as usize];
    let mut written = 0u64;
    let fill = RecordsRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<RecordsRequestV1>() as u32,
        token,
        flags: 0,
        output: buf.as_mut_ptr(),
        capacity: buf.len() as u64,
        required_len: &mut written,
    };
    let rc = unsafe { narwhal_owned_mirror_facade_records_v1(&fill) };
    if rc != OK {
        return Err(rc);
    }
    assert_eq!(written, required);
    let mut hdr = RecordsHeaderV1 {
        abi_version: 0,
        record_size: 0,
        token: 0,
        generation: 0,
        record_count: 0,
        object_count: 0,
        stream_len: 0,
        stream_sha256: [0; 32],
        model_uuid: [0; 16],
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            buf.as_ptr(),
            (&mut hdr as *mut RecordsHeaderV1).cast::<u8>(),
            RECORDS_HEADER_SIZE,
        );
    }
    Ok((hdr, buf[RECORDS_HEADER_SIZE..].to_vec()))
}

#[test]
fn abi_record_sizes_and_header_constants() {
    assert_eq!(ABI_VERSION, 1);
    assert_eq!(size_of::<BackendV1>(), 64);
    assert_eq!(size_of::<OpenRequestV1>(), 40);
    assert_eq!(size_of::<OpenResultV1>(), 40);
    assert_eq!(size_of::<RetainRequestV1>(), 24);
    assert_eq!(size_of::<RetainResultV1>(), 24);
    assert_eq!(size_of::<RecordsRequestV1>(), 48);
    assert_eq!(size_of::<RecordsHeaderV1>(), 88);
    assert_eq!(RECORDS_HEADER_SIZE, 88);
    assert_eq!(size_of::<WriteCopyRequestV1>(), 56);
}

#[test]
fn synthetic_empty_and_cylinder_open_records_and_independent_decode() {
    let _guard = serial();
    let state = LockedState::new();
    let backend = make_backend(&state);

    let (rc_empty, empty_res) = open_raw("empty.3dm", &backend);
    assert_eq!(rc_empty, OK);
    assert_ne!(empty_res.token, 0);
    assert_eq!(empty_res.abi_version, 1);
    assert_eq!(empty_res.record_size, 40);
    assert_eq!(empty_res.model_uuid, EMPTY_UUID_BYTES);

    let (rc_cyl, cyl_res) = open_raw("cylinder.3dm", &backend);
    assert_eq!(rc_cyl, OK);
    assert_ne!(cyl_res.token, 0);
    assert_eq!(cyl_res.model_uuid, CYL_UUID_BYTES);

    let (empty_hdr, empty_stream) = read_records_raw(empty_res.token).unwrap();
    assert_eq!(empty_hdr.abi_version, 1);
    assert_eq!(empty_hdr.record_size, 88);
    assert_eq!(empty_hdr.record_count, 2);
    assert_eq!(empty_hdr.object_count, 0);
    let expected_empty = build_stream(1, false);
    assert_eq!(empty_stream, expected_empty);
    assert_eq!(
        empty_hdr.stream_sha256,
        <[u8; 32]>::from(Sha256::digest(&expected_empty))
    );

    // Capacity query and insufficient capacity untouched canary check.
    let mut required = 0u64;
    let query = RecordsRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<RecordsRequestV1>() as u32,
        token: cyl_res.token,
        flags: 0,
        output: null_mut(),
        capacity: 0,
        required_len: &mut required,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_records_v1(&query) },
        CAPACITY
    );

    let mut short = vec![0xA5u8; (required - 1) as usize];
    let mut required2 = 0u64;
    let short_req = RecordsRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<RecordsRequestV1>() as u32,
        token: cyl_res.token,
        flags: 0,
        output: short.as_mut_ptr(),
        capacity: short.len() as u64,
        required_len: &mut required2,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_records_v1(&short_req) },
        CAPACITY
    );
    assert_eq!(required2, required);
    assert!(
        short.iter().all(|&b| b == 0xA5),
        "insufficient capacity must leave output untouched"
    );

    let (cyl_hdr, cyl_stream) = read_records_raw(cyl_res.token).unwrap();
    let expected_cyl = build_stream(1, true);
    assert_eq!(cyl_hdr.record_count, 3);
    assert_eq!(cyl_hdr.object_count, 1);
    assert_eq!(cyl_stream, expected_cyl);
    let parsed = parse(&cyl_stream).unwrap();
    assert_eq!(parsed.objects.len(), 1);
    assert_eq!(parsed.objects[0].id, CYL_UUID_STR);
    assert_eq!(
        parsed.objects[0].fields[6],
        <[u8; 32]>::from(Sha256::digest(b"ON_Brep(faces=3:plane,plane,cylinder)"))
    );

    assert_eq!(narwhal_owned_mirror_facade_close_v1(empty_res.token), OK);
    assert_eq!(narwhal_owned_mirror_facade_close_v1(cyl_res.token), OK);
    assert_eq!(
        state
            .inner
            .lock()
            .unwrap()
            .destroy_calls
            .load(Ordering::SeqCst),
        2
    );
}

#[test]
fn write_copy_leaves_source_revision_properties_and_records_unchanged() {
    let _guard = serial();
    let state = LockedState::new();
    let backend = make_backend(&state);

    let (rc, cyl_res) = open_raw("cylinder.3dm", &backend);
    assert_eq!(rc, OK);
    let (hdr_before, stream_before) = read_records_raw(cyl_res.token).unwrap();

    let copy_path = "cylinder_copy.3dm";
    let archive_path = "saved/cylinder_copy.3dm";
    let write_req = WriteCopyRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<WriteCopyRequestV1>() as u32,
        token: cyl_res.token,
        path: copy_path.as_ptr(),
        path_len: copy_path.len() as u64,
        archive_path: archive_path.as_ptr(),
        archive_path_len: archive_path.len() as u64,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_write_copy_v1(&write_req) },
        OK
    );

    // Source revision, properties, and records are unchanged.
    {
        let g = state.inner.lock().unwrap();
        let src_rev = g.models.values().find(|m| m.has_cylinder).unwrap().revision;
        assert_eq!(src_rev, 1);
        assert_eq!(g.files.get(copy_path).unwrap().revision, 2);
    }
    let (hdr_after, stream_after) = read_records_raw(cyl_res.token).unwrap();
    assert_eq!(hdr_after.stream_sha256, hdr_before.stream_sha256);
    assert_eq!(stream_after, stream_before);

    // Reopen written copy independently and verify literal cylinder payload survived.
    let (rc_copy, copy_res) = open_raw(copy_path, &backend);
    assert_eq!(rc_copy, OK);
    let (copy_hdr, copy_stream) = read_records_raw(copy_res.token).unwrap();
    assert_eq!(copy_hdr.object_count, 1);
    let copy_parsed = parse(&copy_stream).unwrap();
    assert_eq!(
        copy_parsed.objects[0].fields[6],
        <[u8; 32]>::from(Sha256::digest(b"ON_Brep(faces=3:plane,plane,cylinder)"))
    );
    assert_eq!(
        copy_parsed.document[0].fields[1],
        <[u8; 32]>::from(Sha256::digest(b"properties-rev-2"))
    );

    assert_eq!(narwhal_owned_mirror_facade_close_v1(copy_res.token), OK);
    assert_eq!(narwhal_owned_mirror_facade_close_v1(cyl_res.token), OK);
}

#[test]
fn owner_close_with_read_lease_rejects_new_reads_finishes_existing_and_drains_on_final_release() {
    let _guard = serial();
    let state = LockedState::new();
    let backend = make_backend(&state);

    let (rc, res) = open_raw("cylinder.3dm", &backend);
    assert_eq!(rc, OK);
    let owner = res.token;

    let (r1, lease1) = retain_raw(owner);
    let (r2, lease2) = retain_raw(owner);
    assert_eq!(r1, OK);
    assert_eq!(r2, OK);
    assert_ne!(lease1.lease_token, lease2.lease_token);

    // Owner close with active leases returns BUSY and keeps the SDK model alive.
    assert_eq!(narwhal_owned_mirror_facade_close_v1(owner), BUSY);
    assert_eq!(
        state
            .inner
            .lock()
            .unwrap()
            .destroy_calls
            .load(Ordering::SeqCst),
        0
    );

    // New acquisitions, owner reads, and owner writes are rejected with CLOSED.
    let (rr, rr_out) = retain_raw(owner);
    assert_eq!(rr, CLOSED);
    assert_eq!(rr_out.lease_token, 0xDEAD_BEEF);
    assert_eq!(read_records_raw(owner).unwrap_err(), CLOSED);
    let copy_path = "blocked.3dm";
    let wreq = WriteCopyRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<WriteCopyRequestV1>() as u32,
        token: owner,
        path: copy_path.as_ptr(),
        path_len: copy_path.len() as u64,
        archive_path: null(),
        archive_path_len: 0,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_write_copy_v1(&wreq) },
        CLOSED
    );

    // Existing read leases still succeed.
    let (h1, s1) = read_records_raw(lease1.lease_token).unwrap();
    let (h2, s2) = read_records_raw(lease2.lease_token).unwrap();
    assert_eq!(h1.stream_sha256, h2.stream_sha256);
    assert_eq!(s1, build_stream(1, true));
    assert_eq!(s2, s1);

    // Releasing first lease keeps model alive (second lease still active).
    assert_eq!(narwhal_owned_mirror_facade_close_v1(lease1.lease_token), OK);
    assert_eq!(
        narwhal_owned_mirror_facade_close_v1(lease1.lease_token),
        STALE
    );
    assert_eq!(
        state
            .inner
            .lock()
            .unwrap()
            .destroy_calls
            .load(Ordering::SeqCst),
        0
    );
    assert_eq!(narwhal_owned_mirror_facade_close_v1(owner), BUSY);

    // Final release drains and frees the SDK model.
    assert_eq!(narwhal_owned_mirror_facade_close_v1(lease2.lease_token), OK);
    assert_eq!(
        state
            .inner
            .lock()
            .unwrap()
            .destroy_calls
            .load(Ordering::SeqCst),
        1
    );
    assert_eq!(narwhal_owned_mirror_facade_close_v1(owner), STALE);
    assert_eq!(read_records_raw(lease2.lease_token).unwrap_err(), STALE);
}

#[test]
fn concurrent_in_flight_read_drains_outside_rust_lock_on_owner_close() {
    let _guard = serial();
    let state = LockedState::new();
    let barrier = Arc::new(ReadBarrier::new());
    state.inner.lock().unwrap().barrier = Some(barrier.clone());
    let backend = make_backend(&state);

    let (rc, res) = open_raw("cylinder.3dm", &backend);
    assert_eq!(rc, OK);
    let owner = res.token;

    let reader = std::thread::spawn(move || {
        let mut buf = vec![0u8; 4096];
        let mut written = 0u64;
        let req = RecordsRequestV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<RecordsRequestV1>() as u32,
            token: owner,
            flags: 0,
            output: buf.as_mut_ptr(),
            capacity: buf.len() as u64,
            required_len: &mut written,
        };
        let rc = unsafe { narwhal_owned_mirror_facade_records_v1(&req) };
        (rc, buf, written)
    });
    barrier.wait_entered();

    // While Thread A is blocked inside backend.read_records, owner close must NOT deadlock
    // and must return BUSY without destroying the SDK model yet.
    assert_eq!(narwhal_owned_mirror_facade_close_v1(owner), BUSY);
    assert_eq!(
        state
            .inner
            .lock()
            .unwrap()
            .destroy_calls
            .load(Ordering::SeqCst),
        0
    );
    assert_eq!(read_records_raw(owner).unwrap_err(), CLOSED);

    barrier.allow_finish();
    let (read_rc, buf, written) = reader.join().unwrap();
    assert_eq!(read_rc, OK);
    let expected = build_stream(1, true);
    assert_eq!(written as usize, RECORDS_HEADER_SIZE + expected.len());
    assert_eq!(
        &buf[RECORDS_HEADER_SIZE..written as usize],
        expected.as_slice()
    );
    assert_eq!(
        state
            .inner
            .lock()
            .unwrap()
            .destroy_calls
            .load(Ordering::SeqCst),
        1
    );
    assert_eq!(narwhal_owned_mirror_facade_close_v1(owner), STALE);
}

#[test]
fn reused_slot_rejects_stale_owner_and_lease_tokens() {
    let _guard = serial();
    let state = LockedState::new();
    let backend = make_backend(&state);

    let (rc1, res1) = open_raw("empty.3dm", &backend);
    assert_eq!(rc1, OK);
    let (rl1, lease1) = retain_raw(res1.token);
    assert_eq!(rl1, OK);
    assert_eq!(narwhal_owned_mirror_facade_close_v1(lease1.lease_token), OK);
    assert_eq!(narwhal_owned_mirror_facade_close_v1(res1.token), OK);

    // Reopen a DIFFERENT model; slot 0 (or same slot) is reused with a new generation.
    let (rc2, res2) = open_raw("cylinder.3dm", &backend);
    assert_eq!(rc2, OK);
    assert_eq!(
        res2.token & 0xFFFF,
        res1.token & 0xFFFF,
        "expected slot reuse"
    );
    assert_ne!(res2.generation, res1.generation);

    // Stale owner and lease tokens MUST NOT resolve the new model or close it.
    assert_eq!(read_records_raw(res1.token).unwrap_err(), STALE);
    assert_eq!(read_records_raw(lease1.lease_token).unwrap_err(), STALE);
    assert_eq!(retain_raw(res1.token).0, STALE);
    assert_eq!(narwhal_owned_mirror_facade_close_v1(res1.token), STALE);
    assert_eq!(
        narwhal_owned_mirror_facade_close_v1(lease1.lease_token),
        STALE
    );
    let copy_path = "should_not_write.3dm";
    let wreq = WriteCopyRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<WriteCopyRequestV1>() as u32,
        token: res1.token,
        path: copy_path.as_ptr(),
        path_len: copy_path.len() as u64,
        archive_path: null(),
        archive_path_len: 0,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_write_copy_v1(&wreq) },
        STALE
    );

    // The live token still resolves cylinder.3dm untouched.
    let (hdr2, stream2) = read_records_raw(res2.token).unwrap();
    assert_eq!(hdr2.object_count, 1);
    assert_eq!(stream2, build_stream(1, true));
    assert_eq!(narwhal_owned_mirror_facade_close_v1(res2.token), OK);
}

#[test]
fn malformed_abi_version_size_reserved_aliasing_utf8_and_bounds_leave_outputs_untouched() {
    let _guard = serial();
    let state = LockedState::new();
    let backend = make_backend(&state);
    let valid_path = "empty.3dm";

    // Wrong ABI version -> VERSION_MISMATCH, result untouched.
    let mut bad_res = OpenResultV1 {
        abi_version: 0x11,
        record_size: 0x22,
        token: 0x33,
        generation: 0x44,
        model_uuid: [0x55; 16],
    };
    let bad_ver_req = OpenRequestV1 {
        abi_version: 2,
        record_size: size_of::<OpenRequestV1>() as u32,
        path: valid_path.as_ptr(),
        path_len: valid_path.len() as u64,
        backend: &backend,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_open_v1(&bad_ver_req, &mut bad_res) },
        VERSION_MISMATCH
    );
    assert_eq!(bad_res.token, 0x33);

    // Wrong record_size -> MALFORMED, result untouched.
    let bad_size_req = OpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: 8,
        path: valid_path.as_ptr(),
        path_len: valid_path.len() as u64,
        backend: &backend,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_open_v1(&bad_size_req, &mut bad_res) },
        MALFORMED
    );
    assert_eq!(bad_res.token, 0x33);

    // Nonzero reserved -> MALFORMED.
    let bad_reserved_req = OpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<OpenRequestV1>() as u32,
        path: valid_path.as_ptr(),
        path_len: valid_path.len() as u64,
        backend: &backend,
        reserved: 1,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_open_v1(&bad_reserved_req, &mut bad_res) },
        MALFORMED
    );

    // Empty / invalid UTF-8 / embedded NUL / oversized paths.
    for (p, expected) in [
        (b"".as_slice(), MALFORMED),
        (b"bad\x00.3dm".as_slice(), MALFORMED),
        (b"\xFF\xFE.3dm".as_slice(), MALFORMED),
    ] {
        let req = OpenRequestV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<OpenRequestV1>() as u32,
            path: p.as_ptr(),
            path_len: p.len() as u64,
            backend: &backend,
            reserved: 0,
        };
        assert_eq!(
            unsafe { narwhal_owned_mirror_facade_open_v1(&req, &mut bad_res) },
            expected
        );
    }
    let long_path = vec![b'a'; MAX_PATH_BYTES + 1];
    let long_req = OpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<OpenRequestV1>() as u32,
        path: long_path.as_ptr(),
        path_len: long_path.len() as u64,
        backend: &backend,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_open_v1(&long_req, &mut bad_res) },
        LIMIT
    );

    // Null & aliased pointers.
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_open_v1(null(), &mut bad_res) },
        MALFORMED
    );
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_open_v1(&bad_ver_req, null_mut()) },
        MALFORMED
    );

    let (rc, res) = open_raw("empty.3dm", &backend);
    assert_eq!(rc, OK);
    let (_rl, lease) = retain_raw(res.token);

    // Token 0 is always STALE; lease token cannot retain or write_copy.
    assert_eq!(narwhal_owned_mirror_facade_close_v1(0), STALE);
    assert_eq!(retain_raw(0).0, STALE);
    assert_eq!(retain_raw(lease.lease_token).0, MALFORMED);
    let dest = "out.3dm";
    let w_lease = WriteCopyRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<WriteCopyRequestV1>() as u32,
        token: lease.lease_token,
        path: dest.as_ptr(),
        path_len: dest.len() as u64,
        archive_path: null(),
        archive_path_len: 0,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_write_copy_v1(&w_lease) },
        MALFORMED
    );

    // Records: output == null with capacity > 0, aliased required_len/output, nonzero flags.
    let mut required = 777u64;
    let null_out = RecordsRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<RecordsRequestV1>() as u32,
        token: res.token,
        flags: 0,
        output: null_mut(),
        capacity: 16,
        required_len: &mut required,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_records_v1(&null_out) },
        MALFORMED
    );
    assert_eq!(required, 777);

    #[repr(align(8))]
    struct AlignedBuf([u8; 256]);
    let mut aliased = AlignedBuf([0xA5u8; 256]);
    let aliased_req = RecordsRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<RecordsRequestV1>() as u32,
        token: res.token,
        flags: 0,
        output: aliased.0.as_mut_ptr(),
        capacity: aliased.0.len() as u64,
        required_len: aliased.0.as_mut_ptr().cast::<u64>(),
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_records_v1(&aliased_req) },
        MALFORMED
    );
    assert!(aliased.0.iter().all(|&b| b == 0xA5));

    // Corrupt NWMRC01 stream from backend -> FAILED, output untouched.
    state
        .inner
        .lock()
        .unwrap()
        .corrupt_stream
        .store(true, Ordering::SeqCst);
    let mut out_corrupt = [0xA5u8; 512];
    let mut req_corrupt_len = 888u64;
    let req_corrupt = RecordsRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<RecordsRequestV1>() as u32,
        token: res.token,
        flags: 0,
        output: out_corrupt.as_mut_ptr(),
        capacity: out_corrupt.len() as u64,
        required_len: &mut req_corrupt_len,
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_records_v1(&req_corrupt) },
        FAILED
    );
    assert_eq!(req_corrupt_len, 888);
    assert!(out_corrupt.iter().all(|&b| b == 0xA5));

    assert_eq!(narwhal_owned_mirror_facade_close_v1(lease.lease_token), OK);
    assert_eq!(narwhal_owned_mirror_facade_close_v1(res.token), OK);
}

#[test]
fn safe_rust_wrapper_lifecycle_and_drop_drain() {
    let _guard = serial();
    let state = LockedState::new();
    let facade = unsafe { OwnedMirrorFacade::with_backend(make_backend(&state)) };

    let mut handle = facade.open("cylinder.3dm").unwrap();
    let lease = handle.retain().unwrap();
    let rec = handle.records().unwrap();
    assert_eq!(rec.header.object_count, 1);
    assert_eq!(rec.stream, build_stream(1, true));

    handle.write_copy("safe_copy.3dm", None).unwrap();
    assert_eq!(handle.close(), Err(FacadeStatus::Busy));
    assert_eq!(handle.records().unwrap_err(), FacadeStatus::Closed);

    // Existing lease finishes and Drop drains the underlying SDK model.
    assert_eq!(lease.records().unwrap().stream, build_stream(1, true));
    assert_eq!(
        state
            .inner
            .lock()
            .unwrap()
            .destroy_calls
            .load(Ordering::SeqCst),
        0
    );
    drop(lease);
    assert_eq!(
        state
            .inner
            .lock()
            .unwrap()
            .destroy_calls
            .load(Ordering::SeqCst),
        1
    );
}

#[test]
fn unavailable_default_backend_and_slot_capacity_limits_refuse_cleanly() {
    let _guard = serial();
    assert_eq!(unsafe { nwm_owned_mirror_register_backend(null()) }, OK);
    let path = "empty.3dm";
    let req = OpenRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<OpenRequestV1>() as u32,
        path: path.as_ptr(),
        path_len: path.len() as u64,
        backend: null(),
        reserved: 0,
    };
    let mut res = OpenResultV1 {
        abi_version: 0,
        record_size: 0,
        token: 999,
        generation: 0,
        model_uuid: [0xA5; 16],
    };
    assert_eq!(
        unsafe { narwhal_owned_mirror_facade_open_v1(&req, &mut res) },
        UNAVAILABLE
    );
    assert_eq!(res.token, 999);

    let state = LockedState::new();
    let backend = make_backend(&state);
    let mut tokens = Vec::with_capacity(MAX_MIRRORS);
    for _ in 0..MAX_MIRRORS {
        let (rc, r) = open_raw("empty.3dm", &backend);
        assert_eq!(rc, OK);
        tokens.push(r.token);
    }
    let (rc_full, res_full) = open_raw("empty.3dm", &backend);
    assert_eq!(rc_full, LIMIT);
    assert_eq!(res_full.token, 0xDEAD_BEEF);

    // Close one slot and confirm a new open reuses it cleanly.
    let freed = tokens.remove(0);
    assert_eq!(narwhal_owned_mirror_facade_close_v1(freed), OK);
    let (rc_reused, res_reused) = open_raw("cylinder.3dm", &backend);
    assert_eq!(rc_reused, OK);
    assert_eq!(res_reused.token & 0xFFFF, freed & 0xFFFF);
    assert_eq!(narwhal_owned_mirror_facade_close_v1(res_reused.token), OK);
    for t in tokens {
        assert_eq!(narwhal_owned_mirror_facade_close_v1(t), OK);
    }
}
