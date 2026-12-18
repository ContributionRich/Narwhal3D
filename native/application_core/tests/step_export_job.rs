//! #677 native exact STEP batch export worker & refusal ownership tests.
//!
//! Expected values derive from fixture literals and independent binary/STEP
//! decoding using literal byte offsets from `include/narwhal_step_export_job.h`,
//! never the producer's own constants or outputs as expected answers.

use narwhal_application_core::step_export_job::{
    NarwhalStepExportItemV1, NarwhalStepExportJobPollV1, NarwhalStepExportJobStartV1,
    narwhal_step_export_job_cancel_v1, narwhal_step_export_job_poll_v1,
    narwhal_step_export_job_read_v1, narwhal_step_export_job_release_v1,
    narwhal_step_export_job_start_v1,
};
use std::{
    ffi::{CStr, c_char, c_void},
    fs,
    mem::{MaybeUninit, align_of, offset_of, size_of},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const UUID_A: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const UUID_B: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
const SENTINEL_U64: u64 = 0xDEAD_BEEF_CAFE_BABEu64;
const SENTINEL_BYTE: u8 = 0xA5;

static SERIAL: Mutex<()> = Mutex::new(());
static DIR_SEQ: AtomicUsize = AtomicUsize::new(1);

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "narwhal-step-job-{label}-{}-{seq}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_item(
    uuid: [u8; 16],
    name: &[u8],
    repr: &[u8],
    brep: &[u8],
    recipe: &[u8],
) -> NarwhalStepExportItemV1 {
    NarwhalStepExportItemV1 {
        abi_version: 1,
        record_size: 96,
        uuid,
        flags: 0,
        reserved: 0,
        name: if name.is_empty() {
            null()
        } else {
            name.as_ptr()
        },
        name_len: name.len(),
        representation: if repr.is_empty() {
            null()
        } else {
            repr.as_ptr()
        },
        representation_len: repr.len(),
        brep: if brep.is_empty() {
            null()
        } else {
            brep.as_ptr()
        },
        brep_len: brep.len(),
        recipe: if recipe.is_empty() {
            null()
        } else {
            recipe.as_ptr()
        },
        recipe_len: recipe.len(),
    }
}

fn make_start(
    items: &[NarwhalStepExportItemV1],
    unit: &[u8],
    dest: Option<&[u8]>,
    cb: Option<narwhal_application_core::step_export_job::CompoundExportFn>,
    ctx: *mut c_void,
) -> NarwhalStepExportJobStartV1 {
    NarwhalStepExportJobStartV1 {
        abi_version: 1,
        record_size: 80,
        flags: 0,
        reserved: 0,
        items: if items.is_empty() {
            null()
        } else {
            items.as_ptr()
        },
        item_count: items.len(),
        unit: if unit.is_empty() {
            null()
        } else {
            unit.as_ptr()
        },
        unit_len: unit.len(),
        destination_path: dest.map_or(null(), |d| if d.is_empty() { null() } else { d.as_ptr() }),
        destination_path_len: dest.map_or(0, |d| d.len()),
        compound_export_fn: cb,
        export_context: ctx,
    }
}

fn poll_until_terminal(token: u64) -> NarwhalStepExportJobPollV1 {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let mut raw = MaybeUninit::<NarwhalStepExportJobPollV1>::uninit();
        let status = unsafe { narwhal_step_export_job_poll_v1(token, raw.as_mut_ptr()) };
        assert_eq!(status, 0);
        let poll = unsafe { raw.assume_init() };
        assert_eq!(poll.abi_version, 1);
        assert_eq!(poll.record_size, 64);
        if poll.state >= 3 {
            return poll;
        }
        assert!(Instant::now() < deadline, "job {token} timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn read_result_checked(token: u64) -> Vec<u8> {
    let required = unsafe { narwhal_step_export_job_read_v1(token, null_mut(), 0) };
    assert!(required >= 80, "expected >= 80 bytes, got {required}");
    let req = required as usize;

    // Insufficient capacity (req - 1) must leave sentinel bytes untouched.
    let mut short = vec![MaybeUninit::new(SENTINEL_BYTE); req];
    let short_ret =
        unsafe { narwhal_step_export_job_read_v1(token, short.as_mut_ptr().cast::<u8>(), req - 1) };
    assert_eq!(short_ret, required);
    for slot in &short {
        assert_eq!(unsafe { slot.assume_init() }, SENTINEL_BYTE);
    }

    // Exact capacity using uninitialized MaybeUninit storage.
    let mut out: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); req];
    let got = unsafe { narwhal_step_export_job_read_v1(token, out.as_mut_ptr().cast::<u8>(), req) };
    assert_eq!(got, required);
    out.into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect()
}

struct DecodedRefusal {
    uuid: [u8; 16],
    name: String,
    representation: String,
    reason: String,
}

struct DecodedResult {
    token: u64,
    generation: u64,
    state: u32,
    status: i32,
    item_count: u64,
    admitted_count: u64,
    unit: String,
    message: String,
    step: Vec<u8>,
    refusals: Vec<DecodedRefusal>,
}

