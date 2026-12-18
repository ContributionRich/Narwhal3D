//! Native exact STEP batch export worker and refusal ownership (#677, OURS policy).
//!
//! Owns input exact BinTools BRep bytes + UUID/name/representation/recipe,
//! all-or-nothing analytic admission and named per-object refusal, input pins,
//! cancellation (draining pins), close-and-drain (`BUSY` while worker lease is
//! active), and atomic sibling-temp-and-replace output. No new STEP serializer
//! and no Python OCCT callbacks.

use std::{
    collections::{HashMap, HashSet},
    ffi::{CString, c_char, c_void},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    mem::{align_of, size_of},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub const ABI_VERSION: u32 = 1;
pub const RESULT_HEADER_SIZE: usize = 80;
pub const REFUSAL_PREFIX_SIZE: usize = 48;

pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const BUSY: i32 = 2;
pub const INVALID: i32 = 3;
pub const CANCELLED: i32 = 4;
pub const LIMIT: i32 = 5;
pub const REFUSED: i32 = 6;
pub const PANIC: i32 = 7;
pub const POISONED: i32 = 8;
pub const UNAVAILABLE: i32 = 9;
pub const KERNEL_ERROR: i32 = 10;
pub const IO_ERROR: i32 = 11;

pub const STATE_QUEUED: u32 = 1;
pub const STATE_RUNNING: u32 = 2;
pub const STATE_SUCCEEDED: u32 = 3;
pub const STATE_REFUSED: u32 = 4;
pub const STATE_CANCELLED: u32 = 5;
pub const STATE_FAILED: u32 = 6;

// OURS: bounded admission limits for this worker ABI.
pub const MAX_ITEMS: usize = 65_536;
pub const MAX_JOBS: usize = 1_024;
pub const MAX_BYTES: usize = 512 * 1024 * 1024;
const MAX_NAME_BYTES: usize = 4_096;
const MAX_REPR_BYTES: usize = 128;
const MAX_RECIPE_BYTES: usize = 256 * 1024 * 1024;
const MAX_UNIT_BYTES: usize = 64;
const MAX_PATH_BYTES: usize = 8_192;

const ADAPTER_BUFFER_TOO_SMALL: i32 = 1;
const GEOMETRY_CORE_ENV: &str = "NARWHAL_GEOMETRY_CORE";

pub type CompoundExportFn = unsafe extern "C" fn(
    context: *mut c_void,
    inputs: *const *const u8,
    lengths: *const usize,
    count: usize,
    unit: *const c_char,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> i32;

#[repr(C)]
pub struct NarwhalStepExportItemV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub uuid: [u8; 16],
    pub flags: u32,
    pub reserved: u32,
    pub name: *const u8,
    pub name_len: usize,
    pub representation: *const u8,
    pub representation_len: usize,
    pub brep: *const u8,
    pub brep_len: usize,
    pub recipe: *const u8,
    pub recipe_len: usize,
}

#[repr(C)]
pub struct NarwhalStepExportJobStartV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub items: *const NarwhalStepExportItemV1,
    pub item_count: usize,
    pub unit: *const u8,
    pub unit_len: usize,
    pub destination_path: *const u8,
    pub destination_path_len: usize,
    pub compound_export_fn: Option<CompoundExportFn>,
    pub export_context: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NarwhalStepExportJobPollV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub state: u32,
    pub status: i32,
    pub generation: u64,
    pub item_count: u64,
    pub admitted_count: u64,
    pub refused_count: u64,
    pub pinned_count: u64,
    pub step_byte_len: u64,
}

const ITEM_SIZE: usize = size_of::<NarwhalStepExportItemV1>();
const START_SIZE: usize = size_of::<NarwhalStepExportJobStartV1>();
const _: () = assert!(ITEM_SIZE == 96);
const _: () = assert!(START_SIZE == 80);
const _: () = assert!(size_of::<NarwhalStepExportJobPollV1>() == 64);

#[derive(Clone)]
struct ExportCallback {
    func: CompoundExportFn,
    context: *mut c_void,
}

// SAFETY: documented ABI contract requires caller-supplied native C callbacks and
// contexts to remain valid and thread-safe until terminal poll or release_v1.
unsafe impl Send for ExportCallback {}

#[derive(Clone)]
struct PinnedInput {
    uuid: [u8; 16],
    name: Arc<str>,
    representation: Arc<str>,
    brep: Arc<[u8]>,
    _recipe: Option<Arc<str>>,
}

struct RefusalRecord {
    uuid: [u8; 16],
    name: String,
    representation: String,
    reason: String,
}

struct Job {
    generation: u64,
    state: u32,
    status: i32,
    item_count: u64,
    admitted_count: u64,
    refused_count: u64,
    step_byte_len: u64,
    in_flight: bool,
    closing: bool,
    cancel_flag: Arc<AtomicBool>,
    pins: Vec<PinnedInput>,
    result_bytes: Option<Vec<u8>>,
}

struct JobStore {
    next_token: u64,
    next_generation: u64,
    jobs: HashMap<u64, Job>,
}

