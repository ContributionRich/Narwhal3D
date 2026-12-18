// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed Rust format, extension-alias, and option-default models for current
//! Import, Open, Export, Save, and SaveAs routes (#681, OURS policy).
//!
//! Covers route resolution, extension-alias normalization (e.g. `.STEP`/`.stp`),
//! active-project-path retention/adoption policy, and omitted-vs-explicit
//! validation of tolerance, angle, hairline, and CDR version. SDK geometry and
//! document I/O effects stay in their respective host/C++ layers; this module
//! models route/option admission and diagnostics only.
//!
//! OURS admission correction: Python's legacy `float(tolerance) if tolerance`
//! treated an explicit `0.0` tolerance or `0.0` angle as omitted and fell back
//! to the document tolerance / default mesh angle. Here, omitted (`None` / flag
//! clear) uses the document tolerance (default `0.01`) or default mesh angle
//! (`15.0`), whereas an explicit `0.0`, negative, `NaN`, or non-finite value
//! refuses explicitly (`STATUS_INVALID_TOLERANCE` / `STATUS_INVALID_ANGLE`).

use crate::MAX_OUTPUT_CAPACITY;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Mutex, OnceLock},
};

pub const ABI_VERSION: u32 = 1;
pub const REQUEST_SIZE: u32 = std::mem::size_of::<FileOptionResolveRequestV1>() as u32;
pub const RECORD_HEADER_SIZE: usize = 104;

// OURS: conservative admission bounds for path input and live resolved tokens.
pub const MAX_PATH_BYTES: usize = 32 * 1024;
pub const MAX_ACTIVE_RECORDS: usize = 4096;

pub const DEFAULT_DOCUMENT_TOLERANCE: f64 = 0.01;
pub const DEFAULT_MESH_ANGLE_DEG: f64 = 15.0;
pub const DEFAULT_HAIRLINE: bool = false;
pub const DEFAULT_CDR_VERSION: u32 = 15;

// Status codes (aligned with master_store / binding_restore_delta conventions).
pub const STATUS_OK: i32 = 0;
pub const STATUS_ABSENT: i32 = 1;
pub const STATUS_INVALID: i32 = 3;
pub const STATUS_LIMIT: i32 = 5;
pub const STATUS_PANIC: i32 = 7;
pub const STATUS_POISONED: i32 = 8;
pub const STATUS_NOT_IMPLEMENTED: i32 = 15;
pub const STATUS_INVALID_TOLERANCE: i32 = 16;
pub const STATUS_INVALID_ANGLE: i32 = 17;
pub const STATUS_INVALID_HAIRLINE: i32 = 18;
pub const STATUS_INVALID_CDR_VERSION: i32 = 19;
pub const STATUS_CLOSED: i32 = 20;
pub const STATUS_BUSY: i32 = 21;

// Request option-presence flags.
pub const OPT_HAS_TOLERANCE: u32 = 1 << 0;
pub const OPT_HAS_ANGLE_DEG: u32 = 1 << 1;
pub const OPT_HAS_HAIRLINE: u32 = 1 << 2;
pub const OPT_HAS_CDR_VERSION: u32 = 1 << 3;
pub const OPT_HAS_DOCUMENT_TOLERANCE: u32 = 1 << 4;
pub const VALID_REQUEST_FLAGS: u32 = OPT_HAS_TOLERANCE
    | OPT_HAS_ANGLE_DEG
    | OPT_HAS_HAIRLINE
    | OPT_HAS_CDR_VERSION
    | OPT_HAS_DOCUMENT_TOLERANCE;

// Resolved option_sources bitflags.
pub const SRC_TOLERANCE_EXPLICIT: u32 = 1 << 0;
pub const SRC_ANGLE_EXPLICIT: u32 = 1 << 1;
pub const SRC_HAIRLINE_EXPLICIT: u32 = 1 << 2;
pub const SRC_CDR_VERSION_EXPLICIT: u32 = 1 << 3;
pub const SRC_DOCUMENT_TOLERANCE_EXPLICIT: u32 = 1 << 4;
pub const SRC_EXTENSION_DEFAULTED: u32 = 1 << 5;
pub const SRC_TOLERANCE_APPLIES: u32 = 1 << 6;
pub const SRC_ANGLE_APPLIES: u32 = 1 << 7;
pub const SRC_HAIRLINE_APPLIES: u32 = 1 << 8;
pub const SRC_CDR_VERSION_APPLIES: u32 = 1 << 9;
pub const SRC_INTERCHANGE_ROUTE: u32 = 1 << 10;

pub type DocumentId = [u8; 16];