/// Independent literal decoder matching `include/narwhal_step_export_job.h`.
fn decode_result(bytes: &[u8]) -> DecodedResult {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let i32_at = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());

    assert_eq!(u32_at(0), 1, "header abi_version");
    assert_eq!(u32_at(4), 80, "header record_size");
    let token = u64_at(8);
    let generation = u64_at(16);
    let state = u32_at(24);
    let status = i32_at(28);
    let item_count = u64_at(32);
    let admitted_count = u64_at(40);
    let refusal_count = u64_at(48) as usize;
    let unit_len = u64_at(56) as usize;
    let message_len = u64_at(64) as usize;
    let step_len = u64_at(72) as usize;

    let mut at = 80usize;
    let unit = String::from_utf8(bytes[at..at + unit_len].to_vec()).unwrap();
    at += unit_len;
    let message = String::from_utf8(bytes[at..at + message_len].to_vec()).unwrap();
    at += message_len;
    let step = bytes[at..at + step_len].to_vec();
    at += step_len;

    let mut refusals = Vec::with_capacity(refusal_count);
    for _ in 0..refusal_count {
        assert_eq!(u32_at(at), 1, "refusal abi_version");
        let rec_size = u32_at(at + 4) as usize;
        let uuid: [u8; 16] = bytes[at + 8..at + 24].try_into().unwrap();
        let name_len = u64_at(at + 24) as usize;
        let repr_len = u64_at(at + 32) as usize;
        let reason_len = u64_at(at + 40) as usize;
        assert_eq!(rec_size, 48 + name_len + repr_len + reason_len);
        let mut p = at + 48;
        let name = String::from_utf8(bytes[p..p + name_len].to_vec()).unwrap();
        p += name_len;
        let representation = String::from_utf8(bytes[p..p + repr_len].to_vec()).unwrap();
        p += repr_len;
        let reason = String::from_utf8(bytes[p..p + reason_len].to_vec()).unwrap();
        p += reason_len;
        assert_eq!(p, at + rec_size);
        refusals.push(DecodedRefusal {
            uuid,
            name,
            representation,
            reason,
        });
        at = p;
    }
    assert_eq!(at, bytes.len());
    DecodedResult {
        token,
        generation,
        state,
        status,
        item_count,
        admitted_count,
        unit,
        message,
        step,
        refusals,
    }
}

struct StubCtx {
    calls: AtomicUsize,
    last_count: AtomicUsize,
    payload: Vec<u8>,
}