static JOBS: OnceLock<Mutex<JobStore>> = OnceLock::new();
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn jobs() -> Result<std::sync::MutexGuard<'static, JobStore>, i32> {
    JOBS.get_or_init(|| {
        Mutex::new(JobStore {
            next_token: 1,
            next_generation: 1,
            jobs: HashMap::new(),
        })
    })
    .lock()
    .map_err(|_| POISONED)
}

fn span_is_valid<T>(pointer: *const T, count: usize) -> bool {
    if count == 0 {
        return true;
    }
    if pointer.is_null() || !(pointer as usize).is_multiple_of(align_of::<T>()) {
        return false;
    }
    let Some(bytes) = count.checked_mul(size_of::<T>()) else {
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

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

struct ResultPayload<'a> {
    token: u64,
    generation: u64,
    state: u32,
    status: i32,
    item_count: u64,
    admitted_count: u64,
    unit: &'a str,
    message: &'a str,
    step: &'a [u8],
    refusals: &'a [RefusalRecord],
}

fn serialize_result(payload: &ResultPayload<'_>) -> Result<Vec<u8>, i32> {
    let mut total: usize = RESULT_HEADER_SIZE
        .checked_add(payload.unit.len())
        .and_then(|n| n.checked_add(payload.message.len()))
        .and_then(|n| n.checked_add(payload.step.len()))
        .ok_or(LIMIT)?;
    for refusal in payload.refusals {
        let rec_len = REFUSAL_PREFIX_SIZE
            .checked_add(refusal.name.len())
            .and_then(|n| n.checked_add(refusal.representation.len()))
            .and_then(|n| n.checked_add(refusal.reason.len()))
            .ok_or(LIMIT)?;
        if rec_len > u32::MAX as usize {
            return Err(LIMIT);
        }
        total = total.checked_add(rec_len).ok_or(LIMIT)?;
    }
    if total > MAX_BYTES {
        return Err(LIMIT);
    }
    let mut out = Vec::with_capacity(total);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, RESULT_HEADER_SIZE as u32);
    put_u64(&mut out, payload.token);
    put_u64(&mut out, payload.generation);
    put_u32(&mut out, payload.state);
    put_i32(&mut out, payload.status);
    put_u64(&mut out, payload.item_count);
    put_u64(&mut out, payload.admitted_count);
    put_u64(&mut out, payload.refusals.len() as u64);
    put_u64(&mut out, payload.unit.len() as u64);
    put_u64(&mut out, payload.message.len() as u64);
    put_u64(&mut out, payload.step.len() as u64);
    out.extend_from_slice(payload.unit.as_bytes());
    out.extend_from_slice(payload.message.as_bytes());
    out.extend_from_slice(payload.step);
    for refusal in payload.refusals {
        let rec_size = REFUSAL_PREFIX_SIZE
            + refusal.name.len()
            + refusal.representation.len()
            + refusal.reason.len();
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, rec_size as u32);
        out.extend_from_slice(&refusal.uuid);
        put_u64(&mut out, refusal.name.len() as u64);
        put_u64(&mut out, refusal.representation.len() as u64);
        put_u64(&mut out, refusal.reason.len() as u64);
        out.extend_from_slice(refusal.name.as_bytes());
        out.extend_from_slice(refusal.representation.as_bytes());
        out.extend_from_slice(refusal.reason.as_bytes());
    }
    Ok(out)
}

fn read_utf8_span(ptr: *const u8, len: usize, max_len: usize) -> Result<String, i32> {
    if len > max_len {
        return Err(LIMIT);
    }
    if len == 0 {
        return Ok(String::new());
    }
    if !span_is_valid(ptr, len) {
        return Err(INVALID);
    }
    // SAFETY: validated non-null, non-wrapping span of `len` bytes for this call.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    if bytes.contains(&0) {
        return Err(INVALID);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    Ok(text.to_owned())
}

fn map_step_unit(unit: &str) -> Option<&'static str> {
    match unit {
        "Millimeters" | "MM" => Some("MM"),
        "Centimeters" | "CM" => Some("CM"),
        "Meters" | "M" => Some("M"),
        "Kilometers" | "KM" => Some("KM"),
        "Inches" | "INCH" => Some("INCH"),
        "Feet" | "FT" => Some("FT"),
        "Microns" | "UM" => Some("UM"),
        "Miles" | "MI" => Some("MI"),
        "Mils" | "MIL" => Some("MIL"),
        "Microinches" | "UIN" => Some("UIN"),
        _ => None,
    }
}

struct ParsedStart {
    pins: Vec<PinnedInput>,
    unit: String,
    destination_path: Option<PathBuf>,
    callback: Option<ExportCallback>,
}