/// Supported file-IO workflow routes.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteKind {
    Import = 1,
    Open = 2,
    Export = 3,
    Save = 4,
    SaveAs = 5,
}

impl RouteKind {
    pub const fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Import),
            2 => Some(Self::Open),
            3 => Some(Self::Export),
            4 => Some(Self::Save),
            5 => Some(Self::SaveAs),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Import => "Import",
            Self::Open => "Open",
            Self::Export => "Export",
            Self::Save => "Save",
            Self::SaveAs => "SaveAs",
        }
    }
}

/// Canonical file formats supported by at least one current route.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileFormat {
    Narwhal = 1,
    ThreeDm = 2,
    Step = 3,
    Dxf = 4,
    Svg = 5,
    Cdr = 6,
    Pdf = 7,
    Ai = 8,
    Obj = 9,
    Stl = 10,
}

impl FileFormat {
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Narwhal => "narwhal",
            Self::ThreeDm => "3dm",
            Self::Step => "step",
            Self::Dxf => "dxf",
            Self::Svg => "svg",
            Self::Cdr => "cdr",
            Self::Pdf => "pdf",
            Self::Ai => "ai",
            Self::Obj => "obj",
            Self::Stl => "stl",
        }
    }

    pub const fn canonical_ext(self) -> &'static str {
        match self {
            Self::Narwhal => ".narwhal",
            Self::ThreeDm => ".3dm",
            Self::Step => ".step",
            Self::Dxf => ".dxf",
            Self::Svg => ".svg",
            Self::Cdr => ".cdr",
            Self::Pdf => ".pdf",
            Self::Ai => ".ai",
            Self::Obj => ".obj",
            Self::Stl => ".stl",
        }
    }

    pub fn from_extension(lower_ext: &str) -> Option<Self> {
        match lower_ext {
            ".narwhal" => Some(Self::Narwhal),
            ".3dm" => Some(Self::ThreeDm),
            ".step" | ".stp" => Some(Self::Step),
            ".dxf" => Some(Self::Dxf),
            ".svg" => Some(Self::Svg),
            ".cdr" => Some(Self::Cdr),
            ".pdf" => Some(Self::Pdf),
            ".ai" => Some(Self::Ai),
            ".obj" => Some(Self::Obj),
            ".stl" => Some(Self::Stl),
            _ => None,
        }
    }
}

/// How executing the route affects the active document project path.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveProjectPathPolicy {
    /// Leaves the active document's project path unchanged (Import, Export, Save/SaveAs .3dm).
    PreserveActivePath = 1,
    /// Adopts the target `.narwhal` file path as the active project path (Open/Save/SaveAs .narwhal).
    AdoptTargetPath = 2,
    /// Opens an interchange file as an Untitled model with `suggested_name = <stem>.narwhal`.
    ClearToUntitledWithSuggestedNarwhal = 3,
}

/// Typed Rust input options for resolving an IO route.
#[derive(Clone, Debug, PartialEq)]
pub struct FileOptionInput {
    pub route: RouteKind,
    pub document_id: DocumentId,
    pub path: String,
    pub tolerance: Option<f64>,
    pub angle_deg: Option<f64>,
    pub hairline: Option<bool>,
    pub cdr_version: Option<u32>,
    pub document_tolerance: Option<f64>,
}

/// Resolved route descriptor and option values produced by the Rust model.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedFileOptions {
    pub document_id: DocumentId,
    pub route: RouteKind,
    pub format: FileFormat,
    pub active_project_path_policy: ActiveProjectPathPolicy,
    pub option_sources: u32,
    pub resolved_tolerance: f64,
    pub resolved_angle_deg: f64,
    pub resolved_document_tolerance: f64,
    pub resolved_cdr_version: u32,
    pub resolved_hairline: bool,
    pub route_tag: &'static str,
    pub format_tag: &'static str,
    pub canonical_ext: &'static str,
    pub matched_ext: String,
    pub diagnostic: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveError {
    Invalid(&'static str),
    NotImplemented,
    InvalidTolerance,
    InvalidAngle,
    InvalidHairline,
    InvalidCdrVersion,
    Limit,
    Closed,
    Poisoned,
}

impl ResolveError {
    pub const fn status_code(self) -> i32 {
        match self {
            Self::Invalid(_) => STATUS_INVALID,
            Self::NotImplemented => STATUS_NOT_IMPLEMENTED,
            Self::InvalidTolerance => STATUS_INVALID_TOLERANCE,
            Self::InvalidAngle => STATUS_INVALID_ANGLE,
            Self::InvalidHairline => STATUS_INVALID_HAIRLINE,
            Self::InvalidCdrVersion => STATUS_INVALID_CDR_VERSION,
            Self::Limit => STATUS_LIMIT,
            Self::Closed => STATUS_CLOSED,
            Self::Poisoned => STATUS_POISONED,
        }
    }
}

/// C ABI v1 resolve request. All lengths and option presence bits are explicit.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FileOptionResolveRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub route: u32,
    pub flags: u32,
    pub document_id: [u8; 16],
    pub path_ptr: *const u8,
    pub path_len: u64,
    pub tolerance: f64,
    pub angle_deg: f64,
    pub document_tolerance: f64,
    pub hairline: u8,
    pub reserved: [u8; 3],
    pub cdr_version: u32,
}