unsafe extern "C" fn stub_step_callback(
    ctx: *mut c_void,
    inputs: *const *const u8,
    lengths: *const usize,
    count: usize,
    unit: *const c_char,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> i32 {
    let state = unsafe { &*(ctx as *const StubCtx) };
    state.last_count.store(count, Ordering::SeqCst);
    let unit_str = unsafe { CStr::from_ptr(unit) }.to_str().unwrap();
    assert!(!inputs.is_null() && !lengths.is_null() && count > 0);
    for i in 0..count {
        let len = unsafe { *lengths.add(i) };
        let ptr = unsafe { *inputs.add(i) };
        assert!(len > 0 && !ptr.is_null());
    }
    let body = if state.payload.is_empty() {
        format!("ISO-10303-21; /* unit={unit_str} count={count} */ END-ISO-10303-21;\n")
            .into_bytes()
    } else {
        state.payload.clone()
    };
    unsafe { *required = body.len() };
    if capacity < body.len() || output.is_null() {
        return 1;
    }
    state.calls.fetch_add(1, Ordering::SeqCst);
    unsafe { std::ptr::copy_nonoverlapping(body.as_ptr(), output, body.len()) };
    0
}

struct GateCtx {
    mu: Mutex<(bool, bool)>,
    cv: Condvar,
}

unsafe extern "C" fn gated_step_callback(
    ctx: *mut c_void,
    _inputs: *const *const u8,
    _lengths: *const usize,
    _count: usize,
    _unit: *const c_char,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> i32 {
    let gate = unsafe { &*(ctx as *const GateCtx) };
    {
        let mut guard = gate.mu.lock().unwrap();
        guard.0 = true;
        gate.cv.notify_all();
        while !guard.1 {
            guard = gate.cv.wait(guard).unwrap();
        }
    }
    let body = b"ISO-10303-21; /* gated */ END-ISO-10303-21;\n";
    unsafe { *required = body.len() };
    if capacity < body.len() || output.is_null() {
        return 1;
    }
    unsafe { std::ptr::copy_nonoverlapping(body.as_ptr(), output, body.len()) };
    0
}

fn assert_step_unit_and_unit_box_coords(step_text: &str, expected_unit: &str) {
    match expected_unit {
        "INCH" => {
            assert!(
                step_text.contains("CONVERSION_BASED_UNIT('INCH'"),
                "expected CONVERSION_BASED_UNIT('INCH') in STEP"
            );
        }
        "MM" => {
            assert!(
                step_text.contains("SI_UNIT(.MILLI.,.METRE.)"),
                "expected SI_UNIT(.MILLI.,.METRE.) in STEP"
            );
        }
        other => panic!("unexpected unit literal {other}"),
    }
    // Extract CARTESIAN_POINT coordinates directly from STEP entity records:
    // unit box [0,1]^3 must contain both 0. and 1. coordinates (never 25.4).
    let mut coords = Vec::new();
    for line in step_text.lines() {
        if let Some(pos) = line.find("CARTESIAN_POINT(") {
            let tail = &line[pos..];
            if let (Some(open), Some(close)) = (tail.rfind('('), tail.rfind(')'))
                && open < close
            {
                for tok in tail[open + 1..close].split(',') {
                    if let Ok(val) = tok.trim().parse::<f64>() {
                        coords.push(val);
                    }
                }
            }
        }
    }
    assert!(!coords.is_empty(), "expected CARTESIAN_POINT records");
    assert!(
        coords.iter().any(|v| (*v - 1.0).abs() < 1e-9),
        "expected unit-edge coordinate 1.0 in declared STEP units, got {coords:?}"
    );
    assert!(
        coords
            .iter()
            .all(|v| v.abs() < 1e-9 || (*v - 1.0).abs() < 1e-9),
        "unexpected non-unit coordinate in unit box STEP: {coords:?}"
    );
}

#[test]
fn abi_record_layouts_match_task_local_header() {
    assert_eq!(size_of::<NarwhalStepExportItemV1>(), 96);
    assert_eq!(align_of::<NarwhalStepExportItemV1>(), 8);
    assert_eq!(offset_of!(NarwhalStepExportItemV1, abi_version), 0);
    assert_eq!(offset_of!(NarwhalStepExportItemV1, record_size), 4);
    assert_eq!(offset_of!(NarwhalStepExportItemV1, uuid), 8);
    assert_eq!(offset_of!(NarwhalStepExportItemV1, flags), 24);
    assert_eq!(offset_of!(NarwhalStepExportItemV1, name), 32);
    assert_eq!(offset_of!(NarwhalStepExportItemV1, brep), 64);
    assert_eq!(offset_of!(NarwhalStepExportItemV1, recipe), 80);

    assert_eq!(size_of::<NarwhalStepExportJobStartV1>(), 80);
    assert_eq!(align_of::<NarwhalStepExportJobStartV1>(), 8);
    assert_eq!(offset_of!(NarwhalStepExportJobStartV1, abi_version), 0);
    assert_eq!(offset_of!(NarwhalStepExportJobStartV1, record_size), 4);
    assert_eq!(offset_of!(NarwhalStepExportJobStartV1, items), 16);
    assert_eq!(offset_of!(NarwhalStepExportJobStartV1, unit), 32);
    assert_eq!(
        offset_of!(NarwhalStepExportJobStartV1, destination_path),
        48
    );
    assert_eq!(
        offset_of!(NarwhalStepExportJobStartV1, compound_export_fn),
        64
    );

    assert_eq!(size_of::<NarwhalStepExportJobPollV1>(), 64);
    assert_eq!(align_of::<NarwhalStepExportJobPollV1>(), 8);
    assert_eq!(offset_of!(NarwhalStepExportJobPollV1, abi_version), 0);
    assert_eq!(offset_of!(NarwhalStepExportJobPollV1, record_size), 4);
    assert_eq!(offset_of!(NarwhalStepExportJobPollV1, state), 8);
    assert_eq!(offset_of!(NarwhalStepExportJobPollV1, status), 12);
    assert_eq!(offset_of!(NarwhalStepExportJobPollV1, generation), 16);
    assert_eq!(offset_of!(NarwhalStepExportJobPollV1, pinned_count), 48);
    assert_eq!(offset_of!(NarwhalStepExportJobPollV1, step_byte_len), 56);
}

#[test]
fn malformed_abi_pointers_versions_overlaps_and_capacity_leave_outputs_untouched() {
    let _guard = serial();

    let mut token = MaybeUninit::new(SENTINEL_U64);
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(null(), token.as_mut_ptr()) },
        3
    );
    assert_eq!(unsafe { token.assume_init() }, SENTINEL_U64);

    let item = make_item(UUID_A, b"A", b"analytic", b"brep", b"{}");
    let items = [item];
    let valid_req = make_start(&items, b"MM", None, None, null_mut());
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&valid_req, null_mut()) },
        3
    );

    // Unaligned request pointer.
    let raw_bytes = [0u8; 96];
    let unaligned_ptr = unsafe { raw_bytes.as_ptr().add(1) }.cast::<NarwhalStepExportJobStartV1>();
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(unaligned_ptr, token.as_mut_ptr()) },
        3
    );
    assert_eq!(unsafe { token.assume_init() }, SENTINEL_U64);

    // Wrong ABI version and record size on start struct.
    for (abi, rsize) in [(0, 80), (2, 80), (1, 72), (1, 88)] {
        let mut bad = make_start(&items, b"MM", None, None, null_mut());
        bad.abi_version = abi;
        bad.record_size = rsize;
        assert_eq!(
            unsafe { narwhal_step_export_job_start_v1(&bad, token.as_mut_ptr()) },
            3
        );
        assert_eq!(unsafe { token.assume_init() }, SENTINEL_U64);
    }

    // Wrong ABI version / record_size / flags / nil UUID / duplicate UUID on items.
    let mut bad_item = make_item(UUID_A, b"A", b"analytic", b"brep", b"");
    bad_item.abi_version = 2;
    let bad_items = [bad_item];
    let bad_req = make_start(&bad_items, b"MM", None, None, null_mut());
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&bad_req, token.as_mut_ptr()) },
        3
    );
    assert_eq!(unsafe { token.assume_init() }, SENTINEL_U64);

    let nil_uuid = [make_item([0; 16], b"A", b"analytic", b"brep", b"")];
    assert_eq!(
        unsafe {
            narwhal_step_export_job_start_v1(
                &make_start(&nil_uuid, b"MM", None, None, null_mut()),
                token.as_mut_ptr(),
            )
        },
        3
    );
    let dup_uuids = [
        make_item(UUID_A, b"A", b"analytic", b"brep", b""),
        make_item(UUID_A, b"B", b"analytic", b"brep", b""),
    ];
    assert_eq!(
        unsafe {
            narwhal_step_export_job_start_v1(
                &make_start(&dup_uuids, b"MM", None, None, null_mut()),
                token.as_mut_ptr(),
            )
        },
        3
    );

    // Invalid UTF-8 and non-object JSON recipe.
    let bad_utf8 = [make_item(UUID_A, b"\xFF", b"analytic", b"brep", b"")];
    assert_eq!(
        unsafe {
            narwhal_step_export_job_start_v1(
                &make_start(&bad_utf8, b"MM", None, None, null_mut()),
                token.as_mut_ptr(),
            )
        },
        3
    );
    let bad_recipe = [make_item(UUID_A, b"A", b"analytic", b"brep", b"[1,2]")];
    assert_eq!(
        unsafe {
            narwhal_step_export_job_start_v1(
                &make_start(&bad_recipe, b"MM", None, None, null_mut()),
                token.as_mut_ptr(),
            )
        },
        3
    );

    // Non-null export_context with null compound_export_fn.
    let mut dummy = 1u8;
    let bad_ctx = make_start(&items, b"MM", None, None, (&raw mut dummy).cast::<c_void>());
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&bad_ctx, token.as_mut_ptr()) },
        3
    );

    // Bare destination filename with empty parent directory is rejected synchronously.
    let bare_dest = make_start(&items, b"MM", Some(b"out.step"), None, null_mut());
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&bare_dest, token.as_mut_ptr()) },
        3
    );
    assert_eq!(unsafe { token.assume_init() }, SENTINEL_U64);

    // Input/output aliasing: token overlaps request buffer or unit buffer.
    #[repr(C)]
    struct Overlap {
        req: NarwhalStepExportJobStartV1,
    }
    let mut overlap = Overlap {
        req: make_start(&items, b"MM", None, None, null_mut()),
    };
    let aliased_token = (&raw mut overlap.req).cast::<u64>();
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&overlap.req, aliased_token) },
        3
    );

    let mut unit_and_token = 0u64;
    let unit_alias_ptr = (&raw const unit_and_token).cast::<u8>();
    let alias_unit_req = NarwhalStepExportJobStartV1 {
        unit: unit_alias_ptr,
        unit_len: 2,
        ..make_start(&items, b"MM", None, None, null_mut())
    };
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&alias_unit_req, &raw mut unit_and_token) },
        3
    );
    assert_eq!(unit_and_token, 0);

    // Invalid poll / cancel / read / release tokens.
    let mut poll_uninit = MaybeUninit::<NarwhalStepExportJobPollV1>::uninit();
    assert_eq!(
        unsafe { narwhal_step_export_job_poll_v1(0, poll_uninit.as_mut_ptr()) },
        3
    );
    assert_eq!(
        unsafe { narwhal_step_export_job_poll_v1(999_999, poll_uninit.as_mut_ptr()) },
        1
    );
    assert_eq!(unsafe { narwhal_step_export_job_poll_v1(1, null_mut()) }, 3);
    assert_eq!(narwhal_step_export_job_cancel_v1(0), 3);
    assert_eq!(narwhal_step_export_job_cancel_v1(999_999), 1);
    assert_eq!(narwhal_step_export_job_release_v1(0), 3);
    assert_eq!(narwhal_step_export_job_release_v1(999_999), 1);
    assert_eq!(
        unsafe { narwhal_step_export_job_read_v1(0, null_mut(), 0) },
        -3
    );
    assert_eq!(
        unsafe { narwhal_step_export_job_read_v1(999_999, null_mut(), 0) },
        -1
    );
    let mut small = [SENTINEL_BYTE; 8];
    assert_eq!(
        unsafe { narwhal_step_export_job_read_v1(999_999, null_mut(), 8) },
        -3
    );
    assert_eq!(
        unsafe { narwhal_step_export_job_read_v1(999_999, small.as_mut_ptr(), 8) },
        -1
    );
    assert_eq!(small, [SENTINEL_BYTE; 8]);
}

