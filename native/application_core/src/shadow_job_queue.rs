// SPDX-License-Identifier: GPL-3.0-or-later
//! A8 save-shadow bounded native work queue and sanitized outcome ownership (#687, OURS policy).
//!
//! Owns:
//! * bounded one-active / one-newest-pending per-queue scheduling,
//! * queue-owned private scratch copies (never mutating caller targets),
//! * trusted installed `narwhal-converter-supervisor` CLI invocation with
//!   `--timeout-ms`, `--max-output`, `--memory-mib`, `--cancel-on-stdin-close`,
//!   and allow-listed environment forwarding,
//! * strict bounded `Report` and `NARWHAL-MIRROR-JOB` marker parsing,
//! * canonical `NWMRC01` record comparison via `narwhal_document_mirror::compare`,
//! * sanitized outcome/diagnostic/notice ownership (table/id/field/digests only),
//! * close-and-drain lifecycle where `BUSY` means retain/retry and never free.

use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    ffi::OsString,
    fs,
    io::{self, Read},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const ABI_VERSION: u32 = 1;
pub const ENQUEUE_REQUEST_SIZE: u32 = 80;
pub const ENQUEUE_REPLY_SIZE: u32 = 40;
pub const COMPLETE_REQUEST_SIZE: u32 = 80;
pub const OUTCOME_HEADER_SIZE: usize = 168;

// Status codes aligned with application_core ABI conventions.
pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const INVALID: i32 = 3;
pub const LIMIT: i32 = 5;
pub const PANIC: i32 = 7;
pub const POISONED: i32 = 8;
pub const STALE: i32 = 14;
pub const BUSY: i32 = 15;
pub const UNAVAILABLE: i32 = 16;

// Enqueue reply action codes.
pub const ACTION_STARTED: u32 = 1;
pub const ACTION_QUEUED: u32 = 2;
pub const ACTION_SKIPPED_VERSION: u32 = 3;
pub const ACTION_UNAVAILABLE: u32 = 4;

// Enqueue/Complete flags.
pub const ENQUEUE_FLAG_MANUAL: u32 = 1;
pub const COMPLETE_FLAG_REPORT: u32 = 1;

// Outcome codes.
pub const OUTCOME_MATCHED: u32 = 1;
pub const OUTCOME_MISMATCH: u32 = 2;
pub const OUTCOME_REFUSED: u32 = 3;
pub const OUTCOME_FAILED: u32 = 4;
pub const OUTCOME_TIMED_OUT: u32 = 5;
pub const OUTCOME_SUPERSEDED: u32 = 6;
pub const OUTCOME_UNAVAILABLE: u32 = 7;
pub const OUTCOME_SKIPPED_VERSION: u32 = 8;
pub const OUTCOME_CANCELLED: u32 = 9;

// Outcome flags.
pub const OUTCOME_FLAG_HAS_NOTICE: u32 = 1 << 0;
pub const OUTCOME_FLAG_HAS_DIAGNOSTIC: u32 = 1 << 1;
pub const OUTCOME_FLAG_HAS_STREAM_DIGESTS: u32 = 1 << 2;
pub const OUTCOME_FLAG_INTERACTIVE: u32 = 1 << 3;

// OURS: bounded admission limits for A8 save-shadow queue ownership.
const MAX_QUEUES: usize = 64;
const MAX_OUTCOMES_PER_QUEUE: usize = 128;
const MAX_SAVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ARCHIVE_HINT_BYTES: usize = 4096;
const MAX_REPORT_BYTES: usize = 2 * 1024 * 1024;
const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS: u32 = 120_000;
const MAX_TIMEOUT_MS: u32 = 3_600_000;
const SUPERVISOR_MAX_OUTPUT: usize = 65_536;
const SUPERVISOR_MEMORY_MIB: u64 = 4096;
const SUPERVISOR_GRACE_MS: u64 = 10_000;
const MAX_STAGE_CHARS: usize = 40;
const MAX_REASON_CHARS: usize = 240;
const MAX_SUMMARY_CHARS: usize = 320;
const SCRATCH_PREFIX: &str = "narwhal-shadow-q-";
const MARKER_PREFIX: &str = "NARWHAL-MIRROR-JOB ";

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShadowJobQueueEnqueueV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub queue_token: u64,
    pub save_version: u32,
    pub interactive: u32,
    pub flags: u32,
    pub timeout_ms: u32,
    pub save_bytes: *const u8,
    pub save_bytes_len: u64,
    pub archive_hint: *const u8,
    pub archive_hint_len: u64,
    pub job_uuid: *const u8,
    pub job_uuid_len: u64,
}

// SAFETY: plain C data; pointers are borrowed and validated only during the synchronous FFI call.
unsafe impl Send for ShadowJobQueueEnqueueV1 {}
unsafe impl Sync for ShadowJobQueueEnqueueV1 {}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ShadowJobQueueEnqueueReplyV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub queue_token: u64,
    pub job_token: u64,
    pub superseded_job_token: u64,
    pub action: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShadowJobQueueCompleteV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub queue_token: u64,
    pub job_token: u64,
    pub timeout_ms: u32,
    pub flags: u32,
    pub report_json: *const u8,
    pub report_json_len: u64,
    pub live_stream: *const u8,
    pub live_stream_len: u64,
    pub mirror_stream: *const u8,
    pub mirror_stream_len: u64,
}

// SAFETY: plain C data; pointers are borrowed and validated only during the synchronous FFI call.
unsafe impl Send for ShadowJobQueueCompleteV1 {}
unsafe impl Sync for ShadowJobQueueCompleteV1 {}

const _: () =
    assert!(std::mem::size_of::<ShadowJobQueueEnqueueV1>() == ENQUEUE_REQUEST_SIZE as usize);
const _: () =
    assert!(std::mem::size_of::<ShadowJobQueueEnqueueReplyV1>() == ENQUEUE_REPLY_SIZE as usize);
const _: () =
    assert!(std::mem::size_of::<ShadowJobQueueCompleteV1>() == COMPLETE_REQUEST_SIZE as usize);

#[derive(Clone)]
struct TrustedRuntime {
    supervisor: PathBuf,
    interpreter: PathBuf,
    worker_script: PathBuf,
}

#[derive(Clone)]
struct JobSpec {
    token: u64,
    uuid: [u8; 16],
    interactive: bool,
    manual: bool,
    timeout_ms: u32,
    scratch_dir: PathBuf,
    cancelled: bool,
    runtime: Option<TrustedRuntime>,
    env: Vec<(OsString, OsString)>,
}

struct SanitizedOutcome {
    queue_token: u64,
    job_token: u64,
    job_uuid: [u8; 16],
    outcome: u32,
    flags: u32,
    supervisor_returncode: i32,
    live_stream_sha256: [u8; 32],
    mirror_stream_sha256: [u8; 32],
    diff_record_uuid: [u8; 16],
    stage: String,
    reason: String,
    notice: String,
    table: String,
    field: String,
    summary: String,
    elapsed_ms: u64,
    serialized: Vec<u8>,
}

struct QueueInner {
    id: u64,
    active: Option<JobSpec>,
    pending: Option<JobSpec>,
    active_cancel: Option<ChildStdin>,
    worker_running: bool,
    worker_handle: Option<JoinHandle<()>>,
    closing: bool,
    drained: bool,
    outcomes: VecDeque<SanitizedOutcome>,
}

struct QueueEntry {
    inner: Mutex<QueueInner>,
    wake: Condvar,
}