// SAFETY: plain C data; raw pointer is only copied in `resolve_v1` and
// validated before dereference under caller's call-duration contract.
unsafe impl Send for FileOptionResolveRequestV1 {}
unsafe impl Sync for FileOptionResolveRequestV1 {}

struct Slot {
    generation: u32,
    retired: bool,
    bytes: Option<Vec<u8>>,
}

struct Store {
    closed: bool,
    generation_floor: u32,
    slots: Vec<Slot>,
    active_count: usize,
}

impl Store {
    const fn new() -> Self {
        Self {
            closed: false,
            generation_floor: 1,
            slots: Vec::new(),
            active_count: 0,
        }
    }
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

fn store_lock() -> Result<std::sync::MutexGuard<'static, Store>, i32> {
    STORE
        .get_or_init(|| Mutex::new(Store::new()))
        .lock()
        .map_err(|_| STATUS_POISONED)
}

/// Extract the lowercased extension (including leading `.`) from `raw_path`
/// matching Python `os.path.splitext((path or "").strip().strip('"'))`.
fn extract_extension(raw_path: &str) -> Result<String, ResolveError> {
    let trimmed = raw_path.trim().trim_matches('"');
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(ResolveError::Invalid("empty_or_nul_path"));
    }
    let basename = trimmed.rsplit(['/', '\\']).next().unwrap_or("");
    if basename.is_empty() {
        return Err(ResolveError::Invalid("trailing_separator"));
    }
    let Some(first_non_dot) = basename.bytes().position(|b| b != b'.') else {
        return Ok(String::new());
    };
    let tail = basename.get(first_non_dot..).unwrap_or("");
    match tail.rfind('.') {
        Some(rel_dot) => {
            let ext = tail.get(rel_dot..).unwrap_or("");
            Ok(ext.to_ascii_lowercase())
        }
        None => Ok(String::new()),
    }
}

fn route_descriptor(
    route: RouteKind,
    ext: &str,
) -> Result<
    (
        FileFormat,
        &'static str,
        ActiveProjectPathPolicy,
        bool,
        bool,
    ),
    ResolveError,