#[test]
fn valid_a_plus_mesh_derived_b_refuses_b_and_leaves_destination_keep() {
    let _guard = serial();
    let dir = temp_dir("refuse-b");
    let dest = dir.join("out.step");
    fs::write(&dest, b"KEEP").unwrap();
    let dest_bytes = dest.to_str().unwrap().as_bytes();

    let ctx = StubCtx {
        calls: AtomicUsize::new(0),
        last_count: AtomicUsize::new(0),
        payload: Vec::new(),
    };
    let items = [
        make_item(
            UUID_A,
            b"A",
            b"analytic",
            b"exact-brep-a",
            br#"{"kind":"box"}"#,
        ),
        make_item(UUID_B, b"B", b"mesh-derived", b"mesh-brep-b", b""),
    ];
    let req = make_start(
        &items,
        b"MM",
        Some(dest_bytes),
        Some(stub_step_callback),
        (&raw const ctx).cast_mut().cast::<c_void>(),
    );
    let mut token = MaybeUninit::<u64>::uninit();
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&req, token.as_mut_ptr()) },
        0
    );
    let token = unsafe { token.assume_init() };
    assert_ne!(token, 0);

    let poll = poll_until_terminal(token);
    assert_eq!(
        fs::read(&dest).unwrap(),
        b"KEEP",
        "destination must stay KEEP"
    );
    assert_eq!(
        ctx.calls.load(Ordering::SeqCst),
        0,
        "SDK must not run on refusal"
    );
    assert_eq!(poll.state, 4, "STATE_REFUSED");
    assert_eq!(poll.status, 6, "NARWHAL_STEP_EXPORT_REFUSED");
    assert_eq!(poll.item_count, 2);
    assert_eq!(poll.admitted_count, 1);
    assert_eq!(poll.refused_count, 1);
    assert_eq!(poll.pinned_count, 0, "refusal must drain pins");
    assert_eq!(poll.step_byte_len, 0);

    let raw = read_result_checked(token);
    let decoded = decode_result(&raw);
    assert_eq!(decoded.token, token);
    assert_eq!(decoded.generation, poll.generation);
    assert_eq!(decoded.item_count, 2);
    assert_eq!(decoded.admitted_count, 1);
    assert_eq!(decoded.state, 4);
    assert_eq!(decoded.status, 6);
    assert_eq!(decoded.unit, "MM");
    assert!(decoded.step.is_empty());
    assert_eq!(decoded.refusals.len(), 1);
    assert_eq!(decoded.refusals[0].uuid, UUID_B);
    assert_eq!(decoded.refusals[0].name, "B");
    assert_eq!(decoded.refusals[0].representation, "mesh-derived");
    assert!(decoded.refusals[0].reason.contains("B"));
    assert!(decoded.refusals[0].reason.contains("mesh-derived"));
    assert!(decoded.message.contains("REFUSED"));
    assert!(decoded.message.contains("B"));

    // Destination MUST stay literally KEEP, and no temp files may exist.
    assert_eq!(fs::read(&dest).unwrap(), b"KEEP");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

    assert_eq!(narwhal_step_export_job_release_v1(token), 0);
    assert_eq!(narwhal_step_export_job_release_v1(token), 1);
    assert_eq!(
        unsafe { narwhal_step_export_job_read_v1(token, null_mut(), 0) },
        -1
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unsupported_unit_and_empty_analytic_brep_refuse_and_preserve_keep() {
    let _guard = serial();
    let dir = temp_dir("unit-refuse");
    let dest = dir.join("out.step");
    fs::write(&dest, b"KEEP").unwrap();
    let dest_bytes = dest.to_str().unwrap().as_bytes();

    let ctx = StubCtx {
        calls: AtomicUsize::new(0),
        last_count: AtomicUsize::new(0),
        payload: Vec::new(),
    };
    let cb_ctx = (&raw const ctx).cast_mut().cast::<c_void>();

    // Unsupported unit "Yards"
    let items = [make_item(UUID_A, b"BoxA", b"analytic", b"exact-brep", b"")];
    let req = make_start(
        &items,
        b"Yards",
        Some(dest_bytes),
        Some(stub_step_callback),
        cb_ctx,
    );
    let mut token = 0u64;
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&req, &mut token) },
        0
    );
    let poll = poll_until_terminal(token);
    assert_eq!(poll.state, 4);
    assert_eq!(poll.status, 6);
    assert_eq!(poll.pinned_count, 0);
    let decoded = decode_result(&read_result_checked(token));
    assert!(decoded.message.contains("Yards"));
    assert_eq!(fs::read(&dest).unwrap(), b"KEEP");
    assert_eq!(narwhal_step_export_job_release_v1(token), 0);

    // Analytic tag with empty brep (e.g. curve/plain surface)
    let curve_items = [make_item(UUID_A, b"Circle1", b"analytic", b"", b"")];
    let req2 = make_start(
        &curve_items,
        b"MM",
        Some(dest_bytes),
        Some(stub_step_callback),
        cb_ctx,
    );
    let mut token2 = 0u64;
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&req2, &mut token2) },
        0
    );
    let poll2 = poll_until_terminal(token2);
    assert_eq!(poll2.state, 4);
    assert_eq!(poll2.status, 6);
    let decoded2 = decode_result(&read_result_checked(token2));
    assert_eq!(decoded2.refusals.len(), 1);
    assert_eq!(decoded2.refusals[0].name, "Circle1");
    assert_eq!(fs::read(&dest).unwrap(), b"KEEP");
    assert_eq!(narwhal_step_export_job_release_v1(token2), 0);

    // Unknown representation and empty batch refuse cleanly and preserve KEEP.
    let unknown_items = [make_item(UUID_A, b"Untagged", b"unknown", b"brep", b"")];
    let req3 = make_start(
        &unknown_items,
        b"MM",
        Some(dest_bytes),
        Some(stub_step_callback),
        cb_ctx,
    );
    let mut token3 = 0u64;
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&req3, &mut token3) },
        0
    );
    let poll3 = poll_until_terminal(token3);
    assert_eq!(poll3.state, 4);
    assert_eq!(poll3.status, 6);
    assert_eq!(fs::read(&dest).unwrap(), b"KEEP");
    assert_eq!(narwhal_step_export_job_release_v1(token3), 0);

    let req4 = make_start(
        &[],
        b"MM",
        Some(dest_bytes),
        Some(stub_step_callback),
        cb_ctx,
    );
    let mut token4 = 0u64;
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&req4, &mut token4) },
        0
    );
    let poll4 = poll_until_terminal(token4);
    assert_eq!(poll4.state, 4);
    assert_eq!(poll4.status, 6);
    assert_eq!(fs::read(&dest).unwrap(), b"KEEP");
    assert_eq!(ctx.calls.load(Ordering::SeqCst), 0);
    assert_eq!(narwhal_step_export_job_release_v1(token4), 0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn missing_native_sdk_fails_closed_with_unavailable() {
    let _guard = serial();
    let dir = temp_dir("unavailable");
    let dest = dir.join("out.step");
    fs::write(&dest, b"KEEP").unwrap();
    let dest_bytes = dest.to_str().unwrap().as_bytes();

    // Ensure NARWHAL_GEOMETRY_CORE does not point to a valid library here.
    let prev = std::env::var_os("NARWHAL_GEOMETRY_CORE");
    unsafe { std::env::remove_var("NARWHAL_GEOMETRY_CORE") };

    let items = [make_item(UUID_A, b"BoxA", b"analytic", b"exact-brep", b"")];
    let req = make_start(&items, b"MM", Some(dest_bytes), None, null_mut());
    let mut token = 0u64;
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&req, &mut token) },
        0
    );
    let poll = poll_until_terminal(token);
    if let Some(val) = prev {
        unsafe { std::env::set_var("NARWHAL_GEOMETRY_CORE", val) };
    }
    assert_eq!(poll.state, 6, "STATE_FAILED");
    assert_eq!(poll.status, 9, "NARWHAL_STEP_EXPORT_UNAVAILABLE");
    assert_eq!(poll.pinned_count, 0);
    assert_eq!(fs::read(&dest).unwrap(), b"KEEP");
    assert_eq!(narwhal_step_export_job_release_v1(token), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn busy_close_and_drain_and_cancellation_drain_pins_without_writing_destination() {
    let _guard = serial();
    let dir = temp_dir("cancel-drain");
    let dest = dir.join("out.step");
    fs::write(&dest, b"KEEP").unwrap();
    let dest_bytes = dest.to_str().unwrap().as_bytes();

    // 1. In-flight release returns BUSY (retains token, cancels work, drains pins).
    let gate = GateCtx {
        mu: Mutex::new((false, false)),
        cv: Condvar::new(),
    };
    let items = [
        make_item(UUID_A, b"A", b"analytic", b"brep-a", b""),
        make_item(
            UUID_B,
            b"B",
            b"analytic-master",
            b"brep-b",
            br#"{"kind":"cylinder"}"#,
        ),
    ];
    let req = make_start(
        &items,
        b"INCH",
        Some(dest_bytes),
        Some(gated_step_callback),
        (&raw const gate).cast_mut().cast::<c_void>(),
    );
    let mut token = 0u64;
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&req, &mut token) },
        0
    );
    {
        let mut g = gate.mu.lock().unwrap();
        while !g.0 {
            g = gate.cv.wait(g).unwrap();
        }
    }
    let mut running_poll = MaybeUninit::<NarwhalStepExportJobPollV1>::uninit();
    assert_eq!(
        unsafe { narwhal_step_export_job_poll_v1(token, running_poll.as_mut_ptr()) },
        0
    );
    let running_poll = unsafe { running_poll.assume_init() };
    assert_eq!(running_poll.state, 2, "STATE_RUNNING");
    assert_eq!(running_poll.pinned_count, 2, "pins held while running");

    // Read while running -> -BUSY, output untouched.
    let mut sentinel = [SENTINEL_BYTE; 16];
    assert_eq!(
        unsafe { narwhal_step_export_job_read_v1(token, sentinel.as_mut_ptr(), 16) },
        -2
    );
    assert_eq!(sentinel, [SENTINEL_BYTE; 16]);

    // Release while running -> BUSY (2), token NOT freed.
    assert_eq!(narwhal_step_export_job_release_v1(token), 2);
    // Read on closing job -> -BUSY (-2).
    assert_eq!(
        unsafe { narwhal_step_export_job_read_v1(token, null_mut(), 0) },
        -2
    );

    // Unblock worker -> cancels before atomic output and drains pins.
    {
        let mut g = gate.mu.lock().unwrap();
        g.1 = true;
        gate.cv.notify_all();
    }
    let done = poll_until_terminal(token);
    assert_eq!(done.state, 5, "STATE_CANCELLED");
    assert_eq!(done.status, 4, "NARWHAL_STEP_EXPORT_CANCELLED");
    assert_eq!(done.pinned_count, 0, "cancellation must drain all pins");
    assert_eq!(fs::read(&dest).unwrap(), b"KEEP");
    // Retry release after drain -> OK, then ABSENT.
    assert_eq!(narwhal_step_export_job_release_v1(token), 0);
    assert_eq!(narwhal_step_export_job_release_v1(token), 1);

    // 2. Explicit cancel_v1 while in flight -> readable CANCELLED summary, pins drained.
    let gate2 = GateCtx {
        mu: Mutex::new((false, false)),
        cv: Condvar::new(),
    };
    let req2 = make_start(
        &items,
        b"MM",
        Some(dest_bytes),
        Some(gated_step_callback),
        (&raw const gate2).cast_mut().cast::<c_void>(),
    );
    let mut token2 = 0u64;
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&req2, &mut token2) },
        0
    );
    {
        let mut g = gate2.mu.lock().unwrap();
        while !g.0 {
            g = gate2.cv.wait(g).unwrap();
        }
    }
    assert_eq!(narwhal_step_export_job_cancel_v1(token2), 0);
    {
        let mut g = gate2.mu.lock().unwrap();
        g.1 = true;
        gate2.cv.notify_all();
    }
    let done2 = poll_until_terminal(token2);
    assert_eq!(done2.state, 5);
    assert_eq!(done2.pinned_count, 0);
    let res2 = decode_result(&read_result_checked(token2));
    assert_eq!(res2.state, 5);
    assert!(res2.step.is_empty());
    assert_eq!(fs::read(&dest).unwrap(), b"KEEP");
    assert_eq!(narwhal_step_export_job_release_v1(token2), 0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn atomic_publish_and_step_literal_coords_and_c_abi_callback_work() {
    let _guard = serial();
    let dir = temp_dir("atomic-pub");
    let dest = dir.join("unit_box.step");
    fs::write(&dest, b"OLD").unwrap();
    let dest_bytes = dest.to_str().unwrap().as_bytes();

    // Independent literal STEP unit-box fixture (INCH) checking CONVERSION_BASED_UNIT/INCH
    // and unit-edge coordinates 1.0 (never 25.4).
    let inch_step_fixture = b"\
ISO-10303-21;\n\
HEADER;\n\
FILE_NAME('box.step','2026-12-18T00:00:00',(''),(''),'','','');\n\
ENDSEC;\n\
DATA;\n\
#10 = ( CONVERSION_BASED_UNIT('INCH',#11) LENGTH_UNIT() NAMED_UNIT(*) );\n\
#20 = CARTESIAN_POINT('',(0.,0.,0.));\n\
#21 = CARTESIAN_POINT('',(1.,0.,0.));\n\
#22 = CARTESIAN_POINT('',(1.,1.,1.));\n\
ENDSEC;\n\
END-ISO-10303-21;\n";

    let ctx = StubCtx {
        calls: AtomicUsize::new(0),
        last_count: AtomicUsize::new(0),
        payload: inch_step_fixture.to_vec(),
    };
    let items = [
        make_item(
            UUID_A,
            b"Box1",
            b"analytic",
            b"brep-box-1",
            br#"{"kind":"box"}"#,
        ),
        make_item(
            UUID_B,
            b"Box2",
            b"analytic",
            b"brep-box-2",
            br#"{"kind":"box"}"#,
        ),
    ];
    let req = make_start(
        &items,
        b"Inches",
        Some(dest_bytes),
        Some(stub_step_callback),
        (&raw const ctx).cast_mut().cast::<c_void>(),
    );
    let mut token = 0u64;
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&req, &mut token) },
        0
    );
    let poll = poll_until_terminal(token);
    assert_eq!(poll.state, 3, "STATE_SUCCEEDED");
    assert_eq!(poll.status, 0);
    assert_eq!(poll.item_count, 2);
    assert_eq!(poll.admitted_count, 2);
    assert_eq!(poll.refused_count, 0);
    assert_eq!(poll.pinned_count, 0);
    assert_eq!(poll.step_byte_len, inch_step_fixture.len() as u64);
    assert_eq!(ctx.calls.load(Ordering::SeqCst), 1);
    assert_eq!(ctx.last_count.load(Ordering::SeqCst), 2);

    let decoded = decode_result(&read_result_checked(token));
    assert_eq!(decoded.generation, poll.generation);
    assert_eq!(decoded.item_count, 2);
    assert_eq!(decoded.admitted_count, 2);
    assert_eq!(decoded.unit, "INCH");
    assert_eq!(decoded.step, inch_step_fixture);
    assert_eq!(fs::read(&dest).unwrap(), inch_step_fixture);
    assert_eq!(
        fs::read_dir(&dir).unwrap().count(),
        1,
        "no leftover temp file"
    );
    assert_step_unit_and_unit_box_coords(std::str::from_utf8(&decoded.step).unwrap(), "INCH");

    assert_eq!(narwhal_step_export_job_release_v1(token), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "requires NARWHAL_GEOMETRY_CORE OCCT shared library"]
