//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! File-job admission and lifetime wrapper over owned `VectorRequestV1` records.
//!
//! OURS: Bounded async job admission, span freezing, generation-tagged `u64`
//! tokens, and close-and-drain (`ERR_BUSY` retain/retry) policy. Encoding reuses
//! `narwhal_pure_core_vector_encode_v1`, `vector_len_v1`, `vector_copy_v1`,
//! `vector_validate_v1`, and releases every successful `VectorEncodedV1`
//! handle exactly once via `narwhal_pure_core_vector_free_v1`.

use std::collections::HashMap;
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};

use crate::vector_export::{
    narwhal_pure_core_vector_copy_v1, narwhal_pure_core_vector_encode_v1,
    narwhal_pure_core_vector_free_v1, narwhal_pure_core_vector_len_v1,
    narwhal_pure_core_vector_validate_v1, VectorBytesV1, VectorDoublesV1, VectorEncodedV1,
    VectorFlagsV1, VectorIntsV1, VectorRequestV1,
};

pub const VECTOR_EXPORT_JOB_ABI_VERSION: u32 = 1;
pub const VECTOR_EXPORT_JOB_MAX_ACTIVE: usize = 64;

pub const FLAG_PERSPECTIVE: u32 = 1 << 0;
pub const FLAG_AI_ALIAS: u32 = 1 << 1;
const ALLOWED_FLAGS: u32 = FLAG_PERSPECTIVE | FLAG_AI_ALIAS;

pub const STATE_PENDING: u32 = 0;
pub const STATE_READY: u32 = 1;
pub const STATE_CANCELLED: u32 = 2;
pub const STATE_FAILED: u32 = 3;

pub const OK: i32 = 0;
pub const ERR_NULL: i32 = -1;
pub const ERR_INVALID: i32 = -2;
pub const ERR_CAPACITY: i32 = -3;
pub const ERR_NONFINITE: i32 = -4;
pub const ERR_UNIT: i32 = -5;
pub const ERR_DOCUMENT: i32 = -6;
pub const ERR_BUSY: i32 = -7;
pub const ERR_TOKEN: i32 = -8;
pub const ERR_PERSPECTIVE: i32 = -9;
pub const ERR_UNSUPPORTED_FORMAT: i32 = -10;
pub const ERR_EMPTY_SEGMENTS: i32 = -11;
pub const ERR_LIMIT: i32 = -12;
pub const ERR_INTERNAL: i32 = -13;

const MM_TO_PT: f64 = 72.0 / 25.4;
const VECTOR_MAX_BYTES: usize = 512 * 1024 * 1024;
const VECTOR_MAX_NAMES: usize = 64 * 1024 * 1024;
const VECTOR_MAX_UNIT: usize = 1_048_576;
const VECTOR_MAX_DIGITS: i32 = 4096;
const VECTOR_MAX_STROKES: usize = 1_000_000;
const VECTOR_MAX_SEGMENTS: usize = 2_000_000;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VectorExportJobStartV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved0: u32,
    pub job_uuid: [u8; 16],
    pub request: VectorRequestV1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VectorExportJobStatusV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub job_state: u32,
    pub failure_code: i32,
    pub job_uuid: [u8; 16],
    pub format: u32,
    pub flags: u32,
    pub required_bytes: u64,
    pub written_bytes: u64,
}