> {
    let (resolved_ext, defaulted) = if ext.is_empty() {
        match route {
            RouteKind::Open | RouteKind::Save | RouteKind::SaveAs => (".narwhal", true),
            RouteKind::Import | RouteKind::Export => return Err(ResolveError::NotImplemented),
        }
    } else {
        (ext, false)
    };
    let Some(format) = FileFormat::from_extension(resolved_ext) else {
        return Err(ResolveError::NotImplemented);
    };
    match route {
        RouteKind::Import => {
            let tag = match format {
                FileFormat::Narwhal => "import_narwhal",
                FileFormat::ThreeDm => "import_3dm",
                FileFormat::Step => "import_step",
                FileFormat::Dxf => "import_dxf",
                FileFormat::Svg => "import_svg",
                FileFormat::Cdr => "import_cdr",
                FileFormat::Pdf | FileFormat::Ai => "import_pdf_ai",
                FileFormat::Obj => "import_obj",
                FileFormat::Stl => "import_stl",
            };
            Ok((
                format,
                tag,
                ActiveProjectPathPolicy::PreserveActivePath,
                defaulted,
                false,
            ))
        }
        RouteKind::Open => {
            let (tag, policy, interchange) = match format {
                FileFormat::Narwhal => (
                    "open_narwhal",
                    ActiveProjectPathPolicy::AdoptTargetPath,
                    false,
                ),
                FileFormat::ThreeDm => (
                    "open_3dm",
                    ActiveProjectPathPolicy::ClearToUntitledWithSuggestedNarwhal,
                    true,
                ),
                FileFormat::Step => (
                    "open_step",
                    ActiveProjectPathPolicy::ClearToUntitledWithSuggestedNarwhal,
                    true,
                ),
                FileFormat::Dxf => (
                    "open_dxf",
                    ActiveProjectPathPolicy::ClearToUntitledWithSuggestedNarwhal,
                    true,
                ),
                FileFormat::Svg => (
                    "open_svg",
                    ActiveProjectPathPolicy::ClearToUntitledWithSuggestedNarwhal,
                    true,
                ),
                FileFormat::Cdr => (
                    "open_cdr",
                    ActiveProjectPathPolicy::ClearToUntitledWithSuggestedNarwhal,
                    true,
                ),
                FileFormat::Pdf | FileFormat::Ai => (
                    "open_pdf_ai",
                    ActiveProjectPathPolicy::ClearToUntitledWithSuggestedNarwhal,
                    true,
                ),
                FileFormat::Obj => (
                    "open_obj",
                    ActiveProjectPathPolicy::ClearToUntitledWithSuggestedNarwhal,
                    true,
                ),
                FileFormat::Stl => (
                    "open_stl",
                    ActiveProjectPathPolicy::ClearToUntitledWithSuggestedNarwhal,
                    true,
                ),
            };
            Ok((format, tag, policy, defaulted, interchange))
        }
        RouteKind::Export => {
            let tag = match format {
                FileFormat::Narwhal => return Err(ResolveError::NotImplemented),
                FileFormat::ThreeDm => "export_3dm",
                FileFormat::Step => "export_step",
                FileFormat::Stl => "export_stl",
                FileFormat::Obj => "export_obj",
                FileFormat::Dxf => "export_dxf",
                FileFormat::Cdr => "export_cdr",
                FileFormat::Ai => "export_ai",
                FileFormat::Pdf => "export_pdf",
                FileFormat::Svg => "export_svg",
            };
            Ok((
                format,
                tag,
                ActiveProjectPathPolicy::PreserveActivePath,
                defaulted,
                false,
            ))
        }
        RouteKind::Save | RouteKind::SaveAs => match format {
            FileFormat::Narwhal => Ok((
                FileFormat::Narwhal,
                "save_narwhal",
                ActiveProjectPathPolicy::AdoptTargetPath,
                defaulted,
                false,
            )),
            FileFormat::ThreeDm => Ok((
                FileFormat::ThreeDm,
                "save_interchange_3dm",
                ActiveProjectPathPolicy::PreserveActivePath,
                defaulted,
                true,
            )),
            _ => Err(ResolveError::NotImplemented),
        },
    }
}