fn parse_start_inputs(
    request: &NarwhalStepExportJobStartV1,
    token_address: usize,
) -> Result<ParsedStart, i32> {
    if request.flags != 0 || request.reserved != 0 {
        return Err(INVALID);
    }
    if request.compound_export_fn.is_none() && !request.export_context.is_null() {
        return Err(INVALID);
    }
    if request.item_count > MAX_ITEMS {
        return Err(LIMIT);
    }
    if !span_is_valid(request.items, request.item_count) {
        return Err(INVALID);
    }
    let token_len = size_of::<u64>();
    let items_byte_len = request.item_count.checked_mul(ITEM_SIZE).ok_or(LIMIT)?;
    if ranges_overlap(
        token_address,
        token_len,
        request.items as usize,
        items_byte_len,
    ) || ranges_overlap(
        token_address,
        token_len,
        request.unit as usize,
        request.unit_len,
    ) || ranges_overlap(
        token_address,
        token_len,
        request.destination_path as usize,
        request.destination_path_len,
    ) {
        return Err(INVALID);
    }

    let unit = read_utf8_span(request.unit, request.unit_len, MAX_UNIT_BYTES)?;
    let destination_path = if request.destination_path_len == 0 {
        None
    } else {
        let raw = read_utf8_span(
            request.destination_path,
            request.destination_path_len,
            MAX_PATH_BYTES,
        )?;
        let path = PathBuf::from(raw);
        if path.as_os_str().is_empty() || path.file_name().is_none() {
            return Err(INVALID);
        }
        Some(path)
    };

    let mut seen_uuids: HashSet<[u8; 16]> = HashSet::with_capacity(request.item_count);
    let mut pins: Vec<PinnedInput> = Vec::with_capacity(request.item_count);
    let mut total_brep_bytes: usize = 0;

    for index in 0..request.item_count {
        // SAFETY: `request.items` was validated for `request.item_count` aligned items.
        let item_ptr = unsafe { request.items.add(index) };
        let (item_abi, item_size) = unsafe {
            (
                std::ptr::read_unaligned(item_ptr.cast::<u32>()),
                std::ptr::read_unaligned(item_ptr.cast::<u32>().add(1)),
            )
        };
        if item_abi != ABI_VERSION || item_size as usize != ITEM_SIZE {
            return Err(INVALID);
        }
        // SAFETY: aligned, valid item_abi and item_size checked above.
        let item = unsafe { std::ptr::read(item_ptr) };
        if item.flags != 0 || item.reserved != 0 {
            return Err(INVALID);
        }
        if item.uuid == [0u8; 16] || !seen_uuids.insert(item.uuid) {
            return Err(INVALID);
        }
        if ranges_overlap(token_address, token_len, item.name as usize, item.name_len)
            || ranges_overlap(
                token_address,
                token_len,
                item.representation as usize,
                item.representation_len,
            )
            || ranges_overlap(token_address, token_len, item.brep as usize, item.brep_len)
            || ranges_overlap(
                token_address,
                token_len,
                item.recipe as usize,
                item.recipe_len,
            )
        {
            return Err(INVALID);
        }
        let name = read_utf8_span(item.name, item.name_len, MAX_NAME_BYTES)?;
        let representation =
            read_utf8_span(item.representation, item.representation_len, MAX_REPR_BYTES)?;
        if item.brep_len > MAX_BYTES {
            return Err(LIMIT);
        }
        if !span_is_valid(item.brep, item.brep_len) {
            return Err(INVALID);
        }
        total_brep_bytes = total_brep_bytes.checked_add(item.brep_len).ok_or(LIMIT)?;
        if total_brep_bytes > MAX_BYTES {
            return Err(LIMIT);
        }
        let brep: Arc<[u8]> = if item.brep_len == 0 {
            Arc::from(&[][..])
        } else {
            // SAFETY: validated non-null, non-wrapping span of `item.brep_len` bytes.
            let raw = unsafe { std::slice::from_raw_parts(item.brep, item.brep_len) };
            Arc::from(raw)
        };
        let recipe = if item.recipe_len == 0 {
            None
        } else {
            let text = read_utf8_span(item.recipe, item.recipe_len, MAX_RECIPE_BYTES)?;
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(serde_json::Value::Object(_)) => Some(Arc::from(text)),
                _ => return Err(INVALID),
            }
        };
        pins.push(PinnedInput {
            uuid: item.uuid,
            name: Arc::from(name),
            representation: Arc::from(representation),
            brep,
            _recipe: recipe,
        });
    }

    let callback = request.compound_export_fn.map(|func| ExportCallback {
        func,
        context: request.export_context,
    });
    Ok(ParsedStart {
        pins,
        unit,
        destination_path,
        callback,
    })
}