struct Registry {
    next_queue_token: u64,
    next_job_token: u64,
    queues: HashMap<u64, Arc<QueueEntry>>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry() -> Result<std::sync::MutexGuard<'static, Registry>, i32> {
    REGISTRY
        .get_or_init(|| {
            Mutex::new(Registry {
                next_queue_token: 1,
                next_job_token: 1,
                queues: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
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

fn checked_byte_span(ptr: *const u8, len: u64, max: usize) -> Result<usize, i32> {
    let Ok(len_usize) = usize::try_from(len) else {
        return Err(LIMIT);
    };
    if len_usize > max {
        return Err(LIMIT);
    }
    if !span_is_valid(ptr, len_usize) {
        return Err(INVALID);
    }
    Ok(len_usize)
}

unsafe fn borrow_bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 || ptr.is_null() {
        &[]
    } else {
        // SAFETY: caller verified span_is_valid(ptr, len) and buffer lifetime for this call.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
}

fn is_regular_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn platform_key() -> String {
    let os = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        std::env::consts::OS
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" | "amd64" => "x86_64",
        "aarch64" | "arm64" => "arm64",
        other => other,
    };
    format!("{os}-{arch}")
}

fn supervisor_filename() -> &'static str {
    if cfg!(windows) {
        "narwhal-converter-supervisor.exe"
    } else {
        "narwhal-converter-supervisor"
    }
}

fn candidate_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push_ancestors = |start: PathBuf| {
        let mut cur = Some(start);
        for _ in 0..8 {
            let Some(dir) = cur else { break };
            if !roots.contains(&dir) {
                roots.push(dir.clone());
            }
            cur = dir.parent().map(Path::to_path_buf);
        }
    };
    if let Some(dir) = std::env::var_os("NARWHAL3D_RUNTIME_DIR").filter(|s| !s.is_empty()) {
        push_ancestors(PathBuf::from(dir));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        push_ancestors(dir.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir() {
        push_ancestors(cwd);
    }
    roots
}

fn resolve_trusted_supervisor() -> Option<PathBuf> {
    if let Some(explicit) =
        std::env::var_os("NARWHAL_CONVERTER_SUPERVISOR").filter(|s| !s.is_empty())
    {
        let path = PathBuf::from(explicit);
        return is_regular_executable(&path).then_some(path);
    }
    let name = supervisor_filename();
    let key = platform_key();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(name);
        if is_regular_executable(&sibling) {
            return Some(sibling);
        }
        if let Some(parent) = dir.parent() {
            let parent_bin = parent.join(name);
            if is_regular_executable(&parent_bin) {
                return Some(parent_bin);
            }
        }
    }
    for root in candidate_roots() {
        for candidate in [
            root.join("runtime").join(&key).join("bin").join(name),
            root.join("artifacts")
                .join("converter-supervisor")
                .join(&key)
                .join(name),
        ] {
            if is_regular_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_regular_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

fn resolve_python_from_path() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe"]
    } else {
        &["python3.13", "python3", "python"]
    };
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if is_regular_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// The worker is always a plain CPython; the retired Blender runtime is never a candidate.
fn resolve_trusted_worker(roots: &[PathBuf]) -> Option<(PathBuf, PathBuf)> {
    let script_root = roots.iter().find(|root| {
        is_regular_file(&root.join("narwhal3d/mirror_job.py"))
            && is_regular_file(&root.join("narwhal3d/__init__.py"))
    })?;
    let worker_script = script_root.join("narwhal3d/mirror_job.py");

    if let Some(runtime_root) = std::env::var_os("NARWHAL_RUNTIME_ROOT").filter(|s| !s.is_empty()) {
        let base = PathBuf::from(runtime_root);
        let py_candidates = [
            base.join("python/bin/python3.13"),
            base.join("python/python.exe"),
        ];
        for cand in py_candidates {
            if is_regular_executable(&cand) {
                return Some((cand, worker_script));
            }
        }
    }

    for root in roots {
        for cand in [
            root.join("python/python.exe"),
            root.join("python/bin/python3.13"),
        ] {
            if is_regular_executable(&cand) {
                return Some((cand, worker_script));
            }
        }
    }

    let python = resolve_python_from_path()?;
    Some((python, worker_script))
}

fn resolve_trusted_runtime() -> Option<TrustedRuntime> {
    let supervisor = resolve_trusted_supervisor()?;
    let roots = candidate_roots();
    let (interpreter, worker_script) = resolve_trusted_worker(&roots)?;
    Some(TrustedRuntime {
        supervisor,
        interpreter,
        worker_script,
    })
}

fn create_private_scratch(
    queue_token: u64,
    job_token: u64,
    save_bytes: &[u8],
    archive_hint: &str,
) -> Result<PathBuf, i32> {
    let base = std::env::temp_dir();
    let mut attempt = 0u32;
    let dir = loop {
        let candidate = base.join(format!(
            "{SCRATCH_PREFIX}{}-{}-{}-{}",
            std::process::id(),
            queue_token,
            job_token,
            attempt
        ));
        match fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists && attempt < 16 => {
                attempt += 1;
            }
            Err(_) => return Err(UNAVAILABLE),
        }
    };
    let result = (|| -> io::Result<()> {
        fs::write(dir.join("rhino3dm.3dm"), save_bytes)?;
        if !archive_hint.is_empty() {
            fs::write(dir.join("archive-path"), archive_hint.as_bytes())?;
        } else {
            fs::write(dir.join("archive-path"), b"save.3dm")?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&dir);
        return Err(UNAVAILABLE);
    }
    Ok(dir)
}

fn remove_scratch(dir: &Path) {
    let _ = fs::remove_dir_all(dir);
}

fn is_path_like_token(token: &str) -> bool {
    let trimmed =
        token.trim_matches(|c: char| matches!(c, '\'' | '"' | ',' | ';' | ')' | '(' | '[' | ']'));
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('/') || trimmed.starts_with("\\\\") {
        return trimmed.len() > 1;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 3
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && matches!(bytes.get(2), Some(b'\\') | Some(b'/'))
    {
        return true;
    }
    trimmed.contains('/') && trimmed.matches('/').count() >= 2
        || trimmed.contains('\\') && trimmed.matches('\\').count() >= 2
}

fn sensitive_tokens() -> Vec<String> {
    let mut tokens = Vec::new();
    for var in [
        "USER",
        "USERNAME",
        "HOME",
        "USERPROFILE",
        "TMPDIR",
        "TEMP",
        "TMP",
    ] {
        if let Ok(val) = std::env::var(var) {
            let t = val.trim();
            if t.len() >= 3 {
                tokens.push(t.to_owned());
            }
        }
    }
    tokens
}

fn redact_sensitive(text: &str, scratch_hint: Option<&Path>) -> String {
    let mut working = text.replace('\0', " ");
    if let Some(scratch) = scratch_hint {
        let s = scratch.to_string_lossy();
        if !s.is_empty() {
            working = working.replace(s.as_ref(), "<scratch>");
        }
    }
    for tok in sensitive_tokens() {
        let lower_tok = tok.to_ascii_lowercase();
        let lower_work = working.to_ascii_lowercase();
        if let Some(pos) = lower_work.find(&lower_tok) {
            let mut rebuilt = String::with_capacity(working.len());
            let mut cursor = 0usize;
            let mut search_from = pos;
            loop {
                if let Some(head) = working.get(cursor..search_from) {
                    rebuilt.push_str(head);
                }
                rebuilt.push_str("<redacted>");
                cursor = search_from + tok.len();
                let Some(rest) = lower_work.get(cursor..) else {
                    break;
                };
                match rest.find(&lower_tok) {
                    Some(rel) => search_from = cursor + rel,
                    None => {
                        if let Some(tail) = working.get(cursor..) {
                            rebuilt.push_str(tail);
                        }
                        break;
                    }
                }
            }
            working = rebuilt;
        }
    }
    // Redact quoted paths (including paths with spaces) before whitespace tokenization.
    for quote in ['\'', '"'] {
        let mut rebuilt = String::with_capacity(working.len());
        let mut rest = working.as_str();
        while let Some(open) = rest.find(quote) {
            if let Some(before) = rest.get(..open) {
                rebuilt.push_str(before);
            }
            let after_open = rest.get(open + 1..).unwrap_or("");
            if let Some(close) = after_open.find(quote) {
                let inside = after_open.get(..close).unwrap_or("");
                if inside.contains('/') || inside.contains('\\') {
                    rebuilt.push_str("<path>");
                } else {
                    rebuilt.push(quote);
                    rebuilt.push_str(inside);
                    rebuilt.push(quote);
                }
                rest = after_open.get(close + 1..).unwrap_or("");
            } else {
                rebuilt.push(quote);
                rebuilt.push_str(after_open);
                rest = "";
                break;
            }
        }
        rebuilt.push_str(rest);
        working = rebuilt;
    }
    let mut cleaned = Vec::new();
    for word in working.split_whitespace() {
        if is_path_like_token(word) {
            cleaned.push("<path>");
        } else {
            cleaned.push(word);
        }
    }
    cleaned.join(" ")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn sanitize_stage(raw: Option<&str>, scratch: Option<&Path>) -> String {
    let candidate = raw
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_owned())
        .or_else(|| {
            scratch.and_then(|dir| {
                fs::read_to_string(dir.join("stage"))
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            })
        });
    let text = candidate.unwrap_or_else(|| "start".to_owned());
    let mut out = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        }
        if out.chars().count() >= MAX_STAGE_CHARS {
            break;
        }
    }
    if out.is_empty() {
        "start".to_owned()
    } else {
        out
    }
}

fn sanitize_reason(raw: &str, scratch: Option<&Path>) -> String {
    let redacted = redact_sensitive(raw, scratch);
    truncate_chars(redacted.trim(), MAX_REASON_CHARS)
}

fn outcome_label(outcome: u32) -> &'static str {
    match outcome {
        OUTCOME_MATCHED => "matched",
        OUTCOME_MISMATCH => "mismatch",
        OUTCOME_REFUSED => "refused",
        OUTCOME_FAILED => "failed",
        OUTCOME_TIMED_OUT => "timed out",
        OUTCOME_SUPERSEDED => "superseded",
        OUTCOME_UNAVAILABLE => "unavailable",
        OUTCOME_SKIPPED_VERSION => "skipped version",
        OUTCOME_CANCELLED => "cancelled",
        _ => "failed",
    }
}

fn build_notice(outcome: u32, interactive: bool) -> String {
    if !interactive {
        return String::new();
    }
    match outcome {
        OUTCOME_MISMATCH | OUTCOME_REFUSED | OUTCOME_FAILED | OUTCOME_TIMED_OUT => format!(
            "the native check of an earlier save reported {}; details stay in the local shadow ledger",
            outcome_label(outcome)
        ),
        _ => String::new(),
    }
}

fn hex_prefix(digest: &[u8; 32], bytes: usize) -> String {
    let mut out = String::with_capacity(bytes * 2);
    for b in digest.iter().take(bytes) {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn parse_uuid_16(text: &str) -> Option<[u8; 16]> {
    let raw = text.as_bytes();
    if raw.len() != 36 {
        return None;
    }
    let mut hex_bytes = [0u8; 32];
    let mut out_idx = 0usize;
    for (i, &b) in raw.iter().enumerate() {
        match i {
            8 | 13 | 18 | 23 => {
                if b != b'-' {
                    return None;
                }
            }
            _ => {
                if !b.is_ascii_hexdigit() || out_idx >= 32 {
                    return None;
                }
                if let Some(slot) = hex_bytes.get_mut(out_idx) {
                    *slot = b;
                }
                out_idx += 1;
            }
        }
    }
    if out_idx != 32 {
        return None;
    }
    let mut uuid = [0u8; 16];
    for (i, pair) in hex_bytes.chunks_exact(2).enumerate() {
        let s = std::str::from_utf8(pair).ok()?;
        let val = u8::from_str_radix(s, 16).ok()?;
        if let Some(slot) = uuid.get_mut(i) {
            *slot = val;
        }
    }
    Some(uuid)
}

#[derive(Default)]
struct DiagnosticParts {
    table: String,
    diff_uuid: [u8; 16],
    field: String,
    summary: String,
}

fn parse_compare_diagnostic(
    compare_msg: &str,
    live_sha: &[u8; 32],
    mirror_sha: &[u8; 32],
) -> DiagnosticParts {
    let mut table = "document".to_owned();
    let mut id_label = "document".to_owned();
    let mut diff_uuid = [0u8; 16];
    let mut field = "record".to_owned();

    if let Some(rest) = compare_msg.strip_prefix("document field ")
        && let Some(f) = rest.strip_suffix(" differs")
    {
        field = f.to_owned();
    } else if let Some((prefix, rest)) = compare_msg.split_once(" membership/order differs") {
        table = prefix.to_owned();
        field = "order".to_owned();
        if let Some(live_part) = rest.split("live ").nth(1)
            && let Some(uuid_str) = live_part.split_whitespace().next()
            && let Some(parsed) = parse_uuid_16(uuid_str)
        {
            diff_uuid = parsed;
            id_label = uuid_str.to_owned();
        }
    } else if let Some((prefix, _)) = compare_msg.split_once(" count differs") {
        table = prefix.to_owned();
        field = "count".to_owned();
    } else if let Some((left, right)) = compare_msg.split_once(" field ")
        && let Some(f) = right.strip_suffix(" differs")
    {
        field = f.to_owned();
        let mut parts = left.rsplitn(2, ' ');
        let maybe_uuid = parts.next().unwrap_or("");
        let kind_part = parts.next().unwrap_or("record");
        table = kind_part.to_owned();
        if let Some(parsed) = parse_uuid_16(maybe_uuid) {
            diff_uuid = parsed;
            id_label = maybe_uuid.to_owned();
        }
    }

    let safe_table = truncate_chars(table.trim(), 48);
    let safe_field = truncate_chars(field.trim(), 48);
    let summary = truncate_chars(
        &format!(
            "table={safe_table} id={id_label} field={safe_field} live={} mirror={}",
            hex_prefix(live_sha, 8),
            hex_prefix(mirror_sha, 8)
        ),
        MAX_SUMMARY_CHARS,
    );
    DiagnosticParts {
        table: safe_table,
        diff_uuid,
        field: safe_field,
        summary,
    }
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn serialize_outcome(outcome: &mut SanitizedOutcome) -> Result<(), i32> {
    let total = OUTCOME_HEADER_SIZE
        .checked_add(outcome.stage.len())
        .and_then(|n| n.checked_add(outcome.reason.len()))
        .and_then(|n| n.checked_add(outcome.notice.len()))
        .and_then(|n| n.checked_add(outcome.table.len()))
        .and_then(|n| n.checked_add(outcome.field.len()))
        .and_then(|n| n.checked_add(outcome.summary.len()))
        .ok_or(LIMIT)?;
    let record_size = u32::try_from(total).map_err(|_| LIMIT)?;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&ABI_VERSION.to_le_bytes());
    out.extend_from_slice(&record_size.to_le_bytes());
    out.extend_from_slice(&outcome.queue_token.to_le_bytes());
    out.extend_from_slice(&outcome.job_token.to_le_bytes());
    out.extend_from_slice(&outcome.job_uuid);
    out.extend_from_slice(&outcome.outcome.to_le_bytes());
    out.extend_from_slice(&outcome.flags.to_le_bytes());
    out.extend_from_slice(&outcome.supervisor_returncode.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&outcome.live_stream_sha256);
    out.extend_from_slice(&outcome.mirror_stream_sha256);
    out.extend_from_slice(&outcome.diff_record_uuid);
    out.extend_from_slice(&(outcome.stage.len() as u32).to_le_bytes());
    out.extend_from_slice(&(outcome.reason.len() as u32).to_le_bytes());
    out.extend_from_slice(&(outcome.notice.len() as u32).to_le_bytes());
    out.extend_from_slice(&(outcome.table.len() as u32).to_le_bytes());
    out.extend_from_slice(&(outcome.field.len() as u32).to_le_bytes());
    out.extend_from_slice(&(outcome.summary.len() as u32).to_le_bytes());
    out.extend_from_slice(&outcome.elapsed_ms.to_le_bytes());
    out.extend_from_slice(outcome.stage.as_bytes());
    out.extend_from_slice(outcome.reason.as_bytes());
    out.extend_from_slice(outcome.notice.as_bytes());
    out.extend_from_slice(outcome.table.as_bytes());
    out.extend_from_slice(outcome.field.as_bytes());
    out.extend_from_slice(outcome.summary.as_bytes());
    outcome.serialized = out;
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SupervisorReport {
    returncode: i32,
    stdout: String,
    #[allow(dead_code)]
    stderr: String,
    timed_out: bool,
    error: Option<String>,
}

#[derive(serde::Deserialize)]
struct WorkerMarker {
    mode: Option<String>,
    outcome: Option<String>,
    stage: Option<String>,
    reason: Option<String>,
}

struct EvaluatedJob {
    outcome: u32,
    supervisor_returncode: i32,
    stage: String,
    reason: String,
    table: String,
    field: String,
    summary: String,
    diff_record_uuid: [u8; 16],
    live_stream_sha256: [u8; 32],
    mirror_stream_sha256: [u8; 32],
    has_diagnostic: bool,
    has_stream_digests: bool,
}

fn build_outcome_record(
    queue_token: u64,
    job_token: u64,
    job_uuid: [u8; 16],
    interactive: bool,
    elapsed_ms: u64,
    eval: EvaluatedJob,
) -> Result<SanitizedOutcome, i32> {
    let notice = build_notice(eval.outcome, interactive);
    let mut flags = 0u32;
    if !notice.is_empty() {
        flags |= OUTCOME_FLAG_HAS_NOTICE;
    }
    if eval.has_diagnostic {
        flags |= OUTCOME_FLAG_HAS_DIAGNOSTIC;
    }
    if eval.has_stream_digests {
        flags |= OUTCOME_FLAG_HAS_STREAM_DIGESTS;
    }
    if interactive {
        flags |= OUTCOME_FLAG_INTERACTIVE;
    }
    let mut rec = SanitizedOutcome {
        queue_token,
        job_token,
        job_uuid,
        outcome: eval.outcome,
        flags,
        supervisor_returncode: eval.supervisor_returncode,
        live_stream_sha256: eval.live_stream_sha256,
        mirror_stream_sha256: eval.mirror_stream_sha256,
        diff_record_uuid: eval.diff_record_uuid,
        stage: eval.stage,
        reason: eval.reason,
        notice,
        table: eval.table,
        field: eval.field,
        summary: eval.summary,
        elapsed_ms,
        serialized: Vec::new(),
    };
    serialize_outcome(&mut rec)?;
    Ok(rec)
}

fn push_outcome_bounded(outcomes: &mut VecDeque<SanitizedOutcome>, item: SanitizedOutcome) {
    while outcomes.len() >= MAX_OUTCOMES_PER_QUEUE {
        outcomes.pop_front();
    }
    outcomes.push_back(item);
}

fn sanitize_supervisor_error(err: Option<&str>) -> String {
    match err {
        Some(text) if text.contains("SIGSEGV") => {
            "converter terminated by signal 11 (SIGSEGV)".to_owned()
        }
        Some(text) if text.contains("SIGABRT") => {
            "converter terminated by signal 6 (SIGABRT)".to_owned()
        }
        Some(text) if text.contains("SIGKILL") => {
            "converter terminated by signal 9 (SIGKILL)".to_owned()
        }
        Some(text) if text.contains("SIGTERM") => {
            "converter terminated by signal 15 (SIGTERM)".to_owned()
        }
        Some(text) if text.contains("signal") => {
            truncate_chars(&redact_sensitive(text, None), MAX_REASON_CHARS)
        }
        Some(text) if text.contains("timed out") => "converter timed out".to_owned(),
        Some(text) if text.contains("cancelled") => "converter cancelled".to_owned(),
        Some(_) => "supervised worker failed".to_owned(),
        None => "supervised worker failed without a valid report".to_owned(),
    }
}

fn parse_marker(stdout: &str) -> Option<WorkerMarker> {
    let line = stdout
        .lines()
        .rev()
        .find(|line| line.starts_with(MARKER_PREFIX))?;
    let json_text = line.get(MARKER_PREFIX.len()..)?.trim();
    if json_text.is_empty() {
        return None;
    }
    let marker: WorkerMarker = serde_json::from_str(json_text).ok()?;
    if let Some(mode) = marker.mode.as_deref()
        && !matches!(mode, "shadow" | "write")
    {
        return None;
    }
    let outcome = marker.outcome.as_deref()?;
    if !matches!(
        outcome,
        "matched" | "mismatch" | "refused" | "unavailable" | "written"
    ) {
        return None;
    }
    Some(marker)
}

fn evaluate_report(
    report_bytes: &[u8],
    scratch: Option<&Path>,
    streams: Option<(&[u8], &[u8])>,
    cancelled: bool,
) -> EvaluatedJob {
    if cancelled {
        return EvaluatedJob {
            outcome: OUTCOME_CANCELLED,
            supervisor_returncode: -1,
            stage: sanitize_stage(None, scratch),
            reason: "shadow job cancelled".to_owned(),
            table: String::new(),
            field: String::new(),
            summary: String::new(),
            diff_record_uuid: [0u8; 16],
            live_stream_sha256: [0u8; 32],
            mirror_stream_sha256: [0u8; 32],
            has_diagnostic: false,
            has_stream_digests: false,
        };
    }

    if report_bytes.is_empty() || report_bytes.len() > MAX_REPORT_BYTES || report_bytes.contains(&0)
    {
        return EvaluatedJob {
            outcome: OUTCOME_FAILED,
            supervisor_returncode: -1,
            stage: sanitize_stage(None, scratch),
            reason: "supervisor report missing or invalid".to_owned(),
            table: String::new(),
            field: String::new(),
            summary: String::new(),
            diff_record_uuid: [0u8; 16],
            live_stream_sha256: [0u8; 32],
            mirror_stream_sha256: [0u8; 32],
            has_diagnostic: false,
            has_stream_digests: false,
        };
    }

    let Ok(report_text) = std::str::from_utf8(report_bytes) else {
        return EvaluatedJob {
            outcome: OUTCOME_FAILED,
            supervisor_returncode: -1,
            stage: sanitize_stage(None, scratch),
            reason: "supervisor report is not valid UTF-8".to_owned(),
            table: String::new(),
            field: String::new(),
            summary: String::new(),
            diff_record_uuid: [0u8; 16],
            live_stream_sha256: [0u8; 32],
            mirror_stream_sha256: [0u8; 32],
            has_diagnostic: false,
            has_stream_digests: false,
        };
    };

    let report: SupervisorReport = match serde_json::from_str(report_text.trim()) {
        Ok(report) => report,
        Err(_) => {
            return EvaluatedJob {
                outcome: OUTCOME_FAILED,
                supervisor_returncode: -1,
                stage: sanitize_stage(None, scratch),
                reason: "malformed or truncated supervisor report".to_owned(),
                table: String::new(),
                field: String::new(),
                summary: String::new(),
                diff_record_uuid: [0u8; 16],
                live_stream_sha256: [0u8; 32],
                mirror_stream_sha256: [0u8; 32],
                has_diagnostic: false,
                has_stream_digests: false,
            };
        }
    };

    let marker = parse_marker(&report.stdout);
    let stage = sanitize_stage(marker.as_ref().and_then(|m| m.stage.as_deref()), scratch);

    if report.timed_out {
        return EvaluatedJob {
            outcome: OUTCOME_TIMED_OUT,
            supervisor_returncode: report.returncode,
            stage,
            reason: "native shadow job timed out".to_owned(),
            table: String::new(),
            field: String::new(),
            summary: String::new(),
            diff_record_uuid: [0u8; 16],
            live_stream_sha256: [0u8; 32],
            mirror_stream_sha256: [0u8; 32],
            has_diagnostic: false,
            has_stream_digests: false,
        };
    }

    if report
        .error
        .as_deref()
        .is_some_and(|e| e.contains("cancelled"))
    {
        return EvaluatedJob {
            outcome: OUTCOME_CANCELLED,
            supervisor_returncode: report.returncode,
            stage,
            reason: "shadow job cancelled".to_owned(),
            table: String::new(),
            field: String::new(),
            summary: String::new(),
            diff_record_uuid: [0u8; 16],
            live_stream_sha256: [0u8; 32],
            mirror_stream_sha256: [0u8; 32],
            has_diagnostic: false,
            has_stream_digests: false,
        };
    }

    if report.returncode != 0 {
        return EvaluatedJob {
            outcome: OUTCOME_FAILED,
            supervisor_returncode: report.returncode,
            stage,
            reason: sanitize_supervisor_error(report.error.as_deref()),
            table: String::new(),
            field: String::new(),
            summary: String::new(),
            diff_record_uuid: [0u8; 16],
            live_stream_sha256: [0u8; 32],
            mirror_stream_sha256: [0u8; 32],
            has_diagnostic: false,
            has_stream_digests: false,
        };
    }

    let Some(marker) = marker else {
        return EvaluatedJob {
            outcome: OUTCOME_FAILED,
            supervisor_returncode: report.returncode,
            stage,
            reason: "malformed or missing worker report marker".to_owned(),
            table: String::new(),
            field: String::new(),
            summary: String::new(),
            diff_record_uuid: [0u8; 16],
            live_stream_sha256: [0u8; 32],
            mirror_stream_sha256: [0u8; 32],
            has_diagnostic: false,
            has_stream_digests: false,
        };
    };

    let marker_outcome = marker.outcome.as_deref().unwrap_or("");
    let marker_reason = sanitize_reason(marker.reason.as_deref().unwrap_or(""), scratch);

    let disk_streams = if streams.is_none() {
        load_scratch_streams(scratch)
    } else {
        Ok(None)
    };
    let resolved_streams = match disk_streams {
        Err(err_reason) => {
            return EvaluatedJob {
                outcome: OUTCOME_FAILED,
                supervisor_returncode: report.returncode,
                stage,
                reason: err_reason,
                table: String::new(),
                field: String::new(),
                summary: String::new(),
                diff_record_uuid: [0u8; 16],
                live_stream_sha256: [0u8; 32],
                mirror_stream_sha256: [0u8; 32],
                has_diagnostic: false,
                has_stream_digests: false,
            };
        }
        Ok(disk) => disk,
    };

    let stream_pair: Option<(&[u8], &[u8])> = match (streams, &resolved_streams) {
        (Some(s), _) => Some(s),
        (None, Some((live, mirror))) => Some((live.as_slice(), mirror.as_slice())),
        (None, None) => None,
    };

    match marker_outcome {
        "matched" => {
            if let Some((live, mirror)) = stream_pair {
                let live_sha = sha256_bytes(live);
                let mirror_sha = sha256_bytes(mirror);
                match narwhal_document_mirror::compare(live, mirror) {
                    Ok(None) => EvaluatedJob {
                        outcome: OUTCOME_MATCHED,
                        supervisor_returncode: report.returncode,
                        stage,
                        reason: marker_reason,
                        table: String::new(),
                        field: String::new(),
                        summary: truncate_chars(
                            &format!(
                                "table=all id=document field=equal live={} mirror={}",
                                hex_prefix(&live_sha, 8),
                                hex_prefix(&mirror_sha, 8)
                            ),
                            MAX_SUMMARY_CHARS,
                        ),
                        diff_record_uuid: [0u8; 16],
                        live_stream_sha256: live_sha,
                        mirror_stream_sha256: mirror_sha,
                        has_diagnostic: false,
                        has_stream_digests: true,
                    },
                    Ok(Some(diff_msg)) => {
                        let diag = parse_compare_diagnostic(&diff_msg, &live_sha, &mirror_sha);
                        EvaluatedJob {
                            outcome: OUTCOME_MISMATCH,
                            supervisor_returncode: report.returncode,
                            stage,
                            reason: "canonical record streams differ".to_owned(),
                            table: diag.table,
                            field: diag.field,
                            summary: diag.summary,
                            diff_record_uuid: diag.diff_uuid,
                            live_stream_sha256: live_sha,
                            mirror_stream_sha256: mirror_sha,
                            has_diagnostic: true,
                            has_stream_digests: true,
                        }
                    }
                    Err(_) => EvaluatedJob {
                        outcome: OUTCOME_FAILED,
                        supervisor_returncode: report.returncode,
                        stage,
                        reason: "malformed NWMRC01 record stream".to_owned(),
                        table: String::new(),
                        field: String::new(),
                        summary: String::new(),
                        diff_record_uuid: [0u8; 16],
                        live_stream_sha256: live_sha,
                        mirror_stream_sha256: mirror_sha,
                        has_diagnostic: false,
                        has_stream_digests: true,
                    },
                }
            } else {
                EvaluatedJob {
                    outcome: OUTCOME_MATCHED,
                    supervisor_returncode: report.returncode,
                    stage,
                    reason: marker_reason,
                    table: String::new(),
                    field: String::new(),
                    summary: String::new(),
                    diff_record_uuid: [0u8; 16],
                    live_stream_sha256: [0u8; 32],
                    mirror_stream_sha256: [0u8; 32],
                    has_diagnostic: false,
                    has_stream_digests: false,
                }
            }
        }
        "mismatch" => {
            if let Some((live, mirror)) = stream_pair {
                let live_sha = sha256_bytes(live);
                let mirror_sha = sha256_bytes(mirror);
                match narwhal_document_mirror::compare(live, mirror) {
                    Ok(Some(diff_msg)) => {
                        let diag = parse_compare_diagnostic(&diff_msg, &live_sha, &mirror_sha);
                        EvaluatedJob {
                            outcome: OUTCOME_MISMATCH,
                            supervisor_returncode: report.returncode,
                            stage,
                            reason: if marker_reason.is_empty() {
                                "canonical record streams differ".to_owned()
                            } else {
                                marker_reason
                            },
                            table: diag.table,
                            field: diag.field,
                            summary: diag.summary,
                            diff_record_uuid: diag.diff_uuid,
                            live_stream_sha256: live_sha,
                            mirror_stream_sha256: mirror_sha,
                            has_diagnostic: true,
                            has_stream_digests: true,
                        }
                    }
                    Ok(None) => EvaluatedJob {
                        outcome: OUTCOME_MISMATCH,
                        supervisor_returncode: report.returncode,
                        stage,
                        reason: if marker_reason.is_empty() {
                            "worker reported mismatch".to_owned()
                        } else {
                            marker_reason
                        },
                        table: "document".to_owned(),
                        field: "record".to_owned(),
                        summary: truncate_chars(
                            &format!(
                                "table=document id=document field=record live={} mirror={}",
                                hex_prefix(&live_sha, 8),
                                hex_prefix(&mirror_sha, 8)
                            ),
                            MAX_SUMMARY_CHARS,
                        ),
                        diff_record_uuid: [0u8; 16],
                        live_stream_sha256: live_sha,
                        mirror_stream_sha256: mirror_sha,
                        has_diagnostic: true,
                        has_stream_digests: true,
                    },
                    Err(_) => EvaluatedJob {
                        outcome: OUTCOME_FAILED,
                        supervisor_returncode: report.returncode,
                        stage,
                        reason: "malformed NWMRC01 record stream".to_owned(),
                        table: String::new(),
                        field: String::new(),
                        summary: String::new(),
                        diff_record_uuid: [0u8; 16],
                        live_stream_sha256: live_sha,
                        mirror_stream_sha256: mirror_sha,
                        has_diagnostic: false,
                        has_stream_digests: true,
                    },
                }
            } else {
                EvaluatedJob {
                    outcome: OUTCOME_MISMATCH,
                    supervisor_returncode: report.returncode,
                    stage,
                    reason: if marker_reason.is_empty() {
                        "worker reported mismatch".to_owned()
                    } else {
                        marker_reason
                    },
                    table: String::new(),
                    field: String::new(),
                    summary: String::new(),
                    diff_record_uuid: [0u8; 16],
                    live_stream_sha256: [0u8; 32],
                    mirror_stream_sha256: [0u8; 32],
                    has_diagnostic: false,
                    has_stream_digests: false,
                }
            }
        }
        "refused" => EvaluatedJob {
            outcome: OUTCOME_REFUSED,
            supervisor_returncode: report.returncode,
            stage,
            reason: if marker_reason.is_empty() {
                "native mirror worker refused".to_owned()
            } else {
                marker_reason
            },
            table: String::new(),
            field: String::new(),
            summary: String::new(),
            diff_record_uuid: [0u8; 16],
            live_stream_sha256: [0u8; 32],
            mirror_stream_sha256: [0u8; 32],
            has_diagnostic: false,
            has_stream_digests: false,
        },
        "unavailable" => EvaluatedJob {
            outcome: OUTCOME_UNAVAILABLE,
            supervisor_returncode: report.returncode,
            stage,
            reason: if marker_reason.is_empty() {
                "native document mirror unavailable".to_owned()
            } else {
                marker_reason
            },
            table: String::new(),
            field: String::new(),
            summary: String::new(),
            diff_record_uuid: [0u8; 16],
            live_stream_sha256: [0u8; 32],
            mirror_stream_sha256: [0u8; 32],
            has_diagnostic: false,
            has_stream_digests: false,
        },
        _ => EvaluatedJob {
            outcome: OUTCOME_FAILED,
            supervisor_returncode: report.returncode,
            stage,
            reason: "unexpected worker outcome for shadow mode".to_owned(),
            table: String::new(),
            field: String::new(),
            summary: String::new(),
            diff_record_uuid: [0u8; 16],
            live_stream_sha256: [0u8; 32],
            mirror_stream_sha256: [0u8; 32],
            has_diagnostic: false,
            has_stream_digests: false,
        },
    }
}

type ScratchStreams = (Vec<u8>, Vec<u8>);

fn load_scratch_streams(scratch: Option<&Path>) -> Result<Option<ScratchStreams>, String> {
    let Some(dir) = scratch else {
        return Ok(None);
    };
    let live_path = dir.join("rhino3dm.nwmrc");
    let mirror_path = dir.join("native.nwmrc");
    let live_exists = live_path.is_file();
    let mirror_exists = mirror_path.is_file();
    if !live_exists && !mirror_exists {
        return Ok(None);
    }
    if live_exists != mirror_exists {
        return Err("incomplete NWMRC01 stream pair in scratch".to_owned());
    }
    let read_capped = |p: &Path| -> Result<Vec<u8>, String> {
        let meta = fs::metadata(p).map_err(|_| "cannot inspect NWMRC01 stream".to_owned())?;
        if meta.len() > MAX_STREAM_BYTES as u64 {
            return Err("NWMRC01 stream exceeds limit".to_owned());
        }
        fs::read(p).map_err(|_| "cannot read NWMRC01 stream".to_owned())
    };
    Ok(Some((read_capped(&live_path)?, read_capped(&mirror_path)?)))
}

fn read_bounded(mut reader: impl Read, limit: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(limit.saturating_sub(out.len()));
                if let Some(slice) = buf.get(..take) {
                    out.extend_from_slice(slice);
                }
                if out.len() >= limit {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    out
}

fn allowed_env(timeout_ms: u32) -> Vec<(OsString, OsString)> {
    let mut vars = Vec::new();
    let seconds = f64::from(timeout_ms) / 1000.0;
    vars.push((
        OsString::from("NARWHAL_MIRROR_JOB_MODE"),
        OsString::from("shadow"),
    ));
    vars.push((
        OsString::from("NARWHAL_DOCUMENT_SHADOW_TIMEOUT"),
        OsString::from(format!("{seconds:.3}")),
    ));
    vars.push((OsString::from("PYTHONNOUSERSITE"), OsString::from("1")));
    vars.push((
        OsString::from("PYTHONDONTWRITEBYTECODE"),
        OsString::from("1"),
    ));
    for name in [
        "PATH",
        "HOME",
        "USERPROFILE",
        "TMPDIR",
        "TEMP",
        "TMP",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "LD_LIBRARY_PATH",
        "SYSTEMROOT",
        "WINDIR",
        "PROCESSOR_ARCHITECTURE",
        "PROCESSOR_ARCHITEW6432",
        "PATHEXT",
        "COMSPEC",
        "NARWHAL_DOCUMENT_MIRROR",
        "NARWHAL_DOCUMENT_MIRROR_SDK",
        "NARWHAL_DOCUMENT_CORE",
        "NARWHAL_MIRROR_JOB_FAULT",
    ] {
        if let Some(val) = std::env::var_os(name) {
            vars.push((OsString::from(name), val));
        }
    }
    vars
}

fn spawn_supervisor(runtime: &TrustedRuntime, job: &JobSpec) -> io::Result<Child> {
    let mut cmd = Command::new(&runtime.supervisor);
    cmd.arg("--timeout-ms")
        .arg(job.timeout_ms.to_string())
        .arg("--max-output")
        .arg(SUPERVISOR_MAX_OUTPUT.to_string())
        .arg("--memory-mib")
        .arg(SUPERVISOR_MEMORY_MIB.to_string())
        .arg("--cancel-on-stdin-close");
    for (k, v) in &job.env {
        let mut kv = OsString::new();
        kv.push(k);
        kv.push("=");
        kv.push(v);
        cmd.arg("--env").arg(kv);
    }
    cmd.arg("--").arg(&runtime.interpreter);
    cmd.arg("-B").arg("-P").arg(&runtime.worker_script);
    cmd.arg("--").arg(&job.scratch_dir);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.spawn()
}

fn run_supervised_job(entry: &Arc<QueueEntry>, job: &JobSpec) -> (EvaluatedJob, u64) {
    let started = Instant::now();
    let Some(runtime) = &job.runtime else {
        return (
            EvaluatedJob {
                outcome: OUTCOME_UNAVAILABLE,
                supervisor_returncode: -1,
                stage: "setup".to_owned(),
                reason: "trusted supervisor or worker runtime unavailable".to_owned(),
                table: String::new(),
                field: String::new(),
                summary: String::new(),
                diff_record_uuid: [0u8; 16],
                live_stream_sha256: [0u8; 32],
                mirror_stream_sha256: [0u8; 32],
                has_diagnostic: false,
                has_stream_digests: false,
            },
            0,
        );
    };

    let mut child = match spawn_supervisor(runtime, job) {
        Ok(child) => child,
        Err(_) => {
            return (
                EvaluatedJob {
                    outcome: OUTCOME_FAILED,
                    supervisor_returncode: -1,
                    stage: "launch".to_owned(),
                    reason: "could not start native converter supervisor".to_owned(),
                    table: String::new(),
                    field: String::new(),
                    summary: String::new(),
                    diff_record_uuid: [0u8; 16],
                    live_stream_sha256: [0u8; 32],
                    mirror_stream_sha256: [0u8; 32],
                    has_diagnostic: false,
                    has_stream_digests: false,
                },
                started.elapsed().as_millis() as u64,
            );
        }
    };

    let stdin_lease = child.stdin.take();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let already_closing = match entry.inner.lock() {
        Ok(mut inner) => {
            if inner.closing || inner.active.as_ref().is_some_and(|a| a.cancelled) {
                true
            } else {
                inner.active_cancel = stdin_lease;
                false
            }
        }
        Err(_) => true,
    };

    if already_closing {
        // Closing/cancelled before lease registration: drop stdin lease immediately and wait briefly.
        let _ = child.kill();
        let _ = child.wait();
        return (
            evaluate_report(&[], Some(&job.scratch_dir), None, true),
            started.elapsed().as_millis() as u64,
        );
    }

    let stdout_handle =
        stdout_pipe.map(|pipe| thread::spawn(move || read_bounded(pipe, MAX_REPORT_BYTES + 1)));
    let stderr_handle = stderr_pipe.map(|pipe| thread::spawn(move || read_bounded(pipe, 65_536)));

    let max_wait =
        Duration::from_millis(u64::from(job.timeout_ms).saturating_add(SUPERVISOR_GRACE_MS));
    let mut supervisor_hung = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) if started.elapsed() < max_wait => {
                thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                supervisor_hung = true;
                let _ = child.kill();
                break child.wait();
            }
            Err(err) => break Err(err),
        }
    };

    // Release active_cancel if close_v1 did not already take it.
    if let Ok(mut inner) = entry.inner.lock() {
        let _ = inner.active_cancel.take();
    }

    let stdout_bytes = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let _stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    let cancelled_now = entry
        .inner
        .lock()
        .is_ok_and(|inner| inner.closing || inner.active.as_ref().is_some_and(|a| a.cancelled));

    let elapsed_ms = started.elapsed().as_millis() as u64;
    if cancelled_now {
        return (
            evaluate_report(&[], Some(&job.scratch_dir), None, true),
            elapsed_ms,
        );
    }
    if supervisor_hung {
        return (
            EvaluatedJob {
                outcome: OUTCOME_TIMED_OUT,
                supervisor_returncode: -1,
                stage: sanitize_stage(None, Some(&job.scratch_dir)),
                reason: "native converter supervisor exceeded wait deadline".to_owned(),
                table: String::new(),
                field: String::new(),
                summary: String::new(),
                diff_record_uuid: [0u8; 16],
                live_stream_sha256: [0u8; 32],
                mirror_stream_sha256: [0u8; 32],
                has_diagnostic: false,
                has_stream_digests: false,
            },
            elapsed_ms,
        );
    }
    match status {
        Ok(st) if !st.success() && stdout_bytes.is_empty() => (
            EvaluatedJob {
                outcome: OUTCOME_FAILED,
                supervisor_returncode: st.code().unwrap_or(-1),
                stage: sanitize_stage(None, Some(&job.scratch_dir)),
                reason: "native converter supervisor exited with nonzero status".to_owned(),
                table: String::new(),
                field: String::new(),
                summary: String::new(),
                diff_record_uuid: [0u8; 16],
                live_stream_sha256: [0u8; 32],
                mirror_stream_sha256: [0u8; 32],
                has_diagnostic: false,
                has_stream_digests: false,
            },
            elapsed_ms,
        ),
        Ok(_) => (
            evaluate_report(&stdout_bytes, Some(&job.scratch_dir), None, false),
            elapsed_ms,
        ),
        Err(_) => (
            EvaluatedJob {
                outcome: OUTCOME_FAILED,
                supervisor_returncode: -1,
                stage: sanitize_stage(None, Some(&job.scratch_dir)),
                reason: "native converter supervisor wait failed".to_owned(),
                table: String::new(),
                field: String::new(),
                summary: String::new(),
                diff_record_uuid: [0u8; 16],
                live_stream_sha256: [0u8; 32],
                mirror_stream_sha256: [0u8; 32],
                has_diagnostic: false,
                has_stream_digests: false,
            },
            elapsed_ms,
        ),
    }
}

fn worker_loop(entry: Arc<QueueEntry>) {
    loop {
        let current_job = {
            let Ok(mut inner) = entry.inner.lock() else {
                return;
            };
            if inner.closing {
                let cancelled_active = inner.active.take();
                let queue_id = inner.id;
                if let Some(job) = &cancelled_active
                    && let Ok(rec) = build_outcome_record(
                        queue_id,
                        job.token,
                        job.uuid,
                        false,
                        0,
                        EvaluatedJob {
                            outcome: OUTCOME_CANCELLED,
                            supervisor_returncode: -1,
                            stage: "queue".to_owned(),
                            reason: "shadow job cancelled".to_owned(),
                            table: String::new(),
                            field: String::new(),
                            summary: String::new(),
                            diff_record_uuid: [0u8; 16],
                            live_stream_sha256: [0u8; 32],
                            mirror_stream_sha256: [0u8; 32],
                            has_diagnostic: false,
                            has_stream_digests: false,
                        },
                    )
                {
                    push_outcome_bounded(&mut inner.outcomes, rec);
                }
                inner.worker_running = false;
                entry.wake.notify_all();
                drop(inner);
                if let Some(job) = cancelled_active {
                    remove_scratch(&job.scratch_dir);
                }
                return;
            }
            if let Some(job) = inner.active.clone() {
                job
            } else if let Some(job) = inner.pending.take() {
                inner.active = Some(job.clone());
                job
            } else {
                inner.worker_running = false;
                entry.wake.notify_all();
                return;
            }
        };

        let (eval, elapsed_ms) = run_supervised_job(&entry, &current_job);
        remove_scratch(&current_job.scratch_dir);

        let Ok(mut inner) = entry.inner.lock() else {
            return;
        };
        let queue_id = inner.id;
        let cancelled = inner.closing || inner.active.as_ref().is_some_and(|a| a.cancelled);
        inner.active = None;
        let effective_eval = if cancelled {
            EvaluatedJob {
                outcome: OUTCOME_CANCELLED,
                supervisor_returncode: -1,
                stage: eval.stage,
                reason: "shadow job cancelled".to_owned(),
                table: String::new(),
                field: String::new(),
                summary: String::new(),
                diff_record_uuid: [0u8; 16],
                live_stream_sha256: [0u8; 32],
                mirror_stream_sha256: [0u8; 32],
                has_diagnostic: false,
                has_stream_digests: false,
            }
        } else {
            eval
        };
        if let Ok(rec) = build_outcome_record(
            queue_id,
            current_job.token,
            current_job.uuid,
            if cancelled {
                false
            } else {
                current_job.interactive
            },
            elapsed_ms,
            effective_eval,
        ) {
            push_outcome_bounded(&mut inner.outcomes, rec);
        }
        if !inner.closing {
            inner.active = inner.pending.take();
        }
        if inner.active.is_none() {
            inner.worker_running = false;
        }
        entry.wake.notify_all();
        if !inner.worker_running {
            return;
        }
    }
}

fn enqueue_impl(request: &ShadowJobQueueEnqueueV1) -> Result<ShadowJobQueueEnqueueReplyV1, i32> {
    if request.save_version == 8 && request.save_bytes_len == 0 {
        return Err(INVALID);
    }
    if request.interactive > 1 || (request.flags & !ENQUEUE_FLAG_MANUAL) != 0 {
        return Err(INVALID);
    }
    if request.timeout_ms > MAX_TIMEOUT_MS {
        return Err(LIMIT);
    }
    if request.job_uuid_len != 0 && request.job_uuid_len != 16 {
        return Err(INVALID);
    }
    let save_len = checked_byte_span(request.save_bytes, request.save_bytes_len, MAX_SAVE_BYTES)?;
    let hint_len = checked_byte_span(
        request.archive_hint,
        request.archive_hint_len,
        MAX_ARCHIVE_HINT_BYTES,
    )?;
    let uuid_len = checked_byte_span(request.job_uuid, request.job_uuid_len, 16)?;

    // SAFETY: spans checked above; borrowed strictly for this call.
    let save_bytes = unsafe { borrow_bytes(request.save_bytes, save_len) };
    let hint_bytes = unsafe { borrow_bytes(request.archive_hint, hint_len) };
    let uuid_bytes = unsafe { borrow_bytes(request.job_uuid, uuid_len) };

    let archive_hint = std::str::from_utf8(hint_bytes).map_err(|_| INVALID)?;
    if archive_hint.contains('\0') {
        return Err(INVALID);
    }
    let job_uuid: [u8; 16] = if uuid_len == 16 {
        let parsed: [u8; 16] = uuid_bytes.try_into().map_err(|_| INVALID)?;
        if parsed == [0u8; 16] {
            return Err(INVALID);
        }
        parsed
    } else {
        [0u8; 16]
    };

    let manual = (request.flags & ENQUEUE_FLAG_MANUAL) != 0;
    let interactive = request.interactive == 1;
    let timeout_ms = if request.timeout_ms == 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        request.timeout_ms
    };

    let runtime = if request.save_version == 8 && !manual {
        Some(resolve_trusted_runtime().ok_or(UNAVAILABLE)?)
    } else {
        None
    };

    let (queue_token, job_token, entry, creating_new) = {
        let mut reg = registry()?;
        let (q_token, entry, creating_new) = if request.queue_token == 0 {
            if reg.queues.len() >= MAX_QUEUES {
                return Err(LIMIT);
            }
            let q_token = reg.next_queue_token;
            reg.next_queue_token = q_token.checked_add(1).ok_or(LIMIT)?;
            let entry = Arc::new(QueueEntry {
                inner: Mutex::new(QueueInner {
                    id: q_token,
                    active: None,
                    pending: None,
                    active_cancel: None,
                    worker_running: false,
                    worker_handle: None,
                    closing: false,
                    drained: false,
                    outcomes: VecDeque::new(),
                }),
                wake: Condvar::new(),
            });
            (q_token, entry, true)
        } else {
            let entry = reg
                .queues
                .get(&request.queue_token)
                .cloned()
                .ok_or(ABSENT)?;
            (request.queue_token, entry, false)
        };
        let j_token = reg.next_job_token;
        reg.next_job_token = j_token.checked_add(1).ok_or(LIMIT)?;
        if creating_new {
            reg.queues.insert(q_token, Arc::clone(&entry));
        }
        (q_token, j_token, entry, creating_new)
    };

    if request.save_version != 8 {
        let mut inner = match entry.inner.lock() {
            Ok(g) => g,
            Err(_) => return Err(POISONED),
        };
        if inner.closing || inner.drained {
            return Err(STALE);
        }
        let rec = build_outcome_record(
            queue_token,
            job_token,
            job_uuid,
            interactive,
            0,
            EvaluatedJob {
                outcome: OUTCOME_SKIPPED_VERSION,
                supervisor_returncode: -1,
                stage: "version".to_owned(),
                reason: format!(
                    "version {}: native writer targets version 8",
                    request.save_version
                ),
                table: String::new(),
                field: String::new(),
                summary: String::new(),
                diff_record_uuid: [0u8; 16],
                live_stream_sha256: [0u8; 32],
                mirror_stream_sha256: [0u8; 32],
                has_diagnostic: false,
                has_stream_digests: false,
            },
        )?;
        push_outcome_bounded(&mut inner.outcomes, rec);
        entry.wake.notify_all();
        return Ok(ShadowJobQueueEnqueueReplyV1 {
            abi_version: ABI_VERSION,
            record_size: ENQUEUE_REPLY_SIZE,
            queue_token,
            job_token,
            superseded_job_token: 0,
            action: ACTION_SKIPPED_VERSION,
            reserved: 0,
        });
    }

    let scratch_dir = match create_private_scratch(queue_token, job_token, save_bytes, archive_hint)
    {
        Ok(dir) => dir,
        Err(status) => {
            if creating_new && let Ok(mut reg) = registry() {
                reg.queues.remove(&queue_token);
            }
            return Err(status);
        }
    };

    let env = if runtime.is_some() {
        allowed_env(timeout_ms)
    } else {
        Vec::new()
    };

    let job = JobSpec {
        token: job_token,
        uuid: job_uuid,
        interactive,
        manual,
        timeout_ms,
        scratch_dir: scratch_dir.clone(),
        cancelled: false,
        runtime,
        env,
    };

    let mut replaced_job: Option<JobSpec> = None;
    let mut spawn_worker = false;
    let mut old_worker_handle: Option<JoinHandle<()>> = None;
    let action: u32;

    {
        let mut inner = match entry.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                remove_scratch(&scratch_dir);
                return Err(POISONED);
            }
        };
        if inner.closing || inner.drained {
            drop(inner);
            remove_scratch(&scratch_dir);
            return Err(STALE);
        }
        if manual {
            if inner.active.is_none() {
                inner.active = Some(job);
                action = ACTION_STARTED;
            } else {
                replaced_job = inner.pending.replace(job);
                action = ACTION_QUEUED;
            }
        } else if inner.active.is_none() {
            inner.active = Some(job);
            if !inner.worker_running {
                old_worker_handle = inner.worker_handle.take();
                inner.worker_running = true;
                spawn_worker = true;
            }
            action = ACTION_STARTED;
        } else {
            replaced_job = inner.pending.replace(job);
            if !inner.worker_running {
                old_worker_handle = inner.worker_handle.take();
                inner.worker_running = true;
                spawn_worker = true;
            }
            action = ACTION_QUEUED;
        }
        if let Some(old) = &replaced_job {
            let rec = build_outcome_record(
                queue_token,
                old.token,
                old.uuid,
                old.interactive,
                0,
                EvaluatedJob {
                    outcome: OUTCOME_SUPERSEDED,
                    supervisor_returncode: -1,
                    stage: "queue".to_owned(),
                    reason: "a newer save replaced one not yet compared".to_owned(),
                    table: String::new(),
                    field: String::new(),
                    summary: String::new(),
                    diff_record_uuid: [0u8; 16],
                    live_stream_sha256: [0u8; 32],
                    mirror_stream_sha256: [0u8; 32],
                    has_diagnostic: false,
                    has_stream_digests: false,
                },
            )?;
            push_outcome_bounded(&mut inner.outcomes, rec);
        }
    }

    if let Some(old) = replaced_job.as_ref() {
        remove_scratch(&old.scratch_dir);
    }
    if let Some(handle) = old_worker_handle {
        let _ = handle.join();
    }

    if spawn_worker {
        let worker_entry = Arc::clone(&entry);
        match thread::Builder::new()
            .name("narwhal-shadow-queue".to_owned())
            .spawn(move || worker_loop(worker_entry))
        {
            Ok(handle) => {
                if let Ok(mut inner) = entry.inner.lock() {
                    inner.worker_handle = Some(handle);
                }
            }
            Err(_) => {
                let mut aborted = Vec::new();
                if let Ok(mut inner) = entry.inner.lock() {
                    inner.worker_running = false;
                    if let Some(job) = inner.active.take() {
                        aborted.push(job);
                    }
                    if let Some(job) = inner.pending.take() {
                        aborted.push(job);
                    }
                    for job in &aborted {
                        if !creating_new
                            && let Ok(rec) = build_outcome_record(
                                queue_token,
                                job.token,
                                job.uuid,
                                job.interactive,
                                0,
                                EvaluatedJob {
                                    outcome: OUTCOME_FAILED,
                                    supervisor_returncode: -1,
                                    stage: "launch".to_owned(),
                                    reason: "could not start native shadow worker thread"
                                        .to_owned(),
                                    table: String::new(),
                                    field: String::new(),
                                    summary: String::new(),
                                    diff_record_uuid: [0u8; 16],
                                    live_stream_sha256: [0u8; 32],
                                    mirror_stream_sha256: [0u8; 32],
                                    has_diagnostic: false,
                                    has_stream_digests: false,
                                },
                            )
                        {
                            push_outcome_bounded(&mut inner.outcomes, rec);
                        }
                    }
                    if creating_new {
                        inner.drained = true;
                        inner.outcomes.clear();
                    }
                    entry.wake.notify_all();
                }
                for job in aborted {
                    remove_scratch(&job.scratch_dir);
                }
                if creating_new && let Ok(mut reg) = registry() {
                    reg.queues.remove(&queue_token);
                }
                return Err(UNAVAILABLE);
            }
        }
    }

    Ok(ShadowJobQueueEnqueueReplyV1 {
        abi_version: ABI_VERSION,
        record_size: ENQUEUE_REPLY_SIZE,
        queue_token,
        job_token,
        superseded_job_token: replaced_job.map_or(0, |j| j.token),
        action,
        reserved: 0,
    })
}

fn complete_impl(request: &ShadowJobQueueCompleteV1) -> Result<(), i32> {
    if request.queue_token == 0 || (request.flags & !COMPLETE_FLAG_REPORT) != 0 {
        return Err(INVALID);
    }
    if request.timeout_ms > MAX_TIMEOUT_MS {
        return Err(LIMIT);
    }
    let report_mode = (request.flags & COMPLETE_FLAG_REPORT) != 0;
    if !report_mode
        && (request.report_json_len != 0
            || request.live_stream_len != 0
            || request.mirror_stream_len != 0)
    {
        return Err(INVALID);
    }
    let report_len = checked_byte_span(
        request.report_json,
        request.report_json_len,
        MAX_REPORT_BYTES,
    )?;
    let live_len = checked_byte_span(
        request.live_stream,
        request.live_stream_len,
        MAX_STREAM_BYTES,
    )?;
    let mirror_len = checked_byte_span(
        request.mirror_stream,
        request.mirror_stream_len,
        MAX_STREAM_BYTES,
    )?;
    if (live_len == 0) != (mirror_len == 0) {
        return Err(INVALID);
    }

    // SAFETY: spans validated above; borrowed strictly for this call.
    let report_bytes = unsafe { borrow_bytes(request.report_json, report_len) };
    let live_bytes = unsafe { borrow_bytes(request.live_stream, live_len) };
    let mirror_bytes = unsafe { borrow_bytes(request.mirror_stream, mirror_len) };

    let entry = {
        let reg = registry()?;
        reg.queues
            .get(&request.queue_token)
            .cloned()
            .ok_or(ABSENT)?
    };

    if report_mode {
        if request.job_token == 0 {
            return Err(INVALID);
        }
        let active_job = {
            let mut inner = entry.inner.lock().map_err(|_| POISONED)?;
            if inner.drained {
                return Err(ABSENT);
            }
            if inner.closing {
                return Err(STALE);
            }
            let Some(active) = inner.active.as_ref() else {
                return Err(STALE);
            };
            if active.token != request.job_token || !active.manual {
                return Err(STALE);
            }
            inner.active.take().ok_or(STALE)?
        };

        let streams = (live_len > 0).then_some((live_bytes, mirror_bytes));
        let eval = evaluate_report(
            report_bytes,
            Some(&active_job.scratch_dir),
            streams,
            active_job.cancelled,
        );
        remove_scratch(&active_job.scratch_dir);

        let mut inner = entry.inner.lock().map_err(|_| POISONED)?;
        let cancelled = inner.closing || active_job.cancelled;
        let effective_eval = if cancelled {
            EvaluatedJob {
                outcome: OUTCOME_CANCELLED,
                supervisor_returncode: -1,
                stage: eval.stage,
                reason: "shadow job cancelled".to_owned(),
                table: String::new(),
                field: String::new(),
                summary: String::new(),
                diff_record_uuid: [0u8; 16],
                live_stream_sha256: [0u8; 32],
                mirror_stream_sha256: [0u8; 32],
                has_diagnostic: false,
                has_stream_digests: false,
            }
        } else {
            eval
        };
        let rec = build_outcome_record(
            inner.id,
            active_job.token,
            active_job.uuid,
            if cancelled {
                false
            } else {
                active_job.interactive
            },
            0,
            effective_eval,
        )?;
        push_outcome_bounded(&mut inner.outcomes, rec);
        if !inner.closing && inner.active.is_none() {
            inner.active = inner.pending.take();
        }
        entry.wake.notify_all();
        return Ok(());
    }

    // Await mode (flags == 0): wait up to timeout_ms for job_token (or whole queue when job_token == 0).
    let deadline = Instant::now() + Duration::from_millis(u64::from(request.timeout_ms));
    let mut inner = entry.inner.lock().map_err(|_| POISONED)?;
    loop {
        if inner.drained {
            return Err(ABSENT);
        }
        if inner.closing {
            return Err(STALE);
        }
        let finished = if request.job_token == 0 {
            inner.active.is_none() && inner.pending.is_none() && !inner.worker_running
        } else {
            let active_matches = inner
                .active
                .as_ref()
                .is_some_and(|j| j.token == request.job_token);
            let pending_matches = inner
                .pending
                .as_ref()
                .is_some_and(|j| j.token == request.job_token);
            !active_matches && !pending_matches
        };
        if finished {
            return Ok(());
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(BUSY);
        }
        let remaining = deadline.saturating_duration_since(now);
        let (next_guard, _) = entry
            .wake
            .wait_timeout(inner, remaining)
            .map_err(|_| POISONED)?;
        inner = next_guard;
    }
}

enum TakeResult {
    Empty,
    NeedCapacity(usize),
    Taken(Vec<u8>),
}

fn take_impl(queue_token: u64, allow_pop: bool, capacity: usize) -> Result<TakeResult, i32> {
    if queue_token == 0 {
        return Err(INVALID);
    }
    let entry = {
        let reg = registry()?;
        reg.queues.get(&queue_token).cloned().ok_or(ABSENT)?
    };
    let mut inner = entry.inner.lock().map_err(|_| POISONED)?;
    if inner.drained {
        return Err(ABSENT);
    }
    let Some(front) = inner.outcomes.front() else {
        return Ok(TakeResult::Empty);
    };
    let needed = front.serialized.len();
    if needed > crate::MAX_OUTPUT_CAPACITY {
        return Err(LIMIT);
    }
    if allow_pop && needed <= capacity {
        let rec = inner.outcomes.pop_front().ok_or(ABSENT)?;
        Ok(TakeResult::Taken(rec.serialized))
    } else {
        Ok(TakeResult::NeedCapacity(needed))
    }
}

fn close_impl(queue_token: u64) -> Result<(), i32> {
    if queue_token == 0 {
        return Err(INVALID);
    }
    let entry = {
        let reg = registry()?;
        reg.queues.get(&queue_token).cloned().ok_or(ABSENT)?
    };
    let (pending_job, lease_stdin, active_manual_job) = {
        let mut inner = entry.inner.lock().map_err(|_| POISONED)?;
        if inner.drained {
            return Err(ABSENT);
        }
        inner.closing = true;
        let pending = inner.pending.take();
        if let Some(p) = &pending
            && let Ok(rec) = build_outcome_record(
                inner.id,
                p.token,
                p.uuid,
                false, // No late notice on cancellation.
                0,
                EvaluatedJob {
                    outcome: OUTCOME_CANCELLED,
                    supervisor_returncode: -1,
                    stage: "queue".to_owned(),
                    reason: "shadow job cancelled".to_owned(),
                    table: String::new(),
                    field: String::new(),
                    summary: String::new(),
                    diff_record_uuid: [0u8; 16],
                    live_stream_sha256: [0u8; 32],
                    mirror_stream_sha256: [0u8; 32],
                    has_diagnostic: false,
                    has_stream_digests: false,
                },
            )
        {
            push_outcome_bounded(&mut inner.outcomes, rec);
        }
        let lease_stdin = inner.active_cancel.take();
        let active_manual = if inner.active.as_ref().is_some_and(|a| a.manual) {
            inner.active.take()
        } else {
            if let Some(active) = &mut inner.active {
                active.cancelled = true;
            }
            None
        };
        if let Some(a) = &active_manual
            && let Ok(rec) = build_outcome_record(
                inner.id,
                a.token,
                a.uuid,
                false,
                0,
                EvaluatedJob {
                    outcome: OUTCOME_CANCELLED,
                    supervisor_returncode: -1,
                    stage: sanitize_stage(None, Some(&a.scratch_dir)),
                    reason: "shadow job cancelled".to_owned(),
                    table: String::new(),
                    field: String::new(),
                    summary: String::new(),
                    diff_record_uuid: [0u8; 16],
                    live_stream_sha256: [0u8; 32],
                    mirror_stream_sha256: [0u8; 32],
                    has_diagnostic: false,
                    has_stream_digests: false,
                },
            )
        {
            push_outcome_bounded(&mut inner.outcomes, rec);
        }
        entry.wake.notify_all();
        (pending, lease_stdin, active_manual)
    };

    // Close the owned CLI lease and clean up private scratch outside all Rust locks.
    drop(lease_stdin);
    if let Some(p) = pending_job {
        remove_scratch(&p.scratch_dir);
    }
    if let Some(a) = active_manual_job {
        remove_scratch(&a.scratch_dir);
    }
    Ok(())
}

fn drain_impl(queue_token: u64, timeout_ms: u32) -> Result<(), i32> {
    if queue_token == 0 {
        return Err(INVALID);
    }
    if timeout_ms > MAX_TIMEOUT_MS {
        return Err(LIMIT);
    }
    let entry = {
        let reg = registry()?;
        reg.queues.get(&queue_token).cloned().ok_or(ABSENT)?
    };

    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    let (worker_handle, leftover_pending, leftover_active) = {
        let mut inner = entry.inner.lock().map_err(|_| POISONED)?;
        if inner.drained {
            return Err(ABSENT);
        }
        if !inner.closing {
            return Err(STALE);
        }
        loop {
            if inner.active.is_none() && !inner.worker_running {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                // BUSY means retain/retry, never free.
                return Err(BUSY);
            }
            let remaining = deadline.saturating_duration_since(now);
            let (next_guard, _) = entry
                .wake
                .wait_timeout(inner, remaining)
                .map_err(|_| POISONED)?;
            inner = next_guard;
            if inner.drained {
                return Err(ABSENT);
            }
        }
        inner.drained = true;
        inner.outcomes.clear();
        (
            inner.worker_handle.take(),
            inner.pending.take(),
            inner.active.take(),
        )
    };

    if let Some(handle) = worker_handle {
        let _ = handle.join();
    }
    if let Some(p) = leftover_pending {
        remove_scratch(&p.scratch_dir);
    }
    if let Some(a) = leftover_active {
        remove_scratch(&a.scratch_dir);
    }

    let mut reg = registry()?;
    reg.queues.remove(&queue_token);
    Ok(())
}

/// Enqueue one completed-save copy into a bounded 1-active / 1-newest-pending shadow queue.
///
/// # Safety
/// `request` must address one aligned, readable `ShadowJobQueueEnqueueV1`; `reply` must
/// address one aligned, writable, non-overlapping `ShadowJobQueueEnqueueReplyV1`. All input
/// spans are borrowed for the duration of this call only and copied to private scratch.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_shadow_job_queue_enqueue_v1(
    request: *const ShadowJobQueueEnqueueV1,
    reply: *mut ShadowJobQueueEnqueueReplyV1,
) -> i32 {
    if request.is_null()
        || reply.is_null()
        || !(request as usize).is_multiple_of(std::mem::align_of::<ShadowJobQueueEnqueueV1>())
        || !(reply as usize).is_multiple_of(std::mem::align_of::<ShadowJobQueueEnqueueReplyV1>())
    {
        return INVALID;
    }
    // SAFETY: non-null pointer; read_unaligned reads only the 8-byte header without forming a typed reference.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != ENQUEUE_REQUEST_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and validated header/record_size.
    let req = unsafe { std::ptr::read(request) };
    let reply_addr = reply as usize;
    let reply_len = std::mem::size_of::<ShadowJobQueueEnqueueReplyV1>();
    if ranges_overlap(
        reply_addr,
        reply_len,
        request as usize,
        ENQUEUE_REQUEST_SIZE as usize,
    ) || ranges_overlap(
        reply_addr,
        reply_len,
        req.save_bytes as usize,
        usize::try_from(req.save_bytes_len).unwrap_or(usize::MAX),
    ) || ranges_overlap(
        reply_addr,
        reply_len,
        req.archive_hint as usize,
        usize::try_from(req.archive_hint_len).unwrap_or(usize::MAX),
    ) || ranges_overlap(
        reply_addr,
        reply_len,
        req.job_uuid as usize,
        usize::try_from(req.job_uuid_len).unwrap_or(usize::MAX),
    ) {
        return INVALID;
    }

    match catch_unwind(AssertUnwindSafe(|| enqueue_impl(&req))) {
        Ok(Ok(out)) => {
            // SAFETY: caller provided one aligned, writable, non-overlapping reply struct.
            unsafe { std::ptr::write(reply, out) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Await auto-supervised shadow completion or complete an active manual-mode job from a
/// bounded supervisor `Report` JSON (and optional `NWMRC01` record streams).
///
/// # Safety
/// `request` must address one aligned, readable `ShadowJobQueueCompleteV1`. All input
/// spans are borrowed for the duration of this call only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_shadow_job_queue_complete_v1(
    request: *const ShadowJobQueueCompleteV1,
) -> i32 {
    if request.is_null()
        || !(request as usize).is_multiple_of(std::mem::align_of::<ShadowJobQueueCompleteV1>())
    {
        return INVALID;
    }
    // SAFETY: non-null pointer; read_unaligned reads only the 8-byte ABI header.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != COMPLETE_REQUEST_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and validated header/record_size.
    let req = unsafe { std::ptr::read(request) };
    match catch_unwind(AssertUnwindSafe(|| complete_impl(&req))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Take the next sanitized outcome record from `queue_token` using caller-capacity /
/// query-required-length semantics. Insufficient capacity (or NULL/0 query) leaves
/// `output` untouched and does not consume the outcome.
///
/// # Safety
/// `output` must address `capacity` writable bytes, or be NULL with `capacity == 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_shadow_job_queue_take_v1(
    queue_token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if (output.is_null() && capacity != 0) || capacity > crate::MAX_OUTPUT_CAPACITY {
        return -(INVALID as i64);
    }
    match catch_unwind(AssertUnwindSafe(|| {
        take_impl(queue_token, !output.is_null(), capacity)
    })) {
        Ok(Ok(TakeResult::Empty)) => 0,
        Ok(Ok(TakeResult::NeedCapacity(needed))) => needed as i64,
        Ok(Ok(TakeResult::Taken(bytes))) => {
            // SAFETY: take_impl pops only when !output.is_null() and bytes.len() <= capacity.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
            }
            bytes.len() as i64
        }
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Transition `queue_token` to CLOSING: reject new enqueues (`STALE`), cancel pending
/// work without late notices, and revoke ONLY the owned active CLI stdin lease.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_shadow_job_queue_close_v1(queue_token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| close_impl(queue_token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Drain active leases/workers for a closing queue and free it once idle (`OK`).
/// Returns `BUSY` (15) without freeing if an active lease is still running.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_shadow_job_queue_drain_v1(queue_token: u64, timeout_ms: u32) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| drain_impl(queue_token, timeout_ms))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn worker_never_resolves_the_retired_blender_runtime() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("nw-shadow-worker-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for script in ["narwhal3d/mirror_job.py", "narwhal3d/__init__.py"] {
            fs::create_dir_all(root.join(script).parent().unwrap()).unwrap();
            fs::write(root.join(script), b"").unwrap();
        }
        let mut retired = Vec::new();
        for exe in [
            "tools/blender-patched/5.2/python/bin/python3.13",
            "tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13",
            "tools/blender-patched/blender",
            "tools/blender-5.2.2-linux-x64/blender",
        ] {
            let path = root.join(exe);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"#!/bin/sh\n").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            retired.push(path);
        }
        let resolved = resolve_trusted_worker(std::slice::from_ref(&root));
        let _ = fs::remove_dir_all(&root);
        if let Some((interpreter, _)) = resolved {
            assert!(!retired.contains(&interpreter), "{}", interpreter.display());
        }
    }

    #[test]
    fn sanitizer_strips_paths_usernames_and_raw_os_errors() {
        let scratch = Path::new("/tmp/narwhal-shadow-q123-1-1-0");
        let raw = "OSError: [Errno 13] failed reading /home/alice/SecretProject/doc.3dm and C:\\Users\\alice\\Desktop\\MyPart.3dm inside /tmp/narwhal-shadow-q123-1-1-0/rhino3dm.3dm";
        let cleaned = sanitize_reason(raw, Some(scratch));
        assert!(!cleaned.contains("alice"), "{cleaned}");
        assert!(!cleaned.contains("SecretProject"), "{cleaned}");
        assert!(!cleaned.contains("MyPart"), "{cleaned}");
        assert!(!cleaned.contains("/tmp/narwhal-shadow-q"), "{cleaned}");
        assert!(!cleaned.contains("C:\\Users"), "{cleaned}");
    }

    #[test]
    fn supervisor_report_must_be_valid_and_nonzero_exit_never_matches() {
        for bad in [
            b"".as_slice(),
            b"{\"returncode\":0,\"stdout\":\"NARWHAL-MIRROR-JOB {\\\"outcome\\\":\\\"matched\\\"}\"".as_slice(),
            b"{\"returncode\":1,\"stdout\":\"NARWHAL-MIRROR-JOB {\\\"outcome\\\":\\\"matched\\\"}\",\"stderr\":\"\",\"timed_out\":false,\"error\":null}".as_slice(),
            b"{\"returncode\":0,\"stdout\":\"NARWHAL-MIRROR-JOB {\\\"outcome\\\":\\\"matched\\\"}\",\"stderr\":\"\",\"timed_out\":true,\"error\":\"timed out\"}".as_slice(),
            b"{\"returncode\":0,\"stdout\":\"NARWHAL-MIRROR-JOB {\\\"outcome\\\":\\\"matc\",\"stderr\":\"\",\"timed_out\":false,\"error\":null}".as_slice(),
            b"{\"returncode\":0,\"stdout\":\"hello\",\"stderr\":\"\",\"timed_out\":false,\"error\":null}".as_slice(),
            b"{\"returncode\":0,\"stdout\":\"NARWHAL-MIRROR-JOB {\\\"outcome\\\":\\\"matched\\\"}\",\"stderr\":\"\",\"timed_out\":false,\"error\":null,\"extra\":1}".as_slice(),
        ] {
            let eval = evaluate_report(bad, None, None, false);
            assert_ne!(eval.outcome, OUTCOME_MATCHED, "must not promote bad report to matched");
        }
    }

    #[test]
    fn real_supervisor_nonzero_exit_produces_failed_even_with_matched_marker() {
        let Some(sup) = resolve_trusted_supervisor() else {
            return;
        };
        let mut cmd = Command::new(&sup);
        cmd.args(["--timeout-ms", "2000", "--max-output", "4096", "--"]);
        if cfg!(windows) {
            let py = resolve_python_from_path().expect("python on PATH");
            cmd.arg(py).args([
                "-c",
                "import sys; print('NARWHAL-MIRROR-JOB {\"outcome\":\"matched\"}'); sys.exit(7)",
            ]);
        } else {
            cmd.args([
                "sh",
                "-c",
                "printf 'NARWHAL-MIRROR-JOB {\"outcome\":\"matched\"}\\n'; exit 7",
            ]);
        }
        let out = cmd.output().expect("run supervisor");
        assert!(
            out.status.success(),
            "supervisor itself exits 0 with Report"
        );
        let eval = evaluate_report(&out.stdout, None, None, false);
        assert_eq!(eval.outcome, OUTCOME_FAILED);
        assert_eq!(eval.supervisor_returncode, 7);
    }
}
