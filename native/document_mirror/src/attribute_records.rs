// SPDX-License-Identifier: GPL-3.0-or-later

//! A1 native view foundation: owned versioned attribute batches (#674, OURS policy).
//!
//! SDK extraction (`attribute_records.cpp`) emits a canonical `NWARB01` batch
//! in exact document/file order without Python object addresses or geometry.
//! This module validates every span, version, record size, UTF-8 name, UUID,
//! count, and bounded admission limit before issuing an owned generation-tagged
//! `u64` cursor token, serves immutable paged output under caller-capacity /
//! query-required-length semantics, and enforces close-and-drain with `BUSY`
//! when an active read lease is in flight.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, Mutex, OnceLock},
};

pub const ABI_VERSION: u32 = 1;
pub const BATCH_MAGIC: &[u8; 8] = b"NWARB01\0";
pub const BATCH_HEADER_SIZE: usize = 24;
pub const PAGE_HEADER_SIZE: usize = 48;
pub const RECORD_PREFIX_SIZE: usize = 104;

pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const CAPACITY: i32 = 2;
pub const INVALID: i32 = 3;
pub const LIMIT: i32 = 5;
pub const CORRUPT: i32 = 6;
pub const PANIC: i32 = 7;
pub const POISONED: i32 = 8;
pub const BUSY: i32 = 9;
pub const STALE: i32 = 14;
pub const UNSUPPORTED_VERSION: i32 = 15;

// OURS: bounded admission limits for owned attribute batch cursors.
pub const MAX_OPEN_CURSORS: usize = 4096;
pub const MAX_TOTAL_RETAINED_BYTES: usize = 512 * 1024 * 1024;
pub const MAX_RECORDS: u32 = 200_000;
pub const MAX_BATCH_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_PAGE_RECORDS: u32 = 16_384;
pub const MAX_NAME_BYTES: usize = 65_536;
pub const MAX_GROUPS: usize = 65_536;
pub const MAX_ARCHIVE_BYTES: usize = 16 * 1024 * 1024;

#[repr(C)]
pub struct AttributeRecordsOpenRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u64,
    pub batch: *const u8,
    pub batch_len: u64,
}

#[repr(C)]
pub struct AttributeRecordsNextRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub cursor_token: u64,
    pub max_records: u32,
    pub flags: u32,
    pub output: *mut u8,
    pub capacity: u64,
}

// SAFETY: plain C ABI descriptor structs; raw pointers are validated per call
// and never retained past the call boundary.
unsafe impl Send for AttributeRecordsOpenRequestV1 {}
unsafe impl Sync for AttributeRecordsOpenRequestV1 {}
unsafe impl Send for AttributeRecordsNextRequestV1 {}
unsafe impl Sync for AttributeRecordsNextRequestV1 {}

const OPEN_REQUEST_SIZE: u32 = std::mem::size_of::<AttributeRecordsOpenRequestV1>() as u32;
const NEXT_REQUEST_SIZE: u32 = std::mem::size_of::<AttributeRecordsNextRequestV1>() as u32;

/// Immutable owned attribute batch validated at `open_v1`.
struct AttributeBatch {
    /// Concatenated validated record bytes (exact canonical record layout).
    storage: Vec<u8>,
    /// Byte ranges within `storage` for each record in exact file order.
    records: Vec<Range<usize>>,
}

struct CursorState {
    batch: Arc<AttributeBatch>,
    offset: usize,
    closing: bool,
    cancelled: bool,
    active_leases: usize,
}

struct CursorStore {
    next_token: u64,
    total_retained_bytes: usize,
    cursors: HashMap<u64, CursorState>,
}

static CURSORS: OnceLock<Mutex<CursorStore>> = OnceLock::new();