fn evaluate_admission(
    pins: &[PinnedInput],
    raw_unit: &str,
) -> (Option<&'static str>, u64, Vec<RefusalRecord>, String) {
    let mut refusals: Vec<RefusalRecord> = Vec::new();
    let mut admitted: u64 = 0;

    for pin in pins {
        let display_name = if pin.name.is_empty() {
            "?"
        } else {
            pin.name.as_ref()
        };
        match pin.representation.as_ref() {
            "analytic" | "analytic-master" => {
                if pin.brep.is_empty() {
                    refusals.push(RefusalRecord {
                        uuid: pin.uuid,
                        name: display_name.to_owned(),
                        representation: pin.representation.to_string(),
                        reason: format!(
                            "{display_name} (no analytic solid behind it -- curves and plain surfaces are not exported to STEP yet)"
                        ),
                    });
                } else {
                    admitted = admitted.saturating_add(1);
                }
            }
            "mesh-derived" => {
                refusals.push(RefusalRecord {
                    uuid: pin.uuid,
                    name: display_name.to_owned(),
                    representation: pin.representation.to_string(),
                    reason: format!(
                        "{display_name} (STEP export needs analytic geometry, but this is mesh-derived (faceted; curved faces are approximated))"
                    ),
                });
            }
            other => {
                refusals.push(RefusalRecord {
                    uuid: pin.uuid,
                    name: display_name.to_owned(),
                    representation: pin.representation.to_string(),
                    reason: format!(
                        "{display_name} (STEP export needs analytic geometry, but representation '{other}' is not analytic)"
                    ),
                });
            }
        }
    }

    let mapped_unit = map_step_unit(raw_unit);
    if mapped_unit.is_none() {
        let msg = format!(
            "STEP export of a {raw_unit} model is not implemented yet (STEP has no unit for it here) -- nothing was written"
        );
        return (None, admitted, refusals, msg);
    }
    if !refusals.is_empty() {
        let joined = refusals
            .iter()
            .map(|r| r.reason.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        return (
            mapped_unit,
            admitted,
            refusals,
            format!("STEP export REFUSED, nothing written: {joined}"),
        );
    }
    if pins.is_empty() {
        return (mapped_unit, 0, refusals, "nothing to export".to_owned());
    }
    (mapped_unit, admitted, refusals, String::new())
}

fn map_geometry_error(code: i32) -> (i32, String) {
    match code {
        -1 => (INVALID, "STEP SDK rejected invalid export input".to_owned()),
        -2 => (LIMIT, "STEP SDK buffer or item limit exceeded".to_owned()),
        -5 => (
            KERNEL_ERROR,
            "STEP SDK refused malformed BinTools BRep bytes".to_owned(),
        ),
        -7 => (
            REFUSED,
            "STEP SDK policy refused unsupported unit or shape".to_owned(),
        ),
        _ => (
            KERNEL_ERROR,
            format!("STEP SDK export failed with status {code}"),
        ),
    }
}

fn map_geometry_i64_error(code: i64) -> (i32, String) {
    match i32::try_from(code) {
        Ok(narrow) => map_geometry_error(narrow),
        Err(_) => (
            KERNEL_ERROR,
            format!("STEP SDK export failed with status {code}"),
        ),
    }
}

#[cfg(unix)]
mod dynlib {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    const RTLD_NOW: i32 = 2;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> i32;
    }

    pub(super) struct LoadedLibrary {
        handle: *mut c_void,
    }

    impl LoadedLibrary {
        pub(super) fn open(path: &Path) -> Option<Self> {
            let cpath = CString::new(path.as_os_str().as_bytes()).ok()?;
            // SAFETY: valid NUL-terminated path for dlopen.
            let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_NOW) };
            (!handle.is_null()).then_some(Self { handle })
        }

        pub(super) unsafe fn symbol(&self, name: &CStrLike) -> Option<*mut c_void> {
            // SAFETY: valid handle from dlopen and static NUL-terminated ASCII name.
            let ptr = unsafe { dlsym(self.handle, name.as_ptr()) };
            (!ptr.is_null()).then_some(ptr)
        }
    }

    impl Drop for LoadedLibrary {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: handle came from dlopen.
                unsafe {
                    let _ = dlclose(self.handle);
                }
            }
        }
    }

    pub(super) type CStrLike = std::ffi::CStr;
}

#[cfg(windows)]
mod dynlib {
    use super::*;
    use std::os::windows::ffi::OsStrExt;

    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(lib_file_name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, proc_name: *const c_char) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    pub(super) struct LoadedLibrary {
        handle: *mut c_void,
    }

    impl LoadedLibrary {
        pub(super) fn open(path: &Path) -> Option<Self> {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            // SAFETY: valid NUL-terminated UTF-16 path; altered search path resolves sibling OCCT DLLs.
            let handle = unsafe {
                LoadLibraryExW(
                    wide.as_ptr(),
                    std::ptr::null_mut(),
                    LOAD_WITH_ALTERED_SEARCH_PATH,
                )
            };
            (!handle.is_null()).then_some(Self { handle })
        }

        pub(super) unsafe fn symbol(&self, name: &CStrLike) -> Option<*mut c_void> {
            // SAFETY: valid module handle and static NUL-terminated ASCII name.
            let ptr = unsafe { GetProcAddress(self.handle, name.as_ptr()) };
            (!ptr.is_null()).then_some(ptr)
        }
    }

    impl Drop for LoadedLibrary {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: handle came from LoadLibraryExW.
                unsafe {
                    let _ = FreeLibrary(self.handle);
                }
            }
        }
    }

    pub(super) type CStrLike = std::ffi::CStr;
}