struct OwnedVectorRequest {
    format: u32,
    digits: i32,
    page_w_mm: f64,
    page_h_mm: f64,
    unit_mm: f64,
    segments: usize,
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

impl OwnedVectorRequest {
    /// Rebuild internal `VectorRequestV1` pointers against owned heap buffers.
    fn as_request(&self) -> VectorRequestV1 {
        VectorRequestV1 {
            size: size_of::<VectorRequestV1>(),
            format: self.format,
            digits: self.digits,
            page_w_mm: self.page_w_mm,
            page_h_mm: self.page_h_mm,
            unit_mm: self.unit_mm,
            segments: self.segments,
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

struct OwnedEncoded {
    ptr: NonNull<VectorEncodedV1>,
    frees: Arc<AtomicUsize>,
    live: Arc<AtomicUsize>,
}

// SAFETY: `VectorEncodedV1` owns a plain `Vec<u8>` buffer with no thread-local
// affinity and is only read via immutable `vector_len_v1`/`vector_copy_v1` and
// freed once on `Drop` via `narwhal_pure_core_vector_free_v1`.
unsafe impl Send for OwnedEncoded {}
unsafe impl Sync for OwnedEncoded {}

impl OwnedEncoded {
    fn as_ptr(&self) -> *const VectorEncodedV1 {
        self.ptr.as_ptr().cast_const()
    }
}

impl Drop for OwnedEncoded {
    fn drop(&mut self) {
        unsafe { narwhal_pure_core_vector_free_v1(self.ptr.as_ptr()) };
        self.frees.fetch_add(1, Ordering::AcqRel);
        self.live.fetch_sub(1, Ordering::AcqRel);
    }
}

enum JobState {
    Pending,
    Ready {
        encoded: Arc<OwnedEncoded>,
        len: usize,
    },
    Cancelled,
    Failed {
        code: i32,
    },
}

struct JobInner {
    state: JobState,
    closing: bool,
    active_leases: usize,
    worker: Option<JoinHandle<()>>,
}

struct JobEntry {
    job_uuid: [u8; 16],
    format: u32,
    flags: u32,
    cancelled: AtomicBool,
    allocs: Arc<AtomicUsize>,
    frees: Arc<AtomicUsize>,
    live: Arc<AtomicUsize>,
    inner: Mutex<JobInner>,
}

struct JobRegistry {
    next_gen: u64,
    jobs: HashMap<u64, Arc<JobEntry>>,
}

impl JobRegistry {
    fn new() -> Self {
        Self {
            next_gen: 1,
            jobs: HashMap::new(),
        }
    }

    fn next_token(&mut self) -> u64 {
        loop {
            let gen = self.next_gen;
            self.next_gen = self.next_gen.wrapping_add(1);
            if gen != 0 && !self.jobs.contains_key(&gen) {
                return gen;
            }
        }
    }
}

fn registry() -> &'static Mutex<JobRegistry> {
    static REG: OnceLock<Mutex<JobRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(JobRegistry::new()))
}

struct LeaseGuard {
    entry: Arc<JobEntry>,
    released: bool,
}

impl LeaseGuard {
    fn new(entry: Arc<JobEntry>) -> Self {
        Self {
            entry,
            released: false,
        }
    }
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        if !self.released {
            if let Ok(mut inner) = self.entry.inner.lock() {
                inner.active_leases = inner.active_leases.saturating_sub(1);
            }
            self.released = true;
        }
    }
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    Some((ptr as usize, (ptr as usize).checked_add(bytes)?))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn validate_and_freeze_request(
    r: &VectorRequestV1,
    out_range: (usize, usize),
) -> Result<OwnedVectorRequest, i32> {
    if r.size != size_of::<VectorRequestV1>() {
        return Err(ERR_INVALID);
    }
    if r.format > 1 {
        return Err(ERR_UNSUPPORTED_FORMAT);
    }
    let span_ranges = [
        byte_range(r.beziers.data, r.beziers.len),
        byte_range(r.counts.data, r.counts.len),
        byte_range(r.closed.data, r.closed.len),
        byte_range(r.rgb.data, r.rgb.len),
        byte_range(r.widths.data, r.widths.len),
        byte_range(r.layers.data, r.layers.len),
        byte_range(r.layer_lengths.data, r.layer_lengths.len),
        byte_range(r.title.data, r.title.len),
        byte_range(r.unit.data, r.unit.len),
        byte_range(r.title_parts.data, r.title_parts.len),
    ];
    for sr in span_ranges {
        let Some(range) = sr else {
            return Err(ERR_NULL);
        };
        if ranges_overlap(range, out_range) {
            return Err(ERR_INVALID);
        }
    }

    let n = r.counts.len;
    if n > VECTOR_MAX_STROKES
        || r.segments > VECTOR_MAX_SEGMENTS
        || r.layers.len > VECTOR_MAX_NAMES
        || r.title.len > VECTOR_MAX_NAMES
        || r.unit.len > VECTOR_MAX_UNIT
        || r.title_parts.len > VECTOR_MAX_STROKES
        || !(0..=VECTOR_MAX_DIGITS).contains(&r.digits)
    {
        return Err(ERR_CAPACITY);
    }
    if n == 0 || r.segments == 0 {
        return Err(ERR_EMPTY_SEGMENTS);
    }
    let expected_bz = r.segments.checked_mul(8).ok_or(ERR_CAPACITY)?;
    let expected_rgb = n.checked_mul(3).ok_or(ERR_CAPACITY)?;
    if r.beziers.len != expected_bz
        || r.closed.len != n
        || r.rgb.len != expected_rgb
        || r.widths.len != n
        || r.layer_lengths.len != n
    {
        return Err(ERR_INVALID);
    }
    if r.format == 1 && (!r.unit_mm.is_finite() || r.unit_mm <= 0.0) {
        return Err(ERR_UNIT);
    }

    let floats = (320usize + r.digits as usize)
        .checked_mul(8)
        .ok_or(ERR_CAPACITY)?;
    let estimate = n
        .checked_mul(2400 + r.digits as usize)
        .and_then(|v| v.checked_add(r.segments.checked_mul(floats)?))
        .and_then(|v| v.checked_add(r.layers.len.checked_mul(6)?))
        .and_then(|v| v.checked_add(r.title.len.checked_mul(2)?))
        .and_then(|v| v.checked_add(r.unit.len.checked_mul(2)?))
        .and_then(|v| v.checked_add((320 + r.digits as usize) * 4 + 4096))
        .ok_or(ERR_CAPACITY)?;
    if estimate > VECTOR_MAX_BYTES {
        return Err(ERR_CAPACITY);
    }

    let counts = unsafe { crate::checked_slice(r.counts.data, n) }.ok_or(ERR_NULL)?;
    let lengths = unsafe { crate::checked_slice(r.layer_lengths.data, n) }.ok_or(ERR_NULL)?;
    let mut seg_sum = 0usize;
    let mut layer_sum = 0usize;
    for (&count, &length) in counts.iter().zip(lengths) {
        if count < 0 || length < 0 {
            return Err(ERR_INVALID);
        }
        seg_sum = seg_sum.checked_add(count as usize).ok_or(ERR_CAPACITY)?;
        layer_sum = layer_sum.checked_add(length as usize).ok_or(ERR_CAPACITY)?;
    }
    if seg_sum != r.segments || layer_sum != r.layers.len {
        return Err(ERR_INVALID);
    }

    let bz = unsafe { crate::checked_slice(r.beziers.data, r.beziers.len) }.ok_or(ERR_NULL)?;
    let rgb = unsafe { crate::checked_slice(r.rgb.data, r.rgb.len) }.ok_or(ERR_NULL)?;
    let widths = unsafe { crate::checked_slice(r.widths.data, n) }.ok_or(ERR_NULL)?;
    let closed = unsafe { crate::checked_slice(r.closed.data, n) }.ok_or(ERR_NULL)?;
    let layers = unsafe { crate::checked_slice(r.layers.data, r.layers.len) }.ok_or(ERR_NULL)?;
    let title = unsafe { crate::checked_slice(r.title.data, r.title.len) }.ok_or(ERR_NULL)?;
    let unit = unsafe { crate::checked_slice(r.unit.data, r.unit.len) }.ok_or(ERR_NULL)?;
    let title_parts =
        unsafe { crate::checked_slice(r.title_parts.data, r.title_parts.len) }.ok_or(ERR_NULL)?;

    if !title_parts.is_empty() {
        let mut total = 0usize;
        for &length in title_parts {
            if length < 0 {
                return Err(ERR_INVALID);
            }
            total = total.checked_add(length as usize).ok_or(ERR_CAPACITY)?;
        }
        if r.format != 0 || total != r.title.len {
            return Err(ERR_INVALID);
        }
    }
    if !r.page_w_mm.is_finite()
        || !r.page_h_mm.is_finite()
        || bz.iter().chain(rgb).chain(widths).any(|v| !v.is_finite())
    {
        return Err(ERR_NONFINITE);
    }
    if closed.iter().any(|v| *v != 0 && *v != 1) {
        return Err(ERR_INVALID);
    }
    if r.format == 0 {
        if [r.page_w_mm, r.page_h_mm]
            .iter()
            .chain(bz)
            .chain(widths)
            .any(|v| !(v * MM_TO_PT).is_finite())
        {
            return Err(ERR_NONFINITE);
        }
    } else {
        if std::str::from_utf8(unit).is_err() {
            return Err(ERR_INVALID);
        }
        let mut off = 0usize;
        for &length in lengths {
            let end = off.checked_add(length as usize).ok_or(ERR_CAPACITY)?;
            let slice = layers.get(off..end).ok_or(ERR_INVALID)?;
            if std::str::from_utf8(slice).is_err() {
                return Err(ERR_INVALID);
            }
            off = end;
        }
        if [r.page_w_mm, r.page_h_mm]
            .iter()
            .chain(widths)
            .any(|v| !(v / r.unit_mm).is_finite())
            || bz.chunks_exact(2).any(|p| {
                let (Some(&x), Some(&y)) = (p.first(), p.get(1)) else {
                    return true;
                };
                !(x / r.unit_mm).is_finite() || !((r.page_h_mm - y) / r.unit_mm).is_finite()
            })
            || rgb.iter().any(|v| !(v * 255.0).is_finite())
        {
            return Err(ERR_NONFINITE);
        }
    }

    Ok(OwnedVectorRequest {
        format: r.format,
        digits: r.digits,
        page_w_mm: r.page_w_mm,
        page_h_mm: r.page_h_mm,
        unit_mm: r.unit_mm,
        segments: r.segments,
        beziers: bz.to_vec(),
        counts: counts.to_vec(),
        closed: closed.to_vec(),
        rgb: rgb.to_vec(),
        widths: widths.to_vec(),
        layers: layers.to_vec(),
        layer_lengths: lengths.to_vec(),
        title: title.to_vec(),
        unit: unit.to_vec(),
        title_parts: title_parts.to_vec(),
    })
}

fn run_worker(entry: Arc<JobEntry>, owned: OwnedVectorRequest) {
    if entry.cancelled.load(Ordering::Acquire) {
        if let Ok(mut inner) = entry.inner.lock() {
            inner.state = JobState::Cancelled;
        }
        return;
    }

    let req = owned.as_request();
    let mut handle: *mut VectorEncodedV1 = ptr::null_mut();
    let rc = unsafe { narwhal_pure_core_vector_encode_v1(&req, &mut handle) };
    let encoded_opt = NonNull::new(handle).map(|nn| {
        entry.allocs.fetch_add(1, Ordering::AcqRel);
        entry.live.fetch_add(1, Ordering::AcqRel);
        Arc::new(OwnedEncoded {
            ptr: nn,
            frees: Arc::clone(&entry.frees),
            live: Arc::clone(&entry.live),
        })
    });

    if rc != 0 {
        drop(encoded_opt);
        if let Ok(mut inner) = entry.inner.lock() {
            if entry.cancelled.load(Ordering::Acquire) || inner.closing {
                inner.state = JobState::Cancelled;
            } else {
                inner.state = JobState::Failed { code: rc };
            }
        }
        return;
    }

    let Some(arc_encoded) = encoded_opt else {
        if let Ok(mut inner) = entry.inner.lock() {
            inner.state = if entry.cancelled.load(Ordering::Acquire) || inner.closing {
                JobState::Cancelled
            } else {
                JobState::Failed { code: ERR_INTERNAL }
            };
        }
        return;
    };

    let len = unsafe { narwhal_pure_core_vector_len_v1(arc_encoded.as_ptr()) };
    let mut discard_if_cancelled = None;
    if let Ok(mut inner) = entry.inner.lock() {
        if entry.cancelled.load(Ordering::Acquire) || inner.closing {
            inner.state = JobState::Cancelled;
            discard_if_cancelled = Some(arc_encoded);
        } else {
            inner.state = JobState::Ready {
                encoded: arc_encoded,
                len,
            };
        }
    } else {
        discard_if_cancelled = Some(arc_encoded);
    }
    // Drop outside any lock so `narwhal_pure_core_vector_free_v1` never runs under locks.
    drop(discard_if_cancelled);
}

fn build_status(
    entry: &JobEntry,
    state: u32,
    failure_code: i32,
    req_b: usize,
    wrt_b: usize,
) -> VectorExportJobStatusV1 {
    VectorExportJobStatusV1 {
        abi_version: VECTOR_EXPORT_JOB_ABI_VERSION,
        record_size: size_of::<VectorExportJobStatusV1>() as u32,
        job_state: state,
        failure_code,
        job_uuid: entry.job_uuid,
        format: entry.format,
        flags: entry.flags,
        required_bytes: req_b as u64,
        written_bytes: wrt_b as u64,
    }
}

fn start_impl(spec: *const VectorExportJobStartV1, out_job_token: *mut u64) -> i32 {
    let Some(sr) = byte_range(spec, 1) else {
        return ERR_NULL;
    };
    let Some(or) = byte_range(out_job_token.cast_const(), 1) else {
        return ERR_NULL;
    };
    if ranges_overlap(sr, or) {
        return ERR_INVALID;
    }

    let spec_val = unsafe { ptr::read(spec) };
    if spec_val.abi_version != VECTOR_EXPORT_JOB_ABI_VERSION
        || spec_val.record_size as usize != size_of::<VectorExportJobStartV1>()
        || spec_val.reserved0 != 0
        || (spec_val.flags & !ALLOWED_FLAGS) != 0
    {
        return ERR_INVALID;
    }
    if (spec_val.flags & FLAG_PERSPECTIVE) != 0 {
        return ERR_PERSPECTIVE;
    }
    if (spec_val.flags & FLAG_AI_ALIAS) != 0 && spec_val.request.format != 0 {
        return ERR_INVALID;
    }

    let owned = match validate_and_freeze_request(&spec_val.request, or) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let (token, entry) = {
        let Ok(mut reg) = registry().lock() else {
            return ERR_INTERNAL;
        };
        if reg.jobs.len() >= VECTOR_EXPORT_JOB_MAX_ACTIVE {
            return ERR_LIMIT;
        }
        let token = reg.next_token();
        let entry = Arc::new(JobEntry {
            job_uuid: spec_val.job_uuid,
            format: owned.format,
            flags: spec_val.flags,
            cancelled: AtomicBool::new(false),
            allocs: Arc::new(AtomicUsize::new(0)),
            frees: Arc::new(AtomicUsize::new(0)),
            live: Arc::new(AtomicUsize::new(0)),
            inner: Mutex::new(JobInner {
                state: JobState::Pending,
                closing: false,
                active_leases: 0,
                worker: None,
            }),
        });
        reg.jobs.insert(token, Arc::clone(&entry));
        (token, entry)
    };

    let worker_entry = Arc::clone(&entry);
    let spawned = thread::Builder::new()
        .name("narwhal-vxjob".into())
        .spawn(move || run_worker(worker_entry, owned));

    match spawned {
        Ok(handle) => {
            if let Ok(mut inner) = entry.inner.lock() {
                inner.worker = Some(handle);
            }
            unsafe { ptr::write(out_job_token, token) };
            OK
        }
        Err(_) => {
            if let Ok(mut reg) = registry().lock() {
                reg.jobs.remove(&token);
            }
            ERR_INTERNAL
        }
    }
}

fn poll_impl(
    job_token: u64,
    abi_version: u32,
    status_record_size: u32,
    out_status: *mut VectorExportJobStatusV1,
    out_buf: *mut u8,
    out_capacity: usize,
) -> i32 {
    if abi_version != VECTOR_EXPORT_JOB_ABI_VERSION
        || status_record_size as usize != size_of::<VectorExportJobStatusV1>()
    {
        return ERR_INVALID;
    }
    let Some(sr) = byte_range(out_status.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(br) = byte_range(out_buf.cast_const(), out_capacity) else {
        return ERR_NULL;
    };
    if ranges_overlap(sr, br) {
        return ERR_INVALID;
    }
    if job_token == 0 {
        return ERR_TOKEN;
    }

    let lease = {
        let Ok(reg) = registry().lock() else {
            return ERR_INTERNAL;
        };
        let Some(entry) = reg.jobs.get(&job_token).cloned() else {
            return ERR_TOKEN;
        };
        let Ok(mut inner) = entry.inner.lock() else {
            return ERR_INTERNAL;
        };
        if inner.closing {
            return ERR_TOKEN;
        }
        inner.active_leases = inner.active_leases.saturating_add(1);
        LeaseGuard::new(Arc::clone(&entry))
    };

    enum Action {
        WriteStatus(VectorExportJobStatusV1, i32),
        CopyResult(Arc<OwnedEncoded>, usize),
    }

    let action = {
        let Ok(inner) = lease.entry.inner.lock() else {
            return ERR_INTERNAL;
        };
        if inner.closing {
            return ERR_TOKEN;
        }
        match &inner.state {
            JobState::Pending => {
                Action::WriteStatus(build_status(&lease.entry, STATE_PENDING, 0, 0, 0), OK)
            }
            JobState::Cancelled => {
                Action::WriteStatus(build_status(&lease.entry, STATE_CANCELLED, 0, 0, 0), OK)
            }
            JobState::Failed { code } => {
                Action::WriteStatus(build_status(&lease.entry, STATE_FAILED, *code, 0, 0), OK)
            }
            JobState::Ready { encoded, len } => {
                if out_capacity < *len {
                    Action::WriteStatus(
                        build_status(&lease.entry, STATE_READY, 0, *len, 0),
                        ERR_CAPACITY,
                    )
                } else {
                    Action::CopyResult(Arc::clone(encoded), *len)
                }
            }
        }
    };

    match action {
        Action::WriteStatus(status, code) => {
            unsafe { ptr::write(out_status, status) };
            code
        }
        Action::CopyResult(arc_encoded, len) => {
            let mut scratch = vec![0u8; len];
            let mut copied: usize = 0;
            let copy_rc = unsafe {
                narwhal_pure_core_vector_copy_v1(
                    arc_encoded.as_ptr(),
                    scratch.as_mut_ptr(),
                    len,
                    &mut copied,
                )
            };
            if copy_rc != 0 {
                return copy_rc;
            }
            if copied != len {
                return ERR_INTERNAL;
            }
            let val_rc = unsafe {
                narwhal_pure_core_vector_validate_v1(lease.entry.format, scratch.as_ptr(), copied)
            };
            if val_rc != 0 {
                return val_rc;
            }
            unsafe { ptr::copy_nonoverlapping(scratch.as_ptr(), out_buf, copied) };
            let status = build_status(&lease.entry, STATE_READY, 0, len, copied);
            unsafe { ptr::write(out_status, status) };
            OK
        }
    }
}

fn cancel_impl(job_token: u64) -> i32 {
    if job_token == 0 {
        return ERR_TOKEN;
    }
    let discarded = {
        let Ok(reg) = registry().lock() else {
            return ERR_INTERNAL;
        };
        let Some(entry) = reg.jobs.get(&job_token).cloned() else {
            return ERR_TOKEN;
        };
        let Ok(mut inner) = entry.inner.lock() else {
            return ERR_INTERNAL;
        };
        if inner.closing {
            return ERR_TOKEN;
        }
        entry.cancelled.store(true, Ordering::Release);
        let prev = std::mem::replace(&mut inner.state, JobState::Cancelled);
        match prev {
            JobState::Ready { encoded, .. } => Some(encoded),
            _ => None,
        }
    };
    drop(discarded);
    OK
}

fn release_impl(job_token: u64) -> i32 {
    if job_token == 0 {
        return ERR_TOKEN;
    }
    let (discarded, worker_handle) = {
        let Ok(mut reg) = registry().lock() else {
            return ERR_INTERNAL;
        };
        let Some(entry) = reg.jobs.get(&job_token).cloned() else {
            return ERR_TOKEN;
        };
        let Ok(mut inner) = entry.inner.lock() else {
            return ERR_INTERNAL;
        };
        inner.closing = true;
        entry.cancelled.store(true, Ordering::Release);
        if inner.active_leases > 0 {
            return ERR_BUSY;
        }
        let prev = std::mem::replace(&mut inner.state, JobState::Cancelled);
        let worker = inner.worker.take();
        drop(inner);
        reg.jobs.remove(&job_token);
        let enc = match prev {
            JobState::Ready { encoded, .. } => Some(encoded),
            _ => None,
        };
        (enc, worker)
    };
    drop(discarded);
    if let Some(handle) = worker_handle {
        let _ = handle.join();
    }
    OK
}

/// Validate and copy/freeze a `VectorRequestV1` job specification and admit a
/// background encoding job, returning a generation-tagged `uint64_t` token.
///
/// # Safety
/// `spec` and `out_job_token` must be aligned, live, and non-overlapping, and
/// all non-empty spans inside `spec.request` must be live for the duration of
/// this call without overlapping `out_job_token`. On refusal, `out_job_token`
/// is left untouched.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_vector_export_job_start_v1(
    spec: *const VectorExportJobStartV1,
    out_job_token: *mut u64,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| start_impl(spec, out_job_token))).unwrap_or(ERR_INTERNAL)
}