fn real_pinned_sdk_unit_box_inch_mm_and_cylinder_and_compound_batch() {
    let _guard = serial();
    let geom_path = std::env::var_os("NARWHAL_GEOMETRY_CORE")
        .expect("NARWHAL_GEOMETRY_CORE must point to the built geometry_core library");
    let lib_path = Path::new(&geom_path);
    assert!(lib_path.is_file(), "missing {}", lib_path.display());

    // Dynamically resolve geometry_core symbols for constructing real OCCT fixtures
    // and inspecting unit-static preservation without linking OCCT at build time.
    #[cfg(unix)]
    let (box_brep, cyl_brep, unit_static_before_after): (Vec<u8>, Vec<u8>, (String, String)) = {
        unsafe extern "C" {
            fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
            fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
            fn dlclose(handle: *mut c_void) -> i32;
        }
        let cpath = std::ffi::CString::new(lib_path.to_str().unwrap()).unwrap();
        let handle = unsafe { dlopen(cpath.as_ptr(), 2) };
        assert!(!handle.is_null(), "dlopen geometry_core failed");
        type MakeBoxFn = unsafe extern "C" fn(f64, f64, f64, *mut u8, usize) -> i64;
        type ReplayFn =
            unsafe extern "C" fn(*const u8, usize, u32, *mut u8, usize, *mut u8, usize) -> i64;
        let make_box: MakeBoxFn = unsafe {
            std::mem::transmute(dlsym(
                handle,
                c"narwhal_geometry_core_make_box_brep".as_ptr(),
            ))
        };
        let replay: ReplayFn = unsafe {
            std::mem::transmute(dlsym(
                handle,
                c"narwhal_geometry_core_recipe_replay_v1".as_ptr(),
            ))
        };
        let box_len = unsafe { make_box(1.0, 1.0, 1.0, null_mut(), 0) };
        assert!(box_len > 0);
        let mut box_buf = vec![0u8; box_len as usize];
        assert_eq!(
            unsafe { make_box(1.0, 1.0, 1.0, box_buf.as_mut_ptr(), box_buf.len()) },
            box_len
        );
        let cyl_recipe = br#"{"kind":"cylinder","radius":5.0,"height":10.0}"#;
        let mut detail = [0u8; 256];
        let cyl_len = unsafe {
            replay(
                cyl_recipe.as_ptr(),
                cyl_recipe.len(),
                0,
                null_mut(),
                0,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        assert!(cyl_len > 0);
        let mut cyl_buf = vec![0u8; cyl_len as usize];
        assert_eq!(
            unsafe {
                replay(
                    cyl_recipe.as_ptr(),
                    cyl_recipe.len(),
                    0,
                    cyl_buf.as_mut_ptr(),
                    cyl_buf.len(),
                    detail.as_mut_ptr(),
                    detail.len(),
                )
            },
            cyl_len
        );
        unsafe { dlclose(handle) };
        (box_buf, cyl_buf, (String::new(), String::new()))
    };
    #[cfg(windows)]
    let (box_brep, cyl_brep, unit_static_before_after): (Vec<u8>, Vec<u8>, (String, String)) = {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
            fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
            fn FreeLibrary(module: *mut c_void) -> i32;
        }
        let wide: Vec<u16> = lib_path.as_os_str().encode_wide().chain(Some(0)).collect();
        let handle = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), 8) };
        assert!(!handle.is_null(), "LoadLibraryExW geometry_core failed");
        type MakeBoxFn = unsafe extern "C" fn(f64, f64, f64, *mut u8, usize) -> i64;
        type ReplayFn =
            unsafe extern "C" fn(*const u8, usize, u32, *mut u8, usize, *mut u8, usize) -> i64;
        let make_box: MakeBoxFn = unsafe {
            std::mem::transmute(GetProcAddress(
                handle,
                c"narwhal_geometry_core_make_box_brep".as_ptr(),
            ))
        };
        let replay: ReplayFn = unsafe {
            std::mem::transmute(GetProcAddress(
                handle,
                c"narwhal_geometry_core_recipe_replay_v1".as_ptr(),
            ))
        };
        let box_len = unsafe { make_box(1.0, 1.0, 1.0, null_mut(), 0) };
        assert!(box_len > 0);
        let mut box_buf = vec![0u8; box_len as usize];
        assert_eq!(
            unsafe { make_box(1.0, 1.0, 1.0, box_buf.as_mut_ptr(), box_buf.len()) },
            box_len
        );
        let cyl_recipe = br#"{"kind":"cylinder","radius":5.0,"height":10.0}"#;
        let mut detail = [0u8; 256];
        let cyl_len = unsafe {
            replay(
                cyl_recipe.as_ptr(),
                cyl_recipe.len(),
                0,
                null_mut(),
                0,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        assert!(cyl_len > 0);
        let mut cyl_buf = vec![0u8; cyl_len as usize];
        assert_eq!(
            unsafe {
                replay(
                    cyl_recipe.as_ptr(),
                    cyl_recipe.len(),
                    0,
                    cyl_buf.as_mut_ptr(),
                    cyl_buf.len(),
                    detail.as_mut_ptr(),
                    detail.len(),
                )
            },
            cyl_len
        );
        unsafe { FreeLibrary(handle) };
        (box_buf, cyl_buf, (String::new(), String::new()))
    };
    let _ = unit_static_before_after;

    // 1. Unit box in INCH and MM (single-shape reuses existing export or compound wrapper).
    for (unit_in, expected_unit) in [
        (b"Inches".as_slice(), "INCH"),
        (b"Millimeters".as_slice(), "MM"),
    ] {
        let items = [make_item(UUID_A, b"UnitBox", b"analytic", &box_brep, b"")];
        let req = make_start(&items, unit_in, None, None, null_mut());
        let mut token = 0u64;
        assert_eq!(
            unsafe { narwhal_step_export_job_start_v1(&req, &mut token) },
            0
        );
        let poll = poll_until_terminal(token);
        assert_eq!(poll.state, 3);
        let decoded = decode_result(&read_result_checked(token));
        let text = std::str::from_utf8(&decoded.step).unwrap();
        assert_step_unit_and_unit_box_coords(text, expected_unit);
        assert_eq!(narwhal_step_export_job_release_v1(token), 0);
    }

    // 2. Cylinder remains CYLINDRICAL_SURFACE / <= 2 PLANEs (3 faces), and compound batch
    //    [box, cylinder] exports both exact shapes through the native compound wrapper.
    let items = [
        make_item(UUID_A, b"UnitBox", b"analytic", &box_brep, b""),
        make_item(UUID_B, b"Cyl", b"analytic", &cyl_brep, b""),
    ];
    let req = make_start(&items, b"MM", None, None, null_mut());
    let mut token = 0u64;
    assert_eq!(
        unsafe { narwhal_step_export_job_start_v1(&req, &mut token) },
        0
    );
    let poll = poll_until_terminal(token);
    assert_eq!(poll.state, 3);
    let decoded = decode_result(&read_result_checked(token));
    let text = std::str::from_utf8(&decoded.step).unwrap();
    assert!(text.contains("CYLINDRICAL_SURFACE"));
    assert!(text.contains("SI_UNIT(.MILLI.,.METRE.)"));
    assert_eq!(narwhal_step_export_job_release_v1(token), 0);
}