fn validate_positive_finite(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

/// Resolve route, extension aliases, active-path policy, and typed defaults.
pub fn resolve_options(input: &FileOptionInput) -> Result<ResolvedFileOptions, ResolveError> {
    let matched_ext = extract_extension(&input.path)?;
    let (format, route_tag, policy, extension_defaulted, interchange) =
        route_descriptor(input.route, &matched_ext)?;

    let resolved_document_tolerance = match input.document_tolerance {
        Some(doc_tol) => {
            if !validate_positive_finite(doc_tol) {
                return Err(ResolveError::InvalidTolerance);
            }
            doc_tol
        }
        None => DEFAULT_DOCUMENT_TOLERANCE,
    };

    // OURS admission correction: omitted tolerance falls back to document tolerance;
    // explicit 0.0, negative, NaN, or non-finite values refuse explicitly.
    let resolved_tolerance = match input.tolerance {
        Some(tol) => {
            if !validate_positive_finite(tol) {
                return Err(ResolveError::InvalidTolerance);
            }
            tol
        }
        None => resolved_document_tolerance,
    };

    let resolved_angle_deg = match input.angle_deg {
        Some(angle) => {
            if !validate_positive_finite(angle) || angle > 180.0 {
                return Err(ResolveError::InvalidAngle);
            }
            angle
        }
        None => DEFAULT_MESH_ANGLE_DEG,
    };

    let resolved_hairline = input.hairline.unwrap_or(DEFAULT_HAIRLINE);

    let resolved_cdr_version = match input.cdr_version {
        Some(15) => 15,
        Some(17) => 17,
        Some(_) => return Err(ResolveError::InvalidCdrVersion),
        None => DEFAULT_CDR_VERSION,
    };

    let mut option_sources = 0u32;
    if input.tolerance.is_some() {
        option_sources |= SRC_TOLERANCE_EXPLICIT;
    }
    if input.angle_deg.is_some() {
        option_sources |= SRC_ANGLE_EXPLICIT;
    }
    if input.hairline.is_some() {
        option_sources |= SRC_HAIRLINE_EXPLICIT;
    }
    if input.cdr_version.is_some() {
        option_sources |= SRC_CDR_VERSION_EXPLICIT;
    }
    if input.document_tolerance.is_some() {
        option_sources |= SRC_DOCUMENT_TOLERANCE_EXPLICIT;
    }
    if extension_defaulted {
        option_sources |= SRC_EXTENSION_DEFAULTED;
    }
    if input.route == RouteKind::Export {
        if matches!(format, FileFormat::Stl | FileFormat::Obj | FileFormat::Dxf) {
            option_sources |= SRC_TOLERANCE_APPLIES;
        }
        if matches!(format, FileFormat::Stl | FileFormat::Obj) {
            option_sources |= SRC_ANGLE_APPLIES;
        }
        if format == FileFormat::Cdr {
            option_sources |= SRC_HAIRLINE_APPLIES | SRC_CDR_VERSION_APPLIES;
        }
    }
    if interchange {
        option_sources |= SRC_INTERCHANGE_ROUTE;
    }

    let path_note = match policy {
        ActiveProjectPathPolicy::PreserveActivePath => "active_path=preserved",
        ActiveProjectPathPolicy::AdoptTargetPath => "active_path=adopted",
        ActiveProjectPathPolicy::ClearToUntitledWithSuggestedNarwhal => {
            "active_path=cleared_suggest_narwhal"
        }
    };
    let tol_kind = if input.tolerance.is_some() {
        "explicit"
    } else {
        "document_default"
    };
    let ang_kind = if input.angle_deg.is_some() {
        "explicit"
    } else {
        "default"
    };
    let diagnostic = format!(
        "route={} tag={} format={} canonical_ext={} matched_ext={} {} tol={}({}) angle_deg={}({}) hairline={} cdr_version={}",
        input.route.label(),
        route_tag,
        format.tag(),
        format.canonical_ext(),
        if matched_ext.is_empty() {
            "<defaulted>"
        } else {
            &matched_ext
        },
        path_note,
        resolved_tolerance,
        tol_kind,
        resolved_angle_deg,
        ang_kind,
        resolved_hairline,
        resolved_cdr_version,
    );

    Ok(ResolvedFileOptions {
        document_id: input.document_id,
        route: input.route,
        format,
        active_project_path_policy: policy,
        option_sources,
        resolved_tolerance,
        resolved_angle_deg,
        resolved_document_tolerance,
        resolved_cdr_version,
        resolved_hairline,
        route_tag,
        format_tag: format.tag(),
        canonical_ext: format.canonical_ext(),
        matched_ext,
        diagnostic,
    })
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_f64(out: &mut Vec<u8>, value: f64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn serialize_record(token: u64, resolved: &ResolvedFileOptions) -> Result<Vec<u8>, ResolveError> {
    let route_bytes = resolved.route_tag.as_bytes();
    let format_bytes = resolved.format_tag.as_bytes();
    let canon_bytes = resolved.canonical_ext.as_bytes();
    let matched_bytes = resolved.matched_ext.as_bytes();
    let diag_bytes = resolved.diagnostic.as_bytes();

    let total = RECORD_HEADER_SIZE
        .checked_add(route_bytes.len())
        .and_then(|n| n.checked_add(format_bytes.len()))
        .and_then(|n| n.checked_add(canon_bytes.len()))
        .and_then(|n| n.checked_add(matched_bytes.len()))
        .and_then(|n| n.checked_add(diag_bytes.len()))
        .ok_or(ResolveError::Limit)?;
    let record_size = u32::try_from(total).map_err(|_| ResolveError::Limit)?;
    if total > MAX_OUTPUT_CAPACITY {
        return Err(ResolveError::Limit);
    }

    let mut out = Vec::with_capacity(total);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, record_size);
    put_u64(&mut out, token);
    out.extend_from_slice(&resolved.document_id);
    put_u32(&mut out, resolved.route as u32);
    put_u32(&mut out, resolved.format as u32);
    put_u32(&mut out, resolved.active_project_path_policy as u32);
    put_u32(&mut out, resolved.option_sources);
    put_f64(&mut out, resolved.resolved_tolerance);
    put_f64(&mut out, resolved.resolved_angle_deg);
    put_f64(&mut out, resolved.resolved_document_tolerance);
    put_u32(&mut out, resolved.resolved_cdr_version);
    out.push(u8::from(resolved.resolved_hairline));
    out.extend_from_slice(&[0u8; 3]);
    put_u32(&mut out, route_bytes.len() as u32);
    put_u32(&mut out, format_bytes.len() as u32);
    put_u32(&mut out, canon_bytes.len() as u32);
    put_u32(&mut out, matched_bytes.len() as u32);
    put_u32(&mut out, diag_bytes.len() as u32);
    put_u32(&mut out, 0);
    debug_assert_eq!(out.len(), RECORD_HEADER_SIZE);

    out.extend_from_slice(route_bytes);
    out.extend_from_slice(format_bytes);
    out.extend_from_slice(canon_bytes);
    out.extend_from_slice(matched_bytes);
    out.extend_from_slice(diag_bytes);
    debug_assert_eq!(out.len(), total);
    Ok(out)
}

fn encode_token(index: usize, generation: u32) -> u64 {
    ((generation as u64) << 32) | ((index as u64) + 1)
}

fn decode_token(token: u64) -> Option<(usize, u32)> {
    let low = (token & 0xFFFF_FFFF) as u32;
    let generation = (token >> 32) as u32;
    if low == 0 || generation == 0 {
        return None;
    }
    let index = (low - 1) as usize;
    Some((index, generation))
}

fn insert_resolved(resolved: &ResolvedFileOptions) -> Result<u64, ResolveError> {
    let mut store = store_lock().map_err(|_| ResolveError::Poisoned)?;
    if store.closed {
        return Err(ResolveError::Closed);
    }
    if store.active_count >= MAX_ACTIVE_RECORDS {
        return Err(ResolveError::Limit);
    }

    let reuse_index = store
        .slots
        .iter()
        .position(|slot| !slot.retired && slot.bytes.is_none());

    let (index, generation) = match reuse_index {
        Some(idx) => {
            let slot = store.slots.get(idx).ok_or(ResolveError::Limit)?;
            (idx, slot.generation)
        }
        None => {
            if store.slots.len() >= MAX_ACTIVE_RECORDS {
                // Reclaim retired slots only when no live slots occupy them?
                // Keep active indices stable; only grow up to MAX_ACTIVE_RECORDS.
                return Err(ResolveError::Limit);
            }
            let idx = store.slots.len();
            let gen_floor = store.generation_floor;
            store.slots.push(Slot {
                generation: gen_floor,
                retired: false,
                bytes: None,
            });
            (idx, gen_floor)
        }
    };

    let token = encode_token(index, generation);
    let bytes = serialize_record(token, resolved)?;
    let slot = store.slots.get_mut(index).ok_or(ResolveError::Limit)?;
    slot.bytes = Some(bytes);
    store.active_count += 1;
    Ok(token)
}

/// Validate a non-empty raw byte span before dereferencing.
fn raw_span_is_valid<T>(pointer: *const T, count: usize) -> bool {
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

fn parse_c_request(
    req: &FileOptionResolveRequestV1,
    path_bytes: &[u8],
) -> Result<FileOptionInput, ResolveError> {
    if req.abi_version != ABI_VERSION || req.record_size != REQUEST_SIZE {
        return Err(ResolveError::Invalid("abi_or_record_size"));
    }
    if req.flags & !VALID_REQUEST_FLAGS != 0 {
        return Err(ResolveError::Invalid("unknown_flags"));
    }
    if req.reserved != [0, 0, 0] {
        return Err(ResolveError::Invalid("nonzero_reserved"));
    }
    let route = RouteKind::from_raw(req.route).ok_or(ResolveError::Invalid("unknown_route"))?;
    let path = std::str::from_utf8(path_bytes)
        .map_err(|_| ResolveError::Invalid("invalid_utf8"))?
        .to_owned();

    let hairline = if req.flags & OPT_HAS_HAIRLINE != 0 {
        match req.hairline {
            0 => Some(false),
            1 => Some(true),
            _ => return Err(ResolveError::InvalidHairline),
        }
    } else {
        None
    };

    let tolerance = (req.flags & OPT_HAS_TOLERANCE != 0).then_some(req.tolerance);
    let angle_deg = (req.flags & OPT_HAS_ANGLE_DEG != 0).then_some(req.angle_deg);
    let cdr_version = (req.flags & OPT_HAS_CDR_VERSION != 0).then_some(req.cdr_version);
    let document_tolerance =
        (req.flags & OPT_HAS_DOCUMENT_TOLERANCE != 0).then_some(req.document_tolerance);

    Ok(FileOptionInput {
        route,
        document_id: req.document_id,
        path,
        tolerance,
        angle_deg,
        hairline,
        cdr_version,
        document_tolerance,
    })
}

/// C ABI version for file option models (`1`).
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_file_option_models_abi() -> u32 {
    ABI_VERSION
}

/// Resolve an IO route, extension alias, active-path policy, and typed defaults,
/// storing an immutable generation-tagged record and writing its nonzero token
/// to `*token`. On any error `*token` is left untouched and no record is stored.
///
/// # Safety
/// `request` must address one aligned, readable `FileOptionResolveRequestV1`
/// and `token` must address one aligned, writable `u64` (may be uninitialized)
/// that does not overlap `request` or `path_ptr[..path_len]`. When `path_len > 0`,
/// `path_ptr` must address `path_len` readable bytes for the duration of the call.
/// No caller pointers are retained after returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_file_option_models_resolve_v1(
    request: *const FileOptionResolveRequestV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return STATUS_INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<FileOptionResolveRequestV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return STATUS_INVALID;
    }
    let request_addr = request as usize;
    let request_bytes = std::mem::size_of::<FileOptionResolveRequestV1>();
    if request_addr.checked_add(request_bytes).is_none() {
        return STATUS_INVALID;
    }
    let token_addr = token as usize;
    let token_bytes = std::mem::size_of::<u64>();
    if token_addr.checked_add(token_bytes).is_none() {
        return STATUS_INVALID;
    }
    if ranges_overlap(token_addr, token_bytes, request_addr, request_bytes) {
        return STATUS_INVALID;
    }

    // Read ABI metadata without forming a typed reference to caller memory.
    // SAFETY: non-null, aligned, and non-overlapping spans checked above.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != REQUEST_SIZE {
        return STATUS_INVALID;
    }

    // SAFETY: non-null, aligned, and full struct span verified above.
    let req = unsafe { std::ptr::read(request) };

    if req.path_len > MAX_PATH_BYTES as u64 {
        return STATUS_INVALID;
    }
    let Ok(path_len) = usize::try_from(req.path_len) else {
        return STATUS_INVALID;
    };
    if path_len == 0 || !raw_span_is_valid(req.path_ptr, path_len) {
        return STATUS_INVALID;
    }
    if ranges_overlap(token_addr, token_bytes, req.path_ptr as usize, path_len) {
        return STATUS_INVALID;
    }

    // SAFETY: `path_len > 0`, non-null, non-wrapping span checked above.
    let path_slice = unsafe { std::slice::from_raw_parts(req.path_ptr, path_len) };
    let path_owned = path_slice.to_vec();

    match catch_unwind(AssertUnwindSafe(|| -> Result<u64, ResolveError> {
        let input = parse_c_request(&req, &path_owned)?;
        let resolved = resolve_options(&input)?;
        insert_resolved(&resolved)
    })) {
        Ok(Ok(issued_token)) => {
            // SAFETY: `token` is non-null, aligned, non-overlapping, and caller-writable;
            // `ptr::write` does not read uninitialized destination memory.
            unsafe {
                std::ptr::write(token, issued_token);
            }
            STATUS_OK
        }
        Ok(Err(err)) => err.status_code(),
        Err(_) => STATUS_PANIC,
    }
}