type AdapterCompoundFn = unsafe extern "C" fn(
    inputs: *const *const u8,
    lengths: *const usize,
    count: usize,
    unit: *const c_char,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> i32;

type GeometrySingleStepFn = unsafe extern "C" fn(
    input: *const u8,
    length: usize,
    unit: *const c_char,
    output: *mut u8,
    capacity: usize,
) -> i64;

fn run_two_pass_compound(
    invoke: impl Fn(*mut u8, usize, *mut usize) -> i32,
) -> Result<Vec<u8>, (i32, String)> {
    let mut required: usize = 0;
    let first = invoke(std::ptr::null_mut(), 0, &mut required);
    if first != OK && first != ADAPTER_BUFFER_TOO_SMALL {
        return Err(map_geometry_error(first));
    }
    if required == 0 || required > MAX_BYTES {
        return Err((
            LIMIT,
            "STEP SDK reported invalid or oversized STEP output".to_owned(),
        ));
    }
    let mut buffer = vec![0u8; required];
    let mut written: usize = 0;
    let second = invoke(buffer.as_mut_ptr(), buffer.len(), &mut written);
    if second != OK {
        return Err(map_geometry_error(second));
    }
    if written == 0 || written > buffer.len() {
        return Err((
            KERNEL_ERROR,
            "STEP SDK output length mismatch between passes".to_owned(),
        ));
    }
    buffer.truncate(written);
    Ok(buffer)
}

fn invoke_sdk_export(
    pins: &[PinnedInput],
    unit: &str,
    callback: Option<&ExportCallback>,
) -> Result<Vec<u8>, (i32, String)> {
    let unit_c =
        CString::new(unit).map_err(|_| (INVALID, "STEP unit contains interior NUL".to_owned()))?;
    let ptrs: Vec<*const u8> = pins.iter().map(|p| p.brep.as_ptr()).collect();
    let lens: Vec<usize> = pins.iter().map(|p| p.brep.len()).collect();

    if let Some(cb) = callback {
        return run_two_pass_compound(|out, cap, req| unsafe {
            (cb.func)(
                cb.context,
                ptrs.as_ptr(),
                lens.as_ptr(),
                ptrs.len(),
                unit_c.as_ptr(),
                out,
                cap,
                req,
            )
        });
    }

    let Some(lib_path) = std::env::var_os(GEOMETRY_CORE_ENV).filter(|v| !v.is_empty()) else {
        return Err((
            UNAVAILABLE,
            "native STEP export SDK is unavailable (NARWHAL_GEOMETRY_CORE not configured)"
                .to_owned(),
        ));
    };
    let lib_path = PathBuf::from(lib_path);
    if !lib_path.is_file() {
        return Err((
            UNAVAILABLE,
            format!(
                "native STEP export SDK library is missing: {}",
                lib_path.display()
            ),
        ));
    }
    let Some(library) = dynlib::LoadedLibrary::open(&lib_path) else {
        return Err((
            UNAVAILABLE,
            format!(
                "native STEP export SDK could not be loaded: {}",
                lib_path.display()
            ),
        ));
    };

    // Prefer the additive compound wrapper when exported; for single-shape batches,
    // reuse the existing narwhal_geometry_core_step_export_v1 export.
    if let Some(sym) = unsafe { library.symbol(c"narwhal_occt_adapter_step_compound_export_v1") } {
        // SAFETY: symbol matches AdapterCompoundFn signature in step_adapter.inc.
        let func: AdapterCompoundFn = unsafe { std::mem::transmute(sym) };
        return run_two_pass_compound(|out, cap, req| unsafe {
            func(
                ptrs.as_ptr(),
                lens.as_ptr(),
                ptrs.len(),
                unit_c.as_ptr(),
                out,
                cap,
                req,
            )
        });
    }

    if let (Some(first_pin), true) = (pins.first(), pins.len() == 1)
        && let Some(sym) = unsafe { library.symbol(c"narwhal_geometry_core_step_export_v1") }
    {
        // SAFETY: symbol matches GeometrySingleStepFn in geometry_core/src/step.rs.
        let func: GeometrySingleStepFn = unsafe { std::mem::transmute(sym) };
        let required = unsafe {
            func(
                first_pin.brep.as_ptr(),
                first_pin.brep.len(),
                unit_c.as_ptr(),
                std::ptr::null_mut(),
                0,
            )
        };
        if required <= 0 {
            return Err(map_geometry_i64_error(required));
        }
        let Ok(required_len) = usize::try_from(required) else {
            return Err((LIMIT, "STEP SDK output size overflows usize".to_owned()));
        };
        if required_len > MAX_BYTES {
            return Err((
                LIMIT,
                "STEP SDK output exceeds maximum buffer size".to_owned(),
            ));
        }
        let mut buffer = vec![0u8; required_len];
        let written = unsafe {
            func(
                first_pin.brep.as_ptr(),
                first_pin.brep.len(),
                unit_c.as_ptr(),
                buffer.as_mut_ptr(),
                buffer.len(),
            )
        };
        if written != required {
            return Err(if written < 0 {
                map_geometry_i64_error(written)
            } else {
                (
                    KERNEL_ERROR,
                    "STEP SDK single-shape output changed between passes".to_owned(),
                )
            });
        }
        return Ok(buffer);
    }

    Err((
        UNAVAILABLE,
        "native STEP compound export wrapper narwhal_occt_adapter_step_compound_export_v1 is unavailable"
            .to_owned(),
    ))
}

#[cfg(windows)]
fn atomic_replace(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, replacement: *const u16, flags: u32) -> i32;
    }

    let source_w: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let target_w: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: valid NUL-terminated UTF-16 paths.
    let succeeded = unsafe {
        MoveFileExW(
            source_w.as_ptr(),
            target_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if succeeded == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn atomic_replace(source: &Path, target: &Path) -> io::Result<()> {
    fs::rename(source, target)
}

#[cfg(unix)]
fn sync_directory(path: &Path) {
    if let Ok(directory) = File::open(path) {
        let _ = directory.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) {}

fn create_sibling_temp(parent: &Path, target_name: &str) -> io::Result<(PathBuf, File)> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{target_name}.saving-{pid}-{seq}.tmp.step"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique sibling temporary STEP file",
    ))
}