fn cursors() -> Result<std::sync::MutexGuard<'static, CursorStore>, i32> {
    CURSORS
        .get_or_init(|| {
            Mutex::new(CursorStore {
                next_token: 1,
                total_retained_bytes: 0,
                cursors: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

fn read_u32(bytes: &[u8], at: usize) -> Result<u32, i32> {
    let slice = bytes.get(at..at + 4).ok_or(CORRUPT)?;
    let arr: [u8; 4] = slice.try_into().map_err(|_| CORRUPT)?;
    Ok(u32::from_le_bytes(arr))
}

fn read_u64(bytes: &[u8], at: usize) -> Result<u64, i32> {
    let slice = bytes.get(at..at + 8).ok_or(CORRUPT)?;
    let arr: [u8; 8] = slice.try_into().map_err(|_| CORRUPT)?;
    Ok(u64::from_le_bytes(arr))
}

fn read_f64(bytes: &[u8], at: usize) -> Result<f64, i32> {
    let slice = bytes.get(at..at + 8).ok_or(CORRUPT)?;
    let arr: [u8; 8] = slice.try_into().map_err(|_| CORRUPT)?;
    Ok(f64::from_le_bytes(arr))
}

fn span_is_valid<T>(pointer: *const T, count: usize) -> bool {
    if count == 0 {
        return true;
    }
    if pointer.is_null() || !(pointer as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (pointer as usize).checked_add(bytes).is_some()
}

fn ranges_overlap(first: usize, first_len: usize, second: usize, second_len: usize) -> bool {
    first_len != 0
        && second_len != 0
        && first < second.saturating_add(second_len)
        && second < first.saturating_add(first_len)
}

/// Strictly validate and copy an `NWARB01` batch stream into an immutable owned
/// `AttributeBatch` before any cursor token is allocated or published.
fn parse_batch(data: &[u8]) -> Result<AttributeBatch, i32> {
    if data.len() > MAX_BATCH_BYTES {
        return Err(LIMIT);
    }
    let magic = data.get(0..8).ok_or(CORRUPT)?;
    if magic != BATCH_MAGIC {
        return Err(CORRUPT);
    }
    let header = data.get(0..BATCH_HEADER_SIZE).ok_or(CORRUPT)?;
    let abi_version = read_u32(header, 8)?;
    if abi_version != ABI_VERSION {
        return Err(UNSUPPORTED_VERSION);
    }
    let header_size = read_u32(header, 12)?;
    if header_size != BATCH_HEADER_SIZE as u32 {
        return Err(INVALID);
    }
    let record_count = read_u32(header, 16)?;
    if record_count > MAX_RECORDS {
        return Err(LIMIT);
    }
    let flags = read_u32(header, 20)?;
    if flags != 0 {
        return Err(INVALID);
    }

    let mut at = BATCH_HEADER_SIZE;
    let count_usize = record_count as usize;
    let mut ranges = Vec::with_capacity(count_usize);
    let mut seen_uuids: HashSet<[u8; 16]> = HashSet::with_capacity(count_usize);

    for index in 0..count_usize {
        let prefix_end = at.checked_add(RECORD_PREFIX_SIZE).ok_or(LIMIT)?;
        let prefix = data.get(at..prefix_end).ok_or(CORRUPT)?;

        let rec_abi = read_u32(prefix, 0)?;
        if rec_abi != ABI_VERSION {
            return Err(UNSUPPORTED_VERSION);
        }
        let rec_size = read_u32(prefix, 4)? as usize;

        let uuid_slice = prefix.get(8..24).ok_or(CORRUPT)?;
        let uuid: [u8; 16] = uuid_slice.try_into().map_err(|_| CORRUPT)?;
        if uuid == [0u8; 16] || !seen_uuids.insert(uuid) {
            return Err(INVALID);
        }

        let order_index = read_u64(prefix, 24)?;
        if order_index != index as u64 {
            return Err(INVALID);
        }

        let plot_weight_mm = read_f64(prefix, 72)?;
        if !plot_weight_mm.is_finite() {
            return Err(INVALID);
        }

        let color_source = *prefix.get(80).ok_or(CORRUPT)?;
        let material_source = *prefix.get(81).ok_or(CORRUPT)?;
        let linetype_source = *prefix.get(82).ok_or(CORRUPT)?;
        let plot_color_source = *prefix.get(83).ok_or(CORRUPT)?;
        let plot_weight_source = *prefix.get(84).ok_or(CORRUPT)?;
        let mode = *prefix.get(85).ok_or(CORRUPT)?;
        let visible = *prefix.get(86).ok_or(CORRUPT)?;
        let reserved = *prefix.get(87).ok_or(CORRUPT)?;
        if color_source > 3
            || !matches!(material_source, 0 | 1 | 3)
            || !matches!(linetype_source, 0 | 1 | 3)
            || plot_color_source > 3
            || !matches!(plot_weight_source, 0 | 1 | 3)
            || mode > 3
            || visible > 1
            || reserved != 0
        {
            return Err(INVALID);
        }

        let name_len = read_u32(prefix, 88)? as usize;
        if name_len > MAX_NAME_BYTES {
            return Err(LIMIT);
        }
        let group_count = read_u32(prefix, 92)? as usize;
        if group_count > MAX_GROUPS {
            return Err(LIMIT);
        }
        let archive_len = read_u32(prefix, 96)? as usize;
        if archive_len == 0 {
            return Err(INVALID);
        }
        if archive_len > MAX_ARCHIVE_BYTES {
            return Err(LIMIT);
        }
        let reserved2 = read_u32(prefix, 100)?;
        if reserved2 != 0 {
            return Err(INVALID);
        }

        let groups_bytes = group_count.checked_mul(4).ok_or(LIMIT)?;
        let expected_size = RECORD_PREFIX_SIZE
            .checked_add(name_len)
            .and_then(|n| n.checked_add(groups_bytes))
            .and_then(|n| n.checked_add(archive_len))
            .ok_or(LIMIT)?;
        if expected_size > u32::MAX as usize {
            return Err(LIMIT);
        }
        if rec_size != expected_size {
            return Err(CORRUPT);
        }

        let rec_end = at.checked_add(rec_size).ok_or(LIMIT)?;
        let _record_slice = data.get(at..rec_end).ok_or(CORRUPT)?;
        let name_end = prefix_end.checked_add(name_len).ok_or(LIMIT)?;
        let name_bytes = data.get(prefix_end..name_end).ok_or(CORRUPT)?;
        if std::str::from_utf8(name_bytes).is_err() {
            return Err(INVALID);
        }

        let start_in_storage = at - BATCH_HEADER_SIZE;
        let end_in_storage = rec_end - BATCH_HEADER_SIZE;
        ranges.push(start_in_storage..end_in_storage);
        at = rec_end;
    }

    if at != data.len() {
        return Err(CORRUPT);
    }

    let storage = data.get(BATCH_HEADER_SIZE..).ok_or(CORRUPT)?.to_vec();
    Ok(AttributeBatch {
        storage,
        records: ranges,
    })
}

fn open_batch(data: &[u8]) -> Result<u64, i32> {
    if data.len() > MAX_BATCH_BYTES {
        return Err(LIMIT);
    }
    let payload_bytes = data.len().saturating_sub(BATCH_HEADER_SIZE);
    // Reserve slot and total retained byte budget BEFORE allocating/copying.
    {
        let mut store = cursors()?;
        if store.cursors.len() >= MAX_OPEN_CURSORS {
            return Err(LIMIT);
        }
        let next_retained = store
            .total_retained_bytes
            .checked_add(payload_bytes)
            .filter(|n| *n <= MAX_TOTAL_RETAINED_BYTES)
            .ok_or(LIMIT)?;
        store.total_retained_bytes = next_retained;
    }

    struct ByteReservation {
        bytes: usize,
        committed: bool,
    }
    impl Drop for ByteReservation {
        fn drop(&mut self) {
            if !self.committed {
                if let Ok(mut store) = cursors() {
                    store.total_retained_bytes =
                        store.total_retained_bytes.saturating_sub(self.bytes);
                }
            }
        }
    }
    let mut reservation = ByteReservation {
        bytes: payload_bytes,
        committed: false,
    };

    let batch = Arc::new(parse_batch(data)?);
    let mut store = cursors()?;
    if store.cursors.len() >= MAX_OPEN_CURSORS {
        return Err(LIMIT);
    }
    let token = store.next_token;
    if token == 0 {
        return Err(LIMIT);
    }
    let next = token.checked_add(1).ok_or(LIMIT)?;
    store.next_token = next;
    store.cursors.insert(
        token,
        CursorState {
            batch,
            offset: 0,
            closing: false,
            cancelled: false,
            active_leases: 0,
        },
    );
    reservation.committed = true;
    Ok(token)
}

/// RAII guard guaranteeing `active_leases` is always decremented when a page
/// operation completes, cancels, or fails.
struct LeaseGuard {
    token: u64,
    active: bool,
}

impl LeaseGuard {
    fn new(token: u64) -> Self {
        Self {
            token,
            active: true,
        }
    }

    fn release_now(&mut self) {
        if self.active {
            self.active = false;
            if let Ok(mut store) = cursors() {
                if let Some(cursor) = store.cursors.get_mut(&self.token) {
                    cursor.active_leases = cursor.active_leases.saturating_sub(1);
                }
            }
        }
    }
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        self.release_now();
    }
}

#[cfg(test)]
type NextStageHook = Box<dyn Fn(u64) + Send + Sync>;

#[cfg(test)]
static TEST_NEXT_HOOK: OnceLock<Mutex<Option<NextStageHook>>> = OnceLock::new();

#[cfg(test)]
fn run_test_next_hook(token: u64) {
    let hook = TEST_NEXT_HOOK.get_or_init(|| Mutex::new(None));
    let cb = hook.lock().ok().and_then(|mut slot| slot.take());
    if let Some(cb) = cb {
        cb(token);
    }
}

fn page_required_size(
    batch: &AttributeBatch,
    start_index: usize,
    max_records: u32,
) -> Result<(usize, usize, usize), i32> {
    let total = batch.records.len();
    let available = total.saturating_sub(start_index);
    let count = available.min(max_records as usize);
    let end_index = start_index.checked_add(count).ok_or(LIMIT)?;
    let mut payload_bytes: usize = 0;
    for range in batch.records.get(start_index..end_index).ok_or(CORRUPT)? {
        payload_bytes = payload_bytes.checked_add(range.len()).ok_or(LIMIT)?;
    }
    let page_bytes = PAGE_HEADER_SIZE.checked_add(payload_bytes).ok_or(LIMIT)?;
    Ok((page_bytes, count, end_index))
}

fn serialize_page(
    token: u64,
    batch: &AttributeBatch,
    start_index: usize,
    page_bytes: usize,
    count: usize,
    end_index: usize,
) -> Result<Vec<u8>, i32> {
    let total = batch.records.len();
    let has_more = u32::from(end_index < total);
    let mut out = Vec::with_capacity(page_bytes);
    out.extend_from_slice(&ABI_VERSION.to_le_bytes());
    out.extend_from_slice(&(PAGE_HEADER_SIZE as u32).to_le_bytes());
    out.extend_from_slice(&token.to_le_bytes());
    out.extend_from_slice(&(start_index as u64).to_le_bytes());
    out.extend_from_slice(&(total as u64).to_le_bytes());
    out.extend_from_slice(&(count as u32).to_le_bytes());
    out.extend_from_slice(&has_more.to_le_bytes());
    out.extend_from_slice(&(page_bytes as u64).to_le_bytes());
    for range in batch.records.get(start_index..end_index).ok_or(CORRUPT)? {
        let slice = batch.storage.get(range.clone()).ok_or(CORRUPT)?;
        out.extend_from_slice(slice);
    }
    Ok(out)
}

enum NextOutcome {
    Ready { page: Vec<u8>, lease: LeaseGuard },
    InsufficientCapacity { required: u64, lease: LeaseGuard },
}

fn next_page_prepare(token: u64, max_records: u32, capacity: usize) -> Result<NextOutcome, i32> {
    let (batch, start_index) = {
        let mut store = cursors()?;
        if token == 0 || token >= store.next_token {
            return Err(ABSENT);
        }
        let cursor = store.cursors.get_mut(&token).ok_or(STALE)?;
        if cursor.closing || cursor.cancelled {
            return Err(STALE);
        }
        if cursor.active_leases > 0 {
            return Err(BUSY);
        }
        cursor.active_leases = 1;
        (Arc::clone(&cursor.batch), cursor.offset)
    };
    let lease = LeaseGuard::new(token);

    #[cfg(test)]
    run_test_next_hook(token);

    // Compute exact required size BEFORE any page allocation.
    let (page_bytes, count, new_offset) = page_required_size(&batch, start_index, max_records)?;

    if capacity < page_bytes {
        // Commit point for capacity query: verify not closed/cancelled under lock,
        // keeping the lease active until caller's `*written_or_required` write completes.
        let store = cursors()?;
        let cursor = store.cursors.get(&token).ok_or(STALE)?;
        if cursor.closing || cursor.cancelled {
            return Err(STALE);
        }
        return Ok(NextOutcome::InsufficientCapacity {
            required: page_bytes as u64,
            lease,
        });
    }

    // Materialize page bytes from immutable Arc outside the cursor store lock.
    let page = serialize_page(token, &batch, start_index, page_bytes, count, new_offset)?;

    {
        let mut store = cursors()?;
        let cursor = store.cursors.get_mut(&token).ok_or(STALE)?;
        if cursor.closing || cursor.cancelled {
            return Err(STALE);
        }
        cursor.offset = new_offset;
    }

    Ok(NextOutcome::Ready { page, lease })
}

fn close_cursor(token: u64) -> Result<(), i32> {
    let mut store = cursors()?;
    if token == 0 || token >= store.next_token {
        return Err(ABSENT);
    }
    let Some(cursor) = store.cursors.get_mut(&token) else {
        return Err(ABSENT);
    };
    // Immediately reject new acquisitions and cancel any in-flight pending page work.
    cursor.closing = true;
    cursor.cancelled = true;
    if cursor.active_leases > 0 {
        // OURS: active lease in flight -> retain cursor unfreed and return BUSY so caller retries.
        return Err(BUSY);
    }
    if let Some(removed) = store.cursors.remove(&token) {
        store.total_retained_bytes = store
            .total_retained_bytes
            .saturating_sub(removed.batch.storage.len());
    }
    Ok(())
}

/// Returns the ABI version (`1`) for attribute batch cursors.
#[no_mangle]
pub extern "C" fn narwhal_attribute_records_abi() -> u32 {
    ABI_VERSION
}

/// Validate and admit an `NWARB01` attribute batch into an immutable owned cursor.
/// On success, writes a nonzero generation-tagged token to `*cursor_token` and
/// returns `NARWHAL_ATTR_OK` (`0`). On any failure, `*cursor_token` is untouched.
///
/// # Safety
/// `request` must address one aligned `AttributeRecordsOpenRequestV1`; when
/// `request.batch_len > 0`, `request.batch` must address `batch_len` readable
/// bytes for the duration of this call; `cursor_token` must address one aligned,
/// writable `u64` that does not overlap `request` or `request.batch`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_attribute_records_open_v1(
    request: *const AttributeRecordsOpenRequestV1,
    cursor_token: *mut u64,
) -> i32 {
    if request.is_null() || cursor_token.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<AttributeRecordsOpenRequestV1>())
        || !(cursor_token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    // SAFETY: non-null pointer; read_unaligned reads the leading ABI header safely.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION {
        return UNSUPPORTED_VERSION;
    }
    if record_size != OPEN_REQUEST_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and ABI/size matched.
    let req = unsafe { std::ptr::read(request) };
    if req.flags != 0 {
        return INVALID;
    }
    let Ok(batch_len) = usize::try_from(req.batch_len) else {
        return LIMIT;
    };
    if batch_len > MAX_BATCH_BYTES {
        return LIMIT;
    }
    if !span_is_valid(req.batch, batch_len) {
        return INVALID;
    }
    let token_addr = cursor_token as usize;
    let token_len = std::mem::size_of::<u64>();
    if ranges_overlap(
        token_addr,
        token_len,
        request as usize,
        OPEN_REQUEST_SIZE as usize,
    ) || ranges_overlap(token_addr, token_len, req.batch as usize, batch_len)
    {
        return INVALID;
    }

    // SAFETY: span validated above; slice is borrowed for this call only.
    let batch = if batch_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(req.batch, batch_len) }
    };

    match catch_unwind(AssertUnwindSafe(|| open_batch(batch))) {
        Ok(Ok(token)) => {
            // SAFETY: caller provided one aligned, non-overlapping writable u64.
            unsafe { *cursor_token = token };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read the next page of immutable attribute records into `request->output`.
/// Uses caller-capacity / query-required-length semantics:
/// - Insufficient capacity (`capacity < required`, including `NULL, 0` query)
///   writes `required` to `*written_or_required`, leaves `output` untouched,
///   leaves the cursor unadvanced, and returns `NARWHAL_ATTR_CAPACITY` (`2`).
/// - Sufficient capacity copies the page into `output`, writes `written` to
///   `*written_or_required`, advances the cursor, and returns `NARWHAL_ATTR_OK` (`0`).
/// - All other failures leave `output` and `*written_or_required` untouched.
///
/// # Safety
/// `request` must address one aligned `AttributeRecordsNextRequestV1`; when
/// `request.capacity > 0`, `request.output` must address `capacity` writable bytes;
/// `written_or_required` must address one aligned, writable `u64`; output buffers
/// must not alias `request` or each other.
#[no_mangle]
pub unsafe extern "C" fn narwhal_attribute_records_next_v1(
    request: *const AttributeRecordsNextRequestV1,
    written_or_required: *mut u64,
) -> i32 {
    if request.is_null() || written_or_required.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<AttributeRecordsNextRequestV1>())
        || !(written_or_required as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    // SAFETY: non-null pointer; read_unaligned reads the leading ABI header safely.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION {
        return UNSUPPORTED_VERSION;
    }
    if record_size != NEXT_REQUEST_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and ABI/size matched.
    let req = unsafe { std::ptr::read(request) };
    if req.flags != 0 || req.max_records == 0 {
        return INVALID;
    }
    if req.max_records > MAX_PAGE_RECORDS {
        return LIMIT;
    }
    let Ok(capacity) = usize::try_from(req.capacity) else {
        return LIMIT;
    };
    if !span_is_valid(req.output, capacity) {
        return INVALID;
    }

    let req_addr = request as usize;
    let out_addr = req.output as usize;
    let wr_addr = written_or_required as usize;
    let wr_len = std::mem::size_of::<u64>();
    if ranges_overlap(wr_addr, wr_len, req_addr, NEXT_REQUEST_SIZE as usize)
        || ranges_overlap(wr_addr, wr_len, out_addr, capacity)
        || ranges_overlap(out_addr, capacity, req_addr, NEXT_REQUEST_SIZE as usize)
    {
        return INVALID;
    }

    match catch_unwind(AssertUnwindSafe(|| {
        next_page_prepare(req.cursor_token, req.max_records, capacity)
    })) {
        Ok(Ok(NextOutcome::InsufficientCapacity {
            required,
            mut lease,
        })) => {
            // SAFETY: caller provided aligned, non-overlapping writable u64.
            unsafe { *written_or_required = required };
            lease.release_now();
            CAPACITY
        }
        Ok(Ok(NextOutcome::Ready { page, mut lease })) => {
            let written = page.len() as u64;
            if !page.is_empty() {
                // SAFETY: `capacity >= page.len()`, `output` non-null and non-overlapping.
                unsafe {
                    std::ptr::copy_nonoverlapping(page.as_ptr(), req.output, page.len());
                }
            }
            // SAFETY: caller provided aligned, non-overlapping writable u64.
            unsafe { *written_or_required = written };
            lease.release_now();
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Close and drain an owned attribute batch cursor.
/// Rejects new `next_v1` acquisitions immediately (`STALE`) and cancels pending
/// page work; if an active read lease is in flight, retains the cursor unfreed
/// and returns `NARWHAL_ATTR_BUSY` (`9`) for caller retry. Once drained, frees
/// the cursor and returns `NARWHAL_ATTR_OK` (`0`).
#[no_mangle]
pub extern "C" fn narwhal_attribute_records_close_v1(cursor_token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| close_cursor(cursor_token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Barrier};

    static SERIAL: Mutex<()> = Mutex::new(());

    fn minimal_batch() -> Vec<u8> {
        let uuid_a = [1u8; 16];
        let name = b"z";
        let archive = b"ATTR_ARCHIVE_A";
        let rec_size = RECORD_PREFIX_SIZE + name.len() + 2 * 4 + archive.len();
        let mut out = Vec::new();
        out.extend_from_slice(BATCH_MAGIC);
        out.extend_from_slice(&ABI_VERSION.to_le_bytes());
        out.extend_from_slice(&(BATCH_HEADER_SIZE as u32).to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());

        out.extend_from_slice(&ABI_VERSION.to_le_bytes());
        out.extend_from_slice(&(rec_size as u32).to_le_bytes());
        out.extend_from_slice(&uuid_a);
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&[2u8; 16]);
        out.extend_from_slice(&2i32.to_le_bytes());
        out.extend_from_slice(&(-1i32).to_le_bytes());
        out.extend_from_slice(&(-1i32).to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        out.extend_from_slice(&[1, 2, 3, 255]);
        out.extend_from_slice(&[0, 0, 0, 255]);
        out.extend_from_slice(&0.25f64.to_le_bytes());
        out.push(1);
        out.push(0);
        out.push(0);
        out.push(0);
        out.push(1);
        out.push(0);
        out.push(1);
        out.push(0);
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(archive.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&1i32.to_le_bytes());
        out.extend_from_slice(&3i32.to_le_bytes());
        out.extend_from_slice(archive);
        out
    }

    #[test]
    fn close_while_lease_active_returns_busy_rejects_new_next_cancels_pending_and_drains_on_retry()
    {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let batch = minimal_batch();
        let open_req = AttributeRecordsOpenRequestV1 {
            abi_version: ABI_VERSION,
            record_size: OPEN_REQUEST_SIZE,
            flags: 0,
            batch: batch.as_ptr(),
            batch_len: batch.len() as u64,
        };
        let mut token = 0u64;
        assert_eq!(
            unsafe { narwhal_attribute_records_open_v1(&open_req, &mut token) },
            OK
        );
        assert_ne!(token, 0);

        let entered = Arc::new(Barrier::new(2));
        let proceed = Arc::new(Barrier::new(2));
        {
            let entered = Arc::clone(&entered);
            let proceed = Arc::clone(&proceed);
            let hook_slot = TEST_NEXT_HOOK.get_or_init(|| Mutex::new(None));
            *hook_slot.lock().unwrap() = Some(Box::new(move |_| {
                entered.wait();
                proceed.wait();
            }));
        }

        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let mut out = vec![0xAAu8; 512];
            let mut written = 999u64;
            let req = AttributeRecordsNextRequestV1 {
                abi_version: ABI_VERSION,
                record_size: NEXT_REQUEST_SIZE,
                cursor_token: token,
                max_records: 1,
                flags: 0,
                output: out.as_mut_ptr(),
                capacity: out.len() as u64,
            };
            let status = unsafe { narwhal_attribute_records_next_v1(&req, &mut written) };
            tx.send((status, written, out)).unwrap();
        });

        // Wait until the worker thread holds the active read lease outside the lock.
        entered.wait();

        // Closing while leased returns BUSY and must NOT free the cursor yet.
        assert_eq!(narwhal_attribute_records_close_v1(token), BUSY);

        // New next_v1 acquisition while closing is rejected immediately with STALE.
        let mut probe_buf = [0x55u8; 64];
        let mut probe_written = 777u64;
        let probe_req = AttributeRecordsNextRequestV1 {
            abi_version: ABI_VERSION,
            record_size: NEXT_REQUEST_SIZE,
            cursor_token: token,
            max_records: 1,
            flags: 0,
            output: probe_buf.as_mut_ptr(),
            capacity: probe_buf.len() as u64,
        };
        assert_eq!(
            unsafe { narwhal_attribute_records_next_v1(&probe_req, &mut probe_written) },
            STALE
        );
        assert_eq!(probe_written, 777);
        assert!(probe_buf.iter().all(|b| *b == 0x55));

        // Unblock the in-flight next_v1 worker: it sees cancellation, leaves output untouched, returns STALE.
        proceed.wait();
        let (in_flight_status, in_flight_written, in_flight_out) = rx.recv().unwrap();
        handle.join().unwrap();
        assert_eq!(in_flight_status, STALE);
        assert_eq!(in_flight_written, 999);
        assert!(in_flight_out.iter().all(|b| *b == 0xAA));

        // Retry close_v1 after active lease drained -> OK, then double-close -> ABSENT, next -> STALE.
        assert_eq!(narwhal_attribute_records_close_v1(token), OK);
        assert_eq!(narwhal_attribute_records_close_v1(token), ABSENT);
        assert_eq!(
            unsafe { narwhal_attribute_records_next_v1(&probe_req, &mut probe_written) },
            STALE
        );
    }
}