/// Poll job status and optionally copy immutable encoded bytes into `out_buf`.
///
/// # Safety
/// `out_status` must be aligned, live, and non-overlapping with `out_buf` (when
/// `out_capacity > 0`). `out_status` and `out_buf` may be uninitialized; they
/// are written only via `ptr::write` / `ptr::copy_nonoverlapping`. Insufficient
/// `out_capacity` leaves `out_buf` untouched and returns `ERR_CAPACITY` (-3)
/// with `required_bytes` populated in `out_status`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_vector_export_job_poll_v1(
    job_token: u64,
    abi_version: u32,
    status_record_size: u32,
    out_status: *mut VectorExportJobStatusV1,
    out_buf: *mut u8,
    out_capacity: usize,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        poll_impl(
            job_token,
            abi_version,
            status_record_size,
            out_status,
            out_buf,
            out_capacity,
        )
    }))
    .unwrap_or(ERR_INTERNAL)
}

/// Request cancellation of a live job token and release any buffered encoder
/// handle not currently leased by an in-flight `poll_v1`.
///
/// # Safety
/// Thread-safe over generation-tagged `uint64_t` job tokens.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_vector_export_job_cancel_v1(job_token: u64) -> i32 {
    catch_unwind(AssertUnwindSafe(|| cancel_impl(job_token))).unwrap_or(ERR_INTERNAL)
}