fn write_atomic_destination(
    dest: &Path,
    bytes: &[u8],
    cancel_flag: &AtomicBool,
) -> Result<(), (i32, String)> {
    let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Err((
            INVALID,
            "destination path has no parent directory".to_owned(),
        ));
    };
    let Some(file_name) = dest.file_name().and_then(|n| n.to_str()) else {
        return Err((INVALID, "destination path has invalid file name".to_owned()));
    };
    if !parent.is_dir() {
        return Err((
            IO_ERROR,
            format!("destination folder does not exist: {}", parent.display()),
        ));
    }
    let (temp_path, mut file) = create_sibling_temp(parent, file_name)
        .map_err(|e| (IO_ERROR, format!("cannot create temporary STEP file: {e}")))?;

    let write_res = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err((
            IO_ERROR,
            format!("failed writing temporary STEP file: {err}"),
        ));
    }

    if cancel_flag.load(Ordering::Acquire) {
        let _ = fs::remove_file(&temp_path);
        return Err((
            CANCELLED,
            "STEP export cancelled before publication".to_owned(),
        ));
    }

    if let Err(err) = atomic_replace(&temp_path, dest) {
        let _ = fs::remove_file(&temp_path);
        return Err((IO_ERROR, format!("failed publishing STEP file: {err}")));
    }
    sync_directory(parent);
    Ok(())
}

fn finish_job(payload: &ResultPayload<'_>) {
    let encoded = serialize_result(payload);
    let Ok(mut store) = jobs() else {
        return;
    };
    let Some(job) = store.jobs.get_mut(&payload.token) else {
        return;
    };
    // Drain all input pins upon reaching terminal state.
    job.pins.clear();
    job.in_flight = false;
    match encoded {
        Ok(bytes) => {
            job.state = payload.state;
            job.status = payload.status;
            job.step_byte_len = if payload.state == STATE_SUCCEEDED {
                payload.step.len() as u64
            } else {
                0
            };
            job.result_bytes = Some(bytes);
        }
        Err(err_status) => {
            job.state = STATE_FAILED;
            job.status = err_status;
            job.step_byte_len = 0;
            job.result_bytes = serialize_result(&ResultPayload {
                token: payload.token,
                generation: payload.generation,
                state: STATE_FAILED,
                status: err_status,
                item_count: payload.item_count,
                admitted_count: payload.admitted_count,
                unit: payload.unit,
                message: "serialized STEP export result exceeded limit",
                step: &[],
                refusals: &[],
            })
            .ok();
        }
    }
}

fn run_worker(
    token: u64,
    generation: u64,
    pins: Vec<PinnedInput>,
    unit: String,
    destination: Option<PathBuf>,
    callback: Option<ExportCallback>,
    cancel_flag: Arc<AtomicBool>,
) {
    let item_count = pins.len() as u64;
    {
        let Ok(mut store) = jobs() else {
            return;
        };
        if let Some(job) = store.jobs.get_mut(&token) {
            if job.cancel_flag.load(Ordering::Acquire) {
                job.pins.clear();
                job.in_flight = false;
                job.state = STATE_CANCELLED;
                job.status = CANCELLED;
                job.result_bytes = serialize_result(&ResultPayload {
                    token,
                    generation,
                    state: STATE_CANCELLED,
                    status: CANCELLED,
                    item_count,
                    admitted_count: 0,
                    unit: &unit,
                    message: "STEP export cancelled before SDK execution",
                    step: &[],
                    refusals: &[],
                })
                .ok();
                return;
            }
            job.state = STATE_RUNNING;
        } else {
            return;
        }
    }

    if cancel_flag.load(Ordering::Acquire) {
        finish_job(&ResultPayload {
            token,
            generation,
            state: STATE_CANCELLED,
            status: CANCELLED,
            item_count,
            admitted_count: 0,
            unit: &unit,
            message: "STEP export cancelled",
            step: &[],
            refusals: &[],
        });
        return;
    }

    // Invoke native SDK outside all Rust locks.
    let sdk_result = invoke_sdk_export(&pins, &unit, callback.as_ref());
    if cancel_flag.load(Ordering::Acquire) {
        finish_job(&ResultPayload {
            token,
            generation,
            state: STATE_CANCELLED,
            status: CANCELLED,
            item_count,
            admitted_count: 0,
            unit: &unit,
            message: "STEP export cancelled after SDK execution; nothing written",
            step: &[],
            refusals: &[],
        });
        return;
    }

    let step_bytes = match sdk_result {
        Ok(bytes) => bytes,
        Err((err_status, msg)) => {
            let terminal_state = if err_status == REFUSED {
                STATE_REFUSED
            } else {
                STATE_FAILED
            };
            finish_job(&ResultPayload {
                token,
                generation,
                state: terminal_state,
                status: err_status,
                item_count,
                admitted_count: 0,
                unit: &unit,
                message: &msg,
                step: &[],
                refusals: &[],
            });
            return;
        }
    };

    if let Some(dest) = destination.as_deref()
        && let Err((err_status, msg)) = write_atomic_destination(dest, &step_bytes, &cancel_flag)
    {
        let terminal_state = if err_status == CANCELLED {
            STATE_CANCELLED
        } else {
            STATE_FAILED
        };
        finish_job(&ResultPayload {
            token,
            generation,
            state: terminal_state,
            status: err_status,
            item_count,
            admitted_count: 0,
            unit: &unit,
            message: &msg,
            step: &[],
            refusals: &[],
        });
        return;
    }

    let message = match destination {
        Some(dest) => format!(
            "Exported {} solid(s) to {} (analytic STEP, {unit})",
            pins.len(),
            dest.display()
        ),
        None => format!("Exported {} solid(s) (analytic STEP, {unit})", pins.len()),
    };
    finish_job(&ResultPayload {
        token,
        generation,
        state: STATE_SUCCEEDED,
        status: OK,
        item_count,
        admitted_count: item_count,
        unit: &unit,
        message: &message,
        step: &step_bytes,
        refusals: &[],
    });
}