/// Read the immutable serialized record for `token`. Returns the required byte
/// length, copying into `output` ONLY when `required <= capacity`. Insufficient
/// capacity (including `NULL`/`0` length queries) leaves `output` untouched.
/// Unknown or released tokens return `-(STATUS_ABSENT as i64)` (`-1`).
///
/// # Safety
/// `output` must address `capacity` writable bytes (possibly uninitialized), or
/// be null with `capacity == 0` for a length query.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_file_option_models_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if (output.is_null() && capacity != 0) || capacity > MAX_OUTPUT_CAPACITY {
        return -(STATUS_INVALID as i64);
    }
    if capacity != 0 && !raw_span_is_valid(output, capacity) {
        return -(STATUS_INVALID as i64);
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<u8>, i32> {
        let (index, generation) = decode_token(token).ok_or(STATUS_ABSENT)?;
        let store = store_lock()?;
        let slot = store.slots.get(index).ok_or(STATUS_ABSENT)?;
        if slot.generation != generation {
            return Err(STATUS_ABSENT);
        }
        let bytes = slot.bytes.as_ref().ok_or(STATUS_ABSENT)?;
        Ok(bytes.clone())
    }));
    match result {
        Ok(Ok(bytes)) => {
            if bytes.len() <= capacity {
                // SAFETY: `capacity >= bytes.len()` and `output` span checked above;
                // `copy_nonoverlapping` never forms `&mut [u8]` over uninitialized bytes.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
                }
            }
            bytes.len() as i64
        }
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(STATUS_PANIC as i64),
    }
}