/// Close and drain a job token. Rejects new acquisitions immediately, cancels
/// pending work, returns `ERR_BUSY` (-7) if any `poll_v1` lease is in flight
/// (retaining the token for retry), or drains the worker and frees the internal
/// encoder result once when `active_leases == 0`.
///
/// # Safety
/// Thread-safe over generation-tagged `uint64_t` job tokens.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_vector_export_job_release_v1(job_token: u64) -> i32 {
    catch_unwind(AssertUnwindSafe(|| release_impl(job_token))).unwrap_or(ERR_INTERNAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    struct TestCounters {
        allocs: Arc<AtomicUsize>,
        frees: Arc<AtomicUsize>,
        live: Arc<AtomicUsize>,
    }

    fn counters_for(token: u64) -> Option<TestCounters> {
        let reg = registry().lock().ok()?;
        let entry = reg.jobs.get(&token)?;
        Some(TestCounters {
            allocs: Arc::clone(&entry.allocs),
            frees: Arc::clone(&entry.frees),
            live: Arc::clone(&entry.live),
        })
    }

    struct SampleJobBuffers {
        beziers: Vec<f64>,
        counts: Vec<i64>,
        closed: Vec<i32>,
        rgb: Vec<f64>,
        widths: Vec<f64>,
        layers: Vec<u8>,
        layer_lengths: Vec<i64>,
        title: Vec<u8>,
        unit: Vec<u8>,
    }

    fn sample_job_buffers() -> SampleJobBuffers {
        let beziers = vec![0.0, 0.0, 5.0, 10.0, 15.0, 10.0, 25.4, 50.8];
        let counts = vec![1i64];
        let closed = vec![0i32];
        let rgb = vec![0.0, 0.0, 0.0];
        let widths = vec![0.25];
        let layers = b"LayerA".to_vec();
        let layer_lengths = vec![layers.len() as i64];
        let title = b"UnitTitle".to_vec();
        let unit = b"mm".to_vec();
        SampleJobBuffers {
            beziers,
            counts,
            closed,
            rgb,
            widths,
            layers,
            layer_lengths,
            title,
            unit,
        }
    }

    fn wait_until_terminal(token: u64) -> VectorExportJobStatusV1 {
        for _ in 0..500 {
            let mut st = MaybeUninit::<VectorExportJobStatusV1>::uninit();
            let rc = unsafe {
                narwhal_vector_export_job_poll_v1(
                    token,
                    VECTOR_EXPORT_JOB_ABI_VERSION,
                    size_of::<VectorExportJobStatusV1>() as u32,
                    st.as_mut_ptr(),
                    ptr::null_mut(),
                    0,
                )
            };
            assert!(rc == OK || rc == ERR_CAPACITY, "unexpected poll rc={rc}");
            let st_val = unsafe { st.assume_init() };
            if st_val.job_state != STATE_PENDING {
                return st_val;
            }
            thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("job did not leave PENDING in time");
    }

    #[test]
    fn encoder_handle_is_freed_exactly_once_across_success_cancel_and_capacity_failure() {
        let buf = sample_job_buffers();
        let req = VectorRequestV1 {
            size: size_of::<VectorRequestV1>(),
            format: 0,
            digits: 4,
            page_w_mm: 25.4,
            page_h_mm: 50.8,
            unit_mm: 1.0,
            segments: 1,
            beziers: VectorDoublesV1 {
                data: buf.beziers.as_ptr(),
                len: buf.beziers.len(),
            },
            counts: VectorIntsV1 {
                data: buf.counts.as_ptr(),
                len: buf.counts.len(),
            },
            closed: VectorFlagsV1 {
                data: buf.closed.as_ptr(),
                len: buf.closed.len(),
            },
            rgb: VectorDoublesV1 {
                data: buf.rgb.as_ptr(),
                len: buf.rgb.len(),
            },
            widths: VectorDoublesV1 {
                data: buf.widths.as_ptr(),
                len: buf.widths.len(),
            },
            layers: VectorBytesV1 {
                data: buf.layers.as_ptr(),
                len: buf.layers.len(),
            },
            layer_lengths: VectorIntsV1 {
                data: buf.layer_lengths.as_ptr(),
                len: buf.layer_lengths.len(),
            },
            title: VectorBytesV1 {
                data: buf.title.as_ptr(),
                len: buf.title.len(),
            },
            unit: VectorBytesV1 {
                data: buf.unit.as_ptr(),
                len: buf.unit.len(),
            },
            title_parts: VectorIntsV1 {
                data: ptr::null(),
                len: 0,
            },
        };
        let spec = VectorExportJobStartV1 {
            abi_version: VECTOR_EXPORT_JOB_ABI_VERSION,
            record_size: size_of::<VectorExportJobStartV1>() as u32,
            flags: 0,
            reserved0: 0,
            job_uuid: [0x11; 16],
            request: req,
        };

        // 1. Success + short-capacity publication failure + release -> 1 alloc, 1 free, 0 live.
        let mut tok1 = 0u64;
        assert_eq!(
            unsafe { narwhal_vector_export_job_start_v1(&spec, &mut tok1) },
            OK
        );
        let c1 = counters_for(tok1).expect("job counters");
        let st1 = wait_until_terminal(tok1);
        assert_eq!(st1.job_state, STATE_READY);
        assert_eq!(c1.allocs.load(Ordering::Acquire), 1);
        assert_eq!(c1.live.load(Ordering::Acquire), 1);
        assert_eq!(unsafe { narwhal_vector_export_job_release_v1(tok1) }, OK);
        assert_eq!(c1.frees.load(Ordering::Acquire), 1);
        assert_eq!(c1.live.load(Ordering::Acquire), 0);

        // 2. Cancel after READY -> freed immediately once, release returns OK cleanly.
        let mut tok2 = 0u64;
        assert_eq!(
            unsafe { narwhal_vector_export_job_start_v1(&spec, &mut tok2) },
            OK
        );
        let c2 = counters_for(tok2).expect("job counters");
        let st2 = wait_until_terminal(tok2);
        assert_eq!(st2.job_state, STATE_READY);
        assert_eq!(unsafe { narwhal_vector_export_job_cancel_v1(tok2) }, OK);
        assert_eq!(c2.allocs.load(Ordering::Acquire), 1);
        assert_eq!(c2.frees.load(Ordering::Acquire), 1);
        assert_eq!(c2.live.load(Ordering::Acquire), 0);
        assert_eq!(unsafe { narwhal_vector_export_job_release_v1(tok2) }, OK);
        assert_eq!(c2.frees.load(Ordering::Acquire), 1);

        // 3. Immediate cancel before/during worker -> at most 1 alloc, frees == allocs, 0 live.
        let mut tok3 = 0u64;
        assert_eq!(
            unsafe { narwhal_vector_export_job_start_v1(&spec, &mut tok3) },
            OK
        );
        let c3 = counters_for(tok3).expect("job counters");
        assert_eq!(unsafe { narwhal_vector_export_job_cancel_v1(tok3) }, OK);
        assert_eq!(unsafe { narwhal_vector_export_job_release_v1(tok3) }, OK);
        assert_eq!(
            c3.frees.load(Ordering::Acquire),
            c3.allocs.load(Ordering::Acquire)
        );
        assert_eq!(c3.live.load(Ordering::Acquire), 0);
    }

    #[test]
    fn busy_release_retains_job_rejects_new_acquisitions_and_drains_on_retry() {
        let buf = sample_job_buffers();
        let req = VectorRequestV1 {
            size: size_of::<VectorRequestV1>(),
            format: 1,
            digits: 4,
            page_w_mm: 25.4,
            page_h_mm: 50.8,
            unit_mm: 1.0,
            segments: 1,
            beziers: VectorDoublesV1 {
                data: buf.beziers.as_ptr(),
                len: buf.beziers.len(),
            },
            counts: VectorIntsV1 {
                data: buf.counts.as_ptr(),
                len: buf.counts.len(),
            },
            closed: VectorFlagsV1 {
                data: buf.closed.as_ptr(),
                len: buf.closed.len(),
            },
            rgb: VectorDoublesV1 {
                data: buf.rgb.as_ptr(),
                len: buf.rgb.len(),
            },
            widths: VectorDoublesV1 {
                data: buf.widths.as_ptr(),
                len: buf.widths.len(),
            },
            layers: VectorBytesV1 {
                data: buf.layers.as_ptr(),
                len: buf.layers.len(),
            },
            layer_lengths: VectorIntsV1 {
                data: buf.layer_lengths.as_ptr(),
                len: buf.layer_lengths.len(),
            },
            title: VectorBytesV1 {
                data: buf.title.as_ptr(),
                len: buf.title.len(),
            },
            unit: VectorBytesV1 {
                data: buf.unit.as_ptr(),
                len: buf.unit.len(),
            },
            title_parts: VectorIntsV1 {
                data: ptr::null(),
                len: 0,
            },
        };
        let spec = VectorExportJobStartV1 {
            abi_version: VECTOR_EXPORT_JOB_ABI_VERSION,
            record_size: size_of::<VectorExportJobStartV1>() as u32,
            flags: 0,
            reserved0: 0,
            job_uuid: [0x22; 16],
            request: req,
        };

        let mut token = 0u64;
        assert_eq!(
            unsafe { narwhal_vector_export_job_start_v1(&spec, &mut token) },
            OK
        );
        let counters = counters_for(token).expect("job counters");
        assert_eq!(wait_until_terminal(token).job_state, STATE_READY);

        // Simulate an in-flight lease held by an active poll/reader.
        let lease = {
            let reg = registry().lock().unwrap();
            let entry = reg.jobs.get(&token).unwrap().clone();
            {
                let mut inner = entry.inner.lock().unwrap();
                inner.active_leases += 1;
            }
            LeaseGuard::new(entry)
        };

        // Release while leased returns ERR_BUSY, retains job & encoded result, rejects new poll/cancel.
        assert_eq!(
            unsafe { narwhal_vector_export_job_release_v1(token) },
            ERR_BUSY
        );
        assert_eq!(counters.live.load(Ordering::Acquire), 1);
        assert_eq!(counters.frees.load(Ordering::Acquire), 0);

        let mut st = MaybeUninit::<VectorExportJobStatusV1>::uninit();
        assert_eq!(
            unsafe {
                narwhal_vector_export_job_poll_v1(
                    token,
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
            unsafe { narwhal_vector_export_job_cancel_v1(token) },
            ERR_TOKEN
        );

        // Drain the lease and retry release: frees once and retires token.
        drop(lease);
        assert_eq!(unsafe { narwhal_vector_export_job_release_v1(token) }, OK);
        assert_eq!(counters.allocs.load(Ordering::Acquire), 1);
        assert_eq!(counters.frees.load(Ordering::Acquire), 1);
        assert_eq!(counters.live.load(Ordering::Acquire), 0);
        assert_eq!(
            unsafe { narwhal_vector_export_job_release_v1(token) },
            ERR_TOKEN
        );
    }
}