fn start_impl(request: &NarwhalStepExportJobStartV1, token_address: usize) -> Result<u64, i32> {
    let parsed = parse_start_inputs(request, token_address)?;
    let item_count = parsed.pins.len() as u64;
    let (mapped_unit, admitted, refusals, refusal_msg) =
        evaluate_admission(&parsed.pins, &parsed.unit);

    let mut store = jobs()?;
    if store.jobs.len() >= MAX_JOBS {
        return Err(LIMIT);
    }
    let mut token = store.next_token;
    while token == 0 || store.jobs.contains_key(&token) {
        token = token.checked_add(1).ok_or(LIMIT)?;
    }
    let generation = store.next_generation;
    store.next_token = token.checked_add(1).ok_or(LIMIT)?;
    store.next_generation = generation.checked_add(1).ok_or(LIMIT)?;

    // Admission refusal or empty batch: complete immediately without launching SDK,
    // leave destination untouched, and drain pins immediately.
    if mapped_unit.is_none() || !refusals.is_empty() || parsed.pins.is_empty() {
        let unit_label = mapped_unit.unwrap_or(parsed.unit.as_str());
        let encoded = serialize_result(&ResultPayload {
            token,
            generation,
            state: STATE_REFUSED,
            status: REFUSED,
            item_count,
            admitted_count: admitted,
            unit: unit_label,
            message: &refusal_msg,
            step: &[],
            refusals: &refusals,
        })?;
        store.jobs.insert(
            token,
            Job {
                generation,
                state: STATE_REFUSED,
                status: REFUSED,
                item_count,
                admitted_count: admitted,
                refused_count: refusals.len() as u64,
                step_byte_len: 0,
                in_flight: false,
                closing: false,
                cancel_flag: Arc::new(AtomicBool::new(false)),
                pins: Vec::new(),
                result_bytes: Some(encoded),
            },
        );
        return Ok(token);
    }

    let step_unit = mapped_unit.unwrap_or("MM").to_owned();
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let worker_pins = parsed.pins.clone();
    store.jobs.insert(
        token,
        Job {
            generation,
            state: STATE_QUEUED,
            status: OK,
            item_count,
            admitted_count: admitted,
            refused_count: 0,
            step_byte_len: 0,
            in_flight: true,
            closing: false,
            cancel_flag: cancel_flag.clone(),
            pins: parsed.pins,
            result_bytes: None,
        },
    );

    let spawn_unit = step_unit.clone();
    let spawn_dest = parsed.destination_path;
    let spawn_cb = parsed.callback;
    let spawned = std::thread::Builder::new()
        .name(format!("nw-step-{token}"))
        .spawn(move || {
            run_worker(
                token,
                generation,
                worker_pins,
                spawn_unit,
                spawn_dest,
                spawn_cb,
                cancel_flag,
            );
        });

    if spawned.is_err() {
        store.jobs.remove(&token);
        return Err(IO_ERROR);
    }
    Ok(token)
}