/// Release `token` exactly once, advancing its slot generation so stale tokens
/// never alias future allocations. Unknown or already-released tokens return
/// `STATUS_ABSENT` (`1`).
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_file_option_models_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let (index, generation) = decode_token(token).ok_or(STATUS_ABSENT)?;
        let mut store = store_lock()?;
        let slot = store.slots.get_mut(index).ok_or(STATUS_ABSENT)?;
        if slot.generation != generation || slot.bytes.is_none() {
            return Err(STATUS_ABSENT);
        }
        slot.bytes = None;
        match slot.generation.checked_add(1) {
            Some(next_gen) => slot.generation = next_gen,
            None => slot.retired = true,
        }
        store.active_count = store.active_count.saturating_sub(1);
        Ok(())
    })) {
        Ok(Ok(())) => STATUS_OK,
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}

/// Close the store to new `resolve_v1` acquisitions and drain active leases.
/// Returns `STATUS_BUSY` (`21`) while any lease remains active (retaining all
/// existing records so callers can drain via `read_v1` / `release_v1`), or
/// `STATUS_OK` (`0`) once drained and freed.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_file_option_models_close_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = store_lock()?;
        store.closed = true;
        if store.active_count > 0 {
            return Err(STATUS_BUSY);
        }
        let max_gen = store
            .slots
            .iter()
            .map(|slot| slot.generation)
            .max()
            .unwrap_or(store.generation_floor);
        store.generation_floor = max_gen.saturating_add(1).max(1);
        store.slots.clear();
        Ok(())
    })) {
        Ok(Ok(())) => STATUS_OK,
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}