/// Start an asynchronous exact STEP batch export job.
///
/// Validates all spans, versions, record sizes, UTF-8, UUID uniqueness, and
/// non-aliasing before creating a job or writing `*token`. On failure `*token`
/// is untouched.
///
/// # Safety
/// `request` addresses one aligned `NarwhalStepExportJobStartV1`; all non-zero
/// input spans remain valid for the duration of this call; `token` addresses one
/// aligned, writable `u64` disjoint from all input spans. If `compound_export_fn`
/// is `Some`, it must be a thread-safe native C/C++ function valid until the job
/// reaches a terminal state or `release_v1` succeeds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_step_export_job_start_v1(
    request: *const NarwhalStepExportJobStartV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(align_of::<NarwhalStepExportJobStartV1>())
        || !(token as usize).is_multiple_of(align_of::<u64>())
    {
        return INVALID;
    }
    let request_address = request as usize;
    let token_address = token as usize;
    if ranges_overlap(token_address, size_of::<u64>(), request_address, START_SIZE) {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and disjoint from `token`.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size as usize != START_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and validated header matches START_SIZE.
    let request = unsafe { std::ptr::read(request) };
    match catch_unwind(AssertUnwindSafe(|| start_impl(&request, token_address))) {
        Ok(Ok(value)) => {
            // SAFETY: `token` is non-null, aligned, writable, and disjoint from inputs.
            unsafe { std::ptr::write(token, value) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Poll job status, counts, and active pin count.
///
/// Writes all fields of `*out` via `ptr::write` without reading caller memory
/// (safe on uninitialized caller storage). On failure `*out` is untouched.
///
/// # Safety
/// `out` addresses one aligned, writable `NarwhalStepExportJobPollV1`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_step_export_job_poll_v1(
    token: u64,
    out: *mut NarwhalStepExportJobPollV1,
) -> i32 {
    if token == 0
        || out.is_null()
        || !(out as usize).is_multiple_of(align_of::<NarwhalStepExportJobPollV1>())
    {
        return INVALID;
    }
    let res = catch_unwind(AssertUnwindSafe(
        || -> Result<NarwhalStepExportJobPollV1, i32> {
            let store = jobs()?;
            let job = store.jobs.get(&token).ok_or(ABSENT)?;
            Ok(NarwhalStepExportJobPollV1 {
                abi_version: ABI_VERSION,
                record_size: size_of::<NarwhalStepExportJobPollV1>() as u32,
                state: job.state,
                status: job.status,
                generation: job.generation,
                item_count: job.item_count,
                admitted_count: job.admitted_count,
                refused_count: job.refused_count,
                pinned_count: job.pins.len() as u64,
                step_byte_len: job.step_byte_len,
            })
        },
    ));
    match res {
        Ok(Ok(poll)) => {
            // SAFETY: `out` is non-null, aligned, and writable; write without reading.
            unsafe { std::ptr::write(out, poll) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Request cancellation of an active STEP export job.
///
/// Marks the job cancelled so an in-flight worker aborts before atomic output
/// publication, cleans temporary files, and drains all pins.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_step_export_job_cancel_v1(token: u64) -> i32 {
    if token == 0 {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let store = jobs()?;
        let job = store.jobs.get(&token).ok_or(ABSENT)?;
        job.cancel_flag.store(true, Ordering::Release);
        Ok(())
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read the immutable serialized result record for a completed job.
///
/// Returns the required byte length, copying into `output` ONLY when
/// `capacity >= required`. Passing `output == NULL && capacity == 0` queries
/// the required length; insufficient capacity leaves `output` untouched.
/// While running or closing, returns `-BUSY` (`-2`). Unknown/released tokens
/// return `-ABSENT` (`-1`).
///
/// # Safety
/// `output` addresses `capacity` writable bytes (or is null with `capacity == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_step_export_job_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if token == 0 {
        return -(INVALID as i64);
    }
    if output.is_null() && capacity != 0 {
        return -(INVALID as i64);
    }
    if capacity > MAX_BYTES {
        return -(LIMIT as i64);
    }
    if capacity != 0 && (output as usize).checked_add(capacity).is_none() {
        return -(INVALID as i64);
    }
    let res = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<u8>, i32> {
        let store = jobs()?;
        let job = store.jobs.get(&token).ok_or(ABSENT)?;
        if job.closing || job.in_flight {
            return Err(BUSY);
        }
        job.result_bytes.clone().ok_or(BUSY)
    }));
    match res {
        Ok(Ok(bytes)) => {
            if bytes.len() <= capacity && !bytes.is_empty() {
                // SAFETY: capacity >= bytes.len(), output non-null and writable.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
                }
            }
            bytes.len() as i64
        }
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Close and release a job token, draining active leases before freeing.
///
/// If the worker is still running (`in_flight`), marks the job closing and
/// cancelled, rejects new reads, and returns `BUSY` (2) without freeing the
/// token — the caller retains the token and retries `release_v1` after drain.
/// Once drained, frees the job and returns `OK` (0). Unknown/released -> `ABSENT`.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_step_export_job_release_v1(token: u64) -> i32 {
    if token == 0 {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = jobs()?;
        let Some(job) = store.jobs.get_mut(&token) else {
            return Err(ABSENT);
        };
        if job.in_flight {
            job.closing = true;
            job.cancel_flag.store(true, Ordering::Release);
            return Err(BUSY);
        }
        let mut removed = store.jobs.remove(&token).ok_or(ABSENT)?;
        removed.pins.clear();
        Ok(())
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}