/// Reopen a closed store after all active leases have drained. Refuses
/// `STATUS_BUSY` (`21`) if any active leases remain; advances generation floor
/// so pre-close stale tokens remain permanently invalid.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_file_option_models_reopen_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = store_lock()?;
        if store.active_count > 0 {
            return Err(STATUS_BUSY);
        }
        if !store.closed {
            return Ok(());
        }
        let max_gen = store
            .slots
            .iter()
            .map(|slot| slot.generation)
            .max()
            .unwrap_or(store.generation_floor);
        store.generation_floor = max_gen.saturating_add(1).max(1);
        store.slots.clear();
        store.closed = false;
        Ok(())
    })) {
        Ok(Ok(())) => STATUS_OK,
        Ok(Err(status)) => status,
        Err(_) => STATUS_PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn basic_input(route: RouteKind, path: &str) -> FileOptionInput {
        FileOptionInput {
            route,
            document_id: [0; 16],
            path: path.to_owned(),
            tolerance: None,
            angle_deg: None,
            hairline: None,
            cdr_version: None,
            document_tolerance: None,
        }
    }

    #[test]
    fn extension_extraction_matches_splitext_and_trims() {
        assert_eq!(extract_extension("  \"part.STEP\"  ").unwrap(), ".step");
        assert_eq!(extract_extension("C:\\work\\part.stp").unwrap(), ".stp");
        assert_eq!(extract_extension("/tmp/noext").unwrap(), "");
        assert_eq!(extract_extension("/tmp/.narwhal").unwrap(), "");
        assert_eq!(
            extract_extension("   ").unwrap_err(),
            ResolveError::Invalid("empty_or_nul_path")
        );
        assert_eq!(
            extract_extension("a\0.step").unwrap_err(),
            ResolveError::Invalid("empty_or_nul_path")
        );
        assert_eq!(
            extract_extension("/tmp/dir/").unwrap_err(),
            ResolveError::Invalid("trailing_separator")
        );
    }

    #[test]
    fn step_and_stp_normalize_to_identical_route_and_format() {
        let a = resolve_options(&basic_input(RouteKind::Import, "bracket.STEP")).unwrap();
        let b = resolve_options(&basic_input(RouteKind::Import, "bracket.stp")).unwrap();
        assert_eq!(a.format, FileFormat::Step);
        assert_eq!(b.format, FileFormat::Step);
        assert_eq!(a.route_tag, "import_step");
        assert_eq!(b.route_tag, "import_step");
        assert_eq!(a.canonical_ext, ".step");
        assert_eq!(b.canonical_ext, ".step");
        assert_eq!(a.matched_ext, ".step");
        assert_eq!(b.matched_ext, ".stp");
    }

    #[test]
    fn explicit_zero_and_nan_tolerance_refuse() {
        let mut omitted = basic_input(RouteKind::Export, "mesh.stl");
        let res = resolve_options(&omitted).unwrap();
        assert_eq!(res.resolved_tolerance, 0.01);
        assert_eq!(res.option_sources & SRC_TOLERANCE_EXPLICIT, 0);

        omitted.tolerance = Some(0.0);
        assert_eq!(
            resolve_options(&omitted).unwrap_err(),
            ResolveError::InvalidTolerance
        );

        omitted.tolerance = Some(f64::NAN);
        assert_eq!(
            resolve_options(&omitted).unwrap_err(),
            ResolveError::InvalidTolerance
        );
    }
}
